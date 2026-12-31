//! Native Kinect v1 high-resolution Bayer capture.
use std::{sync::OnceLock, thread};

pub const WIDTH: usize = 1280;
// Our Kinect 360 supplies 960 rows in the mode advertised as 1024. The
// libfreenect parser drops the short final packet as an early end-of-frame,
// so return only the 959 complete rows that reach the chunk callback.
pub const HEIGHT: usize = 959;
pub const COMPLETE_HEIGHT: usize = 960;
const PACKET_BYTES: usize = 1908;
const PIXELS: usize = WIDTH * HEIGHT;

#[derive(Default)]
pub(crate) struct Packets {
    buffer: Vec<u8>,
}

impl Packets {
    pub(crate) fn push(&mut self, number: usize, data: &[u8]) -> Option<Vec<u8>> {
        if number == 0 {
            self.buffer.clear();
            self.buffer.reserve(PIXELS);
        }
        if number.checked_mul(PACKET_BYTES) != Some(self.buffer.len()) || data.len() != PACKET_BYTES
        {
            self.buffer.clear();
            return None;
        }
        self.buffer
            .extend_from_slice(&data[..data.len().min(PIXELS - self.buffer.len())]);
        (self.buffer.len() == PIXELS).then(|| std::mem::take(&mut self.buffer))
    }
}

pub(crate) fn demosaic(bayer: &[u8]) -> Vec<[u8; 3]> {
    demosaic_frame::<WIDTH, HEIGHT>(bayer)
}

pub(crate) fn demosaic_complete(bayer: &[u8]) -> Vec<[u8; 3]> {
    demosaic_frame::<WIDTH, COMPLETE_HEIGHT>(bayer)
}

pub(crate) fn demosaic_standard(bayer: &[u8]) -> Vec<[u8; 3]> {
    demosaic_frame::<640, 480>(bayer)
}

fn demosaic_frame<const W: usize, const H: usize>(bayer: &[u8]) -> Vec<[u8; 3]> {
    let rows = &bayer.as_chunks::<W>().0[..H];
    let mut pixels = vec![[0; 3]; W * H];
    let output = pixels.as_chunks_mut::<W>().0;
    static THREADS: OnceLock<usize> = OnceLock::new();
    let threads = if W == WIDTH {
        *THREADS.get_or_init(|| {
            thread::available_parallelism().map_or(1, |n| (n.get() / 2).clamp(1, 3))
        })
    } else {
        1
    };
    let parallel = threads > 1
        && thread::scope(|scope| {
            let strip_height = H.div_ceil(threads);
            for (i, strip) in output.chunks_mut(strip_height).enumerate() {
                let start = i * strip_height;
                if i + 1 == threads {
                    demosaic_rows::<W, H>(rows, start, strip);
                } else if thread::Builder::new()
                    .name("kinect-bayer-rows".into())
                    .spawn_scoped(scope, move || demosaic_rows::<W, H>(rows, start, strip))
                    .is_err()
                {
                    return false;
                }
            }
            true
        });
    if !parallel {
        demosaic_rows::<W, H>(rows, 0, output);
    }
    pixels
}

