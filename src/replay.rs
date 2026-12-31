//! Rebuild a room mesh from saved RGB-D observations and their camera poses.

use crate::{export, fusion::Fusion, Frame};
use glam::Vec3;
use serde_json::Value;
use std::fs::{self, File};
use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};

const WIDTH: usize = 640;
const HEIGHT: usize = 480;
const MAX_VIEW_COUNT: usize = 100_000;
const MAX_METADATA_BYTES: u64 = 16 * 1024;
const MAX_PNG_BYTES: u64 = 8 * 1024 * 1024;
const RECOVERY_GAP_VIEWS: usize = 3;

pub fn rebuild(folder: &Path, output: &Path, voxel_mm: f32) -> Result<(), String> {
    run(folder, output, voxel_mm, Replay::Room)
}

pub fn rebuild_body(folder: &Path, output: &Path, voxel_mm: f32) -> Result<(), String> {
    run(folder, output, voxel_mm, Replay::Body)
}

#[derive(PartialEq)]
enum Replay {
    Room,
    Retrack,
    Body,
}

/// Ignore the stored extrinsics, including any corrupted by older trackers.
pub fn retrack(folder: &Path, output: &Path, voxel_mm: f32) -> Result<(), String> {
    run(folder, output, voxel_mm, Replay::Retrack)
}

fn run(folder: &Path, output: &Path, voxel_mm: f32, mode: Replay) -> Result<(), String> {
    let retrack = mode == Replay::Retrack;
    if !voxel_mm.is_finite() || !(2.0..=100.0).contains(&voxel_mm) {
        return Err("Choose a voxel size between 2 and 100 mm.".into());
    }
    if !output
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ply"))
    {
        return Err("Choose a new .ply output file.".into());
    }
    match fs::symlink_metadata(output) {
        Ok(_) => return Err("Replay output already exists.".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("Check replay output: {error}")),
    }
    let views = archive_entries(folder, !retrack)?;
    let total = views.len();
    let with_supplemental_depth = views.iter().any(|view| view.depth_only);
    if with_supplemental_depth {
        eprintln!("Replaying {total} recorded RGB-D and supplemental depth views.");
    } else {
        eprintln!("Replaying {total} recorded RGB-D views.");
    }
    let views = replay_order(views, retrack, with_supplemental_depth);
    let mut fusion = Fusion::new(voxel_mm);
    let mut integrated = 0;
    let mut skipped = 0;
    let mut last_warning = None;
    let mut previous = None;
    let mut last_accepted_frame = None;
    for (index, ReplayInput { view, metadata }) in views.into_iter().enumerate() {
        let result = metadata.and_then(|metadata| {
            if metadata.accepted_frame.is_some() && metadata.accepted_frame == last_accepted_frame {
                return Err("This accepted frame has already been replayed.".into());
            }
            let mut frame = load_observation(&view.path, metadata.intrinsics, view.depth_only)?;
            if let Some(pose) = metadata.pose {
                if mode == Replay::Body {
                    fusion.replay_body(&mut frame, pose.position, pose.forward, pose.up)?;
                } else {
                    fusion.replay(&frame, pose.position, pose.forward, pose.up)?;
                }
                last_accepted_frame = metadata.accepted_frame;
                return Ok(());
            }
            crate::capture::track(&mut fusion, previous.as_ref(), &frame, 700, 4000)?;
            previous = Some(frame);
            println!(
                "{}",
                serde_json::json!({
                    "view": view.path.file_name().and_then(|s| s.to_str()),
                    "camera_position_m": fusion.position(),
                    "forward": fusion.orientation(),
                    "up": fusion.up()
                })
            );
            Ok(())
        });
        match result {
            Ok(()) => integrated += 1,
            Err(error) => {
                if error.contains("volume limit") || error.contains("volume is full") {
                    return Err(error);
                }
                skipped += 1;
                let warning = format!("{}: {error}", view.path.display());
                eprintln!("Warning: skipped {warning}");
                last_warning = Some(warning);
            }
        }
        let processed = index + 1;
        if processed % 25 == 0 && processed < total {
            eprintln!(
                "Replayed {processed}/{total} views ({integrated} integrated, {skipped} skipped)."
            );
        }
    }
    if integrated == 0 {
        let kind = if with_supplemental_depth {
            "recorded"
        } else {
            "RGB-D"
        };
        return Err(format!(
            "No usable {kind} views. Skipped {skipped} of {total}. Last skipped view: {}",
            last_warning.as_deref().unwrap_or("unknown")
        ));
    }
    let model = fusion.model();
    if model.indices.is_empty() {
        if mode == Replay::Body {
            return Err("No overlapping body surface found in this recording.".into());
        }
        return Err(format!("The replay produced no room surface between 0.7 and 4 meters ({integrated} integrated, {skipped} skipped)."));
    }
    export::save_new(output, &model).map_err(|error| format!("Save replay mesh: {error}"))?;
    eprintln!(
        "Saved {} ({} triangles, {integrated} of {total} views integrated, {skipped} skipped).",
        output.display(),
        model.indices.len() / 3,
    );
    Ok(())
}

