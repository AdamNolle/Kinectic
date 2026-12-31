//! Save color and depth observations and their original RGB images to a local archive.

use crate::photos::{self, Photo};
use serde_json::json;
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    Arc, Condvar, Mutex,
};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_BYTES: u64 = 4_000_000_000;
const METADATA_RESERVE: u64 = 4096;
const QUEUE_CAPACITY: usize = 4;
const PHOTO_SPACE_RESERVE: u64 = 8_000_000;

struct View {
    section: usize,
    reason: Option<String>,
    photo: Photo,
    submitted_unix_ms: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Rgbd,
    Depth,
}

#[derive(Default)]
struct Pending {
    rgbd: VecDeque<View>,
    depth: VecDeque<View>,
    closed: bool,
}

#[derive(Default)]
struct Queue {
    pending: Mutex<Pending>,
    ready: Condvar,
}

impl Queue {
    fn push(&self, kind: Kind, view: View) -> bool {
        let mut pending = self.pending.lock().unwrap();
        if pending.closed {
            return false;
        }
        let views = match kind {
            Kind::Rgbd => &mut pending.rgbd,
            Kind::Depth => &mut pending.depth,
        };
        if views.len() >= QUEUE_CAPACITY {
            return false;
        }
        views.push_back(view);
        self.ready.notify_one();
        true
    }

    fn pop(&self) -> Option<(Kind, View)> {
        let mut pending = self.pending.lock().unwrap();
        loop {
            if let Some(view) = pending.rgbd.pop_front() {
                return Some((Kind::Rgbd, view));
            }
            if let Some(view) = pending.depth.pop_front() {
                return Some((Kind::Depth, view));
            }
            if pending.closed {
                return None;
            }
            pending = self.ready.wait(pending).unwrap();
        }
    }

    fn close(&self) {
        self.pending.lock().unwrap().closed = true;
        self.ready.notify_one();
    }
}

#[derive(Default)]
struct Counts {
    saved: AtomicUsize,
    untracked: AtomicUsize,
    depth_saved: AtomicUsize,
    depth_dropped: AtomicUsize,
    stream_errors: AtomicUsize,
    last_error: Mutex<Option<(u64, String)>>,
    dropped: AtomicUsize,
    closed: AtomicBool,
}

pub struct Archive {
    queue: Arc<Queue>,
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
        let queue = Arc::new(Queue::default());
        let pending = Arc::clone(&queue);
        let counts = Arc::new(Counts::default());
        let stats = Arc::clone(&counts);
        let writer = thread::Builder::new()
            .name("rgbd-archive".into())
            .spawn(move || write_archive(&folder, pending, stats, max_bytes))
            .map_err(|e| format!("Start archive writer: {e}"))?;
        Ok(Self {
            queue,
            writer: Some(writer),
            counts,
        })
    }

    /// Queue a tracked view. When the queue is full, discard the incoming view.
    pub fn submit(&mut self, photo: Photo) {
        self.enqueue(Kind::Rgbd, photo, None, 0);
    }

    pub fn submit_section(&mut self, photo: Photo, section: usize) {
        if section == 0 {
            self.submit(photo)
        } else {
            self.enqueue(Kind::Rgbd, photo, None, section)
        }
    }
    pub fn submit_untracked(&mut self, photo: Photo, reason: String) {
        self.enqueue(Kind::Rgbd, photo, Some(reason), 0);
    }

    pub fn submit_depth(&mut self, photo: Photo, section: usize) {
        self.enqueue(Kind::Depth, photo, None, section);
    }

    pub fn untracked_count(&self) -> usize {
        self.counts.untracked.load(Relaxed)
    }

    pub fn stream_error(&self, error: &str) {
        self.counts.stream_errors.fetch_add(1, Relaxed);
        *self.counts.last_error.lock().unwrap() =
            Some((unix_ms(), error.chars().take(320).collect()));
    }

    fn enqueue(&mut self, kind: Kind, photo: Photo, reason: Option<String>, section: usize) {
        if self.counts.closed.load(Relaxed)
            || !self.queue.push(
                kind,
                View {
                    section,
                    reason,
                    photo,
                    submitted_unix_ms: unix_ms(),
                },
            )
        {
            let dropped = match kind {
                Kind::Rgbd => &self.counts.dropped,
                Kind::Depth => &self.counts.depth_dropped,
            };
            dropped.fetch_add(1, Relaxed);
        }
    }

    pub fn depth_counts(&self) -> (usize, usize) {
        (
            self.counts.depth_saved.load(Relaxed),
            self.counts.depth_dropped.load(Relaxed),
        )
    }

    pub fn counts(&self) -> (usize, usize) {
        (
            self.counts.saved.load(Relaxed),
            self.counts.dropped.load(Relaxed),
        )
    }

    pub fn finish(mut self) -> Result<String, String> {
        self.queue.close();
        self.writer
            .take()
            .unwrap()
            .join()
            .map_err(|_| "Archive writer stopped unexpectedly.".to_string())?
    }
}

