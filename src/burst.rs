//! Local subpixel reconstruction from the measured GRBG sites in archived HD photos.
use crate::hires::{HEIGHT as H, WIDTH as W};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

const TILE: usize = 32;
const BORDER: usize = 24;
const COLUMNS: usize = (W - BORDER * 2).div_ceil(TILE);
const ROWS: usize = (H - BORDER * 2).div_ceil(TILE);
const MAX_REFERENCES: usize = 14;
const WIDTH: usize = W * 2;
const HEIGHT: usize = H * 2;
pub const SIZE: [usize; 2] = [WIDTH, HEIGHT];
type Pixel = [u8; 3];

pub struct Stack {
    pub pixels: crate::photos::Pixels,
    pub contributors: usize,
    pub coverage: f32,
}

impl Stack {
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("png"))
            || path.exists()
        {
            return Err("Choose a new PNG filename.".into());
        }
        crate::photos::write_png(
            path,
            [WIDTH, HEIGHT],
            png::ColorType::Rgb,
            png::BitDepth::Eight,
            bytemuck::cast_slice(&self.pixels),
        )
    }
    pub fn summary(&self) -> String {
        format!(
            "{} photos · {:.1}% of pixels supported by multiple neighbors · {} × {}",
            self.contributors,
            self.coverage * 100.,
            WIDTH,
            HEIGHT
        )
    }
}

fn site(x: usize, y: usize) -> usize {
    match (x % 2, y % 2) {
        (1, 0) => 0,
        (0, 1) => 2,
        _ => 1,
    }
}

struct Gray {
    width: usize,
    data: Vec<u8>,
}
impl Gray {
    fn pyramid(pixels: &[Pixel]) -> [Self; 5] {
        let full = Self {
            width: W,
            data: pixels
                .iter()
                .map(|p| ((u16::from(p[0]) + 2 * u16::from(p[1]) + u16::from(p[2]) + 2) / 4) as u8)
                .collect(),
        };
        let half = full.half();
        let quarter = half.half();
        let eighth = quarter.half();
        let sixteenth = eighth.half();
        [full, half, quarter, eighth, sixteenth]
    }
    fn half(&self) -> Self {
        let w = self.width;
        let mut data = Vec::with_capacity(self.data.len() / 4);
        for pair in self.data.chunks_exact(2 * w) {
            for x in (0..w).step_by(2) {
                data.push(
                    ((u16::from(pair[x])
                        + u16::from(pair[x + 1])
                        + u16::from(pair[w + x])
                        + u16::from(pair[w + x + 1])
                        + 2)
                        / 4) as u8,
                );
            }
        }
        Self { width: w / 2, data }
    }

    fn cost(&self, other: &Self, at: [i32; 2], shift: [i32; 2]) -> f32 {
        let [x, y] = at;
        let [u, v] = [x + shift[0], y + shift[1]];
        let w = self.width;
        let h = self.data.len() / w;
        if u < 5 || v < 5 || u + 5 >= w as i32 || v + 5 >= h as i32 {
            return f32::INFINITY;
        }
        let mut sum = 0;
        let mut squared = 0;
        for dy in -5..5 {
            let i = (y + dy) as usize * w + x as usize - 5;
            let j = (v + dy) as usize * w + u as usize - 5;
            for (&a, &b) in self.data[i..i + 10].iter().zip(&other.data[j..j + 10]) {
                let d = i32::from(a) - i32::from(b);
                sum += d;
                squared += d * d;
            }
        }
        let bias = sum as f32 / 100.;
        squared as f32 / 100. - 0.75 * bias * bias
    }

    fn sample(&self, x: f32, y: f32) -> f32 {
        let i = x as usize + y as usize * self.width;
        let [x, y] = [x.fract(), y.fract()];
        let row = |j: usize| f32::from(self.data[j]) * (1. - x) + f32::from(self.data[j + 1]) * x;
        row(i) * (1. - y) + row(i + self.width) * y
    }
}

