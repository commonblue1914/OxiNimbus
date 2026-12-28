//! Plain text files, whatever encoding they are in.
//!
//! In this order: the mark at the start (UTF-8, UTF-16), UTF-8, and
//! Windows-1252, which is what Excel and older Windows programs write. A
//! UTF-8 file with a few bad bytes in it stays UTF-8: as Windows-1252 every
//! umlaut would come out as two letters, and one stray byte would hide all
//! words that have one from search and data protection.
//! Windows-1252 gives a character for every byte, so before it a file with a
//! NUL byte is taken for what it is, a program or a picture.

use encoding_rs::{Encoding, UTF_8, WINDOWS_1252};

use super::kept_text::TextKeeper;

/// Bytes looked at for a NUL before anything is read as text.
const BINARY_CHECK_BYTES: usize = 8192;

/// Bytes decoded at a time.
const CHUNK_BYTES: usize = 64 * 1024;

enum PlainText<'a> {
    Utf8(&'a str),
    Encoded(&'static Encoding, &'a [u8]),
}

/// `None`: not text.
fn recognise(bytes: &[u8]) -> Option<PlainText<'_>> {
    // The UTF-32 mark starts like the UTF-16 one. Nothing here reads it.
    if bytes.starts_with(&[0xFF, 0xFE, 0, 0]) {
        return None;
    }
    if let Some((encoding, mark)) = Encoding::for_bom(bytes) {
        let body = &bytes[mark..];
        return Some(match std::str::from_utf8(body) {
            Ok(text) if encoding == UTF_8 => PlainText::Utf8(text),
            _ => PlainText::Encoded(encoding, body),
        });
    }
    if bytes[..bytes.len().min(BINARY_CHECK_BYTES)].contains(&0) {
        return None;
    }
    let invalid = match std::str::from_utf8(bytes) {
        Ok(text) => return Some(PlainText::Utf8(text)),
        Err(e) => e,
    };
    // UTF-8 that ends inside a character was cut there. Only when there are
    // other such characters before: a Windows-1252 file can end in one byte
    // that looks like the start of one.
    if invalid.error_len().is_none() {
        let valid = &bytes[..invalid.valid_up_to()];
        if !valid.is_ascii() {
            return std::str::from_utf8(valid).ok().map(PlainText::Utf8);
        }
    }
    if bytes.contains(&0) {
        return None;
    }
    Some(PlainText::Encoded(
        if is_damaged_utf_8(bytes) {
            UTF_8
        } else {
            WINDOWS_1252
        },
        bytes,
    ))
}

/// Whether bytes that are not valid UTF-8 were meant to be. Letters outside
/// ASCII take several bytes there, in a pattern that Windows-1252 text has
/// only by accident, so the file is what most of them say.
fn is_damaged_utf_8(bytes: &[u8]) -> bool {
    let (mut letters, mut bad) = (0usize, 0usize);
    for chunk in bytes.utf8_chunks() {
        letters += chunk.valid().chars().filter(|c| !c.is_ascii()).count();
        bad += usize::from(!chunk.invalid().is_empty());
    }
    letters > bad
}

/// The whole text as it is in the file. `None`: not text.
pub(crate) fn decode(bytes: &[u8]) -> Option<String> {
    let text = match recognise(bytes)? {
        PlainText::Utf8(text) => text.to_owned(),
        PlainText::Encoded(encoding, body) => {
            encoding.decode_without_bom_handling(body).0.into_owned()
        }
    };
    // Not every reader of the text can take a NUL.
    Some(if text.contains('\0') {
        text.replace('\0', " ")
    } else {
        text
    })
}

