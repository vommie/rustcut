//! Whether KWin shows RustCut's main window minimized, on native Wayland. Wayland tells a client nothing about that
//! (winit's `is_minimized` is `None` there), so RustCut asks KWin over D-Bus: a one-shot KWin script reports the
//! internal ids and captions of this process's windows (`script::windows`), and `org.kde.KWin.getWindowInfo(id)` says
//! whether that window is minimized. Other compositors have no such interface; there the watch ends quietly and
//! minimize to the tray stays off.
//!
//! The watch runs on the tokio runtime only while it is wanted (a job renders and minimize to the tray is on); the UI
//! reads its latest answer without waiting.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use zbus::{Connection, OwnedVariant};

use super::script::{self, KWinWindow};

/// How often the window's state is asked for.
const POLL: Duration = Duration::from_millis(500);

const UNKNOWN: u8 = 0;
const SHOWN: u8 = 1;
const MINIMIZED: u8 = 2;

/// Follows the main window's minimized state while it lives (dropping it ends the watch).
pub struct MinimizeWatch {
    state: Arc<AtomicU8>,
    title: Arc<Mutex<String>>,
    task: tokio::task::AbortHandle,
}

impl MinimizeWatch {
    /// Starts watching the window of this process whose caption is `title` (the main window's title now).
    pub fn start(runtime: &tokio::runtime::Handle, title: String) -> Self {
        let state = Arc::new(AtomicU8::new(UNKNOWN));
        let title = Arc::new(Mutex::new(title));
        let task = runtime
            .spawn(watch(Arc::clone(&state), Arc::clone(&title)))
            .abort_handle();
        Self { state, title, task }
    }

    /// The main window's title changed (a file was opened): the window is looked for by it again when needed.
    pub fn set_title(&self, title: &str) {
        let mut current = self.title.lock().unwrap_or_else(PoisonError::into_inner);
        if *current != title {
            title.clone_into(&mut current);
        }
    }

    /// KWin's latest answer (`false` while it is not known).
    pub fn minimized(&self) -> bool {
        self.state.load(Ordering::Relaxed) == MINIMIZED
    }
}

impl Drop for MinimizeWatch {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn watch(state: Arc<AtomicU8>, title: Arc<Mutex<String>>) {
    if let Err(e) = follow(&state, &title).await {
        tracing::info!(error = %e, "[Tray] KWin cannot say whether the window is minimized; minimize to the tray is off");
    }
    state.store(UNKNOWN, Ordering::Relaxed);
}

async fn follow(state: &AtomicU8, title: &Mutex<String>) -> zbus::Result<()> {
    let Some(session) = script::session().await else {
        return Err(zbus::Error::Failure("KWin is not running".into()));
    };
    let mut id: Option<String> = None;
    loop {
        if id.is_none() {
            let wanted = title.lock().unwrap_or_else(PoisonError::into_inner).clone();
            id = pick(&script::windows(session).await?, &wanted);
            if id.is_some() {
                tracing::debug!("[Tray] KWin knows the main window");
            }
        }
        if let Some(current) = &id {
            match minimized(&session.connection, current).await? {
                Some(true) => state.store(MINIMIZED, Ordering::Relaxed),
                Some(false) => state.store(SHOWN, Ordering::Relaxed),
                // The window is gone (hidden to the tray and shown again makes a new one): look for it again.
                None => id = None,
            }
        }
        tokio::time::sleep(POLL).await;
    }
}

/// The window whose caption is the main window's title, else the only one.
fn pick(windows: &[KWinWindow], title: &str) -> Option<String> {
    windows
        .iter()
        .find(|w| w.caption == title)
        .or(match windows {
            [only] => Some(only),
            _ => None,
        })
        .map(|w| w.id.clone())
}

/// Whether KWin shows the window minimized; `None` when KWin no longer knows the id.
async fn minimized(connection: &Connection, id: &str) -> zbus::Result<Option<bool>> {
    let kwin = zbus::Proxy::new(connection, "org.kde.KWin", "/KWin", "org.kde.KWin").await?;
    let info: HashMap<String, OwnedVariant> = kwin.call("getWindowInfo", &(id,)).await?;
    Ok(info.get("minimized").and_then(|v| bool::try_from(v).ok()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(id: &str, caption: &str) -> KWinWindow {
        KWinWindow {
            id: id.to_owned(),
            caption: caption.to_owned(),
            x: 0,
            y: 0,
        }
    }

    #[test]
    fn the_main_window_is_found_by_its_title() {
        let windows = [w("a", "RustCut - Settings"), w("b", "clip.mp4 - RustCut")];
        assert_eq!(pick(&windows, "clip.mp4 - RustCut").as_deref(), Some("b"));
        assert_eq!(pick(&windows, "other"), None);
        assert_eq!(pick(&[w("c", "RustCut")], "clip.mp4 - RustCut").as_deref(), Some("c"));
        assert_eq!(pick(&[], "RustCut"), None);
    }
}
