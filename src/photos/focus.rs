use super::{hd_height, size, Photo};
use glam::{Mat4, Vec2, Vec3};

const RADIUS: usize = 18;

/// Find the sharpest native color around a visible surface point and return
/// its center in native photo pixel coordinates.
pub fn sharpest_projection(photos: &[Photo], point: [f32; 3]) -> Option<(&Photo, [f32; 2])> {
    let point = Vec3::from(point);
    photos
        .iter()
        .take(24)
        .filter_map(|photo| {
            let (center, depth, facing, height) = locate(photo, point)?;
            let [x, y] = center.map(|p| p.round() as usize);
            let width = crate::hires::WIDTH;
            let mut local = 0.;
            let mut useful = 0;
            for (offset_x, offset_y) in [(0, 0), (-11, 0), (11, 0), (0, -11), (0, 11)] {
                if let Some(score) = detail(
                    &photo.pixels,
                    width,
                    height,
                    x.wrapping_add_signed(offset_x),
                    y.wrapping_add_signed(offset_y),
                    8,
                    1,
                ) {
                    local += score;
                    useful += 1;
                }
            }
            if useful < 2 || local < 0.1 {
                return None;
            }
            let pixels_per_meter = photo.observation.fx * 2. * facing / depth;
            Some((photo, center, (local / useful as f32) * pixels_per_meter))
        })
        .max_by(|left, right| left.2.total_cmp(&right.2))
        .map(|(photo, center, _)| (photo, center))
}

fn locate(photo: &Photo, point: Vec3) -> Option<([f32; 2], f32, f32, usize)> {
    let height = hd_height(photo.pixels.len())?;
    let frame = &photo.observation;
    let width = frame.width;
    let length = width.checked_mul(frame.height)?;
    if photo.frame == 0
        || width < 4
        || frame.height < 4
        || frame.depth.len() != length
        || frame.color_uv.len() != length
        || !point.is_finite()
        || ![frame.fx, frame.fy, frame.cx, frame.cy]
            .into_iter()
            .all(f32::is_finite)
        || frame.fx <= 0.
        || frame.fy <= 0.
    {
        return None;
    }
    let position = Vec3::from(photo.position);
    let forward = Vec3::from(photo.forward).try_normalize()?;
    let up = Vec3::from(photo.up).try_normalize()?;
    if !position.is_finite() || forward.dot(up).abs() > 0.95 {
        return None;
    }
    let p = Mat4::look_to_rh(position, forward, up).transform_point3(point);
    let z = -p.z;
    if !(0.4..=8.).contains(&z) {
        return None;
    }
    let [x, y] = [frame.fx * p.x / z + frame.cx, frame.cy - frame.fy * p.y / z];
    if !(0. ..width as f32 - 1.).contains(&x) || !(0. ..frame.height as f32 - 1.).contains(&y) {
        return None;
    }
    let [ix, iy] = [x as usize, y as usize];
    let mid = iy * width + ix;
    let sample = [mid, mid + 1, mid + width, mid + width + 1];
    let weights = [
        (1. - x.fract()) * (1. - y.fract()),
        x.fract() * (1. - y.fract()),
        (1. - x.fract()) * y.fract(),
        x.fract() * y.fract(),
    ];
    let tolerance = (0.012 + 0.004 * z * z).min(0.060);
    let mut uv = Vec2::ZERO;
    let mut weight = 0.;
    let nearest = y.round() as usize * width + x.round() as usize;
    let nearest_depth = frame.depth[nearest];
    if (f32::from(nearest_depth) * 0.001 - z).abs() > tolerance {
        return None;
    }
    let nearest_uv = uv_pair(frame.color_uv[nearest])?;
    let native_size = Vec2::new(crate::hires::WIDTH as f32, height as f32);
    let to_pixels = native_size / f32::from(u16::MAX);
    for (i, coefficient) in sample.into_iter().zip(weights) {
        let Some(color) = uv_pair(frame.color_uv[i]) else {
            continue;
        };
        if (f32::from(frame.depth[i]) * 0.001 - z).abs() > tolerance
            || ((color - nearest_uv) * to_pixels).length_squared() > 25.
        {
            continue;
        }
        uv += color * coefficient;
        weight += coefficient;
    }
    if weight < 0.75 {
        return None;
    }
    let center = ((uv / weight) * to_pixels - Vec2::splat(0.5)).to_array();
    if !(RADIUS as f32..(crate::hires::WIDTH - RADIUS) as f32).contains(&center[0])
        || !(RADIUS as f32..(height - RADIUS) as f32).contains(&center[1])
    {
        return None;
    }
    let facing = facing(photo, p, x.round() as usize, y.round() as usize, tolerance);
    Some((center, z, facing, height))
}

