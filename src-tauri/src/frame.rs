//! A single capture area for the local shutter, remote, preview and border.
//! A running take may move inside the selected display, but cannot be resized.
use crate::state::{AppState, CaptureArea, SelectedFrame};
use screen_capture::Recorder;
use std::{
    cell::RefCell,
    sync::{Arc, Mutex, Weak},
};
use tauri::{AppHandle, Manager};

#[cfg(target_os = "windows")]
#[path = "frame_windows.rs"]
mod windows;

#[cfg(target_os = "windows")]
use windows::{pulse_frame_hide, pulse_frame_show};

#[cfg(target_os = "windows")]
pub fn protect(window: &tauri::WebviewWindow) -> Result<(), String> {
    let hwnd = window.hwnd().map_err(|_| "The Pulse window is unavailable.")?;
    windows::exclude_from_capture(hwnd).map_err(|error| {
        format!("Windows could not exclude Pulse from screen capture. Check your desktop session and try again. {error}")
    })
}

#[cfg(target_os = "windows")]
#[tauri::command]
pub fn pan_capture_frame(app: AppHandle, direction: String) -> Result<(), String> {
    let step = match direction.as_str() {
        "ArrowLeft" => (-16, 0),
        "ArrowRight" => (16, 0),
        "ArrowUp" => (0, -16),
        "ArrowDown" => (0, 16),
        _ => return Err("Choose an arrow key to pan the frame.".into()),
    };
    app.run_on_main_thread(move || windows::pan(step))
        .map_err(|error| error.to_string())
}

#[cfg(target_os = "macos")]
extern "C" {
    fn pulse_frame_show(
        token: u64,
        display: u32,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        recording: bool,
        moved: extern "C" fn(u64, u32, u32, bool),
    ) -> bool;
    fn pulse_frame_hide();
}

// The native border calls back synchronously on the main thread. Keep the app handle only
// for as long as the panels are present. No raw pointer crosses a take boundary.
thread_local! {
    static HOST: RefCell<Option<AppHandle>> = const { RefCell::new(None) };
}

#[derive(Default)]
pub struct Pan {
    generation: u64, // new selection, even if it has the same dimensions
    token: u64,      // discard callbacks from a retired border or worker
    selecting: bool,
    take: Option<Active>,
}

#[derive(Default)]
struct Active {
    recorder: Option<Weak<Mutex<Recorder>>>,
    next: Option<SelectedFrame>,
    working: bool,
    closing: bool,
}

impl Active {
    fn schedule(&mut self) -> bool {
        if self.working || self.closing || self.next.is_none() || self.recorder.is_none() {
            return false;
        }
        self.working = true;
        true
    }
}

impl CaptureArea {
    fn replace(&mut self, selected: Option<SelectedFrame>) -> Result<(), String> {
        if self.pan.take.is_some() {
            return Err("Finish recording before changing the frame size or display.".into());
        }
        self.selected = selected;
        self.pan.generation += 1;
        self.pan.token += 1;
        Ok(())
    }

    fn begin(&mut self) -> Result<Option<SelectedFrame>, String> {
        if self.pan.selecting {
            return Err("Finish choosing a capture area first.".into());
        }
        if self.pan.take.is_some() {
            return Err("Finish the current recording first.".into());
        }
        self.pan.take = Some(Active::default());
        Ok(self.selected)
    }

    // Return true only for the event that must wake a worker. While the stream
    // is busy the most recent mouse position replaces all intermediate ones.
    fn drag(&mut self, token: u64, x: u32, y: u32) -> bool {
        if self.pan.token != token || self.pan.selecting {
            return false;
        }
        let Some(mut frame) = self.selected else {
            return false;
        };
        frame.x = x;
        frame.y = y;
        if let Some(active) = &mut self.pan.take {
            if !active.closing {
                active.next = Some(frame);
                return active.schedule();
            }
        } else {
            self.selected = Some(frame);
        }
        false
    }

    fn next_move(&mut self, token: u64) -> Option<SelectedFrame> {
        if self.pan.token != token {
            return None;
        }
        let take = self.pan.take.as_mut()?;
        if !take.closing {
            if let Some(next) = take.next.filter(|next| Some(*next) != self.selected) {
                return Some(next);
            }
        }
        take.next = None;
        take.working = false;
        None
    }

    fn reject_move(&mut self) {
        self.pan.token += 1;
        if let Some(take) = self.pan.take.as_mut() {
            take.next = None;
            take.working = false;
        }
    }

