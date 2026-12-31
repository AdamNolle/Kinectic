use crate::{fusion::Model, Frame};
use glam::{Mat3, Vec2, Vec3};
use std::collections::{HashMap, HashSet};

pub struct Section {
    pub y: f32,
    pub width_mm: f32,
    pub depth_mm: f32,
    pub perimeter_mm: Option<f32>,
    /// Ordered world-space points. A closed contour repeats its first point.
    pub outline: Vec<[f32; 3]>,
}

const NO_SUBJECT: &str = "Center your torso on the crosshair and move clear of nearby objects.";
const NO_HANDHELD_SUBJECT: &str =
    "Keep the person's torso in view and leave space between them and nearby objects.";

pub fn isolate(frame: &mut Frame, near: u16, far: u16) -> Result<(), String> {
    validate_frame(frame, near, far)?;
    let (width, height) = (frame.width, frame.height);
    let background = Background::new(frame, near, far);

    // When the crosshair falls between a person's arm and torso, the
    // strongest center depth may be the wall. Try nearby chest positions.
    for center in [
        (width / 2, height / 2),
        (width / 2, height / 3),
        (width * 5 / 8, height / 3),
        (width * 3 / 8, height / 3),
    ] {
        if isolate_at(frame, near, far, center, &background).is_ok() {
            return Ok(());
        }
    }
    Err(NO_SUBJECT.into())
}

fn validate_frame(frame: &Frame, near: u16, far: u16) -> Result<(), String> {
    let (width, height) = (frame.width, frame.height);
    if width < 8
        || height < 8
        || width.checked_mul(height) != Some(frame.depth.len())
        || ![frame.fx, frame.fy, frame.cx, frame.cy]
            .iter()
            .all(|x| x.is_finite())
        || frame.fx <= 0.0
        || frame.fy <= 0.0
        || near >= far
    {
        return Err("Invalid depth frame or scan range.".into());
    }
    Ok(())
}

/// Keep a torso-sized connected foreground without assuming which side faces the camera.
pub fn isolate_handheld(frame: &mut Frame, near: u16, far: u16) -> Result<(), String> {
    validate_frame(frame, near, far)?;
    let background = Background::new(frame, near, far);
    let sampling = frame.width.div_ceil(160);
    let columns = frame.width.div_ceil(sampling);
    let rows = frame.height.div_ceil(sampling);
    let usable = |x, y, depth| {
        depth != 0
            && (near..=far).contains(&depth)
            && background.contains(camera_point(frame, x, y, depth))
    };
    let mut grid = vec![0; columns * rows];
    for (y, row) in grid.chunks_mut(columns).enumerate() {
        for (x, cell) in row.iter_mut().enumerate() {
            let (x, y) = (x * sampling, y * sampling);
            let depth = frame.depth[y * frame.width + x];
            if usable(x, y, depth) {
                *cell = depth;
            }
        }
    }
    let mut visited = vec![false; grid.len()];
    let mut component = Vec::new();
    let mut winner = Vec::new();
    let mut bounds = [0; 4];
    let mut best_score = f32::NEG_INFINITY;
    let up = background.floor.map_or(Vec3::Y, |plane| plane.normal);
    let across = up.cross(Vec3::X.cross(up)).normalize();
    // Scan the middle of the image for seeds. Each component can grow to the
    // edges, which preserves an arm, head or feet near the frame boundary.
    for y in rows / 5..rows * 4 / 5 {
        for x in columns / 8..columns * 7 / 8 {
            let seed = y * columns + x;
            if grid[seed] == 0 || visited[seed] {
                continue;
            }
            component.clear();
            component.push(seed);
            visited[seed] = true;
            let mut cursor = 0;
            while let Some(&i) = component.get(cursor) {
                cursor += 1;
                for (nx, ny) in neighbors(i % columns, i / columns, columns, rows) {
                    let adjacent = ny * columns + nx;
                    // Bridge a single missing sample, but never jump across
                    // recorded foreground or background.
                    let next = if grid[adjacent] == 0 {
                        if frame.depth[ny * sampling * frame.width + nx * sampling] != 0 {
                            continue;
                        }
                        let dx = nx as isize - (i % columns) as isize;
                        let dy = ny as isize - (i / columns) as isize;
                        let x = nx.wrapping_add_signed(dx);
                        let y = ny.wrapping_add_signed(dy);
                        if x >= columns || y >= rows {
                            continue;
                        }
                        y * columns + x
                    } else {
                        adjacent
                    };
                    if !visited[next] && grid[next] != 0 && grid[next].abs_diff(grid[i]) <= 65 {
                        visited[next] = true;
                        component.push(next);
                    }
                }
            }
            if component.len() < 12 {
                continue;
            }
            if let Some((score, candidate_bounds)) = handheld_candidate(
                frame,
                &grid,
                &component,
                sampling,
                (columns, rows),
                (across, up),
            ) {
                if score > best_score {
                    best_score = score;
                    bounds = candidate_bounds;
                    winner.clone_from(&component);
                }
            }
        }
    }
    if winner.is_empty() {
        return Err(NO_HANDHELD_SUBJECT.into());
    }

    let [left, right, top, bottom] = bounds;
    // A narrow hand or strand of hair can fall between the coarse seed rays.
    // Give full-resolution growth room to follow those measured surfaces.
    let pad = sampling * 5;
    let [left, right] = [left.saturating_sub(pad), (right + pad).min(frame.width - 1)];
    let [top, bottom] = [
        top.saturating_sub(pad),
        (bottom + pad).min(frame.height - 1),
    ];
    let mut isolated = vec![0; frame.depth.len()];
    let mut fill = Vec::with_capacity(winner.len() * sampling * sampling);
    for i in winner {
        let index = i / columns * sampling * frame.width + i % columns * sampling;
        isolated[index] = frame.depth[index];
        fill.push(index);
    }
    let mut cursor = 0;
    while let Some(&i) = fill.get(cursor) {
        cursor += 1;
        for (x, y) in neighbors(i % frame.width, i / frame.width, frame.width, frame.height) {
            if !(left..=right).contains(&x) || !(top..=bottom).contains(&y) {
                continue;
            }
            let next = y * frame.width + x;
            if isolated[next] != 0 {
                continue;
            }
            let Some(next) = foreground_neighbor(frame, i, x, y) else {
                continue;
            };
            let (x, y) = (next % frame.width, next / frame.width);
            let depth = frame.depth[next];
            if isolated[next] == 0
                && (left..=right).contains(&x)
                && (top..=bottom).contains(&y)
                && usable(x, y, depth)
            {
                isolated[next] = depth;
                fill.push(next);
            }
        }
    }
    retain_floor_contacts(frame, near, far, &background, &mut isolated);
    frame.depth = isolated;
    Ok(())
}

