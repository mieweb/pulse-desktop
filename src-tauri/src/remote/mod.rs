//! Local-only, explicitly paired shutter for the Mac's selected portrait region.
mod bonjour;
mod server;
mod trust;

use crate::frame::{self, TakeFrame};
use crate::state::{AppState, SelectedFrame};
use screen_capture::{AudioSource, Recorder, RecordingConfig};
use server::{Capture, Network, Session, Start, Status, Take};
use std::{net::Ipv4Addr, path::PathBuf, sync::Arc};
use tauri::{AppHandle, Manager};
use tokio::sync::Mutex;
use uuid::Uuid;

struct Listener {
    session: Arc<Session>,
    advertisement: Option<bonjour::Advertisement>,
}

impl Listener {
    fn new(session: Arc<Session>) -> Self {
        Self {
            session,
            advertisement: None,
        }
    }

    async fn status(&mut self) -> Status {
        let mut status = self.session.status().await;
        if matches!(status.phase, "waiting" | "paired" | "recording")
            && self.advertisement.is_none()
        {
            let s = &self.session;
            match bonjour::advertise(&s.network.name, s.port, &s.pin) {
                Ok(ad) => self.advertisement = Some(ad),
                Err(error) if status.message.is_none() => status.message = Some(error),
                Err(_) => {}
            }
        }
        status
    }
}

// Remember only the state needed to render the sheet between polls. Credentials
// remain in the Keychain and the live TLS server.
#[derive(Default)]
enum Remote {
    #[default]
    Check,
    Unpaired,
    Paused,
    Offline(std::time::Instant, String),
    Live(Listener),
}
static REMOTE: Mutex<Remote> = Mutex::const_new(Remote::Check);

impl Remote {
    fn session(&self) -> Result<Arc<Session>, String> {
        match self {
            Self::Live(l) if !l.session.closed() => Ok(l.session.clone()),
            _ => Err("No active iPhone connection".into()),
        }
    }

    async fn stop(&mut self) {
        if let Self::Live(listener) = std::mem::take(self) {
            listener.session.close().await;
        }
    }
}

pub fn active() -> bool {
    REMOTE
        .try_lock()
        .map_or(true, |remote| remote.session().is_ok_and(|s| s.busy()))
}

// Reading a completed clip does not contend with pairing or a live preview.
pub async fn recording() -> bool {
    let session = REMOTE.lock().await.session();
    match session {
        Ok(session) => session.status().await.phase == "recording",
        Err(_) => false,
    }
}

fn dormant(phase: &'static str, message: Option<String>) -> Status {
    Status {
        phase,
        qr: None,
        peer: None,
        previewing: false,
        message,
    }
}

async fn keychain<T: Send + 'static>(action: fn() -> Result<T, String>) -> Result<T, String> {
    tokio::task::spawn_blocking(action)
        .await
        .map_err(|e| e.to_string())?
}

fn previous_network(saved: &trust::Saved, networks: Vec<Network>) -> Result<Network, String> {
    networks
        .into_iter()
        .filter(|n| n.name == saved.interface)
        .min_by_key(|n| n.address != saved.address)
        .ok_or_else(|| {
            "The paired network is unavailable. Reconnect it or choose another local network."
                .into()
        })
}

async fn restore(app: AppHandle) -> Result<Remote, String> {
    let Some(saved) = keychain(trust::saved).await? else {
        return Ok(Remote::Unpaired);
    };
    if !saved.enabled {
        return Ok(Remote::Paused);
    }
    let network = previous_network(&saved, server::networks()?)?;
    Ok(Remote::Live(Listener::new(
        server::resume(network, capture(app)).await?,
    )))
}

struct MacTake {
    take_frame: TakeFrame,
    recorder: Arc<std::sync::Mutex<Recorder>>,
    audio_source: AudioSource,
    destination: PathBuf,
    partial: PathBuf,
}

impl Take for MacTake {
    fn audio_source(&self) -> AudioSource {
        self.audio_source
    }

    fn finish(self: Box<Self>) -> Result<PathBuf, String> {
        // Detach first so late drag events cannot race finalization or a new take.
        drop(self.take_frame);
        self.recorder.lock().unwrap().stop()?;
        if self.partial.metadata().map_err(|e| e.to_string())?.len() == 0 {
            return Err("The Mac did not produce any video frames".into());
        }
        std::fs::rename(&self.partial, &self.destination).map_err(|e| e.to_string())?;
        Ok(self.destination.clone())
    }
}

fn portrait(selected: Option<SelectedFrame>) -> Result<SelectedFrame, String> {
    let frame = selected.ok_or("Choose a portrait capture frame on the Mac")?;
    // The outline rounds CSS points to integer display coordinates at mouse-up.
    if frame.width < 20
        || frame.height < 20
        || (16_i64 * i64::from(frame.width) - 9_i64 * i64::from(frame.height)).abs() > 16
    {
        return Err("Choose a 9:16 frame on the Mac".into());
    }
    Ok(frame)
}

fn portrait_preview(
    selection: impl Fn() -> (u64, Option<SelectedFrame>),
    sample: impl FnOnce(SelectedFrame) -> Result<Vec<u8>, String>,
) -> Result<Vec<u8>, String> {
    let (generation, selected) = selection();
    let frame = portrait(selected)?;
    let jpeg = sample(frame)?;
    // A pan can move faster than a screenshot completes. Deliver that sample only
    // while the same selection is still active, with just its origin allowed to move.
    let (latest, selected) = selection();
    let current = portrait(selected)?;
    if latest != generation
        || current.display_id != frame.display_id
        || current.width != frame.width
        || current.height != frame.height
    {
        return Err("The capture frame changed".into());
    }
    Ok(jpeg)
}

