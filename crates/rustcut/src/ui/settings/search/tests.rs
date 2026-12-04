use std::time::Instant;

use super::aliases;
use super::entries::{Entry, Jump, Live, LiveCard, LiveField, LiveKey, LivePlugin, entries};
use super::results::{Built, SearchState, refusal};
use crate::ui::keymap::{Action, Keymap};
use crate::ui::notices::Kind as NoticeKind;
use crate::ui::render_settings::rows::Row;
use crate::ui::settings::catalog;
use crate::ui::settings::hotkeys;
use crate::ui::settings::page::Page;
use crate::ui::settings::pages::PageRef;

/// The pages as a fresh RustCut shows them, with one plugin and two profiles.
fn live() -> Live {
    let keymap = Keymap::default();
    Live {
        plugins: vec![LivePlugin {
            id: "auto-folder".into(),
            name: "Auto-Folder".into(),
            description: "Picks the target folder from rules.".into(),
            cards: vec![
                LiveCard {
                    title: "Plugin".into(),
                    fields: vec![LiveField {
                        key: "plugin:auto-folder:#enabled".into(),
                        label: "Run this plugin".into(),
                        help: "Off: it gets no events; its settings stay.".into(),
                        choices: Vec::new(),
                    }],
                },
                LiveCard {
                    title: "Rules".into(),
                    fields: vec![LiveField {
                        key: "plugin:auto-folder:trigger".into(),
                        label: "Apply the rules".into(),
                        help: "When the rules choose a folder.".into(),
                        choices: vec!["When a video opens".into(), "Also for loaded jobs".into()],
                    }],
                },
            ],
        }],
        profiles: vec![
            (
                "av1-archive".into(),
                "AV1 archive".into(),
                "SVT-AV1, quality 30, MKV".into(),
            ),
            (
                "h264-web".into(),
                "H.264 for the web".into(),
                "x264, quality 23, MP4".into(),
            ),
        ],
        hotkeys: hotkeys::rows(&keymap, "")
            .into_iter()
            .map(|row| LiveKey {
                id: row.action.id().to_owned(),
                title: row.action.title().to_owned(),
                group: hotkeys::group(row.action).to_owned(),
                keys: row.keys.iter().map(|(_, l)| l.as_str()).collect::<Vec<_>>().join(" "),
            })
            .collect(),
    }
}

fn built() -> Built {
    Built::new(entries(&live()))
}

/// The ids of what `text` finds, best first.
fn ids(built: &Built, text: &str) -> Vec<String> {
    built
        .find(text)
        .order
        .iter()
        .filter_map(|i| built.entries().get(*i))
        .map(|e| e.id.clone())
        .collect()
}

fn entry<'a>(all: &'a [Entry], id: &str) -> Option<&'a Entry> {
    all.iter().find(|e| e.id == id)
}

#[test]
fn every_row_of_every_page_has_an_entry() {
    let all = entries(&live());
    let mut rows = 0;
    for page in Page::ALL {
        let own = entry(&all, &format!("page:{}", page.id()));
        assert!(
            own.is_some_and(|e| e.jump == Jump::Page),
            "page {} has no entry",
            page.id()
        );
        for card in catalog::cards(page) {
            for field in card.fields {
                let found = entry(&all, field.key);
                assert!(
                    found.is_some_and(|e| e.page == PageRef::Fixed(page)
                        && e.group == card.title
                        && e.label == field.label
                        && e.jump == Jump::Row(field.key.to_owned())),
                    "{} has no entry on {}",
                    field.key,
                    page.id()
                );
                rows += 1;
            }
        }
    }
    assert!(rows > 150, "only {rows} rows");
    for action in Action::ALL {
        assert!(
            entry(&all, &format!("hotkey:{}", action.id())).is_some_and(|e| e.jump == Jump::Hotkey(action.id().into())),
            "the action {} has no entry",
            action.id()
        );
    }
    for kind in NoticeKind::ALL {
        assert!(
            entry(&all, &format!("message:{}", kind.id())).is_some(),
            "{} has no entry",
            kind.id()
        );
    }
    for row in Row::ALL {
        assert!(
            entry(&all, &format!("profile.{}", row.key())).is_some(),
            "{} has no entry",
            row.key()
        );
    }
    for id in [
        "export.folders",
        "filters.crop_ratios",
        "plugins.list",
        "profile:av1-archive",
        "page:plugin:auto-folder",
    ] {
        assert!(entry(&all, id).is_some(), "{id} has no entry");
    }
    // The plugin's rows are on its page, below the Plugins page.
    let trigger = entry(&all, "plugin:auto-folder:trigger");
    assert!(trigger.is_some_and(|e| e.page == PageRef::Plugin("auto-folder".into()) && e.group == "Rules"));
}

#[test]
fn ids_are_unique() {
    let all = entries(&live());
    let mut seen = std::collections::HashSet::new();
    for e in &all {
        assert!(seen.insert(e.id.as_str()), "{} twice", e.id);
    }
}