struct ReplayInput {
    view: ArchiveEntry,
    metadata: Result<ViewMetadata, String>,
}

fn replay_order(views: Vec<ArchiveEntry>, retrack: bool, ordered: bool) -> Vec<ReplayInput> {
    let mut inputs: Vec<_> = views
        .into_iter()
        .map(|view| ReplayInput {
            metadata: load_metadata(&view.path, retrack, view.depth_only, ordered),
            view,
        })
        .collect();
    if ordered {
        // Folder names have independent counters. Prefer the color-bearing
        // observation when both kinds contain the same accepted frame.
        inputs.sort_by_key(|input| {
            let frame = input.metadata.as_ref().ok().and_then(|m| m.accepted_frame);
            (frame.is_none(), frame, input.view.depth_only)
        });
    }
    inputs
}

/// Recover independent local coordinate systems when a recording has gaps.
pub fn recover(folder: &Path, output: &Path, voxel_mm: f32) -> Result<Vec<PathBuf>, String> {
    if !voxel_mm.is_finite() || !(2.0..=100.0).contains(&voxel_mm) {
        return Err("Choose a voxel size between 2 and 100 mm.".into());
    }
    let views = view_directories(folder)?;
    fs::create_dir(output).map_err(|e| format!("Create new section folder: {e}"))?;
    let mut report = Recovery::default();
    report.track_sections(&views, output, voxel_mm, false)?;

    // A close inspection can leave the whole image outside the room range.
    // Retry only rejected runs, keeping their coordinate systems independent.
    let rejected: std::collections::HashSet<_> = report
        .skipped
        .iter()
        .filter_map(|e| e["view"].as_str().map(str::to_owned))
        .collect();
    let mut details = Recovery::default();
    for run in views.split(|p| {
        !p.file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| rejected.contains(s))
    }) {
        if run.len() >= 2 {
            details.track_sections(run, output, voxel_mm.min(4.), true)?;
        }
    }
    let restored: std::collections::HashSet<_> = details
        .sections
        .iter()
        .filter_map(|s| s["views"].as_array())
        .flatten()
        .filter_map(|v| v["view"].as_str())
        .collect();
    report
        .skipped
        .retain(|v| !v["view"].as_str().is_some_and(|s| restored.contains(s)));
    report.sections.extend(details.sections);
    report.files.extend(details.files);
    let Recovery {
        sections,
        skipped,
        mut files,
    } = report;
    let manifest = serde_json::json!({"voxel_mm":voxel_mm,"sections":sections,"skipped":skipped,"total":views.len()});
    fs::write(output.join("sections.json"), manifest.to_string()).map_err(|e| e.to_string())?;
    if files.is_empty() {
        return Err("No usable room surface or overlapping close views found.".into());
    }
    files.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
    Ok(files.into_iter().map(|(_, path)| path).collect())
}

#[derive(Default)]
struct Recovery {
    sections: Vec<Value>,
    skipped: Vec<Value>,
    files: Vec<(usize, PathBuf)>,
}

impl Recovery {
    fn track_sections(
        &mut self,
        views: &[PathBuf],
        output: &Path,
        voxel_mm: f32,
        close: bool,
    ) -> Result<(), String> {
        let Self {
            sections,
            skipped,
            files,
        } = self;
        let (near, far, label) = if close {
            (450, 699, "Detail")
        } else {
            (700, 4000, "Section")
        };
        let mut index = 0;
        while index < views.len() {
            let mut fusion = Fusion::new(voxel_mm);
            let mut poses = Vec::new();
            let mut previous = None;
            let mut gap = Vec::new();
            let mut unreadable = Vec::new();
            while index < views.len() {
                let view = &views[index];
                let name = view.file_name().unwrap().to_string_lossy();
                let frame = match load_view(view, true) {
                    Ok((frame, _)) => frame,
                    Err(e) => {
                        unreadable.push((index, serde_json::json!({"view":name,"error":e})));
                        index += 1;
                        continue;
                    }
                };
                // Require at least 2% coverage before trying the short range.
                if close
                    && frame
                        .depth
                        .iter()
                        .step_by(16)
                        .filter(|&&d| (near..=far).contains(&d))
                        .count()
                        < WIDTH * HEIGHT / 16 / 50
                {
                    index += 1;
                    if previous.is_some() {
                        break;
                    }
                    continue;
                }
                match crate::capture::track(&mut fusion, previous.as_ref(), &frame, near, far) {
                    Ok(()) => {
                        skipped.extend(gap.drain(..).map(|(_, miss)| miss));
                        poses.push(serde_json::json!({"view":name,"camera_position_m":fusion.position(),"forward":fusion.orientation(),"up":fusion.up()}));
                        previous = Some(frame);
                    }
                    Err(e) => {
                        let miss = serde_json::json!({"view":name,"error":e});
                        if previous.is_none() {
                            skipped.push(miss);
                        } else {
                            // Keep trying the last good pose through a brief pan. If
                            // tracking stays lost, replay the gap in a new section.
                            gap.push((index, miss));
                            if gap.len() > RECOVERY_GAP_VIEWS {
                                break;
                            }
                        }
                    }
                }
                index += 1;
            }
            if let Some((retry, _)) = gap.first() {
                index = *retry;
            }
            skipped.extend(
                unreadable
                    .into_iter()
                    .filter(|(id, _)| *id < index)
                    .map(|(_, e)| e),
            );
            if poses.is_empty() || (close && poses.len() < 2) {
                continue;
            }
            let model = fusion.model();
            let filename = format!("{label}-{:03}.ply", sections.len() + 1);
            let triangles = model.indices.len() / 3;
            if triangles == 0 {
                skipped.extend(poses.iter().map(|p| {
                    serde_json::json!({
                        "view": p["view"], "error": "No surface at the selected voxel spacing."
                    })
                }));
                continue;
            }
            let path = output.join(&filename);
            export::save_new(&path, &model).map_err(|e| format!("Save recovered section: {e}"))?;
            files.push((triangles, path));
            eprintln!(
                "{}: {} views, {} triangles, processed {}/{}",
                filename,
                poses.len(),
                triangles,
                index,
                views.len()
            );
            sections.push(serde_json::json!({
                "file": filename, "triangles": triangles, "views": poses,
                "voxel_mm": voxel_mm, "range_mm": [near, far]
            }));
        }
        Ok(())
    }
}

