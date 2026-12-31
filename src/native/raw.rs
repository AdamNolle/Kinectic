//! Lossless, append-only Kinect v1 capture. The USB reader never waits on
//! the filesystem. See docs/scanning.md for the byte layout.
use super::{control, packets, sync, usb, Registration, PACKED_BYTES};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};
const MAGIC: &[u8; 8] = b"KINRAW01";
const LIMIT: u64 = 4_000_000_000;
const DEPTH: u8 = usb::DEPTH_ENDPOINT;
const BAYER: u8 = usb::VIDEO_ENDPOINT;
struct Sample {
    endpoint: u8,
    tick: u32,
    pixels: Vec<u8>,
}

fn length(endpoint: u8) -> io::Result<usize> {
    match endpoint {
        DEPTH => Ok(PACKED_BYTES),
        BAYER => Ok(packets::HD_PIXELS),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Unknown raw stream.",
        )),
    }
}
fn checksum(header: &[u8], bytes: &[u8]) -> u32 {
    let mut hash = crc32fast::Hasher::new();
    hash.update(header);
    hash.update(bytes);
    hash.finalize()
}
fn write_header(out: &mut impl Write, cal: &[u8; 140]) -> io::Result<()> {
    out.write_all(MAGIC)?;
    out.write_all(cal)?;
    out.write_all(&crc32fast::hash(cal).to_le_bytes())
}
fn read_header(input: &mut impl Read) -> io::Result<[u8; 140]> {
    let mut magic = [0; 8];
    let mut cal = [0; 140];
    let mut crc = [0; 4];
    input.read_exact(&mut magic)?;
    input.read_exact(&mut cal)?;
    input.read_exact(&mut crc)?;
    if &magic != MAGIC || crc32fast::hash(&cal) != u32::from_le_bytes(crc) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid sensor archive or calibration checksum.",
        ));
    }
    Ok(cal)
}
impl Sample {
    fn write(&self, out: &mut impl Write) -> io::Result<()> {
        if self.pixels.len() != length(self.endpoint)? {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Incomplete exposure.",
            ));
        }
        let mut h = [0u8; 8];
        h[0] = self.endpoint;
        h[4..].copy_from_slice(&self.tick.to_le_bytes());
        out.write_all(&h)?;
        out.write_all(&checksum(&h, &self.pixels).to_le_bytes())?;
        out.write_all(&self.pixels)
    }
    fn read(input: &mut impl Read) -> io::Result<Option<Self>> {
        let mut h = [0; 8];
        if input.read(&mut h[..1])? == 0 {
            return Ok(None);
        }
        input.read_exact(&mut h[1..])?;
        let mut crc = [0; 4];
        input.read_exact(&mut crc)?;
        let mut pixels = vec![0; length(h[0])?];
        input.read_exact(&mut pixels)?;
        if h[1..4] != [0; 3] || checksum(&h, &pixels) != u32::from_le_bytes(crc) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Raw exposure checksum failed.",
            ));
        }
        Ok(Some(Self {
            endpoint: h[0],
            tick: u32::from_le_bytes(h[4..].try_into().unwrap()),
            pixels,
        }))
    }
}

