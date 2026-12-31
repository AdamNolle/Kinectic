// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2010–2011 individual OpenKinect contributors.
// The host protocol and register sequences are adapted from libfreenect
// flags.c and cameras.c. See control/NOTICE and control/APACHE20.

mod calibration;

use super::usb::Camera;
pub(super) use calibration::Calibration;
use std::time::{Duration, Instant};

const HEADER_BYTES: usize = 8;
const REPLY_BYTES: usize = 512;
const GET_FIXED_PARAMETERS: u16 = 0x04;
const GET_ALGORITHM_PARAMETERS: u16 = 0x16;
const WRITE_REGISTER: u16 = 0x03;
const RGB_STREAM: u16 = 0x05;
const DEPTH_STREAM: u16 = 0x06;
const UNSUPPORTED_MODE: u16 = 0x0005;

pub(super) trait ControlIo {
    fn send(&self, data: &[u8]) -> Result<usize, String>;
    fn receive(&self, data: &mut [u8]) -> Result<usize, String>;
}

impl ControlIo for Camera {
    fn send(&self, data: &[u8]) -> Result<usize, String> {
        self.control_out(0x40, 0, 0, 0, data)
    }

    fn receive(&self, data: &mut [u8]) -> Result<usize, String> {
        self.control_in(0xc0, 0, 0, 0, data)
    }
}

struct Reply {
    buffer: [u8; REPLY_BYTES],
    size: usize,
}

impl Reply {
    fn data(&self) -> &[u8] {
        &self.buffer[HEADER_BYTES + 2..self.size]
    }

    fn status(&self) -> u16 {
        word(&self.buffer, HEADER_BYTES)
    }

