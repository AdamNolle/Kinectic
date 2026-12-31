use crate::pixels::*;

use crate::studio;
use crate::{
    body,
    capture::{Camera, Mode, Settings},
    export,
    fusion::Model,
    preset,
    render::{self, Orbit, Renderer},
};
use eframe::{egui::*, glow::HasContext};
use glam::Vec3;
use std::{
    path::PathBuf,
    sync::{
        mpsc::{self, Receiver},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
type CaptureAction = (&'static str, Mode);
type SoloFit = std::thread::JoinHandle<Result<(Vec<PathBuf>, String), String>>;

mod leveling;
mod projection;
mod range;
mod saving;
mod slides;

fn capture_actions(profile: usize) -> (CaptureAction, CaptureAction) {
    let label = [
        "Start object scan",
        "Start room scan",
        "Start body scan",
        "Start close-up scan",
    ][profile];
    let still = if profile == 3 {
        "Capture detail still"
    } else {
        "Capture still"
    };
    ((label, Mode::Fuse), (still, Mode::Burst))
}

fn timer_seconds(body: bool, delay: bool, mode: Mode) -> Option<u64> {
    (delay && mode == Mode::Burst).then_some(if body { 15 } else { 5 })
}

fn label(text: &str) -> RichText {
    RichText::new(text.to_uppercase())
        .font(title(11.))
        .extra_letter_spacing(1.15)
        .color(MUTED)
}
fn detail_toggle(ui: &mut Ui, enabled: &mut bool) {
    ui.checkbox(enabled,"Sharpen projected color").on_hover_text("Improves local contrast on the mesh. Original photos, geometry and measurements stay unchanged.");
}
fn note(ui: &mut Ui, t: &str) {
    ui.label(RichText::new(t).size(13.).color(MUTED));
}
fn stat(ui: &mut Ui, t: &str, v: impl ToString) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(t).color(MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(v.to_string()).font(title(14.)));
        });
    });
}
fn action(ui: &mut Ui, t: &str, primary: bool) -> bool {
    let button = Button::new(RichText::new(t).font(title(15.)).color(PALE))
        .corner_radius(7.)
        .stroke(Stroke::new(1_f32, if primary { VIOLET } else { LINE }))
        .fill(if primary {
            ROYAL
        } else {
            Color32::from_rgb(37, 36, 43)
        });
    let response = ui.add_sized(
        [ui.available_width(), if primary { 46. } else { 38. }],
        button,
    );
    if response.hovered() {
        ui.painter().rect_stroke(
            response.rect,
            7.,
            Stroke::new(1_f32, LILAC),
            StrokeKind::Inside,
        );
    }
    response.clicked()
}
fn rule(ui: &mut Ui) {
    let gap = if ui.ctx().screen_rect().height() < 760. {
        1.
    } else {
        5.
    };
    ui.add_space(gap);
    ui.separator();
    ui.add_space(gap);
}
fn segments(ui: &mut Ui, choice: &mut usize, labels: &[&str]) -> bool {
    let was = *choice;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.;
        let w = (ui.available_width() + 4.) / labels.len() as f32 - 4.;
        for (i, &name) in labels.iter().enumerate() {
            let active = i == *choice;
            if ui
                .add_sized(
                    [w, 34.],
                    Button::new(RichText::new(name).size(13.).color(if active {
                        LILAC
                    } else {
                        MUTED
                    }))
                    .fill(if active {
                        Color32::from_rgb(55, 38, 90)
                    } else {
                        Color32::from_rgb(34, 33, 40)
                    })
                    .stroke(Stroke::new(
                        1_f32,
                        if active { VIOLET } else { Color32::TRANSPARENT },
                    ))
                    .corner_radius(6.),
                )
                .clicked()
            {
                *choice = i
            }
        }
    });
    *choice != was
}
fn style(ctx: &Context) {
    let mut f = FontDefinitions::default();
    for (name, data, family) in [
        (
            "Archivo",
            include_bytes!("../assets/ArchivoText.ttf").as_slice(),
            FontFamily::Proportional,
        ),
        (
            "Title",
            include_bytes!("../assets/ArchivoTitle.ttf").as_slice(),
            FontFamily::Name("Title".into()),
        ),
    ] {
        f.font_data
            .insert(name.into(), Arc::new(FontData::from_static(data)));
        f.families.entry(family).or_default().insert(0, name.into());
    }
    ctx.set_fonts(f);
    ctx.set_theme(Theme::Dark);
    let mut v = Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = PANEL;
    v.extreme_bg_color = INK;
    v.override_text_color = Some(PALE);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1_f32, LINE);
    v.widgets.inactive.weak_bg_fill = Color32::from_rgb(42, 41, 46);
    v.selection.bg_fill = ROYAL;
    v.selection.stroke = Stroke::new(1_f32, LILAC);
    for w in [
        &mut v.widgets.inactive,
        &mut v.widgets.noninteractive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = CornerRadius::same(5);
    }
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(64, 41, 98);
    v.widgets.hovered.bg_stroke = Stroke::new(1_f32, VIOLET);
    v.widgets.active.weak_bg_fill = ROYAL;
    v.selection.stroke = Stroke::new(1_f32, PALE);
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = vec2(9., 9.);
        s.spacing.button_padding = vec2(9., 7.);
        s.spacing.interact_size.y = 26.;
        s.spacing.slider_width = 125.;
        for k in [TextStyle::Body, TextStyle::Button] {
            s.text_styles.insert(k, FontId::proportional(14.));
        }
    });
}
pub fn launch() -> Result<(), String> {
    #[cfg(windows)]
    unsafe {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
            fn FreeConsole() -> i32;
        }
        let mut ids = [0; 2];
        if GetConsoleProcessList(ids.as_mut_ptr(), 2) == 1 {
            FreeConsole();
        }
    }
    let opts = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("Kinectic")
            .with_icon(icon())
            .with_inner_size(if std::env::var_os("KINECTIC_COMPACT").is_some() {
                [1000., 660.]
            } else {
                [1340., 850.]
            })
            .with_min_inner_size([1000., 660.]),
        depth_buffer: 24,
        multisampling: if cfg!(windows) && std::env::var_os("KINECTIC_NO_MSAA").is_none() {
            4
        } else {
            0
        },
        vsync: true,
        ..Default::default()
    };
    eframe::run_native("Kinectic", opts, Box::new(|cc| Ok(Box::new(App::new(cc)?))))
        .map_err(|e| e.to_string())
}
type Reply = Receiver<Result<String, String>>;
type PngExport = (PathBuf, Receiver<Result<Vec<u8>, String>>);

struct Rates {
    since: Instant,
    draws: usize,
    meshes: usize,
    last_good: usize,
    view: f32,
    sensor: f32,
    fused: f32,
    mesh: f32,
}
impl Rates {
    fn new() -> Self {
        Self {
            since: Instant::now(),
            draws: 0,
            meshes: 0,
            last_good: 0,
            view: 0.,
            sensor: 0.,
            fused: 0.,
            mesh: 0.,
        }
    }
    fn update(&mut self, c: &Camera, good: usize) {
        self.draws += 1;
        let elapsed = self.since.elapsed().as_secs_f32();
        if elapsed >= 1. {
            self.view = self.draws as f32 / elapsed;
            self.sensor = c.received.swap(0, std::sync::atomic::Ordering::Relaxed) as f32 / elapsed;
            self.fused = good.saturating_sub(self.last_good) as f32 / elapsed;
            self.mesh = self.meshes as f32 / elapsed;
            self.last_good = good;
            self.since = Instant::now();
            self.draws = 0;
            self.meshes = 0;
        }
    }
}
struct Surface {
    model: Arc<Model>,
    photo: crate::photos::Photo,
}
struct App {
    clip: bool,
    clip_height: f32,
    playback_folder: Option<tempfile::TempDir>,
    rates: Rates,
    surface: Option<Surface>,
    surface_id: u64,
    surface_renderer: Arc<Mutex<Renderer>>,
    lost: usize,
    show_live: bool,
    predictive: bool,
    history: crate::predict::History,
    circuit: crate::circuit::Circuit,
    support: crate::evidence::Support,
    filled: usize,

    map: Option<crate::coverage::Map>,
    shaded: Option<render::Shading>,
    show_gaps: bool,
    inspect_gaps: bool,
    edge_job: Option<Receiver<Arc<Vec<u32>>>>,
    gaps: Option<Arc<Vec<u32>>>,
    benchmark: Option<(Instant, usize)>,
    playback: Option<(Instant, usize, usize)>,
    hd: bool,
    record_views: bool,
    record_depth: bool,
    split_room: bool,
    pending_sections: Vec<PathBuf>,
    room_index: usize,
    room_error: Option<String>,
    png: Option<PngExport>,
    pending_png: Option<PathBuf>,
    dlss: bool,
    #[cfg(windows)]
    dlss_installed: bool,
    recording: Option<PathBuf>,
    source_views: Option<crate::recording::Browser>,
    finished_folder: Option<PathBuf>,
    recovery: Option<Receiver<Result<Vec<PathBuf>, String>>>,
    recovered: Vec<PathBuf>,

    recent: Option<crate::photos::Photo>,
    photos: projection::Layer,
    originals: Vec<crate::photos::Photo>,
    selected_photo: usize,
    review_photo: Option<TextureHandle>,
    writing: Option<Reply>,
    smooth_profile: usize,
    photo: Option<TextureHandle>,
    anchor: Option<TextureHandle>,
    anchored_at: usize,
    shown: usize,
    follow: bool,
    auto_angle: bool,
    library: crate::library::Library,
    camera_large: bool,
    color_window: bool,
    photo_zoom: u8,
    enhance_detail: bool,
    pattern: Pattern,
    route: Vec<Vec2>,
    forward: Vec2,
    paused: bool,
    start_time: Option<Instant>,
    last_turn: f32,
    valid_fraction: f32,