pub(crate) fn view_directories(folder: &Path) -> Result<Vec<PathBuf>, String> {
    Ok(archive_entries(folder, false)?
        .into_iter()
        .map(|view| view.path)
        .collect())
}

struct ArchiveEntry {
    path: PathBuf,
    depth_only: bool,
}

fn archive_entries(folder: &Path, include_depth: bool) -> Result<Vec<ArchiveEntry>, String> {
    let entries = fs::read_dir(folder).map_err(|error| format!("Open archive: {error}"))?;
    let mut views = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| format!("Read archive directory: {error}"))?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let (number, depth_only) = if let Some(number) = name.strip_prefix("view-") {
            (number, false)
        } else if let Some(number) = name.strip_prefix("depth-").filter(|_| include_depth) {
            (number, true)
        } else {
            continue;
        };
        if number.len() != 6 || !number.bytes().all(|digit| digit.is_ascii_digit()) {
            continue;
        }
        if views.len() == MAX_VIEW_COUNT {
            return Err("The archive contains too many views to replay.".into());
        }
        views.push(ArchiveEntry {
            path: entry.path(),
            depth_only,
        });
    }
    if views.is_empty() {
        return Err("The archive has no completed RGB-D views.".into());
    }
    views.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok(views)
}

struct Pose {
    position: [f32; 3],
    forward: [f32; 3],
    up: [f32; 3],
}

struct ViewMetadata {
    accepted_frame: Option<u64>,
    intrinsics: [f32; 4],
    pose: Option<Pose>,
}

pub fn playback_frame(folder: &Path) -> Result<Frame, String> {
    load_view(folder, true).map(|(frame, _)| frame)
}

pub fn hd_pixels(folder: &Path) -> Result<Vec<[u8; 3]>, String> {
    if !folder.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err("Expected a recording view directory.".into());
    }
    let bytes = sized_image(
        &folder.join("view-01.png"),
        png::ColorType::Rgb,
        png::BitDepth::Eight,
        3,
        [crate::hires::WIDTH, crate::hires::HEIGHT],
    )?;
    // The common area is identical for old and new captures. The main photo
    // reader keeps the final sensor row even when the burst spans both formats.
    Ok(bytes.as_chunks::<3>().0[..crate::hires::HEIGHT * crate::hires::WIDTH].to_vec())
}

#[cfg(test)]
pub fn photo(folder: &Path, index: usize) -> Result<crate::photos::Photo, String> {
    read_photo(folder, index, load_view(folder, false)?)
}

pub(crate) fn photo_in_section(
    folder: &Path,
    index: usize,
    section: usize,
) -> Result<crate::photos::Photo, String> {
    let metadata = load_selected_metadata(folder, false, false, false, Some(section))?;
    let frame = load_observation(folder, metadata.intrinsics, false)?;
    read_photo(folder, index, (frame, metadata.pose))
}

fn read_photo(
    folder: &Path,
    index: usize,
    (mut frame, pose): (Frame, Option<Pose>),
) -> Result<crate::photos::Photo, String> {
    let pose = pose.ok_or("Missing camera pose.")?;
    let path = folder.join("view-01.png");
    let raw = sized_image(
        &path,
        png::ColorType::Rgb,
        png::BitDepth::Eight,
        3,
        [crate::hires::WIDTH, crate::hires::HEIGHT],
    )
    .or_else(|_| image(&path, png::ColorType::Rgb, png::BitDepth::Eight, 3))?;
    let pixels = raw.as_chunks::<3>().0.to_vec();
    if crate::photos::hd_height(pixels.len()).is_some() {
        let coordinates = folder.join("uv-01.png");
        if coordinates.try_exists().map_err(|e| e.to_string())? {
            let bytes = image(
                &coordinates,
                png::ColorType::GrayscaleAlpha,
                png::BitDepth::Sixteen,
                4,
            )?;
            frame.color_uv = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&[a, b, c, d]| [u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d])])
                .collect();
        } else {
            crate::registration::recover(&mut frame, &pixels);
        }
    }
    Ok(crate::photos::Photo {
        pixels: std::sync::Arc::new(pixels),
        observation: std::sync::Arc::new(frame),
        frame: index,
        position: pose.position,
        forward: pose.forward,
        up: pose.up,
    })
}

