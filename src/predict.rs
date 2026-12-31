//! Fill small gaps in the temporary live surface using tracked observations.
use crate::{photos::Photo, Frame};
use glam::{Mat4, Vec3};
use std::collections::VecDeque;
use std::sync::Arc;

const STEP: usize = 2;
const MAX_CANDIDATES: usize = 4_096;
const MAX_FILLS: usize = 2_048;
const MAX_PIXELS: usize = 640 * 480;

#[derive(Default)]
pub(crate) struct History {
    recent: VecDeque<Observation>,
}

struct Observation {
    frame: Arc<Frame>,
    sequence: usize,
    view: Mat4,
    position: Vec3,
    forward: Vec3,
}

impl Observation {
    fn tracked(photo: &Photo) -> Option<Self> {
        let frame = &photo.observation;
        let count = frame.width.checked_mul(frame.height)?;
        if photo.frame == 0
            || frame.width < 9
            || frame.height < 9
            || count > MAX_PIXELS
            || frame.depth.len() != count
            || frame.rgb.len() != count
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
        Some(Self {
            frame: frame.clone(),
            sequence: photo.frame,
            view: Mat4::look_to_rh(position, forward, up),
            position,
            forward,
        })
    }

    fn close_to(&self, previous: &Self) -> bool {
        self.sequence > previous.sequence
            && self.sequence - previous.sequence <= 18
            && self.position.distance_squared(previous.position) <= 0.20_f32.powi(2)
            && self.forward.dot(previous.forward) >= 0.965
            && self.frame.width == previous.frame.width
            && self.frame.height == previous.frame.height
    }
}

impl History {
    pub(crate) fn clear(&mut self) {
        self.recent.clear();
    }

    pub(crate) fn push(&mut self, photo: &Photo) -> Option<(Frame, usize)> {
        let Some(current) = Observation::tracked(photo) else {
            self.clear();
            return None;
        };
        if self.recent.back().is_some_and(|last| {
            current.sequence == last.sequence && Arc::ptr_eq(&current.frame, &last.frame)
        }) {
            return None;
        }
        if self
            .recent
            .front()
            .is_some_and(|old| !current.close_to(old))
            || self
                .recent
                .back()
                .is_some_and(|last| !current.close_to(last))
        {
            self.clear();
        }
        let predicted = match (self.recent.front(), self.recent.get(1)) {
            (Some(first), Some(second)) => fill(&current, [first, second]),
            _ => None,
        };
        if self.recent.len() == 2 {
            self.recent.pop_front();
        }
        self.recent.push_back(current);
        predicted
    }
}

struct Reprojection<'a> {
    previous: &'a Frame,
    to_previous: Mat4,
    to_current: Mat4,
}

impl<'a> Reprojection<'a> {
    fn new(current: &Observation, previous: &'a Observation) -> Self {
        let to_previous = previous.view * current.view.inverse();
        Self {
            previous: &previous.frame,
            to_previous,
            to_current: to_previous.inverse(),
        }
    }

    fn confirm(
        &self,
        current: &Frame,
        target: [f32; 2],
        anchor: Vec3,
        tolerance: f32,
    ) -> Option<(f32, [u8; 3])> {
        let [u, v] = pixel(self.previous, self.to_previous.transform_point3(anchor))?;
        let previous = self.previous;
        if u < 0. || v < 0. || u >= (previous.width - 1) as f32 || v >= (previous.height - 1) as f32
        {
            return None;
        }
        let mut best = None;
        let mut best_offset = 2.0;
        for y in v as usize..=v as usize + 1 {
            for x in u as usize..=u as usize + 1 {
                let index = y * previous.width + x;
                let depth = f32::from(previous.depth[index]);
                if depth == 0. {
                    continue;
                }
                let world =
                    self.to_current
                        .transform_point3(point(previous, [x as f32, y as f32], depth));
                let Some([qx, qy]) = pixel(current, world) else {
                    continue;
                };
                let offset = (qx - target[0]).powi(2) + (qy - target[1]).powi(2);
                if offset > 1.25 {
                    continue;
                }
                let depth = -world.z;
                let difference = depth + anchor.z;
                if difference < -tolerance {
                    return None;
                }
                if difference.abs() <= tolerance && offset < best_offset {
                    best_offset = offset;
                    best = Some((depth, previous.rgb[index]));
                }
            }
        }
        best
    }
}