fn refine(a: &Gray, b: &Gray, [x, y]: [i32; 2], mut motion: [f32; 2]) -> [f32; 2] {
    let initial = motion;
    for _ in 0..2 {
        let [u, v] = [x as f32 + motion[0], y as f32 + motion[1]];
        if u < 7. || v < 7. || u + 7. >= (W - 1) as f32 || v + 7. >= (H - 1) as f32 {
            break;
        }
        let (mut xx, mut xy, mut yy, mut bx, mut by) = (0., 0., 0., 0., 0.);
        let (mut sum_x, mut sum_y, mut sum_error) = (0., 0., 0.);
        for j in (-6..=6).step_by(2) {
            for i in (-6..=6).step_by(2) {
                let [sx, sy] = [u + i as f32, v + j as f32];
                let gx = (b.sample(sx + 1., sy) - b.sample(sx - 1., sy)) * 0.5;
                let gy = (b.sample(sx, sy + 1.) - b.sample(sx, sy - 1.)) * 0.5;
                let reference = a.data[(y + j) as usize * W + (x + i) as usize];
                let diff = f32::from(reference) - b.sample(sx, sy);
                xx += gx * gx;
                xy += gx * gy;
                yy += gy * gy;
                bx += gx * diff;
                by += gy * diff;
                sum_x += gx;
                sum_y += gy;
                sum_error += diff;
            }
        }
        xx -= sum_x * sum_x / 49.;
        xy -= sum_x * sum_y / 49.;
        yy -= sum_y * sum_y / 49.;
        bx -= sum_x * sum_error / 49.;
        by -= sum_y * sum_error / 49.;
        let determinant = xx * yy - xy * xy;
        if determinant < 100. || determinant < 0.01 * (xx + yy).powi(2) {
            break;
        }
        let [dx, dy] = [
            (yy * bx - xy * by) / determinant,
            (xx * by - xy * bx) / determinant,
        ];
        let candidate = [motion[0] + dx, motion[1] + dy];
        if (candidate[0] - initial[0]).abs() > 0.65 || (candidate[1] - initial[1]).abs() > 0.65 {
            break;
        }
        motion = candidate;
    }
    motion
}

// Match coarse to fine and estimate the correlation minimum between pixel centers.
fn offset(a: &[Gray; 5], b: &[Gray; 5], x: usize, y: usize) -> Option<[f32; 2]> {
    offset_near(a, b, x, y, None)
}

fn offset_near(
    a: &[Gray; 5],
    b: &[Gray; 5],
    x: usize,
    y: usize,
    prediction: Option<[i32; 2]>,
) -> Option<[f32; 2]> {
    let mut shift = [0, 0];
    let mut seeded = false;
    let top = if prediction.is_some() { 2 } else { a.len() - 1 };
    for level in (0..=top).rev() {
        let at = [(x >> level) as i32, (y >> level) as i32];
        let width = a[level].width as i32;
        let height = a[level].data.len() as i32 / width;
        if at[0] < 5 || at[1] < 5 || at[0] + 5 >= width || at[1] + 5 >= height {
            continue;
        }
        let center = if seeded {
            shift.map(|s| 2 * s)
        } else {
            prediction.map_or([0, 0], |shift| shift.map(|s| s >> level))
        };
        let radius = if seeded {
            2
        } else if level >= 3 {
            10
        } else {
            7
        };
        let cost = |s| a[level].cost(&b[level], at, s);
        let mut best = f32::INFINITY;
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                let test = [center[0] + dx, center[1] + dy];
                let score = cost(test);
                if score < best {
                    best = score;
                    shift = test;
                }
            }
        }
        // Fine repeating texture can alias in the coarser levels. Also check
        // small changes around the original location at native resolution.
        if level == 0 && (center[0].abs() > 1 || center[1].abs() > 1) {
            for dy in -3..=3 {
                for dx in -3..=3 {
                    let test = [dx, dy];
                    let score = cost(test);
                    if score < best {
                        best = score;
                        shift = test;
                    }
                }
            }
        }
        if !best.is_finite() || (level == 0 && best > 180.) {
            return None;
        }
        seeded = true;
        if level == 0 {
            let [u, v] = shift;
            let fit = |lo: f32, hi: f32| {
                let curvature = lo + hi - 2. * best;
                if !curvature.is_finite() || curvature < 3. {
                    return None;
                }
                let value = 0.5 * (lo - hi) / curvature;
                (value.abs() <= 0.6).then_some(value)
            };
            let mut dx = fit(cost([u - 1, v]), cost([u + 1, v]))?;
            let mut dy = fit(cost([u, v - 1]), cost([u, v + 1]))?;
            // A joint fit accounts for diagonal gradients. Reject straight
            // edges that leave the motion along the edge unconstrained.
            let [sx, sy] = [at[0] + u, at[1] + v];
            if sx < 7 || sy < 7 || sx + 7 >= W as i32 || sy + 7 >= H as i32 {
                return None;
            }
            let (mut xx, mut xy, mut yy, mut bx, mut by) = (0., 0., 0., 0., 0.);
            for j in -5..=5 {
                for i in -5..=5 {
                    let k = (sy + j) as usize * W + (sx + i) as usize;
                    let read = |ix: usize| f32::from(b[0].data[ix]);
                    let gx = (read(k + 1) - read(k - 1)) * 0.5;
                    let gy = (read(k + W) - read(k - W)) * 0.5;
                    let diff =
                        f32::from(a[0].data[(at[1] + j) as usize * W + (at[0] + i) as usize])
                            - read(k);
                    xx += gx * gx;
                    xy += gx * gy;
                    yy += gy * gy;
                    bx += gx * diff;
                    by += gy * diff;
                }
            }
            let determinant = xx * yy - xy * xy;
            if determinant < 0.01 * (xx + yy).powi(2) || determinant < 100. {
                return None;
            }
            dx = 0.25 * dx + 0.75 * (yy * bx - xy * by) / determinant;
            dy = 0.25 * dy + 0.75 * (xx * by - xy * bx) / determinant;
            if dx.abs() > 0.85 || dy.abs() > 0.85 {
                return None;
            }
            return Some(refine(&a[0], &b[0], at, [u as f32 + dx, v as f32 + dy]));
        }
    }
    None
}

