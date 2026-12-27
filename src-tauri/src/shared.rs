use crate::{commands, remote, shared_clip, state::AppState};
use std::{
    cell::RefCell,
    ffi::{c_char, CStr, CString},
};
use tauri::{AppHandle, State};
use tokio::sync::{mpsc, oneshot};

extern "C" {
    fn pulse_shared_available() -> bool;
    fn pulse_start_shared(receive: extern "C" fn(*const c_char));
    fn pulse_show_shared(clip: *const c_char, devices: bool) -> i32;
    fn pulse_reply_device(reply: *const c_char);
    fn pulse_stop_shared();
}

#[derive(serde::Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum DeviceCommand {
    Open {
        link: String,
        request: String,
        interface: Option<String>,
    },
    Close {
        link: String,
    },
    Forget {
        link: String,
    },
    Offline,
}

// Only the bundled editor, on AppKit's main thread, can ask for a grant.
// Serialize lifecycle events so a disconnect during listener setup wins.
thread_local! {
    static DEVICES: RefCell<Option<mpsc::UnboundedSender<DeviceCommand>>> = const { RefCell::new(None) };
}

extern "C" fn receive(command: *const c_char) {
    let event = if command.is_null() {
        DeviceCommand::Offline
    } else {
        // The callback borrows the Swift string for this call only.
        let data = unsafe { CStr::from_ptr(command) }.to_bytes();
        let Ok(event) = serde_json::from_slice(data) else {
            return;
        };
        event
    };
    DEVICES.with(|queue| {
        if let Some(queue) = queue.borrow().as_ref() {
            let _ = queue.send(event);
        }
    });
}

pub fn start(app: AppHandle) {
    if !shared_pulses_available() {
        return;
    }
    let (tx, mut rx) = mpsc::unbounded_channel();
    DEVICES.with(|queue| queue.replace(Some(tx)));
    tauri::async_runtime::spawn(async move {
        while let Some(command) = rx.recv().await {
            use DeviceCommand::*;
            match command {
                Open {
                    link,
                    request,
                    interface,
                } => {
                    let mut reply = serde_json::json!({ "link": link, "request": request });
                    match remote::open_linked(app.clone(), link.clone(), interface.as_deref()).await
                    {
                        Ok(grant) => reply["grant"] = serde_json::json!(grant),
                        Err(error) => reply["error"] = error.into(),
                    }
                    let Ok(payload) = CString::new(reply.to_string()) else {
                        continue;
                    };
                    if app
                        .run_on_main_thread(move || unsafe { pulse_reply_device(payload.as_ptr()) })
                        .is_err()
                    {
                        remote::close_linked(Some(link), false).await;
                    }
                }
                Close { link } => remote::close_linked(Some(link), false).await,
                Forget { link } => remote::close_linked(Some(link), true).await,
                Offline => remote::close_linked(None, false).await,
            }
        }
    });
    unsafe { pulse_start_shared(receive) };
}

#[tauri::command]
pub fn shared_pulses_available() -> bool {
    // Only checks the OS version and signed resource location. No service starts here.
    unsafe { pulse_shared_available() }
}

const UNAVAILABLE: &str = "Could not open Shared Pulses. Check your Pulse Desktop installation.";

async fn present(app: AppHandle, clip: Option<CString>, devices: bool) -> Result<(), String> {
    let (sender, receiver) = oneshot::channel();
    app.run_on_main_thread(move || {
        // AppKit and SwiftUI share Tauri's main thread. The path stays alive through
        // the call and the receiver copies it before returning.
        let path = clip.as_ref().map_or(std::ptr::null(), |s| s.as_ptr());
        let result = unsafe { pulse_show_shared(path, devices) };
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
        _ if devices => {
            Err("Could not open My Devices. Check your Pulse Desktop installation.".into())
        }
        _ => Err(UNAVAILABLE.into()),
    }
}

#[tauri::command]
pub async fn open_shared_pulses(app: AppHandle) -> Result<(), String> {
    present(app, None, false).await
}

#[tauri::command]
pub async fn open_my_devices(app: AppHandle) -> Result<(), String> {
    present(app, None, true).await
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
    present(app, Some(file), false).await
}

pub fn stop() {
    // Tauri's final Exit event is delivered on the AppKit main thread.
    unsafe { pulse_stop_shared() }
    DEVICES.with(|queue| queue.take());
}
