//! The cells of an Excel workbook (`.xlsx`) as text.
//!
//! Sheets come in the order of the workbook, hidden ones included: a line
//! `# <name>` for each, then a line per row with a tab between the cells.
//! An empty cell between two others is an empty field, so columns line up;
//! a wide gap is shortened to [`MAX_GAP`] tabs.
//!
//! A cell shows its value as it is stored: text, `TRUE`/`FALSE`, an error
//! code, a number, or for a formula the result Excel saved (the formula
//! itself when a program wrote it without one). Number formats are not
//! applied, except that a number Excel shows as a date or a time comes out
//! as `2026-12-27`, `2026-12-27 14:30:00` or `14:30:00`.

use std::collections::HashMap;

use quick_xml::events::Event;

use super::kept_text::{KeptText, TextKeeper};
use super::zipped_xml::{self, Package, Part, attribute, for_each_event, text_of};

const WORKBOOK: &str = "xl/workbook.xml";
const RELATIONSHIPS: &str = "xl/_rels/workbook.xml.rels";
const STYLES: &str = "xl/styles.xml";
const SHARED_STRINGS: &str = "xl/sharedStrings.xml";

/// The most empty fields in a row.
const MAX_GAP: usize = 20;

/// What the shared strings may take in memory. Cells name them in any
/// order, so the whole table is needed before the first cell.
const MAX_SHARED_BYTES: usize = 64 * 1024 * 1024;

/// Excel's own limit on cell formats is 65,490; its sheets are limited by
/// memory only.
const MAX_FORMATS: usize = 70_000;
const MAX_SHEETS: usize = 10_000;

/// The text of a workbook. Empty when no cell holds anything, whatever the
/// sheets are called: a workbook of pasted pictures has no text.
pub(super) fn read(package: &mut Package<'_>, max_bytes: usize) -> Result<KeptText, String> {
    let workbook = read_workbook(package).unwrap_or_default();
    let formats = read_formats(package).unwrap_or_default();
    let shared = SharedStrings::read(package, MAX_SHARED_BYTES);

    let mut keeper = TextKeeper::new(max_bytes);
    if workbook.more_sheets {
        keeper.mark_incomplete();
    }
    let mut cells = false;
    let mut sheets_read = 0;
    for sheet in &workbook.sheets {
        if keeper.is_full() {
            break;
        }
        keeper.break_line();
        keeper.push_inline("# ");
        keeper.push_inline(&sheet.name);
        let mut rows = Rows {
            keeper: &mut keeper,
            shared: &shared,
            formats: &formats,
            date1904: workbook.date1904,
            next_column: 0,
            last_filled: None,
            cells: false,
        };
        let outcome = match &sheet.part {
            Some(part) => read_sheet(package, part, &mut rows),
            None => Ok(Part::Missing),
        };
        cells |= rows.cells;
        // One sheet that cannot be read does not take the others along, but
        // then the text is not the whole file.
        if outcome == Ok(Part::Read) {
            sheets_read += 1;
        } else {
            keeper.mark_incomplete();
        }
        if package.left_something_out() {
            keeper.mark_incomplete();
        }
    }

    if cells {
        return Ok(keeper.finish());
    }
    if sheets_read == 0 || keeper.finish().cut_off {
        return shared_strings_alone(package, max_bytes);
    }
    Ok(TextKeeper::new(max_bytes).finish())
}

/// The words of a workbook whose sheets cannot be read. Numbers and order
/// are missing, so it never counts as the whole file.
fn shared_strings_alone(package: &mut Package<'_>, max_bytes: usize) -> Result<KeptText, String> {
    let mut keeper = TextKeeper::new(max_bytes);
    zipped_xml::keep_part(package, SHARED_STRINGS, &mut keeper)?;
    keeper.mark_incomplete();
    Ok(keeper.finish())
}

// ── The workbook: sheets in order ──────────────────────────────────────

#[derive(Default)]
struct Workbook {
    sheets: Vec<Sheet>,
    more_sheets: bool,
    date1904: bool,
}

struct Sheet {
    name: String,
    /// The part its cells are in. `None`: the workbook does not say.
    part: Option<String>,
}