fn capture(app: AppHandle) -> Capture {
    let settings = app.clone();
    Capture {
        start: start_recorder(app.clone()),
        audio_source: Arc::new(move || {
            let state = settings.state::<AppState>();
            let enabled = *state.mic_enabled.lock().unwrap();
            let device = state.selected_audio_device.lock().unwrap();
            AudioSource::selected(enabled, device.as_deref())
        }),
        preview: Arc::new(move || {
            portrait_preview(
                || frame::snapshot(&app),
                |frame| screen_capture::preview_jpeg(frame.display_id, frame.region()),
            )
        }),
    }
}

fn start_recorder(app: AppHandle) -> Start {
    Arc::new(move |id: Uuid, phone_mic| {
        if crate::commands::local_recording() {
            return Err("Finish the desktop recording first.".into());
        }
        let state = app.state::<AppState>();
        let mut take_frame = TakeFrame::begin(&app)?;
        let frame = portrait(take_frame.selected())?;
        let root = state.output_folder.lock().unwrap().clone();
        let project = state
            .current_project
            .lock()
            .unwrap()
            .clone()
            .ok_or("Select a desktop project first")?;
        let directory = root.join(project);
        let destination = directory.join(format!("remote-{id}.mp4"));
        // Keep partial recordings out of the project's MP4 watcher until the writer has finished.
        let partial = directory.join(format!(".remote-{id}.partial"));
        if partial.exists() || destination.exists() {
            return Err("This take ID already exists on the Mac".into());
        }
        let config = RecordingConfig {
            output_path: partial.clone(),
            display_id: Some(frame.display_id),
            region: Some(frame.region()),
            capture_microphone: !phone_mic && *state.mic_enabled.lock().unwrap(),
            microphone_device_id: state.selected_audio_device.lock().unwrap().clone(),
            ..RecordingConfig::default()
        };
        let audio_source = config.audio_source();
        let mut recorder = Recorder::new(config)?;
        recorder.start()?;
        let recorder = Arc::new(std::sync::Mutex::new(recorder));
        take_frame.attach(&recorder);
        Ok(Box::new(MacTake {
            take_frame,
            recorder,
            audio_source,
            destination,
            partial,
        }))
    })
}

#[tauri::command]
pub fn remote_networks() -> Result<Vec<Network>, String> {
    server::networks()
}

#[tauri::command]
pub async fn remote_open(app: AppHandle, address: Ipv4Addr, resume: bool) -> Result<(), String> {
    let mut remote = REMOTE.lock().await;
    if remote.session().is_ok() {
        return Err("An iPhone connection is already open.".into());
    }
    if crate::commands::local_recording() {
        return Err("Finish the desktop recording first.".into());
    }
    let net = server::networks()?
        .into_iter()
        .find(|n| n.address == address)
        .ok_or("Choose an active Wi-Fi or Ethernet network.")?;
    let capture = capture(app);
    let session = if resume {
        server::resume(net, capture).await?
    } else {
        server::listen(net, capture).await?
    };
    *remote = Remote::Live(Listener::new(session));
    Ok(())
}

// The workspace calls this at launch, on focus, and while open. Restore only
// the approved interface, including after sleep or a DHCP address change.
#[tauri::command]
pub async fn remote_status(app: AppHandle) -> Option<Status> {
    let mut remote = REMOTE.lock().await;
    let check = match &*remote {
        Remote::Check => true,
        Remote::Live(listener) => listener.session.closed(),
        Remote::Offline(last, _) => last.elapsed() >= std::time::Duration::from_secs(5),
        _ => false,
    };
    if check {
        *remote = Remote::Check;
        *remote = restore(app)
            .await
            .unwrap_or_else(|error| Remote::Offline(std::time::Instant::now(), error));
    }
    match &mut *remote {
        Remote::Live(listener) => Some(listener.status().await),
        Remote::Paused => Some(dormant("paused", None)),
        Remote::Offline(_, error) => Some(dormant("offline", Some(error.clone()))),
        _ => None,
    }
}

#[tauri::command]
pub async fn remote_approve() -> Result<(), String> {
    let session = REMOTE.lock().await.session()?;
    session.approve().await
}

#[tauri::command]
pub async fn remote_stop_take() -> Result<(), String> {
    let session = REMOTE.lock().await.session()?;
    session.stop_on_mac().await
}

#[tauri::command]
pub async fn remote_close() {
    REMOTE.lock().await.stop().await;
}

#[tauri::command]
pub async fn remote_pause() -> Result<(), String> {
    let mut remote = REMOTE.lock().await;
    remote.stop().await;
    *remote = Remote::Paused;
    keychain(trust::pause)
        .await
        .map_err(|error| format!("Paused for this run only. {error}"))?;
    Ok(())
}

#[tauri::command]
pub async fn remote_forget() -> Result<(), String> {
    let mut remote = REMOTE.lock().await;
    remote.stop().await;
    *remote = Remote::Paused;
    keychain(trust::forget).await?;
    *remote = Remote::Unpaired;
    Ok(())
}

#[cfg(test)]
mod tests;