/// Recover a partial observation only with support from the existing body surface.
pub(crate) fn isolate_anchored(
    frame: &mut Frame,
    near: u16,
    far: u16,
    supported: impl Fn(Vec3) -> bool,
) -> Result<(), String> {
    validate_frame(frame, near, far)?;
    let (width, height) = (frame.width, frame.height);
    let background = Background::new(frame, near, far);
    let eligible: Vec<_> = frame
        .depth
        .iter()
        .enumerate()
        .map(|(i, &depth)| {
            depth != 0
                && (near..=far).contains(&depth)
                && background.contains(camera_point(frame, i % width, i / width, depth))
        })
        .collect();
    let step = width.div_ceil(160);
    let mut visited = vec![false; frame.depth.len()];
    let mut isolated = vec![0; frame.depth.len()];
    let mut component = Vec::new();
    let mut anchors = Vec::new();
    for seed in 0..eligible.len() {
        if !eligible[seed] || visited[seed] {
            continue;
        }
        component.clear();
        anchors.clear();
        component.push(seed);
        visited[seed] = true;
        let mut cursor = 0;
        let mut sampled = 0;
        while let Some(&i) = component.get(cursor) {
            cursor += 1;
            let (x, y) = (i % width, i / width);
            let depth = frame.depth[i];
            if x % step == 0 && y % step == 0 {
                sampled += 1;
                if supported(camera_point(frame, x, y, depth)) {
                    anchors.push(i);
                }
            }
            for (x, y) in neighbors(x, y, width, height) {
                let j = y * width + x;
                if eligible[j] && !visited[j] && frame.depth[j].abs_diff(depth) <= 45 {
                    visited[j] = true;
                    component.push(j);
                }
            }
        }
        if anchors.len() < 8 || anchors.len() * 8 < sampled {
            continue;
        }
        let furthest_depth = anchors.iter().map(|&i| frame.depth[i]).max().unwrap_or(far);
        let reach = (0.12 * 1000. * frame.fx.min(frame.fy) / f32::from(furthest_depth))
            .ceil()
            .clamp(1., 80.) as usize;
        for &i in &anchors {
            isolated[i] = frame.depth[i];
        }
        let mut cursor = 0;
        for _ in 0..reach {
            let front = anchors.len();
            while cursor < front {
                let i = anchors[cursor];
                cursor += 1;
                for (x, y) in neighbors(i % width, i / width, width, height) {
                    let j = y * width + x;
                    if eligible[j]
                        && isolated[j] == 0
                        && frame.depth[j].abs_diff(frame.depth[i]) <= 45
                    {
                        isolated[j] = frame.depth[j];
                        anchors.push(j);
                    }
                }
            }
            if anchors.len() == front {
                break;
            }
        }
    }
    if isolated.iter().all(|&depth| depth == 0) {
        return Err(NO_HANDHELD_SUBJECT.into());
    }
    frame.depth = isolated;
    Ok(())
}

fn neighbors(
    x: usize,
    y: usize,
    width: usize,
    height: usize,
) -> impl Iterator<Item = (usize, usize)> {
    [
        (-1, -1),
        (0, -1),
        (1, -1),
        (-1, 0),
        (1, 0),
        (-1, 1),
        (0, 1),
        (1, 1),
    ]
    .into_iter()
    .map(move |(dx, dy)| (x.wrapping_add_signed(dx), y.wrapping_add_signed(dy)))
    .filter(move |&(x, y)| x < width && y < height)
}

fn foreground_neighbor(frame: &Frame, from: usize, x: usize, y: usize) -> Option<usize> {
    let adjacent = y * frame.width + x;
    let depth = frame.depth[from];
    let next = frame.depth[adjacent];
    if next != 0 {
        return (next.abs_diff(depth) <= 45).then_some(adjacent);
    }
    // Kinect can leave several invalid rays at a measured limb transition.
    // Only cross short gaps and stop at the first recorded depth.
    let (from_x, from_y) = (from % frame.width, from / frame.width);
    let dx = x as isize - from_x as isize;
    let dy = y as isize - from_y as isize;
    let limit = (0.022 * frame.fx.min(frame.fy) * 1000. / f32::from(depth))
        .round()
        .clamp(2., 6.) as isize;
    for distance in 2..=limit {
        let x = from_x.wrapping_add_signed(dx * distance);
        let y = from_y.wrapping_add_signed(dy * distance);
        if x >= frame.width || y >= frame.height {
            break;
        }
        let i = y * frame.width + x;
        let next = frame.depth[i];
        if next != 0 {
            return (next.abs_diff(depth) <= 30).then_some(i);
        }
    }
    None
}

fn handheld_candidate(
    frame: &Frame,
    grid: &[u16],
    component: &[usize],
    sampling: usize,
    (columns, rows): (usize, usize),
    (across, up): (Vec3, Vec3),
) -> Option<(f32, [usize; 4])> {
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    let (mut left, mut right, mut top, mut bottom) = (columns, 0, rows, 0);
    let mut row_width = vec![0.; rows];
    let mut area = 0.;
    let mut centered = 0;
    let mut core = 0;
    let mut torso_candidates = 0;
    let mut border_rows = 0;
    for &i in component {
        let (x, y) = (i % columns, i / columns);
        left = left.min(x);
        right = right.max(x);
        top = top.min(y);
        bottom = bottom.max(y);
        let point = camera_point(frame, x * sampling, y * sampling, grid[i]);
        let physical = Vec3::new(point.dot(across), point.dot(up), point.z);
        min = min.min(physical);
        max = max.max(physical);
        let sample_width = -point.z * sampling as f32 / frame.fx;
        row_width[y] += sample_width;
        area += sample_width * (-point.z * sampling as f32 / frame.fy);
        if (rows / 4..rows * 3 / 4).contains(&y) {
            torso_candidates += 1;
            let offset = ((x * sampling) as f32 - frame.cx).abs() / frame.width as f32;
            centered += usize::from(offset <= 0.20);
            core += usize::from(offset <= 0.065);
        }
        border_rows += usize::from(x <= 1 || x + 2 >= columns);
    }
    let spans = max - min;
    let middle_depth = -(min.z + max.z) * 0.5;
    let row_height = middle_depth * sampling as f32 / frame.fy;
    let torso_height = row_width[top..=bottom]
        .iter()
        .filter(|&&width| width >= 0.17)
        .count() as f32
        * row_height;
    let bounds_area = (bottom - top + 1) * (right - left + 1);
    let fills_rectangle = component.len() * 100 >= bounds_area * 92;
    if !(0.38..=2.40).contains(&spans.y)
        || !(0.17..=2.25).contains(&spans.x)
        || (spans.x > 1.55 && component.len() * 3 >= bounds_area)
        || spans.z > 0.85
        || area < 0.095
        || torso_height < 0.22
        || centered < 8
        || centered * 100 < torso_candidates * 32
        || core < 5
        || core * 100 < torso_candidates * 8
        || (border_rows > rows / 3 && (left <= 1 || right + 2 >= columns))
        || (fills_rectangle && spans.z < 0.08)
        || ((fills_rectangle || spans.z > 0.27)
            && thin_surface(
                component.iter().map(|&i| {
                    camera_point(
                        frame,
                        i % columns * sampling,
                        i / columns * sampling,
                        grid[i],
                    )
                }),
                middle_depth,
            ))
    {
        return None;
    }
    let screen_center = (left + right) as f32 * sampling as f32 * 0.5;
    let offset = (screen_center - frame.cx).abs() / frame.width as f32;
    let score = area.min(0.55) + spans.y.min(1.8) * 0.12 - offset * 1.25;
    Some((
        score,
        [left, right, top, bottom].map(|value| value * sampling),
    ))
}