fn point(camera: &Frame, [x, y]: [f32; 2], z: f32) -> Vec3 {
    Vec3::new(
        (x - camera.cx) * z / camera.fx,
        (camera.cy - y) * z / camera.fy,
        -z,
    )
}

fn pixel(camera: &Frame, point: Vec3) -> Option<[f32; 2]> {
    let z = -point.z;
    if !point.is_finite() || z <= 0. {
        return None;
    }
    Some([
        camera.cx + camera.fx * point.x / z,
        camera.cy - camera.fy * point.y / z,
    ])
}

fn neighbors(current: &Frame, index: usize) -> Option<(f32, f32)> {
    let row = current.width * STEP;
    let depth = &current.depth;
    let nearby = |near: usize, far: usize| {
        if depth[near] == 0 {
            depth[far]
        } else {
            depth[near]
        }
    };
    let cross = [
        nearby(index - STEP, index - STEP * 2),
        nearby(index + STEP, index + STEP * 2),
        nearby(index - row, index - row * 2),
        nearby(index + row, index + row * 2),
    ];
    if cross.iter().filter(|&&depth| depth != 0).count() < 3 {
        return None;
    }
    let mut valid = cross.into_iter().filter(|&depth| depth != 0).map(f32::from);
    let first = valid.next()?;
    let (mut min, mut max) = valid.fold((first, first), |(min, max), z| (min.min(z), max.max(z)));
    for corner in [
        index - row - STEP,
        index - row + STEP,
        index + row - STEP,
        index + row + STEP,
    ] {
        let z = f32::from(depth[corner]);
        if z > 0. {
            min = min.min(z);
            max = max.max(z);
        }
    }
    let center = (min + max) * 0.5;
    let tolerance = (8. + center / 130.).min(48.);
    (min >= 350. && max <= 10_000. && max - min <= tolerance * 2.).then_some((center, tolerance))
}

