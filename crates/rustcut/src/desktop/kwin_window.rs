//! Whether KWin shows RustCut's main window minimized, on native Wayland. Wayland tells a client nothing about that
//! (winit's `is_minimized` is `None` there), so RustCut asks KWin over D-Bus: a one-shot KWin script reports the
//! internal ids and captions of this process's windows to a D-Bus object of RustCut, and
//! `org.kde.KWin.getWindowInfo(id)` says whether that window is minimized. Other compositors have no such interface;
//! there the watch ends quietly and minimize to the tray stays off.
//!
//! The watch runs on the tokio runtime only while it is wanted (a job renders and minimize to the tray is on); the UI
//! reads its latest answer without waiting.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::mpsc;
use zbus::{Connection, OwnedVariant};

/// How often the window's state is asked for.
const POLL: Duration = Duration::from_millis(500);
/// How long the KWin script may take to report the windows.
const FIND_LIMIT: Duration = Duration::from_secs(2);
const PATH: &str = "/io/github/vommie/rustcut/KWinWindows";
const INTERFACE: &str = "io.github.vommie.rustcut.KWinWindows";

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

/// The D-Bus object the KWin script reports to.
struct Finder {
    found: mpsc::UnboundedSender<Option<(String, String)>>,
}

#[zbus::interface(name = "io.github.vommie.rustcut.KWinWindows")]
impl Finder {
    /// One window of this process: KWin's internal id and its caption.
    fn found(&self, id: String, caption: String) {
        let _ = self.found.send(Some((id, caption)));
    }

    /// The script is through.
    fn done(&self) {
        let _ = self.found.send(None);
    }
}

async fn watch(state: Arc<AtomicU8>, title: Arc<Mutex<String>>) {
    if let Err(e) = follow(&state, &title).await {
        tracing::info!(error = %e, "[Tray] KWin cannot say whether the window is minimized; minimize to the tray is off");
    }
    state.store(UNKNOWN, Ordering::Relaxed);
}

async fn follow(state: &AtomicU8, title: &Mutex<String>) -> zbus::Result<()> {
    let connection = Connection::session().await?;
    let (sender, mut found) = mpsc::unbounded_channel();
    connection.object_server().at(PATH, Finder { found: sender }).await?;
    let mut id: Option<String> = None;
    loop {
        if id.is_none() {
            let wanted = title.lock().unwrap_or_else(PoisonError::into_inner).clone();
            id = find(&connection, &mut found, &wanted).await?;
            if id.is_some() {
                tracing::debug!("[Tray] KWin knows the main window");
            }
        }
        if let Some(current) = &id {
            match minimized(&connection, current).await? {
                Some(true) => state.store(MINIMIZED, Ordering::Relaxed),
                Some(false) => state.store(SHOWN, Ordering::Relaxed),
                // The window is gone (hidden to the tray and shown again makes a new one): look for it again.
                None => id = None,
            }
        }
        tokio::time::sleep(POLL).await;
    }
}

/// The KWin script that reports this process's normal windows.
fn script(unique_name: &str) -> String {
    let pid = std::process::id();
    let call = format!("\"{unique_name}\", \"{PATH}\", \"{INTERFACE}\"");
    format!(
        "for (const w of workspace.windowList()) {{ if (w.pid === {pid} && w.normalWindow) {{ \
         callDBus({call}, \"Found\", w.internalId.toString(), w.caption); }} }}\ncallDBus({call}, \"Done\");\n"
    )
}

/// KWin's id of the window titled `title` (or of the only window this process has), via a one-shot KWin script.
async fn find(
    connection: &Connection,
    found: &mut mpsc::UnboundedReceiver<Option<(String, String)>>,
    title: &str,
) -> zbus::Result<Option<String>> {
    let Some(unique) = connection.unique_name() else {
        return Ok(None);
    };
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    let plugin = format!("rustcut-windows-{}", std::process::id());
    let file = dir.join(format!("{plugin}.js"));
    if let Err(e) = std::fs::write(&file, script(unique.as_str())) {
        tracing::warn!(error = %e, "[Tray] The KWin script could not be written");
        return Ok(None);
    }
    while found.try_recv().is_ok() {}
    let scripting = zbus::Proxy::new(connection, "org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting").await?;
    let _: Result<bool, _> = scripting.call("unloadScript", &(plugin.as_str(),)).await;
    let loaded: zbus::Result<i32> = scripting
        .call("loadScript", &(file.to_string_lossy().as_ref(), plugin.as_str()))
        .await;
    let windows = match loaded {
        Ok(number) => {
            let path = format!("/Scripting/Script{number}");
            let script = zbus::Proxy::new(connection, "org.kde.KWin", path.as_str(), "org.kde.kwin.Script").await?;
            script.call_method("run", &()).await?;
            collect(found).await
        }
        Err(e) => Err(e),
    };
    let _: Result<bool, _> = scripting.call("unloadScript", &(plugin.as_str(),)).await;
    if let Err(e) = std::fs::remove_file(&file) {
        tracing::debug!(error = %e, "[Tray] The KWin script file stayed");
    }
    Ok(pick(&windows?, title))
}

/// The windows the script reports, up to its end or the time limit.
async fn collect(found: &mut mpsc::UnboundedReceiver<Option<(String, String)>>) -> zbus::Result<Vec<(String, String)>> {
    let mut windows = Vec::new();
    let _ = tokio::time::timeout(FIND_LIMIT, async {
        while let Some(Some(window)) = found.recv().await {
            windows.push(window);
        }
    })
    .await;
    Ok(windows)
}

/// The window whose caption is the main window's title, else the only one.
fn pick(windows: &[(String, String)], title: &str) -> Option<String> {
    windows
        .iter()
        .find(|(_, caption)| caption == title)
        .or(match windows {
            [only] => Some(only),
            _ => None,
        })
        .map(|(id, _)| id.clone())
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

    fn w(id: &str, caption: &str) -> (String, String) {
        (id.to_owned(), caption.to_owned())
    }

    #[test]
    fn the_main_window_is_found_by_its_title() {
        let windows = [w("a", "RustCut - Settings"), w("b", "clip.mp4 - RustCut")];
        assert_eq!(pick(&windows, "clip.mp4 - RustCut").as_deref(), Some("b"));
        assert_eq!(pick(&windows, "other"), None);
        assert_eq!(pick(&[w("c", "RustCut")], "clip.mp4 - RustCut").as_deref(), Some("c"));
        assert_eq!(pick(&[], "RustCut"), None);
    }

    #[test]
    fn the_script_reports_this_process_only() {
        let text = script(":1.42");
        assert!(text.contains(&format!("w.pid === {}", std::process::id())));
        assert!(text.contains("\":1.42\", \"/io/github/vommie/rustcut/KWinWindows\""));
        assert!(text.contains("\"Done\""));
    }
}
