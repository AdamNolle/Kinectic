//! Recover failed isochronous transfers without throwing away the camera
//! handle or the accumulated room. The outer watchdog owns whole-device loss.
use super::{
    control::Control,
    packets::Stream,
    usb::{Camera, DEPTH_ENDPOINT, VIDEO_ENDPOINT},
};
use std::time::{Duration, Instant};
const STALE: Duration = Duration::from_millis(360);
const ACTIVE: Duration = Duration::from_millis(145);
const ATTEMPT: Duration = Duration::from_millis(950);

#[derive(Default)]
pub(super) struct Recovery {
    pending: Option<(u8, Instant)>,
    last_restart: [Option<Instant>; 2],
}

impl Recovery {
    fn action(
        &mut self,
        now: Instant,
        depth: Option<Instant>,
        color: Option<Instant>,
    ) -> Result<Option<u8>, String> {
        let (Some(d), Some(c)) = (depth, color) else {
            return Ok(None);
        };
        if let Some((endpoint, start)) = self.pending {
            let last = if endpoint == DEPTH_ENDPOINT {
                d.min(c)
            } else {
                c
            };
            if last > start {
                self.pending = None;
            } else if now.duration_since(start) > ATTEMPT {
                return Err(format!(
                    "Kinect pipe {endpoint:#04x} did not recover. Reopen the camera."
                ));
            } else {
                return Ok(None);
            }
        }
        let stale = if now.duration_since(d) >= STALE {
            DEPTH_ENDPOINT
        } else if now.duration_since(c) >= STALE && now.duration_since(d) < ACTIVE {
            VIDEO_ENDPOINT
        } else {
            return Ok(None);
        };
        if self.last_restart[usize::from(stale == VIDEO_ENDPOINT)]
            .is_some_and(|last| now.duration_since(last) < Duration::from_secs(3))
        {
            return Err(
                "Kinect stream stalled again shortly after recovery. Reopen the camera.".into(),
            );
        }
        Ok(Some(stale))
    }

