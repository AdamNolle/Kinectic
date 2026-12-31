#[cfg(test)]
mod chart;
mod photographic;
mod slides;
pub use photographic::photographic;
#[cfg(windows)]
mod temporal;
use super::{egui, egui_glow, glow, Arc, HasContext, Mutex, Renderer, Scene};
pub use slides::slideshow;
use std::sync::mpsc::Sender;
#[cfg(windows)]
pub use temporal::compare;

const WIDTH: i32 = 3840;
const HEIGHT: i32 = 2160;
const BAND_HEIGHT: i32 = 540;
#[cfg(windows)]
const ROW_BYTES: usize = WIDTH as usize * 3;

enum Samples {
    Native(Vec<u8>),
    #[cfg(windows)]
    Dlss(crate::dlss::Frames),
}

impl Samples {
    fn png(self) -> Result<Vec<u8>, String> {
        match self {
            Self::Native(pixels) => encode(&pixels),
            #[cfg(windows)]
            Self::Dlss(frames) => {
                let mut pixels = frames.resolve()?;
                flip_rows(&mut pixels, ROW_BYTES);
                encode(&pixels)
            }
        }
    }
}

#[cfg(windows)]
fn flip_rows<T>(pixels: &mut [T], width: usize) {
    let height = pixels.len() / width;
    for i in 0..height / 2 {
        let (before, after) = pixels.split_at_mut((height - 1 - i) * width);
        before[i * width..(i + 1) * width].swap_with_slice(&mut after[..width]);
    }
}

impl Scene {
    pub fn capture(
        self,
        painter: &egui::Painter,
        renderer: Arc<Mutex<Renderer>>,
        result: Sender<Result<Vec<u8>, String>>,
        dlss: bool,
    ) {
        if !self.rect.is_positive()
            || !self.rect.is_finite()
            || !self.mat.is_finite()
            || self.model.vertices.is_empty()
        {
            let _ = result.send(Err("There is no scan view to export.".into()));
            return;
        }
        let request = Mutex::new(Some(result));
        painter.add(egui::PaintCallback {
            rect: self.rect,
            callback: Arc::new(egui_glow::CallbackFn::new(move |_, painter| {
                if let Some(result) = request.lock().unwrap().take() {
                    let pixels = match renderer.lock() {
                        Ok(mut renderer) => unsafe {
                            if dlss {
                                #[cfg(windows)]
                                {
                                    self.temporal_frames(painter.gl(), &mut renderer, None)
                                        .map(Samples::Dlss)
                                }
                                #[cfg(not(windows))]
                                {
                                    Err("DLSS export requires the Windows bridge.".to_owned())
                                }
                            } else {
                                self.capture_pixels(painter.gl(), &mut renderer)
                                    .map(Samples::Native)
                            }
                        },
                        Err(_) => Err("The scan renderer is unavailable.".into()),
                    };
                    match pixels {
                        Ok(pixels) => {
                            let worker_result = result.clone();
                            if let Err(error) = std::thread::Builder::new()
                                .name("scan-png".into())
                                .spawn(move || {
                                    let _ = worker_result.send(pixels.png());
                                })
                            {
                                let _ = result.send(Err(error.to_string()));
                            }
                        }
                        Err(error) => {
                            let _ = result.send(Err(error));
                        }
                    }
                }
            })),
        });
    }

    unsafe fn capture_pixels(
        &self,
        gl: &glow::Context,
        renderer: &mut Renderer,
    ) -> Result<Vec<u8>, String> {
        self.capture_pixels_at(gl, renderer, [WIDTH, HEIGHT])
    }

