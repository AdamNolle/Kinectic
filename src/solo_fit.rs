//! Verify approximate turn directions against measured depth before fusing.
use crate::{
    fusion::{Fusion, Model, SoloDepth},
    solo::{Session, View},
};
use nalgebra::{Isometry3, Translation3, UnitQuaternion, Vector3};
use std::path::PathBuf;

type Pose = Isometry3<f32>;
type Vec3 = Vector3<f32>;
const DIRECTIONS: usize = 8;
const MIN_DIRECTIONS: usize = 4;

struct Observation<'a> {
    view: &'a View,
    depth: SoloDepth,
    seed: Pose,
}

#[derive(Clone, Copy)]
struct Connection {
    other: usize,
    relative: Pose,
}

pub(crate) fn finish(session: Session) -> Result<(Vec<PathBuf>, String), String> {
    let singles: Vec<_> = session.views.iter().map(|view| view.path.clone()).collect();
    if singles.is_empty() {
        return Err("No independent solo views were available.".into());
    }
    let fallback = |reason: String| {
        Ok((
            singles.clone(),
            format!("{reason} Kept {} independent body views.", singles.len()),
        ))
    };
    let (model, directions, views) = match assemble(&session.views) {
        Ok(result) => result,
        Err(reason) => return fallback(reason),
    };
    let path = session.folder.join("Combined measured body.ply");
    if let Err(error) = crate::export::save_new(&path, &model) {
        return fallback(format!("Could not save the combined body mesh. {error}"));
    }
    let mut paths = Vec::with_capacity(1 + singles.len());
    paths.push(path);
    paths.extend(singles);
    Ok((
        paths,
        format!("Combined {views} depth-matched views from {directions} of {DIRECTIONS} directions. Independent views are also saved."),
    ))
}

fn assemble(views: &[View]) -> Result<(Model, usize, usize), String> {
    let observations: Vec<_> = views
        .iter()
        .take(DIRECTIONS * 2)
        .filter_map(|view| {
            Some(Observation {
                view,
                seed: guess(view)?,
                depth: SoloDepth::new(&view.frame).ok()?,
            })
        })
        .collect();
    let connections = match_neighbors(&observations);
    let (poses, directions, count) = best_component(&observations, &connections);
    if directions < MIN_DIRECTIONS {
        return Err(format!(
            "Only {directions} of {DIRECTIONS} directions had consistent overlapping depth."
        ));
    }
    let mut fusion = Fusion::new(6.);
    for (observation, pose) in observations.iter().zip(poses) {
        if let Some(pose) = pose {
            observation
                .depth
                .integrate(&mut fusion, &observation.view.frame, pose)?;
        }
    }
    let model = fusion.model();
    if model.indices.is_empty() {
        return Err("The matched directions did not contain enough supported mesh surface.".into());
    }
    Ok((model, directions, count))
}

fn guess(view: &View) -> Option<Pose> {
    let f = &view.frame;
    if view.direction >= DIRECTIONS
        || !(-17. ..=17.).contains(&view.measured_deg)
        || f.width.checked_mul(f.height) != Some(f.depth.len())
        || f.width < 8
        || f.height < 8
        || ![f.fx, f.fy, f.cx, f.cy].into_iter().all(f32::is_finite)
        || f.fx <= 0.
        || f.fy <= 0.
    {
        return None;
    }
    let pitch = UnitQuaternion::from_axis_angle(&Vec3::x_axis(), view.measured_deg.to_radians());
    let points: Vec<_> = f
        .depth
        .iter()
        .enumerate()
        .step_by(13)
        .filter_map(|(index, &depth)| {
            if !(500..=4500).contains(&depth) {
                return None;
            }
            let depth = f32::from(depth) * 0.001;
            Some(
                pitch
                    * Vec3::new(
                        (index % f.width) as f32 * depth / f.fx - f.cx * depth / f.fx,
                        (f.cy - (index / f.width) as f32) * depth / f.fy,
                        -depth,
                    ),
            )
        })
        .collect();
    if points.len() < 120 {
        return None;
    }
    let mut heights: Vec<_> = points.iter().map(|p| p.y).collect();
    heights.sort_by(f32::total_cmp);
    let base = heights[heights.len() / 50];
    let height = heights[heights.len() * 49 / 50] - base;
    if !(0.65..=2.4).contains(&height) {
        return None;
    }
    let mut chest: Vec<_> = points
        .iter()
        .filter(|p| p.y > base + height * 0.47 && p.y < base + height * 0.73)
        .collect();
    if chest.len() < 32 {
        return None;
    }
    chest.sort_by(|a, b| a.x.total_cmp(&b.x));
    let x = chest[chest.len() / 2].x;
    chest.sort_by(|a, b| a.z.total_cmp(&b.z));
    let depth = -chest[chest.len() / 2].z;
    let yaw = UnitQuaternion::from_axis_angle(
        &Vec3::y_axis(),
        (view.direction as f32 * 45.).to_radians(),
    );
    Some(Pose::from_parts(
        Translation3::from(yaw * Vec3::new(-x, -base, depth + 0.13)),
        yaw * pitch,
    ))
}