fn isolate_at(
    frame: &mut Frame,
    near: u16,
    far: u16,
    center: (usize, usize),
    background: &Background,
) -> Result<(), String> {
    let (width, height) = (frame.width, frame.height);
    let radius = (width.div_ceil(24), height.div_ceil(24));
    let mut central_depths = Vec::new();
    for y in center.1 - radius.1..=center.1 + radius.1 {
        for x in center.0 - radius.0..=center.0 + radius.0 {
            let depth = frame.depth[y * width + x];
            if depth != 0
                && (near..=far).contains(&depth)
                && background.contains(camera_point(frame, x, y, depth))
            {
                central_depths.push(depth);
            }
        }
    }
    central_depths.sort_unstable();
    let window_area = (2 * radius.0 + 1) * (2 * radius.1 + 1);
    let cluster_size = (window_area / 4).max(4);
    // Prefer the nearest surface with enough support to be a torso.
    let torso_depth = central_depths
        .windows(cluster_size)
        .find(|group| group[cluster_size - 1] - group[0] <= 120)
        .map(|group| group[cluster_size / 2])
        .ok_or(NO_SUBJECT)?;
    let torso = camera_point(frame, center.0, center.1, torso_depth);
    // A standing subject follows the floor normal even when the motor tilts.
    // Limit the front-to-back band to avoid connecting into furniture or a wall.
    let forward = background
        .floor
        .map_or(Vec3::Z, |plane| Vec3::X.cross(plane.normal).normalize());
    let mut candidates = vec![false; frame.depth.len()];
    for (i, (&depth, candidate)) in frame.depth.iter().zip(&mut candidates).enumerate() {
        if depth == 0 || !(near..=far).contains(&depth) {
            continue;
        }
        let point = camera_point(frame, i % width, i / width, depth);
        let offset = (point - torso).dot(forward);
        *candidate = (-0.40..=0.30).contains(&offset)
            && (point.x - torso.x).abs() <= 1.35
            && background.contains(point);
    }

    let mut seeds = Vec::new();
    for y in center.1 - radius.1..=center.1 + radius.1 {
        for x in center.0 - radius.0..=center.0 + radius.0 {
            let i = y * width + x;
            if candidates[i] && frame.depth[i].abs_diff(torso_depth) <= 120 {
                seeds.push(i);
            }
        }
    }
    seeds.sort_unstable_by_key(|i| {
        (i % width).abs_diff(center.0).pow(2) + (i / width).abs_diff(center.1).pow(2)
    });

    let mut queue = Vec::new();
    for seed in seeds {
        if !candidates[seed] {
            continue;
        }
        queue.clear();
        queue.push(seed);
        candidates[seed] = false;
        let mut cursor = 0;
        let mut top = height;
        let mut bottom = 0;
        let mut left = width;
        let mut right = 0;
        while cursor < queue.len() {
            let i = queue[cursor];
            cursor += 1;
            let (x, y) = (i % width, i / width);
            top = top.min(y);
            bottom = bottom.max(y);
            left = left.min(x);
            right = right.max(x);
            for (x, y) in neighbors(x, y, width, height) {
                if let Some(next) = foreground_neighbor(frame, i, x, y).filter(|&j| candidates[j]) {
                    candidates[next] = false;
                    queue.push(next);
                }
            }
        }
        let bounds_area = (bottom - top + 1) * (right - left + 1);
        let span_m = (right - left) as f32 * f32::from(torso_depth) / (1000. * frame.fx);
        let fills_vertical_view = bottom - top + 1 > height * 9 / 10;
        let fills_bounds = queue.len() > bounds_area * 4 / 5;
        if queue.len() >= (frame.depth.len() / 250).max(12)
            && queue.len() <= frame.depth.len() * 3 / 5
            && bottom - top >= height / 7
            && (span_m < 1.35 || (span_m < 2.25 && queue.len() < bounds_area / 3))
            && !(fills_vertical_view && fills_bounds)
            && (center == (width / 2, height / 2)
                || (bottom - top >= height / 2 && bottom - top > right - left))
        {
            let range = queue.iter().fold([u16::MAX, 0], |[lo, hi], &i| {
                [lo.min(frame.depth[i]), hi.max(frame.depth[i])]
            });
            if range[1] - range[0] > 270
                && thin_surface(
                    queue
                        .iter()
                        .step_by(11)
                        .map(|&i| camera_point(frame, i % width, i / width, frame.depth[i])),
                    f32::from(torso_depth) * 0.001,
                )
            {
                continue;
            }
            let mut isolated = vec![0; frame.depth.len()];
            for i in queue {
                isolated[i] = frame.depth[i];
            }
            retain_floor_contacts(frame, near, far, background, &mut isolated);
            frame.depth = isolated;
            return Ok(());
        }
    }
    Err(NO_SUBJECT.into())
}

/// Assess only the connected foreground after isolation.
pub fn framing(frame: &Frame) -> Option<&'static str> {
    if frame.width == 0 {
        return None;
    }
    let top = frame.depth.iter().position(|&d| d != 0)? / frame.width;
    let bottom = frame.depth.iter().rposition(|&d| d != 0)? / frame.width;
    let margin = (frame.height / 60).max(1);
    let side_margin = (frame.width / 60).max(1);
    let side_rows = (frame.height / 160).max(2);
    match (top < margin, bottom + margin >= frame.height) {
        (true, true) => Some("Step back until there is space above your head and below your feet."),
        (true, false) => Some("Head near the top edge. Tilt up slightly or step back."),
        (false, true) => Some("Feet near the bottom edge. Tilt down slightly or step back."),
        _ if bottom - top < frame.height / 2 => {
            Some("Partial view. Check that your head and both feet are visible.")
        }
        _ if frame
            .depth
            .chunks_exact(frame.width)
            .filter(|row| {
                row[..side_margin]
                    .iter()
                    .chain(&row[frame.width - side_margin..])
                    .any(|&d| d != 0)
            })
            .nth(side_rows - 1)
            .is_some() =>
        {
            Some("Body near a side edge. Recenter or step back to include the arms.")
        }
        _ => None,
    }
}

