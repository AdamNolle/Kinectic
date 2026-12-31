//! Registered HD keyframes, resident on the GPU until a different scan is selected.
use super::{glow, Arc, HasContext, Mat4, Weak};
use crate::photos::Photo;

pub type Photos = Arc<Vec<Photo>>;
const TARGET: u32 = glow::TEXTURE_2D_ARRAY;
const FIRST: u32 = 5;
pub(super) struct Cache {
    textures: [glow::Texture; 3],
    uploaded: Weak<Vec<Photo>>,
}

impl Cache {
    pub unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        Ok(Self {
            textures: [
                gl.create_texture()?,
                gl.create_texture()?,
                gl.create_texture()?,
            ],
            uploaded: Weak::new(),
        })
    }
    pub unsafe fn destroy(&self, gl: &glow::Context) {
        for tex in self.textures {
            gl.delete_texture(tex);
        }
    }
    pub unsafe fn bind(
        &mut self,
        gl: &glow::Context,
        program: glow::Program,
        photos: Option<&Photos>,
    ) -> Option<[Option<glow::Texture>; 3]> {
        let loc = |s| gl.get_uniform_location(program, s);
        for (unit, name) in ["source_depth", "source_uv", "source_color"]
            .into_iter()
            .enumerate()
        {
            gl.uniform_1_i32(loc(name).as_ref(), FIRST as i32 + unit as i32);
        }
        gl.uniform_1_i32(loc("source_count").as_ref(), 0);
        let photos = photos.filter(|p| !p.is_empty() && p.len() <= 8)?;
        let height = crate::photos::hd_height(photos[0].pixels.len())?;
        if photos.iter().any(|p| {
            p.observation.depth.len() != 640 * 480
                || p.observation.color_uv.len() != 640 * 480
                || p.pixels.len() != 1280 * height
        }) {
            return None;
        }
        let upload = !self.uploaded.ptr_eq(&Arc::downgrade(photos));
        let old = gl.get_parameter_i32(glow::ACTIVE_TEXTURE) as u32;
        let mut previous = [None; 3];
        for (i, &tex) in self.textures.iter().enumerate() {
            gl.active_texture(glow::TEXTURE0 + FIRST + i as u32);
            previous[i] = gl.get_parameter_texture(glow::TEXTURE_BINDING_2D_ARRAY);
            gl.bind_texture(TARGET, Some(tex));
            if !upload {
                continue;
            }
            let (internal, format, kind, w, h) = match i {
                0 => (glow::R16, glow::RED, glow::UNSIGNED_SHORT, 640, 480),
                1 => (glow::RG16, glow::RG, glow::UNSIGNED_SHORT, 640, 480),
                _ => (
                    glow::RGB8,
                    glow::RGB,
                    glow::UNSIGNED_BYTE,
                    1280,
                    height as i32,
                ),
            };
            let filter = if i == 0 { glow::NEAREST } else { glow::LINEAR };
            for k in [glow::TEXTURE_MIN_FILTER, glow::TEXTURE_MAG_FILTER] {
                gl.tex_parameter_i32(TARGET, k, filter as i32);
            }
            for k in [glow::TEXTURE_WRAP_S, glow::TEXTURE_WRAP_T] {
                gl.tex_parameter_i32(TARGET, k, glow::CLAMP_TO_EDGE as i32);
            }
            gl.tex_image_3d(
                TARGET,
                0,
                internal as i32,
                w,
                h,
                photos.len() as i32,
                0,
                format,
                kind,
                glow::PixelUnpackData::Slice(None),
            );
            for (layer, p) in photos.iter().enumerate() {
                let adjusted;
                let data: &[u8] = match i {
                    0 => bytemuck::cast_slice(&p.observation.depth),
                    1 => {
                        adjusted = surface_uv(&p.observation);
                        bytemuck::cast_slice(&adjusted)
                    }
                    _ => bytemuck::cast_slice(&p.pixels),
                };
                gl.tex_sub_image_3d(
                    TARGET,
                    0,
                    0,
                    0,
                    layer as i32,
                    w,
                    h,
                    1,
                    format,
                    kind,
                    glow::PixelUnpackData::Slice(Some(data)),
                );
            }
        }
        gl.active_texture(old);
        self.uploaded = Arc::downgrade(photos);
        let mut views = [[0.; 16]; 8];
        let mut intrinsics = [[0.; 4]; 8];
        for (i, p) in photos.iter().enumerate() {
            let f = &p.observation;
            views[i] =
                Mat4::look_to_rh(p.position.into(), p.forward.into(), p.up.into()).to_cols_array();
            intrinsics[i] = [f.fx, f.fy, f.cx, f.cy];
        }
        gl.uniform_matrix_4_f32_slice(loc("source_views[0]").as_ref(), false, views.as_flattened());
        gl.uniform_4_f32_slice(loc("source_k[0]").as_ref(), intrinsics.as_flattened());
        gl.uniform_1_i32(loc("source_count").as_ref(), photos.len() as i32);
        Some(previous)
    }
    pub unsafe fn restore(gl: &glow::Context, previous: [Option<glow::Texture>; 3]) {
        let old = gl.get_parameter_i32(glow::ACTIVE_TEXTURE) as u32;
        for (i, texture) in previous.into_iter().enumerate() {
            gl.active_texture(glow::TEXTURE0 + FIRST + i as u32);
            gl.bind_texture(TARGET, texture);
        }
        gl.active_texture(old);
    }
}

