//! Pure-Rust text extraction for the content index.
//!
//! Supported: plain text/code/markup, PDF (text layer), Office OOXML
//! (docx/xlsx/pptx) and OpenDocument (odt/ods/odp). Images, media and
//! archives are reported as [`ExtractedText::Unsupported`] WITHOUT reading
//! the blob (the worker checks [`supports`] first).
//!
//! Everything here is CPU-bound and synchronous, and all but plain text goes
//! through third-party parsers that a hostile file can crash. So only the
//! helper process calls [`extract`] on a document; the server asks
//! `document_reader.rs`, which starts one. The text comes out in the form
//! `kept_text.rs` describes, capped at the caller's byte budget.

use std::panic::{AssertUnwindSafe, catch_unwind};

use super::kept_text::{self, KeptText, TextKeeper};
use super::zipped_xml::{Package, Part, keep_part};
use super::{plain_text, workbook};

/// Outcome of one extraction attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractedText {
    /// Usable text.
    Text(KeptText),
    /// Extractor ran fine but produced no text (e.g. empty document,
    /// scanned PDF without a text layer, binary masquerading as text).
    Empty,
    /// No extractor handles this name/MIME combination.
    Unsupported,
    /// Extractor failed, panicked, crashed or took too long — terminal for
    /// this blob (recorded so it is never retried until the extractor
    /// version bumps).
    Failed(String),
}

/// The format registry lives in `document_format` — hoisted out of here so
/// the creation-date extractor asks the same question and gets the same
/// answer. A second copy of this table would be the duplication AGENTS.md
/// forbids, and it would drift silently: a format added for text and missed
/// for dates looks like "that document has no creation date".
use crate::infrastructure::services::document_format::{self, DocumentFormat as Kind};

/// Whether there is an extractor for this file — the worker calls this
/// BEFORE reading the blob, so unsupported content (photos, video, archives)
/// costs zero I/O.
pub fn supports(name: &str, mime: &str) -> bool {
    document_format::supports_text(name, mime)
}

/// The text of `bytes`, at most `max_text_bytes` of UTF-8.
///
/// A parser that panics fails the document. One that overflows the stack or
/// runs out of memory ends the process, which is why documents are read in
/// the helper process only.
pub(super) fn extract(kind: Kind, bytes: &[u8], max_text_bytes: usize) -> ExtractedText {
    let outcome = catch_unwind(AssertUnwindSafe(|| match kind {
        Kind::Plain => {
            let mut keeper = TextKeeper::new(max_text_bytes);
            plain_text::keep_plain(bytes, &mut keeper);
            Ok(keeper.finish())
        }
        Kind::Pdf => pdf_extract::extract_text_from_mem(bytes)
            .map(|text| kept_text::keep(&text, max_text_bytes))
            .map_err(|e| format!("pdf: {e}")),
        Kind::Docx => one_part(bytes, "word/document.xml", max_text_bytes),
        Kind::Odf => one_part(bytes, "content.xml", max_text_bytes),
        Kind::Pptx => slides(bytes, max_text_bytes),
        Kind::Xlsx => workbook::read(&mut Package::open(bytes)?, max_text_bytes),
    }));
    match outcome {
        // Not "there is no text in it": nobody knows.
        Ok(Ok(kept)) if kept.text.is_empty() && kept.cut_off => {
            ExtractedText::Failed("its text could not be read".to_owned())
        }
        Ok(Ok(kept)) if kept.text.is_empty() => ExtractedText::Empty,
        Ok(Ok(kept)) => ExtractedText::Text(kept),
        Ok(Err(reason)) => ExtractedText::Failed(reason),
        Err(_) => ExtractedText::Failed("the parser panicked".to_owned()),
    }
}

/// A document whose text is all in one part.
fn one_part(bytes: &[u8], part: &str, max_text_bytes: usize) -> Result<KeptText, String> {
    let mut keeper = TextKeeper::new(max_text_bytes);
    if keep_part(&mut Package::open(bytes)?, part, &mut keeper)? == Part::Missing {
        return Err(format!("no {part} in it"));
    }
    Ok(keeper.finish())
}