    fn check_status(&self, opcode: u16) -> Result<(), String> {
        let status = self.status();
        if status != 0 {
            return Err(format!(
                "camera rejected opcode {opcode:#04x} with status {status:#06x}"
            ));
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Control {
    next_tag: u16,
}

// The PrimeSense host protocol's GetVersion response starts with a
// big-endian major/minor word, followed by little-endian build and chip IDs.
// Source: SensorKinect XnHostProtocolGetVersion, referenced in docs/freenect.md.
fn describe_version(data: &[u8]) -> Result<String, String> {
    if data.len() < 12 {
        return Err("Short Kinect firmware version reply.".into());
    }
    let (major, minor) = (data[1], data[0]);
    let build = word(data, 2);
    let chip = u32::from_le_bytes(data[4..8].try_into().unwrap());
    let fpga = word(data, 8);
    let system = word(data, 10);
    let version = if major >= 5 {
        format!("{build:x}")
    } else {
        build.to_string()
    };
    Ok(format!("Camera firmware {major}.{minor}.{version} (build word 0x{build:04x}), chip 0x{chip:08x}, FPGA 0x{fpga:04x}, system 0x{system:04x}."))
}

#[test]
fn parses_version_reply_without_confusing_usb_revision() {
    assert!(describe_version(&[0; 11]).is_err());
    let info = describe_version(&[3, 5, 0x28, 0, 0x20, 0x10, 0, 0, 3, 0, 4, 0]).unwrap();
    assert!(info.contains("5.3.28 "));
    assert!(info.contains("chip 0x00001020"));
}

impl Control {
    pub(super) fn version(&mut self, camera: &impl ControlIo) -> Result<String, String> {
        let version = self.command(camera, 0, &[])?;
        describe_version(version.data())
    }

    pub(super) fn calibration(
        &mut self,
        camera: &impl ControlIo,
        hd: bool,
    ) -> Result<Calibration, String> {
        // libfreenect reads padding before selecting the default 640×480 mode.
        let padding = self.algorithm(camera, 0x41, 0, 0)?;
        let fixed = self.command(camera, GET_FIXED_PARAMETERS, &[0; 5])?;
        let medium = self.algorithm(camera, 0x40, 1, 30)?;
        let shift = self.algorithm(camera, 0, 1, 30)?;
        // The factory high-mode table is requested at its 10 fps nominal mode.
        // The register still takes 15 when starting high-resolution Bayer.
        let coefficients = if hd {
            let high = self.exchange(camera, GET_ALGORITHM_PARAMETERS, &[0x40, 0, 2, 10, 0])?;
            if high.status() == UNSUPPORTED_MODE {
                // The 1473 rejects this query. libfreenect keeps the VGA
                // coefficients from camera initialization in that case.
                medium
            } else {
                high.check_status(GET_ALGORITHM_PARAMETERS)?;
                high
            }
        } else {
            medium
        };
        Calibration::from_factory(
            padding.data(),
            fixed.data(),
            shift.data(),
            coefficients.data(),
        )
    }

    pub(super) fn start(&mut self, camera: &impl ControlIo, hd: bool) -> Result<(), String> {
        let (resolution, fps) = if hd { (2, 15) } else { (1, 30) };
        let registers = [
            (0x105, 0), // Disable projector auto-cycle.
            (DEPTH_STREAM, 0),
            (0x12, 3), // Packed 11-bit depth.
            (0x13, 1), // VGA depth.
            (0x14, 30),
            (DEPTH_STREAM, 2),
            (0x17, 0), // Disable depth mirror.
            (0x0c, 0), // Bayer color.
            (0x0d, resolution),
            (0x0e, fps),
            (RGB_STREAM, 1),
            (0x47, 0), // Disable color mirror.
        ];
        for (register, value) in registers {
            if let Err(error) = self.write_register(camera, register, value) {
                let _ = self.stop(camera);
                return Err(error);
            }
        }
        Ok(())
    }

    pub(super) fn set_stream(
        &mut self,
        camera: &impl ControlIo,
        endpoint: u8,
        enabled: bool,
    ) -> Result<(), String> {
        let (register, value) = match endpoint {
            super::usb::VIDEO_ENDPOINT => (RGB_STREAM, 1),
            super::usb::DEPTH_ENDPOINT => (DEPTH_STREAM, 2),
            _ => return Err("Unknown camera stream.".into()),
        };
        self.write_register(camera, register, if enabled { value } else { 0 })
    }

    pub(super) fn stop(&mut self, camera: &impl ControlIo) -> Result<(), String> {
        let video = self.write_register(camera, RGB_STREAM, 0);
        let depth = self.write_register(camera, DEPTH_STREAM, 0);
        video.and(depth)
    }

    fn write_register(
        &mut self,
        camera: &impl ControlIo,
        register: u16,
        value: u16,
    ) -> Result<(), String> {
        let error_context = |error| format!("Kinect register {register:#06x}: {error}");
        let reply = self
            .command(camera, WRITE_REGISTER, &[register, value])
            .map_err(error_context)?;
        if !reply.data().is_empty() {
            return Err(error_context("unexpected register reply length".into()));
        }
        Ok(())
    }

    fn algorithm(
        &mut self,
        camera: &impl ControlIo,
        parameter: u16,
        mode: u16,
        fps: u16,
    ) -> Result<Reply, String> {
        self.command(
            camera,
            GET_ALGORITHM_PARAMETERS,
            &[parameter, 0, mode, fps, 0],
        )
        .map_err(|error| format!("Kinect factory parameter {parameter:#04x}: {error}"))
    }

    fn command(
        &mut self,
        camera: &impl ControlIo,
        opcode: u16,
        words: &[u16],
    ) -> Result<Reply, String> {
        let reply = self.exchange(camera, opcode, words)?;
        reply.check_status(opcode)?;
        Ok(reply)
    }

    fn exchange(
        &mut self,
        camera: &impl ControlIo,
        opcode: u16,
        words: &[u16],
    ) -> Result<Reply, String> {
        let tag = self.next_tag;
        let mut request = [0; HEADER_BYTES + 10];
        request[..2].copy_from_slice(b"GM");
        for (bytes, word) in request[2..].as_chunks_mut::<2>().0.iter_mut().zip(
            [words.len() as u16, opcode, tag]
                .into_iter()
                .chain(words.iter().copied()),
        ) {
            bytes.copy_from_slice(&word.to_le_bytes());
        }
        let request = &request[..HEADER_BYTES + words.len() * 2];
        if camera.send(request)? != request.len() {
            return Err("short camera command transfer".into());
        }
        self.next_tag = self.next_tag.wrapping_add(1);

        let deadline = Instant::now() + Duration::from_millis(500);
        let mut buffer = [0; REPLY_BYTES];
        let size = loop {
            match camera.receive(&mut buffer)? {
                0 | REPLY_BYTES => {
                    if Instant::now() >= deadline {
                        return Err(format!("camera reply timed out for opcode {opcode:#04x}"));
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                size => break size,
            }
        };
        validate_reply(&buffer, size, opcode, tag)?;
        Ok(Reply { buffer, size })
    }
}

fn word(buffer: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([buffer[offset], buffer[offset + 1]])
}

fn validate_reply(
    buffer: &[u8; REPLY_BYTES],
    size: usize,
    opcode: u16,
    tag: u16,
) -> Result<(), String> {
    if !(HEADER_BYTES + 2..REPLY_BYTES).contains(&size)
        || !size.is_multiple_of(2)
        || &buffer[..2] != b"RB"
        || usize::from(word(buffer, 2)) * 2 != size - HEADER_BYTES
        || word(buffer, 4) != opcode
        || word(buffer, 6) != tag
    {
        return Err(format!(
            "invalid camera reply for opcode {opcode:#04x} (tag {tag}, {size} bytes)"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[derive(Default)]
    struct CameraFixture {
        requests: RefCell<Vec<Vec<u8>>>,
        warmup_reads: Cell<usize>,
        failed_register: Option<u16>,
        hd_status: u16,
    }

    impl ControlIo for CameraFixture {
        fn send(&self, data: &[u8]) -> Result<usize, String> {
            self.requests.borrow_mut().push(data.to_vec());
            Ok(data.len())
        }

        fn receive(&self, buffer: &mut [u8]) -> Result<usize, String> {
            let remaining = self.warmup_reads.get();
            if remaining > 0 {
                self.warmup_reads.set(remaining - 1);
                return Ok(if remaining == 1 { REPLY_BYTES } else { 0 });
            }
            let commands = self.requests.borrow();
            let request = commands.last().unwrap();
            let opcode = word(request, 4);
            let mut size = 2;
            buffer[..2].copy_from_slice(b"RB");
            buffer[4..8].copy_from_slice(&request[4..8]);
            if opcode == GET_FIXED_PARAMETERS {
                size = 334;
                for (offset, value) in [7.5_f32, 2.5, 120., 0.1042].into_iter().enumerate() {
                    let start = HEADER_BYTES + 94 + offset * 4;
                    buffer[start..start + 4].copy_from_slice(&value.to_le_bytes());
                }
            } else if opcode == GET_ALGORITHM_PARAMETERS {
                size = match word(request, 8) {
                    0x41 => 8,
                    0x40 if word(request, 12) == 2 && self.hd_status != 0 => {
                        buffer[8..10].copy_from_slice(&self.hd_status.to_le_bytes());
                        2
                    }
                    0x40 => 118,
                    0 => {
                        buffer[10..12].copy_from_slice(&200_u16.to_le_bytes());
                        4
                    }
                    _ => unreachable!(),
                };
            } else if self.failed_register == Some(word(request, 8)) {
                buffer[8] = 4;
            }
            buffer[2..4].copy_from_slice(&((size / 2) as u16).to_le_bytes());
            Ok(HEADER_BYTES + size)
        }
    }

    #[test]
    fn factory_requests_match_the_mode_and_retry_busy_replies() {
        let camera = CameraFixture {
            warmup_reads: Cell::new(3),
            ..CameraFixture::default()
        };
        let calibration = Control::default().calibration(&camera, true).unwrap();
        assert!((calibration.focal_length() - 575.816).abs() < 0.03);
        assert_eq!(calibration.metric_depth(800), 1193);
        let commands = camera.requests.borrow();
        assert_eq!(commands.len(), 5);
        assert_eq!(
            &commands[0][..],
            b"GM\x05\0\x16\0\0\0\x41\0\0\0\0\0\0\0\0\0"
        );
        assert_eq!(word(&commands[1], 4), GET_FIXED_PARAMETERS);
        assert_eq!([word(&commands[2], 12), word(&commands[2], 14)], [1, 30]);
        assert_eq!([word(&commands[4], 12), word(&commands[4], 14)], [2, 10]);
        for (index, command) in commands.iter().enumerate() {
            assert_eq!(word(command, 6), index as u16);
        }
    }

    #[test]
    fn uses_vga_distortion_when_the_1473_rejects_the_hd_factory_query() {
        let camera = CameraFixture {
            hd_status: UNSUPPORTED_MODE,
            ..CameraFixture::default()
        };
        let calibration = Control::default().calibration(&camera, true).unwrap();
        assert_eq!(calibration.color_position(0, 1200), Some([1.375, 1.]));
        let camera = CameraFixture {
            hd_status: 4,
            ..CameraFixture::default()
        };
        assert!(Control::default().calibration(&camera, true).is_err());
    }

    #[test]
    fn register_sequences_start_both_modes_and_stop_after_a_failure() {
        for (hd, expected) in [(false, [(13, 1), (14, 30)]), (true, [(13, 2), (14, 15)])] {
            let camera = CameraFixture::default();
            let mut control = Control::default();
            control.start(&camera, hd).unwrap();
            control.stop(&camera).unwrap();
            let actual: Vec<_> = camera
                .requests
                .borrow()
                .iter()
                .map(|command| (word(command, 8), word(command, 10)))
                .collect();
            assert_eq!(&actual[8..10], &expected);
            assert_eq!(actual[5], (DEPTH_STREAM, 2));
            assert_eq!(actual[10], (RGB_STREAM, 1));
            assert_eq!(&actual[12..], &[(RGB_STREAM, 0), (DEPTH_STREAM, 0)]);
        }
        let camera = CameraFixture {
            failed_register: Some(0x0e),
            ..CameraFixture::default()
        };
        assert!(Control::default().start(&camera, false).is_err());
        let commands = camera.requests.borrow();
        assert_eq!(word(&commands[commands.len() - 2], 8), RGB_STREAM);
        assert_eq!(word(&commands[commands.len() - 1], 8), DEPTH_STREAM);
    }

    #[test]
    fn rejects_malformed_or_unrelated_replies() {
        let mut buffer = [0; REPLY_BYTES];
        buffer[..10].copy_from_slice(b"RB\x01\0\x16\0\x12\0\0\0");
        assert!(validate_reply(&buffer, 10, 0x16, 0x12).is_ok());
        assert!(validate_reply(&buffer, 9, 0x16, 0x12).is_err());
        assert!(validate_reply(&buffer, 10, 0x16, 0x13).is_err());
        buffer[2] = 2;
        assert!(validate_reply(&buffer, 10, 0x16, 0x12).is_err());
        buffer[2] = 1;
        buffer[8] = 1;
        assert!(Reply { buffer, size: 10 }.check_status(0x16).is_err());
    }
}
