use tauri::{State, AppHandle, Manager, Emitter};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use tokio::sync::oneshot;
use std::time::{Duration, Instant};
use crate::state::{AppState, PreInitStatus, SelectedFrame};
use crate::events;
use serde::{Deserialize, Serialize};
use std::fs;
use std::collections::{HashMap, HashSet};
use sha2::{Sha256, Digest};
use std::io::Read;
use log::{debug, info, warn, error};

use crate::capture::ScreenCapturer;

// Performance thresholds (in milliseconds)
/// Expected maximum time from hotkey press to recording start (includes all overhead)
/// This includes AVAssetWriter initialization, ScreenCaptureKit activation, and thread overhead
pub const HOTKEY_TO_RECORDING_THRESHOLD_MS: u128 = 250;

static IS_INITIALIZING: AtomicBool = AtomicBool::new(false);
static LOCAL_SHUTTER: Mutex<LocalShutter> = Mutex::new(LocalShutter::Idle);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShutterInput {
    Shortcut,
    Button,
    HandsFree,
}

impl ShutterInput {
    fn webview(hands_free: Option<bool>) -> Self {
        if hands_free.unwrap_or(false) {
            Self::HandsFree
        } else {
            Self::Button
        }
    }
}

enum LocalShutter {
    Idle,
    Held(ShutterInput, oneshot::Sender<()>, Option<screen_capture::StopMarker>),
    Finishing,
}

impl LocalShutter {
    fn focus_lost(&mut self) {
        // Only a held button can lose its pointer-up when the user switches apps.
        self.release(ShutterInput::Button);
    }

    fn press(&mut self, input: ShutterInput) -> Result<oneshot::Receiver<()>, String> {
        if !matches!(self, Self::Idle) {
            return Err("Finish the current recording first.".into());
        }
        let (stop, released) = oneshot::channel();
        *self = Self::Held(input, stop, None);
        Ok(released)
    }

    fn release(&mut self, input: ShutterInput) {
        if matches!(self, Self::Held(owner, ..) if *owner == input) {
            if let Self::Held(_, stop, marker) = std::mem::replace(self, Self::Finishing) {
                if let Some(marker) = marker { marker.mark(); }
                // A release during native startup must survive until the recorder can stop.
                let _ = stop.send(());
            }
        }
    }
}

// A release can precede marker registration. Finishing owns the shutter
// until this worker returns, so a late marker cannot belong to a newer take.
#[cfg(windows)]
pub(crate) fn arm_local_stop(marker: screen_capture::StopMarker) {
    match &mut *LOCAL_SHUTTER.lock().unwrap() {
        LocalShutter::Held(_, _, slot) => *slot = Some(marker),
        _ => marker.mark(),
    }
}

pub fn local_recording() -> bool {
    !matches!(*LOCAL_SHUTTER.lock().unwrap(), LocalShutter::Idle)
}

// Keep the idle check and the destination change atomic with respect to a press.
fn lock_destination(shutter: &Mutex<LocalShutter>) -> Result<MutexGuard<'_, LocalShutter>, String> {
    let guard = shutter.lock().unwrap();
    if !matches!(*guard, LocalShutter::Idle) {
        return Err("Finish the recording before changing projects.".into());
    }
    Ok(guard)
}

/// Setup global shortcut during app initialization
pub fn setup_global_shortcut(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "macos")]
    let shortcut = "CmdOrCtrl+Shift+R";
    #[cfg(not(target_os = "macos"))]
    let shortcut = "Ctrl+Shift+R";

    let shortcut: Shortcut = shortcut.parse()?;
    app.global_shortcut()
        .on_shortcut(shortcut, |app, _, event| match event.state {
            ShortcutState::Pressed => {
                if let Err(error) = press_shutter(app, ShutterInput::Shortcut) {
                    debug!("Ignoring shortcut press: {error}");
                }
            }
            ShortcutState::Released => release_shutter(ShutterInput::Shortcut),
        })?;
    info!("✅ Global shortcut registered: {}", shortcut);
    Ok(())
}

// Get a checked Win32 result before either local capture or a remote preview
// starts. Failure must leave the user able to open projects and revoke access.
#[cfg(windows)]
pub(crate) fn protect_recorder(app: &AppHandle) -> Result<(), String> {
    let main = app.get_webview_window("main").ok_or("Recorder window unavailable.")?;
    crate::frame::protect(&main)
}

fn press_shutter(app: &AppHandle, input: ShutterInput) -> Result<(), String> {
    #[cfg(windows)]
    protect_recorder(app).inspect_err(|message| {
        // Button callers receive the command error. The global shortcut has no caller in the UI.
        if input == ShutterInput::Shortcut {
            let _ = events::emit_error(app, "capture-unavailable", message);
        }
    })?;
    let pressed_at = Instant::now();
    let state = app.state::<AppState>();
    let released = {
        // remote_open checks local_recording while holding its session lock. Its
        // nonblocking active() check here makes claiming either shutter exclusive.
        let mut shutter = LOCAL_SHUTTER.lock().unwrap();
        if crate::remote::active() {
            return Err("Close the remote on the linked device or pause remote recording here.".into());
        }
        if IS_INITIALIZING.load(Ordering::SeqCst) {
            return Err("Wait for screen capture to be ready.".into());
        }
        if state.current_project.lock().unwrap().is_none() {
            drop(shutter);
            let _ = events::emit_project_required(app);
            return Err("Select a project before recording.".into());
        }
        shutter.press(input)?
    };

    if let Some(watcher) = state.watcher_control.lock().unwrap().as_ref() {
        watcher.pause();
    }
    let _ = events::emit_status(app, "recording");

    // One worker owns the native recorder throughout the take. Settings changes
    // and idle cleanup can only replace the prepared recorder for the next take.
    let app = app.clone();
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        let result = tauri::async_runtime::block_on(record_local_take(&app, released, pressed_at));
        if let Some(watcher) = state.watcher_control.lock().unwrap().as_ref() {
            watcher.resume();
        }
        if let Err((code, message)) = result {
            error!("{code}: {message}");
            *state.pre_init_status.lock().unwrap() = PreInitStatus::NotInitialized;
            let _ = events::emit_pre_init_status(&app, "NotInitialized");
            let _ = events::emit_error(&app, code, &message);
        }
        let _ = events::emit_status(&app, "idle");
        *LOCAL_SHUTTER.lock().unwrap() = LocalShutter::Idle;
    });
    Ok(())
}

fn release_shutter(input: ShutterInput) {
    LOCAL_SHUTTER.lock().unwrap().release(input);
}

async fn record_local_take(
    app: &AppHandle,
    mut released: oneshot::Receiver<()>,
    pressed_at: Instant,
) -> Result<(), (&'static str, String)> {
    let state = app.state::<AppState>();
    let mut take_frame = crate::frame::TakeFrame::begin(app).map_err(|e| ("CAPTURE_ERROR", e))?;
    let region = take_frame.selected();
    let project = state.current_project.lock().unwrap().clone().ok_or((
        "CAPTURE_ERROR",
        "Select a project before recording.".to_owned(),
    ))?;
    let directory = state.output_folder.lock().unwrap().join(project);
    let mic = *state.mic_enabled.lock().unwrap();
    let device = state.selected_audio_device.lock().unwrap().clone();
    let prepared = state.capturer.lock().unwrap().take();
    // An earlier project's background preparation can finish after a newer one.
    let prepared = prepared.filter(|capturer| {
        capturer.matches_configuration(&directory, mic, device.as_deref(), region)
    });
    let mut capturer = if let Some(capturer) = prepared {
        capturer
    } else {
        fs::create_dir_all(&directory).map_err(|e| ("FOLDER_ERROR", e.to_string()))?;
        let mut capturer = ScreenCapturer::new(directory, mic, device);
        *state.pre_init_status.lock().unwrap() = PreInitStatus::Initializing;
        let _ = events::emit_pre_init_status(app, "Initializing");
        capturer
            .pre_initialize(region)
            .await
            .map_err(|e| ("CAPTURE_ERROR", e))?;
        *state.pre_init_status.lock().unwrap() = PreInitStatus::Ready;
        let _ = events::emit_pre_init_status(app, "Ready");
        capturer
    };

    if !matches!(
        released.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ) {
        // A tap that ended before startup should never begin capturing later.
        *state.capturer.lock().unwrap() = Some(capturer);
        return Ok(());
    }
    #[cfg(windows)]
    let (notify, ended) = oneshot::channel();
    if !capturer
        .start_recording(
            region,
            #[cfg(windows)]
            notify,
        )
        .await
        .map_err(|e| ("CAPTURE_ERROR", e))?
    {
        // Cancelled before any media was accepted. Keep the prepared
        // configuration, but never announce a clip or touch the timeline.
        *state.capturer.lock().unwrap() = Some(capturer);
        return Ok(());
    }
    capturer.attach_frame(&mut take_frame);
    *state.last_activity.lock().unwrap() = Instant::now();
    let elapsed = pressed_at.elapsed();
    if elapsed.as_millis() > HOTKEY_TO_RECORDING_THRESHOLD_MS {
        warn!("Screen capture took {elapsed:?} to start");
    }

    #[cfg(windows)]
    wait_for_release_or_exit(released, ended).await;
    #[cfg(target_os = "macos")]
    let _ = released.await;
    drop(take_frame);
    let _ = events::emit_status(app, "saving");
    let (path, duration_seconds) = capturer
        .stop_recording()
        .await
        .map_err(|e| ("SAVE_ERROR", e))?;
    let duration_ms = (duration_seconds * 1000.0) as u64;
    *state.clip_count.lock().unwrap() += 1;
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("recording.mp4");
    if let Err(error) = add_timeline_entry(
        filename.to_owned(),
        duration_ms,
        "none".to_owned(),
        1920,
        1080,
        state.clone(),
    )
    .await
    {
        error!("Failed to add timeline entry: {error}");
    }
    let _ = events::emit_clip_saved(
        app,
        events::ClipSavedEvent {
            path: path.to_string_lossy().to_string(),
            duration_ms,
        },
    );

    IS_INITIALIZING.store(true, Ordering::SeqCst);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(error) = reinitialize_capturer_if_needed(app.state::<AppState>()).await {
            warn!("Failed to prepare next recording: {error}");
            *app.state::<AppState>().pre_init_status.lock().unwrap() =
                PreInitStatus::NotInitialized;
            let _ = events::emit_pre_init_status(&app, "NotInitialized");
        }
        IS_INITIALIZING.store(false, Ordering::SeqCst);
    });
    Ok(())
}

