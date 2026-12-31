//! Local WSL interop transport for a Windows-owned Kinect.

use crate::Frame;
#[cfg(any(windows, test))]
use std::io::Write;
use std::io::{self, Read};
#[cfg(any(windows, test))]
use std::time::{Duration, Instant};

const MAGIC: &[u8; 8] = b"KINRGBD3";
const WIDTH: usize = 640;
const HEIGHT: usize = 480;
const PIXELS: usize = WIDTH * HEIGHT;
const HEADER: usize = 16;
const ERROR_MARKER: &[u8; 8] = b"KINECT!\x00";
const MAX_ERROR_BYTES: usize = 4096;
type Photo = Vec<[u8; 3]>;

fn photo_size(hd: bool) -> usize {
    if hd {
        crate::hires::WIDTH * crate::hires::HEIGHT
    } else {
        PIXELS
    }
}

#[cfg(any(windows, test))]
fn write_frame(out: &mut impl Write, frame: Frame, photo: Photo, hd: bool) -> io::Result<()> {
    if frame.width != WIDTH
        || frame.height != HEIGHT
        || frame.depth.len() != PIXELS
        || frame.rgb.len() != PIXELS
        || (hd && frame.color_uv.len() != PIXELS)
        || photo.len() != photo_size(hd)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Unexpected Kinect frame dimensions",
        ));
    }
    let mut intrinsics = [0; HEADER];
    for (field, value) in intrinsics
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip([frame.fx, frame.fy, frame.cx, frame.cy])
    {
        field.copy_from_slice(&value.to_le_bytes());
    }
    out.write_all(&intrinsics)?;
    let mut depth = vec![0; PIXELS * 2];
    for (bytes, value) in depth.as_chunks_mut::<2>().0.iter_mut().zip(frame.depth) {
        bytes.copy_from_slice(&value.to_le_bytes());
    }
    out.write_all(&depth)?;
    out.write_all(bytemuck::cast_slice(&frame.rgb))?;
    if hd {
        out.write_all(bytemuck::cast_slice(&frame.color_uv))?;
    }
    out.write_all(bytemuck::cast_slice(&photo))?;
    out.flush()
}

fn read_frame(input: &mut impl Read, hd: bool) -> io::Result<(Frame, Photo)> {
    let mut header = [0; HEADER];
    input.read_exact(&mut header)?;
    if &header[..8] == ERROR_MARKER {
        let size = u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize;
        if size == 0 || size > MAX_ERROR_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid Windows Kinect worker error record",
            ));
        }
        let mut message = vec![0; size];
        input.read_exact(&mut message)?;
        return Err(io::Error::other(
            String::from_utf8_lossy(&message).into_owned(),
        ));
    }
    let [fx, fy, cx, cy] =
        std::array::from_fn(|i| f32::from_le_bytes(header[i * 4..i * 4 + 4].try_into().unwrap()));
    if ![fx, fy, cx, cy].iter().all(|x| x.is_finite())
        || fx <= 0.0
        || fy <= 0.0
        || !(0.0..WIDTH as f32).contains(&cx)
        || !(0.0..HEIGHT as f32).contains(&cy)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid Kinect bridge intrinsics",
        ));
    }
    let mut depth_bytes = vec![0; PIXELS * 2];
    let mut rgb = vec![[0; 3]; PIXELS];
    let mut photo = vec![[0; 3]; photo_size(hd)];
    input.read_exact(&mut depth_bytes)?;
    input.read_exact(bytemuck::cast_slice_mut(&mut rgb))?;
    let mut color_uv = if hd { vec![[0u16; 2]; PIXELS] } else { vec![] };
    if hd {
        input.read_exact(bytemuck::cast_slice_mut(&mut color_uv))?;
    }
    input.read_exact(bytemuck::cast_slice_mut(&mut photo))?;
    let depth = depth_bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    Ok((
        Frame {
            color_uv,
            width: WIDTH,
            height: HEIGHT,
            depth,
            rgb,
            fx,
            fy,
            cx,
            cy,
        },
        photo,
    ))
}

