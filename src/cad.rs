use crate::export;
use serde_json::json;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const READ_ME: &str = include_str!("../docs/cad.md");
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

pub fn bundle(ply: &Path, dest: &Path) -> Result<(), String> {
    create_bundle(ply, dest).map_err(|error| format!("CAD bundle {}: {error}", dest.display()))
}

fn create_bundle(ply: &Path, dest: &Path) -> io::Result<()> {
    match dest.symlink_metadata() {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination already exists",
            ))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let model = export::load(ply)?;
    if model.vertices.is_empty() || model.indices.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the PLY must contain a triangle mesh",
        ));
    }

    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for vertex in &model.vertices {
        let [x, y, z] = vertex.position.map(f64::from);
        for (axis, coordinate) in [x, -z, y].into_iter().enumerate() {
            min[axis] = min[axis].min(coordinate);
            max[axis] = max[axis].max(coordinate);
        }
    }
    let extent: [f64; 3] = std::array::from_fn(|axis| max[axis] - min[axis]);
    let center: [f64; 3] = std::array::from_fn(|axis| (max[axis] + min[axis]) / 2.0);
    let mm = |point: [f64; 3]| point.map(|value| value * 1000.0);
    let manifest = json!({
        "schema_version": 1,
        "source_file": ply.file_name().and_then(OsStr::to_str),
        "vertex_count": model.vertices.len(),
        "triangle_count": model.indices.len() / 3,
        "source_coordinates": { "x": "right", "y": "up", "z": "toward sensor", "mesh_units": "m" },
        "cad_coordinates": { "x": "source x", "y": "negative source z", "z": "source y" },
        "cad_bounds_mm": { "min": mm(min), "max": mm(max), "size": mm(extent), "center": mm(center) },
        "files": {
            "scan.ply": { "geometry_units": "m", "coordinates": "source", "vertex_rgba": true },
            "scan.stl": { "geometry_units": "mm", "coordinates": "source", "vertex_rgba": false },
            "scan.scad": { "geometry_units": "mm", "coordinates": "cad" },
            "scan.blend": { "geometry_units": "m", "coordinates": "cad", "generated_by": "setup_blender.py" }
        }
    });

    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut staging = Staging::create(parent)?;
    export::save(&staging.0.join("scan.ply"), &model)?;
    export::save(&staging.0.join("scan.stl"), &model)?;
    let json = serde_json::to_string_pretty(&manifest).map_err(io::Error::other)?;
    fs::write(staging.0.join("measurements.json"), format!("{json}\n"))?;
    fs::write(staging.0.join("setup_blender.py"), BLENDER)?;
    let scad = format!(
        "scan_min_mm = {:?};\nscan_size_mm = {:?};\n\n{OPENSCAD}",
        mm(min),
        mm(extent)
    );
    fs::write(staging.0.join("scan.scad"), scad)?;
    fs::write(staging.0.join("README.md"), READ_ME)?;
    publish_new_directory(&staging.0, dest)?;
    staging.1 = true;
    Ok(())
}

struct Staging(PathBuf, bool);

