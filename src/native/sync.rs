//! Kinect v1 reports a shared 60 MHz counter in the final packet of each
//! stream. A 1280×960 transfer takes longer than a depth frame. Matching
//! by USB completion time can shift the color by a whole depth exposure.
use std::collections::VecDeque;

const TICKS_PER_MS: u32 = 60_000;
const MAX_SKEW: u32 = 18 * TICKS_PER_MS;
const MAX_HISTORY: usize = 5;
const MAX_INTERMEDIATE: usize = 2;

struct Exposure {
    tick: u32,
    payload: Vec<u8>,
}

pub(super) struct Batch {
    pub before: Vec<Vec<u8>>,
    pub depth: Vec<u8>,
    pub bayer: Vec<u8>,
}

// All comparisons are within a few consecutive exposures. The counter
// wraps about every 72 s, so use signed modular differences.
fn delta(a: u32, b: u32) -> i32 {
    a.wrapping_sub(b) as i32
}

#[derive(Default)]
pub(super) struct Sync {
    depths: VecDeque<Exposure>,
    photo: Option<Exposure>,
    pub pairs: u64,
    pub intermediate: u64,
    pub max_skew: u32,
    sum: u64,
}
impl Sync {
    pub fn reset_history(&mut self) {
        self.depths.clear();
        self.photo = None;
    }
    pub fn depth(&mut self, tick: u32, payload: Vec<u8>) {
        if self.depths.len() == MAX_HISTORY {
            self.depths.pop_front();
        }
        self.depths.push_back(Exposure { tick, payload });
    }
    pub fn color(&mut self, tick: u32, payload: Vec<u8>) {
        self.photo = Some(Exposure { tick, payload });
    }
    pub fn take(&mut self, extra: bool) -> Option<Batch> {
        let time = self.photo.as_ref()?.tick;
        let (i, skew) = self
            .depths
            .iter()
            .map(|d| delta(d.tick, time).unsigned_abs())
            .enumerate()
            .min_by_key(|&(_, skew)| skew)?;
        if skew > MAX_SKEW {
            if delta(self.depths.back()?.tick, time) > 0 {
                self.photo = None;
            }
            return None;
        }
        let mut n = 0usize;
        if extra && self.pairs > 0 {
            // After a gap, do not replay stale motion. Keep the two
            // preceding consecutive exposures within the last 75 ms.
            let current = self.depths[i].tick;
            for prior in self.depths.iter().take(i).rev().take(MAX_INTERMEDIATE) {
                let age = delta(current, prior.tick);
                let expected = (n + 1) as i32 * 2_000_000;
                if (age - expected).unsigned_abs() > 5 * TICKS_PER_MS {
                    break;
                }
                n += 1;
            }
        }
        let before: Vec<_> = self
            .depths
            .drain(..i)
            .skip(i - n)
            .map(|d| d.payload)
            .collect();
        self.pairs += 1;
        self.intermediate += n as u64;
        self.max_skew = self.max_skew.max(skew);
        self.sum += u64::from(skew);
        Some(Batch {
            before,
            depth: self.depths.pop_front()?.payload,
            bayer: self.photo.take()?.payload,
        })
    }
    pub fn stats(&self) -> String {
        format!(
            "{} matched, {} extra depth, timestamp skew {:.2} ms mean / {:.2} ms worst",
            self.pairs,
            self.intermediate,
            self.sum as f64 / self.pairs.max(1) as f64 / f64::from(TICKS_PER_MS),
            self.max_skew as f64 / f64::from(TICKS_PER_MS)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn long_color_transfer_matches_sensor_clock_across_wrap() {
        let mut s = Sync::default();
        let start = u32::MAX - 4_500_000;
        for i in 0..5u32 {
            s.depth(start.wrapping_add(i * 2_000_000), vec![i as u8]);
        }
        s.color(start, vec![10]);
        let first = s.take(true).unwrap();
        assert!(first.before.is_empty());
        assert_eq!(first.depth, [0]);
        s.color(start.wrapping_add(5_200_000), vec![11]);
        let second = s.take(true).unwrap();
        assert_eq!(second.before, [vec![1], vec![2]]);
        assert_eq!(second.depth, [3]);
        assert_eq!(second.bayer, [11]);
        assert_eq!(s.depths.len(), 1);
        assert!(s.take(true).is_none());
    }
    #[test]
    fn waits_for_depth_discards_stale_color_and_does_not_replay_gaps() {
        let mut s = Sync::default();
        s.color(0, vec![1]);
        s.depth(50_000, vec![0]);
        s.take(true).unwrap();
        s.depth(2_000_000, vec![1]);
        s.color(5_000_000, vec![2]);
        assert!(s.take(true).is_none());
        s.depth(8_000_000, vec![4]);
        assert!(s.take(true).is_none());
        assert!(s.photo.is_none());
        s.color(8_000_001, vec![3]);
        assert!(s.take(true).unwrap().before.is_empty());
        s.depth(10_000_000, vec![5]);
        s.depth(12_000_000, vec![6]);
        s.color(12_000_000, vec![4]);
        assert!(s.take(false).unwrap().before.is_empty());
    }
}