/// Registration sometimes leaves an isolated invalid texel on a flat
/// surface. Interpolate only when both opposite samples and depths agree.
/// This copy is solely for the texture sampler. Captured UV and depth stay intact.
fn surface_uv(f: &crate::Frame) -> Vec<[u16; 2]> {
    let mut uv = f.color_uv.clone();
    let w = f.width;
    if w < 3
        || f.height < 3
        || w.checked_mul(f.height) != Some(uv.len())
        || f.depth.len() != uv.len()
    {
        return uv;
    }
    for (i, out) in uv.iter_mut().enumerate().take(f.depth.len() - w).skip(w) {
        if *out != [0; 2] || i % w == 0 || i % w == w - 1 || f.depth[i] < 350 {
            continue;
        }
        let z = f.depth[i];
        let threshold = 5 + (u32::from(z) * u32::from(z) / 1_000_000).min(13) as u16;
        let mut sum = [0u32; 2];
        let mut n = 0;
        for delta in [1, w] {
            if [i - delta, i + delta]
                .iter()
                .any(|&j| f.depth[j].abs_diff(z) > threshold || f.color_uv[j].contains(&0))
            {
                continue;
            }
            let a = f.color_uv[i - delta];
            let b = f.color_uv[i + delta];
            let dx = i32::from(b[0]) - i32::from(a[0]);
            let dy = i32::from(b[1]) - i32::from(a[1]);
            if (delta == 1 && !((80..=340).contains(&dx) && dy.abs() < 120))
                || (delta == w && !((100..=440).contains(&dy) && dx.abs() < 110))
            {
                continue;
            }
            for j in 0..2 {
                sum[j] += u32::from(a[j]) + u32::from(b[j]);
            }
            n += 2;
        }
        if n >= 2 {
            *out = sum.map(|v| (v / n) as u16);
        }
    }
    uv
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn texture_sampling_preserves_invalid_depth_and_foreground_edges() {
        let mut frame = crate::Frame {
            width: 5,
            height: 3,
            fx: 500.,
            fy: 500.,
            cx: 2.,
            cy: 1.,
            color_uv: vec![[0, 0]; 15],
            depth: vec![1400; 15],
            rgb: vec![[0; 3]; 15],
        };
        frame.color_uv[6] = [400, 320];
        frame.color_uv[8] = [600, 320];
        assert_eq!(surface_uv(&frame)[7], [500, 320]);
        assert_eq!(frame.color_uv[7], [0; 2]);
        frame.depth[6] = 800;
        assert_eq!(surface_uv(&frame)[7], [0; 2]);
        frame.depth[6] = 1400;
        frame.depth[7] = 0;
        assert_eq!(surface_uv(&frame)[7], [0; 2]);
        frame.depth[7] = 1400;
        frame.color_uv[8] = [4000, 320];
        assert_eq!(surface_uv(&frame)[7], [0; 2]);
    }
}