fn load_view(folder: &Path, retrack: bool) -> Result<(Frame, Option<Pose>), String> {
    let metadata = load_metadata(folder, retrack, false, false)?;
    let frame = load_observation(folder, metadata.intrinsics, false)?;
    Ok((frame, metadata.pose))
}

fn load_metadata(
    folder: &Path,
    retrack: bool,
    depth_only: bool,
    ordered: bool,
) -> Result<ViewMetadata, String> {
    load_selected_metadata(folder, retrack, depth_only, ordered, None)
}

fn load_selected_metadata(
    folder: &Path,
    retrack: bool,
    depth_only: bool,
    ordered: bool,
    wanted_section: Option<usize>,
) -> Result<ViewMetadata, String> {
    let metadata =
        fs::symlink_metadata(folder).map_err(|error| format!("Read view directory: {error}"))?;
    if !metadata.is_dir() {
        return Err("Expected a regular view directory.".into());
    }
    let mut json = Vec::new();
    regular_file(&folder.join("views.json"), MAX_METADATA_BYTES)?
        .take(MAX_METADATA_BYTES + 1)
        .read_to_end(&mut json)
        .map_err(|error| error.to_string())?;
    if json.len() as u64 > MAX_METADATA_BYTES {
        return Err("View metadata is too large.".into());
    }
    let manifest: Value = serde_json::from_slice(&json).map_err(|error| error.to_string())?;
    let view = manifest
        .as_array()
        .filter(|views| views.len() == 1)
        .and_then(|views| views.first())
        .ok_or("Expected exactly one archived view.")?;
    let valid_color = if depth_only {
        view["depth_only"] == true
            && view.get("aligned_color").is_none()
            && view.get("image").is_none()
            && view.get("tracked").is_none_or(|tracked| tracked == true)
    } else {
        view["aligned_color"] == "aligned-01.png"
    };
    if view["depth_mm"] != "depth-01.png" || view["invalid_depth"] != 0 || !valid_color {
        return Err("Unsupported archive depth or aligned color metadata.".into());
    }
    let intrinsics = &view["depth_intrinsics"];
    if intrinsics["size"][0].as_u64() != Some(WIDTH as u64)
        || intrinsics["size"][1].as_u64() != Some(HEIGHT as u64)
        || intrinsics["size"]
            .as_array()
            .is_none_or(|size| size.len() != 2)
    {
        return Err("Expected Kinect 640×480 depth dimensions.".into());
    }
    let fx = scalar(&intrinsics["fx"], "fx", 100.0, 2000.0)?;
    let fy = scalar(&intrinsics["fy"], "fy", 100.0, 2000.0)?;
    let cx = scalar(&intrinsics["cx"], "cx", 0.0, (WIDTH - 1) as f64)?;
    let cy = scalar(&intrinsics["cy"], "cy", 0.0, (HEIGHT - 1) as f64)?;
    let pose = if retrack {
        None
    } else {
        let section = view["room_section"].as_u64();
        if let Some(wanted) = wanted_section {
            let actual = if view.get("room_section").is_some() {
                section
            } else {
                Some(1)
            };
            if wanted == 0 || actual != Some(wanted as u64) {
                return Err("This view belongs to a different room section.".into());
            }
        } else if section.is_some_and(|n| n > 1) {
            return Err(
                "This view belongs to a separate room section. Use --recover-sections.".into(),
            );
        }
        if depth_only && view.get("room_section").is_some() && section != Some(1) {
            return Err("Invalid room section in supplemental depth metadata.".into());
        }
        if view["tracked"] == false {
            return Err("No recorded pose. Use --retrack-room to estimate it from depth.".into());
        }
        let pose = Pose {
            position: vector(view, "camera_position_m", 1000.0)?,
            forward: vector(view, "forward", 1.005)?,
            up: vector(view, "up", 1.005)?,
        };
        let forward = Vec3::from(pose.forward);
        let up = Vec3::from(pose.up);
        if Vec3::from(pose.position).length() > 1000.
            || (forward.length() - 1.).abs() > 0.005
            || (up.length() - 1.).abs() > 0.005
            || forward.dot(up).abs() > 0.005
        {
            return Err("Invalid recorded camera pose.".into());
        }
        Some(pose)
    };
    let accepted_frame = if ordered || depth_only {
        Some(
            view["accepted_frame"]
                .as_u64()
                .filter(|&number| number > 0)
                .ok_or("Invalid accepted frame number in view metadata.")?,
        )
    } else {
        None
    };
    Ok(ViewMetadata {
        accepted_frame,
        intrinsics: [fx, fy, cx, cy],
        pose,
    })
}

