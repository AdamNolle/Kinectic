//! Sparse support from depth samples and their accepted camera viewpoints.
use crate::{photos::Photo, pixels::*};
use eframe::egui::{vec2, Color32, Rect, RichText, Sense, Ui};
use glam::Vec3;
use std::collections::{HashMap, VecDeque};

const CELL_M: f32 = 0.14;
const CELL_LIMIT: usize = 32_768;
const BASELINE_M: f32 = 0.15;
const MAX_VIEW_COS_SQUARED: f32 = 0.9806; // Eight degrees of parallax.
const COLS: usize = 6;
const ROWS: usize = 4;
const REINFORCED: Color32 = Color32::from_rgb(50, 137, 122);

type Cell = [i32; 3];

struct Observation {
    first_camera: Vec3,
    last_view: usize,
    reinforced: bool,
}

#[derive(Clone, Copy, Default)]
struct Tile {
    measured: usize,
    weak: usize,
}

#[derive(Default)]
struct View {
    tiles: [Tile; COLS * ROWS],
    measured_cells: usize,
    new_cells: usize,
    reinforced_cells: usize,
}

#[derive(Default)]
pub(crate) struct Support {
    cells: HashMap<Cell, Observation>,
    insertion_order: VecDeque<Cell>,
    last_frame: Option<usize>,
    view: View,
}

fn independent_surface_view(first: Vec3, camera: Vec3, point: Vec3) -> bool {
    if first.distance_squared(camera) < BASELINE_M * BASELINE_M {
        return false;
    }
    let previous_ray = point - first;
    let current_ray = point - camera;
    let dot = previous_ray.dot(current_ray);
    dot <= 0.
        || dot * dot
            < MAX_VIEW_COS_SQUARED * previous_ray.length_squared() * current_ray.length_squared()
}

impl Support {
    pub(crate) fn observe(&mut self, photo: &Photo, near: u16, far: u16) {
        if self.last_frame == Some(photo.frame) {
            return;
        }
        let frame = &photo.observation;
        if frame.width == 0
            || frame.height == 0
            || frame.width.checked_mul(frame.height) != Some(frame.depth.len())
            || ![frame.fx, frame.fy, frame.cx, frame.cy]
                .into_iter()
                .all(f32::is_finite)
            || frame.fx <= 0.
            || frame.fy <= 0.
        {
            return;
        }
        let camera = Vec3::from_array(photo.position);
        let forward = Vec3::from_array(photo.forward).normalize_or_zero();
        let right = forward
            .cross(Vec3::from_array(photo.up))
            .normalize_or_zero();
        if !camera.is_finite() || right == Vec3::ZERO {
            return;
        }
        let up = right.cross(forward);
        if self.last_frame.is_none() {
            self.cells.reserve(CELL_LIMIT);
            self.insertion_order.reserve(CELL_LIMIT);
        }
        self.last_frame = Some(photo.frame);
        self.view = View::default();
        let x_step = frame.width.div_ceil(32);
        let y_step = frame.height.div_ceil(24);
        for y in (y_step / 2..frame.height).step_by(y_step) {
            let row = &frame.depth[y * frame.width..(y + 1) * frame.width];
            let vertical = up * ((frame.cy - y as f32) / frame.fy);
            let tile_row = (y * ROWS / frame.height) * COLS;
            for x in (x_step / 2..frame.width).step_by(x_step) {
                let mm = row[x];
                if mm == 0 || mm >= 10_000 || mm < near || mm > far {
                    continue;
                }
                let ray = forward + vertical + right * ((x as f32 - frame.cx) / frame.fx);
                let point = camera + ray * (f32::from(mm) * 0.001);
                let weak = self.observe_point(photo.frame, camera, point);
                let tile = &mut self.view.tiles[tile_row + x * COLS / frame.width];
                tile.measured += 1;
                tile.weak += usize::from(weak);
            }
        }
    }

    fn observe_point(&mut self, frame: usize, camera: Vec3, point: Vec3) -> bool {
        let key = (point / CELL_M).floor().as_ivec3().to_array();
        if let Some(cell) = self.cells.get_mut(&key) {
            if cell.last_view != frame {
                cell.last_view = frame;
                self.view.measured_cells += 1;
                if !cell.reinforced && independent_surface_view(cell.first_camera, camera, point) {
                    cell.reinforced = true;
                    self.view.reinforced_cells += 1;
                }
            }
            return !cell.reinforced;
        }
        if self.cells.len() >= CELL_LIMIT {
            let oldest = self
                .insertion_order
                .pop_front()
                .expect("tracked cell order");
            self.cells.remove(&oldest);
        }
        self.cells.insert(
            key,
            Observation {
                first_camera: camera,
                last_view: frame,
                reinforced: false,
            },
        );
        self.insertion_order.push_back(key);
        self.view.measured_cells += 1;
        self.view.new_cells += 1;
        true
    }

