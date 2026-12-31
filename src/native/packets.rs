//! Assemble Kinect v1 RB isochronous packets. A partial frame is never
//! spliced into its successor. See OpenKinect cameras.c, revision 09a1f098.
use super::{PACKED_BYTES, PIXELS};

pub(super) const HD_PIXELS: usize = 1280 * 960;

pub(super) struct Stream {
    flag: u8,
    chunk: usize,
    length: usize,
    next: Option<u8>,
    data: Vec<u8>,
    pub packets: u64,
    pub frames: u64,
    pub damaged: u64,
    pub startup_damage: u64,
    pub last_end: usize,
    pub tick: u32,
    pub first: Option<std::time::Instant>,
    pub latest: Option<std::time::Instant>,
}

impl Stream {
    fn new(flag: u8, chunk: usize, length: usize) -> Self {
        Self {
            flag,
            chunk,
            length,
            next: None,
            data: Vec::with_capacity(length),
            packets: 0,
            frames: 0,
            damaged: 0,
            startup_damage: 0,
            last_end: 0,
            tick: 0,
            first: None,
            latest: None,
        }
    }
    pub fn depth() -> Self {
        Self::new(0x70, 1748, PACKED_BYTES)
    }
    pub fn bayer(hd: bool) -> Self {
        Self::new(0x80, 1908, if hd { HD_PIXELS } else { PIXELS })
    }
    pub fn fps(&self) -> f32 {
        match (self.first, self.latest) {
            (Some(first), Some(last)) if last > first => {
                (self.frames - 1) as f32 / last.duration_since(first).as_secs_f32()
            }
            _ => 0.,
        }
    }
    pub(super) fn discard(&mut self) {
        if self.next.take().is_some() {
            self.damaged += 1;
            if self.frames == 0 {
                self.startup_damage += 1;
            }
        }
        self.data.clear();
    }
    pub fn push(&mut self, packet: &[u8]) -> Option<Vec<u8>> {
        if packet.is_empty() {
            return None;
        }
        self.packets += 1;
        if packet.len() < 12 || &packet[..2] != b"RB" || packet[3] & 0xf0 != self.flag {
            self.discard();
            return None;
        }
        let flag = packet[3] & 15;
        let tick = u32::from_le_bytes(packet[8..12].try_into().unwrap());
        if flag == 1 {
            self.discard();
        } else if self.next != Some(packet[5]) || !matches!(flag, 2 | 5) {
            self.discard();
            return None;
        }
        self.next = Some(packet[5].wrapping_add(1));
        let bytes = &packet[12..];
        if flag == 5 {
            self.last_end = self.data.len() + bytes.len();
        }
        let remaining = self.length - self.data.len();
        if bytes.len() != remaining.min(self.chunk) || (flag == 5) != (remaining <= self.chunk) {
            self.discard();
            return None;
        }
        self.data.extend_from_slice(bytes);
        if flag != 5 {
            return None;
        }
        self.next = None;
        self.frames += 1;
        let now = std::time::Instant::now();
        self.first.get_or_insert(now);
        self.latest = Some(now);
        self.tick = tick;
        Some(std::mem::replace(
            &mut self.data,
            Vec::with_capacity(self.length),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn feed(stream: &mut Stream, skip: Option<usize>, short: bool) -> Option<Vec<u8>> {
        let mut packet = vec![0; 12 + stream.chunk];
        packet[..2].copy_from_slice(b"RB");
        let count = stream.length.div_ceil(stream.chunk);
        let mut out = None;
        for n in 0..count {
            if skip == Some(n) {
                continue;
            }
            let last = n + 1 == count;
            packet[3] = stream.flag
                | if last {
                    5
                } else if n == 0 {
                    1
                } else {
                    2
                };
            packet[5] = 249u8.wrapping_add(n as u8);
            packet[12..].fill(n as u8);
            let size =
                (stream.length - n * stream.chunk).min(stream.chunk) - usize::from(last && short);
            out = stream.push(&packet[..12 + size]);
        }
        out
    }
    #[test]
    fn only_whole_frames_survive_loss_wraparound_and_short_tails() {
        for mut stream in [Stream::depth(), Stream::bayer(false), Stream::bayer(true)] {
            assert!(feed(&mut stream, Some(13), false).is_none());
            assert!(feed(&mut stream, None, true).is_none());
            let complete = feed(&mut stream, None, false).unwrap();
            assert_eq!(complete.len(), stream.length);
            assert_eq!(complete[0], 0);
            assert_eq!(complete[12 * stream.chunk], 12);
            assert_eq!(stream.frames, 1);
            assert_eq!(stream.damaged, 2);
            assert_eq!(stream.startup_damage, 2);
            assert!(feed(&mut stream, Some(1), false).is_none());
            assert_eq!(stream.damaged, 3);
            assert_eq!(stream.startup_damage, 2);
        }
    }
    #[test]
    fn accepts_the_48_byte_final_hd_payload() {
        let mut s = Stream::bayer(true);
        let image = feed(&mut s, None, false).unwrap();
        assert_eq!(image.len(), 1280 * 960);
        assert_eq!(image[1280 * 960 - 1], 644u16 as u8);
    }
}
