//! What the search finds: one entry per thing a page shows. Built from the same sources the pages are drawn from (the
//! catalog's cards, the keymap, the kinds of messages, the profiles, the plugins' manifests), so a new option is found
//! without anyone adding it here; the pages with their own editors are listed in [`special`], whose `match` has no
//! wildcard, so a new kind of page does not compile before it says what the search finds on it.

use crate::ui::notices::Kind as NoticeKind;
use crate::ui::render_settings::rows::Row;
use crate::ui::render_settings::view::row_help;
use crate::ui::settings::catalog::{self, Card};
use crate::ui::settings::field::{Field, Kind};
use crate::ui::settings::page::{Page, Special};
use crate::ui::settings::pages::PageRef;

use super::aliases;

/// Where a result leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Jump {
    /// The page, at its top.
    Page,
    /// The element with the jump key `settings:<key>` on the page (a settings row, the folder tree).
    Row(String),
    /// A row of the Hotkeys page (its filter is emptied first): an action's id or a plugin key.
    Hotkey(String),
    /// A kind of message on Messages > Kinds (the list's search is emptied first).
    Message(String),
    /// A render profile: selected, its row flashes.
    Profile(String),
}

/// One thing the search can find.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// What the keyword table names it by: the option's key, `page:<id>`, `hotkey:<id>`, ...
    pub id: String,
    pub page: PageRef,
    pub page_title: String,
    /// The card or list it stands in ("" = the page itself).
    pub group: String,
    pub label: String,
    pub help: String,
    /// The values a choice offers, a button's text.
    pub choices: Vec<String>,
    /// Other words that find it (the keyword table's); the id's words find it too.
    pub keywords: String,
    pub jump: Jump,
}

/// What the pages show while RustCut runs: the plugins, the profiles, the keys.
#[derive(Debug, Clone, Default)]
pub struct Live {
    pub plugins: Vec<LivePlugin>,
    /// (id, name, summary) in the list's order.
    pub profiles: Vec<(String, String, String)>,
    pub hotkeys: Vec<LiveKey>,
}

/// A plugin's page: its own rows (RustCut's card first) as the page draws them.
#[derive(Debug, Clone, Default)]
pub struct LivePlugin {
    pub id: String,
    pub name: String,
    pub description: String,
    pub cards: Vec<LiveCard>,
}

#[derive(Debug, Clone, Default)]
pub struct LiveCard {
    pub title: String,
    pub fields: Vec<LiveField>,
}

#[derive(Debug, Clone, Default)]
pub struct LiveField {
    /// The row's key (`plugin:<id>:<field>`), also its jump key.
    pub key: String,
    pub label: String,
    pub help: String,
    pub choices: Vec<String>,
}

/// A row of the Hotkeys page.
#[derive(Debug, Clone, Default)]
pub struct LiveKey {
    /// The row's id: an action's id or a plugin key.
    pub id: String,
    pub title: String,
    pub group: String,
    /// The keys' labels, joined.
    pub keys: String,
}

/// Every entry: page by page in the sidebar's order, each page's own entry first; the plugins' pages after the
/// Plugins page.
pub fn entries(live: &Live) -> Vec<Entry> {
    let mut out = Vec::new();
    for page in Page::ALL {
        out.push(page_entry(page));
        for card in catalog::cards(page) {
            out.extend(card.fields.iter().map(|field| field_entry(page, card, field)));
        }
        special(page, live, &mut out);
        if page == Page::Plugins {
            for plugin in &live.plugins {
                plugin_entries(plugin, &mut out);
            }
        }
    }
    out
}

/// The page itself: found by its title, described by what it holds.
fn page_entry(page: Page) -> Entry {
    let cards: Vec<&str> = catalog::cards(page).iter().map(|c| c.title).collect();
    let help = match special_help(page.special()) {
        "" => cards.join(", "),
        own if cards.is_empty() => own.to_owned(),
        own => format!("{}, {own}", cards.join(", ")),
    };
    let id = format!("page:{}", page.id());
    Entry {
        keywords: aliases::keywords(&id).to_owned(),
        id,
        page: PageRef::Fixed(page),
        page_title: page.title().to_owned(),
        group: String::new(),
        label: page.title().to_owned(),
        help,
        choices: Vec::new(),
        jump: Jump::Page,
    }
}

/// What a page's own editor holds, for the page's description.
const fn special_help(special: Special) -> &'static str {
    match special {
        Special::None => "",
        Special::Folders => "the folder tree",
        Special::Profiles => "Every render profile and its encoding settings",
        Special::Hotkeys => "Every action's keys",
        Special::About => "Version, licenses and RustCut's folders",
        Special::Messages => "where each kind of message appears",
        Special::CropRatios => "the crop's aspect ratios",
        Special::Diagnostics => "What RustCut needs and how it is doing",
        Special::Plugins => "the installed plugins",
    }
}

