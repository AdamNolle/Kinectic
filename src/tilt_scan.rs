//! Full-frame stills from a stationary Kinect base. Motor readings describe
//! the head angle, not a calibrated transform between the three optical poses.
use crate::{capture::Settings, motor};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};

pub struct Task {
    pub status: Arc<Mutex<String>>,
    pub cancel: Arc<AtomicBool>,
    pub worker: thread::JoinHandle<Result<Vec<PathBuf>, String>>,
}

impl Task {
    pub fn start(settings: Settings) -> Self {
        let status = Arc::new(Mutex::new("Checking starting angle…".to_string()));
        let cancel = Arc::new(AtomicBool::new(false));
        let (progress, stop) = (status.clone(), cancel.clone());
        let worker = thread::spawn(move || {
            let parent = crate::library::sessions();
            std::fs::create_dir_all(&parent).map_err(|e| e.to_string())?;
            let folder = tempfile::Builder::new()
                .prefix("Tilt-")
                .tempdir_in(parent)
                .map_err(|e| e.to_string())?
                .keep();
            record(&folder, settings, &stop, |s| *progress.lock().unwrap() = s)
                .map_err(|e| format!("{e} Check {} for saved views.", folder.display()))
        });
        Self {
            status,
            cancel,
            worker,
        }
    }
}

fn sequence(
    start: i32,
    stop: &AtomicBool,
    mut move_to: impl FnMut(i32) -> Result<f32, String>,
    mut capture: impl FnMut(usize, i32, f32) -> Result<(), String>,
    mut progress: impl FnMut(String),
) -> Result<(), String> {
    if !(-17..=17).contains(&start) {
        return Err("Level the Kinect before a three-angle scan.".into());
    }
    let mut moved = false;
    let result = (|| {
        for (index, target) in [start, start + 8, start - 8].into_iter().enumerate() {
            if stop.load(Ordering::Relaxed) {
                return Err("Tilt scan canceled.".into());
            }
            progress(format!("Positioning at {target}°…"));
            moved = true;
            let measured = move_to(target)?;
            if stop.load(Ordering::Relaxed) {
                return Err("Tilt scan canceled.".into());
            }
            progress(format!(
                "View {} of 3   ·   Measured {measured:.1}°",
                index + 1
            ));
            capture(index, target, measured)?;
        }
        Ok(())
    })();
    if moved {
        progress(format!("Returning to {start}°…"));
        if let Err(e) = move_to(start) {
            return Err(format!(
                "{} Could not verify return to {start}°. {e}",
                result.err().unwrap_or_default()
            ));
        }
    }
    result
}

fn record(
    folder: &Path,
    mut settings: Settings,
    stop: &AtomicBool,
    progress: impl FnMut(String),
) -> Result<Vec<PathBuf>, String> {
    settings.crop = 100;
    let start = motor::read()?.round() as i32;
    let mut files = Vec::new();
    let mut angles = Vec::new();
    crate::sweep::cue(false);
    let result = sequence(
        start,
        stop,
        |target| {
            if target == start {
                motor::restore(target)
            } else {
                motor::set(target)
            }
        },
        |i, target, measured| {
            thread::sleep(Duration::from_millis(550));
            if stop.load(Ordering::Relaxed) {
                return Err("Tilt scan canceled.".into());
            }
            let name = format!(
                "{} {measured:+.1} deg.ply",
                ["01 Start", "02 Up", "03 Down"][i]
            );
            let path = folder.join(&name);
            crate::capture_with_settings(&path, settings, true)?;
            files.push(path);
            angles
                .push(serde_json::json!({"file":name,"target_deg":target,"measured_deg":measured}));
            std::fs::write(
                folder.join("angles.json"),
                serde_json::to_vec_pretty(&angles).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())
        },
        progress,
    );
    crate::sweep::cue(true);
    result.map(|_| files)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restores_start_after_camera_failure() {
        let mut commands = Vec::new();
        let result = sequence(
            -2,
            &AtomicBool::new(false),
            |d| {
                commands.push(d);
                Ok(d as f32)
            },
            |i, _, _| if i == 1 { Err("camera".into()) } else { Ok(()) },
            |_| {},
        );
        assert_eq!(result, Err("camera".into()));
        assert_eq!(commands, [-2, 6, -2]);
    }
    #[test]
    fn safe_range_and_cancel() {
        let stop = AtomicBool::new(false);
        let mut commands = Vec::new();
        assert!(sequence(20, &stop, |_| panic!(), |_, _, _| panic!(), |_| {}).is_err());
        assert!(sequence(
            0,
            &stop,
            |d| {
                commands.push(d);
                Ok(d as f32)
            },
            |_, _, _| {
                stop.store(true, Ordering::Relaxed);
                Ok(())
            },
            |_| {}
        )
        .is_err());
        assert_eq!(commands, [0, 0]);
    }
    #[test]
    fn records_readbacks_and_restores_angle() {
        let mut angles = Vec::new();
        let mut commands = Vec::new();
        sequence(
            1,
            &AtomicBool::new(false),
            |d| {
                commands.push(d);
                Ok(d as f32 + 0.5)
            },
            |_, _, a| {
                angles.push(a);
                Ok(())
            },
            |_| {},
        )
        .unwrap();
        assert_eq!(angles, [1.5, 9.5, -6.5]);
        assert_eq!(commands, [1, 9, -7, 1]);
    }
}
