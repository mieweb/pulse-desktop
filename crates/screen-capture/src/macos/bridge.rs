// Objective-C/Swift bridge for ScreenCaptureKit
//
// This file provides Rust FFI bindings to macOS ScreenCaptureKit API

#![allow(non_upper_case_globals)]
#![allow(non_camel_case_types)]
#![allow(non_snake_case)]

use std::ffi::{c_void, CString};
use std::os::raw::c_char;
use std::ptr;
use std::sync::Arc;

// Opaque types for Objective-C objects
#[repr(C)]
pub struct SCRecorder {
    _private: [u8; 0],
}

// Callback type for recording events (reserved for future event callback system)
#[allow(dead_code)]
pub type SCRecorderCallback = extern "C" fn(event: i32, user_data: *mut c_void);

// Event constants for FFI callback interface (reserved for future use)
#[allow(dead_code)]
pub const SC_EVENT_STARTED: i32 = 0;
#[allow(dead_code)]
pub const SC_EVENT_STOPPED: i32 = 1;
#[allow(dead_code)]
pub const SC_EVENT_ERROR: i32 = 2;
#[allow(dead_code)]
pub const SC_EVENT_FRAME: i32 = 3;

extern "C" {
    pub fn sc_system_audio_available() -> bool;

    // Create a new recorder
    // Returns NULL on failure
    // audio_device_id: optional device unique ID (NULL for auto-select)
    pub fn sc_recorder_create(
        output_path: *const c_char,
        region: *const crate::CaptureRegion,
        fps: u32,
        quality: u32,
        display_id: u32,
        audio_source: crate::AudioSource,
        audio_device_id: *const c_char,
        capture_cursor: bool,
        error: *mut c_char,
        error_size: usize,
    ) -> *mut SCRecorder;
    
    // Start recording
    // Returns 0 on success, non-zero on error
    pub fn sc_recorder_start(recorder: *mut SCRecorder) -> i32;

    pub fn sc_recorder_pan(
        recorder: *mut SCRecorder,
        display_id: u32,
        region: crate::CaptureRegion,
    ) -> i32;
    
    pub fn sc_recorder_mark_stop(recorder: *mut SCRecorder);

    // Stop recording
    // Returns 0 on success, non-zero on error
    pub fn sc_recorder_stop(recorder: *mut SCRecorder) -> i32;
    
    // Get recording duration in seconds
    pub fn sc_recorder_duration(recorder: *mut SCRecorder) -> f64;
    
    // Free the recorder
    pub fn sc_recorder_free(recorder: *mut SCRecorder);
    
    // Set callback for events (reserved for future event callback implementation)
    #[allow(dead_code)]
    pub fn sc_recorder_set_callback(
        recorder: *mut SCRecorder,
        callback: SCRecorderCallback,
        user_data: *mut c_void,
    );
    
    // Get last error message (NULL if no error)
    pub fn sc_recorder_last_error(recorder: *mut SCRecorder) -> *const c_char;
    
    // Audio device management
    pub fn sc_get_audio_devices() -> *mut AudioDeviceList;
    pub fn sc_free_audio_device_list(list: *mut AudioDeviceList);
}

// Audio device structures
#[repr(C)]
pub struct AudioDeviceInfo {
    pub device_id: *mut c_char,
    pub device_name: *mut c_char,
    pub is_default: bool,
    pub is_builtin: bool,
}

#[repr(C)]
pub struct AudioDeviceList {
    pub devices: *mut AudioDeviceInfo,
    pub count: usize,
}

// Rust-safe audio device representation
#[derive(Debug, Clone)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub is_builtin: bool,
}

pub fn get_audio_devices() -> Result<Vec<AudioDevice>, String> {
    unsafe {
        let list_ptr = sc_get_audio_devices();
        if list_ptr.is_null() {
            return Err("Failed to get audio devices".to_string());
        }
        
        let list = &*list_ptr;
        let mut devices = Vec::with_capacity(list.count);
        
        for i in 0..list.count {
            let device = &*list.devices.add(i);
            
            let id = if device.device_id.is_null() {
                String::new()
            } else {
                std::ffi::CStr::from_ptr(device.device_id)
                    .to_string_lossy()
                    .to_string()
            };
            
            let name = if device.device_name.is_null() {
                String::new()
            } else {
                std::ffi::CStr::from_ptr(device.device_name)
                    .to_string_lossy()
                    .to_string()
            };
            
            devices.push(AudioDevice {
                id,
                name,
                is_default: device.is_default,
                is_builtin: device.is_builtin,
            });
        }
        
        sc_free_audio_device_list(list_ptr);
        Ok(devices)
    }
}

