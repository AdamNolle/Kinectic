//! Rebuild a room mesh from saved RGB-D observations and their camera poses.

use crate::{export, fusion::Fusion, Frame};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};

const WIDTH: usize = 640;
const HEIGHT: usize = 480;
const MAX_VIEW_COUNT: usize = 100_000;
const MAX_METADATA_BYTES: u64 = 16 * 1024;
const MAX_PNG_BYTES: u64 = 8 * 1024 * 1024;

pub fn rebuild(folder: &Path, output: &Path, voxel_mm: f32) -> Result<(), String> {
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
    let views = view_directories(folder)?;
    let mut fusion = Fusion::new(voxel_mm);
    for view in views {
        let result = (|| {
            let (frame, pose) = load_view(&view)?;
            fusion.replay(&frame, pose.position, pose.forward, pose.up)
        })();
        result.map_err(|error| format!("Replay {}: {error}", view.display()))?;
    }
    let model = fusion.model();
    if model.indices.is_empty() {
        return Err("The replay produced no room surface between 0.7 and 4 meters.".into());
    }
    export::save_new(output, &model).map_err(|error| format!("Save replay mesh: {error}"))
}

fn view_directories(folder: &Path) -> Result<Vec<PathBuf>, String> {
    let entries = fs::read_dir(folder).map_err(|error| format!("Open archive: {error}"))?;
    let mut views = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| format!("Read archive directory: {error}"))?;
        let name = entry.file_name();
        let Some(number) = name.to_str().and_then(|name| name.strip_prefix("view-")) else {
            continue;
        };
        if number.len() != 6 || !number.bytes().all(|digit| digit.is_ascii_digit()) {
            continue;
        }
        if !entry
            .file_type()
            .map_err(|error| error.to_string())?
            .is_dir()
        {
            return Err(format!(
                "Expected a view directory at {}.",
                entry.path().display()
            ));
        }
        if views.len() == MAX_VIEW_COUNT {
            return Err("The archive contains too many views to replay.".into());
        }
        views.push(entry.path());
    }
    if views.is_empty() {
        return Err("The archive has no completed RGB-D views.".into());
    }
    views.sort_unstable();
    Ok(views)
}

struct Pose {
    position: [f32; 3],
    forward: [f32; 3],
    up: [f32; 3],
}

fn load_view(folder: &Path) -> Result<(Frame, Pose), String> {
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
    if view["depth_mm"] != "depth-01.png"
        || view["aligned_color"] != "aligned-01.png"
        || view["invalid_depth"] != 0
    {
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
    let pose = Pose {
        position: vector(view, "camera_position_m", 1000.0)?,
        forward: vector(view, "forward", 1.005)?,
        up: vector(view, "up", 1.005)?,
    };
    let depth_png = image(
        &folder.join("depth-01.png"),
        png::ColorType::Grayscale,
        png::BitDepth::Sixteen,
        2,
    )?;
    let rgb_png = image(
        &folder.join("aligned-01.png"),
        png::ColorType::Rgb,
        png::BitDepth::Eight,
        3,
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
    let rgb = rgb_png
        .as_chunks::<3>()
        .0
        .iter()
        .map(|pixel| [pixel[0], pixel[1], pixel[2]])
        .collect();
    Ok((
        Frame {
            width: WIDTH,
            height: HEIGHT,
            depth,
            rgb,
            color_uv: vec![],
            fx,
            fy,
            cx,
            cy,
        },
        pose,
    ))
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

fn regular_file(path: &Path, max_bytes: u64) -> Result<File, String> {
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
    let file = regular_file(path, MAX_PNG_BYTES)?.take(MAX_PNG_BYTES + 1);
    let mut decoder = png::Decoder::new(BufReader::new(file));
    decoder.set_limits(png::Limits {
        bytes: MAX_PNG_BYTES as usize,
    });
    let mut reader = decoder
        .read_info()
        .map_err(|error| format!("Decode {}: {error}", path.display()))?;
    let info = reader.info();
    let expected_bytes = WIDTH * HEIGHT * bytes_per_pixel;
    if info.width != WIDTH as u32
        || info.height != HEIGHT as u32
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

    #[test]
    fn rebuilds_a_ply_from_an_rgbd_archive_without_its_final_summary() {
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

        rebuild(&archive_path, &output, 16.).unwrap();
        let model = export::load(&output).unwrap();
        assert!(!model.indices.is_empty());
        assert!(model.vertices.iter().any(|vertex| vertex.color[1] == 92));
        assert!(model
            .vertices
            .iter()
            .all(|vertex| (vertex.position[2] + 1.7).abs() < 0.05));
        assert!(rebuild(&archive_path, &output, 16.).is_err());
    }

    #[test]
    fn invalid_archive_does_not_publish_output() {
        let temp = tempfile::tempdir().unwrap();
        let view = temp.path().join("view-000001");
        fs::create_dir(&view).unwrap();
        fs::write(view.join("views.json"), "[{}]").unwrap();
        let output = temp.path().join("room.ply");
        assert!(rebuild(temp.path(), &output, 8.)
            .unwrap_err()
            .contains("view-000001"));
        assert!(!output.exists());
    }
}
