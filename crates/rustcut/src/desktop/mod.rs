//! Desktop integration: single instance with file forwarding, and (P5) the sleep lock, suspend and power off through
//! logind, the taskbar progress and notifications (`service` is the actor behind them); the window system (X11 or
//! native Wayland, 0.0.130) with file drops and activation on both.

pub mod activation;
pub mod color_scheme;
pub mod file_drop;
pub mod instance;
pub mod kwin_window;
pub mod logind;
pub mod notify;
pub mod service;
pub mod taskbar;
pub mod window_system;
pub mod x11_dialog;
pub mod x11_front;
