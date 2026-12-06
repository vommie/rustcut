//! KWin's help on native Wayland, where no program may read or set its windows' positions or learn whether they are
//! minimized. KWin offers both to scripts: a one-shot KWin script, loaded over D-Bus (`org.kde.kwin.Scripting`), reports
//! this process's windows to a D-Bus object of RustCut or moves a window as KWin adds it. Other compositors have no such
//! interface: there every call ends quietly and the compositor places the windows itself.
//!
//! - [`MinimizeWatch`]: whether the main window is minimized (minimize to the tray).
//! - [`position_of`] and [`place`]: the main and Settings windows open where they were last (0.0.131).
//! - [`remember_main`] and [`place_main`]: the main window opens there without a visible move (a KWin rule, as RustSearch
//!   does), and a window that opens maximized is restored to that place (0.0.132).

mod minimize;
mod place;
mod rules;
mod script;

pub use minimize::MinimizeWatch;
pub use place::{MainPlace, place, place_main, position_of, remember_main};