// Always join through stop_recording, including when the microphone or
// video writer fails while a hands-free take is still active.
#[cfg(any(windows, test))]
async fn wait_for_release_or_exit(released: oneshot::Receiver<()>, ended: oneshot::Receiver<()>) {
    tokio::select! {
        _ = released => (),
        _ = ended => (),
    }
}

#[cfg(test)]
mod shutter_tests {
    use super::{lock_destination, LocalShutter, ShutterInput::*};
    use std::sync::Mutex;
    use tokio::sync::oneshot::error::TryRecvError;

    #[tokio::test]
    async fn worker_exit_ends_a_take_without_waiting_for_the_user_to_release() {
        for input in [HandsFree, Button, Shortcut] {
            let mut shutter = LocalShutter::Idle;
            let released = shutter.press(input).unwrap();
            let (notify, ended) = tokio::sync::oneshot::channel();
            notify.send(()).unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(1),
                super::wait_for_release_or_exit(released, ended)).await.unwrap();
            assert!(shutter.press(input).is_err(), "the worker still owns cleanup");
        }
    }

    #[test]
    fn destination_is_locked_until_the_take_finishes_saving() {
        let shutter = Mutex::new(LocalShutter::Idle);
        let selecting = lock_destination(&shutter).unwrap();
        assert!(shutter.try_lock().is_err());
        drop(selecting);
        let _stop = shutter.lock().unwrap().press(Button).unwrap();
        assert!(lock_destination(&shutter).is_err());
        shutter.lock().unwrap().release(Button);
        assert!(lock_destination(&shutter).is_err());
        *shutter.lock().unwrap() = LocalShutter::Idle;
        assert!(lock_destination(&shutter).is_ok());
    }

    #[test]
    fn only_the_input_that_pressed_can_release() {
        for (owner, other) in [
            (Button, Shortcut),
            (Shortcut, Button),
            (HandsFree, Button),
            (Button, HandsFree),
            (HandsFree, Shortcut),
            (Shortcut, HandsFree),
        ] {
            let mut shutter = LocalShutter::Idle;
            let mut stop = shutter.press(owner).unwrap();
            assert!(shutter.press(other).is_err());
            assert!(shutter.press(owner).is_err());
            shutter.release(other);
            assert_eq!(stop.try_recv(), Err(TryRecvError::Empty));
            shutter.release(owner);
            assert_eq!(stop.try_recv(), Ok(()));
        }
    }

    #[test]
    fn losing_focus_releases_only_a_held_button_and_stop_can_be_retried() {
        use super::ShutterInput;
        assert_eq!(ShutterInput::webview(None), Button);
        for hands_free in [false, true] {
            let mut shutter = LocalShutter::Idle;
            let owner = ShutterInput::webview(Some(hands_free));
            let mut stop = shutter.press(owner).unwrap();
            shutter.focus_lost();
            if hands_free {
                assert_eq!(stop.try_recv(), Err(TryRecvError::Empty));
                shutter.release(owner);
            }
            assert_eq!(stop.try_recv(), Ok(()));
            shutter.release(owner);
            assert!(matches!(shutter, LocalShutter::Finishing));
        }
    }

    #[test]
    fn quick_release_is_buffered_and_exclusive_through_save() {
        let mut shutter = LocalShutter::Idle;
        let mut stop = shutter.press(Button).unwrap();
        shutter.release(Button);
        shutter.release(Button);
        assert!(shutter.press(Shortcut).is_err());
        assert!(shutter.press(Button).is_err());
        assert_eq!(stop.try_recv(), Ok(()));
        assert!(matches!(shutter, LocalShutter::Finishing));
    }
}

/// Set the output folder for recordings
#[tauri::command]
pub fn set_output_folder(path: String, state: State<AppState>) -> Result<(), String> {
    let _destination = lock_destination(&LOCAL_SHUTTER)?;
    let path_buf = PathBuf::from(path);
    
    // Create directory if it doesn't exist
    if !path_buf.exists() {
        std::fs::create_dir_all(&path_buf)
            .map_err(|e| format!("Failed to create directory: {}", e))?;
    }
    
    let mut folder = state.output_folder.lock()
        .map_err(|e| format!("Failed to lock output_folder: {}", e))?;
    *folder = path_buf;
    
    Ok(())
}

/// Set microphone enabled state
#[tauri::command]
pub async fn set_mic_enabled(app: AppHandle, enabled: bool, state: State<'_, AppState>) -> Result<(), String> {
    {
        let mut mic = state.mic_enabled.lock()
            .map_err(|e| format!("Failed to lock mic_enabled: {}", e))?;
        *mic = enabled;
    }
    
    // The selection already applies to the next local or phone take, even if warming fails.
    if let Err(error) = reinitialize_capturer_if_needed(state).await {
        let _ = events::emit_error(&app, "capture-unavailable", &error);
    }
    
    Ok(())
}

/// Get available audio input devices
#[tauri::command]
pub async fn get_audio_devices() -> Result<Vec<screen_capture::AudioDevice>, String> {
    screen_capture::get_audio_devices()
}

/// Set selected audio device
#[tauri::command]
pub async fn set_audio_device(app: AppHandle, device_id: String, state: State<'_, AppState>) -> Result<(), String> {
    {
        let mut device = state.selected_audio_device.lock()
            .map_err(|e| format!("Failed to lock selected_audio_device: {}", e))?;
        *device = (!device_id.is_empty()).then_some(device_id);
    }
    
    info!("Audio source changed");
    
    if let Err(error) = reinitialize_capturer_if_needed(state).await {
        let _ = events::emit_error(&app, "capture-unavailable", &error);
    }
    
    Ok(())
}

// Do not recreate a stream on every mouse event. A local start always checks
// the prepared configuration against the current selection before reusing it.
pub(crate) fn prepare_moved_frame(app: AppHandle) {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        if local_recording() || crate::remote::active() || state.capturer.lock().unwrap().is_none() {
            return;
        }
        if let Err(error) = tauri::async_runtime::block_on(reinitialize_capturer_if_needed(state)) {
            warn!("Could not warm the moved frame: {error}");
        }
    });
}

/// Helper function to re-initialize capturer when settings change
async fn reinitialize_capturer_if_needed(state: State<'_, AppState>) -> Result<(), String> {
    let current_project = {
        let project = state.current_project.lock()
            .map_err(|e| format!("Failed to lock current_project: {}", e))?;
        project.clone()
    };
    
    if let Some(project_name) = current_project {
        info!("🔄 Re-initializing capturer due to settings change...");
        
        let output_folder = {
            let folder = state.output_folder.lock()
                .map_err(|e| format!("Failed to lock output_folder: {}", e))?;
            folder.clone()
        };
        
        let output_path = output_folder.join(&project_name);
        
        let mic_enabled = {
            let mic = state.mic_enabled.lock()
                .map_err(|e| format!("Failed to lock mic_enabled: {}", e))?;
            *mic
        };
        
        let audio_device_id = {
            let device = state.selected_audio_device.lock()
                .map_err(|e| format!("Failed to lock selected_audio_device: {}", e))?;
            device.clone()
        };
        
        let capture_region = {
            let region = state.capture_region.lock()
                .map_err(|e| format!("Failed to lock capture_region: {}", e))?;
            region.selected
        };
        
        // Create and pre-initialize new capturer
        let mut capturer = ScreenCapturer::new(output_path, mic_enabled, audio_device_id);
        capturer.pre_initialize(capture_region).await
            .map_err(|e| format!("Failed to re-initialize recorder: {}", e))?;
        
        info!("✅ Capturer re-initialized");
        
        // Store in state
        {
            let mut cap = state.capturer.lock()
                .map_err(|e| format!("Failed to lock capturer: {}", e))?;
            *cap = Some(capturer);
        }
    }
    
    Ok(())
}

/// Only a user-initiated access check should request macOS consent.
#[cfg(target_os = "macos")]
#[tauri::command]
pub async fn authorize_capture() -> bool {
    screen_capture::request_screen_access()
}

/// The webview can open only the macOS screen recording pane through this command.
#[cfg(target_os = "macos")]
#[tauri::command]
pub async fn open_screen_recording_settings() -> Result<(), String> {
    tauri_plugin_opener::open_url(
        "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
        None::<&str>,
    )
    .map_err(|error| error.to_string())
}

/// Get current output folder
#[tauri::command]
pub fn get_output_folder(state: State<AppState>) -> Result<String, String> {
    let folder = state.output_folder.lock()
        .map_err(|e| format!("Failed to lock output_folder: {}", e))?;
    Ok(folder.to_string_lossy().to_string())
}

/// Initialize the global hotkey for recording
#[tauri::command]
pub async fn init_hotkey() -> Result<String, String> {
    debug!("Initializing global hotkey...");
    // TODO: This will be implemented when we add full hotkey support
    #[cfg(target_os = "macos")]
    {
        Ok("Hotkey initialized: Cmd+Shift+R".to_string())
    }
    #[cfg(target_os = "windows")]
    {
        Ok("Hotkey initialized: Ctrl+Shift+R".to_string())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Err("Hotkeys not supported on this platform".to_string())
    }
}

/// Keep press and release synchronous at the IPC boundary so quick taps stay ordered.
#[tauri::command]
pub fn start_recording(app: AppHandle, hands_free: Option<bool>) -> Result<(), String> {
    press_shutter(&app, ShutterInput::webview(hands_free))
}

#[tauri::command]
pub fn stop_recording(hands_free: Option<bool>) {
    release_shutter(ShutterInput::webview(hands_free));
}

