//! The ranking: where and how each typed word was found.

use std::ops::Range;

use super::fold::{Word, words};

/// The longest query that is searched; the field refuses a longer one (a search, not a text to keep).
pub const MAX_QUERY_CHARS: usize = 200;

/// Where a word was found. The label counts most; typos and parts inside words count only in the short texts that
/// name the thing (label, keywords, choices), never in the longer help texts, where they would find almost anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Field {
    /// What the thing is called (marked in the results).
    Label,
    /// Other words for it ("dark" for the theme), and its config key.
    Keyword,
    /// The values a choice offers ("Dark", "Light").
    Choice,
    /// The description under the label.
    Help,
    /// The card or list it stands in.
    Group,
    /// The page it is on.
    Page,
}

impl Field {
    const fn weight(self) -> u32 {
        match self {
            Self::Label => 10,
            Self::Keyword => 7,
            Self::Choice => 5,
            Self::Help => 4,
            Self::Group => 3,
            Self::Page => 2,
        }
    }

    /// Typos and parts inside words count here.
    const fn loose(self) -> bool {
        matches!(self, Self::Label | Self::Keyword | Self::Choice)
    }
}

/// How a word was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    Word,
    Prefix,
    /// A synonym of the typed word, as a whole word.
    Synonym,
    Typo,
    Infix,
}

impl How {
    const fn weight(self) -> u32 {
        match self {
            Self::Word => 100,
            Self::Synonym => 80,
            Self::Prefix => 70,
            Self::Typo => 40,
            Self::Infix => 25,
        }
    }
}

/// The whole label typed (in any case): it comes first.
const WHOLE_LABEL: u32 = 150;
/// The label starts with the first typed word.
const LABEL_START: u32 = 50;
/// The whole id typed ("queue.workers"): it comes first, before everything a word of it finds.
const WHOLE_ID: u32 = 1000;
/// The typed words stand in the label or the keywords in the same order, one after the other.
const PHRASE: u32 = 30;

/// One thing that can be found: its label and the other texts that find it.
#[derive(Debug, Clone, Default)]
pub struct Doc {
    label: String,
    words: Vec<(Field, Word)>,
    /// The words of its id (a config key), when it has one.
    id: Vec<String>,
}

impl Doc {
    pub fn new(label: &str) -> Self {
        Self::default().with(Field::Label, label).labeled(label)
    }

    fn labeled(mut self, label: &str) -> Self {
        label.clone_into(&mut self.label);
        self
    }

    /// Adds `text` as `field` (empty texts add nothing).
    #[must_use]
    pub fn with(mut self, field: Field, text: &str) -> Self {
        self.words.extend(words(text).into_iter().map(|w| (field, w)));
        self
    }

    /// Its id (a config key such as `queue.workers`): typed whole, it finds this document first. Its words are keywords.
    #[must_use]
    pub fn with_id(mut self, id: &str) -> Self {
        self.id = words(id).into_iter().map(|w| w.folded).collect();
        self.with(Field::Keyword, id)
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    fn label_words(&self) -> impl Iterator<Item = &Word> {
        self.words.iter().filter(|(f, _)| *f == Field::Label).map(|(_, w)| w)
    }
}

/// Groups of words that mean the same for the search: typing one also finds the others (as whole words, a plural
/// "s" allowed). A typed prefix of a member ("shortc") counts as that member.
#[derive(Debug, Clone, Default)]
pub struct Synonyms {
    groups: Vec<Vec<String>>,
}

impl Synonyms {
    pub fn new(groups: &[&[&str]]) -> Self {
        Self {
            groups: groups
                .iter()
                .map(|g| g.iter().flat_map(|w| words(w)).map(|w| w.folded).collect())
                .collect(),
        }
    }

    /// The other words of every group `word` belongs to (or, from three letters on, begins a member of).
    fn of(&self, word: &str) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for group in &self.groups {
            let member = group
                .iter()
                .any(|m| m == word || same_word(m, word) || (word.len() >= 3 && m.starts_with(word)));
            if !member {
                continue;
            }
            for m in group {
                if !m.starts_with(word) && !out.contains(&m.as_str()) {
                    out.push(m);
                }
            }
        }
        out
    }

    /// Every word of every group (the tests check that the texts use them).
    pub fn all(&self) -> impl Iterator<Item = &str> {
        self.groups.iter().flatten().map(String::as_str)
    }
}

/// What the user typed, as words.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    words: Vec<String>,
}

impl Query {
    /// The words of `text` (at most [`MAX_QUERY_CHARS`] characters are read), each once.
    pub fn new(text: &str) -> Self {
        let cut: String = text.chars().take(MAX_QUERY_CHARS).collect();
        let mut out: Vec<String> = Vec::new();
        for w in words(&cut) {
            if !out.contains(&w.folded) {
                out.push(w.folded);
            }
        }
        Self { words: out }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }
}

/// A found document: its place in the index, its score and the label's matched bytes (sorted, never overlapping).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub doc: usize,
    pub score: u32,
    pub marks: Vec<Range<usize>>,
}

/// The documents and the synonyms they are searched with.
#[derive(Debug, Clone, Default)]
pub struct Index {
    docs: Vec<Doc>,
    synonyms: Synonyms,
}

impl Index {
    pub fn new(docs: Vec<Doc>, synonyms: Synonyms) -> Self {
        Self { docs, synonyms }
    }

    pub fn docs(&self) -> &[Doc] {
        &self.docs
    }

