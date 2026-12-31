use crate::{hires, Frame};
use nalgebra::{SMatrix, SVector};
use std::collections::HashMap;

const WIDTH: usize = 640;
const HEIGHT: usize = 480;
const PIXELS: usize = WIDTH * HEIGHT;
const TERMS: usize = 11;
const TILE: usize = 80;
const TILE_COLUMNS: usize = WIDTH / TILE;
const TILE_ROWS: usize = HEIGHT / TILE;
const TILE_COUNT: usize = TILE_COLUMNS * TILE_ROWS;
const MIN_MATCHES: usize = 160;
type Basis = SVector<f64, TERMS>;
type Coefficients = SMatrix<f64, TERMS, 2>;

struct Match {
    source: usize,
    basis: Basis,
    shift: SVector<f64, 2>,
}

fn packed(rgb: [u8; 3]) -> u32 {
    u32::from_le_bytes([rgb[0], rgb[1], rgb[2], 0])
}

fn basis(x: usize, y: usize, depth: u16) -> Basis {
    let x = (x as f64 - 320.) / 320.;
    let y = (y as f64 - 240.) / 240.;
    let xx = x * x;
    let yy = y * y;
    Basis::from_row_slice(&[
        1.,
        x,
        y,
        xx,
        yy,
        x * y,
        xx * x,
        yy * y,
        xx * y,
        x * yy,
        1000. / f64::from(depth) - 1.,
    ])
}

fn fit(samples: &[Match]) -> Option<Coefficients> {
    let mut normal = SMatrix::<f64, TERMS, TERMS>::zeros();
    let mut rhs = Coefficients::zeros();
    for sample in samples {
        normal += sample.basis * sample.basis.transpose();
        rhs += sample.basis * sample.shift.transpose();
    }
    // Some views have nearly constant depth. Keep poorly constrained terms
    // from growing large when the data only supports a simpler correction.
    for diagonal in 1..TERMS {
        normal[(diagonal, diagonal)] += 1e-5 * samples.len() as f64;
    }
    Some(normal.cholesky()?.solve(&rhs))
}

fn tile(index: usize) -> usize {
    index / WIDTH / TILE * TILE_COLUMNS + index % WIDTH / TILE
}

/// Older archives contain both the native photo and its depth-aligned RGB.
/// Recover their correspondence only where the saved RGB supports it.
pub(crate) fn recover(frame: &mut Frame, pixels: &[[u8; 3]]) -> bool {
    if frame.width != WIDTH
        || frame.height != HEIGHT
        || frame.depth.len() != PIXELS
        || frame.rgb.len() != PIXELS
        || crate::photos::hd_height(pixels.len()).is_none()
    {
        return false;
    }
    if frame.color_uv.len() == PIXELS {
        return true;
    }

    let mut unique = HashMap::with_capacity(PIXELS);
    let mut medium = Vec::with_capacity(PIXELS);
    for index in 0..PIXELS {
        let rgb = packed(hires::sample_registered(
            pixels,
            index % WIDTH,
            index / WIDTH,
        ));
        medium.push(rgb);
        if rgb != 0 {
            unique
                .entry(rgb)
                .and_modify(|target| *target = PIXELS)
                .or_insert(index);
        }
    }

    let mut samples = Vec::new();
    for index in (0..PIXELS).step_by(7) {
        let depth = frame.depth[index];
        if depth < 350 {
            continue;
        }
        if let Some(&target) = unique
            .get(&packed(frame.rgb[index]))
            .filter(|&&target| target < PIXELS)
        {
            let x = index % WIDTH;
            let y = index / WIDTH;
            let u = target % WIDTH;
            let v = target / WIDTH;
            let dx = u as f64 - x as f64;
            let dy = v as f64 - y as f64;
            if dx.abs() <= 90. && dy.abs() <= 30. {
                samples.push(Match {
                    source: index,
                    basis: basis(x, y, depth),
                    shift: SVector::<f64, 2>::new(dx, dy),
                });
            }
        }
    }
    let initial_matches = samples.len();
    for limit in [3., 1.5, 1.] {
        if samples.len() < MIN_MATCHES {
            return false;
        }
        let Some(model) = fit(&samples) else {
            return false;
        };
        samples.retain(|sample| {
            (model.transpose() * sample.basis - sample.shift)
                .abs()
                .max()
                <= limit
        });
    }
    if samples.len() < MIN_MATCHES || samples.len() * 3 < initial_matches * 2 {
        return false;
    }
    let Some(model) = fit(&samples) else {
        return false;
    };
    let mut tiles = [0; TILE_COUNT];
    for sample in samples {
        tiles[tile(sample.source)] += 1;
    }
    if tiles.iter().filter(|&&count| count >= 8).count() < 6 {
        return false;
    }

    let mut coordinates = vec![[0; 2]; PIXELS];
    let mut recovered = 0;
    for (index, uv) in coordinates.iter_mut().enumerate() {
        let rgb = packed(frame.rgb[index]);
        let depth = frame.depth[index];
        if rgb == 0 || depth < 350 || tiles[tile(index)] < 8 {
            continue;
        }
        let x = index % WIDTH;
        let y = index / WIDTH;
        let offset = model.transpose() * basis(x, y, depth);
        let u = x as f64 + offset[0];
        let v = y as f64 + offset[1];
        let Some((matched_x, matched_y)) = verified(&medium, rgb, u, v) else {
            continue;
        };
        // The matched medium pixel bounds the fractional estimate. Map its
        // center to the center between the original photo's four RGB samples.
        let u = u.clamp(matched_x as f64 - 0.5, matched_x as f64 + 0.5);
        let v = v.clamp(matched_y as f64 - 0.5, matched_y as f64 + 0.5);
        *uv = [
            normalize(u, hires::WIDTH),
            normalize(v, pixels.len() / hires::WIDTH),
        ];
        recovered += 1;
    }
    if recovered < MIN_MATCHES {
        return false;
    }
    frame.color_uv = coordinates;
    true
}

