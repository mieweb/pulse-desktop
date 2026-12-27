// Cross-platform native video screen capture library
//! 
//! # screen-capture
//! 
//! Native, efficient screen recording to MP4 using platform APIs:
//! - macOS: ScreenCaptureKit + AVAssetWriter
//! - Windows: desktop GDI + Media Foundation
//! 
//! ## Features
//! - Direct MP4 encoding (no transcoding)
//! - Hardware-accelerated encoding
//! - Proper Retina/HiDPI handling
//! - Low memory footprint (streaming)
//! 
//! ## Example
//! ```no_run
//! use screen_capture::{Recorder, RecordingConfig};
//! 
//! # fn example() -> Result<(), String> {
//! let config = RecordingConfig {
//!     output_path: "recording.mp4".into(),
//!     fps: 30,
//!     capture_cursor: true,
//!     ..Default::default()
//! };
//! 
//! let mut recorder = Recorder::new(config)?;
//! recorder.start()?;
//! // ... record for some time ...
//! recorder.stop()?;
//! # Ok(())
//! # }
//! ```

use std::path::PathBuf;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "macos")]
pub use macos::bridge::StopMarker;
#[cfg(target_os = "macos")]
use macos::NativeRecorder;
#[cfg(target_os = "windows")]
use windows::NativeRecorder;
#[cfg(target_os = "windows")]
pub use windows::{preview_jpeg, video_duration_ms, StopMarker};

/// Reserved picker ID. Only a local, explicit selection replaces the microphone with system playback.
pub const SYSTEM_AUDIO_ID: &str = "pulse:mac-system-audio";

/// Matches SCAudioSource in SCRecorder.h. Only this category crosses the pairing,
/// never a microphone's hardware identifier or name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
#[repr(u8)]
pub enum AudioSource {
    Off = 0,
    Microphone = 1,
    System = 2,
}

impl AudioSource {
    pub fn selected(enabled: bool, device: Option<&str>) -> Self {
        match (enabled, device) {
            (false, _) => Self::Off,
            (true, Some(SYSTEM_AUDIO_ID)) => Self::System,
            (true, _) => Self::Microphone,
        }
    }
}

/// Configuration for screen recording
#[derive(Debug, Clone)]
pub struct RecordingConfig {
    /// Output MP4 file path
    pub output_path: PathBuf,
    
    /// Frames per second (default: 30)
    pub fps: u32,
    
    /// Video quality (0-100, default: 80)
    pub quality: u32,
    
    /// Capture mouse cursor (default: true)
    pub capture_cursor: bool,
    
    /// Display ID to capture (None = primary display)
    pub display_id: Option<u32>,
    
    /// Capture region (None = full screen)
    pub region: Option<CaptureRegion>,
    
    /// Enable the selected audio source (default: false)
    pub capture_microphone: bool,
    
    /// Microphone device ID, SYSTEM_AUDIO_ID for system playback, or None for the default mic
    pub microphone_device_id: Option<String>,
}

impl RecordingConfig {
    pub fn audio_source(&self) -> AudioSource {
        AudioSource::selected(self.capture_microphone, self.microphone_device_id.as_deref())
    }
}

impl Default for RecordingConfig {
    fn default() -> Self {
        Self {
            output_path: PathBuf::from("recording.mp4"),
            fps: 30,
            quality: 80,
            capture_cursor: true,
            display_id: None,
            region: None,
            capture_microphone: false,
            microphone_device_id: None,
        }
    }
}

/// Screen region in display-local units (macOS points or Windows physical pixels), measured from the upper-left.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct CaptureRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Recording state
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingState {
    Idle,
    Recording,
    Paused,
    Stopped,
}

/// Audio device information
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub is_builtin: bool,
    #[serde(default)]
    pub is_system_audio: bool,
}

/// Get list of available audio input devices
pub fn get_audio_devices() -> Result<Vec<AudioDevice>, String> {
    #[cfg(target_os = "macos")]
    {
        let devices = macos::bridge::get_audio_devices()?;
        let mut inputs: Vec<_> = devices.into_iter().map(|d| AudioDevice {
            id: d.id,
            name: d.name,
            is_default: d.is_default,
            is_builtin: d.is_builtin,
            is_system_audio: false,
        }).collect();
        if unsafe { macos::bridge::sc_system_audio_available() } {
            inputs.push(AudioDevice {
                id: SYSTEM_AUDIO_ID.into(),
                name: "Mac system audio".into(),
                is_default: false,
                is_builtin: false,
                is_system_audio: true,
            });
        }
        Ok(inputs)
    }
    
    #[cfg(target_os = "windows")]
    {
        windows::audio_devices()
    }
    
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Err("Audio device enumeration not supported on this platform".to_string())
    }
}

/// Query permission without displaying the macOS consent prompt.
#[cfg(target_os = "macos")]
pub fn has_screen_access() -> bool {
    extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
    }
    unsafe { CGPreflightScreenCaptureAccess() }
}

