use crate::Frame;
use glam::Vec3;

const NO_OBJECT: &str = "Center the object on the crosshair and leave space around its outline.";
const NEIGHBORS: [(isize, isize); 8] = [
    (-1, -1),
    (0, -1),
    (1, -1),
    (-1, 0),
    (1, 0),
    (-1, 1),
    (0, 1),
    (1, 1),
];

fn valid_size(frame: &Frame) -> bool {
    frame.width > 0
        && frame.height > 0
        && frame.width.checked_mul(frame.height) == Some(frame.depth.len())
}

fn point(frame: &Frame, x: usize, y: usize, depth: u16) -> Vec3 {
    let z = f32::from(depth) * 0.001;
    Vec3::new(
        (x as f32 - frame.cx) * z / frame.fx,
        (frame.cy - y as f32) * z / frame.fy,
        -z,
    )
}

#[derive(Clone, Copy)]
struct Plane {
    normal: Vec3,
    offset: f32,
}

impl Plane {
    fn distance(self, point: Vec3) -> f32 {
        self.normal.dot(point) + self.offset
    }
}

fn background_plane(frame: &Frame, near: u16, far: u16, excluded: Option<Plane>) -> Option<Plane> {
    let (width, height) = (frame.width, frame.height);
    let step = (width.max(height) / 56).max(1);
    let mut border = Vec::new();
    for y in (0..height).step_by(step) {
        for x in (0..width).step_by(step) {
            let side = if y < height / 5 {
                0
            } else if y >= height * 4 / 5 {
                1
            } else if x < width / 4 {
                2
            } else if x >= width * 3 / 4 {
                3
            } else {
                continue;
            };
            let depth = frame.depth[y * width + x];
            if depth != 0 && (near..=far).contains(&depth) {
                let sample = point(frame, x, y, depth);
                if excluded.is_none_or(|plane| plane.distance(sample).abs() > 0.012) {
                    border.push((sample, side));
                }
            }
        }
    }
    if border.len() < 32 {
        return None;
    }
    let mut random = 211_u32;
    let mut sample = || {
        random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        border[((u64::from(random) * border.len() as u64) >> 32) as usize].0
    };
    let mut best = None;
    let mut support = (border.len() / 4).max(24);
    for _ in 0..88 {
        let a = sample();
        let cross = (sample() - a).cross(sample() - a);
        if cross.length_squared() < 0.000_001 {
            continue;
        }
        let normal = cross.normalize();
        let offset = -normal.dot(a);
        let plane = if offset < 0.0 {
            Plane {
                normal: -normal,
                offset: -offset,
            }
        } else {
            Plane { normal, offset }
        };
        // Prefer support surfaces and backdrops over vertical side walls.
        if plane.offset < 0.07 || plane.normal.x.abs() > 0.65 {
            continue;
        }
        let mut sides = [0; 4];
        for &(point, side) in &border {
            if plane.distance(point).abs() <= 0.0045 {
                sides[side] += 1;
            }
        }
        let total = sides.iter().sum();
        if total > support && sides.iter().filter(|&&count| count >= 6).count() >= 3 {
            support = total;
            best = Some(plane);
        }
    }
    best
}

