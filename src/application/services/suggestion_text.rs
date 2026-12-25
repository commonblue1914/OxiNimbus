//! Text helpers for suggested edits (M4): which files take suggestions,
//! line diffs for review, and the three-way merge that applies a
//! suggestion to a file that changed after it was written.
//!
//! Pure functions over strings, so every rule here is unit-tested without
//! a database. The merge is `diffy`'s diff3 (MIT OR Apache-2.0).
//! Design: `docs/architecture/comments-and-suggestions.md`.

use crate::application::dtos::comment_dto::{DiffHunkDto, DiffLineDto};

/// The largest text a suggestion may propose, and the largest file it may
/// be made on: the collab editor's own document limit.
pub const MAX_TEXT_BYTES: u64 = 1024 * 1024;

/// How many diff lines a review shows before it says "cut".
pub const MAX_DIFF_LINES: usize = 5000;

/// File name endings that are text, whatever MIME type the upload claimed.
/// The same families the web app opens in its text editor: prose, markup,
/// configuration and source code.
const TEXT_EXTENSIONS: &[&str] = &[
    "md", "markdown", "rst", "txt", "log", "csv", "tsv", "js", "jsx", "mjs", "cjs", "ts", "tsx",
    "py", "pyw", "rs", "go", "java", "kt", "kts", "scala", "c", "h", "cpp", "hpp", "cc", "cxx",
    "cs", "rb", "php", "swift", "r", "lua", "pl", "pm", "html", "htm", "css", "scss", "sass",
    "less", "json", "xml", "yaml", "yml", "toml", "ini", "cfg", "conf", "sql", "graphql", "proto",
    "vue", "svelte", "sh", "bash", "zsh", "fish", "ps1", "bat", "cmd", "tex", "adoc", "org",
];

/// MIME types outside `text/*` that are text all the same.
const TEXT_MIME_TYPES: &[&str] = &[
    "application/json",
    "application/xml",
    "application/x-yaml",
    "application/yaml",
    "application/toml",
    "application/javascript",
    "application/x-sh",
    "application/sql",
];

/// Whether a file of this name and MIME type can take suggestions (the
/// size and the content itself are checked separately).
pub fn is_text_file(name: &str, mime_type: &str) -> bool {
    let mime = mime_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if mime.starts_with("text/") || TEXT_MIME_TYPES.contains(&mime.as_str()) {
        return true;
    }
    name.rsplit_once('.')
        .map(|(stem, ext)| {
            !stem.is_empty() && TEXT_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
        })
        .unwrap_or(false)
}

/// Text a suggestion may hold: anything but a NUL (which marks binary
/// content and would not survive every editor).
pub fn is_acceptable_text(text: &str) -> bool {
    !text.contains('\0')
}

/// Content bytes as text, if they are UTF-8 without NUL.
pub fn bytes_to_text(bytes: Vec<u8>) -> Option<String> {
    String::from_utf8(bytes)
        .ok()
        .filter(|t| is_acceptable_text(t))
}

/// BLAKE3 of the text, hex: tells whether a file already holds exactly a
/// suggestion's text.
pub fn text_hash(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex().to_string()
}

/// A line diff from `old` to `new`, as unified-diff hunks with three lines
/// of context, cut after [`MAX_DIFF_LINES`] lines. Returns the hunks and
/// whether it was cut.
pub fn diff_hunks(old: &str, new: &str) -> (Vec<DiffHunkDto>, bool) {
    let patch = diffy::create_patch(old, new);
    let mut out = Vec::new();
    let mut total = 0usize;
    for hunk in patch.hunks() {
        let old_range = hunk.old_range();
        let new_range = hunk.new_range();
        let mut lines = Vec::with_capacity(hunk.lines().len());
        for line in hunk.lines() {
            if total >= MAX_DIFF_LINES {
                if !lines.is_empty() {
                    out.push(DiffHunkDto {
                        old_start: old_range.start() as u32,
                        old_lines: old_range.len() as u32,
                        new_start: new_range.start() as u32,
                        new_lines: new_range.len() as u32,
                        lines,
                    });
                }
                return (out, true);
            }
            let (kind, text) = match line {
                diffy::Line::Context(t) => ("context", *t),
                diffy::Line::Delete(t) => ("remove", *t),
                diffy::Line::Insert(t) => ("add", *t),
            };
            lines.push(DiffLineDto {
                kind: kind.to_string(),
                text: text.strip_suffix('\n').unwrap_or(text).to_string(),
            });
            total += 1;
        }
        out.push(DiffHunkDto {
            old_start: old_range.start() as u32,
            old_lines: old_range.len() as u32,
            new_start: new_range.start() as u32,
            new_lines: new_range.len() as u32,
            lines,
        });
    }
    (out, false)
}

