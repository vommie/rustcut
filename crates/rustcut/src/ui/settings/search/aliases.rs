//! Other words for the settings: the synonyms of the whole search (typing one finds the others) and the keywords of
//! single entries (words their texts do not use). English only, like the window. A test checks that every keyword
//! entry names an entry that exists.

/// Words that mean the same in the settings' texts. Each group is searched both ways; keep them narrow (a word in two
/// unrelated groups finds both).
pub const SYNONYMS: &[&[&str]] = &[
    &[
        "hotkey",
        "shortcut",
        "key",
        "keyboard",
        "keybinding",
        "binding",
        "chord",
        "accelerator",
    ],
    &["folder", "directory", "dir", "path", "location"],
    &["delete", "remove", "trash", "erase", "discard"],
    &[
        "message",
        "notification",
        "notice",
        "toast",
        "banner",
        "bubble",
        "alert",
        "popup",
    ],
    &["theme", "appearance", "look", "style", "skin"],
    &["dark", "night"],
    &["color", "tint", "hue"],
    &["render", "encode", "transcode", "convert"],
    &["export", "output", "destination"],
    &["quit", "exit", "close"],
    &["start", "startup", "launch", "boot"],
    &["speed", "fast", "performance", "quick"],
    &["audio", "sound", "volume", "loudness"],
    &["video", "movie", "clip", "film"],
    &["picture", "image", "thumbnail", "preview", "snapshot"],
    &["log", "logging", "journal"],
    &["tag", "keyword"],
    &["rating", "rate", "score", "stars"],
    &["size", "dimension", "resolution"],
    &["section", "segment", "range"],
    &["seek", "scrub"],
    &["warn", "warning", "ask", "confirm", "question", "prompt"],
    &["window", "dialog"],
    &["mouse", "pointer", "cursor"],
    &["tray", "systray"],
    &["update", "upgrade"],
    &["deinterlace", "deinterlacer", "interlaced", "yadif", "bwdif"],
    &["deshake", "stabilize", "stabilization", "shaky", "vidstab"],
    &["hash", "md5", "checksum", "sidecar"],
    &["plugin", "extension", "addon"],
    &["queue", "job", "batch"],
    &["hardware", "gpu", "vaapi", "nvenc", "acceleration"],
    &["reset", "default", "restore"],
    &["animation", "motion", "effect"],
    &["tooltip", "tip"],
    &["template", "pattern", "naming", "filename"],
    &["overwrite", "replace", "conflict", "exists"],
    &["sleep", "suspend", "standby", "awake", "inhibit"],
    &["wheel", "radial", "pie"],
    &["priority", "nice", "niceness"],
    &["program", "binary", "executable"],
];

/// Keywords of single entries, by entry id (an option's key, `page:<id>`, or the ids of `entries.rs`).
const KEYWORDS: &[(&str, &str)] = &[
    ("page:general", "startup quit hold"),
    ("page:player", "playback mpv video audio symbols"),
    ("page:editor", "sections timeline marks keys"),
    ("page:filters", "crop deinterlace deshake resize scale"),
    ("page:export", "file names template output"),
    ("page:folders", "target destination folder wheel favorites"),
    (
        "page:profiles",
        "codec encoder x264 x265 av1 svt quality bitrate crf preset container",
    ),
    ("page:queue", "jobs render rendering workers"),
    ("page:rustview", "library tags rating connection"),
    ("page:messages", "notifications toasts banners bubbles desktop"),
    ("page:dialogs", "questions conflict exists"),
    ("page:hotkeys", "keyboard shortcuts keys bindings"),
    ("page:desktop", "tray taskbar sleep power"),
    ("page:appearance", "theme dark light tooltips"),
    ("page:advanced", "logs programs ffmpeg ffprobe privacy"),
    ("page:plugins", "extensions wasm install"),
    (
        "page:diagnostics",
        "health check problems dependencies doctor test status",
    ),
    ("page:about", "version license credits attribution folders paths"),
    ("general.single_instance", "single instance second start forward files"),
    ("general.confirm_quit_while_rendering", "rendering close"),
    ("general.hold_to_confirm_ms", "press long duration delete"),
    ("desktop.tray.enabled", "notification area icon"),
    ("desktop.taskbar_progress", "task manager progress bar"),
    ("desktop.inhibit_sleep", "power screensaver"),
    ("appearance.theme", "dark mode light mode scheme night"),
    ("appearance.tooltips", "help hover"),
    ("advanced.log_level", "verbose debug trace info"),
    ("advanced.shareable_log", "anonymous redact privacy bug report share"),
    ("player.hwdec", "decoding gpu vdpau nvdec"),
    ("player.normalization", "level compressor dynamic speech"),
    ("player.auto_play", "autoplay playing"),
    ("player.mpv", "external open"),
    ("editor.seek_step_secs", "arrow keys jump seconds"),
    ("editor.fast_scrub", "keyframes drag timeline overview"),
    ("editor.auto_section", "whole automatic"),
    ("export.name_template", "file name variables jinja"),
    ("filters.crop_search.limit", "auto crop black bars borders letterbox"),
    ("filters.deshake.tripod", "static camera"),
    (
        "filters.resize_algorithm",
        "scale scaling lanczos bicubic bilinear resize",
    ),
    ("filters.final_multiple", "even size divisible macroblock"),
    ("folder_wheel.button", "middle click menu"),
    ("queue.workers", "parallel concurrent simultaneous threads"),
    ("queue.when_done", "shutdown power off suspend finished"),
    ("render.nice", "cpu background"),
    ("render.idle_io", "ionice disk io"),
    ("render.stall_timeout_secs", "hang stuck frozen timeout"),
    ("rustview.enabled", "library sync"),
    ("rustview.compact_tree", "small dense"),
    ("hashing.write_sidecar", "file next to the video"),
    ("thumbnails.enabled", "seek bar hover timeline"),
    ("notices.desktop.enabled", "system plasma"),
    ("notices.history.bell", "history"),
    ("plugins.enabled", "wasm"),
    ("plugins.list", "plugin install"),
    ("dialogs.conflict.preselect", "name taken"),
    ("export.folders", "groups favorites places"),
    ("filters.crop_ratios", "aspect 16:9 4:3 square"),
    ("profiles", "render profile"),
    ("hotkeys", "hotkey"),
    ("messages", "message"),
];

/// The keywords of entry `id` ("" = none).
pub fn keywords(id: &str) -> &'static str {
    KEYWORDS.iter().find(|(k, _)| *k == id).map_or("", |(_, words)| words)
}

/// Every id the keyword table names (the tests check them).
#[cfg(test)]
pub fn keyword_ids() -> impl Iterator<Item = &'static str> {
    KEYWORDS.iter().map(|(id, _)| *id)
}

/// The ids that stand for a whole kind of entries (`entries.rs` uses them for every profile, key and message).
#[cfg(test)]
pub const SHARED_IDS: [&str; 3] = ["profiles", "hotkeys", "messages"];
