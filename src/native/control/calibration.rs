// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2011 individual OpenKinect contributors.
// The factory registration algorithms are adapted from libfreenect
// registration.c and libfreenect_registration.h. See NOTICE and APACHE20.

use super::word;

const WIDTH: usize = 640;
const HEIGHT: usize = 480;
const MAX_MM: usize = 10_000;
const RAW_CODES: usize = 2048;
const FIXED_SCALE: i32 = 256;

pub(in super::super) struct Calibration {
    factory: [u8; 140],
    focal: f32,
    raw_to_mm: [u16; RAW_CODES],
    horizontal_shift: Vec<i32>,
    distortion: Vec<[i32; 2]>,
    row_offset: i64,
}

impl Calibration {
    pub(super) fn from_factory(
        padding: &[u8],
        fixed: &[u8],
        shift: &[u8],
        coefficients: &[u8],
    ) -> Result<Self, String> {
        // The first status word has already been removed from these replies.
        if padding.len() != 6
            || !matches!(fixed.len(), 320 | 332)
            || shift.len() != 2
            || coefficients.len() != 116
        {
            return Err(format!(
                "Unexpected Kinect factory reply sizes (padding {}, fixed {}, shift {}, distortion {}).",
                padding.len(), fixed.len(), shift.len(), coefficients.len()
            ));
        }
        // Retain just the optical calibration. Omit unrelated device-specific fields.
        let mut factory = [0; 140];
        factory[..6].copy_from_slice(padding);
        factory[6..22].copy_from_slice(&fixed[92..108]);
        factory[22..24].copy_from_slice(shift);
        factory[24..].copy_from_slice(coefficients);
        let plane = ZeroPlane::from_bytes(&fixed[92..108])?;
        let constant_shift = f64::from(word(shift, 0));
        let raw_to_mm = std::array::from_fn(|raw| plane.metric_depth(raw, constant_shift));
        let horizontal_shift = (0..MAX_MM).map(|mm| plane.color_shift(mm)).collect();
        let coefficients = std::array::from_fn(|i| {
            i32::from_le_bytes(coefficients[i * 4..][..4].try_into().unwrap())
        });
        let distortion = distortion_table(&coefficients);
        Ok(Self {
            factory,
            focal: plane.reference_distance / (2. * plane.reference_pixel_size),
            raw_to_mm,
            horizontal_shift,
            distortion,
            // The firmware table uses the same pad offset as libfreenect.
            row_offset: i64::from(word(padding, 0)) * HEIGHT as i64 * i64::from(FIXED_SCALE),
        })
    }

    pub(in super::super) fn optical_data(&self) -> &[u8; 140] {
        &self.factory
    }
    pub(in super::super) fn from_optical_data(factory: &[u8; 140]) -> Result<Self, String> {
        let mut fixed = [0; 320];
        fixed[92..108].copy_from_slice(&factory[6..22]);
        Self::from_factory(&factory[..6], &fixed, &factory[22..24], &factory[24..])
    }

    pub(in super::super) fn focal_length(&self) -> f32 {
        self.focal
    }

    pub(in super::super) fn metric_depth(&self, raw: u16) -> u16 {
        self.raw_to_mm.get(usize::from(raw)).copied().unwrap_or(0)
    }

    fn fixed_position(&self, depth_index: usize, mm: u16) -> Option<[i32; 2]> {
        if mm == 0 {
            return None;
        }
        let &[x, y] = self.distortion.get(depth_index)?;
        let x = x.checked_add(*self.horizontal_shift.get(usize::from(mm))?)?;
        let y = i64::from(y) - self.row_offset;
        ((0..WIDTH as i32 * FIXED_SCALE).contains(&x)
            && (0..HEIGHT as i64 * i64::from(FIXED_SCALE)).contains(&y))
        .then_some([x, y as i32])
    }

    pub(in super::super) fn color_index(&self, depth_index: usize, mm: u16) -> Option<usize> {
        let [x, y] = self.fixed_position(depth_index, mm)?;
        Some((y / FIXED_SCALE) as usize * WIDTH + (x / FIXED_SCALE) as usize)
    }

