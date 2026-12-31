//! Camera-only libusb transport for Kinect v1.
//!
//! USB device IDs, endpoint assignments, alternate settings, and transfer
//! geometry follow the OpenKinect project (copyright 2010 individual
//! OpenKinect contributors, Apache-2.0 or GPL-2.0-only):
//! https://github.com/OpenKinect/libfreenect/tree/09a1f098040d00e6070c18174904547ec31d2774

use libloading::Library;
use std::cell::Cell;
use std::ffi::{c_char, c_int, c_long, c_uint, c_void, CStr};
use std::path::Path;
use std::ptr;
use std::rc::Rc;
use std::time::{Duration, Instant};

const MICROSOFT: u16 = 0x045e;
const XBOX_CAMERA: u16 = 0x02ae;
const WINDOWS_CAMERA: u16 = 0x02bf;
const INTERFACE: c_int = 0;
pub(super) const DEPTH_ENDPOINT: u8 = 0x82;
pub(super) const VIDEO_ENDPOINT: u8 = 0x81;
const ENDPOINTS: [u8; 2] = [DEPTH_ENDPOINT, VIDEO_ENDPOINT];
const ISOCHRONOUS: u8 = 1;
const COMPLETED: c_int = 0;
const CANCELLED: c_int = 3;
const NO_DEVICE: c_int = 5;
const ERROR_INTERRUPTED: c_int = -10;
#[cfg(target_os = "linux")]
const ERROR_NOT_SUPPORTED: c_int = -12;
const POLL_MS: c_long = 50;
const CONTROL_TIMEOUT_MS: c_uint = 500;
const TRANSFER_TIMEOUT_MS: c_uint = 1250;
const CLEANUP_TIMEOUT: Duration = Duration::from_millis(1400);

// One USB high-speed frame has eight microframes. WinUSB requires an
// integral number of frames per transfer.
#[cfg(windows)]
const QUEUE: (usize, usize) = (8, 32);
#[cfg(target_os = "macos")]
const QUEUE: (usize, usize) = (4, 128);
#[cfg(not(any(windows, target_os = "macos")))]
const QUEUE: (usize, usize) = (16, 16);

#[cfg(windows)]
const LIBRARIES: &[&str] = &["libusb-1.0.dll"];
#[cfg(target_os = "macos")]
const LIBRARIES: &[&str] = &[
    "libusb-1.0.0.dylib",
    "libusb-1.0.dylib",
    "/opt/homebrew/opt/libusb/lib/libusb-1.0.dylib",
    "/usr/local/opt/libusb/lib/libusb-1.0.dylib",
    "/opt/local/lib/libusb/lib/libusb-1.0.dylib",
];
#[cfg(not(any(windows, target_os = "macos")))]
const LIBRARIES: &[&str] = &["libusb-1.0.so.0", "libusb-1.0.so"];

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

impl Descriptor {
    fn camera_alt(&self) -> Option<c_int> {
        match (self.vendor_id, self.product_id) {
            (MICROSOFT, XBOX_CAMERA) => Some(0),
            (MICROSOFT, WINDOWS_CAMERA) => Some(1),
            _ => None,
        }
    }
}

#[repr(C)]
struct Configuration {
    length: u8,
    descriptor_type: u8,
    total_length: u16,
    interface_count: u8,
    configuration: u8,
    configuration_string: u8,
    attributes: u8,
    maximum_power: u8,
    interfaces: *const Interface,
    extra: *const u8,
    extra_length: c_int,
}

#[repr(C)]
struct Interface {
    settings: *const Setting,
    setting_count: c_int,
}

#[repr(C)]
struct Setting {
    length: u8,
    descriptor_type: u8,
    number: u8,
    alternate: u8,
    endpoint_count: u8,
    class: u8,
    subclass: u8,
    protocol: u8,
    interface_string: u8,
    endpoints: *const Endpoint,
    extra: *const u8,
    extra_length: c_int,
}

#[repr(C)]
struct Endpoint {
    length: u8,
    descriptor_type: u8,
    address: u8,
    attributes: u8,
    max_packet_size: u16,
    interval: u8,
    refresh: u8,
    synch_address: u8,
    extra: *const u8,
    extra_length: c_int,
}

