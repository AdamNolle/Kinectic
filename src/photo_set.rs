//! Select registered source cameras that agree with a particular mesh.

use crate::{fusion::Model, hires, photos::Photo, replay};
use glam::Vec3;
use serde_json::Value;
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

const WIDTH: usize = 640;
const HEIGHT: usize = 480;
const MAX_CANDIDATES: usize = 48;
const MAX_PHOTOS: usize = 8;
const SAMPLES: usize = 4096;
const MAX_VIEW_METADATA: u64 = 16 * 1024;

struct Source {
    folder: PathBuf,
    frame: usize,
}

fn source(folder: PathBuf, section: usize) -> Option<Source> {
    let mut json = Vec::new();
    replay::regular_file(&folder.join("views.json"), MAX_VIEW_METADATA)
        .ok()?
        .take(MAX_VIEW_METADATA + 1)
        .read_to_end(&mut json)
        .ok()?;
    if json.len() as u64 > MAX_VIEW_METADATA {
        return None;
    }
    let data: Value = serde_json::from_slice(&json).ok()?;
    let views = data.as_array()?;
    let [view] = views.as_slice() else {
        return None;
    };
    let room = match view.get("room_section") {
        Some(section) => section.as_u64()?,
        None => 1,
    };
    if room != section as u64
        || view.get("tracked").is_some_and(|tracked| tracked != true)
        || view["depth_only"] == true
        || view["image"] != "view-01.png"
        || view["size"][0].as_u64() != Some(hires::WIDTH as u64)
    {
        return None;
    }
    let height = usize::try_from(view["size"][1].as_u64()?).ok()?;
    crate::photos::hd_height(hires::WIDTH.checked_mul(height)?)?;
    let frame = usize::try_from(view["accepted_frame"].as_u64()?).ok()?;
    (frame > 0).then_some(Source { folder, frame })
}

fn sample_indices(len: usize, limit: usize) -> impl Iterator<Item = usize> {
    let count = len.min(limit);
    (0..count).map(move |i| i * len.saturating_sub(1) / (count.saturating_sub(1).max(1)))
}

pub(crate) fn load(model: &Model, folder: &Path, section: usize) -> Result<Vec<Photo>, String> {
    if section == 0 {
        return Err("Choose a room section beginning at 1.".into());
    }
    let mut sources: Vec<_> = replay::view_directories(folder)?
        .into_iter()
        .filter(|folder| folder.symlink_metadata().is_ok_and(|meta| meta.is_dir()))
        .filter_map(|folder| source(folder, section))
        .collect();
    sources.sort_by_key(|source| source.frame);
    sources.dedup_by_key(|source| source.frame);
    let samples = mesh_samples(model);
    let mut candidates = Vec::new();
    for i in sample_indices(sources.len(), MAX_CANDIDATES) {
        let source = &sources[i];
        let Ok(photo) = replay::photo_in_section(&source.folder, source.frame, section) else {
            continue;
        };
        if let Some(candidate) = Candidate::measure(photo, &samples) {
            candidates.push(candidate);
        }
    }
    let selected = select(&candidates, samples.len());
    if selected.is_empty() {
        return Err(format!(
            "No registered HD photos in room section {section} matched this mesh."
        ));
    }
    Ok(selected)
}

pub(crate) fn choose(model: &Model, photos: &[Photo]) -> Vec<Photo> {
    let samples = mesh_samples(model);
    let candidates: Vec<_> = sample_indices(photos.len(), MAX_CANDIDATES)
        .filter_map(|index| {
            let mut photo = photos[index].clone();
            crate::photos::hd_height(photo.pixels.len())?;
            if photo.observation.color_uv.is_empty()
                && !crate::registration::recover(
                    Arc::make_mut(&mut photo.observation),
                    &photo.pixels,
                )
            {
                return None;
            }
            Candidate::measure(photo, &samples)
        })
        .collect();
    select(&candidates, samples.len())
}