fn read_workbook(package: &mut Package<'_>) -> Result<Workbook, String> {
    let mut parts: HashMap<String, String> = HashMap::new();
    for_each_event(package, RELATIONSHIPS, |event| {
        if let Event::Start(e) | Event::Empty(e) = &event
            && e.local_name().as_ref() == b"Relationship"
            && let (Some(id), Some(target)) = (attribute(e, b"Id"), attribute(e, b"Target"))
        {
            parts.insert(id, part_path(&target));
        }
        parts.len() < MAX_SHEETS * 2
    })?;

    let mut workbook = Workbook::default();
    for_each_event(package, WORKBOOK, |event| {
        if let Event::Start(e) | Event::Empty(e) = &event {
            match e.local_name().as_ref() {
                b"workbookPr" => {
                    workbook.date1904 = attribute(e, b"date1904")
                        .is_some_and(|v| matches!(v.as_str(), "1" | "true" | "on"));
                }
                b"sheet" => {
                    if workbook.sheets.len() == MAX_SHEETS {
                        workbook.more_sheets = true;
                        return false;
                    }
                    workbook.sheets.push(Sheet {
                        name: attribute(e, b"name").unwrap_or_default(),
                        // `r:id`; the sheet's own number is `sheetId`.
                        part: attribute(e, b"id").and_then(|id| parts.get(&id).cloned()),
                    });
                }
                _ => {}
            }
        }
        true
    })?;
    Ok(workbook)
}

/// A relationship's target as a name in the zip: absolute, or relative to
/// the workbook's folder.
fn part_path(target: &str) -> String {
    let mut path: Vec<&str> = if target.starts_with('/') {
        Vec::new()
    } else {
        vec!["xl"]
    };
    for step in target.split('/') {
        match step {
            "" | "." => {}
            ".." => {
                path.pop();
            }
            step => path.push(step),
        }
    }
    path.join("/")
}

// ── Shared strings ─────────────────────────────────────────────────────

/// The workbook's string table, in one allocation: string `i` ends at
/// `ends[i]`.
#[derive(Default)]
struct SharedStrings {
    text: String,
    ends: Vec<u32>,
}

impl SharedStrings {
    /// As much of the table as fits. A cell that names a string beyond it
    /// makes the text incomplete.
    fn read(package: &mut Package<'_>, max_bytes: usize) -> Self {
        let mut table = Self::default();
        let mut phonetic = false;
        // A table that breaks off has the strings read so far.
        let _ = for_each_event(package, SHARED_STRINGS, |event| {
            if let Some(text) = text_of(&event) {
                if !phonetic {
                    table.text.push_str(&text);
                }
            } else {
                match &event {
                    Event::Start(e) if e.local_name().as_ref() == b"rPh" => phonetic = true,
                    Event::End(e) if e.local_name().as_ref() == b"rPh" => phonetic = false,
                    Event::Empty(e) if e.local_name().as_ref() == b"si" => table.end_string(),
                    Event::End(e) if e.local_name().as_ref() == b"si" => table.end_string(),
                    _ => {}
                }
            }
            table.text.len() + table.ends.len() * size_of::<u32>() < max_bytes
        });
        table
    }

    fn end_string(&mut self) {
        self.ends.push(self.text.len() as u32);
    }

    fn get(&self, index: usize) -> Option<&str> {
        let end = *self.ends.get(index)? as usize;
        let start = match index.checked_sub(1) {
            Some(before) => self.ends[before] as usize,
            None => 0,
        };
        self.text.get(start..end)
    }
}

// ── Cells ──────────────────────────────────────────────────────────────

/// Writes the cells of one sheet, row by row.
struct Rows<'w, 'k> {
    keeper: &'k mut TextKeeper,
    shared: &'w SharedStrings,
    formats: &'w [NumberKind],
    date1904: bool,
    /// Where a cell goes that does not say.
    next_column: usize,
    /// The last cell of this row that holds anything.
    last_filled: Option<usize>,
    /// Whether any cell of the sheet does.
    cells: bool,
}

