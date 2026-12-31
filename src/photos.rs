//! Keep a small set of original camera photos for review, separate from mesh colors.
use glam::Vec3;
use std::{path::Path, sync::Arc};
pub type Pixels = Arc<Vec<[u8; 3]>>;

#[derive(Clone)]
pub struct Photo {
    pub pixels: Pixels,
    pub position: [f32; 3],
    pub forward: [f32; 3],
    pub frame: usize,
}
pub fn size(pixels: &[[u8; 3]]) -> [usize; 2] {
    if pixels.len() == crate::hires::WIDTH * crate::hires::HEIGHT {
        [crate::hires::WIDTH, crate::hires::HEIGHT]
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
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let [width, height] = size(&self.pixels);
        let mut png = png::Encoder::new(
            std::io::BufWriter::new(std::fs::File::create_new(path).map_err(|e| e.to_string())?),
            width as u32,
            height as u32,
        );
        png.set_color(png::ColorType::Rgb);
        png.set_depth(png::BitDepth::Eight);
        let mut writer = png.write_header().map_err(|e| e.to_string())?;
        writer
            .write_image_data(bytemuck::cast_slice(&self.pixels))
            .map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())
    }
}
pub fn save_all(photos: &[Photo], dest: &Path) -> Result<(), String> {
    if dest.exists() {
        return Err("Choose a new folder for photos.".into());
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
        photo.save(&folder.join(&name))?;
        manifest.push(serde_json::json!({"image":name,"size":size(&photo.pixels),"accepted_frame":photo.frame,"camera_position_m":photo.position,"forward":photo.forward}));
    }
    std::fs::write(
        folder.join("views.json"),
        serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    std::fs::rename(folder, dest).map_err(|e| e.to_string())
}
#[test]
fn groups_similar_poses_and_keeps_detail() {
    let mut p = vec![];
    let mut photo = Photo {
        pixels: Arc::new(vec![[0; 3]; 640 * 480]),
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
}