impl Staging {
    fn create(parent: &Path) -> io::Result<Self> {
        loop {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!(".kinectic-cad-{}-{id}.tmp", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path, false)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if !self.1 {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(windows)]
pub(crate) fn publish_new_directory(source: &Path, dest: &Path) -> io::Result<()> {
    // std::fs::rename can replace an empty destination on Windows.
    // MoveFileW refuses an existing path even if a directory race occurs.
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileW(source: *const u16, dest: *const u16) -> i32;
    }
    fn wide(path: &Path) -> io::Result<Vec<u16>> {
        let mut path: Vec<_> = path.as_os_str().encode_wide().collect();
        if path.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Null character in path",
            ));
        }
        path.push(0);
        Ok(path)
    }
    let source = wide(source)?;
    let dest = wide(dest)?;
    // Both null-terminated buffers outlive the synchronous call.
    if unsafe { MoveFileW(source.as_ptr(), dest.as_ptr()) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn publish_new_directory(source: &Path, dest: &Path) -> io::Result<()> {
    use std::ffi::{c_char, c_int, c_uint, CString};
    use std::os::unix::ffi::OsStrExt;

    let source_c = CString::new(source.as_os_str().as_bytes())?;
    let dest_c = CString::new(dest.as_os_str().as_bytes())?;
    #[cfg(target_os = "linux")]
    let result = {
        const AT_FDCWD: c_int = -100;
        const RENAME_NOREPLACE: c_uint = 1;
        unsafe extern "C" {
            fn renameat2(
                old_dir: c_int,
                old: *const c_char,
                new_dir: c_int,
                new: *const c_char,
                flags: c_uint,
            ) -> c_int;
        }
        // Both C strings live through the call. Renaming siblings stays on the same filesystem.
        unsafe {
            renameat2(
                AT_FDCWD,
                source_c.as_ptr(),
                AT_FDCWD,
                dest_c.as_ptr(),
                RENAME_NOREPLACE,
            )
        }
    };
    #[cfg(target_os = "macos")]
    let result = {
        const RENAME_EXCL: c_uint = 4;
        unsafe extern "C" {
            fn renamex_np(old: *const c_char, new: *const c_char, flags: c_uint) -> c_int;
        }
        // Both C strings live through the call.
        unsafe { renamex_np(source_c.as_ptr(), dest_c.as_ptr(), RENAME_EXCL) }
    };
    if result == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    // WSL's Windows mounts reject RENAME_NOREPLACE with EINVAL.
    #[cfg(target_os = "linux")]
    if matches!(error.raw_os_error(), Some(22 | 38 | 95)) {
        return publish_reserved(source, dest);
    }
    Err(error)
}

#[cfg(target_os = "linux")]
fn publish_reserved(source: &Path, dest: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    // mkdir atomically claims a new name. Only an empty reservation is
    // visible before rename publishes all the files at once.
    fs::DirBuilder::new().mode(0o700).create(dest)?;
    if let Err(error) = fs::rename(source, dest) {
        let _ = fs::remove_dir(dest);
        return Err(error);
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn reserved_publication_requires_a_fresh_name_and_moves_all_files() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("stage");
    let existing = root.path().join("existing");
    let dest = root.path().join("views");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("views.json"), "[]").unwrap();
    fs::create_dir(&existing).unwrap();
    assert_eq!(
        publish_reserved(&source, &existing).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read_dir(&existing).unwrap().count(), 0);
    publish_reserved(&source, &dest).unwrap();
    assert_eq!(fs::read_to_string(dest.join("views.json")).unwrap(), "[]");
    assert!(!source.exists());
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(crate) fn publish_new_directory(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "atomic directory publication is unavailable on this platform",
    ))
}

const BLENDER: &str = r#"from pathlib import Path
import math
import bpy
from mathutils import Matrix, Vector

root = Path(__file__).resolve().parent
output = root / "scan.blend"
if output.exists():
    raise FileExistsError(f"Move or rename the existing file before regenerating it: {output}")

bpy.ops.wm.read_factory_settings(use_empty=True)
scene = bpy.context.scene
scene.unit_settings.system = 'METRIC'
scene.unit_settings.scale_length = 1
scene.unit_settings.length_unit = 'MILLIMETERS'
bpy.ops.wm.ply_import(
    filepath=str(root / "scan.ply"), global_scale=1.0,
    forward_axis='Y', up_axis='Z', import_colors='SRGB',
)
scan = bpy.context.object
scan.name = "Kinectic scan"
scan.data.transform(Matrix.Rotation(math.pi / 2, 4, 'X'))
scan.data.update()

material = bpy.data.materials.new("Scan vertex color")
material.use_nodes = True
material.diffuse_color = (0.54, 0.64, 0.72, 1.0)
nodes = material.node_tree.nodes
surface = nodes.get("Principled BSDF")
surface.inputs["Base Color"].default_value = material.diffuse_color
surface.inputs["Roughness"].default_value = 0.85
if len(scan.data.color_attributes):
    color = nodes.new("ShaderNodeVertexColor")
    color.layer_name = scan.data.color_attributes[0].name
    material.node_tree.links.new(color.outputs["Color"], surface.inputs["Base Color"])
scan.data.materials.append(material)
scan["geometry_units"] = "metres"
scan["coordinate_transform"] = "(source X, -source Z, source Y)"

corners = [Vector(corner) for corner in scan.bound_box]
center = sum(corners, Vector()) / len(corners)
diagonal = max((corners[6] - corners[0]).length, 0.001)
def aim(obj, target):
    obj.rotation_euler = (target - obj.location).to_track_quat('-Z', 'Y').to_euler()

camera_data = bpy.data.cameras.new("Scan camera")
camera = bpy.data.objects.new("Scan camera", camera_data)
scene.collection.objects.link(camera)
camera.location = center + Vector((1, -2, 1.2)).normalized() * diagonal * 2
aim(camera, center)
camera_data.type = 'ORTHO'
camera_data.ortho_scale = diagonal * 1.25
camera_data.clip_start = max(diagonal * 0.001, 0.000001)
camera_data.clip_end = max(diagonal * 10, 1)
scene.camera = camera
scene.render.resolution_x = 1200
scene.render.resolution_y = 1200
scene.render.resolution_percentage = 100

for name, offset, power in [
    ("Key", (1, -1, 2), 420),
    ("Fill", (-2, -1, 0.8), 220),
    ("Rim", (0, 2, 1.3), 280),
]:
    data = bpy.data.lights.new(name, 'AREA')
    data.energy = power * diagonal ** 2
    data.shape = 'DISK'
    data.size = diagonal
    light = bpy.data.objects.new(name, data)
    scene.collection.objects.link(light)
    light.location = center + Vector(offset).normalized() * diagonal
    aim(light, center)

