//! Finding things by what the user types (the Settings window's search, 2026-12-04): texts are split into words and
//! folded (case, accents and special letters do not matter), every typed word must be found somewhere, in any order,
//! and each is scored by where it was found (the label counts most) and how (a whole word before a prefix before a
//! small typo before a part inside a word). Synonyms find what the texts call by another name ("shortcut" finds
//! "hotkey"). The marks say which parts of the label matched, for the highlight.
//!
//! Pure and quick: the documents are built by the caller (`Doc`), searching them is a loop over their words.

mod find;
mod fold;

pub use find::{Doc, Field, Hit, Index, MAX_QUERY_CHARS, Query, Synonyms, segments};
pub use fold::{Word, fold, words};

#[cfg(test)]
mod tests;