fn load_observation(
    folder: &Path,
    [fx, fy, cx, cy]: [f32; 4],
    depth_only: bool,
) -> Result<Frame, String> {
    let depth_png = image(
        &folder.join("depth-01.png"),
        png::ColorType::Grayscale,
        png::BitDepth::Sixteen,
        2,
    )?;
    let depth: Vec<_> = depth_png
        .as_chunks::<2>()
        .0
        .iter()
        .map(|value| u16::from_be_bytes([value[0], value[1]]))
        .collect();
    if depth.iter().any(|&depth| depth > 10_000) {
        return Err("Depth PNG contains values above the Kinect's 10,000 mm range.".into());
    }
    let rgb = if depth_only {
        Vec::new()
    } else {
        image(
            &folder.join("aligned-01.png"),
            png::ColorType::Rgb,
            png::BitDepth::Eight,
            3,
        )?
        .as_chunks::<3>()
        .0
        .to_vec()
    };
    Ok(Frame {
        width: WIDTH,
        height: HEIGHT,
        depth,
        rgb,
        color_uv: vec![],
        fx,
        fy,
        cx,
        cy,
    })
}

fn scalar(value: &Value, name: &str, min: f64, max: f64) -> Result<f32, String> {
    value
        .as_f64()
        .filter(|number| (min..=max).contains(number))
        .map(|number| number as f32)
        .ok_or_else(|| format!("Invalid {name} in view metadata."))
}

fn vector(view: &Value, name: &str, limit: f64) -> Result<[f32; 3], String> {
    let values = view[name]
        .as_array()
        .filter(|values| values.len() == 3)
        .ok_or_else(|| format!("Invalid {name} in view metadata."))?;
    let mut result = [0.; 3];
    for (component, value) in result.iter_mut().zip(values) {
        *component = scalar(value, name, -limit, limit)?;
    }
    Ok(result)
}

pub(crate) fn regular_file(path: &Path, max_bytes: u64) -> Result<File, String> {
    let metadata =
        fs::symlink_metadata(path).map_err(|error| format!("Read {}: {error}", path.display()))?;
    if !metadata.is_file() || metadata.len() > max_bytes {
        return Err(format!(
            "Expected a regular file under {max_bytes} bytes at {}.",
            path.display()
        ));
    }
    File::open(path).map_err(|error| format!("Open {}: {error}", path.display()))
}