#[test]
fn every_entry_is_found_by_its_label_and_a_typo_of_it() {
    let built = built();
    let mut typos = 0;
    for (index, e) in built.entries().iter().enumerate() {
        let found = built.find(&e.label);
        let best = found.order.first().copied();
        // Entries with the same label ("Delay") share the top: this one is among them.
        let top_label = best.and_then(|i| built.entries().get(i)).map(|t| t.label.clone());
        assert!(
            found.order.contains(&index),
            "{} is not found by its label {:?}",
            e.id,
            e.label
        );
        assert!(
            top_label.as_deref().is_some_and(|l| l.eq_ignore_ascii_case(&e.label)),
            "{:?} finds {:?} first, not {}",
            e.label,
            top_label,
            e.id
        );
        // Two neighbors swapped in the label's longest word.
        let Some(word) = e
            .label
            .split_whitespace()
            .filter(|w| w.chars().all(char::is_alphanumeric))
            .max_by_key(|w| w.len())
        else {
            continue;
        };
        if word.len() < 5 {
            continue;
        }
        let mut chars: Vec<char> = word.chars().collect();
        chars.swap(1, 2);
        let typo: String = chars.into_iter().collect();
        if typo == word {
            continue;
        }
        let query = e.label.replacen(word, &typo, 1);
        assert!(
            built.find(&query).order.contains(&index),
            "{} is not found by {query:?}",
            e.id
        );
        typos += 1;
    }
    assert!(typos > 100, "only {typos} labels were tried with a typo");
}

#[test]
fn every_keyword_names_an_entry() {
    let all = entries(&live());
    for id in aliases::keyword_ids() {
        assert!(
            aliases::SHARED_IDS.contains(&id) || entry(&all, id).is_some(),
            "the keyword table names {id}, which no page shows"
        );
    }
}

#[test]
fn other_words_find_the_setting() {
    let built = built();
    let first = |text: &str| ids(&built, text).into_iter().next().unwrap_or_default();
    assert_eq!(first("shortcuts"), "page:hotkeys");
    assert_eq!(first("dark mode"), "appearance.theme");
    assert_eq!(first("sidecar"), "hashing.write_sidecar");
    let md5 = ids(&built, "md5");
    assert!(md5.iter().take(3).any(|id| id == "hashing.write_sidecar"), "{md5:?}");
    assert_eq!(first("parallel jobs"), "queue.workers");
    assert_eq!(first("queue.workers"), "queue.workers");
    assert_eq!(first("toast position"), "notices.toasts.position");
    assert_eq!(first("stabilize"), "page:filters");
    assert_eq!(first("crf"), "page:profiles");
    assert_eq!(first("av1 archive"), "profile:av1-archive");
    assert_eq!(first("apply rules"), "plugin:auto-folder:trigger");
    // A choice's value finds its row.
    assert!(ids(&built, "loaded jobs").contains(&"plugin:auto-folder:trigger".to_owned()));
    // Word order and case do not matter.
    assert_eq!(first("WORKERS THUMBNAILS"), "thumbnails.workers");
    assert_eq!(first("thumbnails workers"), "thumbnails.workers");
    // A typo.
    assert_eq!(first("tooltpis"), "appearance.tooltips");
    assert!(ids(&built, "zebra quartz").is_empty());
}

#[test]
fn results_are_grouped_by_page_and_card_and_counted_per_page() {
    let built = built();
    let found = built.find("delay");
    let titles: Vec<&str> = found.groups.iter().map(|g| g.title.as_str()).collect();
    assert!(titles.contains(&"Appearance › Tooltips"), "{titles:?}");
    assert!(
        titles.contains(&"Player › Thumbnails on the seek bar") || titles.iter().any(|t| t.starts_with("Player ›"))
    );
    let total: usize = found.counts.values().sum();
    assert_eq!(total, found.order.len());
    assert_eq!(
        found.order.len(),
        found.groups.iter().map(|g| g.hits.len()).sum::<usize>()
    );
    // The marks point at the label.
    let tooltips = found.groups.iter().find(|g| g.title == "Appearance › Tooltips");
    let parts = tooltips
        .and_then(|g| g.hits.first())
        .map(|h| h.parts.clone())
        .unwrap_or_default();
    assert_eq!(parts, [("Delay".to_owned(), true)]);
}

#[test]
fn keys_walk_the_results_around() {
    let built = built();
    let mut state = SearchState::default();
    assert!(state.edit(&built, "tooltip"));
    assert!(state.active());
    let count = state.found.order.len();
    assert!(count >= 2);
    assert_eq!(state.target(), state.found.order.first().copied());
    state.step(-1);
    assert_eq!(state.current, Some(count - 1));
    state.step(1);
    assert_eq!(state.current, Some(0));
    state.step(1);
    assert_eq!(state.current, Some(1));
    assert_eq!(state.target(), state.found.order.get(1).copied());
    // The pages change: the picked result stays picked.
    let picked = state.picked_entry();
    let again = Built::new(entries(&live()));
    state.refresh(&built, &again);
    assert_eq!(state.picked_entry(), picked);
    // Typing again starts without a pick.
    assert!(state.edit(&again, "tooltips"));
    assert_eq!(state.current, None);
    state.clear();
    assert!(!state.active());
}

#[test]
fn only_the_length_is_checked() {
    let built = built();
    let mut state = SearchState::default();
    assert!(state.edit(&built, "seek"));
    let found = state.found.clone();
    let long = "a".repeat(201);
    assert!(!state.edit(&built, &long));
    assert!(state.error.contains("at most 200"), "{}", state.error);
    // The refused text is not taken: the last results stay.
    assert_eq!(state.found, found);
    assert_eq!(state.text, "seek");
    assert!(refusal(&"b".repeat(200)).is_empty());
    // Punctuation alone searches nothing.
    assert!(state.edit(&built, " .,- "));
    assert!(!state.active());
}

#[test]
fn a_keystroke_is_quick() {
    let started = Instant::now();
    let built = built();
    let made = started.elapsed();
    let started = Instant::now();
    for text in ["s", "se", "see", "seek", "seek s", "seek st", "seek ste", "seek step"] {
        let _ = built.find(text);
    }
    let per_key = started.elapsed() / 8;
    // Generous for a debug build on a busy machine; it is about a millisecond.
    assert!(made.as_millis() < 200, "making the index took {made:?}");
    assert!(per_key.as_millis() < 50, "a keystroke took {per_key:?}");
}