fn fill(current: &Observation, previous: [&Observation; 2]) -> Option<(Frame, usize)> {
    let camera = &current.frame;
    let [a, b] = previous.map(|observation| Reprojection::new(current, observation));
    let border = STEP * 2;
    let mut fills = Vec::new();
    let mut candidates = 0;
    for y in (border..camera.height - border).step_by(STEP) {
        for x in (border..camera.width - border).step_by(STEP) {
            let index = y * camera.width + x;
            if camera.depth[index] != 0 {
                continue;
            }
            let Some((depth, tolerance)) = neighbors(camera, index) else {
                continue;
            };
            candidates += 1;
            if candidates > MAX_CANDIDATES {
                return None;
            }
            let target = [x as f32, y as f32];
            let anchor = point(camera, target, depth);
            let Some((depth_a, color_a)) = a.confirm(camera, target, anchor, tolerance) else {
                continue;
            };
            let Some((depth_b, color_b)) = b.confirm(camera, target, anchor, tolerance) else {
                continue;
            };
            if (depth_a - depth_b).abs() > tolerance * 0.65 {
                continue;
            }
            if fills.len() == MAX_FILLS {
                return None;
            }
            let rgb = if color_b == [0; 3] { color_a } else { color_b };
            fills.push((index, ((depth_a + depth_b) * 0.5).round() as u16, rgb));
        }
    }
    if fills.is_empty() {
        return None;
    }
    let mut frame = Frame::clone(camera);
    for &(index, depth, rgb) in &fills {
        frame.depth[index] = depth;
        frame.rgb[index] = rgb;
        if let Some(uv) = frame.color_uv.get_mut(index) {
            *uv = [0; 2];
        }
    }
    Some((frame, fills.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn photo(sequence: usize, shift: f32, gap: bool, obstacle: bool) -> Photo {
        let (width, height) = (32, 24);
        let mut depth = vec![1500; width * height];
        if gap {
            depth[10 * width + 14] = 0;
        }
        if obstacle {
            depth[9 * width + 12..9 * width + 17].fill(750);
            depth[10 * width + 12..10 * width + 17].fill(750);
            depth[11 * width + 12..11 * width + 17].fill(750);
        }
        Photo {
            pixels: Arc::default(),
            observation: Arc::new(Frame {
                width,
                height,
                depth,
                rgb: vec![[52, 100, 145]; width * height],
                color_uv: Vec::new(),
                fx: 120.,
                fy: 120.,
                cx: 16.,
                cy: 12.,
            }),
            up: [0., 1., 0.],
            position: [shift, 0., 0.],
            forward: [0., 0., -1.],
            frame: sequence,
        }
    }

    #[test]
    fn fills_an_enclosed_gap_from_two_real_reprojected_measurements() {
        let mut history = History::default();
        assert!(history.push(&photo(1, -0.01, false, false)).is_none());
        assert!(history.push(&photo(2, 0.01, false, false)).is_none());
        let current = photo(3, 0., true, false);
        let (predicted, count) = history.push(&current).unwrap();
        assert_eq!(count, 1);
        assert_eq!(predicted.depth[10 * 32 + 14], 1500);
        assert_eq!(current.observation.depth[10 * 32 + 14], 0);
        assert_eq!(history.recent.back().unwrap().frame.depth[10 * 32 + 14], 0);
    }

    #[test]
    fn rejects_occlusion_tracking_loss_and_large_unsupported_gaps() {
        let mut history = History::default();
        assert!(history.push(&photo(1, 0., false, false)).is_none());
        assert!(history.push(&photo(2, 0., false, true)).is_none());
        assert!(history.push(&photo(3, 0., true, false)).is_none());
        assert!(history.push(&photo(0, 0., false, false)).is_none());
        assert!(history.recent.is_empty());
        history.push(&photo(4, 0., false, false));
        history.push(&photo(5, 0., false, false));
        let mut current = photo(6, 0., false, false);
        let frame = Arc::make_mut(&mut current.observation);
        for y in 4..20 {
            frame.depth[y * 32 + 4..y * 32 + 28].fill(0);
        }
        assert!(history.push(&current).is_none());
    }

    #[test]
    fn bounds_live_prediction_on_full_size_frames() {
        let mut first = photo(1, 0., false, false);
        let frame = Arc::make_mut(&mut first.observation);
        frame.width = 640;
        frame.height = 480;
        frame.depth = vec![1500; 640 * 480];
        frame.rgb = vec![[52, 100, 145]; 640 * 480];
        frame.fx = 580.;
        frame.fy = 580.;
        frame.cx = 320.;
        frame.cy = 240.;
        let mut second = first.clone();
        second.frame = 2;
        let mut current = first.clone();
        current.frame = 3;
        let observation = Arc::make_mut(&mut current.observation);
        for y in (4..476).step_by(8) {
            for x in (4..636).step_by(8) {
                observation.depth[y * 640 + x] = 0;
            }
        }
        let mut history = History::default();
        history.push(&first);
        history.push(&second);
        assert!(history.push(&current).is_none());
        let sparse = Arc::make_mut(&mut current.observation);
        sparse.depth.fill(1500);
        for y in (4..476).step_by(24) {
            for x in (4..636).step_by(24) {
                sparse.depth[y * 640 + x] = 0;
            }
        }
        current.frame = 6;
        first.frame = 4;
        second.frame = 5;
        history.clear();
        history.push(&first);
        history.push(&second);
        assert_eq!(history.push(&current).unwrap().1, 540);
    }
}
