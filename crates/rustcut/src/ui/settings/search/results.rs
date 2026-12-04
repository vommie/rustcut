//! The search's state (pure): the index of every entry, what the typed text found, grouped as the results show it, the
//! count per page and the result Up/Down picked.

use std::collections::HashMap;

use rustcut_core::search::{Doc, Field, Index, MAX_QUERY_CHARS, Query, Synonyms, segments};

use super::aliases::SYNONYMS;
use super::entries::Entry;
use crate::ui::settings::pages::PageRef;

/// The entries and their index.
#[derive(Debug, Clone, Default)]
pub struct Built {
    entries: Vec<Entry>,
    index: Index,
}

impl Built {
    pub fn new(entries: Vec<Entry>) -> Self {
        let docs = entries.iter().map(doc).collect();
        Self {
            index: Index::new(docs, Synonyms::new(SYNONYMS)),
            entries,
        }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// What `text` finds: the results by card, best card first; within a card the best result first.
    pub fn find(&self, text: &str) -> Found {
        let mut found = Found::default();
        let mut slots: HashMap<(PageRef, String), usize> = HashMap::new();
        for hit in self.index.search(&Query::new(text)) {
            let Some(entry) = self.entries.get(hit.doc) else {
                continue;
            };
            let key = (entry.page.clone(), entry.group.clone());
            let slot = *slots.entry(key).or_insert_with(|| {
                found.groups.push(FoundGroup {
                    title: group_title(entry),
                    hits: Vec::new(),
                });
                found.groups.len() - 1
            });
            if let Some(group) = found.groups.get_mut(slot) {
                group.hits.push(FoundHit {
                    entry: hit.doc,
                    parts: segments(&entry.label, &hit.marks),
                    description: first_line(&entry.help),
                });
            }
            *found.counts.entry(entry.page.clone()).or_default() += 1;
        }
        found.order = found
            .groups
            .iter()
            .flat_map(|g| g.hits.iter().map(|h| h.entry))
            .collect();
        found
    }
}

/// The texts of an entry as the index weighs them.
fn doc(entry: &Entry) -> Doc {
    Doc::new(&entry.label)
        .with_id(&entry.id)
        .with(Field::Keyword, &entry.keywords)
        .with(Field::Choice, &entry.choices.join(" "))
        .with(Field::Help, &entry.help)
        .with(Field::Group, &entry.group)
        .with(Field::Page, &entry.page_title)
}

/// "Page › Card", or the page alone for the page itself.
fn group_title(entry: &Entry) -> String {
    if entry.group.is_empty() {
        entry.page_title.clone()
    } else {
        format!("{} › {}", entry.page_title, entry.group)
    }
}

/// A description's first line (the results show one line each).
fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().trim().to_owned()
}

/// What a search found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    pub groups: Vec<FoundGroup>,
    /// The results' entries in the order they show (Up/Down walk it).
    pub order: Vec<usize>,
    /// Results per page.
    pub counts: HashMap<PageRef, usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoundGroup {
    pub title: String,
    pub hits: Vec<FoundHit>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoundHit {
    pub entry: usize,
    /// The label in pieces, the matched ones marked.
    pub parts: Vec<(String, bool)>,
    pub description: String,
}

/// Why `text` is refused ("" = taken): only its length is checked (a search, not a value).
pub fn refusal(text: &str) -> String {
    let count = text.chars().count();
    if count > MAX_QUERY_CHARS {
        format!("Too long: at most {MAX_QUERY_CHARS} characters, for example \"dark theme\" (now {count}).")
    } else {
        String::new()
    }
}

/// The search: the text it searched, what it found and the result Up/Down picked.
#[derive(Debug, Clone, Default)]
pub struct SearchState {
    /// The last text that was taken.
    pub text: String,
    /// Why the typed text is refused ("" = it was taken).
    pub error: String,
    pub found: Found,
    /// The picked result's place in `found.order`.
    pub current: Option<usize>,
}

impl SearchState {
    /// Results show instead of the page: the text has a word to search.
    pub fn active(&self) -> bool {
        !Query::new(&self.text).is_empty()
    }

    /// Takes `text` (when its length is fine) and searches it; the picked result is dropped. Returns whether it was
    /// taken.
    pub fn edit(&mut self, built: &Built, text: &str) -> bool {
        self.error = refusal(text);
        if !self.error.is_empty() {
            return false;
        }
        text.clone_into(&mut self.text);
        self.found = built.find(text);
        self.current = None;
        true
    }

    /// Searches the same text again (the pages changed); the picked result stays picked if it is still found.
    pub fn refresh(&mut self, before: &Built, built: &Built) {
        let picked = self
            .picked_entry()
            .and_then(|i| before.entries().get(i))
            .map(|e| e.id.clone());
        self.found = built.find(&self.text);
        self.current = picked.and_then(|id| {
            self.found
                .order
                .iter()
                .position(|i| built.entries().get(*i).is_some_and(|e| e.id == id))
        });
    }

    /// Up (-1) or Down (+1): the next result, around at the ends; nothing picked yet = the first (Down) or the last.
    pub fn step(&mut self, by: i32) {
        let count = self.found.order.len();
        if count == 0 {
            self.current = None;
            return;
        }
        let last = count - 1;
        self.current = Some(match (self.current, by >= 0) {
            (None, true) => 0,
            (None | Some(0), false) => last,
            (Some(at), true) if at >= last => 0,
            (Some(at), true) => at + 1,
            (Some(at), false) => at - 1,
        });
    }

    /// The entry of the picked result.
    pub fn picked_entry(&self) -> Option<usize> {
        self.current.and_then(|at| self.found.order.get(at)).copied()
    }

    /// What Enter opens: the picked result, else the first.
    pub fn target(&self) -> Option<usize> {
        self.picked_entry().or_else(|| self.found.order.first().copied())
    }

    /// The results of `page` (and of `children`, folded below it in the sidebar).
    pub fn count(&self, page: &PageRef, children: &[PageRef]) -> usize {
        std::iter::once(page)
            .chain(children)
            .map(|p| self.found.counts.get(p).copied().unwrap_or(0))
            .sum()
    }

    /// Forgets the search (a jump, the window closed).
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}