fn image(
    path: &Path,
    color: png::ColorType,
    bits: png::BitDepth,
    bytes_per_pixel: usize,
) -> Result<Vec<u8>, String> {
    sized_image(path, color, bits, bytes_per_pixel, [WIDTH, HEIGHT])
}
fn sized_image(
    path: &Path,
    color: png::ColorType,
    bits: png::BitDepth,
    bytes_per_pixel: usize,
    [width, height]: [usize; 2],
) -> Result<Vec<u8>, String> {
    let file = regular_file(path, MAX_PNG_BYTES)?.take(MAX_PNG_BYTES + 1);
    let mut decoder = png::Decoder::new(BufReader::new(file));
    decoder.set_limits(png::Limits {
        bytes: MAX_PNG_BYTES as usize,
    });
    let mut reader = decoder
        .read_info()
        .map_err(|error| format!("Decode {}: {error}", path.display()))?;
    let info = reader.info();
    let complete = width == crate::hires::WIDTH
        && height == crate::hires::HEIGHT
        && info.height == crate::hires::COMPLETE_HEIGHT as u32;
    let expected_bytes = width
        * if complete {
            crate::hires::COMPLETE_HEIGHT
        } else {
            height
        }
        * bytes_per_pixel;
    if info.width != width as u32
        || (info.height != height as u32 && !complete)
        || info.color_type != color
        || info.bit_depth != bits
        || info.animation_control.is_some()
        || reader.output_buffer_size() != expected_bytes
    {
        return Err(format!("Unexpected image format at {}.", path.display()));
    }
    let mut bytes = vec![0; expected_bytes];
    let output = reader
        .next_frame(&mut bytes)
        .map_err(|error| format!("Decode {}: {error}", path.display()))?;
    if output.buffer_size() != expected_bytes {
        return Err(format!("Incomplete PNG frame at {}.", path.display()));
    }
    reader
        .finish()
        .map_err(|error| format!("Decode {}: {error}", path.display()))?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{archive::Archive, photos::Photo};
    use std::sync::Arc;

    fn depth_patch(mm: u16) -> Vec<u16> {
        let mut depth = vec![0; WIDTH * HEIGHT];
        for row in depth
            .as_chunks_mut::<WIDTH>()
            .0
            .iter_mut()
            .skip(160)
            .take(160)
        {
            row[240..400].fill(mm);
        }
        depth
    }

    fn supplemental(path: &Path, frame: u64, x: f32, mm: u16) -> Value {
        fs::create_dir(path).unwrap();
        let mut png = png::Encoder::new(
            File::create(path.join("depth-01.png")).unwrap(),
            WIDTH as u32,
            HEIGHT as u32,
        );
        png.set_color(png::ColorType::Grayscale);
        png.set_depth(png::BitDepth::Sixteen);
        png.write_header()
            .unwrap()
            .write_image_data(
                &depth_patch(mm)
                    .into_iter()
                    .flat_map(u16::to_be_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        let metadata = serde_json::json!([{
            "depth_only": true, "depth_mm": "depth-01.png", "invalid_depth": 0,
            "accepted_frame": frame,
            "camera_position_m": [x, 0., 0.], "forward": [0., 0., -1.], "up": [0., 1., 0.],
            "depth_intrinsics": {"size": [WIDTH, HEIGHT], "fx": 580., "fy": 580., "cx": 320., "cy": 240.}
        }]);
        fs::write(path.join("views.json"), metadata.to_string()).unwrap();
        metadata
    }

    #[test]
    fn rebuild_merges_supplemental_geometry_in_accepted_order() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("archive");
        let mut archive = Archive::start(&root).unwrap();
        let color = [80, 92, 126];
        let photo = |frame, x, color: Option<[u8; 3]>| {
            let rgb = color.map_or_else(Vec::new, |pixel| vec![pixel; WIDTH * HEIGHT]);
            Photo {
                pixels: Arc::new(rgb.clone()),
                observation: Arc::new(Frame {
                    width: WIDTH,
                    height: HEIGHT,
                    depth: depth_patch(1600),
                    rgb,
                    color_uv: Vec::new(),
                    fx: 580.,
                    fy: 580.,
                    cx: 320.,
                    cy: 240.,
                }),
                position: [x, 0., 0.],
                forward: [0., 0., -1.],
                up: [0., 1., 0.],
                frame,
            }
        };
        archive.submit(photo(3, 0., Some(color)));
        archive.submit_depth(photo(3, -3., None), 0);
        archive.submit_depth(photo(7, 2.5, None), 0);
        archive.submit_depth(photo(1, 1.3, None), 0);
        archive.submit_depth(photo(8, -5., None), 1);
        archive.finish().unwrap();
        fs::create_dir(root.join(".writing-depth-000005")).unwrap();

        assert_eq!(view_directories(&root).unwrap(), [root.join("view-000001")]);
        assert!(playback_frame(&root.join("depth-000001")).is_err());
        let plan = replay_order(archive_entries(&root, true).unwrap(), false, true);
        let names: Vec<_> = plan
            .iter()
            .map(|input| input.view.path.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "depth-000003",
                "view-000001",
                "depth-000001",
                "depth-000002",
                "depth-000004"
            ]
        );
        assert!(plan[4]
            .metadata
            .as_ref()
            .err()
            .unwrap()
            .contains("separate room section"));

        let output = temp.path().join("rebuilt.ply");
        rebuild(&root, &output, 16.).unwrap();
        let mesh = export::load(&output).unwrap();
        assert!(mesh
            .vertices
            .iter()
            .any(|vertex| vertex.color[..3] == color));
        assert!(mesh.vertices.iter().any(|vertex| vertex.position[0] > 1.));
        assert!(mesh.vertices.iter().any(|vertex| vertex.position[0] > 2.));
        assert!(mesh.vertices.iter().all(|vertex| vertex.position[0] > -1.));

        let legacy = temp.path().join("retracked.ply");
        retrack(&root, &legacy, 16.).unwrap();
        let mesh = export::load(&legacy).unwrap();
        assert!(mesh
            .vertices
            .iter()
            .all(|vertex| vertex.position[0].abs() < 0.5));

        fs::write(root.join("view-000001/aligned-01.png"), b"truncated").unwrap();
        let fallback = temp.path().join("fallback.ply");
        rebuild(&root, &fallback, 16.).unwrap();
        let mesh = export::load(&fallback).unwrap();
        assert!(mesh.vertices.iter().any(|vertex| vertex.position[0] < -2.));
    }

    #[test]
    fn rejects_invalid_supplemental_metadata_and_depth_samples() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("depth-000001");
        let metadata = supplemental(&path, 1, 0., 10_001);
        let valid = load_metadata(&path, false, true, true).unwrap();
        assert!(load_observation(&path, valid.intrinsics, true)
            .err()
            .unwrap()
            .contains("10,000 mm"));
        for (key, value) in [
            ("depth_mm", serde_json::json!("../depth-01.png")),
            ("depth_only", serde_json::json!(false)),
            ("image", serde_json::json!("view-01.png")),
            ("accepted_frame", serde_json::json!(0)),
            ("room_section", serde_json::json!("1")),
            ("forward", serde_json::json!([0., 0., -2.])),
        ] {
            let mut invalid = metadata.clone();
            invalid[0][key] = value;
            fs::write(path.join("views.json"), invalid.to_string()).unwrap();
            assert!(load_metadata(&path, false, true, true).is_err(), "{key}");
        }
        let output = temp.path().join("invalid.ply");
        assert!(rebuild(temp.path(), &output, 16.).is_err());
        assert!(!output.exists());
    }

    #[test]
    fn native_hd_photo_preserves_last_row_and_exact_projection() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("view-000001");
        let mut pixels = vec![[5, 20, 55]; 1280 * 960];
        *pixels.last_mut().unwrap() = [70, 32, 19];
        let mut coordinates = vec![[0, 0]; WIDTH * HEIGHT];
        coordinates[111] = [12345, 59911];
        crate::photos::save_all(
            &[Photo {
                pixels: Arc::new(pixels),
                observation: Arc::new(Frame {
                    width: WIDTH,
                    height: HEIGHT,
                    depth: vec![1500; WIDTH * HEIGHT],
                    rgb: vec![[5, 20, 55]; WIDTH * HEIGHT],
                    color_uv: coordinates,
                    fx: 580.,
                    fy: 580.,
                    cx: 320.,
                    cy: 240.,
                }),
                position: [0.; 3],
                forward: [0., 0., -1.],
                up: [0., 1., 0.],
                frame: 1,
            }],
            &folder,
        )
        .unwrap();
        let loaded = photo(&folder, 1).unwrap();
        assert_eq!(loaded.pixels.len(), 1280 * 960);
        assert_eq!(loaded.pixels.last(), Some(&[70, 32, 19]));
        assert_eq!(loaded.observation.color_uv[111], [12345, 59911]);
        assert_eq!(loaded.observation.color_uv[112], [0, 0]);
        fs::write(folder.join("uv-01.png"), b"truncated").unwrap();
        assert!(photo(&folder, 1).is_err());
    }
    #[test]
    fn body_replay_skips_a_wall_and_a_disconnected_second_subject() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("archive");
        let mut archive = Archive::start(&root).unwrap();
        for (frame, x) in [(1, 0.), (2, 0.), (3, 2.)] {
            let mut depth = vec![2900; WIDTH * HEIGHT];
            if frame != 2 {
                for y in 32..HEIGHT {
                    let half = if y < 110 { 38 } else { 90 };
                    for x in 320 - half..320 + half {
                        depth[y * WIDTH + x] = 1220 + x.abs_diff(320) as u16 / 3;
                    }
                }
            }
            let pixels = vec![[32, 64, 90]; WIDTH * HEIGHT];
            archive.submit(Photo {
                pixels: Arc::new(pixels.clone()),
                observation: Arc::new(Frame {
                    width: WIDTH,
                    height: HEIGHT,
                    depth,
                    rgb: pixels,
                    color_uv: vec![],
                    fx: 580.,
                    fy: 580.,
                    cx: 320.,
                    cy: 240.,
                }),
                up: [0., 1., 0.],
                position: [x, 0., 0.],
                forward: [0., 0., -1.],
                frame,
            });
        }
        archive.finish().unwrap();
        let output = temp.path().join("body.ply");
        rebuild_body(&root, &output, 6.).unwrap();
        let model = export::load(&output).unwrap();
        assert!(!model.indices.is_empty());
        assert!(model
            .vertices
            .iter()
            .all(|v| v.position[0].abs() < 0.3 && v.position[2] > -1.4));
        assert!(rebuild_body(&root, &output, 6.).is_err());
    }

    #[test]
    fn rebuilds_completed_views_from_an_interrupted_archive() {
        let temp = tempfile::tempdir().unwrap();
        let archive_path = temp.path().join("archive");
        let output = temp.path().join("room.ply");
        let mut archive = Archive::start(&archive_path).unwrap();
        let mut depth = vec![0; WIDTH * HEIGHT];
        for row in depth
            .as_chunks_mut::<WIDTH>()
            .0
            .iter_mut()
            .skip(160)
            .take(160)
        {
            row[240..400].fill(1600);
        }
        archive.submit(Photo {
            pixels: Arc::new(vec![[80, 92, 126]; WIDTH * HEIGHT]),
            observation: Arc::new(Frame {
                width: WIDTH,
                height: HEIGHT,
                depth,
                rgb: vec![[80, 92, 126]; WIDTH * HEIGHT],
                color_uv: vec![],
                fx: 580.,
                fy: 580.,
                cx: 320.,
                cy: 240.,
            }),
            up: [0., 1., 0.],
            position: [0.25, 0., -0.1],
            forward: [0., 0., -1.],
            frame: 12,
        });
        archive.finish().unwrap();
        fs::remove_file(archive_path.join("archive.json")).unwrap();
        let valid = archive_path.join("view-000001");
        let broken = archive_path.join("view-000002");
        fs::create_dir(&broken).unwrap();
        fs::copy(valid.join("views.json"), broken.join("views.json")).unwrap();
        fs::write(broken.join("depth-01.png"), b"truncated").unwrap();
        fs::write(archive_path.join("view-000003"), "").unwrap();
        fs::create_dir(archive_path.join(".writing-unpublished")).unwrap();

        rebuild(&archive_path, &output, 16.).unwrap();
        let model = export::load(&output).unwrap();
        assert!(!model.indices.is_empty());
        assert!(model.vertices.iter().any(|vertex| vertex.color[1] == 92));
        assert!(model
            .vertices
            .iter()
            .all(|vertex| (vertex.position[2] + 1.7).abs() < 0.05));
        assert!(rebuild(&archive_path, &output, 16.).is_err());
        let path = valid.join("views.json");
        let mut views: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        views[0]["room_section"] = serde_json::json!(2);
        fs::write(&path, views.to_string()).unwrap();
        assert!(load_view(&valid, false).is_err());
        assert!(playback_frame(&valid).is_ok());
        views[0]["room_section"] = serde_json::json!(1);
        views[0]["forward"] = serde_json::json!([0., 0., -1.23]);
        fs::write(&path, views.to_string()).unwrap();
        assert!(load_view(&valid, false).is_err());
        let sections = temp.path().join("Recovered");
        let meshes = recover(&archive_path, &sections, 16.).unwrap();
        assert_eq!(meshes.len(), 1);
        assert!(recover(&archive_path, &sections, 16.).is_err());
        let report: Value =
            serde_json::from_slice(&fs::read(sections.join("sections.json")).unwrap()).unwrap();
        assert_eq!(report["sections"][0]["views"][0]["view"], "view-000001");
        assert_eq!(report["skipped"].as_array().unwrap().len(), 2);
        let fresh = temp.path().join("retracked.ply");
        retrack(&archive_path, &fresh, 16.).unwrap();
        assert!(export::load(&fresh)
            .unwrap()
            .vertices
            .iter()
            .all(|v| (v.position[2] + 1.6).abs() < 0.05));
    }

    #[test]
    fn a_room_return_after_two_rejected_views_keeps_its_coordinate_system() {
        let (_temp, meshes, report) = room_return(false);
        assert_eq!(meshes.len(), 1);
        assert_eq!(report["sections"].as_array().unwrap().len(), 1);
        assert_eq!(report["sections"][0]["views"][0]["view"], "view-000001");
        assert_eq!(report["sections"][0]["views"][1]["view"], "view-000004");
        assert_eq!(report["skipped"][0]["view"], "view-000002");
        assert_eq!(report["skipped"][1]["view"], "view-000003");
    }

    #[test]
    fn overlapping_close_views_recover_separately_without_splitting_the_room() {
        let (_temp, meshes, report) = room_return(true);
        assert_eq!(meshes.len(), 2);
        assert_eq!(report["skipped"], serde_json::json!([]));
        let parts = &report["sections"];
        assert_eq!(parts[0]["views"][1]["view"], "view-000004");
        assert_eq!(parts[1]["file"], "Detail-001.ply");
        assert_eq!(parts[1]["views"][0]["view"], "view-000002");
        assert_eq!(parts[1]["views"][1]["view"], "view-000003");
        assert_eq!(parts[1]["voxel_mm"], 4.0);
        for path in meshes {
            let is_detail = path.ends_with("Detail-001.ply");
            let model = export::load(&path).unwrap();
            assert!(!model.indices.is_empty());
            assert!(model
                .vertices
                .iter()
                .all(|v| (v.position[2] > -0.70) == is_detail));
        }
    }

    fn room_return(close: bool) -> (tempfile::TempDir, Vec<PathBuf>, Value) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("archive");
        let mut archive = Archive::start(&root).unwrap();
        let corner: Vec<_> = (0..WIDTH * HEIGHT)
            .map(|i| {
                let x = (i % WIDTH) as f32 - 320.;
                let y = (i / WIDTH) as f32 - 240.;
                let side = if x < 0. {
                    -0.54 * 580. / x
                } else {
                    f32::INFINITY
                };
                let floor = if y > 0. {
                    0.48 * 580. / y
                } else {
                    f32::INFINITY
                };
                (1.6_f32.min(side).min(floor) * 1000.).round() as u16
            })
            .collect();
        let turned = if close {
            corner.iter().map(|&d| (d * 2 / 5).max(460)).collect()
        } else {
            vec![3150; WIDTH * HEIGHT]
        };
        let color = Arc::new(vec![[80, 92, 126]; WIDTH * HEIGHT]);
        for (index, depth) in [&corner, &turned, &turned, &corner].into_iter().enumerate() {
            archive.submit(Photo {
                frame: index + 1,
                pixels: Arc::clone(&color),
                observation: Arc::new(Frame {
                    width: WIDTH,
                    height: HEIGHT,
                    depth: depth.clone(),
                    rgb: color.as_ref().clone(),
                    color_uv: Vec::new(),
                    fx: 580.,
                    fy: 580.,
                    cx: 320.,
                    cy: 240.,
                }),
                position: [0.; 3],
                forward: [0., 0., -1.],
                up: [0., 1., 0.],
            });
        }
        archive.finish().unwrap();
        let output = temp.path().join("sections");
        let meshes = recover(&root, &output, 20.).unwrap();
        let report: Value =
            serde_json::from_slice(&fs::read(output.join("sections.json")).unwrap()).unwrap();
        (temp, meshes, report)
    }

    #[test]
    fn invalid_archive_does_not_publish_output() {
        let temp = tempfile::tempdir().unwrap();
        let view = temp.path().join("view-000001");
        fs::create_dir(&view).unwrap();
        fs::write(view.join("views.json"), "[{}]").unwrap();
        let output = temp.path().join("room.ply");
        let error = rebuild(temp.path(), &output, 8.).unwrap_err();
        assert!(error.contains("Skipped 1 of 1"));
        assert!(error.contains("view-000001"));
        assert!(!output.exists());
    }
}