fn broad_shift(a: &Gray, b: &Gray) -> Option<[i32; 2]> {
    let mut motions = Vec::new();
    for y in (18..a.data.len() / a.width - 13).step_by(17) {
        for x in (20..a.width - 15).step_by(20) {
            let mut sum = 0.;
            let mut squared = 0.;
            for yy in y - 5..y + 5 {
                for &pixel in &a.data[yy * a.width + x - 5..yy * a.width + x + 5] {
                    let p = f32::from(pixel);
                    sum += p;
                    squared += p * p;
                }
            }
            let variance = (squared - sum * sum / 100.) / 100.;
            if variance < 35. {
                continue;
            }
            let mut best = variance * 0.40 + 8.;
            let mut shift = None;
            for dy in -20..=20 {
                for dx in -24..=24 {
                    let score = a.cost(b, [x as i32, y as i32], [dx, dy]);
                    if score < best {
                        best = score;
                        shift = Some([dx, dy]);
                    }
                }
            }
            if let Some(shift) = shift {
                motions.push(shift);
            }
        }
    }
    let mut support = 0;
    let mut center = [0, 0];
    for &candidate in &motions {
        let mut total = [0, 0];
        let mut count = 0;
        for &motion in &motions {
            let [x, y] = [candidate[0] - motion[0], candidate[1] - motion[1]];
            if x * x + y * y <= 10 {
                count += 1;
                total[0] += motion[0];
                total[1] += motion[1];
            }
        }
        if count > support {
            support = count;
            center = total;
        }
    }
    (support >= 4 && support * 2 >= motions.len() as i32)
        .then(|| center.map(|shift| (8. * shift as f32 / support as f32).round() as i32))
}

fn interpolate(p: &[Pixel], x: f32, y: f32) -> [f32; 3] {
    let i = x as usize + y as usize * W;
    let dx = x.fract();
    let dy = y.fract();
    let right = usize::from(x < (W - 1) as f32);
    let below = if y < (H - 1) as f32 { W } else { 0 };
    std::array::from_fn(|c| {
        let row = |j: usize| f32::from(p[j][c]) * (1. - dx) + f32::from(p[j + right][c]) * dx;
        row(i) * (1. - dy) + row(i + below) * dy
    })
}

fn tile_center(tile: usize) -> [usize; 2] {
    [
        BORDER + tile % COLUMNS * TILE,
        BORDER + tile / COLUMNS * TILE,
    ]
}

#[derive(Clone, Copy)]
struct Alignment {
    shift: [f32; 2],
    bias: [f32; 3],
    error: f32,
}