fn demosaic_rows<const W: usize, const H: usize>(
    rows: &[[u8; W]],
    start: usize,
    output: &mut [[[u8; 3]; W]],
) {
    // Chroma needs green from the adjoining rows. Each strip reconstructs
    // its own one-row halo from the same raw neighbors as a full frame.
    let green_start = start.saturating_sub(1);
    let end = (start + output.len() + 1).min(H);
    let mut green = rows[green_start..end].as_flattened().to_vec();
    for (i, green_row) in green.as_chunks_mut::<W>().0.iter_mut().enumerate() {
        let y = i + green_start;
        let [up, down] = adjacent(y, H);
        let [up_two, down_two] = two_away(y, H);
        let center = &rows[y];
        let (upper, lower) = (&rows[up], &rows[down]);
        let (far_upper, far_lower) = (&rows[up_two], &rows[down_two]);
        let interpolate = |x: usize, left, right, left_two, right_two| {
            let value = i32::from(center[x]);
            let horizontal = green_axis(
                center[left],
                center[right],
                center[left_two],
                center[right_two],
                value,
            );
            let vertical = green_axis(upper[x], lower[x], far_upper[x], far_lower[x], value);
            choose_axis(horizontal, vertical)
        };
        let first = 1 - y % 2;
        let last = W - 2 + first;
        let [left, right] = adjacent(first, W);
        let [left_two, right_two] = two_away(first, W);
        green_row[first] = interpolate(first, left, right, left_two, right_two);
        for x in (first + 2..last).step_by(2) {
            green_row[x] = interpolate(x, x - 1, x + 1, x - 2, x + 2);
        }
        let [left, right] = adjacent(last, W);
        let [left_two, right_two] = two_away(last, W);
        green_row[last] = interpolate(last, left, right, left_two, right_two);
    }

    let green = green.as_chunks::<W>().0;
    for (i, row) in output.iter_mut().enumerate() {
        let y = start + i;
        let [up, down] = adjacent(y, H);
        let raw_rows = [&rows[up], &rows[y], &rows[down]];
        let green_rows = [
            &green[up - green_start],
            &green[y - green_start],
            &green[down - green_start],
        ];
        if y.is_multiple_of(2) {
            chroma_row::<W, true>(raw_rows, green_rows, row);
        } else {
            chroma_row::<W, false>(raw_rows, green_rows, row);
        }
    }
}

fn chroma_row<const W: usize, const RED_ROW: bool>(
    [upper, center, lower]: [&[u8; W]; 3],
    [green_up, green, green_down]: [&[u8; W]; 3],
    rgb: &mut [[u8; 3]; W],
) {
    let at_green = |x: usize, left: usize, right: usize| {
        let g = green[x];
        let horizontal = chroma_axis(
            g,
            (center[left], green[left]),
            (center[right], green[right]),
        )
        .0;
        let vertical = chroma_axis(g, (upper[x], green_up[x]), (lower[x], green_down[x])).0;
        if RED_ROW {
            [horizontal, g, vertical]
        } else {
            [vertical, g, horizontal]
        }
    };
    let at_color = |x: usize, left: usize, right: usize| {
        let g = green[x];
        let a = chroma_axis(
            g,
            (upper[left], green_up[left]),
            (lower[right], green_down[right]),
        );
        let b = chroma_axis(
            g,
            (upper[right], green_up[right]),
            (lower[left], green_down[left]),
        );
        let opposite = choose_axis(a, b);
        if RED_ROW {
            [center[x], g, opposite]
        } else {
            [opposite, g, center[x]]
        }
    };
    if RED_ROW {
        rgb[0] = at_green(0, 1, 1);
        for x in (1..W - 1).step_by(2) {
            rgb[x] = at_color(x, x - 1, x + 1);
            rgb[x + 1] = at_green(x + 1, x, x + 2);
        }
        rgb[W - 1] = at_color(W - 1, W - 2, W - 2);
    } else {
        rgb[0] = at_color(0, 1, 1);
        for x in (1..W - 1).step_by(2) {
            rgb[x] = at_green(x, x - 1, x + 1);
            rgb[x + 1] = at_color(x + 1, x, x + 2);
        }
        rgb[W - 1] = at_green(W - 1, W - 2, W - 2);
    }
}

fn adjacent(index: usize, limit: usize) -> [usize; 2] {
    [
        if index == 0 { 1 } else { index - 1 },
        if index + 1 == limit {
            index - 1
        } else {
            index + 1
        },
    ]
}

fn two_away(index: usize, limit: usize) -> [usize; 2] {
    [
        index.abs_diff(2),
        if index + 2 >= limit {
            2 * limit - 4 - index
        } else {
            index + 2
        },
    ]
}

// The same CFA channel two pixels away supplies a curvature correction.
// Limit it to the neighboring greens to keep a sharp edge from overshooting.
fn green_axis(a: u8, b: u8, far_a: u8, far_b: u8, center: i32) -> (u8, i32) {
    let [a, b, far_a, far_b] = [a, b, far_a, far_b].map(i32::from);
    let curvature = 2 * center - far_a - far_b;
    let green = ((2 * (a + b) + curvature + 2) >> 2).clamp(a.min(b), a.max(b));
    (green as u8, (a - b).abs() + curvature.abs())
}

