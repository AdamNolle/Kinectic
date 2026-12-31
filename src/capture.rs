use crate::{
    body, freenect,
    fusion::{self, Fusion, Model},
    Frame,
};
use glam::{Mat3, Quat, Vec3};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Sender},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq)]
pub struct Settings {
    pub crop: u16,
    pub near: u16,
    pub far: u16,
    pub voxel: f32,
    pub body: bool,
    pub detail: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            crop: 100,
            near: 650,
            far: 2900,
            voxel: 6.,
            body: false,
            detail: false,
        }
    }
}
#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Live,
    Burst,
    Fuse,
    Finish,
    Review,
}
pub struct Update {
    pub section: usize,
    pub sections: Vec<std::path::PathBuf>,
    pub pending_sections: Vec<std::path::PathBuf>,
    pub section_error: Option<String>,
    pub live_color: Option<crate::photos::Photo>,
    pub revisits: usize,
    pub refinements: usize,
    pub skipped_foreground: usize,
    pub live_edges: Option<Arc<Vec<u32>>>,
    pub map: Option<crate::coverage::Map>,
    pub coverage: f32,
    pub position: [f32; 3],
    pub forward: [f32; 3],
    pub sequence: u64,
    pub model: Option<Model>,
    pub mode: Mode,
    pub good: usize,
    pub rejected: usize,
    pub message: String,
    pub fps: f32,
    pub center: Option<u16>,
    pub depth_fx: f32,
    pub vertical_span: f32,
}
type Slot<T> = Arc<Mutex<Option<T>>>;

const INPUT_CAPACITY: usize = 4;
type Input = (Frame, crate::photos::Pixels);

#[derive(Default)]
struct InputQueue(VecDeque<Input>);
impl InputQueue {
    fn push(&mut self, input: Input, keep_intermediate: bool) {
        if !keep_intermediate {
            self.0.clear();
        } else if self.0.len() == INPUT_CAPACITY {
            if let Some(oldest_depth) = self.0.iter().position(|(_, raw)| raw.is_empty()) {
                self.0.remove(oldest_depth);
            } else if input.1.is_empty() {
                return;
            } else {
                self.0.pop_front();
            }
        }
        self.0.push_back(input);
    }

    fn pop(&mut self) -> Option<Input> {
        self.0.pop_front()
    }

    fn discard_auxiliary(&mut self) {
        self.0.retain(|(_, raw)| !raw.is_empty());
    }

    fn keep_latest_photo(&mut self) {
        let latest = self.0.iter().rposition(|(_, raw)| !raw.is_empty());
        let latest = latest.and_then(|index| self.0.remove(index));
        self.0.clear();
        self.0.extend(latest);
    }
}

fn suspend_auxiliary(ready: &AtomicBool, input: &Mutex<InputQueue>) {
    if ready.swap(false, Ordering::Relaxed) {
        input.lock().unwrap().discard_auxiliary();
    }
}

pub(crate) struct ColorReference {
    frame: Arc<Frame>,
    pose: (Vec3, Quat),
}
impl ColorReference {
    pub(crate) fn new(frame: Arc<Frame>, fusion: &Fusion) -> Self {
        Self {
            frame,
            pose: Self::pose(fusion),
        }
    }

    pub(crate) fn track(
        previous: Option<&Self>,
        fusion: &mut Fusion,
        frame: &Frame,
        s: Settings,
    ) -> Result<(), String> {
        track_with_seed(fusion, frame, s.near, s.far, |volume| {
            previous.and_then(|last| last.seed(volume, frame))
        })
    }

    fn pose(fusion: &Fusion) -> (Vec3, Quat) {
        let forward = Vec3::from_array(fusion.orientation());
        let up = Vec3::from_array(fusion.up());
        let right = forward.cross(up);
        (
            Vec3::from_array(fusion.position()),
            Quat::from_mat3(&Mat3::from_cols(right, up, -forward)).normalize(),
        )
    }

    fn seed(&self, fusion: &Fusion, frame: &Frame) -> Option<[f32; 7]> {
        let seed = crate::motion::estimate(&self.frame, frame)?;
        Some(rebase_color_seed(seed, self.pose, Self::pose(fusion)))
    }
}

fn rebase_color_seed(
    seed: [f32; 7],
    (color_pos, color_rot): (Vec3, Quat),
    (latest_pos, latest_rot): (Vec3, Quat),
) -> [f32; 7] {
    let [x, y, z, qx, qy, qz, qw] = seed;
    let current_from_color = latest_rot.conjugate() * color_rot;
    let translation =
        latest_rot.conjugate() * (color_pos - latest_pos) + current_from_color * Vec3::new(x, y, z);
    let rotation = current_from_color * Quat::from_xyzw(qx, qy, qz, qw);
    [
        translation.x,
        translation.y,
        translation.z,
        rotation.x,
        rotation.y,
        rotation.z,
        rotation.w,
    ]
}

pub struct Preview {
    pub bounds: [glam::Vec3; 2],
    pub shaded: Option<crate::render::Shading>,
    pub section: usize,
    pub edges: Arc<Vec<u32>>,
    pub sequence: u64,
    pub accepted: usize,
    pub model: Model,
}
type TiltRequest = (i32, Sender<Result<f32, String>>);

const HEALTHY_FRAMES: usize = 60;
const RECOVERY_WINDOW: Duration = Duration::from_secs(90);

enum CameraFailure {
    Absent,
    Interrupted,
    Configuration,
}

impl CameraFailure {
    fn classify(message: &str) -> Self {
        if freenect::usb_absent(message) {
            return Self::Absent;
        }
        let message = message.to_ascii_lowercase();
        if message.contains("could not load libusb")
            || message.contains("could not load libfreenect")
            || message.contains("must be auto, native or openkinect")
            || message.contains("incompatible windows kinect bridge protocol")
        {
            Self::Configuration
        } else {
            Self::Interrupted
        }
    }
}