    pub fn check(
        &mut self,
        camera: &mut Camera,
        control: &mut Control,
        depth: &mut Stream,
        color: &mut Stream,
    ) -> Result<bool, String> {
        let Some(endpoint) = self.action(Instant::now(), depth.latest, color.latest)? else {
            return Ok(false);
        };
        let affected = if endpoint == DEPTH_ENDPOINT {
            &*depth
        } else {
            &*color
        };
        if std::env::var_os("KINECTIC_USB_STATS").is_some() {
            eprintln!(
                "Restarting Kinect pipe {endpoint:#04x} after {} complete and {} partial frames.",
                affected.frames, affected.damaged
            );
        }
        // On model 1473 a depth restart inside a running HD exposure can
        // leave Bayer timing out of sync. Resume depth before color, as at startup.
        control.set_stream(camera, VIDEO_ENDPOINT, false)?;
        if endpoint == DEPTH_ENDPOINT {
            control.set_stream(camera, DEPTH_ENDPOINT, false)?;
            camera.restart_endpoint(DEPTH_ENDPOINT)?;
            depth.discard();
        }
        camera.restart_endpoint(VIDEO_ENDPOINT)?;
        color.discard();
        if endpoint == DEPTH_ENDPOINT {
            control.set_stream(camera, DEPTH_ENDPOINT, true)?;
        }
        control.set_stream(camera, VIDEO_ENDPOINT, true)?;
        let now = Instant::now();
        self.pending = Some((endpoint, now));
        self.last_restart[usize::from(endpoint == VIDEO_ENDPOINT)] = Some(now);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restart_is_bounded_and_covers_both_stalled_streams_after_startup() {
        let old = Instant::now();
        let now = old + STALE;
        let mut r = Recovery::default();
        assert_eq!(r.action(now, None, Some(old)).unwrap(), None);
        assert_eq!(
            r.action(now, Some(old), Some(old)).unwrap(),
            Some(DEPTH_ENDPOINT)
        );
        assert_eq!(
            r.action(now, Some(old), Some(now)).unwrap(),
            Some(DEPTH_ENDPOINT)
        );
        assert_eq!(
            r.action(now, Some(now), Some(old)).unwrap(),
            Some(VIDEO_ENDPOINT)
        );
        r.pending = Some((VIDEO_ENDPOINT, now));
        r.last_restart[1] = Some(now);
        assert_eq!(r.action(now, Some(now), Some(old)).unwrap(), None);
        assert!(r
            .action(now + ATTEMPT + STALE, Some(now), Some(old))
            .is_err());
        let restored = now + ACTIVE;
        assert_eq!(
            r.action(restored, Some(restored), Some(restored)).unwrap(),
            None
        );
        assert_eq!(
            r.action(restored + STALE, Some(restored), Some(restored + STALE))
                .unwrap(),
            Some(DEPTH_ENDPOINT)
        );
        assert!(r
            .action(restored + STALE, Some(restored + STALE), Some(restored))
            .is_err());
    }

    #[test]
    #[ignore = "Requires a stationary Kinect and explicit KINECTIC_TEST_CAMERA=1"]
    fn recovers_after_individual_stream_pauses() {
        assert_eq!(std::env::var("KINECTIC_TEST_CAMERA").as_deref(), Ok("1"));
        let mut camera = Camera::open().unwrap();
        let mut control = Control::default();
        control.calibration(&camera, true).unwrap();
        camera.start_streams().unwrap();
        let result = (|| -> Result<(), String> {
            control.start(&camera, true)?;
            let mut d = Stream::depth();
            let mut c = Stream::bayer(true);
            let mut recovery = Recovery::default();
            let mut timing = super::super::sync::Sync::default();
            for (endpoint, partial) in [
                (VIDEO_ENDPOINT, false),
                (DEPTH_ENDPOINT, false),
                (VIDEO_ENDPOINT, true),
                (DEPTH_ENDPOINT, true),
                (VIDEO_ENDPOINT, false),
            ] {
                let start = Instant::now();
                let mut pause = None;
                let mut restarted = false;
                loop {
                    camera.poll(|ep, p| {
                        if partial
                            && pause.is_some()
                            && !restarted
                            && (ep == endpoint || endpoint == DEPTH_ENDPOINT)
                            && p.get(5).is_some_and(|&n| n % 64 == 42)
                        {
                            return;
                        }
                        if ep == DEPTH_ENDPOINT {
                            if let Some(bytes) = d.push(p) {
                                timing.depth(d.tick, bytes);
                            }
                        } else {
                            if let Some(bytes) = c.push(p) {
                                timing.color(c.tick, bytes);
                            }
                        }
                    })?;
                    if start.elapsed() > Duration::from_secs(9) {
                        return Err("Test pause did not recover.".into());
                    }
                    if pause.is_none()
                        && start.elapsed() > Duration::from_secs(3)
                        && d.frames > 10
                        && c.frames > 5
                    {
                        if !partial {
                            control.set_stream(&camera, endpoint, false)?;
                        }
                        pause = Some(Instant::now());
                    }
                    if recovery.check(&mut camera, &mut control, &mut d, &mut c)? {
                        timing.reset_history();
                        restarted = pause.is_some();
                    }
                    let paired = timing.take(true).is_some();
                    if let Some(when) = pause {
                        if paired
                            && restarted
                            && recovery.pending.is_none()
                            && d.latest
                                > recovery.last_restart[usize::from(endpoint == VIDEO_ENDPOINT)]
                            && c.latest
                                > recovery.last_restart[usize::from(endpoint == VIDEO_ENDPOINT)]
                        {
                            eprintln!(
                                "Pipe {endpoint:#04x} paired after {:.0} ms. {}",
                                when.elapsed().as_secs_f64() * 1000.,
                                super::super::stats(&d, &c)
                            );
                            break;
                        }
                    }
                }
            }
            Ok(())
        })();
        let stopped = control.stop(&camera);
        let drained = camera.stop_streams();
        result.and(stopped).and(drained).unwrap();
    }
}