#[cfg(target_os = "macos")]
pub fn request_screen_access() -> bool {
    extern "C" { fn CGRequestScreenCaptureAccess() -> bool; }
    unsafe { CGRequestScreenCaptureAccess() }
}

/// Capture one small JPEG of a display-local frame on a blocking worker.
/// No files, microphone, permission prompts or changes to the active recorder.
#[cfg(target_os = "macos")]
pub fn preview_jpeg(display_id: u32, region: CaptureRegion) -> Result<Vec<u8>, String> {
    extern "C" {
        fn sc_preview_jpeg(
            display_id: u32,
            region: CaptureRegion,
            buffer: *mut u8,
            capacity: usize,
        ) -> usize;
    }

    let mut jpeg = vec![0; 256 * 1024];
    // Native completion handlers retain their own data. Only the synchronous
    // caller copies into this buffer, and never more than its capacity.
    let count = unsafe { sc_preview_jpeg(display_id, region, jpeg.as_mut_ptr(), jpeg.len()) };
    if count == 0 || count >= jpeg.len() {
        return Err("The Mac screen preview is unavailable.".into());
    }
    jpeg.truncate(count);
    Ok(jpeg)
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn preview_jpeg(_display_id: u32, _region: CaptureRegion) -> Result<Vec<u8>, String> {
    Err("Screen preview requires macOS 14 or later.".into())
}

/// Convert WebView coordinates to the selected screen's coordinate system.
/// The caller must pass a valid NSWindow on the AppKit main thread.
#[cfg(target_os = "macos")]
pub unsafe fn frame_on_display(window: *mut std::ffi::c_void, mut frame: CaptureRegion) -> Option<(u32, CaptureRegion)> {
    extern "C" { fn sc_frame_on_display(window: *mut std::ffi::c_void, frame: *mut CaptureRegion) -> u32; }
    let display_id = sc_frame_on_display(window, &mut frame);
    (display_id != 0).then_some((display_id, frame))
}

/// Cross-platform screen recorder
pub struct Recorder {
    native: NativeRecorder,
    // Stored for potential future use (e.g., querying config after creation)
    #[allow(dead_code)]
    config: RecordingConfig,
    state: RecordingState,
}

impl Recorder {
    /// Create a new recorder with the given configuration
    pub fn new(config: RecordingConfig) -> Result<Self, String> {
        let native = NativeRecorder::new(&config)?;
        
        Ok(Self {
            native,
            config,
            state: RecordingState::Idle,
        })
    }
    
    /// Start recording
    pub fn start(&mut self) -> Result<(), String> {
        if self.state != RecordingState::Idle {
            return Err("Recorder is already running".to_string());
        }
        
        self.native.start()?;
        self.state = RecordingState::Recording;
        Ok(())
    }
    
    /// Arm the local shutter before blocking on Windows native initialization.
    /// A cancelled startup stays idle and may be retried with a fresh marker.
    #[cfg(windows)]
    /// The completion callback wakes the owner even if a device error ends the
    /// worker before shutter release. The owner still calls stop to join it.
    pub fn start_monitored(
        &mut self,
        arm: impl FnOnce(StopMarker),
        ended: impl FnOnce() + Send + 'static,
    ) -> Result<bool, String> {
        if self.state != RecordingState::Idle {
            return Err("Recorder is already running".into());
        }
        let started = self.native.start_monitored(arm, ended)?;
        if started {
            self.state = RecordingState::Recording;
        }
        Ok(started)
    }

    /// Pan a running recording on a blocking worker. The origin is in
    /// display-local units. Keep the same display, width and height throughout
    /// the take, and only publish the new position once this returns success.
    pub fn pan_to(&mut self, display_id: u32, region: CaptureRegion) -> Result<(), String> {
        if self.state != RecordingState::Recording {
            return Err("Recorder is not recording".into());
        }
        self.native.pan_to(display_id, region)?;
        self.config.region = Some(region);
        Ok(())
    }

    /// Obtain a release signal before handing the recorder to a pan worker.
    pub fn stop_marker(&self) -> Option<StopMarker> {
        if self.state != RecordingState::Recording {
            return None;
        }
        self.native.stop_marker()
    }

    /// Stop recording and finalize the video file
    pub fn stop(&mut self) -> Result<(PathBuf, f64), String> {
        if self.state != RecordingState::Recording {
            return Err("Recorder is not recording".to_string());
        }
        
        let (path, duration) = self.native.stop()?;
        self.state = RecordingState::Stopped;
        Ok((path, duration))
    }
    
    /// Get current recording state
    pub fn state(&self) -> RecordingState {
        self.state
    }
    
    /// Get recording duration in seconds
    pub fn duration(&self) -> f64 {
        self.native.duration()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_default() {
        let config = RecordingConfig::default();
        assert_eq!(config.fps, 30);
        assert_eq!(config.quality, 80);
        assert!(config.capture_cursor);
    }
}
