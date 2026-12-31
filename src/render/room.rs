use super::{Mat4, Model, Rect, Vec3};

/// An interior camera stays at capture scale. Orbit and top views are orthographic.
pub(crate) struct Interior {
    pub eye: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub fov: f32,
}

impl Default for Interior {
    fn default() -> Self {
        Self {
            eye: Vec3::ZERO,
            yaw: 0.,
            pitch: 0.,
            fov: 72.,
        }
    }
}

impl Interior {
    /// Frame measured surfaces around the scanner. Use the closest sample in
    /// each angular bin so a nearby obstacle cannot win on vertex count alone.
    pub fn framed(model: &Model) -> Self {
        Self::aligned(model, glam::Quat::IDENTITY)
    }
    pub fn aligned(model: &Model, r: glam::Quat) -> Self {
        const WIDTH: usize = 72;
        const HEIGHT: usize = 28;
        let mut range = [[f32::INFINITY; WIDTH]; HEIGHT];
        let units = WIDTH as f32 / std::f32::consts::TAU;
        for v in model
            .vertices
            .iter()
            .step_by((model.vertices.len() / 65000).max(1))
        {
            let p = r * Vec3::from(v.position);
            let d = p.length();
            if !(0.08..60.).contains(&d) {
                continue;
            }
            let i = ((p.x.atan2(-p.z) * units).floor() as i32).rem_euclid(WIDTH as i32) as usize;
            let j = ((p.y / d).asin() * units + HEIGHT as f32 * 0.5).floor() as i32;
            if (0..HEIGHT as i32).contains(&j) {
                range[j as usize][i] = range[j as usize][i].min(d);
            }
        }
        let mut best = Self::default();
        let mut score = 0.;
        for yaw in -36_i32..36 {
            for pitch in -6_i32..=6 {
                let mut value = 0.;
                for dy in -7_i32..=7 {
                    for dx in -10_i32..=10 {
                        let i = (yaw + dx).rem_euclid(WIDTH as i32) as usize;
                        let j = (pitch + dy + HEIGHT as i32 / 2) as usize;
                        let d = range[j][i];
                        if d.is_finite() {
                            let w = (11 - dx.abs()) * (8 - dy.abs());
                            value += (d / 2.).clamp(0.05, 1.) * w as f32;
                        }
                    }
                }
                value *= 1. - (yaw.abs() as f32 * 0.001 + pitch.abs() as f32 * 0.012);
                if value > score {
                    score = value;
                    best.yaw = yaw as f32 / units;
                    best.pitch = -(pitch as f32) / units;
                }
            }
        }
        best
    }

    pub fn transform(&self, rect: Rect) -> Mat4 {
        Mat4::perspective_rh_gl(self.fov.to_radians(), rect.aspect_ratio(), 0.04, 60.)
            * Mat4::from_rotation_x(self.pitch)
            * Mat4::from_rotation_y(self.yaw)
            * Mat4::from_translation(-self.eye)
    }
    pub fn pan(&mut self, dx: f32, dy: f32) {
        self.eye += glam::Mat3::from_rotation_y(-self.yaw) * Vec3::new(-dx, dy, 0.) * 0.003;
    }
}

/// Require a spread of measured surfaces on several sides of the original
/// camera. Bounds alone also enclose the origin in ordinary centered models.
pub(crate) fn surrounds_sensor(model: &Model) -> bool {
    let mut bins = [0usize; 24];
    let step = (model.vertices.len() / 16000).max(1);
    for vertex in model.vertices.iter().step_by(step) {
        let [x, _, z] = vertex.position;
        if x * x + z * z < 0.65 * 0.65 {
            continue;
        }
        let heading = x.atan2(-z).rem_euclid(std::f32::consts::TAU);
        let i = (heading * (24. / std::f32::consts::TAU)) as usize;
        bins[i % 24] += 1;
    }
    bins.iter().filter(|&&n| n >= 8).count() >= 14
}

pub(crate) fn cut_height([lo, hi]: [Vec3; 2]) -> f32 {
    lo.y + 0.72 * (hi.y - lo.y)
}
pub(crate) fn approach_angle(from: f32, target: f32) -> f32 {
    let delta = target - from;
    from + delta.sin().atan2(delta.cos()).clamp(-0.07, 0.07)
}

