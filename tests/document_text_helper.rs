//! Documents through the real helper process: the server binary started
//! again as `oxicloud __read-document-text`.
//!
//! A test binary of its own because only those know where the server binary
//! is (`CARGO_BIN_EXE_oxicloud`), and because these documents would end the
//! process that parses them.
#![cfg(unix)]

use std::io::{Cursor, Write};
use std::path::Path;
use std::time::Duration;

use bytes::Bytes;
use lopdf::content::{Content, Operation};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary};
use oxicloud::infrastructure::services::helper_process::HelperProcess;
use oxicloud::infrastructure::services::search_index::document_reader::{
    DocumentReader, SUBCOMMAND,
};
use oxicloud::infrastructure::services::search_index::text_extractor::ExtractedText;

const PDF: &str = "application/pdf";
/// Generous: a debug build on a busy machine is slow.
const LONG: Duration = Duration::from_secs(60);

fn reader(deadline: Duration) -> DocumentReader {
    DocumentReader::with_helper(
        HelperProcess::with_command(env!("CARGO_BIN_EXE_oxicloud"), [SUBCOMMAND]),
        deadline,
    )
}

async fn read(reader: &DocumentReader, name: &str, mime: &str, content: Vec<u8>) -> ExtractedText {
    reader
        .read(name, mime, Bytes::from(content), 4096)
        .await
        .expect("the helper starts")
}

// ── PDFs ───────────────────────────────────────────────────────────────

/// Draw the form `F` as often as `times` says.
fn draws_f(times: usize) -> Vec<u8> {
    let draw = Operation::new("Do", vec![Object::Name(b"F".to_vec())]);
    Content {
        operations: vec![draw; times],
    }
    .encode()
    .expect("encodes")
}

/// One page with `resources` and `content`.
fn one_page(mut pdf: Document, resources: Dictionary, content: Vec<u8>) -> Vec<u8> {
    let pages = pdf.new_object_id();
    let content = pdf.add_object(Stream::new(dictionary! {}, content));
    let page = pdf.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages,
        "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
        "Resources" => resources,
        "Contents" => content,
    });
    pdf.objects.insert(
        pages,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page.into()],
            "Count" => 1,
        }),
    );
    let catalog = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    pdf.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).expect("saves");
    bytes
}

fn form(resources: Dictionary, content: Vec<u8>) -> Stream {
    Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            "Resources" => resources,
        },
        content,
    )
}

/// The resources of something that draws the form `F`.
fn has_f(id: ObjectId) -> Dictionary {
    dictionary! { "XObject" => dictionary! { "F" => id } }
}

/// A page whose form draws itself.
fn self_drawing_pdf() -> Vec<u8> {
    let mut pdf = Document::with_version("1.4");
    let itself = pdf.new_object_id();
    pdf.objects
        .insert(itself, form(has_f(itself), draws_f(1)).into());
    one_page(pdf, has_f(itself), draws_f(1))
}

/// A page with a text in a form in a form, `depth` deep, each drawn `times`
/// times by the one around it.
fn nested_pdf(depth: usize, times: usize) -> Vec<u8> {
    let text = Content {
        operations: vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec!["F1".into(), 12.into()]),
            Operation::new("Td", vec![20.into(), 100.into()]),
            Operation::new("Tj", vec![Object::string_literal("Winter tariff")]),
            Operation::new("ET", vec![]),
        ],
    };
    let mut resources = dictionary! {
        "Font" => dictionary! {
            "F1" => dictionary! {
                "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
            },
        },
    };
    let mut content = text.encode().expect("encodes");
    let mut pdf = Document::with_version("1.4");
    for _ in 0..depth {
        let inner = pdf.add_object(form(resources, content));
        resources = has_f(inner);
        content = draws_f(times);
    }
    one_page(pdf, resources, content)
}

fn fixture() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/self-drawing.pdf")
}

/// Writes the fixture `tests/api/broken_pdf_resilience.hurl` uploads:
/// `cargo test --features dev --test document_text_helper write_the_fixture -- --ignored`
#[test]
#[ignore = "writes a file into the repository"]
fn write_the_fixture() {
    std::fs::write(fixture(), self_drawing_pdf()).unwrap();
}

// ── The tests ──────────────────────────────────────────────────────────

// Guards the server: a PDF that sends the parser into itself until its stack
// is gone ends the helper, counts as unreadable, and the next one is read.
// This process is still here to say so.
#[tokio::test]
async fn a_self_drawing_pdf_ends_its_helper_and_nothing_else() {
    let reader = reader(LONG);
    for pdf in [self_drawing_pdf(), std::fs::read(fixture()).unwrap()] {
        let read = read(&reader, "a.pdf", PDF, pdf).await;
        let ExtractedText::Failed(reason) = read else {
            panic!("expected Failed, got {read:?}");
        };
        assert!(reason.contains("signal"), "{reason}");
    }
    let next = read(&reader, "b.pdf", PDF, nested_pdf(0, 1)).await;
    assert!(is_the_tariff(&next), "{next:?}");
}

fn is_the_tariff(read: &ExtractedText) -> bool {
    matches!(read, ExtractedText::Text(t) if t.text.trim() == "Winter tariff" && !t.cut_off)
}