    unsafe fn capture_pixels_at(
        &self,
        gl: &glow::Context,
        renderer: &mut Renderer,
        [width, height]: [i32; 2],
    ) -> Result<Vec<u8>, String> {
        let row_bytes = width as usize * 3;
        let band_height = BAND_HEIGHT.min(height);
        let mut limits = [0; 2];
        gl.get_parameter_i32_slice(glow::MAX_VIEWPORT_DIMS, &mut limits);
        let renderbuffer_limit = gl.get_parameter_i32(glow::MAX_RENDERBUFFER_SIZE);
        if limits[0] < width || limits[1] < height || renderbuffer_limit < width.max(band_height) {
            return Err(format!(
                "The graphics driver cannot render a {width}×{height} view."
            ));
        }

        let _state = State::for_capture(gl);
        let max_samples = gl.get_parameter_i32(glow::MAX_SAMPLES);
        let target = [4, 2, 1]
            .into_iter()
            .filter(|&samples| samples <= max_samples || samples == 1)
            .find_map(|samples| Target::new(gl, samples, true, [width, band_height]).ok())
            .ok_or_else(|| {
                format!("The graphics driver could not allocate a {width}×{height} render target.")
            })?;
        let resolved = (target.samples > 1)
            .then(|| Target::new(gl, 1, false, [width, band_height]))
            .transpose()?;

        let scale = (width as f32 / self.rect.width()).min(height as f32 / self.rect.height());
        let view_width = ((self.rect.width() * scale).round() as i32).clamp(1, width);
        let view_height = ((self.rect.height() * scale).round() as i32).clamp(1, height);
        let left = (width - view_width) / 2;
        let bottom = (height - view_height) / 2;
        let spot = (2.4 * scale).clamp(1.0, 12.0);
        // Render into short bands so the multisample color and depth buffers
        // do not need to hold the entire image at once.
        let mut pixels = vec![0; row_bytes * height as usize];
        for y in (0..height).step_by(band_height as usize) {
            let rows = band_height.min(height - y);
            gl.bind_framebuffer(glow::FRAMEBUFFER, target.framebuffer);
            gl.disable(glow::SCISSOR_TEST);
            gl.clear_buffer_f32_slice(glow::COLOR, 0, &[18. / 255., 18. / 255., 24. / 255., 1.]);
            gl.clear_buffer_f32_slice(glow::DEPTH, 0, &[1.]);
            gl.viewport(left, bottom - y, view_width, view_height);
            gl.scissor(left, bottom - y, view_width, view_height);
            gl.enable(glow::SCISSOR_TEST);
            self.paint(gl, renderer, spot);
            gl.disable(glow::SCISSOR_TEST);

            if let Some(resolved) = &resolved {
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, resolved.framebuffer);
                gl.blit_framebuffer(
                    0,
                    0,
                    width,
                    rows,
                    0,
                    0,
                    width,
                    rows,
                    glow::COLOR_BUFFER_BIT,
                    glow::NEAREST,
                );
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, resolved.framebuffer);
            }
            let offset = y as usize * row_bytes;
            let band = &mut pixels[offset..offset + row_bytes * rows as usize];
            gl.read_pixels(
                0,
                0,
                width,
                rows,
                glow::RGB,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(band)),
            );
            let error = gl.get_error();
            if error != glow::NO_ERROR {
                return Err(format!(
                    "The graphics driver could not read the render view (0x{error:x})."
                ));
            }
        }
        Ok(pixels)
    }
}

fn encode(pixels: &[u8]) -> Result<Vec<u8>, String> {
    encode_at(pixels, [WIDTH, HEIGHT])
}

fn encode_at(pixels: &[u8], [width, height]: [i32; 2]) -> Result<Vec<u8>, String> {
    use std::io::Write;

    let row_bytes = width as usize * 3;
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width as u32, height as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    let mut stream = writer.stream_writer().map_err(|e| e.to_string())?;
    for row in pixels.chunks_exact(row_bytes).rev() {
        stream.write_all(row).map_err(|e| e.to_string())?;
    }
    stream.finish().map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())?;
    Ok(bytes)
}

struct Target<'a> {
    gl: &'a glow::Context,
    framebuffer: Option<glow::Framebuffer>,
    color: Option<glow::Renderbuffer>,
    depth: Option<glow::Renderbuffer>,
    samples: i32,
    size: [i32; 2],
}

impl<'a> Target<'a> {
    unsafe fn new(
        gl: &'a glow::Context,
        samples: i32,
        depth: bool,
        size: [i32; 2],
    ) -> Result<Self, String> {
        let mut target = Self {
            gl,
            framebuffer: Some(gl.create_framebuffer()?),
            color: None,
            depth: None,
            samples,
            size,
        };
        gl.bind_framebuffer(glow::FRAMEBUFFER, target.framebuffer);
        target.color = Some(gl.create_renderbuffer()?);
        target.attach(target.color, glow::RGBA8, glow::COLOR_ATTACHMENT0);
        if depth {
            target.depth = Some(gl.create_renderbuffer()?);
            target.attach(
                target.depth,
                glow::DEPTH_COMPONENT24,
                glow::DEPTH_ATTACHMENT,
            );
        }
        let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
        let error = gl.get_error();
        if status == glow::FRAMEBUFFER_COMPLETE && error == glow::NO_ERROR {
            Ok(target)
        } else {
            Err("The graphics driver could not complete the 4K render target.".into())
        }
    }