// Correct bounded local exposure changes on samples outside the fitting
// window. Check the four quadrants separately so an occluder cannot hide
// behind a good average elsewhere on the tile.
fn validate(
    base: &[Pixel],
    other: &[Pixel],
    [x, y]: [usize; 2],
    [dx, dy]: [f32; 2],
) -> Option<Alignment> {
    let mut base_sum = [0.; 3];
    let mut other_sum = [0.; 3];
    let mut samples = [([0.; 3], [0.; 3], 0); 40];
    let mut count = 0;
    for oy in [-14, -9, -4, 4, 9, 14] {
        for ox in [-14, -9, -4, 4, 9, 14] {
            if (-4..=4).contains(&ox) && (-4..=4).contains(&oy) {
                continue;
            }
            let (xx, yy) = (x.wrapping_add_signed(ox), y.wrapping_add_signed(oy));
            let (sx, sy) = (xx as f32 + dx, yy as f32 + dy);
            if sx < 0. || sy < 0. || sx > (W - 1) as f32 || sy > (H - 1) as f32 {
                return None;
            }
            let a = base[yy * W + xx].map(f32::from);
            let b = interpolate(other, sx, sy);
            for channel in 0..3 {
                base_sum[channel] += a[channel];
                other_sum[channel] += b[channel];
            }
            samples[count] = (a, b, usize::from(ox > 0) + 2 * usize::from(oy > 0));
            count += 1;
        }
    }
    let n = count as f32;
    let bias = std::array::from_fn(|c| (base_sum[c] - other_sum[c]) / n);
    if bias.iter().any(|value| value.abs() > 18.) {
        return None;
    }
    let mut quadrant_errors = [0.; 4];
    let mut error = 0.;
    for &(a, b, quadrant) in &samples[..count] {
        let d: [f32; 3] = std::array::from_fn(|c| (a[c] - (b[c] + bias[c])).abs());
        let weighted = (d[0] + 2. * d[1] + d[2]) * 0.25;
        if weighted > 35. {
            return None;
        }
        quadrant_errors[quadrant] += weighted;
        error += weighted;
    }
    if error > 6.5 * n
        || quadrant_errors
            .into_iter()
            .any(|error| error > 8.5 * n / 4.)
    {
        return None;
    }
    Some(Alignment {
        shift: [dx, dy],
        bias,
        error: error / n,
    })
}

fn nearby_shift(alignments: &[Option<Alignment>], tile: usize) -> Option<[f32; 2]> {
    let x = tile % COLUMNS;
    let y = tile / COLUMNS;
    let mut neighbors = [[0.; 2]; 24];
    let mut count = 0;
    for row in y.saturating_sub(2)..=(y + 2).min(ROWS - 1) {
        for col in x.saturating_sub(2)..=(x + 2).min(COLUMNS - 1) {
            let k = row * COLUMNS + col;
            if k != tile {
                if let Some(alignment) = alignments[k].filter(|alignment| alignment.error < 4.) {
                    neighbors[count] = alignment.shift;
                    count += 1;
                }
            }
        }
    }
    let neighbors = &neighbors[..count];
    if neighbors.len() < 2 {
        return None;
    }
    // Find the dominant nearby motion before extending into textureless
    // tiles. An isolated match from repeating texture cannot seed a fill.
    let mut best = 0;
    let mut sum = [0.; 2];
    for &motion in neighbors {
        let mut group_sum = [0.; 2];
        let mut support = 0;
        for &neighbor in neighbors {
            if (motion[0] - neighbor[0]).hypot(motion[1] - neighbor[1]) < 0.8 {
                group_sum[0] += neighbor[0];
                group_sum[1] += neighbor[1];
                support += 1;
            }
        }
        if support > best {
            best = support;
            sum = group_sum;
        }
    }
    (best >= 2 && best * 2 >= count).then(|| sum.map(|axis| axis / best as f32))
}

#[derive(Default, Clone, Copy)]
struct Evidence {
    residual: [f32; 3],
    weight: [f32; 3],
    sources: [u16; 3],
}

