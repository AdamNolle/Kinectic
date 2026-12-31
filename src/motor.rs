//! Kinect v1 tilt transport. The camera stream uses its own USB interface.

use libloading::Library;
use std::ffi::{c_int, c_uint, c_void, CStr};
use std::path::Path;
use std::ptr;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(target_os = "windows")]
const LIBRARIES: &[&str] = &["libusb-1.0.dll"];
#[cfg(target_os = "macos")]
const LIBRARIES: &[&str] = &[
    "libusb-1.0.0.dylib",
    "libusb-1.0.dylib",
    "/opt/homebrew/opt/libusb/lib/libusb-1.0.dylib",
    "/usr/local/opt/libusb/lib/libusb-1.0.dylib",
    "/opt/local/lib/libusb-1.0.dylib",
];
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
const LIBRARIES: &[&str] = &["libusb-1.0.so.0", "libusb-1.0.so"];

const MISSING: &str = "Kinect tilt controller was not found on USB.";
const INTERFACE: c_int = 0;
const USB_TIMEOUT_MS: c_uint = 350;
const MIN_TILT: i32 = -25;
const MAX_TILT: i32 = 25;
const TILT_TOLERANCE: f32 = 1.0;
const FEEDBACK_TIMEOUT: Duration = Duration::from_secs(6);
const SAMPLE_INTERVAL: Duration = Duration::from_millis(150);
const COMMAND_MAGIC: u32 = 0x0602_2009;
const REPLY_MAGIC: u32 = 0x0a6f_e000;
static MOTOR_LOCK: Mutex<()> = Mutex::new(());

type Context = *mut c_void;
type Device = *mut c_void;
type Handle = *mut c_void;

#[repr(C)]
#[derive(Default)]
struct Descriptor {
    length: u8,
    descriptor_type: u8,
    usb_version: u16,
    device_class: u8,
    device_subclass: u8,
    device_protocol: u8,
    max_packet_size: u8,
    vendor_id: u16,
    product_id: u16,
    device_version: u16,
    manufacturer: u8,
    product: u8,
    serial: u8,
    num_configurations: u8,
}

// The prefix of libusb_config_descriptor through bNumInterfaces.
#[repr(C)]
struct ActiveConfiguration {
    length: u8,
    descriptor_type: u8,
    total_length: u16,
    interface_count: u8,
}

macro_rules! usb_api {
    ($($name:ident: $signature:ty),+ $(,)?) => {
        struct Usb {
            $($name: $signature,)+
            _library: Library,
        }

        impl Usb {
            fn load(path: &Path) -> Result<Self, String> {
                // The library remains alive for all uses of the copied symbols.
                let library = unsafe { Library::new(path) }.map_err(|error| error.to_string())?;
                Ok(Self {
                    $($name: *unsafe {
                        library.get::<$signature>(concat!(stringify!($name), "\0").as_bytes())
                    }.map_err(|error| format!("{}: {error}", stringify!($name)))?,)+
                    _library: library,
                })
            }
        }
    };
}

usb_api! {
    libusb_init: unsafe extern "system" fn(*mut Context) -> c_int,
    libusb_exit: unsafe extern "system" fn(Context),
    libusb_get_device_list: unsafe extern "system" fn(Context, *mut *mut Device) -> isize,
    libusb_free_device_list: unsafe extern "system" fn(*mut Device, c_int),
    libusb_get_device_descriptor: unsafe extern "system" fn(Device, *mut Descriptor) -> c_int,
    libusb_get_active_config_descriptor: unsafe extern "system" fn(Device, *mut *const ActiveConfiguration) -> c_int,
    libusb_free_config_descriptor: unsafe extern "system" fn(*const ActiveConfiguration),
    libusb_get_bus_number: unsafe extern "system" fn(Device) -> u8,
    libusb_get_device_address: unsafe extern "system" fn(Device) -> u8,
    libusb_open: unsafe extern "system" fn(Device, *mut Handle) -> c_int,
    libusb_close: unsafe extern "system" fn(Handle),
    libusb_claim_interface: unsafe extern "system" fn(Handle, c_int) -> c_int,
    libusb_release_interface: unsafe extern "system" fn(Handle, c_int) -> c_int,
    libusb_control_transfer: unsafe extern "system" fn(Handle, u8, u8, u16, u16, *mut u8, u16, c_uint) -> c_int,
    libusb_bulk_transfer: unsafe extern "system" fn(Handle, u8, *mut u8, c_int, *mut c_int, c_uint) -> c_int,
    libusb_error_name: unsafe extern "system" fn(c_int) -> *const std::ffi::c_char,
}