impl Endpoint {
    fn packet_size(&self) -> Option<usize> {
        if self.attributes & 3 != ISOCHRONOUS {
            return None;
        }
        // USB 2.0 high-speed endpoints use bits 11 and 12 for the
        // additional transactions in a microframe (value 3 is reserved).
        let bytes = usize::from(self.max_packet_size & 0x07ff);
        let transactions = usize::from((self.max_packet_size >> 11) & 3) + 1;
        ((12..=1024).contains(&bytes) && transactions <= 3).then_some(bytes * transactions)
    }
}

#[repr(C)]
struct TimeVal {
    seconds: c_long,
    #[cfg(target_os = "macos")]
    microseconds: c_int,
    #[cfg(not(target_os = "macos"))]
    microseconds: c_long,
}

#[repr(C)]
struct IsoPacket {
    length: c_uint,
    actual_length: c_uint,
    status: c_int,
}

#[repr(C)]
struct Transfer {
    handle: Handle,
    flags: u8,
    endpoint: u8,
    kind: u8,
    timeout: c_uint,
    status: c_int,
    length: c_int,
    actual_length: c_int,
    callback: Option<unsafe extern "system" fn(*mut Transfer)>,
    user_data: *mut c_void,
    buffer: *mut u8,
    packet_count: c_int,
    packets: [IsoPacket; 0],
}

