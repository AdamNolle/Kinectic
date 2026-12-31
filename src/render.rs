use crate::fusion::Model;
use eframe::{
    egui::{self, Pos2, Rect, Vec2},
    egui_glow,
    glow::{self, HasContext},
};
use glam::{Mat4, Vec3};
use std::sync::{Arc, Mutex, Weak};

mod capture;
#[cfg(windows)]
pub use capture::compare;
pub use capture::{photographic, slideshow};
pub(crate) mod normals;
mod projectors;
pub(crate) mod room;
mod shadow;

const VERT: &str = r#"#version 330 core
layout(location=0) in vec3 position;
layout(location=1) in vec4 color;
layout(location=2) in vec4 packed_normal;
uniform mat4 transform;
uniform mat3 normal_transform;
uniform bool smooth_normals;
uniform float spot;
uniform bool gap_overlay;
out vec4 rgb;
out vec3 viewpos;
out vec3 world_pos;
out vec3 view_normal;
out float depth;
void main(){
 gl_Position=transform*vec4(position,1.0);
 if(gap_overlay) gl_Position.z-=.000015*gl_Position.w;
 viewpos=gl_Position.xyz;
 world_pos=position;
 view_normal=smooth_normals ? normal_transform*packed_normal.xyz : vec3(0.);
 rgb=color;
 depth=-position.z;
 gl_PointSize=spot;
}"#;
const FRAG: &str = include_str!("surface.frag");
pub struct Renderer {
    program: glow::Program,
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    normals_vbo: glow::Buffer,
    shadow: Option<shadow::Map>,
    shadow_unavailable: bool,
    ibo: glow::Buffer,
    gaps_ibo: glow::Buffer,
    sources: projectors::Cache,
    rgbd: [glow::Texture; 4],
    observation: Weak<crate::Frame>,
    photo_pixels: Weak<Vec<[u8; 3]>>,
    generation: u64,
    normals_generation: Option<u64>,
    gaps_generation: Option<(u64, Weak<Vec<u32>>)>,
}
impl Renderer {
    pub unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        let program = gl.create_program()?;
        for (kind, src) in [(glow::VERTEX_SHADER, VERT), (glow::FRAGMENT_SHADER, FRAG)] {
            let s = gl.create_shader(kind)?;
            gl.shader_source(s, src);
            gl.compile_shader(s);
            if !gl.get_shader_compile_status(s) {
                return Err(gl.get_shader_info_log(s));
            }
            gl.attach_shader(program, s);
            gl.delete_shader(s);
        }
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            return Err(gl.get_program_info_log(program));
        }
        let vao = gl.create_vertex_array()?;
        let vbo = gl.create_buffer()?;
        let normals_vbo = gl.create_buffer()?;
        let ibo = gl.create_buffer()?;
        let gaps_ibo = gl.create_buffer()?;
        gl.bind_vertex_array(Some(vao));
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
        gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ibo));
        gl.enable_vertex_attrib_array(0);
        gl.enable_vertex_attrib_array(1);
        gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, 16, 0);
        gl.vertex_attrib_pointer_f32(1, 4, glow::UNSIGNED_BYTE, true, 16, 12);
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(normals_vbo));
        gl.vertex_attrib_pointer_f32(2, 4, glow::BYTE, true, 4, 0);
        gl.bind_vertex_array(None);
        Ok(Self {
            program,
            vao,
            vbo,
            normals_vbo,
            shadow: None,
            shadow_unavailable: false,
            ibo,
            gaps_ibo,
            sources: projectors::Cache::new(gl)?,
            rgbd: [
                gl.create_texture()?,
                gl.create_texture()?,
                gl.create_texture()?,
                gl.create_texture()?,
            ],
            observation: Weak::new(),
            photo_pixels: Weak::new(),
            generation: u64::MAX,
            normals_generation: None,
            gaps_generation: None,
        })
    }
    pub unsafe fn destroy(&self, gl: &glow::Context) {
        gl.delete_program(self.program);
        gl.delete_vertex_array(self.vao);
        gl.delete_buffer(self.vbo);
        gl.delete_buffer(self.normals_vbo);
        if let Some(map) = &self.shadow {
            map.destroy(gl);
        }
        gl.delete_buffer(self.ibo);
        gl.delete_buffer(self.gaps_ibo);
        self.sources.destroy(gl);
        for texture in self.rgbd {
            gl.delete_texture(texture);
        }
    }
}
pub(crate) fn bounds(m: &Model) -> [Vec3; 2] {
    m.vertices.iter().fold(
        [Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)],
        |[a, b], v| {
            let p = Vec3::from(v.position);
            [a.min(p), b.max(p)]
        },
    )
}
pub(crate) type Shading = Arc<Vec<[i8; 4]>>;
#[derive(Clone)]
pub struct Scene {
    pub sources: Option<projectors::Photos>,
    pub shaded: Option<Shading>,
    pub clip_up: Vec3,
    pub clip_y: f32,
    pub overlay: bool,
    pub detail: bool,
    pub model: Arc<Model>,
    pub photo: Option<crate::photos::Photo>,
    pub gaps: Option<Arc<Vec<u32>>>,
    pub id: u64,
    pub mat: Mat4,
    pub mode: i32,
    pub range: [f32; 2],
    pub rect: Rect,
}
impl Scene {
    pub fn draw(self, p: &egui::Painter, renderer: Arc<Mutex<Renderer>>) {
        p.add(egui::PaintCallback {
            rect: self.rect,
            callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| unsafe {
                let gl = painter.gl();
                let mut r = renderer.lock().unwrap();
                if !self.overlay {
                    gl.depth_mask(true);
                    gl.clear_depth_f32(1.0);
                    gl.clear(glow::DEPTH_BUFFER_BIT);
                }
                let projected = self.paint(gl, &mut r, 2.4 * info.pixels_per_point);
                if projected {
                    for unit in [
                        glow::TEXTURE3,
                        glow::TEXTURE2,
                        glow::TEXTURE1,
                        glow::TEXTURE0,
                    ] {
                        gl.active_texture(unit);
                        gl.bind_texture(glow::TEXTURE_2D, None);
                    }
                }
                gl.bind_vertex_array(None);
                gl.use_program(None);
                gl.disable(glow::DEPTH_TEST);
                gl.enable(glow::BLEND);
            })),
        });
    }

    unsafe fn paint(&self, gl: &glow::Context, r: &mut Renderer, spot: f32) -> bool {
        gl.bind_vertex_array(Some(r.vao));
        gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(r.ibo));
        if self.id != r.generation {
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(r.vbo));
            gl.buffer_data_u8_slice(
                glow::ARRAY_BUFFER,
                bytemuck::cast_slice(&self.model.vertices),
                glow::DYNAMIC_DRAW,
            );
            gl.buffer_data_u8_slice(
                glow::ELEMENT_ARRAY_BUFFER,
                bytemuck::cast_slice(&self.model.indices),
                glow::DYNAMIC_DRAW,
            );
            r.generation = self.id;
            r.normals_generation = None;
        }
        gl.depth_mask(true);
        gl.enable(glow::DEPTH_TEST);
        gl.depth_func(glow::LESS);
        gl.disable(glow::CULL_FACE);
        gl.disable(glow::BLEND);
        gl.use_program(Some(r.program));
        let program = r.program;
        let loc = |n: &str| gl.get_uniform_location(program, n);
        let overlay = loc("gap_overlay");
        gl.uniform_1_f32(loc("clip_y").as_ref(), self.clip_y);
        gl.uniform_3_f32(
            loc("clip_up").as_ref(),
            self.clip_up.x,
            self.clip_up.y,
            self.clip_up.z,
        );
        gl.uniform_1_i32(loc("enhance_detail").as_ref(), i32::from(self.detail));
        let layers = r.sources.bind(
            gl,
            program,
            self.sources.as_ref().filter(|_| matches!(self.mode, 0 | 5)),
        );
        let projection = self.photo.as_ref().filter(|p| {
            matches!(self.mode, 0 | 5)
                && p.observation.depth.len() == 640 * 480
                && p.observation.rgb.len() == 640 * 480
        });
        gl.uniform_1_i32(
            loc("project_view").as_ref(),
            i32::from(projection.is_some()),
        );
        if let Some(p) = projection {
            let f = &p.observation;
            let upload = !Weak::ptr_eq(&r.observation, &Arc::downgrade(f))
                || !Weak::ptr_eq(&r.photo_pixels, &Arc::downgrade(&p.pixels));
            let combined = p.pixels.len() == crate::burst::SIZE.iter().product::<usize>();
            let hd = f.color_uv.len() == 640 * 480
                && (combined || crate::photos::hd_height(p.pixels.len()).is_some());
            gl.uniform_1_i32(loc("native_hd").as_ref(), i32::from(hd));
            gl.uniform_1_i32(loc("camera_uv").as_ref(), 2);
            gl.uniform_1_i32(loc("camera_original").as_ref(), 3);
            for (unit, tex) in r.rgbd.iter().take(if hd { 4 } else { 2 }).enumerate() {
                gl.active_texture(glow::TEXTURE0 + unit as u32);
                gl.bind_texture(glow::TEXTURE_2D, Some(*tex));
                if upload {
                    let (internal, format, kind, bytes, filter) = match unit {
                        0 => (
                            glow::RGB8,
                            glow::RGB,
                            glow::UNSIGNED_BYTE,
                            bytemuck::cast_slice(&f.rgb),
                            glow::LINEAR,
                        ),
                        1 => (
                            glow::R16,
                            glow::RED,
                            glow::UNSIGNED_SHORT,
                            bytemuck::cast_slice(&f.depth),
                            glow::NEAREST,
                        ),
                        2 => (
                            glow::RG16,
                            glow::RG,
                            glow::UNSIGNED_SHORT,
                            bytemuck::cast_slice(&f.color_uv),
                            glow::LINEAR,
                        ),
                        _ => (
                            glow::RGB8,
                            glow::RGB,
                            glow::UNSIGNED_BYTE,
                            bytemuck::cast_slice(&p.pixels),
                            glow::LINEAR,
                        ),
                    };
                    let (width, height) = if unit == 3 && combined {
                        (crate::burst::SIZE[0] as i32, crate::burst::SIZE[1] as i32)
                    } else if unit == 3 {
                        (
                            crate::hires::WIDTH as i32,
                            (p.pixels.len() / crate::hires::WIDTH) as i32,
                        )
                    } else {
                        (640, 480)
                    };
                    for target in [glow::TEXTURE_MIN_FILTER, glow::TEXTURE_MAG_FILTER] {
                        gl.tex_parameter_i32(glow::TEXTURE_2D, target, filter as i32);
                    }
                    gl.tex_image_2d(
                        glow::TEXTURE_2D,
                        0,
                        internal as i32,
                        width,
                        height,
                        0,
                        format,
                        kind,
                        glow::PixelUnpackData::Slice(Some(bytes)),
                    );
                }
            }
            r.observation = Arc::downgrade(f);
            r.photo_pixels = Arc::downgrade(&p.pixels);
            gl.uniform_1_i32(loc("camera_color").as_ref(), 0);
            gl.uniform_1_i32(loc("camera_depth").as_ref(), 1);
            let view = Mat4::look_to_rh(p.position.into(), p.forward.into(), p.up.into());
            gl.uniform_matrix_4_f32_slice(
                loc("camera_view").as_ref(),
                false,
                &view.to_cols_array(),
            );
            gl.uniform_4_f32(loc("intrinsics").as_ref(), f.fx, f.fy, f.cx, f.cy);
        }
        gl.uniform_1_i32(overlay.as_ref(), 0);
        gl.uniform_1_i32(loc("shadow_depth").as_ref(), 4);
        let aspect = Vec3::new(
            self.rect.aspect_ratio(),
            1.,
            -self.mat.row(1).truncate().length() / self.mat.row(2).truncate().length().max(1e-6),
        );
        let shadows = self.mode == 5
            && self.mat.row(3).truncate().length_squared() < 0.1
            && !self.overlay
            && !self.model.indices.is_empty()
            && !r.shadow_unavailable;
        let mut previous_unit = glow::TEXTURE0;
        let mut previous_depth = None;
        if shadows {
            previous_unit = gl.get_parameter_i32(glow::ACTIVE_TEXTURE) as u32;
            gl.active_texture(glow::TEXTURE4);
            previous_depth = gl.get_parameter_texture(glow::TEXTURE_BINDING_2D);
            if r.shadow.is_none() {
                r.shadow = shadow::Map::new(gl);
                r.shadow_unavailable = r.shadow.is_none();
            }
            if let Some(map) = r.shadow.as_mut() {
                map.bind(gl, self, shadow::light_view(self.mat, aspect), program);
            }
        }
        gl.uniform_1_i32(
            loc("shadows").as_ref(),
            i32::from(shadows && r.shadow.is_some()),
        );
        gl.uniform_matrix_4_f32_slice(loc("transform").as_ref(), false, &self.mat.to_cols_array());
        gl.uniform_1_i32(loc("mode").as_ref(), self.mode);
        gl.uniform_2_f32(loc("range").as_ref(), self.range[0], self.range[1]);
        gl.uniform_3_f32(loc("aspect").as_ref(), aspect.x, aspect.y, aspect.z);
        let smooth = if matches!(self.mode, 1 | 5) && !self.model.indices.is_empty() {
            normals::display_matrix(self.mat, aspect)
        } else {
            None
        };
        gl.uniform_1_i32(loc("smooth_normals").as_ref(), i32::from(smooth.is_some()));
        if let Some(matrix) = smooth {
            if r.normals_generation != Some(self.id) {
                let fallback;
                let values = if let Some(v) = &self.shaded {
                    v.as_slice()
                } else {
                    fallback = normals::packed(&self.model);
                    &fallback
                };
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(r.normals_vbo));
                gl.buffer_data_u8_slice(
                    glow::ARRAY_BUFFER,
                    bytemuck::cast_slice(values),
                    glow::DYNAMIC_DRAW,
                );
                r.normals_generation = Some(self.id);
            }
            gl.enable_vertex_attrib_array(2);
            gl.uniform_matrix_3_f32_slice(
                loc("normal_transform").as_ref(),
                false,
                &matrix.to_cols_array(),
            );
            let [low, high] = normals::BLEND;
            gl.uniform_2_f32(loc("normal_blend").as_ref(), low, high);
        }
        gl.uniform_1_f32(loc("spot").as_ref(), spot);
        if self.mode == 3 || self.model.indices.is_empty() {
            gl.enable(glow::PROGRAM_POINT_SIZE);
            gl.draw_arrays(glow::POINTS, 0, self.model.vertices.len() as i32);
            gl.disable(glow::PROGRAM_POINT_SIZE);
        } else {
            if self.mode == 4 {
                gl.polygon_mode(glow::FRONT_AND_BACK, glow::LINE);
            }
            gl.draw_elements(
                glow::TRIANGLES,
                self.model.indices.len() as i32,
                glow::UNSIGNED_INT,
                0,
            );
            if self.mode == 4 {
                gl.polygon_mode(glow::FRONT_AND_BACK, glow::FILL);
            }
            if let Some(gaps) = self.gaps.as_ref().filter(|gaps| !gaps.is_empty()) {
                gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(r.gaps_ibo));
                if !r
                    .gaps_generation
                    .as_ref()
                    .is_some_and(|(generation, cache)| {
                        *generation == self.id && cache.as_ptr() == Arc::as_ptr(gaps)
                    })
                {
                    gl.buffer_data_u8_slice(
                        glow::ELEMENT_ARRAY_BUFFER,
                        bytemuck::cast_slice(gaps),
                        glow::DYNAMIC_DRAW,
                    );
                    r.gaps_generation = Some((self.id, Arc::downgrade(gaps)));
                }
                gl.uniform_1_i32(overlay.as_ref(), 1);
                gl.depth_mask(false);
                gl.depth_func(glow::LEQUAL);
                gl.line_width(1.0);
                gl.draw_elements(glow::LINES, gaps.len() as i32, glow::UNSIGNED_INT, 0);
                gl.depth_mask(true);
                gl.depth_func(glow::LESS);
                gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(r.ibo));
            }
        }
        if smooth.is_some() {
            gl.disable_vertex_attrib_array(2);
        }
        if shadows {
            gl.bind_texture(glow::TEXTURE_2D, previous_depth);
            gl.active_texture(previous_unit);
        }
        if let Some(previous) = layers {
            projectors::Cache::restore(gl, previous);
        }
        projection.is_some()
    }
}

