//! Keep independent coordinate systems when a pan breaks room tracking.
use crate::{
    capture::{self, Settings},
    export,
    fusion::{Fusion, Model},
    photos::{Photo, Pixels},
    Frame,
};
use glam::Vec3;
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::JoinHandle,
};

const SHORT_ROOM_VIEWS: usize = 5;
const AUTO_LOSSES: usize = 3;
const SHORT_ROOM_LOSSES: usize = 6;
const VERIFIED_VIEWS: usize = 3;
const LONG_GAP: usize = 8;
const FALLBACK_VIEWS: usize = 4;
const MAX_PENDING_PHOTOS: usize = 12;

struct Staged {
    triangles: usize,
    mesh: tempfile::TempPath,
}

struct SaveJob {
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<Option<Staged>, String>>>,
}

impl Drop for SaveJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

struct Probe {
    fusion: Fusion,
    views: usize,
    previous: Arc<Frame>,
    photos: VecDeque<Photo>,
    fallback: bool,
}

#[derive(Default)]
pub struct Room {
    pub folder: Option<PathBuf>,
    pub index: usize,
    pub saved: Vec<(usize, PathBuf)>,
    pub error: Option<String>,
    pending: Option<SaveJob>,
    staged: Option<Staged>,
    views: usize,
    failures: usize,
    probe: Option<Probe>,
    manual: bool,
    held_photo: bool,
    recovered: VecDeque<Photo>,
    discarded: VecDeque<Photo>,
}

fn section_path(folder: &Path, number: usize) -> PathBuf {
    folder.join(format!("Room-{number:03}.ply"))
}

fn stage(folder: &Path, volume: &Fusion, cancel: &AtomicBool) -> Result<Option<Staged>, String> {
    let Some(mesh) = volume.preview_model(true, || cancel.load(Ordering::Relaxed)) else {
        return Ok(None);
    };
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    if mesh.indices.is_empty() {
        return Err("The current room has no surface to save yet.".into());
    }
    let path = tempfile::Builder::new()
        .prefix(".room-")
        .suffix(".ply")
        .tempfile_in(folder)
        .map_err(|error| error.to_string())?
        .into_temp_path();
    export::save(path.as_ref(), &mesh).map_err(|error| error.to_string())?;
    Ok(Some(Staged {
        triangles: mesh.indices.len() / 3,
        mesh: path,
    }))
}

fn depth_support(frame: &Frame, s: Settings) -> (bool, bool) {
    if frame.width < 12
        || frame.height < 8
        || frame.width.checked_mul(frame.height) != Some(frame.depth.len())
    {
        return (false, false);
    }
    let mut quadrants = [0; 4];
    let mut middle = 0;
    for y in 0..8 {
        for x in 0..12 {
            let px = (2 * x + 1) * frame.width / 24;
            let py = (2 * y + 1) * frame.height / 16;
            let depth = frame.depth[py * frame.width + px];
            if depth != 0 && (s.near..=s.far).contains(&depth) {
                quadrants[2 * (y / 4) + x / 6] += 1;
                middle += usize::from((3..9).contains(&x) && (2..6).contains(&y));
            }
        }
    }
    let broad = quadrants.into_iter().sum::<usize>() >= 28
        && quadrants.into_iter().filter(|&count| count >= 6).count() >= 3
        && middle >= 6;
    if broad {
        return (true, true);
    }

    // A doorway can leave most of the valid depth down one side of the
    // frame. Permit that view after a longer loss, but still require actual
    // support spread over the image and verified motion in the candidate.
    let mut tiles = [[0; 8]; 6];
    for y in (0..frame.height).step_by(12) {
        for x in (0..frame.width).step_by(12) {
            let depth = frame.depth[y * frame.width + x];
            if depth != 0 && (s.near..=s.far).contains(&depth) {
                tiles[y * tiles.len() / frame.height][x * 8 / frame.width] += 1;
            }
        }
    }
    let samples = frame.width.div_ceil(12) * frame.height.div_ceil(12);
    let occupied = tiles
        .iter()
        .filter(|row| row.iter().any(|&samples| samples >= 2))
        .count();
    let columns = (0..8)
        .filter(|&column| tiles.iter().map(|row| row[column]).sum::<usize>() >= 4)
        .count();
    let total = tiles.into_iter().flatten().sum::<usize>();
    let partial = total >= samples.div_ceil(11) && occupied >= 3 && columns >= 3;
    (broad, partial)
}

