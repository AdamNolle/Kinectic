//! Keep independent coordinate systems when a pan breaks room tracking.
use crate::{
    capture::Settings,
    export,
    fusion::{Fusion, Model},
    Frame,
};
use glam::Vec3;
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::JoinHandle,
};

const MIN_ROOM_VIEWS: usize = 8;
const AUTO_LOSSES: usize = 6;
const VERIFIED_VIEWS: usize = 4;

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

fn enough_depth(frame: &Frame, s: Settings) -> bool {
    if frame.width < 12
        || frame.height < 8
        || frame.width.checked_mul(frame.height) != Some(frame.depth.len())
    {
        return false;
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
    quadrants.into_iter().sum::<usize>() >= 38
        && quadrants.into_iter().filter(|&count| count >= 8).count() >= 3
        && middle >= 8
}

impl Probe {
    fn seed(frame: &Frame, s: Settings) -> Option<Self> {
        let mut fusion = Fusion::scene_tracker();
        fusion.integrate(frame, s.near, s.far).ok()?;
        Some(Self { fusion, views: 1 })
    }

    fn follow(&mut self, frame: &Frame, s: Settings) -> bool {
        let from = Vec3::from(self.fusion.position());
        let heading = Vec3::from(self.fusion.orientation());
        if self.fusion.integrate(frame, s.near, s.far).is_err()
            || from.distance_squared(Vec3::from(self.fusion.position())) > 0.35_f32.powi(2)
            || heading.dot(Vec3::from(self.fusion.orientation())) < 0.93
        {
            return false;
        }
        self.views += 1;
        true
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
        self.probe = None;
        // Another accepted old-room pose invalidates the snapshot in flight.
        self.staged = None;
        if let Some(job) = &self.pending {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.collect();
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
        let mut job = self.pending.take().unwrap();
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
        self.handoff(volume, frame, s, false)
    }

    pub fn new_room(&mut self, volume: &mut Fusion, frame: &Frame, s: Settings) -> bool {
        self.handoff(volume, frame, s, true)
    }

    pub fn saving(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|job| !job.cancel.load(Ordering::Relaxed))
            || self.staged.is_some()
    }

    fn handoff(&mut self, volume: &mut Fusion, frame: &Frame, s: Settings, manual: bool) -> bool {
        self.collect();
        let Some(folder) = self.folder.clone() else {
            return false;
        };
        if manual != self.manual {
            self.manual = manual;
            self.failures = 0;
            self.probe = None;
            if manual {
                self.error = None;
            }
        }
        if self.error.is_some() || self.views < if manual { 1 } else { MIN_ROOM_VIEWS } {
            return false;
        }
        self.failures += 1;
        if !enough_depth(frame, s) {
            self.probe = None;
            return false;
        }
        if !self
            .probe
            .as_mut()
            .is_some_and(|probe| probe.follow(frame, s))
        {
            self.probe = Probe::seed(frame, s);
        }
        if (!manual && self.failures < AUTO_LOSSES)
            || self
                .probe
                .as_ref()
                .is_none_or(|probe| probe.views < VERIFIED_VIEWS)
        {
            return false;
        }
        if self.pending.is_some() {
            return false;
        }
        if self.staged.is_none() {
            let snapshot = volume.snapshot();
            let cancel = Arc::new(AtomicBool::new(false));
            let stop = Arc::clone(&cancel);
            match std::thread::Builder::new()
                .name("room-mesh-save".into())
                .spawn(move || stage(&folder, &snapshot, &stop))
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
            return false;
        }
        let mut next = Fusion::new(s.voxel);
        if next.integrate(frame, s.near, s.far).is_err() {
            return false;
        }
        // Keep the active tracking volume until both the new anchor and the
        // previous section's destination are ready.
        let path = section_path(&folder, self.index + 1);
        let staged = self.staged.take().unwrap();
        if let Err(error) = staged.mesh.persist_noclobber(&path) {
            self.error = Some(format!("Could not publish {}. {error}", path.display()));
            return false;
        }
        self.saved.push((staged.triangles, path));
        *volume = next;
        self.index += 1;
        self.views = 0;
        self.failures = 0;
        self.probe = None;
        true
    }
    pub fn finish(&mut self, last: &mut Model) -> Vec<PathBuf> {
        self.pending.take();
        self.staged.take();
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
                room.new_room(volume, frame, settings)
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
    fn doorway_requires_overlapping_views_before_saving_independent_rooms() {
        let temp = tempfile::tempdir().unwrap();
        let s = crate::preset("room").unwrap();
        let (mut room, mut volume) = tracked_room(temp.path(), s, MIN_ROOM_VIEWS);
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
        // A newly seeded room cannot immediately split again.
        for _ in 0..AUTO_LOSSES + VERIFIED_VIEWS {
            assert!(!room.resume(&mut volume, &view(3.1, 0.), s));
        }
        let mut m = volume.model();
        let paths = room.finish(&mut m);
        assert_eq!(paths.len(), 2);
        for (i, expected) in [(1, 1.4), (2, 2.25)] {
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
        let (mut room, mut volume) = tracked_room(temp.path(), s, MIN_ROOM_VIEWS);
        for _ in 0..AUTO_LOSSES {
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
}
