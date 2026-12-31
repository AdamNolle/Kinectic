//! Keep a small set of original camera photos for review, separate from mesh colors.
use glam::Vec3;
use std::io::ErrorKind;
use std::{path::Path, sync::Arc};
pub type Pixels = Arc<Vec<[u8; 3]>>;

pub fn hd_height(count: usize) -> Option<usize> {
    [crate::hires::HEIGHT, crate::hires::COMPLETE_HEIGHT]
        .into_iter()
        .find(|h| count == crate::hires::WIDTH * h)
}

#[derive(Clone)]
pub struct Photo {
    pub pixels: Pixels,
    pub observation: Arc<crate::Frame>,
    pub up: [f32; 3],
    pub position: [f32; 3],
    pub forward: [f32; 3],
    pub frame: usize,
}
pub fn size(pixels: &[[u8; 3]]) -> [usize; 2] {
    if let Some(h) = hd_height(pixels.len()) {
        [crate::hires::WIDTH, h]
    } else {
        [640, 480]
    }
}
impl Photo {
    fn quality(&self) -> u64 {
        let [w, _] = size(&self.pixels);
        self.pixels
            .chunks_exact(w)
            .step_by(9)
            .map(|line| {
                line.windows(2)
                    .step_by(7)
                    .map(|p| u64::from(p[1][1].abs_diff(p[0][1])))
                    .sum::<u64>()
            })
            .sum()
    }
    pub fn retain(self, photos: &mut Vec<Photo>) {
        let pos = Vec3::from(self.position);
        let view = Vec3::from(self.forward);
        if let Some(existing) = photos.iter_mut().find(|p| {
            Vec3::from(p.position).distance(pos) < 0.10 && Vec3::from(p.forward).dot(view) > 0.9945
        }) {
            if self.quality() > existing.quality() {
                *existing = self;
            }
            return;
        }
        if photos.len() == 24 {
            photos.remove(1);
        }
        photos.push(self);
    }
}

pub(crate) fn write_png(
    path: &Path,
    size: [usize; 2],
    color: png::ColorType,
    bits: png::BitDepth,
    bytes: &[u8],
) -> Result<(), String> {
    let mut file = std::fs::File::create_new(path).map_err(|e| e.to_string())?;
    let mut encoder = png::Encoder::new(&mut file, size[0] as u32, size[1] as u32);
    encoder.set_color(color);
    encoder.set_depth(bits);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(bytes).map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())
}

pub fn save_all(photos: &[Photo], dest: &Path) -> Result<(), String> {
    match dest.symlink_metadata() {
        Ok(_) => return Err("Choose a new folder for photos.".into()),
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let stage = tempfile::tempdir_in(parent).map_err(|e| e.to_string())?;
    let folder = stage.path();
    let mut manifest = Vec::new();
    for (i, photo) in photos.iter().enumerate() {
        let name = format!("view-{:02}.png", i + 1);
        let depth_name = format!("depth-{:02}.png", i + 1);
        let aligned_name = format!("aligned-{:02}.png", i + 1);
        let f = &photo.observation;
        let dims = [f.width, f.height];
        write_png(
            &folder.join(&name),
            size(&photo.pixels),
            png::ColorType::Rgb,
            png::BitDepth::Eight,
            bytemuck::cast_slice(&photo.pixels),
        )?;
        let depth: Vec<_> = f.depth.iter().flat_map(|d| d.to_be_bytes()).collect();
        write_png(
            &folder.join(&depth_name),
            dims,
            png::ColorType::Grayscale,
            png::BitDepth::Sixteen,
            &depth,
        )?;
        write_png(
            &folder.join(&aligned_name),
            dims,
            png::ColorType::Rgb,
            png::BitDepth::Eight,
            bytemuck::cast_slice(&f.rgb),
        )?;
        let coordinates =
            if hd_height(photo.pixels.len()).is_some() && f.color_uv.len() == f.width * f.height {
                let uv_name = format!("uv-{:02}.png", i + 1);
                // Two lossless unsigned 16-bit channels, U then V. Zero pairs mark occlusions.
                let uv: Vec<_> = f
                    .color_uv
                    .iter()
                    .flatten()
                    .flat_map(|v| v.to_be_bytes())
                    .collect();
                write_png(
                    &folder.join(&uv_name),
                    dims,
                    png::ColorType::GrayscaleAlpha,
                    png::BitDepth::Sixteen,
                    &uv,
                )?;
                Some(uv_name)
            } else {
                None
            };
        manifest.push(serde_json::json!({
            "color_uv_unorm16": coordinates,
            "image":name,"size":size(&photo.pixels),"accepted_frame":photo.frame,
            "depth_mm":depth_name,"invalid_depth":0,"aligned_color":aligned_name,
            "depth_intrinsics":{"size":dims,"fx":f.fx,"fy":f.fy,"cx":f.cx,"cy":f.cy},
            "camera_position_m":photo.position,"forward":photo.forward,"up":photo.up
        }));
    }
    std::fs::write(
        folder.join("views.json"),
        serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    crate::cad::publish_new_directory(folder, dest).map_err(|e| {
        if e.kind() == ErrorKind::AlreadyExists {
            "Choose a new folder for photos.".into()
        } else {
            e.to_string()
        }
    })
}
#[test]
fn concurrent_saves_publish_only_one_manifest() {
    let temp = tempfile::tempdir().unwrap();
    let dest = temp.path().join("photos");
    let start = std::sync::Barrier::new(2);
    let save = || {
        start.wait();
        save_all(&[], &dest)
    };
    std::thread::scope(|scope| {
        let other = scope.spawn(save);
        assert_ne!(save().is_ok(), other.join().unwrap().is_ok());
    });
    assert_eq!(
        std::fs::read_to_string(dest.join("views.json")).unwrap(),
        "[]"
    );
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[test]
fn groups_similar_poses_and_keeps_detail() {
    let mut p = vec![];
    let mut photo = Photo {
        pixels: Arc::new(vec![[0; 3]; 640 * 480]),
        up: [0., 1., 0.],
        observation: Arc::new(crate::Frame {
            color_uv: Vec::new(),
            width: 2,
            height: 1,
            fx: 2.,
            fy: 2.,
            cx: 1.,
            cy: 0.5,
            depth: vec![0, 1250],
            rgb: vec![[1, 2, 3]; 2],
        }),
        position: [0.; 3],
        forward: [0., 0., -1.],
        frame: 1,
    };
    photo.clone().retain(&mut p);
    photo.frame = 2;
    Arc::make_mut(&mut photo.pixels)[1] = [255; 3];
    photo.clone().retain(&mut p);
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].frame, 2);
    photo.position[0] = 0.18;
    photo.retain(&mut p);
    assert_eq!(p.len(), 2);
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("views");
    save_all(&p, &folder).unwrap();
    assert!(save_all(&p, &folder).is_err());
    let mut decoder = png::Decoder::new(std::fs::File::open(folder.join("depth-01.png")).unwrap())
        .read_info()
        .unwrap();
    let mut data = vec![0; decoder.output_buffer_size()];
    decoder.next_frame(&mut data).unwrap();
    assert_eq!(data, [0, 0, 4, 226]);
    assert!(folder.join("aligned-02.png").is_file());
}