/// Store a single pose-matched set in its own local coordinate system.
pub(crate) fn save(folder: &Path, photos: &[Photo]) -> Result<(), String> {
    if photos.is_empty() || photos.len() > MAX_PHOTOS {
        return Err("Choose one to eight registered HD photos.".into());
    }
    let height = crate::photos::hd_height(photos[0].pixels.len());
    if height.is_none()
        || photos.iter().any(|photo| {
            crate::photos::hd_height(photo.pixels.len()) != height
                || Camera::new(photo).is_none()
                || !photo
                    .observation
                    .color_uv
                    .iter()
                    .any(|&[u, v]| u > 0 && v > 0)
        })
    {
        return Err("Save registered HD photos with matching dimensions.".into());
    }
    match folder.symlink_metadata() {
        Ok(_) => return Err("Choose a new folder for the HD photo set.".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("Check HD photo folder. {error}")),
    }
    let parent = folder
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let staging = tempfile::Builder::new()
        .prefix(".photo-set-")
        .tempdir_in(parent)
        .map_err(|error| format!("Stage HD photo set. {error}"))?;
    for (index, photo) in photos.iter().enumerate() {
        let view = staging.path().join(format!("view-{:06}", index + 1));
        crate::photos::save_all(std::slice::from_ref(photo), &view)?;
    }
    crate::cad::publish_new_directory(staging.path(), folder)
        .map_err(|error| format!("Publish HD photo set. {error}"))
}

#[derive(Clone, Copy)]
struct Surface {
    point: Vec3,
    normal: Vec3,
}

fn faces(model: &Model) -> impl Iterator<Item = ([Vec3; 3], Vec3, f64)> + '_ {
    model
        .indices
        .as_chunks::<3>()
        .0
        .iter()
        .filter_map(|&indices| {
            let [Some(a), Some(b), Some(c)] = indices.map(|i| {
                model
                    .vertices
                    .get(i as usize)
                    .map(|vertex| Vec3::from(vertex.position))
            }) else {
                return None;
            };
            let normal = (b - a).cross(c - a);
            let area = normal.length();
            (area.is_finite() && area > 1e-12).then(|| ([a, b, c], normal / area, f64::from(area)))
        })
}

fn fraction(mut index: usize, base: usize) -> f32 {
    let mut result = 0.;
    let mut factor = 1.;
    while index > 0 {
        factor /= base as f32;
        result += (index % base) as f32 * factor;
        index /= base;
    }
    result
}

fn mesh_samples(model: &Model) -> Vec<Surface> {
    let area: f64 = faces(model).map(|(_, _, area)| area).sum();
    if area <= 0. {
        return sample_indices(model.vertices.len(), SAMPLES)
            .map(|index| Surface {
                point: model.vertices[index].position.into(),
                normal: Vec3::ZERO,
            })
            .filter(|sample| sample.point.is_finite())
            .collect();
    }
    // Walk the triangle area distribution at an even interval, then sample
    // within each triangle. Dense tessellation does not get extra votes.
    let mut samples = Vec::with_capacity(SAMPLES);
    let mut end = 0.0;
    let stride = area / SAMPLES as f64;
    for ([a, b, c], normal, area) in faces(model) {
        end += area;
        while samples.len() < SAMPLES && (samples.len() as f64 + 0.5) * stride <= end {
            let i = samples.len() + 1;
            let u = fraction(i, 2).sqrt();
            let v = fraction(i, 3);
            samples.push(Surface {
                point: (1. - u) * a + u * ((1. - v) * b + v * c),
                normal,
            });
        }
    }
    samples
}

struct Camera {
    position: Vec3,
    forward: Vec3,
    right: Vec3,
    up: Vec3,
}

impl Camera {
    fn new(photo: &Photo) -> Option<Self> {
        let frame = &photo.observation;
        let position = Vec3::from(photo.position);
        let forward = Vec3::from(photo.forward);
        let up = Vec3::from(photo.up);
        if photo.frame == 0
            || frame.width != WIDTH
            || frame.height != HEIGHT
            || frame.depth.len() != WIDTH * HEIGHT
            || frame.color_uv.len() != WIDTH * HEIGHT
            || !(100. ..=2000.).contains(&frame.fx)
            || !(100. ..=2000.).contains(&frame.fy)
            || !(0. ..WIDTH as f32).contains(&frame.cx)
            || !(0. ..HEIGHT as f32).contains(&frame.cy)
            || !position.is_finite()
            || position.length_squared() > 1000_f32.powi(2)
            || !forward.is_finite()
            || !up.is_finite()
            || (forward.length() - 1.).abs() > 0.01
            || (up.length() - 1.).abs() > 0.01
            || forward.dot(up).abs() > 0.01
        {
            return None;
        }
        let forward = forward.normalize();
        let right = forward.cross(up).normalize();
        Some(Self {
            position,
            forward,
            right,
            up: right.cross(forward),
        })
    }
}

