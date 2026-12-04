use super::*;

fn index(docs: Vec<Doc>) -> Index {
    Index::new(
        docs,
        Synonyms::new(&[&["hotkey", "shortcut", "key"], &["folder", "directory"]]),
    )
}

fn labels(index: &Index, query: &str) -> Vec<String> {
    index
        .search(&Query::new(query))
        .iter()
        .filter_map(|h| index.docs().get(h.doc))
        .map(|d| d.label().to_owned())
        .collect()
}

fn marked(index: &Index, query: &str) -> Vec<String> {
    let hits = index.search(&Query::new(query));
    let Some(hit) = hits.first() else { return Vec::new() };
    let label = index.docs().get(hit.doc).map(Doc::label).unwrap_or_default();
    segments(label, &hit.marks)
        .into_iter()
        .filter(|(_, m)| *m)
        .map(|(t, _)| t)
        .collect()
}

#[test]
fn words_are_folded_and_keep_their_place() {
    let w = words("ﬁnal: Éclair_queue.workers");
    let folded: Vec<&str> = w.iter().map(|w| w.folded.as_str()).collect();
    assert_eq!(folded, ["final", "eclair", "queue", "workers"]);
    // "ﬁ" is one character of three bytes that folds to two letters.
    assert_eq!(w.first().map(|w| w.range.clone()), Some(0..6));
    // A part marks whole original characters: "f" is inside "ﬁ", "fin" ends after "n".
    assert_eq!(w.first().map(|w| w.part(0..1)), Some(0..3));
    assert_eq!(w.first().map(|w| w.part(0..3)), Some(0..4));
    // "É" is two bytes.
    assert_eq!(w.get(1).map(|w| w.part(0..2)), Some(8..11));
    assert_eq!(fold("ÀÉÎõü"), "aeiou");
}

#[test]
fn the_label_counts_before_keywords_before_help() {
    let index = index(vec![
        Doc::new("Workers").with(Field::Help, "How many tiles at once"),
        Doc::new("Speed").with(Field::Help, "Uses tiles to go faster"),
        Doc::new("Mosaic").with(Field::Keyword, "tiles"),
        Doc::new("Tiles"),
    ]);
    assert_eq!(labels(&index, "tiles"), ["Tiles", "Mosaic", "Workers", "Speed"]);
}

#[test]
fn whole_words_before_prefixes_before_typos_before_parts() {
    let index = index(vec![
        Doc::new("Recrop"),
        Doc::new("Crpo marks"),
        Doc::new("Cropping"),
        Doc::new("Crop"),
    ]);
    assert_eq!(labels(&index, "crop"), ["Crop", "Cropping", "Crpo marks", "Recrop"]);
}

#[test]
fn every_word_must_match_in_any_order() {
    let index = index(vec![
        Doc::new("Seek step").with(Field::Help, "How far the arrow keys jump"),
        Doc::new("Seek bar"),
        Doc::new("Step size"),
    ]);
    assert_eq!(labels(&index, "step seek"), ["Seek step"]);
    assert_eq!(labels(&index, "arrow seek"), ["Seek step"]);
    assert!(labels(&index, "seek zebra").is_empty());
    assert!(labels(&index, "").is_empty());
    assert!(labels(&index, "  ,. ").is_empty());
}

#[test]
fn small_typos_case_and_accents_are_forgiven() {
    let index = index(vec![
        Doc::new("Tooltips"),
        Doc::new("Thumbnails on the seek bar"),
        Doc::new("Café"),
        Doc::new("Mute"),
    ]);
    assert_eq!(labels(&index, "TOOLTPIS"), ["Tooltips"]);
    // Still typing, with a typo.
    assert_eq!(labels(&index, "tooltp"), ["Tooltips"]);
    assert_eq!(labels(&index, "thumbnials"), ["Thumbnails on the seek bar"]);
    assert_eq!(labels(&index, "cafe"), ["Café"]);
    // Three letters must be typed right.
    assert!(labels(&index, "mte").is_empty());
}

#[test]
fn synonyms_find_other_words_for_the_same_thing() {
    let index = index(vec![
        Doc::new("Hotkeys").with(Field::Keyword, "keyboard"),
        Doc::new("Keyframes"),
        Doc::new("Open the log directory"),
        Doc::new("Target folders"),
    ]);
    assert_eq!(labels(&index, "shortcut"), ["Hotkeys"]);
    // A started word counts as the synonym it begins.
    assert_eq!(labels(&index, "shortc"), ["Hotkeys"]);
    let folders = labels(&index, "folder");
    assert_eq!(folders, ["Target folders", "Open the log directory"]);
    // A synonym counts as a whole word only: "key" does not find "Keyframes" through "hotkey".
    assert_eq!(labels(&index, "hotkey"), ["Hotkeys"]);
}

#[test]
fn the_whole_label_and_its_start_come_first() {
    let index = index(vec![
        Doc::new("Show the queue when done"),
        Doc::new("Queue"),
        Doc::new("When the queue is done"),
    ]);
    assert_eq!(
        labels(&index, "queue"),
        ["Queue", "Show the queue when done", "When the queue is done"]
    );
    assert_eq!(
        labels(&index, "when done").first().map(String::as_str),
        Some("When the queue is done")
    );
}

#[test]
fn marks_point_at_the_matched_parts_of_the_label() {
    let index = index(vec![Doc::new("Seek step (long)")]);
    assert_eq!(marked(&index, "seek lo"), ["Seek", "lo"]);
    assert_eq!(marked(&index, "eek"), ["eek"]);
    assert_eq!(marked(&index, "sekk"), ["Seek"]);
    let accented = self::index(vec![Doc::new("Crème brûlée")]);
    assert_eq!(marked(&accented, "brul"), ["brûl"]);
}

#[test]
fn segments_cut_the_text_at_the_marks() {
    assert_eq!(
        segments("Seek step", std::slice::from_ref(&(0..4))),
        [("Seek".to_owned(), true), (" step".to_owned(), false)]
    );
    assert_eq!(segments("abc", &[]), [("abc".to_owned(), false)]);
    // A mark outside the text is left out.
    assert_eq!(
        segments("abc", std::slice::from_ref(&(5..9))),
        [("abc".to_owned(), false)]
    );
}

#[test]
fn a_long_query_is_cut() {
    let long = "a".repeat(MAX_QUERY_CHARS + 50);
    assert_eq!(Query::new(&long), Query::new(&"a".repeat(MAX_QUERY_CHARS)));
}

#[test]
fn a_whole_id_comes_first_and_plurals_find_synonyms() {
    let index = index(vec![
        Doc::new("Queue").with(Field::Keyword, "workers"),
        Doc::new("Jobs at the same time").with_id("queue.workers"),
        Doc::new("Hotkeys"),
    ]);
    assert_eq!(
        labels(&index, "queue.workers").first().map(String::as_str),
        Some("Jobs at the same time")
    );
    // A word of the id is a keyword.
    assert_eq!(labels(&index, "workers"), ["Queue", "Jobs at the same time"]);
    assert_eq!(labels(&index, "shortcuts"), ["Hotkeys"]);
}