/// Every `ppt/slides/slideN.xml`, in the order of their numbers.
fn slides(bytes: &[u8], max_text_bytes: usize) -> Result<KeptText, String> {
    let mut package = Package::open(bytes)?;
    let mut slides: Vec<(u32, String)> = package
        .names()
        .into_iter()
        .filter_map(|name| {
            let number = name
                .strip_prefix("ppt/slides/slide")?
                .strip_suffix(".xml")?;
            Some((number.parse().unwrap_or(u32::MAX), name))
        })
        .collect();
    slides.sort();

    let mut keeper = TextKeeper::new(max_text_bytes);
    for (_, slide) in slides {
        if keeper.is_full() {
            break;
        }
        keeper.break_line();
        if keep_part(&mut package, &slide, &mut keeper)? == Part::Missing {
            // Listed, but it cannot be unpacked.
            keeper.mark_incomplete();
        }
    }
    Ok(keeper.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;

    fn extract(name: &str, mime: &str, bytes: &[u8], max_text_bytes: usize) -> ExtractedText {
        match document_format::classify(name, mime) {
            Some(kind) => super::extract(kind, bytes, max_text_bytes),
            None => ExtractedText::Unsupported,
        }
    }

    fn build_zip(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, content) in entries {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .unwrap();
            writer.write_all(content.as_bytes()).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn kept(outcome: ExtractedText) -> KeptText {
        match outcome {
            ExtractedText::Text(kept) => kept,
            other => panic!("expected Text, got {other:?}"),
        }
    }

    /// The text of a file that was read whole.
    fn text_of(outcome: ExtractedText) -> String {
        let kept = kept(outcome);
        assert!(!kept.cut_off, "cut: {}", kept.text);
        kept.text
    }

    const XLSX: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";

    #[test]
    fn plain_text_is_normalized_and_capped() {
        let out = extract(
            "notas.txt",
            "text/plain",
            b"receta  de\n\npatatas   bravas",
            1024,
        );
        assert_eq!(text_of(out), "receta de\npatatas bravas");

        let big = "palabra ".repeat(1000);
        let out = kept(extract("big.txt", "text/plain", big.as_bytes(), 64));
        assert!(out.text.len() <= 64, "cap exceeded: {}", out.text.len());
        assert!(out.text.ends_with("palabra"), "must cut on word boundary");
        assert!(out.cut_off);
    }

    // Guards the end of a file behind a lot of white space: it is either in
    // the text or the text says that it is not.
    #[test]
    fn text_far_behind_white_space_is_read_or_reported() {
        let file = format!("start{}end", " ".repeat(10 * 64));
        let out = extract("log.txt", "text/plain", file.as_bytes(), 64);
        assert_eq!(text_of(out), "start end");

        let file = format!("start{}{}", "\n".repeat(10 * 64), "x".repeat(64));
        let out = kept(extract("log.txt", "text/plain", file.as_bytes(), 64));
        assert_eq!(out.text, "start");
        assert!(out.cut_off);
    }

    // Guards the same for documents, whose XML is full of white space too:
    // a paragraph past the limit has to show in the flag.
    #[test]
    fn a_document_longer_than_the_limit_says_so() {
        let paragraph = |text: &str| format!("<w:p>\n   <w:r><w:t>{text}</w:t></w:r>\n</w:p>\n");
        let body = |second: &str| {
            build_zip(&[(
                "word/document.xml",
                &format!(
                    "<w:document><w:body>{}{}</w:body></w:document>",
                    paragraph(&"a".repeat(60)),
                    paragraph(second),
                ),
            )])
        };
        let read = |bytes: &[u8]| kept(extract("a.docx", "application/octet-stream", bytes, 64));
        let whole = read(&body("bb"));
        assert_eq!(whole.text, format!("{}\nbb", "a".repeat(60)));
        assert!(!whole.cut_off);
        let cut = read(&body("bbbb"));
        assert_eq!(cut.text, "a".repeat(60));
        assert!(cut.cut_off);
    }

    // Guards memory and time against parts that are all markup: they never
    // reach the text limit.
    #[test]
    fn a_document_that_unpacks_to_too_much_is_cut() {
        let xml = format!("<d><p>before</p>{}<p>after</p></d>", "<x/>".repeat(10_000));
        let zip = build_zip(&[("content.xml", &xml)]);
        let read = |budget: u64| {
            let mut package = Package::with_budget(&zip, budget).unwrap();
            let mut keeper = TextKeeper::new(1000);
            keep_part(&mut package, "content.xml", &mut keeper).unwrap();
            keeper.finish()
        };
        assert_eq!(read(1_000_000).text, "before\nafter");
        assert!(!read(1_000_000).cut_off);
        assert_eq!(read(10_000).text, "before");
        assert!(read(10_000).cut_off);
    }

    // Guards slide order and slides after the limit.
    #[test]
    fn slides_come_in_order_and_each_counts() {
        let slide = |text: &str| format!("<p:sld><a:p><a:t>{text}</a:t></a:p></p:sld>");
        let zip = build_zip(&[
            ("ppt/slides/slide10.xml", &slide("ten")),
            ("ppt/slides/slide2.xml", &slide("two<![CDATA[ & more]]>")),
            ("ppt/slides/_rels/slide2.xml.rels", "<Relationships/>"),
        ]);
        let read = |max| extract("a.pptx", "application/octet-stream", &zip, max);
        assert_eq!(text_of(read(100)), "two & more\nten");
        assert!(kept(read(10)).cut_off);
    }

    #[test]
    fn binary_masquerading_as_text_yields_empty() {
        let mut bytes = b"PK\x03\x04".to_vec();
        bytes.extend_from_slice(&[0u8; 64]);
        assert!(matches!(
            extract("raro.txt", "text/plain", &bytes, 1024),
            ExtractedText::Empty
        ));
    }

    #[test]
    fn unsupported_types_are_reported_without_reading() {
        assert!(!supports("foto.jpg", "image/jpeg"));
        assert!(matches!(
            extract("foto.jpg", "image/jpeg", &[0xFF, 0xD8], 1024),
            ExtractedText::Unsupported
        ));
        assert!(supports("recetas.pdf", "application/pdf"));
        assert!(
            supports("notas", "text/plain"),
            "MIME wins without extension"
        );
    }

    #[test]
    fn docx_runs_concatenate_and_paragraphs_separate() {
        let body = r#"<?xml version="1.0"?>
            <w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
              <w:body>
                <w:p><w:r><w:t>pata</w:t></w:r><w:r><w:t>tas</w:t></w:r></w:p>
                <w:p><w:r><w:t>bravas &amp; ali oli</w:t></w:r></w:p>
              </w:body>
            </w:document>"#;
        let bytes = build_zip(&[("word/document.xml", body)]);
        let out = text_of(extract(
            "receta.docx",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            &bytes,
            4096,
        ));
        assert_eq!(out, "patatas\nbravas & ali oli");
    }

    /// A workbook without readable sheets still gives its words, and says
    /// that they are not everything.
    #[test]
    fn a_workbook_without_sheets_falls_back_to_its_shared_strings() {
        let shared = r#"<?xml version="1.0"?>
            <sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="2">
              <si><t>patatas</t></si>
              <si><t>900 kg</t></si>
            </sst>"#;
        let bytes = build_zip(&[("xl/sharedStrings.xml", shared)]);
        let out = kept(extract("stock.xlsx", XLSX, &bytes, 4096));
        assert_eq!(out.text, "patatas\n900 kg");
        assert!(out.cut_off);
    }

    /// Name, content. Shared strings: Rent, Büro & Lager, unused, (empty).
    const WORKBOOK: &[(&str, &str)] = &[
        (
            "xl/workbook.xml",
            r#"<workbook xmlns:r="r"><workbookPr/><sheets>
                 <sheet name="Budget &amp; more" sheetId="7" r:id="rId2"/>
                 <sheet name="Old" sheetId="1" state="hidden" r:id="rId1"/>
               </sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships>
                 <Relationship Id="rId1" Type="t/worksheet" Target="/xl/worksheets/sheet1.xml"/>
                 <Relationship Id="rId2" Type="t/worksheet" Target="worksheets/sheet2.xml"/>
               </Relationships>"#,
        ),
        (
            "xl/styles.xml",
            r#"<styleSheet><numFmts><numFmt numFmtId="164" formatCode="[$-407]d\. mmm yyyy h:mm"/></numFmts>
                 <cellStyleXfs><xf numFmtId="22"/></cellStyleXfs>
                 <cellXfs><xf numFmtId="0"/><xf numFmtId="14"><alignment/></xf><xf numFmtId="164"/></cellXfs>
               </styleSheet>"#,
        ),
        (
            "xl/sharedStrings.xml",
            r#"<sst><si><t>Rent</t></si>
                 <si><r><t xml:space="preserve">Büro </t></r><r><t>&amp; Lager</t></r><rPh><t>x</t></rPh></si>
                 <si><t>unused</t></si><si/><si><t>last</t></si></sst>"#,
        ),
        (
            "xl/worksheets/sheet2.xml",
            r#"<worksheet><sheetData>
                 <row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row>
                 <row r="2"/>
                 <row r="3">
                   <c r="A3"><v>1250.5</v></c><c r="B3" s="1"/>
                   <c r="C3" s="1"><v>46383</v></c>
                   <c r="D3" s="2"><v>46383.604166666664</v></c>
                   <c r="H3"><f>SUM(A1:A3)</f><v>0.30000000000000004</v></c>
                 </row>
                 <row r="4"><c r="B4" t="inlineStr"><is><t>two
                      lines</t></is></c><c r="C4" t="b"><v>1</v></c><c r="D4" t="e"><v>#N/A</v></c>
                   <c r="E4" t="str"><f>A1&amp;"x"</f><v>Rentx</v></c><c r="XFD4"><f>NOW()</f></c></row>
               </sheetData></worksheet>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<worksheet><sheetData><row><c t="s"><v>4</v></c><c><v>-3</v></c></row></sheetData></worksheet>"#,
        ),
    ];

    // Guards what an assistant answers from: the numbers of a sheet with the
    // cells they belong to, in order, dates as dates.
    #[test]
    fn a_workbook_reads_sheet_by_sheet_and_row_by_row() {
        let out = text_of(extract("b.xlsx", XLSX, &build_zip(WORKBOOK), 4096));
        let far = "\t".repeat(20);
        assert_eq!(
            out,
            format!(
                "# Budget & more\n\
                 Rent\tBüro & Lager\n\
                 1250.5\t\t2026-12-27\t2026-12-27 14:30:00\t\t\t\t0.3\n\
                 \ttwo lines\tTRUE\t#N/A\tRentx{far}=NOW()\n\
                 # Old\n\
                 last\t-3"
            )
        );
    }

    // Guards data protection: everything a workbook has and the text has not
    // must show in the flag.
    #[test]
    fn a_workbook_that_was_not_read_whole_says_so() {
        let with = |name: &str, content: Option<&str>| {
            let parts: Vec<(&str, &str)> = WORKBOOK
                .iter()
                .filter_map(|&(n, c)| match (n == name, content) {
                    (true, None) => None,
                    (true, Some(new)) => Some((n, new)),
                    (false, _) => Some((n, c)),
                })
                .collect();
            kept(extract("b.xlsx", XLSX, &build_zip(&parts), 4096))
        };
        let missing = with("xl/worksheets/sheet1.xml", None);
        assert!(missing.cut_off && missing.text.contains("1250.5"));
        let broken = with(
            "xl/worksheets/sheet2.xml",
            Some("<worksheet><row><c><v>12</v></c></oops>"),
        );
        assert!(broken.cut_off && broken.text.contains("last\t-3"));
        // A cell names a string the table does not have.
        let strings = with("xl/sharedStrings.xml", None);
        assert!(strings.cut_off && strings.text.contains("1250.5"));

        let short = kept(extract("b.xlsx", XLSX, &build_zip(WORKBOOK), 40));
        assert!(short.cut_off && short.text.len() <= 40);
    }

    // Guards pasted scans: named after its sheets, a workbook of pictures
    // would count as read and never go to OCR.
    #[test]
    fn a_workbook_without_cells_has_no_text() {
        let mut parts = WORKBOOK.to_vec();
        for part in &mut parts {
            if part.0.starts_with("xl/worksheets/") {
                part.1 = r#"<worksheet><sheetData><row><c r="A1" s="1"/></row></sheetData><drawing/></worksheet>"#;
            }
        }
        assert_eq!(
            extract("b.xlsx", XLSX, &build_zip(&parts), 4096),
            ExtractedText::Empty
        );
    }

    #[test]
    fn odt_content_extracts_by_extension_fallback() {
        let content = r#"<?xml version="1.0"?>
            <office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
                                     xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
              <office:body><office:text>
                <text:p>tortilla de patatas</text:p>
              </office:text></office:body>
            </office:document-content>"#;
        let bytes = build_zip(&[("content.xml", content)]);
        // Generic MIME — classification must fall back to the .odt extension.
        let out = text_of(extract(
            "receta.odt",
            "application/octet-stream",
            &bytes,
            4096,
        ));
        assert_eq!(out, "tortilla de patatas");
    }

    #[test]
    fn corrupt_pdf_fails_terminally_instead_of_panicking() {
        assert!(matches!(
            extract("roto.pdf", "application/pdf", b"definitely not a pdf", 4096),
            ExtractedText::Failed(_)
        ));
    }

    /// The zipped-XML formats need the same guarantee the PDF path has had.
    /// Each goes through two more third-party parsers on untrusted bytes —
    /// `zip` for the container, the XML reader per entry. A panic in either
    /// marks one blob failed.
    ///
    /// Garbage bytes under each of the four mime types: the container itself
    /// is invalid, so this exercises the zip-open failure path. A panic
    /// anywhere in it fails the test by aborting the test binary, which is
    /// exactly the signal wanted.
    #[test]
    fn corrupt_office_documents_fail_terminally_instead_of_panicking() {
        for (name, mime) in [
            (
                "broken.docx",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            ),
            (
                "broken.xlsx",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ),
            (
                "broken.pptx",
                "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            ),
            ("broken.odt", "application/vnd.oasis.opendocument.text"),
        ] {
            assert!(
                matches!(
                    extract(name, mime, b"definitely not a zip archive", 4096),
                    ExtractedText::Failed(_)
                ),
                "{name} ({mime}) should fail terminally, not panic or succeed"
            );
        }
    }

    /// A ZIP that opens but has none of the expected entries must also be a
    /// clean failure — this is the shape a truncated or re-zipped office file
    /// takes, and it reaches further into the extractor than pure garbage.
    #[test]
    fn valid_zip_without_expected_entries_fails_cleanly() {
        // Smallest possible valid zip: an empty central directory.
        let empty_zip: &[u8] = &[
            0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        assert!(matches!(
            extract(
                "empty.docx",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                empty_zip,
                4096
            ),
            ExtractedText::Failed(_)
        ));
    }

    // Guards data protection: text the XML reader cannot give must show in
    // the flag. It would be left out in silence.
    #[test]
    fn text_in_a_part_that_cannot_be_read_shows_in_the_flag() {
        let read = |part: &[u8]| {
            let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
            zip.start_file("content.xml", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(part).unwrap();
            let bytes = zip.finish().unwrap().into_inner();
            extract("a.odt", "application/octet-stream", &bytes, 4096)
        };
        for part in [
            // An entity of its own.
            b"<!DOCTYPE d [<!ENTITY e \"4111\">]><d><p>one</p><p>&e;</p></d>".as_slice(),
            // Not UTF-8.
            b"<d><p>one</p><p>M\xFCller</p></d>".as_slice(),
        ] {
            let out = kept(read(part));
            assert_eq!(out.text, "one");
            assert!(out.cut_off);
        }
        // Nothing but such text is not the same as no text.
        assert!(matches!(
            read(b"<d><p>M\xFCller</p></d>"),
            ExtractedText::Failed(_)
        ));
        let utf_16: Vec<u8> = "\u{FEFF}<d><p>one</p></d>"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        for part in [&utf_16[..], &utf_16[2..]] {
            assert!(matches!(read(part), ExtractedText::Failed(_)));
        }
        assert_eq!(text_of(read(b"\xEF\xBB\xBF<d><p>one</p></d>")), "one");
    }

    // Guards a workbook whose only sheet breaks off: the cells before that
    // are worth more than the bare words, and nothing at all is not "empty".
    #[test]
    fn a_workbook_that_breaks_off_keeps_the_cells_before() {
        let with_sheet = |sheet: &str| {
            let mut parts = WORKBOOK.to_vec();
            parts[1].1 = r#"<Relationships><Relationship Id="rId2" Target="worksheets/sheet2.xml"/></Relationships>"#;
            for part in &mut parts {
                if part.0 == "xl/worksheets/sheet2.xml" {
                    part.1 = sheet;
                }
            }
            parts.retain(|p| p.0 != "xl/worksheets/sheet1.xml");
            build_zip(&parts)
        };
        let read = |sheet: &str| extract("b.xlsx", XLSX, &with_sheet(sheet), 4096);
        let cells = kept(read(
            r#"<worksheet><row><c><v>1250.5</v></c></row><row></oops>"#,
        ));
        assert!(cells.cut_off && cells.text.contains("1250.5"), "{cells:?}");
        // No cell could be read: the words, as without sheets.
        let words = kept(read(
            r#"<worksheet><row><c t="s"><v>99</v></c></row></worksheet>"#,
        ));
        assert!(words.cut_off && words.text.contains("Rent"), "{words:?}");
    }

    // Guards the parser against cells that say to be somewhere absurd, twice
    // the same, or out of order: no panic, no endless line.
    #[test]
    fn cells_at_absurd_places_stay_one_short_line() {
        let row = |cells: &str| {
            let sheet = format!("<worksheet><row>{cells}</row></worksheet>");
            let mut parts: Vec<(&str, &str)> = WORKBOOK.to_vec();
            for part in &mut parts {
                if part.0 == "xl/worksheets/sheet2.xml" {
                    part.1 = &sheet;
                }
            }
            text_of(extract("b.xlsx", XLSX, &build_zip(&parts), 4096))
        };
        // The highest column a number of this size can hold.
        let last = "GKGWBYLWRXTLPO";
        let far = "\t".repeat(20);
        let out = row(&format!(
            r#"<c r="{last}1"><v>1</v></c><c><v>2</v></c><c r="B1"><v>3</v></c><c r="B1"><v>4</v></c>"#
        ));
        assert!(out.contains(&format!("\n{far}1\t2\t3\t4\n")), "{out:?}");
    }
}
