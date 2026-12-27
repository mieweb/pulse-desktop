// Platform-specific media operations live in the screen-capture crate.

use crate::state::SelectedFrame;
use std::path::{Path, PathBuf};
use std::time::Instant;
use std::sync::{Arc, Mutex};
use screen_capture::{Recorder, RecordingConfig};
use log::{debug, info};

pub struct ScreenCapturer {
    output_folder: PathBuf,
    // Field tracked internally but not read externally (state managed via atomic bools in commands.rs)
    #[allow(dead_code)]
    is_recording: bool,
    start_time: Option<Instant>,
    recorder: Option<Arc<Mutex<Recorder>>>,
    mic_enabled: bool,
    audio_device_id: Option<String>,
    pre_initialized: bool,
    prepared_region: Option<SelectedFrame>,
    prepared_output_path: Option<PathBuf>,
}

impl ScreenCapturer {
    pub fn new(output_folder: PathBuf, mic_enabled: bool, audio_device_id: Option<String>) -> Self {
        Self {
            output_folder,
            is_recording: false,
            start_time: None,
            recorder: None,
            mic_enabled,
            audio_device_id,
            pre_initialized: false,
            prepared_region: None,
            prepared_output_path: None,
        }
    }
    
    pub fn matches_configuration(
        &self,
        directory: &Path,
        mic_enabled: bool,
        audio_device_id: Option<&str>,
        region: Option<SelectedFrame>,
    ) -> bool {
        self.output_folder == directory
            && self.mic_enabled == mic_enabled
            && self.audio_device_id.as_deref() == audio_device_id
            && self.prepared_region == region
    }

    /// Prepare the destination and native recorder without starting a take.
    pub async fn pre_initialize(&mut self, region: Option<SelectedFrame>) -> Result<(), String> {
        info!("🚀 Preparing screen capture...");
        let init_start = Instant::now();
        
        // Get next sequential recording path and store it
        let output_path = self.get_next_output_path();
        debug!("📝 Prepared output path: {:?}", output_path);
        
        // Create recording configuration
        let config = RecordingConfig {
            output_path: output_path.clone(),
            fps: 30,
            quality: 80,
            capture_cursor: true,
            capture_microphone: self.mic_enabled,
            microphone_device_id: self.audio_device_id.clone(),
            display_id: region.map(|frame| frame.display_id),
            region: region.map(SelectedFrame::region),
        };

        // Create recorder
        let recorder = Recorder::new(config)
            .map_err(|e| format!("Failed to create recorder: {}", e))?;

        self.prepared_region = region;
        self.recorder = Some(Arc::new(Mutex::new(recorder)));
        self.prepared_output_path = Some(output_path);
        self.pre_initialized = true;
        
        let init_duration = init_start.elapsed();
        info!("✅ Screen capture prepared in {:?}", init_duration);
        
        Ok(())
    }

    /// Returns false if the shutter was released during Windows initialization.
    pub async fn start_recording(
        &mut self,
        region: Option<SelectedFrame>,
        #[cfg(windows)] ended: tokio::sync::oneshot::Sender<()>,
    ) -> Result<bool, String> {
        if self.is_recording {
            return Err("Already recording".to_string());
        }

        if self.prepared_region != region {
            return Err("The frame changed. Wait for it to be ready and try again.".into());
        }
        let start_time = Instant::now();
        
        // Check if we have a pre-initialized recorder
        if !self.pre_initialized || self.recorder.is_none() {
            return Err("Recorder not pre-initialized! Call pre_initialize() first.".to_string());
        }
        
        // Use the prepared output path from pre-initialization
        if let Some(ref output_path) = self.prepared_output_path {
            debug!("🎬 Starting native screen capture to path: {:?}", output_path);
        } else {
            return Err("No prepared output path available".to_string());
        }

        if let Some(ref mut recorder) = self.recorder {
            #[cfg(windows)]
            if !recorder.lock().unwrap().start_monitored(crate::commands::arm_local_stop, move || {
                let _ = ended.send(());
            })? {
                return Ok(false);
            }
            #[cfg(target_os = "macos")]
            recorder.lock().unwrap().start()
                .map_err(|e| format!("Failed to start recording: {}", e))?;

            let startup_duration = start_time.elapsed();
            info!("▶️  Recording started in {:?}", startup_duration);
            
            self.is_recording = true;
            self.start_time = Some(Instant::now());
        } else {
            return Err("Recorder not initialized".to_string());
        }

        Ok(true)
    }