    /// Fractional position in VGA color, with integers at pixel centers.
    pub(in super::super) fn color_position(&self, depth_index: usize, mm: u16) -> Option<[f32; 2]> {
        Some(
            self.fixed_position(depth_index, mm)?
                .map(|v| v as f32 / FIXED_SCALE as f32),
        )
    }
}

struct ZeroPlane {
    emitter_distance: f64,
    reference_distance: f32,
    reference_pixel_size: f32,
}

impl ZeroPlane {
    fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let get = |offset: usize| f32::from_le_bytes(bytes[offset..][..4].try_into().unwrap());
        let emitter_distance = get(0);
        let reference_distance = get(8);
        let reference_pixel_size = get(12);
        if ![emitter_distance, reference_distance, reference_pixel_size]
            .into_iter()
            .all(|value| value.is_finite() && value > 0.)
            || !(100.0..=2000.0).contains(&(reference_distance / (2. * reference_pixel_size)))
        {
            return Err("Kinect returned invalid factory zero-plane calibration.".into());
        }
        Ok(Self {
            emitter_distance: f64::from(emitter_distance),
            reference_distance,
            reference_pixel_size,
        })
    }

    fn metric_depth(&self, raw: usize, constant_shift: f64) -> u16 {
        if raw == RAW_CODES - 1 {
            return 0;
        }
        let fixed_reference = ((raw as f64 - 4. * constant_shift) / 4.) - 0.375;
        let metric = fixed_reference * f64::from(self.reference_pixel_size);
        let reference = f64::from(self.reference_distance);
        let depth = 10. * (metric * reference / (self.emitter_distance - metric) + reference);
        if (1.0..MAX_MM as f64).contains(&depth) {
            depth as u16
        } else {
            0
        }
    }

    fn color_shift(&self, depth: usize) -> i32 {
        if depth == 0 {
            return 0;
        }
        let pixels_per_mm = 1. / f64::from(self.reference_pixel_size * 2. * 10.);
        // OpenKinect uses a 2.4 cm IR-to-color baseline in place of the
        // factory value, which is unreliable on some cameras.
        let baseline_pixels = f64::from(2.4_f32) * pixels_per_mm * 10.;
        let reference_pixels = f64::from(self.reference_distance) * pixels_per_mm * 10.;
        let depth_pixels = depth as f64 * pixels_per_mm;
        ((baseline_pixels * (depth_pixels - reference_pixels) / depth_pixels + 0.375)
            * f64::from(FIXED_SCALE)) as i32
    }
}

struct Axis {
    offset: i64,
    across: i64,
    down: i64,
    across_across: i64,
    down_across: i64,
    down_down: i64,
    change: [i64; 4],
}

impl Axis {
    fn new(offset: i32, slopes: [i32; 2], curves: [i32; 3], change: [i32; 4]) -> Self {
        // The intermediate shifts deliberately use signed 32-bit wrapping to
        // discard the upper bits of the packed factory coefficients.
        Self {
            offset: i64::from(offset.wrapping_shl(13) >> 4),
            across: i64::from(slopes[0].wrapping_shl(11) >> 3),
            down: i64::from(slopes[1].wrapping_shl(11) >> 3),
            across_across: i64::from(curves[0].wrapping_shl(8)),
            down_across: i64::from(curves[1].wrapping_shl(8)),
            down_down: i64::from(curves[2].wrapping_shl(8)),
            change: change.map(i64::from),
        }
    }

    fn row(&mut self) -> impl Iterator<Item = f64> {
        let [a, b, c, d] = self.change;
        self.across_across += c;
        self.across += self.down_across >> 8;
        self.down_across += d;
        self.offset += self.down >> 6;
        self.down += self.down_down >> 8;
        self.down_down += b;

        let (mut offset, mut slope, mut curvature) = (self.offset, self.across, self.across_across);
        (0..WIDTH).map(move |_| {
            let current = offset as f64 / 131_072.;
            offset += slope >> 6;
            slope += curvature >> 8;
            curvature += a;
            current
        })
    }
}