#[cfg(any(windows, test))]
fn write_camera_error(output: &mut impl Write, error: &str) -> io::Result<()> {
    let mut header = [0; HEADER];
    header[..8].copy_from_slice(ERROR_MARKER);
    let mut size = error.len().min(MAX_ERROR_BYTES);
    while !error.is_char_boundary(size) {
        size -= 1;
    }
    header[8..12].copy_from_slice(&(size as u32).to_le_bytes());
    output.write_all(&header)?;
    output.write_all(&error.as_bytes()[..size])?;
    output.flush()
}

#[cfg(any(windows, test))]
enum CameraProgress {
    Starting(Instant),
    ReadingUsb(Instant),
    ProcessingFrames(Instant),
    Failed(String),
}

#[cfg(any(windows, test))]
impl CameraProgress {
    fn failure(&self, now: Instant) -> Option<&str> {
        match self {
            Self::Starting(since) if now.duration_since(*since) >= Duration::from_secs(12) => {
                Some("Windows camera timed out during USB setup. Check the powered USB adapter and close other camera apps.")
            }
            Self::ReadingUsb(since) if now.duration_since(*since) >= Duration::from_secs(3) => {
                Some("Windows camera stopped servicing USB transfers. Recheck the powered USB adapter and USB connection.")
            }
            Self::ProcessingFrames(since) if now.duration_since(*since) >= Duration::from_secs(3) => {
                Some("Windows camera stopped processing frames.")
            }
            Self::Failed(error) => Some(error),
            _ => None,
        }
    }
}