pub fn isolate(frame: &mut Frame, near: u16, far: u16) -> Result<(), String> {
    let (width, height) = (frame.width, frame.height);
    if !valid_size(frame)
        || width < 8
        || height < 8
        || near >= far
        || ![frame.fx, frame.fy, frame.cx, frame.cy]
            .iter()
            .all(|v| v.is_finite())
        || frame.fx <= 0.0
        || frame.fy <= 0.0
    {
        return Err("Invalid depth frame or scan range.".into());
    }
    let plane = background_plane(frame, near, far, None);
    let secondary = plane.and_then(|plane| background_plane(frame, near, far, Some(plane)));
    let mut available: Vec<_> = frame
        .depth
        .iter()
        .enumerate()
        .map(|(i, &depth)| {
            depth != 0
                && (near..=far).contains(&depth)
                && [plane, secondary]
                    .into_iter()
                    .flatten()
                    .all(|plane| plane.distance(point(frame, i % width, i / width, depth)) > 0.007)
        })
        .collect();
    let (cx, cy) = (width / 2, height / 2);
    let (rx, ry) = (width.div_ceil(12), height.div_ceil(12));
    let mut seeds = Vec::new();
    for y in cy - ry..=cy + ry {
        for x in cx - rx..=cx + rx {
            let index = y * width + x;
            if available[index] {
                let distance = x.abs_diff(cx).pow(2) + y.abs_diff(cy).pow(2);
                seeds.push((distance, index));
            }
        }
    }
    seeds.sort_unstable();
    let mut queue = Vec::new();
    for (_, seed) in seeds {
        if !available[seed] {
            continue;
        }
        queue.clear();
        available[seed] = false;
        queue.push(seed);
        let mut cursor = 0;
        while cursor < queue.len() {
            let i = queue[cursor];
            cursor += 1;
            let (x, y) = (i % width, i / width);
            let depth = frame.depth[i];
            let edge_limit = (depth / 45).clamp(12, 28);
            for (dx, dy) in NEIGHBORS {
                let nx = x.wrapping_add_signed(dx);
                let ny = y.wrapping_add_signed(dy);
                if nx >= width || ny >= height {
                    continue;
                }
                let next = ny * width + nx;
                if available[next] && frame.depth[next].abs_diff(depth) <= edge_limit {
                    available[next] = false;
                    queue.push(next);
                }
            }
        }
        if queue.len() >= (frame.depth.len() / 1500).max(9)
            && queue.len() <= frame.depth.len() * 4 / 5
        {
            let mut isolated = vec![0; frame.depth.len()];
            for i in queue {
                isolated[i] = frame.depth[i];
            }
            frame.depth = isolated;
            return Ok(());
        }
    }
    Err(NO_OBJECT.into())
}

fn aligned_pixel(frame: &Frame, x: usize, y: usize, shift: (isize, isize)) -> Option<usize> {
    let x = x.wrapping_add_signed(shift.0);
    let y = y.wrapping_add_signed(shift.1);
    (x < frame.width && y < frame.height).then(|| y * frame.width + x)
}

fn alignment_sites(frame: &Frame) -> Vec<(usize, usize, u16)> {
    let step = (frame.width.max(frame.height) / 120).max(1);
    let mut sites = Vec::new();
    for y in (2..frame.height.saturating_sub(2)).step_by(step) {
        for x in (2..frame.width.saturating_sub(2)).step_by(step) {
            let i = y * frame.width + x;
            let depth = frame.depth[i];
            // Only align against edges supported by neighboring pixels. An isolated
            // depth dropout or spike is evidence about the sensor, not camera motion.
            let coherent_edge = |neighbor: usize, across: usize| {
                let other = frame.depth[neighbor];
                depth.abs_diff(other) >= 10
                    && [-1_isize, 1].into_iter().any(|side| {
                        let offset = across as isize * side;
                        frame.depth[i.wrapping_add_signed(offset)].abs_diff(depth) < 6
                            && frame.depth[neighbor.wrapping_add_signed(offset)].abs_diff(other) < 6
                    })
            };
            if depth != 0
                && [
                    (i - 2, frame.width),
                    (i + 2, frame.width),
                    (i - 2 * frame.width, 1),
                    (i + 2 * frame.width, 1),
                ]
                .into_iter()
                .any(|(neighbor, across)| coherent_edge(neighbor, across))
            {
                sites.push((x, y, depth));
            }
        }
    }
    sites
}

