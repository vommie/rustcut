//! The search over every page (user request 2026-12-04, like RustPortfolio's and RustMule's): a field at the top of
//! the sidebar finds every setting by its label, description, card, page, choices and other words (`aliases.rs`),
//! forgiving case, accents, word order and small typos (`rustcut_core::search`). While it runs, the results stand in
//! the page's place, one card per page and card with the matched parts marked; the sidebar counts each page's results
//! and dims the pages without any. Up/Down pick a result, Enter or a click jumps to it: the page opens, a filter of
//! the page that would hide it is emptied, and the row scrolls into view and flashes. Escape empties the field, a
//! second one closes the window; Ctrl+F comes back to it. The search is not kept: a jump, a page picked in the sidebar
//! and closing the window end it (like the siblings).
//!
//! The entries are made from the pages' own sources whenever the pages change (`entries.rs`), so the results always
//! show what the pages show.

mod aliases;
mod entries;
mod results;
#[cfg(test)]
mod tests;

use std::rc::{Rc, Weak};

use slint::{ComponentHandle as _, Model as _, ModelRc, VecModel};

use self::entries::{Jump, Live, LiveCard, LiveField, LiveKey, LivePlugin};
use self::results::{Built, SearchState};
use super::SettingsBridge;
use super::page::Page;
use super::pages::{PageRef, PageRow};
use crate::util::model::sync;
use crate::{SearchGroupView, SearchHitView, SearchPart, SettingsUi, SettingsWindow};

/// What the empty result says beside the searched text.
const EMPTY_HINT: &str = "Check the spelling, use fewer words or another word for it, for example \"key\" for the \
                          hotkeys or \"folder\" for the target folders.";

/// The search's state, its index (made again when the pages change) and the result models.
#[derive(Default)]
pub struct Search {
    state: SearchState,
    built: Option<Rc<Built>>,
    groups: Rc<VecModel<SearchGroupView>>,
    /// One hit model per group slot, so a card keeps its rows while the picked one changes.
    slots: Vec<Rc<VecModel<SearchHitView>>>,
}

/// Connects the field's callbacks.
pub(super) fn connect(this: &Weak<SettingsBridge>, window: &SettingsWindow) {
    let ui = window.global::<SettingsUi<'_>>();
    let groups = this
        .upgrade()
        .map(|b| Rc::clone(&b.search.borrow().groups))
        .unwrap_or_default();
    ui.set_search_groups(ModelRc::from(groups));
    ui.set_search_empty(EMPTY_HINT.into());
    let t = this.clone();
    ui.on_search_edited(move |text| {
        if let Some(b) = t.upgrade() {
            b.search_edited(&text);
        }
    });
    let t = this.clone();
    ui.on_search_step(move |by| {
        if let Some(b) = t.upgrade() {
            b.search_step(by);
        }
    });
    let t = this.clone();
    ui.on_search_accept(move || {
        if let Some(b) = t.upgrade() {
            let target = b.search.borrow().state.target();
            if let Some(entry) = target {
                b.search_jump(entry);
            }
        }
    });
    let t = this.clone();
    ui.on_search_pick(move |index| {
        if let Some(b) = t.upgrade() {
            let entry = usize::try_from(index)
                .ok()
                .and_then(|i| b.search.borrow().state.found.order.get(i).copied());
            if let Some(entry) = entry {
                b.search_jump(entry);
            }
        }
    });
}

impl SettingsBridge {
    /// Whether results show instead of the page.
    pub(super) fn searching(&self) -> bool {
        self.search.borrow().state.active()
    }

    /// The sidebar row's result count while the search runs (a folded page counts its sub-pages' too).
    pub(super) fn search_count(&self, row: &PageRow) -> Option<usize> {
        let search = self.search.borrow();
        if !search.state.active() {
            return None;
        }
        let folded: Vec<PageRef> = if row.expandable && !row.expanded {
            self.folded_children(row)
        } else {
            Vec::new()
        };
        Some(search.state.count(&row.page, &folded))
    }