    unsafe fn attach(&self, buffer: Option<glow::Renderbuffer>, format: u32, attachment: u32) {
        let gl = self.gl;
        gl.bind_renderbuffer(glow::RENDERBUFFER, buffer);
        let [width, height] = self.size;
        if self.samples == 1 {
            gl.renderbuffer_storage(glow::RENDERBUFFER, format, width, height);
        } else {
            gl.renderbuffer_storage_multisample(
                glow::RENDERBUFFER,
                self.samples,
                format,
                width,
                height,
            );
        }
        gl.framebuffer_renderbuffer(glow::FRAMEBUFFER, attachment, glow::RENDERBUFFER, buffer);
    }
}

impl Drop for Target<'_> {
    fn drop(&mut self) {
        unsafe {
            if let Some(framebuffer) = self.framebuffer {
                self.gl.delete_framebuffer(framebuffer);
            }
            for buffer in [self.color, self.depth].into_iter().flatten() {
                self.gl.delete_renderbuffer(buffer);
            }
        }
    }
}

const CAPABILITIES: [(u32, bool); 17] = [
    (glow::BLEND, false),
    (glow::COLOR_LOGIC_OP, false),
    (glow::CULL_FACE, false),
    (glow::DEPTH_TEST, true),
    (glow::FRAMEBUFFER_SRGB, false),
    (glow::MULTISAMPLE, true),
    (glow::POLYGON_OFFSET_FILL, false),
    (glow::POLYGON_OFFSET_LINE, false),
    (glow::PRIMITIVE_RESTART, false),
    (glow::PROGRAM_POINT_SIZE, false),
    (glow::RASTERIZER_DISCARD, false),
    (glow::SAMPLE_ALPHA_TO_COVERAGE, false),
    (glow::SAMPLE_ALPHA_TO_ONE, false),
    (glow::SAMPLE_COVERAGE, false),
    (glow::SAMPLE_MASK, false),
    (glow::SCISSOR_TEST, false),
    (glow::STENCIL_TEST, false),
];
const PIXEL_STORE: [(u32, i32); 9] = [
    (glow::PACK_ALIGNMENT, 1),
    (glow::PACK_ROW_LENGTH, 0),
    (glow::PACK_SKIP_PIXELS, 0),
    (glow::PACK_SKIP_ROWS, 0),
    (glow::UNPACK_ALIGNMENT, 1),
    (glow::UNPACK_ROW_LENGTH, 0),
    (glow::UNPACK_SKIP_PIXELS, 0),
    (glow::UNPACK_SKIP_ROWS, 0),
    (glow::UNPACK_SWAP_BYTES, 0),
];

struct State<'a> {
    gl: &'a glow::Context,
    read: Option<glow::Framebuffer>,
    draw: Option<glow::Framebuffer>,
    renderbuffer: Option<glow::Renderbuffer>,
    program: Option<glow::Program>,
    vao: Option<glow::VertexArray>,
    array: Option<glow::Buffer>,
    pack: Option<glow::Buffer>,
    unpack: Option<glow::Buffer>,
    textures: [Option<glow::Texture>; 4],
    active_texture: u32,
    capabilities: [bool; CAPABILITIES.len()],
    pixel_store: [i32; PIXEL_STORE.len()],
    viewport: [i32; 4],
    scissor: [i32; 4],
    color_mask: [bool; 4],
    depth_mask: bool,
    depth_func: u32,
    polygon_mode: [i32; 2],
    line_width: f32,
}

