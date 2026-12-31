use crate::Frame;
use bytemuck::{Pod, Zeroable};
use nalgebra::{Isometry3, Quaternion, SMatrix, SVector, Translation3, UnitQuaternion, Vector3};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    pub color: [u8; 4],
}

#[derive(Clone, Default)]
pub struct Model {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
}

type Vec3 = Vector3<f32>;
type Pose = Isometry3<f32>;
type Grid = [i32; 3];
type BlockData = Arc<[Voxel; VOXELS_PER_BLOCK]>;
type Matrix6 = SMatrix<f64, 6, 6>;
type Vector6 = SVector<f64, 6>;

fn normalized_pose(mut pose: Pose) -> Pose {
    pose.rotation.renormalize();
    pose
}

fn compose_pose(a: Pose, b: Pose) -> Pose {
    normalized_pose(a * b)
}

const NO_COLOR: [u8; 3] = [164, 186, 202];
const COLOR_SCALE: f32 = 256.0;
const BLOCK: i32 = 8;
const VOXELS_PER_BLOCK: usize = (BLOCK * BLOCK * BLOCK) as usize;
const MAX_BLOCKS: usize = 32_768;
const KEYFRAME_LIMIT: usize = 5;
const KEYFRAME_INTERVAL: usize = 8;
const REVISIT_LIMIT: usize = 20;
const REVISIT_INTERVAL: usize = 12;
const REVISIT_AGE: usize = 30;
const CORNERS: [Grid; 8] = [
    [0, 0, 0],
    [1, 0, 0],
    [0, 1, 0],
    [1, 1, 0],
    [0, 0, 1],
    [1, 0, 1],
    [0, 1, 1],
    [1, 1, 1],
];
const TETRAHEDRA: [[usize; 4]; 6] = [
    [0, 1, 3, 7],
    [0, 3, 2, 7],
    [0, 2, 6, 7],
    [0, 6, 4, 7],
    [0, 4, 5, 7],
    [0, 5, 1, 7],
];

#[derive(Clone, Copy)]
struct Camera {
    width: usize,
    height: usize,
    fx: f32,
    fy: f32,
    cx: f32,
    cy: f32,
}

impl Camera {
    fn point(self, x: usize, y: usize, depth: f32) -> Vec3 {
        Vec3::new(
            (x as f32 - self.cx) * depth / self.fx,
            (self.cy - y as f32) * depth / self.fy,
            -depth,
        )
    }

    fn project(self, point: Vec3) -> Option<usize> {
        let depth = -point.z;
        if depth <= 0.0 {
            return None;
        }
        let x = (point.x * self.fx / depth + self.cx).round();
        let y = (self.cy - point.y * self.fy / depth).round();
        (x >= 0.0 && x < self.width as f32 && y >= 0.0 && y < self.height as f32)
            .then(|| y as usize * self.width + x as usize)
    }

    fn downsample(self) -> Self {
        Self {
            width: self.width / 2,
            height: self.height / 2,
            fx: self.fx * 0.5,
            fy: self.fy * 0.5,
            cx: (self.cx - 0.5) * 0.5,
            cy: (self.cy - 0.5) * 0.5,
        }
    }
}

#[derive(Clone)]
struct DepthMap {
    camera: Camera,
    depth: Vec<f32>,
    points: Vec<Vec3>,
    normals: Vec<Vec3>,
    normal_count: usize,
}

impl DepthMap {
    fn from_frame(frame: &Frame, near_mm: u16, far_mm: u16) -> Option<Self> {
        let camera = Camera {
            width: frame.width,
            height: frame.height,
            fx: frame.fx,
            fy: frame.fy,
            cx: frame.cx,
            cy: frame.cy,
        };
        if near_mm >= far_mm
            || camera.width < 3
            || camera.height < 3
            || camera.width.checked_mul(camera.height)? != frame.depth.len()
            || ![camera.fx, camera.fy, camera.cx, camera.cy]
                .iter()
                .all(|v| v.is_finite())
            || camera.fx <= 0.0
            || camera.fy <= 0.0
        {
            return None;
        }

        let raw: Vec<_> = frame
            .depth
            .iter()
            .map(|&d| {
                if d != 0 && (near_mm..=far_mm).contains(&d) {
                    f32::from(d) * 0.001
                } else {
                    0.0
                }
            })
            .collect();
        let mut filtered = vec![0.0; raw.len()];
        for y in 0..camera.height {
            for x in 0..camera.width {
                let i = y * camera.width + x;
                let center = raw[i];
                if center == 0.0 {
                    continue;
                }
                let sigma = 0.005 + 0.003 * center * center;
                let mut weight = 0.0;
                let mut depth = 0.0;
                for yy in y.saturating_sub(1)..=(y + 1).min(camera.height - 1) {
                    for xx in x.saturating_sub(1)..=(x + 1).min(camera.width - 1) {
                        let sample = raw[yy * camera.width + xx];
                        let difference = (sample - center).abs() / sigma;
                        if sample > 0.0 && difference < 2.5 {
                            let spatial = (1 + x.abs_diff(xx) + y.abs_diff(yy)) as f32;
                            let w = 1.0 / (spatial * (1.0 + difference * difference));
                            weight += w;
                            depth += w * sample;
                        }
                    }
                }
                filtered[i] = depth / weight;
            }
        }
        Some(Self::new(camera, filtered))
    }

    fn new(camera: Camera, depth: Vec<f32>) -> Self {
        let points: Vec<_> = depth
            .iter()
            .enumerate()
            .map(|(i, &d)| camera.point(i % camera.width, i / camera.width, d))
            .collect();
        let mut normals = vec![Vec3::zeros(); depth.len()];
        let mut normal_count = 0;
        for y in 1..camera.height - 1 {
            for x in 1..camera.width - 1 {
                let i = y * camera.width + x;
                let d = depth[i];
                let neighbors = [i - 1, i + 1, i - camera.width, i + camera.width];
                let limit = 0.04 + 0.03 * d;
                if d == 0.0
                    || neighbors
                        .iter()
                        .any(|&j| depth[j] == 0.0 || (depth[j] - d).abs() > limit)
                {
                    continue;
                }
                let horizontal = points[neighbors[1]] - points[neighbors[0]];
                let vertical = points[neighbors[3]] - points[neighbors[2]];
                if let Some(normal) = vertical.cross(&horizontal).try_normalize(1.0e-10) {
                    normals[i] = normal;
                    normal_count += 1;
                }
            }
        }

        Self {
            camera,
            depth,
            points,
            normals,
            normal_count,
        }
    }

    fn downsample(&self) -> Self {
        let camera = self.camera.downsample();
        let old_width = self.camera.width;
        let mut depth = vec![0.0; camera.width * camera.height];
        for y in 0..camera.height {
            for x in 0..camera.width {
                let i = 2 * (y * old_width + x);
                let mut samples = [
                    self.depth[i],
                    self.depth[i + 1],
                    self.depth[i + old_width],
                    self.depth[i + old_width + 1],
                ];
                samples.sort_unstable_by(f32::total_cmp);
                let Some(median) = samples.iter().copied().filter(|&d| d > 0.0).nth(1) else {
                    continue;
                };
                let mut sum = 0.0;
                let mut count = 0;
                for sample in samples {
                    if sample > 0.0 && (sample - median).abs() <= 0.035 + 0.015 * median {
                        sum += sample;
                        count += 1;
                    }
                }
                if count >= 2 {
                    depth[y * camera.width + x] = sum / count as f32;
                }
            }
        }
        Self::new(camera, depth)
    }
}

fn pyramid(full: DepthMap) -> Vec<DepthMap> {
    let mut maps = vec![full];
    while maps.len() < 3 {
        let previous = maps.last().unwrap();
        if previous.camera.width < 24 || previous.camera.height < 24 {
            break;
        }
        maps.push(previous.downsample());
    }
    maps
}

struct Correspondences {
    hessian: Matrix6,
    rhs: Vector6,
    count: usize,
    squared_error: f64,
}

fn correspondences<const SYSTEM: bool>(
    current: &DepthMap,
    previous: &DepthMap,
    pose: &Pose,
    distance: f32,
    step: usize,
) -> Correspondences {
    let mut result = Correspondences {
        hessian: Matrix6::zeros(),
        rhs: Vector6::zeros(),
        count: 0,
        squared_error: 0.0,
    };
    let rotation = pose.rotation.to_rotation_matrix();
    let distance_squared = distance * distance;
    let huber = f64::from((distance * 0.24).min(0.016));
    for y in (1..current.camera.height - 1).step_by(step) {
        for x in (1..current.camera.width - 1).step_by(step) {
            let i = y * current.camera.width + x;
            let normal = current.normals[i];
            if normal == Vec3::zeros() {
                continue;
            }
            let point = rotation * current.points[i] + pose.translation.vector;
            let Some(j) = previous.camera.project(point) else {
                continue;
            };
            let target_normal = previous.normals[j];
            if (rotation * normal).dot(&target_normal) < 0.8 {
                continue;
            }
            let difference = point - previous.points[j];
            if difference.norm_squared() > distance_squared {
                continue;
            }
            let residual = f64::from(difference.dot(&target_normal));
            if SYSTEM {
                let weight = if residual.abs() > huber {
                    huber / residual.abs()
                } else {
                    1.0
                };
                let angular = point.cross(&target_normal);
                let row = [
                    angular.x,
                    angular.y,
                    angular.z,
                    target_normal.x,
                    target_normal.y,
                    target_normal.z,
                ]
                .map(f64::from);
                for a in 0..6 {
                    let weighted = row[a] * weight;
                    result.rhs[a] -= weighted * residual;
                    for b in 0..=a {
                        result.hessian[(a, b)] += weighted * row[b];
                    }
                }
            }
            result.count += 1;
            result.squared_error += residual * residual;
        }
    }
    for a in 0..6 {
        for b in 0..a {
            result.hessian[(b, a)] = result.hessian[(a, b)];
        }
    }
    result
}

fn track(current: &[DepthMap], previous: &[DepthMap], initial: Pose) -> Result<Pose, String> {
    track_scaled(current, previous, initial, 1.0)
}

