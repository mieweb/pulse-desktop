// macOS implementation using ScreenCaptureKit + AVAssetWriter
//
// This uses modern macOS APIs (10.15+) for efficient screen capture
// directly to MP4 with hardware encoding.

pub mod bridge;
use bridge::ScreenCaptureRecorder;
use crate::RecordingConfig;
use log::{info, debug, warn, error};
use std::ffi::CStr;
use std::os::raw::c_char;
use std::path::PathBuf;

/// C-callable logging function for Objective-C code
/// This allows Objective-C to log through Rust's log system with delta timestamps
#[no_mangle]
pub extern "C" fn rust_log_info(msg: *const c_char) {
    if msg.is_null() {
        return;
    }
    unsafe {
        if let Ok(s) = CStr::from_ptr(msg).to_str() {
            info!("{}", s);
        }
    }
}

#[no_mangle]
pub extern "C" fn rust_log_debug(msg: *const c_char) {
    if msg.is_null() {
        return;
    }
    unsafe {
        if let Ok(s) = CStr::from_ptr(msg).to_str() {
            debug!("{}", s);
        }
    }
}

#[no_mangle]
pub extern "C" fn rust_log_warn(msg: *const c_char) {
    if msg.is_null() {
        return;
    }
    unsafe {
        if let Ok(s) = CStr::from_ptr(msg).to_str() {
            warn!("{}", s);
        }
    }
}

#[no_mangle]
pub extern "C" fn rust_log_error(msg: *const c_char) {
    if msg.is_null() {
        return;
    }
    unsafe {
        if let Ok(s) = CStr::from_ptr(msg).to_str() {
            error!("{}", s);
        }
    }
}

pub struct NativeRecorder {
    recorder: Option<ScreenCaptureRecorder>,
    // Stored for potential future use (e.g., reconfiguring or querying settings)
    #[allow(dead_code)]
    config: RecordingConfig,
}

impl NativeRecorder {
    pub fn new(config: &RecordingConfig) -> Result<Self, String> {
        info!("🚀 Initializing macOS ScreenCaptureKit recorder");
        
        let recorder = ScreenCaptureRecorder::new(config)?;
        
        Ok(Self {
            recorder: Some(recorder),
            config: config.clone(),
        })
    }
    
    pub fn start(&mut self) -> Result<(), String> {
        if let Some(recorder) = &mut self.recorder {
            recorder.start()?;
            info!("▶️  ScreenCaptureKit recording started");
            Ok(())
        } else {
            Err("Recorder not initialized".to_string())
        }
    }
    
    pub fn pan_to(&mut self, display_id: u32, region: crate::CaptureRegion) -> Result<(), String> {
        self.recorder
            .as_mut()
            .ok_or("Recorder not initialized")?
            .pan_to(display_id, region)
    }

    pub fn stop_marker(&self) -> Option<bridge::StopMarker> {
        self.recorder.as_ref().map(ScreenCaptureRecorder::stop_marker)
    }

    pub fn stop(&mut self) -> Result<(PathBuf, f64), String> {
        if let Some(recorder) = &mut self.recorder {
            // Stop the recorder first
            recorder.stop()?;
            
            // Then get the duration (which should now be stored in finalDuration)
            let duration = recorder.duration();
            info!("⏹️  ScreenCaptureKit recording stopped, duration: {:.2}s", duration);
            Ok((self.config.output_path.clone(), duration))
        } else {
            Err("Recorder not initialized".to_string())
        }
    }
    
    pub fn duration(&self) -> f64 {
        self.recorder
            .as_ref()
            .map(|r| r.duration())
            .unwrap_or(0.0)
    }
}