/// Add the text to `keeper`, reading no further than it takes. Nothing for
/// a file that is not text.
pub(super) fn keep_plain(bytes: &[u8], keeper: &mut TextKeeper) {
    match recognise(bytes) {
        None => {}
        Some(PlainText::Utf8(text)) => keeper.push_text(text),
        Some(PlainText::Encoded(encoding, body)) => {
            // The decoder carries a character split between two chunks over.
            let mut decoder = encoding.new_decoder_without_bom_handling();
            let mut text = String::new();
            let mut chunks = body.chunks(CHUNK_BYTES).peekable();
            while let Some(chunk) = chunks.next() {
                text.clear();
                text.reserve(
                    decoder
                        .max_utf8_buffer_length(chunk.len())
                        .unwrap_or(CHUNK_BYTES * 4),
                );
                let _ = decoder.decode_to_string(chunk, &mut text, chunks.peek().is_none());
                keeper.push_text(&text);
                if keeper.is_full() {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infrastructure::services::search_index::kept_text::KeptText;

    fn utf16_file(text: &str, little_endian: bool) -> Vec<u8> {
        std::iter::once(0xFEFF)
            .chain(text.encode_utf16())
            .flat_map(|unit: u16| {
                if little_endian {
                    unit.to_le_bytes()
                } else {
                    unit.to_be_bytes()
                }
            })
            .collect()
    }

    fn kept(bytes: &[u8], max: usize) -> KeptText {
        let mut keeper = TextKeeper::new(max);
        keep_plain(bytes, &mut keeper);
        keeper.finish()
    }

    // Guards umlauts in a CSV saved by Excel, which is Windows-1252.
    #[test]
    fn windows_1252_keeps_its_letters() {
        let csv = b"Name;Betrag\r\nM\xFCller;12,50 \x80\r\n";
        assert_eq!(
            decode(csv).as_deref(),
            Some("Name;Betrag\r\nMüller;12,50 €\r\n")
        );
        assert_eq!(kept(csv, 100).text, "Name;Betrag\nMüller;12,50 €");
        // The last byte alone would look like UTF-8 cut short.
        assert_eq!(decode(b"caf\xE9").as_deref(), Some("café"));
    }

    // Guards text saved as "Unicode" by Windows programs: half its bytes are
    // NUL, and it is still text because of the mark.
    #[test]
    fn utf_16_with_a_mark_is_text() {
        let text = "Straße 日本 😀\nzwei";
        for little_endian in [true, false] {
            let file = utf16_file(text, little_endian);
            assert_eq!(decode(&file).as_deref(), Some(text));
            assert_eq!(kept(&file, 100).text, text);
        }
        // A character over the edge of a chunk (the mark is not in it).
        let long = format!("{}😀 end", "a".repeat(CHUNK_BYTES / 2 - 1));
        assert!(
            kept(&utf16_file(&long, true), usize::MAX)
                .text
                .ends_with("a😀 end")
        );
    }

    #[test]
    fn the_utf_8_mark_is_not_part_of_the_text() {
        assert_eq!(decode(b"\xEF\xBB\xBFa\n").as_deref(), Some("a\n"));
        assert_eq!(kept(b"\xEF\xBB\xBFa\n", 100).text, "a");
    }

    #[test]
    fn a_binary_file_has_no_text() {
        assert_eq!(decode(b"PK\x03\x04\0\0\0rest"), None);
        // UTF-32, and NULs further in than the first look.
        assert_eq!(decode(b"\xFF\xFE\0\0a\0\0\0"), None);
        let mut late = vec![b'a'; BINARY_CHECK_BYTES];
        late.extend_from_slice(b"\xFF\0\xFF");
        assert_eq!(decode(&late), None);
        assert_eq!(kept(&late, 100_000).text, "");
    }

    // Guards a stray NUL in a long log: it is still a log, and the database
    // takes no NUL.
    #[test]
    fn a_nul_far_into_utf_8_text_becomes_a_space() {
        let mut log = "é ".repeat(BINARY_CHECK_BYTES).into_bytes();
        log.extend_from_slice(b"end\0of\0log");
        assert!(decode(&log).unwrap().ends_with("end of log"));
        assert!(kept(&log, usize::MAX).text.ends_with("end of log"));
    }

    // Guards words with umlauts against one stray byte somewhere else in the
    // file, which must not turn all of them into something else.
    #[test]
    fn utf_8_with_a_bad_byte_stays_utf_8() {
        let file = b"M\xC3\xBCller und S\xC3\xB6hne \xFF Ende";
        assert_eq!(
            decode(file).as_deref(),
            Some("Müller und Söhne \u{FFFD} Ende")
        );
        assert_eq!(kept(file, 100).text, "Müller und Söhne \u{FFFD} Ende");
        // Mostly Windows-1252, with one pair that would be a letter in UTF-8.
        assert_eq!(
            decode(b"\xC3\xBC M\xFCller S\xF6hne").as_deref(),
            Some("Ã¼ Müller Söhne")
        );
    }

    // Guards UTF-8 cut inside a character (an upload that broke off): read
    // as Windows-1252 every umlaut in it would come out as two letters.
    #[test]
    fn utf_8_cut_inside_a_character_stays_utf_8() {
        let text = "Müller und Söhne, Straße".as_bytes();
        let inside = text.iter().rposition(|&b| b == 0xC3).unwrap() + 1;
        assert_eq!(
            decode(&text[..inside]).as_deref(),
            Some("Müller und Söhne, Stra")
        );
    }
}