fn camera_point(frame: &Frame, x: usize, y: usize, depth: u16) -> Vec3 {
    let z = f32::from(depth) * 0.001;
    Vec3::new(
        (x as f32 - frame.cx) * z / frame.fx,
        (frame.cy - y as f32) * z / frame.fy,
        -z,
    )
}

fn thin_surface(points: impl Iterator<Item = Vec3>, depth: f32) -> bool {
    let mut mean = Vec3::ZERO;
    let mut sum = Mat3::ZERO;
    let mut count = 0;
    for p in points {
        mean += p;
        sum += Mat3::from_cols(p * p.x, p * p.y, p * p.z);
        count += 1;
    }
    if count < 24 {
        return true;
    }
    let scale = (count as f32).recip();
    mean *= scale;
    let cov = sum * scale - Mat3::from_cols(mean * mean.x, mean * mean.y, mean * mean.z);
    let inverse = (cov + Mat3::from_diagonal(Vec3::splat(1e-5))).inverse();
    let mut normal = Vec3::Z;
    for _ in 0..6 {
        normal = (inverse * normal).normalize_or_zero();
    }
    // At longer ranges quantized depth alone can spread a flat wall by
    // a centimeter. Accepted bodies need measurable thickness beyond that.
    normal.dot(cov * normal) < (0.011 + 0.0008 * depth * depth).powi(2)
}

#[derive(Clone, Copy)]
struct Floor {
    normal: Vec3,
    offset: f32,
}

impl Floor {
    fn distance(self, point: Vec3) -> f32 {
        self.normal.dot(point) + self.offset
    }
}

struct Background {
    floor: Option<Floor>,
    room: Vec<Floor>,
}

impl Background {
    fn new(frame: &Frame, near: u16, far: u16) -> Self {
        let floor = estimate_floor(frame, near, far, far);
        let step = frame.width.div_ceil(36);
        let samples: Vec<_> = (step / 2..frame.height)
            .step_by(step)
            .flat_map(|y| (step / 2..frame.width).step_by(step).map(move |x| (x, y)))
            .filter_map(|(x, y)| {
                let d = frame.depth[y * frame.width + x];
                let point = camera_point(frame, x, y, d);
                (d != 0
                    && (near..=far).contains(&d)
                    && floor.is_none_or(|plane| plane.distance(point) > 0.018))
                .then_some(BackgroundSample {
                    point,
                    side: x < frame.width / 13 || x >= frame.width * 12 / 13,
                    top: y < frame.height / 7,
                })
            })
            .collect();
        let up = floor.map_or(Vec3::Y, |plane| plane.normal);
        let mut room: Vec<Floor> = Vec::new();
        let mut random = 71_u32;
        for _ in 0..3 {
            let points: Vec<_> = samples
                .iter()
                .filter(|sample| {
                    room.iter()
                        .all(|plane| plane.distance(sample.point).abs() > 0.034)
                })
                .collect();
            if points.len() < 45 {
                break;
            }
            let mut choose = || {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                points[((u64::from(random) * points.len() as u64) >> 32) as usize].point
            };
            let mut best = None;
            let mut best_support = 0.;
            for _ in 0..145 {
                let start = choose();
                let cross = (choose() - start).cross(choose() - start);
                if cross.length_squared() < 0.025 {
                    continue;
                }
                let normal = cross.normalize();
                let vertical = normal.dot(up).abs();
                if vertical > 0.30 && vertical < 0.90 {
                    continue;
                }
                let plane = Floor {
                    normal,
                    offset: -normal.dot(start),
                };
                if let Some(support) = room_plane(&points, plane, up, step as f32 / frame.fx) {
                    if support > best_support {
                        best_support = support;
                        best = Some(plane);
                    }
                }
            }
            if let Some(plane) = best {
                room.push(plane);
            } else {
                break;
            }
        }
        Self { floor, room }
    }

    fn contains(&self, point: Vec3) -> bool {
        self.floor.is_none_or(|plane| plane.distance(point) > 0.018) && self.clear_of_room(point)
    }

    fn clear_of_room(&self, point: Vec3) -> bool {
        self.room.iter().all(|plane| {
            plane.distance(point).abs() > (0.018 + 0.0015 * point.z * point.z).min(0.048)
        })
    }
}

fn retain_floor_contacts(
    frame: &Frame,
    near: u16,
    far: u16,
    background: &Background,
    isolated: &mut [u16],
) {
    let Some(floor) = background.floor else {
        return;
    };
    let (width, height) = (frame.width, frame.height);
    let mut edges: Vec<_> = isolated
        .iter()
        .enumerate()
        .filter_map(|(i, &depth)| {
            (depth != 0 && floor.distance(camera_point(frame, i % width, i / width, depth)) < 0.055)
                .then_some(i)
        })
        .collect();
    let Some(furthest_depth) = edges.iter().map(|&i| isolated[i]).max() else {
        return;
    };
    let reach = (22. * frame.fx.min(frame.fy) / f32::from(furthest_depth)).clamp(1., 4.) as usize;
    let mut cursor = 0;
    for _ in 0..reach {
        let front = edges.len();
        while cursor < front {
            let i = edges[cursor];
            cursor += 1;
            for (x, y) in neighbors(i % width, i / width, width, height) {
                let j = y * width + x;
                let depth = frame.depth[j];
                if isolated[j] != 0
                    || depth == 0
                    || !(near..=far).contains(&depth)
                    || depth.abs_diff(isolated[i]) > 30
                {
                    continue;
                }
                let point = camera_point(frame, x, y, depth);
                let clearance = floor.distance(point);
                let noise_margin = (0.007 + 0.0007 * point.z * point.z).min(0.017);
                if clearance > noise_margin && clearance <= 0.018 && background.clear_of_room(point)
                {
                    isolated[j] = depth;
                    edges.push(j);
                }
            }
        }
        if edges.len() == front {
            break;
        }
    }
}

struct BackgroundSample {
    point: Vec3,
    side: bool,
    top: bool,
}

