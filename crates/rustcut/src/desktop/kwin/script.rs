//! One-shot KWin scripts and the D-Bus object they report to. A script is written to a file in the runtime folder,
//! loaded and run through `org.kde.kwin.Scripting`, and unloaded when it is through; it calls back with `callDBus`
//! (`Found` for a window, `Done` at its end with the number of windows it reported), tagged with its request, so
//! several scripts may run at once. The calls may be handled in any order, so `Done` says how many to wait for.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::{OnceCell, mpsc};
use zbus::Connection;

const PATH: &str = "/io/github/vommie/rustcut/KWinWindows";
const INTERFACE: &str = "io.github.vommie.rustcut.KWinWindows";
/// How long a listing script may take to report the windows.
const LIST_LIMIT: Duration = Duration::from_secs(2);

/// One window of this process as KWin reports it: its internal id, caption and frame position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KWinWindow {
    pub id: String,
    pub caption: String,
    pub x: i32,
    pub y: i32,
}

/// What a script reports.
#[derive(Debug)]
pub enum Report {
    Window(KWinWindow),
    /// The script is through after reporting this many windows.
    Done(usize),
}

type Waiting = Arc<Mutex<HashMap<String, mpsc::UnboundedSender<Report>>>>;

/// The D-Bus object the scripts report to.
struct Reporter {
    waiting: Waiting,
    /// KWin's unique bus name: only its calls count (another program on the session bus could call the object too).
    kwin: String,
}

impl Reporter {
    fn sent_by_kwin(&self, header: &zbus::message::Header<'_>) -> bool {
        header.sender().is_some_and(|s| s.as_str() == self.kwin)
    }

    fn send(&self, request: &str, report: Report) {
        if let Some(sender) = self.waiting.lock().unwrap_or_else(PoisonError::into_inner).get(request) {
            let _ = sender.send(report);
        }
    }
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "zbus's interface macro hands the header over by value"
)]
// `spawn = false`: the calls are handled one after another in the order KWin sent them. With a task for each call (zbus's
// default, on Tokio's worker threads), two places reported back to back (KWin's restore, then the script's) arrived in
// the wrong order and the older one was kept.
#[zbus::interface(name = "io.github.vommie.rustcut.KWinWindows", spawn = false)]
impl Reporter {
    /// One window of this process (the position as whole numbers in text, like every argument).
    fn found(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        request: String,
        id: String,
        caption: String,
        x: String,
        y: String,
    ) {
        if !self.sent_by_kwin(&header) {
            return;
        }
        let (x, y) = (x.parse().unwrap_or_default(), y.parse().unwrap_or_default());
        self.send(&request, Report::Window(KWinWindow { id, caption, x, y }));
    }

    /// The script is through after reporting `count` windows.
    fn done(&self, #[zbus(header)] header: zbus::message::Header<'_>, request: String, count: String) {
        if !self.sent_by_kwin(&header) {
            return;
        }
        self.send(&request, Report::Done(count.parse().unwrap_or_default()));
    }
}

/// The session bus connection with the report object, while KWin runs.
pub struct Session {
    pub connection: Connection,
    waiting: Waiting,
    next: AtomicU64,
}

static SESSION: OnceCell<Option<Session>> = OnceCell::const_new();

/// The session, set up on the first call; `None` without a session bus or without KWin (checked once).
pub async fn session() -> Option<&'static Session> {
    SESSION
        .get_or_init(|| async {
            match Session::start().await {
                Ok(Some(session)) => Some(session),
                Ok(None) => {
                    tracing::info!("[Desktop] KWin is not running: windows are placed by the compositor alone");
                    None
                }
                Err(e) => {
                    tracing::info!(error = %e, "[Desktop] No session bus: KWin's window help is off");
                    None
                }
            }
        })
        .await
        .as_ref()
}

impl Session {
    async fn start() -> zbus::Result<Option<Self>> {
        let connection = Connection::session().await?;
        let bus = zbus::fdo::DBusProxy::new(&connection).await?;
        let kwin = zbus::names::BusName::try_from("org.kde.KWin")?;
        let Ok(owner) = bus.get_name_owner(kwin).await else {
            return Ok(None);
        };
        let waiting = Waiting::default();
        connection
            .object_server()
            .at(
                PATH,
                Reporter {
                    waiting: Arc::clone(&waiting),
                    kwin: owner.to_string(),
                },
            )
            .await?;
        Ok(Some(Self {
            connection,
            waiting,
            next: AtomicU64::new(0),
        }))
    }

    /// Loads and runs the script `body` makes (it gets the `callDBus` calls for its reports).
    pub async fn run(&'static self, body: impl FnOnce(&Calls) -> String) -> zbus::Result<Running> {
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        let unique = self
            .connection
            .unique_name()
            .map(ToString::to_string)
            .unwrap_or_default();
        let request = format!("r{number}");
        let calls = Calls {
            target: format!("{}, \"{PATH}\", \"{INTERFACE}\"", js_string(&unique)),
            request: js_string(&request),
        };
        let plugin = format!("rustcut-{}-{number}", std::process::id());
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, PathBuf::from);
        let file = dir.join(format!("{plugin}.js"));
        std::fs::write(&file, body(&calls)).map_err(|e| zbus::Error::Failure(e.to_string()))?;
        let (sender, reports) = mpsc::unbounded_channel();
        self.waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(request.clone(), sender);
        let running = Running {
            session: self,
            number: std::sync::atomic::AtomicI32::new(-1),
            plugin,
            file,
            request,
            reports,
        };
        match running.start().await {
            Ok(()) => Ok(running),
            Err(e) => {
                running.finish().await;
                Err(e)
            }
        }
    }

    async fn scripting(&self) -> zbus::Result<zbus::Proxy<'static>> {
        zbus::Proxy::new(&self.connection, "org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting").await
    }
}