// Interpolate color differences from the denser green channel. Samples on
// the same side of a strong edge get preference over those across the edge.
fn chroma_axis(g: u8, (a, green_a): (u8, u8), (b, green_b): (u8, u8)) -> (u8, i32) {
    let [g, a, b, green_a, green_b] = [g, a, b, green_a, green_b].map(i32::from);
    let near_a = (g - green_a).abs();
    let near_b = (g - green_b).abs();
    let delta_a = a - green_a;
    let delta_b = b - green_b;
    let delta = prefer_direction(delta_a, near_a, delta_b, near_b, 12);
    let color = (g + delta).clamp(a.min(b), a.max(b)) as u8;
    (color, near_a + near_b + (delta_a - delta_b).abs())
}

fn choose_axis((a, cost_a): (u8, i32), (b, cost_b): (u8, i32)) -> u8 {
    prefer_direction(i32::from(a), cost_a, i32::from(b), cost_b, 8) as u8
}

fn prefer_direction(a: i32, cost_a: i32, b: i32, cost_b: i32, margin: i32) -> i32 {
    let mean = (a + b + 1) >> 1;
    let weight_a = i32::from(cost_a + margin < cost_b);
    let weight_b = i32::from(cost_b + margin < cost_a);
    mean + weight_a * (a - mean) + weight_b * (b - mean)
}