fn distortion_table(coefficients: &[i32; 29]) -> Vec<[i32; 2]> {
    let c = coefficients;
    // Field offsets follow the firmware registration reply's 29-word layout.
    let mut x_axis = Axis::new(
        c[5],
        [c[17], c[19]],
        [c[21], c[22], c[26]],
        [c[1], c[2], c[3], c[4]],
    );
    let mut y_axis = Axis::new(
        c[10],
        [c[18], c[20]],
        [c[23], c[24], c[28]],
        [c[6], c[7], c[8], c[9]],
    );
    let mut table = Vec::with_capacity(WIDTH * HEIGHT);
    for y in 0..HEIGHT {
        for (x, (dx, dy)) in x_axis.row().zip(y_axis.row()).enumerate() {
            let x = x as f64 + dx + 1.;
            let y = y as f64 + dy + 1.;
            let x = if (0.0..WIDTH as f64).contains(&x) && (0.0..HEIGHT as f64).contains(&y) {
                x
            } else {
                2. * WIDTH as f64
            };
            table.push([
                (x * f64::from(FIXED_SCALE)) as i32,
                (y * f64::from(FIXED_SCALE)) as i32,
            ]);
        }
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed_reply<const N: usize>() -> [u8; N] {
        let mut fixed = [0; N];
        for (offset, value) in [7.5_f32, 2.5, 120., 0.1042].into_iter().enumerate() {
            fixed[92 + offset * 4..96 + offset * 4].copy_from_slice(&value.to_le_bytes());
        }
        fixed
    }

    #[test]
    fn factory_tables_keep_fractional_distortion_and_reject_invalid_depth() {
        let mut words = [0_u8; 116];
        words[5 * 4..6 * 4].copy_from_slice(&64_i32.to_le_bytes());
        words[10 * 4..11 * 4].copy_from_slice(&(-32_i32).to_le_bytes());
        let calibration = Calibration::from_factory(
            &[0; 6],
            &fixed_reply::<320>(),
            &200_u16.to_le_bytes(),
            &words,
        )
        .unwrap();
        assert_eq!(calibration.metric_depth(800), 1193);
        assert_eq!(calibration.metric_depth(2047), 0);
        assert_eq!(calibration.metric_depth(2048), 0);
        assert_eq!(calibration.color_position(0, 1200), Some([1.625, 0.875]));
        assert_eq!(calibration.color_index(0, 1200), Some(1));
        assert_eq!(calibration.color_index(0, 0), None);
        assert_eq!(calibration.color_index(0, 10_000), None);
        assert_eq!(calibration.color_index(WIDTH - 1, 1200), None);
        assert_eq!(calibration.color_index(WIDTH * HEIGHT, 1200), None);
    }

    #[test]
    fn rejects_truncated_tables_and_nonphysical_intrinsics() {
        assert!(Calibration::from_factory(&[0; 6], &[0; 331], &[0; 2], &[0; 116]).is_err());
        assert!(Calibration::from_factory(&[0; 6], &[0; 332], &[0; 2], &[0; 116]).is_err());
        assert!(
            Calibration::from_factory(&[0; 6], &fixed_reply::<332>(), &[0; 2], &[0; 115]).is_err()
        );
    }

    #[test]
    fn nonzero_distortion_matches_the_pinned_reference_table() {
        let coefficients = [
            0, 411, -211, 511, -377, 128, -199, 218, -613, 478, -111, 0, 0, 0, 0, 0, 0, 200, -49,
            99, -134, 111, -37, 48, -29, 0, 91, 0, -67,
        ];
        // Checksum from running libfreenect's C table builder on these same
        // 29 synthetic coefficients, over all 640×480 table entries.
        let hash = distortion_table(&coefficients).into_iter().fold(
            14_695_981_039_346_656_037_u64,
            |hash, [x, y]| {
                let hash = (hash ^ u64::from(x as u32)).wrapping_mul(1_099_511_628_211);
                (hash ^ u64::from((y / FIXED_SCALE) as u32)).wrapping_mul(1_099_511_628_211)
            },
        );
        assert_eq!(hash, 18_357_095_887_680_725_878);
    }
}