// Safe Rust wrapper
pub struct ScreenCaptureRecorder {
    recorder: Arc<RecorderHandle>,
}

struct RecorderHandle {
    ptr: *mut SCRecorder,
}

// Only the thread-safe release marker can race the exclusive start/pan/stop
// calls. Both owners keep the native pointer alive for the entire call.
unsafe impl Send for RecorderHandle {}
unsafe impl Sync for RecorderHandle {}

/// A one-shot release signal for an active Mac take.
pub struct StopMarker(Arc<RecorderHandle>);

impl StopMarker {
    /// Freeze the clip boundary now. The recorder still needs to be stopped.
    pub fn mark(self) {
        unsafe { sc_recorder_mark_stop(self.0.ptr) };
    }
}

impl ScreenCaptureRecorder {
    pub fn new(config: &crate::RecordingConfig) -> Result<Self, String> {
        use std::os::unix::ffi::OsStrExt;
        let path = CString::new(config.output_path.as_os_str().as_bytes())
            .map_err(|_| "Recording path contains a null byte")?;
        let device = config.microphone_device_id.as_deref().map(CString::new)
            .transpose().map_err(|_| "Invalid microphone device ID")?;
        let mut error = [0 as c_char; 1024];
        let recorder = unsafe {
            sc_recorder_create(
                path.as_ptr(), config.region.as_ref().map_or(ptr::null(), |region| region),
                config.fps, config.quality, config.display_id.unwrap_or(0),
                config.audio_source(), device.as_ref().map_or(ptr::null(), |id| id.as_ptr()),
                config.capture_cursor, error.as_mut_ptr(), error.len(),
            )
        };
        if recorder.is_null() {
            return Err(unsafe { std::ffi::CStr::from_ptr(error.as_ptr()) }.to_string_lossy().into_owned());
        }

        Ok(Self {
            recorder: Arc::new(RecorderHandle { ptr: recorder }),
        })
    }

    pub fn stop_marker(&self) -> StopMarker {
        StopMarker(self.recorder.clone())
    }
    
    pub fn start(&mut self) -> Result<(), String> {
        let result = unsafe { sc_recorder_start(self.recorder.ptr) };
        if result != 0 {
            let error = self.get_error();
            return Err(format!("Failed to start: {}", error));
        }
        Ok(())
    }
    
    pub fn pan_to(&mut self, display_id: u32, region: crate::CaptureRegion) -> Result<(), String> {
        // Exclusive access serializes updates with each other and with Stop.
        if unsafe { sc_recorder_pan(self.recorder.ptr, display_id, region) } != 0 {
            return Err(self.get_error());
        }
        Ok(())
    }

    pub fn stop(&mut self) -> Result<(), String> {
        let result = unsafe { sc_recorder_stop(self.recorder.ptr) };
        if result != 0 {
            let error = self.get_error();
            return Err(format!("Failed to stop: {}", error));
        }
        Ok(())
    }
    
    pub fn duration(&self) -> f64 {
        unsafe { sc_recorder_duration(self.recorder.ptr) }
    }
    
    fn get_error(&self) -> String {
        unsafe {
            let err_ptr = sc_recorder_last_error(self.recorder.ptr);
            if err_ptr.is_null() {
                return "Unknown error".to_string();
            }
            std::ffi::CStr::from_ptr(err_ptr)
                .to_string_lossy()
                .to_string()
        }
    }
}

impl Drop for RecorderHandle {
    fn drop(&mut self) {
        unsafe { sc_recorder_free(self.ptr) };
    }
}

#[test]
fn system_audio_requires_explicit_selection_and_enabled_audio() {
    use crate::AudioSource;
    let mut config = crate::RecordingConfig::default();
    assert_eq!(config.audio_source(), AudioSource::Off);
    config.capture_microphone = true;
    assert_eq!(config.audio_source(), AudioSource::Microphone);
    config.microphone_device_id = Some("usb-device".into());
    assert_eq!(config.audio_source(), AudioSource::Microphone);
    config.microphone_device_id = Some(crate::SYSTEM_AUDIO_ID.into());
    assert_eq!(config.audio_source(), AudioSource::System);
    config.capture_microphone = false;
    assert_eq!(config.audio_source(), AudioSource::Off);
}
