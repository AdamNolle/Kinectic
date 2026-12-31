//! Optional fixed-camera Super Resolution. Only the child process loads NGX.
use std::{
    io::{Read, Write},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub const WIDTH: usize = 1920;
pub const HEIGHT: usize = 1080;
pub const COUNT: usize = 8;
const FRAME: usize = WIDTH * HEIGHT;
const OUTPUT: usize = FRAME * 4 * 3;
const TIMEOUT: Duration = Duration::from_secs(60);

fn directory() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join("dlss"))
}

pub fn installed() -> bool {
    directory().is_some_and(|p| {
        p.join("kinectic_dlss.dll").is_file() && p.join("nvngx_dlss.dll").is_file()
    })
}

pub fn jitter(index: usize) -> [f32; 2] {
    [2, 3].map(|base| {
        let mut n = index + 1;
        let mut result = 0.;
        let mut scale = 1.;
        while n > 0 {
            scale /= base as f32;
            result += scale * (n % base) as f32;
            n /= base;
        }
        result - 0.5
    })
}

pub struct Frames {
    pub rgb: Vec<u8>,
    pub depth: Vec<f32>,
}

fn issue(error: impl std::fmt::Display) -> String {
    format!("DLSS export failed. {error} Try native 4K.")
}

impl Frames {
    pub fn new() -> Self {
        Self {
            rgb: vec![0; FRAME * 3 * COUNT],
            depth: vec![0.; FRAME * COUNT],
        }
    }

    pub fn resolve(self) -> Result<Vec<u8>, String> {
        let mut child = Command::new(std::env::current_exe().map_err(issue)?)
            .arg("--dlss-4k-worker")
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(issue)?;
        let mut input = child.stdin.take().unwrap();
        let mut output = child.stdout.take().unwrap();
        let exchange = std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
            input.write_all(&self.rgb)?;
            input.write_all(bytemuck::cast_slice(&self.depth))?;
            drop(input);
            let mut pixels = vec![0; OUTPUT];
            output.read_exact(&mut pixels)?;
            Ok(pixels)
        });
        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => break,
                Ok(Some(_)) => {
                    let mut reason = String::new();
                    let _ = child
                        .stderr
                        .take()
                        .unwrap()
                        .take(1024)
                        .read_to_string(&mut reason);
                    return Err(issue(reason.trim()));
                }
                Ok(None) if start.elapsed() < TIMEOUT => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                result => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(issue(result.err().map_or_else(
                        || "The worker timed out.".to_owned(),
                        |e| e.to_string(),
                    )));
                }
            }
        }
        exchange
            .join()
            .map_err(|_| issue("Worker interrupted."))?
            .map_err(issue)
    }
}

type Evaluate =
    unsafe extern "C" fn(*const u8, *const f32, u32, u32, u32, *mut u8, *mut u8, u32) -> i32;

pub fn worker() -> Result<(), String> {
    if !installed() {
        return Err("DLSS is not installed for this copy of Kinectic.".into());
    }
    let path = directory().unwrap().join("kinectic_dlss.dll");
    let mut frames = Frames::new();
    let mut input = std::io::stdin().lock();
    input.read_exact(&mut frames.rgb).map_err(issue)?;
    input
        .read_exact(bytemuck::cast_slice_mut(&mut frames.depth))
        .map_err(issue)?;
    if frames.depth.iter().any(|v| !(0.0..=1.0).contains(v)) {
        return Err("Invalid render depth.".into());
    }
    let mut error = [0u8; 512];
    let mut pixels = vec![0; OUTPUT];
    // The companion library has a fixed frame count and dimensions for this ABI.
    // All buffers remain allocated for the synchronous call.
    let status = unsafe {
        use libloading::os::windows::{
            Library, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
        };
        let dll = Library::load_with_flags(
            path,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
        .map_err(issue)?;
        let evaluate = dll.get::<Evaluate>(b"kinectic_dlss_4k").map_err(issue)?;
        evaluate(
            frames.rgb.as_ptr(),
            frames.depth.as_ptr(),
            WIDTH as u32,
            HEIGHT as u32,
            COUNT as u32,
            pixels.as_mut_ptr(),
            error.as_mut_ptr(),
            error.len() as u32,
        )
    };
    if status != 0 {
        let n = error.iter().position(|&v| v == 0).unwrap_or(error.len());
        return Err(String::from_utf8_lossy(&error[..n]).into_owned());
    }
    std::io::stdout().lock().write_all(&pixels).map_err(issue)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn eight_subpixel_views_match_the_bridge_sequence() {
        let samples: Vec<_> = (0..COUNT).map(jitter).collect();
        assert_eq!(samples[0][0], 0.);
        assert!((samples[0][1] + 1. / 6.).abs() < 1e-6);
        assert_eq!(samples[1][0], -0.25);
        for (i, s) in samples.iter().enumerate() {
            assert!(!samples[..i].contains(s));
            assert!(s.iter().all(|x| x.abs() < 0.5));
        }
    }
}