/// One cell while it is read.
#[derive(Default)]
struct RawCell {
    column: usize,
    kind: CellKind,
    format: usize,
    value: String,
    inline: String,
    formula: String,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum CellKind {
    #[default]
    Number,
    Shared,
    Boolean,
    /// Text, an error code or an ISO date, as it is in the file.
    AsStored,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Inside {
    Nothing,
    Value,
    Inline,
    Formula,
}

fn read_sheet(
    package: &mut Package<'_>,
    part: &str,
    rows: &mut Rows<'_, '_>,
) -> Result<Part, String> {
    let mut cell = RawCell::default();
    let mut inside = Inside::Nothing;
    let mut in_cell = false;
    let mut phonetic = false;
    for_each_event(package, part, |event| {
        match &event {
            Event::Start(e) => match e.local_name().as_ref() {
                b"row" => rows.start_row(),
                b"c" => {
                    in_cell = true;
                    cell.start(e, rows.next_column);
                }
                b"v" => inside = Inside::Value,
                b"t" => inside = Inside::Inline,
                b"f" => inside = Inside::Formula,
                b"rPh" => phonetic = true,
                _ => {}
            },
            Event::Empty(e) => match e.local_name().as_ref() {
                b"row" => rows.start_row(),
                b"c" => {
                    cell.start(e, rows.next_column);
                    rows.next_column = cell.column.saturating_add(1);
                }
                _ => {}
            },
            Event::End(e) => match e.local_name().as_ref() {
                b"c" => {
                    in_cell = false;
                    rows.put(&cell);
                }
                b"v" | b"t" | b"f" => inside = Inside::Nothing,
                b"rPh" => phonetic = false,
                _ => {}
            },
            event if in_cell && !phonetic => {
                if let Some(text) = text_of(event) {
                    match inside {
                        Inside::Value => cell.value.push_str(&text),
                        Inside::Inline => cell.inline.push_str(&text),
                        Inside::Formula => cell.formula.push_str(&text),
                        Inside::Nothing => {}
                    }
                }
            }
            _ => {}
        }
        !rows.keeper.is_full()
    })
}

impl RawCell {
    fn start(&mut self, element: &quick_xml::events::BytesStart<'_>, next_column: usize) {
        self.column = next_column;
        self.kind = CellKind::Number;
        self.format = 0;
        self.value.clear();
        self.inline.clear();
        self.formula.clear();
        for a in element.attributes().with_checks(false).flatten() {
            match a.key.as_ref() {
                b"r" => self.column = column_of(&a.value).unwrap_or(next_column),
                b"s" => {
                    self.format = std::str::from_utf8(&a.value)
                        .ok()
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0);
                }
                b"t" => {
                    self.kind = match a.value.as_ref() {
                        b"s" => CellKind::Shared,
                        b"b" => CellKind::Boolean,
                        b"n" => CellKind::Number,
                        _ => CellKind::AsStored,
                    };
                }
                _ => {}
            }
        }
    }
}

/// The column of a cell reference (`C7` is 2).
fn column_of(reference: &[u8]) -> Option<usize> {
    let mut column = 0usize;
    for letter in reference.iter().take_while(|b| b.is_ascii_alphabetic()) {
        let digit = usize::from(letter.to_ascii_uppercase() - b'A') + 1;
        column = column.checked_mul(26)?.checked_add(digit)?;
    }
    column.checked_sub(1)
}

impl Rows<'_, '_> {
    fn start_row(&mut self) {
        self.next_column = 0;
        self.last_filled = None;
    }

