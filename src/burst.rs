//! Local subpixel reconstruction from the measured GRBG sites in archived HD photos.
use crate::hires::{HEIGHT as H, WIDTH as W};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

const TILE: usize = 32;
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
    fn pyramid(pixels: &[Pixel]) -> [Self; 3] {
        let full = Self {
            width: W,
            data: pixels
                .iter()
                .map(|p| ((u16::from(p[0]) + 2 * u16::from(p[1]) + u16::from(p[2]) + 2) / 4) as u8)
                .collect(),
        };
        let half = full.half();
        let quarter = half.half();
        [full, half, quarter]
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
}

// Match coarse to fine and estimate the correlation minimum between pixel centers.
fn offset(a: &[Gray; 3], b: &[Gray; 3], x: usize, y: usize) -> Option<[f32; 2]> {
    let mut shift = [0, 0];
    for level in (0..=2).rev() {
        let at = [(x >> level) as i32, (y >> level) as i32];
        let center = shift.map(|s| 2 * s);
        let radius = if level == 2 { 7 } else { 2 };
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
            return Some([u as f32 + dx, v as f32 + dy]);
        }
    }
    None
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

#[derive(Default, Clone, Copy)]
struct Evidence {
    residual: [f32; 3],
    weight: [f32; 3],
    sources: u16,
}

fn accumulate(
    base: &[Pixel],
    a: &[Gray; 3],
    other: &[Pixel],
    source: u16,
    grid: &mut [Evidence],
) -> usize {
    let b = Gray::pyramid(other);
    let mut accepted = 0;
    for y in (24..H - 23).step_by(TILE) {
        for x in (24..W - 23).step_by(TILE) {
            let Some([dx, dy]) = offset(a, &b, x, y) else {
                continue;
            };
            // Validate an outer ring independent of the patch used for the fit.
            let mut errors = 0.;
            let mut count = 0;
            for yy in (y - 14..y + 15).step_by(7) {
                for xx in (x - 14..x + 15).step_by(7) {
                    if xx == x && yy == y {
                        continue;
                    }
                    let (sx, sy) = (xx as f32 + dx, yy as f32 + dy);
                    if sx < 0. || sy < 0. || sx > (W - 1) as f32 || sy > (H - 1) as f32 {
                        continue;
                    }
                    let p = interpolate(other, sx, sy);
                    let q = base[yy * W + xx];
                    errors += (p[1] - f32::from(q[1])).abs();
                    count += 1;
                }
            }
            if count < 20 || errors > 6.5 * count as f32 {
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
                    let delta = f32::from(sample[c]) - ref_color[c];
                    if delta.abs() >= 20. || (f32::from(sample[1]) - ref_color[1]).abs() > 14. {
                        continue;
                    }
                    let confidence = 1. - delta.abs() / 20.;
                    let px = u * 2. + 0.5;
                    let py = v * 2. + 0.5;
                    for yy in py as usize - 1..=py as usize + 2 {
                        for xx in px as usize - 1..=px as usize + 2 {
                            let r = (px - xx as f32).powi(2) + (py - yy as f32).powi(2);
                            let weight = (1. - r * 0.25).max(0.) * confidence;
                            if weight <= 0. {
                                continue;
                            }
                            let e = &mut grid[yy * WIDTH + xx];
                            e.sources |= source;
                            e.residual[c] += weight * delta;
                            e.weight[c] += weight;
                        }
                    }
                }
            }
        }
    }
    accepted
}

fn finish(base: &[Pixel], grid: &[Evidence], contributors: usize) -> Result<Stack, String> {
    let mut supported = 0;
    let mut pixels = Vec::with_capacity(grid.len());
    for (i, e) in grid.iter().enumerate() {
        let u = ((i % WIDTH) as f32 * 0.5 - 0.25).clamp(0., (W - 1) as f32);
        let v = ((i / WIDTH) as f32 * 0.5 - 0.25).clamp(0., (H - 1) as f32);
        let p = interpolate(base, u, v);
        let multiple = e.sources.count_ones() >= 2;
        supported += usize::from(multiple);
        pixels.push(std::array::from_fn(|c| {
            let correction = if multiple {
                e.residual[c] / (e.weight[c] + 0.65)
            } else {
                0.
            };
            (p[c] + correction).round().clamp(0., 255.) as u8
        }));
    }
    let coverage = supported as f32 / grid.len() as f32;
    if coverage < 0.075 {
        return Err("Too little matching detail. Choose a steadier HD view with at least two nearby photos.".into());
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
    let mosaic: Vec<_> = rgb
        .iter()
        .enumerate()
        .map(|(i, p)| p[site(i % W, i / W)])
        .collect();
    let base = crate::hires::demosaic(&mosaic);
    let a = Gray::pyramid(&base);
    let mut grid = vec![Evidence::default(); WIDTH * HEIGHT];
    let mut contributors = 1;
    for (slot, path) in views[index.saturating_sub(5)..views.len().min(index + 6)]
        .iter()
        .enumerate()
    {
        if path == folder {
            continue;
        }
        let Ok(data) = crate::replay::hd_pixels(path) else {
            continue;
        };
        if accumulate(&base, &a, &data, 1 << slot, &mut grid) > 0 {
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
            let u = ((i % WIDTH) as f32 * 0.5 - 0.25).clamp(0., (W - 1) as f32);
            let v = ((i / WIDTH) as f32 * 0.5 - 0.25).clamp(0., (H - 1) as f32);
            let truth = chart(u, v);
            before += u64::from(truth.abs_diff(interpolate(&base, u, v)[1].round() as u8)).pow(2);
            after += u64::from(truth.abs_diff(result.pixels[i][1])).pow(2);
        }
        println!("Chart green channel squared error before {before} after {after}");
        assert!(after < before);
        assert_eq!(result.pixels[0], base[0]);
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
}