/// Performance settings structure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerformanceSettings {
    /// Expected maximum time from hotkey press to recording start (includes all overhead)
    pub hotkey_to_recording_threshold_ms: u128,
}

/// Get performance thresholds
#[tauri::command]
pub async fn get_performance_settings() -> Result<PerformanceSettings, String> {
    Ok(PerformanceSettings {
        hotkey_to_recording_threshold_ms: HOTKEY_TO_RECORDING_THRESHOLD_MS,
    })
}

/// Expands a path, replacing a leading ~/ with the user's home directory.
fn expand_home_path(path: &str) -> String {
    if path.starts_with("~/") {
        if let Some(home) = crate::state::dirs::home_dir() {
            home.join(&path[2..]).to_string_lossy().to_string()
        } else {
            path.to_string()
        }
    } else {
        path.to_string()
    }
}

/// Open a folder in the system file explorer
#[tauri::command]
pub async fn open_folder(path: String) -> Result<(), String> {
    // Expand ~ to home directory
    let expanded_path = expand_home_path(&path);
    
    // Verify folder exists
    if !std::path::Path::new(&expanded_path).exists() {
        return Err(format!("The folder {} does not exist.", expanded_path));
    }
    
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&expanded_path)
            .spawn()
            .map_err(|e| format!("Failed to open folder: {}", e))?;
    }
    
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(&expanded_path)
            .spawn()
            .map_err(|e| format!("Failed to open folder: {}", e))?;
    }
    
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(&expanded_path)
            .spawn()
            .map_err(|e| format!("Failed to open folder: {}", e))?;
    }
    
    Ok(())
}

/// Open a file with the system's default application
#[tauri::command]
pub async fn open_file(path: String) -> Result<(), String> {
    // Expand ~ to home directory
    let expanded_path = expand_home_path(&path);
    
    // Verify file exists
    if !std::path::Path::new(&expanded_path).exists() {
        return Err(format!("The file {} does not exist.", expanded_path));
    }
    
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&expanded_path)
            .spawn()
            .map_err(|e| format!("Failed to open file: {}", e))?;
    }
    
    #[cfg(target_os = "windows")]
    {
        tauri_plugin_opener::open_path(&expanded_path, None::<&str>)
            .map_err(|e| format!("Failed to open file: {}", e))?;
    }
    
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(&expanded_path)
            .spawn()
            .map_err(|e| format!("Failed to open file: {}", e))?;
    }
    
    Ok(())
}

#[cfg(target_os = "macos")]
fn display_frame(window: &tauri::WebviewWindow, region: screen_capture::CaptureRegion) -> Result<SelectedFrame, String> {
    let (send, receive) = std::sync::mpsc::channel();
    let overlay = window.clone();
    window.run_on_main_thread(move || {
        let frame = overlay.ns_window().ok().and_then(|pointer| {
            // The overlay owns this NSWindow throughout the synchronous conversion.
            unsafe { screen_capture::frame_on_display(pointer, region) }
        });
        let _ = send.send(frame);
    }).map_err(|e| e.to_string())?;
    let (display_id, region) = receive.recv().ok().flatten()
        .ok_or("Choose a frame that fits on one display.")?;
    Ok(SelectedFrame { display_id, x: region.x, y: region.y, width: region.width, height: region.height })
}

#[cfg(windows)]
fn display_frame(window: &tauri::WebviewWindow, region: screen_capture::CaptureRegion) -> Result<SelectedFrame, String> {
    let screen = window.primary_monitor().map_err(|e| e.to_string())?.ok_or("Primary display unavailable")?;
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    let origin = window.inner_position().map_err(|e| e.to_string())?;
    windows_frame(region, scale, (origin.x, origin.y), (screen.size().width, screen.size().height))
}

/// The WebView reports logical pixels. The capture API needs physical pixels, with a
/// portrait ratio that still passes the remote's one-pixel check at fractional DPI.
#[cfg(any(windows, test))]
fn windows_frame(region: screen_capture::CaptureRegion, scale: f64, origin: (i32, i32), bounds: (u32, u32)) -> Result<SelectedFrame, String> {
    let screen_capture::CaptureRegion { x, y, width, height } = region;
    let to_px = |n: u32| (n as f64 * scale).round() as u32;
    let invalid = "Choose a frame that fits on the primary display.";
    let x = to_px(x).checked_add_signed(origin.0).ok_or(invalid)?;
    let y = to_px(y).checked_add_signed(origin.1).ok_or(invalid)?;
    let mut w = to_px(width);
    let mut h = to_px(height);
    if (16 * i64::from(width) - 9 * i64::from(height)).abs() <= 16 {
        w = (h as f64 * 9.0 / 16.0).round() as u32;
    } else if (9 * i64::from(width) - 16 * i64::from(height)).abs() <= 16 {
        h = (w as f64 * 9.0 / 16.0).round() as u32;
    }
    if w < 16 || h < 16 || w > bounds.0 || h > bounds.1 ||
        x.saturating_add(w) > bounds.0.saturating_add(2) ||
        y.saturating_add(h) > bounds.1.saturating_add(2) {
        return Err(invalid.into());
    }
    Ok(SelectedFrame { display_id: 0, x: x.min(bounds.0 - w), y: y.min(bounds.1 - h), width: w, height: h })
}

#[test]
fn windows_selector_scales_portrait_and_rejects_offscreen_input() {
    let rect = || screen_capture::CaptureRegion { x: 12, y: 30, width: 254, height: 450 };
    let frame = windows_frame(rect(), 1.5, (0, 0), (1920, 1080)).unwrap();
    assert_eq!((frame.x, frame.y, frame.width, frame.height), (18, 45, 380, 675));
    assert!(windows_frame(rect(), 1.5, (1900, 0), (1920, 1080)).is_err());
    assert!(windows_frame(rect(), 1.5, (-100, 0), (1920, 1080)).is_err());
}

