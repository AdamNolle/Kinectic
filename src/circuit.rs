//! Angular coverage from accepted camera poses.

use crate::pixels::{LILAC, LINE, MUTED, PALE, VIOLET};
use eframe::egui::{self, vec2, RichText, Sense, Stroke, Ui};
use glam::{Vec2, Vec3};
use std::f32::consts::{PI, TAU};

const SECTORS: usize = 24;
const SECTOR: f32 = TAU / SECTORS as f32;
const MIN_SECTORS: usize = 20;

#[derive(Default)]
pub(crate) struct Circuit {
    lap: Option<Lap>,
}

#[derive(Clone, Copy)]
struct View {
    position: Vec3,
    heading: f32,
    angle: f32,
}

struct Orbit {
    center: Vec2,
    radius: f32,
}

struct Lap {
    start: View,
    last: View,
    pending: Option<View>,
    orbit: Option<Orbit>,
    sweep: f32,
    current: usize,
    visited: [u16; SECTORS],
    complete: bool,
}

fn ground(v: Vec3) -> Vec2 {
    Vec2::new(v.x, v.z)
}

// Positive angles follow a rightward pan or, for an orbit, a sidestep right.
fn heading(v: Vec2) -> f32 {
    v.x.atan2(-v.y)
}

fn angle_between(from: f32, to: f32) -> f32 {
    (to - from + PI).rem_euclid(TAU) - PI
}

impl Circuit {
    pub(crate) fn observe(
        &mut self,
        position: [f32; 3],
        forward: [f32; 3],
        body: bool,
        center_mm: Option<u16>,
    ) {
        let position = Vec3::from(position);
        let forward = Vec3::from(forward).normalize_or_zero();
        let horizontal = ground(forward);
        if !position.is_finite() || horizontal.length_squared() < 0.25 {
            return;
        }
        let heading = heading(horizontal);
        if self
            .lap
            .as_ref()
            .is_some_and(|lap| lap.orbit.is_some() != body)
        {
            self.lap = None;
        }
        let Some(lap) = &mut self.lap else {
            let orbit = if body {
                let Some(mm) = center_mm.filter(|mm| (600..=4500).contains(mm)) else {
                    return;
                };
                let offset = horizontal * (f32::from(mm) / 1000.);
                Some(Orbit {
                    center: ground(position) + offset,
                    radius: offset.length(),
                })
            } else {
                None
            };
            let start = View {
                position,
                heading,
                angle: orbit
                    .as_ref()
                    .map_or(heading, |orbit| orbit.angle(position)),
            };
            let mut visited = [0; SECTORS];
            visited[0] = 1;
            self.lap = Some(Lap {
                start,
                last: start,
                pending: None,
                orbit,
                sweep: 0.,
                current: 0,
                visited,
                complete: false,
            });
            return;
        };

        let angle = if let Some(orbit) = &lap.orbit {
            let outward = ground(position) - orbit.center;
            let radius = outward.length();
            if !(orbit.radius * 0.5..=orbit.radius * 1.75).contains(&radius)
                || outward.dot(horizontal) > -0.6 * radius * horizontal.length()
            {
                return;
            }
            orbit.angle(position)
        } else {
            heading
        };
        let next = View {
            position,
            heading,
            angle,
        };
        let follows = |v: View| {
            angle_between(v.angle, angle).abs() <= 2. * SECTOR
                && angle_between(v.heading, heading).abs() <= 3. * SECTOR
                && position.distance_squared(v.position) <= 0.65_f32.powi(2)
        };
        if follows(lap.last) {
            lap.sweep += angle_between(lap.last.angle, angle);
        } else if !lap.pending.is_some_and(follows) {
            lap.pending = Some(next);
            return;
        } else {
            // Reacquire after two nearby accepted poses. A discontinuity
            // cannot establish a full lap, even when it lands at the start.
            lap.sweep = 0.;
        }
        lap.pending = None;
        lap.last = next;
        // Each sector needs a real observation. A skipped angle stays visible.
        lap.current = ((angle_between(lap.start.angle, angle) / SECTOR).round() as i32)
            .rem_euclid(SECTORS as i32) as usize;
        lap.visited[lap.current] = lap.visited[lap.current].saturating_add(1);

        let return_distance: f32 = if body { 0.35 } else { 0.45 };
        lap.complete |= lap.sweep.abs() >= TAU - 0.8 * SECTOR
            && lap.visited_sectors() >= MIN_SECTORS
            && position.distance_squared(lap.start.position) <= return_distance.powi(2)
            && angle_between(lap.start.heading, heading).abs() <= 0.8 * SECTOR;
    }

    pub(crate) fn complete(&self) -> bool {
        self.lap.as_ref().is_some_and(|lap| lap.complete)
    }

    pub(crate) fn draw(&self, ui: &mut Ui) {
        let Some(lap) = &self.lap else {
            return;
        };
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(54., 54.), Sense::hover());
            let plot =
                |angle: f32, radius: f32| rect.center() + vec2(angle.sin(), -angle.cos()) * radius;
            for (sector, &observations) in lap.visited.iter().enumerate() {
                let angle = sector as f32 * SECTOR;
                let tint = if sector == lap.current {
                    PALE
                } else if observations == 0 {
                    LINE
                } else if observations < 3 {
                    VIOLET
                } else {
                    LILAC
                };
                ui.painter().add(egui::Shape::line(
                    [-0.36, -0.12, 0.12, 0.36]
                        .map(|offset| plot(angle + offset * SECTOR, 21.))
                        .to_vec(),
                    Stroke::new(3_f32, tint),
                ));
            }
            ui.painter().circle_filled(plot(0., 15.5), 2., VIOLET);

