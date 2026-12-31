//! Estimate room vertical from structural planes in observed triangles.
use crate::fusion::Model;
use glam::{Mat3, Vec3};

const SAMPLE_LIMIT: usize = 12_288;
const DIRECTIONS: usize = 112;
const AXES: usize = 8;
const PLANE_THICKNESS: f32 = 0.15;
const UP_MIN: f32 = 0.73;
const SAME_AXIS: f32 = 0.972;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Estimate {
    pub up: Vec3,
    pub support: f32,
}

struct Face {
    corners: [Vec3; 3],
    center: Vec3,
    normal: Vec3,
    area: f32,
}

#[derive(Clone, Copy)]
struct Plane {
    normal: Vec3,
    center: Vec3,
    area: f32,
    span: [Vec3; 2],
}

pub(crate) fn estimate(model: &Model) -> Option<Estimate> {
    let faces = sample(model);
    if faces.len() < 4 {
        return None;
    }
    let total_area = faces.iter().map(|face| face.area).sum::<f32>();
    let mut planes: Vec<Plane> = Vec::new();
    for plane in dominant_axes(&faces)
        .into_iter()
        .flat_map(|axis| find_planes(&faces, axis))
    {
        if let Some(previous) = planes.iter_mut().find(|previous| {
            previous.normal.dot(plane.normal).abs() > 0.984
                && (plane.center - previous.center).dot(previous.normal).abs() < PLANE_THICKNESS
        }) {
            if plane.area > previous.area {
                *previous = plane;
            }
        } else {
            planes.push(plane);
        }
    }
    let mut candidates = Vec::new();
    for (i, plane) in planes.iter().enumerate() {
        if let Some(up) = upward(plane.normal) {
            candidates.push(up);
        }
        for other in &planes[i + 1..] {
            if plane.normal.dot(other.normal).abs() < 0.22 {
                if let Some(up) = upward(plane.normal.cross(other.normal).normalize_or_zero()) {
                    candidates.push(up);
                }
            }
        }
    }
    let mut scored: Vec<_> = candidates
        .into_iter()
        .filter_map(|up| qualify(&planes, up))
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    let &(up, score, represented) = scored.first()?;
    if scored
        .iter()
        .skip(1)
        .any(|(other, other_score, _)| up.dot(*other) < 0.985 && *other_score > score * 0.88)
    {
        return None;
    }
    Some(Estimate {
        up,
        support: (represented / total_area).clamp(0., 1.),
    })
}

fn sample(model: &Model) -> Vec<Face> {
    let triangles = model.indices.as_chunks::<3>().0;
    let count = triangles.len().min(SAMPLE_LIMIT);
    let mut faces = Vec::with_capacity(count);
    if count == 0 {
        return faces;
    }
    let stride = triangles.len() / count;
    let remainder = triangles.len() % count;
    let mut rng = 17_u32;
    for i in 0..count {
        let start = i * stride + i * remainder / count;
        let end = (i + 1) * stride + (i + 1) * remainder / count;
        rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let id = start + ((u64::from(rng) * (end - start) as u64) >> 32) as usize;
        let [a, b, c] = triangles[id].map(|index| model.vertices.get(index as usize));
        let (Some(a), Some(b), Some(c)) = (a, b, c) else {
            continue;
        };
        let [a, b, c] = [a.position, b.position, c.position].map(Vec3::from);
        let n = (b - a).cross(c - a);
        let area = n.length() * 0.5;
        if !a.is_finite() || !b.is_finite() || !c.is_finite() || !area.is_finite() || area < 1e-7 {
            continue;
        }
        faces.push(Face {
            corners: [a, b, c],
            center: (a + b + c) / 3.,
            normal: n / (2. * area),
            area: area * (end - start) as f32,
        });
    }
    faces
}

fn upward(normal: Vec3) -> Option<Vec3> {
    (normal.y.abs() >= UP_MIN).then(|| if normal.y < 0. { -normal } else { normal })
}