    fn put(&mut self, cell: &RawCell) {
        self.next_column = cell.column.saturating_add(1);
        let value = cell.value.trim();
        let shown: std::borrow::Cow<'_, str> = if value.is_empty() {
            if cell.inline.is_empty() && !cell.formula.is_empty() {
                format!("={}", cell.formula).into()
            } else {
                cell.inline.as_str().into()
            }
        } else {
            match cell.kind {
                CellKind::Shared => match value.parse().ok().and_then(|i| self.shared.get(i)) {
                    Some(text) => text.into(),
                    None => {
                        self.keeper.mark_incomplete();
                        return;
                    }
                },
                CellKind::Boolean if value == "1" => "TRUE".into(),
                CellKind::Boolean if value == "0" => "FALSE".into(),
                CellKind::Boolean | CellKind::AsStored => cell.value.as_str().into(),
                CellKind::Number => {
                    let kind = self.formats.get(cell.format).copied().unwrap_or_default();
                    show_number(value, kind, self.date1904).into()
                }
            }
        };
        if shown.trim().is_empty() {
            return;
        }
        match self.last_filled {
            None => {
                self.keeper.break_line();
                self.keeper.next_cell(cell.column.min(MAX_GAP));
            }
            Some(last) => {
                let gap = cell.column.saturating_sub(last).clamp(1, MAX_GAP);
                self.keeper.next_cell(gap);
            }
        }
        // Excel writes the line feed of a Windows line break this way.
        if shown.contains("_x000D_") {
            self.keeper.push_inline(&shown.replace("_x000D_", " "));
        } else {
            self.keeper.push_inline(&shown);
        }
        self.last_filled = Some(cell.column);
        self.cells = true;
    }
}

// ── Numbers and dates ──────────────────────────────────────────────────

/// What a number format makes of a number.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum NumberKind {
    #[default]
    Number,
    Date,
    Time,
    DateTime,
    /// Hours that go on past 24 (`[h]:mm`).
    Elapsed,
}

/// The number format of each cell format (`cellXfs`), in order.
fn read_formats(package: &mut Package<'_>) -> Result<Vec<NumberKind>, String> {
    let mut custom: HashMap<u32, NumberKind> = HashMap::new();
    let mut formats = Vec::new();
    let mut in_cell_formats = false;
    for_each_event(package, STYLES, |event| {
        match &event {
            Event::Start(e) | Event::Empty(e) => match e.local_name().as_ref() {
                b"numFmt" => {
                    if let Some(id) = attribute(e, b"numFmtId").and_then(|id| id.parse().ok())
                        && let Some(code) = attribute(e, b"formatCode")
                    {
                        custom.insert(id, kind_of_code(&code));
                    }
                }
                b"cellXfs" => in_cell_formats = true,
                b"xf" if in_cell_formats => {
                    let id = attribute(e, b"numFmtId")
                        .and_then(|id| id.parse().ok())
                        .unwrap_or(0);
                    formats.push(
                        custom
                            .get(&id)
                            .copied()
                            .unwrap_or_else(|| kind_of_builtin(id)),
                    );
                }
                _ => {}
            },
            Event::End(e) if e.local_name().as_ref() == b"cellXfs" => in_cell_formats = false,
            _ => {}
        }
        formats.len() < MAX_FORMATS && custom.len() < MAX_FORMATS
    })?;
    Ok(formats)
}

/// The formats a workbook uses without spelling them out (ECMA-376,
/// 18.8.30). Those from 27 on are dates and times of East Asian Excels,
/// and differ between them; the value tells which.
fn kind_of_builtin(id: u32) -> NumberKind {
    match id {
        14..=17 | 27..=31 | 36 | 50..=58 => NumberKind::Date,
        18..=21 | 32..=35 | 45 | 47 => NumberKind::Time,
        22 => NumberKind::DateTime,
        46 => NumberKind::Elapsed,
        _ => NumberKind::Number,
    }
}