            ui.vertical(|ui| {
                let text = if self.complete() {
                    "Full lap"
                } else if lap.orbit.is_some() {
                    "Subject angles"
                } else {
                    "Room sweep"
                };
                ui.label(RichText::new(text).strong());
                ui.label(RichText::new(lap.guide()).size(12.).color(MUTED));
            });
        });
    }
}

impl Orbit {
    fn angle(&self, position: Vec3) -> f32 {
        -heading(ground(position) - self.center)
    }
}

impl Lap {
    fn visited_sectors(&self) -> usize {
        self.visited.iter().filter(|&&count| count > 0).count()
    }

    fn guide(&self) -> &'static str {
        let turn_right = self.sweep >= 0.;
        let nearby_gap = |right: bool| {
            (1..SECTORS).find(|&step| {
                let offset = if right { step } else { SECTORS - step };
                self.visited[(self.current + offset) % SECTORS] == 0
            })
        };

        if self.complete {
            return match (nearby_gap(false), nearby_gap(true)) {
                (None, None) => "Try a higher or lower pass for missed surfaces.",
                (Some(left), Some(right)) if left < right => {
                    "Second pass: fill the gaps to your left."
                }
                _ => "Second pass: fill the gaps to your right.",
            };
        }
        if self.sweep.abs() >= TAU - SECTOR && self.visited_sectors() >= MIN_SECTORS {
            return "Return to your starting position and heading.";
        }
        match (self.orbit.is_some(), turn_right) {
            (true, true) => "Step right around the person. Keep them centered.",
            (true, false) => "Step left around the person. Keep them centered.",
            (false, true) => "Sweep right toward the gray angles.",
            (false, false) => "Sweep left toward the gray angles.",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forward(degrees: i32) -> [f32; 3] {
        let angle = (degrees as f32).to_radians();
        [angle.sin(), 0., -angle.cos()]
    }

    fn room(circuit: &mut Circuit, degrees: i32, x: f32) {
        circuit.observe([x, 0., 0.], forward(degrees), false, None);
    }

    fn person(circuit: &mut Circuit, degrees: i32, look_offset: i32) {
        let look = forward(degrees);
        let position = [-2. * look[0], 0., -2. * look[2]];
        circuit.observe(position, forward(degrees + look_offset), true, Some(2000));
    }

    #[test]
    fn coverage_recovers_after_a_fast_turn_without_counting_unseen_angles() {
        let mut c = Circuit::default();
        for a in [0, 5, 10, 145, 150, 155, 160] {
            room(&mut c, a, 0.);
        }
        let lap = c.lap.as_ref().unwrap();
        assert_eq!(lap.current, 11);
        assert!(lap.visited[2..10].iter().all(|n| *n == 0));
        assert!(!c.complete());
    }

    #[test]
    fn room_sweep_completes_in_either_direction() {
        for direction in [-1, 1] {
            let mut circuit = Circuit::default();
            for degrees in (0..=360).step_by(5) {
                room(&mut circuit, direction * degrees, 0.);
                if degrees <= 330 {
                    assert!(!circuit.complete());
                }
            }
            assert!(circuit.complete());
        }
    }

    #[test]
    fn person_must_move_around_the_locked_center_and_face_the_start() {
        let mut circuit = Circuit::default();
        for degrees in (0..=360).step_by(5) {
            circuit.observe([0., 0., 2.], forward(degrees), true, Some(2000));
        }
        assert!(!circuit.complete());
        assert_eq!(circuit.lap.as_ref().unwrap().visited_sectors(), 1);

        for degrees in (0..=360).step_by(5) {
            let offset = if degrees >= 330 { 30 } else { 0 };
            person(&mut circuit, degrees, offset);
        }
        assert!(!circuit.complete());
        person(&mut circuit, 360, 0);
        assert!(circuit.complete());
    }

    #[test]
    fn room_requires_returning_to_the_start_position() {
        let mut circuit = Circuit::default();
        for degrees in (0..=360).step_by(5) {
            room(&mut circuit, degrees, degrees as f32 / 180.);
        }
        assert!(!circuit.complete());
        for half_meter in (0..4).rev() {
            room(&mut circuit, 360, half_meter as f32 * 0.5);
        }
        assert!(circuit.complete());
    }

    #[test]
    fn reversals_do_not_add_up_to_a_lap_even_when_all_sectors_are_seen() {
        let mut circuit = Circuit::default();
        for direction in [1, -1, 1, -1] {
            for step in (0..54).chain((0..=54).rev()) {
                room(&mut circuit, direction * step * 5, 0.);
            }
        }
        assert_eq!(circuit.lap.as_ref().unwrap().visited_sectors(), SECTORS);
        assert!(!circuit.complete());
    }

    #[test]
    fn dropouts_do_not_create_coverage_and_small_gaps_can_be_recovered() {
        let mut circuit = Circuit::default();
        for degrees in (0..=90).step_by(5) {
            room(&mut circuit, degrees, 0.);
        }
        let initial = circuit.lap.as_ref().unwrap().visited;
        room(&mut circuit, 180, 0.);
        room(&mut circuit, 95, 4.);
        circuit.observe([0.; 3], [0., 1., 0.], false, None);
        assert_eq!(circuit.lap.as_ref().unwrap().visited, initial);

        for degrees in (115..=360).step_by(5) {
            room(&mut circuit, degrees, 0.);
        }
        assert_eq!(circuit.lap.as_ref().unwrap().visited[7], 0);
        assert!(circuit.complete());
    }
}