fn facing(photo: &Photo, point: Vec3, x: usize, y: usize, tolerance: f32) -> f32 {
    let f = &photo.observation;
    let radius = 3;
    if x < radius || x + radius >= f.width || y < radius || y + radius >= f.height {
        return 0.70;
    }
    let surface_point = |x: usize, y: usize| {
        let z = f32::from(f.depth[y * f.width + x]) * 0.001;
        ((z + point.z).abs() <= tolerance).then(|| {
            Vec3::new(
                (x as f32 - f.cx) * z / f.fx,
                (f.cy - y as f32) * z / f.fy,
                -z,
            )
        })
    };
    let (Some(left), Some(right), Some(top), Some(bottom)) = (
        surface_point(x - radius, y),
        surface_point(x + radius, y),
        surface_point(x, y - radius),
        surface_point(x, y + radius),
    ) else {
        return 0.70;
    };
    (right - left)
        .cross(bottom - top)
        .normalize_or_zero()
        .dot(point.normalize_or_zero())
        .abs()
        .clamp(0.45, 1.)
}

fn uv_pair([u, v]: [u16; 2]) -> Option<Vec2> {
    (u != 0 && v != 0).then(|| Vec2::new(f32::from(u), f32::from(v)))
}

pub(super) fn quality(photo: &Photo) -> f32 {
    let [width, height] = size(&photo.pixels);
    if photo.pixels.len() != width * height {
        return 0.;
    }
    let mut scores = [0.; 30];
    for (i, score) in scores.iter_mut().enumerate() {
        let x = (1 + 2 * (i % 6)) * width / 12;
        let y = (1 + 2 * (i / 6)) * height / 10;
        *score = detail(&photo.pixels, width, height, x, y, 13, 2).unwrap_or(0.);
    }
    scores.sort_by(f32::total_cmp);
    let robust = scores[21..29].iter().sum::<f32>() * 0.125;
    let center = detail(&photo.pixels, width, height, width / 2, height / 2, 16, 2).unwrap_or(0.);
    let native = if hd_height(photo.pixels.len()).is_some() {
        1.45
    } else {
        1.
    };
    (0.85 * robust + 0.15 * center) * native
        + if photo
            .pixels
            .iter()
            .take(64)
            .chain(photo.pixels.iter().step_by(97))
            .any(|&p| p != [0; 3])
        {
            0.001
        } else {
            0.
        }
}

