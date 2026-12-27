// The active Ctrl/Cmd+Shift+R registration is in commands::setup_global_shortcut.

#[cfg(target_os = "macos")]
pub mod macos;

#[allow(unused)]
#[cfg(target_os = "macos")]
mod platform {
    pub use super::macos::*;
}

pub type HotkeyCallback = Box<dyn Fn(bool) + Send + 'static>;

/// Global hotkey management trait
/// Reserved for future hotkey feature implementation (currently using DebugControls in UI)
#[allow(dead_code)]
pub trait HotkeyManager {
    fn register(&mut self, callback: HotkeyCallback) -> Result<(), String>;
    fn unregister(&mut self) -> Result<(), String>;
}

