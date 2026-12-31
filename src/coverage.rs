//! View-local depth availability. The fused model separately tracks open edges.
use crate::{pixels::*, Frame};
use eframe::egui::*;

const W: usize = 32;
const H: usize = 24;
const MAX_DEPTH_MM: u16 = 10_000;

#[derive(Clone, Default)]
struct DepthBand {
    count: usize,
    bounds: Option<(u16, u16)>,
}
impl DepthBand {
    fn add(&mut self, depth: u16) {
        self.count += 1;
        let (min, max) = self.bounds.get_or_insert((depth, depth));
        *min = (*min).min(depth);
        *max = (*max).max(depth);
    }

    fn distance(&self) -> String {
        match self.bounds {
            Some((min, max)) if min != max => format!("{min}–{max} mm"),
            Some((value, _)) => format!("{value} mm"),
            None => String::new(),
        }
    }
}

#[derive(Clone, Default)]
struct DepthRange {
    total: usize,
    missing: usize,
    below: DepthBand,
    above: DepthBand,
    near: u16,
    far: u16,
}
impl DepthRange {
    fn add(&mut self, depth: u16) -> bool {
        self.total += 1;
        if depth == 0 || depth >= MAX_DEPTH_MM {
            self.missing += 1;
        } else if depth < self.near {
            self.below.add(depth);
        } else if depth > self.far {
            self.above.add(depth);
        } else {
            return true;
        }
        false
    }

    fn hints(&self) -> Vec<String> {
        let outside = self.missing + self.below.count + self.above.count;
        if self.total == 0 || outside * 5 < self.total {
            return Vec::new();
        }
        let percent = |count: usize| {
            let rounded = (100 * count + self.total / 2) / self.total;
            if rounded == 0 {
                "<1%".to_owned()
            } else {
                format!("{rounded}%")
            }
        };
        let mut hints = Vec::new();
        if self.below.count > 0 {
            hints.push(format!(
                "{} too close ({}). Step back or lower Near ({} mm).",
                percent(self.below.count),
                self.below.distance(),
                self.near
            ));
        }
        if self.above.count > 0 {
            hints.push(format!(
                "{} too far ({}). Move closer or raise Far ({} mm).",
                percent(self.above.count),
                self.above.distance(),
                self.far
            ));
        }
        if self.missing > 0 {
            let missing = percent(self.missing);
            hints.push(if self.missing * 5 >= self.total {
                format!("{missing} no depth reading. Aim at a matte surface or try another angle.")
            } else {
                format!("{missing} no depth reading.")
            });
        }
        hints
    }
}

#[derive(Clone)]
pub struct Map {
    cells: [u8; W * H],
    range: DepthRange,
}
impl Map {
    pub fn from_frame(frame: &Frame, near: u16, far: u16) -> Self {
        let mut counts = [0u16; W * H];
        let mut samples = [0u16; W * H];
        let mut range = DepthRange {
            near,
            far,
            ..DepthRange::default()
        };
        for y in (0..frame.height).step_by(4) {
            for x in (0..frame.width).step_by(4) {
                let index = (y * H / frame.height) * W + x * W / frame.width;
                samples[index] += 1;
                if range.add(frame.depth[y * frame.width + x]) {
                    counts[index] += 1;
                }
            }
        }
        Self {
            cells: std::array::from_fn(|i| (counts[i] * 255 / samples[i].max(1)) as u8),
            range,
        }
    }
    fn missing(&self, x: usize, y: usize) -> bool {
        let valid = |i: usize, j: usize| self.cells[j * W + i] > 120;
        if self.cells[y * W + x] > 60 {
            return false;
        }
        ((0..x).any(|i| valid(i, y)) && (x + 1..W).any(|i| valid(i, y)))
            || ((0..y).any(|j| valid(x, j)) && (y + 1..H).any(|j| valid(x, j)))
    }
    pub fn draw(&self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(144., 108.), Sense::hover());
            let p = ui.painter();
            p.rect_filled(rect, 1, INK);
            for y in 0..H {
                for x in 0..W {
                    let c = self.cells[y * W + x];
                    let tint = if self.missing(x, y) {
                        VIOLET
                    } else {
                        Color32::from_gray(14 + c / 4 * 3)
                    };
                    p.rect_filled(
                        Rect::from_min_size(
                            rect.min + vec2(x as f32, y as f32) * 4.5,
                            Vec2::splat(4.5),
                        ),
                        0,
                        tint,
                    );
                }
            }
            ui.vertical(|ui| {
                ui.label(RichText::new("Live depth").strong());
                ui.colored_label(LILAC, "Purple gaps");
                let hints = self.range.hints();
                if hints.is_empty() {
                    ui.label(
                        RichText::new("Try a slight side step to fill gaps.")
                            .size(12.)
                            .color(MUTED),
                    );
                }
                for hint in hints {
                    ui.label(RichText::new(hint).size(12.).color(MUTED));
                }
            });
        });
    }
}

#[test]
fn identifies_a_hole_but_ignores_empty_background() {
    let mut map = Map {
        cells: [0; W * H],
        range: DepthRange::default(),
    };
    map.cells[W + 1] = 255;
    map.cells[W + 3] = 255;
    assert!(map.missing(2, 1));
    assert!(!map.missing(0, 1));
    assert!(!map.missing(3, 1));
    map.cells[W + 2] = 255;
    assert!(!map.missing(2, 1));
}

#[test]
fn hints_distinguish_limits_from_missing_depth() {
    let mut range = DepthRange {
        near: 700,
        far: 4000,
        ..DepthRange::default()
    };
    for reading in [550, 699, 620, 4001, 5000, 0, 10_000] {
        assert!(!range.add(reading));
    }
    for reading in [700, 1700, 4000] {
        assert!(range.add(reading));
    }
    let hints = range.hints();
    assert!(hints[0].starts_with("30% too close (550–699 mm)"));
    assert!(hints[0].contains("Near (700 mm)"));
    assert!(hints[1].starts_with("20% too far (4001–5000 mm)"));
    assert!(hints[1].contains("Far (4000 mm)"));
    assert!(hints[2].starts_with("20% no depth reading"));
}

#[test]
fn hides_minor_gaps_and_explains_a_frame_with_no_readings() {
    let mut range = DepthRange {
        near: 700,
        far: 4000,
        ..DepthRange::default()
    };
    assert!(range.hints().is_empty());
    range.add(0);
    assert_eq!(range.hints().len(), 1);
    assert!(range.hints()[0].starts_with("100% no depth reading"));
    for _ in 0..9 {
        range.add(700);
    }
    assert!(range.hints().is_empty());
}
