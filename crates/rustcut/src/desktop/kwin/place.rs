//! Window positions on native Wayland. Wayland tells no program where its windows are and lets none place them, so
//! RustCut's main and Settings windows would open wherever the compositor puts them. Under KWin they open where the user
//! left them: [`position_of`] reads a window's frame position from KWin, and [`place`] loads a script that moves the
//! window as KWin adds it (before its first frame is seen), when the position lies on a screen. On X11 winit reads and
//! sets positions itself.

use std::future::Future;
use std::time::Duration;

use slint::winit_030::WinitWindowAccessor as _;

use super::script::{self, KWinWindow, Report, Running};

/// How long the UI thread waits for KWin to load a script or to list the windows.
const WAIT: Duration = Duration::from_millis(500);
/// How long the placing script waits for its window to be added.
const PLACE_LIMIT: Duration = Duration::from_secs(10);

/// The window's position: winit's on X11, KWin's frame position on native Wayland; `None` when it is not known (a
/// compositor other than KWin, a window that is not shown).
pub fn position_of(window: &slint::Window, runtime: &tokio::runtime::Handle) -> Option<(i32, i32)> {
    if crate::app::window::positions_work() {
        let position = window.position();
        return Some((position.x, position.y));
    }
    let title = window.with_winit_window(slint::winit_030::winit::window::Window::title)?;
    let windows = wait(runtime, async {
        let session = script::session().await?;
        script::windows(session)
            .await
            .map_err(|e| tracing::debug!(error = %e, "[Desktop] KWin did not list the windows"))
            .ok()
    })?;
    let found = by_caption(&windows, &title);
    if found.is_none() {
        tracing::debug!(
            title,
            windows = ?windows.iter().map(|w| w.caption.as_str()).collect::<Vec<_>>(),
            "[Desktop] KWin does not know the window by its title; its position stays as stored"
        );
    }
    found.map(|w| (w.x, w.y))
}

/// Native Wayland: moves the window titled `title`, shown right now and not yet drawn (winit may make it only later),
/// to `position` (KWin's frame position) as KWin adds it. Nothing on X11 (the position is set before the window is
/// shown there) or without KWin.
pub fn place(runtime: &tokio::runtime::Handle, title: &str, position: (i32, i32)) {
    if let Some(running) = load(runtime, title, position, false) {
        unload_when_placed(runtime, running);
    }
}

/// The main window's placing script while it is needed: a window that opens maximized has no normal place in KWin, so
/// the script stays until RustCut quits and puts the window's first restore at the stored place.
pub struct MainPlace {
    running: Running,
    runtime: tokio::runtime::Handle,
}

impl MainPlace {
    /// Unloads the script (at quit).
    pub fn finish(self) {
        let running = self.running;
        let _ = wait(&self.runtime, async move {
            running.finish().await;
            Some(())
        });
    }
}

/// Native Wayland: [`place`] for the main window. When it opens `maximized` (RustCut maximizes it as it appears) its
/// place stays untouched and the first restore goes to `position` instead (the returned script must be kept until
/// quit). A window whose title KWin's rule matched is already there (`rules`); the script then changes nothing.
pub fn place_main(
    runtime: &tokio::runtime::Handle,
    title: &str,
    position: (i32, i32),
    maximized: bool,
) -> Option<MainPlace> {
    let running = load(runtime, title, position, maximized)?;
    if maximized {
        return Some(MainPlace {
            running,
            runtime: runtime.clone(),
        });
    }
    unload_when_placed(runtime, running);
    None
}

/// Loads the placing script (the UI thread waits at most [`WAIT`]); `None` on X11 or without KWin.
fn load(runtime: &tokio::runtime::Handle, title: &str, position: (i32, i32), maximized: bool) -> Option<Running> {
    if crate::app::window::positions_work() {
        return None;
    }
    let title = title.to_owned();
    wait(runtime, async move {
        let session = script::session().await?;
        session
            .run(|c| place_script(std::process::id(), &title, position, maximized, &c.done("1")))
            .await
            .map_err(|e| tracing::debug!(error = %e, "[Desktop] KWin did not load the placing script"))
            .ok()
    })
}

/// The script stays until the window is added (or the time is up), then it is unloaded.
fn unload_when_placed(runtime: &tokio::runtime::Handle, mut running: Running) {
    runtime.spawn(async move {
        let placed = tokio::time::timeout(PLACE_LIMIT, async {
            while let Some(report) = running.reports.recv().await {
                if matches!(report, Report::Done(_)) {
                    return;
                }
            }
        })
        .await
        .is_ok();
        tracing::debug!(placed, "[Desktop] Window placed by KWin where it was last");
        running.finish().await;
    });
}

