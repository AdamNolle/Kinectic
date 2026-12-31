//! Xbox 360 RGB-D capture through user-mode libusb. The USB event loop only
//! checks packets and pairs complete frames. CPU decoding has its own worker.
mod control;
mod packets;
pub(crate) mod raw;
mod recovery;
mod sync;
mod usb;

use super::{
    has_metric_depth, unpack, Capture, Frame, StreamHealth, UsbPhase, HEIGHT, PACKED_BYTES, PIXELS,
    WIDTH,
};
use crate::hires;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

pub(crate) fn firmware_info() -> Result<String, String> {
    let camera = usb::Camera::open()?;
    let [depth, color] = camera.packet_sizes();
    let version = control::Control::default().version(&camera)?;
    Ok(format!("{version}\nActive USB packet capacity including headers: depth {depth} bytes, color {color} bytes."))
}
struct Registration {
    calibration: control::Calibration,
    lut: Vec<u16>,
    mapping: Vec<usize>,
    nearest: Vec<u16>,
}

impl Registration {
    fn new(calibration: control::Calibration) -> Self {
        let lut = (0..2048)
            .map(|value| calibration.metric_depth(value))
            .collect();
        Self {
            calibration,
            lut,
            mapping: vec![PIXELS; PIXELS],
            nearest: vec![0; PIXELS],
        }
    }

    fn register(&mut self, depth: Vec<u16>, pixels: &[[u8; 3]], hd: bool) -> Frame {
        self.nearest.fill(u16::MAX);
        for (idx, (&mm, target)) in depth.iter().zip(&mut self.mapping).enumerate() {
            *target = PIXELS;
            if mm == 0 {
                continue;
            }
            if let Some(i) = self
                .calibration
                .color_index(idx, mm)
                .filter(|&i| i < PIXELS)
            {
                *target = i;
                self.nearest[i] = self.nearest[i].min(mm);
            }
        }
        let mut rgb = vec![[0; 3]; PIXELS];
        let mut color_uv = if hd { vec![[0; 2]; PIXELS] } else { vec![] };
        for (idx, (&mm, &i)) in depth.iter().zip(&self.mapping).enumerate() {
            if i >= PIXELS || self.nearest[i] != mm {
                continue;
            }
            if hd {
                rgb[idx] = hires::sample_registered(pixels, i % WIDTH, i / WIDTH);
                if let Some([x, y]) = self.calibration.color_position(idx, mm) {
                    let uv = |v: f32, dim: usize| {
                        (((v + 0.5) / dim as f32).clamp(0., 1.) * 65535.).round() as u16
                    };
                    color_uv[idx] = [uv(x, WIDTH), uv(y, HEIGHT)];
                }
            } else {
                rgb[idx] = pixels[i];
            }
        }
        let focal = self.calibration.focal_length();
        Frame {
            depth,
            rgb,
            color_uv,
            width: WIDTH,
            height: HEIGHT,
            fx: focal,
            fy: focal,
            cx: 320.,
            cy: 240.,
        }
    }
}

struct Decoded {
    extra: Vec<Frame>,
    frame: Frame,
    photo: Vec<[u8; 3]>,
}

impl Registration {
    fn decode(&mut self, batch: sync::Batch, hd: bool) -> Option<Decoded> {
        let depth = unpack(&batch.depth, &self.lut);
        if !has_metric_depth(&depth) {
            return None;
        }
        let focal = self.calibration.focal_length();
        let extra = batch
            .before
            .into_iter()
            .filter_map(|bytes| {
                let depth = unpack(&bytes, &self.lut);
                has_metric_depth(&depth).then(|| Frame {
                    depth,
                    fx: focal,
                    fy: focal,
                    width: WIDTH,
                    height: HEIGHT,
                    cx: 320.,
                    cy: 240.,
                    rgb: Vec::new(),
                    color_uv: Vec::new(),
                })
            })
            .collect();
        let photo = if hd {
            hires::demosaic_complete(&batch.bayer)
        } else {
            hires::demosaic_standard(&batch.bayer)
        };
        let frame = self.register(depth, &photo, hd);
        Some(Decoded {
            extra,
            frame,
            photo,
        })
    }
}