impl Probe {
    fn seed(frame: &Frame, s: Settings, fallback: bool) -> Option<Self> {
        let mut fusion = Fusion::new(s.voxel);
        fusion.integrate(frame, s.near, s.far).ok()?;
        Some(Self {
            fusion,
            views: 1,
            previous: Arc::new(frame.clone()),
            photos: VecDeque::new(),
            fallback,
        })
    }

    fn follow(&mut self, frame: &Frame, s: Settings) -> bool {
        let from = Vec3::from(self.fusion.position());
        let heading = Vec3::from(self.fusion.orientation());
        if capture::track(&mut self.fusion, Some(&self.previous), frame, s.near, s.far).is_err()
            || from.distance_squared(Vec3::from(self.fusion.position())) > 0.35_f32.powi(2)
            || heading.dot(Vec3::from(self.fusion.orientation())) < 0.93
        {
            return false;
        }
        self.views += 1;
        self.previous = Arc::new(frame.clone());
        true
    }

    fn hold(&mut self, pixels: Pixels) -> Option<Photo> {
        let discarded = (self.photos.len() >= MAX_PENDING_PHOTOS)
            .then(|| self.photos.pop_front())
            .flatten();
        self.photos.push_back(Photo {
            frame: 0,
            pixels,
            observation: Arc::clone(&self.previous),
            position: self.fusion.position(),
            forward: self.fusion.orientation(),
            up: self.fusion.up(),
        });
        discarded
    }
}
impl Room {
    pub fn start(folder: Option<PathBuf>) -> Self {
        Self {
            folder,
            ..Default::default()
        }
    }
    pub fn tracked(&mut self) {
        self.views += 1;
        self.failures = 0;
        self.manual = false;
        self.discard_probe();
        // Another accepted old-room pose invalidates the snapshot in flight.
        self.staged = None;
        if let Some(job) = &self.pending {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.collect();
    }

    fn discard_probe(&mut self) {
        if let Some(mut probe) = self.probe.take() {
            self.discarded.append(&mut probe.photos);
        }
    }
    fn collect(&mut self) {
        if self
            .pending
            .as_ref()
            .and_then(|job| job.thread.as_ref())
            .is_none_or(|thread| !thread.is_finished())
        {
            return;
        }
        self.join_save();
    }

    fn join_save(&mut self) {
        let Some(mut job) = self.pending.take() else {
            return;
        };
        let cancelled = job.cancel.load(Ordering::Relaxed);
        let result = job.thread.take().unwrap().join();
        if cancelled {
            return;
        }
        match result.unwrap_or_else(|_| Err("Room mesh worker stopped.".into())) {
            Ok(staged) => self.staged = staged,
            Err(error) => self.error = Some(format!("Could not save the current room. {error}")),
        }
    }

    pub fn resume(&mut self, volume: &mut Fusion, frame: &Frame, s: Settings) -> bool {
        self.handoff(volume, frame, s, false, None)
    }

    pub fn advance(
        &mut self,
        volume: &mut Fusion,
        frame: &Frame,
        s: Settings,
        manual: bool,
        photo: Pixels,
    ) -> bool {
        self.handoff(volume, frame, s, manual, Some(photo))
    }

    pub fn held_photo(&self) -> bool {
        self.held_photo
    }

    pub fn take_recovered(&mut self) -> VecDeque<Photo> {
        std::mem::take(&mut self.recovered)
    }

    pub fn take_discarded(&mut self) -> VecDeque<Photo> {
        std::mem::take(&mut self.discarded)
    }

    pub fn saving(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|job| !job.cancel.load(Ordering::Relaxed))
            || self.staged.is_some()
    }

