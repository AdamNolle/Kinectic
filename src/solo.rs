//! Timed, independent body views from a stationary Kinect base.
use crate::{capture::Settings, Frame};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

const DIRECTIONS: usize = 8;
const DEPARTURE: &str = "Solo scan canceled.";
const MAX_START: f32 = 11.;
const WARMUP: usize = 2;
const SAMPLES: usize = 5;
const CAPTURE_LIMIT: Duration = Duration::from_secs(7);

pub struct Task {
    pub status: Arc<Mutex<String>>,
    pub cancel: Arc<AtomicBool>,
    pub worker: thread::JoinHandle<Result<Session, String>>,
}

pub struct Session {
    pub folder: PathBuf,
    pub views: Vec<View>,
}

pub struct View {
    pub path: PathBuf,
    pub direction: usize,
    pub target_deg: i32,
    pub measured_deg: f32,
    pub frame: Frame,
}

impl Task {
    pub fn start(mut settings: Settings, confirmed: bool) -> Result<Self, String> {
        if !confirmed {
            return Err("Confirm the Kinect is on a stable base with a clear head, loose cable, and room to turn.".into());
        }
        if settings.near < 500 || settings.far > 4500 || settings.near >= settings.far {
            return Err("Choose a valid person depth range between 0.5 and 4.5 m.".into());
        }
        settings.crop = 100;
        settings.body = true;
        settings.detail = false;
        let status = Arc::new(Mutex::new("Checking starting tilt…".into()));
        let cancel = Arc::new(AtomicBool::new(false));
        let (progress, stop) = (status.clone(), cancel.clone());
        let worker = thread::Builder::new()
            .name("solo-body-sweep".into())
            .spawn(move || {
                let progress = |message| *progress.lock().unwrap() = message;
                record(settings, &stop, &progress)
            })
            .map_err(|error| format!("Could not start solo scan: {error}"))?;
        Ok(Self {
            status,
            cancel,
            worker,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tilt {
    Center,
    Up,
    Down,
}

impl Tilt {
    fn target(self, start: i32) -> i32 {
        start
            + match self {
                Self::Center => 0,
                Self::Up => 4,
                Self::Down => -4,
            }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Center => "center",
            Self::Up => "up",
            Self::Down => "down",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Framing {
    Ready { top: usize, bottom: usize },
    Head,
    Feet,
    Partial,
}

fn framing(frame: &Frame) -> Framing {
    let (w, h) = (frame.width, frame.height);
    if w < 8 || h < 8 || w.checked_mul(h) != Some(frame.depth.len()) {
        return Framing::Partial;
    }
    let Some(first) = frame.depth.iter().position(|&depth| depth != 0) else {
        return Framing::Partial;
    };
    let last = frame.depth.iter().rposition(|&depth| depth != 0).unwrap();
    let top = first / w;
    let bottom = h - 1 - last / w;
    let margin = (h / 60).max(4);
    let side = (w / 80).max(3);
    let (mut left, mut right) = (w, 0);
    for row in frame.depth[top * w..(last / w + 1) * w].chunks_exact(w) {
        if let Some(front) = row.iter().position(|&depth| depth != 0) {
            left = left.min(front);
            right = right.max(row.iter().rposition(|&depth| depth != 0).unwrap());
        }
    }
    if left < side || right >= w - side || (left + right).abs_diff(w) > 2 * w / 5 {
        return Framing::Partial;
    }
    match (top < margin, bottom < margin) {
        (true, true) => Framing::Partial,
        (true, false) => Framing::Head,
        (false, true) => Framing::Feet,
        (false, false) if h - top - bottom >= h / 3 => Framing::Ready { top, bottom },
        _ => Framing::Partial,
    }
}

fn detail_tilt(frame: &Frame, framing: Framing, direction: usize) -> Option<Tilt> {
    let Framing::Ready { top, bottom } = framing else {
        return None;
    };
    if !direction.is_multiple_of(2) {
        return None;
    }
    // Four degrees moves a VGA subject by roughly 40px. Only collect an
    // extra angle when the new framing is expected to keep the full person.
    let required = (frame.fy * 4_f32.to_radians().tan()).ceil() as usize + frame.height / 40;
    let preferred = if direction.is_multiple_of(4) {
        Tilt::Up
    } else {
        Tilt::Down
    };
    let enough = |tilt| match tilt {
        Tilt::Up => bottom > required,
        Tilt::Down => top > required,
        Tilt::Center => false,
    };
    [
        preferred,
        if preferred == Tilt::Up {
            Tilt::Down
        } else {
            Tilt::Up
        },
    ]
    .into_iter()
    .find(|&tilt| enough(tilt))
}

fn stable(previous: &Frame, current: &Frame) -> bool {
    let mut observed = 0;
    let mut shared = 0;
    let mut matching = 0;
    for (&a, &b) in previous.depth.iter().zip(&current.depth).step_by(11) {
        observed += usize::from(a != 0 || b != 0);
        shared += usize::from(a != 0 && b != 0);
        matching += usize::from(a != 0 && b != 0 && a.abs_diff(b) <= 25 + a / 150);
    }
    observed >= 40 && shared * 100 >= observed * 83 && matching * 100 >= shared * 88
}

#[derive(Default)]
struct Samples {
    skip: usize,
    frames: Vec<Frame>,
    framing: Option<Framing>,
    reason: String,
}

impl Samples {
    fn push(&mut self, mut frame: Frame, settings: Settings) -> bool {
        if self.skip < WARMUP {
            self.skip += 1;
            return false;
        }
        if let Err(error) = crate::body::isolate_handheld(&mut frame, settings.near, settings.far) {
            self.frames.clear();
            self.reason = error;
            return false;
        }
        let state = framing(&frame);
        let ready = matches!(state, Framing::Ready { .. });
        if self
            .frames
            .first()
            .is_some_and(|first| !stable(first, &frame))
            || self.frames.last().is_some_and(|last| !stable(last, &frame))
            || self.framing.is_some_and(|last| {
                if ready {
                    !matches!(last, Framing::Ready { .. })
                } else {
                    last != state
                }
            })
        {
            self.frames.clear();
        }
        self.framing = Some(state);
        self.reason = if ready {
            "Hold the pose without moving.".into()
        } else {
            "Keep your whole body in frame.".into()
        };
        for (depth, rgb) in frame.depth.iter().zip(&mut frame.rgb) {
            if *depth == 0 {
                *rgb = [0; 3];
            }
        }
        frame.color_uv = Vec::new();
        self.frames.push(frame);
        self.frames.len() >= SAMPLES
    }

    fn finish(self) -> Capture {
        if self.frames.len() < SAMPLES {
            let reason = if self.reason.is_empty() {
                "No synchronized HD color and depth frames.".into()
            } else {
                self.reason
            };
            return Capture::Missed(None, reason);
        }
        let mut frame = crate::capture::median(&self.frames);
        for (depth, rgb) in frame.depth.iter().zip(&mut frame.rgb) {
            if *depth == 0 {
                *rgb = [0; 3];
            }
        }
        match framing(&frame) {
            state @ Framing::Ready { .. } => Capture::Ready(frame, state),
            Framing::Head => Capture::Missed(Some(Tilt::Up), "Head is clipped.".into()),
            Framing::Feet => Capture::Missed(Some(Tilt::Down), "Feet are clipped.".into()),
            Framing::Partial => {
                Capture::Missed(None, "Step back and keep your whole body in view.".into())
            }
        }
    }
}

enum Capture {
    Ready(Frame, Framing),
    Missed(Option<Tilt>, String),
}

fn capture(settings: Settings, cancel: &AtomicBool) -> Result<Capture, String> {
    let stop = AtomicBool::new(false);
    let (finished, done) = std::sync::mpsc::channel();
    let mut samples = Samples::default();
    let result = thread::scope(|scope| {
        let stop = &stop;
        scope.spawn(move || {
            let start = Instant::now();
            while !cancel.load(Ordering::Relaxed) && start.elapsed() < CAPTURE_LIMIT {
                match done.recv_timeout(Duration::from_millis(50)) {
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    _ => return,
                }
            }
            stop.store(true, Ordering::Relaxed);
        });
        let result = crate::freenect::stream_interactive(stop, true, |frame, raw| {
            if !raw.is_empty() && samples.push(frame, settings) {
                stop.store(true, Ordering::Relaxed);
            }
        });
        let _ = finished.send(());
        result
    });
    check_cancel(cancel)?;
    result?;
    Ok(samples.finish())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cue {
    Turn,
    Hold,
    Done,
    Retry,
}

impl Cue {
    fn beats(self) -> &'static [(u32, u32)] {
        match self {
            Self::Turn => &[(460, 165), (920, 205)],
            Self::Hold => &[(1140, 260)],
            Self::Done => &[(620, 200)],
            Self::Retry => &[(340, 130), (340, 130), (340, 150)],
        }
    }
}

#[derive(Default)]
struct Audio {
    #[cfg(not(windows))]
    backend: Option<&'static str>,
}

impl Audio {
    #[cfg(windows)]
    fn play(&mut self, sound: Cue, cancel: &AtomicBool) -> Result<(), String> {
        #[link(name = "kernel32")]
        extern "system" {
            fn Beep(freq: u32, millis: u32) -> i32;
        }
        for (i, &(frequency, length)) in sound.beats().iter().enumerate() {
            check_cancel(cancel)?;
            if i > 0 {
                wait_for(cancel, Duration::from_millis(85))?;
            }
            if unsafe { Beep(frequency, length) } == 0 {
                return Err("Could not play the solo scan cue in Windows.".into());
            }
        }
        Ok(())
    }

    #[cfg(not(windows))]
    fn play(&mut self, sound: Cue, cancel: &AtomicBool) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        const PLAYERS: &[&str] = &["/usr/bin/afplay"];
        #[cfg(not(target_os = "macos"))]
        const PLAYERS: &[&str] = &["pw-play", "paplay", "aplay"];
        let mut wave = tempfile::Builder::new()
            .prefix("kinectic-cue-")
            .suffix(".wav")
            .tempfile()
            .map_err(|error| format!("Prepare solo scan cue: {error}"))?;
        wave.write_all(&cue_wave(sound))
            .and_then(|()| wave.as_file_mut().flush())
            .map_err(|error| format!("Prepare solo scan cue: {error}"))?;
        let previous = self.backend.take();
        for backend in previous.into_iter().chain(
            PLAYERS
                .iter()
                .copied()
                .filter(|path| Some(*path) != previous),
        ) {
            check_cancel(cancel)?;
            if play_wave(backend, wave.path(), cancel) {
                self.backend = Some(backend);
                return Ok(());
            }
        }
        check_cancel(cancel)?;
        Err(format!(
            "Could not play solo scan cues. Check audio output and an available player ({}).",
            PLAYERS.join(", ")
        ))
    }
}

#[cfg(any(not(windows), test))]
fn cue_wave(sound: Cue) -> Vec<u8> {
    const RATE: u32 = 24_000;
    let beats = sound.beats();
    let count = beats.iter().map(|(_, ms)| ms).sum::<u32>() + (beats.len() as u32 - 1) * 85;
    let bytes = count * (RATE / 1000) * 2;
    let mut wav = Vec::with_capacity(44 + bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&(RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2_u16.to_le_bytes());
    wav.extend_from_slice(&16_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&bytes.to_le_bytes());
    for (i, &(frequency, millis)) in beats.iter().enumerate() {
        if i != 0 {
            wav.resize(wav.len() + (85 * RATE / 1000 * 2) as usize, 0);
        }
        let samples = millis * RATE / 1000;
        for n in 0..samples {
            // Taper each edge to keep the onset and release from clicking.
            let amplitude = (n.min(samples - 1 - n) as f32 / (RATE as f32 * 0.008)).min(1.);
            let phase = std::f32::consts::TAU * n as f32 * frequency as f32 / RATE as f32;
            wav.extend_from_slice(&((amplitude * phase.sin() * 8500.) as i16).to_le_bytes());
        }
    }
    wav
}

#[cfg(not(windows))]
fn play_wave(backend: &str, path: &Path, cancel: &AtomicBool) -> bool {
    use std::process::{Command, Stdio};
    let Ok(mut child) = Command::new(backend)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let started = Instant::now();
    while !cancel.load(Ordering::Relaxed) && started.elapsed() < Duration::from_secs(2) {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err(DEPARTURE.into())
    } else {
        Ok(())
    }
}

fn wait_for(cancel: &AtomicBool, time: Duration) -> Result<(), String> {
    let start = Instant::now();
    while let Some(remaining) = time.checked_sub(start.elapsed()) {
        check_cancel(cancel)?;
        thread::sleep(remaining.min(Duration::from_millis(50)));
    }
    check_cancel(cancel)
}

fn verify_angle(target: i32, measured: f32) -> Result<(), String> {
    if measured.is_finite() && (measured - target as f32).abs() <= 1.1 {
        Ok(())
    } else {
        Err(format!(
            "Kinect did not confirm {target:+}° (read {measured:+.1}°)."
        ))
    }
}

trait Device {
    fn countdown(&mut self, seconds: u64, message: &str) -> Result<(), String>;
    fn announce(&mut self, message: String);
    fn sound(&mut self, cue: Cue) -> Result<(), String>;
    fn tilt(&mut self, target: i32, restoring: bool) -> Result<f32, String>;
    fn frame(&mut self) -> Result<Capture, String>;
    fn save(
        &mut self,
        view: usize,
        tilt: Tilt,
        target: i32,
        angle: f32,
        frame: Frame,
    ) -> Result<(), String>;
}

fn sequence(start: f32, cancel: &AtomicBool, device: &mut impl Device) -> Result<(), String> {
    if !start.is_finite() || start.abs() > MAX_START {
        return Err("Level the Kinect to within 11° before starting the solo scan.".into());
    }
    let home = start.round() as i32;
    let mut current = home;
    let mut moved = false;
    let mut saved = 0;
    let mut last_miss = String::new();
    let result = (|| {
        device.countdown(12, "Face the Kinect. Get your head and feet in frame")?;
        for direction in 0..DIRECTIONS {
            check_cancel(cancel)?;
            if direction > 0 {
                device.announce(format!(
                    "View {} of {DIRECTIONS}. Turn right 45° now.",
                    direction + 1
                ));
                device.sound(Cue::Turn)?;
                device.countdown(4, "Finish turning, then hold for the high tone")?;
            }
            device.sound(Cue::Hold)?;
            let mut next = Some(Tilt::Center);
            let mut first = true;
            while let Some(tilt) = next.take() {
                check_cancel(cancel)?;
                let target = tilt.target(home);
                device.announce(format!(
                    "View {} of {DIRECTIONS} · Hold still · {} angle",
                    direction + 1,
                    tilt.name()
                ));
                let measured = if current == target {
                    if target == home && !moved {
                        start
                    } else {
                        device.tilt(target, false)?
                    }
                } else {
                    // A command can move the head even if readback fails.
                    moved = true;
                    device.tilt(target, false)?
                };
                verify_angle(target, measured)?;
                current = target;
                check_cancel(cancel)?;
                match device.frame()? {
                    Capture::Ready(frame, outline) => {
                        if first {
                            next = detail_tilt(&frame, outline, direction);
                        }
                        device.save(direction, tilt, target, measured, frame)?;
                        saved += 1;
                    }
                    Capture::Missed(correction, issue) => {
                        if first {
                            last_miss = issue;
                            next = correction;
                            device.announce(format!("View {}: {}", direction + 1, last_miss));
                            device.sound(Cue::Retry)?;
                        }
                    }
                }
                first = false;
            }
            device.sound(Cue::Done)?;
        }
        if saved == 0 {
            return Err(format!("No full body views could be saved. {last_miss}"));
        }
        Ok(())
    })();
    if moved {
        device.announce(format!("Returning the Kinect to {home:+}°…"));
        let restored = device.tilt(home, true).and_then(|measured| {
            verify_angle(home, measured)?;
            if (measured - start).abs() <= 1.1 {
                Ok(())
            } else {
                Err(format!(
                    "Started at {start:+.1}°; returned to {measured:+.1}°."
                ))
            }
        });
        if let Err(error) = restored {
            let previous = result
                .err()
                .map_or_else(String::new, |error| format!("{error} "));
            return Err(format!(
                "{previous}Could not confirm return to {home:+}°. {error}"
            ));
        }
    }
    result
}

struct Kinect<'a> {
    audio: Audio,
    settings: Settings,
    cancel: &'a AtomicBool,
    progress: &'a dyn Fn(String),
    session: Session,
}

impl Device for Kinect<'_> {
    fn countdown(&mut self, seconds: u64, message: &str) -> Result<(), String> {
        for left in (1..=seconds).rev() {
            self.announce(format!("{message} · {left}s"));
            wait_for(self.cancel, Duration::from_secs(1))?;
        }
        Ok(())
    }

    fn announce(&mut self, message: String) {
        (self.progress)(message);
    }

    fn sound(&mut self, sound: Cue) -> Result<(), String> {
        self.audio.play(sound, self.cancel)
    }

    fn tilt(&mut self, target: i32, restoring: bool) -> Result<f32, String> {
        if restoring {
            crate::motor::restore(target)
        } else {
            let measured = crate::motor::set(target)?;
            wait_for(self.cancel, Duration::from_millis(350))?;
            Ok(measured)
        }
    }

    fn frame(&mut self) -> Result<Capture, String> {
        capture(self.settings, self.cancel)
    }

    fn save(
        &mut self,
        direction: usize,
        tilt: Tilt,
        target_deg: i32,
        measured_deg: f32,
        frame: Frame,
    ) -> Result<(), String> {
        check_cancel(self.cancel)?;
        let name = format!(
            "{:02}-{:03}-{}.ply",
            direction + 1,
            direction * 45,
            tilt.name()
        );
        let path = self.session.folder.join(&name);
        let model = crate::fusion::preview(&frame, self.settings.near, self.settings.far);
        if model.indices.is_empty() {
            return Err("The isolated view did not contain a stable surface.".into());
        }
        crate::export::save_new(&path, &model).map_err(|error| format!("Save {name}: {error}"))?;
        self.session.views.push(View {
            path,
            direction,
            target_deg,
            measured_deg,
            frame,
        });
        manifest(&self.session, false)
    }
}

fn manifest(session: &Session, complete: bool) -> Result<(), String> {
    let list: Vec<_> = session
        .views
        .iter()
        .map(|view| {
            serde_json::json!({
                "file": view.path.file_name().and_then(|name| name.to_str()),
                "direction": view.direction,
                "requested_turn_right_deg": view.direction * 45,
                "motor_target_deg": view.target_deg,
                "motor_readback_deg": view.measured_deg,
            })
        })
        .collect();
    let value = serde_json::json!({
        "sequence_complete": complete,
        "requested_directions": DIRECTIONS,
        "missing_directions": (0..DIRECTIONS).filter(|&i| !session.views.iter().any(|view| view.direction == i)).collect::<Vec<_>>(),
        "units": "meters",
        "independent_camera_coordinates": true,
        "turn_verified": false,
        "views": list,
    });
    let mut temporary =
        tempfile::NamedTempFile::new_in(&session.folder).map_err(|e| e.to_string())?;
    serde_json::to_writer_pretty(&mut temporary, &value).map_err(|e| e.to_string())?;
    temporary.flush().map_err(|e| e.to_string())?;
    temporary
        .persist(session.folder.join("solo.json"))
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn record(
    settings: Settings,
    cancel: &AtomicBool,
    progress: &dyn Fn(String),
) -> Result<Session, String> {
    check_cancel(cancel)?;
    let start = crate::motor::read()?;
    let parent = crate::library::sessions();
    let folder = session_folder(&parent)?;
    let mut device = Kinect {
        audio: Audio::default(),
        settings,
        cancel,
        progress,
        session: Session {
            folder,
            views: Vec::new(),
        },
    };
    sequence(start, cancel, &mut device)
        .and_then(|()| manifest(&device.session, true))
        .map_err(|error| {
            format!(
                "{error} Saved views, if any, are in {}.",
                device.session.folder.display()
            )
        })?;
    Ok(device.session)
}

fn session_folder(parent: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    tempfile::Builder::new()
        .prefix("Solo-Person-")
        .tempdir_in(parent)
        .map(|dir| dir.keep())
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Mock<'a> {
        cancel: &'a AtomicBool,
        captures: usize,
        motions: Vec<(i32, bool)>,
        cues: Vec<Cue>,
        captures_saved: Vec<(usize, Tilt)>,
        issue: Option<(usize, &'static str)>,
        cancel_on_up: bool,
        bad_readback: bool,
        bad_restore: bool,
        failed_cue: Option<Cue>,
    }

    impl<'a> Mock<'a> {
        fn new(cancel: &'a AtomicBool) -> Self {
            Self {
                cancel,
                captures: 0,
                motions: Vec::new(),
                cues: Vec::new(),
                captures_saved: Vec::new(),
                issue: None,
                cancel_on_up: false,
                bad_readback: false,
                bad_restore: false,
                failed_cue: None,
            }
        }
    }

    impl Device for Mock<'_> {
        fn countdown(&mut self, seconds: u64, _: &str) -> Result<(), String> {
            if seconds == 12 {
                assert!(self.motions.is_empty());
                assert!(self.cues.is_empty());
            }
            check_cancel(self.cancel)
        }

        fn announce(&mut self, _: String) {}

        fn sound(&mut self, cue: Cue) -> Result<(), String> {
            self.cues.push(cue);
            if self.failed_cue == Some(cue) {
                Err("Audio output failed.".into())
            } else {
                Ok(())
            }
        }

        fn tilt(&mut self, target: i32, restoring: bool) -> Result<f32, String> {
            self.motions.push((target, restoring));
            if target == 4 && self.cancel_on_up {
                self.cancel.store(true, Ordering::Relaxed);
            }
            if restoring && self.bad_restore {
                return Err("USB motor missing".into());
            }
            Ok(if target == 4 && self.bad_readback {
                0.
            } else {
                target as f32
            })
        }

        fn frame(&mut self) -> Result<Capture, String> {
            let index = self.captures;
            self.captures += 1;
            match self
                .issue
                .filter(|&(step, _)| step == index)
                .map(|(_, message)| message)
            {
                Some("clip") => Ok(Capture::Missed(Some(Tilt::Up), "Head clipped.".into())),
                Some(message) => Err(message.into()),
                _ => Ok(Capture::Ready(
                    frame(30, 70, 1500),
                    Framing::Ready {
                        top: 30,
                        bottom: 29,
                    },
                )),
            }
        }

        fn save(
            &mut self,
            view: usize,
            tilt: Tilt,
            _: i32,
            _: f32,
            _: Frame,
        ) -> Result<(), String> {
            self.captures_saved.push((view, tilt));
            Ok(())
        }
    }

    fn frame(top: usize, bottom: usize, distance: u16) -> Frame {
        let width = 90;
        let height = 100;
        let mut depth = vec![0; width * height];
        for y in top..=bottom {
            depth[y * width + 24..y * width + 65].fill(distance);
        }
        Frame {
            width,
            height,
            depth,
            rgb: vec![[210; 3]; width * height],
            color_uv: Vec::new(),
            fx: 150.,
            fy: 150.,
            cx: 45.,
            cy: 50.,
        }
    }

    #[test]
    fn turns_exactly_seven_times_and_starts_each_direction_at_home() {
        let cancel = AtomicBool::new(false);
        let mut mock = Mock::new(&cancel);
        mock.issue = Some((0, "clip"));
        sequence(0., &cancel, &mut mock).unwrap();
        assert_eq!(mock.cues.iter().filter(|&&cue| cue == Cue::Turn).count(), 7);
        assert_eq!(mock.cues.iter().filter(|&&cue| cue == Cue::Hold).count(), 8);
        assert_eq!(mock.cues[0..3], [Cue::Hold, Cue::Retry, Cue::Done]);
        assert_eq!(mock.captures_saved[0], (0, Tilt::Up));
        for direction in 1..8 {
            let first = mock
                .captures_saved
                .iter()
                .find(|&&(view, _)| view == direction)
                .unwrap();
            assert_eq!(*first, (direction, Tilt::Center));
        }
        assert_eq!(mock.motions.last(), Some(&(0, true)));
        assert!(mock.motions.iter().all(|(target, _)| target.abs() <= 4));
    }

    #[test]
    fn cancellation_camera_error_and_wrong_readback_restore_the_base_angle() {
        let cancel = AtomicBool::new(false);
        let mut mock = Mock::new(&cancel);
        mock.cancel_on_up = true;
        assert_eq!(sequence(0., &cancel, &mut mock), Err(DEPARTURE.into()));
        assert_eq!(mock.motions, [(4, false), (0, true)]);
        assert_eq!(mock.captures_saved, [(0, Tilt::Center)]);

        cancel.store(false, Ordering::Relaxed);
        let mut mock = Mock::new(&cancel);
        mock.issue = Some((1, "camera stopped"));
        mock.bad_restore = true;
        let error = sequence(0., &cancel, &mut mock).unwrap_err();
        assert!(error.contains("camera stopped") && error.contains("USB motor missing"));
        assert_eq!(mock.motions, [(4, false), (0, true)]);

        let mut mock = Mock::new(&cancel);
        mock.bad_readback = true;
        assert!(sequence(0., &cancel, &mut mock)
            .unwrap_err()
            .contains("did not confirm"));
        assert_eq!(mock.motions, [(4, false), (0, true)]);
        let mut mock = Mock::new(&cancel);
        assert!(sequence(20., &cancel, &mut mock).is_err());
        assert!(mock.motions.is_empty());
    }

    #[test]
    fn stable_centered_samples_and_clipping_are_separate_checks() {
        let standing = frame(16, 83, 2000);
        assert!(matches!(framing(&standing), Framing::Ready { .. }));
        assert!(stable(&standing, &frame(16, 83, 2008)));
        assert!(!stable(&standing, &frame(16, 83, 2140)));
        assert_eq!(framing(&frame(1, 73, 2000)), Framing::Head);
        assert_eq!(framing(&frame(20, 99, 2000)), Framing::Feet);
        assert_eq!(framing(&frame(25, 45, 2000)), Framing::Partial);
        let mut side = standing.clone();
        side.depth[0] = 2000;
        assert_eq!(framing(&side), Framing::Partial);
    }

    #[test]
    fn audio_wave_encodes_distinct_turn_and_hold_cues() {
        let turn = cue_wave(Cue::Turn);
        let hold = cue_wave(Cue::Hold);
        assert_eq!(&turn[..4], b"RIFF");
        assert_eq!(&turn[8..12], b"WAVE");
        assert_eq!(&turn[36..40], b"data");
        let length = u32::from_le_bytes(turn[40..44].try_into().unwrap()) as usize;
        assert_eq!(length, turn.len() - 44);
        assert!(turn.len() > hold.len());
        let first = 44 + 165 * 24 * 2;
        let second = first + 85 * 24 * 2;
        assert!(turn[first..second].iter().all(|&byte| byte == 0));
        let crossing_count = |wave: &[u8]| {
            wave.as_chunks::<2>()
                .0
                .windows(2)
                .filter(|pair| i16::from_le_bytes(pair[0]) <= 0 && i16::from_le_bytes(pair[1]) > 0)
                .count()
        };
        assert!(crossing_count(&turn[44..first]) < crossing_count(&turn[second..]));

        let cancel = AtomicBool::new(false);
        let mut mock = Mock::new(&cancel);
        mock.failed_cue = Some(Cue::Done);
        assert_eq!(
            sequence(0., &cancel, &mut mock),
            Err("Audio output failed.".into())
        );
        assert_eq!(mock.motions, [(4, false), (0, true)]);
    }
}
