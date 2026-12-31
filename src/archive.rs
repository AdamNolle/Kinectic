//! Save color and depth observations and their original RGB images to a local archive.

use crate::photos::{self, Photo};
use serde_json::json;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    mpsc::{self, Receiver, SyncSender},
    Arc,
};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_BYTES: u64 = 4_000_000_000;
const METADATA_RESERVE: u64 = 4096;
const QUEUE_CAPACITY: usize = 4;

struct View {
    section: usize,
    reason: Option<String>,
    photo: Photo,
    submitted_unix_ms: u64,
}

#[derive(Default)]
struct Counts {
    saved: AtomicUsize,
    untracked: AtomicUsize,
    stream_errors: AtomicUsize,
    last_error: std::sync::Mutex<Option<(u64, String)>>,
    dropped: AtomicUsize,
    closed: AtomicBool,
}

pub struct Archive {
    sender: Option<SyncSender<View>>,
    writer: Option<JoinHandle<Result<String, String>>>,
    counts: Arc<Counts>,
}

impl Archive {
    pub fn start(folder: &Path) -> Result<Self, String> {
        Self::start_with_limit(folder, MAX_BYTES)
    }

    fn start_with_limit(folder: &Path, max_bytes: u64) -> Result<Self, String> {
        let directory = fs::DirBuilder::new();
        #[cfg(unix)]
        let directory = {
            use std::os::unix::fs::DirBuilderExt;
            let mut directory = directory;
            directory.mode(0o700);
            directory
        };
        directory
            .create(folder)
            .map_err(|e| format!("Create archive {}: {e}", folder.display()))?;
        let folder = fs::canonicalize(folder).map_err(|e| format!("Open archive: {e}"))?;
        let (sender, receiver) = mpsc::sync_channel(QUEUE_CAPACITY);
        let counts = Arc::new(Counts::default());
        let stats = Arc::clone(&counts);
        let writer = thread::Builder::new()
            .name("rgbd-archive".into())
            .spawn(move || write_archive(&folder, receiver, stats, max_bytes))
            .map_err(|e| format!("Start archive writer: {e}"))?;
        Ok(Self {
            sender: Some(sender),
            writer: Some(writer),
            counts,
        })
    }

    /// Queue a tracked view. When the queue is full, discard the incoming view.
    pub fn submit(&mut self, photo: Photo) {
        self.enqueue(photo, None, 0);
    }

    pub fn submit_section(&mut self, photo: Photo, section: usize) {
        if section == 0 {
            self.submit(photo)
        } else {
            self.enqueue(photo, None, section)
        }
    }
    pub fn submit_untracked(&mut self, photo: Photo, reason: String) {
        self.enqueue(photo, Some(reason), 0);
    }

    pub fn untracked_count(&self) -> usize {
        self.counts.untracked.load(Relaxed)
    }

    pub fn stream_error(&self, error: &str) {
        self.counts.stream_errors.fetch_add(1, Relaxed);
        *self.counts.last_error.lock().unwrap() =
            Some((unix_ms(), error.chars().take(320).collect()));
    }

    fn enqueue(&mut self, photo: Photo, reason: Option<String>, section: usize) {
        let Some(sender) = &self.sender else { return };
        if self.counts.closed.load(Relaxed)
            || sender
                .try_send(View {
                    section,
                    reason,
                    photo,
                    submitted_unix_ms: unix_ms(),
                })
                .is_err()
        {
            self.counts.dropped.fetch_add(1, Relaxed);
        }
    }

    pub fn counts(&self) -> (usize, usize) {
        (
            self.counts.saved.load(Relaxed),
            self.counts.dropped.load(Relaxed),
        )
    }