#[derive(Default)]
struct RetryWindow {
    started: Option<Instant>,
    attempts: usize,
}

impl RetryWindow {
    fn next(&mut self, now: Instant, healthy: usize, error: &str) -> Option<(Duration, String)> {
        if healthy >= HEALTHY_FRAMES {
            *self = Self::default();
        }
        let failure = CameraFailure::classify(error);
        if matches!(failure, CameraFailure::Configuration) {
            return None;
        }
        let elapsed = now.duration_since(*self.started.get_or_insert(now));
        let remaining = RECOVERY_WINDOW.checked_sub(elapsed)?;
        if remaining.is_zero() {
            return None;
        }
        let delays = match failure {
            CameraFailure::Absent => &[1, 2, 3, 5, 8][..],
            CameraFailure::Interrupted => &[1, 1, 2, 3, 5][..],
            CameraFailure::Configuration => unreachable!(),
        };
        let delay = Duration::from_secs(delays[self.attempts.min(delays.len() - 1)]).min(remaining);
        self.attempts += 1;
        let status = match failure {
            CameraFailure::Absent => "Waiting for the Kinect to return on USB.",
            CameraFailure::Interrupted => "Camera stream interrupted. Reopening USB.",
            CameraFailure::Configuration => unreachable!(),
        };
        Some((
            delay,
            format!(
                "{status} Retry {} in {} s. {error}",
                self.attempts,
                delay.as_secs().max(1)
            ),
        ))
    }
}

fn wait_camera(delay: Duration, quit: &AtomicBool, interrupt: &AtomicBool) {
    let started = Instant::now();
    loop {
        if quit.load(Ordering::Relaxed) || interrupt.load(Ordering::Relaxed) {
            break;
        }
        let remaining = delay.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            break;
        }
        thread::sleep(remaining.min(Duration::from_millis(50)));
    }
}

