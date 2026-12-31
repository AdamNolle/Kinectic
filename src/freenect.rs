//! Kinect v1 sensor pipeline with native USB and optional OpenKinect backends.

#[path = "native/mod.rs"]
mod native;
pub(crate) use native::{firmware_info, raw};

use crate::Frame;
use libloading::Library;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_long, c_void, CStr};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const WIDTH: usize = 640;
const HEIGHT: usize = 480;
const PIXELS: usize = WIDTH * HEIGHT;
const MAX_MM: usize = 10_000;
const REG_X_SCALE: i64 = 256;
const DEVICE_CAMERA: c_int = 2;
const RESOLUTION_MEDIUM: c_int = 1;
const RESOLUTION_HIGH: c_int = 2;
const VIDEO_RGB: c_int = 0;
const VIDEO_BAYER: c_int = 1;
const DEPTH_PACKED: c_int = 2;
const PACKED_BYTES: usize = PIXELS * 11 / 8;
const LOG_WARNING: c_int = 2;
const USB_INTERRUPTED: c_int = -10;
const USB_NO_DEVICE: c_int = -4;
const CAMERA_ABSENT: &str =
    "No Kinect v1 camera detected. Check the powered USB adapter and camera driver.";

pub(crate) fn usb_absent(message: &str) -> bool {
    message.contains(CAMERA_ABSENT)
        || message.contains("camera disconnected from USB")
        || message.contains("LIBUSB_ERROR_NO_DEVICE")
}
pub(crate) const FRAME_TIMEOUT: Duration = Duration::from_secs(5);
const MIN_DEPTH_SAMPLES: usize = 64;
const PAIR_TOLERANCE: Duration = Duration::from_millis(45);

#[cfg(target_os = "windows")]
const LIBRARIES: &[&str] = &["freenect.dll", "libfreenect.dll"];
#[cfg(target_os = "macos")]
const LIBRARIES: &[&str] = &[
    "libfreenect.0.dylib",
    "libfreenect.dylib",
    "/opt/homebrew/opt/libfreenect/lib/libfreenect.dylib",
    "/usr/local/opt/libfreenect/lib/libfreenect.dylib",
    "/opt/local/lib/libfreenect.dylib",
];
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
const LIBRARIES: &[&str] = &["libfreenect.so.0", "libfreenect.so"];

// Definitions from libfreenect.h and libfreenect_registration.h. The mode
// format is an anonymous C union of 32-bit values.
#[repr(C)]
#[derive(Clone, Copy)]
struct Mode {
    reserved: u32,
    resolution: c_int,
    format: c_int,
    bytes: i32,
    width: i16,
    height: i16,
    data_bits_per_pixel: i8,
    padding_bits_per_pixel: i8,
    framerate: i8,
    is_valid: i8,
}

#[repr(C)]
struct ZeroPlane {
    emitter_distance: f32,
    camera_distance: f32,
    reference_distance: f32,
    reference_pixel_size: f32,
}

#[repr(C)]
struct Registration {
    reg_info: [i32; 29],
    start_lines: u16,
    end_lines: u16,
    cropping_lines: u16,
    zero_plane: ZeroPlane,
    const_shift: f64,
    raw_to_mm: *mut u16,
    depth_to_rgb: *mut i32,
    table: *mut [i32; 2],
}

#[repr(C)]
struct TimeVal {
    seconds: c_long,
    #[cfg(target_os = "macos")]
    microseconds: c_int,
    #[cfg(not(target_os = "macos"))]
    microseconds: c_long,
}

type Context = *mut c_void;
type Device = *mut c_void;
type FrameCallback = unsafe extern "C" fn(Device, *mut c_void, u32);
type ChunkCallback = unsafe extern "C" fn(*mut c_void, *mut c_void, c_int, c_int, *mut c_void);
type LogCallback = unsafe extern "C" fn(Context, c_int, *const c_char);

macro_rules! api {
    ($($name:ident: $signature:ty),+ $(,)?) => {
        struct Api {
            $($name: $signature,)+
            _library: Library,
        }

        impl Api {
            unsafe fn load(path: &Path) -> Result<Self, String> {
                let library = unsafe { Library::new(path) }
                    .map_err(|error| error.to_string())?;
                Ok(Self {
                    $($name: *unsafe {
                        library.get::<$signature>(
                            concat!(stringify!($name), "\0").as_bytes()
                        )
                    }.map_err(|error| format!("{}: {error}", stringify!($name)))?,)+
                    _library: library,
                })
            }
        }
    };
}