// Guards ordinary PDFs against the limits: under them the helper must still
// be able to load a file and use more stack than it started with.
#[tokio::test]
async fn an_ordinary_pdf_fits_into_the_limits() {
    let read = read(&reader(LONG), "a.pdf", PDF, nested_pdf(28, 1)).await;
    assert!(is_the_tariff(&read), "{read:?}");
}

// Guards the worker's time: a small PDF with a million million things to
// draw is given up at the deadline.
#[tokio::test]
async fn a_pdf_that_takes_for_ever_is_given_up() {
    let started = std::time::Instant::now();
    let read = read(
        &reader(Duration::from_secs(2)),
        "a.pdf",
        PDF,
        nested_pdf(12, 10),
    )
    .await;
    assert!(matches!(read, ExtractedText::Failed(_)), "{read:?}");
    let took = started.elapsed();
    assert!(took > Duration::from_secs(1), "given up early: {took:?}");
    assert!(took < Duration::from_secs(30), "{took:?}");
}

/// A PDF with a packed part of `mebibytes`, all zeros, packed twice.
fn pdf_that_unpacks_to(mebibytes: usize) -> Vec<u8> {
    use flate2::write::ZlibEncoder;
    use flate2::{Compress, Compression, FlushCompress};
    // One packed mebibyte that can be repeated, behind a zlib header.
    let mut packer = Compress::new(Compression::best(), false);
    let mut mebibyte = Vec::with_capacity(1 << 20);
    packer
        .compress_vec(&vec![0; 1 << 20], &mut mebibyte, FlushCompress::Full)
        .unwrap();
    let mut twice = ZlibEncoder::new(Vec::new(), Compression::best());
    twice.write_all(&[0x78, 0xDA]).unwrap();
    for _ in 0..mebibytes {
        twice.write_all(&mebibyte).unwrap();
    }
    let mut pdf = Document::with_version("1.5");
    pdf.add_object(Stream::new(
        dictionary! {
            "Type" => "ObjXXX", "N" => 1, "First" => 4,
            "Filter" => vec!["FlateDecode".into(), "FlateDecode".into()],
        },
        twice.finish().unwrap(),
    ));
    let mut bytes = one_page(pdf, dictionary! {}, Vec::new());
    // lopdf leaves out parts of this type when it writes a file.
    let name = bytes.windows(6).position(|w| w == b"ObjXXX").unwrap();
    bytes[name..name + 6].copy_from_slice(b"ObjStm");
    bytes
}

// Guards the server's memory on every upload of a PDF, content search or
// not: looking for its creation date unpacks it, and a few kilobytes can
// unpack to more than the machine has. The helper has a limit.
#[tokio::test]
async fn a_pdf_that_unpacks_to_too_much_has_no_date_and_no_text() {
    // The parser does unpack such a part, whatever it comes to.
    let small = Document::load_mem(&pdf_that_unpacks_to(8)).unwrap();
    let unpacked = small
        .objects
        .values()
        .filter_map(|object| object.as_stream().ok())
        .map(|stream| stream.content.len())
        .max();
    assert_eq!(unpacked, Some(8 << 20));

    let bomb = pdf_that_unpacks_to(4096);
    assert!(bomb.len() < 100_000, "{}", bomb.len());
    let reader = reader(LONG);
    assert_eq!(
        reader.pdf_creation_date(bomb.clone().into()).await,
        Ok(None)
    );
    // Without memory the parser goes on without that part, or the helper
    // ends.
    let read = read(&reader, "a.pdf", PDF, bomb).await;
    assert!(
        matches!(read, ExtractedText::Empty | ExtractedText::Failed(_)),
        "{read:?}"
    );

    // And one with its date in a packed part still has it.
    let dated = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/doc-date-objstm.pdf");
    let date = reader
        .pdf_creation_date(std::fs::read(dated).unwrap().into())
        .await;
    assert_eq!(
        date.unwrap().map(|date| date.timestamp()),
        Some(1_699_346_700)
    );
}

// Guards what comes back through the pipe: letters, line breaks and the flag.
#[tokio::test]
async fn an_office_document_comes_back_with_its_lines_and_whether_it_was_cut() {
    let docx = |paragraphs: usize| {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file(
            "word/document.xml",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        let body = "<w:p><w:r><w:t>Müller</w:t><w:tab/><w:t>&amp; Co</w:t></w:r></w:p>";
        let xml = format!(
            "<w:document><w:body>{}</w:body></w:document>",
            body.repeat(paragraphs)
        );
        zip.write_all(xml.as_bytes()).unwrap();
        zip.finish().unwrap().into_inner()
    };
    let reader = reader(LONG);
    let short = read(&reader, "a.docx", "application/octet-stream", docx(2)).await;
    assert!(
        matches!(&short, ExtractedText::Text(t)
            if t.text == "Müller & Co\nMüller & Co" && !t.cut_off),
        "{short:?}"
    );
    let long = read(&reader, "a.docx", "application/octet-stream", docx(1000)).await;
    assert!(
        matches!(&long, ExtractedText::Text(t) if t.cut_off && t.text.len() <= 4096),
        "{long:?}"
    );
}
