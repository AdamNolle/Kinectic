//! Optional post-processing on a copy. Never feed a smoothed surface back into tracking.
use crate::{export, fusion::Model};
use glam::Vec3;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Profile {
    Body,
    Room,
    Object,
}

impl Profile {
    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "body" => Ok(Self::Body),
            "room" => Ok(Self::Room),
            "object" | "close" => Ok(Self::Object),
            _ => Err("Choose body, room or object.".into()),
        }
    }

    // Smoothing radius, maximum movement, minimum agreement between adjacent
    // face normals and the local normal. Distances are in meters.
    fn limits(self) -> (f32, f32, f32, usize) {
        match self {
            Self::Body => (0.020, 0.008, 0.58, 160),
            Self::Room => (0.012, 0.004, 0.85, 28),
            Self::Object => (0.004, 0.001, 0.90, 12),
        }
    }
}

pub(crate) fn file(profile: Profile, input: &Path, output: &Path) -> Result<(), String> {
    let model = export::load(input).map_err(|e| e.to_string())?;
    let result = save(profile, model, output)?;
    println!("{result}");
    Ok(())
}

pub(crate) fn save(profile: Profile, mut model: Model, path: &Path) -> Result<String, String> {
    if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("ply"))
    {
        return Err("Choose a new .ply file for the smoothed copy.".into());
    }
    if path.try_exists().map_err(|e| e.to_string())?
        || path
            .with_extension("ply.photos")
            .try_exists()
            .map_err(|e| e.to_string())?
    {
        return Err("That name is in use. Choose a new name for the smoothed copy.".into());
    }
    let moved = smooth(&mut model, profile)?;
    export::save_new(path, &model).map_err(|e| e.to_string())?;
    Ok(format!(
        "Saved {} · {moved} vertices adjusted",
        path.display()
    ))
}