api! {
    freenect_init: unsafe extern "C" fn(*mut Context, *mut c_void) -> c_int,
    freenect_shutdown: unsafe extern "C" fn(Context) -> c_int,
    freenect_select_subdevices: unsafe extern "C" fn(Context, c_int),
    freenect_num_devices: unsafe extern "C" fn(Context) -> c_int,
    freenect_open_device: unsafe extern "C" fn(Context, *mut Device, c_int) -> c_int,
    freenect_close_device: unsafe extern "C" fn(Device) -> c_int,
    freenect_set_log_callback: unsafe extern "C" fn(Context, Option<LogCallback>),
    freenect_set_log_level: unsafe extern "C" fn(Context, c_int),
    freenect_find_depth_mode: unsafe extern "C" fn(c_int, c_int) -> Mode,
    freenect_find_video_mode: unsafe extern "C" fn(c_int, c_int) -> Mode,
    freenect_set_depth_mode: unsafe extern "C" fn(Device, Mode) -> c_int,
    freenect_set_video_mode: unsafe extern "C" fn(Device, Mode) -> c_int,
    freenect_set_depth_callback: unsafe extern "C" fn(Device, Option<FrameCallback>),
    freenect_set_video_callback: unsafe extern "C" fn(Device, Option<FrameCallback>),
    freenect_set_video_chunk_callback: unsafe extern "C" fn(Device, Option<ChunkCallback>),
    freenect_start_depth: unsafe extern "C" fn(Device) -> c_int,
    freenect_start_video: unsafe extern "C" fn(Device) -> c_int,
    freenect_stop_depth: unsafe extern "C" fn(Device) -> c_int,
    freenect_stop_video: unsafe extern "C" fn(Device) -> c_int,
    freenect_process_events_timeout: unsafe extern "C" fn(Context, *mut TimeVal) -> c_int,
    freenect_copy_registration: unsafe extern "C" fn(Device) -> Registration,
    freenect_destroy_registration: unsafe extern "C" fn(*mut Registration) -> c_int,
}

impl Api {
    fn discover() -> Result<Self, String> {
        if let Some(path) = std::env::var_os("KINECT_FREENECT_LIB") {
            let path = Path::new(&path);
            return unsafe { Self::load(path) }.map_err(|error| {
                format!("Could not load libfreenect at {}: {error}", path.display())
            });
        }

        let mut errors = Vec::new();
        for path in LIBRARIES {
            #[cfg(windows)]
            let file = std::env::current_exe()
                .map_err(|e| e.to_string())?
                .with_file_name(path);
            #[cfg(windows)]
            let file = file.as_path();
            #[cfg(not(windows))]
            let file = Path::new(path);
            match unsafe { Self::load(file) } {
                Ok(api) => return Ok(api),
                Err(error) => errors.push(format!("{path}: {error}")),
            }
        }
        Err(format!(
            "Could not load libfreenect. Install OpenKinect libfreenect or set \
             KINECT_FREENECT_LIB to its shared library path. {}",
            errors.join(" | ")
        ))
    }
}

struct Session<'a> {
    api: &'a Api,
    context: Context,
    device: Device,
    depth_started: bool,
    video_started: bool,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        unsafe {
            if !self.device.is_null() {
                (self.api.freenect_set_depth_callback)(self.device, None);
                (self.api.freenect_set_video_callback)(self.device, None);
                (self.api.freenect_set_video_chunk_callback)(self.device, None);
                if self.video_started {
                    (self.api.freenect_stop_video)(self.device);
                }
                if self.depth_started {
                    (self.api.freenect_stop_depth)(self.device);
                }
                (self.api.freenect_close_device)(self.device);
            }
            (self.api.freenect_shutdown)(self.context);
        }
    }
}

struct Calibration<'a> {
    api: &'a Api,
    registration: Registration,
}

impl Drop for Calibration<'_> {
    fn drop(&mut self) {
        unsafe { (self.api.freenect_destroy_registration)(&mut self.registration) };
    }
}