    pub fn finish(mut self) -> Result<String, String> {
        // Closing the last sender lets the worker drain all queued views.
        self.sender.take();
        self.writer
            .take()
            .unwrap()
            .join()
            .map_err(|_| "Archive writer stopped unexpectedly.".to_string())?
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn write_archive(
    folder: &Path,
    receiver: Receiver<View>,
    counts: Arc<Counts>,
    max_bytes: u64,
) -> Result<String, String> {
    let started_unix_ms = unix_ms();
    let mut bytes = 0;
    let mut limit_reached = false;
    let mut failure = None;
    for view in receiver {
        let saved = counts.saved.load(Relaxed);
        let untracked = view.reason.is_some();
        if !limit_reached && failure.is_none() {
            match save_view(
                folder,
                view,
                saved + 1,
                max_bytes.saturating_sub(bytes + METADATA_RESERVE),
            ) {
                Ok(Some(written)) => {
                    bytes += written;
                    if untracked {
                        counts.untracked.fetch_add(1, Relaxed);
                    }
                    counts.saved.fetch_add(1, Relaxed);
                    continue;
                }
                Ok(None) => limit_reached = true,
                Err(error) => failure = Some(error),
            }
            counts.closed.store(true, Relaxed);
        }
        counts.dropped.fetch_add(1, Relaxed);
    }

    let saved = counts.saved.load(Relaxed);
    let dropped = counts.dropped.load(Relaxed);
    let status = if failure.is_some() {
        "write_error"
    } else if limit_reached {
        "size_limit"
    } else {
        "complete"
    };
    let summary = json!({
        "version": 2,
        "untracked_saved": counts.untracked.load(Relaxed),
        "stream_errors": counts.stream_errors.load(Relaxed),
        "last_stream_error": *counts.last_error.lock().unwrap(),
        "started_unix_ms": started_unix_ms,
        "finished_unix_ms": unix_ms(),
        "saved": saved,
        "dropped": dropped,
        "view_bytes": bytes,
        "max_archive_bytes": max_bytes,
        "status": status,
    });
    let publish_summary = || -> std::io::Result<()> {
        let mut summary_file = tempfile::NamedTempFile::new_in(folder)?;
        write_json_to(summary_file.as_file_mut(), &summary)?;
        summary_file.persist_noclobber(folder.join("archive.json"))?;
        Ok(())
    };
    publish_summary()
        .map_err(|e| format!("Save archive summary after writing {saved} views: {e}"))?;
    if let Some(error) = failure {
        return Err(format!(
            "Archive stopped after saving {saved} views and dropping {dropped}: {error}"
        ));
    }
    let note = if limit_reached {
        " Archive reached its size limit."
    } else {
        ""
    };
    Ok(format!(
        "Saved {saved} RGB-D views, dropped {dropped}.{note}"
    ))
}

fn save_view(
    folder: &Path,
    view: View,
    index: usize,
    remaining: u64,
) -> Result<Option<u64>, String> {
    if remaining == 0 {
        return Ok(None);
    }
    let staging = tempfile::Builder::new()
        .prefix(".writing-")
        .tempdir_in(folder)
        .map_err(|e| format!("Stage archive view: {e}"))?;
    let source = staging.path().join("view");
    photos::save_all(std::slice::from_ref(&view.photo), &source)?;
    let tracked = view.reason.is_none();
    if !tracked || view.section > 0 {
        let manifest = source.join("views.json");
        let mut data: serde_json::Value =
            serde_json::from_slice(&fs::read(&manifest).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        let entry = data[0].as_object_mut().ok_or("Missing view metadata.")?;
        if !tracked {
            for key in ["accepted_frame", "camera_position_m", "forward", "up"] {
                entry.remove(key);
            }
            entry.insert("tracked".into(), json!(false));
        } else {
            entry.insert("room_section".into(), json!(view.section + 1));
        }
        let mut file = File::options()
            .write(true)
            .truncate(true)
            .open(manifest)
            .map_err(|e| e.to_string())?;
        write_json_to(&mut file, &data).map_err(|e| e.to_string())?;
    }
    write_json(
        &source.join("capture.json"),
        &json!({
            "submitted_unix_ms": view.submitted_unix_ms,
            "accepted_frame": tracked.then_some(view.photo.frame),
            "room_section":tracked.then_some(view.section+1),
            "tracked": tracked,
            "tracking_error": view.reason,
        }),
    )
    .map_err(|e| format!("Write view timestamp: {e}"))?;
    let mut bytes = 0;
    for entry in fs::read_dir(&source).map_err(|e| e.to_string())? {
        bytes += entry
            .and_then(|entry| entry.metadata())
            .map_err(|e| e.to_string())?
            .len();
    }
    if bytes > remaining {
        return Ok(None);
    }
    let dest: PathBuf = folder.join(format!("view-{index:06}"));
    fs::rename(source, &dest).map_err(|e| format!("Publish {}: {e}", dest.display()))?;
    Ok(Some(bytes))
}

fn write_json(path: &Path, value: &serde_json::Value) -> std::io::Result<()> {
    let mut file = File::create_new(path)?;
    write_json_to(&mut file, value)
}

fn write_json_to(file: &mut File, value: &serde_json::Value) -> std::io::Result<()> {
    serde_json::to_writer_pretty(&mut *file, value)?;
    file.write_all(b"\n")?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Frame;

    fn photo(frame: usize) -> Photo {
        Photo {
            frame,
            pixels: Arc::new(vec![[3, 4, 5]; 640 * 480]),
            observation: Arc::new(Frame {
                color_uv: Vec::new(),
                width: 2,
                height: 1,
                depth: vec![0, 1200],
                rgb: vec![[7, 8, 9]; 2],
                fx: 2.,
                fy: 2.,
                cx: 1.,
                cy: 0.5,
            }),
            up: [0., 1., 0.],
            position: [1., 0., 2.],
            forward: [0., 0., -1.],
        }
    }

    #[test]
    fn drains_queue_in_order_and_preserves_per_view_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("scan");
        let mut archive = Archive::start(&folder).unwrap();
        assert!(Archive::start(&folder).is_err());
        archive.submit(photo(17));
        archive.submit(photo(23));
        assert_eq!(archive.finish().unwrap(), "Saved 2 RGB-D views, dropped 0.");
        for (index, frame) in [(1, 17), (2, 23)] {
            let view = folder.join(format!("view-{index:06}"));
            let capture = fs::read(view.join("capture.json")).unwrap();
            let data: serde_json::Value = serde_json::from_slice(&capture).unwrap();
            assert_eq!(data["accepted_frame"], frame);
            assert!(data["submitted_unix_ms"].as_u64().unwrap() > 0);
            assert!(view.join("view-01.png").is_file());
            assert!(view.join("depth-01.png").is_file());
            assert!(view.join("aligned-01.png").is_file());
            assert!(view.join("views.json").is_file());
        }
    }

    #[test]
    fn preserves_section_identity_without_mixing_pose_origins() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("room");
        let mut archive = Archive::start(&folder).unwrap();
        archive.submit_section(photo(15), 1);
        archive.finish().unwrap();
        let meta: serde_json::Value =
            serde_json::from_slice(&std::fs::read(folder.join("view-000001/views.json")).unwrap())
                .unwrap();
        assert_eq!(meta[0]["room_section"], 2);
        assert!(meta[0]["camera_position_m"].is_array());
    }

    #[test]
    fn untracked_images_have_no_pose_and_stream_errors_are_separate() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("untracked");
        let mut archive = Archive::start(&folder).unwrap();
        archive.stream_error("Stream timeout");
        archive.submit_untracked(photo(0), "Tracking lost".into());
        archive.finish().unwrap();
        let read = |path: &str| -> serde_json::Value {
            serde_json::from_slice(&fs::read(folder.join(path)).unwrap()).unwrap()
        };
        let summary = read("archive.json");
        assert_eq!(summary["untracked_saved"], 1);
        assert_eq!(summary["stream_errors"], 1);
        let meta = read("view-000001/views.json");
        assert_eq!(meta[0]["tracked"], false);
        assert!(meta[0].get("forward").is_none());
        assert!(meta[0].get("camera_position_m").is_none());
        assert!(folder.join("view-000001/depth-01.png").is_file());
    }

    #[test]
    fn refuses_a_view_that_exceeds_the_remaining_budget() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("limited");
        let mut archive = Archive::start_with_limit(&folder, METADATA_RESERVE + 32).unwrap();
        archive.submit(photo(1));
        let status = archive.finish().unwrap();
        assert_eq!(
            status,
            "Saved 0 RGB-D views, dropped 1. Archive reached its size limit."
        );
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        let summary = fs::read(folder.join("archive.json")).unwrap();
        let data: serde_json::Value = serde_json::from_slice(&summary).unwrap();
        assert_eq!(data["status"], "size_limit");
    }
}
