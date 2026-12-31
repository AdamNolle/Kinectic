use crate::Frame;
use glam::{Mat3, Quat, Vec3};
use nalgebra::{Matrix3, Vector3};

const TILE: usize = 26;
const BORDER: usize = 6;
const PATCH: usize = 25;
const MIN_MATCHES: usize = 12;
const TRIALS: usize = 112;

struct Feature {
    x: usize,
    y: usize,
    point: Vec3,
    descriptor: [f32; PATCH],
}

struct Pair {
    current: Vec3,
    previous: Vec3,
}

pub fn estimate(previous: &Frame, current: &Frame) -> Option<[f32; 7]> {
    if !valid(previous)
        || !valid(current)
        || [previous.width, previous.height] != [current.width, current.height]
    {
        return None;
    }
    let previous = features(previous);
    let current = features(current);
    let pairs = matches(&previous, &current);
    let (rotation, translation) = consensus(&pairs)?;
    let q = Quat::from_mat3(&rotation).normalize();
    Some([
        translation.x,
        translation.y,
        translation.z,
        q.x,
        q.y,
        q.z,
        q.w,
    ])
}

fn valid(frame: &Frame) -> bool {
    frame.width >= 48
        && frame.height >= 48
        && frame.width <= 1280
        && frame.height <= 960
        && frame.width.checked_mul(frame.height) == Some(frame.depth.len())
        && frame.depth.len() == frame.rgb.len()
        && [frame.fx, frame.fy, frame.cx, frame.cy]
            .iter()
            .all(|value| value.is_finite())
        && frame.fx > 0.
        && frame.fy > 0.
}

fn features(frame: &Frame) -> Vec<Feature> {
    let (width, height) = (frame.width, frame.height);
    let luma: Vec<_> = frame
        .rgb
        .iter()
        .map(|&[r, g, b]| ((u16::from(r) * 54 + u16::from(g) * 183 + u16::from(b) * 19) >> 8) as u8)
        .collect();
    let gradient = |i: usize| {
        (
            f32::from(luma[i + 1]) - f32::from(luma[i - 1]),
            f32::from(luma[i + width]) - f32::from(luma[i - width]),
        )
    };
    let mut corners = vec![0.; width * height];
    for y in BORDER..height - BORDER {
        for x in BORDER..width - BORDER {
            let i = y * width + x;
            let depth = frame.depth[i];
            if !(450..=4500).contains(&depth) || frame.rgb[i] == [0; 3] {
                continue;
            }
            let mut xx = 0.;
            let mut yy = 0.;
            let mut xy = 0.;
            for j in [
                i - width - 1,
                i - width + 1,
                i,
                i + width - 1,
                i + width + 1,
            ] {
                let (gx, gy) = gradient(j);
                xx += gx * gx;
                yy += gy * gy;
                xy += gx * gy;
            }
            corners[i] = (xx * yy - xy * xy) / (xx + yy + 1.);
        }
    }
    let mut result = Vec::new();
    for y0 in (BORDER..height - BORDER).step_by(TILE) {
        for x0 in (BORDER..width - BORDER).step_by(TILE) {
            for _ in 0..2 {
                let mut best = (0, 0);
                let mut score = 150.;
                for y in y0..(y0 + TILE).min(height - BORDER) {
                    for x in x0..(x0 + TILE).min(width - BORDER) {
                        if corners[y * width + x] > score {
                            score = corners[y * width + x];
                            best = (x, y);
                        }
                    }
                }
                let (x, y) = best;
                if x == 0 {
                    break;
                }
                for yy in y.saturating_sub(6)..(y + 7).min(height) {
                    for xx in x.saturating_sub(6)..(x + 7).min(width) {
                        corners[yy * width + xx] = 0.;
                    }
                }
                let depth = frame.depth[y * width + x];
                let mut patch = [0.; PATCH];
                let mut reliable = true;
                for (k, sample) in patch.iter_mut().enumerate() {
                    let i = (y + 2 * (k / 5) - 4) * width + x + 2 * (k % 5) - 4;
                    if frame.depth[i].abs_diff(depth) > (depth / 18).clamp(30, 120)
                        || frame.rgb[i] == [0; 3]
                    {
                        reliable = false;
                        break;
                    }
                    *sample = f32::from(luma[i]);
                }
                if !reliable {
                    continue;
                }
                let mean = patch.iter().sum::<f32>() / PATCH as f32;
                let energy = patch
                    .iter()
                    .map(|value| (value - mean).powi(2))
                    .sum::<f32>();
                if energy < 36. * PATCH as f32 {
                    continue;
                }
                let scale = energy.sqrt().recip();
                let z = f32::from(depth) * 0.001;
                result.push(Feature {
                    x,
                    y,
                    point: Vec3::new(
                        (x as f32 - frame.cx) * z / frame.fx,
                        (frame.cy - y as f32) * z / frame.fy,
                        -z,
                    ),
                    descriptor: patch.map(|value| (value - mean) * scale),
                });
            }
        }
    }
    result
}