    fn handoff(
        &mut self,
        volume: &mut Fusion,
        frame: &Frame,
        s: Settings,
        manual: bool,
        photo: Option<Pixels>,
    ) -> bool {
        self.held_photo = false;
        self.collect();
        let Some(folder) = self.folder.clone() else {
            return false;
        };
        if manual != self.manual {
            self.manual = manual;
            self.failures = 0;
            self.discard_probe();
            if manual {
                self.error = None;
            }
        }
        if self.error.is_some() || self.views == 0 {
            self.discard_probe();
            return false;
        }
        self.failures += 1;
        let (broad, partial) = depth_support(frame, s);
        let fallback = !broad && !manual;
        if !broad && !(fallback && partial && self.failures >= LONG_GAP) {
            self.discard_probe();
            return false;
        }
        if !self
            .probe
            .as_mut()
            .is_some_and(|probe| probe.follow(frame, s))
        {
            self.discard_probe();
            self.probe = Probe::seed(frame, s, fallback);
        }
        let Some(probe) = &mut self.probe else {
            return false;
        };
        probe.fallback |= fallback;
        if self.staged.is_none() && self.pending.is_none() && probe.views >= 2 {
            let snapshot = volume.snapshot();
            let cancel = Arc::new(AtomicBool::new(false));
            let stop = Arc::clone(&cancel);
            let save_folder = folder.clone();
            match std::thread::Builder::new()
                .name("room-mesh-save".into())
                .spawn(move || stage(&save_folder, &snapshot, &stop))
            {
                Ok(thread) => {
                    self.pending = Some(SaveJob {
                        cancel,
                        thread: Some(thread),
                    });
                }
                Err(error) => {
                    self.error = Some(format!("Could not start saving the room. {error}"))
                }
            }
        }
        if self.error.is_some() {
            self.discard_probe();
            return false;
        }
        if !self.verified() || self.staged.is_none() {
            if let Some(pixels) = photo {
                self.discarded
                    .extend(self.probe.as_mut().unwrap().hold(pixels));
                self.held_photo = true;
            }
            return false;
        }
        self.commit_handoff(volume)
    }

    fn verified(&self) -> bool {
        let losses = if self.views < SHORT_ROOM_VIEWS {
            SHORT_ROOM_LOSSES
        } else {
            AUTO_LOSSES
        };
        self.probe.as_ref().is_some_and(|probe| {
            let required = if probe.fallback {
                FALLBACK_VIEWS
            } else {
                VERIFIED_VIEWS
            };
            probe.views >= required && (self.manual || self.failures >= losses)
        })
    }

    // Finish may arrive after verification but before the previous mesh reaches
    // disk. Complete that handoff without requiring one more camera frame.
    pub fn settle(&mut self, volume: &mut Fusion) -> usize {
        if self.error.is_some() || !self.verified() {
            return 0;
        }
        self.join_save();
        if self.error.is_some() {
            return 0;
        }
        if self.staged.is_none() {
            let Some(folder) = &self.folder else { return 0 };
            match stage(folder, volume, &AtomicBool::new(false)) {
                Ok(Some(staged)) => self.staged = Some(staged),
                Ok(None) => return 0,
                Err(e) => {
                    self.error = Some(e);
                    return 0;
                }
            }
        }
        let count = self.probe.as_ref().unwrap().views;
        if self.commit_handoff(volume) {
            count
        } else {
            0
        }
    }