impl Calibration<'_> {
    fn focal_length(&self) -> Result<f32, String> {
        let plane = &self.registration.zero_plane;
        // The reference pixel size is for the 1280-wide IR sensor. A
        // medium-resolution IR pixel spans two sensor pixels on each axis.
        let focal = plane.reference_distance / (2.0 * plane.reference_pixel_size);
        if focal.is_finite() && focal > 0.0 {
            Ok(focal)
        } else {
            Err("The Kinect returned invalid factory depth calibration.".to_string())
        }
    }

    fn register_color(
        &self,
        depth: &mut [u16],
        rgb: &[[u8; 3]],
        mapping: &mut [usize],
        nearest: &mut [u16],
        hd: bool,
    ) -> Vec<[u8; 3]> {
        // These table lengths are fixed by libfreenect's 640x480 registration ABI.
        let table = unsafe { std::slice::from_raw_parts(self.registration.table, PIXELS) };
        let shifts = unsafe { std::slice::from_raw_parts(self.registration.depth_to_rgb, MAX_MM) };
        let y_offset = i64::from(self.registration.start_lines) * HEIGHT as i64;
        nearest.fill(u16::MAX);

        for ((distance, coordinate), target) in depth.iter_mut().zip(table).zip(mapping.iter_mut())
        {
            *target = PIXELS;
            let mm = usize::from(*distance);
            if mm == 0 || mm >= MAX_MM {
                *distance = 0;
                continue;
            }

            let x_fixed = i64::from(coordinate[0]) + i64::from(shifts[mm]);
            let y = i64::from(coordinate[1]) - y_offset;
            if !(0..WIDTH as i64 * REG_X_SCALE).contains(&x_fixed)
                || !(0..HEIGHT as i64).contains(&y)
            {
                continue;
            }
            let x = (x_fixed / REG_X_SCALE) as usize;
            let index = y as usize * WIDTH + x;
            *target = index;
            nearest[index] = nearest[index].min(*distance);
        }

        depth
            .iter()
            .zip(mapping.iter())
            .map(|(&distance, &index)| {
                if index < PIXELS && nearest[index] == distance {
                    if hd {
                        let x = index % WIDTH;
                        let y = index / WIDTH;
                        crate::hires::sample_registered(rgb, x, y)
                    } else {
                        rgb[index]
                    }
                } else {
                    [0; 3]
                }
            })
            .collect()
    }
}

struct Timed<T> {
    time: Instant,
    pixels: Vec<T>,
}

struct HdPair<T> {
    depth: Vec<u8>,
    color: Timed<T>,
}

#[derive(Default)]
struct DemosaicSlots {
    // One replacement slot in each direction. The decoder never holds the
    // mutex while processing a frame or tries to send to a full channel.
    pending: Option<HdPair<u8>>,
    ready: Option<HdPair<[u8; 3]>>,
    stopping: bool,
}

