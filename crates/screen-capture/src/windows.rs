//! A dedicated MTA owns the desktop DC, audio client and sink writer for a take.
//! Only the control channel crosses threads, including when a remote phone stops.
mod audio;
mod desktop;
mod movie;

pub use movie::video_duration_ms;

use crate::{AudioDevice, AudioSource, CaptureRegion, RecordingConfig};
use ::windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use std::{
    path::PathBuf,
    sync::{mpsc, Arc, Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

struct Apartment;

impl Apartment {
    fn open() -> Result<Self, String> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok() }
            .map_err(|e| format!("Could not initialize Windows media services: {e}"))?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

pub(super) fn audio_devices() -> Result<Vec<AudioDevice>, String> {
    // Tauri may already have initialized the caller as a single-threaded apartment.
    thread::spawn(|| {
        let _com = Apartment::open()?;
        audio::devices().map_err(|e| format!("Cannot list audio devices: {e}"))
    })
    .join()
    .map_err(|_| "Audio device discovery failed.")?
}

pub fn preview_jpeg(display: u32, region: CaptureRegion) -> Result<Vec<u8>, String> {
    let _com = Apartment::open()?;
    desktop::validate(display, region)?;
    let mut bitmap = desktop::Bitmap::new(270, 480).map_err(|e| e.to_string())?;
    let pixels = bitmap.capture(region, false)?;
    desktop::jpeg(pixels).map_err(|e| format!("Could not create a Windows preview: {e}"))
}

struct Control {
    region: Mutex<CaptureRegion>,
    stop: OnceLock<Instant>,
    wake: mpsc::Sender<()>,
}

pub struct StopMarker(Arc<Control>);

impl StopMarker {
    pub fn mark(&self) {
        if self.0.stop.set(Instant::now()).is_ok() {
            let _ = self.0.wake.send(());
        }
    }
}

struct Session {
    started: Instant,
    control: Arc<Control>,
    worker: thread::JoinHandle<Result<f64, String>>,
}

pub(super) struct NativeRecorder {
    config: RecordingConfig,
    session: Option<Session>,
    duration: f64,
}

impl NativeRecorder {
    pub fn new(config: &RecordingConfig) -> Result<Self, String> {
        if !(1..=60).contains(&config.fps) {
            return Err("Choose a frame rate between 1 and 60 fps.".into());
        }
        if config.output_path.exists() {
            return Err("A recording already exists at the selected path.".into());
        }
        Ok(Self {
            config: config.clone(),
            session: None,
            duration: 0.,
        })
    }

    pub fn start(&mut self) -> Result<(), String> {
        self.start_monitored(|_| {}, || {}).map(|_| ())
    }

    pub fn start_monitored(
        &mut self,
        arm: impl FnOnce(StopMarker),
        ended: impl FnOnce() + Send + 'static,
    ) -> Result<bool, String> {
        if self.session.is_some() {
            return Err("Already recording.".into());
        }
        let config = self.config.clone();
        let region = config.region.unwrap_or_else(desktop::primary);
        let (wake, receive) = mpsc::channel();
        let control = Arc::new(Control {
            region: Mutex::new(region),
            stop: OnceLock::new(),
            wake,
        });
        arm(StopMarker(control.clone()));
        if control.stop.get().is_some() {
            return Ok(false);
        }
        desktop::validate(config.display_id.unwrap_or(0), region)?;
        let run = control.clone();
        let (ready, started) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("Windows capture".into())
            .spawn(move || {
                let result = record(config, region, run, receive, ready);
                ended();
                result
            })
            .map_err(|e| e.to_string())?;
        let Ok(started) = started.recv() else {
            let result = worker.join().map_err(|_| "Windows capture failed.")?;
            if control.stop.get().is_some() {
                return Ok(false);
            }
            return Err(result
                .err()
                .unwrap_or_else(|| "The Windows recorder could not start.".into()));
        };
        self.session = Some(Session {
            started,
            control,
            worker,
        });
        Ok(true)
    }

    pub fn pan_to(&mut self, display: u32, region: CaptureRegion) -> Result<(), String> {
        let session = self.session.as_ref().ok_or("No active recording.")?;
        if session.worker.is_finished() || session.control.stop.get().is_some() {
            return Err("Recording ended.".into());
        }
        desktop::validate(display, region)?;
        let mut current = session.control.region.lock().unwrap();
        if (region.width, region.height) != (current.width, current.height) {
            return Err("Cannot resize a running recording.".into());
        }
        *current = region;
        Ok(())
    }

    pub fn stop_marker(&self) -> Option<StopMarker> {
        self.session.as_ref().map(|s| StopMarker(s.control.clone()))
    }

    pub fn stop(&mut self) -> Result<(PathBuf, f64), String> {
        let session = self.session.take().ok_or("No active recording.")?;
        StopMarker(session.control).mark();
        self.duration = session
            .worker
            .join()
            .map_err(|_| "Windows capture failed.")??;
        Ok((self.config.output_path.clone(), self.duration))
    }

    pub fn duration(&self) -> f64 {
        self.session
            .as_ref()
            .map_or(self.duration, |s| s.started.elapsed().as_secs_f64())
    }
}

impl Drop for NativeRecorder {
    fn drop(&mut self) {
        if self.session.is_some() {
            let _ = self.stop();
        }
    }
}

fn record(
    config: RecordingConfig,
    region: CaptureRegion,
    control: Arc<Control>,
    wake: mpsc::Receiver<()>,
    ready: mpsc::SyncSender<Instant>,
) -> Result<f64, String> {
    let _com = Apartment::open()?;
    let _media = movie::Foundation::start()
        .map_err(|e| format!("Install Windows Media Foundation to record: {e}"))?;
    let (width, height) = desktop::output_size(region)?;
    let mut current = desktop::Bitmap::new(width, height).map_err(|e| e.to_string())?;
    let mut next = desktop::Bitmap::new(width, height).map_err(|e| e.to_string())?;
    control.check_held()?;
    let mut audio = match config.audio_source() {
        AudioSource::Off => None,
        source => Some(audio::Input::new(source, config.microphone_device_id.as_deref())
            .map_err(|e| format!("Can't open the selected audio input. Check microphone access or choose mute. {e}"))?),
    };
    control.check_held()?;
    let writer = movie::Writer::new(&config, width, height)
        .map_err(|e| format!("Could not create an H.264 recording in the project folder: {e}"))?;
    let frame_time = Duration::from_secs_f64(1.0 / config.fps as f64);
    let start = control.start_sources(
        || current.capture(region, config.capture_cursor).map(|_| ()),
        || {
            if let Some(input) = &mut audio {
                input
                    .start()
                    .map_err(|e| format!("Could not start audio: {e}"))?;
            }
            Ok(())
        },
    )?;
    ready
        .send(start)
        .map_err(|_| "The recording was cancelled.")?;
    let mut frame_start = Duration::ZERO;
    loop {
        let wait = (frame_start + frame_time).saturating_sub(start.elapsed());
        let _ = wake.recv_timeout(wait);
        // Sample first. Even if the last encode stalled, the new image only
        // becomes visible at its own capture time. Keep the prior image until then.
        let (at, finished) = control.boundary(|| {
            let region = *control.region.lock().unwrap();
            next.capture(region, config.capture_cursor)?;
            Ok(Instant::now())
        })?;
        let end = at.duration_since(start).max(Duration::from_millis(1));
        writer
            .video(current.pixels(), frame_start, end)
            .map_err(|e| format!("Could not write video: {e}"))?;
        if let Some(input) = &mut audio {
            input
                .write(&writer, end, finished)
                .map_err(|e| format!("Could not write audio: {e}"))?;
        }
        if finished {
            writer
                .finish()
                .map_err(|e| format!("Could not finalize the MP4: {e}"))?;
            return Ok(end.as_secs_f64());
        }
        frame_start = end;
        std::mem::swap(&mut current, &mut next);
    }
}

impl Control {
    fn check_held(&self) -> Result<(), String> {
        if self.stop.get().is_some() {
            return Err("The shutter was released before recording started.".into());
        }
        Ok(())
    }

    fn start_sources(
        &self,
        capture: impl FnOnce() -> Result<(), String>,
        audio: impl FnOnce() -> Result<(), String>,
    ) -> Result<Instant, String> {
        self.check_held()?;
        capture()?;
        self.check_held()?;
        let start = Instant::now();
        audio()?;
        self.check_held()?;
        Ok(start)
    }

    fn boundary(
        &self,
        capture: impl FnOnce() -> Result<Instant, String>,
    ) -> Result<(Instant, bool), String> {
        if let Some(stop) = self.stop.get() {
            return Ok((*stop, true));
        }
        let captured = capture();
        // A release during the copy discards that image. It never belongs in
        // this take, even if the desktop read itself reported an error.
        match self.stop.get() {
            Some(stop) => Ok((*stop, true)),
            None => Ok((captured?, false)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control() -> Arc<Control> {
        Arc::new(Control {
            region: Mutex::new(CaptureRegion {
                x: 0,
                y: 0,
                width: 320,
                height: 180,
            }),
            stop: OnceLock::new(),
            wake: mpsc::channel().0,
        })
    }

    #[test]
    fn early_release_leaves_recorder_idle_and_creates_no_file() {
        let path = std::env::temp_dir().join(format!("pulse-cancel-{}.mp4", std::process::id()));
        let mut recorder = crate::Recorder::new(RecordingConfig {
            output_path: path.clone(),
            ..Default::default()
        })
        .unwrap();
        for _ in 0..2 {
            assert!(!recorder
                .start_monitored(|marker| marker.mark(), || {})
                .unwrap());
            assert_eq!(recorder.state(), crate::RecordingState::Idle);
            assert!(!path.exists());
        }
    }

    #[test]
    fn cancellation_during_initialization_skips_capture_and_audio() {
        let run = control();
        let release = StopMarker(run.clone());
        release.mark(); // release while the encoder is opening
        assert!(run
            .start_sources(|| panic!("late frame"), || panic!("late audio"))
            .is_err());

        let run = control();
        assert!(run
            .start_sources(
                || {
                    StopMarker(run.clone()).mark(); // release while copying the first frame
                    Ok(())
                },
                || panic!("late audio")
            )
            .is_err());
    }

    #[test]
    fn encoder_delay_extends_the_previous_frame_and_release_discards_late_images() {
        let run = control();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let (begin, _) = run.boundary(|| Ok(at(33))).unwrap();
        // A 100 ms encoder stall and 5 ms copy delay the following image.
        let (end, finished) = run.boundary(|| Ok(at(138))).unwrap();
        assert!(!finished);
        assert_eq!(end - begin, Duration::from_millis(105));
        assert_eq!(end, at(138));
        assert_eq!(
            run.boundary(|| {
                run.stop.set(at(146)).unwrap();
                Ok(at(150))
            })
            .unwrap(),
            (at(146), true)
        );
        assert_eq!(
            run.boundary(|| panic!("capture after release")).unwrap(),
            (at(146), true)
        );
    }
}