impl Usb {
    fn discover() -> Result<Self, String> {
        let mut paths = Vec::new();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(directory) = exe.parent() {
                paths.extend(
                    LIBRARIES
                        .iter()
                        .filter(|name| !Path::new(name).is_absolute())
                        .map(|name| directory.join(name))
                        .filter(|path| path.is_file()),
                );
            }
        }
        #[cfg(not(windows))]
        paths.extend(LIBRARIES.iter().map(std::path::PathBuf::from));
        if paths.is_empty() {
            return Err("Missing libusb-1.0.dll. Extract the complete Kinectic ZIP.".into());
        }
        let mut errors = Vec::new();
        for path in paths {
            match Self::load(&path) {
                Ok(usb) => return Ok(usb),
                Err(error) => errors.push(format!("{}: {error}", path.display())),
            }
        }
        Err(format!(
            "Could not load libusb for Kinect tilt. {}",
            errors.join("; ")
        ))
    }

    fn check(&self, code: c_int, step: &str) -> Result<c_int, String> {
        if code >= 0 {
            return Ok(code);
        }
        // libusb always returns a pointer to its static symbolic error string.
        let name = unsafe { CStr::from_ptr((self.libusb_error_name)(code)) };
        Err(format!("{step}: {} ({code})", name.to_string_lossy()))
    }

    fn devices(&self, context: Context) -> Result<DeviceList<'_>, String> {
        let mut devices = ptr::null_mut();
        let count = unsafe { (self.libusb_get_device_list)(context, &mut devices) };
        if count < 0 {
            self.check(count as c_int, "Enumerate USB devices")?;
        }
        Ok(DeviceList {
            usb: self,
            devices,
            count: count as usize,
        })
    }

    fn active_interfaces(&self, device: Device) -> Option<u8> {
        let mut config = ptr::null();
        let status = unsafe { (self.libusb_get_active_config_descriptor)(device, &mut config) };
        if status != 0 || config.is_null() {
            return None;
        }
        let count = unsafe { (*config).interface_count };
        unsafe { (self.libusb_free_config_descriptor)(config) };
        Some(count)
    }
}

struct DeviceList<'a> {
    usb: &'a Usb,
    devices: *mut Device,
    count: usize,
}

impl DeviceList<'_> {
    fn descriptors(&self) -> impl Iterator<Item = (Device, Descriptor)> + '_ {
        (0..self.count).filter_map(|index| {
            let device = unsafe { *self.devices.add(index) };
            let mut descriptor = Descriptor::default();
            let status =
                unsafe { (self.usb.libusb_get_device_descriptor)(device, &mut descriptor) };
            (status == 0).then_some((device, descriptor))
        })
    }
}

impl Drop for DeviceList<'_> {
    fn drop(&mut self) {
        unsafe { (self.usb.libusb_free_device_list)(self.devices, 1) }
    }
}

fn device_label(descriptor: &Descriptor) -> Option<(&'static str, bool)> {
    match (descriptor.vendor_id, descriptor.product_id) {
        (0x045e, 0x02ae) => Some(("Xbox 360 Kinect camera", false)),
        (0x045e, 0x02bf) => Some(("Kinect for Windows v1 camera", false)),
        (0x045e, 0x02b0) => Some(("Xbox 360 Kinect motor", false)),
        (0x045e, 0x02ad) => Some(("Xbox 360 Kinect audio", true)),
        (0x045e, 0x02bb | 0x02be | 0x02c3) => Some(("Kinect audio array control", true)),
        _ => None,
    }
}

fn audio_state(interfaces: Option<u8>) -> &'static str {
    // OpenKinect distinguishes the audio bootloader from running firmware
    // using bNumInterfaces in the active USB configuration.
    match interfaces {
        Some(2..) => "Audio firmware is active",
        Some(1) => "Audio is in bootloader mode",
        _ => "Audio firmware state is unknown",
    }
}