fn track_scaled(
    current: &[DepthMap],
    previous: &[DepthMap],
    initial: Pose,
    distance_scale: f32,
) -> Result<Pose, String> {
    // Align current camera coordinates to the last accepted camera, coarse to fine.
    let mut pose = normalized_pose(initial);
    for level in (0..current.len().min(previous.len())).rev() {
        let distance = [0.035, 0.065, 0.12][level]
            * if level > 0 && initial.translation.vector.norm() > 0.035 {
                distance_scale.max(1.2)
            } else {
                distance_scale
            };
        let iterations = [7, 9, 12][level];
        let step = if level == 0 && current[0].depth.len() > 50_000 {
            2
        } else {
            1
        };
        for _ in 0..iterations {
            let data =
                correspondences::<true>(&current[level], &previous[level], &pose, distance, step);
            let available = current[level]
                .normal_count
                .min(previous[level].normal_count);
            if available >= 512 && data.count * 100 * step * step < available * 3 {
                return Err("Too little matching depth. Return to the last tracked view.".into());
            }
            if data.count < 12 {
                break;
            }
            let mut regularized = data.hessian;
            let damping = regularized.trace() * 1.0e-6;
            for j in 0..6 {
                regularized[(j, j)] += damping;
            }
            let Some(factor) = regularized.cholesky() else {
                break;
            };
            let delta = factor.solve(&data.rhs).cast::<f32>();
            let rotation = Vec3::new(delta[0], delta[1], delta[2]);
            let translation = Vec3::new(delta[3], delta[4], delta[5]);
            if !delta.iter().all(|v| v.is_finite())
                || translation.norm() > 0.2
                || rotation.norm() > 0.25
            {
                return Err("Motion estimate diverged. Return to the last tracked view and move more slowly.".into());
            }
            let update = Pose::from_parts(
                Translation3::from(translation),
                UnitQuaternion::from_scaled_axis(rotation),
            );
            pose = compose_pose(update, pose);
            if translation.norm_squared() + rotation.norm_squared() < 1.0e-9 {
                break;
            }
        }
    }

    let data = correspondences::<true>(&current[0], &previous[0], &pose, 0.035 * distance_scale, 1);
    let available = current[0].normal_count.max(previous[0].normal_count);
    if data.count < 32
        || data.count * 100 < available * 28
        || (data.squared_error / data.count as f64).sqrt() > 0.013
        || pose.translation.vector.norm() > 0.55_f32.max(initial.translation.vector.norm() + 0.20)
        || pose.rotation.angle() > 0.60_f32.max(initial.rotation.angle() + 0.20)
        || (initial.translation.vector - pose.translation.vector).norm() > 0.30
        || initial.rotation.angle_to(&pose.rotation) > 0.40
    {
        return Err("Too little matching depth. Return to the last tracked view and keep more of the same surfaces visible.".into());
    }

    // Damping lets an iteration solve a weak system. The undamped system must
    // still observe all six motion axes before a pose can enter the volume.
    if !observes_motion(data.hessian) {
        return Err("The visible depth does not constrain camera motion. Include corners or surfaces at different angles.".into());
    }
    Ok(pose)
}

fn observes_motion(hessian: Matrix6) -> bool {
    let eigenvalues = hessian.symmetric_eigen().eigenvalues;
    eigenvalues.max() > 0.0 && eigenvalues.min() >= eigenvalues.max() * 8.0e-6
}

#[derive(Clone, Copy, Default)]
struct Voxel {
    distance: f32,
    weight: f32,
    color: [u16; 3],
    color_weight: u8,
    best_color: u8,
}

impl Voxel {
    fn update(&mut self, distance: f32, weight: f32, color: Option<[u8; 3]>) {
        self.distance += (distance - self.distance) * (weight / (self.weight + weight));
        self.weight = (self.weight + weight).min(32.0);
        if let Some(color) = color {
            // A distant or grazing view can wash out print seen up close.
            // Keep fusing its depth, but average color among comparable views.
            let quality = (weight * 255.).round().clamp(1., 255.) as u8;
            if u16::from(quality) * 4 < u16::from(self.best_color) * 3 {
                return;
            }
            if u16::from(quality) * 3 > u16::from(self.best_color) * 4 {
                self.color_weight = 0;
            } else if quality > self.best_color {
                self.color_weight = self.color_weight.min(4);
            }
            self.best_color = self.best_color.max(quality);
            let divisor = f32::from(self.color_weight) + 1.0;
            for (channel, sample) in self.color.iter_mut().zip(color) {
                let mean = f32::from(*channel);
                let sample = f32::from(sample) * COLOR_SCALE;
                *channel = (mean + (sample - mean) / divisor).round() as u16;
            }
            self.color_weight = self.color_weight.saturating_add(1).min(24);
        }
    }

    fn rgb(self) -> [u8; 3] {
        self.color
            .map(|c| (f32::from(c) / COLOR_SCALE).round() as u8)
    }
}

struct Reference {
    maps: Arc<[DepthMap]>,
    pose: Pose,
}

struct RevisitAnchor {
    maps: Arc<[DepthMap]>,
    pose: Pose,
    accepted: usize,
    departed: bool,
}

fn revisit_levels(maps: &[DepthMap]) -> &[DepthMap] {
    &maps[maps.len().saturating_sub(2)..]
}

fn agrees_on_revisit(current: &DepthMap, reference: &DepthMap, pose: &Pose) -> bool {
    let data = correspondences::<false>(current, reference, pose, 0.042, 1);
    let available = current.normal_count.max(reference.normal_count);
    data.count >= 48
        && data.count * 100 >= available * 55
        && data.squared_error <= data.count as f64 * 0.008_f64.powi(2)
}

/// The isolated depth pyramid for a stationary-base person view.
pub(crate) struct SoloDepth(Arc<[DepthMap]>);

impl SoloDepth {
    pub(crate) fn new(frame: &Frame) -> Result<Self, String> {
        Fusion::tracking_maps(frame, 500, 4500).map(Self)
    }

    /// Refine the commanded direction using measured overlap on both sides.
    pub(crate) fn align(&self, reference: &Self, initial: Pose) -> Option<Pose> {
        let pose = track_scaled(&self.0, &reference.0, initial, 1.10).ok()?;
        self.agrees(reference, &pose).then_some(pose)
    }

    pub(crate) fn agrees(&self, reference: &Self, relative: &Pose) -> bool {
        solo_agreement(&self.0[0], &reference.0[0], relative)
            && solo_agreement(&reference.0[0], &self.0[0], &relative.inverse())
    }

    pub(crate) fn integrate(
        &self,
        fusion: &mut Fusion,
        frame: &Frame,
        pose: Pose,
    ) -> Result<(), String> {
        // Each input already passed isolated still capture and pose matching.
        // Do not apply a live moving-foreground countdown to separated turns.
        fusion.integrate_at(frame, &self.0[0], pose)
    }
}

fn solo_agreement(current: &DepthMap, reference: &DepthMap, pose: &Pose) -> bool {
    let width = current.camera.width;
    let first = current.depth.iter().position(|&z| z > 0.).unwrap_or(0) / width;
    let last = current.depth.iter().rposition(|&z| z > 0.).unwrap_or(0) / width;
    let rotation = pose.rotation.to_rotation_matrix();
    let mut occupied = [0; 4];
    let mut matched = [0; 4];
    let mut error = 0.;
    let mut contradictions = 0;
    for y in (first..=last).step_by(2) {
        let band = ((y - first) * 4 / (last - first + 1)).min(3);
        for x in (1..width - 1).step_by(2) {
            let i = y * width + x;
            let normal = current.normals[i];
            if normal == Vec3::zeros() {
                continue;
            }
            occupied[band] += 1;
            let point = rotation * current.points[i] + pose.translation.vector;
            let Some(j) = reference.camera.project(point) else {
                continue;
            };
            let depth = reference.depth[j];
            if depth == 0. {
                continue;
            }
            let target_normal = reference.normals[j];
            let difference = point - reference.points[j];
            let agreement = (rotation * normal).dot(&target_normal);
            if agreement < 0.76 {
                continue;
            }
            if difference.norm_squared() <= 0.028_f32.powi(2) {
                matched[band] += 1;
                error += difference.dot(&target_normal).powi(2);
            } else if difference.z > 0.055 {
                contradictions += 1;
            }
        }
    }
    let count = matched.iter().sum::<usize>();
    count >= 48
        && count * 100 >= occupied.iter().sum::<usize>() * 20
        && error <= count as f32 * 0.010_f32.powi(2)
        && contradictions * 2 <= count
        && occupied
            .into_iter()
            .zip(matched)
            .filter(|&(seen, good)| good >= 12 && good * 100 >= seen * 14)
            .count()
            >= 3
}

fn keyframe_score(current: &DepthMap, reference: &DepthMap, pose: &Pose) -> f64 {
    let step = if current.depth.len().max(reference.depth.len()) > 50_000 {
        2
    } else {
        1
    };
    let available = current
        .normal_count
        .max(reference.normal_count)
        .div_ceil(step * step);
    let measure = |source: &DepthMap, target: &DepthMap, pose: &Pose| {
        let data = correspondences::<false>(source, target, pose, 0.035, step);
        let missing = available.saturating_sub(data.count) as f64;
        data.squared_error + missing * 0.018_f64.powi(2)
    };
    measure(current, reference, pose) + measure(reference, current, &pose.inverse())
}

pub struct Fusion {
    voxel: f32,
    tracking_only: bool,
    blocks: HashMap<Grid, BlockData>,
    previous: Arc<[DepthMap]>,
    pose: Pose,
    keyframes: VecDeque<Reference>,
    accepted: usize,
    tracked_motion: Pose,
    anchors: VecDeque<RevisitAnchor>,
    last_revisit: Option<usize>,
    /// Number of accepted returns to previously left, geometrically verified views.
    pub revisits: usize,
    pub refinements: usize,
    pub skipped_foreground: usize,
    pending: Vec<u8>,
}

impl Fusion {
    pub fn new(voxel_mm: f32) -> Self {
        let voxel_mm = if voxel_mm.is_finite() {
            voxel_mm.clamp(2.0, 100.0)
        } else {
            8.0
        };
        Self {
            voxel: voxel_mm * 0.001,
            tracking_only: false,
            blocks: HashMap::new(),
            previous: Arc::from([]),
            pose: Pose::identity(),
            keyframes: VecDeque::new(),
            accepted: 0,
            tracked_motion: Pose::identity(),
            anchors: VecDeque::new(),
            last_revisit: None,
            revisits: 0,
            refinements: 0,
            skipped_foreground: 0,
            pending: Vec::new(),
        }
    }

    pub fn position(&self) -> [f32; 3] {
        self.pose.translation.vector.into()
    }

    /// A camera path can use scene features which must never enter the subject mesh.
    pub(crate) fn scene_tracker() -> Self {
        Self {
            tracking_only: true,
            ..Self::new(12.)
        }
    }

    pub(crate) fn integrate_subject(
        &mut self,
        scene: &Self,
        frame: &Frame,
        near: u16,
        far: u16,
        body: bool,
    ) -> Result<(), String> {
        debug_assert!(scene.tracking_only && scene.accepted > 0);
        self.integrate_masked(frame, scene.pose, near, far, body)?;
        self.revisits = scene.revisits;
        self.refinements = scene.refinements;
        Ok(())
    }

