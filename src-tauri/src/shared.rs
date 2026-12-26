use crate::{commands, remote, shared_clip, state::AppState};
use std::ffi::{c_char, CString};
use tauri::{AppHandle, State};
use tokio::sync::oneshot;

extern "C" {
    fn pulse_shared_available() -> bool;
    fn pulse_show_shared(clip: *const c_char) -> i32;
    fn pulse_stop_shared();
}

#[tauri::command]
pub fn shared_pulses_available() -> bool {
    // Only checks the OS version and signed resource location. No service starts here.
    unsafe { pulse_shared_available() }
}

const UNAVAILABLE: &str = "Could not open Shared Pulses. Check your Pulse Desktop installation.";

async fn present(app: AppHandle, clip: Option<CString>) -> Result<(), String> {
    let (sender, receiver) = oneshot::channel();
    app.run_on_main_thread(move || {
        // AppKit and SwiftUI share Tauri's main thread. The path stays alive through
        // the call and the receiver copies it before returning.
        let path = clip.as_ref().map_or(std::ptr::null(), |s| s.as_ptr());
        let result = unsafe { pulse_show_shared(path) };
        let _ = sender.send(result);
    })
    .map_err(|_| UNAVAILABLE)?;
    match receiver.await.map_err(|_| UNAVAILABLE)? {
        0 => Ok(()),
        1 => Err("Quit Pulse Nearby first. Both apps use the same shared library.".into()),
        2 => Err("Finish or cancel the current action in Shared Pulses first.".into()),
        3 => Err(
            "The recording changed or is unavailable. Refresh the project and try again.".into(),
        ),
        _ => Err(UNAVAILABLE.into()),
    }
}

#[tauri::command]
pub async fn open_shared_pulses(app: AppHandle) -> Result<(), String> {
    present(app, None).await
}

#[tauri::command]
pub async fn share_recorded_clip(
    app: AppHandle,
    state: State<'_, AppState>,
    project: String,
    filename: String,
) -> Result<(), String> {
    const CHANGED: &str = "The project changed. Choose the recording again.";
    if commands::local_recording() || remote::recording().await {
        return Err("Finish the recording before sharing a clip.".into());
    }
    let root = state.output_folder.lock().map_err(|_| CHANGED)?.clone();
    let lookup = (root.clone(), project.clone());
    let clip =
        tokio::task::spawn_blocking(move || shared_clip::resolve(&lookup.0, &lookup.1, &filename))
            .await
            .map_err(|_| CHANGED)??;
    if *state.output_folder.lock().map_err(|_| CHANGED)? != root
        || state.current_project.lock().map_err(|_| CHANGED)?.as_ref() != Some(&project)
    {
        return Err(CHANGED.into());
    }
    let file = CString::new(clip.to_str().ok_or(CHANGED)?).map_err(|_| CHANGED)?;
    present(app, Some(file)).await
}

pub fn stop() {
    // Tauri's final Exit event is delivered on the AppKit main thread.
    unsafe { pulse_stop_shared() }
}