/// Whether a format code is for dates or times: it then has a `y`, `m`,
/// `d`, `h` or `s` that is not in quotes, brackets or behind an escape.
/// Only the first section counts; the others are for negative numbers,
/// zero and text.
fn kind_of_code(code: &str) -> NumberKind {
    let code = code.to_ascii_lowercase();
    let mut rest = code.as_str();
    let (mut date, mut time, mut elapsed) = (false, false, false);
    let mut longest_m = 0;
    while let Some(ch) = rest.chars().next() {
        let after = &rest[ch.len_utf8()..];
        let past = |end: char| after.split_once(end).map_or("", |(_, r)| r);
        rest = match ch {
            ';' => break,
            '"' => past('"'),
            '[' => {
                let inside = after.split(']').next().unwrap_or("");
                elapsed |= ["h", "m", "s"]
                    .iter()
                    .any(|u| !inside.is_empty() && inside.replace(u, "").is_empty());
                past(']')
            }
            // An escaped character, a space as wide as the next character,
            // the next character repeated.
            '\\' | '_' | '*' => {
                let mut chars = after.chars();
                chars.next();
                chars.as_str()
            }
            'a' if after.starts_with("m/pm") => &after[4..],
            'a' if after.starts_with("/p") => &after[2..],
            'g' if after.starts_with("eneral") => return NumberKind::Number,
            'y' | 'd' => {
                date = true;
                after
            }
            'h' | 's' => {
                time = true;
                after
            }
            'm' => {
                let run = rest.len() - rest.trim_start_matches('m').len();
                longest_m = longest_m.max(run);
                &rest[run..]
            }
            _ => after,
        };
    }
    // One or two `m` next to hours or seconds are minutes.
    date |= longest_m >= 3 || (longest_m > 0 && !time && !elapsed);
    match (date, time) {
        _ if elapsed => NumberKind::Elapsed,
        (true, true) => NumberKind::DateTime,
        (true, false) => NumberKind::Date,
        (false, true) => NumberKind::Time,
        (false, false) => NumberKind::Number,
    }
}

fn show_number(stored: &str, kind: NumberKind, date1904: bool) -> String {
    if kind != NumberKind::Number
        && let Ok(serial) = stored.parse::<f64>()
        && let Some(shown) = show_date(serial, kind, date1904)
    {
        return shown;
    }
    // Card and account numbers: digit for digit.
    if stored.bytes().all(|b| b.is_ascii_digit()) {
        return stored.to_owned();
    }
    match stored.parse::<f64>() {
        // Whole numbers a float holds exactly.
        Ok(n) if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 => (n as i64).to_string(),
        Ok(n) if n.is_finite() => {
            // Excel counts with 15 digits and stores 17: 0.1 is in the file
            // as 0.10000000000000001.
            let n: f64 = format!("{n:.14e}").parse().unwrap_or(n);
            if (1e-7..1e16).contains(&n.abs()) {
                n.to_string()
            } else {
                format!("{n:e}")
            }
        }
        _ => stored.to_owned(),
    }
}

/// A date in Excel is the days since the end of 1899 (or since the start of
/// 1904), a time the part of a day. `None` for what is neither, which Excel
/// shows as `####`.
fn show_date(serial: f64, kind: NumberKind, date1904: bool) -> Option<String> {
    const SECONDS_PER_DAY: i64 = 86_400;
    /// 9999-12-31.
    const LAST_DAY: f64 = 2_958_466.0;
    if !(0.0..LAST_DAY).contains(&serial) {
        return None;
    }
    let seconds = (serial * SECONDS_PER_DAY as f64).round() as i64;
    let (days, of_day) = (seconds / SECONDS_PER_DAY, seconds % SECONDS_PER_DAY);
    let clock = |hours: i64| format!("{hours:02}:{:02}:{:02}", of_day % 3600 / 60, of_day % 60);
    if kind == NumberKind::Elapsed {
        return Some(clock(seconds / 3600));
    }
    let time = clock(of_day / 3600);
    if days == 0 && !(date1904 && kind == NumberKind::Date) {
        return (kind != NumberKind::Date || of_day > 0).then_some(time);
    }
    let date = if date1904 {
        day_after(1904, 1, 1, days)?
    } else if days == 60 {
        // Excel has a 29 February 1900, which there never was.
        "1900-02-29".to_owned()
    } else if days < 60 {
        day_after(1899, 12, 31, days)?
    } else {
        day_after(1899, 12, 30, days)?
    };
    Some(match kind {
        NumberKind::Date => date,
        _ if of_day == 0 => date,
        _ => format!("{date} {time}"),
    })
}