/// The `callDBus` statements a script reports with.
pub struct Calls {
    target: String,
    request: String,
}

impl Calls {
    /// Reports a window; `args`: JavaScript expressions for the id, caption, x and y, each a string.
    pub fn found(&self, args: &str) -> String {
        format!("callDBus({}, \"Found\", {}, {args});", self.target, self.request)
    }

    /// Reports the script's end; `count`: a JavaScript expression for the number of windows reported.
    pub fn done(&self, count: &str) -> String {
        format!(
            "callDBus({}, \"Done\", {}, String({count}));",
            self.target, self.request
        )
    }
}

#[cfg(test)]
impl Calls {
    pub fn for_test() -> Self {
        Self {
            target: "\"x\", \"/p\", \"i\"".to_owned(),
            request: "\"r0\"".to_owned(),
        }
    }
}

/// A loaded script: its reports, and [`Running::finish`] unloads it.
pub struct Running {
    session: &'static Session,
    /// KWin's number of the loaded script.
    number: std::sync::atomic::AtomicI32,
    plugin: String,
    file: PathBuf,
    request: String,
    pub reports: mpsc::UnboundedReceiver<Report>,
}

impl Running {
    async fn start(&self) -> zbus::Result<()> {
        let scripting = self.session.scripting().await?;
        let number: i32 = scripting
            .call(
                "loadScript",
                &(self.file.to_string_lossy().as_ref(), self.plugin.as_str()),
            )
            .await?;
        if number < 0 {
            return Err(zbus::Error::Failure("KWin did not load the script".into()));
        }
        self.number.store(number, Ordering::Relaxed);
        // `Scripting.start` runs every loaded script that does not run yet. Not `run` on the script's object first
        // (`/Scripting/Script<number>`): KWin numbers a new script by the count of loaded ones, so after another script
        // went the number can be one a running or dying script still holds, and `run` reaches that one: ours never runs
        // (RustKnown, Plasma 6.8). RustCut loads and unloads many one-shot scripts, so this happens.
        let started: zbus::Result<()> = scripting.call("start", &()).await;
        if started.is_err() {
            self.kick().await?;
        }
        Ok(())
    }

    /// Runs the script through its own object (the way before `Scripting.start`; for a script that did not answer).
    pub async fn kick(&self) -> zbus::Result<()> {
        let number = self.number.load(Ordering::Relaxed);
        let path = format!("/Scripting/Script{number}");
        let script = zbus::Proxy::new(
            &self.session.connection,
            "org.kde.KWin",
            path.as_str(),
            "org.kde.kwin.Script",
        )
        .await?;
        script.call_method("run", &()).await?;
        Ok(())
    }

    /// Unloads the script and removes its file.
    pub async fn finish(self) {
        if let Ok(scripting) = self.session.scripting().await {
            let _: zbus::Result<bool> = scripting.call("unloadScript", &(self.plugin.as_str(),)).await;
        }
        if let Err(e) = std::fs::remove_file(&self.file) {
            tracing::debug!(error = %e, "[Desktop] The KWin script file stayed");
        }
        self.session
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.request);
    }
}

/// This process's normal windows, as KWin knows them now.
pub async fn windows(session: &'static Session) -> zbus::Result<Vec<KWinWindow>> {
    let pid = std::process::id();
    let mut running = session
        .run(|c| {
            format!(
                "let count = 0;\nfor (const w of workspace.windowList()) {{\n  \
                 if (w.pid === {pid} && w.normalWindow) {{\n    const g = w.frameGeometry;\n    count++;\n    {}\n  \
                 }}\n}}\n{}\n",
                c.found("w.internalId.toString(), w.caption, String(Math.round(g.x)), String(Math.round(g.y))"),
                c.done("count")
            )
        })
        .await?;
    let mut windows = Vec::new();
    let mut expected: Option<usize> = None;
    let _ = tokio::time::timeout(LIST_LIMIT, async {
        while expected.is_none_or(|n| windows.len() < n) {
            match running.reports.recv().await {
                Some(Report::Window(window)) => windows.push(window),
                Some(Report::Done(count)) => expected = Some(count),
                None => break,
            }
        }
    })
    .await;
    running.finish().await;
    Ok(windows)
}

/// `text` as a JavaScript string literal (JSON's string syntax is valid JavaScript).
pub fn js_string(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_become_safe_javascript_strings() {
        assert_eq!(js_string("clip.mp4 - RustCut"), "\"clip.mp4 - RustCut\"");
        assert_eq!(js_string("a\"b\\c\nd"), "\"a\\\"b\\\\c\\nd\"");
    }

    #[test]
    fn reports_carry_their_request() {
        let calls = Calls {
            target: "\":1.42\", \"/p\", \"i\"".to_owned(),
            request: js_string("r7"),
        };
        assert_eq!(
            calls.done("count"),
            "callDBus(\":1.42\", \"/p\", \"i\", \"Done\", \"r7\", String(count));"
        );
        assert_eq!(
            calls.found("a, b, c, d"),
            "callDBus(\":1.42\", \"/p\", \"i\", \"Found\", \"r7\", a, b, c, d);"
        );
    }
}