impl Drop for Archive {
    fn drop(&mut self) {
        self.queue.close();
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
    queue: Arc<Queue>,
    counts: Arc<Counts>,
    max_bytes: u64,
) -> Result<String, String> {
    let started_unix_ms = unix_ms();
    let mut bytes = 0;
    let mut depth_bytes = 0;
    let mut limit_reached = false;
    let mut failure = None;
    let mut depth_error = None;
    while let Some((kind, view)) = queue.pop() {
        let remaining = max_bytes.saturating_sub(bytes + METADATA_RESERVE);
        if kind == Kind::Depth {
            if !limit_reached && failure.is_none() {
                let reserve = PHOTO_SPACE_RESERVE.min(max_bytes / 32);
                match save_depth(
                    folder,
                    view,
                    counts.depth_saved.load(Relaxed) + 1,
                    remaining.saturating_sub(reserve),
                ) {
                    Ok(Some(written)) => {
                        bytes += written;
                        depth_bytes += written;
                        counts.depth_saved.fetch_add(1, Relaxed);
                        continue;
                    }
                    Ok(None) => {}
                    Err(error) => depth_error = Some(error.chars().take(320).collect::<String>()),
                }
            }
            counts.depth_dropped.fetch_add(1, Relaxed);
            continue;
        }
        let saved = counts.saved.load(Relaxed);
        let untracked = view.reason.is_some();
        if !limit_reached && failure.is_none() {
            match save_view(folder, view, saved + 1, remaining) {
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
    let depth_saved = counts.depth_saved.load(Relaxed);
    let depth_dropped = counts.depth_dropped.load(Relaxed);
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
        "depth_saved": depth_saved,
        "depth_dropped": depth_dropped,
        "depth_bytes": depth_bytes,
        "last_depth_write_error": depth_error,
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
    let depth_note = if depth_saved > 0 || depth_dropped > 0 {
        format!(" Saved {depth_saved} depth-only views, dropped {depth_dropped}.")
    } else {
        String::new()
    };
    Ok(format!(
        "Saved {saved} RGB-D views, dropped {dropped}.{depth_note}{note}"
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
    publish_view(&source, folder.join(format!("view-{index:06}")), remaining)
}

fn save_depth(
    folder: &Path,
    view: View,
    index: usize,
    remaining: u64,
) -> Result<Option<u64>, String> {
    if remaining == 0 {
        return Ok(None);
    }
    let photo = view.photo;
    let frame = &photo.observation;
    if !photo.pixels.is_empty()
        || !frame.rgb.is_empty()
        || photo.frame == 0
        || frame.width == 0
        || frame.height == 0
        || frame.width.checked_mul(frame.height) != Some(frame.depth.len())
    {
        return Err("Invalid tracked depth-only view.".into());
    }
    let staging = tempfile::Builder::new()
        .prefix(".writing-")
        .tempdir_in(folder)
        .map_err(|e| format!("Stage archive depth view: {e}"))?;
    let source = staging.path().join("depth");
    fs::create_dir(&source).map_err(|e| format!("Prepare archive depth view: {e}"))?;
    let dims = [frame.width, frame.height];
    let depth: Vec<_> = frame
        .depth
        .iter()
        .flat_map(|sample| sample.to_be_bytes())
        .collect();
    let filename = "depth-01.png";
    photos::write_png(
        &source.join(filename),
        dims,
        png::ColorType::Grayscale,
        png::BitDepth::Sixteen,
        &depth,
    )?;
    write_json(
        &source.join("views.json"),
        &json!([{
            "accepted_frame": photo.frame,
            "room_section": view.section + 1,
            "camera_position_m": photo.position,
            "forward": photo.forward,
            "up": photo.up,
            "depth_only": true,
            "depth_mm": filename,
            "invalid_depth": 0,
            "depth_intrinsics": {"size": dims, "fx": frame.fx, "fy": frame.fy, "cx": frame.cx, "cy": frame.cy},
        }]),
    )
    .map_err(|e| format!("Write depth view metadata: {e}"))?;
    publish_view(&source, folder.join(format!("depth-{index:06}")), remaining)
}

fn publish_view(source: &Path, dest: PathBuf, remaining: u64) -> Result<Option<u64>, String> {
    let mut bytes = 0;
    for entry in fs::read_dir(source).map_err(|e| e.to_string())? {
        bytes += entry
            .and_then(|entry| entry.metadata())
            .map_err(|e| e.to_string())?
            .len();
    }
    if bytes > remaining {
        return Ok(None);
    }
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

    fn depth_photo(frame: usize) -> Photo {
        let mut photo = photo(frame);
        photo.pixels = Arc::default();
        Arc::make_mut(&mut photo.observation).rgb.clear();
        photo
    }

    #[test]
    fn writes_pose_and_lossless_metric_depth_without_color_files() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("mixed");
        let mut archive = Archive::start(&folder).unwrap();
        archive.submit(photo(10));
        archive.submit_depth(depth_photo(11), 0);
        archive.submit_depth(depth_photo(12), 1);
        archive.submit_section(photo(13), 1);
        assert_eq!(
            archive.finish().unwrap(),
            "Saved 2 RGB-D views, dropped 0. Saved 2 depth-only views, dropped 0."
        );
        let read = |path: &Path| -> serde_json::Value {
            serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
        };
        let mut depth_bytes = 0;
        for (index, accepted, section) in [(1, 11, 1), (2, 12, 2)] {
            let view = folder.join(format!("depth-{index:06}"));
            let manifest = read(&view.join("views.json"));
            let metadata = &manifest[0];
            assert_eq!(metadata["accepted_frame"], accepted);
            assert_eq!(metadata["room_section"], section);
            assert_eq!(metadata["depth_only"], true);
            assert_eq!(metadata["depth_mm"], "depth-01.png");
            assert_eq!(metadata["invalid_depth"], 0);
            assert_eq!(metadata["camera_position_m"], json!([1.0, 0.0, 2.0]));
            assert_eq!(metadata["forward"], json!([0.0, 0.0, -1.0]));
            assert_eq!(metadata["up"], json!([0.0, 1.0, 0.0]));
            assert_eq!(metadata["depth_intrinsics"]["size"], json!([2, 1]));
            assert!(metadata.get("image").is_none());
            assert!(metadata.get("aligned_color").is_none());
            assert_eq!(fs::read_dir(&view).unwrap().count(), 2);
            for entry in fs::read_dir(&view).unwrap() {
                depth_bytes += entry.unwrap().metadata().unwrap().len();
            }
            let file = File::open(view.join("depth-01.png")).unwrap();
            let mut decoder = png::Decoder::new(file).read_info().unwrap();
            let mut data = [0; 4];
            let info = decoder.next_frame(&mut data).unwrap();
            assert_eq!(info.bit_depth, png::BitDepth::Sixteen);
            assert_eq!(data, [0, 0, 4, 176]);
        }
        let summary = read(&folder.join("archive.json"));
        assert_eq!(summary["saved"], 2);
        assert_eq!(summary["depth_saved"], 2);
        assert_eq!(summary["depth_dropped"], 0);
        assert_eq!(summary["depth_bytes"], depth_bytes);
        assert!(summary["view_bytes"].as_u64().unwrap() > depth_bytes);
    }

    #[test]
    fn depth_backpressure_does_not_consume_rgbd_queue_capacity() {
        let queue = Queue::default();
        let view = |frame| View {
            photo: depth_photo(frame),
            section: 0,
            reason: None,
            submitted_unix_ms: 0,
        };
        for i in 1..=QUEUE_CAPACITY {
            assert!(queue.push(Kind::Depth, view(i)));
        }
        assert!(!queue.push(Kind::Depth, view(5)));
        assert!(queue.push(Kind::Rgbd, view(6)));
        queue.close();
        assert!(matches!(queue.pop(), Some((Kind::Rgbd, item)) if item.photo.frame == 6));
        for i in 1..=QUEUE_CAPACITY {
            assert!(matches!(queue.pop(), Some((Kind::Depth, item)) if item.photo.frame == i));
        }
        assert!(queue.pop().is_none());
    }

    #[test]
    fn depth_only_write_failure_leaves_photos_enabled() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("mixed");
        let mut archive = Archive::start(&folder).unwrap();
        archive.submit_depth(photo(11), 0);
        archive.submit(photo(12));
        assert_eq!(
            archive.finish().unwrap(),
            "Saved 1 RGB-D views, dropped 0. Saved 0 depth-only views, dropped 1."
        );
        assert!(folder.join("view-000001").is_dir());
        assert!(!folder.join("depth-000001").exists());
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

    #[test]
    fn limited_shared_budget_drops_supplemental_depth_on_its_own() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("limited-depth");
        let mut archive = Archive::start_with_limit(&folder, METADATA_RESERVE + 32).unwrap();
        archive.submit_depth(depth_photo(1), 0);
        assert_eq!(
            archive.finish().unwrap(),
            "Saved 0 RGB-D views, dropped 0. Saved 0 depth-only views, dropped 1."
        );
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        let summary: serde_json::Value =
            serde_json::from_slice(&fs::read(folder.join("archive.json")).unwrap()).unwrap();
        assert_eq!(summary["view_bytes"], 0);
        assert_eq!(summary["status"], "complete");
    }
}