    fn integrate_masked(
        &mut self,
        frame: &Frame,
        pose: Pose,
        near: u16,
        far: u16,
        body: bool,
    ) -> Result<(), String> {
        let map = DepthMap::from_frame(frame, near, far).ok_or("Invalid subject depth map.")?;
        if map.normal_count < 32 {
            return Err("Center the subject for more depth.".into());
        }
        if body && !self.blocks.is_empty() && !self.overlaps_body(&map, pose) {
            return Err(
                "Person out of view. Return to the last scanned area and center the torso.".into(),
            );
        }
        self.integrate_at(frame, &map, pose)?;
        self.previous = Arc::from([map]);
        self.pose = pose;
        self.accepted += 1;
        Ok(())
    }

    // Tracking the room can succeed even when the body mask switches to a wall.
    // Check the entire volume so a return to an earlier pose also counts.
    fn overlaps_body(&self, map: &DepthMap, pose: Pose) -> bool {
        let block_size = self.voxel * BLOCK as f32;
        let mut samples = 0;
        let mut matches = 0;
        for y in (0..map.camera.height).step_by(4) {
            for x in (0..map.camera.width).step_by(4) {
                let i = y * map.camera.width + x;
                if map.depth[i] == 0.0 {
                    continue;
                }
                let world = pose.rotation * map.points[i] + pose.translation.vector;
                let block: Grid = world.map(|p| (p / block_size).floor() as i32).into();
                samples += 1;
                matches += usize::from(self.blocks.contains_key(&block));
            }
        }
        matches >= 4 && matches * 20 >= samples
    }

    pub fn up(&self) -> [f32; 3] {
        (self.pose.rotation * Vec3::y()).into()
    }

    pub fn orientation(&self) -> [f32; 3] {
        (self.pose.rotation * -Vec3::z()).into()
    }

    /// Capture the current volume for mesh extraction on another thread.
    /// Only the block index is copied. Integration detaches blocks it writes.
    pub fn snapshot(&self) -> Self {
        Self {
            voxel: self.voxel,
            tracking_only: self.tracking_only,
            blocks: self.blocks.clone(),
            pose: self.pose,
            previous: Arc::from([]),
            keyframes: VecDeque::new(),
            accepted: 0,
            tracked_motion: Pose::identity(),
            anchors: VecDeque::new(),
            last_revisit: None,
            revisits: self.revisits,
            refinements: self.refinements,
            skipped_foreground: 0,
            pending: Vec::new(),
        }
    }

    fn estimate(&self, maps: &[DepthMap]) -> Result<Pose, String> {
        if self.previous.is_empty() {
            return Ok(Pose::identity());
        }

        let moving = self.tracked_motion.translation.vector.norm() > 0.008
            || self.tracked_motion.rotation.angle() > 0.015;
        let sequential = if moving {
            track(maps, &self.previous, self.tracked_motion)
                .or_else(|_| track(maps, &self.previous, Pose::identity()))
        } else {
            track(maps, &self.previous, Pose::identity())
        };
        let predicted = sequential.as_ref().map_or_else(
            |_| compose_pose(self.pose, self.tracked_motion),
            |pose| compose_pose(self.pose, *pose),
        );
        let recovering = sequential.is_err();
        if recovering || self.accepted.is_multiple_of(KEYFRAME_INTERVAL) {
            let mut candidates: Vec<_> = self
                .keyframes
                .iter()
                .filter_map(|reference| {
                    if Arc::ptr_eq(&self.previous, &reference.maps) {
                        return None;
                    }
                    let initial = compose_pose(reference.pose.inverse(), predicted);
                    let distance = initial.translation.vector.norm();
                    let angle = initial.rotation.angle();
                    (distance < 0.40 && angle < 0.45).then_some((
                        distance + 0.35 * angle,
                        reference,
                        initial,
                    ))
                })
                .collect();
            candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (_, reference, initial) in
                candidates.into_iter().take(if recovering { 3 } else { 1 })
            {
                let Ok(relative) = track(maps, &reference.maps, initial) else {
                    continue;
                };
                let correction = compose_pose(initial.inverse(), relative);
                let (distance, angle) = if recovering {
                    (0.22, 0.30)
                } else {
                    (0.06, 0.10)
                };
                if correction.translation.vector.norm() <= distance
                    && correction.rotation.angle() <= angle
                    && (recovering
                        || keyframe_score(&maps[0], &reference.maps[0], &relative)
                            < 0.995 * keyframe_score(&maps[0], &reference.maps[0], &initial))
                {
                    return Ok(compose_pose(reference.pose, relative));
                }
            }
        }

        sequential.map(|relative| compose_pose(self.pose, relative))
    }

