//! Office Open XML and OpenDocument files: XML parts in a zip.
//!
//! Everything is read as a stream and only as far as the text limit takes
//! it. A part that is all markup never reaches that limit, however much it
//! unpacks to, so what one document may unpack to is limited too
//! ([`MAX_UNPACKED_BYTES`]); a document that has more counts as cut. So does
//! one with text in it that cannot be read (see [`text_of`]).

use std::borrow::Cow;
use std::cell::Cell;
use std::io::{BufRead, BufReader, Cursor, Read};
use std::rc::Rc;

use quick_xml::XmlVersion;
use quick_xml::events::attributes::Attribute;
use quick_xml::events::{BytesStart, Event};

use super::kept_text::TextKeeper;

/// XML read out of one document at most. Well above a 20 MiB workbook of
/// numbers, whose sheets unpack to about ten times its size.
const MAX_UNPACKED_BYTES: u64 = 512 * 1024 * 1024;

/// The parts of one document.
pub(super) struct Package<'a> {
    archive: zip::ZipArchive<Cursor<&'a [u8]>>,
    budget: Rc<Budget>,
    /// Text in a part could not be read.
    unread: bool,
}

/// What may still be unpacked, over all parts.
struct Budget {
    left: Cell<u64>,
    ran_out: Cell<bool>,
}

struct Budgeted<R> {
    inner: R,
    budget: Rc<Budget>,
}

impl<R: Read> Read for Budgeted<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.budget.left.get();
        if left == 0 {
            self.budget.ran_out.set(true);
            return Ok(0);
        }
        let want = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        let read = self.inner.read(&mut buf[..want])?;
        self.budget.left.set(left - read as u64);
        Ok(read)
    }
}

type PartReader<'p, 'a> =
    quick_xml::Reader<BufReader<Budgeted<zip::read::ZipFile<'p, Cursor<&'a [u8]>>>>>;

impl<'a> Package<'a> {
    pub fn open(bytes: &'a [u8]) -> Result<Self, String> {
        Self::with_budget(bytes, MAX_UNPACKED_BYTES)
    }

    pub fn with_budget(bytes: &'a [u8], unpacked_bytes: u64) -> Result<Self, String> {
        Ok(Self {
            archive: zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("zip: {e}"))?,
            budget: Rc::new(Budget {
                left: Cell::new(unpacked_bytes),
                ran_out: Cell::new(false),
            }),
            unread: false,
        })
    }

    /// The names of the parts. One that cannot be decoded is left out.
    pub fn names(&self) -> Vec<String> {
        self.archive
            .file_names()
            .filter_map(|r| r.ok())
            .map(|n| n.into_owned())
            .collect()
    }

    /// One part, or `None` when the document has none of that name (or one
    /// that cannot be unpacked).
    fn part(&mut self, name: &str) -> Option<PartReader<'_, 'a>> {
        let inner = self.archive.by_name(name).ok()?;
        Some(quick_xml::Reader::from_reader(BufReader::new(Budgeted {
            inner,
            budget: self.budget.clone(),
        })))
    }

    /// Whether the parts gone through so far had more than was handed out.
    pub fn left_something_out(&self) -> bool {
        self.unread || self.budget.ran_out.get()
    }
}

/// Go through the events of one part. `each` answers whether to go on. A
/// part the budget ended in the middle of is not a broken one.
pub(super) fn for_each_event(
    package: &mut Package<'_>,
    name: &str,
    mut each: impl FnMut(Event<'_>) -> bool,
) -> Result<Part, String> {
    let budget = package.budget.clone();
    let mut unread = false;
    let Some(mut xml) = package.part(name) else {
        return Ok(Part::Missing);
    };
    // UTF-16, which the XML reader does not know: it would hand out letters
    // with NULs between them, or nothing.
    let start = xml.get_mut().fill_buf().unwrap_or_default();
    if start.iter().take(4).any(|b| matches!(b, 0 | 0xFE | 0xFF)) {
        return Err(format!("{name}: xml: not UTF-8"));
    }
    let mut buf = Vec::new();
    let outcome = loop {
        match xml.read_event_into(&mut buf) {
            Ok(Event::Eof) => break Ok(Part::Read),
            Ok(event) => {
                unread |= is_unreadable_text(&event);
                if !each(event) {
                    break Ok(Part::Read);
                }
            }
            Err(_) if budget.ran_out.get() => break Ok(Part::Read),
            Err(e) => break Err(format!("{name}: xml: {e}")),
        }
        buf.clear();
    };
    drop(xml);
    package.unread |= unread;
    outcome
}

/// Whether an event is text that [`text_of`] cannot give.
fn is_unreadable_text(event: &Event<'_>) -> bool {
    matches!(
        event,
        Event::Text(_) | Event::CData(_) | Event::GeneralRef(_)
    ) && text_of(event).is_none()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    Read,
    Missing,
}

/// The text an event stands for, if any: text itself, CDATA, and entity
/// references, which quick-xml hands out one by one. Character references
/// (`&#65;`) and the predefined five resolve. An entity the document
/// defines itself does not, because no DTD is read, and neither does text
/// that is not UTF-8: both are left out, and the package says so.
pub(super) fn text_of<'e>(event: &'e Event<'_>) -> Option<Cow<'e, str>> {
    match event {
        // Which XML version only matters for how rare control characters are
        // read; 1.0 is what these formats are.
        Event::Text(t) => t.xml_content(XmlVersion::Implicit1_0).ok(),
        Event::CData(t) => t.xml_content(XmlVersion::Implicit1_0).ok(),
        Event::GeneralRef(r) => {
            if let Ok(Some(ch)) = r.resolve_char_ref() {
                return Some(ch.to_string().into());
            }
            let name = r.decode().ok()?;
            Some(
                match name.as_ref() {
                    "amp" => "&",
                    "lt" => "<",
                    "gt" => ">",
                    "apos" => "'",
                    "quot" => "\"",
                    _ => return None,
                }
                .into(),
            )
        }
        _ => None,
    }
}

/// An attribute by its local name.
pub(super) fn attribute(element: &BytesStart<'_>, local_name: &[u8]) -> Option<String> {
    let value = |a: Attribute<'_>| {
        a.normalized_value(XmlVersion::Implicit1_0)
            .ok()
            .map(Cow::into_owned)
    };
    element
        .attributes()
        .with_checks(false)
        .flatten()
        .find(|a| a.key.local_name().as_ref() == local_name)
        .and_then(value)
}

/// Add the text of one part. Runs are put together as they come (a word is
/// often split over several); paragraphs and breaks end a line.
pub(super) fn keep_part(
    package: &mut Package<'_>,
    name: &str,
    keeper: &mut TextKeeper,
) -> Result<Part, String> {
    let part = for_each_event(package, name, |event| {
        if let Some(text) = text_of(&event) {
            keeper.push_inline(&text);
        }
        match &event {
            Event::End(e) => {
                // Paragraphs (Word, PowerPoint, OpenDocument), headings,
                // table rows, the entries of a shared-string table.
                if matches!(
                    e.local_name().as_ref(),
                    b"p" | b"h" | b"si" | b"row" | b"br"
                ) {
                    keeper.break_line();
                }
            }
            Event::Empty(e) => match e.local_name().as_ref() {
                b"p" | b"br" | b"cr" | b"line-break" => keeper.break_line(),
                // `text:s` is OpenDocument for more than one space.
                b"tab" | b"s" => keeper.push_inline(" "),
                _ => {}
            },
            _ => {}
        }
        !keeper.is_full()
    })?;
    if package.left_something_out() {
        keeper.mark_incomplete();
    }
    Ok(part)
}