pub struct Camera {
    pub room_folder: Slot<std::path::PathBuf>,
    pub section: Arc<AtomicUsize>,
    pub new_room: Arc<AtomicBool>,
    pub received: Arc<AtomicUsize>,
    tilt: Sender<TiltRequest>,
    interrupt: Arc<AtomicBool>,
    reopen: Arc<AtomicBool>,
    pub archive: Slot<crate::archive::Archive>,
    pub recovering: Slot<String>,
    pub picture: Slot<crate::photos::Pixels>,
    pub matched: Slot<(u64, crate::photos::Photo)>,
    matched_section: Arc<AtomicUsize>,
    pub preview: Slot<Preview>,
    pub tx: Sender<(Mode, Settings)>,
    pub latest: Arc<Mutex<Option<Update>>>,
    pub error: Arc<Mutex<Option<String>>>,
    pub paused: Arc<AtomicBool>,
    pub extra_depth: Arc<AtomicBool>,
    pub record_depth: Arc<AtomicBool>,
    pub shading: Arc<AtomicBool>,
    pub full_preview: Arc<AtomicBool>,
    pub boundaries: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Drop for Camera {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.interrupt.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub fn median(frames: &[Frame]) -> Frame {
    let mut f = frames[frames.len() / 2].clone();
    for i in 0..f.depth.len() {
        let mut samples = [0u16; 9];
        let mut n = 0;
        for frame in frames {
            let d = frame.depth[i];
            if d > 0 {
                samples[n] = d;
                n += 1;
            }
        }
        samples[..n].sort_unstable();
        let mid = samples[n / 2];
        let tolerance = 10 + (mid as u32 * mid as u32 / 250000) as u16;
        let mut sum = 0u32;
        let mut count = 0;
        for &d in &samples[..n] {
            if mid.abs_diff(d) <= tolerance {
                sum += d as u32;

                count += 1;
            }
        }
        f.depth[i] = if count > frames.len() as u32 / 2 {
            ((sum + count / 2) / count) as u16
        } else {
            0
        };
    }
    f
}
impl Settings {
    pub fn samples(self) -> usize {
        if self.detail {
            21
        } else {
            9
        }
    }
}
pub fn still(frames: &[Frame], s: Settings) -> Result<Model, String> {
    let f = if s.detail {
        let mut stacked = crate::detail::stack(frames);
        process(&mut stacked, s)?;
        stacked
    } else {
        median(frames)
    };
    let m = fusion::preview(&f, s.near, s.far);
    if m.indices.is_empty() {
        return Err("No stable surface in range. Hold still and try again.".into());
    }
    Ok(m)
}
fn crop(f: &mut Frame, s: Settings) {
    if s.crop < 100 {
        let pad_x = f.width * (100 - s.crop as usize) / 200;
        let pad_y = f.height * (100 - s.crop as usize) / 200;
        for (y, row) in f.depth.chunks_exact_mut(f.width).enumerate() {
            if y < pad_y || y >= f.height - pad_y {
                row.fill(0)
            } else {
                row[..pad_x].fill(0);
                row[f.width - pad_x..].fill(0);
            }
        }
    }
}

pub fn process(f: &mut Frame, s: Settings) -> Result<(), String> {
    crop(f, s);
    if s.detail {
        crate::detail::isolate(f, s.near, s.far)?;
    }
    if s.body {
        body::isolate(f, s.near, s.far)?;
    }
    Ok(())
}

/// The operator walks around a stationary person. Keep room features in the
/// camera reference, and only ever send the isolated depth to the body volume.
pub(crate) struct SubjectTracker {
    scene: Fusion,
    reference: Option<ColorReference>,
}

impl SubjectTracker {
    pub(crate) fn new() -> Self {
        Self {
            scene: Fusion::scene_tracker(),
            reference: None,
        }
    }

    pub(crate) fn integrate(
        &mut self,
        volume: &mut Fusion,
        frame: &mut Frame,
        s: Settings,
        auxiliary: bool,
    ) -> Result<(), String> {
        let scene_settings = Settings {
            near: s.near.min(700),
            far: s.far.max(4000),
            ..s
        };
        let tracked = if auxiliary {
            self.scene
                .integrate(frame, scene_settings.near, scene_settings.far)
        } else {
            let result = ColorReference::track(
                self.reference.as_ref(),
                &mut self.scene,
                frame,
                scene_settings,
            );
            if result.is_ok() {
                self.reference = Some(ColorReference::new(Arc::new(frame.clone()), &self.scene));
            }
            result
        };
        crop(frame, s);
        let mask = if s.body && tracked.is_ok() {
            volume.mask_tracked_body(&self.scene, frame, s.near, s.far)
        } else if s.body {
            body::isolate_handheld(frame, s.near, s.far)
        } else {
            crate::detail::isolate(frame, s.near, s.far)
        };
        if let Err(e) = mask {
            frame.depth.fill(0);
            return Err(e);
        }
        tracked?;
        volume.integrate_subject(&self.scene, frame, s.near, s.far, s.body)
    }
}

fn torso_depth(frame: &Frame) -> Option<u16> {
    let mut depths: Vec<_> = frame
        .depth
        .chunks_exact(frame.width)
        .skip(frame.height / 3)
        .take(frame.height / 3)
        .step_by(4)
        .flat_map(|row| row[frame.width / 3..frame.width * 2 / 3].iter().step_by(4))
        .copied()
        .filter(|d| *d > 0)
        .collect();
    let mid = depths.len() / 2;
    (depths.len() >= 12).then(|| *depths.select_nth_unstable(mid).1)
}

impl Camera {
    /// Reopen USB without replacing the active scan worker or its mesh.
    pub fn reconnect(&self) {
        self.error.lock().unwrap().take();
        *self.recovering.lock().unwrap() = Some("Reopening the Kinect on USB.".into());
        self.reopen.store(true, Ordering::Release);
        self.interrupt.store(true, Ordering::Release);
    }

    pub fn take_matched(&self) -> Option<(u64, usize, crate::photos::Photo)> {
        let mut matched = self.matched.lock().unwrap();
        matched.take().map(|(sequence, photo)| {
            (
                sequence,
                self.matched_section.load(Ordering::Relaxed),
                photo,
            )
        })
    }

    pub fn tilt(&self, target: i32, reply: Sender<Result<f32, String>>) {
        if let Err(e) = self.tilt.send((target, reply)) {
            let _ =
                e.0 .1
                    .send(Err("Reconnect the camera before tilting.".into()));
        } else {
            self.interrupt.store(true, Ordering::SeqCst);
        }
    }
    pub fn start(initial: Settings, hd: bool) -> Self {
        Self::create(initial, false, hd, None)
    }
    pub fn interactive(initial: Settings, hd: bool) -> Self {
        Self::create(initial, true, hd, None)
    }
    pub fn playback(initial: Settings, views: Vec<std::path::PathBuf>) -> Self {
        Self::create(initial, true, false, Some(views))
    }
    fn create(
        initial: Settings,
        interactive: bool,
        hd: bool,
        playback: Option<Vec<std::path::PathBuf>>,
    ) -> Self {
        let archive: Slot<crate::archive::Archive> = Arc::default();
        let recorder = archive.clone();
        let monitor = archive.clone();
        let recovering: Slot<String> = Arc::default();
        let retry = recovering.clone();
        let watchdog = recovering.clone();
        let picture = Arc::new(Mutex::new(None));
        let photo = picture.clone();
        let matched = Arc::new(Mutex::new(None));
        let accepted_photo = matched.clone();
        let matched_section = Arc::new(AtomicUsize::new(0));
        let photo_section = matched_section.clone();
        let preview = Arc::new(Mutex::new(None));
        let staged = preview.clone();
        let (tx, rx) = mpsc::channel();
        let latest = Arc::new(Mutex::new(None));
        let error = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (halt, out, err) = (stop.clone(), latest.clone(), error.clone());
        let paused = Arc::new(AtomicBool::new(false));
        let extra_depth = Arc::new(AtomicBool::new(
            std::env::var_os("KINECTIC_EXTRA_DEPTH").is_none_or(|value| value != "0"),
        ));
        let use_extra = extra_depth.clone();
        let record_depth = Arc::new(AtomicBool::new(true));
        let record_auxiliary = record_depth.clone();
        let full_preview = Arc::new(AtomicBool::new(false));
        let fine = full_preview.clone();
        let shading = Arc::new(AtomicBool::new(true));
        let shaded_request = shading.clone();
        let boundaries = Arc::new(AtomicBool::new(false));
        let outline = boundaries.clone();
        let hold = paused.clone();
        let (tilt, requests) = mpsc::channel::<TiltRequest>();
        let interrupt = Arc::new(AtomicBool::new(false));
        let pause_usb = interrupt.clone();
        let reopen = Arc::new(AtomicBool::new(false));
        let reconnect = reopen.clone();
        let received = Arc::new(AtomicUsize::new(0));
        let counter = received.clone();
        let room_folder: Slot<std::path::PathBuf> = Arc::default();
        let folder = room_folder.clone();
        let section = Arc::new(AtomicUsize::new(0));
        let section_index = section.clone();
        let new_room = Arc::new(AtomicBool::new(false));
        let room_request = new_room.clone();
        let worker = thread::spawn(move || {
            let mut room = crate::sections::Room::default();
            let input = Arc::new(Mutex::new(InputQueue::default()));
            let buffer = input.clone();
            let quit = halt.clone();
            let failed = err.clone();
            let auxiliary_ready = Arc::new(AtomicBool::new(false));
            let recovery_epoch = Arc::new(AtomicUsize::new(0));
            let stream_epoch = Arc::clone(&recovery_epoch);
            let receive_auxiliary = auxiliary_ready.clone();
            let sensor_extra = use_extra.clone();
            let sensor_hold = hold.clone();
            let sensor = thread::spawn(move || {
                if let Some(views) = playback {
                    let start = Instant::now();
                    for (index, view) in views.iter().enumerate() {
                        if quit.load(Ordering::Relaxed) {
                            return;
                        }
                        match crate::replay::playback_frame(view) {
                            Ok(f) => {
                                let raw = Arc::new(f.rgb.clone());
                                thread::sleep(
                                    (start + Duration::from_secs_f64(index as f64 / 12.))
                                        .saturating_duration_since(Instant::now()),
                                );
                                counter.fetch_add(1, Ordering::Relaxed);
                                *photo.lock().unwrap() = Some(raw.clone());
                                buffer.lock().unwrap().push((f, raw), false);
                            }
                            Err(error) => {
                                *failed.lock().unwrap() = Some(error);
                                return;
                            }
                        }
                    }
                    return;
                }
                let mut recovery = RetryWindow::default();
                let mut needs_request = false;
                loop {
                    if quit.load(Ordering::SeqCst) {
                        break;
                    }
                    let interrupted = pause_usb.swap(false, Ordering::AcqRel);
                    let restart = interrupted && reconnect.swap(false, Ordering::AcqRel);
                    if restart {
                        failed.lock().unwrap().take();
                        recovery = RetryWindow::default();
                        needs_request = false;
                        receive_auxiliary.store(false, Ordering::Relaxed);
                        buffer.lock().unwrap().0.clear();
                        stream_epoch.fetch_add(1, Ordering::Release);
                    }
                    if interrupted {
                        if quit.load(Ordering::SeqCst) {
                            break;
                        }
                        if let Ok((target, reply)) = requests.try_recv() {
                            *retry.lock().unwrap() =
                                Some("Camera paused while the head settles.".into());
                            receive_auxiliary.store(false, Ordering::Relaxed);
                            buffer.lock().unwrap().0.clear();
                            let result = crate::motor::set(target);
                            wait_camera(Duration::from_millis(750), &quit, &pause_usb);
                            let _ = reply.send(result);
                            recovery = RetryWindow::default();
                            needs_request = false;
                            continue;
                        }
                    }
                    if needs_request {
                        wait_camera(Duration::from_secs(1), &quit, &pause_usb);
                        continue;
                    }
                    let mut healthy_frames = 0;
                    let receive = |f: Frame, rgb: Vec<[u8; 3]>| {
                        if rgb.is_empty() {
                            if healthy_frames > 0 && receive_auxiliary.load(Ordering::Relaxed) {
                                let mut input = buffer.lock().unwrap();
                                if receive_auxiliary.load(Ordering::Relaxed)
                                    && sensor_extra.load(Ordering::Relaxed)
                                    && !sensor_hold.load(Ordering::Relaxed)
                                {
                                    input.push((f, Arc::new(rgb)), true);
                                }
                            }
                            return;
                        }
                        healthy_frames += 1;
                        counter.fetch_add(1, Ordering::Relaxed);
                        if healthy_frames == 1 {
                            failed.lock().unwrap().take();
                        }
                        retry.lock().unwrap().take();
                        let raw = Arc::new(rgb);
                        if interactive {
                            *photo.lock().unwrap() = Some(raw.clone());
                        }
                        buffer.lock().unwrap().push(
                            (f, raw),
                            interactive && hd && sensor_extra.load(Ordering::Relaxed),
                        );
                    };
                    let result = if interactive {
                        freenect::stream_interactive(&pause_usb, hd, receive)
                    } else if hd {
                        freenect::stream_hd(&pause_usb, receive)
                    } else {
                        freenect::stream_photos(&pause_usb, receive)
                    };
                    if pause_usb.load(Ordering::SeqCst) {
                        continue;
                    }
                    if let Err(error) = &result {
                        receive_auxiliary.store(false, Ordering::Relaxed);
                        buffer.lock().unwrap().0.clear();
                        stream_epoch.fetch_add(1, Ordering::Release);
                        if healthy_frames > 0 || recovery.started.is_none() {
                            if let Some(writer) = monitor.lock().unwrap().as_ref() {
                                writer.stream_error(error);
                            }
                        }
                    }
                    match result {
                        Ok(()) => break,
                        Err(e) if !interactive => {
                            retry.lock().unwrap().take();
                            *failed.lock().unwrap() = Some(e);
                            break;
                        }
                        Err(e) => {
                            if let Some((delay, status)) =
                                recovery.next(Instant::now(), healthy_frames, &e)
                            {
                                *retry.lock().unwrap() = Some(status);
                                wait_camera(delay, &quit, &pause_usb);
                            } else {
                                retry.lock().unwrap().take();
                                *failed.lock().unwrap() = Some(e);
                                needs_request = true;
                            }
                        }
                    }
                }
            });
            let mut last_frame = Instant::now();
            let mut last_snapshot = Instant::now() - Duration::from_secs(1);
            let mut mesher: Option<(Arc<AtomicBool>, thread::JoinHandle<()>)> = None;
            let mut s = initial;
            let mut mode = Mode::Live;
            let mut sequence = 0;
            let mut fusion = Fusion::new(s.voxel);
            let mut subject_tracker = SubjectTracker::new();
            let mut previous: Option<ColorReference> = None;
            let mut burst = Vec::new();
            let mut burst_start = Instant::now();
            let (mut good, mut rejected) = (0, 0);
            let mut start = Instant::now();
            let mut fps = 0.;
            let mut count = 0;
            let mut last_epoch = 0;
            while !halt.load(Ordering::Relaxed) {
                let epoch = recovery_epoch.load(Ordering::Acquire);
                if epoch != last_epoch {
                    last_epoch = epoch;
                    if mode == Mode::Burst {
                        burst.clear();
                        good = 0;
                        burst_start = Instant::now();
                    }
                }
                while let Ok((next, settings)) = rx.try_recv() {
                    if let Some((cancel, _)) = &mesher {
                        cancel.store(true, Ordering::Relaxed);
                    }
                    sequence += 1;
                    room_request.store(false, Ordering::Release);
                    s = settings;
                    mode = next;
                    auxiliary_ready.store(false, Ordering::Relaxed);
                    input.lock().unwrap().keep_latest_photo();
                    burst_start = Instant::now();
                    burst.clear();
                    if matches!(mode, Mode::Fuse | Mode::Live | Mode::Burst) {
                        fusion = Fusion::new(s.voxel);
                        subject_tracker = SubjectTracker::new();
                        previous = None;
                        room = crate::sections::Room::start(if mode == Mode::Fuse {
                            folder.lock().unwrap().take()
                        } else {
                            None
                        });
                        section_index.store(0, Ordering::Release);
                        good = 0;
                        rejected = 0;
                    }
                }
                let room_requested = room_request.load(Ordering::Acquire);
                let requested_room = room_requested
                    && mode == Mode::Fuse
                    && room.folder.is_some()
                    && previous.is_some()
                    && !s.body
                    && !s.detail;
                if room_requested && !requested_room {
                    room_request.store(false, Ordering::Release);
                }
                if requested_room
                    || hold.load(Ordering::Relaxed)
                    || !use_extra.load(Ordering::Relaxed)
                {
                    suspend_auxiliary(&auxiliary_ready, &input);
                }
                if mode == Mode::Finish {
                    if let Some((_, preview)) = mesher.take() {
                        let _ = preview.join();
                    }
                    staged.lock().unwrap().take();
                    if room.settle(&mut fusion) > 0 {
                        let mut writer = recorder.lock().unwrap();
                        for mut photo in room.take_recovered() {
                            good += 1;
                            rejected -= 1;
                            photo.frame = good;
                            if let Some(writer) = writer.as_mut() {
                                writer.submit_section(photo, room.index);
                            }
                        }
                        section_index.store(room.index, Ordering::Release);
                    }
                    let returns = fusion.revisits;
                    let refinements = fusion.refinements;
                    let skipped_foreground = fusion.skipped_foreground;
                    let position = fusion.position();
                    let forward = fusion.orientation();
                    let mut m = fusion.model();
                    let paths = room.finish(&mut m);
                    let abandoned = room.take_discarded();
                    if let Some(writer) = recorder.lock().unwrap().as_mut() {
                        for photo in abandoned {
                            writer.submit_untracked(
                                photo,
                                "Scan finished during room handoff.".into(),
                            );
                        }
                    }
                    fusion = Fusion::new(s.voxel);
                    let ok = !m.indices.is_empty();
                    mode = if ok { Mode::Review } else { Mode::Live };
                    *out.lock().unwrap() = Some(Update {
                        section: room.index,
                        live_color: None,
                        pending_sections: if paths.is_empty() {
                            room.saved.iter().map(|(_, p)| p.clone()).collect()
                        } else {
                            Vec::new()
                        },
                        sections: paths,
                        section_error: room.error.take(),
                        revisits: returns,
                        refinements,
                        skipped_foreground,
                        live_edges: None,
                        map: None,
                        position,
                        forward,
                        coverage: 0.,
                        sequence,
                        model: ok.then_some(m),
                        mode,
                        good,
                        rejected,
                        message: if ok {
                            "Scan ready".into()
                        } else {
                            "No surface captured. Adjust the range and try again.".into()
                        },
                        fps,
                        center: None,
                        depth_fx: 0.,
                        vertical_span: 0.,
                    });
                    continue;
                }
                if mode == Mode::Review {
                    thread::sleep(Duration::from_millis(15));
                    continue;
                }
                let next = input.lock().unwrap().pop();
                let Some((mut f, raw)) = next else {
                    if last_frame.elapsed() > Duration::from_secs(7) && !sensor.is_finished() {
                        let mut notice = watchdog.lock().unwrap();
                        notice.get_or_insert_with(|| {
                            "Waiting for usable camera frames. Hold still or finish a partial scan.".into()
                        });
                    }
                    thread::sleep(Duration::from_millis(3));
                    continue;
                };
                let auxiliary = raw.is_empty();
                if auxiliary {
                    if mode != Mode::Fuse
                        || (!s.body && !s.detail && previous.is_none())
                        || !auxiliary_ready.load(Ordering::Relaxed)
                        || hold.load(Ordering::Relaxed)
                        || !use_extra.load(Ordering::Relaxed)
                    {
                        continue;
                    }
                } else {
                    if last_frame.elapsed() > Duration::from_secs(7) {
                        watchdog.lock().unwrap().take();
                    }
                    last_frame = Instant::now();
                }
                let initial_good = good;
                let mut distances = [0u16; 121];
                let mut n = 0;
                for y in f.height / 2 - 5..=f.height / 2 + 5 {
                    for x in f.width / 2 - 5..=f.width / 2 + 5 {
                        let d = f.depth[y * f.width + x];
                        if d > 0 {
                            distances[n] = d;
                            n += 1;
                        }
                    }
                }
                distances[..n].sort_unstable();
                let depth_fx = f.fx;
                let vertical_span = f.height as f32 / f.fy;
                let mut center = (n >= 12).then_some(distances[n / 2]);
                let coverage = f
                    .depth
                    .iter()
                    .step_by(8)
                    .filter(|&&d| d >= s.near && d <= s.far)
                    .count() as f32
                    / (f.depth.len() / 8) as f32;
                let mut message = String::new();

                let map = (interactive && matches!(mode, Mode::Live | Mode::Fuse))
                    .then(|| crate::coverage::Map::from_frame(&f, s.near, s.far));
                let mut observation = None;
                let mut live_color = None;
                let mut live_edges = None;
                let model = match if (s.detail && mode == Mode::Burst)
                    || ((s.body || s.detail) && mode == Mode::Fuse)
                {
                    Ok(())
                } else if s.body && mode == Mode::Live {
                    crop(&mut f, s);
                    let mask = body::isolate_handheld(&mut f, s.near, s.far);
                    if mask.is_ok() {
                        center = torso_depth(&f);
                    } else {
                        center = None;
                        f.depth.fill(0);
                    }
                    mask
                } else {
                    process(&mut f, s)
                } {
                    Err(e) => {
                        if mode == Mode::Fuse {
                            suspend_auxiliary(&auxiliary_ready, &input);
                            if auxiliary {
                                continue;
                            }
                        }
                        message = e;
                        rejected += 1;
                        if mode == Mode::Burst {
                            burst.clear();
                            good = 0;
                            if s.body && burst_start.elapsed() >= Duration::from_secs(10) {
                                mode = Mode::Live;
                                message =
                                    "No stable person found. Center your torso and try again."
                                        .into();
                            }
                        }
                        if mode == Mode::Live {
                            Some(fusion::preview(&f, s.near, s.far))
                        } else {
                            None
                        }
                    }
                    Ok(()) => match mode {
                        Mode::Burst => {
                            if interactive && burst.len() + 1 == s.samples() {
                                observation = Some(Arc::new(f.clone()));
                            }
                            burst.push(f);
                            good = burst.len();
                            if good == s.samples() {
                                let result = still(&burst, s);
                                burst.clear();
                                match result {
                                    Ok(m) => {
                                        mode = Mode::Review;
                                        message = "Capture ready".into();
                                        Some(m)
                                    }
                                    Err(e) => {
                                        message = e;
                                        mode = Mode::Live;
                                        None
                                    }
                                }
                            } else {
                                None
                            }
                        }
                        Mode::Fuse if hold.load(Ordering::Relaxed) => {
                            suspend_auxiliary(&auxiliary_ready, &input);
                            if auxiliary {
                                continue;
                            }
                            None
                        }
                        Mode::Fuse => {
                            let mut held_photo = false;
                            let mut result = if requested_room {
                                Err("Waiting for overlapping depth in the new room.".into())
                            } else if s.body || s.detail {
                                let result =
                                    subject_tracker.integrate(&mut fusion, &mut f, s, auxiliary);
                                if s.body {
                                    center = torso_depth(&f);
                                }
                                result
                            } else if auxiliary {
                                fusion.integrate(&f, s.near, s.far)
                            } else {
                                ColorReference::track(previous.as_ref(), &mut fusion, &f, s)
                            };
                            if !s.body
                                && !s.detail
                                && !auxiliary
                                && result.is_err()
                                && previous.is_some()
                            {
                                let switched = room.advance(
                                    &mut fusion,
                                    &f,
                                    s,
                                    requested_room,
                                    Arc::clone(&raw),
                                );
                                held_photo = room.held_photo();
                                if switched {
                                    if let Some((cancel, _)) = &mesher {
                                        cancel.store(true, Ordering::Release);
                                    }
                                    staged.lock().unwrap().take();
                                    accepted_photo.lock().unwrap().take();
                                    section_index.store(room.index, Ordering::Release);
                                    result = Ok(());
                                } else if room.saving() {
                                    result =
                                        Err("Saving the previous room. Keep the new room in view."
                                            .into());
                                }
                                if requested_room && (switched || room.error.is_some()) {
                                    room_request.store(false, Ordering::Release);
                                }
                            }
                            match result {
                                Ok(()) => {
                                    let recovered = room.take_recovered();
                                    if !recovered.is_empty() {
                                        rejected -= recovered.len();
                                        let mut writer = recorder.lock().unwrap();
                                        for mut photo in recovered {
                                            good += 1;
                                            photo.frame = good;
                                            if let Some(writer) = writer.as_mut() {
                                                writer.submit_section(photo, room.index);
                                            }
                                        }
                                    }
                                    good += 1;
                                    if auxiliary {
                                        if record_auxiliary.load(Ordering::Relaxed) {
                                            if let Some(writer) = recorder.lock().unwrap().as_mut()
                                            {
                                                writer.submit_depth(
                                                    crate::photos::Photo {
                                                        frame: good,
                                                        pixels: raw.clone(),
                                                        observation: Arc::new(f),
                                                        position: fusion.position(),
                                                        forward: fusion.orientation(),
                                                        up: fusion.up(),
                                                    },
                                                    room.index,
                                                );
                                            }
                                        }
                                    } else {
                                        room.tracked();
                                        let abandoned = room.take_discarded();
                                        if !abandoned.is_empty() {
                                            if let Some(writer) = recorder.lock().unwrap().as_mut()
                                            {
                                                for photo in abandoned {
                                                    writer.submit_untracked(
                                                        photo,
                                                        "Tracking returned to the previous room."
                                                            .into(),
                                                    );
                                                }
                                            }
                                        }
                                        let frame = Arc::new(f);
                                        if !s.body && !s.detail {
                                            previous =
                                                Some(ColorReference::new(frame.clone(), &fusion));
                                        }
                                        observation = Some(frame);
                                        auxiliary_ready.store(
                                            interactive && hd && use_extra.load(Ordering::Relaxed),
                                            Ordering::Relaxed,
                                        );
                                    }
                                    if interactive
                                        && last_snapshot.elapsed() >= Duration::from_millis(32)
                                        && mesher
                                            .as_ref()
                                            .is_none_or(|(_, task)| task.is_finished())
                                    {
                                        let volume = fusion.snapshot();
                                        let lit = shaded_request.load(Ordering::Relaxed);
                                        let detailed = fine.load(Ordering::Relaxed);
                                        let detail_setting = fine.clone();
                                        let edges_requested = outline.load(Ordering::Relaxed);
                                        let stage = staged.clone();
                                        let section = room.index;
                                        last_snapshot = Instant::now();
                                        let cancel = Arc::new(AtomicBool::new(false));
                                        let cancelled = cancel.clone();
                                        let task = thread::spawn(move || {
                                            let obsolete = || {
                                                cancelled.load(Ordering::Relaxed)
                                                    || detail_setting.load(Ordering::Relaxed)
                                                        != detailed
                                            };
                                            let Some(model) = volume.display_model(
                                                detailed,
                                                edges_requested,
                                                obsolete,
                                            ) else {
                                                return;
                                            };
                                            if model.indices.is_empty() || obsolete() {
                                                return;
                                            }
                                            let edges = if edges_requested {
                                                Arc::new(crate::render::open_edges(&model))
                                            } else {
                                                Arc::default()
                                            };
                                            let bounds = crate::render::bounds(&model);
                                            let shaded = (lit && !obsolete()).then(|| {
                                                Arc::new(crate::render::normals::packed(&model))
                                            });
                                            let mut stage = stage.lock().unwrap();
                                            if !obsolete() {
                                                *stage = Some(Preview {
                                                    bounds,
                                                    shaded,
                                                    section,
                                                    edges,
                                                    sequence,
                                                    accepted: good,
                                                    model,
                                                });
                                            }
                                        });
                                        mesher = Some((cancel, task));
                                    }
                                }
                                Err(e) => {
                                    suspend_auxiliary(&auxiliary_ready, &input);
                                    if auxiliary {
                                        continue;
                                    }
                                    let current = crate::photos::Photo {
                                        frame: 0,
                                        pixels: raw.clone(),
                                        observation: Arc::new(f),
                                        position: [0.; 3],
                                        forward: [0., 0., -1.],
                                        up: [0., 1., 0.],
                                    };
                                    if let Some(writer) = recorder.lock().unwrap().as_mut() {
                                        for photo in room.take_discarded() {
                                            writer.submit_untracked(
                                                photo,
                                                "The new room did not hold tracking.".into(),
                                            );
                                        }
                                        if !held_photo {
                                            writer.submit_untracked(current.clone(), e.clone());
                                        }
                                    } else {
                                        room.take_discarded();
                                    }
                                    if interactive {
                                        live_color = Some(current);
                                    }
                                    rejected += 1;
                                    message = e;
                                }
                            }
                            None
                        }
                        Mode::Live => {
                            if s.body {
                                message = body::framing(&f).unwrap_or_default().to_owned();
                            }
                            let mut edges = Vec::new();
                            let model = fusion::preview_edges(
                                &f,
                                s.near,
                                s.far,
                                (interactive && outline.load(Ordering::Relaxed))
                                    .then_some(&mut edges),
                            );
                            live_edges = interactive.then(|| Arc::new(edges));
                            if interactive && hd {
                                live_color = Some(crate::photos::Photo {
                                    observation: Arc::new(f),
                                    pixels: raw.clone(),
                                    frame: 0,
                                    position: [0.; 3],
                                    forward: [0., 0., -1.],
                                    up: [0., 1., 0.],
                                });
                            }
                            Some(model)
                        }
                        _ => None,
                    },
                };
                count += usize::from(mode != Mode::Fuse || good > initial_good);
                if start.elapsed().as_secs_f32() > 1.0 {
                    fps = count as f32 / start.elapsed().as_secs_f32();
                    count = 0;
                    start = Instant::now();
                }
                if let Some(observation) =
                    observation.filter(|_| matches!(mode, Mode::Review | Mode::Fuse))
                {
                    let photo = crate::photos::Photo {
                        frame: good,
                        up: fusion.up(),
                        observation,
                        position: fusion.position(),
                        forward: fusion.orientation(),
                        pixels: raw,
                    };
                    if mode == Mode::Fuse {
                        if let Some(writer) = recorder.lock().unwrap().as_mut() {
                            writer.submit_section(photo.clone(), room.index);
                        }
                    }
                    let mut matched = accepted_photo.lock().unwrap();
                    photo_section.store(room.index, Ordering::Relaxed);
                    *matched = Some((sequence, photo));
                }
                *out.lock().unwrap() = Some(Update {
                    section: room.index,
                    live_color,
                    sections: Vec::new(),
                    pending_sections: Vec::new(),
                    section_error: room.error.clone(),
                    revisits: fusion.revisits,
                    refinements: fusion.refinements,
                    skipped_foreground: fusion.skipped_foreground,
                    live_edges,
                    map,
                    position: fusion.position(),
                    forward: fusion.orientation(),
                    coverage,
                    sequence,
                    model,
                    mode,
                    good,
                    rejected,
                    message,
                    fps,
                    center,
                    depth_fx,
                    vertical_span,
                });
            }
            // A USB driver can block in teardown after a disconnect. Its thread
            // retains the library and handles until it returns.
            if let Some((cancel, _)) = mesher {
                cancel.store(true, Ordering::Relaxed);
            }
            let wait = Instant::now();
            while !sensor.is_finished() && wait.elapsed() < Duration::from_millis(2400) {
                thread::sleep(Duration::from_millis(10));
            }
            if sensor.is_finished() {
                let _ = sensor.join();
            }
        });
        Self {
            received,
            room_folder,
            section,
            new_room,
            tilt,
            interrupt,
            reopen,
            archive,
            recovering,
            picture,
            matched,
            matched_section,
            preview,
            tx,
            latest,
            error,
            stop,
            paused,
            extra_depth,
            record_depth,
            shading,
            full_preview,
            boundaries,
            thread: Some(worker),
        }
    }
}
pub fn track(
    fusion: &mut Fusion,
    previous: Option<&crate::Frame>,
    frame: &crate::Frame,
    near: u16,
    far: u16,
) -> Result<(), String> {
    track_with_seed(fusion, frame, near, far, |_| {
        previous.and_then(|last| crate::motion::estimate(last, frame))
    })
}

fn track_with_seed(
    fusion: &mut Fusion,
    frame: &Frame,
    near: u16,
    far: u16,
    seed: impl FnOnce(&Fusion) -> Option<[f32; 7]>,
) -> Result<(), String> {
    fusion.integrate(frame, near, far).or_else(|reason| {
        if reason.contains("volume") {
            return Err(reason);
        }
        let Some(seed) = seed(fusion) else {
            return Err(reason);
        };
        fusion.integrate_seeded(frame, near, far, seed)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_usb_retries_past_the_old_limit_and_stops_at_the_deadline() {
        let start = Instant::now();
        let mut retry = RetryWindow::default();
        let absent = "The Kinect camera disconnected from USB.";
        let (delay, message) = retry.next(start, 12, absent).unwrap();
        assert_eq!(delay, Duration::from_secs(1));
        assert!(message.contains("Waiting for the Kinect"));
        for time in [1, 3, 6, 11, 19, 27, 35, 43] {
            assert!(retry
                .next(start + Duration::from_secs(time), 0, absent)
                .is_some());
        }
        let (delay, _) = retry
            .next(start + Duration::from_secs(89), 0, absent)
            .unwrap();
        assert_eq!(delay, Duration::from_secs(1));
        assert!(retry.next(start + RECOVERY_WINDOW, 0, absent).is_none());
    }

    #[test]
    fn only_sustained_frames_replenish_retry_budget_and_fatal_errors_do_not_retry() {
        let now = Instant::now();
        let mut retry = RetryWindow::default();
        let stalled = "Windows camera stopped servicing USB transfers.";
        let (_, message) = retry.next(now, 0, stalled).unwrap();
        assert!(message.contains("Camera stream interrupted"));
        assert!(retry
            .next(now + RECOVERY_WINDOW, HEALTHY_FRAMES - 1, stalled)
            .is_none());
        assert!(retry
            .next(now + RECOVERY_WINDOW, HEALTHY_FRAMES, stalled)
            .is_some());
        assert!(retry
            .next(now, 0, "Incompatible Windows Kinect bridge protocol")
            .is_none());
    }

    #[test]
    fn retry_delay_honors_reconnect_and_shutdown_requests() {
        let quit = AtomicBool::new(false);
        let reconnect = AtomicBool::new(true);
        let start = Instant::now();
        wait_camera(Duration::from_secs(8), &quit, &reconnect);
        assert!(start.elapsed() < Duration::from_secs(1));
        reconnect.store(false, Ordering::Relaxed);
        quit.store(true, Ordering::Relaxed);
        wait_camera(Duration::from_secs(8), &quit, &reconnect);
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    fn sample(id: u16, color: bool) -> Input {
        let rgb = if color { vec![[1, 2, 3]] } else { vec![] };
        let frame = Frame {
            color_uv: Vec::new(),
            width: 1,
            height: 1,
            fx: 1.,
            fy: 1.,
            cx: 0.,
            cy: 0.,
            depth: vec![id],
            rgb: rgb.clone(),
        };
        (frame, Arc::new(rgb))
    }

    #[test]
    fn input_queue_prefers_photos_and_drops_the_oldest_auxiliary_frames() {
        let mut input = InputQueue::default();
        for (id, color) in [(1, true), (2, false), (3, false), (4, true), (5, true)] {
            input.push(sample(id, color), true);
        }
        assert_eq!(input.0.len(), INPUT_CAPACITY);
        assert_eq!(
            input.0.iter().map(|(f, _)| f.depth[0]).collect::<Vec<_>>(),
            [1, 3, 4, 5]
        );
        input.push(sample(6, true), true);
        input.push(sample(7, false), true);
        assert_eq!(
            input.0.iter().map(|(f, _)| f.depth[0]).collect::<Vec<_>>(),
            [1, 4, 5, 6]
        );
        input.push(sample(8, true), false);
        assert_eq!(input.pop().unwrap().0.depth[0], 8);
        assert!(input.pop().is_none());
    }

    #[test]
    fn suspending_auxiliary_work_keeps_photos_and_discards_intermediate_depth() {
        let input = Mutex::new(InputQueue::default());
        let ready = AtomicBool::new(true);
        {
            let mut queue = input.lock().unwrap();
            for (id, color) in [(1, true), (2, false), (3, true), (4, false)] {
                queue.push(sample(id, color), true);
            }
        }
        suspend_auxiliary(&ready, &input);
        assert!(!ready.load(Ordering::Relaxed));
        let mut queue = input.lock().unwrap();
        assert_eq!(
            queue.0.iter().map(|(f, _)| f.depth[0]).collect::<Vec<_>>(),
            [1, 3]
        );
        queue.keep_latest_photo();
        assert_eq!(queue.pop().unwrap().0.depth[0], 3);
        assert!(queue.pop().is_none());
    }

    #[test]
    fn color_recovery_seed_uses_the_latest_depth_pose() {
        let first = (Vec3::new(1., 2., 3.), Quat::from_rotation_y(0.35));
        let latest = (Vec3::new(0.9, 2.1, 3.15), Quat::from_rotation_z(0.18));
        let color_rotation = Quat::from_rotation_x(-0.27);
        let seed_translation = Vec3::new(0.05, 0.02, -0.06);
        let rotated = rebase_color_seed(
            [
                seed_translation.x,
                seed_translation.y,
                seed_translation.z,
                color_rotation.x,
                color_rotation.y,
                color_rotation.z,
                color_rotation.w,
            ],
            first,
            latest,
        );
        let test_point = Vec3::new(0.1, 0.2, -1.1);
        let world_from_color = first.0 + first.1 * (seed_translation + color_rotation * test_point);
        let [x, y, z, qx, qy, qz, qw] = rotated;
        let world_from_latest = latest.0
            + latest.1 * (Vec3::new(x, y, z) + Quat::from_xyzw(qx, qy, qz, qw) * test_point);
        assert!(world_from_color.distance(world_from_latest) < 1e-6);
    }

    #[test]
    fn rejects_moving_edges() {
        let mut frames = Vec::new();
        for i in 0..9 {
            frames.push(Frame {
                color_uv: Vec::new(),
                width: 2,
                height: 1,
                fx: 1.,
                fy: 1.,
                cx: 0.,
                cy: 0.,
                depth: vec![
                    if i == 8 { 3000 } else { 1000 },
                    if i < 4 { 800 } else { 0 },
                ],
                rgb: vec![],
            })
        }
        assert_eq!(median(&frames).depth, [1000, 0]);
    }
}