pub(super) fn stream(
    stop: &AtomicBool,
    hd: bool,
    extra_depth: bool,
    emit: &mut impl FnMut(Frame, Vec<[u8; 3]>),
    observe: &mut impl FnMut(UsbPhase),
    report_failure: &mut impl FnMut(&str),
) -> Result<(), String> {
    use std::sync::mpsc::{self, TrySendError};
    let mut camera = usb::Camera::open()?;
    let mut protocol = control::Control::default();
    let calibration = protocol.calibration(&camera, hd)?;
    let mut registration = Registration::new(calibration);
    if stop.load(Ordering::Relaxed) {
        return Ok(());
    }
    let mut depth_stream = packets::Stream::depth();
    let mut video_stream = packets::Stream::bayer(hd);
    let mut capture = Capture::default();
    let mut timing = sync::Sync::default();
    let mut dropped = 0;
    let (submit, work) = mpsc::sync_channel(2);
    let (done, ready) = mpsc::sync_channel(2);
    let decoder = std::thread::Builder::new()
        .name("kinect-rgbd".into())
        .spawn(move || {
            for batch in work {
                if done.send(registration.decode(batch, hd)).is_err() {
                    break;
                }
            }
        })
        .map_err(|e| format!("Camera decoder: {e}"))?;
    camera.start_streams()?;
    let result = (|| {
        protocol.start(&camera, hd)?;
        let mut health = StreamHealth::new(Instant::now());
        let mut recovery = recovery::Recovery::default();
        while !stop.load(Ordering::Relaxed) {
            observe(UsbPhase::Reading);
            camera.poll(|endpoint, packet| match endpoint {
                usb::DEPTH_ENDPOINT => {
                    if let Some(pixels) = depth_stream.push(packet) {
                        capture.depth_frames += 1;
                        timing.depth(depth_stream.tick, pixels);
                    }
                }
                usb::VIDEO_ENDPOINT => {
                    if let Some(pixels) = video_stream.push(packet) {
                        capture.video_frames += 1;
                        timing.color(video_stream.tick, pixels);
                    }
                }
                _ => {}
            })?;
            observe(UsbPhase::Processing);
            if stop.load(Ordering::Relaxed) {
                break;
            }
            if recovery.check(
                &mut camera,
                &mut protocol,
                &mut depth_stream,
                &mut video_stream,
            )? {
                timing.reset_history();
                continue;
            }
            if let Some(batch) = timing.take(extra_depth) {
                match submit.try_send(batch) {
                    Err(TrySendError::Disconnected(_)) => {
                        return Err("Camera decoder stopped.".into())
                    }
                    Err(TrySendError::Full(_)) => dropped += 1,
                    Ok(()) => {}
                }
            }
            for pair in ready.try_iter() {
                health.observe_pair(Instant::now(), pair.is_some());
                if let Some(pair) = pair {
                    for frame in pair.extra {
                        emit(frame, Vec::new());
                    }
                    emit(pair.frame, pair.photo);
                }
            }
            if let Some(message) = health.failure(Instant::now(), &capture) {
                return Err(format!(
                    "{message} {} {}",
                    stats(&depth_stream, &video_stream),
                    timing.stats()
                ));
            }
        }
        Ok(())
    })();
    if let Err(error) = &result {
        report_failure(error);
    }
    drop(submit);
    drop(ready);
    if std::env::var_os("KINECTIC_USB_STATS").is_some() {
        eprintln!(
            "Native camera 045e:{:04x}. {} {}, {} decode overruns.",
            camera.product_id(),
            stats(&depth_stream, &video_stream),
            timing.stats(),
            dropped
        );
    }
    let stopped = if result.as_ref().is_err_and(|error| super::usb_absent(error)) {
        Ok(())
    } else {
        protocol.stop(&camera)
    };
    let drained = camera.stop_streams();
    let decoded = decoder
        .join()
        .map_err(|_| "Camera decoder stopped unexpectedly.".to_string());
    result.and(stopped).and(drained).and(decoded)
}
fn stats(d: &packets::Stream, v: &packets::Stream) -> String {
    format!(
        "Depth / RGB packets {} / {}, complete {} / {}, broken {} / {} ({} / {} before first complete frame), last payload totals {} / {}, rates {:.2} / {:.2} Hz.",
        d.packets,v.packets,d.frames,v.frames,d.damaged,v.damaged,
        d.startup_damage,v.startup_damage,d.last_end,v.last_end,d.fps(),v.fps()
    )
}