/// The script that moves this process's window titled `title` to `(x, y)` as KWin adds it (or now, when it is there
/// already) and then calls `done`. A position on no screen (one that was unplugged) is left to KWin's placement. A
/// window that is or becomes maximized as it opens (`maximized`: RustCut maximizes it) keeps its place; its first
/// restore, unless the user drags it out of the maximized state, goes to `(x, y)` (KWin would put it in the corner:
/// it never had a normal place). The restore part follows RustSearch's `kwin/place.js` @ 504a25d.
fn place_script(pid: u32, title: &str, (x, y): (i32, i32), maximized: bool, done: &str) -> String {
    let title = script::js_string(title);
    format!(
        "let placed = false;\n\
         const MAXIMIZED = {maximized};\n\
         const OPENING_MS = 3000;\n\
         const fits = (x, y) => workspace.screens.some(s => {{\n  const g = s.geometry;\n  \
         return x >= g.x && y >= g.y && x < g.x + g.width && y < g.y + g.height;\n}});\n\
         const moveThere = w => {{\n  if (!fits({x}, {y})) return;\n  const g = w.frameGeometry;\n  \
         w.frameGeometry = {{ x: {x}, y: {y}, width: g.width, height: g.height }};\n}};\n\
         const restoreThere = w => {{\n  const opened = Date.now();\n  let armed = true;\n  \
         w.maximizedChanged.connect(() => {{\n    \
         if (w.maximizeMode !== 0) {{ armed = armed || Date.now() - opened < OPENING_MS; return; }}\n    \
         if (!armed) return;\n    armed = false;\n    if (!w.move) moveThere(w);\n  }});\n  \
         w.interactiveMoveResizeStarted.connect(() => {{ armed = false; }});\n}};\n\
         const place = w => {{\n  \
         if (placed || w.pid !== {pid} || !w.normalWindow || w.caption !== {title}) return;\n  \
         placed = true;\n  \
         if (MAXIMIZED || w.maximizeMode !== 0) restoreThere(w); else moveThere(w);\n  \
         {done}\n}};\n\
         workspace.windowAdded.connect(place);\n\
         for (const w of workspace.windowList()) place(w);\n"
    )
}

/// Native Wayland: keeps the main window's place `position` in KWin's rule (`rules`), so its next window opens there
/// without being moved after it appears; KWin reads its rules again when the file changed. Nothing on X11 or without
/// KWin.
pub fn remember_main(runtime: &tokio::runtime::Handle, position: (i32, i32)) {
    if crate::app::window::positions_work() {
        return;
    }
    let Some(file) = super::rules::file() else { return };
    let _ = wait(runtime, async move {
        let session = script::session().await?;
        // The title the main window opens with (a file opened at the start changes it; the placing script serves then).
        let title = crate::app::window::title(None);
        match super::rules::update(&file, rustcut_core::app_identity::APP_ID, &title, Some(position)) {
            Ok(true) => {
                let kwin = zbus::Proxy::new(&session.connection, "org.kde.KWin", "/KWin", "org.kde.KWin").await;
                let reread: zbus::Result<()> = match kwin {
                    Ok(kwin) => kwin.call("reconfigure", &()).await,
                    Err(e) => Err(e),
                };
                if let Err(e) = reread {
                    tracing::warn!(error = %e, "[Desktop] KWin did not read its window rules again");
                }
                tracing::info!("[Desktop] KWin rule for the main window's place written");
            }
            Ok(false) => {}
            Err(e) => tracing::warn!(error = %e, "[Desktop] The KWin rule for the main window could not be written"),
        }
        Some(())
    });
}

/// The window with the caption `title`.
fn by_caption<'a>(windows: &'a [KWinWindow], title: &str) -> Option<&'a KWinWindow> {
    windows.iter().find(|w| w.caption == title)
}

/// Runs `job` on the runtime and waits for its answer on this (the UI) thread, at most [`WAIT`].
pub(super) fn wait<T: Send + 'static>(
    runtime: &tokio::runtime::Handle,
    job: impl Future<Output = Option<T>> + Send + 'static,
) -> Option<T> {
    let (sender, answer) = std::sync::mpsc::sync_channel(1);
    runtime.spawn(async move {
        let _ = sender.send(tokio::time::timeout(WAIT, job).await.ok().flatten());
    });
    answer
        .recv_timeout(WAIT.saturating_add(Duration::from_millis(100)))
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(caption: &str, x: i32, y: i32) -> KWinWindow {
        KWinWindow {
            id: caption.to_owned(),
            caption: caption.to_owned(),
            x,
            y,
        }
    }

    #[test]
    fn the_window_is_found_by_its_title_only() {
        let windows = [w("RustCut - Settings", 10, 20), w("clip.mp4 - RustCut", 30, 40)];
        assert_eq!(
            by_caption(&windows, "RustCut - Settings").map(|w| (w.x, w.y)),
            Some((10, 20))
        );
        assert_eq!(by_caption(&windows[1..], "RustCut - Settings"), None);
    }

    #[test]
    fn the_placing_script_moves_only_this_window_onto_a_screen() {
        let text = place_script(4711, "a \"b\"", (-5, 300), false, "DONE;");
        assert!(text.contains("w.pid !== 4711"));
        assert!(text.contains("w.caption !== \"a \\\"b\\\"\""));
        assert!(text.contains("if (!fits(-5, 300)) return;"));
        assert!(text.contains("w.frameGeometry = { x: -5, y: 300, width: g.width, height: g.height };"));
        assert!(text.contains("workspace.windowAdded.connect(place);"));
        assert!(text.contains("const MAXIMIZED = false;"));
        assert!(text.contains("DONE;"));
    }

    #[test]
    fn a_maximized_window_keeps_its_place_and_restores_there() {
        let text = place_script(1, "RustCut", (10, 20), true, "DONE;");
        assert!(text.contains("const MAXIMIZED = true;"));
        assert!(text.contains("if (MAXIMIZED || w.maximizeMode !== 0) restoreThere(w); else moveThere(w);"));
        assert!(text.contains("if (!w.move) moveThere(w);"));
    }
}
