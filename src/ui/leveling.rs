use super::*;
use crate::level::{estimate, Estimate};
use glam::{Mat3, Quat};

pub(super) struct Level {
    pub enabled: bool,
    pub measured: Option<Estimate>,
    checkpoint: Option<Instant>,
    candidate: Option<Vec3>,
}

impl Default for Level {
    fn default() -> Self {
        Self {
            enabled: true,
            measured: None,
            checkpoint: None,
            candidate: None,
        }
    }
}

impl Level {
    pub fn review(&mut self, model: &Model) {
        *self = Self {
            measured: estimate(model),
            ..Default::default()
        };
    }

    pub fn observe(&mut self, model: &Model, tracking: bool) {
        let now = Instant::now();
        if self.checkpoint.is_some_and(|at| {
            now.duration_since(at) < Duration::from_millis(if tracking { 650 } else { 250 })
        }) {
            return;
        }
        self.checkpoint = Some(now);
        let Some(mut m) = estimate(model) else {
            if !tracking {
                self.measured = None;
            }
            self.candidate = None;
            return;
        };
        if tracking {
            // Stable world space. Confirm the first estimate and reject jumps
            // when the camera briefly sees a different dominant surface.
            if let Some(prev) = self.measured {
                if m.up.dot(prev.up) < 0.985 {
                    return;
                }
                m.up = prev.up.lerp(m.up, 0.16).normalize();
            } else if self
                .candidate
                .replace(m.up)
                .is_none_or(|prev| m.up.dot(prev) < 0.995)
            {
                return;
            }
        }
        self.measured = Some(m);
    }

    pub fn rotation(&self) -> Quat {
        self.measured
            .filter(|_| self.enabled)
            .map_or(Quat::IDENTITY, |m| Quat::from_rotation_arc(m.up, Vec3::Y))
    }

    pub fn frame(&self, [lo, hi]: [Vec3; 2]) -> [Vec3; 2] {
        let r = Mat3::from_quat(self.rotation());
        let c = r * ((lo + hi) * 0.5);
        let half = (hi - lo) * 0.5;
        let d = r.x_axis.abs() * half.x + r.y_axis.abs() * half.y + r.z_axis.abs() * half.z;
        [c - d, c + d]
    }

    pub fn camera_guide(&self, painter: &Painter, rect: Rect, pose: Option<&crate::photos::Photo>) {
        let Some(m) = self.measured else { return };
        let up = match pose {
            None => m.up,
            Some(p) => {
                let u = Vec3::from(p.up);
                let f = Vec3::from(p.forward);
                Vec3::new(m.up.dot(f.cross(u)), m.up.dot(u), -m.up.dot(f))
            }
        };
        if up.x * up.x + up.y * up.y < 0.16 {
            return;
        }
        let roll = up.x.atan2(up.y);
        let pitch = (-up.z).clamp(-1., 1.).asin();
        let caption = format!(
            "Roll {:+.0}°   Tilt {:+.0}°",
            roll.to_degrees(),
            pitch.to_degrees()
        );
        let tag = Rect::from_min_size(rect.left_top() + vec2(5., 5.), vec2(144., 39.));
        painter.rect_filled(tag, 4., Color32::from_black_alpha(185));
        painter.text(
            tag.center_top() + vec2(0., 12.),
            Align2::CENTER_CENTER,
            caption,
            FontId::proportional(12.),
            PALE,
        );
        let c = tag.center() + vec2(0., 9.);
        let d = vec2(roll.cos(), roll.sin()) * 16.;
        painter.line_segment(
            [c - vec2(30., 0.), c + vec2(30., 0.)],
            Stroke::new(1_f32, MUTED),
        );
        painter.line_segment(
            [c - d, c + d],
            Stroke::new(2.5_f32, if roll.abs() < 0.035 { PALE } else { LILAC }),
        );
    }
}

impl App {
    pub(super) fn display_rotation(&self) -> Quat {
        if self.mode == Mode::Live {
            Quat::IDENTITY
        } else {
            self.level.rotation()
        }
    }
    pub(super) fn level_control(&mut self, ui: &mut Ui) {
        if let Some(m) = self.level.measured {
            let correction = m.up.angle_between(Vec3::Y).to_degrees();
            if ui.checkbox(&mut self.level.enabled,format!("Auto level  ·  {correction:.1}°")).on_hover_text(
                format!("Estimated from room surfaces ({:.0}% support). Applies to the view, dimensions and saved mesh. The source stays unchanged.",m.support*100.)
            ).changed(){
                self.bounds=crate::upright::extents(&self.model,self.display_rotation());
                self.clip_height=render::room::cut_height(self.bounds);
                self.orbit.follow(self.bounds,self.viewport.aspect_ratio(),true);
                if self.room_view==1 {self.inside=render::room::Interior::aligned(&self.model,self.display_rotation());}
                if self.show_section {self.section=self.horizontal_section();}
            }
        } else if self.mode == Mode::Fuse && self.profile == 1 {
            note(
                ui,
                "Level unknown. Include a wall and the floor or ceiling.",
            );
        }
    }
    pub(super) fn horizontal_section(&self) -> Option<body::Section> {
        let r = self.display_rotation();
        let mut section = body::section(&crate::upright::oriented(&self.model, r), self.fraction)?;
        for p in &mut section.outline {
            *p = (r.conjugate() * Vec3::from(*p)).into();
        }
        Some(section)
    }
}