    fn commit_handoff(&mut self, volume: &mut Fusion) -> bool {
        // Keep the active tracking volume until both the new anchor and the
        // previous section's destination are ready.
        let path = section_path(self.folder.as_ref().unwrap(), self.index + 1);
        let staged = self.staged.take().unwrap();
        if let Err(error) = staged.mesh.persist_noclobber(&path) {
            self.error = Some(format!("Could not publish {}. {error}", path.display()));
            self.discard_probe();
            return false;
        }
        let mut probe = self.probe.take().unwrap();
        self.recovered.append(&mut probe.photos);
        self.saved.push((staged.triangles, path));
        *volume = probe.fusion;
        self.index += 1;
        self.views = probe.views - 1;
        self.failures = 0;
        true
    }
    pub fn finish(&mut self, last: &mut Model) -> Vec<PathBuf> {
        self.pending.take();
        self.staged.take();
        self.discard_probe();
        if self.index == 0 {
            return vec![];
        }
        if !last.indices.is_empty() {
            if let Some(folder) = &self.folder {
                let path = section_path(folder, self.index + 1);
                if let Err(error) = export::save_new(&path, last) {
                    self.error = Some(format!("Could not save {}. {error}", path.display()));
                    return vec![];
                }
                self.saved.push((last.indices.len() / 3, path));
            }
        }
        self.saved.sort_by_key(|v| std::cmp::Reverse(v.0));
        let paths: Vec<_> = self.saved.iter().map(|(_, p)| p.clone()).collect();
        if let Some(path) = paths.first() {
            match export::load(path) {
                Ok(m) => *last = m,
                Err(e) => {
                    self.error = Some(e.to_string());
                    return vec![];
                }
            }
        }
        paths
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn view(back: f32, camera_z: f32) -> Frame {
        let (width, height) = (160, 120);
        let (cx, cy) = (80., 60.);
        let focal = 125.;
        let depth = (0..width * height)
            .map(|index| {
                let dx = (index % width) as f32 - cx;
                let dy = (index / width) as f32 - cy;
                let side = if dx < -1. {
                    -0.61 * focal / dx
                } else {
                    f32::INFINITY
                };
                let floor = if dy > 1. {
                    0.46 * focal / dy
                } else {
                    f32::INFINITY
                };
                ((back + camera_z).min(side).min(floor) * 1000.).round() as u16
            })
            .collect();
        Frame {
            depth,
            rgb: vec![],
            color_uv: vec![],
            width,
            height,
            fx: focal,
            fy: focal,
            cx,
            cy,
        }
    }

    fn tracked_room(path: &Path, settings: Settings, views: usize) -> (Room, Fusion) {
        let mut room = Room::start(Some(path.into()));
        let mut fusion = Fusion::new(settings.voxel);
        for index in 0..views {
            fusion
                .integrate(
                    &view(1.4, index as f32 * -0.007),
                    settings.near,
                    settings.far,
                )
                .unwrap();
            room.tracked();
        }
        (room, fusion)
    }

    fn await_handoff(
        room: &mut Room,
        volume: &mut Fusion,
        frame: &Frame,
        settings: Settings,
        manual: bool,
    ) -> bool {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let finished = if manual {
                room.handoff(volume, frame, settings, true, None)
            } else {
                room.resume(volume, frame, settings)
            };
            if finished || room.error.is_some() {
                return finished;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        false
    }

    #[test]
    fn finish_keeps_a_verified_room_without_another_exposure() {
        let dir = tempfile::tempdir().unwrap();
        let settings = crate::preset("room").unwrap();
        let (mut room, mut volume) = tracked_room(dir.path(), settings, SHORT_ROOM_VIEWS);
        let first = view(2.3, 0.);
        let mut probe = Probe::seed(&first, settings, false).unwrap();
        let mut discarded = Vec::new();
        for _ in 1..VERIFIED_VIEWS {
            assert!(probe.follow(&first, settings));
            discarded.extend(probe.hold(Arc::new(vec![[42, 0, 0]])));
        }
        assert!(discarded.is_empty());
        room.probe = Some(probe);
        room.failures = AUTO_LOSSES - 1;
        assert_eq!(room.settle(&mut volume), 0);
        assert_eq!(room.index, 0);
        room.failures += 1;
        assert_eq!(room.settle(&mut volume), VERIFIED_VIEWS);
        assert_eq!(room.take_recovered().len(), VERIFIED_VIEWS - 1);
        assert_eq!(room.settle(&mut volume), 0);
        let mut mesh = volume.model();
        let paths = room.finish(&mut mesh);
        assert_eq!(paths.len(), 2);
        assert!(paths.iter().all(|p| p.is_file()));
    }

    #[test]
    fn doorway_requires_overlapping_views_before_saving_independent_rooms() {
        let temp = tempfile::tempdir().unwrap();
        let s = crate::preset("room").unwrap();
        let (mut room, mut volume) = tracked_room(temp.path(), s, SHORT_ROOM_VIEWS);
        let mut narrow = view(2.2, 0.);
        for row in narrow.depth.as_chunks_mut::<160>().0 {
            row[..66].fill(0);
            row[94..].fill(0);
        }
        for _ in 0..AUTO_LOSSES {
            assert!(!room.resume(&mut volume, &narrow, s));
        }
        let mut wall = view(2.3, 0.);
        wall.depth.fill(2300);
        for _ in 0..AUTO_LOSSES {
            assert!(!room.resume(&mut volume, &wall, s));
        }
        assert_eq!(room.index, 0);
        assert!(!room.saving());
        for step in 0..VERIFIED_VIEWS - 1 {
            assert!(!room.resume(&mut volume, &view(2.3, step as f32 * -0.018), s));
        }
        assert!(await_handoff(
            &mut room,
            &mut volume,
            &view(2.3, -0.05),
            s,
            false
        ));
        assert_eq!(room.index, 1);
        room.tracked();
        // A short section can recover after a sustained loss, but a brief
        // interruption does not immediately split it again.
        for _ in 0..SHORT_ROOM_LOSSES - 1 {
            assert!(!room.resume(&mut volume, &view(3.1, 0.), s));
        }
        let mut m = volume.model();
        let paths = room.finish(&mut m);
        assert_eq!(paths.len(), 2);
        for (i, expected) in [(1, 1.4), (2, 2.30)] {
            let part = export::load(&section_path(temp.path(), i)).unwrap();
            assert!(part
                .vertices
                .iter()
                .any(|v| (v.position[2] + expected).abs() < 0.03));
            assert!(part
                .vertices
                .iter()
                .all(|v| v.position[2] > -expected - 0.05));
        }
    }

    #[test]
    fn explicit_new_room_saves_even_a_short_prior_room_without_overwriting() {
        let temp = tempfile::tempdir().unwrap();
        let s = crate::preset("room").unwrap();
        let next = view(2.3, 0.);
        let (mut room, mut volume) = tracked_room(temp.path(), s, 1);
        let output = section_path(temp.path(), 1);
        assert!(await_handoff(&mut room, &mut volume, &next, s, true));
        assert_eq!(room.index, 1);
        assert!(output.is_file());

        let (mut collision, mut original) = tracked_room(temp.path(), s, 1);
        let before = original.model().indices.len();
        let saved = std::fs::read(&output).unwrap();
        assert!(!await_handoff(
            &mut collision,
            &mut original,
            &next,
            s,
            true
        ));
        assert!(collision
            .error
            .as_deref()
            .unwrap()
            .contains("Could not publish"));
        assert_eq!(collision.index, 0);
        assert_eq!(std::fs::read(&output).unwrap(), saved);
        assert_eq!(original.model().indices.len(), before);
        std::fs::remove_file(output).unwrap();
        assert!(!collision.resume(&mut original, &next, s));
        assert!(await_handoff(&mut collision, &mut original, &next, s, true));
        assert_eq!(collision.index, 1);
    }

    #[test]
    fn recovering_the_old_pose_cancels_the_unpublished_handoff() {
        let temp = tempfile::tempdir().unwrap();
        let s = crate::preset("room").unwrap();
        let (mut room, mut volume) = tracked_room(temp.path(), s, SHORT_ROOM_VIEWS);
        for _ in 0..VERIFIED_VIEWS - 1 {
            assert!(!room.resume(&mut volume, &view(2.3, 0.), s));
        }
        assert!(room.saving());
        assert!(!section_path(temp.path(), 1).exists());
        volume.integrate(&view(1.4, -0.06), s.near, s.far).unwrap();
        room.tracked();
        assert!(!room.saving());
        assert_eq!(room.index, 0);
        assert!(room.finish(&mut volume.model()).is_empty());
        assert!(!section_path(temp.path(), 1).exists());
    }

    #[test]
    fn short_room_can_recover_and_keeps_the_verified_photos() {
        let temp = tempfile::tempdir().unwrap();
        let s = crate::preset("room").unwrap();
        let (mut room, mut volume) = tracked_room(temp.path(), s, 1);
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut attempts = 0;
        while Instant::now() < deadline {
            let photo = Arc::new(vec![[attempts as u8, 0, 0]; 1]);
            attempts += 1;
            if room.advance(&mut volume, &view(2.3, 0.), s, false, photo) {
                break;
            }
            assert!(room.held_photo());
            std::thread::sleep(Duration::from_millis(4));
        }
        assert_eq!(room.index, 1);
        assert!(attempts >= SHORT_ROOM_LOSSES);
        let recovered = room.take_recovered();
        assert!(recovered.len() >= VERIFIED_VIEWS - 1);
        let values: Vec<_> = recovered
            .into_iter()
            .map(|photo| photo.pixels[0][0])
            .collect();
        assert!(values.windows(2).all(|pair| pair[0] + 1 == pair[1]));
        assert_eq!(values.last(), Some(&((attempts - 2) as u8)));
    }

    #[test]
    fn partial_doorway_requires_a_long_gap_and_multiple_verified_views() {
        let temp = tempfile::tempdir().unwrap();
        let s = crate::preset("room").unwrap();
        let (mut room, mut volume) = tracked_room(temp.path(), s, SHORT_ROOM_VIEWS);
        let partial = |z| {
            let mut frame = view(2.3, z);
            for row in frame.depth.as_chunks_mut::<160>().0 {
                row[54..].fill(0);
            }
            frame
        };
        assert_eq!(depth_support(&partial(0.), s), (false, true));
        for _ in 0..LONG_GAP - 1 {
            assert!(!room.resume(&mut volume, &partial(0.), s));
            assert!(room.probe.is_none());
        }
        // Four-frame verification also applies after support improves.
        for step in 0..FALLBACK_VIEWS - 1 {
            assert!(!room.resume(&mut volume, &partial(-0.008 * step as f32), s));
        }
        assert!(await_handoff(
            &mut room,
            &mut volume,
            &partial(-0.024),
            s,
            false
        ));
        assert_eq!(room.index, 1);
    }
    #[test]
    fn last_section_collision_keeps_the_mesh_and_earlier_paths() {
        let dir = tempfile::tempdir().unwrap();
        let (mut room, volume) = tracked_room(dir.path(), crate::preset("room").unwrap(), 2);
        let earlier = section_path(dir.path(), 1);
        room.saved.push((3, earlier.clone()));
        room.index = 1;
        let mut mesh = volume.model();
        let before = mesh.indices.len();
        assert!(before > 0);
        let last = section_path(dir.path(), 2);
        std::fs::write(&last, b"existing").unwrap();
        assert!(room.finish(&mut mesh).is_empty());
        assert!(room.error.is_some());
        assert_eq!(room.saved[0].1, earlier);
        assert_eq!(std::fs::read(&last).unwrap(), b"existing");
        assert_eq!(mesh.indices.len(), before);
    }
}