struct Candidate {
    photo: Photo,
    height: usize,
    merit: Vec<f32>,
}

impl Candidate {
    fn measure(photo: Photo, samples: &[Surface]) -> Option<Self> {
        if samples.is_empty() {
            return None;
        }
        let height = crate::photos::hd_height(photo.pixels.len())?;
        let camera = Camera::new(&photo)?;
        let frame = &photo.observation;
        let mut projected = 0;
        let mut measured = 0;
        let mut registered = 0;
        let mut merit = Vec::with_capacity(samples.len());
        for sample in samples {
            merit.push(0.);
            let point = sample.point - camera.position;
            let z = point.dot(camera.forward);
            if !(0.4..=8.).contains(&z) {
                continue;
            }
            let x = frame.cx + frame.fx * point.dot(camera.right) / z;
            let y = frame.cy - frame.fy * point.dot(camera.up) / z;
            if !(1. ..(WIDTH - 2) as f32).contains(&x) || !(1. ..(HEIGHT - 2) as f32).contains(&y) {
                continue;
            }
            projected += 1;
            let i = y.round() as usize * WIDTH + x.round() as usize;
            let residual = (f32::from(frame.depth[i]) * 0.001 - z).abs();
            let tolerance = (0.012 + 0.003 * z * z).min(0.06);
            if residual > tolerance {
                continue;
            }
            measured += 1;
            let [u, v] = frame.color_uv[i];
            if u == 0 || v == 0 {
                continue;
            }
            let u = usize::from(u) * hires::WIDTH / 65_536;
            let v = usize::from(v) * height / 65_536;
            if !(2..hires::WIDTH - 2).contains(&u) || !(2..height - 2).contains(&v) {
                continue;
            }
            let center = v * hires::WIDTH + u;
            let detail = contrast(&photo.pixels, center);
            let facing = sample.normal.dot(point.normalize_or_zero()).abs().max(0.30);
            let density = (frame.fx * facing / (z * 300.)).sqrt().clamp(0.5, 1.65);
            let proximity = 1. - 0.3 * residual / tolerance;
            *merit.last_mut().unwrap() = density * proximity * (0.7 + 0.3 * detail);
            registered += 1;
        }
        let min_area = (samples.len() / 150).clamp(3, 20);
        (registered >= min_area && measured * 8 >= projected).then_some(Self {
            photo,
            height,
            merit,
        })
    }
}

fn contrast(pixels: &[[u8; 3]], index: usize) -> f32 {
    let luma = |i| {
        let [r, g, b] = pixels[i];
        (54 * i32::from(r) + 183 * i32::from(g) + 19 * i32::from(b)) / 256
    };
    let center = 2 * luma(index);
    let horizontal = (center - luma(index - 2) - luma(index + 2)).abs();
    let vertical = (center - luma(index - 2 * hires::WIDTH) - luma(index + 2 * hires::WIDTH)).abs();
    ((horizontal + vertical) as f32 / 50.).clamp(0., 1.)
}