impl<'a> State<'a> {
    unsafe fn for_capture(gl: &'a glow::Context) -> Self {
        // A stale flag from the hosting GUI must not reject a complete framebuffer.
        let incoming = gl.get_error();
        if incoming != glow::NO_ERROR {
            eprintln!("OpenGL before render capture 0x{incoming:x}");
        }
        let mut state = Self {
            gl,
            read: gl.get_parameter_framebuffer(glow::READ_FRAMEBUFFER_BINDING),
            draw: gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING),
            renderbuffer: gl.get_parameter_renderbuffer(glow::RENDERBUFFER_BINDING),
            program: gl.get_parameter_program(glow::CURRENT_PROGRAM),
            vao: gl.get_parameter_vertex_array(glow::VERTEX_ARRAY_BINDING),
            array: gl.get_parameter_buffer(glow::ARRAY_BUFFER_BINDING),
            pack: gl.get_parameter_buffer(glow::PIXEL_PACK_BUFFER_BINDING),
            unpack: gl.get_parameter_buffer(glow::PIXEL_UNPACK_BUFFER_BINDING),
            textures: [None; 4],
            active_texture: gl.get_parameter_i32(glow::ACTIVE_TEXTURE) as u32,
            capabilities: CAPABILITIES.map(|(capability, _)| gl.is_enabled(capability)),
            pixel_store: PIXEL_STORE.map(|(parameter, _)| gl.get_parameter_i32(parameter)),
            viewport: [0; 4],
            scissor: [0; 4],
            color_mask: gl.get_parameter_bool_array(glow::COLOR_WRITEMASK),
            depth_mask: gl.get_parameter_bool(glow::DEPTH_WRITEMASK),
            depth_func: gl.get_parameter_i32(glow::DEPTH_FUNC) as u32,
            polygon_mode: [0; 2],
            line_width: gl.get_parameter_f32(glow::LINE_WIDTH),
        };
        gl.get_parameter_i32_slice(glow::VIEWPORT, &mut state.viewport);
        gl.get_parameter_i32_slice(glow::SCISSOR_BOX, &mut state.scissor);
        gl.get_parameter_i32_slice(glow::POLYGON_MODE, &mut state.polygon_mode);
        for (unit, texture) in state.textures.iter_mut().enumerate() {
            gl.active_texture(glow::TEXTURE0 + unit as u32);
            *texture = gl.get_parameter_texture(glow::TEXTURE_BINDING_2D);
        }
        for (capability, enabled) in CAPABILITIES {
            set_capability(gl, capability, enabled);
        }
        for (parameter, value) in PIXEL_STORE {
            gl.pixel_store_i32(parameter, value);
        }
        gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
        gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, None);
        gl.color_mask(true, true, true, true);
        gl.depth_mask(true);
        gl.polygon_mode(glow::FRONT_AND_BACK, glow::FILL);
        gl.line_width(1.0);
        state
    }
}

impl Drop for State<'_> {
    fn drop(&mut self) {
        let gl = self.gl;
        let [x, y, width, height] = self.viewport;
        let [sx, sy, sw, sh] = self.scissor;
        let [red, green, blue, alpha] = self.color_mask;
        unsafe {
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, self.read);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, self.draw);
            gl.bind_renderbuffer(glow::RENDERBUFFER, self.renderbuffer);
            gl.bind_vertex_array(self.vao);
            gl.use_program(self.program);
            gl.bind_buffer(glow::ARRAY_BUFFER, self.array);
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, self.pack);
            gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, self.unpack);
            for (unit, texture) in self.textures.into_iter().enumerate() {
                gl.active_texture(glow::TEXTURE0 + unit as u32);
                gl.bind_texture(glow::TEXTURE_2D, texture);
            }
            gl.active_texture(self.active_texture);
            for ((capability, _), enabled) in CAPABILITIES.into_iter().zip(self.capabilities) {
                set_capability(gl, capability, enabled);
            }
            for ((parameter, _), value) in PIXEL_STORE.into_iter().zip(self.pixel_store) {
                gl.pixel_store_i32(parameter, value);
            }
            gl.viewport(x, y, width, height);
            gl.scissor(sx, sy, sw, sh);
            gl.color_mask(red, green, blue, alpha);
            gl.depth_mask(self.depth_mask);
            gl.depth_func(self.depth_func);
            // Core OpenGL accepts only FRONT_AND_BACK. Some implementations
            // return just the first slot for a shared polygon mode.
            gl.polygon_mode(glow::FRONT_AND_BACK, self.polygon_mode[0] as u32);
            gl.line_width(self.line_width);
        }
    }
}

unsafe fn set_capability(gl: &glow::Context, capability: u32, enabled: bool) {
    if enabled {
        gl.enable(capability);
    } else {
        gl.disable(capability);
    }
}
