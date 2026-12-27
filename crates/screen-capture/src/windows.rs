//! A dedicated MTA owns the desktop DC, audio client and sink writer for a take.
//! Only the control channel crosses threads, including when a remote phone stops.
mod audio;
mod desktop;
mod movie;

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
        if self.session.is_some() {
            return Err("Already recording.".into());
        }
        let config = self.config.clone();
        let region = config.region.unwrap_or_else(desktop::primary);
        desktop::validate(config.display_id.unwrap_or(0), region)?;
        let (wake, receive) = mpsc::channel();
        let control = Arc::new(Control {
            region: Mutex::new(region),
            stop: OnceLock::new(),
            wake,
        });
        let run = control.clone();
        let (ready, started) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("Windows capture".into())
            .spawn(move || record(config, region, run, receive, ready))
            .map_err(|e| e.to_string())?;
        let Ok(started) = started.recv() else {
            return Err(worker
                .join()
                .ok()
                .and_then(Result::err)
                .unwrap_or_else(|| "The Windows recorder could not start.".into()));
        };
        self.session = Some(Session {
            started,
            control,
            worker,
        });
        Ok(())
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
    let (width, height) = desktop::output_size(region);
    let mut desktop = desktop::Bitmap::new(width, height).map_err(|e| e.to_string())?;
    let mut audio = match config.audio_source() {
        AudioSource::Off => None,
        source => Some(audio::Input::new(source, config.microphone_device_id.as_deref())
            .map_err(|e| format!("Can't open the selected audio input. Check microphone access or choose mute. {e}"))?),
    };
    let writer = movie::Writer::new(&config, width, height)
        .map_err(|e| format!("Could not create an H.264 recording in the project folder: {e}"))?;
    let frame_time = Duration::from_secs_f64(1.0 / config.fps as f64);
    let mut pixels = desktop.capture(region, config.capture_cursor)?;
    if let Some(input) = &mut audio {
        input
            .start()
            .map_err(|e| format!("Could not start audio: {e}"))?;
    }
    let start = Instant::now();
    ready
        .send(start)
        .map_err(|_| "The recording was cancelled.")?;
    let mut frame_start = Duration::ZERO;
    loop {
        // Hold one frame until its end is known. Encoding delays skip frames rather
        // than compressing time or shortening a static screen recording.
        let wait = (frame_start + frame_time).saturating_sub(start.elapsed());
        let _ = wake.recv_timeout(wait);
        let stop = control.stop.get().copied();
        let end = stop
            .unwrap_or_else(Instant::now)
            .duration_since(start)
            .max(Duration::from_millis(1));
        writer
            .video(pixels, frame_start, end)
            .map_err(|e| format!("Could not write video: {e}"))?;
        // A stop can arrive while the encoder is busy. Extend only the last
        // known frame to that instant, without sampling the desktop again.
        let stop = control.stop.get().copied();
        let release = stop
            .map(|at| at.duration_since(start))
            .unwrap_or(end)
            .max(end);
        if release > end {
            writer
                .video(pixels, end, release)
                .map_err(|e| format!("Could not finish video: {e}"))?;
        }
        if let Some(input) = &mut audio {
            input
                .write(&writer, release, stop.is_some())
                .map_err(|e| format!("Could not write audio: {e}"))?;
        }
        if stop.is_some() {
            writer
                .finish()
                .map_err(|e| format!("Could not finalize the MP4: {e}"))?;
            return Ok(release.as_secs_f64());
        }
        frame_start = end;
        let region = *control.region.lock().unwrap();
        pixels = desktop.capture(region, config.capture_cursor)?;
    }
}