fn dominant_axes(faces: &[Face]) -> Vec<Vec3> {
    let mut histogram = Vec::with_capacity(DIRECTIONS + 3);
    let uniform = (0..DIRECTIONS).map(|i| {
        let y = (i as f32 + 0.5) / DIRECTIONS as f32;
        let (sin, cos) = (i as f32 * 2.399_963_1).sin_cos();
        let radius = (1. - y * y).sqrt();
        Vec3::new(radius * cos, y, radius * sin)
    });
    for axis in [Vec3::X, Vec3::Y, Vec3::Z].into_iter().chain(uniform) {
        let score = faces
            .iter()
            .map(|face| {
                let cosine = axis.dot(face.normal).abs();
                if cosine > 0.955 {
                    face.area * (cosine - 0.955)
                } else {
                    0.
                }
            })
            .sum::<f32>();
        histogram.push((axis, score));
    }
    histogram.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut axes = Vec::<Vec3>::with_capacity(AXES);
    for (axis, score) in histogram {
        if axes.len() >= AXES || score <= 0. {
            break;
        }
        if axes.iter().any(|other| axis.dot(*other).abs() > 0.92) {
            continue;
        }
        let mut normal = axis;
        for _ in 0..3 {
            normal = mean_normal(faces.iter(), normal, 0.955);
        }
        if normal != Vec3::ZERO && !axes.iter().any(|other| normal.dot(*other).abs() > 0.96) {
            axes.push(normal);
        }
    }
    axes
}

fn mean_normal<'a>(faces: impl Iterator<Item = &'a Face>, axis: Vec3, limit: f32) -> Vec3 {
    faces
        .filter_map(|face| {
            let cosine = axis.dot(face.normal);
            (cosine.abs() > limit).then(|| face.normal * cosine.signum() * face.area)
        })
        .fold(Vec3::ZERO, |sum, n| sum + n)
        .normalize_or_zero()
}

fn find_planes(faces: &[Face], axis: Vec3) -> Vec<Plane> {
    let mut positions: Vec<_> = faces
        .iter()
        .filter(|face| axis.dot(face.normal).abs() > 0.970)
        .map(|face| (axis.dot(face.center), face))
        .collect();
    positions.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut planes = Vec::new();
    for _ in 0..4 {
        if positions.len() < 2 {
            break;
        }
        let (mut low, mut total, mut best_area) = (0, 0., 0.);
        let mut best = 0..0;
        for (high, &(distance, face)) in positions.iter().enumerate() {
            total += face.area;
            while distance - positions[low].0 > PLANE_THICKNESS {
                total -= positions[low].1.area;
                low += 1;
            }
            if total > best_area {
                best_area = total;
                best = low..high + 1;
            }
        }
        if best_area < 0.66 || best.is_empty() {
            break;
        }
        let band = &positions[best.clone()];
        if let Some(plane) = broad_plane(band, axis, best_area) {
            planes.push(plane);
        }
        positions.drain(best);
    }
    planes
}