fn detail(
    pixels: &[[u8; 3]],
    width: usize,
    height: usize,
    x: usize,
    y: usize,
    radius: usize,
    step: usize,
) -> Option<f32> {
    if x < radius + 2 || y < radius + 2 || x >= width - radius - 2 || y >= height - radius - 2 {
        return None;
    }
    let luma = |i: usize| {
        let [r, g, b] = pixels[i].map(i32::from);
        (54 * r + 183 * g + 19 * b) / 256
    };
    let mut fine = 0.;
    let mut gross = 0.;
    let mut total = 0;
    for row in (y - radius..y + radius).step_by(step) {
        for col in (x - radius..x + radius).step_by(step) {
            let i = row * width + col;
            let center = luma(i);
            for stride in [1, width] {
                let [near_a, near_b, far_a, far_b] = [
                    luma(i - stride),
                    luma(i + stride),
                    luma(i - 2 * stride),
                    luma(i + 2 * stride),
                ];
                let broad = (far_b - far_a).abs();
                if broad < 12 || (near_b - near_a) * (far_b - far_a) < 0 {
                    continue;
                }
                let slope = (near_a - center).abs().max((near_b - center).abs());
                let weight = broad.clamp(12, 96) as f32;
                fine += weight * (slope as f32 / broad as f32).clamp(0., 1.);
                gross += weight;
                total += 1;
            }
        }
    }
    let support = total as f32 / (radius * radius) as f32 * (step * step) as f32;
    (gross > 0.)
        .then(|| (fine / gross) * (support * 2.5).min(1.) * (gross / total as f32 / 32.).min(1.))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn text_pattern(height: usize) -> Vec<[u8; 3]> {
        const TEXT: [[u8; 7]; 3] = [
            [14, 17, 17, 31, 17, 17, 17],
            [30, 17, 17, 30, 17, 17, 30],
            [15, 16, 16, 16, 16, 16, 15],
        ];
        let w = crate::hires::WIDTH;
        (0..w * height)
            .map(|pixel| {
                let x = pixel % w / 2;
                let y = pixel / w / 2 % 9;
                let foreground =
                    y < 7 && x % 6 < 5 && (TEXT[x / 6 % TEXT.len()][y] >> (4 - x % 6)) & 1 == 1;
                if foreground {
                    [27, 24, 31]
                } else {
                    [158, 151, 137]
                }
            })
            .collect()
    }

    fn blur(source: &[[u8; 3]], width: usize) -> Vec<[u8; 3]> {
        let mut image = source.to_vec();
        let height = source.len() / width;
        for y in 2..height - 2 {
            for x in 2..width - 2 {
                let i = y * width + x;
                image[i] = std::array::from_fn(|c| {
                    let mut s = 0;
                    for j in (i - 2 * width..=i + 2 * width).step_by(width) {
                        s += source[j - 2..=j + 2]
                            .iter()
                            .map(|p| u32::from(p[c]))
                            .sum::<u32>();
                    }
                    (s / 25) as u8
                });
            }
        }
        image
    }

    fn photo(frame: usize, pixels: Arc<Vec<[u8; 3]>>, center_depth: u16) -> Photo {
        let width = crate::hires::WIDTH;
        let height = pixels.len() / width;
        let uv = |x: f32, y: f32| {
            [
                ((x + 0.5) * f32::from(u16::MAX) / width as f32).round() as u16,
                ((y + 0.5) * f32::from(u16::MAX) / height as f32).round() as u16,
            ]
        };
        Photo {
            pixels,
            observation: Arc::new(crate::Frame {
                width: 12,
                height: 12,
                fx: 9.,
                fy: 9.,
                cx: 6.,
                cy: 6.,
                depth: vec![center_depth; 12 * 12],
                rgb: vec![[30; 3]; 12 * 12],
                color_uv: (0..12 * 12)
                    .map(|i| uv(640. + 2. * (i % 12) as f32, 480. + 2. * (i / 12) as f32))
                    .collect(),
            }),
            position: [0.; 3],
            forward: [0., 0., -1.],
            up: [0., 1., 0.],
            frame,
        }
    }

    #[test]
    fn chooses_sharp_visible_text_and_keeps_native_coordinates() {
        let crisp = Arc::new(text_pattern(crate::hires::COMPLETE_HEIGHT));
        let soft = Arc::new(blur(&crisp, crate::hires::WIDTH));
        let sharp = photo(2, crisp.clone(), 1500);
        let blurred = photo(1, soft, 1500);
        let occluded = photo(3, crisp, 900);
        let mut absent = sharp.clone();
        absent.frame = 4;
        Arc::make_mut(&mut absent.observation).color_uv.clear();
        let mut discontinuous = sharp.clone();
        discontinuous.frame = 5;
        let observation = Arc::make_mut(&mut discontinuous.observation);
        observation.color_uv[6 * 12 + 7] = [8000, 9000];
        let point = [0.073, -0.01, -1.5];
        assert!(sharpest_projection(std::slice::from_ref(&discontinuous), point).is_none());
        assert!(quality(&sharp) > 1.3 * quality(&blurred));
        let photos = [occluded, sharp, absent, blurred];
        let (best, center) = sharpest_projection(&photos, [0.04, -0.01, -1.5]).unwrap();
        assert_eq!(best.frame, 2);
        assert!((center[0] - 652.48).abs() < 0.025);
        assert!((center[1] - 492.12).abs() < 0.025);
        assert!(sharpest_projection(&photos, [0., 0., 1.5]).is_none());
    }
}
