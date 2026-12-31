//! View controls and instrument readouts. Scene pixels are rendered separately.
use crate::pixels::*;
use eframe::egui::*;
use glam::{Mat3, Vec3};

pub fn canvas(p: &Painter, r: Rect) {
    let mut mesh = Mesh::default();
    let n = 16;
    for j in 0..=n {
        for i in 0..=n {
            let uv = vec2(i as f32 / n as f32, j as f32 / n as f32);
            let t = (1. - (uv - vec2(0.48, 0.44)).length() * 1.37).max(0.);
            let c = (24. * t * t) as u8;
            mesh.colored_vertex(
                r.min + uv * r.size(),
                Color32::from_rgb(12 + c, 12 + c, 16 + c + c / 6),
            );
            if i < n && j < n {
                let v = i + j * (n + 1);
                mesh.add_triangle(v, v + 1, v + n + 1);
                mesh.add_triangle(v + 1, v + n + 2, v + n + 1);
            }
        }
    }
    p.add(Shape::mesh(mesh));
    // Small optical alignment marks visible outside the model.
    for x in [-1., 1.] {
        for y in [-1., 1.] {
            let a = r.center() + vec2(x, y) * (r.size() * 0.5 - Vec2::splat(19.));
            for d in [vec2(-x * 12., 0.), vec2(0., -y * 12.)] {
                p.line_segment([a, a + d], Stroke::new(1_f32, LINE));
            }
        }
    }
}
pub fn axes(p: &Painter, rect: Rect, yaw: f32, pitch: f32) {
    let q = rect.right_top() + vec2(-72., 72.);
    let mat = Mat3::from_rotation_x(pitch) * Mat3::from_rotation_y(yaw);
    let mut axes = [
        (mat * Vec3::X, "X", LILAC),
        (mat * Vec3::Y, "Y", PALE),
        (mat * Vec3::Z, "Z", VIOLET),
    ];
    axes.sort_by(|a, b| a.0.z.total_cmp(&b.0.z));
    for (v, text, c) in axes {
        let tip = q + vec2(v.x, -v.y) * 30.;
        p.line_segment([q, tip], Stroke::new(1.5_f32, c));
        p.circle_filled(tip, 9., Color32::from_rgb(35, 33, 43));
        p.circle_stroke(tip, 9., Stroke::new(1_f32, c));
        p.text(
            tip,
            Align2::CENTER_CENTER,
            text,
            FontId::proportional(11.),
            c,
        );
    }
}
pub fn instrument(p: &Painter, center: Pos2, id: usize, c: Color32) {
    let stroke = Stroke::new(1.45_f32, c);
    let at = |x: f32, y: f32| center + vec2(x, y);
    let line = |a, b| {
        p.line_segment([a, b], stroke);
    };
    match id {
        0 => {
            for (x, y) in [(0., -3.), (-3., 2.5), (3., 2.5)] {
                p.circle_stroke(at(x, y), 4.1, stroke);
            }
        }
        1 => {
            p.circle_stroke(center, 7., stroke);
            p.circle_filled(at(-2., -2.), 2., c);
        }
        2 => {
            for y in [-4., 0., 4.] {
                line(at(-7., y - 1.), at(0., y + 2.));
                line(at(0., y + 2.), at(7., y - 1.));
            }
        }
        3 => {
            for y in -1..=1 {
                for x in -1..=1 {
                    p.circle_filled(at(x as f32 * 5., y as f32 * 5.), 1.4, c);
                }
            }
        }
        4 => {
            let a = at(0., -7.);
            let b = at(7., -3.);
            let d = at(0., 7.);
            let e = at(-7., -3.);
            for (x, y) in [
                (a, b),
                (b, at(7., 3.)),
                (at(7., 3.), d),
                (d, at(-7., 3.)),
                (at(-7., 3.), e),
                (e, a),
                (e, center),
                (b, center),
                (center, d),
            ] {
                line(x, y);
            }
        }
        5 => {
            p.circle_stroke(center, 3.6, stroke);
            for i in 0..8 {
                let dir = Vec2::angled(i as f32 * std::f32::consts::FRAC_PI_4);
                line(center + dir * 6., center + dir * 8.);
            }
        }
        _ => {
            for x in [-1., 1.] {
                for y in [-1., 1.] {
                    line(at(7. * x, 7. * y), at(3. * x, 7. * y));
                    line(at(7. * x, 7. * y), at(7. * x, 3. * y));
                }
            }
        }
    }
}

pub fn toolbar(ui: &mut Ui, mode: &mut usize) -> bool {
    let mut fit = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.;
        let compact = ui.available_width() < 664.;
        let icons_only = ui.available_width() < 590.;
        for (i, name, width) in [
            (5, "Studio", 88.),
            (0, "Color", 81.),
            (1, "Clay", 77.),
            (2, "Depth", 86.),
            (3, "Points", 86.),
            (4, "Wireframe", 114.),
            (6, "Fit view", 91.),
        ] {
            let w = if icons_only {
                37.
            } else if compact {
                width - 9.
            } else {
                width
            };
            if i == 6 {
                ui.add_space((ui.available_width() - w - 2.).max(0.));
            }
            let (r, res) = ui.allocate_exact_size(vec2(w, 34.), Sense::click());
            let res = res
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(match i {
                    6 => "Fit view (F)",
                    5 => "Studio · textured lighting and shadows",
                    _ => name,
                });
            res.widget_info(|| {
                WidgetInfo::selected(WidgetType::SelectableLabel, true, *mode == i, name)
            });
            let on = *mode == i;
            let hovered = res.hovered() || res.has_focus();
            let p = ui.painter();
            if on || hovered {
                p.rect_filled(
                    r,
                    6,
                    if on {
                        Color32::from_rgb(54, 37, 88)
                    } else {
                        Color32::from_rgb(41, 40, 48)
                    },
                );
            }
            let col = if on {
                LILAC
            } else if hovered {
                PALE
            } else {
                MUTED
            };
            instrument(
                p,
                r.left_center()
                    + vec2(
                        if icons_only {
                            w / 2.
                        } else if compact {
                            13.
                        } else {
                            17.
                        },
                        0.,
                    ),
                i,
                col,
            );
            if !icons_only {
                p.text(
                    r.left_center() + vec2(if compact { 26. } else { 31. }, 0.),
                    Align2::LEFT_CENTER,
                    name,
                    FontId::proportional(13.),
                    if on { PALE } else { col },
                );
            }
            if res.clicked() {
                if i == 6 {
                    fit = true
                } else {
                    *mode = i
                }
            }
        }
    });
    fit
}
pub fn dimension_readout(ui: &mut Ui, dims: Vec3) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 78.), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 7, Color32::from_rgb(35, 34, 41));
    for (i, name) in ["Width", "Height", "Depth"].iter().enumerate() {
        let x = r.left() + i as f32 * r.width() / 3.;
        if i > 0 {
            p.line_segment(
                [pos2(x, r.top() + 13.), pos2(x, r.bottom() - 13.)],
                Stroke::new(1_f32, LINE),
            );
        }
        let a = pos2(x + 13., r.top() + 18.);
        p.text(
            a,
            Align2::LEFT_CENTER,
            *name,
            FontId::proportional(13.),
            MUTED,
        );
        let val = format!("{:.0}", dims[i]);
        let size = if val.len() > 5 { 17. } else { 25. };
        p.text(
            a + vec2(0., 30.),
            Align2::LEFT_CENTER,
            val,
            title(size),
            PALE,
        );
    }
}
