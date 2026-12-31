use crate::{
    body, freenect,
    fusion::{self, Fusion, Model},
    Frame,
};
use std::{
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
    pub sections: Vec<std::path::PathBuf>,
    pub section_error: Option<String>,
    pub live_color: Option<crate::photos::Photo>,
    pub revisits: usize,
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
}
type Slot<T> = Arc<Mutex<Option<T>>>;
pub struct Preview {
    pub edges: Arc<Vec<u32>>,
    pub sequence: u64,
    pub accepted: usize,
    pub model: Model,
}
type TiltRequest = (i32, Sender<Result<f32, String>>);
pub struct Camera {
    pub room_folder: Slot<std::path::PathBuf>,
    pub section: Arc<AtomicUsize>,
    pub received: Arc<AtomicUsize>,
    tilt: Sender<TiltRequest>,
    interrupt: Arc<AtomicBool>,
    pub archive: Slot<crate::archive::Archive>,
    pub recovering: Slot<String>,
    pub picture: Slot<crate::photos::Pixels>,
    pub matched: Slot<(u64, crate::photos::Photo)>,
    pub preview: Slot<Preview>,
    pub tx: Sender<(Mode, Settings)>,
    pub latest: Arc<Mutex<Option<Update>>>,
    pub error: Arc<Mutex<Option<String>>>,
    pub paused: Arc<AtomicBool>,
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
pub fn process(f: &mut Frame, s: Settings) -> Result<(), String> {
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
    if s.detail {
        crate::detail::isolate(f, s.near, s.far)?;
    }
    if s.body {
        body::isolate(f, s.near, s.far)?;
    }
    Ok(())
}
impl Camera {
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
        let preview = Arc::new(Mutex::new(None));
        let staged = preview.clone();
        let (tx, rx) = mpsc::channel();
        let latest = Arc::new(Mutex::new(None));
        let error = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (halt, out, err) = (stop.clone(), latest.clone(), error.clone());
        let paused = Arc::new(AtomicBool::new(false));
        let full_preview = Arc::new(AtomicBool::new(false));
        let fine = full_preview.clone();
        let boundaries = Arc::new(AtomicBool::new(false));
        let outline = boundaries.clone();
        let hold = paused.clone();
        let (tilt, requests) = mpsc::channel::<TiltRequest>();
        let interrupt = Arc::new(AtomicBool::new(false));
        let pause_usb = interrupt.clone();
        let received = Arc::new(AtomicUsize::new(0));
        let counter = received.clone();
        let room_folder: Slot<std::path::PathBuf> = Arc::default();
        let folder = room_folder.clone();
        let section = Arc::new(AtomicUsize::new(0));
        let section_index = section.clone();
        let worker = thread::spawn(move || {
            let mut room = crate::sections::Room::default();
            let input = Arc::new(Mutex::new(None));
            let buffer = input.clone();
            let quit = halt.clone();
            let failed = err.clone();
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
                                *buffer.lock().unwrap() = Some((f, raw));
                            }
                            Err(error) => {
                                *failed.lock().unwrap() = Some(error);
                                return;
                            }
                        }
                    }
                    return;
                }
                let mut attempt = 0;
                loop {
                    if quit.load(Ordering::SeqCst) {
                        break;
                    }
                    if pause_usb.swap(false, Ordering::SeqCst) {
                        if quit.load(Ordering::SeqCst) {
                            break;
                        }
                        if let Ok((target, reply)) = requests.try_recv() {
                            *retry.lock().unwrap() =
                                Some("Camera paused while the head settles.".into());
                            buffer.lock().unwrap().take();
                            let result = crate::motor::set(target);
                            thread::sleep(Duration::from_millis(750));
                            let _ = reply.send(result);
                            attempt = 0;
                            continue;
                        }
                    }
                    let mut healthy_frames = 0;
                    let receive = |f: Frame, rgb: Vec<[u8; 3]>| {
                        healthy_frames += 1;
                        counter.fetch_add(1, Ordering::Relaxed);
                        retry.lock().unwrap().take();
                        let raw = Arc::new(rgb);
                        if interactive {
                            *photo.lock().unwrap() = Some(raw.clone());
                        }
                        *buffer.lock().unwrap() = Some((f, raw));
                    };
                    #[cfg(windows)]
                    let result = if interactive {
                        crate::bridge::stream(&pause_usb, hd, receive)
                    } else if hd {
                        freenect::stream_hd(&pause_usb, receive)
                    } else {
                        freenect::stream_photos(&pause_usb, receive)
                    };
                    #[cfg(not(windows))]
                    let result = if hd {
                        freenect::stream_hd(&pause_usb, receive)
                    } else {
                        freenect::stream_photos(&pause_usb, receive)
                    };
                    if pause_usb.load(Ordering::SeqCst) {
                        continue;
                    }
                    // The hub and motor can take several seconds to re-enumerate.
                    // Require sustained good data before granting a fresh retry budget.
                    if healthy_frames >= 60 {
                        attempt = 0;
                    }
                    if let Err(error) = &result {
                        if let Some(writer) = monitor.lock().unwrap().as_ref() {
                            writer.stream_error(error);
                        }
                    }
                    let delays = [8, 15, 25, 35, 50];
                    match result {
                        Ok(()) => break,
                        Err(e) if attempt >= delays.len() || !interactive => {
                            retry.lock().unwrap().take();
                            *failed.lock().unwrap() = Some(e);
                            break;
                        }
                        Err(e) => {
                            *retry.lock().unwrap() = Some(format!(
                                "Reopening camera ({} of {}). Hold still. {e}",
                                attempt + 1,
                                delays.len()
                            ));
                            let delay = delays[attempt];
                            attempt += 1;
                            for _ in 0..delay {
                                if quit.load(Ordering::Relaxed) {
                                    break;
                                }
                                thread::sleep(Duration::from_millis(100));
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
            let mut previous: Option<Arc<crate::Frame>> = None;
            let mut burst = Vec::new();
            let mut burst_start = Instant::now();
            let (mut good, mut rejected) = (0, 0);
            let mut start = Instant::now();
            let mut fps = 0.;
            let mut count = 0;
            while !halt.load(Ordering::Relaxed) {
                while let Ok((next, settings)) = rx.try_recv() {
                    if let Some((cancel, _)) = &mesher {
                        cancel.store(true, Ordering::Relaxed);
                    }
                    sequence += 1;
                    s = settings;
                    mode = next;
                    burst_start = Instant::now();
                    burst.clear();
                    if matches!(mode, Mode::Fuse | Mode::Live | Mode::Burst) {
                        fusion = Fusion::new(s.voxel);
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
                if mode == Mode::Finish {
                    if let Some((_, preview)) = mesher.take() {
                        let _ = preview.join();
                    }
                    staged.lock().unwrap().take();
                    let returns = fusion.revisits;
                    let mut m = fusion.model();
                    let paths = room.finish(&mut m);
                    fusion = Fusion::new(s.voxel);
                    let ok = !m.indices.is_empty();
                    mode = if ok { Mode::Review } else { Mode::Live };
                    *out.lock().unwrap() = Some(Update {
                        live_color: None,
                        sections: paths,
                        section_error: room.error.take(),
                        revisits: returns,
                        skipped_foreground: fusion.skipped_foreground,
                        live_edges: None,
                        map: None,
                        position: fusion.position(),
                        forward: fusion.orientation(),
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
                    });
                    continue;
                }
                if mode == Mode::Review {
                    thread::sleep(Duration::from_millis(15));
                    continue;
                }
                let next = input.lock().unwrap().take();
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
                last_frame = Instant::now();
                count += 1;
                if start.elapsed().as_secs_f32() > 1.0 {
                    fps = count as f32 / start.elapsed().as_secs_f32();
                    count = 0;
                    start = Instant::now();
                }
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
                let center = (n >= 12).then_some(distances[n / 2]);
                let coverage = f
                    .depth
                    .iter()
                    .step_by(8)
                    .filter(|&&d| d >= s.near && d <= s.far)
                    .count() as f32
                    / (f.depth.len() / 8) as f32;
                let mut message = String::new();

                let mut map = None;
                let mut observation = None;
                let mut live_color = None;
                let mut live_edges = None;
                let model = match if s.detail && mode == Mode::Burst {
                    Ok(())
                } else {
                    process(&mut f, s)
                } {
                    Err(e) => {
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
                    Ok(()) => {
                        if interactive && matches!(mode, Mode::Live | Mode::Fuse) {
                            map = Some(crate::coverage::Map::from_frame(&f, s.near, s.far));
                        }
                        match mode {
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
                            Mode::Fuse if hold.load(Ordering::Relaxed) => None,
                            Mode::Fuse => {
                                let mut result =
                                    track(&mut fusion, previous.as_deref(), &f, s.near, s.far);
                                if result.is_err()
                                    && previous.is_some()
                                    && room.resume(&mut fusion, &f, s)
                                {
                                    if let Some((cancel, _)) = &mesher {
                                        cancel.store(true, Ordering::Release);
                                    }
                                    staged.lock().unwrap().take();
                                    accepted_photo.lock().unwrap().take();
                                    section_index.store(room.index, Ordering::Release);
                                    result = Ok(());
                                }
                                match result {
                                    Ok(()) => {
                                        room.tracked();
                                        good += 1;
                                        observation = Some(Arc::new(f));
                                        previous.clone_from(&observation);
                                        if interactive
                                            && last_snapshot.elapsed() >= Duration::from_millis(32)
                                            && mesher
                                                .as_ref()
                                                .is_none_or(|(_, task)| task.is_finished())
                                        {
                                            let volume = fusion.snapshot();
                                            let detailed = fine.load(Ordering::Relaxed);
                                            let detail_setting = fine.clone();
                                            let edges_requested = outline.load(Ordering::Relaxed);
                                            let stage = staged.clone();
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
                                                let mut stage = stage.lock().unwrap();
                                                if !obsolete() {
                                                    *stage = Some(Preview {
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
                                        let current = crate::photos::Photo {
                                            frame: 0,
                                            pixels: raw.clone(),
                                            observation: Arc::new(f),
                                            position: [0.; 3],
                                            forward: [0., 0., -1.],
                                            up: [0., 1., 0.],
                                        };
                                        if let Some(writer) = recorder.lock().unwrap().as_mut() {
                                            writer.submit_untracked(current.clone(), e.clone());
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
                        }
                    }
                };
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
                    *accepted_photo.lock().unwrap() = Some((sequence, photo));
                }
                *out.lock().unwrap() = Some(Update {
                    live_color,
                    sections: Vec::new(),
                    section_error: room.error.clone(),
                    revisits: fusion.revisits,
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
            tilt,
            interrupt,
            archive,
            recovering,
            picture,
            matched,
            preview,
            tx,
            latest,
            error,
            stop,
            paused,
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
    fusion.integrate(frame, near, far).or_else(|reason| {
        if reason.contains("volume") {
            return Err(reason);
        }
        let Some(seed) = previous.and_then(|last| crate::motion::estimate(last, frame)) else {
            return Err(reason);
        };
        fusion.integrate_seeded(frame, near, far, seed)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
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
