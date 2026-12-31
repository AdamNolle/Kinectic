//! Timed room capture without preview processing. The child owns USB until
//! stdin closes, the requested duration expires or the camera stops responding.
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub fn worker(seconds: u64, path: &Path) -> Result<(), String> {
    let stop = Arc::new(AtomicBool::new(false));
    let signal = stop.clone();
    thread::spawn(move || {
        let _ = std::io::stdin().read(&mut [0]);
        signal.store(true, Ordering::Relaxed);
    });
    crate::freenect::raw::record_until(seconds, Some(path), &stop)
}

pub struct Task {
    pub seconds: u64,
    pub progress: Arc<Progress>,
    pub thread: JoinHandle<Result<Vec<PathBuf>, String>>,
}

#[derive(Default)]
pub struct Progress {
    pub bytes: AtomicU64,
    pub stop: AtomicBool,
    pub building: AtomicBool,
}

impl Task {
    pub fn start(seconds: u64, voxel: f32) -> Self {
        let progress = Arc::new(Progress::default());
        let state = progress.clone();
        let thread = thread::spawn(move || {
            let folder = crate::library::sessions().join(format!(
                "Sensor-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
            ));
            if !voxel.is_finite() || !(2.0..=40.).contains(&voxel) {
                return Err("Select a room voxel size of 2 to 40 mm.".into());
            }
            std::fs::create_dir_all(folder.parent().unwrap()).map_err(|e| e.to_string())?;
            std::fs::create_dir(&folder).map_err(|e| e.to_string())?;
            let path = folder.join("original.kraw");
            let output = folder.join("Room");
            capture(seconds, &path, &state)
                .map_err(|e| format!("{e} Check {} for a partial capture.", folder.display()))?;
            state.building.store(true, Ordering::Release);
            crate::freenect::raw::develop(&path, &output, voxel)
                .map_err(|e| format!("{e} Original data saved at {}.", path.display()))?;
            let mut meshes = std::fs::read_dir(output)
                .map_err(|e| e.to_string())?
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|s| s == "ply"))
                .collect::<Vec<_>>();
            if meshes.is_empty() {
                return Err("No room mesh saved.".into());
            }
            meshes.sort();
            Ok(meshes)
        });
        Self {
            seconds,
            progress,
            thread,
        }
    }
}

fn capture(seconds: u64, path: &Path, state: &Progress) -> Result<(), String> {
    let mut command = Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command
        .arg("--sensor-worker")
        .arg(seconds.to_string())
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut changed = Instant::now();
    let mut stopping = None;
    loop {
        if state.stop.load(Ordering::Relaxed) && stopping.is_none() {
            drop(child.stdin.take());
            stopping = Some(Instant::now());
        }
        let bytes = path.metadata().map_or(0, |f| f.len());
        if bytes != state.bytes.swap(bytes, Ordering::Relaxed) {
            changed = Instant::now();
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => {
                let mut message = String::new();
                if let Some(stderr) = child.stderr.take() {
                    let _ = stderr.take(4096).read_to_string(&mut message);
                }
                return Err(if message.trim().is_empty() {
                    "Camera worker stopped.".into()
                } else {
                    message.trim().into()
                });
            }
            Ok(None)
                if changed.elapsed() < Duration::from_secs(12)
                    && stopping.is_none_or(|now| now.elapsed() < Duration::from_secs(8)) =>
            {
                thread::sleep(Duration::from_millis(80))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Camera worker stopped responding.".into());
            }
        }
    }
}