    pub fn attach_frame(&self, frame: &mut crate::frame::TakeFrame) {
        if let Some(recorder) = self.recorder.as_ref() {
            frame.attach(recorder);
        }
    }

    /// Stop recording and save the file
    pub async fn stop_recording(&mut self) -> Result<(PathBuf, f64), String> {
        if !self.is_recording {
            return Err("Not currently recording".to_string());
        }

        info!("⏹️  Stopping native screen capture...");
        
        let _duration = self.start_time
            .map(|start| start.elapsed())
            .ok_or("No start time recorded")?;

        // Get the prepared output path before stopping
        let output_path = self.prepared_output_path.clone()
            .ok_or("No prepared output path available")?;

        // Stop the recorder
        if let Some(recorder) = self.recorder.take() {
            let (_, recorded_duration) = recorder.lock().unwrap().stop()
                .map_err(|e| format!("Failed to stop recording: {}", e))?;
            
            info!("📊 Recording complete: {:.2}s", recorded_duration);
            info!("✅ Video saved to: {:?}", output_path);
            
            self.is_recording = false;
            self.pre_initialized = false; // Need to re-initialize for next recording
            self.prepared_output_path = None;
            
            Ok((output_path, recorded_duration))
        } else {
            Err("No recorder available".to_string())
        }
    }

    /// Get the next sequential recording path (recording-1.mp4, recording-2.mp4, etc.)
    fn get_next_output_path(&self) -> PathBuf {
        let mut n = 1;
        loop {
            let path = self.output_folder.join(format!("recording-{}.mp4", n));
            if !path.exists() {
                return path;
            }
            n += 1;
        }
    }

    /// Get the most recently created recording path
    /// Helper method for potential future file management features
    #[allow(dead_code)]
    fn get_last_created_path(&self) -> PathBuf {
        // Find the highest numbered recording that exists
        let mut n = 1;
        let mut last_path = self.output_folder.join(format!("recording-{}.mp4", n));
        
        loop {
            let path = self.output_folder.join(format!("recording-{}.mp4", n));
            if !path.exists() {
                break;
            }
            last_path = path;
            n += 1;
        }
        
        last_path
    }

    /// Check if currently recording
    /// Accessor method for recording state (state tracked internally via atomic bool in commands.rs)
    #[allow(dead_code)]
    pub fn is_recording(&self) -> bool {
        self.is_recording
    }

    /// Get recording duration (if recording)
    /// Utility method for potential future real-time duration display in UI
    #[allow(dead_code)]
    pub fn duration(&self) -> f64 {
        if let Some(recorder) = &self.recorder {
            recorder.lock().unwrap().duration()
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuse_requires_the_same_project_audio_and_display_frame() {
        let folder = Path::new("Movies/Project A");
        let mic = Some("external");
        let frame = SelectedFrame {
            display_id: 1,
            x: 10,
            y: 20,
            width: 360,
            height: 640,
        };
        let mut capturer = ScreenCapturer::new(folder.to_owned(), true, mic.map(str::to_owned));
        capturer.prepared_region = Some(frame);
        assert!(capturer.matches_configuration(folder, true, mic, Some(frame)));
        assert!(!capturer.matches_configuration(
            Path::new("Movies/Project B"),
            true,
            mic,
            Some(frame)
        ));
        assert!(!capturer.matches_configuration(folder, false, mic, Some(frame)));
        assert!(!capturer.matches_configuration(folder, true, None, Some(frame)));
        assert!(!capturer.matches_configuration(folder, true, mic, None));
        for changed in [
            SelectedFrame {
                display_id: 2,
                ..frame
            },
            SelectedFrame { x: 100, ..frame },
        ] {
            assert!(!capturer.matches_configuration(folder, true, mic, Some(changed)));
        }
    }
}