fn broad_plane(band: &[(f32, &Face)], axis: Vec3, area: f32) -> Option<Plane> {
    if band.len() < 2 {
        return None;
    }
    let normal = mean_normal(band.iter().map(|&(_, face)| face), axis, SAME_AXIS);
    let any = if normal.x.abs() < 0.75 {
        Vec3::X
    } else {
        Vec3::Y
    };
    let right = normal.cross(any).normalize_or_zero();
    let across = normal.cross(right);
    let mut bounds = [
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
    ];
    let mut center = Vec3::ZERO;
    let mut area_in_plane = 0.;
    for &(_, face) in band {
        if normal.dot(face.normal).abs() < SAME_AXIS {
            continue;
        }
        center += face.center * face.area;
        area_in_plane += face.area;
        for p in face.corners {
            let x = right.dot(p);
            let y = across.dot(p);
            bounds[0] = bounds[0].min(x);
            bounds[1] = bounds[1].max(x);
            bounds[2] = bounds[2].min(y);
            bounds[3] = bounds[3].max(y);
        }
    }
    let width = bounds[1] - bounds[0];
    let height = bounds[3] - bounds[2];
    if area_in_plane < area * 0.65
        || area_in_plane < 0.66
        || width.min(height) < 0.85
        || width.max(height) < 1.30
        || area_in_plane < 0.10 * width * height
    {
        return None;
    }
    center /= area_in_plane;
    let mut covariance = Mat3::ZERO;
    for &(_, face) in band {
        if normal.dot(face.normal).abs() < SAME_AXIS {
            continue;
        }
        let weight = face.area / (3. * area_in_plane);
        for p in face.corners {
            let point = p - center;
            covariance +=
                Mat3::from_cols(point * point.x, point * point.y, point * point.z) * weight;
        }
    }
    let regularization =
        (covariance.x_axis.x + covariance.y_axis.y + covariance.z_axis.z).mul_add(0.0001, 1e-6);
    let inverse = (covariance + Mat3::from_diagonal(Vec3::splat(regularization))).inverse();
    let mut fitted = normal;
    for _ in 0..4 {
        fitted = (inverse * fitted).normalize_or_zero();
    }
    if fitted.dot(normal) < 0.98 || fitted.dot(covariance * fitted) > 0.073_f32.powi(2) {
        return None;
    }
    Some(Plane {
        normal: fitted,
        center,
        area: area_in_plane,
        span: [right * width, across * height],
    })
}