/// Set capture region for recording
#[tauri::command]
pub async fn set_capture_region(
    app: AppHandle,
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> Result<(), String> {
    if local_recording() { return Err("Stop recording before reframing.".into()); }
    let frame = display_frame(&window, screen_capture::CaptureRegion { x, y, width, height })?;
    crate::frame::select(&app, Some(frame))?;
    info!("📏 Capture region set: {}x{} at ({}, {})", width, height, x, y);
    
    // Re-initialize capturer with new region
    if let Err(error) = reinitialize_capturer_if_needed(state).await {
        // Frame selection and permission to record it are separate user actions.
        let _ = events::emit_error(&app, "capture-unavailable", &error);
    }
    
    Ok(())
}

/// Clear capture region (return to full screen)
#[tauri::command]
pub async fn clear_capture_region(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    if local_recording() { return Err("Stop recording before reframing.".into()); }
    crate::frame::select(&app, None)?;
    info!("🖥️ Capture region cleared - using full screen");
    
    // Re-initialize capturer for full screen
    if let Err(error) = reinitialize_capturer_if_needed(state).await {
        // Frame selection and permission to record it are separate user actions.
        let _ = events::emit_error(&app, "capture-unavailable", &error);
    }
    
    Ok(())
}

/// Get current capture region
#[tauri::command]
pub async fn get_capture_region(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Option<(u32, u32, u32, u32)>, String> {
    let Some(frame) = state.capture_region.lock().map_err(|e| e.to_string())?.selected else {
        return Ok(None);
    };
    #[cfg(target_os = "macos")]
    if window.label() == "region_selector" {
        let origin = display_frame(&window, screen_capture::CaptureRegion {
            x: 0, y: 0, width: 1, height: 1,
        })?;
        // The menu bar can inset the borderless window below the top of the display.
        if frame.display_id != origin.display_id || frame.x < origin.x || frame.y < origin.y {
            return Ok(None);
        }
        return Ok(Some((frame.x - origin.x, frame.y - origin.y, frame.width, frame.height)));
    }
    #[cfg(windows)]
    if window.label() == "region_selector" {
        let scale = window.scale_factor().map_err(|e| e.to_string())?;
        let point = |n: u32| (n as f64 / scale).round() as u32;
        return Ok(Some((point(frame.x), point(frame.y), point(frame.width), point(frame.height))));
    }
    Ok(Some((frame.x, frame.y, frame.width, frame.height)))
}

/// Open region selector window covering entire screen
#[tauri::command]
pub async fn open_region_selector(
    app: AppHandle,
    aspect_ratio: String,
    scale_to_preset: bool,
) -> Result<(), String> {
    use tauri::{WebviewUrl, WebviewWindowBuilder};
    
    debug!("📏 Opening region selector overlay");
    
    if !matches!(aspect_ratio.as_str(), "none" | "16:9" | "9:16") {
        return Err("Unsupported aspect ratio".into());
    }
    let url = format!("index.html?mode=region-selector&aspectRatio={}&scaleToPreset={}", aspect_ratio, scale_to_preset);
    if let Some(existing) = app.get_webview_window("region_selector") {
        return existing.set_focus().map_err(|e| e.to_string());
    }
    let main = app.get_webview_window("main").ok_or("Main window is unavailable")?;
    #[cfg(windows)]
    let monitor = main.primary_monitor().map_err(|e| e.to_string())?.ok_or("Primary display unavailable")?;
    #[cfg(target_os = "macos")]
    let monitor = main.current_monitor().map_err(|e| e.to_string())?.ok_or("Display unavailable")?;
    let builder = WebviewWindowBuilder::new(&app, "region_selector", WebviewUrl::App(url.into()));
    let builder = builder.transparent(true);
    let window = builder
    .title("Select Capture Region")
    .resizable(false)
    .visible(false)
    .decorations(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .background_color((0, 0, 0, 0).into())
    .focused(true)
    .build()
    .map_err(|e| format!("Failed to create region selector window: {}", e))?;
    #[cfg(windows)]
    if let Err(error) = crate::frame::protect(&window) {
        let _ = window.destroy();
        return Err(error);
    }
    {
        if let Err(error) = crate::frame::selecting(&app, true) {
            let _ = window.destroy();
            return Err(error);
        }
        let host = app.clone();
        window.on_window_event(move |event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                let _ = crate::frame::selecting(&host, false);
            }
        });
    }
    let result = window.set_position(*monitor.position())
        .and_then(|_| window.set_size(*monitor.size()))
        .and_then(|_| window.show())
        .and_then(|_| window.set_focus());
    if result.is_err() {
        let _ = window.destroy();
    }
    result.map_err(|e| e.to_string())
}

/// Close the region selector window
#[tauri::command]
pub async fn close_region_selector(app: AppHandle) -> Result<(), String> {
    debug!("🔒 Closing region selector window");
    
    if let Some(window) = app.get_webview_window("region_selector") {
        window.close().map_err(|e| format!("Failed to close region selector window: {}", e))?;
        debug!("✅ Region selector window closed");
    } else {
        debug!("⚠️ Region selector window not found");
    }
    
    Ok(())
}

// Project management structures
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub name: String,
    pub created_at: String,
    pub video_count: u32,
    pub cover_filename: Option<String>,
    pub duration_ms: u64,
    pub last_modified: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineEntry {
    pub id: String,
    pub filename: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    #[serde(rename = "deletedAt", alias = "deleted_at", skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<String>,
    #[serde(rename = "recordedAt", alias = "recorded_at")]
    pub recorded_at: String,
    #[serde(rename = "durationMs", alias = "duration_ms")]
    pub duration_ms: u64,
    pub aspect_ratio: String,
    pub resolution: Resolution,
    pub mic_enabled: bool,
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checksum: Option<String>, // SHA256 hash for file integrity and rename detection
}

#[cfg(test)]
mod timeline_entry_tests {
    use super::*;
    use serde_json::{json, Value};

    fn original_entry() -> Value {
        json!({
            "id": "one",
            "filename": "recording-1.mp4",
            "recordedAt": "2026-12-01T09:00:00Z",
            "durationMs": 1250,
            "aspect_ratio": "9:16",
            "resolution": { "width": 360, "height": 640 },
            "mic_enabled": false,
            "notes": null,
            "checksum": "existing checksum"
        })
    }

    fn clip(id: &str) -> TimelineEntry {
        let mut entry: TimelineEntry = serde_json::from_value(original_entry()).unwrap();
        entry.id = id.into();
        entry.filename = format!("{id}.mp4");
        entry.checksum = Some(id.into());
        entry
    }

    struct ProjectDir(PathBuf);

    impl ProjectDir {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("pulse-project-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&root).unwrap();
            Self(root)
        }

        fn index(&self) -> PathBuf {
            self.0.join("timeline.json")
        }

        fn read(&self) -> ProjectTimeline {
            read_timeline(&self.index(), "Demo").unwrap()
        }
    }

    impl Drop for ProjectDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn finishing_a_slow_scan_keeps_edits_and_recordings_saved_during_the_probe() {
        let project = ProjectDir::new();
        for id in ["a", "b"] {
            append_recording(&project.index(), "Demo", clip(id)).unwrap();
        }
        update_timeline(&project.index(), "Demo", |timeline| {
            timeline.metadata.tags = Some(vec!["release".into()]);
            Ok(1)
        })
        .unwrap();
        let mut edited = project.read();
        let original = edited.entries.clone();
        let known = edited
            .entries
            .iter()
            .map(|e| (e.filename.clone(), e.id.clone()))
            .collect();
        let files = ["a", "b", "phone", "local"]
            .into_iter()
            .map(|id| (format!("{id}.mp4"), id.into()))
            .collect();
        for id in ["phone", "local"] {
            fs::write(project.0.join(format!("{id}.mp4")), id).unwrap();
        }

        // While the phone's duration is being measured, the user edits the
        // original rows and a newer recording finishes outside this scan.
        edited.entries.reverse();
        edited.entries[0].label = Some("Opening".into());
        edited.entries[1].deleted = true;
        edited.entries[1].deleted_at = Some("2026-12-28T10:00:00Z".into());
        edit_timeline(&project.index(), "Demo", &original, edited.entries).unwrap();
        let mut local = clip("local");
        local.duration_ms = 321;
        append_recording(&project.index(), "Demo", local).unwrap();
        append_recording(&project.index(), "Demo", clip("later")).unwrap();
        let finish = || {
            commit_scan(
                &project.0,
                "Demo",
                &known,
                &files,
                vec![clip("phone"), clip("local")],
            )
            .unwrap()
        };
        assert_eq!(finish(), 1);
        assert_eq!(finish(), 0, "A second watcher must not duplicate imports");

        let saved = project.read();
        assert_eq!(
            saved
                .entries
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>(),
            ["b", "a", "local", "later", "phone"]
        );
        assert_eq!(saved.entries[0].label.as_deref(), Some("Opening"));
        assert!(saved.entries[1].deleted);
        assert_eq!(
            saved.entries[1].deleted_at.as_deref(),
            Some("2026-12-28T10:00:00Z")
        );
        assert_eq!(saved.metadata.tags.unwrap(), ["release"]);
        assert_eq!(saved.metadata.total_videos, 4);
        assert_eq!(saved.metadata.total_duration, 3 * 1250 + 321);
    }

    #[test]
    fn a_recording_between_edit_load_and_save_survives_with_its_native_metadata() {
        let project = ProjectDir::new();
        let path = project.index();
        append_recording(&path, "Demo", clip("a")).unwrap();
        let mut edit = project.read();
        let original = edit.entries.clone();
        edit.entries[0].label = Some("Edited".into());
        let mut native = clip("a");
        native.duration_ms = 456;
        native.mic_enabled = true;
        append_recording(&path, "Demo", native).unwrap();
        append_recording(&path, "Demo", clip("new")).unwrap();
        edit_timeline(&path, "Demo", &original, edit.entries).unwrap();
        let saved = project.read();
        assert_eq!(saved.entries.len(), 2);
        assert_eq!(saved.entries[0].label.as_deref(), Some("Edited"));
        assert!(saved.entries[0].mic_enabled);
        assert_eq!(saved.entries[1].id, "new");
        assert_eq!(saved.metadata.total_duration, 456 + 1250);
    }

    #[test]
    fn an_append_cannot_hide_an_intervening_clip_edit() {
        let project = ProjectDir::new();
        let path = project.index();
        for id in ["a", "b"] {
            append_recording(&path, "Demo", clip(id)).unwrap();
        }
        let original = project.read().entries;
        let mut changed = original.clone();
        changed[0].label = Some("Keep this label".into());
        changed[1].deleted = true;
        changed[1].deleted_at = Some("2026-12-28T10:00:00Z".into());
        edit_timeline(&path, "Demo", &original, changed).unwrap();
        append_recording(&path, "Demo", clip("new")).unwrap();
        let before_save = fs::read(&path).unwrap();

        let mut stale = original.clone();
        stale.reverse();
        assert!(edit_timeline(&path, "Demo", &original, stale).is_err());
        assert_eq!(fs::read(path).unwrap(), before_save);
    }

    #[test]
    fn a_case_only_rename_keeps_one_edited_row() {
        let project = ProjectDir::new();
        let path = project.index();
        let mut original = clip("take");
        original.label = Some("Intro".into());
        fs::write(project.0.join("take.mp4"), b"take").unwrap();
        append_recording(&path, "Demo", original).unwrap();
        fs::rename(project.0.join("take.mp4"), project.0.join("Take.mp4")).unwrap();
        let mut scanned = clip("take");
        scanned.id = "new-scan".into();
        scanned.filename = "Take.mp4".into();
        let known = HashMap::from([("take.mp4".into(), "take".into())]);
        let files = HashMap::from([("Take.mp4".into(), "take".into())]);
        commit_scan(&project.0, "Demo", &known, &files, vec![scanned]).unwrap();
        let saved = project.read();
        assert_eq!(saved.entries.len(), 1);
        assert_eq!(saved.entries[0].filename, "Take.mp4");
        assert_eq!(saved.entries[0].id, "take");
        assert_eq!(saved.entries[0].label.as_deref(), Some("Intro"));
        assert_eq!(saved.metadata.total_duration, 1250);
    }

    #[test]
    fn concurrent_appends_do_not_replace_one_another() {
        let project = ProjectDir::new();
        let barrier = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for id in ["a", "b", "c", "d"] {
                let barrier = &barrier;
                let path = project.index();
                scope.spawn(move || {
                    barrier.wait();
                    append_recording(&path, "Demo", clip(id)).unwrap();
                });
            }
        });
        assert_eq!(project.read().metadata.total_videos, 4);
    }

    #[test]
    fn older_entries_stay_visible_and_round_trip_unchanged() {
        let original = original_entry();
        let entry: TimelineEntry = serde_json::from_value(original.clone()).unwrap();
        assert!(!entry.deleted);
        assert_eq!(serde_json::to_value(entry).unwrap(), original);
    }

    #[test]
    fn edits_and_soft_deletion_survive_reload_without_changing_the_file_reference() {
        let mut edited = original_entry();
        edited["label"] = json!("Café — take 2");
        edited["deleted"] = json!(true);
        edited["deletedAt"] = json!("2026-12-01T09:01:00Z");
        let entry: TimelineEntry = serde_json::from_value(edited.clone()).unwrap();
        let saved = serde_json::to_string(&entry).unwrap();
        let restored: TimelineEntry = serde_json::from_str(&saved).unwrap();
        assert!(restored.deleted);
        assert_eq!(serde_json::to_value(restored).unwrap(), edited);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Resolution {
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectTimeline {
    #[serde(rename = "projectName", alias = "project_name")]
    pub project_name: String,
    #[serde(rename = "createdAt", alias = "created_at")]
    pub created_at: String,
    #[serde(rename = "lastModified", alias = "last_modified")]
    pub last_modified: String,
    pub entries: Vec<TimelineEntry>,
    pub metadata: TimelineMetadata,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineMetadata {
    #[serde(rename = "totalVideos", alias = "total_videos")]
    pub total_videos: u32,
    #[serde(rename = "totalDuration", alias = "total_duration")]
    pub total_duration: u64,
    #[serde(rename = "defaultAspectRatio", alias = "default_aspect_ratio")]
    pub default_aspect_ratio: Option<String>,
    pub tags: Option<Vec<String>>,
}

impl ProjectTimeline {
    fn update_totals(&mut self) {
        let visible = self.entries.iter().filter(|entry| !entry.deleted);
        self.metadata.total_videos = visible.clone().count() as u32;
        self.metadata.total_duration = visible.map(|entry| entry.duration_ms).sum();
    }
}

/// Get all available projects in the output folder
#[tauri::command]
pub async fn get_projects(state: State<'_, AppState>) -> Result<Vec<Project>, String> {
    use log::{info, debug};
    
    info!("🔍 Starting get_projects");
    
    let output_folder = {
        let folder = state.output_folder.lock().map_err(|e| format!("Failed to lock output folder: {}", e))?;
        folder.clone()
    };

    debug!("📁 Output folder: {:?}", output_folder);

    let mut projects = Vec::new();

    if !output_folder.exists() {
        info!("📁 Output folder doesn't exist, returning empty list");
        return Ok(projects);
    }

    let entries = fs::read_dir(&output_folder).map_err(|e| format!("Failed to read output folder: {}", e))?;
    
    debug!("📂 Reading directory entries...");
    let mut dir_count = 0;

    for entry in entries {
        let entry = entry.map_err(|e| format!("Failed to read directory entry: {}", e))?;
        let path = entry.path();

        if path.is_dir() {
            dir_count += 1;
            let project_name = path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Unknown")
                .to_string();

            debug!("📁 Processing project directory: {}", project_name);

            // Check for timeline.json file
            let timeline_path = path.join("timeline.json");
            
            if timeline_path.exists() {
                debug!("📄 Found timeline.json for {}", project_name);
                // Read timeline to get project info
                match fs::read_to_string(&timeline_path) {
                    Ok(content) => {
                        debug!("📖 Read timeline content ({} bytes) for {}", content.len(), project_name);
                        match serde_json::from_str::<ProjectTimeline>(&content) {
                            Ok(mut timeline) => {
                                timeline.update_totals();
                                debug!("✅ Parsed timeline for {} ({} videos)", project_name, timeline.metadata.total_videos);
                                projects.push(Project {
                                    name: project_name,
                                    created_at: timeline.created_at,
                                    video_count: timeline.metadata.total_videos,
                                    cover_filename: timeline.entries.iter()
                                        .find(|entry| !entry.deleted)
                                        .map(|entry| entry.filename.clone()),
                                    duration_ms: timeline.metadata.total_duration,
                                    last_modified: timeline.last_modified,
                                });
                            }
                            Err(e) => {
                                debug!("❌ Failed to parse timeline JSON for {}: {}", project_name, e);
                                // Invalid timeline, create default project entry
                                let now = chrono::Utc::now().to_rfc3339();
                                projects.push(Project {
                                    name: project_name,
                                    created_at: now.clone(),
                                    video_count: 0,
                                    cover_filename: None,
                                    duration_ms: 0,
                                    last_modified: now,
                                });
                            }
                        }
                    }
                    Err(e) => {
                        debug!("❌ Failed to read timeline file for {}: {}", project_name, e);
                        // Can't read timeline, create default project entry
                        let now = chrono::Utc::now().to_rfc3339();
                        projects.push(Project {
                            name: project_name,
                            created_at: now.clone(),
                            video_count: 0,
                            cover_filename: None,
                            duration_ms: 0,
                            last_modified: now,
                        });
                    }
                }
            } else {
                debug!("📄 No timeline.json found for {}, creating default entry", project_name);
                // No timeline file, create default project entry
                let now = chrono::Utc::now().to_rfc3339();
                projects.push(Project {
                    name: project_name,
                    created_at: now.clone(),
                    video_count: 0,
                    cover_filename: None,
                    duration_ms: 0,
                    last_modified: now,
                });
            }
        }
    }

    debug!("📋 Found {} project directories total", dir_count);
    
    // Sort projects by last modified date (newest first)
    debug!("🔄 Sorting {} projects by last modified date", projects.len());
    projects.sort_by(|a, b| b.last_modified.cmp(&a.last_modified));

    info!("✅ Finished get_projects: {} projects returned", projects.len());
    Ok(projects)
}

/// Create a new project
#[tauri::command]
pub async fn create_project(project_name: String, state: State<'_, AppState>) -> Result<(), String> {
    let _destination = lock_destination(&LOCAL_SHUTTER)?;
    if project_name.trim().is_empty() {
        return Err("Project name cannot be empty".to_string());
    }

    let project_name = project_name.trim().to_string();

    // Validate project name (no special characters that would cause filesystem issues)
    if project_name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) {
        return Err("Project name contains invalid characters".to_string());
    }

    let output_folder = {
        let folder = state.output_folder.lock().map_err(|e| format!("Failed to lock output folder: {}", e))?;
        folder.clone()
    };

    let project_folder = output_folder.join(&project_name);

    if project_folder.exists() {
        return Err("Project already exists".to_string());
    }

    // Create project folder
    fs::create_dir_all(&project_folder).map_err(|e| format!("Failed to create project folder: {}", e))?;

    // Create initial timeline.json
    let now = chrono::Utc::now().to_rfc3339();
    let timeline = ProjectTimeline {
        project_name: project_name.clone(),
        created_at: now.clone(),
        last_modified: now,
        entries: Vec::new(),
        metadata: TimelineMetadata {
            total_videos: 0,
            total_duration: 0,
            default_aspect_ratio: None,
            tags: None,
        },
    };

    let timeline_path = project_folder.join("timeline.json");
    let timeline_json = serde_json::to_string_pretty(&timeline)
        .map_err(|e| format!("Failed to serialize timeline: {}", e))?;

    fs::write(&timeline_path, timeline_json)
        .map_err(|e| format!("Failed to write timeline.json: {}", e))?;

    // Set as current project
    {
        let mut current = state.current_project.lock().map_err(|e| format!("Failed to lock current project: {}", e))?;
        *current = Some(project_name);
    }

    Ok(())
}

/// Set the current project
#[tauri::command]
pub async fn set_current_project(project_name: String, app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    use log::{info, debug};
    
    info!("🎯 Setting current project to: {}", project_name);
    let start_time = std::time::Instant::now();
    
    let output_folder = {
        let folder = state.output_folder.lock().map_err(|e| format!("Failed to lock output folder: {}", e))?;
        folder.clone()
    };

    let project_folder = output_folder.join(&project_name);

    if !project_folder.exists() {
        let elapsed = start_time.elapsed();
        debug!("❌ Project folder doesn't exist after {:.1}ms", elapsed.as_millis() as f32);
        return Err("Project does not exist".to_string());
    }

    {
        let _destination = lock_destination(&LOCAL_SHUTTER)?;
        let mut current = state.current_project.lock().map_err(|e| format!("Failed to lock current project: {}", e))?;
        *current = Some(project_name.clone());
        IS_INITIALIZING.store(true, Ordering::SeqCst);
    }
    
    let project_set_time = start_time.elapsed();
    debug!("📝 Project state updated in {:.1}ms", project_set_time.as_millis() as f32);
    
    // Pre-initialize capturer for instant recording startup
    info!("⚡ Pre-initializing capturer for project: {}", project_name);
    
    let output_path = output_folder.join(&project_name);
    
    let mic_enabled = {
        let mic = state.mic_enabled.lock().map_err(|e| format!("Failed to lock mic_enabled: {}", e))?;
        *mic
    };
    
    let audio_device_id = {
        let device = state.selected_audio_device.lock().map_err(|e| format!("Failed to lock selected_audio_device: {}", e))?;
        device.clone()
    };
    
    let capture_region = {
        let region = state.capture_region.lock().map_err(|e| format!("Failed to lock capture_region: {}", e))?;
        region.selected
    };
    
    let capturer_create_time = start_time.elapsed();
    debug!("📱 Creating capturer after {:.1}ms", capturer_create_time.as_millis() as f32);
    
    let capturer_init_start = start_time.elapsed();
    debug!("⚡ Starting capturer pre-initialization in background after {:.1}ms (this may take 2-3 seconds)", capturer_init_start.as_millis() as f32);
    
    // Update status to initializing
    {
        if let Ok(mut status) = state.pre_init_status.lock() {
            *status = PreInitStatus::Initializing;
            let _ = events::emit_pre_init_status(&app, "Initializing");
        }
        // Update last activity
        if let Ok(mut activity) = state.last_activity.lock() {
            *activity = Instant::now();
        }
    }
    
    // Clone app handle for async block
    let app_clone = app.clone();
    
    // Pre-initialize in background (don't block UI)
    tauri::async_runtime::spawn(async move {
        // Create capturer inside the background task
        let mut capturer = ScreenCapturer::new(output_path, mic_enabled, audio_device_id);
        
        let bg_start = std::time::Instant::now();
        match capturer.pre_initialize(capture_region).await {
            Ok(()) => {
                let bg_elapsed = bg_start.elapsed();
                info!("✅ Capturer pre-initialized in background in {:.1}ms and ready for instant recording", bg_elapsed.as_millis() as f32);
                
                // Store the initialized capturer in state
                if let Some(app_state) = app.try_state::<AppState>() {
                    if let Ok(mut cap) = app_state.capturer.lock() {
                        *cap = Some(capturer);
                    } else {
                        warn!("⚠️  Failed to lock capturer state");
                    }
                    
                    // Update status to ready
                    if let Ok(mut status) = app_state.pre_init_status.lock() {
                        *status = PreInitStatus::Ready;
                        let _ = events::emit_pre_init_status(&app_clone, "Ready");
                    }
                } else {
                    warn!("⚠️  Failed to get app state");
                }
                
                // Clear initializing flag - ready to record
                IS_INITIALIZING.store(false, Ordering::SeqCst);
            }
            Err(e) => {
                let bg_elapsed = bg_start.elapsed();
                warn!("⚠️  Failed to pre-initialize capturer in background after {:.1}ms: {}", bg_elapsed.as_millis() as f32, e);
                let _ = events::emit_error(&app_clone, "capture-unavailable", &e);
                
                // Update status back to not initialized on error
                if let Some(app_state) = app_clone.try_state::<AppState>() {
                    if let Ok(mut status) = app_state.pre_init_status.lock() {
                        *status = PreInitStatus::NotInitialized;
                        let _ = events::emit_pre_init_status(&app_clone, "NotInitialized");
                    }
                }
                
                IS_INITIALIZING.store(false, Ordering::SeqCst); // Clear flag on error
            }
        }
    });

    let total_time = start_time.elapsed();
    info!("🎯 set_current_project completed in {:.1}ms total (capturer initializing in background)", total_time.as_millis() as f32);
    Ok(())
}

/// Get the current project
#[tauri::command]
pub async fn get_current_project(state: State<'_, AppState>) -> Result<Option<String>, String> {
    use log::debug;
    
    debug!("🔍 Getting current project");
    let current = state.current_project.lock().map_err(|e| format!("Failed to lock current project: {}", e))?;
    debug!("📋 Current project: {:?}", current);
    Ok(current.clone())
}

/// Get timeline for a specific project
#[tauri::command]
pub async fn get_project_timeline(project_name: String, state: State<'_, AppState>) -> Result<ProjectTimeline, String> {
    let output_folder = {
        let folder = state.output_folder.lock().map_err(|e| format!("Failed to lock output folder: {}", e))?;
        folder.clone()
    };

    let timeline_path = output_folder.join(&project_name).join("timeline.json");

    if !timeline_path.exists() {
        return Err("Timeline not found".to_string());
    }

    let content = fs::read_to_string(&timeline_path)
        .map_err(|e| format!("Failed to read timeline: {}", e))?;

    let timeline: ProjectTimeline = serde_json::from_str(&content)
        .map_err(|e| format!("Failed to parse timeline: {}", e))?;

    Ok(timeline)
}

/// Calculate SHA256 checksum of a file
fn calculate_file_checksum(file_path: &PathBuf) -> Result<String, String> {
    let mut file = fs::File::open(file_path)
        .map_err(|e| format!("Failed to open file for checksum: {}", e))?;
    
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 8192]; // 8KB buffer for efficient reading
    
    loop {
        let bytes_read = file.read(&mut buffer)
            .map_err(|e| format!("Failed to read file for checksum: {}", e))?;
        
        if bytes_read == 0 {
            break;
        }
        
        hasher.update(&buffer[..bytes_read]);
    }
    
    let result = hasher.finalize();
    Ok(format!("{:x}", result))
}

/// Save timeline for a specific project
#[tauri::command]
pub async fn save_project_timeline(
    project_name: String,
    original: Vec<TimelineEntry>,
    entries: Vec<TimelineEntry>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let output_folder = {
        let folder = state.output_folder.lock().map_err(|e| format!("Failed to lock output folder: {}", e))?;
        folder.clone()
    };

    let timeline_path = output_folder.join(&project_name).join("timeline.json");

    edit_timeline(&timeline_path, &project_name, &original, entries)
}

fn read_timeline(path: &std::path::Path, name: &str) -> Result<ProjectTimeline, String> {
    match fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map_err(|e| format!("Failed to parse timeline: {e}"))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let now = chrono::Utc::now().to_rfc3339();
            Ok(ProjectTimeline {
                project_name: name.to_owned(),
                created_at: now.clone(),
                last_modified: now,
                entries: Vec::new(),
                metadata: TimelineMetadata {
                    total_videos: 0,
                    total_duration: 0,
                    default_aspect_ratio: None,
                    tags: None,
                },
            })
        }
        Err(e) => Err(format!("Failed to read timeline: {e}")),
    }
}