pub(super) fn perspective_pick(
    model: &Model,
    mat: Mat4,
    rect: Rect,
    mouse: eframe::egui::Pos2,
    clip_y: f32,
    up: Vec3,
) -> Option<Vec3> {
    let inv = mat.inverse();
    let uv = (mouse - rect.center()) / rect.size();
    let ray = |z| inv.project_point3(Vec3::new(2. * uv.x, -2. * uv.y, z));
    let p = ray(-1.);
    let direction = ray(1.) - p;
    let mut best = 1.;
    let mut hit = None;
    for &[i, j, k] in model.indices.as_chunks::<3>().0 {
        let [a, b, c] = [i, j, k].map(|i| Vec3::from(model.vertices[i as usize].position));
        let e = b - a;
        let f = c - a;
        let h = direction.cross(f);
        let det = e.dot(h);
        if det.abs() < 1e-10 {
            continue;
        }
        let r = p - a;
        let u = r.dot(h) / det;
        if !(0.0..=1.).contains(&u) {
            continue;
        }
        let q = r.cross(e);
        let v = direction.dot(q) / det;
        if v < 0. || u + v > 1. {
            continue;
        }
        let t = f.dot(q) / det;
        let point = p + t * direction;
        if t > 0. && t < best && point.dot(up) <= clip_y {
            hit = Some(point);
            best = t;
        }
    }
    hit
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fusion::Vertex;
    use eframe::egui::{pos2, vec2};
    #[test]
    fn wrap_stays_near_the_previous_heading() {
        let a = 179_f32.to_radians();
        assert!((approach_angle(a, -a) - a).abs() < 0.04);
    }
    #[test]
    fn perspective_hits_a_triangle_in_front_and_rejects_the_rear_wall() {
        let rect = Rect::from_min_size(pos2(0., 0.), vec2(900., 600.));
        let mut camera = Interior::default();
        let mut model = Model::default();
        for depth in [1., -2., -3.] {
            for [x, y] in [[-1., -1.], [1., -1.], [0., 1.]] {
                model.indices.push(model.vertices.len() as u32);
                model.vertices.push(Vertex {
                    position: [x, y, depth],
                    color: [0; 4],
                });
            }
        }
        for (yaw, z) in [(0., -2.), (std::f32::consts::PI, 1.)] {
            camera.yaw = yaw;
            let mat = camera.transform(rect);
            let p = perspective_pick(&model, mat, rect, rect.center(), 1., Vec3::Y).unwrap();
            assert!((p.z - z).abs() < 1e-4);
            assert!(
                super::super::project(mat, rect, p)
                    .0
                    .distance(rect.center())
                    < 0.1
            );
            assert!(perspective_pick(&model, mat, rect, rect.center(), -0.5, Vec3::Y).is_none());
        }
    }
    #[test]
    fn inside_finds_measured_surfaces_to_the_side() {
        let mut model = Model::default();
        for i in -10..=10 {
            for j in -10..=10 {
                model.vertices.push(Vertex {
                    position: [2., j as f32 / 9., i as f32 / 9.],
                    color: [0; 4],
                });
            }
        }
        let camera = Interior::framed(&model);
        assert!((camera.yaw - std::f32::consts::FRAC_PI_2).abs() < 0.17);
        let p = camera
            .transform(Rect::from_min_size(pos2(0., 0.), vec2(1600., 900.)))
            .project_point3(Vec3::X * 2.);
        assert!(p.x.abs() < 0.12 && p.y.abs() < 0.14 && p.z.abs() < 1.);
    }

    #[test]
    fn only_a_wide_sweep_triggers_the_cutaway() {
        let mut m = Model::default();
        for i in 0..720 {
            if i == 180 {
                assert!(!surrounds_sensor(&m));
            }
            let a = (i as f32 * 0.5).to_radians();
            m.vertices.push(Vertex {
                position: [a.sin() * 2., 0., -a.cos() * 2.],
                color: [0; 4],
            });
        }
        assert!(surrounds_sensor(&m));
    }
}