    /// Every document that has every word of `query`, best first (equal scores keep the documents' order). An empty
    /// query finds nothing.
    pub fn search(&self, query: &Query) -> Vec<Hit> {
        if query.is_empty() {
            return Vec::new();
        }
        let alternatives: Vec<Vec<&str>> = query.words.iter().map(|w| self.synonyms.of(w)).collect();
        let mut hits: Vec<Hit> = self
            .docs
            .iter()
            .enumerate()
            .filter_map(|(i, doc)| rank(doc, query, &alternatives).map(|(score, marks)| Hit { doc: i, score, marks }))
            .collect();
        hits.sort_by(|a, b| b.score.cmp(&a.score).then(a.doc.cmp(&b.doc)));
        hits
    }
}

/// The score of `doc` and the label's marks; `None` when a word is found nowhere.
fn rank(doc: &Doc, query: &Query, alternatives: &[Vec<&str>]) -> Option<(u32, Vec<Range<usize>>)> {
    let mut score = 0;
    let mut marks = Vec::new();
    for (typed, alts) in query.words.iter().zip(alternatives) {
        let mut best = 0;
        for (field, word) in &doc.words {
            let found = meet(typed, word, field.loose()).or_else(|| {
                alts.iter()
                    .any(|a| same_word(a, &word.folded))
                    .then(|| (How::Synonym, word.range.clone()))
            });
            if let Some((how, part)) = found {
                best = best.max(field.weight() * how.weight());
                if *field == Field::Label {
                    marks.push(part);
                }
            }
        }
        if best == 0 {
            return None;
        }
        score += best;
    }
    Some((score + bonus(doc, query), merge(marks)))
}

/// `word` is `synonym` or its plural.
fn same_word(synonym: &str, word: &str) -> bool {
    word == synonym || word.strip_suffix('s') == Some(synonym)
}

/// How `typed` is found in `word`, and the original's bytes that matched.
fn meet(typed: &str, word: &Word, loose: bool) -> Option<(How, Range<usize>)> {
    let folded = word.folded.as_str();
    // A plural counts as the word ("folder" = "folders").
    if folded == typed || (typed.len() >= 3 && (same_word(typed, folded) || same_word(folded, typed))) {
        return Some((How::Word, word.range.clone()));
    }
    if folded.starts_with(typed) {
        return Some((How::Prefix, word.part(0..typed.len())));
    }
    if !loose {
        return None;
    }
    if typo(typed, folded) {
        return Some((How::Typo, word.range.clone()));
    }
    if typed.len() >= 3
        && let Some(at) = folded.find(typed)
    {
        return Some((How::Infix, word.part(at..at + typed.len())));
    }
    None
}

/// `typed` is `word`, or the beginning of it, with a small typo: one edit from four letters on, two from eight (a
/// swap of two neighbors is one edit). Shorter words must be typed right.
fn typo(typed: &str, word: &str) -> bool {
    let allowed = match typed.len() {
        0..=3 => return false,
        4..=7 => 1,
        _ => 2,
    };
    if word.len() < 4 {
        return false;
    }
    if word.len().abs_diff(typed.len()) <= allowed && strsim::osa_distance(typed, word) <= allowed {
        return true;
    }
    // Still typing: the typed word against the word's beginnings of about its length.
    (typed.len().saturating_sub(1)..=typed.len() + 1)
        .filter(|n| *n >= 4 && *n < word.len())
        .filter_map(|n| word.get(..n))
        .any(|head| strsim::osa_distance(typed, head) <= allowed)
}

/// The label's bonuses: the whole label typed, its start typed, the typed words in its order.
fn bonus(doc: &Doc, query: &Query) -> u32 {
    let label: Vec<&str> = doc.label_words().map(|w| w.folded.as_str()).collect();
    let mut bonus = 0;
    if !doc.id.is_empty() && doc.id == query.words {
        bonus += WHOLE_ID;
    }
    if label.len() == query.words.len() && label.iter().zip(&query.words).all(|(l, q)| l == q) {
        bonus += WHOLE_LABEL;
    }
    if let (Some(first), Some(typed)) = (label.first(), query.words.first())
        && first.starts_with(typed.as_str())
    {
        bonus += LABEL_START;
    }
    // The typed words one after the other, in the label or in the keywords ("dark mode").
    let keywords: Vec<&str> = doc
        .words
        .iter()
        .filter(|(f, _)| *f == Field::Keyword)
        .map(|(_, w)| w.folded.as_str())
        .collect();
    if query.words.len() >= 2 && (phrase(&label, &query.words) || phrase(&keywords, &query.words)) {
        bonus += PHRASE;
    }
    bonus
}

/// `typed` stands in `words` one after the other (each typed word may be a word's beginning).
fn phrase(words: &[&str], typed: &[String]) -> bool {
    words
        .windows(typed.len())
        .any(|run| run.iter().zip(typed).all(|(w, t)| w.starts_with(t.as_str())))
}

/// Sorted ranges, overlapping or touching ones joined.
fn merge(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut out: Vec<Range<usize>> = Vec::new();
    for r in ranges {
        match out.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

/// `text` cut into pieces at `marks`: (piece, marked), in order, without empty pieces.
pub fn segments(text: &str, marks: &[Range<usize>]) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut at = 0;
    for mark in marks {
        if let (Some(before), Some(hit)) = (text.get(at..mark.start), text.get(mark.clone())) {
            if !before.is_empty() {
                out.push((before.to_owned(), false));
            }
            if !hit.is_empty() {
                out.push((hit.to_owned(), true));
            }
            at = mark.end;
        }
    }
    if let Some(rest) = text.get(at..).filter(|r| !r.is_empty()) {
        out.push((rest.to_owned(), false));
    }
    out
}