// Only the final read, merge and publish share a lock. Movie probes and hashes
// can run concurrently with clip edits, local recording and other scans.
fn update_timeline(
    path: &std::path::Path,
    name: &str,
    apply: impl FnOnce(&mut ProjectTimeline) -> Result<u32, String>,
) -> Result<u32, String> {
    static WRITES: Mutex<()> = Mutex::new(());
    let _write = WRITES.lock().map_err(|_| "Could not lock the timeline.")?;
    let mut latest = read_timeline(path, name)?;
    let changes = apply(&mut latest)?;
    if changes != 0 {
        latest.last_modified = chrono::Utc::now().to_rfc3339();
        latest.update_totals();
        let json = serde_json::to_vec_pretty(&latest)
            .map_err(|e| format!("Failed to serialize timeline: {e}"))?;
        // Readers (including the clip sharing bridge) must see a complete file.
        let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        fs::write(&temp, json)
            .and_then(|_| fs::rename(&temp, path))
            .map_err(|e| {
                let _ = fs::remove_file(temp);
                format!("Failed to save timeline: {e}")
            })?;
    }
    Ok(changes)
}

fn edit_timeline(
    path: &std::path::Path,
    name: &str,
    original: &[TimelineEntry],
    mut edited: Vec<TimelineEntry>,
) -> Result<(), String> {
    update_timeline(path, name, |latest| {
        // Compare the rows the user actually saw, in their original order.
        // A recorder may append takes or refine media metadata independently.
        let changed = "The project changed. Refresh it before editing clips.";
        let existing = latest.entries.get_mut(..original.len()).ok_or(changed)?;
        if edited.len() != original.len()
            || existing.iter().zip(original).any(|(current, base)| {
                current.id != base.id
                    || current.filename != base.filename
                    || current.label != base.label
                    || current.deleted != base.deleted
                    || current.deleted_at != base.deleted_at
            })
        {
            return Err(changed.into());
        }
        let mut by_id: HashMap<_, _> = existing.iter().map(|e| (&e.id, e)).collect();
        for edit in &mut edited {
            let current = by_id.remove(&edit.id).ok_or(changed)?;
            if current.filename != edit.filename {
                return Err(changed.into());
            }
            *edit = TimelineEntry {
                label: edit.label.take(),
                deleted: edit.deleted,
                deleted_at: edit.deleted_at.take(),
                ..current.clone()
            };
        }
        existing.swap_with_slice(&mut edited);
        Ok(1)
    })
    .map(|_| ())
}