fn verified(medium: &[u32], rgb: u32, u: f64, v: f64) -> Option<(usize, usize)> {
    if !(-0.8..=WIDTH as f64 - 0.2).contains(&u) || !(-0.8..=HEIGHT as f64 - 0.2).contains(&v) {
        return None;
    }
    let mut matched = None;
    for y in ((v - 0.8).ceil() as usize)..=((v + 0.8).floor() as usize).min(HEIGHT - 1) {
        for x in ((u - 0.8).ceil() as usize)..=((u + 0.8).floor() as usize).min(WIDTH - 1) {
            if medium[y * WIDTH + x] == rgb && matched.replace((x, y)).is_some() {
                return None;
            }
        }
    }
    matched
}

fn normalize(coordinate: f64, size: usize) -> u16 {
    let pixel = (2. * coordinate + 1.).clamp(0.5, size as f64 - 0.5);
    (pixel / size as f64 * f64::from(u16::MAX)).round() as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovers_depth_dependent_offsets_and_preserves_invalid_samples() {
        let color = |index: usize| {
            let [red, green, blue, _] = (index as u32 + 1).to_le_bytes();
            [red, green, blue]
        };
        let pixels: Vec<_> = (0..hires::WIDTH * hires::HEIGHT)
            .map(|i| color(i / hires::WIDTH / 2 * WIDTH + i % hires::WIDTH / 2))
            .collect();
        let depth: Vec<u16> = (0..PIXELS)
            .map(|i| [600, 800, 1200, 1500][(i % WIDTH / 12 + i / WIDTH / 9) % 4])
            .collect();
        let mut frame = Frame {
            width: WIDTH,
            height: HEIGHT,
            rgb: (0..PIXELS)
                .map(|i| {
                    let u = i % WIDTH + 2 + 12000 / usize::from(depth[i]);
                    let v = i / WIDTH + 3;
                    if u < WIDTH && v < HEIGHT - 1 {
                        color(v * WIDTH + u)
                    } else {
                        [0; 3]
                    }
                })
                .collect(),
            depth,
            color_uv: Vec::new(),
            fx: 580.,
            fy: 580.,
            cx: 320.,
            cy: 240.,
        };
        frame.depth[0] = 0;
        let outlier = 100 * WIDTH + 100;
        frame.rgb[outlier] = color(100 * WIDTH + 130);
        assert!(!recover(&mut frame, &pixels[..100]));
        assert!(recover(&mut frame, &pixels));
        assert_eq!(frame.color_uv[0], [0; 2]);
        assert_eq!(frame.color_uv[outlier], [0; 2]);
        assert_eq!(frame.color_uv[PIXELS - 1], [0; 2]);
        assert_eq!(
            frame.color_uv[240 * WIDTH + 300],
            [
                normalize(310., hires::WIDTH),
                normalize(243., hires::HEIGHT)
            ]
        );
    }

    #[test]
    fn rejects_ambiguous_local_colors() {
        let mut medium = vec![0; PIXELS];
        medium[110 * WIDTH + 52] = 7;
        assert_eq!(verified(&medium, 7, 52.4, 110.2), Some((52, 110)));
        medium[110 * WIDTH + 53] = 7;
        assert_eq!(verified(&medium, 7, 52.4, 110.2), None);
        assert_eq!(verified(&medium, 7, 52., 110.), Some((52, 110)));
    }
}