fn select(candidates: &[Candidate], samples: usize) -> Vec<Photo> {
    [hires::HEIGHT, hires::COMPLETE_HEIGHT]
        .into_iter()
        .map(|height| {
            let mut current = vec![0.; samples];
            let mut chosen = Vec::with_capacity(MAX_PHOTOS);
            let mut available: Vec<_> = candidates
                .iter()
                .filter(|candidate| candidate.height == height)
                .collect();
            while chosen.len() < MAX_PHOTOS && !available.is_empty() {
                let gain = |candidate: &Candidate| {
                    candidate
                        .merit
                        .iter()
                        .zip(&current)
                        .map(|(&weight, &saved)| {
                            let improvement = (weight - saved).max(0.);
                            if saved == 0. {
                                improvement
                            } else {
                                improvement * 0.25
                            }
                        })
                        .sum::<f32>()
                };
                let (index, best) = available
                    .iter()
                    .enumerate()
                    .map(|(i, candidate)| (i, gain(candidate)))
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .unwrap();
                if best < (samples as f32 * 0.0015).max(0.01) {
                    break;
                }
                let selected = available.remove(index);
                available.retain(|candidate| candidate.photo.frame != selected.photo.frame);
                for (saved, &weight) in current.iter_mut().zip(&selected.merit) {
                    *saved = saved.max(weight);
                }
                chosen.push(selected.photo.clone());
            }
            (current.iter().sum::<f32>(), chosen)
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .unwrap()
        .1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fusion::Vertex, Frame};

    fn mesh() -> Model {
        let mut model = Model::default();
        for center in [-0.83, 0.83] {
            let index = model.vertices.len() as u32;
            for (x, y) in [(-0.27, -0.22), (0.27, -0.22), (0.27, 0.22), (-0.27, 0.22)] {
                model.vertices.push(Vertex {
                    position: [center + x, y, -1.5],
                    color: [80, 80, 80, 255],
                });
            }
            model
                .indices
                .extend([index, index + 1, index + 2, index, index + 2, index + 3]);
        }
        model
    }

    fn photo(id: usize, x: f32, height: usize, sharp: bool, depth: u16) -> Photo {
        let pixels = (0..hires::WIDTH * height)
            .map(|i| {
                let shade =
                    if sharp && (i % hires::WIDTH / 3 + i / hires::WIDTH / 3).is_multiple_of(2) {
                        200
                    } else {
                        90
                    };
                [shade; 3]
            })
            .collect();
        let uv = (0..WIDTH * HEIGHT)
            .map(|i| {
                [
                    (((i % WIDTH) * 2 + 1) * 65_535 / hires::WIDTH) as u16,
                    ((((i / WIDTH) * 2 + 1).min(height - 1)) * 65_535 / height) as u16,
                ]
            })
            .collect();
        Photo {
            pixels: Arc::new(pixels),
            observation: Arc::new(Frame {
                width: WIDTH,
                height: HEIGHT,
                depth: vec![depth; WIDTH * HEIGHT],
                rgb: vec![[90; 3]; WIDTH * HEIGHT],
                color_uv: uv,
                fx: 700.,
                fy: 700.,
                cx: 319.5,
                cy: 239.5,
            }),
            frame: id,
            position: [x, 0., 0.],
            forward: [0., 0., -1.],
            up: [0., 1., 0.],
        }
    }

    #[test]
    fn ranks_sharp_complementary_photos_and_rejects_wrong_depth_and_mixed_sizes() {
        let candidates = [
            photo(1, -0.83, hires::HEIGHT, false, 1500),
            photo(2, -0.83, hires::HEIGHT, true, 1500),
            photo(3, 0.83, hires::HEIGHT, true, 1500),
            photo(4, 0.83, hires::HEIGHT, true, 1100),
            photo(5, -0.83, hires::COMPLETE_HEIGHT, true, 1500),
        ];
        let picked = choose(&mesh(), &candidates);
        assert_eq!(picked.len(), 2);
        assert!(picked.iter().any(|photo| photo.frame == 2));
        assert!(picked.iter().any(|photo| photo.frame == 3));
        assert!(picked
            .iter()
            .all(|photo| crate::photos::hd_height(photo.pixels.len()) == Some(hires::HEIGHT)));
    }

    #[test]
    fn sidecar_reopens_and_section_ids_are_never_mixed() {
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("Photos");
        let source = [photo(17, -0.83, hires::COMPLETE_HEIGHT, true, 1500)];
        save(&output, &source).unwrap();
        assert!(save(&output, &source).is_err());
        let originals = load(&mesh(), &output, 1).unwrap();
        assert_eq!(originals.len(), 1);
        assert_eq!(originals[0].frame, 17);
        assert_eq!(
            originals[0].pixels.len(),
            hires::WIDTH * hires::COMPLETE_HEIGHT
        );
        assert!(load(&mesh(), &output, 2).is_err());

        let view = output.join("view-000001");
        let manifest = view.join("views.json");
        let mut metadata: Value =
            serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
        metadata[0]["room_section"] = serde_json::json!(2);
        std::fs::write(manifest, metadata.to_string()).unwrap();
        assert!(replay::photo(&view, 17).is_err());
        assert!(load(&mesh(), &output, 1).is_err());
        let second = load(&mesh(), &output, 2).unwrap();
        assert_eq!(second[0].frame, 17);
    }
}