pub(crate) fn sample_registered(rgb: &[[u8; 3]], medium_x: usize, medium_y: usize) -> [u8; 3] {
    // The standard RGB mode covers the same image at half resolution.
    // Reuse the final available row at the cropped bottom edge.
    let x = medium_x * 2;
    let y = (medium_y * 2).min(rgb.len() / WIDTH - 2);
    let top = y * WIDTH + x;
    let pixels = [
        rgb[top],
        rgb[top + 1],
        rgb[top + WIDTH],
        rgb[top + WIDTH + 1],
    ];
    std::array::from_fn(|channel| {
        let sum: u16 = pixels.iter().map(|pixel| u16::from(pixel[channel])).sum();
        ((sum + 2) / 4) as u8
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collects_only_frames_with_contiguous_packets() {
        let mut packets = Packets::default();
        let data = [42; PACKET_BYTES];
        assert!(packets.push(0, &data).is_none());
        for number in 2..=PIXELS.div_ceil(PACKET_BYTES) {
            assert!(packets.push(number, &data).is_none());
        }
        let count = PIXELS.div_ceil(PACKET_BYTES);
        for number in 0..count - 1 {
            assert!(packets.push(number, &data).is_none());
        }
        let frame = packets.push(count - 1, &data).unwrap();
        assert_eq!(frame.len(), PIXELS);
        assert!(frame.into_iter().all(|sample| sample == 42));
    }

    #[test]
    fn reconstructs_grbg_channels_and_samples_the_bottom_edge() {
        let bayer: Vec<_> = (0..PIXELS)
            .map(|position| match ((position / WIDTH) % 2, position % 2) {
                (0, 1) => 200,
                (1, 0) => 50,
                _ => 100,
            })
            .collect();
        let color = demosaic(&bayer);
        assert!(color.iter().all(|&pixel| pixel == [200, 100, 50]));
        assert_eq!(sample_registered(&color, 639, 479), [200, 100, 50]);
    }

    #[test]
    fn processes_complete_hd_and_standard_frames() {
        let mut bayer = vec![80; WIDTH * COMPLETE_HEIGHT];
        bayer[WIDTH * HEIGHT..].fill(200);
        let color = demosaic_complete(&bayer);
        assert_eq!(color.len(), WIDTH * COMPLETE_HEIGHT);
        assert_eq!(color[WIDTH * HEIGHT][2], 200);
        assert_eq!(color[WIDTH * COMPLETE_HEIGHT - 1][1], 200);
        assert!(sample_registered(&color, 639, 479)[1] > 80);
        assert_eq!(demosaic(&bayer).len(), WIDTH * HEIGHT);
        let standard_raw: Vec<_> = (0..640 * 480)
            .map(|index| [149, 87, 32][cfa_channel(index % 640, index / 640)])
            .collect();
        let standard = demosaic_standard(&standard_raw);
        assert_eq!(standard.len(), 640 * 480);
        assert!(standard.iter().all(|&pixel| pixel == [149, 87, 32]));
    }

    #[test]
    fn preserves_every_measured_bayer_sample() {
        let mut seed = 123_u32;
        let bayer: Vec<_> = (0..WIDTH * COMPLETE_HEIGHT)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect();
        for (width, height, rgb) in [
            (640, 480, demosaic_standard(&bayer)),
            (WIDTH, HEIGHT, demosaic(&bayer)),
            (WIDTH, COMPLETE_HEIGHT, demosaic_complete(&bayer)),
        ] {
            assert_eq!(rgb.len(), width * height);
            for (index, (&raw, pixel)) in bayer.iter().zip(rgb).enumerate() {
                let x = index % width;
                let y = index / width;
                assert_eq!(pixel[cfa_channel(x, y)], raw);
            }
        }
    }

    #[test]
    fn reconstructs_identical_pixels_across_strip_boundaries() {
        let raw: Vec<_> = (0..WIDTH * COMPLETE_HEIGHT)
            .map(|i| ((i.wrapping_mul(0x0907_3b27) >> 9) ^ i) as u8)
            .collect();
        let rows = raw.as_chunks::<WIDTH>().0;
        let mut expected = vec![[0; 3]; WIDTH * COMPLETE_HEIGHT];
        demosaic_rows::<WIDTH, COMPLETE_HEIGHT>(rows, 0, expected.as_chunks_mut::<WIDTH>().0);
        let mut split = vec![[0; 3]; WIDTH * COMPLETE_HEIGHT];
        // Odd boundaries exercise both Bayer phases, regardless of available CPU cores.
        for (index, output) in split.as_chunks_mut::<WIDTH>().0.chunks_mut(317).enumerate() {
            demosaic_rows::<WIDTH, COMPLETE_HEIGHT>(rows, index * 317, output);
        }
        assert_eq!(split, expected);
    }

    #[test]
    fn averages_the_actual_bottom_pair_for_both_hd_heights() {
        let mut color = vec![[0; 3]; WIDTH * COMPLETE_HEIGHT];
        for (y, value) in [(957, 12), (958, 84), (959, 164)] {
            color[y * WIDTH + 1278] = [value, value / 2, value / 4];
            color[y * WIDTH + 1279] = [value, value / 2, value / 4];
        }
        assert_eq!(sample_registered(&color[..PIXELS], 639, 479), [48, 24, 12]);
        assert_eq!(sample_registered(&color, 639, 479), [124, 62, 31]);
    }

    fn cfa_channel(x: usize, y: usize) -> usize {
        match (y % 2, x % 2) {
            (0, 1) => 0,
            (1, 0) => 2,
            _ => 1,
        }
    }

    #[test]
    fn keeps_slanted_edges_sharp_without_color_overshoot() {
        for (dark, light, slope) in [
            ([24; 3], [221; 3], 0.27_f64),
            ([15, 31, 154], [211, 178, 33], -0.37_f64),
        ] {
            let edge = |x, y| x as f64 - slope * y as f64 - 530.3;
            let expected = |distance: f64, channel: usize| {
                let weight = (distance + 0.5).clamp(0., 1.);
                (f64::from(dark[channel]) * (1. - weight) + f64::from(light[channel]) * weight)
                    .round() as u8
            };
            let bayer: Vec<_> = (0..PIXELS)
                .map(|index| {
                    let (x, y) = (index % WIDTH, index / WIDTH);
                    expected(edge(x, y), cfa_channel(x, y))
                })
                .collect();
            let mut count = 0;
            let mut error = 0;
            for (index, pixel) in demosaic(&bayer).into_iter().enumerate() {
                let distance = edge(index % WIDTH, index / WIDTH);
                if distance.abs() < 4. {
                    for (channel, value) in pixel.into_iter().enumerate() {
                        assert!(value >= dark[channel].min(light[channel]));
                        assert!(value <= dark[channel].max(light[channel]));
                        error += usize::from(value.abs_diff(expected(distance, channel)));
                        count += 1;
                    }
                }
            }
            assert!(
                error < 3 * count,
                "mean edge error was {}",
                error as f64 / count as f64
            );
        }
    }
}