fn aligned_shift(frame: &Frame, sites: &[(usize, usize, u16)]) -> (isize, isize) {
    if sites.len() < 12 {
        return (0, 0);
    }
    let score = |shift: (isize, isize)| -> usize {
        sites
            .iter()
            .map(|&(x, y, depth)| {
                let sample = aligned_pixel(frame, x, y, shift).map_or(0, |i| frame.depth[i]);
                if sample == 0 {
                    20
                } else {
                    usize::from(sample.abs_diff(depth).min(25))
                }
            })
            .sum()
    };
    let original = score((0, 0));
    let mut best = (original, (0_isize, 0_isize));
    for dy in -2_isize..=2 {
        for dx in -2_isize..=2 {
            if (dx, dy) == (0, 0) {
                continue;
            }
            let cost = score((dx, dy));
            let movement = dx.abs() + dy.abs();
            let best_movement: isize = best.1 .0.abs() + best.1 .1.abs();
            if (cost, movement) < (best.0, best_movement) {
                best = (cost, (dx, dy));
            }
        }
    }
    if best.0 + sites.len() / 3 < original && best.0 * 10 < original * 9 {
        best.1
    } else {
        (0, 0)
    }
}

#[derive(Clone, Copy)]
struct Sample {
    depth: u16,
    color: Option<[u8; 3]>,
}

fn average_color(samples: &[Sample], channels: &mut [Vec<u8>; 3]) -> [u8; 3] {
    for channel in &mut *channels {
        channel.clear();
    }
    for sample in samples {
        if let Some(color) = sample.color {
            for i in 0..3 {
                channels[i].push(color[i]);
            }
        }
    }
    channels.each_mut().map(|channel| {
        if channel.is_empty() {
            return 0;
        }
        channel.sort_unstable();
        let trim = channel.len() / 6;
        let values = &channel[trim..channel.len() - trim];
        let sum: usize = values.iter().map(|&value| usize::from(value)).sum();
        ((sum + values.len() / 2) / values.len()) as u8
    })
}