fn room_plane(points: &[&BackgroundSample], plane: Floor, up: Vec3, ray_step: f32) -> Option<f32> {
    let horizontal = plane.normal.dot(up).abs() > 0.90;
    let tangent = if horizontal {
        plane.normal.cross(Vec3::X).normalize()
    } else {
        plane.normal.cross(up).normalize()
    };
    let across = plane.normal.cross(tangent);
    let mut min = Vec2::splat(f32::INFINITY);
    let mut max = Vec2::splat(f32::NEG_INFINITY);
    let mut count = 0;
    let mut outer = 0;
    let mut area = 0.;
    for point in points {
        let p = point.point;
        if plane.distance(p).abs() > (0.013 + 0.0008 * p.z * p.z).min(0.031) {
            continue;
        }
        if horizontal && p.dot(up) < 0.30 {
            continue;
        }
        let coords = Vec2::new(p.dot(tangent), p.dot(across));
        min = min.min(coords);
        max = max.max(coords);
        count += 1;
        outer += usize::from(if horizontal { point.top } else { point.side });
        area += (ray_step * p.z).powi(2);
    }
    // True room surfaces have support beyond central torso and measurable
    // area in both axes. Plane alignment by itself would remove flat clothes.
    let span = max - min;
    (count >= 28
        && outer >= 14
        && area >= 0.28
        && span.x >= if horizontal { 0.75 } else { 0.42 }
        && span.y >= if horizontal { 0.75 } else { 0.90 }
        && area * 5. >= span.x * span.y)
        .then_some(area)
}

fn estimate_floor(frame: &Frame, near: u16, far: u16, torso_depth: u16) -> Option<Floor> {
    let step = (frame.width / 64).max(1);
    let points: Vec<_> = (frame.height * 73 / 100..frame.height)
        .step_by(step)
        .flat_map(|y| (0..frame.width).step_by(step).map(move |x| (x, y)))
        .filter_map(|(x, y)| {
            let depth = frame.depth[y * frame.width + x];
            if depth == 0
                || !(near..=far).contains(&depth)
                || depth > torso_depth.saturating_add(1000)
            {
                return None;
            }
            Some((camera_point(frame, x, y, depth), x < frame.width / 2))
        })
        .collect();
    if points.len() < 30 {
        return None;
    }
    let mut state = 1_u32;
    let mut sample = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        points[((u64::from(state) * points.len() as u64) >> 32) as usize].0
    };
    let mut best = None;
    let mut best_support = (points.len() / 5).max(20);
    for _ in 0..180 {
        let a = sample();
        let cross = (sample() - a).cross(sample() - a);
        if cross.length_squared() < 0.0004 {
            continue;
        }
        let mut normal = cross.normalize();
        if normal.y < 0.0 {
            normal = -normal;
        }
        let offset = -normal.dot(a);
        if normal.x.abs() > 0.18 || normal.y < 0.85 || !(0.35..=2.25).contains(&offset) {
            continue;
        }
        let plane = Floor { normal, offset };
        let mut sides = [0, 0];
        let mut min_z = f32::INFINITY;
        let mut max_z = f32::NEG_INFINITY;
        for &(point, left) in &points {
            if plane.distance(point).abs() <= 0.023 {
                sides[usize::from(left)] += 1;
                min_z = min_z.min(point.z);
                max_z = max_z.max(point.z);
            }
        }
        let support = sides.iter().sum();
        if support > best_support && sides[0].min(sides[1]) >= 8 && max_z - min_z >= 0.22 {
            best_support = support;
            best = Some(plane);
        }
    }
    best.map(|plane| {
        // Center the floor fit on the consensus rays so the retained shoe
        // edge does not depend on the three random rays that proposed it.
        let mut normal_matrix = Mat3::ZERO;
        let mut heights = Vec3::ZERO;
        for &(p, _) in &points {
            if plane.distance(p).abs() <= 0.023 {
                let row = Vec3::new(p.x, p.z, 1.);
                normal_matrix += Mat3::from_cols(row * row.x, row * row.y, row);
                heights += row * p.y;
            }
        }
        let fit = normal_matrix.inverse() * heights;
        let normal = Vec3::new(-fit.x, 1., -fit.y);
        let length = normal.length();
        let refined = Floor {
            normal: normal / length,
            offset: -fit.z / length,
        };
        if refined.normal.x.abs() <= 0.18
            && refined.normal.y >= 0.85
            && (0.35..=2.25).contains(&refined.offset)
        {
            refined
        } else {
            plane
        }
    })
}

pub fn section(model: &Model, fraction: f32) -> Option<Section> {
    section_in_range(model, fraction, height_range(model)?)
}

pub(crate) fn height_range(model: &Model) -> Option<[f32; 2]> {
    let mut heights: Vec<_> = model
        .vertices
        .iter()
        .filter_map(|v| v.position[1].is_finite().then_some(v.position[1]))
        .collect();
    if heights.len() < 3 {
        return None;
    }
    // An isolated patch above the head or below the feet should not set body height.
    let trim = heights.len() / 200;
    let (_, bottom, higher) = heights.select_nth_unstable_by(trim, f32::total_cmp);
    let (_, top, _) = higher.select_nth_unstable_by(higher.len() - 1 - trim, f32::total_cmp);
    let span = *top - *bottom;
    (span.is_finite() && span >= 0.01).then_some([*bottom, *top])
}