/// The outcome of applying a suggestion to a file that changed since.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Merge {
    /// The two sets of changes touch different lines (or make the same
    /// change): this text has both.
    Clean(String),
    /// They touch the same lines differently: this text has both, with
    /// conflict markers around each collision, for a person to settle.
    /// Never written to a file by the server.
    Conflict(String),
}

/// Marker labels a person reads in an editor.
const MARK_CURRENT: &str = "<<<<<<< file now";
const MARK_SUGGESTION: &str = ">>>>>>> suggestion";

/// Three-way merge of the file as it is now (`current`) and a suggestion
/// (`proposed`), both descended from `base`.
///
/// Changes on neighbouring lines conflict, as in `git merge`: nothing
/// tells which of two adjacent edits was written knowing the other, and a
/// guess here would land in the file unseen.
///
/// The merge runs on texts that all end in a line break, and the result
/// gets the final line break the two sides settle on. Without that, a
/// file with no final newline came back with its conflict markers glued
/// to the last line (`b=======`, `B>>>>>>> theirs`), which no editor
/// shows as a conflict and the relabelling below could not find.
pub fn three_way(base: &str, current: &str, proposed: &str) -> Merge {
    let ends = |t: &str| t.is_empty() || t.ends_with('\n');
    let (base_nl, current_nl, proposed_nl) = (ends(base), ends(current), ends(proposed));
    // Who changed the final line break wins; if neither did, it stays.
    let final_nl = if current_nl != base_nl {
        current_nl
    } else {
        proposed_nl
    };
    let terminated = |t: &str| {
        if ends(t) {
            t.to_string()
        } else {
            format!("{t}\n")
        }
    };
    let mut options = diffy::MergeOptions::new();
    options.set_conflict_style(diffy::ConflictStyle::Merge);
    match options.merge(
        &terminated(base),
        &terminated(current),
        &terminated(proposed),
    ) {
        Ok(text) => Merge::Clean(with_final_newline(text, final_nl)),
        Err(text) => {
            let text = relabel_markers(&text);
            // A marker line keeps its line break: it is for a person to
            // remove, and must stay on a line of its own until they do.
            if text.ends_with(&format!("{MARK_SUGGESTION}\n")) {
                Merge::Conflict(text)
            } else {
                Merge::Conflict(with_final_newline(text, final_nl))
            }
        }
    }
}

fn with_final_newline(mut text: String, keep: bool) -> String {
    if !keep && text.ends_with('\n') {
        text.pop();
    }
    text
}

