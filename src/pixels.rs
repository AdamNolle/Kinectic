use eframe::egui::*;
pub const INK: Color32 = Color32::from_rgb(6, 5, 8);
pub const PANEL: Color32 = Color32::from_rgb(21, 20, 24);
pub const LINE: Color32 = Color32::from_rgb(59, 57, 65);
pub const PALE: Color32 = Color32::from_rgb(250, 249, 255);
pub const MUTED: Color32 = Color32::from_rgb(181, 178, 190);
pub const LILAC: Color32 = Color32::from_rgb(194, 161, 255);
pub const ROYAL: Color32 = Color32::from_rgb(102, 35, 220);
pub const VIOLET: Color32 = Color32::from_rgb(151, 93, 255);
pub fn title(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("Title".into()))
}

fn bayer(x: usize, y: usize) -> f32 {
    let mut value = 0;
    for bit in 0..4 {
        value = value * 4 + 2 * (((x ^ y) >> bit) & 1) + ((y >> bit) & 1);
    }
    (value as f32 + 0.5) / 256.
}
pub struct Pattern {
    pub header: TextureHandle,
}
impl Pattern {
    pub fn new(ctx: &Context) -> Self {
        let texture = |name: &str, w: usize, h: usize, sample: fn(f32, f32, f32) -> Color32| {
            let pixels = (0..w * h)
                .map(|i| {
                    let (x, y) = (i % w, i / w);
                    sample(x as f32 / w as f32, y as f32 / h as f32, bayer(x, y))
                })
                .collect();
            ctx.load_texture(
                name,
                ColorImage::new([w, h], pixels),
                TextureOptions::NEAREST,
            )
        };
        let header = texture("taper", 320, 40, |x, y, k| {
            let span = x + 0.08 * y + 0.04 * (x * 16. + y * 2.).sin();
            let density = (1.0 - (span - 0.54) * 2.30).clamp(0., 1.);
            if k < density {
                if k + span * 0.4 < 0.14 {
                    Color32::from_rgb(128, 57, 255)
                } else {
                    ROYAL
                }
            } else {
                PANEL
            }
        });
        Self { header }
    }
}
pub fn texture(p: &Painter, r: Rect, t: &TextureHandle) {
    p.image(
        t.id(),
        r,
        Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
        Color32::WHITE,
    );
}
const SENSOR: [&str; 11] = [
    " ############## ",
    "################",
    "##  ##  ###  ###",
    "##  ##  ###  ###",
    "################",
    " ############## ",
    "       ##       ",
    "       ##       ",
    "     ######     ",
    "   ##########   ",
    "   ##########   ",
];
pub fn sensor(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(36., 26.), Sense::hover());
    for (y, row) in SENSOR.iter().enumerate() {
        for (x, b) in row.bytes().enumerate() {
            if b == b'#' {
                ui.painter().rect_filled(
                    Rect::from_min_size(
                        r.min + vec2(2. + 2. * x as f32, 2. + 2. * y as f32),
                        Vec2::splat(2.),
                    ),
                    0,
                    PALE,
                );
            }
        }
    }
}
pub fn icon() -> IconData {
    let mut png = png::Decoder::new(&include_bytes!("../assets/kinectic.png")[..])
        .read_info()
        .expect("embedded pixel sensor icon");
    let mut rgba = vec![0; png.output_buffer_size()];
    let meta = png.next_frame(&mut rgba).expect("RGBA icon");
    rgba.truncate(meta.buffer_size());
    IconData {
        rgba,
        width: meta.width,
        height: meta.height,
    }
}
pub fn meter(ui: &mut Ui, value: f32) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 9.), Sense::hover());
    let w = r.width() / 40.;
    for i in 0..40 {
        let color = if i as f32 + 0.5 <= value.clamp(0., 1.) * 40. {
            if i % 5 == 0 {
                LILAC
            } else {
                VIOLET
            }
        } else {
            LINE
        };
        ui.painter().rect_filled(
            Rect::from_min_size(r.min + vec2(w * i as f32, 0.), vec2(w - 2., r.height())),
            0,
            color,
        );
    }
}
pub fn path_plot(ui: &mut Ui, path: &[Vec2], forward: Vec2) {
    let Some(last) = path.last() else { return };
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 104.), Sense::hover());
    let p = ui.painter_at(r);
    p.rect_filled(r, 0, INK);
    for x in 0..25 {
        for y in 0..9 {
            p.rect_filled(
                Rect::from_min_size(
                    r.min + vec2(x as f32 * 12. + 5., y as f32 * 12. + 5.),
                    Vec2::splat(1.5),
                ),
                0,
                LINE,
            );
        }
    }
    let limit = path.iter().map(|q| q.length()).fold(0.15_f32, f32::max);
    let project = |v: Vec2| r.center() + v * 34. / limit;
    let origin = project(Vec2::ZERO);
    let tip = project(*last);
    let dir = forward.normalized();
    p.add(Shape::convex_polygon(
        vec![
            tip,
            tip + dir * 16. + dir.rot90() * 9.,
            tip + dir * 16. - dir.rot90() * 9.,
        ],
        ROYAL,
        Stroke::NONE,
    ));
    p.add(Shape::line(
        path.iter().copied().map(project).collect(),
        Stroke::new(2_f32, LILAC),
    ));
    p.circle_stroke(origin, 4., Stroke::new(1_f32, MUTED));
    p.circle_filled(tip, 3., PALE);
    p.text(
        r.left_top() + vec2(8., 6.),
        Align2::LEFT_TOP,
        "TOP VIEW",
        FontId::proportional(11.),
        MUTED,
    );
    p.text(
        r.right_bottom() - vec2(8., 6.),
        Align2::RIGHT_BOTTOM,
        format!("{:.0} cm from start", last.length() * 100.),
        FontId::proportional(11.),
        PALE,
    );
}
#[test]
fn screen_has_all_thresholds() {
    let mut bins = [false; 256];
    for i in 0..256 {
        bins[(256. * bayer(i % 16, i / 16)) as usize] = true;
    }
    assert!(bins.into_iter().all(|b| b));
}