/// Reconcile timeline with actual files in project folder
/// This function:
/// 1. Detects deleted files and removes them from timeline
/// 2. Detects new files and adds them to timeline
/// 3. Uses checksums to detect renamed files
/// 4. Updates/calculates checksums for all files
#[tauri::command]
pub async fn reconcile_project_timeline(project_name: String, state: State<'_, AppState>) -> Result<u32, String> {
    let output_folder = {
        let folder = state.output_folder.lock().map_err(|e| format!("Failed to lock output folder: {}", e))?;
        folder.clone()
    };

    let project_folder = output_folder.join(&project_name);
    let timeline_path = project_folder.join("timeline.json");

    if !project_folder.exists() {
        return Err("Project folder does not exist".to_string());
    }

    // This snapshot only decides what to probe. Never publish it after an await.
    let known: HashMap<_, _> = read_timeline(&timeline_path, &project_name)?
        .entries
        .into_iter()
        .map(|entry| (entry.filename, entry.id))
        .collect();

    // Get all video files in the project folder with their checksums
    let entries = fs::read_dir(&project_folder).map_err(|e| format!("Failed to read project folder: {}", e))?;
    
    let mut actual_files: HashMap<String, String> = HashMap::new(); // filename -> checksum
    for entry in entries {
        let entry = entry.map_err(|e| format!("Failed to read directory entry: {}", e))?;
        let path = entry.path();
        
        if path.is_file() {
            if let Some(extension) = path.extension() {
                let ext_str = extension.to_string_lossy().to_lowercase();
                if matches!(ext_str.as_str(), "mp4" | "mov" | "avi" | "mkv" | "webm" | "m4v") {
                    if let Some(filename) = path.file_name() {
                        let filename_str = filename.to_string_lossy().to_string();
                        // Calculate checksum for the file
                        if let Ok(checksum) = calculate_file_checksum(&path) {
                            actual_files.insert(filename_str, checksum);
                        } else {
                            warn!("⚠️  Failed to calculate checksum for {}", filename_str);
                        }
                    }
                }
            }
        }
    }

    let mut additions = Vec::new();
    for (filename, checksum) in &actual_files {
        if !known.contains_key(filename) {
            let file_path = project_folder.join(filename);
            
            // Try to get file metadata
            let metadata = fs::metadata(&file_path);
            let (created_time, file_size) = if let Ok(meta) = metadata {
                let created = meta.created().unwrap_or(std::time::SystemTime::now());
                let size = meta.len();
                (created, size)
            } else {
                (std::time::SystemTime::now(), 0)
            };

            // Convert system time to RFC3339 string
            let created_rfc3339 = match created_time.duration_since(std::time::UNIX_EPOCH) {
                Ok(duration) => {
                    let datetime = chrono::DateTime::<chrono::Utc>::from_timestamp(duration.as_secs() as i64, 0);
                    datetime.map(|dt| dt.to_rfc3339()).unwrap_or_else(|| chrono::Utc::now().to_rfc3339())
                }
                Err(_) => chrono::Utc::now().to_rfc3339(),
            };

            // Try to detect video properties from filename patterns
            let (aspect_ratio, width, height) = detect_video_properties_from_filename(filename);

            // Create timeline entry for new file
            let entry_id = uuid::Uuid::new_v4().to_string();
            
            #[cfg(not(windows))]
            let measured = calculate_video_duration(&file_path);
            // Windows needs a COM worker separate from the WebView's single-threaded apartment.
            #[cfg(windows)]
            let measured = tauri::async_runtime::spawn_blocking(move || {
                calculate_video_duration(&file_path)
            })
            .await
            .map_err(|e| format!("Duration reader stopped: {e}"))
            .and_then(|result| result);
            let duration_ms = match measured {
                Ok(duration) => {
                    info!("📊 Calculated actual video duration: {}ms", duration);
                    duration
                },
                Err(e) => {
                    warn!("⚠️ Failed to calculate video duration, using file size estimate: {}", e);
                    estimate_duration_from_file_size(file_size)
                }
            };

            let entry = TimelineEntry {
                id: entry_id,
                filename: filename.clone(),
                label: None,
                deleted: false,
                deleted_at: None,
                recorded_at: created_rfc3339,
                duration_ms,
                aspect_ratio,
                resolution: Resolution { width, height },
                mic_enabled: true,
                notes: Some("Added during timeline reconciliation".to_string()),
                checksum: Some(checksum.clone()),
            };

            additions.push(entry);
        }
    }

    commit_scan(&project_folder, &project_name, &known, &actual_files, additions)
}

