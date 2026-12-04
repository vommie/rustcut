//! Words and folding: what the search compares.

use std::ops::Range;

/// One word of a text: folded, and where it stands in the original.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    /// Lower case ASCII letters and digits ("Crème" = "creme", "ﬁ" = "fi").
    pub folded: String,
    /// The word's bytes in the original text.
    pub range: Range<usize>,
    /// For each folded character, the bytes of the original character it comes from ("ﬁ" gives two).
    sources: Vec<Range<usize>>,
}

impl Word {
    /// The original's bytes of the folded characters `chars` (whole original characters).
    pub fn part(&self, chars: Range<usize>) -> Range<usize> {
        match (
            self.sources.get(chars.start),
            chars.end.checked_sub(1).and_then(|i| self.sources.get(i)),
        ) {
            (Some(first), Some(last)) if first.start < last.end => first.start..last.end,
            _ => self.range.clone(),
        }
    }
}

/// `text` in lower case ASCII: accents and special letters become their plain letters ("Éclair" = "eclair").
pub fn fold(text: &str) -> String {
    deunicode::deunicode(text).to_lowercase()
}

/// The words of `text`: runs of letters and digits, split at everything else (spaces, dots, dashes, underscores).
pub fn words(text: &str) -> Vec<Word> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices() {
        if c.is_alphanumeric() {
            start.get_or_insert(i);
        } else if let Some(s) = start.take() {
            push(&mut out, text, s..i);
        }
    }
    if let Some(s) = start {
        push(&mut out, text, s..text.len());
    }
    out
}

fn push(out: &mut Vec<Word>, text: &str, range: Range<usize>) {
    let Some(original) = text.get(range.clone()) else {
        return;
    };
    let mut folded = String::new();
    let mut sources = Vec::new();
    for (i, c) in original.char_indices() {
        let source = range.start + i..range.start + i + c.len_utf8();
        let mut buf = [0; 4];
        for f in fold(c.encode_utf8(&mut buf))
            .chars()
            .filter(char::is_ascii_alphanumeric)
        {
            folded.push(f);
            sources.push(source.clone());
        }
    }
    if folded.is_empty() {
        return;
    }
    out.push(Word { folded, range, sources });
}
