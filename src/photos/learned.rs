#[path = "learned/weights.rs"]
mod weights;
use weights::{WEIGHTS, WEIGHT_SCALE};

const MAX_PIXELS: usize = 128 * 128;
const MAX_CHANGE: i32 = 20;

/// Upscale a small print crop by 2× with a local learned residual.
/// Invalid or oversized inputs return an empty image.
pub fn upscale_print(src: &[[u8; 3]], width: usize, height: usize) -> Vec<[u8; 3]> {
    if width == 0
        || height == 0
        || width.checked_mul(height) != Some(src.len())
        || src.len() > MAX_PIXELS
    {
        return Vec::new();
    }
    let luma: Vec<i32> = src
        .iter()
        .map(|&[r, g, b]| (54 * i32::from(r) + 183 * i32::from(g) + 19 * i32::from(b) + 128) / 256)
        .collect();
    let pitch = width * 2;
    let mut result = vec![[0; 3]; src.len() * 4];
    for y in 0..height {
        let rows = neighbors(y, height).map(|row| row * width);
        for x in 0..width {
            let columns = neighbors(x, width);
            let center = luma[y * width + x];
            let luminance = std::array::from_fn(|i| luma[rows[i / 5] + columns[i % 5]]);
            let kernels = direction(&luminance).map(|bin| &WEIGHTS[bin]);
            let difference = luminance.map(|value| value - center);
            let (minimum, maximum) = local_range(src, rows, columns);
            for phase in 0..4 {
                let dx = 1 + 2 * (phase % 2);
                let dy = 1 + 2 * (phase / 2);
                let samples = [
                    src[rows[2] + columns[2]],
                    src[rows[2] + columns[dx]],
                    src[rows[dy] + columns[2]],
                    src[rows[dy] + columns[dx]],
                ];
                let mut lift = kernels.map_or(0, |kernels| {
                    let sum = kernels[phase]
                        .iter()
                        .zip(difference)
                        .map(|(&weight, value)| i32::from(weight) * value)
                        .sum::<i32>();
                    ((sum + WEIGHT_SCALE / 2).div_euclid(WEIGHT_SCALE))
                        .clamp(-MAX_CHANGE, MAX_CHANGE)
                });
                let color: [i32; 3] = std::array::from_fn(|c| {
                    let [a, b, d, e] = samples.map(|pixel| i32::from(pixel[c]));
                    (9 * a + 3 * b + 3 * d + e + 8) / 16
                });
                // Share the luminance correction across channels. Clamp it
                // to the intersection of each measured local channel range.
                // This keeps new colors and overshoot out of the result.
                let lower = (0..3)
                    .map(|c| i32::from(minimum[c]) - color[c])
                    .max()
                    .unwrap_or(0);
                let upper = (0..3)
                    .map(|c| i32::from(maximum[c]) - color[c])
                    .min()
                    .unwrap_or(0);
                lift = lift.clamp(lower, upper);
                result[(y * 2 + phase / 2) * pitch + x * 2 + phase % 2] =
                    color.map(|value| (value + lift) as u8);
            }
        }
    }
    result
}

fn neighbors(index: usize, length: usize) -> [usize; 5] {
    [
        index.saturating_sub(2),
        index.saturating_sub(1),
        index,
        (index + 1).min(length - 1),
        (index + 2).min(length - 1),
    ]
}

fn direction(luma: &[i32; 25]) -> Option<usize> {
    let dx = [luma[8] - luma[6], luma[13] - luma[11], luma[18] - luma[16]];
    let dy = [luma[16] - luma[6], luma[17] - luma[7], luma[18] - luma[8]];
    let dot = |a: [i32; 3], b: [i32; 3]| a.into_iter().zip(b).map(|(x, y)| x * y).sum::<i32>();
    let [xx, yy] = [dot(dx, dx), dot(dy, dy)];
    let xy = dot(dx, dy);
    if xx + yy < 500 {
        None
    } else if xx > 2 * yy {
        Some(0)
    } else if yy > 2 * xx {
        Some(1)
    } else if 4 * i64::from(xy).pow(2) > i64::from(xx) * i64::from(yy) {
        Some(if xy >= 0 { 2 } else { 3 })
    } else {
        Some(4)
    }
}

fn local_range(src: &[[u8; 3]], rows: [usize; 5], columns: [usize; 5]) -> ([u8; 3], [u8; 3]) {
    let mut minimum = [u8::MAX; 3];
    let mut maximum = [0; 3];
    for &row in &rows[1..4] {
        for &column in &columns[1..4] {
            for (c, value) in src[row + column].into_iter().enumerate() {
                minimum[c] = minimum[c].min(value);
                maximum[c] = maximum[c].max(value);
            }
        }
    }
    (minimum, maximum)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_colors_and_invalid_inputs() {
        assert_eq!(upscale_print(&[[193, 18, 66]], 1, 1), [[193, 18, 66]; 4]);
        assert!(upscale_print(&[], 0, 0).is_empty());
        assert!(upscale_print(&[], usize::MAX, 2).is_empty());
        assert!(upscale_print(&[[2; 3]; 4], 2, 1).is_empty());
        assert!(upscale_print(&vec![[2; 3]; MAX_PIXELS + 1], MAX_PIXELS + 1, 1).is_empty());
    }

    #[test]
    fn preserves_color_differences_and_strictly_bounds_every_pixel() {
        let width = 9;
        let height = 7;
        let image: Vec<_> = (0..width * height)
            .map(|i| {
                let shade = ((i % width * 3 + i / width * 7) % 11 * 16) as u8;
                [shade, shade + 20, shade + 40]
            })
            .collect();
        let result = upscale_print(&image, width, height);
        assert_eq!(result.len(), width * height * 4);
        let mut changed = 0;
        for (i, rgb) in result.into_iter().enumerate() {
            let [x, y] = [i % (2 * width), i / (2 * width)];
            let columns = neighbors(x / 2, width);
            let rows = neighbors(y / 2, height).map(|row| row * width);
            let (lo, hi) = local_range(&image, rows, columns);
            let u = columns[1 + 2 * (x % 2)];
            let v = rows[1 + 2 * (y % 2)];
            let base = (9 * i32::from(image[rows[2] + columns[2]][0])
                + 3 * i32::from(image[rows[2] + u][0])
                + 3 * i32::from(image[v + columns[2]][0])
                + i32::from(image[v + u][0])
                + 8)
                / 16;
            for (c, value) in rgb.into_iter().enumerate() {
                assert!((lo[c]..=hi[c]).contains(&value));
                assert!((i32::from(value) - base - 20 * c as i32).abs() <= MAX_CHANGE);
            }
            assert_eq!(rgb[1] - rgb[0], 20);
            assert_eq!(rgb[2] - rgb[1], 20);
            changed += usize::from(i32::from(rgb[0]) != base);
        }
        assert!(changed > 20);
    }
}