struct DemosaicWorker {
    shared: Arc<(Mutex<DemosaicSlots>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl DemosaicWorker {
    fn start(decode: impl Fn(&[u8]) -> Vec<[u8; 3]> + Send + 'static) -> Result<Self, String> {
        let shared = Arc::new((Mutex::new(DemosaicSlots::default()), Condvar::new()));
        let worker = shared.clone();
        let thread = thread::Builder::new()
            .name("kinect-demosaic".into())
            .spawn(move || {
                let (lock, changed) = &*worker;
                loop {
                    let pair = {
                        let slots = lock.lock().unwrap();
                        let mut slots = changed
                            .wait_while(slots, |slots| !slots.stopping && slots.pending.is_none())
                            .unwrap();
                        if slots.stopping {
                            return;
                        }
                        slots.pending.take().unwrap()
                    };
                    let pixels = decode(&pair.color.pixels);
                    let mut slots = lock.lock().unwrap();
                    if slots.stopping {
                        return;
                    }
                    slots.ready = Some(HdPair {
                        depth: pair.depth,
                        color: Timed {
                            time: pair.color.time,
                            pixels,
                        },
                    });
                }
            })
            .map_err(|error| format!("Could not start Kinect color processing: {error}"))?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    fn submit(&self, pair: HdPair<u8>) {
        let (lock, changed) = &*self.shared;
        lock.lock().unwrap().pending = Some(pair);
        changed.notify_one();
    }

    fn take_ready(&self) -> Result<Option<HdPair<[u8; 3]>>, String> {
        if self.thread.as_ref().is_some_and(JoinHandle::is_finished) {
            return Err("Kinect high-resolution color processing stopped unexpectedly.".into());
        }
        self.shared
            .0
            .lock()
            .map(|mut slots| slots.ready.take())
            .map_err(|_| "Kinect high-resolution color processing stopped unexpectedly.".into())
    }
}

impl Drop for DemosaicWorker {
    fn drop(&mut self) {
        let (lock, changed) = &*self.shared;
        {
            let mut slots = lock.lock().unwrap_or_else(|error| error.into_inner());
            slots.stopping = true;
            slots.pending = None;
        }
        changed.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

enum DepthPair {
    Ready(Vec<u8>),
    Waiting,
    StaleColor,
}

fn pair_depth(depth: &mut VecDeque<Timed<u8>>, color_time: Instant) -> DepthPair {
    // At high resolution several depth frames can arrive for one photo.
    // Use the nearest available observation, keeping later frames queued.
    let skew = |t: Instant| t.max(color_time).duration_since(t.min(color_time));
    loop {
        while depth.len() > 1 && skew(depth[1].time) < skew(depth[0].time) {
            depth.pop_front();
        }
        let Some(depth_time) = depth.front().map(|frame| frame.time) else {
            return DepthPair::Waiting;
        };
        if depth_time > color_time + PAIR_TOLERANCE {
            return DepthPair::StaleColor;
        }
        let frame = depth.pop_front().unwrap();
        if color_time <= depth_time + PAIR_TOLERANCE {
            return DepthPair::Ready(frame.pixels);
        }
    }
}

#[derive(Default)]
struct Capture {
    depth: VecDeque<Timed<u8>>,
    rgb: VecDeque<Timed<[u8; 3]>>,
    rgb_pixels: usize,
    video_frames: usize,
    depth_frames: usize,
    hd_packets: crate::hires::Packets,
    hd_ready: Option<Timed<u8>>,
}

fn push_frame<T: Copy>(queue: &mut VecDeque<Timed<T>>, data: *mut c_void, count: usize) {
    if queue.len() == 3 {
        queue.pop_front();
    }
    let pixels = unsafe { std::slice::from_raw_parts(data.cast::<T>(), count) };
    queue.push_back(Timed {
        time: Instant::now(),
        pixels: pixels.to_vec(),
    });
}

impl Capture {
    fn take_pair(&mut self) -> Option<(Vec<u8>, Vec<[u8; 3]>)> {
        loop {
            match pair_depth(&mut self.depth, self.rgb.front()?.time) {
                DepthPair::Ready(depth) => return Some((depth, self.rgb.pop_front()?.pixels)),
                DepthPair::Waiting => return None,
                DepthPair::StaleColor => {
                    self.rgb.pop_front();
                }
            }
        }
    }

    fn take_hd_pair(&mut self) -> Option<HdPair<u8>> {
        // Match at capture time so decode latency cannot evict the best depth.
        match pair_depth(&mut self.depth, self.hd_ready.as_ref()?.time) {
            DepthPair::Ready(depth) => Some(HdPair {
                depth,
                color: self.hd_ready.take()?,
            }),
            DepthPair::Waiting => None,
            DepthPair::StaleColor => {
                self.hd_ready = None;
                None
            }
        }
    }
}

thread_local! {
    static CAPTURE: Cell<*mut Capture> = const { Cell::new(ptr::null_mut()) };
    static LAST_LOG: RefCell<Option<String>> = const { RefCell::new(None) };
}

unsafe extern "C" fn on_depth(_: Device, data: *mut c_void, _: u32) {
    CAPTURE.with(|active| {
        let capture = active.get();
        if !capture.is_null() && !data.is_null() {
            unsafe {
                (*capture).depth_frames += 1;
                push_frame(&mut (*capture).depth, data, PACKED_BYTES);
            }
        }
    });
}

unsafe extern "C" fn on_video(_: Device, data: *mut c_void, _: u32) {
    CAPTURE.with(|active| {
        let capture = active.get();
        if !capture.is_null() && !data.is_null() {
            unsafe {
                (*capture).video_frames += 1;
                push_frame(&mut (*capture).rgb, data, (*capture).rgb_pixels);
            }
        }
    });
}

unsafe extern "C" fn on_hd_chunk(
    _: *mut c_void,
    data: *mut c_void,
    number: c_int,
    len: c_int,
    _: *mut c_void,
) {
    CAPTURE.with(|active| {
        let capture = active.get();
        if capture.is_null() || data.is_null() || number < 0 || len <= 0 {
            return;
        }
        let capture = unsafe { &mut *capture };
        let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len as usize) };
        if let Some(pixels) = capture.hd_packets.push(number as usize, bytes) {
            capture.video_frames += 1;
            capture.hd_ready = Some(Timed {
                time: Instant::now(),
                pixels,
            });
        }
    });
}

unsafe extern "C" fn on_log(_: Context, _: c_int, message: *const c_char) {
    if !message.is_null() {
        let message = unsafe { CStr::from_ptr(message) }.to_string_lossy();
        LAST_LOG.with(|log| *log.borrow_mut() = Some(message.trim().to_owned()));
    }
}

fn check(status: c_int, action: &str) -> Result<(), String> {
    if status >= 0 {
        return Ok(());
    }
    let detail = LAST_LOG.with(|log| log.borrow_mut().take());
    if status == USB_NO_DEVICE
        || detail.as_deref().is_some_and(|log| {
            log.contains("USB camera marked dead") || log.contains("USB device disappeared")
        })
    {
        return Err("The Kinect camera disconnected from USB.".into());
    }
    let detail = detail.map_or_else(String::new, |log| format!(" {log}"));
    Err(format!(
        "libfreenect could not {action} (error {status}).{detail}"
    ))
}

pub fn stream_photos(
    stop: &AtomicBool,
    emit: impl FnMut(Frame, Vec<[u8; 3]>),
) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if crate::bridge::enabled() {
        return crate::bridge::stream(stop, false, emit);
    }
    stream_mode(stop, emit, false, false, |_| {}, |_| {})
}

/// Capture 640×480 depth with registered color and a native high-resolution photo.
/// The photo has the dimensions in `crate::hires`.
pub fn stream_hd(stop: &AtomicBool, emit: impl FnMut(Frame, Vec<[u8; 3]>)) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if crate::bridge::enabled() {
        return crate::bridge::stream(stop, true, emit);
    }
    stream_mode(stop, emit, true, false, |_| {}, |_| {})
}

/// The live pipeline can also use depth observations without a corresponding RGB exposure.
pub fn stream_interactive(
    stop: &AtomicBool,
    hd: bool,
    emit: impl FnMut(Frame, Vec<[u8; 3]>),
) -> Result<(), String> {
    #[cfg(windows)]
    {
        crate::bridge::stream_interactive(stop, hd, emit)
    }
    #[cfg(not(windows))]
    {
        #[cfg(target_os = "linux")]
        if crate::bridge::enabled() {
            return crate::bridge::stream_interactive(stop, hd, emit);
        }
        stream_mode(stop, emit, hd, hd, |_| {}, |_| {})
    }
}

pub(crate) enum UsbPhase {
    Reading,
    Processing,
}

#[cfg(windows)]
pub(crate) fn stream_bridge(
    stop: &AtomicBool,
    hd: bool,
    emit: impl FnMut(Frame, Vec<[u8; 3]>),
    observe: impl FnMut(UsbPhase),
    report_error: impl FnMut(&str),
) -> Result<(), String> {
    stream_mode(stop, emit, hd, hd, observe, report_error)
}

fn stream_mode(
    stop: &AtomicBool,
    mut emit: impl FnMut(Frame, Vec<[u8; 3]>),
    hd: bool,
    extra_depth: bool,
    mut observe: impl FnMut(UsbPhase),
    mut report_error: impl FnMut(&str),
) -> Result<(), String> {
    if stop.load(Ordering::Relaxed) {
        return Ok(());
    }
    let backend = std::env::var("KINECTIC_DRIVER").unwrap_or_else(|_| {
        if std::env::var_os("KINECT_FREENECT_LIB").is_some() {
            "openkinect".into()
        } else {
            "auto".into()
        }
    });
    if !matches!(backend.as_str(), "auto" | "native" | "openkinect") {
        return Err("KINECTIC_DRIVER must be auto, native or openkinect.".into());
    }
    let mut startup_error = None;
    if backend != "openkinect" {
        let received = Cell::new(false);
        let mut reported = false;
        let result = native::stream(
            stop,
            hd,
            extra_depth,
            &mut |frame, pixels| {
                received.set(true);
                emit(frame, pixels);
            },
            &mut observe,
            &mut |error| {
                if backend != "auto" || received.get() || usb_absent(error) {
                    report_error(error);
                    reported = true;
                }
            },
        );
        match result {
            Ok(()) => return Ok(()),
            Err(error) if usb_absent(&error) => {
                if !reported {
                    report_error(&error);
                }
                return Err(error);
            }
            Err(error) if backend == "auto" && !received.get() && !stop.load(Ordering::Relaxed) => {
                eprintln!("Native camera could not start. Trying OpenKinect. {error}");
                startup_error = Some(error);
            }
            Err(e) => {
                if !reported {
                    report_error(&e);
                }
                return Err(e);
            }
        }
    }
    let api = Api::discover()
        .map_err(|e| match &startup_error {
            Some(err) => format!("Native camera: {err} OpenKinect: {e}"),
            None => e,
        })
        .inspect_err(|error| report_error(error))?;
    LAST_LOG.with(|log| *log.borrow_mut() = None);

    let mut context = ptr::null_mut();
    unsafe {
        check(
            (api.freenect_init)(&mut context, ptr::null_mut()),
            "initialize USB",
        )
    }
    .inspect_err(|error| report_error(error))?;
    let mut session = Session {
        api: &api,
        context,
        device: ptr::null_mut(),
        depth_started: false,
        video_started: false,
    };

    let result =
        stream_session(&mut session, stop, emit, hd, &mut observe).map_err(
            |e| match startup_error {
                Some(err) => format!("Native camera: {err} OpenKinect: {e}"),
                None => e,
            },
        );
    if let Err(error) = &result {
        // Native USB transfer cancellation can block after a failure.
        report_error(error);
    }
    result
}

fn stream_session(
    session: &mut Session<'_>,
    stop: &AtomicBool,
    mut emit: impl FnMut(Frame, Vec<[u8; 3]>),
    hd: bool,
    observe: &mut impl FnMut(UsbPhase),
) -> Result<(), String> {
    let demosaic = hd
        .then(|| DemosaicWorker::start(crate::hires::demosaic))
        .transpose()?;
    let api = session.api;
    let context = session.context;
    let (rgb_width, rgb_height, rgb_resolution) = if hd {
        (crate::hires::WIDTH, crate::hires::HEIGHT, RESOLUTION_HIGH)
    } else {
        (WIDTH, HEIGHT, RESOLUTION_MEDIUM)
    };
    let (calibration, focal) = unsafe {
        (api.freenect_set_log_level)(context, LOG_WARNING);
        (api.freenect_set_log_callback)(context, Some(on_log));
        (api.freenect_select_subdevices)(context, DEVICE_CAMERA);
        let count = (api.freenect_num_devices)(context);
        check(count, "enumerate devices")?;
        if count == 0 {
            return Err(CAMERA_ABSENT.to_owned());
        }

        check(
            (api.freenect_open_device)(context, &mut session.device, 0),
            "open the first Kinect camera",
        )
        .map_err(|error| format!("{error} Check USB permissions and close other apps using it."))?;
        let device = session.device;
        let depth_mode = (api.freenect_find_depth_mode)(RESOLUTION_MEDIUM, DEPTH_PACKED);
        let rgb_mode = (api.freenect_find_video_mode)(
            rgb_resolution,
            if hd { VIDEO_BAYER } else { VIDEO_RGB },
        );
        let (advertised_height, rgb_bytes) = if hd {
            (1024, rgb_width * 1024)
        } else {
            (rgb_height, rgb_width * rgb_height * 3)
        };
        for (mode, bytes, width, height) in [
            (depth_mode, PACKED_BYTES, WIDTH, HEIGHT),
            (rgb_mode, rgb_bytes, rgb_width, advertised_height),
        ] {
            if mode.is_valid == 0
                || mode.width != width as i16
                || mode.height != height as i16
                || mode.bytes != bytes as i32
            {
                return Err(format!(
                    "libfreenect does not expose the requested {width}×{height} mode."
                ));
            }
        }
        check(
            (api.freenect_set_depth_mode)(device, depth_mode),
            "configure packed 11-bit depth",
        )?;
        check(
            (api.freenect_set_video_mode)(device, rgb_mode),
            "configure RGB video",
        )?;
        let calibration = Calibration {
            api,
            registration: (api.freenect_copy_registration)(device),
        };
        if calibration.registration.raw_to_mm.is_null()
            || calibration.registration.table.is_null()
            || calibration.registration.depth_to_rgb.is_null()
        {
            return Err(
                "libfreenect did not provide factory color registration tables.".to_string(),
            );
        }
        let focal = calibration.focal_length()?;
        (api.freenect_set_depth_callback)(device, Some(on_depth));
        check((api.freenect_start_depth)(device), "start the depth stream")?;
        session.depth_started = true;
        if hd {
            (api.freenect_set_video_chunk_callback)(device, Some(on_hd_chunk));
        } else {
            (api.freenect_set_video_callback)(device, Some(on_video));
        }
        check((api.freenect_start_video)(device), "start the RGB stream")?;
        session.video_started = true;
        (calibration, focal)
    };

    let mut capture = Capture {
        rgb_pixels: rgb_width * rgb_height,
        ..Capture::default()
    };
    let mut mapping = vec![PIXELS; PIXELS];
    let mut nearest = vec![u16::MAX; PIXELS];
    let mut health = StreamHealth::new(Instant::now());
    while !stop.load(Ordering::Relaxed) {
        observe(UsbPhase::Reading);
        let mut timeout = TimeVal {
            seconds: 0,
            microseconds: 50_000,
        };
        // libusb invokes callbacks on the thread pumping this private context.
        // The state is only exposed while that call is active.
        let status = CAPTURE.with(|active| {
            active.set(&mut capture);
            let status = unsafe { (api.freenect_process_events_timeout)(context, &mut timeout) };
            active.set(ptr::null_mut());
            status
        });
        observe(UsbPhase::Processing);
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if status != USB_INTERRUPTED {
            check(status, "read USB camera frames")?;
        }
        let mut native_pair = None;
        if let Some(demosaic) = &demosaic {
            if let Some(pair) = capture.take_hd_pair() {
                demosaic.submit(pair);
            }
            native_pair = demosaic
                .take_ready()?
                .map(|pair| (pair.depth, pair.color.pixels));
        }
        while let Some((packed, raw_rgb)) = native_pair.take().or_else(|| capture.take_pair()) {
            let lut =
                unsafe { std::slice::from_raw_parts(calibration.registration.raw_to_mm, 2048) };
            let mut depth = unpack(&packed, lut);
            let usable = has_metric_depth(&depth);
            health.observe_pair(Instant::now(), usable);
            if !usable {
                continue;
            }
            let rgb =
                calibration.register_color(&mut depth, &raw_rgb, &mut mapping, &mut nearest, hd);
            // Store factory registration coordinates so the GPU can sample the
            // original Bayer-derived image between neighboring depth samples.
            let color_uv = if hd {
                mapping
                    .iter()
                    .zip(&depth)
                    .map(|(&i, &z)| {
                        if i >= PIXELS || nearest[i] != z {
                            return [0; 2];
                        }
                        let u = ((i % WIDTH) * 2 + 1) * 65535 / crate::hires::WIDTH;
                        let v = ((i / WIDTH) * 2 + 1) * 65535 / crate::hires::HEIGHT;
                        [u as u16, v as u16]
                    })
                    .collect()
            } else {
                Vec::new()
            };
            emit(
                Frame {
                    color_uv,
                    width: WIDTH,
                    height: HEIGHT,
                    depth,
                    rgb,
                    fx: focal,
                    fy: focal,
                    cx: WIDTH as f32 / 2.0,
                    cy: HEIGHT as f32 / 2.0,
                },
                raw_rgb,
            );
            health.observe_pair(Instant::now(), true);
        }
        if let Some(error) = health.failure(Instant::now(), &capture) {
            return Err(error);
        }
    }
    Ok(())
}

fn has_metric_depth(depth: &[u16]) -> bool {
    depth
        .iter()
        .copied()
        .filter(|&mm| mm > 0 && usize::from(mm) < MAX_MM)
        .nth(MIN_DEPTH_SAMPLES - 1)
        .is_some()
}

#[test]
fn frame_health_distinguishes_unusable_depth_and_missing_pairs() {
    let invalid = vec![MAX_MM as u16; MIN_DEPTH_SAMPLES];
    assert!(!has_metric_depth(&invalid));
    assert!(!has_metric_depth(&[1500; MIN_DEPTH_SAMPLES - 1]));
    assert!(has_metric_depth(&[1500; MIN_DEPTH_SAMPLES]));
    let start = Instant::now();
    let later = start + FRAME_TIMEOUT;
    let capture = Capture::default();
    let mut health = StreamHealth::new(start);
    assert!(health
        .failure(later, &capture)
        .unwrap()
        .contains("stream stalled"));
    health.observe_pair(later, false);
    assert!(health
        .failure(later, &capture)
        .unwrap()
        .contains("without enough usable depth"));
    health.observe_pair(later, true);
    assert!(health.failure(later, &capture).is_none());
}

struct StreamHealth {
    last_pair: Instant,
    last_usable: Instant,
    invalid_pairs: usize,
}

impl StreamHealth {
    fn new(now: Instant) -> Self {
        Self {
            last_pair: now,
            last_usable: now,
            invalid_pairs: 0,
        }
    }