/// Report descriptors without opening or claiming a device.
pub fn device_info() -> Result<String, String> {
    let usb = Usb::discover()?;
    let mut context = ptr::null_mut();
    usb.check(
        unsafe { (usb.libusb_init)(&mut context) },
        "Initialize libusb",
    )?;
    let report = usb.devices(context).map(|devices| {
        let mut lines = Vec::new();
        for (device, descriptor) in devices.descriptors() {
            let Some((label, audio)) = device_label(&descriptor) else {
                continue;
            };
            let bus = unsafe { (usb.libusb_get_bus_number)(device) };
            let address = unsafe { (usb.libusb_get_device_address)(device) };
            let mut line = format!(
                "USB {bus:03}:{address:03} {:04x}:{:04x} {label}. USB device revision (bcdDevice) 0x{:04x}.",
                descriptor.vendor_id, descriptor.product_id, descriptor.device_version
            );
            if audio {
                let interfaces = usb.active_interfaces(device);
                let state = audio_state(interfaces);
                match interfaces {
                    Some(n) => line.push_str(&format!(" {state} ({n} active interfaces).")),
                    None => line.push_str(&format!(" {state} (active configuration unavailable).")),
                }
            }
            lines.push(line);
        }
        lines.sort_unstable();
        if lines.is_empty() {
            "No Kinect v1 USB functions found.".into()
        } else {
            lines.push("Firmware version is unavailable from USB descriptors.".into());
            lines.join("\n")
        }
    });
    unsafe { (usb.libusb_exit)(context) };
    report
}

#[derive(Clone, Copy)]
enum Protocol {
    DedicatedMotor,
    AudioControl,
}

impl Protocol {
    fn detect(descriptor: &Descriptor) -> Option<Self> {
        if descriptor.vendor_id != 0x045e {
            return None;
        }
        match descriptor.product_id {
            0x02b0 => Some(Self::DedicatedMotor),
            0x02bb | 0x02be | 0x02c3 => Some(Self::AudioControl),
            _ => None,
        }
    }
}

struct Connection {
    usb: Usb,
    context: Context,
    handle: Handle,
    claimed: bool,
    protocol: Protocol,
    next_tag: u32,
}

impl Connection {
    fn open() -> Result<Self, String> {
        let usb = Usb::discover()?;
        let mut context = ptr::null_mut();
        usb.check(
            unsafe { (usb.libusb_init)(&mut context) },
            "Initialize libusb",
        )?;
        let mut connection = Self {
            usb,
            context,
            handle: ptr::null_mut(),
            claimed: false,
            protocol: Protocol::DedicatedMotor,
            next_tag: 0,
        };
        let usb = &connection.usb;
        let devices = usb.devices(context)?;

        let mut matches = Vec::new();
        for (device, descriptor) in devices.descriptors() {
            if let Some(protocol) = Protocol::detect(&descriptor) {
                matches.push((device, protocol, descriptor.product_id));
            }
        }
        // The selected device must be opened while the list owns its device reference.
        let open_result = match matches.as_slice() {
            &[(device, protocol, product)] => {
                connection.protocol = protocol;
                usb.check(
                    unsafe { (usb.libusb_open)(device, &mut connection.handle) },
                    &format!("Open Kinect tilt USB device 045e:{product:04x}"),
                )
                .map(|_| ())
            }
            [] => Err(MISSING.into()),
            _ => Err("Multiple Kinect tilt controllers found. Connect one Kinect.".into()),
        };
        drop(devices);
        open_result?;

        usb.check(
            unsafe { (usb.libusb_claim_interface)(connection.handle, INTERFACE) },
            "Claim Kinect tilt USB interface 0",
        )?;
        connection.claimed = true;
        Ok(connection)
    }

    fn control(&self, kind: u8, request: u8, value: u16, data: &mut [u8]) -> Result<(), String> {
        let code = unsafe {
            (self.usb.libusb_control_transfer)(
                self.handle,
                kind,
                request,
                value,
                0,
                data.as_mut_ptr(),
                data.len() as u16,
                USB_TIMEOUT_MS,
            )
        };
        let count = self.usb.check(code, "Kinect motor control transfer")?;
        if count as usize != data.len() {
            return Err(format!(
                "Kinect motor returned {count} bytes, expected {}.",
                data.len()
            ));
        }
        Ok(())
    }