fn matches(previous: &[Feature], current: &[Feature]) -> Vec<Pair> {
    let mut claims = vec![None; previous.len()];
    for now in current {
        let mut best = (usize::MAX, f32::INFINITY);
        let mut second = f32::INFINITY;
        for (i, before) in previous.iter().enumerate() {
            if now.x.abs_diff(before.x) > 145
                || now.y.abs_diff(before.y) > 115
                || (now.point.z - before.point.z).abs() > 0.44
            {
                continue;
            }
            let cost: f32 = now
                .descriptor
                .iter()
                .zip(before.descriptor)
                .map(|(a, b)| (a - b).powi(2))
                .sum();
            if cost < best.1 {
                second = best.1;
                best = (i, cost);
            } else if cost < second {
                second = cost;
            }
        }
        let (i, cost) = best;
        if cost <= 0.42 && cost < 0.67 * second && claims[i].is_none_or(|(prior, _)| cost < prior) {
            claims[i] = Some((cost, now.point));
        }
    }
    claims
        .into_iter()
        .zip(previous)
        .filter_map(|(claim, before)| {
            claim.map(|(_, current)| Pair {
                current,
                previous: before.point,
            })
        })
        .collect()
}

fn basis(a: Vec3, b: Vec3, c: Vec3) -> Option<Mat3> {
    let edge = b - a;
    let across = c - a;
    let cross = edge.cross(across);
    if edge.length_squared() < 0.0036 || cross.length_squared() < 0.000_012 {
        return None;
    }
    let x = edge.normalize();
    let z = cross.normalize();
    Some(Mat3::from_cols(x, z.cross(x), z))
}

fn error_sq(pair: &Pair, rotation: Mat3, translation: Vec3) -> f32 {
    (rotation * pair.current + translation).distance_squared(pair.previous)
}

fn tolerance_sq(pair: &Pair) -> f32 {
    (0.012 + 0.006 * pair.previous.z.abs()).powi(2)
}

fn plausible(rotation: Mat3, translation: Vec3) -> bool {
    translation.length_squared() <= 0.55_f32.powi(2)
        && rotation.x_axis.x + rotation.y_axis.y + rotation.z_axis.z >= 2.65
}

fn consensus(pairs: &[Pair]) -> Option<(Mat3, Vec3)> {
    if pairs.len() < MIN_MATCHES {
        return None;
    }
    let required = MIN_MATCHES.max((pairs.len() * 11).div_ceil(20));
    let mut state = 777_107_u32;
    let mut random = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        ((u64::from(state) * pairs.len() as u64) >> 32) as usize
    };
    let mut best = (0, f32::INFINITY, Mat3::IDENTITY, Vec3::ZERO);
    for _ in 0..TRIALS {
        let [a, b, c] = [random(), random(), random()].map(|i| &pairs[i]);
        let (Some(from), Some(to)) = (
            basis(a.current, b.current, c.current),
            basis(a.previous, b.previous, c.previous),
        ) else {
            continue;
        };
        let rotation = to * from.transpose();
        let translation = a.previous - rotation * a.current;
        if !plausible(rotation, translation) {
            continue;
        }
        let mut hits = 0;
        let mut score = 0.;
        for pair in pairs {
            let residual = error_sq(pair, rotation, translation);
            if residual <= tolerance_sq(pair) {
                hits += 1;
                score += residual;
            }
        }
        if hits > best.0 || (hits == best.0 && score < best.1) {
            best = (hits, score, rotation, translation);
        }
    }
    if best.0 < required {
        return None;
    }
    let inliers: Vec<_> = pairs
        .iter()
        .filter(|pair| error_sq(pair, best.2, best.3) <= tolerance_sq(pair))
        .collect();
    let (rotation, translation) = fit(&inliers)?;
    let still_agrees = pairs
        .iter()
        .filter(|p| error_sq(p, rotation, translation) <= tolerance_sq(p))
        .count();
    (still_agrees >= required && plausible(rotation, translation))
        .then_some((rotation, translation))
}