fn gap(a: usize, b: usize) -> usize {
    let difference = a.abs_diff(b);
    difference.min(DIRECTIONS - difference)
}

fn match_neighbors(observations: &[Observation<'_>]) -> Vec<Vec<Connection>> {
    let mut graph = vec![Vec::new(); observations.len()];
    for (a, reference) in observations.iter().enumerate() {
        for (b, current) in observations.iter().enumerate().skip(a + 1) {
            if gap(reference.view.direction, current.view.direction) > 1 {
                continue;
            }
            let seed = reference.seed.inverse() * current.seed;
            let aligned = current.depth.align(&reference.depth, seed).or_else(|| {
                reference
                    .depth
                    .align(&current.depth, seed.inverse())
                    .map(|pose| pose.inverse())
            });
            if let Some(relative) =
                aligned.filter(|relative| close_to_seed(reference.seed * relative, current.seed))
            {
                graph[a].push(Connection { other: b, relative });
                graph[b].push(Connection {
                    other: a,
                    relative: relative.inverse(),
                });
            }
        }
    }
    graph
}

fn close_to_seed(pose: Pose, seed: Pose) -> bool {
    let adjustment = pose * seed.inverse();
    adjustment.translation.vector.norm() <= 0.23
        && adjustment.rotation.angle() <= 14_f32.to_radians()
}

fn best_component(
    observations: &[Observation<'_>],
    graph: &[Vec<Connection>],
) -> (Vec<Option<Pose>>, usize, usize) {
    let mut best = (vec![None; observations.len()], 0, 0);
    for (root, observation) in observations.iter().enumerate() {
        let mut poses = vec![None; observations.len()];
        poses[root] = Some(observation.seed);
        loop {
            let mut added = false;
            for (a, links) in graph.iter().enumerate() {
                let Some(reference) = poses[a] else { continue };
                for link in links {
                    let b = link.other;
                    if poses[b].is_some() {
                        continue;
                    }
                    let pose = reference * link.relative;
                    if !close_to_seed(pose, observations[b].seed) {
                        continue;
                    }
                    // Independently matched edges elsewhere in the component
                    // must agree with the proposed pose, including across a lap.
                    if graph[b].iter().any(|other| {
                        poses[other.other].is_some_and(|existing| {
                            let expected = pose * other.relative;
                            let drift = existing.inverse() * expected;
                            let angle = drift.rotation.angle();
                            (angle > 3_f32.to_radians() || drift.translation.vector.norm() > 0.045)
                                && !observations[other.other]
                                    .depth
                                    .agrees(&observations[b].depth, &(pose.inverse() * existing))
                        })
                    }) {
                        continue;
                    }
                    poses[b] = Some(pose);
                    added = true;
                }
            }
            if !added {
                break;
            }
        }
        let mut directions = [false; DIRECTIONS];
        let mut count = 0;
        for (observation, pose) in observations.iter().zip(&poses) {
            if pose.is_some() {
                directions[observation.view.direction] = true;
                count += 1;
            }
        }
        let directions = directions.into_iter().filter(|&present| present).count();
        if (directions, count) > (best.1, best.2) {
            best = (poses, directions, count);
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Frame;

    fn observation(direction: usize, measured_deg: f32, horizontal_shift: f32) -> View {
        let mut frame = Frame {
            width: 192,
            height: 160,
            depth: Vec::with_capacity(192 * 160),
            rgb: Vec::with_capacity(192 * 160),
            color_uv: Vec::new(),
            fx: 172.,
            fy: 172.,
            cx: 96.,
            cy: 80.,
        };
        let shapes = [
            ([0., 1.54, 0.018], [0.105, 0.135, 0.114]),
            ([-0.02, 1.25, -0.011], [0.24, 0.27, 0.149]),
            ([0.024, 1.03, 0.035], [0.20, 0.24, 0.127]),
            ([-0.233, 1.14, 0.033], [0.073, 0.30, 0.085]),
            ([0.251, 1.09, -0.031], [0.066, 0.23, 0.067]),
            ([-0.102, 0.445, 0.003], [0.101, 0.45, 0.095]),
            ([0.091, 0.425, -0.029], [0.093, 0.43, 0.083]),
            ([-0.112, 0.09, 0.047], [0.107, 0.09, 0.118]),
            ([0.104, 0.09, 0.051], [0.095, 0.09, 0.123]),
        ];
        let yaw =
            UnitQuaternion::from_axis_angle(&Vec3::y_axis(), (direction as f32 * 45.).to_radians());
        let tilt = UnitQuaternion::from_axis_angle(&Vec3::x_axis(), measured_deg.to_radians());
        let position = yaw * Vec3::new(horizontal_shift, 0.86, 2.38);
        let orientation = yaw * tilt;
        for y in 0..frame.height {
            for x in 0..frame.width {
                let ray = orientation
                    * Vec3::new(
                        (x as f32 - frame.cx) / frame.fx,
                        (frame.cy - y as f32) / frame.fy,
                        -1.,
                    );
                let mut closest = f32::INFINITY;
                let mut color = [0; 3];
                for (i, (center, radii)) in shapes.into_iter().enumerate() {
                    let center = Vec3::from(center);
                    let radii = Vec3::from(radii);
                    let ray = ray.component_div(&radii);
                    let origin = (position - center).component_div(&radii);
                    let a = ray.norm_squared();
                    let b = origin.dot(&ray);
                    let c = origin.norm_squared() - 1.;
                    let difference = b * b - a * c;
                    if difference >= 0. && b < 0. {
                        let z = (-b - difference.sqrt()) / a;
                        if z > 0. && z < closest {
                            closest = z;
                            color = [60 + i as u8 * 10, 70, 95];
                        }
                    }
                }
                frame.depth.push(if closest.is_finite() {
                    (closest * 1000.).round() as u16
                } else {
                    0
                });
                frame.rgb.push(color);
            }
        }
        View {
            path: PathBuf::from(format!("direction-{direction}.ply")),
            direction,
            target_deg: measured_deg.round() as i32,
            measured_deg,
            frame,
        }
    }

    #[test]
    fn joins_measured_body_views_and_rejects_unrelated_direction() {
        let mut views: Vec<_> = (0..8)
            .map(|i| {
                observation(
                    i,
                    if i.is_multiple_of(2) { 2. } else { -2. },
                    if i < 4 { 0.01 } else { -0.01 },
                )
            })
            .collect();
        let (mesh, directions, views_used) = assemble(&views).unwrap();
        assert_eq!(directions, DIRECTIONS);
        assert_eq!(directions, views_used);
        assert!(mesh.indices.len() > 20_000);
        let height = mesh
            .vertices
            .iter()
            .fold([f32::INFINITY, f32::NEG_INFINITY], |[low, high], vertex| {
                [low.min(vertex.position[1]), high.max(vertex.position[1])]
            });
        assert!((1.61..1.71).contains(&(height[1] - height[0])));
        let mut bad = observation(3, 0., 0.);
        for z in &mut bad.frame.depth {
            if *z > 0 {
                *z = 3000;
            }
        }
        views[3] = bad;
        let (_, directions, _) = assemble(&views).unwrap();
        assert_eq!(directions, DIRECTIONS - 1);
    }

    #[test]
    fn independent_views_remain_when_adjacent_overlap_is_missing() {
        let views = Vec::from([0, 2, 4, 6].map(|direction| observation(direction, 0., 0.)));
        let folder = tempfile::tempdir().unwrap();
        let singles: Vec<_> = views.iter().map(|view| view.path.clone()).collect();
        let (paths, status) = finish(Session {
            folder: folder.path().to_owned(),
            views,
        })
        .unwrap();
        assert_eq!(paths, singles);
        assert!(status.contains("independent body views"));
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
    }
}