fn qualify(planes: &[Plane], seed: Vec3) -> Option<(Vec3, f32, f32)> {
    let mut floors = Vec::new();
    let mut walls = Vec::new();
    for &plane in planes {
        let cosine = plane.normal.dot(seed).abs();
        if cosine > 0.965
            && plane.area >= 1.3
            && plane.span.iter().any(|span| span.length() >= 1.65)
        {
            floors.push(plane);
        } else if cosine < 0.24
            && plane.area >= 1.05
            && plane
                .span
                .iter()
                .map(|span| span.dot(seed).abs())
                .sum::<f32>()
                >= 1.55
        {
            walls.push(plane);
        }
    }
    let pair = walls.iter().enumerate().any(|(i, wall)| {
        walls[i + 1..]
            .iter()
            .any(|other| wall.normal.dot(other.normal).abs() < 0.22)
    });
    let separated = floors.iter().enumerate().any(|(i, floor)| {
        floors[i + 1..]
            .iter()
            .any(|ceiling| (ceiling.center - floor.center).dot(seed).abs() > 1.65)
    });
    if !pair && !separated && (floors.is_empty() || walls.is_empty()) {
        return None;
    }
    let horizontal = floors
        .iter()
        .map(|plane| plane.area.min(8.).sqrt())
        .sum::<f32>();
    let vertical = walls
        .iter()
        .map(|plane| plane.area.min(8.).sqrt())
        .sum::<f32>();
    let mut up = seed;
    for _ in 0..8 {
        let mut update = up * (horizontal + vertical);
        for plane in &floors {
            update += plane.normal * plane.normal.dot(up) * plane.area.min(8.).sqrt();
        }
        for plane in &walls {
            update -= plane.normal * plane.normal.dot(up) * plane.area.min(8.).sqrt();
        }
        up = update.normalize_or_zero();
    }
    if up.y < UP_MIN || seed.dot(up) < 0.98 {
        return None;
    }
    let consistent = |plane: &Plane, floor: bool| {
        let cosine = plane.normal.dot(up).abs();
        if floor {
            cosine >= 0.985
        } else {
            cosine <= 0.17
        }
    };
    let weighted = |plane: &Plane| plane.area.min(8.).sqrt();
    let floor_area = floors
        .iter()
        .filter(|plane| consistent(plane, true))
        .map(weighted)
        .sum::<f32>();
    let wall_area = walls
        .iter()
        .filter(|plane| consistent(plane, false))
        .map(weighted)
        .sum::<f32>();
    if floor_area < horizontal * 0.70 || wall_area < vertical * 0.70 {
        return None;
    }
    let represented = floors
        .iter()
        .chain(&walls)
        .map(|plane| plane.area)
        .sum::<f32>();
    let score = 1.3 * floor_area + 0.75 * wall_area + if pair { 0.9 } else { 0. };
    Some((up, score, represented))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fusion::Vertex;
    use glam::Quat;

    fn plane(model: &mut Model, origin: Vec3, across: Vec3, along: Vec3, rotation: Quat) {
        let start = model.vertices.len() as u32;
        let length = 12_usize;
        for y in 0..=length {
            for x in 0..=length {
                let a = x as f32 / length as f32;
                let b = y as f32 / length as f32;
                let wobble = ((x * 11 + y * 27) as f32).sin() * 0.0015;
                let p = rotation
                    * (origin + across * a + along * b + across.cross(along).normalize() * wobble);
                model.vertices.push(Vertex {
                    position: p.to_array(),
                    color: [90, 100, 120, 255],
                });
                if x != length && y != length {
                    let i = start + (y * (length + 1) + x) as u32;
                    let j = i + length as u32 + 1;
                    if (x + y).is_multiple_of(2) {
                        model.indices.extend([i, j, i + 1, i + 1, j, j + 1]);
                    } else {
                        model.indices.extend([i, i + 1, j, i + 1, j + 1, j]);
                    }
                }
            }
        }
    }

    #[test]
    fn levels_rotated_rooms_with_a_floor_or_two_perpendicular_walls() {
        for floor in [true, false] {
            for tilt in [(-0.21, 0.30), (0.35, -0.17), (0., 0.)] {
                let rotation = Quat::from_rotation_y(0.73)
                    * Quat::from_rotation_x(tilt.0)
                    * Quat::from_rotation_z(tilt.1);
                let mut model = Model::default();
                let corner = Vec3::new(-1.3, -1.2, -4.4);
                if floor {
                    plane(&mut model, corner, Vec3::X * 4., Vec3::Z * 4.8, rotation);
                } else {
                    plane(&mut model, corner, Vec3::Z * 4.8, Vec3::Y * 2.6, rotation);
                }
                plane(&mut model, corner, Vec3::Y * 2.6, Vec3::X * 4., rotation);
                let estimate = estimate(&model).unwrap();
                assert!(estimate.up.angle_between(rotation * Vec3::Y).to_degrees() < 0.5);
                assert!(estimate.support > 0.85);
            }
        }
    }

    #[test]
    fn rejects_an_isolated_slope_parallel_walls_and_small_objects() {
        let mut model = Model::default();
        plane(
            &mut model,
            Vec3::ZERO,
            Vec3::X * 4.,
            Vec3::Y * 2.6,
            Quat::from_rotation_x(0.3),
        );
        assert!(estimate(&model).is_none());
        plane(
            &mut model,
            Vec3::Z * 2.,
            Vec3::X * 4.,
            Vec3::Y * 2.6,
            Quat::from_rotation_x(0.3),
        );
        assert!(estimate(&model).is_none());
        let mut model = Model::default();
        for point in [Vec3::ZERO, Vec3::Z, Vec3::X * 1.3] {
            plane(
                &mut model,
                point,
                Vec3::X * 0.6,
                Vec3::Z * 0.4,
                Quat::IDENTITY,
            );
            plane(
                &mut model,
                point,
                Vec3::Y * 0.6,
                Vec3::Z * 0.4,
                Quat::IDENTITY,
            );
        }
        assert!(estimate(&model).is_none());
        let mut cabinet = Model::default();
        plane(
            &mut cabinet,
            Vec3::ZERO,
            Vec3::X * 1.45,
            Vec3::Z,
            Quat::IDENTITY,
        );
        plane(
            &mut cabinet,
            Vec3::ZERO,
            Vec3::Y * 1.4,
            Vec3::X * 1.45,
            Quat::IDENTITY,
        );
        plane(
            &mut cabinet,
            Vec3::ZERO,
            Vec3::Z,
            Vec3::Y * 1.4,
            Quat::IDENTITY,
        );
        assert!(estimate(&cabinet).is_none());
    }
}