fn accumulate(
    base: &[Pixel],
    a: &[Gray; 5],
    other: &[Pixel],
    source: u16,
    grid: &mut [Evidence],
) -> usize {
    let b = Gray::pyramid(other);
    let prediction = broad_shift(&a[3], &b[3]);
    let alignments: Vec<_> = (0..COLUMNS * ROWS)
        .map(|tile| {
            let [x, y] = tile_center(tile);
            prediction
                .and_then(|guess| offset_near(a, &b, x, y, Some(guess)))
                .and_then(|shift| validate(base, other, [x, y], shift))
                .or_else(|| {
                    let shift = offset(a, &b, x, y)?;
                    validate(base, other, [x, y], shift)
                })
        })
        .collect();
    let mut accepted = 0;
    for (tile, direct) in alignments.iter().enumerate() {
        let [x, y] = tile_center(tile);
        let consensus = nearby_shift(&alignments, tile);
        let Some(alignment) = direct.or_else(|| {
            let alignment = validate(base, other, [x, y], consensus?)?;
            (alignment.error <= 4.).then_some(alignment)
        }) else {
            continue;
        };
        let [dx, dy] = alignment.shift;
        if consensus.is_some_and(|motion| {
            (motion[0] - dx).hypot(motion[1] - dy) > 3. && alignment.error > 3.
        }) {
            continue;
        }
        accepted += 1;
        let cx = (x as f32 + dx).round() as i32;
        let cy = (y as f32 + dy).round() as i32;
        for sy in (cy - 16).max(0)..(cy + 16).min(H as i32) {
            for sx in (cx - 16).max(0)..(cx + 16).min(W as i32) {
                let (u, v) = (sx as f32 - dx, sy as f32 - dy);
                let ref_color = interpolate(base, u, v);
                let c = site(sx as usize, sy as usize);
                let sample = other[sy as usize * W + sx as usize];
                let calibrated = |channel| f32::from(sample[channel]) + alignment.bias[channel];
                let delta = calibrated(c) - ref_color[c];
                if delta.abs() >= 30. || (calibrated(1) - ref_color[1]).abs() > 16. {
                    continue;
                }
                let confidence = 1. - delta.abs() / 35.;
                let px = u * 2.;
                let py = v * 2.;
                for yy in py as usize - 1..=py as usize + 2 {
                    for xx in px as usize - 1..=px as usize + 2 {
                        let r = (px - xx as f32).powi(2) + (py - yy as f32).powi(2);
                        let weight = (1. - r * 0.25).max(0.) * confidence;
                        if weight <= 0. {
                            continue;
                        }
                        let e = &mut grid[yy * WIDTH + xx];
                        e.sources[c] |= source;
                        e.residual[c] += weight * delta;
                        e.weight[c] += weight;
                    }
                }
            }
        }
    }
    accepted
}

fn finish(base: &[Pixel], grid: &[Evidence], contributors: usize) -> Result<Stack, String> {
    let mut supported = 0;
    let mut central_supported = 0;
    let mut pixels = Vec::with_capacity(grid.len());
    for (i, e) in grid.iter().enumerate() {
        let x = i % WIDTH;
        let y = i / WIDTH;
        let u = (x as f32 * 0.5).min((W - 1) as f32);
        let v = (y as f32 * 0.5).min((H - 1) as f32);
        let p = interpolate(base, u, v);
        let multiple = e.sources.map(|sources| sources.count_ones() >= 2);
        let supported_here = multiple.into_iter().any(|enough| enough);
        supported += usize::from(supported_here);
        central_supported += usize::from(
            supported_here
                && (WIDTH / 4..3 * WIDTH / 4).contains(&x)
                && (HEIGHT / 4..3 * HEIGHT / 4).contains(&y),
        );
        pixels.push(std::array::from_fn(|c| {
            let correction = if multiple[c]
                && !(x.is_multiple_of(2) && y.is_multiple_of(2) && site(x / 2, y / 2) == c)
            {
                e.residual[c] / (e.weight[c] + 0.4)
            } else {
                0.
            };
            (p[c] + correction).round().clamp(0., 255.) as u8
        }));
    }
    let coverage = supported as f32 / grid.len() as f32;
    let central_coverage = central_supported as f32 * 4. / grid.len() as f32;
    // A textured object can occupy a small central area of a room view.
    // Use a lower bound there while reporting the actual frame-wide support.
    if coverage < 0.075 && central_coverage < 0.035 {
        return Err(format!(
            "Too little matching detail ({:.1}% of the center). Choose a steadier HD view with at least two nearby photos.",
            central_coverage * 100.
        ));
    }
    Ok(Stack {
        pixels: Arc::new(pixels),
        coverage,
        contributors,
    })
}

pub fn combine(views: &[PathBuf], index: usize) -> Result<Stack, String> {
    let folder = views.get(index).ok_or("Choose a view in the recording.")?;
    let rgb =
        crate::replay::hd_pixels(folder).map_err(|_| "Choose an intact HD color recording.")?;
    let references = views[index.saturating_sub(7)..views.len().min(index + 8)]
        .iter()
        .filter(|path| *path != folder)
        .filter_map(|path| crate::replay::hd_pixels(path).ok());
    combine_pixels(&rgb, references)
}