#[cfg(windows)]
pub fn serve(hd: bool) -> Result<(), String> {
    use crate::freenect::{self, UsbPhase};
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    };

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileType(handle: *mut c_void) -> u32;
    }
    const FILE_TYPE_PIPE: u32 = 3;
    let stdin = io::stdin();
    let stdout = io::stdout();
    if unsafe { GetFileType(stdin.as_raw_handle()) } != FILE_TYPE_PIPE
        || unsafe { GetFileType(stdout.as_raw_handle()) } != FILE_TYPE_PIPE
    {
        return Err("The Kinect bridge requires piped stdin and stdout.".into());
    }

    let stop = Arc::new(AtomicBool::new(false));
    let control = Arc::clone(&stop);
    std::thread::spawn(move || {
        let _ = stdin.lock().read(&mut [0]);
        control.store(true, Ordering::Relaxed);
    });
    // The raw transport starts after validating both pipes. Camera startup
    // errors use a separate terminal record so they cannot be mistaken for pixels.
    let mut output = io::BufWriter::with_capacity(1024 * 1024, stdout.lock());
    output
        .write_all(MAGIC)
        .and_then(|_| output.flush())
        .map_err(|error| error.to_string())?;
    let progress = Arc::new(Mutex::new(CameraProgress::Starting(Instant::now())));
    let camera_progress = Arc::clone(&progress);
    let camera_stop = Arc::clone(&stop);
    let (tx, rx) = mpsc::sync_channel(1);
    let camera = std::thread::spawn(move || {
        freenect::stream_bridge(
            &camera_stop,
            hd,
            |frame, photo| {
                // Keep USB transfers moving when the pipe consumer falls behind.
                let _ = tx.try_send((frame, photo));
            },
            |phase| {
                let now = Instant::now();
                *camera_progress.lock().unwrap() = match phase {
                    UsbPhase::Reading => CameraProgress::ReadingUsb(now),
                    UsbPhase::Processing => CameraProgress::ProcessingFrames(now),
                };
            },
            |error| *camera_progress.lock().unwrap() = CameraProgress::Failed(error.to_owned()),
        )
    });
    let result = loop {
        let message = rx.recv_timeout(Duration::from_millis(50));
        if stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        let failure = progress
            .lock()
            .unwrap()
            .failure(Instant::now())
            .map(str::to_owned);
        if let Some(error) = failure {
            let _ = write_camera_error(&mut output, &error);
            break Err(error);
        }
        match message {
            Ok((frame, photo)) => {
                if let Err(error) = write_frame(&mut output, frame, photo, hd) {
                    break if error.kind() == io::ErrorKind::BrokenPipe {
                        Ok(())
                    } else {
                        Err(error.to_string())
                    };
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    };
    stop.store(true, Ordering::Relaxed);
    drop(rx);
    let camera_result = camera
        .join()
        .map_err(|_| "Windows camera worker crashed.".to_owned())
        .and_then(|result| result);
    result.and(camera_result)
}

mod client {
    use super::*;
    #[cfg(target_os = "linux")]
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    };
    use std::time::{Duration, Instant};

    #[cfg(target_os = "linux")]
    pub fn enabled() -> bool {
        std::env::var_os("KINECTIC_WINDOWS_EXE").is_some()
    }

    #[cfg(windows)]
    fn command() -> Result<Command, String> {
        use std::os::windows::process::CommandExt;
        let mut process = Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
        process.creation_flags(0x08000000); // CREATE_NO_WINDOW
        Ok(process)
    }

    #[cfg(target_os = "linux")]
    fn command() -> Result<Command, String> {
        let executable = std::env::var_os("KINECTIC_WINDOWS_EXE")
            .map(PathBuf::from)
            .ok_or("KINECTIC_WINDOWS_EXE is unset.")?;
        if !executable.is_absolute()
            || !executable.is_file()
            || !executable
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        {
            return Err(
                "KINECTIC_WINDOWS_EXE must name an existing absolute WSL path to kinectic.exe."
                    .into(),
            );
        }
        Ok(Command::new(executable))
    }

    struct Session(Child);

    impl Drop for Session {
        fn drop(&mut self) {
            // EOF on stdin asks the Windows side to stop USB and release it.
            drop(self.0.stdin.take());
            let deadline = Instant::now() + Duration::from_secs(2);
            while matches!(self.0.try_wait(), Ok(None)) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            if matches!(self.0.try_wait(), Ok(None)) {
                let _ = self.0.kill();
            }
            let _ = self.0.wait();
        }
    }

    pub fn stream(
        stop: &AtomicBool,
        hd: bool,
        mut emit: impl FnMut(Frame, Photo),
    ) -> Result<(), String> {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        let mut command = command()?;
        command.arg("--bridge-stdio");
        if hd {
            command.arg("hd");
        }
        let mut session = Session(
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
                .map_err(|error| format!("Launch the Windows Kinect bridge: {error}"))?,
        );
        let mut stream =
            io::BufReader::with_capacity(1024 * 1024, session.0.stdout.take().unwrap());
        let (tx, rx) = mpsc::sync_channel(1);
        let reader = std::thread::spawn(move || {
            let mut magic = [0; MAGIC.len()];
            let hello = stream.read_exact(&mut magic).and_then(|()| {
                if &magic == MAGIC {
                    Ok(())
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Incompatible Windows Kinect bridge protocol",
                    ))
                }
            });
            if let Err(error) = hello {
                let _ = tx.send(Err(error));
                return;
            }
            loop {
                let frame = read_frame(&mut stream, hd);
                let end = frame.is_err();
                if tx.send(frame).is_err() || end {
                    break;
                }
            }
        });
        let mut last = Instant::now();
        let mut received = false;
        let result = loop {
            if stop.load(Ordering::Relaxed) {
                break Ok(());
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Ok((frame, photo))) => {
                    received=true;
                    emit(frame, photo);
                    last = Instant::now();
                }
                Ok(Err(error)) if error.kind() == io::ErrorKind::Other => break Err(error.to_string()),
                Ok(Err(error)) if error.kind() == io::ErrorKind::UnexpectedEof && !received => {
                    break Err("Windows camera worker exited before its first frame. Check that both binaries are from the same release and the Windows install includes the camera DLLs.".into());
                }
                Ok(Err(error)) => break Err(format!("Read Windows camera worker: {error}")),
                Err(mpsc::RecvTimeoutError::Timeout)
                    if last.elapsed() >= crate::freenect::FRAME_TIMEOUT + Duration::from_secs(if received {3} else {10}) =>
                {
                    break Err(
                        "Windows camera worker stopped responding. Close other camera apps and check the powered USB adapter.".into(),
                    )
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    break Err("The Windows Kinect bridge disconnected.".into())
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        };
        drop(rx);
        drop(session);
        let _ = reader.join();
        result
    }

    #[cfg(target_os = "linux")]
    pub fn tilt(degrees: Option<i32>) -> Result<f32, String> {
        let mut command = command()?;
        command.arg("--tilt");
        if let Some(degrees) = degrees {
            command.arg(degrees.to_string());
        }
        let output = command
            .output()
            .map_err(|error| format!("Launch Windows Kinect tilt: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "Windows Kinect tilt failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        let response = String::from_utf8_lossy(&output.stdout);
        response
            .trim()
            .strip_prefix("Tilt ")
            .and_then(|value| value.strip_suffix(" degrees"))
            .and_then(|value| value.parse::<f32>().ok())
            .filter(|angle| angle.is_finite() && angle.abs() <= 32.0)
            .ok_or_else(|| "Windows Kinect tilt returned an invalid response.".into())
    }
}

pub use client::stream;
#[cfg(target_os = "linux")]
pub use client::{enabled, tilt};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_watchdog_distinguishes_setup_usb_and_processing_stalls() {
        let start = Instant::now();
        let later = start + Duration::from_secs(3);
        assert!(CameraProgress::Starting(start).failure(later).is_none());
        assert!(CameraProgress::Starting(start)
            .failure(start + Duration::from_secs(12))
            .unwrap()
            .contains("USB setup"));
        assert!(CameraProgress::ReadingUsb(start)
            .failure(later)
            .unwrap()
            .contains("USB transfers"));
        assert!(CameraProgress::ProcessingFrames(start)
            .failure(later)
            .unwrap()
            .contains("processing frames"));
        assert!(CameraProgress::ReadingUsb(later).failure(later).is_none());
    }

    #[test]
    fn worker_relays_the_camera_error_before_the_watchdog_deadline() {
        let failure = CameraProgress::Failed("USB camera disconnected.".into());
        assert_eq!(
            failure.failure(Instant::now()),
            Some("USB camera disconnected.")
        );
    }

    #[test]
    fn camera_error_is_distinct_from_a_disconnected_pipe() {
        let mut wire = Vec::new();
        write_camera_error(&mut wire, "Kinect delivered no usable depth.").unwrap();
        let error = read_frame(&mut wire.as_slice(), true).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert_eq!(error.to_string(), "Kinect delivered no usable depth.");
        let error = read_frame(&mut &wire[..wire.len() - 1], true)
            .err()
            .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn frame_round_trip_in_both_modes() {
        for hd in [false, true] {
            let mut wire = Vec::new();
            let mut depth = vec![0; PIXELS];
            depth[17] = 1123;
            let frame = Frame {
                color_uv: vec![[123, 32768]; PIXELS],
                width: WIDTH,
                height: HEIGHT,
                depth: depth.clone(),
                rgb: vec![[5, 50, 240]; PIXELS],
                fx: 582.,
                fy: 583.,
                cx: 321.,
                cy: 240.,
            };
            let photo = vec![[128, 240, 5]; photo_size(hd)];
            write_frame(&mut wire, frame, photo.clone(), hd).unwrap();
            let (decoded, received) = read_frame(&mut wire.as_slice(), hd).unwrap();
            assert_eq!(decoded.depth, depth);
            assert_eq!(decoded.rgb[12], [5, 50, 240]);
            if hd {
                assert_eq!(decoded.color_uv[99], [123, 32768]);
            }
            assert_eq!(
                [decoded.fx, decoded.fy, decoded.cx, decoded.cy],
                [582., 583., 321., 240.]
            );
            assert_eq!(received, photo);
            assert!(read_frame(&mut &wire[..wire.len() - 1], hd).is_err());
        }
    }
}