fn day_after(year: i32, month: u32, day: u32, days: i64) -> Option<String> {
    let date = chrono::NaiveDate::from_ymd_opt(year, month, day)?
        .checked_add_signed(chrono::Duration::days(days))?;
    Some(date.format("%Y-%m-%d").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Guards which numbers are dates: a price must not turn into a day.
    #[test]
    fn a_format_code_says_whether_a_number_is_a_date() {
        use NumberKind::*;
        for (code, kind) in [
            ("General", Number),
            ("0.00", Number),
            ("#,##0.00\\ \"Std\"", Number),
            ("0.00E+00", Number),
            ("#,##0 [$USD]", Number),
            ("[Red]-0;\"yyyy\"", Number),
            ("0\\d", Number),
            ("_d0_)", Number),
            ("yyyy-mm-dd", Date),
            ("dd/mm/yy;@", Date),
            ("mmm", Date),
            ("[$-409]mmmm\\ yyyy", Date),
            ("h:mm AM/PM", Time),
            ("mm:ss.0", Time),
            ("YYYY-MM-DD HH:MM", DateTime),
            ("[h]:mm:ss", Elapsed),
            ("[mm]:ss", Elapsed),
        ] {
            assert_eq!(kind_of_code(code), kind, "{code}");
        }
    }

    #[test]
    fn dates_and_times_count_from_the_workbooks_first_day() {
        use NumberKind::*;
        let show = |n: &str, kind| show_number(n, kind, false);
        assert_eq!(show("1", Date), "1900-01-01");
        assert_eq!(show("59", Date), "1900-02-28");
        assert_eq!(show("61", Date), "1900-03-01");
        assert_eq!(show("46383.75", Date), "2026-12-27");
        assert_eq!(show("46383.75", DateTime), "2026-12-27 18:00:00");
        assert_eq!(show("46383.75", Time), "2026-12-27 18:00:00");
        // One second to midnight, stored a hair too small.
        assert_eq!(show("0.999988425", Time), "23:59:59");
        assert_eq!(show("1.9999999999", DateTime), "1900-01-02");
        assert_eq!(show("1.5", Elapsed), "36:00:00");
        // No date: Excel shows ####, here the number says more.
        assert_eq!(show("-1", Date), "-1");
        assert_eq!(show("1e9", Date), "1000000000");
        assert_eq!(show_number("0", Date, true), "1904-01-01");
        assert_eq!(show_number("44921", Date, true), "2026-12-27");
    }

    // Guards numbers against the way they are stored: 17 digits, or an
    // exponent. Long whole numbers stay digit for digit, or data protection
    // would not see a card number in them.
    #[test]
    fn numbers_read_as_people_see_them() {
        for (stored, shown) in [
            ("0", "0"),
            ("-12", "-12"),
            ("0.10000000000000001", "0.1"),
            ("1234.5600000000001", "1234.56"),
            ("1E3", "1000"),
            ("4111111111111111", "4111111111111111"),
            ("4.111111111111111E15", "4111111111111111"),
            ("12345678901234567890", "12345678901234567890"),
            ("1.5E+300", "1.5e300"),
            ("2.5E-9", "2.5e-9"),
            ("nonsense", "nonsense"),
        ] {
            assert_eq!(show_number(stored, NumberKind::Number, false), shown);
        }
    }

    #[test]
    fn a_cell_reference_names_its_column() {
        assert_eq!(column_of(b"A1"), Some(0));
        assert_eq!(column_of(b"aa10"), Some(26));
        assert_eq!(column_of(b"XFD1048576"), Some(16_383));
        assert_eq!(column_of(b"7"), None);
        assert_eq!(column_of(&[b'Z'; 40]), None);
    }

    #[test]
    fn a_relationship_target_is_a_part_of_the_zip() {
        assert_eq!(
            part_path("worksheets/sheet1.xml"),
            "xl/worksheets/sheet1.xml"
        );
        assert_eq!(part_path("/xl/a.xml"), "xl/a.xml");
        assert_eq!(part_path("../b/./c.xml"), "b/c.xml");
    }

    // Guards memory against a workbook whose string table is huge: what fits
    // is kept, and a cell that needs more is not passed over in silence.
    #[test]
    fn a_huge_string_table_is_cut_and_missed() {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file(SHARED_STRINGS, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(format!("<sst>{}</sst>", "<si><t>word</t></si>".repeat(1000)).as_bytes())
            .unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let mut package = Package::open(&bytes).unwrap();
        let table = SharedStrings::read(&mut package, 80);
        assert_eq!(table.ends.len(), 10);
        assert_eq!(table.get(9), Some("word"));
        assert_eq!(table.get(10), None);
    }
}