pub fn stack(frames: &[Frame]) -> Frame {
    let Some(reference) = frames
        .get(frames.len() / 2)
        .filter(|f| valid_size(f))
        .or_else(|| frames.iter().find(|f| valid_size(f)))
    else {
        return Frame {
            color_uv: Vec::new(),
            width: 0,
            height: 0,
            depth: Vec::new(),
            rgb: Vec::new(),
            fx: 0.0,
            fy: 0.0,
            cx: 0.0,
            cy: 0.0,
        };
    };
    let sites = alignment_sites(reference);
    let aligned: Vec<_> = frames
        .iter()
        .filter(|f| {
            valid_size(f)
                && [f.width, f.height] == [reference.width, reference.height]
                && [f.fx, f.fy, f.cx, f.cy]
                    == [reference.fx, reference.fy, reference.cx, reference.cy]
        })
        .map(|f| {
            let shift = if std::ptr::eq(f, reference) {
                (0, 0)
            } else {
                aligned_shift(f, &sites)
            };
            (f, shift)
        })
        .collect();
    let required = if aligned.len() < 3 {
        aligned.len()
    } else {
        (aligned.len() * 3).div_ceil(5)
    };
    let mut output = Frame {
        color_uv: Vec::new(),
        width: reference.width,
        height: reference.height,
        depth: vec![0; reference.depth.len()],
        rgb: vec![[0; 3]; reference.depth.len()],
        fx: reference.fx,
        fy: reference.fy,
        cx: reference.cx,
        cy: reference.cy,
    };
    let mut samples = Vec::with_capacity(aligned.len());
    let mut channels: [Vec<u8>; 3] = std::array::from_fn(|_| Vec::with_capacity(aligned.len()));
    for y in 0..reference.height {
        for x in 0..reference.width {
            samples.clear();
            for (frame, shift) in &aligned {
                let Some(i) = aligned_pixel(frame, x, y, *shift) else {
                    continue;
                };
                let depth = frame.depth[i];
                if depth != 0 {
                    samples.push(Sample {
                        depth,
                        color: frame.rgb.get(i).copied().filter(|color| *color != [0; 3]),
                    });
                }
            }
            if samples.is_empty() || samples.len() < required {
                continue;
            }
            samples.sort_unstable_by_key(|sample| sample.depth);
            let median = samples[samples.len() / 2].depth;
            let tolerance = (median / 140).clamp(4, 11);
            let start = samples.partition_point(|s| s.depth < median.saturating_sub(tolerance));
            let end = samples.partition_point(|s| s.depth <= median.saturating_add(tolerance));
            let inliers = &samples[start..end];
            if inliers.len() < required
                || inliers.last().unwrap().depth - inliers[0].depth > tolerance * 3 / 2
            {
                continue;
            }
            let trim = inliers.len() / 6;
            let trimmed = &inliers[trim..inliers.len() - trim];
            let sum: usize = trimmed.iter().map(|sample| usize::from(sample.depth)).sum();
            let i = y * output.width + x;
            output.depth[i] = ((sum + trimmed.len() / 2) / trimmed.len()) as u16;
            output.rgb[i] = average_color(inliers, &mut channels);
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> Frame {
        Frame {
            color_uv: Vec::new(),
            width: 96,
            height: 72,
            depth: vec![0; 96 * 72],
            rgb: vec![[0; 3]; 96 * 72],
            fx: 80.0,
            fy: 80.0,
            cx: 48.0,
            cy: 36.0,
        }
    }

    #[test]
    fn removes_table_backdrop_and_disconnected_clutter() {
        let mut f = frame();
        for y in 0..f.height {
            let table = if y > 36 {
                (11_200.0 / (y - 36) as f32).round() as u16
            } else {
                1500
            };
            for x in 0..f.width {
                f.depth[y * f.width + x] = table.min(950);
            }
        }
        for y in 23..57 {
            for x in 38..57 {
                f.depth[y * f.width + x] = 545 + (x - 38) as u16 / 3;
            }
        }
        f.depth[45 * f.width + 34..45 * f.width + 38].fill(551);
        f.depth[35 * f.width + 64..35 * f.width + 80].fill(554);
        isolate(&mut f, 250, 1400).unwrap();
        assert_eq!(f.depth[36 * f.width + 48], 548);
        assert_eq!(f.depth[45 * f.width + 34], 551);
        assert_eq!(f.depth[35 * f.width + 70], 0);
        assert_eq!(f.depth[57 * f.width + 48], 0);
        assert_eq!(f.depth[3 * f.width + 48], 0);
    }

    #[test]
    fn rejects_a_bare_backdrop() {
        let mut f = frame();
        f.depth.fill(900);
        assert!(isolate(&mut f, 250, 1400).is_err());
        assert!(f.depth.iter().all(|&depth| depth == 900));
    }

    #[test]
    fn rejects_inconsistent_samples_and_trims_depth_and_color_outliers() {
        let mut frames = vec![frame(); 21];
        for (i, f) in frames.iter_mut().enumerate() {
            f.depth[0] = if i < 4 { 900 } else { 500 + (i % 5) as u16 - 2 };
            f.rgb[0] = if i < 6 { [254; 3] } else { [40, 80, 120] };
            f.depth[1] = if i % 2 == 0 { 500 } else { 530 };
            if i < 10 {
                f.depth[2] = 600;
            }
        }
        let output = stack(&frames);
        assert_eq!((output.width, output.height), (96, 72));
        assert!((499..=501).contains(&output.depth[0]));
        assert_eq!(output.rgb[0], [40, 80, 120]);
        assert_eq!(&output.depth[1..3], &[0, 0]);
    }

    #[test]
    fn aligns_small_image_translations_without_filling_unobserved_pixels() {
        let frames: Vec<_> = (0..21)
            .map(|index| {
                let mut f = frame();
                let offset = if index == 10 {
                    0
                } else if index % 2 == 0 {
                    2
                } else {
                    -2
                };
                for y in 16..55 {
                    for x in 24_usize..66 {
                        let i = y * f.width + x.wrapping_add_signed(offset);
                        f.depth[i] = if !(34..51).contains(&x) { 520 } else { 470 };
                        f.rgb[i] = if x == 24 {
                            [200, 100, 50]
                        } else {
                            [40, 50, 60]
                        };
                    }
                }
                f
            })
            .collect();
        let output = stack(&frames);
        let row = 36 * output.width;
        assert_eq!(&output.depth[row + 23..row + 25], &[0, 520]);
        assert_eq!(&output.depth[row + 33..row + 35], &[520, 470]);
        assert_eq!(&output.depth[row + 65..row + 67], &[520, 0]);
        assert_eq!(output.rgb[row + 24], [200, 100, 50]);
    }
}
