//! `text/uri-list` (RFC 2483) to local paths: what a file manager hands over in a drag. One URI per line, lines that
//! start with `#` are comments, lines end with CRLF (some sources send LF only). Only `file:` URIs of this machine
//! (`file:///…`, `file://localhost/…`) become paths; other schemes and hosts are skipped. Percent-encoded bytes are
//! decoded by the `url` crate, so spaces, Unicode and bytes that are not UTF-8 survive.

use std::path::PathBuf;

/// The MIME type a drop must offer to be read.
pub const URI_LIST: &str = "text/uri-list";

/// The local files of a `text/uri-list`, in the order given, without duplicates.
pub fn parse(text: &str) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Ok(uri) = url::Url::parse(line) else {
            tracing::debug!(entry = line, "[Wayland] A dropped entry is no URI");
            continue;
        };
        if uri.scheme() != "file" {
            tracing::debug!(entry = line, "[Wayland] A dropped entry is no local file");
            continue;
        }
        match uri.to_file_path() {
            Ok(path) if !paths.contains(&path) => paths.push(path),
            Ok(_) => {}
            Err(()) => tracing::debug!(entry = line, "[Wayland] A dropped file is on another host"),
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    #[test]
    fn one_file() {
        assert_eq!(
            parse("file:///home/u/clip.mp4\r\n"),
            vec![PathBuf::from("/home/u/clip.mp4")]
        );
    }

    #[test]
    fn several_files_and_folders_keep_their_order() {
        let text = "file:///v/b.mkv\r\nfile:///v/a.mkv\r\nfile:///v/folder\r\n";
        assert_eq!(
            parse(text),
            vec![
                PathBuf::from("/v/b.mkv"),
                PathBuf::from("/v/a.mkv"),
                PathBuf::from("/v/folder")
            ]
        );
    }

    #[test]
    fn spaces_and_unicode_are_decoded() {
        let text = "file:///home/u/My%20Videos/K%C3%A4se%20%26%20Br%C3%B6tchen%20%E2%9C%93.mp4\r\n";
        assert_eq!(
            parse(text),
            vec![PathBuf::from("/home/u/My Videos/Käse & Brötchen ✓.mp4")]
        );
    }

    #[test]
    fn bytes_that_are_not_utf8_survive() {
        let paths = parse("file:///v/%FFname.mp4\n");
        let expected = PathBuf::from(OsStr::from_bytes(b"/v/\xffname.mp4"));
        assert_eq!(paths, vec![expected]);
    }

    #[test]
    fn localhost_lf_comments_and_blank_lines() {
        let text = "# from Dolphin\nfile://localhost/v/a.mp4\n\n  \nfile:///v/b.mp4";
        assert_eq!(parse(text), vec![PathBuf::from("/v/a.mp4"), PathBuf::from("/v/b.mp4")]);
    }

    #[test]
    fn other_schemes_hosts_and_garbage_are_skipped() {
        let text =
            "https://example.org/a.mp4\r\nfile://otherhost/v/a.mp4\r\nsmb://nas/v.mp4\r\nnot a uri\r\nfile:///v/ok.mp4";
        assert_eq!(parse(text), vec![PathBuf::from("/v/ok.mp4")]);
    }

    #[test]
    fn duplicates_are_dropped() {
        assert_eq!(
            parse("file:///v/a.mp4\r\nfile:///v/a.mp4\r\n"),
            vec![PathBuf::from("/v/a.mp4")]
        );
    }

    #[test]
    fn empty_input() {
        assert!(parse("").is_empty());
        assert!(parse("\r\n# nothing\r\n").is_empty());
    }
}