fn smooth(model: &mut Model, profile: Profile) -> Result<usize, String> {
    let (radius, limit, threshold, steps) = profile.limits();
    let n = model.vertices.len();
    if model.indices.is_empty() {
        return Err("No triangles to smooth.".into());
    }
    if n > 12_000_000 || model.indices.len() > 72_000_000 {
        return Err("Smooth smaller sections separately to limit memory use.".into());
    }
    let points: Vec<_> = model
        .vertices
        .iter()
        .map(|v| Vec3::from(v.position))
        .collect();
    let triangles = model.indices.as_chunks::<3>().0;
    let mut normals = vec![Vec3::ZERO; n];
    let mut start = vec![0usize; n + 1];
    let face = |f: &[u32; 3]| {
        let [a, b, c] = f.map(|i| points[i as usize]);
        (b - a).cross(c - a)
    };
    for tri in triangles {
        let normal = face(tri);
        for &i in tri {
            start[i as usize + 1] += 2;
            normals[i as usize] += normal;
        }
    }
    normals.iter_mut().for_each(|n| *n = n.normalize_or_zero());
    for i in 1..=n {
        start[i] += start[i - 1];
    }
    let mut edges = vec![(0u32, 0f32); start[n]];
    let mut cursor = start[..n].to_vec();
    let mut factor = vec![1.0_f32; n];
    for tri in triangles {
        let normal = face(tri).normalize_or_zero();
        for j in 0..3 {
            let i = tri[j] as usize;
            if normal.dot(normals[i]) < threshold {
                factor[i] = 0.;
            }
            // Mean value coordinates reproduce a plane even with uneven
            // spacing. Both adjoining angles contribute to an edge.
            let a = tri[(j + 1) % 3];
            let b = tri[(j + 2) % 3];
            let u = points[a as usize] - points[i];
            let v = points[b as usize] - points[i];
            let (lu, lv) = (u.length(), v.length());
            let tangent = u.cross(v).length() / (lu * lv + u.dot(v)).max(1e-18);
            edges[cursor[i]] = (a, tangent / lu.max(1e-9));
            edges[cursor[i] + 1] = (b, tangent / lv.max(1e-9));
            cursor[i] += 2;
        }
    }
    drop(cursor);
    drop(normals);
    // Each interior edge appears exactly twice. Pin open rims, seams,
    // irregular fans and creases so a missing patch cannot contract.
    for i in 0..n {
        let neighbors = &mut edges[start[i]..start[i + 1]];
        if neighbors.len() < 6 || neighbors.len() > 80 || factor[i] == 0. {
            factor[i] = 0.;
            continue;
        }
        neighbors.sort_unstable_by_key(|e| e.0);
        if neighbors.chunks(2).any(|p| p[0].0 != p[1].0)
            || neighbors
                .chunks(2)
                .zip(neighbors.chunks(2).skip(1))
                .any(|(a, b)| a[0].0 == b[0].0)
        {
            factor[i] = 0.;
            continue;
        }
        let mut sum = 0.;
        let mut square = 0.;
        for pair in neighbors.as_chunks_mut::<2>().0 {
            pair[0].1 += pair[1].1;
            let (j, w) = pair[0];
            sum += w;
            square += w * points[i].distance_squared(points[j as usize]);
        }
        factor[i] = if sum.is_finite() && sum > 0. && square > 0. {
            (2. * radius * radius / (square * steps as f32)).min(0.65 / sum)
        } else {
            0.
        };
    }
    // Work on triangle neighbors, never spatial nearest neighbors. The two
    // successive blurs give 2H - H², suppressing ripple with less shrinkage.
    let mut current = points.clone();
    let mut next = points.clone();
    let blur = |current: &mut Vec<Vec3>, next: &mut Vec<Vec3>| {
        for _ in 0..steps {
            for (i, out) in next.iter_mut().enumerate() {
                if factor[i] == 0. {
                    continue;
                }
                let p = current[i];
                let mut delta = Vec3::ZERO;
                for &(j, weight) in edges[start[i]..start[i + 1]].iter().step_by(2) {
                    delta += (current[j as usize] - p) * weight;
                }
                *out = p + delta * factor[i];
            }
            std::mem::swap(current, next);
        }
    };
    blur(&mut current, &mut next);
    let once = current.clone();
    blur(&mut current, &mut next);
    let mut moved = 0;
    for i in 0..n {
        let shift = (once[i] - points[i]) - (current[i] - once[i]);
        next[i] = points[i] + shift.clamp_length_max(limit);
    }
    // Retain the original local surface wherever a correction folds a thin triangle.
    for _ in 0..8 {
        let mut changed = false;
        for tri in triangles {
            let [a, b, c] = tri.map(|i| next[i as usize]);
            let before = face(tri);
            if (b - a).cross(c - a).dot(before) < 0.10 * before.length_squared() {
                for &id in tri {
                    let i = id as usize;
                    next[i] = points[i];
                }
                changed = true;
            }
        }
        if !changed {
            for ((v, p), q) in model.vertices.iter_mut().zip(points).zip(next) {
                if p.distance_squared(q) > 1.0e-12 {
                    moved += 1;
                    v.position = q.into();
                }
            }
            return Ok(moved);
        }
    }
    Err("Could not preserve the surface near thin triangles. Keep the original scan.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fusion::Vertex;

    fn sheet() -> Model {
        let mut model = Model::default();
        for y in 0..21 {
            for x in 0..21 {
                let i = y * 21 + x;
                let z = 0.0015 * ((x as f32) * 0.85).sin();
                model.vertices.push(Vertex {
                    position: [x as f32 * 0.004, y as f32 * 0.004, z],
                    color: [128, x as u8, y as u8, 255],
                });
                if x > 0 && y > 0 {
                    model.indices.extend([i - 22, i - 21, i, i - 22, i, i - 1]);
                }
            }
        }
        model
    }

    #[test]
    fn ripple_is_reduced_inside_both_sheets_without_bridging_or_moving_open_edges() {
        let mut m = sheet();
        let other = sheet();
        m.indices.extend(other.indices.iter().map(|i| i + 441));
        m.vertices.extend(other.vertices.into_iter().map(|mut v| {
            v.position[2] += 0.004;
            v
        }));
        let raw = m.clone();
        assert!(smooth(&mut m, Profile::Body).unwrap() > 200);
        assert_eq!(raw.indices, m.indices);
        let mut before = 0.;
        let mut after = 0.;
        for i in 0..441 {
            let z = m.vertices[i].position[2];
            assert!((m.vertices[i + 441].position[2] - z - 0.004).abs() < 0.00001);
            assert_eq!(raw.vertices[i].color, m.vertices[i].color);
            if i % 21 == 0 || i % 21 == 20 || !(21..420).contains(&i) {
                assert_eq!(raw.vertices[i].position, m.vertices[i].position);
            } else {
                before += raw.vertices[i].position[2].abs();
                after += z.abs();
            }
        }
        assert!(after < before * 0.6);
    }

    #[test]
    fn uneven_spacing_preserves_flat_areas_and_reduces_bends_between_slivers() {
        let mut m = sheet();
        for (i, v) in m.vertices.iter_mut().enumerate() {
            let x = i % 21;
            // Mimic a grid edge crossing very close to a voxel corner.
            let mm = (x / 2) as f32 * 8. + (x % 2) as f32 * 0.2;
            v.position[0] = mm * 0.001;
            v.position[2] = 0.0015 * (mm * 0.16).sin();
        }
        let bending = |model: &Model| {
            model.vertices[210..231]
                .windows(3)
                .map(|triple| {
                    let a = Vec3::from(triple[0].position);
                    let b = Vec3::from(triple[1].position);
                    let c = Vec3::from(triple[2].position);
                    (b - a).angle_between(c - b).powi(2)
                })
                .sum::<f32>()
        };
        let mut flat = m.clone();
        for v in &mut flat.vertices {
            v.position[2] = 0.5 * v.position[0];
        }
        assert_eq!(smooth(&mut flat, Profile::Room).unwrap(), 0);
        let before = bending(&m);
        smooth(&mut m, Profile::Room).unwrap();
        assert!(bending(&m) < before * 0.8);
    }

    #[test]
    fn a_fold_in_a_room_stays_sharp_while_adjacent_ripple_is_reduced() {
        let mut m = sheet();
        for (i, v) in m.vertices.iter_mut().enumerate() {
            let x = (i % 21) as f32 - 10.;
            let z = v.position[2] * 0.25;
            v.position[0] = x.min(0.) * 0.004;
            v.position[2] = x.max(0.) * 0.004 + if x < -1. { z } else { 0. };
        }
        let raw = m.clone();
        assert!(smooth(&mut m, Profile::Room).unwrap() > 50);
        for i in (10..441).step_by(21) {
            assert_eq!(raw.vertices[i].position, m.vertices[i].position);
        }
    }

    #[test]
    fn conservative_export_keeps_original_and_limits_displacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("part.ply");
        let target = dir.path().join("smoothed.ply");
        let original = sheet();
        export::save_new(&path, &original).unwrap();
        assert!(file(Profile::Object, &path, &path).is_err());
        file(Profile::Object, &path, &target).unwrap();
        let result = export::load(&target).unwrap();
        assert!(file(Profile::Object, &path, &target).is_err());
        assert!(file(Profile::Object, &path, &dir.path().join("bad.obj")).is_err());
        for (p, q) in original.vertices.iter().zip(result.vertices) {
            assert!(Vec3::from(p.position).distance(q.position.into()) <= 0.001001);
        }
    }
}
