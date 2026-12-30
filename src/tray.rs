//! Значок в трее: общие для Windows и Linux события и состояние меню.

#[cfg_attr(windows, path = "sys/windows_tray.rs")]
#[cfg_attr(target_os = "linux", path = "sys/linux_tray.rs")]
mod platform;
pub use platform::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Toggle,
    Show,
    PlayPause,
    #[cfg(windows)]
    Pause,
    Prev,
    Next,
    Updates,
    Terms,
    Recommendations,
    Support,
    Quit,
}

/// Что показать в меню: окно свёрнуто или спрятано, играет ли трек, есть ли соседние.
#[cfg_attr(target_os = "linux", derive(Clone, PartialEq, Eq))]
pub struct MenuState {
    #[cfg(target_os = "linux")]
    pub lang: slint::SharedString,
    pub minimized: bool,
    pub playing: bool,
    pub can_prev: bool,
    pub can_next: bool,
}