    renderer: Arc<Mutex<Renderer>>,
    gpu: String,
    cam: Option<Camera>,
    mode: Mode,
    settings: Settings,
    profile: usize,
    setup_page: usize,
    review_page: usize,
    capture_page: usize,
    room_view: usize,
    level: leveling::Level,
    inside: render::room::Interior,
    person_mode: usize,
    autosave_person: bool,
    solo_clear: bool,
    solo: Option<crate::solo::Task>,
    solo_fit: Option<SoloFit>,
    distance: range::Guide,
    focus_uv: Option<[f32; 2]>,
    print_preview: Option<TextureHandle>,
    compare_print: bool,
    photo_scale: f32,
    material: usize,
    surface_hint: String,
    model: Arc<Model>,
    generation: u64,
    sequence: u64,
    orbit: Orbit,
    viewport: Rect,
    bounds: [Vec3; 2],
    fps: f32,
    center: Option<u16>,
    good: usize,
    rejected: usize,
    foreground: usize,
    revisits: usize,
    refinements: usize,
    tracking: String,
    error: String,
    notice: String,
    fraction: f32,
    show_section: bool,
    section: Option<body::Section>,
    points: Vec<Vec3>,
    path: Option<PathBuf>,
    scan_set: Vec<PathBuf>,
    scan_index: usize,
    tilt: i32,
    measured: Option<i32>,
    motor: Option<Receiver<Result<f32, String>>>,
    tilt_scan: Option<crate::tilt_scan::Task>,
    sensor_task: Option<crate::sensor_session::Task>,
    sensor_seconds: u64,
    motor_msg: String,
    timer: Option<(Instant, Mode)>,
    delay: bool,
    reference: f32,
    saving_project: Option<(u64, PathBuf)>,
    close_after_solo: bool,
    closing: bool,
    close_after_recording: bool,
    confirm: bool,
    format: usize,
}
impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Result<Self, String> {
        style(&cc.egui_ctx);
        let gl = cc.gl.as_ref().ok_or("OpenGL 3.3 required")?;
        let gpu = unsafe { gl.get_parameter_string(eframe::glow::RENDERER) };
        eprintln!("OpenGL: {gpu}");
        let renderer = Arc::new(Mutex::new(unsafe { Renderer::new(gl)? }));
        let settings = preset("room")?;
        let command = std::env::args_os().nth(1).unwrap_or_default();
        let simulation = command == "--benchmark-scan";
        let from_recording = command == "--review-recording" || command == "--review-room";
        let first = if from_recording { 3 } else { 2 };
        let path = std::env::args_os().nth(first).map(PathBuf::from);
        let source_views = if from_recording {
            let folder = std::env::args_os()
                .nth(2)
                .ok_or("Missing recording directory")?;
            Some(crate::recording::Browser::new(std::path::Path::new(
                &folder,
            ))?)
        } else {
            None
        };
        let mut app = Self {
            clip: false,
            clip_height: 0.,
            playback_folder: None,
            rates: Rates::new(),
            surface: None,
            surface_id: 0,
            lost: 0,
            show_live: true,
            predictive: true,
            history: Default::default(),
            circuit: Default::default(),
            support: Default::default(),
            filled: 0,
            surface_renderer: Arc::new(Mutex::new(unsafe { Renderer::new(gl)? })),
            map: None,
            shaded: None,
            show_gaps: false,
            inspect_gaps: false,
            edge_job: None,
            gaps: None,
            benchmark: None,
            playback: None,
            hd: true,
            record_views: false,
            record_depth: true,
            split_room: true,
            pending_sections: Vec::new(),
            room_index: 0,
            room_error: None,
            png: None,
            pending_png: None,
            dlss: false,
            #[cfg(windows)]
            dlss_installed: crate::dlss::installed(),
            recording: None,
            source_views,
            finished_folder: None,
            recovery: None,
            recovered: Vec::new(),
            recent: None,
            photos: Default::default(),
            originals: vec![],
            selected_photo: 0,
            review_photo: None,
            writing: None,
            smooth_profile: 0,
            photo: None,
            anchor: None,
            anchored_at: 0,
            shown: 0,
            follow: true,
            auto_angle: true,
            library: Default::default(),
            camera_large: false,
            color_window: false,
            photo_zoom: 1,
            enhance_detail: true,
            pattern: Pattern::new(&cc.egui_ctx),
            route: Vec::new(),
            forward: Vec2::new(0., -1.),
            paused: false,
            start_time: None,
            last_turn: 0.,
            valid_fraction: 0.,

            renderer,
            gpu,
            cam: if path.is_none() {
                Some(Camera::interactive(settings, true))
            } else {
                None
            },
            mode: Mode::Live,
            settings,
            profile: 1,
            setup_page: 0,
            review_page: 0,
            capture_page: 0,
            room_view: 0,
            level: Default::default(),
            inside: Default::default(),
            person_mode: 0,
            autosave_person: true,
            solo_clear: false,
            solo: None,
            solo_fit: None,
            distance: Default::default(),
            focus_uv: None,
            print_preview: None,
            compare_print: false,
            photo_scale: 1.,
            material: 5,
            surface_hint: String::new(),
            model: Arc::default(),
            generation: 0,
            sequence: 0,
            orbit: Orbit::default(),
            viewport: Rect::from_min_size(Pos2::ZERO, vec2(900., 680.)),
            bounds: [Vec3::ZERO; 2],
            fps: 0.,
            center: None,
            good: 0,
            rejected: 0,
            foreground: 0,
            revisits: 0,
            refinements: 0,
            tracking: String::new(),
            error: String::new(),
            notice: String::new(),
            fraction: 0.55,
            show_section: false,
            section: None,
            points: vec![],
            path: None,
            scan_set: std::env::args_os().skip(first).map(PathBuf::from).collect(),
            scan_index: 0,
            tilt: 0,
            measured: None,
            motor: None,
            tilt_scan: None,
            sensor_task: None,
            sensor_seconds: 20,
            motor_msg: String::new(),
            timer: None,
            delay: false,
            reference: 100.,
            saving_project: None,
            close_after_solo: false,
            closing: false,
            close_after_recording: false,
            confirm: false,
            format: 0,
        };
        if simulation {
            let folder = path.ok_or("Missing recording path")?;
            let start = std::env::args()
                .nth(3)
                .and_then(|s| s.parse::<usize>().ok())
                .and_then(|n| n.checked_sub(1))
                .ok_or("Choose a start view from 1")?;
            let views: Vec<_> = crate::replay::view_directories(&folder)?
                .into_iter()
                .skip(start)
                .take(120)
                .collect();
            if views.len() != 120 {
                return Err("Benchmark requires 120 views from the starting position.".into());
            }
            app.scan_set.clear();
            app.cam = Some(Camera::playback(settings, views));
            let scratch = tempfile::tempdir().map_err(|e| e.to_string())?;
            *app.cam.as_ref().unwrap().room_folder.lock().unwrap() =
                Some(scratch.path().to_owned());
            app.playback_folder = Some(scratch);
            app.playback = Some((Instant::now(), 0, 0));
            app.command(Mode::Fuse);
        } else if let Some(p) = path {
            let m = export::load(&p).map_err(|e| e.to_string())?;
            if m.vertices.is_empty() {
                return Err("Empty mesh".into());
            }
            app.path = Some(p);
            app.review(m);
            if command == "--review-room" {
                app.plan_view();
            }
            if std::env::args_os()
                .nth(1)
                .is_some_and(|v| v == "--benchmark")
            {
                app.benchmark = Some((Instant::now(), 0));
            }
        }
        Ok(app)
    }
    fn command(&mut self, m: Mode) {
        self.timer = None;
        if m == Mode::Fuse && self.profile == 1 && self.split_room && self.playback.is_none() {
            if let Some(c) = &self.cam {
                let root = crate::library::sessions();
                let path = root.join(format!(
                    "Room-{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis()
                ));
                if let Err(e) =
                    std::fs::create_dir_all(&root).and_then(|_| std::fs::create_dir(&path))
                {
                    self.notice = format!("Create room folder: {e}");
                    return;
                }
                *c.room_folder.lock().unwrap() = Some(path);
            }
        }
        if m == Mode::Fuse && self.record_views {
            let root = crate::library::sessions();
            let path = root.join(format!(
                "Recording-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
            ));
            let result = std::fs::create_dir_all(&root)
                .map_err(|e| e.to_string())
                .and_then(|_| crate::archive::Archive::start(&path));
            match result {
                Ok(writer) => {
                    if let Some(cam) = &self.cam {
                        cam.record_depth
                            .store(self.record_depth, std::sync::atomic::Ordering::Relaxed);
                        *cam.archive.lock().unwrap() = Some(writer);
                        self.recording = Some(path);
                    }
                }
                Err(e) => {
                    self.notice = format!("Could not start local recording. {e}");
                    return;
                }
            }
        }
        if matches!(m, Mode::Live | Mode::Burst | Mode::Fuse) {
            self.shown = 0;
            self.distance = Default::default();
            self.print_preview = None;
            self.level = Default::default();
            self.photos = Default::default();
            self.photos.reset_live(m == Mode::Fuse && self.hd);
            self.pending_sections.clear();
            self.room_index = 0;
            self.capture_page = 0;
            self.inside = Default::default();
            self.room_view = 0;
            self.clip = false;
            self.solo_clear = false;
            self.circuit = Default::default();
            self.support = Default::default();
            self.history.clear();
            self.filled = 0;
            self.room_error = None;
            self.rates = Rates::new();
            if let Some(c) = &self.cam {
                c.received.store(0, std::sync::atomic::Ordering::Relaxed);
            }
            self.surface = None;
            self.lost = 0;
            if m == Mode::Fuse {
                if let Some(cam) = &self.cam {
                    cam.full_preview
                        .store(self.profile != 1, std::sync::atomic::Ordering::Relaxed);
                }
                self.shaded = None;
                self.model = Arc::default();
                self.generation += 1;
            }
            self.follow = true;
            self.auto_angle = true;
            self.revisits = 0;
            self.refinements = 0;
            self.recent = None;
            self.gaps = None;
            self.map = None;
            self.originals.clear();
            self.review_photo = None;
            self.selected_photo = 0;
            self.anchor = None;
            self.anchored_at = 0;
            if let Some(c) = &self.cam {
                c.paused.store(false, std::sync::atomic::Ordering::Relaxed);
            }
            self.route.clear();
            self.good = 0;
            self.rejected = 0;
            self.last_turn = 0.;
            self.paused = false;
            self.start_time = (m == Mode::Fuse).then(Instant::now);
        }
        self.mode = m;
        self.tracking.clear();
        self.notice.clear();
        if let Some(c) = &self.cam {
            c.latest.lock().unwrap().take();
            self.sequence += 1;
            let _ = c.tx.send((m, self.settings));
        }
    }
    fn finish_recording(&mut self) {
        if let Some(folder) = self.recording.take() {
            self.finished_folder = Some(folder.clone());
            if let Some(writer) = self
                .cam
                .as_ref()
                .and_then(|cam| cam.archive.lock().unwrap().take())
            {
                let (tx, rx) = mpsc::channel();
                self.writing = Some(rx);
                std::thread::spawn(move || {
                    let _ = tx.send(
                        writer
                            .finish()
                            .map(|result| format!("{result} {}", folder.display())),
                    );
                });
            }
        }
    }
    fn reset(&mut self) {
        self.finish_recording();
        self.scan_set.clear();
        self.finished_folder = None;
        self.source_views = None;
        self.recovered.clear();
        self.edge_job = None;
        self.confirm = false;
        self.points.clear();
        self.focus_uv = None;
        self.path = None;
        self.section = None;
        self.show_section = false;
        self.orbit = Orbit::default();
        if self.profile == 0 || self.profile == 3 {
            self.orbit.scale = 1.75;
        }
        self.shaded = None;
        self.model = Arc::default();
        self.generation += 1;
        self.error.clear();
        self.fps = 0.;
        self.center = None;
        self.cam.take();
        self.motor_msg.clear();
        self.measured = None;
        self.photo = None;
        self.cam = Some(Camera::interactive(self.settings, self.hd));
        self.sequence = 0;
        self.command(Mode::Live);
    }
    fn view_selector(&mut self, ui: &mut Ui) {
        let camera_label = if (self.bounds[1] - self.bounds[0]).max_element() > 2. {
            "Inside"
        } else {
            "Sensor"
        };
        if segments(ui, &mut self.room_view, &["Orbit", camera_label, "Top"]) {
            self.auto_angle = false;
            self.follow = true;
            self.clip = false;
            self.points.clear();
            self.focus_uv = None;
            match self.room_view {
                1 => {
                    self.inside =
                        render::room::Interior::aligned(&self.model, self.display_rotation());
                }
                2 => {
                    self.clip_height = render::room::cut_height(self.bounds);
                    self.plan_view();
                }
                _ => self
                    .orbit
                    .fit_scan(self.bounds, self.viewport.aspect_ratio()),
            }
        }
        if self.room_view == 1 {
            ui.columns(2, |cols| {
                if action(&mut cols[0], "Look left", false) {
                    self.inside.yaw -= std::f32::consts::FRAC_PI_3;
                }
                if action(&mut cols[1], "Look right", false) {
                    self.inside.yaw += std::f32::consts::FRAC_PI_3;
                }
            });
            note(
                ui,
                "Drag to look around. Scroll to zoom. Double-click to reset.",
            );
        }
    }
    fn plan_view(&mut self) {
        self.room_view = 2;
        self.auto_angle = false;
        self.clip = true;
        self.orbit.yaw = 0.;
        self.orbit.pitch = std::f32::consts::FRAC_PI_2;
        self.orbit
            .follow(self.bounds, self.viewport.aspect_ratio(), true);
        self.points.clear();
        self.focus_uv = None;
    }
    fn review(&mut self, m: Model) {
        self.smooth_profile = if self.settings.body {
            1
        } else if self.profile == 1 {
            2
        } else {
            0
        };
        self.history.clear();
        self.finish_recording();
        self.surface = None;
        self.recent = None;
        self.edge_job = None;
        self.mode = Mode::Review;
        self.photo_scale = 1.;
        self.print_preview = None;
        self.selected_photo = 0;
        self.review_photo = None;
        self.motor_msg.clear();
        self.measured = None;
        self.gaps = None;
        self.map = None;
        self.photo = None;
        self.anchor = None;
        self.camera_large = false;
        self.cam.take();
        self.timer = None;
        self.error.clear();
        self.generation += 1;
        self.shaded = None;
        self.model = Arc::new(m);
        self.prepare_photos();
        self.level.review(&self.model);
        self.bounds = crate::upright::extents(&self.model, self.display_rotation());
        self.clip = false;
        self.clip_height = self.bounds[0].y + (self.bounds[1].y - self.bounds[0].y) * 0.60;
        self.orbit
            .fit_scan(self.bounds, self.viewport.aspect_ratio());
        self.room_view = 0;
        self.review_page = 0;
        self.inside = Default::default();
        let span = self.bounds[1] - self.bounds[0];
        if !self.settings.body
            && span.x.max(span.z) > 2.0
            && render::room::surrounds_sensor(&self.model)
        {
            self.clip_height = render::room::cut_height(self.bounds);
            self.clip = true;
            self.orbit.pitch = 1.;
            self.orbit.yaw = -0.25;
            self.orbit
                .follow(self.bounds, self.viewport.aspect_ratio(), true);
        }
        self.points.clear();
        self.focus_uv = None;
        self.section = None;
        self.show_section = false;
    }
    fn camera_waiting(&self) -> bool {
        self.cam
            .as_ref()
            .is_some_and(|c| c.recovering.lock().unwrap().is_some())
    }
    fn poll(&mut self, ctx: &Context) {
        self.poll_photos(ctx);
        if self.mode == Mode::Live && self.recording.is_some() {
            self.finish_recording();
        }
        if let Some((end, m)) = self.timer {
            if self.camera_waiting() {
                self.timer = None;
                self.notice = "Timer cancelled while the camera reconnects.".into();
            } else if Instant::now() >= end {
                if self.settings.body {
                    crate::sweep::cue(false);
                }
                self.command(m)
            }
        }
        if let Some(c) = &self.cam {
            c.shading.store(
                matches!(self.material, 1 | 5),
                std::sync::atomic::Ordering::Relaxed,
            );
            c.boundaries
                .store(self.show_gaps, std::sync::atomic::Ordering::Relaxed);
            self.rates.update(c, self.good);
            if self.paused || !self.error.is_empty() {
                ctx.request_repaint_after(Duration::from_millis(50));
            } else {
                ctx.request_repaint();
            }
            let mut fresh = None;
            if !self.show_live {
                self.surface = None;
                self.history.clear();
                self.filled = 0;
            }
            let raw = c.picture.lock().unwrap().take();
            if let Some(raw) = raw {
                let image =
                    ColorImage::from_rgb(crate::photos::size(&raw), bytemuck::cast_slice(&raw));
                if let Some(texture) = &mut self.photo {
                    texture.set(image, TextureOptions::LINEAR)
                } else {
                    self.photo = Some(ctx.load_texture("viewfinder", image, TextureOptions::LINEAR))
                }
            }
            let current_section = c.section.load(std::sync::atomic::Ordering::Acquire);
            if self.mode == Mode::Fuse && self.room_index != current_section {
                self.level = Default::default();
                self.photos
                    .retain_section(self.room_index + 1, &self.originals);
                self.photos.reset_live(self.photos.enabled);
                self.room_index = current_section;
                self.circuit = Default::default();
                self.support = Default::default();
                self.history.clear();
                self.filled = 0;
                self.last_turn = 0.;
                self.inside = Default::default();
                self.room_view = 0;
                self.clip = false;
                self.anchored_at = 0;
                self.good = 0;
                self.lost = 0;
                self.map = None;
                self.tracking.clear();
                self.shaded = None;
                self.model = Arc::default();
                self.generation += 1;
                self.orbit = Orbit::default();
                self.follow = true;
                self.auto_angle = true;
                self.originals.clear();
                self.shown = 0;
                self.distance = Default::default();
                self.anchor = None;
                self.recent = None;
                self.surface = None;
                self.gaps = None;
                self.route.clear();
            }
            if let Some((seq, section, p)) = c.take_matched() {
                if seq == self.sequence && (self.mode != Mode::Fuse || section == self.room_index) {
                    if self.mode == Mode::Fuse
                        && (self.anchor.is_none() || p.frame >= self.anchored_at + 3)
                    {
                        self.anchored_at = p.frame;
                        let img = ColorImage::from_rgb(
                            crate::photos::size(&p.pixels),
                            bytemuck::cast_slice(&p.pixels),
                        );
                        if let Some(t) = &mut self.anchor {
                            t.set(img, TextureOptions::LINEAR)
                        } else {
                            self.anchor =
                                Some(ctx.load_texture("tracked", img, TextureOptions::LINEAR));
                        }
                    }
                    if self.mode == Mode::Fuse {
                        self.support
                            .observe(&p, self.settings.near, self.settings.far);
                        fresh = Some(p.clone());
                        self.recent = Some(p.clone());
                        self.lost = 0;
                    }
                    p.retain(&mut self.originals);
                    if self.mode == Mode::Fuse {
                        self.photos.refresh_live(&self.originals, self.good);
                    }
                }
            }
            if self.mode == Mode::Fuse {
                let part = c.preview.lock().unwrap().take();
                if let Some(part) =
                    part.filter(|m| m.sequence == self.sequence && m.section == self.room_index)
                {
                    if self.profile == 1 {
                        self.level.observe(&part.model, true);
                    }
                    self.bounds = self.level.frame(part.bounds);
                    self.shaded = part.shaded;
                    if self.profile == 1 {
                        self.clip_height = render::room::cut_height(self.bounds);
                    }
                    if self.follow {
                        if self.auto_angle && self.profile == 1 {
                            if self.last_turn > 125. || self.clip {
                                self.orbit.pitch += (1.0 - self.orbit.pitch).clamp(-0.07, 0.07);
                                self.clip = true;
                            } else {
                                self.orbit.yaw = render::room::approach_angle(
                                    self.orbit.yaw,
                                    Orbit::room_angle(self.bounds),
                                );
                            }
                        }
                        self.orbit.follow(
                            self.bounds,
                            self.viewport.aspect_ratio(),
                            self.shown == 0,
                        );
                    }
                    self.generation += 1;
                    self.rates.meshes += 1;
                    self.shown = part.accepted;
                    self.gaps = Some(part.edges);
                    self.model = Arc::new(part.model);
                }
            }
            let err = c.error.lock().unwrap().take();
            if let Some(e) = err {
                self.error = e;
                self.timer = None;
            }
            let update = c.latest.lock().unwrap().take();
            if let Some(u) = update {
                // A camera frame can finish processing after the user changed mode or range.
                if u.sequence != self.sequence
                    || (u.mode == Mode::Fuse && u.section != self.room_index)
                {
                    return;
                }
                if u.mode == Mode::Fuse && u.good != self.good && u.good > 0 {
                    if !self.paused
                        && u.message.is_empty()
                        && (self.profile == 1 || self.settings.body)
                    {
                        self.circuit.observe(
                            u.position,
                            u.forward,
                            self.settings.body,
                            u.center
                                .filter(|z| (self.settings.near..=self.settings.far).contains(z)),
                        );
                    }
                    self.route.push(vec2(u.position[0], u.position[2]));
                    self.forward = vec2(u.forward[0], u.forward[2]);
                    self.last_turn = self
                        .last_turn
                        .max((-u.forward[2]).clamp(-1., 1.).acos().to_degrees());
                    if self.route.len() > 3000 {
                        self.route = self.route.iter().step_by(2).copied().collect();
                    }
                }
                if u.mode == Mode::Live {
                    self.gaps = u.live_edges;
                    self.recent = u.live_color;
                } else if u.mode == Mode::Fuse && !self.paused && !u.message.is_empty() {
                    self.lost += 1;
                    self.history.clear();
                    self.filled = 0;
                    fresh = u.live_color;
                    self.surface = None;
                }
                if matches!(u.mode, Mode::Live | Mode::Fuse) {
                    self.valid_fraction = u.coverage;
                    self.map = u.map;
                }
                if self.settings.body
                    && self.mode == Mode::Burst
                    && matches!(u.mode, Mode::Review | Mode::Live)
                {
                    crate::sweep::cue(true);
                }
                if u.mode == Mode::Live && self.mode == Mode::Burst {
                    self.notice = u.message.clone();
                }
                self.room_error = u.section_error;
                if !u.pending_sections.is_empty() {
                    self.pending_sections = u.pending_sections;
                    self.path = None;
                    self.notice=format!("{} earlier sections are saved. Save this section as a new PLY to compare them.",self.pending_sections.len());
                }
                if u.mode == Mode::Review && !u.sections.is_empty() {
                    self.path = u.sections.first().cloned();
                    self.scan_set = u.sections;
                    self.scan_index = 0;
                    self.photos
                        .retain_section(self.room_index + 1, &self.originals);
                    self.originals.clear();
                    self.notice = format!(
                        "{} separate meshes saved in Kinectic Sessions. Largest first.",
                        self.scan_set.len()
                    );
                }
                self.mode = u.mode;
                self.fps = u.fps;
                self.good = u.good;
                self.rejected = u.rejected;
                self.foreground = u.skipped_foreground;
                self.revisits = u.revisits;
                self.refinements = u.refinements;
                self.center = u.center;
                if matches!(u.mode, Mode::Live | Mode::Fuse) {
                    let reading = if self.paused || (u.mode == Mode::Fuse && !u.message.is_empty())
                    {
                        None
                    } else {
                        u.center
                    };
                    self.distance.observe(Instant::now(), reading, u.depth_fx);
                    self.distance.vertical_span = u.vertical_span;
                }
                self.tracking = u.message;
                if let Some(m) = u.model {
                    if self.mode == Mode::Review {
                        self.review(m);
                        if self.autosave_person
                            && self.settings.body
                            && self.path.is_none()
                            && self.playback.is_none()
                            && !self.model.indices.is_empty()
                        {
                            self.save_person();
                        }
                    } else {
                        if self.profile == 1 && self.mode == Mode::Live {
                            self.level.observe(&m, false);
                        }
                        if self.settings.body
                            && self.mode == Mode::Live
                            && self.follow
                            && !m.indices.is_empty()
                        {
                            let first = self.model.indices.is_empty();
                            self.bounds = render::bounds(&m);
                            self.orbit
                                .follow(self.bounds, self.viewport.aspect_ratio(), first);
                        }
                        self.shaded = None;
                        self.model = Arc::new(m);
                        self.generation += 1;
                    }
                }
            }
            if let Some(photo) = fresh.filter(|_| self.mode == Mode::Fuse && self.show_live) {
                self.surface_id += 1;
                let prediction = if self.predictive && self.lost == 0 && !self.paused {
                    self.history.push(&photo)
                } else {
                    None
                };
                self.filled = prediction.as_ref().map_or(0, |(_, n)| *n);
                let model = crate::fusion::live_surface(
                    prediction
                        .as_ref()
                        .map_or(&*photo.observation, |(frame, _)| frame),
                    self.settings.near,
                    self.settings.far,
                );
                self.surface = Some(Surface {
                    model: Arc::new(model),
                    photo,
                });
            }
        }
        if let Some(rx) = &self.motor {
            ctx.request_repaint_after(Duration::from_millis(100));
            let reply = match rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("Motor check stopped. Retry Read.".into()))
                }
            };
            if let Some(reply) = reply {
                self.motor_msg = match reply {
                    Ok(d) => {
                        self.tilt = (d.round() as i32).clamp(-25, 25);
                        self.measured = Some(self.tilt);
                        format!("Measured {d:.1}°")
                    }
                    Err(e) => e,
                };
                self.motor = None;
            }
        }
        if let Some((path, rx)) = &self.png {
            ctx.request_repaint_after(Duration::from_millis(40));
            match rx.try_recv() {
                Ok(result) => {
                    self.notice =
                        match result.and_then(|bytes| crate::export::save_png(path, &bytes)) {
                            Ok(()) => format!("Saved {}", path.display()),
                            Err(e) => e,
                        };
                    self.png = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.png = None;
                    self.notice = "4K rendering stopped.".into();
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &self.recovery {
            ctx.request_repaint_after(Duration::from_millis(100));
            match rx.try_recv() {
                Ok(Ok(paths)) => {
                    self.notice = if paths.len() == 1 {
                        format!("Saved {}", paths[0].display())
                    } else {
                        format!(
                            "Saved {} meshes in {}.",
                            paths.len(),
                            paths[0].parent().unwrap().display()
                        )
                    };
                    self.recovered = paths;
                    self.recovery = None;
                }
                Ok(Err(e)) => {
                    self.notice = e;
                    self.recovery = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.notice = "Section recovery stopped.".into();
                    self.recovery = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &self.writing {
            ctx.request_repaint_after(Duration::from_millis(80));
            match rx.try_recv() {
                Ok(result) => {
                    let close = std::mem::take(&mut self.close_after_recording) && result.is_ok();
                    if let Some((generation, path)) = self.saving_project.take() {
                        if result.is_ok() && generation == self.generation {
                            self.saved_ply(path);
                        }
                    }
                    self.notice = result.unwrap_or_else(|e| e);
                    self.writing = None;
                    if close {
                        self.mode = Mode::Live;
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.saving_project = None;
                    self.notice =
                        "Save stopped unexpectedly. Keep this scan open and try again.".into();
                    self.writing = None;
                    self.close_after_recording = false;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
    }
    fn solo_progress(&mut self, ctx: &Context) {
        use std::sync::atomic::Ordering;
        let closing = ctx.input(|i| i.viewport().close_requested());
        if closing {
            self.close_after_solo = true;
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }
        ctx.request_repaint_after(Duration::from_millis(80));
        if self.solo.as_ref().is_some_and(|t| t.worker.is_finished()) {
            let t = self.solo.take().unwrap();
            if self.close_after_solo {
                let outcome = t.worker.join();
                if let Ok(Err(message)) = outcome {
                    if message.to_lowercase().contains("tilt")
                        || message.to_lowercase().contains("motor")
                        || message.contains("Could not confirm return")
                    {
                        self.close_after_solo = false;
                        self.error = message;
                        return;
                    }
                }
                self.close_after_solo = false;
                ctx.send_viewport_cmd(ViewportCommand::Close);
                return;
            }
            match t
                .worker
                .join()
                .unwrap_or_else(|_| Err("Solo capture interrupted. Check motor angle.".into()))
            {
                Ok(session) => {
                    self.solo_fit =
                        Some(std::thread::spawn(move || crate::solo_fit::finish(session)))
                }
                Err(e) => {
                    self.reset();
                    self.notice = e;
                    return;
                }
            }
        }
        if self.solo_fit.as_ref().is_some_and(|h| h.is_finished()) {
            let result = self.solo_fit.take().unwrap().join().unwrap_or_else(|_| {
                Err("Body alignment stopped. Check Kinectic Sessions for saved views.".into())
            });
            if std::mem::take(&mut self.close_after_solo) {
                ctx.send_viewport_cmd(ViewportCommand::Close);
                return;
            }
            match result {
                Ok((paths, message)) if !paths.is_empty() => {
                    self.open_set(paths, 0);
                    if self.mode == Mode::Review {
                        self.notice = message;
                    } else {
                        self.error = "Could not open saved views. Reconnect to resume.".into();
                    }
                }
                Ok(_) => {
                    self.reset();
                    self.notice = "No usable views. Check framing and distance.".into();
                }
                Err(e) => {
                    self.reset();
                    self.notice = e;
                }
            }
            return;
        }
        CentralPanel::default()
            .frame(Frame::new().fill(PANEL))
            .show(ctx, |ui| {
                ui.add_space((ui.available_height() * 0.32).max(10.));
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("Solo body scan").font(title(28.)).color(PALE));
                    ui.add_space(24.);
                    ui.spinner();
                    ui.add_space(16.);
                    if let Some(t) = &self.solo {
                        ui.label(
                            RichText::new(t.status.lock().unwrap().clone())
                                .color(LILAC)
                                .size(26.),
                        );
                        ui.add_space(20.);
                        note(ui, "Two tones to turn right 45° · One high tone to hold");
                        if t.cancel.load(Ordering::Relaxed) {
                            note(ui, "Stopping and checking tilt…");
                        } else if closing || ui.button("Stop and return").clicked() {
                            t.cancel.store(true, Ordering::Relaxed);
                        }
                    } else {
                        ui.heading("Checking overlaps between views…");
                    }
                });
            });
    }
    fn profile_name(&self) -> &'static str {
        ["object", "room", "body", "close"][self.profile]
    }
    fn start(&mut self, m: Mode) {
        if let Some(seconds) = timer_seconds(self.settings.body, self.delay, m) {
            self.timer = Some((Instant::now() + Duration::from_secs(seconds), m));
        } else {
            self.command(m)
        }
    }
    fn capture(&mut self, ui: &mut Ui) {
        if self.error.is_empty() && self.camera_waiting() {
            if let Some(cam) = &self.cam {
                let reason = cam.recovering.lock().unwrap().clone().unwrap_or_default();
                ui.colored_label(LILAC, reason);
                if self.mode == Mode::Fuse && (self.good > 0 || self.room_index > 0) {
                    note(ui, "Finish scan keeps the geometry already tracked.");
                }
                if matches!(self.mode, Mode::Live | Mode::Fuse)
                    && self.motor.is_none()
                    && action(ui, "Retry now", false)
                {
                    cam.reconnect();
                }
            }
        }
        let ready = self.mode == Mode::Live && self.timer.is_none();
        if ready {
            ui.label(label("Scan subject"));
            if segments(
                ui,
                &mut self.profile,
                &["Object", "Room", "Person", "Close-up"],
            ) {
                self.settings = preset(self.profile_name()).unwrap();
                self.delay = self.settings.body;
                self.setup_page = 0;
                self.fit();
                self.command(Mode::Live);
                self.shaded = None;
                self.model = Arc::default();
                self.generation += 1;
            }
            if self.settings.body
                && segments(ui, &mut self.person_mode, &["Handheld", "Solo", "Still"])
            {
                self.solo_clear = false;
            }
            note(ui, match self.profile {
                0 => "Frame the object from 0.8–1.2 m. Move around it slowly, keeping its edges in view.",
                1 => "Start at a corner or furniture. Pan slowly and overlap each view.",
2 if self.person_mode==1=>"Place the Kinect level at waist height on a stable surface. Leave 2.5–3 m to stand and turn.",
2 if self.person_mode==2=>"For a full figure, check for space above the head and below the feet.",
2 => "Center the torso. Start 2.5–3 m away for a full figure or closer for upper-body detail.",
                _ => "Center a matte object at 0.8–1.1 m. Move in a small arc. For print, keep the cover facing the camera."
            });
            if self.settings.body && self.person_mode != 1 {
                ui.checkbox(&mut self.autosave_person, "Save body mesh on finish")
                    .on_hover_text("Saves a colored PLY in Kinectic Sessions, visible in Library. Original camera photos stay separate.");
            }
        }
        if !self.error.is_empty() {
            ui.colored_label(LILAC, &self.error);
            if self.mode == Mode::Live {
                note(ui,"Check power and close other camera apps. On Windows, run Set up camera.cmd if needed.");
                self.motor_panel(ui);
            }
            if self.mode == Mode::Fuse
                && (self.good > 0 || self.room_index > 0)
                && action(ui, "Finish partial scan", true)
            {
                self.command(Mode::Finish)
            }
            if self.mode == Mode::Finish {
                ui.spinner();
                return;
            }
            if self.mode == Mode::Live && self.hd && action(ui, "Switch to standard color", false) {
                self.hd = false;
                self.reset();
                return;
            }
            if self.mode == Mode::Burst && action(ui, "Cancel still", false) {
                self.command(Mode::Live);
                return;
            }
            if self.mode == Mode::Fuse && self.good > 0 {
                note(
                    ui,
                    "Reconnect keeps this mesh. Resume from the last camera angle.",
                );
            }
            if action(ui, "Reconnect", false) {
                if let Some(c) = self.cam.as_ref().filter(|_| self.playback.is_none()) {
                    c.reconnect();
                    self.error.clear();
                    self.distance = Default::default();
                } else {
                    self.reset()
                }
            }
            return;
        }
        if let Some((when, _)) = self.timer {
            ui.label(format!(
                "Capture in {:.1} s",
                when.saturating_duration_since(Instant::now()).as_secs_f32()
            ));
            if self.settings.body && !self.tracking.is_empty() {
                ui.colored_label(LILAC, &self.tracking);
            }
            if action(ui, "Cancel timer", false) {
                self.timer = None
            }
            return;
        }
        if self.mode == Mode::Finish {
            ui.spinner();
            ui.label("Building full resolution mesh…");
            return;
        }
        if self.mode == Mode::Burst {
            ui.label(RichText::new("Hold still").font(title(18.)));
            meter(ui, self.good as f32 / self.settings.samples() as f32);
            stat(
                ui,
                "Frames",
                format!("{} / {}", self.good, self.settings.samples()),
            );
            if !self.tracking.is_empty() {
                ui.label(&self.tracking);
            }
            if action(ui, "Cancel", false) {
                self.command(Mode::Live)
            }
            return;
        }
        if self.mode == Mode::Fuse {
            if self.room_index > 0 {
                stat(ui, "Room section", self.room_index + 1);
            }

            if let Some(error) = &self.room_error {
                ui.colored_label(LILAC, error);
            }
            let elapsed = self.start_time.map_or(0, |t| t.elapsed().as_secs());
            stat(
                ui,
                if self.camera_waiting() {
                    "Mesh held · Reconnecting"
                } else if self.paused {
                    "Paused"
                } else if self.tracking.is_empty() {
                    "Scanning"
                } else {
                    "Mesh held · Realign"
                },
                format!("{:02}:{:02}", elapsed / 60, elapsed % 60),
            );
            let mut finish = false;
            let mut pause = false;
            ui.columns(2, |cols| {
                pause = action(
                    &mut cols[0],
                    if self.paused { "Resume" } else { "Pause" },
                    false,
                );
                finish = action(&mut cols[1], "Finish scan", true);
            });
            if finish {
                self.command(Mode::Finish);
                return;
            }
            if pause {
                self.paused = !self.paused;
                self.history.clear();
                self.filled = 0;
                if let Some(cam) = &self.cam {
                    cam.paused
                        .store(self.paused, std::sync::atomic::Ordering::Relaxed);
                }
            }
            if self.profile == 1 && self.split_room && self.playback.is_none() {
                if let Some(cam) = &self.cam {
                    let pending = cam.new_room.load(std::sync::atomic::Ordering::Acquire);
                    if ui
                        .add_enabled_ui(pending || (!self.paused && self.good > 0), |ui| {
                            action(
                                ui,
                                if pending {
                                    "Cancel room change"
                                } else {
                                    "New room"
                                },
                                false,
                            )
                        })
                        .inner
                    {
                        let _ = cam.new_room.compare_exchange(
                            pending,
                            !pending,
                            std::sync::atomic::Ordering::AcqRel,
                            std::sync::atomic::Ordering::Acquire,
                        );
                    }
                }
            }
            if self.capture_page == 0 {
                if !self.paused && self.tracking.is_empty() {
                    self.distance.show(ui, self.settings, self.settings.body);
                }
                if self.profile == 1 && self.shown > 0 {
                    self.view_selector(ui);
                    self.level_control(ui);
                }
                if self.paused {
                    note(ui, "Match the last camera angle before resuming.")
                } else if !self.tracking.is_empty() {
                    ui.colored_label(LILAC, &self.tracking);
                    if self.lost >= 2 && self.profile == 1 && self.recording.is_some() {
                        note(ui,"Keep scanning to record separate views. After finishing, choose Recover room sections in Review.");
                    }
                } else {
                    note(
                        ui,
                        if self.circuit.complete() {
                            "Lap complete. Revisit gaps from a different angle. Check boundaries in Preview."
                        } else if self.settings.body {
                            "Keep the person still. Move the camera slowly around them with the torso centered."
                        } else {
                            "Move slowly. Keep the same corners in view as you reveal new surfaces."
                        },
                    );
                }
                if self.profile == 1 || self.settings.body {
                    self.circuit.draw(ui);
                }
                if self.lost == 0 && self.good > 0 {
                    self.support.draw(ui);
                }
            } else if self.capture_page == 2 {
                note(
                    ui,
                    "Set the base down and clear the camera head before tilting.",
                );
                self.motor_panel(ui);
            } else if self.capture_page == 1 {
                if self.room_view != 1
                    && ui
                        .checkbox(&mut self.follow, "Keep whole scan in view")
                        .changed()
                    && self.follow
                    && self.shown > 0
                {
                    self.orbit
                        .follow(self.bounds, self.viewport.aspect_ratio(), true);
                }
                if self.profile == 1 && ui.checkbox(&mut self.clip, "Cut away ceiling").changed() {
                    self.auto_angle = false;
                }

                if let Some(cam) = &self.cam {
                    ui.checkbox(&mut self.show_live,"Show live depth").on_hover_text("Updates between whole-mesh rebuilds. The last measured mesh stays visible during realignment.");
                    if self.show_live {
                        if ui.checkbox(&mut self.predictive,"Preview small gaps").on_hover_text("Reproject matching depth from two earlier views. Preview only. Measurements and saved geometry use captured samples.").changed(){
                        self.history.clear();
                        self.filled=0;
                        self.surface=None;
                    }
                        if self.predictive && self.filled > 0 {
                            stat(ui, "Preview estimates", self.filled);
                        }
                    }
                    if self.hd {
                        ui.checkbox(
                            &mut self.photos.enabled,
                            "Keep HD textures on earlier surfaces",
                        );
                        detail_toggle(ui, &mut self.enhance_detail);
                    }
                    if self.hd {
                        let mut extra = cam.extra_depth.load(std::sync::atomic::Ordering::Relaxed);
                        if ui.checkbox(&mut extra,"Fuse between photos").on_hover_text("Use intermediate depth frames from the native driver for geometry. These frames have no photo. Disable if tracking falls behind.").changed(){
                        cam.extra_depth.store(extra,std::sync::atomic::Ordering::Relaxed);
                    }
                    }
                    let mut full = cam.full_preview.load(std::sync::atomic::Ordering::Relaxed);
                    if ui.checkbox(&mut full,"Full detail preview").on_hover_text("Uses the final mesh resolution. Turn off for faster updates in large rooms.").changed(){
                    cam.full_preview.store(full,std::sync::atomic::Ordering::Relaxed);
                }
                }
                ui.checkbox(&mut self.show_gaps, "Outline missing areas on mesh");
                if self.show_gaps {
                    self.gap_hint(ui);
                }
                if let Some(map) = &self.map {
                    map.draw(ui);
                }
            } else {
                if let Some(cam) = &self.cam {
                    if let Some(writer) = cam.archive.lock().unwrap().as_ref() {
                        let (saved, dropped) = writer.counts();
                        stat(ui, "Saved color and depth views", saved);
                        let (depth, missed) = writer.depth_counts();
                        if depth > 0 || missed > 0 {
                            stat(ui, "Extra depth saved", depth);
                            if missed > 0 {
                                ui.colored_label(
                                    LILAC,
                                    format!("{missed} extra depth frames skipped"),
                                );
                            }
                        }
                        let untracked = writer.untracked_count();
                        if untracked > 0 {
                            stat(ui, "Saved without a pose", untracked);
                        }
                        if dropped > 0 {
                            ui.colored_label(
                                LILAC,
                                format!("{dropped} views skipped by the recorder"),
                            );
                        }
                    }
                }
                stat(ui, "Processing", format!("{:.1} fps", self.fps));
                stat(ui, "Fused", format!("{:.1} fps", self.rates.fused));
                stat(
                    ui,
                    "Whole mesh",
                    format!("{:.1} updates/s", self.rates.mesh),
                );
                stat(ui, "Frames fused", self.good);
                stat(ui, "Frames skipped", self.rejected);
                stat(ui, "Confirmed returns", self.revisits);
                stat(ui, "Alignment refinements", self.refinements);
                note(ui,"Revisit corners from a slightly different angle to refine this section. Factory scale stays fixed.");
                if self.foreground > 800 {
                    stat(ui, "Unconfirmed depth pixels", self.foreground);
                    note(ui,"Changing surfaces detected. Revisit once clear. Fans, moving pets and reflections can leave gaps.");
                }
                stat(
                    ui,
                    "Mesh preview",
                    if self.shown > 0 {
                        format!("{} frames", self.shown)
                    } else {
                        "Preparing…".into()
                    },
                );
                meter(
                    ui,
                    self.good as f32 / (self.good + self.rejected).max(1) as f32,
                );

                ui.collapsing("Camera route", |ui| {
                    path_plot(ui, &self.route, self.forward);
                    stat(ui, "Largest turn", format!("{:.0}°", self.last_turn));
                    if let Some(photo) = &self.anchor {
                        ui.label(label("Last tracked view"));
                        ui.image((photo.id(), vec2(160., 160. / photo.aspect_ratio())));
                    }
                });
            }
            return;
        }
        rule(ui);
        let room = self.profile == 1;
        let enabled = !self.camera_waiting()
            && self.motor.is_none()
            && self.writing.is_none()
            && !self.model.indices.is_empty()
            && (!self.settings.detail || self.tracking.is_empty());
        let (primary, still) = capture_actions(self.profile);
        self.distance.show(
            ui,
            self.settings,
            self.settings.body && !self.model.indices.is_empty(),
        );
        if self.settings.body && self.person_mode == 1 {
            ui.label(label("Eight views · 12 s to get ready"));
            note(ui,"Face the camera with arms apart. Turn 45° to your right on two rising tones. Hold on the high tone while the camera tilts. Three low tones mean retry.");
            note(ui,"Independent body meshes save to Kinectic Sessions. Only matching surfaces can be joined.");
            ui.checkbox(
                &mut self.solo_clear,
                "Base stable, head clear, cable loose, space to turn",
            );
            if ui
                .add_enabled_ui(
                    self.solo_clear
                        && !self.camera_waiting()
                        && self.photo.is_some()
                        && self.motor.is_none()
                        && self.writing.is_none(),
                    |ui| action(ui, "Start solo scan", true),
                )
                .inner
            {
                self.cam.take();
                match crate::solo::Task::start(self.settings, self.solo_clear) {
                    Ok(t) => {
                        self.solo = Some(t);
                        self.solo_clear = false;
                        ui.ctx().request_repaint();
                    }
                    Err(e) => {
                        self.reset();
                        self.notice = e;
                    }
                }
                return;
            }
            ui.collapsing("Level the camera", |ui| self.motor_panel(ui));
            return;
        }
        if !self.settings.body || self.person_mode == 0 {
            if ui
                .add_enabled_ui(enabled, |ui| action(ui, primary.0, true))
                .inner
            {
                self.start(primary.1);
                return;
            }
            if !self.tracking.is_empty() {
                ui.colored_label(LILAC, &self.tracking);
            }
            if self.record_views {
                note(ui, "Recording on · Saves full photos and depth locally.");
            }
        }
        let body = self.settings.body;
        let still_active = self.person_mode == 2;
        let still_panel = |ui: &mut Ui| {
            ui.checkbox(
                &mut self.delay,
                if self.settings.body {
                    "15-second timer"
                } else {
                    "5-second timer"
                },
            );
            let solo = self.settings.body
                && !self.camera_waiting()
                && self.delay
                && self.photo.is_some()
                && self.motor.is_none()
                && self.writing.is_none();
            if ui
                .add_enabled_ui(enabled || solo, |ui| action(ui, still.0, false))
                .inner
            {
                self.start(still.1);
            }
            note(
                ui,
                if self.settings.detail {
                    "Keep the Kinect steady for 21 frames."
                } else {
                    "Set the Kinect down for one stacked view."
                },
            );
        };
        if body {
            if still_active {
                let mut still_panel = still_panel;
                still_panel(ui);
                if !self.tracking.is_empty() {
                    ui.colored_label(LILAC, &self.tracking);
                }
            }
        } else {
            ui.collapsing("Timed still", still_panel);
        }
        rule(ui);
        segments(
            ui,
            &mut self.setup_page,
            &["Quality", "Motor tilt", "Recording"],
        );
        ui.add_space(5.);
        if self.setup_page == 2 {
            if room {
                ui.checkbox(&mut self.split_room, "Keep sections after fast turns");
                if self.split_room {
                    note(ui,"When tracking breaks, slow down briefly. Separate meshes save locally in Kinectic Sessions.");
                }
            }
            if room && self.hd {
                ui.collapsing("Sensor originals", |ui|{
                #[cfg(target_os="linux")]
                if crate::bridge::enabled(){
                    note(ui,"In WSL use tools/wsl.sh --record-raw SECONDS FILE.kraw to record with Windows USB.");
                    return;
                }
                note(ui,"Capture the full background and depth stream, then build the room. The live preview pauses during recording.");
                ui.add(Slider::new(&mut self.sensor_seconds,5..=120).suffix(" s"));
                stat(ui,"Raw file size",format!("{:.2} GB",self.sensor_seconds as f32*0.0275));
                note(ui,"Saved locally in Kinectic Sessions. Records all ranges. Builds a room at 0.7 to 4 m with separate sections after tracking breaks.");
                if ui.add_enabled(enabled,Button::new("Record sensor originals")).clicked(){
                    self.cam.take();
                    self.sensor_task=Some(crate::sensor_session::Task::start(self.sensor_seconds,self.settings.voxel));
                    ui.ctx().request_repaint();
                }
            });
                if self.sensor_task.is_some() {
                    return;
                }
            }
            ui.checkbox(&mut self.record_views, "Record color and depth");
            if self.record_views {
                if self.hd {
                    ui.checkbox(&mut self.record_depth,"Save depth between photos").on_hover_text("Keeps additional tracked depth for offline reconstruction. Uses more space within the same 4 GB cap.");
                }
                note(ui, "Multi-view only. Saves tracked and untracked views, including background, in Kinectic Sessions. Up to 4 GB per scan.");
            }

            return;
        }
        if self.setup_page == 1 {
            note(
                ui,
                "Keep the base steady and the head clear before moving the motor.",
            );
            self.motor_panel(ui);
            if self.profile <= 1 && self.measured.is_some() {
                ui.collapsing("Three-angle scan", |ui| {
                note(ui, "Keep the base fixed and clear the camera head. Saves three HD views, then returns to the starting angle.");
                if ui.add_enabled(self.motor.is_none(), Button::new("Capture here, +8° and −8°")).clicked() {
                    self.cam.take();
                    self.tilt_scan = Some(crate::tilt_scan::Task::start(self.settings));
                    ui.ctx().request_repaint();
                }
            });
            }
            return;
        }
        let mut profile = usize::from(self.hd);
        if segments(ui, &mut profile, &["Smooth motion", "Sharper color"]) {
            self.hd = profile == 1;
            self.reset();
            return;
        }
        note(
            ui,
            if self.hd {
                match self.photo.as_ref().map(|t| t.size()[1]) {
                    Some(960) => "1280 × 960 color · 12 fps. Move slowly for sharper photos.",
                    Some(959) => "1280 × 959 color · 12 fps. Move slowly for sharper photos.",
                    _ => "HD color · about 12 fps. Move slowly for sharper photos.",
                }
            } else {
                "640 × 480 color · up to 30 fps. Use for handheld movement."
            },
        );

        rule(ui);
        ui.label(label("Capture settings"));
        if self.hd {
            detail_toggle(ui, &mut self.enhance_detail);
        }
        let changed = ui
            .collapsing("Depth range and framing", |ui| {
                let before = self.settings;
                let slider_width = (ui.available_width() - 90.).clamp(80., 200.);
                ui.spacing_mut().slider_width = slider_width;
                Grid::new("depth-range")
                    .num_columns(2)
                    .spacing(vec2(10., 8.))
                    .show(ui, |ui| {
                        ui.label("Near limit");
                        ui.add(
                            Slider::new(&mut self.settings.near, 400..=self.settings.far - 100)
                                .suffix(" mm"),
                        );
                        ui.end_row();
                        ui.label("Far limit");
                        ui.add(
                            Slider::new(&mut self.settings.far, self.settings.near + 100..=6000)
                                .suffix(" mm"),
                        );
                        ui.end_row();
                        if self.profile == 0 {
                            ui.label("Center crop");
                            ui.add(Slider::new(&mut self.settings.crop, 20..=100).suffix(" %"));
                            ui.end_row();
                        }
                    });
                note(
                    ui,
                    "Depth outside the near and far limits is excluded from the scan.",
                );
                self.settings != before
            })
            .body_returned
            .unwrap_or(false);
        let mesh_changed = ui
            .collapsing("Mesh and coverage", |ui| {
                let before = self.settings.voxel;
                ui.horizontal(|ui| {
                    ui.label("Voxel size");
                    ui.add(
                        Slider::new(&mut self.settings.voxel, 2.0..=20.0)
                            .step_by(1.)
                            .suffix(" mm"),
                    );
                });
                note(
                    ui,
                    "Smaller voxels capture finer mesh detail and use more memory.",
                );
                ui.checkbox(&mut self.show_gaps, "Show missing areas");
                if self.show_gaps {
                    self.gap_hint(ui);
                    if let Some(map) = &self.map {
                        map.draw(ui);
                    }
                }
                before != self.settings.voxel
            })
            .body_returned
            .unwrap_or(false);
        if changed || mesh_changed {
            self.command(Mode::Live);
        }
        stat(
            ui,
            "Depth in range",
            format!("{:.0}%", 100. * self.valid_fraction),
        );
        if self.valid_fraction < 0.1 && self.photo.is_some() {
            note(
                ui,
                "Little depth visible. Aim at a matte surface or back up slightly.",
            );
        }
    }
    fn tilt_command(&mut self, target: Option<i32>) {
        if self.motor.is_some()
            || !matches!(self.mode, Mode::Live | Mode::Review | Mode::Fuse)
            || self.timer.is_some()
        {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.motor = Some(rx);
        self.measured = None;
        self.motor_msg = match target {
            Some(d) => format!("Moving to {d}°…"),
            None => "Checking angle…".into(),
        };
        if let (Some(camera), Some(target)) = (&self.cam, target) {
            camera.tilt(target, tx);
            return;
        }
        std::thread::spawn(move || {
            let _ = tx.send(match target {
                None => crate::motor::read(),
                Some(d) => crate::motor::set(d),
            });
        });
    }
    fn motor_panel(&mut self, ui: &mut Ui) {
        if self.motor_msg.is_empty() && self.motor.is_none() {
            self.tilt_command(None);
        }
        ui.horizontal(|ui| {
            ui.label(label("Motor tilt"));
            if self.motor.is_some() {
                ui.spinner();
            }
            if self.motor_msg.len() < 38 {
                ui.label(RichText::new(&self.motor_msg).color(LILAC).size(13.));
            }
        });
        if self.motor_msg.len() >= 38 && self.motor_msg != self.error {
            note(ui, &self.motor_msg);
        }
        ui.add_enabled_ui(self.motor.is_none(), |ui| {
            let current = self.measured;
            ui.columns(3, |cols| {
                for (i, (name, change)) in [("Down 5°", -5), ("Level", 0), ("Up 5°", 5)]
                    .iter()
                    .enumerate()
                {
                    let target = if *change == 0 {
                        Some(0)
                    } else {
                        current.map(|v| (v + change).clamp(-25, 25))
                    };
                    let width = cols[i].available_width();
                    let enabled = target.is_some() && (*change == 0 || target != current);
                    if cols[i]
                        .add_enabled(enabled, Button::new(*name).min_size(vec2(width, 32.)))
                        .clicked()
                    {
                        self.tilt_command(target)
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().slider_width = (ui.available_width() - 189.).clamp(84., 151.);
                ui.add(Slider::new(&mut self.tilt, -25..=25).suffix("°"))
                    .on_hover_text("Choose a target, then press Move.");
                if ui.button("Move").clicked() {
                    self.tilt_command(Some(self.tilt));
                }
                if ui.button("Read").clicked() {
                    self.tilt_command(None);
                }
            });
        });
    }
    fn metrics(&self) -> String {
        let d = (self.bounds[1] - self.bounds[0]) * 1000.;
        let mut t=format!("Kinect v1 observed surface, {} vertices, {} triangles. Axis-aligned visible extents in millimeters X {:.1}, Y {:.1}, Z {:.1}. Missing surfaces, motion and sensor noise can affect dimensions.",self.model.vertices.len(),self.model.indices.len()/3,d.x,d.y,d.z);
        if self.points.len() == 2 {
            t += &format!(
                " Selected straight distance {:.1} mm.",
                self.points[0].distance(self.points[1]) * 1000.
            )
        }
        if let Some(c) = &self.section {
            t+=&format!(" Section at {:.1}% of trimmed vertical range, width {:.1} mm, depth {:.1} mm, perimeter {}.",self.fraction*100.,c.width_mm,c.depth_mm,c.perimeter_mm.map(|n|format!("{n:.1} mm")).unwrap_or_else(||"unavailable".into()));
        }
        t
    }
    fn saved_ply(&mut self, path: PathBuf) {
        if !self.pending_sections.is_empty() {
            self.scan_set = std::mem::take(&mut self.pending_sections);
            self.scan_index = self.scan_set.len();
            self.scan_set.push(path.clone());
            self.room_error = None;
        } else if let Some(slot) = self.scan_set.get_mut(self.scan_index) {
            *slot = path.clone();
        }
        self.path = Some(path);
    }

    fn open_set(&mut self, paths: Vec<PathBuf>, index: usize) {
        let Some(path) = paths.get(index) else { return };
        match export::load(path) {
            Ok(m) if !m.vertices.is_empty() => {
                self.source_views = self
                    .source_views
                    .as_ref()
                    .and_then(|b| crate::recording::Browser::new(b.folder()).ok());
                self.path = Some(path.clone());
                self.scan_set = paths;
                self.scan_index = index;
                self.originals.clear();
                self.review_photo = None;
                self.selected_photo = 0;
                self.notice.clear();
                let cross_section = self.show_section;
                self.review(m);
                self.show_section = cross_section;
                self.section = cross_section.then(|| self.horizontal_section()).flatten();
            }
            Ok(_) => self.notice = "Empty mesh".into(),
            Err(e) => self.notice = e.to_string(),
        }
    }

    fn gap_hint(&self, ui: &mut Ui) {
        note(
            ui,
            if self.material == 3 {
                "Choose Color or Clay to see boundaries."
            } else if self.settings.body {
                "Purple outlines gaps and the silhouette. Check the head, hands and feet. A front view cannot cover the back."
            } else {
                "Purple outlines holes and the outer rim. Move sideways to see behind edges."
            },
        );
    }

    fn inspect(&mut self, ui: &mut Ui) {
        if self.mode != Mode::Review {
            note(ui,"Capture a still, finish a multi-view scan or open a saved PLY to measure a fixed surface.");
            return;
        }
        if self.writing.is_none() {
            if let Some(folder) = self.finished_folder.take() {
                self.source_views = crate::recording::Browser::new(&folder).ok();
            }
        }
        if self.review_page == 2 {
            self.photo_controls(ui);
            if let Some(browser) = self.source_views.as_mut() {
                browser.panel(ui, self.photo_scale == 1., self.photos.section);
                if let Some(result) = browser.projected(ui) {
                    match result {
                        Ok(_) if self.photo_scale != 1. => {
                            self.notice =
                                "Reopen the original scale before projecting photos.".into()
                        }
                        Ok(photo) => {
                            self.photos.enabled = false;
                            self.material = 0;
                            self.notice = if photo.observation.color_uv.is_empty() {
                                "Showing aligned color. HD registration unavailable.".into()
                            } else {
                                "Projecting original HD color on depth-matched surfaces.".into()
                            };
                            self.recent = Some(photo);
                        }
                        Err(e) => self.notice = e,
                    }
                }
                if self.recovery.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Rebuilding from recorded views…");
                    });
                } else if self.recovered.is_empty() {
                    let room = ui.button("Recover room sections")
                        .on_hover_text("Rebuild room sections at 10 mm. Retry overlapping close views as separate 4 mm detail meshes.")
                        .clicked();
                    let body = ui.button("Recover person")
                        .on_hover_text("Recheck recorded handheld views for a centered person. Save a new mesh in Kinectic Sessions.")
                        .clicked();
                    if room || body {
                        let input = browser.folder().to_owned();
                        let (tx, rx) = mpsc::channel();
                        self.recovery = Some(rx);
                        std::thread::spawn(move || {
                            let root = crate::library::sessions();
                            let result = std::fs::create_dir_all(&root)
                                .map_err(|e| e.to_string())
                                .and_then(|_| {
                                    let stamp = std::time::SystemTime::now()
                                        .duration_since(std::time::UNIX_EPOCH)
                                        .unwrap_or_default()
                                        .as_millis();
                                    if body {
                                        let output = root.join(format!("Body replay-{stamp}.ply"));
                                        crate::replay::rebuild_body(
                                            &input,
                                            &output,
                                            crate::preset("body")?.voxel,
                                        )?;
                                        Ok(vec![output])
                                    } else {
                                        crate::replay::recover(
                                            &input,
                                            &root.join(format!("Room sections-{stamp}")),
                                            10.,
                                        )
                                    }
                                });
                            let _ = tx.send(result);
                        });
                    }
                } else {
                    if ui
                        .add_enabled(
                            self.path.is_some() && self.writing.is_none(),
                            Button::new("Compare recovered scans"),
                        )
                        .clicked()
                    {
                        let mut files = self.recovered.clone();
                        if let Some(path) = self.path.clone().filter(|p| !files.contains(p)) {
                            files.push(path);
                        }
                        self.open_set(files, 0);
                    }
                    if self.path.is_none() {
                        note(ui, "Save your current mesh as PLY before comparing scans.");
                    } else {
                        note(ui, "Measure within one mesh at a time.");
                    }
                }
            } else if ui.small_button("Browse recording folder…").clicked() {
                if let Some(folder) = rfd::FileDialog::new()
                    .set_directory(crate::library::sessions())
                    .pick_folder()
                {
                    match crate::recording::Browser::new(&folder) {
                        Ok(browser) => self.source_views = Some(browser),
                        Err(e) => self.notice = e,
                    }
                }
            }
        }
        if let Some(error) = &self.room_error {
            ui.colored_label(LILAC, error);
        }
        if self.room_index > 0 && self.scan_set.len() > 1 {
            note(ui,"Independent room sections. Each has its own origin. Save mesh exports the selected section.");
        }
        if self.scan_set.len() > 1 {
            let i = self.scan_index;
            let count = self.scan_set.len();
            ui.add_enabled_ui(self.path.is_some() && self.writing.is_none(), |ui| {
                ui.horizontal(|ui| {
                    if ui.add_enabled(i > 0, Button::new("Previous")).clicked() {
                        self.open_set(self.scan_set.clone(), i - 1);
                    }
                    ui.label(RichText::new(format!("{} of {count}", i + 1)).color(LILAC));
                    if ui.add_enabled(i + 1 < count, Button::new("Next")).clicked() {
                        self.open_set(self.scan_set.clone(), i + 1);
                    }
                });
            });
            if self.path.is_none() {
                note(ui, "Save the scaled mesh as PLY to resume comparison.");
            }
            rule(ui);
        }
        if self.review_page == 0 {
            self.photo_switch(ui);
            let dims = (self.bounds[1] - self.bounds[0]) * 1000.;
            self.view_selector(ui);
            self.level_control(ui);

            ui.checkbox(&mut self.clip, "Cut away above height");
            if self.clip {
                let mut mm = (self.clip_height - self.bounds[0].y) * 1000.;
                if ui
                    .add(Slider::new(&mut mm, 0.0..=dims.y.max(1.)).suffix(" mm"))
                    .changed()
                {
                    self.clip_height = self.bounds[0].y + mm * 0.001_f32;
                    self.points.clear();
                    self.focus_uv = None;
                }
                note(ui,"Measured from the lowest vertex. Affects picking and the 4K view. Saved meshes stay complete.");
            }
            ui.label(label("Model size / mm"));
            studio::dimension_readout(ui, dims);
            ui.checkbox(&mut self.inspect_gaps, "Show missing areas");
            if self.inspect_gaps {
                if self.gaps.is_none() && self.edge_job.is_none() {
                    let (tx, rx) = mpsc::channel();
                    self.edge_job = Some(rx);
                    let mesh = self.model.clone();
                    let ctx = ui.ctx().clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(Arc::new(render::open_edges(&mesh)));
                        ctx.request_repaint();
                    });
                }
                if let Some(job) = &self.edge_job {
                    match job.try_recv() {
                        Ok(edges) => {
                            self.gaps = Some(edges);
                            self.edge_job = None;
                        }
                        Err(mpsc::TryRecvError::Empty) => {
                            ui.spinner();
                        }
                        Err(mpsc::TryRecvError::Disconnected) => {
                            self.inspect_gaps = false;
                            self.edge_job = None;
                            self.notice = "Could not check mesh boundaries.".into();
                        }
                    }
                }
                if self.gaps.as_ref().is_some_and(|g| g.is_empty()) {
                    note(
                        ui,
                        "No open edges detected. Check that the subject is complete.",
                    );
                } else {
                    self.gap_hint(ui);
                }
            }
            ui.collapsing("Kinect controls", |ui| self.motor_panel(ui));
        } else if self.review_page == 1 {
            ui.horizontal(|ui| {
                ui.label(label("Distance"));
                if !self.points.is_empty() && ui.small_button("Clear").clicked() {
                    self.points.clear();
                    self.focus_uv = None;
                }
            });
            match self.points.len() {
                2 => {
                    let delta = self.display_rotation() * (self.points[1] - self.points[0]) * 1000.;
                    ui.label(
                        RichText::new(format!("{:.1} mm", delta.length()))
                            .size(23.)
                            .color(LILAC),
                    );
                    note(
                        ui,
                        &format!(
                            "ΔX {:.1}     ΔY {:.1}     ΔZ {:.1} mm",
                            delta.x, delta.y, delta.z
                        ),
                    );
                    ui.collapsing("Set scale from a known length", |ui| {
                    note(ui,"Use a known length between A and B. Check a second length before trusting the new scale.");
                    ui.horizontal(|ui| {
                        ui.label("Known length");
                        ui.add(
                            DragValue::new(&mut self.reference)
                                .range(1.0..=20000.0)
                                .suffix(" mm"),
                        );
                    });
                    let difference = delta.length() - self.reference;
                    stat(ui, "Measured − known", format!("{difference:+.1} mm  ({:+.2}%)", 100. * difference / self.reference));
                    ui.horizontal(|ui| {
                        let factor = self.reference / delta.length();
                        if ui
                            .add_enabled((0.5..=2.0).contains(&factor), Button::new("Apply scale"))
                            .clicked()
                        {
                            self.recent=None; self.photos=Default::default();
                            self.photo_scale *= factor;
                            for v in &mut Arc::make_mut(&mut self.model).vertices {
                                for x in &mut v.position {
                                    *x *= factor;
                                }
                            }
                            for p in &mut self.points {
                                *p *= factor;
                            }
                            self.generation += 1;
                            if let Some(&point)=self.points.last(){self.surface_hint=crate::material::inspect(&self.model,point);}
                            self.bounds=crate::upright::extents(&self.model,self.display_rotation());self.clip_height*=factor;
                            self.orbit.center *= factor;
                            self.orbit.scale /= factor;
                            if self.show_section {
                                self.section = self.horizontal_section()
                            }
                            self.path = None;
                            self.notice = format!(
                                "Scaled by {factor:.4}. Save a new PLY to keep this change."
                            );
                        }
                    });
                    note(ui,"A scale adjustment affects the whole mesh. Decimal places do not indicate accuracy.");
                });
                }
                1 => note(ui, "Click a second point on the surface."),
                _ => note(
                    ui,
                    "Click two points on the mesh to measure their straight-line distance.",
                ),
            }
            if let (Some([x, y]), Some(texture)) = (self.focus_uv, &self.review_photo) {
                let dims = texture.size_vec2();
                let span = vec2(160., 80.);
                let top_left = (vec2(x + 0.5, y + 0.5) - span / 2.)
                    .clamp(Vec2::ZERO, dims - span)
                    .round();
                let uv = Rect::from_min_size((top_left / dims).to_pos2(), span / dims);
                let display = span * (ui.available_width() / span.x);
                ui.horizontal(|ui| {
                    ui.label(label("HD detail"));
                    let frame = self.originals[self.selected_photo].frame;
                    note(ui, &format!("Frame {frame}"));
                    if ui.small_button("Full size").clicked() {
                        self.photo_zoom = 1;
                        self.color_window = true;
                    }
                });
                ui.add(Image::new((texture.id(), display)).uv(uv))
                    .on_hover_text(
                        "Original crop from the sharpest retained HD view at this point.",
                    );
                ui.checkbox(&mut self.compare_print, "Compare 2× print enhancement");
                if self.compare_print {
                    let enlarged = self.print_preview.get_or_insert_with(|| {
                        let photo = &self.originals[self.selected_photo];
                        let start = top_left.x as usize;
                        let crop: Vec<_> = photo
                            .pixels
                            .chunks_exact(dims.x as usize)
                            .skip(top_left.y as usize)
                            .take(span.y as usize)
                            .flat_map(|row| row[start..start + span.x as usize].iter().copied())
                            .collect();
                        let pixels =
                            crate::photos::upscale_print(&crop, span.x as usize, span.y as usize);
                        ui.ctx().load_texture(
                            "2x print estimate",
                            ColorImage::from_rgb(
                                [(span.x * 2.) as usize, (span.y * 2.) as usize],
                                bytemuck::cast_slice(&pixels),
                            ),
                            TextureOptions::LINEAR,
                        )
                    });
                    ui.image((enlarged.id(), display));
                    note(ui,"Learned estimate below the original. Check letters and digits against the photo above.");
                }
            } else if self
                .originals
                .iter()
                .any(|p| !p.observation.color_uv.is_empty())
            {
                note(
                    ui,
                    if self.points.is_empty() {
                        "Select print or a fine edge to find its sharpest HD view."
                    } else {
                        "No clear registered HD view here. Try a nearby edge."
                    },
                );
            }
            rule(ui);
            ui.collapsing("Material hints", |ui| {
                if self.points.is_empty() {
                    note(ui, "Select a point on the mesh to inspect its appearance.");
                } else {
                    note(ui, &self.surface_hint);
                }
            });
            let changed = ui
                .checkbox(&mut self.show_section, "Horizontal cross-section")
                .changed();
            if self.show_section {
                let mut percent = self.fraction * 100.;
                let slide = ui.add(
                    Slider::new(&mut percent, 1.0..=99.)
                        .suffix(" %")
                        .text("Height"),
                );
                self.fraction = percent / 100.;
                if slide.dragged() {
                    self.section = None;
                } else if changed || slide.drag_stopped() || slide.changed() {
                    self.section = self.horizontal_section()
                }
                if slide.dragged() {
                    note(ui, "Release to measure this section.");
                } else if let Some(c) = &self.section {
                    stat(ui, "Plane Y", format!("{:.0} mm", c.y * 1000.));
                    stat(ui, "Visible width", format!("{:.1} mm", c.width_mm));
                    stat(ui, "Visible depth", format!("{:.1} mm", c.depth_mm));
                    stat(
                        ui,
                        "Perimeter",
                        c.perimeter_mm
                            .map(|v| format!("~{v:.0} mm"))
                            .unwrap_or_else(|| "Unavailable".into()),
                    );
                } else {
                    note(ui, "No connected contour at this height.")
                }
            } else {
                self.section = None
            }
        } else if self.review_page == 2 {
            if let Some(p) = self.recent.clone() {
                if p.pixels.len() > 640 * 480 {
                    detail_toggle(ui, &mut self.enhance_detail);
                }
                ui.horizontal(|ui| {
                    ui.label(format!("Photo {} projected", p.frame));
                    if ui.small_button("Clear").clicked() {
                        self.recent = None;
                    }
                });
            }
            if !self.originals.is_empty() {
                ui.collapsing(
                format!("Original photos  ({})", self.originals.len()),
                |ui| {
                    let mut n = self.selected_photo + 1;
                    if self.originals.len() > 1
                        && ui
                            .add(Slider::new(&mut n, 1..=self.originals.len()).text("View"))
                            .changed()
                    {
                        self.focus_uv = None;
                        self.selected_photo = n - 1;
                        self.review_photo = None;
                    }
                    let sample = &self.originals[self.selected_photo];
                    if ui.add_enabled(self.photo_scale == 1., Button::new("Project on mesh")).clicked(){ self.photos.enabled=false; self.recent=Some(sample.clone());self.material=0;}
                    let size = crate::photos::size(&sample.pixels);
                    let texture = self.review_photo.get_or_insert_with(|| {
                        ui.ctx().load_texture(
                            "source",
                            ColorImage::from_rgb(size, bytemuck::cast_slice(&sample.pixels)),
                            TextureOptions::LINEAR,
                        )
                    });
                    let width = ui.available_width();
                    ui.image((texture.id(), vec2(width, width / texture.aspect_ratio())));
                    if action(ui, "Full size", false) {
                        self.photo_zoom = 1;
                        self.color_window = true;
                    }
                    note(
                        ui,
                        &format!(
                            "{} × {}   /   Frame {}. Includes the full background, 16-bit depth, aligned color and camera poses.",
                            size[0], size[1], sample.frame
                        ),
                    );
                    if self.writing.is_some() {
                        ui.spinner();
                    } else if action(ui, "Save photos + depth…", false) {
                        if let Some(root) = rfd::FileDialog::new().pick_folder() {
                            let dest = root.join(format!(
                                "Kinectic-photos-{}",
                                std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .unwrap_or_default()
                                    .as_secs()
                            ));
                            let (tx, rx) = mpsc::channel();
                            self.writing = Some(rx);
                            let photos = self.originals.clone();
                            std::thread::spawn(move || {
                                let r = crate::photos::save_all(&photos, &dest)
                                    .map(|_| format!("Photos and depth saved to {}", dest.display()));
                                let _ = tx.send(r);
                            });
                        }
                    }
                },
            );
                rule(ui);
            }
        } else {
            ui.label(label("Export"));
            segments(ui, &mut self.format, &["PLY", "OBJ", "STL"]);
            let ext = ["ply", "obj", "stl"][self.format];
            note(
                ui,
                [
                    "Color mesh in meters. Reopens in Kinectic.",
                    "Vertex RGB in meters.",
                    "Triangles in millimeters. Check for holes before printing.",
                ][self.format],
            );
            if self.writing.is_none() && action(ui, "Save mesh…", true) {
                self.save(ext)
            }
            ui.collapsing("Smooth a copy", |ui| {
                segments(ui, &mut self.smooth_profile, &["Object", "Person", "Room"]);
                note(ui, "Reduces surface ripples. Check dimensions against the original before fitting parts.");
                if self.writing.is_none() && action(ui, "Save smoothed PLY…", false) {
                    self.save_smoothed();
                }
            });
            if self.photos.ready() && self.writing.is_none() {
                if action(ui, "Save mesh with HD photos…", false) {
                    self.save_photo_project();
                }
                note(
                    ui,
                    "Includes original camera images with backgrounds. Save privately.",
                );
            }
            if self.writing.is_some() {
                ui.spinner();
            } else if action(ui, "2D slideshow…", false) {
                self.export_slides();
            }
            note(
                ui,
                if self.scan_set.len() > 1 {
                    "Includes every open mesh. Choose a parent folder for the slideshow."
                } else {
                    "Open index.html in a browser to play the saved views."
                },
            );
            #[cfg(windows)]
            if self.dlss_installed && self.png.is_none() && self.pending_png.is_none() {
                ui.checkbox(&mut self.dlss, "NVIDIA DLSS · 4K export");
                if self.dlss {
                    note(ui, "Combines eight shifted 1080p renders. Check small print in the original photo.");
                }
            }
            if self.png.is_some() || self.pending_png.is_some() {
                ui.spinner();
                note(
                    ui,
                    if self.dlss {
                        "Rendering 4K with NVIDIA DLSS…"
                    } else {
                        "Rendering 3840 × 2160…"
                    },
                );
            } else if action(ui, "Export 4K view…", false) {
                if let Some(mut path) = rfd::FileDialog::new()
                    .set_directory(scan_dir())
                    .set_file_name(if self.dlss {
                        "scan-dlss-4k.png"
                    } else {
                        "scan-4k.png"
                    })
                    .add_filter("PNG", &["png"])
                    .save_file()
                {
                    if path.extension().is_none() {
                        path.set_extension("png");
                    }
                    if !path
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("png"))
                        || path.exists()
                    {
                        self.notice = "Choose a new PNG filename.".into();
                    } else {
                        self.pending_png = Some(path);
                        ui.ctx().request_repaint();
                    }
                }
            }
            note(
                ui,
                "Renders this view at 3840 × 2160. Sensor detail stays unchanged.",
            );
            if action(ui, "Copy measurements", false) {
                ui.ctx().copy_text(self.metrics())
            }

            ui.collapsing("Kinect controls", |ui| self.motor_panel(ui));
        }
    }
    fn viewport(&mut self, ui: &mut Ui) {
        let review = self.mode == Mode::Review;
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        self.viewport = rect;
        let painter = ui.painter_at(rect);
        let center = rect.center();
        studio::canvas(&painter, rect);
        let inside = self.room_view == 1;
        if response.double_clicked() {
            if inside {
                self.inside = render::room::Interior::aligned(&self.model, self.display_rotation());
            } else {
                self.fit();
            }
        }
        if response.dragged() {
            ui.ctx().request_repaint();
        }
        if response.dragged_by(PointerButton::Primary) {
            let d = response.drag_delta();
            self.auto_angle = false;
            if inside {
                self.inside.yaw += d.x * 0.005;
                self.inside.pitch = (self.inside.pitch + d.y * 0.005).clamp(-1.5, 1.5);
            } else {
                self.room_view = 0;
                self.orbit.yaw += d.x * 0.008;
                self.orbit.pitch = (self.orbit.pitch + d.y * 0.008).clamp(-1.56, 1.56);
                if self.mode == Mode::Fuse && self.shown > 0 && self.follow {
                    self.orbit.follow(self.bounds, rect.aspect_ratio(), false);
                }
            }
        }
        if response.dragged_by(PointerButton::Secondary) {
            if inside {
                let d = response.drag_delta();
                self.inside.pan(d.x, d.y);
            } else {
                self.follow = false;
                self.orbit.pan += response.drag_delta();
            }
        }
        if response.hovered() {
            let dy = ui.input(|i| i.smooth_scroll_delta.y);
            if dy.abs() > 0.01 {
                if inside {
                    self.inside.fov = (self.inside.fov * (-dy * 0.0025).exp()).clamp(24., 110.);
                } else {
                    self.follow = false;
                    self.orbit.scale = (self.orbit.scale * (dy * 0.0025).exp()).clamp(0.05, 500.);
                }
            }
        }
        let rotation = self.display_rotation();
        let clip_up = rotation.conjugate() * Vec3::Y;
        let mat = (if inside {
            self.inside.transform(rect)
        } else {
            self.orbit.transform(rect)
        }) * glam::Mat4::from_quat(rotation);
        let patch = self.surface.as_ref().filter(|v| {
            self.mode == Mode::Fuse
                && self.show_live
                && !self.paused
                && ((v.photo.frame > self.shown && self.lost == 0)
                    || (v.photo.frame == 0 && self.lost >= 2 && self.model.vertices.is_empty()))
        });
        let detached = patch.is_some_and(|v| v.photo.frame == 0);
        let base = !self.model.vertices.is_empty() && !detached;
        if base {
            let clip_y = if self.clip {
                self.clip_height
            } else {
                f32::MAX
            };
            let scene = || render::Scene {
                sources: self.photos.active(),
                shaded: self.shaded.clone(),
                clip_up,
                clip_y,
                overlay: false,
                detail: self.enhance_detail,
                photo: if patch.is_some() {
                    None
                } else {
                    self.recent.clone()
                },
                gaps: if (review && self.inspect_gaps) || (!review && self.show_gaps) {
                    self.gaps.clone()
                } else {
                    None
                },
                model: self.model.clone(),
                id: self.generation,
                mode: self.material as i32,
                mat,
                range: [
                    self.settings.near as f32 * 0.001,
                    self.settings.far as f32 * 0.001,
                ],
                rect,
            };
            if let Some(path) = self.pending_png.take().filter(|_| review) {
                let (tx, rx) = mpsc::channel();
                self.png = Some((path, rx));
                scene().capture(&painter, self.renderer.clone(), tx, self.dlss);
            }
            scene().draw(&painter, self.renderer.clone());
            if review && !inside {
                studio::axes(&painter, rect, self.orbit.yaw, self.orbit.pitch);
            }
            if review && response.clicked() {
                if let Some(hit) = response
                    .interact_pointer_pos()
                    .and_then(|p| render::pick(&self.model, mat, rect, p, clip_y, clip_up))
                {
                    if self.points.len() == 2 {
                        self.points.clear()
                    }
                    self.surface_hint = crate::material::inspect(&self.model, hit);
                    self.points.push(hit);
                    self.review_page = 1;
                    self.focus_uv = None;
                    self.print_preview = None;
                    if let Some((photo, center)) = crate::photos::sharpest_projection(
                        &self.originals,
                        (hit / self.photo_scale).into(),
                    ) {
                        if let Some(index) =
                            self.originals.iter().position(|p| std::ptr::eq(p, photo))
                        {
                            self.selected_photo = index;
                            self.focus_uv = Some(center);
                            self.review_photo = Some(ui.ctx().load_texture(
                                "focused photo",
                                ColorImage::from_rgb(
                                    crate::photos::size(&photo.pixels),
                                    bytemuck::cast_slice(&photo.pixels),
                                ),
                                TextureOptions::LINEAR,
                            ));
                            if matches!(self.material, 0 | 5) && self.photo_scale == 1. {
                                self.photos.enabled = false;
                                self.recent = Some(photo.clone());
                            }
                        }
                    }
                }
            }
            let screen = |v| render::project(mat, rect, v).0;
            let visible = |v: Vec3| {
                v.dot(clip_up) <= clip_y
                    && (!inside || {
                        let q = mat * v.extend(1.);
                        q.w > 0. && q.z.abs() <= q.w
                    })
            };
            if let Some(c) = self
                .section
                .as_ref()
                .filter(|c| c.outline.iter().all(|&v| visible(Vec3::from(v))))
            {
                painter.add(Shape::line(
                    c.outline.iter().map(|&v| screen(Vec3::from(v))).collect(),
                    Stroke::new(2_f32, LILAC),
                ));
            }
            if self.points.len() == 2 && self.points.iter().copied().all(visible) {
                painter.line_segment(
                    [screen(self.points[0]), screen(self.points[1])],
                    Stroke::new(2_f32, LILAC),
                );
            }
            for (i, &v) in self.points.iter().enumerate() {
                if !visible(v) {
                    continue;
                }
                let p = screen(v);
                painter.circle_filled(p, 6., INK);
                painter.circle_stroke(p, 5., Stroke::new(2_f32, LILAC));
                painter.text(
                    p + vec2(8., -8.),
                    Align2::LEFT_BOTTOM,
                    ["A", "B"][i],
                    FontId::proportional(16.),
                    LILAC,
                );
            }
        }
        if let Some(surface) = patch {
            let mut photo = surface.photo.clone();
            let transform = if detached {
                Orbit::default().transform(rect)
            } else {
                mat * glam::Mat4::look_to_rh(
                    photo.position.into(),
                    photo.forward.into(),
                    photo.up.into(),
                )
                .inverse()
            };
            let axis = glam::Mat4::look_to_rh(Vec3::ZERO, photo.forward.into(), photo.up.into())
                .transform_vector3(clip_up);
            let local_clip = if self.clip && !detached {
                self.clip_height - clip_up.dot(photo.position.into())
            } else {
                f32::MAX
            };
            photo.position = [0.; 3];
            photo.forward = [0., 0., -1.];
            photo.up = [0., 1., 0.];
            render::Scene {
                sources: None,
                shaded: None,
                overlay: base,
                detail: self.enhance_detail,
                clip_y: local_clip,
                clip_up: axis,
                photo: Some(photo),
                gaps: None,
                model: surface.model.clone(),
                id: self.surface_id,
                mode: self.material as i32,
                mat: transform,
                range: [
                    self.settings.near as f32 * 0.001,
                    self.settings.far as f32 * 0.001,
                ],
                rect,
            }
            .draw(&painter, self.surface_renderer.clone());
        } else if !base {
            painter.text(
                center,
                Align2::CENTER_CENTER,
                if !self.error.is_empty() {
                    "Camera unavailable"
                } else if self.photo.is_none() {
                    "Connecting to Kinect…"
                } else {
                    "No surface in range"
                },
                title(21.),
                MUTED,
            );
        }
        if !review && self.mode != Mode::Fuse && !self.model.vertices.is_empty() {
            for offset in [vec2(9., 0.), vec2(0., 9.)] {
                painter.line_segment([center - offset, center + offset], Stroke::new(3_f32, INK));
                painter.line_segment(
                    [center - offset, center + offset],
                    Stroke::new(1.3_f32, LILAC),
                );
            }
        }
        if let Some((when, _)) = self.timer {
            painter.circle_filled(center, 50., INK);
            painter.text(
                center,
                Align2::CENTER_CENTER,
                format!(
                    "{}",
                    when.saturating_duration_since(Instant::now()).as_secs() + 1
                ),
                title(68.),
                LILAC,
            );
        }
        if !review {
            if let Some(photo) = &self.photo {
                let w = if self.camera_large {
                    (rect.width() - 36.)
                        .min((rect.height() - 68.) * photo.aspect_ratio())
                        .max(1.)
                } else {
                    (rect.width() * 0.30).clamp(158., 390.)
                };
                let size = vec2(w, w / photo.aspect_ratio());
                let frame = if self.camera_large {
                    Rect::from_center_size(center, size)
                } else {
                    Rect::from_min_size(rect.right_top() + vec2(-w - 17., 37.), size)
                };
                let border = if self.mode == Mode::Fuse && !self.tracking.is_empty() {
                    PALE
                } else {
                    VIOLET
                };
                painter.rect_filled(frame.expand(2.), 0, border);
                texture(&painter, frame, photo);
                if self.profile == 1
                    && (self.mode == Mode::Live
                        || (self.mode == Mode::Fuse && self.lost == 0 && self.recent.is_some()))
                {
                    self.level.camera_guide(
                        &painter,
                        frame,
                        if self.mode == Mode::Fuse {
                            self.recent.as_ref()
                        } else {
                            None
                        },
                    );
                }
                let full =
                    Rect::from_min_size(frame.right_bottom() - vec2(93., 32.), vec2(87., 26.));
                painter.rect_filled(full, 4., Color32::from_black_alpha(210));
                painter.text(
                    full.center(),
                    Align2::CENTER_CENTER,
                    "Full size",
                    FontId::proportional(13.),
                    PALE,
                );
                let caption = Rect::from_min_size(frame.min - vec2(2., 23.), vec2(w + 4., 23.));
                painter.rect_filled(caption, 0, ROYAL);
                painter.text(
                    caption.left_center() + vec2(8., 0.),
                    Align2::LEFT_CENTER,
                    if self.camera_waiting() || !self.error.is_empty() {
                        "Last camera frame"
                    } else if self.camera_large {
                        "Camera    /    Reduce"
                    } else {
                        "Camera    /    Enlarge"
                    },
                    FontId::proportional(12.),
                    PALE,
                );
                let q = frame.center();
                for a in [vec2(8., 0.), vec2(0., 8.)] {
                    painter.line_segment([q - a, q + a], Stroke::new(3_f32, INK));
                    painter.line_segment([q - a, q + a], Stroke::new(1_f32, PALE));
                }
                if ui
                    .interact(
                        frame.union(caption),
                        ui.id().with("camera-zoom"),
                        Sense::click(),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .clicked()
                {
                    if ui.input(|i| i.pointer.interact_pos().is_some_and(|p| full.contains(p))) {
                        self.photo_zoom = 1;
                        self.color_window = true;
                    } else {
                        self.camera_large = !self.camera_large;
                    }
                }
            }
            if self.mode == Mode::Fuse {
                let recovering = self
                    .cam
                    .as_ref()
                    .is_some_and(|c| c.recovering.lock().unwrap().is_some());
                let text = if !self.error.is_empty() {
                    "Offline · Mesh held"
                } else if recovering {
                    "Camera recovering"
                } else if self.paused {
                    "Paused"
                } else if detached {
                    "Live depth only · Return to last view"
                } else if !self.tracking.is_empty() {
                    if self.valid_fraction < 0.01 {
                        "Waiting for depth"
                    } else {
                        "Return to the last view"
                    }
                } else if self.shown == 0 {
                    "Starting mesh"
                } else {
                    "Live mesh"
                };
                let r = Rect::from_min_size(
                    rect.min + vec2(15., 14.),
                    vec2(text.len() as f32 * 8. + 20., 30.),
                );
                painter.rect_filled(
                    r,
                    0,
                    if self.tracking.is_empty() {
                        ROYAL
                    } else {
                        PALE
                    },
                );
                painter.text(
                    r.center(),
                    Align2::CENTER_CENTER,
                    text,
                    FontId::proportional(13.),
                    if self.tracking.is_empty() { PALE } else { INK },
                );
            }
        }
        if rect.width() > 760. && rect.height() > 580. && self.error.is_empty() {
            let hint = if inside {
                "Drag to look around · Scroll to zoom"
            } else if review {
                "Drag to orbit  ·  Scroll to zoom  ·  Right-drag to pan"
            } else if self.mode == Mode::Fuse {
                "Space to finish · Click camera to enlarge"
            } else if self.settings.body && self.person_mode == 1 {
                "Solo · Start from the side panel"
            } else if self.settings.body {
                "Space to start body scan · Center torso"
            } else {
                "Space to capture  ·  Click camera to enlarge"
            };
            let tag = Rect::from_min_size(rect.right_bottom() - vec2(361., 57.), vec2(326., 30.));
            painter.rect_filled(tag, 3., Color32::from_black_alpha(60));
            painter.text(
                tag.center(),
                Align2::CENTER_CENTER,
                hint,
                FontId::proportional(12.),
                MUTED,
            );
        }
        if inside {
            return;
        }
        let ppm = if detached {
            Orbit::default().scale
        } else {
            self.orbit.scale
        } * rect.height()
            * 0.5;
        let mm = [
            1., 2., 5., 10., 20., 50., 100., 200., 500., 1000., 2000., 5000.,
        ]
        .into_iter()
        .find(|n| n * ppm / 1000. >= 58.)
        .unwrap_or(5000.);
        let a = rect.left_bottom() + vec2(37., -37.);
        let b = a + vec2(mm * ppm / 1000., 0.);
        painter.rect_filled(
            Rect::from_min_max(a - vec2(10., 29.), b + vec2(10., 10.)),
            5.,
            Color32::from_black_alpha(60),
        );
        painter.line_segment([a, b], Stroke::new(1_f32, PALE));
        for q in [a, b] {
            painter.line_segment(
                [q - vec2(0., 4.), q + vec2(0., 4.)],
                Stroke::new(1_f32, PALE),
            );
        }
        painter.text(
            a - vec2(0., 7.),
            Align2::LEFT_BOTTOM,
            format!("{mm} mm"),
            FontId::proportional(12.),
            PALE,
        );
    }
    fn fit(&mut self) {
        self.room_view = 0;
        self.clip = false;
        self.inside = Default::default();
        self.follow = true;
        if self.mode == Mode::Live && self.settings.body && !self.model.indices.is_empty() {
            self.orbit
                .fit(render::bounds(&self.model), self.viewport.aspect_ratio());
        } else if self.mode == Mode::Review || (self.mode == Mode::Fuse && self.shown > 0) {
            self.orbit
                .fit_scan(self.bounds, self.viewport.aspect_ratio());
            self.auto_angle = true;
        } else {
            self.orbit = Orbit::default();
            if self.profile == 0 || self.profile == 3 {
                self.orbit.scale = 1.75;
            }
        }
    }
}
pub fn scan_dir() -> PathBuf {
    let root = std::env::var_os("KINECTIC_SCANS")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(
                std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                    .unwrap_or_default(),
            )
            .join("Kinectic Scans")
        });
    let _ = std::fs::create_dir_all(&root);
    root
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        if self.solo.is_some() || self.solo_fit.is_some() {
            self.solo_progress(ctx);
            return;
        }
        if let Some(task) = self.sensor_task.as_ref() {
            use std::sync::atomic::Ordering;
            let progress = &task.progress;
            if ctx.input(|i| i.viewport().close_requested()) {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                progress.stop.store(true, Ordering::Relaxed);
            }
            if !task.thread.is_finished() {
                let building = progress.building.load(Ordering::Acquire);
                let mb = progress.bytes.load(Ordering::Relaxed) as f32 / 1e6;
                let stop = progress.stop.load(Ordering::Relaxed);
                CentralPanel::default().frame(Frame::new().fill(PANEL)).show(ctx,|ui|{
                    ui.add_space((ui.available_height()*0.34).max(12.));
                    ui.vertical_centered(|ui|{
                        ui.set_max_width(410.);
                        ui.label(label("Room   /   Sensor originals").color(LILAC));
                        ui.add_space(10.);
                        ui.label(RichText::new(if building{"Building the room"}else if stop{"Finishing capture"}else if mb<1.{"Starting camera"}else{"Recording sensor data"}).font(title(25.)));
                        ui.add_space(12.);
                        if building{
                            ui.spinner();
                            note(ui,"Matching exposures and aligning depth frames. The camera is off.");
                        }else{
                            meter(ui,(mb/(task.seconds as f32*27.5)).clamp(0.,1.));
                            note(ui,"Pan slowly and keep nearby surfaces in view.");
                        }
                        ui.add_space(12.);
                        ui.label(format!("{mb:.0} MB saved   ·   {} s target",task.seconds));
                        if !building&&!stop{
                            ui.add_space(14.);
                            if ui.button("Stop and build").clicked(){progress.stop.store(true,Ordering::Relaxed);}
                        }
                    });
                });
                ctx.request_repaint_after(Duration::from_millis(100));
                return;
            }
            let task = self.sensor_task.take().unwrap();
            match task
                .thread
                .join()
                .unwrap_or_else(|_| Err("Sensor task interrupted.".into()))
            {
                Ok(paths) => {
                    let folder = paths[0]
                        .parent()
                        .and_then(|p| p.parent())
                        .map(|p| p.display().to_string())
                        .unwrap_or_default();
                    self.open_set(paths, 0);
                    if self.mode == Mode::Review {
                        self.notice = format!("Sensor originals and room saved in {folder}.");
                    } else {
                        self.error =
                            "Room saved but preview unavailable. Reconnect to resume.".into();
                    }
                }
                Err(e) => {
                    self.error = e;
                    self.shaded = None;
                    self.model = Arc::default();
                    self.photo = None;
                    self.generation += 1;
                }
            }
        }
        if let Some(task) = self.tilt_scan.as_ref() {
            if ctx.input(|i| i.viewport().close_requested()) {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                task.cancel
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
            if !task.worker.is_finished() {
                ctx.request_repaint_after(Duration::from_millis(80));
                CentralPanel::default()
                    .frame(Frame::new().fill(PANEL))
                    .show(ctx, |ui| {
                        ui.add_space((ui.available_height() * 0.4).max(10.));
                        ui.vertical_centered(|ui| {
                            ui.heading("Three-angle scan");
                            ui.add_space(14.);
                            ui.spinner();
                            ui.label(
                                RichText::new(task.status.lock().unwrap().clone())
                                    .color(LILAC)
                                    .size(18.),
                            );
                            ui.add_space(14.);
                            if task.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                                note(ui, "Stopping after the current step…");
                            } else if ui.button("Stop and return").clicked() {
                                task.cancel
                                    .store(true, std::sync::atomic::Ordering::Relaxed);
                            }
                        });
                    });
                return;
            }
            let task = self.tilt_scan.take().unwrap();
            match task
                .worker
                .join()
                .unwrap_or_else(|_| Err("Scan interrupted. Check motor angle.".into()))
            {
                Ok(paths) => {
                    self.open_set(paths, 0);
                    if self.mode == Mode::Review {
                        self.notice =
                            "Three views saved in Kinectic Sessions. Use Next to compare.".into()
                    } else {
                        self.error = "Could not open the saved views. Reconnect to resume.".into();
                    }
                }
                Err(e) => {
                    self.reset();
                    self.notice = e;
                }
            }
        }
        let old_shown = self.shown;
        self.poll(ctx);
        if let Some((start, draws, meshes)) = &mut self.playback {
            *draws += 1;
            *meshes += usize::from(old_shown != self.shown);
            let elapsed = start.elapsed().as_secs_f32();
            if (elapsed >= 10. || !self.error.is_empty()) && !self.closing {
                self.closing = true;
                println!("Room sections started: {}", self.room_index + 1);
                println!("Playback {:.1} seconds at 12 RGB-D pairs/s, {:.1} viewport updates/s, {} live surfaces, {} mesh updates, {} fused, {} rejected on {}. {}",elapsed,*draws as f32/elapsed,self.surface_id,meshes,self.good,self.rejected,self.gpu,self.error);
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            CentralPanel::default().show(ctx, |ui| {
                ui.label("Recorded room benchmark   /   12 RGB-D pairs per second");
                self.viewport(ui);
            });
            ctx.request_repaint();
            return;
        }
        if let Some((start, frames)) = &mut self.benchmark {
            let t = start.elapsed().as_secs_f32();
            self.orbit.yaw = 0.38 * (t * 1.35).sin();
            if t > 1. {
                *frames += 1;
            }
            if t >= 7. {
                println!(
                    "Viewport {:.1} frames/s over {:.2} s with {} triangles on {}",
                    *frames as f32 / (t - 1.),
                    t - 1.,
                    self.model.indices.len() / 3,
                    self.gpu
                );
                self.benchmark = None;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            ctx.request_repaint();
        }
        if !self.confirm && !self.library.visible && !ctx.wants_keyboard_input() {
            if self.mode == Mode::Review
                && self.writing.is_none()
                && ctx.input_mut(|i| {
                    i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::S))
                })
            {
                self.save("ply");
            }
            if ctx.input(|i| i.key_pressed(Key::F)) {
                self.fit();
            }
            if ctx.input(|i| i.key_pressed(Key::Space))
                && self.mode != Mode::Review
                && self.timer.is_none()
                && self.writing.is_none()
                && self.motor.is_none()
            {
                if self.mode == Mode::Fuse {
                    self.command(Mode::Finish)
                } else if self.mode == Mode::Live
                    && !self.camera_waiting()
                    && (!self.settings.body || self.person_mode != 1)
                    && self.error.is_empty()
                    && !self.model.indices.is_empty()
                    && (!self.settings.detail || self.tracking.is_empty())
                {
                    let (primary, still) = capture_actions(self.profile);
                    self.start(if self.settings.body && self.person_mode == 2 {
                        still.1
                    } else {
                        primary.1
                    });
                }
            }
        }
        if ctx.input(|i| i.viewport().close_requested())
            && (self.png.is_some()
                || self.pending_png.is_some()
                || self.recovery.is_some()
                || self.writing.is_some()
                || self.mode == Mode::Finish)
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.notice = "Please wait until processing finishes before closing.".into();
        } else if ctx.input(|i| i.viewport().close_requested())
            && ((self.mode == Mode::Review && self.path.is_none()) || self.mode == Mode::Fuse)
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.closing = true;
            self.confirm = true;
        }
        let review = self.mode == Mode::Review;
        TopBottomPanel::top("header")
            .exact_height(62.)
            .frame(
                Frame::new()
                    .fill(PANEL)
                    .inner_margin(Margin::symmetric(19, 10)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let (brand, _) = ui.allocate_exact_size(vec2(176., 42.), Sense::hover());
                    let tile = Rect::from_min_size(brand.min, Vec2::splat(42.));
                    ui.painter().rect_filled(tile, 9, ROYAL);
                    ui.scope_builder(
                        UiBuilder::new().max_rect(tile.shrink2(vec2(3., 8.))),
                        |ui| {
                            sensor(ui);
                        },
                    );
                    ui.painter().text(
                        brand.left_center() + vec2(55., -1.),
                        Align2::LEFT_CENTER,
                        "Kinectic",
                        title(25.),
                        PALE,
                    );
                    let taper =
                        Rect::from_min_size(brand.left_center() + vec2(56., 16.), vec2(92., 2.));
                    ui.painter().image(
                        self.pattern.header.id(),
                        taper,
                        Rect::from_min_max(pos2(0.59, 0.), pos2(1., 1.)),
                        Color32::WHITE,
                    );
                    ui.add_space((brand.right() - ui.cursor().left()).max(0.));
                    ui.separator();
                    ui.add_space(5.);
                    let (status, tint) = if !self.error.is_empty() {
                        ("OFFLINE", LILAC)
                    } else if self.camera_waiting() {
                        ("RECONNECTING", LILAC)
                    } else {
                        match self.mode {
                            Mode::Live if self.photo.is_none() => ("CONNECTING", MUTED),
                            Mode::Live => ("LIVE", LILAC),
                            Mode::Burst | Mode::Fuse => ("CAPTURING", LILAC),
                            Mode::Finish => ("MESHING", LILAC),
                            Mode::Review => ("REVIEW", LILAC),
                        }
                    };
                    let (r, _) = ui.allocate_exact_size(vec2(9., 10.), Sense::hover());
                    ui.painter().rect_filled(
                        Rect::from_center_size(r.center(), Vec2::splat(7.)),
                        4,
                        tint,
                    );
                    ui.label(label(status).color(tint));
                    if !review {
                        ui.label(RichText::new("Kinect 360").font(title(14.)));
                        if self.rates.view > 0. {
                            note(
                                ui,
                                &format!(
                                    "View {:.0} fps   ·   Color {:.1} fps",
                                    self.rates.view, self.rates.sensor
                                ),
                            )
                        }
                    } else if let Some(p) = &self.path {
                        ui.add_sized(
                            [(ui.available_width() - 424.).clamp(64., 290.), 26.],
                            Label::new(
                                RichText::new(p.file_name().unwrap().to_string_lossy()).size(15.),
                            )
                            .truncate(),
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add_enabled(
                                matches!(self.mode, Mode::Live | Mode::Review)
                                    && self.timer.is_none()
                                    && self.recovery.is_none()
                                    && self.writing.is_none()
                                    && (!review || self.path.is_some()),
                                Button::new("Library"),
                            )
                            .clicked()
                        {
                            self.library.refresh();
                        }
                        if review && self.writing.is_some() {
                            ui.spinner();
                            ui.label("Saving…");
                        }
                        if review
                            && self.writing.is_none()
                            && self.recovery.is_none()
                            && ui.add(Button::new("+ New scan")).clicked()
                        {
                            self.closing = false;
                            if self.path.is_some() {
                                self.reset()
                            } else {
                                self.confirm = true;
                            }
                        }
                        if review && self.writing.is_none() {
                            let name = if self.path.is_some() {
                                "Save as…"
                            } else {
                                "Save scan…"
                            };
                            if ui
                                .add(Button::new(name).fill(ROYAL))
                                .on_hover_text(
                                    "Save a colored PLY. To include camera photos, use Export.",
                                )
                                .clicked()
                            {
                                self.save("ply");
                            }
                        }
                        if ui
                            .add_enabled(
                                matches!(self.mode, Mode::Live | Mode::Review)
                                    && self.recovery.is_none()
                                    && self.writing.is_none()
                                    && (!review || self.path.is_some()),
                                Button::new("Open PLY…"),
                            )
                            .clicked()
                        {
                            if let Some(paths) = rfd::FileDialog::new()
                                .set_directory(
                                    self.path
                                        .as_deref()
                                        .and_then(|p| p.parent())
                                        .map(PathBuf::from)
                                        .unwrap_or_else(scan_dir),
                                )
                                .add_filter("Kinectic mesh", &["ply"])
                                .pick_files()
                            {
                                self.source_views = None;
                                self.photos = Default::default();
                                self.recovered.clear();
                                self.finished_folder = None;
                                self.open_set(paths, 0)
                            }
                        }
                    });
                });
            });
        TopBottomPanel::bottom("footer")
            .frame(
                Frame::new()
                    .fill(PANEL)
                    .inner_margin(Margin::symmetric(18, 8)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    note(
                        ui,
                        &format!(
                            "{} vertices      {} triangles",
                            self.model.vertices.len(),
                            self.model.indices.len() / 3
                        ),
                    );
                    if let Some(d) = self.center.filter(|_| !review) {
                        ui.separator();
                        note(ui, &format!("Center   {d} mm"))
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add(
                            Label::new(RichText::new(&self.gpu).size(12.).color(MUTED)).truncate(),
                        );
                    });
                });
            });
        SidePanel::right("controls")
            .exact_width(368.)
            .resizable(false)
            .frame(Frame::new().fill(PANEL).inner_margin(Margin::symmetric(
                21,
                if ctx.screen_rect().height() < 760. {
                    14
                } else {
                    20
                },
            )))
            .show(ctx, |ui| {
                if ctx.screen_rect().height() < 760. {
                    ui.spacing_mut().item_spacing.y = 6.;
                    ui.spacing_mut().button_padding.y = 5.;
                }
                ui.label(
                    RichText::new(match self.mode {
                        Mode::Review => "Inspect scan",
                        Mode::Live => "Scan setup",
                        Mode::Fuse => "Live capture",
                        _ => "Capture",
                    })
                    .font(title(23.))
                    .color(PALE),
                );
                ui.add_space(4.);
                let page = if review {
                    segments(
                        ui,
                        &mut self.review_page,
                        &["View", "Measure", "Photos", "Export"],
                    );
                    self.review_page
                } else if self.mode == Mode::Fuse {
                    segments(
                        ui,
                        &mut self.capture_page,
                        &["Guide", "Preview", "Motor", "Stats"],
                    );
                    10 + self.capture_page
                } else {
                    20 + self.setup_page
                };
                rule(ui);
                ScrollArea::vertical()
                    .id_salt(("scan settings", page))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if !self.notice.is_empty() {
                            ui.label(RichText::new(&self.notice).color(LILAC));
                            if ui.small_button("Dismiss").clicked() {
                                self.notice.clear();
                            }
                        }
                        if review {
                            self.inspect(ui);
                        } else {
                            self.capture(ui);
                        }
                    });
            });
        CentralPanel::default()
            .frame(Frame::new().fill(Color32::from_rgb(18, 17, 22)))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                Frame::new()
                    .inner_margin(Margin::symmetric(14, 9))
                    .show(ui, |ui| {
                        if studio::toolbar(ui, &mut self.material) {
                            self.fit();
                        }
                    });
                ui.separator();

                self.viewport(ui);
            });
        if self.color_window {
            let texture = if review {
                self.review_photo.as_ref()
            } else {
                self.photo.as_ref()
            };
            if let Some(photo) = texture {
                let [w, h] = photo.size();
                Window::new(format!("Original color   {w} × {h}"))
                    .id(Id::new("full-color"))
                    .open(&mut self.color_window)
                    .default_size(vec2(940., 700.))
                    .resizable(true)
                    .show(ctx, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            for factor in [1, 2, 4] {
                                ui.selectable_value(
                                    &mut self.photo_zoom,
                                    factor,
                                    format!("{factor}×"),
                                );
                            }
                            note(ui, "Display zoom only. Drag to pan.");
                        });
                        let scale = f32::from(self.photo_zoom) / ui.ctx().pixels_per_point();
                        ScrollArea::both().show(ui, |ui| {
                            ui.image((photo.id(), vec2(w as f32, h as f32) * scale));
                        });
                    });
            } else {
                self.color_window = false;
            }
        }
        if let Some((path, model)) = self.library.show(ctx) {
            self.scan_set.clear();
            self.source_views = None;
            self.photos = Default::default();
            self.recovered.clear();
            self.finished_folder = None;
            self.path = Some(path);
            self.originals.clear();
            self.review_photo = None;
            self.notice.clear();
            self.review(model);
        }
        if self.confirm {
            Window::new("Discard unsaved scan?")
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    if self.mode == Mode::Review && ui.button("Save PLY…").clicked() {
                        self.closing = false;
                        self.confirm = false;
                        self.save("ply");
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Keep scan").clicked() {
                            self.closing = false;
                            self.confirm = false;
                        }
                        if ui
                            .button(if self.closing {
                                "Discard and exit"
                            } else {
                                "Discard and start over"
                            })
                            .clicked()
                        {
                            if self.closing {
                                self.closing = false;
                                self.confirm = false;
                                self.finish_recording();
                                if self.writing.is_some() {
                                    self.close_after_recording = true;
                                    self.notice =
                                        "Finishing the RGB-D archive before closing…".into();
                                } else {
                                    self.mode = Mode::Live;
                                    ctx.send_viewport_cmd(ViewportCommand::Close);
                                }
                            } else {
                                self.reset();
                            }
                        }
                    });
                });
        }
    }
    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        if let Some(gl) = gl {
            unsafe {
                self.renderer.lock().unwrap().destroy(gl);
                self.surface_renderer.lock().unwrap().destroy(gl);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operator_scans_start_immediately_even_with_the_still_timer_checked() {
        for profile in 0..=3 {
            let (start, still) = capture_actions(profile);
            assert!(start.1 == Mode::Fuse && still.1 == Mode::Burst);
            assert_eq!(timer_seconds(profile == 2, true, start.1), None);
            assert_eq!(
                timer_seconds(profile == 2, true, still.1),
                Some(if profile == 2 { 15 } else { 5 })
            );
            assert_eq!(timer_seconds(profile == 2, false, still.1), None);
        }
    }
}