macro_rules! usb_api {
    ($($(#[$attribute:meta])* $name:ident: $signature:ty),+ $(,)?) => {
        struct Usb {
            $($(#[$attribute])* $name: $signature,)+
            _library: Library,
        }

        impl Usb {
            fn load(path: &Path) -> Result<Self, String> {
                let library = unsafe { Library::new(path) }.map_err(|error| error.to_string())?;
                Ok(Self {
                    $($(#[$attribute])*
                    $name: *unsafe {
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
    libusb_get_active_config_descriptor: unsafe extern "system" fn(Device, *mut *const Configuration) -> c_int,
    libusb_free_config_descriptor: unsafe extern "system" fn(*const Configuration),
    libusb_open: unsafe extern "system" fn(Device, *mut Handle) -> c_int,
    libusb_close: unsafe extern "system" fn(Handle),
    #[cfg(target_os = "linux")]
    libusb_set_auto_detach_kernel_driver: unsafe extern "system" fn(Handle, c_int) -> c_int,
    libusb_claim_interface: unsafe extern "system" fn(Handle, c_int) -> c_int,
    libusb_release_interface: unsafe extern "system" fn(Handle, c_int) -> c_int,
    libusb_set_interface_alt_setting: unsafe extern "system" fn(Handle, c_int, c_int) -> c_int,
    libusb_control_transfer: unsafe extern "system" fn(Handle, u8, u8, u16, u16, *mut u8, u16, c_uint) -> c_int,
    libusb_alloc_transfer: unsafe extern "system" fn(c_int) -> *mut Transfer,
    libusb_submit_transfer: unsafe extern "system" fn(*mut Transfer) -> c_int,
    libusb_cancel_transfer: unsafe extern "system" fn(*mut Transfer) -> c_int,
    libusb_free_transfer: unsafe extern "system" fn(*mut Transfer),
    libusb_handle_events_timeout_completed: unsafe extern "system" fn(Context, *mut TimeVal, *mut c_int) -> c_int,
    libusb_error_name: unsafe extern "system" fn(c_int) -> *const c_char,
}

impl Usb {
    fn discover() -> Result<Self, String> {
        let mut errors = Vec::new();
        for name in LIBRARIES {
            #[cfg(windows)]
            let path = std::env::current_exe()
                .map_err(|error| error.to_string())?
                .with_file_name(name);
            #[cfg(not(windows))]
            let path = Path::new(name);
            #[cfg(windows)]
            let path = path.as_path();
            match Self::load(path) {
                Ok(api) => return Ok(api),
                Err(error) => errors.push(format!("{name}: {error}")),
            }
        }
        Err(format!("Could not load libusb. {}", errors.join(" | ")))
    }

    fn check(&self, status: c_int, operation: &str) -> Result<usize, String> {
        if status >= 0 {
            return Ok(status as usize);
        }
        let name = unsafe { (self.libusb_error_name)(status) };
        let name = if name.is_null() {
            "unknown libusb error".into()
        } else {
            unsafe { CStr::from_ptr(name) }.to_string_lossy()
        };
        Err(format!(
            "Kinect USB could not {operation}: {name} ({status})."
        ))
    }

    fn packet_sizes(&self, device: Device, alt: c_int) -> Result<[usize; 2], String> {
        let mut raw = ptr::null();
        self.check(
            unsafe { (self.libusb_get_active_config_descriptor)(device, &mut raw) },
            "read the active configuration descriptor",
        )?;
        let Some(config) = (unsafe { raw.as_ref() }) else {
            return Err("Kinect USB did not provide an active configuration descriptor.".into());
        };
        // All nested descriptors belong to this configuration allocation.
        let list = ConfigurationRef { api: self, config };
        let interfaces = unsafe {
            descriptor_array(
                config.interfaces,
                usize::from(config.interface_count),
                &list,
            )
        };
        for interface in interfaces {
            let settings = unsafe {
                descriptor_array(
                    interface.settings,
                    interface.setting_count.max(0) as usize,
                    &list,
                )
            };
            for setting in settings {
                if c_int::from(setting.number) != INTERFACE || c_int::from(setting.alternate) != alt
                {
                    continue;
                }
                let endpoints = unsafe {
                    descriptor_array(
                        setting.endpoints,
                        usize::from(setting.endpoint_count),
                        &list,
                    )
                };
                let mut sizes = [0; 2];
                for (size, address) in sizes.iter_mut().zip(ENDPOINTS) {
                    *size = endpoints.iter()
                        .find(|endpoint| endpoint.address == address)
                        .and_then(Endpoint::packet_size)
                        .ok_or_else(|| format!("Kinect USB endpoint {address:#04x} has an invalid isochronous descriptor."))?;
                }
                return Ok(sizes);
            }
        }
        Err(format!(
            "Kinect USB configuration has no interface {INTERFACE} alternate setting {alt}."
        ))
    }
}

struct ConfigurationRef<'a> {
    api: &'a Usb,
    config: &'a Configuration,
}

impl Drop for ConfigurationRef<'_> {
    fn drop(&mut self) {
        unsafe { (self.api.libusb_free_config_descriptor)(self.config) }
    }
}

unsafe fn descriptor_array<'a, T>(
    data: *const T,
    count: usize,
    _owner: &'a ConfigurationRef<'_>,
) -> &'a [T] {
    if data.is_null() || count == 0 {
        &[]
    } else {
        // libusb reports each nested array length in its parent descriptor.
        unsafe { std::slice::from_raw_parts(data, count) }
    }
}

struct DeviceList<'a> {
    api: &'a Usb,
    devices: *mut Device,
}

impl Drop for DeviceList<'_> {
    fn drop(&mut self) {
        unsafe { (self.api.libusb_free_device_list)(self.devices, 1) }
    }
}

struct Slot {
    raw: *mut Transfer,
    buffer: Vec<u8>,
    complete: Rc<Cell<bool>>,
    endpoint: u8,
    packet_size: usize,
    sequence: Option<u64>,
}

unsafe extern "system" fn on_complete(transfer: *mut Transfer) {
    // Both synchronous control and the event pump can complete transfers.
    // Only this context's owning thread pumps events, and the cell stays
    // alive until libusb has called back for the last submission.
    let complete = unsafe { &*(*transfer).user_data.cast::<Cell<bool>>() };
    complete.set(true);
}

impl Slot {
    fn allocate(
        api: &Usb,
        handle: Handle,
        endpoint: u8,
        packet_size: usize,
    ) -> Result<Self, String> {
        let count = QUEUE.1;
        let raw = unsafe { (api.libusb_alloc_transfer)(count as c_int) };
        if raw.is_null() {
            return Err("Could not allocate a Kinect USB transfer.".into());
        }
        let mut buffer = vec![0; packet_size * count];
        let complete = Rc::new(Cell::new(false));
        unsafe {
            (*raw).handle = handle;
            (*raw).flags = 0;
            (*raw).endpoint = endpoint;
            (*raw).kind = ISOCHRONOUS;
            (*raw).timeout = TRANSFER_TIMEOUT_MS;
            (*raw).length = buffer.len() as c_int;
            (*raw).callback = Some(on_complete);
            (*raw).user_data = Rc::as_ptr(&complete).cast_mut().cast();
            (*raw).buffer = buffer.as_mut_ptr();
            (*raw).packet_count = count as c_int;
            let packets = ptr::addr_of_mut!((*raw).packets).cast::<IsoPacket>();
            for index in 0..count {
                (*packets.add(index)).length = packet_size as c_uint;
            }
        }
        Ok(Self {
            raw,
            buffer,
            complete,
            endpoint,
            packet_size,
            sequence: None,
        })
    }

    fn submit(&mut self, api: &Usb, sequence: u64) -> Result<(), String> {
        self.complete.set(false);
        let status = unsafe { (api.libusb_submit_transfer)(self.raw) };
        api.check(status, "submit an isochronous transfer")
            .map_err(|error| format!("Endpoint {:#04x}. {error}", self.endpoint))?;
        self.sequence = Some(sequence);
        Ok(())
    }

    fn pending(&self) -> bool {
        self.sequence.is_some() && !self.complete.get()
    }

    fn emit(&self, mut packet: impl FnMut(u8, &[u8])) {
        let packets = unsafe { ptr::addr_of!((*self.raw).packets).cast::<IsoPacket>() };
        for (index, buffer) in self.buffer.chunks_exact(self.packet_size).enumerate() {
            let descriptor = unsafe { &*packets.add(index) };
            if let Some(data) = packet_data(descriptor, buffer) {
                packet(self.endpoint, data);
            }
        }
    }
}

fn packet_data<'a>(descriptor: &IsoPacket, buffer: &'a [u8]) -> Option<&'a [u8]> {
    let length = descriptor.actual_length as usize;
    if descriptor.status == COMPLETED && length > 0 && length <= descriptor.length as usize {
        buffer.get(..length)
    } else {
        None
    }
}

fn next_ready(slots: &[Slot], endpoint: u8) -> Option<usize> {
    slots
        .iter()
        .enumerate()
        .filter(|(_, slot)| slot.endpoint == endpoint)
        .filter_map(|(index, slot)| Some((slot.sequence?, index)))
        .min()
        .map(|(_, index)| index)
        .filter(|&index| slots[index].complete.get())
}

struct Resources {
    api: Usb,
    context: Context,
    handle: Handle,
    claimed: bool,
    slots: Vec<Slot>,
    sequence: u64,
    errors: [usize; 2],
    stopping: bool,
}

impl Resources {
    fn handle_events(&self) -> Result<(), String> {
        let mut timeout = TimeVal {
            seconds: 0,
            microseconds: (POLL_MS * 1000) as _,
        };
        let status = unsafe {
            (self.api.libusb_handle_events_timeout_completed)(
                self.context,
                &mut timeout,
                ptr::null_mut(),
            )
        };
        if status != ERROR_INTERRUPTED {
            self.api.check(status, "service isochronous transfers")?;
        }
        Ok(())
    }

    fn submit(&mut self, index: usize) -> Result<(), String> {
        self.slots[index].submit(&self.api, self.sequence)?;
        self.sequence += 1;
        Ok(())
    }

    fn process_ready(&mut self, mut packet: impl FnMut(u8, &[u8])) -> Result<(), String> {
        for (i, endpoint) in ENDPOINTS.into_iter().enumerate() {
            while let Some(index) = next_ready(&self.slots, endpoint) {
                let slot = &mut self.slots[index];
                slot.sequence = None;
                // Pending ranges are indexed by submission order on each
                // endpoint, even if a backend dispatches callbacks out of order.
                let status = unsafe { (*slot.raw).status };
                match status {
                    COMPLETED => {
                        self.errors[i] = 0;
                        slot.emit(&mut packet);
                    }
                    NO_DEVICE => return Err("The Kinect camera disconnected from USB.".into()),
                    CANCELLED => {
                        return Err(format!(
                            "Kinect USB endpoint {endpoint:#04x} unexpectedly cancelled a transfer."
                        ));
                    }
                    _ => {
                        self.errors[i] += 1;
                        if self.errors[i] >= QUEUE.0 {
                            return Err(format!(
                                "Kinect USB endpoint {endpoint:#04x} repeatedly failed transfers (status {status})."
                            ));
                        }
                    }
                }
                self.submit(index)?;
            }
        }
        Ok(())
    }

    fn pending(&self) -> bool {
        self.slots.iter().any(Slot::pending)
    }

    fn stop(&mut self) -> Result<(), String> {
        self.stopping = true;
        for slot in &self.slots {
            if slot.pending() {
                // Cancellation is asynchronous. Even an error here does not
                // establish that libusb no longer owns the transfer.
                unsafe { (self.api.libusb_cancel_transfer)(slot.raw) };
            }
        }
        let deadline = Instant::now() + CLEANUP_TIMEOUT;
        while self.pending() {
            if Instant::now() >= deadline {
                return Err("Kinect USB transfers did not finish cancelling.".into());
            }
            // Continue servicing completions after an individual pump error.
            if self.handle_events().is_err() {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        for slot in self.slots.drain(..) {
            unsafe { (self.api.libusb_free_transfer)(slot.raw) };
        }
        self.stopping = false;
        Ok(())
    }
}

impl Drop for Resources {
    fn drop(&mut self) {
        unsafe {
            if self.claimed {
                (self.api.libusb_release_interface)(self.handle, INTERFACE);
            }
            if !self.handle.is_null() {
                (self.api.libusb_close)(self.handle);
            }
            if !self.context.is_null() {
                (self.api.libusb_exit)(self.context);
            }
        }
    }
}

pub(super) struct Camera {
    resources: Option<Resources>,
    product_id: u16,
    packet_sizes: [usize; 2],
}

impl Camera {
    pub(super) fn open() -> Result<Self, String> {
        let api = Usb::discover()?;
        let mut resources = Resources {
            api,
            context: ptr::null_mut(),
            handle: ptr::null_mut(),
            claimed: false,
            slots: Vec::new(),
            sequence: 0,
            errors: [0; 2],
            stopping: false,
        };
        resources.api.check(
            unsafe { (resources.api.libusb_init)(&mut resources.context) },
            "initialize libusb",
        )?;
        let (product_id, packet_sizes) = Self::claim(&mut resources)?;
        Ok(Self {
            resources: Some(resources),
            product_id,
            packet_sizes,
        })
    }

    fn claim(resources: &mut Resources) -> Result<(u16, [usize; 2]), String> {
        let api = &resources.api;
        let mut list = ptr::null_mut();
        let count = unsafe { (api.libusb_get_device_list)(resources.context, &mut list) };
        if count < 0 {
            api.check(count as c_int, "enumerate devices")?;
        }
        let list = DeviceList { api, devices: list };
        for i in 0..count as usize {
            let device = unsafe { *list.devices.add(i) };
            let mut descriptor = Descriptor::default();
            if unsafe { (api.libusb_get_device_descriptor)(device, &mut descriptor) } != 0 {
                continue;
            }
            let Some(alt) = descriptor.camera_alt() else {
                continue;
            };
            api.check(
                unsafe { (api.libusb_open)(device, &mut resources.handle) },
                "open the Kinect v1 camera",
            )?;
            #[cfg(target_os = "linux")]
            {
                let status =
                    unsafe { (api.libusb_set_auto_detach_kernel_driver)(resources.handle, 1) };
                if status != ERROR_NOT_SUPPORTED {
                    api.check(status, "enable automatic interface detachment")?;
                }
            }
            api.check(
                unsafe { (api.libusb_claim_interface)(resources.handle, INTERFACE) },
                "claim camera interface 0",
            )?;
            resources.claimed = true;
            if alt != 0 {
                api.check(
                    unsafe {
                        (api.libusb_set_interface_alt_setting)(resources.handle, INTERFACE, alt)
                    },
                    "select Kinect for Windows camera alternate setting 1",
                )?;
            }
            let packet_sizes = api.packet_sizes(device, alt)?;
            return Ok((descriptor.product_id, packet_sizes));
        }
        Err("No Kinect v1 camera detected. Check the powered USB adapter and camera driver.".into())
    }

    pub(super) fn packet_sizes(&self) -> [usize; 2] {
        self.packet_sizes
    }

    pub(super) fn product_id(&self) -> u16 {
        self.product_id
    }

    pub(super) fn control_in(
        &self,
        request_type: u8,
        request: u8,
        value: u16,
        index: u16,
        buffer: &mut [u8],
    ) -> Result<usize, String> {
        if request_type & 0x80 == 0 {
            return Err("Kinect USB input request is missing the input direction bit.".into());
        }
        self.control(request_type, request, value, index, buffer)
    }

    pub(super) fn control_out(
        &self,
        request_type: u8,
        request: u8,
        value: u16,
        index: u16,
        buffer: &[u8],
    ) -> Result<usize, String> {
        if request_type & 0x80 != 0 {
            return Err("Kinect USB output request has the input direction bit set.".into());
        }
        self.control(request_type, request, value, index, &mut buffer.to_vec())
    }

    fn control(
        &self,
        request_type: u8,
        request: u8,
        value: u16,
        index: u16,
        buffer: &mut [u8],
    ) -> Result<usize, String> {
        let size =
            u16::try_from(buffer.len()).map_err(|_| "Kinect USB control request is too large.")?;
        let resources = self.resources.as_ref().unwrap();
        let api = &resources.api;
        let status = unsafe {
            (api.libusb_control_transfer)(
                resources.handle,
                request_type,
                request,
                value,
                index,
                buffer.as_mut_ptr(),
                size,
                CONTROL_TIMEOUT_MS,
            )
        };
        let count = api.check(status, "exchange a camera control message")?;
        if count > buffer.len() {
            return Err("Kinect USB returned an invalid control transfer length.".into());
        }
        Ok(count)
    }

    pub(super) fn start_streams(&mut self) -> Result<(), String> {
        let resources = self.resources.as_mut().unwrap();
        if !resources.slots.is_empty() {
            return Err("Kinect USB transfers are already active.".into());
        }
        resources.errors = [0; 2];
        let result = (|| {
            for (endpoint, size) in ENDPOINTS.into_iter().zip(self.packet_sizes) {
                for _ in 0..QUEUE.0 {
                    resources.slots.push(Slot::allocate(
                        &resources.api,
                        resources.handle,
                        endpoint,
                        size,
                    )?);
                }
            }
            for index in 0..resources.slots.len() {
                resources.submit(index)?;
            }
            Ok::<(), String>(())
        })();
        if let Err(error) = result {
            return Err(match resources.stop() {
                Ok(()) => error,
                Err(cleanup) => format!("{error} {cleanup}"),
            });
        }
        Ok(())
    }

    pub(super) fn poll(&mut self, packet: impl FnMut(u8, &[u8])) -> Result<(), String> {
        let resources = self.resources.as_mut().unwrap();
        if resources.slots.is_empty() || resources.stopping {
            return Err("Kinect USB transfers are not active.".into());
        }
        if ENDPOINTS
            .iter()
            .all(|&endpoint| next_ready(&resources.slots, endpoint).is_none())
        {
            resources.handle_events()?;
        }
        resources.process_ready(packet)
    }

    // A late WinUSB submission can leave one isochronous pipe out of
    // sequence. Rebuild only that queue and leave the other pipe owned.
    pub(super) fn restart_endpoint(&mut self, endpoint: u8) -> Result<(), String> {
        let resources = self.resources.as_mut().unwrap();
        let i = ENDPOINTS
            .iter()
            .position(|&ep| ep == endpoint)
            .ok_or("Unknown camera endpoint.")?;
        if resources.stopping || resources.slots.is_empty() {
            return Err("Camera queue is inactive.".into());
        }
        for slot in resources
            .slots
            .iter()
            .filter(|s| s.endpoint == endpoint && s.pending())
        {
            unsafe {
                (resources.api.libusb_cancel_transfer)(slot.raw);
            }
        }
        let deadline = Instant::now() + Duration::from_millis(550);
        while resources
            .slots
            .iter()
            .any(|s| s.endpoint == endpoint && s.pending())
        {
            if Instant::now() >= deadline {
                return Err(format!(
                    "Camera pipe {endpoint:#04x} did not release pending transfers."
                ));
            }
            resources.handle_events()?;
        }
        resources.errors[i] = 0;
        for index in 0..resources.slots.len() {
            if resources.slots[index].endpoint == endpoint {
                resources.slots[index].sequence = None;
                resources.submit(index)?;
            }
        }
        Ok(())
    }

    pub(super) fn stop_streams(&mut self) -> Result<(), String> {
        self.resources.as_mut().unwrap().stop()
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        if let Some(mut resources) = self.resources.take() {
            if (resources.stopping && resources.pending()) || resources.stop().is_err() {
                // A backend can fail to acknowledge cancellation after device
                // removal. Keep the context, library, and DMA memory alive.
                // The supervised camera process can then exit safely.
                std::mem::forget(resources);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claims_only_supported_camera_interfaces() {
        let camera = |vendor_id, product_id| Descriptor {
            vendor_id,
            product_id,
            ..Descriptor::default()
        };
        assert_eq!(camera(MICROSOFT, XBOX_CAMERA).camera_alt(), Some(0));
        assert_eq!(camera(MICROSOFT, WINDOWS_CAMERA).camera_alt(), Some(1));
        for pid in [0x02ad, 0x02b0, 0x02be, 0x02c4, 0x02d9] {
            assert_eq!(camera(MICROSOFT, pid).camera_alt(), None);
        }
        assert_eq!(camera(0x1234, XBOX_CAMERA).camera_alt(), None);
    }

    #[test]
    fn isochronous_packet_uses_its_actual_length_and_status() {
        let data = &[1, 2, 3, 4];
        let mut descriptor = IsoPacket {
            length: 4,
            actual_length: 3,
            status: COMPLETED,
        };
        assert_eq!(packet_data(&descriptor, data), Some(&data[..3]));
        descriptor.status = NO_DEVICE;
        assert!(packet_data(&descriptor, data).is_none());
        descriptor.status = COMPLETED;
        descriptor.actual_length = 0;
        assert!(packet_data(&descriptor, data).is_none());
        descriptor.actual_length = 5;
        assert!(packet_data(&descriptor, data).is_none());
        descriptor.length = 8;
        assert!(packet_data(&descriptor, data).is_none());
    }

    #[test]
    fn microframe_accounts_for_all_isochronous_transactions() {
        let mut endpoint = Endpoint {
            length: 7,
            descriptor_type: 5,
            address: DEPTH_ENDPOINT,
            attributes: ISOCHRONOUS,
            max_packet_size: 960 | (1 << 11),
            interval: 1,
            refresh: 0,
            synch_address: 0,
            extra: ptr::null(),
            extra_length: 0,
        };
        assert_eq!(endpoint.packet_size(), Some(1920));
        endpoint.max_packet_size |= 1 << 12;
        assert_eq!(endpoint.packet_size(), None);
        endpoint.max_packet_size = 1024;
        endpoint.attributes = 2;
        assert_eq!(endpoint.packet_size(), None);
    }

    #[test]
    fn completed_transfers_wait_for_earlier_submissions_on_their_endpoint() {
        let slot = |endpoint, sequence, complete| Slot {
            raw: ptr::null_mut(),
            buffer: Vec::new(),
            complete: Rc::new(Cell::new(complete)),
            endpoint,
            packet_size: 0,
            sequence,
        };
        let mut slots = [
            slot(DEPTH_ENDPOINT, Some(5), true),
            slot(DEPTH_ENDPOINT, Some(3), false),
            slot(VIDEO_ENDPOINT, Some(4), true),
            slot(DEPTH_ENDPOINT, None, false),
        ];
        assert!(!slots[0].pending());
        assert!(slots[1].pending());
        assert!(!slots[3].pending());
        assert_eq!(next_ready(&slots, DEPTH_ENDPOINT), None);
        assert_eq!(next_ready(&slots, VIDEO_ENDPOINT), Some(2));
        slots[1].complete.set(true);
        assert_eq!(next_ready(&slots, DEPTH_ENDPOINT), Some(1));
        slots[1].sequence = None;
        assert_eq!(next_ready(&slots, DEPTH_ENDPOINT), Some(0));
    }

    #[test]
    fn libusb_abi_uses_a_flexible_packet_array_before_tail_padding() {
        use std::mem::{offset_of, size_of};
        assert_eq!(size_of::<Descriptor>(), 18);
        assert_eq!(size_of::<IsoPacket>(), 12);
        if size_of::<usize>() == 8 {
            assert_eq!(offset_of!(Transfer, packet_count), 56);
            assert_eq!(offset_of!(Transfer, packets), 60);
            assert_eq!(size_of::<Transfer>(), 64);
        } else {
            assert_eq!(offset_of!(Transfer, packet_count), 36);
            assert_eq!(offset_of!(Transfer, packets), 40);
            assert_eq!(size_of::<Transfer>(), 40);
        }
    }

    #[test]
    fn queue_matches_high_speed_isochronous_constraints() {
        const {
            assert!(QUEUE.1.is_multiple_of(8));
            assert!(QUEUE.0 * QUEUE.1 <= 1000);
        }
    }
}