fn commit_scan(
    folder: &std::path::Path,
    name: &str,
    known: &HashMap<String, String>,
    files: &HashMap<String, String>,
    mut additions: Vec<TimelineEntry>,
) -> Result<u32, String> {
    update_timeline(&folder.join("timeline.json"), name, |latest| {
        let mut changes = 0;
        let present: HashSet<_> = latest.entries.iter().map(|e| &e.filename).collect();
        additions.retain(|entry| {
            !present.contains(&entry.filename) && folder.join(&entry.filename).is_file()
        });
        latest.entries.retain_mut(|entry| {
            // A newer scan or a completed local take can own a file outside
            // this scan, including one we were still measuring.
            if known.get(&entry.filename) != Some(&entry.id) {
                return true;
            }
            if let Some(sum) = files.get(&entry.filename) {
                if entry.checksum.as_ref() != Some(sum) {
                    entry.checksum = Some(sum.clone());
                    changes += 1;
                }
                return true;
            }
            let old = folder.join(&entry.filename);
            match old.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Ok(info) if info.is_file() => {
                    // On case-insensitive volumes the old spelling can still open
                    // the renamed file. Ask the filesystem for the stored spelling
                    // so distinct files on case-sensitive volumes stay separate.
                    if let Ok(actual) = old.canonicalize() {
                        if let Some(index) = additions.iter().position(|candidate| {
                            actual.file_name() == Some(std::ffi::OsStr::new(&candidate.filename))
                        }) {
                            let renamed = additions.swap_remove(index);
                            entry.filename = renamed.filename;
                            entry.checksum = renamed.checksum;
                            changes += 1;
                        }
                    }
                    return true;
                }
                // An unavailable file or symlink is not evidence of deletion.
                _ => return true,
            }
            changes += 1;
            if let Some(index) = additions.iter().position(|candidate| {
                entry.checksum.is_some() && candidate.checksum == entry.checksum
            }) {
                entry.filename = additions.swap_remove(index).filename;
                return true;
            }
            false
        });
        additions.sort_by(|a, b| a.recorded_at.cmp(&b.recorded_at));
        changes += additions.len() as u32;
        latest.entries.extend(additions);
        Ok(changes)
    })
}

// Helper function to detect video properties from filename
fn detect_video_properties_from_filename(filename: &str) -> (String, u32, u32) {
    let lower = filename.to_lowercase();
    
    // Look for common resolution patterns in filename
    if lower.contains("1920x1080") || lower.contains("1080p") || lower.contains("fhd") {
        ("16:9".to_string(), 1920, 1080)
    } else if lower.contains("2560x1440") || lower.contains("1440p") || lower.contains("qhd") {
        ("16:9".to_string(), 2560, 1440)
    } else if lower.contains("3840x2160") || lower.contains("4k") || lower.contains("uhd") {
        ("16:9".to_string(), 3840, 2160)
    } else if lower.contains("1080x1920") || lower.contains("vertical") || lower.contains("portrait") {
        ("9:16".to_string(), 1080, 1920)
    } else if lower.contains("1440x2560") {
        ("9:16".to_string(), 1440, 2560)
    } else if lower.contains("2160x3840") {
        ("9:16".to_string(), 2160, 3840)
    } else {
        // Default to common recording resolution
        ("16:9".to_string(), 1920, 1080)
    }
}

// Helper function to calculate actual video duration from file
#[cfg(target_os = "macos")]
fn calculate_video_duration(file_path: &std::path::Path) -> Result<u64, String> {
    use std::process::Command;
    
    // Use ffprobe to get actual video duration
    let output = Command::new("ffprobe")
        .args([
            "-v", "quiet",
            "-show_entries", "format=duration",
            "-of", "csv=p=0",
            file_path.to_str().ok_or("Invalid file path")?
        ])
        .output()
        .map_err(|e| format!("Failed to run ffprobe: {}", e))?;
    
    if !output.status.success() {
        return Err("ffprobe failed to read video duration".to_string());
    }
    
    let duration_str = String::from_utf8_lossy(&output.stdout);
    let duration_seconds: f64 = duration_str.trim().parse()
        .map_err(|e| format!("Failed to parse duration: {}", e))?;
    
    Ok((duration_seconds * 1000.0) as u64) // Convert to milliseconds
}

#[cfg(windows)]
use screen_capture::video_duration_ms as calculate_video_duration;

#[cfg(not(any(windows, target_os = "macos")))]
fn calculate_video_duration(_file_path: &std::path::Path) -> Result<u64, String> {
    Err("No video metadata reader is available on this platform.".into())
}

#[cfg(all(test, windows))]
#[test]
fn an_empty_movie_has_no_measured_duration() {
    let path = std::env::temp_dir().join(format!("Pulse-empty-{}.mp4", uuid::Uuid::new_v4()));
    drop(fs::File::create_new(&path).unwrap());
    let duration = calculate_video_duration(&path);
    fs::remove_file(path).unwrap();
    assert!(duration.is_err(), "Only reconciliation may supply an estimate");
}

// Helper function to estimate duration from file size (fallback)
fn estimate_duration_from_file_size(file_size: u64) -> u64 {
    // Very rough estimate: assume ~1MB per second for typical screen recordings
    let estimated_seconds = (file_size / (1024 * 1024)).max(1); // At least 1 second
    estimated_seconds * 1000 // Convert to milliseconds
}

/// Add a recording entry to the current project's timeline
/// This is the proper place for duration management - the timeline system handles
/// all duration calculations, storage, and metadata management.
#[tauri::command]
pub async fn add_timeline_entry(
    filename: String,
    duration_ms: u64,
    aspect_ratio: String,
    width: u32,
    height: u32,
    state: State<'_, AppState>
) -> Result<(), String> {
    let (output_folder, current_project) = {
        let folder = state.output_folder.lock().map_err(|e| format!("Failed to lock output folder: {}", e))?;
        let project = state.current_project.lock().map_err(|e| format!("Failed to lock current project: {}", e))?;
        (folder.clone(), project.clone())
    };

    let project_name = current_project.ok_or("No current project set")?;
    let timeline_path = output_folder.join(&project_name).join("timeline.json");

    // The timeline badge describes the microphone specifically, even with system audio enabled.
    let mic_enabled = {
        let enabled = *state.mic_enabled.lock().map_err(|e| format!("Failed to lock mic enabled: {}", e))?;
        let device = state.selected_audio_device.lock().map_err(|e| format!("Failed to lock audio source: {}", e))?;
        screen_capture::AudioSource::selected(enabled, device.as_deref()) == screen_capture::AudioSource::Microphone
    };

    // Calculate checksum for the newly recorded file
    let file_path = output_folder.join(&project_name).join(&filename);
    let checksum = calculate_file_checksum(&file_path).ok(); // Optional, may fail if file is still being written

    // Create new entry
    let entry_id = uuid::Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();

    let entry = TimelineEntry {
        id: entry_id,
        filename,
        label: None,
        deleted: false,
        deleted_at: None,
        recorded_at: now.clone(),
        duration_ms,
        aspect_ratio,
        resolution: Resolution { width, height },
        mic_enabled,
        notes: None,
        checksum,
    };

    append_recording(&timeline_path, &project_name, entry)
}

fn append_recording(
    path: &std::path::Path,
    name: &str,
    entry: TimelineEntry,
) -> Result<(), String> {
    update_timeline(path, name, |latest| {
        if let Some(current) = latest
            .entries
            .iter_mut()
            .find(|e| e.filename == entry.filename)
        {
            // A watcher may have imported this file while the recorder hashed it.
            // Keep the row's identity, labels, deletion state and manual order.
            current.duration_ms = entry.duration_ms;
            current.aspect_ratio = entry.aspect_ratio;
            current.resolution = entry.resolution;
            current.mic_enabled = entry.mic_enabled;
            if entry.checksum.is_some() {
                current.checksum = entry.checksum;
            }
        } else {
            latest.entries.push(entry);
        }
        Ok(1)
    })
    .map(|_| ())
}

/// Get the current pre-initialization status
#[tauri::command]
pub async fn get_pre_init_status(state: State<'_, AppState>) -> Result<String, String> {
    let status = state.pre_init_status.lock().map_err(|e| format!("Failed to lock pre_init_status: {}", e))?;
    // Match the values sent by pre-init-status-changed.
    Ok(format!("{status:?}"))
}

/// Get the idle timeout setting in minutes
#[tauri::command]
pub async fn get_idle_timeout_mins(state: State<'_, AppState>) -> Result<u32, String> {
    let timeout = state.idle_timeout_mins.lock().map_err(|e| format!("Failed to lock idle_timeout_mins: {}", e))?;
    Ok(*timeout)
}

/// Set the idle timeout setting in minutes
#[tauri::command]
pub async fn set_idle_timeout_mins(timeout_mins: u32, state: State<'_, AppState>) -> Result<(), String> {
    let mut timeout = state.idle_timeout_mins.lock().map_err(|e| format!("Failed to lock idle_timeout_mins: {}", e))?;
    *timeout = timeout_mins;
    info!("⏰ Idle timeout set to {} minutes", timeout_mins);
    Ok(())
}

/// Update last activity timestamp (called on user interactions)
#[tauri::command] 
pub async fn update_activity(state: State<'_, AppState>) -> Result<(), String> {
    let mut activity = state.last_activity.lock().map_err(|e| format!("Failed to lock last_activity: {}", e))?;
    *activity = Instant::now();
    debug!("📱 User activity updated");
    Ok(())
}