pub(crate) fn section_in_range(
    model: &Model,
    fraction: f32,
    [bottom, top]: [f32; 2],
) -> Option<Section> {
    if !fraction.is_finite() {
        return None;
    }
    let height = bottom + (top - bottom) * fraction.clamp(0.0, 1.0);
    let y = height.clamp(bottom + 0.0001, top - 0.0001);
    let mut intersections = HashMap::new();
    let mut points = Vec::new();
    let mut neighbors: Vec<Vec<usize>> = Vec::new();
    let mut segments = HashSet::new();
    for triangle in model.indices.as_chunks::<3>().0 {
        let [i, j, k] = [triangle[0], triangle[1], triangle[2]];
        let mut crossings = [0; 3];
        let mut count = 0;
        for (from, to) in [(i, j), (j, k), (k, i)] {
            let (Some(from_v), Some(to_v)) = (
                model.vertices.get(from as usize),
                model.vertices.get(to as usize),
            ) else {
                continue;
            };
            let (a, b) = (Vec3::from(from_v.position), Vec3::from(to_v.position));
            if !a.is_finite() || !b.is_finite() || (a.y < y) == (b.y < y) {
                continue;
            }
            let t = (y - a.y) / (b.y - a.y);
            let key = if t == 0.0 {
                (from, from)
            } else if t == 1.0 {
                (to, to)
            } else {
                (from.min(to), from.max(to))
            };
            let node = *intersections.entry(key).or_insert_with(|| {
                let point = a.lerp(b, t);
                let index = points.len();
                points.push(Vec2::new(point.x, point.z));
                neighbors.push(Vec::new());
                index
            });
            crossings[count] = node;
            count += 1;
        }
        if count == 2 {
            let (a, b) = (crossings[0], crossings[1]);
            if a != b && segments.insert((a.min(b), a.max(b))) {
                neighbors[a].push(b);
                neighbors[b].push(a);
            }
        }
    }

    let mut best = None;
    let mut best_score = 0.0;
    let mut visited = HashSet::new();
    // Trace open paths first. A branch terminates a trace because it may be a fusion seam.
    let starts = (0..neighbors.len())
        .filter(|&i| neighbors[i].len() != 2)
        .chain((0..neighbors.len()).filter(|&i| neighbors[i].len() == 2));
    for start in starts {
        for &first in &neighbors[start] {
            if visited.contains(&(start.min(first), start.max(first))) {
                continue;
            }
            let mut path = vec![points[start]];
            let mut previous = start;
            let mut current = first;
            loop {
                visited.insert((previous.min(current), previous.max(current)));
                path.push(points[current]);
                if current == start || neighbors[current].len() != 2 {
                    break;
                }
                let [a, b] = [neighbors[current][0], neighbors[current][1]];
                (previous, current) = (current, if a == previous { b } else { a });
            }
            let (min, max) = path.iter().fold(
                (Vec2::splat(f32::INFINITY), Vec2::splat(f32::NEG_INFINITY)),
                |(min, max), &p| (min.min(p), max.max(p)),
            );
            let span = max - min;
            let score = span.length_squared();
            if score <= best_score || span.length() < 0.02 {
                continue;
            }
            let perimeter_mm = if current == start && neighbors[start].len() == 2 {
                closed_perimeter(&path, (min + max) * 0.5, span)
            } else {
                None
            };
            if perimeter_mm.is_none() && path.first() == path.last() {
                path.pop();
            }
            best_score = score;
            best = Some(Section {
                y,
                width_mm: span.x * 1000.0,
                depth_mm: span.y * 1000.0,
                perimeter_mm,
                outline: path.into_iter().map(|p| [p.x, y, p.y]).collect(),
            });
        }
    }
    best
}

