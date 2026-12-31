use crate::{fusion::Model, Frame};
use glam::{Vec2, Vec3};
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

    // When the crosshair falls between a person's arm and torso, the
    // strongest center depth may be the wall. Try nearby chest positions.
    for center in [
        (width / 2, height / 2),
        (width / 2, height / 3),
        (width * 5 / 8, height / 3),
        (width * 3 / 8, height / 3),
    ] {
        if isolate_at(frame, near, far, center).is_ok() {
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
    let sampling = frame.width.div_ceil(160);
    let columns = frame.width.div_ceil(sampling);
    let rows = frame.height.div_ceil(sampling);
    let floor = estimate_floor(frame, near, far, far);
    let usable = |x, y, depth| {
        depth != 0
            && (near..=far).contains(&depth)
            && floor.is_none_or(|plane| plane.distance(camera_point(frame, x, y, depth)) > 0.022)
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
    let up = floor.map_or(Vec3::Y, |plane| plane.normal);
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
    let pad = sampling * 2;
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
            let depth = frame.depth[next];
            if isolated[next] == 0 && depth.abs_diff(isolated[i]) <= 45 && usable(x, y, depth) {
                isolated[next] = depth;
                fill.push(next);
            }
        }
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
    if !(0.50..=2.40).contains(&spans.y)
        || !(0.17..=1.55).contains(&spans.x)
        || spans.z > 0.85
        || area < 0.095
        || torso_height < 0.22
        || (fills_rectangle && spans.z < 0.065 && top > 0 && bottom + 1 < rows)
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
) -> Result<(), String> {
    let (width, height) = (frame.width, frame.height);
    let radius = (width.div_ceil(24), height.div_ceil(24));
    let mut central_depths = Vec::new();
    for y in center.1 - radius.1..=center.1 + radius.1 {
        for x in center.0 - radius.0..=center.0 + radius.0 {
            let depth = frame.depth[y * width + x];
            if depth != 0 && (near..=far).contains(&depth) {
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
    let floor = estimate_floor(frame, near, far, torso_depth);
    let torso = camera_point(frame, center.0, center.1, torso_depth);
    // A standing subject follows the floor normal even when the motor tilts.
    // Limit the front-to-back band to avoid connecting into furniture or a wall.
    let forward = floor.map_or(Vec3::Z, |plane| Vec3::X.cross(plane.normal).normalize());
    let mut candidates = vec![false; frame.depth.len()];
    for (i, (&depth, candidate)) in frame.depth.iter().zip(&mut candidates).enumerate() {
        if depth == 0 || !(near..=far).contains(&depth) {
            continue;
        }
        let point = camera_point(frame, i % width, i / width, depth);
        *candidate = (point - torso).dot(forward).abs() < 0.215
            && (point.x - torso.x).abs() <= 1.35
            && floor.is_none_or(|plane| plane.distance(point) > 0.022);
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
            for (dx, dy) in [
                (-1, -1),
                (0, -1),
                (1, -1),
                (-1, 0),
                (1, 0),
                (-1, 1),
                (0, 1),
                (1, 1),
            ] {
                let nx = x.wrapping_add_signed(dx);
                let ny = y.wrapping_add_signed(dy);
                if nx >= width || ny >= height {
                    continue;
                }
                let neighbor = ny * width + nx;
                let (next, tolerance) = if frame.depth[neighbor] == 0 {
                    // Kinect depth shadows can leave a one-pixel gap along a limb.
                    let nx = nx.wrapping_add_signed(dx);
                    let ny = ny.wrapping_add_signed(dy);
                    if nx >= width || ny >= height {
                        continue;
                    }
                    (ny * width + nx, 45)
                } else {
                    (neighbor, 45)
                };
                if candidates[next] && frame.depth[next].abs_diff(frame.depth[i]) <= tolerance {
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
            let mut isolated = vec![0; frame.depth.len()];
            for i in queue {
                isolated[i] = frame.depth[i];
            }
            frame.depth = isolated;
            return Ok(());
        }
    }
    Err(NO_SUBJECT.into())
}

/// Assess only the connected foreground after isolation.
pub fn framing(frame: &Frame) -> Option<&'static str> {
    let top = frame.depth.iter().position(|&d| d != 0)? / frame.width;
    let bottom = frame.depth.iter().rposition(|&d| d != 0)? / frame.width;
    let margin = (frame.height / 60).max(1);
    match (top < margin, bottom + margin >= frame.height) {
        (true, true) => Some("Step back until there is space above your head and below your feet."),
        (true, false) => Some("Head near the top edge. Tilt up slightly or step back."),
        (false, true) => Some("Feet near the bottom edge. Tilt down slightly or step back."),
        _ if bottom - top < frame.height / 2 => {
            Some("Partial view. Check that your head and both feet are visible.")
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
    best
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