    fn observe_pair(&mut self, now: Instant, usable: bool) {
        self.last_pair = now;
        if usable {
            self.last_usable = now;
            self.invalid_pairs = 0;
        } else {
            self.invalid_pairs += 1;
        }
    }

    fn failure(&self, now: Instant, capture: &Capture) -> Option<String> {
        if now.duration_since(self.last_pair) >= FRAME_TIMEOUT {
            let detail = match (capture.depth_frames, capture.video_frames) {
                (0, 0) => "Neither stream delivered frames.",
                (0, _) => "No depth frames arrived.",
                (_, 0) => {
                    "No complete color frames arrived. If using Sharper color, try Smooth motion."
                }
                _ => "Depth and color stopped arriving as usable pairs.",
            };
            return Some(format!("Kinect frame stream stalled. {detail} Received {} depth and {} complete color frames. Close other camera apps and check the powered USB adapter.", capture.depth_frames, capture.video_frames));
        }
        if self.invalid_pairs > 0 && now.duration_since(self.last_usable) >= FRAME_TIMEOUT {
            return Some(format!("Kinect delivered {} paired frames without enough usable depth. Point it at a solid surface within range and check for bright sunlight, reflective surfaces, or an obstructed depth sensor.", self.invalid_pairs));
        }
        None
    }
}

// Eight consecutive 11-bit disparities occupy eleven bytes, most significant bit first.
// Resolve them against the sensor's factory table while unpacking.
fn unpack(bytes: &[u8], lut: &[u16]) -> Vec<u16> {
    let mut output = Vec::with_capacity(bytes.len() / 11 * 8);
    for src in bytes.as_chunks::<11>().0 {
        let b = |i: usize| u16::from(src[i]);
        let d = [
            b(0) << 3 | b(1) >> 5,
            b(1) << 6 | b(2) >> 2,
            b(2) << 9 | b(3) << 1 | b(4) >> 7,
            b(4) << 4 | b(5) >> 4,
            b(5) << 7 | b(6) >> 1,
            b(6) << 10 | b(7) << 2 | b(8) >> 6,
            b(8) << 5 | b(9) >> 3,
            b(9) << 8 | b(10),
        ];
        output.extend(d.map(|x| lut[(x & 2047) as usize]));
    }
    output
}
#[test]
fn packed_disparity_roundtrip() {
    let lut: Vec<_> = (0..2048u16).map(|x| 2047 - x).collect();
    let mut bytes = Vec::new();
    for i in 0..256u128 {
        let mut word = 0u128;
        for j in 0..8 {
            word = word << 11 | (i * 8 + j);
        }
        bytes.extend_from_slice(&word.to_be_bytes()[5..]);
    }
    assert_eq!(unpack(&bytes, &lut), lut);
}

#[test]
fn pairs_closest_depth_and_rejects_stale_observations() {
    let mut c = Capture::default();
    let t = Instant::now();
    for i in [0, 33, 66] {
        c.depth.push_back(Timed {
            time: t + Duration::from_millis(i),
            pixels: vec![i as u8],
        });
    }
    c.rgb.push_back(Timed {
        time: t + Duration::from_millis(34),
        pixels: vec![[5; 3]],
    });
    assert_eq!(c.take_pair().unwrap().0, [33]);
    assert_eq!(c.depth.len(), 1);
    c.rgb.push_back(Timed {
        time: t + Duration::from_millis(150),
        pixels: vec![[7; 3]],
    });
    assert!(c.take_pair().is_none());
    assert!(c.depth.is_empty());
}

#[test]
fn hd_pair_preserves_arrival_time_before_background_processing() {
    let mut capture = Capture::default();
    let now = Instant::now();
    capture.hd_ready = Some(Timed {
        time: now + Duration::from_millis(34),
        pixels: vec![5],
    });
    assert!(capture.take_hd_pair().is_none());
    for time in [0, 33, 66] {
        capture.depth.push_back(Timed {
            time: now + Duration::from_millis(time),
            pixels: vec![time as u8],
        });
    }
    let pair = capture.take_hd_pair().unwrap();
    assert_eq!(pair.depth, [33]);
    assert_eq!(pair.color.time, now + Duration::from_millis(34));
    assert_eq!(pair.color.pixels, [5]);
    assert_eq!(capture.depth.len(), 1);
}

#[test]
fn demosaic_worker_keeps_latest_pending_and_ready_pairs() {
    use std::sync::mpsc;

    let (started_tx, started_rx) = mpsc::channel();
    let (advance_tx, advance_rx) = mpsc::channel();
    let timeout = Duration::from_secs(2);
    let worker = DemosaicWorker::start(move |raw| {
        started_tx.send(raw[0]).unwrap();
        advance_rx.recv_timeout(timeout).unwrap();
        vec![[raw[0]; 3]]
    })
    .unwrap();
    let now = Instant::now();
    let submit = |value| {
        worker.submit(HdPair {
            depth: vec![value + 4],
            color: Timed {
                time: now + Duration::from_millis(u64::from(value)),
                pixels: vec![value],
            },
        });
    };
    submit(1);
    assert_eq!(started_rx.recv_timeout(timeout).unwrap(), 1);
    submit(2);
    submit(3);
    advance_tx.send(()).unwrap();
    assert_eq!(started_rx.recv_timeout(timeout).unwrap(), 3);
    submit(4);
    advance_tx.send(()).unwrap();
    assert_eq!(started_rx.recv_timeout(timeout).unwrap(), 4);
    let output = worker.take_ready().unwrap().unwrap();
    assert_eq!(output.depth, [7]);
    assert_eq!(output.color.time, now + Duration::from_millis(3));
    assert_eq!(output.color.pixels, [[3; 3]]);
    assert!(worker.take_ready().unwrap().is_none());
    advance_tx.send(()).unwrap();
}

#[test]
fn demosaic_worker_reports_failed_decode() {
    let worker = DemosaicWorker::start(|_| panic!("synthetic decode failure")).unwrap();
    worker.submit(HdPair {
        depth: Vec::new(),
        color: Timed {
            time: Instant::now(),
            pixels: Vec::new(),
        },
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    while worker.take_ready().is_ok() {
        assert!(Instant::now() < deadline, "worker failure was not reported");
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn demosaic_worker_shutdown_discards_pending_pair() {
    use std::sync::mpsc;

    let (started_tx, started_rx) = mpsc::channel();
    let (advance_tx, advance_rx) = mpsc::channel();
    let timeout = Duration::from_secs(2);
    let worker = DemosaicWorker::start(move |raw| {
        started_tx.send(raw[0]).unwrap();
        advance_rx.recv_timeout(timeout).unwrap();
        vec![[raw[0]; 3]]
    })
    .unwrap();
    let pair = |value| HdPair {
        depth: Vec::new(),
        color: Timed {
            time: Instant::now(),
            pixels: vec![value],
        },
    };
    worker.submit(pair(1));
    assert_eq!(started_rx.recv_timeout(timeout).unwrap(), 1);
    worker.submit(pair(2));
    let shared = worker.shared.clone();
    let teardown = thread::spawn(move || drop(worker));
    let deadline = Instant::now() + timeout;
    while !shared.0.lock().unwrap().stopping {
        assert!(Instant::now() < deadline, "worker shutdown did not start");
        thread::sleep(Duration::from_millis(1));
    }
    advance_tx.send(()).unwrap();
    assert_eq!(
        started_rx.recv_timeout(timeout),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
    teardown.join().unwrap();
}
