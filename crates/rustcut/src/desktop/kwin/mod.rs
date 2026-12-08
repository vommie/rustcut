//! KWin's help on native Wayland, where no program may read or set its windows' positions or learn whether they are
//! minimized. KWin offers both to scripts: a one-shot KWin script, loaded over D-Bus (`org.kde.kwin.Scripting`), reports
//! this process's windows to a D-Bus object of RustCut or moves a window as KWin adds it. Other compositors have no such
//! interface: there every call ends quietly and the compositor places the windows itself.
//!
//! - [`MinimizeWatch`]: whether the main window is minimized (minimize to the tray).
//! - [`position_of`] and [`place`]: the main and Settings windows open where they were last (0.0.131).
//! - [`place_main`], [`reported`] and [`remember_main`]: KWin reports every place of the main window, which opens there
//!   without a visible move (a KWin rule rewritten on every move), on the output it was on; a window that opens
//!   maximized is restored to that place.

mod follow;
mod minimize;
mod place;
mod rules;
mod script;

pub use follow::{MainPlace, following, place_main, remember_main, reported};
pub use minimize::MinimizeWatch;
pub use place::{place, position_of};