    fn bulk(&self, endpoint: u8, data: &mut [u8]) -> Result<usize, String> {
        let mut transferred = 0;
        let code = unsafe {
            (self.usb.libusb_bulk_transfer)(
                self.handle,
                endpoint,
                data.as_mut_ptr(),
                data.len() as c_int,
                &mut transferred,
                USB_TIMEOUT_MS,
            )
        };
        self.usb
            .check(code, &format!("Kinect motor endpoint {endpoint:02x}"))?;
        Ok(transferred as usize)
    }

    fn audio_command(
        &mut self,
        opcode: u32,
        response_bytes: u32,
        argument: Option<i32>,
    ) -> Result<u32, String> {
        let tag = self.next_tag;
        self.next_tag = self.next_tag.wrapping_add(1);
        let mut bytes = [0; 20];
        for (chunk, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip([
            COMMAND_MAGIC,
            tag,
            response_bytes,
            opcode,
            argument.unwrap_or_default() as u32,
        ]) {
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        let len = if argument.is_some() { 20 } else { 16 };
        if self.bulk(0x01, &mut bytes[..len])? != len {
            return Err("Kinect motor received an incomplete command.".into());
        }
        Ok(tag)
    }

    fn expect_ack(&self, tag: u32) -> Result<(), String> {
        let mut reply = [0; 512];
        let transferred = self.bulk(0x81, &mut reply)?;
        if transferred != 12 {
            return Err(format!(
                "Kinect motor returned a {transferred}-byte acknowledgement, expected 12."
            ));
        }
        let magic = word(&reply, 0);
        let reply_tag = word(&reply, 4);
        let status = word(&reply, 8);
        if magic != REPLY_MAGIC || tag != reply_tag || status != 0 {
            return Err(format!("Kinect motor rejected command {tag} (reply magic {magic:08x}, tag {reply_tag}, status {status:08x})."));
        }
        Ok(())
    }

    fn feedback(&mut self) -> Result<Feedback, String> {
        let feedback = match self.protocol {
            Protocol::DedicatedMotor => {
                let mut reply = [0; 10];
                self.control(0xc0, 0x32, 0, &mut reply)?;
                Feedback {
                    angle: f32::from(reply[8] as i8) / 2.0,
                    moving: reply[9] & 0x04 != 0,
                }
            }
            Protocol::AudioControl => {
                let tag = self.audio_command(0x8032, 104, None)?;
                let mut reply = [0; 256];
                let transferred = self.bulk(0x81, &mut reply)?;
                if transferred != 104 {
                    return Err(format!(
                        "Kinect motor returned {transferred} feedback bytes, expected 104."
                    ));
                }
                self.expect_ack(tag)?;
                Feedback {
                    angle: (word(&reply, 28) as i32) as f32,
                    moving: false,
                }
            }
        };
        if feedback.angle.abs() > 32.0 {
            return Err(format!(
                "Kinect motor reported an invalid angle of {}°.",
                feedback.angle
            ));
        }
        Ok(feedback)
    }

    fn send_position(&mut self, degrees: i32) -> Result<(), String> {
        match self.protocol {
            Protocol::DedicatedMotor => self.control(0x40, 0x31, (degrees * 2) as u16, &mut []),
            Protocol::AudioControl => {
                let tag = self.audio_command(0x803b, 0, Some(degrees))?;
                self.expect_ack(tag)
            }
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        unsafe {
            if self.claimed {
                (self.usb.libusb_release_interface)(self.handle, INTERFACE);
            }
            if !self.handle.is_null() {
                (self.usb.libusb_close)(self.handle);
            }
            (self.usb.libusb_exit)(self.context);
        }
    }
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

struct Feedback {
    angle: f32,
    moving: bool,
}

impl Feedback {
    fn matches(&self, degrees: i32) -> bool {
        !self.moving && (self.angle - degrees as f32).abs() <= TILT_TOLERANCE
    }
}

pub fn read() -> Result<f32, String> {
    let _lock = MOTOR_LOCK
        .lock()
        .map_err(|_| "Kinect tilt controller lock failed.")?;
    #[cfg(target_os = "linux")]
    if crate::bridge::enabled() {
        return crate::bridge::tilt(None);
    }
    Ok(Connection::open()?.feedback()?.angle)
}

/// Wait through a short USB re-enumeration only when returning home.
/// Never repeat a command if the motor could have received it.
pub fn restore(degrees: i32) -> Result<f32, String> {
    let start = Instant::now();
    loop {
        match set(degrees) {
            Err(e) if e == MISSING && start.elapsed() < Duration::from_secs(12) => {
                thread::sleep(Duration::from_millis(800));
            }
            result => return result,
        }
    }
}

pub fn set(degrees: i32) -> Result<f32, String> {
    let _lock = MOTOR_LOCK
        .lock()
        .map_err(|_| "Kinect tilt controller lock failed.")?;
    let degrees = degrees.clamp(MIN_TILT, MAX_TILT);
    #[cfg(target_os = "linux")]
    if crate::bridge::enabled() {
        return crate::bridge::tilt(Some(degrees));
    }
    let mut controller = Connection::open()?;
    let initial = controller.feedback()?;
    if initial.matches(degrees) {
        return Ok(initial.angle);
    }
    controller
        .send_position(degrees)
        .map_err(|error| format!("Kinect tilt command could not be confirmed: {error}"))?;

    let started = Instant::now();
    let mut previous_match = false;
    let mut last_angle = initial.angle;
    let mut feedback_error = None;
    while started.elapsed() < FEEDBACK_TIMEOUT {
        thread::sleep(SAMPLE_INTERVAL);
        match controller.feedback() {
            Ok(feedback) => {
                last_angle = feedback.angle;
                feedback_error = None;
                let matches = feedback.matches(degrees);
                if matches && previous_match {
                    return Ok(feedback.angle);
                }
                previous_match = matches;
            }
            Err(error) => {
                previous_match = false;
                feedback_error = Some(error);
            }
        }
    }
    if let Some(error) = feedback_error {
        return Err(format!(
            "Could not verify Kinect tilt at {degrees}°: {error}"
        ));
    }
    Err(format!(
        "Kinect tilt did not settle at {degrees}°. Last measured angle was {last_angle:.1}°."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_report_distinguishes_audio_states_and_excludes_kinect_v2() {
        for (product_id, audio) in [
            (0x02ad, true),
            (0x02ae, false),
            (0x02b0, false),
            (0x02bb, true),
            (0x02be, true),
            (0x02bf, false),
            (0x02c3, true),
        ] {
            let descriptor = Descriptor {
                vendor_id: 0x045e,
                product_id,
                ..Default::default()
            };
            assert_eq!(device_label(&descriptor).unwrap().1, audio);
        }
        assert!(device_label(&Descriptor {
            vendor_id: 0x045e,
            product_id: 0x02d9,
            ..Default::default()
        })
        .is_none());
        assert!(audio_state(Some(1)).contains("bootloader"));
        assert!(audio_state(Some(2)).ends_with("active"));
        assert!(audio_state(Some(3)).ends_with("active"));
        assert!(audio_state(Some(0)).ends_with("unknown"));
        assert!(audio_state(None).ends_with("unknown"));
    }

    #[test]
    fn only_known_controllers_match() {
        for (product_id, ok) in [
            (0x02ae, false),
            (0x02b0, true),
            (0x02bb, true),
            (0x02be, true),
            (0x02c3, true),
        ] {
            let d = Descriptor {
                vendor_id: 0x045e,
                product_id,
                ..Default::default()
            };
            assert_eq!(Protocol::detect(&d).is_some(), ok);
            assert!(Protocol::detect(&Descriptor {
                vendor_id: 0xffff,
                ..d
            })
            .is_none());
        }
    }
    #[test]
    fn moving_and_off_target_feedback_not_accepted() {
        let mut state = Feedback {
            angle: 1.,
            moving: true,
        };
        assert!(!state.matches(0));
        state.moving = false;
        assert!(state.matches(0));
        assert!(!state.matches(3));
    }
}
