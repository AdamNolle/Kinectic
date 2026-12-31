//! View-local depth availability. The fused model separately tracks open edges.
use crate::{pixels::*, Frame};
use eframe::egui::*;

const W: usize = 32;
const H: usize = 24;
#[derive(Clone)]
pub struct Map([u8; W * H]);
impl Map {
    pub fn from_frame(frame: &Frame, near: u16, far: u16) -> Self {
        let mut counts = [0u16; W * H];
        let mut samples = [0u16; W * H];
        for y in (0..frame.height).step_by(4) {
            for x in (0..frame.width).step_by(4) {
                let index = (y * H / frame.height) * W + x * W / frame.width;
                samples[index] += 1;
                if (near..=far).contains(&frame.depth[y * frame.width + x]) {
                    counts[index] += 1;
                }
            }
        }
        Self(std::array::from_fn(|i| {
            (counts[i] * 255 / samples[i].max(1)) as u8
        }))
    }
    fn missing(&self, x: usize, y: usize) -> bool {
        let valid = |i: usize, j: usize| self.0[j * W + i] > 120;
        if self.0[y * W + x] > 60 {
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
                    let c = self.0[y * W + x];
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
                ui.label(
                    RichText::new("Try a slight side step. Dark areas are out of range or masked.")
                        .size(12.)
                        .color(MUTED),
                );
            });
        });
    }
}

#[test]
fn identifies_a_hole_but_ignores_empty_background() {
    let mut map = Map([0; W * H]);
    map.0[W + 1] = 255;
    map.0[W + 3] = 255;
    assert!(map.missing(2, 1));
    assert!(!map.missing(0, 1));
    assert!(!map.missing(3, 1));
    map.0[W + 2] = 255;
    assert!(!map.missing(2, 1));
}