    /// The sub-pages hidden below a folded row.
    fn folded_children(&self, row: &PageRow) -> Vec<PageRef> {
        match row.page {
            PageRef::Fixed(Page::Plugins) => self
                .search
                .borrow()
                .state
                .found
                .counts
                .keys()
                .filter(|p| matches!(p, PageRef::Plugin(_)))
                .cloned()
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The pages changed (a setting, a plugin, a profile, the keys): the entries are made again, a running search
    /// searches again.
    pub(super) fn search_pages_changed(&self) {
        let before = self.search.borrow_mut().built.take();
        if !self.searching() {
            return;
        }
        let built = self.search_built();
        let mut search = self.search.borrow_mut();
        let before = before.unwrap_or_else(|| Rc::clone(&built));
        search.state.refresh(&before, &built);
    }

    /// The index, made from the pages as they are now when it is missing.
    fn search_built(&self) -> Rc<Built> {
        if let Some(built) = self.search.borrow().built.as_ref() {
            return Rc::clone(built);
        }
        let built = Rc::new(Built::new(entries::entries(&self.search_live())));
        self.search.borrow_mut().built = Some(Rc::clone(&built));
        built
    }

    /// What the pages show while RustCut runs.
    fn search_live(&self) -> Live {
        let settings = self.writer.current();
        let hotkeys = super::hotkeys::rows(&self.keymap.borrow(), "")
            .into_iter()
            .map(|row| LiveKey {
                id: row.action.id().to_owned(),
                title: row.action.title().to_owned(),
                group: super::hotkeys::group(row.action).to_owned(),
                keys: row
                    .keys
                    .iter()
                    .map(|(_, label)| label.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            })
            .chain(super::plugin_keys::hotkey_rows("").into_iter().map(|row| {
                LiveKey {
                    id: row.id.to_string(),
                    title: row.title.to_string(),
                    group: row.group.to_string(),
                    keys: row
                        .keys
                        .iter()
                        .map(|chip| chip.label.to_string())
                        .collect::<Vec<_>>()
                        .join(", "),
                }
            }))
            .collect();
        let plugins = self.hooks.borrow().plugins.clone();
        let mut seen = std::collections::HashSet::new();
        let plugins = plugins
            .map(|p| p.list().as_ref().clone())
            .unwrap_or_default()
            .into_iter()
            .filter(|info| seen.insert(info.id.clone()))
            .map(|info| {
                let host = Self::host_card(&info, &settings.plugins.entry(&info.id));
                let host = LiveCard {
                    title: host.title.to_string(),
                    fields: host
                        .blocks
                        .iter()
                        .map(|block| LiveField {
                            key: block.row.key.to_string(),
                            label: block.row.label.to_string(),
                            help: block.row.description.to_string(),
                            choices: Vec::new(),
                        })
                        .collect(),
                };
                let manifest = info.manifest.as_deref();
                let cards = manifest
                    .map(|m| m.cards.as_slice())
                    .unwrap_or_default()
                    .iter()
                    .map(|card| LiveCard {
                        title: card.title.clone(),
                        fields: card
                            .fields
                            .iter()
                            .map(|field| LiveField {
                                key: super::plugins::PluginKey::text(&info.id, &field.key),
                                label: field.label.clone(),
                                help: field.help.clone(),
                                choices: plugin_choices(&field.kind),
                            })
                            .collect(),
                    });
                LivePlugin {
                    id: info.id.clone(),
                    name: info.name().to_owned(),
                    description: manifest.map(|m| m.description.clone()).unwrap_or_default(),
                    cards: std::iter::once(host).chain(cards).collect(),
                }
            })
            .collect();
        Live {
            plugins,
            profiles: self.profiles.borrow().named(),
            hotkeys,
        }
    }

    /// A text was typed into the field.
    fn search_edited(&self, text: &str) {
        let built = self.search_built();
        let was = self.searching();
        let taken = self.search.borrow_mut().state.edit(&built, text);
        if taken {
            tracing::debug!(chars = text.chars().count(), "[Settings] Search");
        }
        if was != self.searching() || taken {
            // The sidebar's counts follow; the page itself stays as it is below the results.
            if let Some(window) = self.window.borrow().as_ref() {
                let _ = self.publish_page_list(&window.global::<SettingsUi<'_>>());
            }
        }
        self.search_publish();
    }

    fn search_step(&self, by: i32) {
        self.search.borrow_mut().state.step(by);
        self.search_publish();
    }

    /// Shows the results, the count and the refusal in the window.
    pub(super) fn search_publish(&self) {
        let window = self.window.borrow();
        let Some(window) = window.as_ref() else { return };
        let ui = window.global::<SettingsUi<'_>>();
        let mut search = self.search.borrow_mut();
        let active = search.state.active();
        ui.set_searching(active);
        ui.set_search_error(search.state.error.as_str().into());
        ui.set_search_query(search.state.text.as_str().into());
        ui.set_search_badge(if active {
            search.state.found.order.len().to_string().into()
        } else {
            slint::SharedString::default()
        });
        let current = search.state.current;
        let groups = if active {
            search.state.found.groups.clone()
        } else {
            Vec::new()
        };
        while search.slots.len() < groups.len() {
            search.slots.push(Rc::new(VecModel::default()));
        }
        let mut at = 0;
        let mut views = Vec::with_capacity(groups.len());
        for (group, slot) in groups.iter().zip(&search.slots) {
            let hits = group
                .hits
                .iter()
                .map(|hit| {
                    let view = SearchHitView {
                        index: i32::try_from(at).unwrap_or(i32::MAX),
                        parts: ModelRc::new(VecModel::from(
                            hit.parts
                                .iter()
                                .map(|(text, hit)| SearchPart {
                                    text: text.as_str().into(),
                                    hit: *hit,
                                })
                                .collect::<Vec<_>>(),
                        )),
                        description: hit.description.as_str().into(),
                        current: current == Some(at),
                    };
                    at += 1;
                    view
                })
                .collect::<Vec<_>>();
            sync_hits(slot, hits);
            views.push(SearchGroupView {
                title: group.title.as_str().into(),
                hits: ModelRc::from(Rc::clone(slot)),
            });
        }
        sync(&search.groups, views);
    }

    /// Ends the search (the window closes, a page is picked).
    pub(super) fn search_end(&self) {
        let had = !self.search.borrow().state.text.is_empty() || !self.search.borrow().state.error.is_empty();
        self.search.borrow_mut().state.clear();
        if let Some(window) = self.window.borrow().as_ref() {
            window
                .global::<SettingsUi<'_>>()
                .set_search_text(slint::SharedString::default());
        }
        if had {
            self.search_publish();
        }
    }

    /// Puts the focus into the field with its text selected (the window opened).
    pub(super) fn search_focus(&self) {
        if let Some(window) = self.window.borrow().as_ref() {
            let ui = window.global::<SettingsUi<'_>>();
            ui.set_search_focus(ui.get_search_focus().wrapping_add(1));
        }
    }

    /// Opens the page of entry `index`, makes its row visible and lets it flash; the search ends.
    fn search_jump(&self, index: usize) {
        let Some(entry) = self.search_built().entries().get(index).cloned() else {
            return;
        };
        tracing::info!(page = %entry.page.id(), entry = %entry.id, "[Settings] Search result opened");
        self.search_end();
        let key = match &entry.jump {
            Jump::Page => None,
            Jump::Row(key) => {
                if entry.page == PageRef::Fixed(Page::Messages) {
                    // The Messages page's options are on its first tab.
                    self.state.borrow_mut().messages_tab = 0;
                }
                Some(format!("settings:{key}"))
            }
            Jump::Hotkey(id) => {
                self.hotkeys.borrow_mut().search.clear();
                if let Some(window) = self.window.borrow().as_ref() {
                    window
                        .global::<SettingsUi<'_>>()
                        .set_hotkey_search(slint::SharedString::default());
                }
                Some(format!("settings:hotkey.{id}"))
            }
            Jump::Message(id) => {
                let mut state = self.state.borrow_mut();
                state.messages_tab = 1;
                state.messages_search.clear();
                Some(format!("settings:message.{id}"))
            }
            Jump::Profile(_) => Some(super::PROFILE_JUMP_KEY.to_owned()),
        };
        self.show_page(entry.page.clone());
        if let Jump::Profile(id) = &entry.jump {
            let index = self.profiles.borrow().index_of(id);
            if let Some(index) = index {
                self.select_profile(index);
            }
        }
        if let (Some(key), Some(window)) = (key, self.window.borrow().as_ref()) {
            crate::ui::jump::flash(&window.global::<crate::Jump<'_>>(), &key);
        }
    }
}

/// The values a plugin's choice offers (their labels).
fn plugin_choices(kind: &rustcut_core::plugins::FieldKind) -> Vec<String> {
    match kind {
        rustcut_core::plugins::FieldKind::Choice { options, .. } => options.iter().map(|o| o.label.clone()).collect(),
        _ => Vec::new(),
    }
}

/// Like `sync`, but a row whose only change is whether it is picked keeps its pieces' model (the element stays, so its
/// `changed current` scrolls it into view).
fn sync_hits(model: &VecModel<SearchHitView>, rows: Vec<SearchHitView>) {
    let count = rows.len();
    for (index, mut row) in rows.into_iter().enumerate() {
        match model.row_data(index) {
            Some(shown) if same_hit(&shown, &row) => {
                if shown.current != row.current || shown.index != row.index {
                    row.parts = shown.parts;
                    model.set_row_data(index, row);
                }
            }
            Some(_) => model.set_row_data(index, row),
            None => model.push(row),
        }
    }
    while model.row_count() > count {
        model.remove(model.row_count() - 1);
    }
}

/// The same label pieces and description.
fn same_hit(a: &SearchHitView, b: &SearchHitView) -> bool {
    a.description == b.description && a.parts.iter().eq(b.parts.iter())
}