fn closed_perimeter(path: &[Vec2], center: Vec2, span: Vec2) -> Option<f32> {
    let mut area = 0.0;
    let mut perimeter = 0.0;
    let mut winding = 0.0;
    let mut absolute_turn = 0.0;
    if path.len() < 9 || span.min_element() < 0.015 {
        return None;
    }
    for edge in path.windows(2) {
        let [a, b] = [edge[0] - center, edge[1] - center];
        let turn = a.perp_dot(b).atan2(a.dot(b));
        if (b - a).length() > 0.09 || turn.abs() > std::f32::consts::FRAC_PI_4 {
            return None;
        }
        area += a.perp_dot(b) * 0.5;
        winding += turn;
        absolute_turn += turn.abs();
        perimeter += (b - a).length();
    }
    // Reject narrow ribbons, seams, and paths that double back around the center.
    (area.abs() >= 0.35 * span.x * span.y && winding.abs() >= 6.2 && absolute_turn < 7.5)
        .then_some(perimeter * 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fusion::Vertex;

    fn test_frame() -> Frame {
        Frame {
            color_uv: Vec::new(),
            width: 160,
            height: 120,
            depth: vec![0; 160 * 120],
            rgb: vec![],
            fx: 135.0,
            fy: 135.0,
            cx: 80.0,
            cy: 60.0,
        }
    }

    fn handheld_person(profile: usize, clipped: bool) -> (Frame, Vec<bool>) {
        let mut frame = test_frame();
        frame.depth.fill(3060);
        for y in 89..120 {
            let floor = (0.84 * frame.fy / (y as f32 - frame.cy) * 1000.).round() as u16;
            frame.depth[y * 160..(y + 1) * 160].fill(floor.min(3060));
        }
        for y in 54..86 {
            frame.depth[y * 160 + 50..y * 160 + 66].fill(1160);
        }
        let mut person = vec![false; frame.depth.len()];
        let center = [88, 96, 85][profile];
        let torso_width = [28, 17, 24][profile];
        let shift = if clipped { 26 } else { 0 };
        let mut part = |left, right, top: usize, bottom: usize, offset: i32| {
            for y in top.saturating_sub(shift)..bottom.saturating_sub(shift) {
                for x in left..right {
                    let relative: i32 = x as i32 - center as i32;
                    let depth = 2230 + offset + relative * [2, 6, -4][profile];
                    frame.depth[y * 160 + x] = depth as u16;
                    person[y * 160 + x] = true;
                }
            }
        };
        part(center - 6, center + 6, 13, 28, 10);
        part(center - 4, center + 4, 28, 32, 25);
        part(
            center - torso_width / 2,
            center + torso_width / 2,
            32,
            70,
            0,
        );
        part(center - 9, center + 1, 70, 108, 5);
        part(center + 2, center + 11, 66, 109, 35);
        part(
            center + torso_width / 2 - 2,
            center + torso_width / 2 + 7,
            38,
            57,
            -18,
        );
        (frame, person)
    }

    #[test]
    fn handheld_mask_keeps_side_back_and_oblique_surfaces() {
        for profile in 0..3 {
            let (mut frame, subject) = handheld_person(profile, false);
            isolate_handheld(&mut frame, 800, 4000).unwrap();
            let count = subject.iter().filter(|&&part| part).count();
            let kept = frame
                .depth
                .iter()
                .zip(&subject)
                .filter(|&(d, part)| *d > 0 && *part)
                .count();
            assert!(kept * 100 > count * 94, "profile {profile}: {kept}/{count}");
            assert!(frame
                .depth
                .iter()
                .zip(&subject)
                .all(|(depth, subject)| *depth == 0 || *subject));
        }
    }

    #[test]
    fn handheld_mask_accepts_a_clipped_view_with_a_torso() {
        let (mut frame, _) = handheld_person(1, true);
        isolate_handheld(&mut frame, 800, 4000).unwrap();
        assert!(frame.depth[23 * 160 + 96] > 0);
        assert!(frame.depth[96] > 0);
        assert_eq!(frame.depth[62 * 160 + 58], 0);
    }

    fn full_resolution_handheld_person() -> Frame {
        let (small, person) = handheld_person(0, false);
        Frame {
            width: 640,
            height: 480,
            depth: (0..480)
                .flat_map(|y| {
                    let depth = &small.depth;
                    let person = &person;
                    (0..640).map(move |x| {
                        let i = y / 4 * 160 + x / 4;
                        if y >= 356 && !person[i] {
                            (0.84 * 540_000. / (y as f32 - 240.)).round().min(3060.) as u16
                        } else {
                            depth[i]
                        }
                    })
                })
                .collect(),
            rgb: Vec::new(),
            color_uv: Vec::new(),
            fx: small.fx * 4.,
            fy: small.fy * 4.,
            cx: small.cx * 4.,
            cy: small.cy * 4.,
        }
    }

    #[test]
    fn handheld_mask_recovers_thin_surfaces_between_seed_rays() {
        let mut frame = full_resolution_handheld_person();
        for y in 35..52 {
            frame.depth[y * 640 + 349] = 2240;
        }
        for y in 174..176 {
            frame.depth[y * 640 + 436..y * 640 + 440].fill(0);
            frame.depth[y * 640 + 440..y * 640 + 450].fill(2250);
            frame.depth[y * 640 + 451..y * 640 + 457].fill(2250);
        }
        isolate_handheld(&mut frame, 800, 4000).unwrap();
        assert_eq!(frame.depth[35 * 640 + 349], 2240);
        assert_eq!(frame.depth[174 * 640 + 449], 2250);
        assert_eq!(frame.depth[174 * 640 + 438], 0, "missing rays stay missing");
        assert_eq!(
            frame.depth[174 * 640 + 454],
            0,
            "recorded background prevents a jump"
        );
    }

    #[test]
    fn warns_when_a_hand_reaches_the_kinect_depth_margin() {
        let mut frame = full_resolution_handheld_person();
        isolate_handheld(&mut frame, 800, 4000).unwrap();
        assert_eq!(framing(&frame), None);
        for y in 174..177 {
            frame.depth[y * 640 + 631] = 2250;
        }
        assert!(framing(&frame).unwrap().contains("arms"));
    }

    #[test]
    fn mask_keeps_measured_shoe_edge_above_floor() {
        let mut frame = full_resolution_handheld_person();
        for y in 432..=441 {
            frame.depth[y * 640 + 321..y * 640 + 346].fill(2230);
        }
        let background = Background::new(&frame, 800, 4000);
        let sole = camera_point(&frame, 330, 440, 2230);
        assert!(
            !background.contains(sole),
            "strict floor margin covers sole"
        );
        for isolate in [super::isolate, isolate_handheld] {
            let mut isolated = frame.clone();
            isolate(&mut isolated, 800, 4000).unwrap();
            assert_eq!(isolated.depth[440 * 640 + 330], 2230);
            assert_eq!(isolated.depth[442 * 640 + 330], 0);
            assert_eq!(isolated.depth[440 * 640 + 318], 0);
        }
    }

    #[test]
    fn anchored_mask_accepts_partial_subject_and_limits_growth_to_existing_surface() {
        let mut frame = test_frame();
        frame.depth.fill(3100);
        for y in 70..84 {
            frame.depth[y * 160 + 97..y * 160 + 130].fill(1800);
            frame.depth[y * 160 + 41..y * 160 + 60].fill(1800);
        }
        let original = frame.depth.clone();
        assert!(isolate_handheld(&mut frame, 800, 4000).is_err());
        assert!(isolate_anchored(&mut frame, 800, 4000, |_| false).is_err());
        assert_eq!(frame.depth, original);
        isolate_anchored(&mut frame, 800, 4000, |point| {
            (0.25..0.43).contains(&point.x) && (-1.85..-1.75).contains(&point.z)
        })
        .unwrap();
        assert_eq!(frame.depth[77 * 160 + 115], 1800);
        assert_eq!(frame.depth[77 * 160 + 126], 0, "too far from support");
        assert_eq!(frame.depth[77 * 160 + 50], 0, "separate foreground");
        assert_eq!(frame.depth[77 * 160 + 90], 0, "wall");
    }

    #[test]
    fn handheld_mask_rejects_small_foreground_and_vertical_clutter() {
        let mut frame = test_frame();
        frame.depth.fill(3000);
        for y in 21..89 {
            frame.depth[y * 160 + 76..y * 160 + 85].fill(1630);
        }
        for y in 55..98 {
            frame.depth[y * 160 + 93..y * 160 + 141].fill(1280);
        }
        let original = frame.depth.clone();
        assert!(isolate_handheld(&mut frame, 800, 4000).is_err());
        assert_eq!(frame.depth, original);
    }

    #[test]
    fn close_centered_body_keeps_measured_arms_and_legs_with_room_visible() {
        let mut frame = test_frame();
        for y in 0..120 {
            for x in 0..160 {
                // A sloped back wall and partial overhead ceiling.
                let wall = 2.25 / (1. + 0.24 * (x as f32 - frame.cx) / frame.fx);
                let ceiling = 0.88 * frame.fy / (frame.cy - y as f32);
                frame.depth[y * 160 + x] =
                    (if y < 40 { wall.min(ceiling) } else { wall } * 1000.) as u16;
            }
        }
        let mut measured = Vec::new();
        for (left, right, top, bottom, offset) in [
            (68_usize, 87, 1, 23, -14_i32),
            (74, 82, 23, 32, 2),
            (59, 101, 31, 84, 0),
            (44, 62, 35, 82, 28),
            (97, 115, 38, 77, 20),
            (43, 51, 81, 102, 16),
            (110, 119, 75, 97, 20),
            (59, 77, 81, 120, 30),
            (85, 101, 80, 120, 25),
        ] {
            for y in top..bottom {
                for x in left..right {
                    let d = (1280 + offset + x.abs_diff(81) as i32 / 2) as u16;
                    frame.depth[y * 160 + x] = d;
                    measured.push(y * 160 + x);
                }
            }
        }
        for isolate in [super::isolate, isolate_handheld] {
            let mut clipped = frame.clone();
            isolate(&mut clipped, 600, 3400).unwrap();
            assert!(
                measured.iter().filter(|&&i| clipped.depth[i] != 0).count() * 100
                    >= measured.len() * 98
            );
            assert!(clipped
                .depth
                .iter()
                .zip(&frame.depth)
                .all(|(&d, &original)| d == 0 || d == original));
            assert_eq!(clipped.depth[4 * 160 + 10], 0, "ceiling remained");
            assert_eq!(clipped.depth[60 * 160 + 9], 0, "back wall remained");
            assert_eq!(clipped.depth[100 * 160 + 48], frame.depth[100 * 160 + 48]);
            assert_eq!(clipped.depth[118 * 160 + 64], frame.depth[118 * 160 + 64]);
            let warning = framing(&clipped).unwrap().to_ascii_lowercase();
            assert!(warning.contains("feet") || warning.contains("step back"));
        }
    }

    #[test]
    fn extended_arms_can_span_more_than_a_meter_and_a_half() {
        let mut frame = test_frame();
        for y in 11..109 {
            let range = if (32..39).contains(&y) {
                31..130
            } else {
                70..90
            };
            frame.depth[y * 160 + range.start..y * 160 + range.end].fill(2400);
        }
        isolate_handheld(&mut frame, 600, 3400).unwrap();
        assert_eq!(frame.depth[35 * 160 + 31], 2400);
        assert_eq!(frame.depth[35 * 160 + 129], 2400);
    }

    #[test]
    fn rejects_off_center_sloped_wall_even_when_a_large_fragment_has_person_dimensions() {
        let mut frame = test_frame();
        for y in 0..120 {
            for x in 93..150 {
                if (x + y) % 19 == 0 {
                    continue;
                }
                frame.depth[y * 160 + x] =
                    (2300. / (1. + 0.38 * (x as f32 - 109.) / frame.fx)) as u16;
            }
        }
        let before = frame.depth.clone();
        assert!(isolate_handheld(&mut frame, 600, 3400).is_err());
        assert!(isolate(&mut frame, 600, 3400).is_err());
        assert_eq!(frame.depth, before);
    }

    #[test]
    fn rejects_rectangular_room_fragment_with_moderate_depth_variation() {
        let mut frame = test_frame();
        for y in 27..96 {
            for x in 58..108 {
                frame.depth[y * 160 + x] =
                    (2300. / (1. + 0.19 * (x as f32 - frame.cx) / frame.fx)) as u16;
            }
        }
        let original = frame.depth.clone();
        assert!(isolate_handheld(&mut frame, 800, 4000).is_err());
        assert_eq!(frame.depth, original);
    }

    #[test]
    fn keeps_center_subject_and_suppresses_connected_floor() {
        let mut frame = test_frame();
        for y in 90..120 {
            let depth = (0.88 * frame.fy / (y as f32 - frame.cy) * 1000.0).round() as u16;
            frame.depth[y * 160..(y + 1) * 160].fill(depth);
        }
        for y in 12..113 {
            frame.depth[y * 160 + 69..y * 160 + 90].fill(2280);
            if (49..56).contains(&y) {
                frame.depth[y * 160 + 37..y * 160 + 69].fill(2320);
            }
            frame.depth[y * 160 + 120..y * 160 + 145].fill(2250);
        }
        assert!(estimate_floor(&frame, 500, 4500, 2280).is_some());
        isolate(&mut frame, 500, 4500).unwrap();
        assert_eq!(frame.depth[30 * 160 + 80], 2280);
        assert_eq!(frame.depth[52 * 160 + 41], 2320);
        assert_eq!(frame.depth[60 * 160 + 130], 0);
        assert_eq!(frame.depth[113 * 160 + 80], 0);
    }

    #[test]
    fn rejects_wall_without_mutating_the_frame() {
        let mut frame = test_frame();
        for wall_depth in [2500, 4400] {
            frame.depth.fill(wall_depth);
            assert!(isolate(&mut frame, 500, 4500).is_err());
            assert!(frame.depth.iter().all(|&depth| depth == wall_depth));
        }
    }

    #[test]
    fn relocates_torso_when_center_sees_a_wide_wall() {
        let mut frame = test_frame();
        frame.depth.fill(3000);
        for row in frame
            .depth
            .as_chunks_mut::<160>()
            .0
            .iter_mut()
            .skip(1)
            .take(97)
        {
            row[92..111].fill(2420);
        }
        isolate(&mut frame, 800, 3400).unwrap();
        assert_eq!(frame.depth[40 * 160 + 100], 2420);
        assert_eq!(frame.depth[60 * 160 + 80], 0);
        assert!(framing(&frame).unwrap().contains("Head"));
        frame.depth[..160 * 5].fill(0);
        assert_eq!(framing(&frame), None);
        frame.depth[119 * 160 + 100] = 2420;
        assert!(framing(&frame).unwrap().contains("Feet"));
        frame.depth[100] = 2420;
        assert!(framing(&frame).unwrap().contains("Step back"));
    }

    fn cylinder(closed: bool) -> Model {
        let mut model = Model::default();
        let vertices_per_ring = 48_u32;
        for y in [0.0, 1.8] {
            for i in 0..vertices_per_ring {
                let angle = i as f32 * std::f32::consts::TAU / vertices_per_ring as f32;
                model.vertices.push(Vertex {
                    position: [angle.cos() * 0.20, y, -2.0 + angle.sin() * 0.20],
                    color: [0; 4],
                });
            }
        }
        let faces = if closed {
            vertices_per_ring
        } else {
            vertices_per_ring / 2
        };
        for i in 0..faces {
            let j = (i + 1) % vertices_per_ring;
            model.indices.extend([
                i,
                j,
                j + vertices_per_ring,
                i,
                j + vertices_per_ring,
                i + vertices_per_ring,
            ]);
        }
        model
    }

    #[test]
    fn measures_a_closed_mesh_contour_in_millimeters() {
        let mesh = cylinder(true);
        let measured = section(&mesh, 0.5).unwrap();
        assert!((measured.y - 0.90).abs() < 0.001);
        assert!((measured.width_mm - 400.0).abs() < 0.01);
        assert!((measured.depth_mm - 400.0).abs() < 0.01);
        assert!((measured.perimeter_mm.unwrap() - std::f32::consts::TAU * 200.0).abs() < 2.0);
        assert_eq!(measured.outline.first(), measured.outline.last());
    }

    #[test]
    fn leaves_open_mesh_contours_open() {
        let mesh = cylinder(false);
        let measured = section(&mesh, 0.5).unwrap();
        assert!((measured.width_mm - 400.0).abs() < 0.01);
        assert!((measured.depth_mm - 200.0).abs() < 0.01);
        assert!(measured.perimeter_mm.is_none());
        assert_ne!(measured.outline.first(), measured.outline.last());
    }

    #[test]
    fn keeps_disjoint_arm_out_of_torso_section() {
        let mut mesh = cylinder(true);
        let arm = cylinder(true);
        let offset = mesh.vertices.len() as u32;
        mesh.vertices
            .extend(arm.vertices.into_iter().map(|mut vertex| {
                vertex.position[0] = 0.35 + vertex.position[0] * 0.3;
                vertex.position[2] = -2.0 + (2.0 + vertex.position[2]) * 0.3;
                vertex
            }));
        mesh.indices
            .extend(arm.indices.into_iter().map(|i| i + offset));
        let measured = section(&mesh, 0.5).unwrap();
        assert!((measured.width_mm - 400.0).abs() < 0.01);
        assert!(measured.outline.iter().all(|point| point[0] <= 0.201));
    }
}