    fn end(&mut self) {
        self.pan.take = None;
        self.pan.token += 1;
    }
}

fn with_area<T>(app: &AppHandle, f: impl FnOnce(&mut CaptureArea) -> T) -> T {
    let state = app.state::<AppState>();
    let mut area = state.capture_region.lock().unwrap();
    f(&mut area)
}

pub fn snapshot(app: &AppHandle) -> (u64, Option<SelectedFrame>) {
    with_area(app, |area| (area.pan.generation, area.selected))
}

pub fn select(app: &AppHandle, frame: Option<SelectedFrame>) -> Result<(), String> {
    with_area(app, |area| area.replace(frame))?;
    refresh(app);
    Ok(())
}

pub fn selecting(app: &AppHandle, visible: bool) -> Result<(), String> {
    with_area(app, |area| {
        if visible && area.pan.take.is_some() {
            return Err("Drag the frame border to pan. Stop recording to resize.".to_owned());
        }
        area.pan.selecting = visible;
        area.pan.token += 1;
        Ok(())
    })?;
    refresh(app);
    Ok(())
}

fn refresh(app: &AppHandle) {
    let host = app.clone();
    let _ = app.run_on_main_thread(move || {
        // Read the latest state here, not when the task was enqueued.
        let (token, frame, recording) = with_area(&host, |area| {
            // Keep the grip under the mouse if a drag began during startup.
            // Preview and the next take use only the acknowledged position.
            let take = area.pan.take.as_ref();
            let visible = take.and_then(|t| t.next).or(area.selected);
            (
                area.pan.token,
                visible.filter(|_| !area.pan.selecting),
                take.is_some_and(|t| t.recorder.is_some()),
            )
        });
        if let Some(f) = frame {
            HOST.with(|h| h.replace(Some(host.clone())));
            let shown = unsafe {
                pulse_frame_show(
                    token,
                    f.display_id,
                    f.x,
                    f.y,
                    f.width,
                    f.height,
                    recording,
                    moved,
                )
            };
            if !shown {
                hide();
                let _ = crate::events::emit_error(
                    &host,
                    "frame-unavailable",
                    "The frame no longer fits the display. Choose the capture area again.",
                );
            }
        } else {
            hide();
        }
    });
}

pub fn hide() {
    HOST.with(|h| h.replace(None));
    unsafe { pulse_frame_hide() };
}

extern "C" fn moved(token: u64, x: u32, y: u32, finished: bool) {
    let Some(app) = HOST.with(|h| h.borrow().clone()) else {
        return;
    };
    let (wake, prepare) = with_area(&app, |area| {
        let wake = area.drag(token, x, y);
        let prepare =
            finished && area.pan.token == token && area.pan.take.is_none() && !area.pan.selecting;
        (wake, prepare)
    });
    if wake {
        run_worker(app, token);
    } else if prepare {
        crate::commands::prepare_moved_frame(app);
    }
}

fn run_worker(app: AppHandle, token: u64) {
    tauri::async_runtime::spawn_blocking(move || {
        let recorder = with_area(&app, |area| {
            if area.pan.token != token {
                return None;
            }
            area.pan.take.as_ref()?.recorder.as_ref()?.upgrade()
        });
        let Some(recorder) = recorder else { return };
        loop {
            // Never wait for the recorder with the area mutex held. Closing a
            // take waits only for an already submitted update, not queued drags.
            let mut stream = recorder.lock().unwrap();
            let Some(next) = with_area(&app, |area| area.next_move(token)) else {
                return;
            };
            let result = stream.pan_to(next.display_id, next.region());
            with_area(&app, |area| {
                if result.is_ok() {
                    area.selected = Some(next);
                } else {
                    area.reject_move();
                }
            });
            drop(stream);
            if let Err(message) = result {
                refresh(&app);
                let _ = crate::events::emit_error(&app, "pan-failed", &message);
                return;
            }
        }
    });
}

// Reserve the frame before preparing the recorder. A drop covers early releases,
// startup errors, remote disconnects and successful stops through the same path.
pub struct TakeFrame {
    app: AppHandle,
    selected: Option<SelectedFrame>,
    stop_marker: Option<screen_capture::StopMarker>,
}

impl TakeFrame {
    pub fn begin(app: &AppHandle) -> Result<Self, String> {
        let selected = with_area(app, CaptureArea::begin)?;
        Ok(Self {
            app: app.clone(),
            selected,
            stop_marker: None,
        })
    }

    pub fn selected(&self) -> Option<SelectedFrame> {
        self.selected
    }