world = bpy.data.worlds.new("Neutral studio")
world.use_nodes = True
world.node_tree.nodes.get("Background").inputs["Strength"].default_value = 0.28
scene.world = world
for screen in bpy.data.screens:
    for area in screen.areas:
        if area.type == 'VIEW_3D':
            view = area.spaces.active
            view.shading.color_type = 'VERTEX'
            view.clip_start = camera_data.clip_start
            view.clip_end = camera_data.clip_end
            view.region_3d.view_location = center
            view.region_3d.view_rotation = camera.rotation_euler.to_quaternion()
            view.region_3d.view_distance = diagonal * 1.4
            view.region_3d.view_perspective = 'ORTHO'

bpy.ops.wm.save_as_mainfile(filepath=str(output))
"#;

const OPENSCAD: &str = r#"/* [Display] */
show_scan = true;
show_reference_box = false;
show_section = false;

/* [Section] */
section_height_mm = 0;
section_thickness_mm = 2;

/* [Hidden] */
padding = max(1, max(scan_size_mm) * 0.03);

module scan_mesh() {
    rotate([90, 0, 0]) import("scan.stl", convexity = 10);
}

module section(height_mm, thickness_mm) {
    intersection() {
        scan_mesh();
        translate([
            scan_min_mm[0] - padding, scan_min_mm[1] - padding,
            scan_min_mm[2] + height_mm - thickness_mm / 2
        ])
        cube([scan_size_mm[0] + 2 * padding, scan_size_mm[1] + 2 * padding, thickness_mm]);
    }
}

module reference_box() {
    %translate(scan_min_mm) cube(scan_size_mm);
}

if (show_scan && !show_section) scan_mesh();
if (show_section && section_thickness_mm > 0) section(section_height_mm, section_thickness_mm);
if (show_reference_box) reference_box();
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fusion::{Model, Vertex};

    fn tetrahedron(path: &Path) {
        let model = Model {
            vertices: [
                [0.0, 0.0, 0.0],
                [0.1, 0.0, 0.0],
                [0.0, 0.3, 0.0],
                [0.0, 0.0, -0.2],
            ]
            .map(|position| Vertex {
                position,
                color: [255, 64, 0, 255],
            })
            .to_vec(),
            indices: vec![0, 2, 1, 0, 1, 3, 0, 3, 2, 1, 2, 3],
        };
        export::save(path, &model).unwrap();
    }

    #[test]
    fn publishes_meshes_and_metric_manifest() {
        let dir = Staging::create(&std::env::temp_dir()).unwrap();
        let source = dir.0.join("source.ply");
        let dest = dir.0.join("cad");
        tetrahedron(&source);
        bundle(&source, &dest).unwrap();
        let ply = export::load(&dest.join("scan.ply")).unwrap();
        assert_eq!(ply.vertices[0].color, [255, 64, 0, 255]);
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(dest.join("measurements.json")).unwrap()).unwrap();
        for (size, expected) in manifest["cad_bounds_mm"]["size"]
            .as_array()
            .unwrap()
            .iter()
            .zip([100.0, 200.0, 300.0])
        {
            assert!((size.as_f64().unwrap() - expected).abs() < 0.001);
        }
        let stl = fs::read(dest.join("scan.stl")).unwrap();
        assert_eq!(stl.len(), 84 + 4 * 50);
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 6);
    }

    #[test]
    fn directory_publisher_preserves_an_empty_destination_created_after_staging() {
        let root = tempfile::tempdir().unwrap();
        let staged = tempfile::tempdir_in(root.path()).unwrap();
        fs::write(staged.path().join("staged"), b"ready").unwrap();
        let dest = root.path().join("destination");
        fs::create_dir(&dest).unwrap();

        assert!(publish_new_directory(staged.path(), &dest).is_err());
        assert!(staged.path().join("staged").is_file());
        assert_eq!(fs::read_dir(dest).unwrap().count(), 0);
    }

    #[test]
    fn refuses_existing_destination_and_only_one_concurrent_publish_succeeds() {
        let dir = Staging::create(&std::env::temp_dir()).unwrap();
        let source = dir.0.join("source.ply");
        let dest = dir.0.join("cad");
        tetrahedron(&source);
        fs::create_dir(&dest).unwrap();
        assert!(bundle(&source, &dest).is_err());
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
        fs::remove_dir(&dest).unwrap();

        let barrier = std::sync::Barrier::new(2);
        let publish = || {
            barrier.wait();
            bundle(&source, &dest)
        };
        std::thread::scope(|scope| {
            let other = scope.spawn(publish);
            assert_ne!(publish().is_ok(), other.join().unwrap().is_ok());
        });
        assert_eq!(fs::read_dir(dest).unwrap().count(), 6);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
    }
}
