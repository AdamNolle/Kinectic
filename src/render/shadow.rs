use super::{glow, HasContext, Mat4, Scene, Vec3};

const EDGE: i32 = 2048;

pub(super) struct Map {
    target: glow::Framebuffer,
    depth: glow::Texture,
    last: Option<(u64, Mat4, f32)>,
}

pub(super) fn light_view(view: Mat4, aspect: Vec3) -> Mat4 {
    let light = Vec3::new(-0.48, 0.74, 0.82).normalize();
    let radius = (aspect.x * 1.15).max(1.5);
    Mat4::from_scale(Vec3::new(1. / radius, 1. / radius, -0.25))
        * Mat4::look_to_rh(Vec3::ZERO, -light, Vec3::Y)
        * Mat4::from_scale(aspect)
        * view
}

impl Map {
    pub(super) unsafe fn new(gl: &glow::Context) -> Option<Self> {
        let target = gl.create_framebuffer().ok()?;
        let Ok(depth) = gl.create_texture() else {
            gl.delete_framebuffer(target);
            return None;
        };
        let old_read = gl.get_parameter_framebuffer(glow::READ_FRAMEBUFFER_BINDING);
        let old_draw = gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING);
        gl.bind_texture(glow::TEXTURE_2D, Some(depth));
        for (parameter, value) in [
            (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
            (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
            (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
            (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            (glow::TEXTURE_COMPARE_MODE, glow::COMPARE_REF_TO_TEXTURE),
            (glow::TEXTURE_COMPARE_FUNC, glow::LEQUAL),
        ] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, value as i32);
        }
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::DEPTH_COMPONENT24 as i32,
            EDGE,
            EDGE,
            0,
            glow::DEPTH_COMPONENT,
            glow::UNSIGNED_INT,
            glow::PixelUnpackData::Slice(None),
        );
        gl.bind_texture(glow::TEXTURE_2D, None);
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::DEPTH_ATTACHMENT,
            glow::TEXTURE_2D,
            Some(depth),
            0,
        );
        gl.draw_buffer(glow::NONE);
        gl.read_buffer(glow::NONE);
        let complete = gl.check_framebuffer_status(glow::FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE;
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, old_read);
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, old_draw);
        let map = Self {
            target,
            depth,
            last: None,
        };
        if !complete {
            map.destroy(gl);
            return None;
        }
        Some(map)
    }

    pub(super) unsafe fn bind(
        &mut self,
        gl: &glow::Context,
        scene: &Scene,
        light: Mat4,
        program: glow::Program,
    ) {
        let uniform = |name| gl.get_uniform_location(program, name);
        let key = (scene.id, light, scene.clip_y);
        if self.last != Some(key) {
            let previous = gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING);
            let mut viewport = [0; 4];
            gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
            let scissor = gl.is_enabled(glow::SCISSOR_TEST);
            gl.disable(glow::SCISSOR_TEST);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(self.target));
            gl.viewport(0, 0, EDGE, EDGE);
            gl.clear_buffer_f32_slice(glow::DEPTH, 0, &[1.]);
            gl.uniform_1_i32(uniform("mode").as_ref(), 6);
            gl.uniform_matrix_4_f32_slice(
                uniform("transform").as_ref(),
                false,
                &light.to_cols_array(),
            );
            gl.draw_elements(
                glow::TRIANGLES,
                scene.model.indices.len() as i32,
                glow::UNSIGNED_INT,
                0,
            );
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, previous);
            let [x, y, w, h] = viewport;
            gl.viewport(x, y, w, h);
            if scissor {
                gl.enable(glow::SCISSOR_TEST);
            }
            self.last = Some(key);
        }
        gl.bind_texture(glow::TEXTURE_2D, Some(self.depth));
        gl.uniform_matrix_4_f32_slice(
            uniform("light_view").as_ref(),
            false,
            &light.to_cols_array(),
        );
    }

    pub(super) unsafe fn destroy(&self, gl: &glow::Context) {
        gl.delete_framebuffer(self.target);
        gl.delete_texture(self.depth);
    }
}

#[test]
fn the_key_light_is_closer_than_the_surface_it_illuminates() {
    let m = light_view(Mat4::IDENTITY, Vec3::ONE);
    let near = m.transform_point3(Vec3::new(-0.48, 0.74, 0.82));
    let far = m.transform_point3(Vec3::ZERO);
    assert!(near.truncate().distance(far.truncate()) < 1e-5);
    assert!(near.z < far.z && near.z > -1.);
}