    pub fn attach(&mut self, recorder: &Arc<Mutex<Recorder>>) {
        self.stop_marker = recorder.lock().unwrap().stop_marker();
        let (token, wake) = with_area(&self.app, |area| {
            let take = area.pan.take.as_mut().unwrap();
            take.recorder = Some(Arc::downgrade(recorder));
            (area.pan.token, take.schedule())
        });
        refresh(&self.app);
        if wake {
            run_worker(self.app.clone(), token);
        }
    }
}

impl Drop for TakeFrame {
    fn drop(&mut self) {
        // Local release and remote Stop share this path. End the media timeline
        // before waiting for a pan, while keeping the recorder alive to finalize.
        if let Some(marker) = self.stop_marker.take() {
            marker.mark();
        }
        let recorder = with_area(&self.app, |area| {
            let take = area.pan.take.as_mut()?;
            take.closing = true;
            take.recorder.as_ref()?.upgrade()
        });
        if let Some(recorder) = recorder {
            drop(recorder.lock().unwrap());
        }
        with_area(&self.app, CaptureArea::end);
        refresh(&self.app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: SelectedFrame = SelectedFrame {
        display_id: 7,
        x: 10,
        y: 15,
        width: 360,
        height: 640,
    };

    fn ready() -> CaptureArea {
        let mut area = CaptureArea::default();
        area.replace(Some(START)).unwrap();
        area
    }

    #[test]
    fn idle_drag_preserves_shape_and_reselection_invalidates_the_old_border() {
        let mut area = ready();
        let (token, generation) = (area.pan.token, area.pan.generation);
        assert!(!area.drag(token, 100, 40));
        assert_eq!(
            area.selected,
            Some(SelectedFrame {
                x: 100,
                y: 40,
                ..START
            })
        );
        assert_eq!(area.pan.generation, generation);
        area.replace(Some(START)).unwrap();
        assert_ne!(area.pan.generation, generation);
        assert!(!area.drag(token, 75, 32));
        assert_eq!(area.selected, Some(START));
        area.replace(None).unwrap();
        assert!(!area.drag(area.pan.token, 75, 32));
        assert_eq!(area.selected, None);
    }

    #[test]
    fn stream_takes_only_latest_drag_and_preview_keeps_acknowledged_position() {
        let mut area = ready();
        let token = area.pan.token;
        assert_eq!(area.begin().unwrap(), Some(START));
        assert!(area.begin().is_err());
        assert!(area.replace(None).is_err());
        // A pending drag during startup waits for attach.
        assert!(!area.drag(token, 50, 21));
        let active = area.pan.take.as_mut().unwrap();
        active.recorder = Some(Weak::new());
        assert!(active.schedule());
        let first = area.next_move(token).unwrap();
        assert_eq!(
            first,
            SelectedFrame {
                x: 50,
                y: 21,
                ..START
            }
        );
        for x in 51..=400 {
            assert!(!area.drag(token, x, 40));
        }
        assert_eq!(area.selected, Some(START));
        area.selected = Some(first);
        let latest = area.next_move(token).unwrap();
        assert_eq!(
            latest,
            SelectedFrame {
                x: 400,
                y: 40,
                ..START
            }
        );
        area.selected = Some(latest);
        assert_eq!(area.next_move(token), None);
        assert!(area.drag(token, 220, 36));
        assert_eq!(area.next_move(token).unwrap().x, 220);
        area.reject_move();
        assert_eq!(area.selected, Some(latest));
        assert!(!area.drag(token, 100, 20));
        assert!(area.drag(area.pan.token, 110, 42));
    }

    #[test]
    fn close_discards_queued_pan_and_prevents_crossing_into_another_take() {
        let mut area = ready();
        let token = area.pan.token;
        area.pan.selecting = true;
        assert!(area.begin().is_err());
        assert!(!area.drag(token, 100, 30));
        area.pan.selecting = false;
        area.begin().unwrap();
        area.pan.take.as_mut().unwrap().recorder = Some(Weak::new());
        assert!(area.drag(token, 90, 32));
        area.pan.take.as_mut().unwrap().closing = true;
        assert!(!area.drag(token, 91, 32));
        assert_eq!(area.next_move(token), None);
        area.end();
        assert_eq!(area.begin().unwrap(), Some(START));
        assert!(!area.drag(token, 102, 33));
        assert!(area.pan.take.as_ref().unwrap().next.is_none());
        area.end();
        assert_eq!(area.selected, Some(START));
    }
}