pub(crate) fn record(seconds: u64, path: Option<&Path>) -> Result<(), String> {
    record_until(seconds, path, &std::sync::atomic::AtomicBool::new(false))
}
pub(crate) fn record_until(
    seconds: u64,
    path: Option<&Path>,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<(), String> {
    if !(1..=120).contains(&seconds) {
        return Err("Use a duration from 1 to 120 seconds.".into());
    }
    if path.is_some_and(Path::exists) {
        return Err("Choose a new sensor file.".into());
    }
    let mut camera = usb::Camera::open()?;
    let mut control = control::Control::default();
    let optics = control.calibration(&camera, true)?;
    let file = if let Some(path) = path {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        Some(
            options
                .open(path)
                .map_err(|e| format!("Create sensor file: {e}"))?,
        )
    } else {
        None
    };
    // Run the same bounded writer and CRC path for the in-memory check.
    let mut out: Box<dyn Write + Send> = match file.as_ref() {
        Some(f) => Box::new(f.try_clone().map_err(|e| e.to_string())?),
        None => Box::new(io::sink()),
    };
    write_header(&mut out, optics.optical_data()).map_err(|e| e.to_string())?;
    let (tx, rx) = mpsc::sync_channel::<Sample>(32);
    let writer = std::thread::Builder::new()
        .name("sensor-originals".into())
        .spawn(move || -> io::Result<u64> {
            let mut bytes = 152;
            let mut output = BufWriter::with_capacity(2 * 1024 * 1024, out);
            for exposure in rx {
                bytes += 12 + exposure.pixels.len() as u64;
                if bytes > LIMIT {
                    return Err(io::Error::other("4 GB sensor recording limit reached."));
                }
                exposure.write(&mut output)?;
            }
            output.flush()?;
            if let Some(file) = file {
                file.sync_all()?;
            }
            Ok(bytes)
        })
        .map_err(|e| e.to_string())?;
    let mut depth = packets::Stream::depth();
    let mut color = packets::Stream::bayer(true);
    camera.start_streams()?;
    let result = (|| -> Result<Duration, String> {
        control.start(&camera, true)?;
        let start = Instant::now();
        let mut first = None;
        let mut recovery = super::recovery::Recovery::default();
        while first
            .is_none_or(|time| Instant::now().duration_since(time) < Duration::from_secs(seconds))
        {
            if stop.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            let mut overflow = false;
            camera.poll(|endpoint, packet| {
                let stream = match endpoint {
                    DEPTH => &mut depth,
                    BAYER => &mut color,
                    _ => return,
                };
                if let Some(pixels) = stream.push(packet) {
                    let sample = Sample {
                        endpoint,
                        tick: stream.tick,
                        pixels,
                    };
                    if tx.try_send(sample).is_err() {
                        overflow = true;
                    }
                }
            })?;
            if overflow {
                return Err("Writer fell behind. Stopped to preserve the recorded prefix.".into());
            }
            recovery.check(&mut camera, &mut control, &mut depth, &mut color)?;
            let now = Instant::now();
            if depth.frames > 0 && color.frames > 0 {
                first.get_or_insert(now);
            }
            if [depth.latest, color.latest]
                .iter()
                .any(|t| now.duration_since(t.unwrap_or(start)) > Duration::from_secs(5))
            {
                return Err("Sensor stopped delivering complete raw frames.".into());
            }
        }
        Ok(start.elapsed())
    })();
    drop(tx);
    let stopped = control.stop(&camera);
    let drained = camera.stop_streams();
    let bytes = writer
        .join()
        .map_err(|_| "Sensor writer stopped.")?
        .map_err(|e| format!("Sensor writer: {e}"))?;
    let elapsed = result?;
    stopped.and(drained)?;
    println!(
        "{} {:.1} MB at {:.1} MB/s. {}",
        if path.is_some() {
            "Saved"
        } else {
            "Verified in memory"
        },
        bytes as f64 / 1e6,
        bytes as f64 / 1e6 / elapsed.as_secs_f64(),
        super::stats(&depth, &color)
    );
    Ok(())
}

fn open(path: &Path) -> Result<(impl Read, control::Calibration), String> {
    let mut input = BufReader::new(crate::replay::regular_file(path, LIMIT)?.take(LIMIT));
    let cal = read_header(&mut input).map_err(|e| e.to_string())?;
    Ok((input, control::Calibration::from_optical_data(&cal)?))
}

pub(crate) fn photo(path: &Path, index: usize, dest: &Path) -> Result<(), String> {
    if index == 0 {
        return Err("Photo numbers start at 1.".into());
    }
    let (mut input, _) = open(path)?;
    let mut number = 0;
    while let Some(sample) = Sample::read(&mut input).map_err(|e| e.to_string())? {
        if sample.endpoint != BAYER {
            continue;
        }
        number += 1;
        if number == index {
            let pixels = crate::hires::demosaic_complete(&sample.pixels);
            return crate::photos::write_png(
                dest,
                [1280, 960],
                png::ColorType::Rgb,
                png::BitDepth::Eight,
                bytemuck::cast_slice(&pixels),
            );
        }
    }
    Err(format!("Recording contains {number} complete photos."))
}

pub(crate) fn develop(path: &Path, dest: &Path, voxel: f32) -> Result<(), String> {
    if !voxel.is_finite() || !(2.0..=40.).contains(&voxel) {
        return Err("Use a room voxel size from 2 to 40 mm.".into());
    }
    if dest.exists() {
        return Err("Choose a new room folder.".into());
    }
    let (mut input, cal) = open(path)?;
    let mut registration = Registration::new(cal);
    let mut timing = sync::Sync::default();
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let stage = tempfile::tempdir_in(parent).map_err(|e| e.to_string())?;
    let mut room = crate::sections::Room::start(Some(stage.path().into()));
    let mut config = crate::preset("room")?;
    config.voxel = voxel;
    let mut volume = crate::fusion::Fusion::new(voxel);
    let mut accepted = 0;
    let mut skipped: usize = 0;
    let mut previous = None;
    let mut anchored = false;
    let mut interrupted = false;
    loop {
        let sample = match Sample::read(&mut input) {
            Ok(Some(s)) => s,
            Ok(None) => break,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                interrupted = true;
                break;
            }
            Err(e) => return Err(e.to_string()),
        };
        match sample.endpoint {
            DEPTH => timing.depth(sample.tick, sample.pixels),
            BAYER => timing.color(sample.tick, sample.pixels),
            _ => unreachable!(),
        }
        let Some(batch) = timing.take(true) else {
            continue;
        };
        let Some(pair) = registration.decode(batch, true) else {
            skipped += 1;
            anchored = false;
            continue;
        };
        if anchored {
            for auxiliary in pair.extra {
                if volume
                    .integrate(&auxiliary, config.near, config.far)
                    .is_err()
                {
                    skipped += 1;
                    break;
                }
                accepted += 1;
            }
        }
        if crate::capture::ColorReference::track(
            previous.as_ref(),
            &mut volume,
            &pair.frame,
            config,
        )
        .is_ok()
            || (previous.is_some() && room.resume(&mut volume, &pair.frame, config))
        {
            room.tracked();
            accepted += 1;
            previous = Some(crate::capture::ColorReference::new(
                std::sync::Arc::new(pair.frame),
                &volume,
            ));
            anchored = true;
        } else {
            anchored = false;
            skipped += 1;
        }
    }
    let settled = room.settle(&mut volume);
    accepted += settled;
    skipped = skipped.saturating_sub(settled);
    let mut model = volume.model();
    let paths = room.finish(&mut model);
    if let Some(error) = room.error {
        return Err(error);
    }
    if paths.is_empty() {
        if model.indices.is_empty() {
            return Err("No tracked room surfaces in this recording.".into());
        }
        crate::export::save_new(&stage.path().join("Room-001.ply"), &model)
            .map_err(|e| e.to_string())?;
    }
    crate::cad::publish_new_directory(stage.path(), dest).map_err(|e| e.to_string())?;
    println!(
        "Fused {accepted} observations into {} sections, {skipped} rejected. {}.",
        paths.len().max(1),
        timing.stats()
    );
    if interrupted {
        eprintln!("Recovered the complete prefix. The final sample was cut short.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn calibration() -> [u8; 140] {
        let mut cal = [0; 140];
        for (i, v) in [7.5f32, 2.5, 120., 0.1042].into_iter().enumerate() {
            cal[6 + i * 4..10 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
        cal[22..24].copy_from_slice(&200u16.to_le_bytes());
        cal
    }
    #[test]
    fn sensor_data_round_trip_preserves_native_payload_and_rejects_bit_errors() {
        let cal = calibration();
        let optics = control::Calibration::from_optical_data(&cal).unwrap();
        assert_eq!(optics.optical_data(), &cal);
        let mut header = vec![];
        write_header(&mut header, &cal).unwrap();
        assert_eq!(header.len(), 152);
        assert_eq!(read_header(&mut &header[..]).unwrap(), cal);
        header[22] ^= 1;
        assert!(read_header(&mut &header[..]).is_err());
        for endpoint in [DEPTH, BAYER] {
            let s = Sample {
                endpoint,
                tick: u32::MAX - 3,
                pixels: (0..length(endpoint).unwrap()).map(|n| n as u8).collect(),
            };
            let mut b = vec![];
            s.write(&mut b).unwrap();
            let mut input = &b[..];
            let decoded = Sample::read(&mut input).unwrap().unwrap();
            assert_eq!(decoded.tick, s.tick);
            assert_eq!(decoded.pixels, s.pixels);
            assert!(Sample::read(&mut input).unwrap().is_none());
            assert!(Sample::read(&mut &b[..100]).is_err());
            b[40000] ^= 1;
            assert!(Sample::read(&mut &b[..]).is_err());
        }
    }

    #[test]
    fn recovers_a_complete_surface_and_photo_before_a_cut_short_record() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("original.kraw");
        let mesh = folder.path().join("meshes");
        let png = folder.path().join("first.png");
        let mut archive = vec![];
        write_header(&mut archive, &calibration()).unwrap();
        let mut pack = 0u128;
        for _ in 0..8 {
            pack = (pack << 11) | 850;
        }
        let bytes = pack.to_be_bytes();
        Sample {
            endpoint: DEPTH,
            tick: 500,
            pixels: bytes[5..].repeat(PACKED_BYTES / 11),
        }
        .write(&mut archive)
        .unwrap();
        Sample {
            endpoint: BAYER,
            tick: 500,
            pixels: vec![90; packets::HD_PIXELS],
        }
        .write(&mut archive)
        .unwrap();
        archive.extend_from_slice(&[DEPTH, 0, 0]);
        std::fs::write(&path, &archive).unwrap();
        photo(&path, 1, &png).unwrap();
        assert!(photo(&path, 1, &png).is_err());
        assert!(photo(&path, 0, &png).is_err());
        develop(&path, &mesh, 12.).unwrap();
        assert!(develop(&path, &mesh, 12.).is_err());
        let room = crate::export::load(&mesh.join("Room-001.ply")).unwrap();
        assert!(!room.indices.is_empty());
        // At code 850 and constant shift 200 the IR offset is
        // 12.125 * 0.1042 mm. The synthetic plane quantizes to 1443 mm.
        assert!(room
            .vertices
            .iter()
            .all(|v| (v.position[2] + 1.443).abs() < 0.002));
    }
}