    pub(crate) fn draw(&self, ui: &mut Ui) {
        ui.label(RichText::new("Surface support").strong());
        if self.view.measured_cells == 0 {
            ui.label(RichText::new("Waiting for a tracked depth view.").color(MUTED));
            return;
        }
        ui.horizontal(|ui| {
            let tile_size = vec2(15., 12.);
            let (rect, _) = ui.allocate_exact_size(
                vec2(tile_size.x * COLS as f32, tile_size.y * ROWS as f32),
                Sense::hover(),
            );
            for (index, tile) in self.view.tiles.iter().enumerate() {
                let offset = vec2(
                    (index % COLS) as f32 * tile_size.x,
                    (index / COLS) as f32 * tile_size.y,
                );
                let tile_rect = Rect::from_min_size(rect.min + offset, tile_size - vec2(1., 1.));
                ui.painter().rect_filled(
                    tile_rect,
                    1.,
                    if tile.measured == 0 { INK } else { REINFORCED },
                );
                if tile.weak > 0 {
                    let weak_width = tile_rect.width() * tile.weak as f32 / tile.measured as f32;
                    ui.painter().rect_filled(
                        Rect::from_min_size(tile_rect.min, vec2(weak_width, tile_rect.height())),
                        1.,
                        VIOLET,
                    );
                }
            }
            ui.vertical(|ui| {
                let percent =
                    |count| (100 * count + self.view.measured_cells / 2) / self.view.measured_cells;
                ui.label(format!(
                    "{}% new · {}% reinforced",
                    percent(self.view.new_cells),
                    percent(self.view.reinforced_cells),
                ));
                if self.view.tiles.iter().any(|tile| tile.weak > 0) {
                    ui.label(
                        RichText::new("Move sideways and revisit purple areas.")
                            .size(12.)
                            .color(MUTED),
                    );
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Frame;
    use std::sync::Arc;

    #[test]
    fn counts_a_surface_once_until_seen_with_parallax() {
        let mut support = Support::default();
        let point = Vec3::new(0.02, 0.02, -1.02);
        assert!(support.observe_point(1, Vec3::ZERO, point));
        assert!(support.observe_point(1, Vec3::ZERO, point + Vec3::X * 0.01));
        assert_eq!(support.view.new_cells, 1);
        assert_eq!(support.view.measured_cells, 1);

        support.view = View::default();
        assert!(support.observe_point(2, Vec3::Z * 0.25, point));
        assert_eq!(support.view.reinforced_cells, 0);

        support.view = View::default();
        assert!(!support.observe_point(3, Vec3::X * 0.30, point));
        assert_eq!(support.view.reinforced_cells, 1);
        assert_eq!(support.view.new_cells, 0);
        assert_eq!(support.view.measured_cells, 1);
        assert!(!support.observe_point(3, Vec3::X * 0.30, point));
        assert_eq!(support.view.reinforced_cells, 1);
    }

    #[test]
    fn projects_only_valid_depth_from_the_recorded_pose() {
        let mut support = Support::default();
        let photo = Photo {
            pixels: Arc::new(Vec::new()),
            observation: Arc::new(Frame {
                width: 5,
                height: 1,
                depth: vec![0, 650, 1000, 4050, 10_000],
                rgb: Vec::new(),
                color_uv: Vec::new(),
                fx: 1.,
                fy: 1.,
                cx: 2.,
                cy: 0.,
            }),
            position: [0.5, 0.2, 0.5],
            forward: [1., 0., 0.],
            up: [0., 1., 0.],
            frame: 7,
        };
        support.observe(&photo, 700, 4000);
        assert!(support.cells.contains_key(&[10, 1, 3]));
        assert_eq!(support.view.measured_cells, 1);
        assert_eq!(support.view.tiles[2].weak, 1);
        support.observe(&photo, 700, 4000);
        assert_eq!(support.view.new_cells, 1);
    }

    #[test]
    fn limits_grid_size() {
        let mut support = Support::default();
        for i in 0..=CELL_LIMIT {
            support.observe_point(i, Vec3::ZERO, Vec3::X * i as f32);
        }
        assert_eq!(support.cells.len(), CELL_LIMIT);
        assert_eq!(support.insertion_order.len(), CELL_LIMIT);
        assert!(!support.cells.contains_key(&[0, 0, 0]));
    }
}
