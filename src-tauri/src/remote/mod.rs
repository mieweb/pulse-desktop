//! Local-only, explicitly paired shutter for the Mac's selected portrait region.
mod server;

use crate::state::{AppState, SelectedFrame};
use screen_capture::{Recorder, RecordingConfig};
use server::{Network, Session, Start, Status, Take};
use std::{net::Ipv4Addr, path::PathBuf, sync::Arc};
use tauri::{AppHandle, Manager};
use tokio::sync::Mutex;
use uuid::Uuid;

static SESSION: Mutex<Option<Arc<Session>>> = Mutex::const_new(None);

pub fn active() -> bool {
    SESSION.try_lock().map_or(true, |session| {
        session.as_ref().is_some_and(|s| !s.closed())
    })
}

struct MacTake {
    recorder: Recorder,
    destination: PathBuf,
    partial: PathBuf,
}

impl Take for MacTake {
    fn finish(mut self: Box<Self>) -> Result<PathBuf, String> {
        self.recorder.stop()?;
        if self.partial.metadata().map_err(|e| e.to_string())?.len() == 0 {
            return Err("The Mac did not produce any video frames".into());
        }
        std::fs::rename(&self.partial, &self.destination).map_err(|e| e.to_string())?;
        Ok(self.destination.clone())
    }
}

fn portrait(app: &AppHandle) -> Result<SelectedFrame, String> {
    let state = app.state::<AppState>();
    let frame = (*state.capture_region.lock().unwrap())
        .ok_or("Choose a portrait capture frame on the Mac")?;
    // The outline rounds CSS points to integer display coordinates at mouse-up.
    if frame.width < 20
        || frame.height < 20
        || (16_i64 * i64::from(frame.width) - 9_i64 * i64::from(frame.height)).abs() > 16
    {
        return Err("Choose a 9:16 frame on the Mac".into());
    }
    Ok(frame)
}

fn start_recorder(app: AppHandle) -> Start {
    Arc::new(move |id: Uuid, phone_mic| {
        let state = app.state::<AppState>();
        let frame = portrait(&app)?;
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
        let mut recorder = Recorder::new(config)?;
        recorder.start()?;
        Ok(Box::new(MacTake {
            recorder,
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
pub async fn remote_open(app: AppHandle, address: Ipv4Addr) -> Result<Status, String> {
    let mut slot = SESSION.lock().await;
    if slot.as_ref().is_some_and(|s| !s.closed()) {
        return Err("A pairing session is already open".into());
    }
    if crate::commands::local_recording() {
        return Err("Finish the desktop recording first".into());
    }
    let net = server::networks()?
        .into_iter()
        .find(|n| n.address == address)
        .ok_or("Choose an active Wi-Fi or Ethernet network")?;
    let session = server::listen(net, start_recorder(app)).await?;
    let status = session.status().await;
    *slot = Some(session);
    Ok(status)
}

#[tauri::command]
pub async fn remote_status() -> Option<Status> {
    let session = SESSION.lock().await.clone()?;
    Some(session.status().await)
}

#[tauri::command]
pub async fn remote_approve() -> Result<(), String> {
    let session = SESSION.lock().await.clone().ok_or("Pair a phone first")?;
    session.approve().await
}

#[tauri::command]
pub async fn remote_stop_take() -> Result<(), String> {
    let session = SESSION.lock().await.clone().ok_or("No phone is paired")?;
    session.stop_on_mac().await
}

#[tauri::command]
pub async fn remote_close() {
    let mut slot = SESSION.lock().await;
    if let Some(session) = slot.as_ref() {
        session.close().await
    }
    *slot = None;
}

#[cfg(test)]
mod tests;
