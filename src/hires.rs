//! Native Kinect v1 high-resolution Bayer capture.

pub const WIDTH: usize = 1280;
// Our Kinect 360 supplies 960 rows in the mode advertised as 1024. The
// libfreenect parser drops the short final packet as an early end-of-frame,
// so return only the 959 complete rows that reach the chunk callback.
pub const HEIGHT: usize = 959;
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
    let at = |x, y: usize| u16::from(bayer[y * WIDTH + x]);
    let average = |a: u16, b: u16| (a + b).div_ceil(2) as u8;
    let mut rgb = Vec::with_capacity(PIXELS);
    for y in 0..HEIGHT {
        let upper = if y == 0 { 1 } else { y - 1 };
        let lower = if y == HEIGHT - 1 { y - 1 } else { y + 1 };
        for x in 0..WIDTH {
            let left = if x == 0 { 1 } else { x - 1 };
            let right = if x == WIDTH - 1 { x - 1 } else { x + 1 };
            let current = at(x, y) as u8;
            let horizontal = at(left, y) + at(right, y);
            let vertical = at(x, upper) + at(x, lower);
            let pixel = match (y % 2, x % 2) {
                (0, 0) => [
                    average(at(left, y), at(right, y)),
                    current,
                    average(at(x, upper), at(x, lower)),
                ],
                (1, 1) => [
                    average(at(x, upper), at(x, lower)),
                    current,
                    average(at(left, y), at(right, y)),
                ],
                (row, _) => {
                    let diagonal =
                        at(left, upper) + at(right, upper) + at(left, lower) + at(right, lower);
                    let diagonal = ((diagonal + 2) / 4) as u8;
                    let green = ((horizontal + vertical + 2) / 4) as u8;
                    if row == 0 {
                        [current, green, diagonal]
                    } else {
                        [diagonal, green, current]
                    }
                }
            };
            rgb.push(pixel);
        }
    }
    rgb
}

pub(crate) fn sample_registered(rgb: &[[u8; 3]], medium_x: usize, medium_y: usize) -> [u8; 3] {
    // The standard RGB mode covers the same image at half resolution.
    // Reuse the final available row at the cropped bottom edge.
    let x = medium_x * 2;
    let y = (medium_y * 2).min(HEIGHT - 2);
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
}