    fn match_revisit(&self, maps: &[DepthMap], local: Option<Pose>) -> Option<Pose> {
        if self.accepted < REVISIT_AGE
            || (local.is_some() && !self.accepted.is_multiple_of(REVISIT_INTERVAL))
            || self
                .last_revisit
                .is_some_and(|last| self.accepted - last < REVISIT_AGE)
        {
            return None;
        }
        let predicted = local.unwrap_or_else(|| compose_pose(self.pose, self.tracked_motion));
        let mut candidates: Vec<_> = self
            .anchors
            .iter()
            .filter_map(|anchor| {
                if !anchor.departed || self.accepted - anchor.accepted < REVISIT_AGE {
                    return None;
                }
                let initial = compose_pose(anchor.pose.inverse(), predicted);
                let distance = initial.translation.vector.norm();
                let angle = initial.rotation.angle();
                (distance <= 0.35 && angle <= 0.38).then_some((
                    distance + 0.4 * angle,
                    anchor,
                    initial,
                ))
            })
            .collect();
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, anchor, initial) in candidates.into_iter().take(2) {
            let levels = &maps[maps.len().saturating_sub(anchor.maps.len())..];
            // Older anchors store downsampled depth. Their projected point
            // spacing is larger, while near-surface RMS remains tightly bounded.
            let distance_scale = if levels.len() == maps.len() { 1.0 } else { 1.5 };
            let relative =
                track_scaled(levels, &anchor.maps, initial, distance_scale).or_else(|error| {
                    if local.is_none()
                        && initial.translation.vector.norm() <= 0.18
                        && initial.rotation.angle() <= 0.18
                    {
                        track_scaled(levels, &anchor.maps, Pose::identity(), distance_scale)
                    } else {
                        Err(error)
                    }
                });
            let Ok(relative) = relative else {
                continue;
            };
            let correction = compose_pose(initial.inverse(), relative);
            let (max_distance, max_angle) = if local.is_some() {
                (0.10, 0.12)
            } else {
                (0.17, 0.20)
            };
            if correction.translation.vector.norm() > max_distance
                || correction.rotation.angle() > max_angle
                || !agrees_on_revisit(&levels[0], &anchor.maps[0], &relative)
                || !agrees_on_revisit(&anchor.maps[0], &levels[0], &relative.inverse())
            {
                continue;
            }
            let matched = compose_pose(anchor.pose, relative);
            return Some(local.map_or(matched, |guess| {
                Pose::from_parts(
                    Translation3::from(
                        guess
                            .translation
                            .vector
                            .lerp(&matched.translation.vector, 0.65),
                    ),
                    guess.rotation.slerp(&matched.rotation, 0.65),
                )
            }));
        }
        if local.is_none() {
            return self.recover_return(maps);
        }
        None
    }

    /// After a tracking outage the last pose can be far away. Only try a
    /// fresh alignment when one old view stands out even without a transform.
    fn recover_return(&self, maps: &[DepthMap]) -> Option<Pose> {
        let now = maps.last()?;
        let mut candidates: Vec<_> = self
            .anchors
            .iter()
            .filter_map(|anchor| {
                let old = anchor.maps.last()?;
                if old.depth.len() != now.depth.len() {
                    return None;
                }
                let mut valid = 0;
                let mut same = 0;
                for (&a, &b) in old.depth.iter().zip(&now.depth).step_by(3) {
                    if a > 0. || b > 0. {
                        valid += 1;
                        if a > 0. && b > 0. && (a - b).abs() < 0.045 + 0.005 * a * a {
                            same += 1;
                        }
                    }
                }
                (valid >= 96).then_some((same as f32 / valid.max(1) as f32, anchor))
            })
            .collect();
        candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
        let &(score, anchor) = candidates.first()?;
        if score < 0.72
            || !anchor.departed
            || self.accepted - anchor.accepted < REVISIT_AGE
            || candidates.get(1).is_some_and(|next| next.0 + 0.10 > score)
        {
            return None;
        }
        let levels = &maps[maps.len().checked_sub(anchor.maps.len())?..];
        let relative = track(levels, &anchor.maps, Pose::identity()).ok()?;
        if relative.translation.vector.norm() > 0.10
            || relative.rotation.angle() > 0.10
            || !agrees_on_revisit(&levels[0], &anchor.maps[0], &relative)
            || !agrees_on_revisit(&anchor.maps[0], &levels[0], &relative.inverse())
        {
            return None;
        }
        Some(compose_pose(anchor.pose, relative))
    }

    fn record_revisit_state(&mut self, maps: &Arc<[DepthMap]>, pose: Pose, revisited: bool) {
        if revisited {
            self.revisits += 1;
            self.last_revisit = Some(self.accepted);
        }
        let mut nearby = false;
        for anchor in &mut self.anchors {
            let relative = compose_pose(anchor.pose.inverse(), pose);
            let distance = relative.translation.vector.norm();
            let angle = relative.rotation.angle();
            nearby |= distance < 0.44 && angle < 0.42;
            if distance > 0.65 || angle > 0.65 {
                anchor.departed = true;
            } else if revisited && distance < 0.55 && angle < 0.55 {
                anchor.departed = false;
            }
        }
        if !nearby {
            if self.anchors.len() == REVISIT_LIMIT {
                // Preserve the starting view and replace the oldest intermediate anchor.
                self.anchors.remove(1);
            }
            self.anchors.push_back(RevisitAnchor {
                maps: if self.anchors.is_empty() {
                    maps.clone()
                } else {
                    revisit_levels(maps).into()
                },
                pose,
                accepted: self.accepted,
                departed: false,
            });
        }
    }

    // A small pose correction must also improve the reverse projection onto
    // each older keyframe. Neither the depth scale nor the intrinsics change.
    fn refine_alignment(&self, maps: &[DepthMap], pose: Pose) -> Option<Pose> {
        if self.keyframes.len() < 2 || !self.accepted.is_multiple_of(3) {
            return None;
        }
        let level = usize::from(maps.len() > 1);
        let current = &maps[level];
        let mut references = Vec::new();
        let mut lhs = Matrix6::zeros();
        let mut rhs = Vector6::zeros();
        for key in self.keyframes.iter().rev() {
            let Some(reference) = key.maps.get(level) else {
                continue;
            };
            let relative = compose_pose(pose.inverse(), key.pose);
            if relative.translation.vector.norm() > 0.58 || relative.rotation.angle() > 0.55 {
                continue;
            }
            let fit = correspondences::<true>(reference, current, &relative, 0.030, 2);
            if fit.count < 64
                || fit.count * 4 * 100 < current.normal_count.max(reference.normal_count) * 35
                || fit.squared_error > fit.count as f64 * 0.011_f64.powi(2)
            {
                continue;
            }
            lhs += fit.hessian;
            rhs += fit.rhs;
            references.push((reference, relative));
            if references.len() == 3 {
                break;
            }
        }
        if references.len() < 2 || !observes_motion(lhs) {
            return None;
        }
        let damping = lhs.trace() * 1.0e-5;
        let delta = (lhs + Matrix6::identity() * damping)
            .cholesky()?
            .solve(&rhs)
            .cast::<f32>();
        let rotation = Vec3::new(delta[0], delta[1], delta[2]);
        let translation = Vec3::new(delta[3], delta[4], delta[5]);
        if !delta.iter().all(|v| v.is_finite())
            || translation.norm() > 0.012
            || rotation.norm() > 0.009
            || translation.norm_squared() + rotation.norm_squared() < 1e-8
        {
            return None;
        }
        let correction = Pose::from_parts(
            Translation3::from(translation),
            UnitQuaternion::from_scaled_axis(rotation),
        )
        .inverse();
        let mut total_before = 0.;
        let mut total_after = 0.;
        for (reference, rel) in references {
            let score = |candidate: &Pose| {
                let data = correspondences::<false>(current, reference, candidate, 0.030, 2);
                let missing = current.normal_count.div_ceil(4).saturating_sub(data.count);
                data.squared_error + missing as f64 * 0.016_f64.powi(2)
            };
            let before = score(&rel.inverse());
            let after = score(&compose_pose(rel.inverse(), correction));
            if after >= before {
                return None;
            }
            total_before += before;
            total_after += after;
        }
        (total_after < total_before * 0.99).then(|| compose_pose(pose, correction))
    }

    pub fn integrate(&mut self, frame: &Frame, near_mm: u16, far_mm: u16) -> Result<(), String> {
        let maps = Self::tracking_maps(frame, near_mm, far_mm)?;
        let local = self.estimate(&maps);
        let revisit = self.match_revisit(&maps, local.as_ref().ok().copied());
        let pose = match revisit {
            Some(pose) => pose,
            None => local?,
        };
        let refined = if revisit.is_none() {
            self.refine_alignment(&maps, pose)
        } else {
            None
        };
        self.integrate_tracked(frame, maps, refined.unwrap_or(pose), revisit.is_some())?;
        self.refinements += usize::from(refined.is_some());
        Ok(())
    }

    /// Recover after ordinary tracking fails. The seed maps the current camera
    /// to the last accepted camera as metres and quaternion [tx, ty, tz, qx, qy, qz, qw].
    pub fn integrate_seeded(
        &mut self,
        frame: &Frame,
        near_mm: u16,
        far_mm: u16,
        seed: [f32; 7],
    ) -> Result<(), String> {
        let [tx, ty, tz, qx, qy, qz, qw] = seed;
        let translation = Vec3::new(tx, ty, tz);
        let rotation = Quaternion::new(qw, qx, qy, qz);
        if !seed.iter().all(|v| v.is_finite())
            || translation.norm() > 1.5
            || !(0.8..=1.2).contains(&rotation.norm())
        {
            return Err("Invalid camera recovery seed.".into());
        }
        let rotation = UnitQuaternion::new_normalize(rotation);
        if rotation.angle() > std::f32::consts::FRAC_PI_2 {
            return Err("Invalid camera recovery seed.".into());
        }
        let previous = self
            .previous
            .first()
            .ok_or("Camera recovery needs a previously tracked frame.")?;
        let initial = Pose::from_parts(Translation3::from(translation), rotation);
        let maps = Self::tracking_maps(frame, near_mm, far_mm)?;
        let relative = track_scaled(&maps, &self.previous, initial, 1.0)?;
        let refinement = compose_pose(initial.inverse(), relative);
        let reverse = correspondences::<true>(previous, &maps[0], &relative.inverse(), 0.035, 1);
        let available = previous.normal_count.max(maps[0].normal_count);
        if refinement.translation.vector.norm() > 0.18
            || refinement.rotation.angle() > 0.25
            || reverse.count < 32
            || reverse.count * 100 < available * 35
            || reverse.squared_error > reverse.count as f64 * 0.010_f64.powi(2)
            || !observes_motion(reverse.hessian)
        {
            return Err("Camera recovery could not verify enough matching geometry.".into());
        }
        self.integrate_tracked(frame, maps, compose_pose(self.pose, relative), false)?;
        self.tracked_motion = Pose::identity();
        Ok(())
    }

    fn tracking_maps(frame: &Frame, near_mm: u16, far_mm: u16) -> Result<Arc<[DepthMap]>, String> {
        let depth = DepthMap::from_frame(frame, near_mm, far_mm)
            .ok_or("Invalid depth frame, calibration, or depth range.")?;
        if depth.normal_count < 32 {
            return Err("Too little valid depth in range.".into());
        }
        Ok(pyramid(depth).into())
    }

    fn integrate_tracked(
        &mut self,
        frame: &Frame,
        maps: Arc<[DepthMap]>,
        pose: Pose,
        revisited: bool,
    ) -> Result<(), String> {
        let pose = normalized_pose(pose);
        if !self.tracking_only {
            self.integrate_at(frame, &maps[0], pose)?;
        }
        self.record_revisit_state(&maps, pose, revisited);
        let add_keyframe = self.keyframes.back().is_none_or(|reference| {
            let motion = compose_pose(reference.pose.inverse(), pose);
            motion.translation.vector.norm() >= 0.17 || motion.rotation.angle() >= 0.20
        });
        if add_keyframe {
            if self.keyframes.len() == KEYFRAME_LIMIT {
                self.keyframes.pop_front();
            }
            self.keyframes.push_back(Reference {
                maps: maps.clone(),
                pose,
            });
        }
        self.tracked_motion = if revisited {
            Pose::identity()
        } else {
            compose_pose(self.pose.inverse(), pose)
        };
        self.pose = pose;
        self.accepted += 1;
        self.previous = maps;
        Ok(())
    }

    /// Reintegrate a saved observation at its recorded camera-to-world pose.
    pub fn replay(
        &mut self,
        frame: &Frame,
        position: [f32; 3],
        forward: [f32; 3],
        up: [f32; 3],
    ) -> Result<(), String> {
        let pose = Self::recorded_pose(position, forward, up)?;
        let map = DepthMap::from_frame(frame, 700, 4000).ok_or("Invalid room depth map.")?;
        self.integrate_at(frame, &map, pose)?;
        self.previous = Arc::from([map]);
        self.pose = pose;
        Ok(())
    }

    pub(crate) fn replay_body(
        &mut self,
        frame: &mut Frame,
        position: [f32; 3],
        forward: [f32; 3],
        up: [f32; 3],
    ) -> Result<(), String> {
        let settings = crate::preset("body")?;
        let pose = Self::recorded_pose(position, forward, up)?;
        self.mask_body(frame, settings.near, settings.far, pose)?;
        self.integrate_masked(frame, pose, settings.near, settings.far, true)
    }

    pub(crate) fn mask_tracked_body(
        &self,
        scene: &Self,
        frame: &mut Frame,
        near: u16,
        far: u16,
    ) -> Result<(), String> {
        debug_assert!(scene.tracking_only && scene.accepted > 0);
        self.mask_body(frame, near, far, scene.pose)
    }

    fn mask_body(&self, frame: &mut Frame, near: u16, far: u16, pose: Pose) -> Result<(), String> {
        if let Err(error) = crate::body::isolate_handheld(frame, near, far) {
            // A cropped limb cannot establish a new subject on its own.
            if self.blocks.is_empty() {
                return Err(error);
            }
            crate::body::isolate_anchored(frame, near, far, |point| {
                let world = pose.rotation * Vec3::from(point.to_array()) + pose.translation.vector;
                self.near_body_surface(world)
            })?;
        }
        Ok(())
    }

    fn near_body_surface(&self, point: Vec3) -> bool {
        // Query the measured zero crossing, not just the allocation of a sparse block.
        let center: Grid = point.map(|v| (v / self.voxel).floor() as i32).into();
        let stride = (0.012 / self.voxel).round().max(1.) as i32;
        for z in [0, -stride, stride] {
            for y in [0, -stride, stride] {
                for x in [0, -stride, stride] {
                    let grid = add(center, [x, y, z]);
                    let key = grid.map(|v| v.div_euclid(BLOCK));
                    if let Some(block) = self.blocks.get(&key) {
                        let sample = block[block_index(grid.map(|v| v.rem_euclid(BLOCK)))];
                        if sample.weight > 0.
                            && sample.distance.abs() * 3. * self.voxel <= 0.012
                            && (world_position(grid, self.voxel) - point).norm_squared()
                                < 0.03_f32.powi(2)
                        {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    fn recorded_pose(position: [f32; 3], forward: [f32; 3], up: [f32; 3]) -> Result<Pose, String> {
        let pos = Vec3::from(position);
        let dir = Vec3::from(forward);
        let vertical = Vec3::from(up);
        if !pos
            .iter()
            .chain(dir.iter())
            .chain(vertical.iter())
            .all(|x| x.is_finite())
            || pos.norm() > 1000.
            || (dir.norm() - 1.).abs() > 0.005
            || (vertical.norm() - 1.).abs() > 0.005
            || dir.dot(&vertical).abs() > 0.005
        {
            return Err("Invalid recorded camera pose.".into());
        }
        let rotation = UnitQuaternion::face_towards(&-dir, &vertical);
        Ok(normalized_pose(Pose::from_parts(
            Translation3::from(pos),
            rotation,
        )))
    }

    fn integrate_at(&mut self, frame: &Frame, map: &DepthMap, pose: Pose) -> Result<(), String> {
        const CONFIRMATIONS: u8 = 4;
        let mut transient = vec![0u8; map.depth.len()];
        self.skipped_foreground = 0;
        if let Some(previous) = self.previous.first() {
            // A closer surface contradicts a previously observed clear line
            // of sight. Reproject the countdown so it follows the observed
            // surface as the camera moves. Changing depth restarts the wait.
            let relative = compose_pose(self.pose.inverse(), pose);
            for (i, discard) in transient.iter_mut().enumerate() {
                if map.depth[i] == 0. {
                    continue;
                }
                let p = relative.rotation * map.points[i] + relative.translation.vector;
                let Some(j) = previous.camera.project(p) else {
                    continue;
                };
                let prior = previous.depth[j];
                let margin = 0.045 + 0.005 * p.z * p.z;
                let remaining = self.pending[j];
                let delta = prior + p.z;
                if prior > 0. && (delta > margin || (remaining > 0 && delta.abs() > margin * 0.5)) {
                    *discard = CONFIRMATIONS;
                } else {
                    *discard = remaining.saturating_sub(1);
                }
                self.skipped_foreground += usize::from(*discard > 0);
            }
        }
        let truncation = 3.0 * self.voxel;
        let block_size = BLOCK as f32 * self.voxel;
        let mut active = HashSet::new();
        // Mark the blocks around observed surfaces, then project their voxel
        // centers back to the camera. Each frame contributes once per voxel.
        for y in (0..map.camera.height).step_by(2) {
            let mut last_bounds = None;
            for x in (0..map.camera.width).step_by(2) {
                let i = y * map.camera.width + x;
                if map.depth[i] == 0.0 || transient[i] > 0 {
                    continue;
                }
                let point = pose.rotation * map.points[i] + pose.translation.vector;
                let lower = point.map(|v| ((v - truncation) / block_size).floor() as i32);
                let upper = point.map(|v| ((v + truncation) / block_size).floor() as i32);
                let bounds = (lower, upper);
                if last_bounds == Some(bounds) {
                    continue;
                }
                last_bounds = Some(bounds);
                for z in lower.z..=upper.z {
                    for yy in lower.y..=upper.y {
                        for xx in lower.x..=upper.x {
                            active.insert([xx, yy, z]);
                        }
                    }
                }
            }
            if active.len() > MAX_BLOCKS {
                return Err(
                    "Scan volume is full. Start a new scan or increase the voxel size.".into(),
                );
            }
        }
        if self.blocks.len()
            + active
                .iter()
                .filter(|key| !self.blocks.contains_key(*key))
                .count()
            > MAX_BLOCKS
        {
            return Err("Scan volume is full. Start a new scan or increase the voxel size.".into());
        }

        let rgb = (frame.rgb.len() == map.depth.len()).then_some(frame.rgb.as_slice());
        let inverse = pose.inverse();
        let step = [
            inverse.rotation * Vec3::new(self.voxel, 0.0, 0.0),
            inverse.rotation * Vec3::new(0.0, self.voxel, 0.0),
            inverse.rotation * Vec3::new(0.0, 0.0, self.voxel),
        ];
        // Disjoint blocks have independent writes. Keep map mutation on this
        // thread and preserve each voxel's original observation order.
        let mut work: Vec<_> = active
            .into_iter()
            .map(|key| (key, self.blocks.remove(&key)))
            .collect();
        let workers = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(12)
            .min(work.len().div_ceil(256))
            .max(1);
        let chunk_size = work.len().div_ceil(workers).max(1);
        let voxel = self.voxel;
        std::thread::scope(|scope| {
            let mut chunks = work.chunks_mut(chunk_size);
            let Some(first) = chunks.next() else {
                return;
            };
            let integrate = |chunk: &mut [(Grid, Option<BlockData>)]| {
                for (block, voxels) in chunk {
                    let origin = world_position(block.map(|v| v * BLOCK), voxel);
                    let camera_origin = inverse.rotation * origin + inverse.translation.vector;
                    let mut writable = None;
                    let mut pending = Some(voxels);
                    let mut z_point = camera_origin;
                    for z in 0..BLOCK {
                        let mut y_point = z_point;
                        for y in 0..BLOCK {
                            let mut point = y_point;
                            for x in 0..BLOCK {
                                if let Some(i) = map.camera.project(point) {
                                    let d = map.depth[i];
                                    // Free space is positive and the interior is negative.
                                    let distance = d + point.z;
                                    if d > 0.0 && transient[i] == 0 && distance.abs() <= truncation
                                    {
                                        let normal = map.normals[i];
                                        let incidence = if normal == Vec3::zeros() {
                                            0.25
                                        } else {
                                            (-normal.dot(&point) / point.norm()).clamp(0.15, 1.0)
                                        };
                                        let weight = incidence / (1.0 + 0.25 * d * d);
                                        let color = rgb
                                            .filter(|_| distance.abs() <= 1.7 * voxel)
                                            .map(|colors| colors[i])
                                            .filter(|color| *color != [0; 3]);
                                        let voxels = writable.get_or_insert_with(|| {
                                            Arc::make_mut(
                                                pending.take().unwrap().get_or_insert_with(|| {
                                                    Arc::new([Voxel::default(); VOXELS_PER_BLOCK])
                                                }),
                                            )
                                        });
                                        voxels[block_index([x, y, z])].update(
                                            distance / truncation,
                                            weight,
                                            color,
                                        );
                                    }
                                }
                                point += step[0];
                            }
                            y_point += step[1];
                        }
                        z_point += step[2];
                    }
                }
            };
            for chunk in chunks {
                scope.spawn(move || integrate(chunk));
            }
            integrate(first);
        });
        for (key, block) in work {
            if let Some(data) = block {
                self.blocks.insert(key, data);
            }
        }
        self.pending = transient;
        Ok(())
    }

    pub fn model(&self) -> Model {
        self.preview_model(true, || false).unwrap()
    }

    #[cfg(test)]
    pub fn live_model(&self) -> Model {
        self.preview_model(false, || false).unwrap()
    }

    /// Extract a preview from a snapshot. Cancellation discards the partial mesh.
    pub(crate) fn preview_model(
        &self,
        full_detail: bool,
        mut cancelled: impl FnMut() -> bool,
    ) -> Option<Model> {
        if cancelled() {
            return None;
        }
        let mut blocks: Vec<_> = self.blocks.iter().collect();
        blocks.sort_unstable_by_key(|(&grid, _)| grid);
        self.extract(&blocks, full_detail, cancelled)
    }

    /// The GPU only needs triangles. Shared vertices on chunk boundaries
    /// remain separate here, so edge inspection and export use preview_model.
    pub fn display_model(
        &self,
        full_detail: bool,
        outline: bool,
        cancelled: impl Fn() -> bool + Sync,
    ) -> Option<Model> {
        let workers = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(6)
            .min(self.blocks.len().div_ceil(384));
        if outline || workers < 2 {
            return self.preview_model(full_detail, cancelled);
        }
        let mut blocks: Vec<_> = self.blocks.iter().collect();
        blocks.sort_unstable_by_key(|(&grid, _)| grid);
        let parts = std::thread::scope(|scope| {
            let jobs: Vec<_> = blocks
                .chunks(blocks.len().div_ceil(workers))
                .map(|chunk| scope.spawn(|| self.extract(chunk, full_detail, &cancelled)))
                .collect();
            jobs.into_iter()
                .map(|job| job.join().ok().flatten())
                .collect::<Option<Vec<_>>>()
        })?;
        let mut result = Model {
            vertices: Vec::with_capacity(parts.iter().map(|p| p.vertices.len()).sum()),
            indices: Vec::with_capacity(parts.iter().map(|p| p.indices.len()).sum()),
        };
        for part in parts {
            if cancelled() {
                return None;
            }
            let offset = result.vertices.len() as u32;
            result
                .indices
                .extend(part.indices.into_iter().map(|i| i + offset));
            result.vertices.extend(part.vertices);
        }
        Some(result)
    }
    fn extract(
        &self,
        blocks: &[(&Grid, &BlockData)],
        full_detail: bool,
        mut cancelled: impl FnMut() -> bool,
    ) -> Option<Model> {
        let stride = if full_detail { 1 } else { 2 };
        let mut mesh = MeshBuilder {
            model: Model::default(),
            edges: HashMap::new(),
            voxel: self.voxel,
        };
        let corners = CORNERS.map(|corner| corner.map(|axis| axis * stride));
        let last = BLOCK - stride;
        for &(&block, voxels) in blocks {
            if cancelled() {
                return None;
            }
            let mixed = stride > 1
                || (voxels.iter().any(|v| v.weight > 0.0 && v.distance < 0.0)
                    && voxels.iter().any(|v| v.weight > 0.0 && v.distance >= 0.0));
            let origin = block.map(|v| v * BLOCK);
            // Adjacent cubes repeatedly sample the same neighboring blocks.
            let mut boundary_blocks = None;
            for z in (0..BLOCK).step_by(stride as usize) {
                for y in (0..BLOCK).step_by(stride as usize) {
                    // A uniform block can cross the surface only where a cube
                    // reaches a neighbor along a positive grid axis.
                    let start = if mixed || y == last || z == last {
                        0
                    } else {
                        last
                    };
                    for x in (start..BLOCK).step_by(stride as usize) {
                        let local = [x, y, z];
                        let first = voxels[block_index(local)];
                        if first.weight == 0.0 {
                            continue;
                        }
                        let mut samples = [first; 8];
                        let mut observed = 1u8;
                        let mut negative = u8::from(first.distance < 0.0);
                        let interior = x < last && y < last && z < last;
                        for j in 1..8 {
                            let local_corner = add(local, corners[j]);
                            let sample = if interior {
                                Some(voxels[block_index(local_corner)])
                            } else {
                                let index = usize::from(local_corner[0] >= BLOCK)
                                    | (usize::from(local_corner[1] >= BLOCK) << 1)
                                    | (usize::from(local_corner[2] >= BLOCK) << 2);
                                if index == 0 {
                                    Some(voxels[block_index(local_corner)])
                                } else {
                                    let neighbors = boundary_blocks.get_or_insert_with(|| {
                                        CORNERS.map(|offset| self.blocks.get(&add(block, offset)))
                                    });
                                    neighbors[index].map(|neighbor| {
                                        neighbor[block_index(local_corner.map(|axis| axis % BLOCK))]
                                    })
                                }
                            };
                            if let Some(sample) = sample.filter(|voxel| voxel.weight > 0.0) {
                                samples[j] = sample;
                                observed |= 1 << j;
                                negative |= u8::from(sample.distance < 0.0) << j;
                            } else if stride == 1 {
                                break;
                            }
                        }
                        if (stride == 1 && observed != u8::MAX) || observed.count_ones() < 4 {
                            continue;
                        }
                        if negative != 0 && negative != observed {
                            let base = add(origin, local);
                            let grid = corners.map(|corner| add(base, corner));
                            for tetrahedron in TETRAHEDRA {
                                // Keep coarse tetrahedra with measured corners
                                // even if part of the cube is outside the TSDF band.
                                if observed == u8::MAX
                                    || tetrahedron.iter().all(|&i| observed & (1 << i) != 0)
                                {
                                    mesh.tetrahedron(tetrahedron, &grid, &samples);
                                }
                            }
                        }
                    }
                }
            }
        }
        if cancelled() {
            return None;
        }
        Some(mesh.model)
    }
}

fn add(a: Grid, b: Grid) -> Grid {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn block_index(grid: Grid) -> usize {
    ((grid[2] * BLOCK + grid[1]) * BLOCK + grid[0]) as usize
}

fn world_position(grid: Grid, voxel: f32) -> Vec3 {
    Vec3::from(grid.map(|v| (v as f32 + 0.5) * voxel))
}

fn rgba(color: [u8; 3]) -> [u8; 4] {
    [color[0], color[1], color[2], 255]
}

struct MeshBuilder {
    model: Model,
    edges: HashMap<(Grid, Grid), u32>,
    voxel: f32,
}

impl MeshBuilder {
    fn crossing(&mut self, a: usize, b: usize, corners: &[Grid; 8], samples: &[Voxel; 8]) -> u32 {
        // Neighboring chunks must interpolate a shared edge in the same direction.
        let (a, b) = if corners[a] <= corners[b] {
            (a, b)
        } else {
            (b, a)
        };
        let first = samples[a];
        let second = samples[b];
        let t = (first.distance / (first.distance - second.distance)).clamp(0.0, 1.0);
        let key = if t <= 1.0e-6 {
            (corners[a], corners[a])
        } else if t >= 1.0 - 1.0e-6 {
            (corners[b], corners[b])
        } else {
            (corners[a], corners[b])
        };
        *self.edges.entry(key).or_insert_with(|| {
            let position = world_position(corners[a], self.voxel)
                .lerp(&world_position(corners[b], self.voxel), t);
            let color = match (first.color_weight > 0, second.color_weight > 0) {
                (true, true) => std::array::from_fn(|i| {
                    let from = f32::from(first.color[i]);
                    ((from + (f32::from(second.color[i]) - from) * t) / COLOR_SCALE).round() as u8
                }),
                (true, false) => first.rgb(),
                (false, true) => second.rgb(),
                (false, false) => NO_COLOR,
            };
            let index = self.model.vertices.len() as u32;
            self.model.vertices.push(Vertex {
                position: position.into(),
                color: rgba(color),
            });
            index
        })
    }

    fn triangle(&mut self, triangle: [u32; 3], outward: Vec3) {
        let [a, b, c] = triangle.map(|i| Vec3::from(self.model.vertices[i as usize].position));
        let normal = (b - a).cross(&(c - a));
        if normal.norm_squared() <= (self.voxel * self.voxel * 1.0e-5).powi(2) {
            return;
        }
        if normal.dot(&outward) >= 0.0 {
            self.model.indices.extend(triangle);
        } else {
            self.model
                .indices
                .extend([triangle[0], triangle[2], triangle[1]]);
        }
    }

    fn tetrahedron(&mut self, tetra: [usize; 4], corners: &[Grid; 8], samples: &[Voxel; 8]) {
        let mut inside = [0; 4];
        let mut outside = [0; 4];
        let mut ni = 0;
        let mut no = 0;
        for i in tetra {
            if samples[i].distance < 0.0 {
                inside[ni] = i;
                ni += 1;
            } else {
                outside[no] = i;
                no += 1;
            }
        }
        if ni == 0 || no == 0 {
            return;
        }
        let position = |i: usize| Vec3::from(corners[i].map(|v| v as f32));
        let centroid = |indices: &[usize]| {
            indices.iter().map(|&i| position(i)).sum::<Vec3>() / indices.len() as f32
        };
        let outward = centroid(&outside[..no]) - centroid(&inside[..ni]);
        if ni == 2 {
            let a = self.crossing(inside[0], outside[0], corners, samples);
            let b = self.crossing(inside[0], outside[1], corners, samples);
            let c = self.crossing(inside[1], outside[1], corners, samples);
            let d = self.crossing(inside[1], outside[0], corners, samples);
            self.triangle([a, b, c], outward);
            self.triangle([a, c, d], outward);
        } else {
            let (tip, face) = if ni == 1 {
                (inside[0], outside)
            } else {
                (outside[0], inside)
            };
            let triangle = std::array::from_fn(|i| self.crossing(tip, face[i], corners, samples));
            self.triangle(triangle, outward);
        }
    }
}

pub fn preview(frame: &Frame, near_mm: u16, far_mm: u16) -> Model {
    preview_edges(frame, near_mm, far_mm, None)
}

/// The two triangles of a grid cell can share an edge at most twice.
/// Toggle a bit for each incident triangle, leaving only boundary edges.
pub fn preview_edges(
    frame: &Frame,
    near_mm: u16,
    far_mm: u16,
    edges: Option<&mut Vec<u32>>,
) -> Model {
    preview_grid(frame, near_mm, far_mm, edges, 1)
}

pub fn live_surface(frame: &Frame, near_mm: u16, far_mm: u16) -> Model {
    preview_grid(frame, near_mm, far_mm, None, 2)
}

fn preview_grid(
    frame: &Frame,
    near_mm: u16,
    far_mm: u16,
    mut edges: Option<&mut Vec<u32>>,
    step: usize,
) -> Model {
    if let Some(out) = edges.as_mut() {
        out.clear();
    }
    let mut model = Model::default();
    let camera = Camera {
        width: frame.width,
        height: frame.height,
        fx: frame.fx,
        fy: frame.fy,
        cx: frame.cx,
        cy: frame.cy,
    };
    if camera.width == 0
        || camera.height == 0
        || camera.width.checked_mul(camera.height) != Some(frame.depth.len())
        || ![camera.fx, camera.fy, camera.cx, camera.cy]
            .iter()
            .all(|v| v.is_finite())
        || camera.fx <= 0.0
        || camera.fy <= 0.0
        || near_mm >= far_mm
    {
        return model;
    }

    let width = camera.width.div_ceil(step);
    let height = camera.height.div_ceil(step);
    let mut lookup = vec![u32::MAX; width * height];
    let mut boundary = edges.as_ref().map(|_| vec![0u8; lookup.len()]);
    let rgb = (frame.rgb.len() == frame.depth.len()).then_some(frame.rgb.as_slice());
    model.vertices.reserve(lookup.len());
    model.indices.reserve(lookup.len() * 6);
    for y in 0..height {
        for x in 0..width {
            let i = (y * camera.width + x) * step;
            let depth = frame.depth[i];
            if depth == 0 || !(near_mm..=far_mm).contains(&depth) {
                continue;
            }
            let point = camera.point(x * step, y * step, f32::from(depth) * 0.001);
            lookup[y * width + x] = model.vertices.len() as u32;
            let color = rgb
                .map(|rgb| rgb[i])
                .filter(|color| *color != [0; 3])
                .unwrap_or(NO_COLOR);
            model.vertices.push(Vertex {
                position: point.into(),
                color: rgba(color),
            });
        }
    }

    for y in 0..height - 1 {
        for x in 0..width - 1 {
            let i = y * width + x;
            let [a, b, c, d] = [
                lookup[i],
                lookup[i + 1],
                lookup[i + width],
                lookup[i + width + 1],
            ];
            for (half, triangle) in [[a, c, b], [b, c, d]].into_iter().enumerate() {
                if triangle.contains(&u32::MAX) {
                    continue;
                }
                let [a, b, c] = triangle.map(|j| model.vertices[j as usize].position[2]);
                let min = a.min(b).min(c);
                let max = a.max(b).max(c);
                if max - min <= 0.025 - 0.018 * max {
                    model.indices.extend(triangle);
                    if let Some(flags) = &mut boundary {
                        if half == 0 {
                            flags[i] ^= 1 | 2 | 4;
                        } else {
                            flags[i] ^= 4;
                            flags[i + 1] ^= 2;
                            flags[i + width] ^= 1;
                        }
                    }
                }
            }
        }
    }
    if let (Some(flags), Some(out)) = (boundary, edges) {
        for (i, bits) in flags.into_iter().enumerate() {
            if bits & 1 != 0 {
                out.extend([lookup[i], lookup[i + 1]]);
            }
            if bits & 2 != 0 {
                out.extend([lookup[i], lookup[i + width]]);
            }
            if bits & 4 != 0 {
                out.extend([lookup[i + 1], lookup[i + width]]);
            }
        }
    }
    model
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_support_requires_measured_depth_even_inside_a_known_block() {
        let mut volume = Fusion::new(6.);
        let grid = [-2, 3, -125];
        let position = world_position(grid, volume.voxel);
        let key = grid.map(|v| v.div_euclid(BLOCK));
        let block = volume
            .blocks
            .entry(key)
            .or_insert_with(|| Arc::new([Voxel::default(); VOXELS_PER_BLOCK]));
        Arc::make_mut(block)[block_index(grid.map(|v| v.rem_euclid(BLOCK)))].update(0.1, 1., None);
        assert!(volume.near_body_surface(position));
        assert!(!volume.near_body_surface(position + Vec3::z() * 0.045));
        assert!(!volume.near_body_surface(world_position([-8, 3, -125], volume.voxel)));
    }

    fn scene(pose: Pose, corners: bool) -> Frame {
        let width = 128;
        let height = 96;
        let camera = Camera {
            width,
            height,
            fx: 107.0,
            fy: 107.0,
            cx: 63.5,
            cy: 47.5,
        };
        let mut depth = Vec::with_capacity(width * height);
        let mut rgb = Vec::with_capacity(width * height);
        let origin = pose.translation.vector;
        for y in 0..height {
            for x in 0..width {
                let ray = pose.rotation * camera.point(x, y, 1.0);
                let mut distance = (-2.1 - origin.z) / ray.z;
                if corners {
                    if ray.x < 0.0 {
                        distance = distance.min((-0.67 - origin.x) / ray.x);
                    }
                    if ray.y < 0.0 {
                        distance = distance.min((-0.51 - origin.y) / ray.y);
                    }
                }
                depth.push((distance * 1000.0).round() as u16);
                rgb.push([24, 92, 143]);
            }
        }
        Frame {
            color_uv: Vec::new(),
            width,
            height,
            depth,
            rgb,
            fx: camera.fx,
            fy: camera.fy,
            cx: camera.cx,
            cy: camera.cy,
        }
    }

    #[test]
    fn body_requires_world_overlap_and_can_resume_after_a_wall() {
        let mut volume = Fusion::new(6.);
        let mut tracker = Fusion::scene_tracker();
        tracker.accepted = 1;
        let mut torso = scene(Pose::identity(), false);
        torso.depth.fill(1150);
        volume
            .integrate_subject(&tracker, &torso, 600, 3400, true)
            .unwrap();
        let blocks = volume.blocks.len();
        let mut wall = torso.clone();
        wall.depth.fill(2950);
        assert!(volume
            .integrate_subject(&tracker, &wall, 600, 3400, true)
            .is_err());
        assert_eq!(volume.blocks.len(), blocks);
        assert_eq!(volume.accepted, 1);
        tracker.pose = Pose::translation(0.12, 0., -0.35);
        torso.depth.fill(800);
        volume
            .integrate_subject(&tracker, &torso, 600, 3400, true)
            .unwrap();
        assert_eq!(volume.accepted, 2);
    }

    #[test]
    fn multiple_references_correct_drift_but_do_not_move_a_flat_wall() {
        for corners in [true, false] {
            let mut volume = Fusion::new(12.);
            for x in [-0.09, 0.09] {
                let pose = Pose::translation(x, 0., 0.);
                let maps = Fusion::tracking_maps(&scene(pose, corners), 500, 4000).unwrap();
                volume.keyframes.push_back(Reference { pose, maps });
            }
            let maps = Fusion::tracking_maps(&scene(Pose::identity(), corners), 500, 4000).unwrap();
            let drift = Pose::translation(0.004, -0.004, 0.006);
            let corrected = volume.refine_alignment(&maps, drift);
            if corners {
                let corrected = corrected.expect("two independent corner views");
                assert!(
                    corrected.translation.vector.norm() < drift.translation.vector.norm() * 0.5
                );
                assert!(corrected.rotation.angle() < 0.002);
            } else {
                assert!(corrected.is_none());
            }
        }
    }

    #[test]
    fn live_boundaries_match_saved_mesh_including_holes_and_depth_jumps() {
        let mut frame = scene(Pose::identity(), true);
        for (i, z) in frame.depth.iter_mut().enumerate() {
            if i % 19 == 0 {
                *z = 0;
            } else if i % 43 == 0 {
                *z = 800;
            }
        }
        let mut edges = vec![u32::MAX];
        let model = preview_edges(&frame, 500, 5000, Some(&mut edges));
        let mut pairs: Vec<_> = edges.as_chunks::<2>().0.to_vec();
        pairs.sort_unstable();
        assert!(!pairs.is_empty());
        assert_eq!(pairs.as_flattened(), crate::render::open_edges(&model));
        assert_eq!(model.indices, preview(&frame, 500, 5000).indices);
    }

    #[test]
    fn moving_foreground_requires_consecutive_stable_views() {
        let mut f = scene(Pose::identity(), true);
        let mut volume = Fusion::new(12.);
        let record = |v: &mut Fusion, frame: &Frame| {
            v.replay(frame, [0.; 3], [0., 0., -1.], [0., 1., 0.])
                .unwrap()
        };
        record(&mut volume, &f);
        for row in f.depth.chunks_exact_mut(f.width).skip(40).take(15) {
            row[55..75].fill(850);
        }
        record(&mut volume, &f);
        assert!(volume.skipped_foreground > 100);
        for depth in [850, 850, 990, 890, 890, 890, 890] {
            for row in f.depth.chunks_exact_mut(f.width).skip(40).take(15) {
                row[55..75].fill(depth);
            }
            record(&mut volume, &f);
            assert!(volume.skipped_foreground > 100);
        }
        record(&mut volume, &f);
        assert_eq!(volume.skipped_foreground, 0);
    }

    #[test]
    fn seeded_tracking_recovers_a_large_step_and_rejects_unrelated_depth() {
        let mut fusion = Fusion::new(32.0);
        let identity_seed = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0];
        let start = scene(Pose::identity(), true);
        assert!(fusion
            .integrate_seeded(&start, 500, 4000, identity_seed)
            .is_err());
        fusion.integrate(&start, 500, 4000).unwrap();
        let expected = Pose::from_parts(
            Translation3::new(-0.05, 0.02, 0.64),
            UnitQuaternion::from_euler_angles(0.02, 0.06, -0.015),
        );
        let moved = scene(expected, true);
        assert!(fusion.integrate(&moved, 500, 4000).is_err());
        let q = expected.rotation.quaternion();
        let seed = [-0.03, 0.025, 0.61, q.i, q.j, q.k, q.w];
        fusion.integrate_seeded(&moved, 500, 4000, seed).unwrap();
        assert!((Vec3::from(fusion.position()) - expected.translation.vector).norm() < 0.015);
        assert!(fusion.pose.rotation.angle_to(&expected.rotation) < 0.01);
        assert_eq!(fusion.accepted, 2);
        let pose = fusion.pose;
        let plane = scene(expected, false);
        assert!(fusion
            .integrate_seeded(&plane, 500, 4000, identity_seed)
            .is_err());
        assert!(fusion
            .integrate_seeded(&moved, 500, 4000, [f32::NAN; 7])
            .is_err());
        assert_eq!(fusion.pose, pose);
        assert_eq!(fusion.accepted, 2);
    }

    #[test]
    fn continuous_room_scan_tracks_out_and_back_with_a_verified_revisit() {
        let mut fusion = Fusion::new(32.0);
        const OUTWARD_STEPS: usize = 48;
        const RETURN_STEPS: usize = 72;
        let mut accepted = 0;
        let mut max_position_error = 0.0_f32;
        let mut max_angle_error = 0.0_f32;
        for step in 0..=OUTWARD_STEPS + RETURN_STEPS {
            let fraction = if step <= OUTWARD_STEPS {
                step as f32 / OUTWARD_STEPS as f32
            } else {
                1.0 - (step - OUTWARD_STEPS) as f32 / RETURN_STEPS as f32
            };
            let sway = (fraction * std::f32::consts::PI).sin();
            let expected = Pose::from_parts(
                Translation3::new(-0.10 * fraction, 0.035 * sway, 0.76 * fraction),
                UnitQuaternion::from_euler_angles(0.06 * sway, -0.09 * sway, 0.025 * sway),
            );
            let frame = scene(expected, true);
            if fusion.integrate(&frame, 500, 4000).is_err() {
                continue;
            }
            accepted += 1;
            max_position_error = max_position_error
                .max((fusion.pose.translation.vector - expected.translation.vector).norm());
            max_angle_error =
                max_angle_error.max(fusion.pose.rotation.angle_to(&expected.rotation));
        }
        eprintln!(
            "out and back: {accepted}/{} frames, maximum position error {:.1} mm, maximum orientation error {:.2} degrees, return error {:.1} mm, {} revisits",
            OUTWARD_STEPS + RETURN_STEPS + 1,
            max_position_error * 1000.0,
            max_angle_error.to_degrees(),
            fusion.pose.translation.vector.norm() * 1000.0,
            fusion.revisits,
        );
        assert!(accepted >= 117);
        assert!(max_position_error < 0.040);
        assert!(max_angle_error < 0.025);
        assert!(fusion.pose.translation.vector.norm() < 0.025);
        assert!(fusion.revisits >= 1);
        crate::sim_subjects::save_fixture("Room.ply", &fusion.model());
    }

    #[test]
    fn unique_return_after_a_long_outage_requires_unambiguous_geometry() {
        let mut fusion = Fusion::new(25.);
        let room = scene(Pose::identity(), true);
        fusion.integrate(&room, 500, 4000).unwrap();
        let first = fusion.previous.clone();
        fusion.anchors[0].departed = true;
        fusion.accepted = 60;
        fusion.pose = Pose::translation(1., 0., 0.);
        fusion.keyframes.clear();
        let mut blank = room.clone();
        blank.depth.fill(0);
        fusion.previous = pyramid(DepthMap::from_frame(&blank, 500, 4000).unwrap()).into();
        fusion.anchors.push_back(RevisitAnchor {
            pose: fusion.pose,
            maps: first.clone(),
            departed: false,
            accepted: 59,
        });
        assert!(fusion.match_revisit(&first, None).is_none());
        fusion.anchors.pop_back();
        fusion.integrate(&room, 500, 4000).unwrap();
        assert_eq!(fusion.revisits, 1);
        assert!(fusion.pose.translation.vector.norm() < 0.005);
    }

    #[test]
    fn older_room_view_recovers_tracking_and_counts_one_return() {
        let mut fusion = Fusion::new(25.0);
        let room = scene(Pose::identity(), true);
        fusion.integrate(&room, 500, 4000).unwrap();
        let maps = fusion.previous.clone();
        fusion.record_revisit_state(&maps, Pose::translation(0.8, 0.0, 0.0), false);
        assert!(fusion.anchors[0].departed);

        let mut occluded = room;
        occluded.depth.fill(0);
        fusion.previous = pyramid(DepthMap::from_frame(&occluded, 500, 4000).unwrap()).into();
        fusion.keyframes.clear();
        fusion.accepted = 3 * REVISIT_INTERVAL;
        let expected = Pose::translation(0.02, 0.015, -0.018);
        let returned = scene(expected, true);
        fusion.pose = Pose::translation(0.074, 0.015, -0.018);
        fusion.integrate(&returned, 500, 4000).unwrap();
        assert_eq!(fusion.revisits, 1);
        assert!((Vec3::from(fusion.position()) - expected.translation.vector).norm() < 0.02);
        assert!(!fusion.anchors[0].departed);
        fusion.integrate(&returned, 500, 4000).unwrap();
        assert_eq!(fusion.revisits, 1);
    }

    #[test]
    fn flat_view_cannot_relocalize_against_an_old_anchor() {
        let mut fusion = Fusion::new(25.0);
        let plane = scene(Pose::identity(), false);
        fusion.integrate(&plane, 500, 4000).unwrap();
        let maps = fusion.previous.clone();
        fusion.record_revisit_state(&maps, Pose::translation(0.8, 0.0, 0.0), false);
        fusion.accepted = 3 * REVISIT_INTERVAL;
        assert!(fusion.anchors[0].departed);
        assert!(fusion.integrate(&plane, 500, 4000).is_err());
        assert_eq!(fusion.revisits, 0);
    }

    #[test]
    fn repeated_pose_composition_preserves_camera_basis() {
        let first = Pose::new(Vec3::zeros(), Vec3::new(0.0012, -0.0021, 0.0018));
        let second = Pose::new(Vec3::zeros(), Vec3::new(-0.0018, 0.0019, 0.0007));
        let mut fusion = Fusion::new(25.0);
        for _ in 0..50_000 {
            fusion.pose = compose_pose(compose_pose(fusion.pose, first), second);
        }
        let forward = Vec3::from(fusion.orientation());
        let up = Vec3::from(fusion.up());
        assert!((forward.norm() - 1.0).abs() < 1.0e-6);
        assert!((up.norm() - 1.0).abs() < 1.0e-6);
        assert!(forward.dot(&up).abs() < 1.0e-6);
    }

    #[test]
    fn tracks_six_degree_motion_in_a_room() {
        let previous =
            pyramid(DepthMap::from_frame(&scene(Pose::identity(), true), 500, 4000).unwrap());
        let expected = Pose::from_parts(
            Translation3::new(0.048, -0.021, 0.024),
            UnitQuaternion::from_euler_angles(0.025, -0.034, 0.016),
        );
        let current = pyramid(DepthMap::from_frame(&scene(expected, true), 500, 4000).unwrap());
        let pose = track(&current, &previous, Pose::identity()).unwrap();
        assert!(
            (expected.translation.vector - pose.translation.vector).norm() < 0.012,
            "{pose:?}"
        );
        assert!(
            expected.rotation.angle_to(&pose.rotation) < 0.009,
            "{pose:?}"
        );
    }

    #[test]
    fn recovers_against_last_keyframe_when_consecutive_overlap_is_lost() {
        let mut fusion = Fusion::new(25.0);
        let first = scene(Pose::identity(), true);
        fusion.integrate(&first, 500, 4000).unwrap();

        let mut occluded = scene(Pose::identity(), true);
        occluded.depth.fill(0);
        assert!(fusion.integrate(&occluded, 500, 4000).is_err());
        assert_eq!(fusion.position(), [0.0; 3]);
        assert_eq!(fusion.accepted, 1);

        // Simulate a preceding reference that cannot see the geometry
        // visible in the keyframe.
        fusion.previous = pyramid(DepthMap::from_frame(&occluded, 500, 4000).unwrap()).into();
        let expected = Pose::from_parts(
            Translation3::new(0.036, -0.027, 0.013),
            UnitQuaternion::from_euler_angles(0.025, -0.036, 0.013),
        );
        let current = scene(expected, true);
        fusion.integrate(&current, 500, 4000).unwrap();
        assert!((Vec3::from(fusion.position()) - expected.translation.vector).norm() < 0.012);
        assert!((Vec3::from(fusion.orientation()) - expected.rotation * -Vec3::z()).norm() < 0.009);
    }

    #[test]
    fn keyframe_corrects_accumulated_local_pose_error() {
        let mut fusion = Fusion::new(25.0);
        let first = scene(Pose::identity(), true);
        fusion.integrate(&first, 500, 4000).unwrap();
        let second_pose = Pose::translation(0.025, 0.012, -0.017);
        let second = scene(second_pose, true);
        fusion.integrate(&second, 500, 4000).unwrap();
        fusion.pose.translation.vector.x += 0.035;
        fusion.accepted = KEYFRAME_INTERVAL;
        fusion.integrate(&second, 500, 4000).unwrap();
        assert!((Vec3::from(fusion.position()) - second_pose.translation.vector).norm() < 0.012);
    }

    #[test]
    fn rejects_underconstrained_motion_without_modifying_volume() {
        let mut fusion = Fusion::new(28.0);
        let plane = scene(Pose::identity(), false);
        fusion.integrate(&plane, 500, 4000).unwrap();
        let before = fusion.model();
        assert!(fusion.integrate(&plane, 500, 4000).is_err());
        assert_eq!(before.indices, fusion.model().indices);
        assert_eq!(fusion.pose, Pose::identity());
    }

    #[test]
    fn builds_welded_triangles_with_metric_positions_and_rgb() {
        let mut fusion = Fusion::new(25.0);
        fusion
            .integrate(&scene(Pose::identity(), true), 500, 4000)
            .unwrap();
        let next = Pose::translation(0.023, -0.012, 0.015);
        fusion.integrate(&scene(next, true), 500, 4000).unwrap();
        let model = fusion.model();
        assert!(
            model.indices.len() > 900,
            "only {} indices",
            model.indices.len()
        );
        assert!(model.vertices.len() < model.indices.len() / 2);
        assert!(model.vertices.iter().any(|vertex| {
            (vertex.position[2] + 2.1).abs() < 0.015 && vertex.color == [24, 92, 143, 255]
        }));
        assert!(model
            .indices
            .iter()
            .all(|&i| (i as usize) < model.vertices.len()));
    }

    #[test]
    fn closer_color_replaces_distant_blur_and_survives_pulling_back() {
        let mut v = Voxel::default();
        assert_eq!(std::mem::size_of::<Voxel>(), 16);
        for _ in 0..30 {
            v.update(0.1, 0.31, Some([120; 3]));
        }
        v.update(0., 0.80, Some([12; 3]));
        v.update(0., 0.79, Some([14; 3]));
        assert_eq!(v.rgb(), [13; 3]);
        let weight = v.weight;
        for _ in 0..30 {
            v.update(0.1, 0.31, Some([120; 3]));
        }
        assert!(v.weight > weight);
        assert_eq!(v.rgb(), [13; 3]);
    }

    #[test]
    fn live_snapshot_shares_storage_and_keeps_accepted_colors() {
        let mut fusion = Fusion::new(25.0);
        let mut frame = scene(Pose::identity(), true);
        fusion.integrate(&frame, 500, 4000).unwrap();
        let snapshot = fusion.snapshot();
        let original_rgb = [24, 92, 143, 255];
        assert!(snapshot.previous.is_empty());
        assert!(snapshot
            .blocks
            .iter()
            .all(|(key, block)| Arc::ptr_eq(block, &fusion.blocks[key])));

        frame.rgb.fill([0; 3]);
        fusion.integrate(&frame, 500, 4000).unwrap();
        assert!(snapshot
            .blocks
            .iter()
            .any(|(key, block)| !Arc::ptr_eq(block, &fusion.blocks[key])));
        assert!(fusion
            .live_model()
            .vertices
            .iter()
            .filter(|v| v.color != rgba(NO_COLOR))
            .all(|v| v.color == original_rgb));
        frame.rgb.fill([204, 60, 111]);
        fusion.integrate(&frame, 500, 4000).unwrap();
        let refreshed = fusion.live_model();
        assert!(refreshed
            .vertices
            .iter()
            .any(|v| v.color == [114, 76, 127, 255]));

        let snapshot_mesh = std::thread::spawn(move || snapshot.live_model())
            .join()
            .unwrap();
        assert!(snapshot_mesh.indices.len() > 900);
        assert!(snapshot_mesh.indices.len() < fusion.model().indices.len() / 2);
        assert!(snapshot_mesh
            .vertices
            .iter()
            .any(|v| v.color == original_rgb));
        assert!(snapshot_mesh
            .vertices
            .iter()
            .filter(|v| v.color != rgba(NO_COLOR))
            .all(|v| v.color == original_rgb));
    }

    #[test]
    fn display_mesh_preserves_triangle_positions_and_colors() {
        let mut fusion = Fusion::new(12.);
        fusion
            .integrate(&scene(Pose::identity(), true), 500, 4000)
            .unwrap();
        for full in [true, false] {
            let reference = fusion.preview_model(full, || false).unwrap();
            let fast = fusion.display_model(full, false, || false).unwrap();
            assert!(!fast.indices.is_empty());
            assert_eq!(reference.indices.len(), fast.indices.len());
            for (&a, &b) in reference.indices.iter().zip(&fast.indices) {
                assert_eq!(
                    bytemuck::bytes_of(&reference.vertices[a as usize]),
                    bytemuck::bytes_of(&fast.vertices[b as usize])
                );
            }
            assert!(fusion.display_model(full, false, || true).is_none());
            assert_eq!(
                fusion.display_model(full, true, || false).unwrap().indices,
                reference.indices
            );
        }
    }

    #[test]
    fn preview_cancellation_discards_partial_mesh_and_preserves_snapshot() {
        let mut fusion = Fusion::new(25.0);
        fusion
            .integrate(&scene(Pose::identity(), true), 500, 4000)
            .unwrap();
        let snapshot = fusion.snapshot();
        assert!(snapshot.blocks.len() > 3);
        for full_detail in [false, true] {
            assert!(snapshot.preview_model(full_detail, || true).is_none());
            let mut checks = 0;
            assert!(snapshot
                .preview_model(full_detail, || {
                    checks += 1;
                    checks == 3
                })
                .is_none());
            assert_eq!(checks, 3);
            let full = snapshot.preview_model(full_detail, || false).unwrap();
            let original = if full_detail {
                fusion.model()
            } else {
                fusion.live_model()
            };
            assert!(!full.indices.is_empty());
            assert_eq!(full.indices, original.indices);
            assert_eq!(
                bytemuck::cast_slice::<_, u8>(&full.vertices),
                bytemuck::cast_slice::<_, u8>(&original.vertices)
            );
        }
    }

    #[test]
    fn both_mesh_resolutions_cross_block_boundaries() {
        let mut fusion = Fusion::new(25.0);
        let mut volume = [Voxel::default(); VOXELS_PER_BLOCK];
        for z in 0..BLOCK {
            for y in 0..BLOCK {
                for x in 0..BLOCK {
                    let voxel = &mut volume[block_index([x, y, z])];
                    voxel.update((z as f32 - 4.25) / 5.0, 1.0, Some([24, 92, 143]));
                }
            }
        }
        fusion.blocks.insert([-1, 0, 0], Arc::new(volume));
        fusion.blocks.insert([0, 0, 0], Arc::new(volume));
        for mesh in [fusion.model(), fusion.live_model()] {
            assert!(mesh.indices.as_chunks::<3>().0.iter().any(|face| {
                let positions = face.iter().map(|&i| mesh.vertices[i as usize].position);
                positions.clone().any(|point| point[0] < 0.0)
                    && positions.clone().any(|point| point[0] > 0.0)
                    && positions
                        .clone()
                        .all(|point| (point[2] - 0.11875).abs() < 1.0e-6)
            }));
        }
    }

    #[test]
    fn preview_does_not_bridge_a_depth_discontinuity() {
        let frame = Frame {
            color_uv: Vec::new(),
            width: 4,
            height: 2,
            depth: vec![1000, 1000, 2000, 2000, 1000, 1000, 2000, 2000],
            rgb: Vec::new(),
            fx: 8.0,
            fy: 8.0,
            cx: 1.5,
            cy: 0.5,
        };
        let model = preview(&frame, 500, 3000);
        assert_eq!(model.indices.len(), 12);
        assert!(model.indices.as_chunks::<3>().0.iter().all(|face| {
            let z = model.vertices[face[0] as usize].position[2];
            face.iter()
                .all(|&i| model.vertices[i as usize].position[2] == z)
        }));
    }
}