/// `diffy` labels the sides "ours" and "theirs"; say which is which.
fn relabel_markers(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 64);
    for line in text.split_inclusive('\n') {
        let (body, end) = match line.strip_suffix('\n') {
            Some(b) => (b, "\n"),
            None => (line, ""),
        };
        match body {
            "<<<<<<< ours" => out.push_str(MARK_CURRENT),
            ">>>>>>> theirs" => out.push_str(MARK_SUGGESTION),
            _ => out.push_str(body),
        }
        out.push_str(end);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_files_by_mime_or_name() {
        assert!(is_text_file("notes.bin", "text/plain"));
        assert!(is_text_file("notes", "text/markdown; charset=utf-8"));
        assert!(is_text_file("data.json", "application/octet-stream"));
        assert!(is_text_file("README.MD", "application/octet-stream"));
        assert!(is_text_file("x", "application/json"));
        assert!(!is_text_file("photo.jpg", "image/jpeg"));
        assert!(!is_text_file(
            "report.docx",
            "application/vnd.openxmlformats"
        ));
        // A dot-file is a name, not an extension.
        assert!(!is_text_file(".md", "application/octet-stream"));
        assert!(!is_text_file("Makefile", "application/octet-stream"));
    }

    #[test]
    fn binary_looking_text_is_refused() {
        assert!(bytes_to_text(b"plain\n".to_vec()).is_some());
        assert!(bytes_to_text(vec![0xff, 0xfe, 0x00]).is_none());
        assert!(bytes_to_text(b"nul\0inside".to_vec()).is_none());
        assert!(!is_acceptable_text("a\0b"));
    }

    #[test]
    fn diff_lists_changed_lines_with_context() {
        let (hunks, cut) = diff_hunks("a\nb\nc\n", "a\nB\nc\nd\n");
        assert!(!cut);
        assert_eq!(hunks.len(), 1);
        let kinds: Vec<(&str, &str)> = hunks[0]
            .lines
            .iter()
            .map(|l| (l.kind.as_str(), l.text.as_str()))
            .collect();
        assert_eq!(
            kinds,
            vec![
                ("context", "a"),
                ("remove", "b"),
                ("add", "B"),
                ("context", "c"),
                ("add", "d"),
            ]
        );
        // Unified-diff numbering: lines from 1.
        assert_eq!(hunks[0].old_start, 1);
        assert_eq!(hunks[0].new_start, 1);
    }

    #[test]
    fn identical_texts_have_no_diff() {
        let (hunks, cut) = diff_hunks("same\n", "same\n");
        assert!(hunks.is_empty() && !cut);
    }

    #[test]
    fn a_huge_diff_is_cut() {
        let old: String = (0..6000).map(|i| format!("old {i}\n")).collect();
        let new: String = (0..6000).map(|i| format!("new {i}\n")).collect();
        let (hunks, cut) = diff_hunks(&old, &new);
        assert!(cut);
        let lines: usize = hunks.iter().map(|h| h.lines.len()).sum();
        assert_eq!(lines, MAX_DIFF_LINES);
    }

    // The case accepting depends on: someone edited the top of the file
    // after the suggestion was written against the bottom. Both changes
    // must survive; neither may be lost.
    #[test]
    fn changes_to_different_lines_merge() {
        let base = "one\ntwo\nthree\nfour\nfive\n";
        let current = "ONE\ntwo\nthree\nfour\nfive\n";
        let proposed = "one\ntwo\nthree\nfour\nFIVE\n";
        assert_eq!(
            three_way(base, current, proposed),
            Merge::Clean("ONE\ntwo\nthree\nfour\nFIVE\n".to_string())
        );
    }

    // The same edit made on both sides is not a conflict: a suggestion an
    // editor already typed in by hand applies as a no-op.
    #[test]
    fn the_same_change_on_both_sides_merges() {
        let base = "a\nb\n";
        let both = "a\nB\n";
        assert_eq!(three_way(base, both, both), Merge::Clean(both.to_string()));
    }

    // Colliding edits must never be resolved silently in either side's
    // favour: the result is a conflict, with both versions in the text and
    // markers saying which is which.
    #[test]
    fn colliding_changes_conflict_with_readable_markers() {
        let base = "title\nbody\n";
        let current = "title\nbody by editor\n";
        let proposed = "title\nbody by suggester\n";
        match three_way(base, current, proposed) {
            Merge::Conflict(text) => {
                assert!(text.contains("<<<<<<< file now\n"), "{text}");
                assert!(text.contains("body by editor\n"));
                assert!(text.contains("=======\n"));
                assert!(text.contains("body by suggester\n"));
                assert!(text.contains(">>>>>>> suggestion\n"));
                assert!(!text.contains("ours") && !text.contains("theirs"));
            }
            other => panic!("expected a conflict, got {other:?}"),
        }
    }

    #[test]
    fn a_file_without_a_final_newline_merges() {
        let base = "a\nx\nb";
        let current = "A\nx\nb";
        let proposed = "a\nx\nB";
        assert_eq!(
            three_way(base, current, proposed),
            Merge::Clean("A\nx\nB".to_string())
        );
        // Either side may add or drop the final line break.
        assert_eq!(
            three_way("a\nx\nb", "A\nx\nb", "a\nx\nb\n"),
            Merge::Clean("A\nx\nb\n".to_string())
        );
    }

    // Pin: on a file with no final newline, diffy glued the conflict
    // markers to the last line ("b=======", "B>>>>>>> theirs"), so the
    // text handed to the author to settle showed no conflict at all and
    // kept diffy's own labels. Found by this module's first test run.
    #[test]
    fn conflict_markers_sit_on_their_own_lines_without_a_final_newline() {
        let Merge::Conflict(text) = three_way("a\nb", "A\nb", "a\nB") else {
            panic!("neighbouring changes must conflict");
        };
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines.contains(&MARK_CURRENT), "{text:?}");
        assert!(lines.contains(&"======="), "{text:?}");
        assert!(lines.contains(&MARK_SUGGESTION), "{text:?}");
        assert!(
            !text.contains("ours") && !text.contains("theirs"),
            "{text:?}"
        );
    }

    #[test]
    fn text_hash_is_blake3_hex() {
        assert_eq!(text_hash("").len(), 64);
        assert_eq!(text_hash("x"), text_hash("x"));
        assert_ne!(text_hash("x"), text_hash("y"));
    }
}