fn fit(pairs: &[&Pair]) -> Option<(Mat3, Vec3)> {
    let n = pairs.len() as f32;
    let from = pairs.iter().map(|pair| pair.current).sum::<Vec3>() / n;
    let to = pairs.iter().map(|pair| pair.previous).sum::<Vec3>() / n;
    let column = |p: Vec3| Vector3::new(p.x, p.y, p.z);
    let covariance = pairs.iter().fold(Matrix3::zeros(), |matrix, p| {
        matrix + column(p.current - from) * column(p.previous - to).transpose()
    }) / n;
    let decomposition = covariance.svd(true, true);
    // A plane exposes two axes. Nearly collinear matches cannot constrain a rigid seed.
    if decomposition.singular_values[1] < 0.0009 {
        return None;
    }
    let u = decomposition.u?;
    let v = decomposition.v_t?.transpose();
    let correction = Matrix3::from_diagonal(&Vector3::new(
        1.,
        1.,
        (v * u.transpose()).determinant().signum(),
    ));
    let matrix = v * correction * u.transpose();
    let rotation = Mat3::from_cols_array(&std::array::from_fn(|i| matrix[(i % 3, i / 3)]));
    Some((rotation, to - rotation * from))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn textured_frame(shift_x: i32, shift_y: i32) -> Frame {
        let (width, height) = (320, 240);
        let mut frame = Frame {
            color_uv: Vec::new(),
            width,
            height,
            depth: vec![1800; width * height],
            rgb: vec![[70; 3]; width * height],
            fx: 280.,
            fy: 280.,
            cx: 160.,
            cy: 120.,
        };
        let mut state = 91431_u32;
        for y in 22..height - 22 {
            for x in 22..width - 22 {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let v = 30 + ((state >> 24) % 215) as u8;
                let i = (y as i32 + shift_y) as usize * width + (x as i32 + shift_x) as usize;
                frame.rgb[i] = [v; 3];
            }
        }
        frame
    }

    #[test]
    fn recovers_current_to_previous_transform_from_registered_depth_and_color() {
        let reference = textured_frame(0, 0);
        let shifted = textured_frame(17, -11);
        let pose = estimate(&reference, &shifted).expect("matching textured patch");
        let [x, y, z, qx, qy, qz, qw] = pose;
        let expected = Vec3::new(-17., -11., 0.) * (1.8 / 280.);
        assert!(Vec3::new(x, y, z).distance(expected) < 0.003, "{pose:?}");
        assert!(Quat::from_xyzw(qx, qy, qz, qw).angle_between(Quat::IDENTITY) < 0.005);
    }

    #[test]
    fn rigid_consensus_ignores_wrong_matches() {
        let expected_rotation = Mat3::from_rotation_y(0.19) * Mat3::from_rotation_x(-0.11);
        let expected_translation = Vec3::new(0.14, -0.03, 0.08);
        let mut pairs = Vec::new();
        for y in 0..9 {
            for x in 0..9 {
                let point = Vec3::new(
                    x as f32 * 0.08,
                    y as f32 * 0.08,
                    -1.5 - (x * y % 7) as f32 * 0.1,
                );
                let mut previous = expected_rotation * point + expected_translation;
                if (x + y) % 3 == 0 {
                    previous += Vec3::new(0.2, -0.23, 0.31);
                }
                pairs.push(Pair {
                    current: point,
                    previous,
                });
            }
        }
        let (rotation, translation) = consensus(&pairs).unwrap();
        assert!(translation.distance(expected_translation) < 0.001);
        assert!(rotation.x_axis.distance(expected_rotation.x_axis) < 0.001);
    }

    #[test]
    fn rejects_textureless_frames_and_inconsistent_depth() {
        let previous = textured_frame(0, 0);
        let mut current = previous.clone();
        current.rgb.fill([100; 3]);
        assert!(estimate(&previous, &current).is_none());
        current = previous.clone();
        current.depth.fill(2750);
        assert!(estimate(&previous, &current).is_none());
    }
}