pub fn combine_pixels(
    rgb: &[Pixel],
    references: impl IntoIterator<Item = impl AsRef<[Pixel]>>,
) -> Result<Stack, String> {
    let size = |len| len == W * H || len == W * (H + 1);
    if !size(rgb.len()) {
        return Err("Choose a native HD color recording or view.".into());
    }
    let mosaic: Vec<_> = rgb[..W * H]
        .iter()
        .enumerate()
        .map(|(i, p)| p[site(i % W, i / W)])
        .collect();
    let base = crate::hires::demosaic(&mosaic);
    let a = Gray::pyramid(&base);
    let mut grid = vec![Evidence::default(); WIDTH * HEIGHT];
    let mut contributors = 1;
    for (slot, data) in references.into_iter().take(MAX_REFERENCES).enumerate() {
        let data = data.as_ref();
        if !size(data.len()) || std::ptr::eq(data.as_ptr(), rgb.as_ptr()) {
            continue;
        }
        if accumulate(&base, &a, &data[..W * H], 1 << slot, &mut grid) > 0 {
            contributors += 1;
        }
    }
    finish(&base, &grid, contributors)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shifted_samples_improve_error_against_unseen_subpixels() {
        fn chart(x: f32, y: f32) -> u8 {
            (128.
                + 37. * (0.26 * x + 0.2 * y).sin()
                + 23. * (0.53 * y - 0.16 * x).cos()
                + 16. * (0.34 * x + 0.78 * y).cos()
                + 13. * (0.83 * x - 0.04 * y).sin())
            .round() as u8
        }
        let image = |dx, dy| {
            (0..W * H)
                .map(|i| [chart((i % W) as f32 - dx, (i / W) as f32 - dy); 3])
                .collect::<Vec<_>>()
        };
        let base = image(0., 0.);
        let a = Gray::pyramid(&base);
        let mut grid = vec![Evidence::default(); WIDTH * HEIGHT];
        for (slot, (x, y)) in [(1.45, -1.53), (-2.51, 1.5), (0.4, 0.41), (-1.55, -1.54)]
            .into_iter()
            .enumerate()
        {
            let other = image(x, y);
            let count = accumulate(&base, &a, &other, 1 << slot, &mut grid);
            println!("{slot} -> {count} tiles");
            assert!(count > 0);
        }
        let result = finish(&base, &grid, 5).unwrap();
        let mut before = 0u64;
        let mut after = 0u64;
        for i in (0..grid.len()).step_by(7) {
            let u = ((i % WIDTH) as f32 * 0.5).min((W - 1) as f32);
            let v = ((i / WIDTH) as f32 * 0.5).min((H - 1) as f32);
            let truth = chart(u, v);
            before += u64::from(truth.abs_diff(interpolate(&base, u, v)[1].round() as u8)).pow(2);
            after += u64::from(truth.abs_diff(result.pixels[i][1])).pow(2);
        }
        println!("Chart green channel squared error before {before} after {after}");
        assert!(after < before);
        assert_eq!(result.pixels[0], base[0]);
        for (i, rgb) in base.iter().enumerate() {
            let (x, y) = (i % W, i / W);
            let measured = site(x, y);
            assert_eq!(result.pixels[2 * (y * WIDTH + x)][measured], rgb[measured]);
        }
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("detail.png");
        std::fs::write(&file, b"old").unwrap();
        assert!(result.save(&file).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"old");
    }
    #[test]
    fn rejects_unconstrained_flat_alignment() {
        let gray = Gray::pyramid(&vec![[126; 3]; W * H]);
        assert_eq!(offset(&gray, &gray, 48, 48), None);
    }

    #[test]
    fn refuses_occluders_and_accepts_short_holds_with_real_offsets() {
        let image = |dx: f32, dy: f32| {
            (0..W * H)
                .map(|i| {
                    let x = (i % W) as f32 - dx;
                    let y = (i / W) as f32 - dy;
                    let wave = 108.
                        + 30. * (0.16 * x + 0.31 * y).sin()
                        + 25. * (0.37 * y - 0.12 * x).cos();
                    [wave as u8, (wave + 32.) as u8, (wave + 19.) as u8]
                })
                .collect::<Vec<_>>()
        };
        let base = image(0., 0.);
        let a = image(0.42, 0.53);
        let mut b = image(-0.62, -0.34);
        let (x, y) = (W / 2, H / 2);
        for row in y - 18..y + 18 {
            b[row * W + x - 18..row * W + x + 18].fill([245, 15, 40]);
        }
        assert!(validate(&base, &b, [x, y], [-0.62, -0.34]).is_none());
        let result = combine_pixels(&base, [&a, &b]).unwrap();
        assert_eq!(result.contributors, 3);
        assert!(result.coverage > 0.10);
        assert!(result.pixels[2 * (y * WIDTH + x)][1] > 15);
    }
}