/// Return pairs of vertex indices for edges incident to exactly one triangle.
pub fn open_edges(model: &Model) -> Vec<u32> {
    let mut edges = Vec::with_capacity(model.indices.len());
    for triangle in model.indices.as_chunks::<3>().0 {
        let [a, b, c] = [triangle[0], triangle[1], triangle[2]];
        if a == b || b == c || c == a {
            continue;
        }
        for (a, b) in [(a, b), (b, c), (c, a)] {
            edges.push((u64::from(a.min(b)) << 32) | u64::from(a.max(b)));
        }
    }
    edges.sort_unstable();
    let mut result = Vec::new();
    for group in edges.chunk_by(|a, b| a == b) {
        if let [edge] = group {
            result.extend([(*edge >> 32) as u32, *edge as u32]);
        }
    }
    result
}

pub struct Orbit {
    pub yaw: f32,
    pub pitch: f32,
    pub pan: Vec2,
    pub scale: f32,
    pub center: Vec3,
}
impl Default for Orbit {
    fn default() -> Self {
        Self {
            yaw: 0.,
            pitch: 0.,
            pan: Vec2::ZERO,
            scale: 0.75,
            center: Vec3::new(0., 0., -1.6),
        }
    }
}
impl Orbit {
    pub fn fit(&mut self, bounds: [Vec3; 2], aspect: f32) {
        *self = Self::default();
        self.center = (bounds[0] + bounds[1]) * 0.5;
        let d = bounds[1] - bounds[0];
        self.scale = 1.68 / d.y.max(d.x / aspect).max(0.05);
    }
    /// A wide pan often extends beside or behind the first camera. Aim
    /// toward the room from the first camera instead of looking edge-on.
    pub fn room_angle([lo, hi]: [Vec3; 2]) -> f32 {
        let span = hi - lo;
        if span.z < 1.25 || span.z < span.x * 0.70 {
            return 0.;
        }
        let mid = 0.5 * (hi + lo);
        let side = mid.x.abs();
        let blend = ((span.z / span.x.max(0.2) - 0.70) / 0.65).clamp(0., 1.)
            * ((side - 0.12) / 0.6).clamp(0., 1.);
        blend * mid.x.atan2((-mid.z).max(0.15))
    }
    pub fn fit_scan(&mut self, bounds: [Vec3; 2], aspect: f32) {
        self.fit(bounds, aspect);
        self.yaw = Self::room_angle(bounds);
        if self.yaw.abs() > 0.02 {
            self.pitch = 0.08;
            self.follow(bounds, aspect, true);
        }
    }
    /// Keep the expanding scan inside the orbit view without changing its rotation.
    /// Zoom out immediately when the bounds grow, ease recentering to avoid jitter.
    pub fn follow(&mut self, [low, high]: [Vec3; 2], aspect: f32, first: bool) {
        if !low.is_finite() || !high.is_finite() || !aspect.is_finite() || aspect <= 0. {
            return;
        }
        self.pan = Vec2::ZERO;
        let center = (low + high) * 0.5;
        self.center = if first {
            center
        } else {
            self.center.lerp(center, 0.23)
        };
        let rotate =
            glam::Mat3::from_rotation_x(self.pitch) * glam::Mat3::from_rotation_y(self.yaw);
        let half = (high - low) * 0.5;
        let radius = rotate.x_axis.abs() * half.x
            + rotate.y_axis.abs() * half.y
            + rotate.z_axis.abs() * half.z
            + (rotate * (center - self.center)).abs();
        let fit = 0.84 / radius.y.max(radius.x / aspect).max(0.025);
        self.scale = if first || fit < self.scale {
            fit
        } else {
            // Recover framing after the center catches up on a large turn.
            self.scale + (fit - self.scale) * 0.08
        };
    }
    pub fn transform(&self, rect: Rect) -> Mat4 {
        Mat4::from_translation(Vec3::new(
            self.pan.x * 2. / rect.width(),
            -self.pan.y * 2. / rect.height(),
            0.,
        )) * Mat4::from_scale(Vec3::new(
            self.scale / rect.aspect_ratio(),
            self.scale,
            -0.1,
        )) * Mat4::from_rotation_x(self.pitch)
            * Mat4::from_rotation_y(self.yaw)
            * Mat4::from_translation(-self.center)
    }
}
pub fn project(mat: Mat4, rect: Rect, v: Vec3) -> (Pos2, f32) {
    let q = mat.project_point3(v);
    (
        rect.center() + Vec2::new(q.x * rect.width(), -q.y * rect.height()) * 0.5,
        q.z,
    )
}
pub fn pick(
    model: &Model,
    mat: Mat4,
    rect: Rect,
    mouse: Pos2,
    clip_y: f32,
    up: Vec3,
) -> Option<Vec3> {
    if mat.row(3).truncate().length_squared() > 0.1 {
        return room::perspective_pick(model, mat, rect, mouse, clip_y, up);
    }
    let mut best = f32::INFINITY;
    let mut hit = None;
    for v in &model.vertices {
        let world = Vec3::from(v.position);
        if world.dot(up) > clip_y {
            continue;
        }
        let (p, z) = project(mat, rect, world);
        let d = p.distance_sq(mouse);
        if d < 64. && z.abs() < 1. {
            let score = d.min(9.) * 0.002 + d * 0.0005 + z;
            if score < best {
                best = score;
                hit = Some(world)
            }
        }
    }
    hit
}
// Rasterize only the current model into an opt-in attachment. No desktop pixels or UI.
pub fn image(model: &Model, mat: Mat4, aspect: f32) -> Result<Vec<u8>, String> {
    let w = 720usize;
    let h = (720. / aspect).clamp(160., 1080.) as usize;
    let mut buf = vec![25u8; w * h * 3];
    let mut depth = vec![f32::INFINITY; w * h];
    for v in &model.vertices {
        let p = mat.transform_point3(Vec3::from(v.position));
        if p.abs().max_element() > 1. {
            continue;
        }
        let x = ((p.x + 1.) * 0.5 * w as f32) as usize;
        let y = ((1. - p.y) * 0.5 * h as f32) as usize;
        for j in y..(y + 2).min(h) {
            for i in x..(x + 2).min(w) {
                let k = j * w + i;
                if p.z < depth[k] {
                    buf[k * 3..k * 3 + 3].copy_from_slice(&v.color[..3]);
                    depth[k] = p.z;
                }
            }
        }
    }
    let mut bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut bytes, w as u32, h as u32);
        enc.set_color(png::ColorType::Rgb);
        let mut writer = enc.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(&buf).map_err(|e| e.to_string())?;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_edges_ignores_winding_and_omits_shared_diagonal() {
        let model = Model {
            indices: vec![0, 1, 2, 3, 1, 2],
            ..Model::default()
        };
        assert_eq!(open_edges(&model), vec![0, 1, 0, 2, 1, 3, 2, 3]);
    }

    #[test]
    fn room_pans_face_the_observed_wall_without_rotating_objects() {
        let room = [Vec3::new(-2.3, -0.76, -2.1), Vec3::new(0.9, 1.4, 3.6)];
        let mut orbit = Orbit::default();
        orbit.fit_scan(room, 1.4);
        assert!(orbit.yaw < -1.);
        orbit.fit_scan([Vec3::new(-0.3, 0., -1.), Vec3::new(0., 0.8, -0.6)], 1.);
        assert_eq!(orbit.yaw, 0.);
    }

    #[test]
    fn growing_bounds_fit_after_a_pan_and_rotation() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(570., 730.));
        let mut orbit = Orbit {
            yaw: 0.6,
            pitch: 0.2,
            ..Orbit::default()
        };
        orbit.follow([-Vec3::ONE, Vec3::ONE], rect.aspect_ratio(), true);
        let original = orbit.scale;
        let end = Vec3::new(4., 2., 1.);
        orbit.follow([-Vec3::ONE, end], rect.aspect_ratio(), false);
        assert!(orbit.scale < original);
        for x in [-1., end.x] {
            for y in [-1., end.y] {
                for z in [-1., end.z] {
                    assert!(
                        rect.contains(project(orbit.transform(rect), rect, Vec3::new(x, y, z)).0)
                    );
                }
            }
        }
    }

    #[test]
    fn open_edges_excludes_closed_and_non_manifold_edges() {
        let mut model = Model {
            indices: vec![0, 1, 2, 0, 3, 1, 0, 2, 3, 1, 3, 2],
            ..Model::default()
        };
        assert!(open_edges(&model).is_empty());
        model.indices = vec![0, 1, 2, 1, 0, 3, 0, 1, 4, 5, 5, 6];
        assert_eq!(open_edges(&model), vec![0, 2, 0, 3, 0, 4, 1, 2, 1, 3, 1, 4]);
    }
}