fn field_entry(page: Page, card: &Card, field: &Field) -> Entry {
    let choices = match field.kind {
        Kind::Choice(items) => items.iter().map(|s| (*s).to_owned()).collect(),
        Kind::Button(text) => vec![text.to_owned()],
        _ => Vec::new(),
    };
    Entry {
        id: field.key.to_owned(),
        page: PageRef::Fixed(page),
        page_title: page.title().to_owned(),
        group: card.title.to_owned(),
        label: field.label.to_owned(),
        help: field.help.to_owned(),
        choices,
        keywords: aliases::keywords(field.key).to_owned(),
        jump: Jump::Row(field.key.to_owned()),
    }
}

/// What a page's own editor shows.
fn special(page: Page, live: &Live, out: &mut Vec<Entry>) {
    let own = |id: &str, group: &str, label: &str, help: &str, jump: Jump| Entry {
        id: id.to_owned(),
        page: PageRef::Fixed(page),
        page_title: page.title().to_owned(),
        group: group.to_owned(),
        label: label.to_owned(),
        help: help.to_owned(),
        choices: Vec::new(),
        keywords: aliases::keywords(id).to_owned(),
        jump,
    };
    match page.special() {
        Special::None | Special::About | Special::Diagnostics => {}
        Special::Folders => out.push(own(
            "export.folders",
            "Target folders",
            "Folder tree",
            "The folders jobs are saved in: groups, pictures, colors, favorites and their places on the wheel.",
            Jump::Row("export.folders".to_owned()),
        )),
        Special::CropRatios => out.push(own(
            "filters.crop_ratios",
            "Crop ratios",
            "Crop ratios",
            "The aspect ratios the crop offers on the video and in the Filters panel.",
            Jump::Row("filters.crop_ratios".to_owned()),
        )),
        Special::Profiles => {
            for (id, name, summary) in &live.profiles {
                let mut e = own(
                    &format!("profile:{id}"),
                    "Profiles",
                    name,
                    summary,
                    Jump::Profile(id.clone()),
                );
                aliases::keywords("profiles").clone_into(&mut e.keywords);
                out.push(e);
            }
            for row in Row::ALL {
                let help = row_help(row);
                let key = format!("profile.{}", row.key());
                out.push(own(
                    &key,
                    "Profile editor",
                    help.label,
                    help.tooltip,
                    Jump::Row(key.clone()),
                ));
            }
        }
        Special::Hotkeys => out.extend(live.hotkeys.iter().map(|k| {
            // The description says the keys, as the page shows them.
            let keys = if k.keys.is_empty() { "No key" } else { k.keys.as_str() };
            let mut e = own(
                &format!("hotkey:{}", k.id),
                &k.group,
                &k.title,
                keys,
                Jump::Hotkey(k.id.clone()),
            );
            e.keywords = words(&k.keys, aliases::keywords("hotkeys"));
            e
        })),
        Special::Messages => out.extend(NoticeKind::ALL.iter().map(|kind| {
            let info = kind.info();
            let help = [info.sample.0, info.sample.1]
                .iter()
                .filter(|s| !s.is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join(": ");
            let mut e = own(
                &format!("message:{}", info.id),
                info.group.title(),
                info.title,
                &help,
                Jump::Message(info.id.to_owned()),
            );
            e.keywords = words(info.id, aliases::keywords("messages"));
            e
        })),
        Special::Plugins => out.push(own(
            "plugins.list",
            "Installed plugins",
            "Installed plugins",
            "Install, switch on and off, order, update and remove plugins.",
            Jump::Page,
        )),
    }
}

/// A plugin's page and its rows.
fn plugin_entries(plugin: &LivePlugin, out: &mut Vec<Entry>) {
    let page = PageRef::Plugin(plugin.id.clone());
    out.push(Entry {
        id: format!("page:plugin:{}", plugin.id),
        page: page.clone(),
        page_title: plugin.name.clone(),
        group: String::new(),
        label: plugin.name.clone(),
        help: plugin.description.clone(),
        choices: Vec::new(),
        keywords: format!("{} {}", plugin.id, aliases::keywords("plugins.list"))
            .trim()
            .to_owned(),
        jump: Jump::Page,
    });
    for card in &plugin.cards {
        out.extend(card.fields.iter().map(|field| Entry {
            id: field.key.clone(),
            page: page.clone(),
            page_title: plugin.name.clone(),
            group: card.title.clone(),
            label: field.label.clone(),
            help: field.help.clone(),
            choices: field.choices.clone(),
            keywords: String::new(),
            jump: Jump::Row(field.key.clone()),
        }));
    }
}

/// Two lists of words as one.
fn words(a: &str, b: &str) -> String {
    format!("{a} {b}").trim().to_owned()
}