/// Shutdown capturer due to idle timeout
#[tauri::command]
pub async fn shutdown_idle_capturer(state: State<'_, AppState>) -> Result<(), String> {
    info!("💤 Shutting down capturer due to idle timeout");
    
    // Update status to shutting down
    {
        let mut status = state.pre_init_status.lock().map_err(|e| format!("Failed to lock pre_init_status: {}", e))?;
        *status = PreInitStatus::ShuttingDown;
        // Note: emit_pre_init_status needs AppHandle, but this command doesn't have it
        // Status change will be detected by frontend polling or by idle checker
    }
    
    // Clear the capturer
    {
        let mut capturer = state.capturer.lock().map_err(|e| format!("Failed to lock capturer: {}", e))?;
        *capturer = None;
    }
    
    // Update status to not initialized
    {
        let mut status = state.pre_init_status.lock().map_err(|e| format!("Failed to lock pre_init_status: {}", e))?;
        *status = PreInitStatus::NotInitialized;
        // Note: emit_pre_init_status needs AppHandle, but this command doesn't have it
        // Status change will be detected by frontend polling or by idle checker
    }
    
    // Clear initializing flag
    IS_INITIALIZING.store(false, Ordering::SeqCst);
    
    info!("✅ Capturer shutdown complete");
    Ok(())
}

/// Start the idle timeout checker background task
pub fn start_idle_checker(app_handle: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(tokio::time::Duration::from_secs(60)); // Check every minute
        
        loop {
            interval.tick().await;
            
            if let Some(state) = app_handle.try_state::<AppState>() {
                // Check if we should shut down due to idle timeout
                let should_shutdown = {
                    let timeout_result = state.idle_timeout_mins.lock();
                    let activity_result = state.last_activity.lock();
                    let status_result = state.pre_init_status.lock();
                    
                    match (timeout_result, activity_result, status_result) {
                        (Ok(timeout_mins), Ok(last_activity), Ok(status)) => {
                            if *timeout_mins == 0 {
                                false // Timeout disabled
                            } else {
                                let timeout_duration = Duration::from_secs((*timeout_mins as u64) * 60);
                                let idle_time = last_activity.elapsed();
                                
                                idle_time > timeout_duration && matches!(*status, PreInitStatus::Ready)
                            }
                        }
                        _ => false
                    }
                };
                
                if should_shutdown {
                    info!("💤 Idle timeout reached, shutting down pre-initialized capturer");
                    let _ = events::emit_pre_init_status(&app_handle, "ShuttingDown");
                    let _ = app_handle.emit_to("main", "pre-init-idle-shutdown", ());
                    
                    // Call shutdown command
                    if let Err(e) = shutdown_idle_capturer(app_handle.state::<AppState>()).await {
                        warn!("Failed to shutdown idle capturer: {}", e);
                    }
                    let _ = events::emit_pre_init_status(&app_handle, "NotInitialized");
                }
            }
        }
    });
    
    info!("⏰ Idle timeout checker started");
}

/// Toggle pre-initialization state (manual control)
#[tauri::command]
pub async fn toggle_pre_init(app: AppHandle, state: State<'_, AppState>) -> Result<String, String> {
    info!("🔄 Manual toggle of pre-initialization requested");
    
    // Update activity first
    if let Ok(mut activity) = state.last_activity.lock() {
        *activity = Instant::now();
    }
    
    // Check current status
    let current_status = {
        let status = state.pre_init_status.lock().map_err(|e| format!("Failed to lock pre_init_status: {}", e))?;
        status.clone()
    };
    
    match current_status {
        PreInitStatus::NotInitialized => {
            info!("🚀 Starting manual pre-initialization");
            
            // Get current project
            let project_name = {
                let current = state.current_project.lock().map_err(|e| format!("Failed to lock current project: {}", e))?;
                current.as_ref().ok_or("No current project set")?.clone()
            };
            
            // Trigger pre-initialization using set_current_project logic
            let _ = set_current_project(project_name, app, state).await;
            Ok("Initializing".to_string())
        }
        PreInitStatus::Initializing => {
            info!("⚠️  Pre-initialization already in progress");
            Ok("Initializing".to_string())
        }
        PreInitStatus::Ready => {
            info!("💤 Shutting down pre-initialized capturer (manual)");
            let _ = shutdown_idle_capturer(state).await?;
            let _ = events::emit_pre_init_status(&app, "NotInitialized");
            Ok("NotInitialized".to_string())
        }
        PreInitStatus::ShuttingDown => {
            info!("⚠️  Capturer is already shutting down");
            Ok("ShuttingDown".to_string())
        }
    }
}

/// Handle window focus gained event
#[tauri::command]
pub async fn on_window_focus_gained(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    info!("👁️  Window gained focus");
    
    // Update focus state and get previous state
    let was_focused = {
        let mut focused = state.window_focused.lock().map_err(|e| format!("Failed to lock window_focused: {}", e))?;
        let was_focused = *focused;
        *focused = true;
        was_focused
    }; // Lock is released here
    
    // Only restart pre-initialization if window was previously unfocused
    if !was_focused {
        info!("🔄 Window came back into view - restarting pre-initialization");
        
        // Update activity timestamp
        if let Ok(mut activity) = state.last_activity.lock() {
            *activity = Instant::now();
        }
        
        // Check if we have a current project and restart pre-initialization
        let current_project = {
            let project = state.current_project.lock().map_err(|e| format!("Failed to lock current_project: {}", e))?;
            project.clone()
        };
        
        if let Some(project_name) = current_project {
            // Check current pre-init status
            let current_status = {
                let status = state.pre_init_status.lock().map_err(|e| format!("Failed to lock pre_init_status: {}", e))?;
                status.clone()
            };
            
            // Only restart if not already initializing or ready
            match current_status {
                PreInitStatus::NotInitialized | PreInitStatus::ShuttingDown => {
                    info!("🚀 Restarting pre-initialization for project: {}", project_name);
                    // Trigger pre-initialization by setting current project again
                    let _ = set_current_project(project_name, app, state).await;
                }
                PreInitStatus::Initializing => {
                    info!("⚡ Pre-initialization already in progress, no restart needed");
                }
                PreInitStatus::Ready => {
                    info!("✅ Pre-initialization already ready, no restart needed");
                }
            }
        } else {
            info!("📋 No current project set, skipping pre-initialization restart");
        }
    }
    
    Ok(())
}

/// Handle window focus lost event
#[tauri::command]
pub async fn on_window_focus_lost(state: State<'_, AppState>) -> Result<(), String> {
    info!("👁️  Window lost focus");
    
    // Update focus state
    {
        let mut focused = state.window_focused.lock().map_err(|e| format!("Failed to lock window_focused: {}", e))?;
        *focused = false;
    }
    
    Ok(())
}

/// Setup window focus event listeners
pub fn setup_window_focus_listeners(app_handle: AppHandle) {
    use tauri::WindowEvent;
    
    if let Some(window) = app_handle.get_webview_window("main") {
        window.on_window_event(move |event| {
            match event {
                WindowEvent::Focused(focused) => {
                    let app_clone = app_handle.clone();
                    
                    if *focused {
                        // Window gained focus - handle sync
                        handle_window_focus_gained_sync(app_clone);
                    } else {
                        LOCAL_SHUTTER.lock().unwrap().focus_lost();
                        // Window lost focus - handle sync
                        handle_window_focus_lost_sync(app_clone);
                    }
                }
                _ => {}
            }
        });
        
        info!("✅ Window focus event listeners setup complete");
    } else {
        warn!("⚠️  Main window not found for focus event setup");
    }
}

/// Handle window focus gained synchronously (to avoid async issues in event callback)
fn handle_window_focus_gained_sync(app_handle: AppHandle) {
    let state = app_handle.state::<AppState>();
    
    // Update focus state and get previous state
    let was_focused = {
        if let Ok(mut focused) = state.window_focused.lock() {
            let was_focused = *focused;
            *focused = true;
            was_focused
        } else {
            return; // Failed to lock, skip processing
        }
    };
    
    if !was_focused {
        info!("🔄 Window came back into view - scheduling pre-initialization restart");
        
        // Update activity timestamp
        if let Ok(mut activity) = state.last_activity.lock() {
            *activity = Instant::now();
        }
        
        // Spawn async task to handle pre-initialization restart
        let app_clone = app_handle.clone();
        tauri::async_runtime::spawn(async move {
            let state = app_clone.state::<AppState>();
            
            // Check if we have a current project and restart pre-initialization
            let current_project = {
                if let Ok(project) = state.current_project.lock() {
                    project.clone()
                } else {
                    return; // Failed to lock
                }
            };
            
            if let Some(project_name) = current_project {
                // Check current pre-init status
                let current_status = {
                    if let Ok(status) = state.pre_init_status.lock() {
                        status.clone()
                    } else {
                        return; // Failed to lock
                    }
                };
                
                // Only restart if not already initializing or ready
                match current_status {
                    PreInitStatus::NotInitialized | PreInitStatus::ShuttingDown => {
                        info!("🚀 Restarting pre-initialization for project: {}", project_name);
                        // Trigger pre-initialization by setting current project again
                        if let Err(e) = set_current_project(project_name, app_clone.clone(), state).await {
                            warn!("Failed to restart pre-initialization: {}", e);
                        }
                    }
                    PreInitStatus::Initializing => {
                        info!("⚡ Pre-initialization already in progress, no restart needed");
                    }
                    PreInitStatus::Ready => {
                        info!("✅ Pre-initialization already ready, no restart needed");
                    }
                }
            } else {
                info!("📋 No current project set, skipping pre-initialization restart");
            }
        });
    }
}

/// Handle window focus lost synchronously
fn handle_window_focus_lost_sync(app_handle: AppHandle) {
    info!("👁️  Window lost focus");
    
    let state = app_handle.state::<AppState>();
    
    // Update focus state
    if let Ok(mut focused) = state.window_focused.lock() {
        *focused = false;
    }; // Add semicolon to drop temporaries sooner
}
