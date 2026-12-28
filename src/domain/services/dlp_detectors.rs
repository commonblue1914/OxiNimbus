//! The built-in DLP detectors, and a policy compiled for checking text
//! (M3 phase D).
//!
//! A detector counts matches in a file's extracted text. Only counts leave
//! this module: the matched values themselves are never returned, stored
//! or logged, so finding card numbers does not make a second copy of them.
//!
//! Matching uses the `regex` crate, whose matching time is linear in the
//! text whatever the pattern (no back-tracking), so an administrator's
//! pattern cannot stall the worker. Patterns are also compiled with a size
//! limit.
//!
//! The text comes with its lines and, from a spreadsheet, a tab between the
//! cells. A phrase or a number may be spread over two lines or two cells,
//! so every rule looks at the text on one line. There a card number in a
//! cell also runs into the number in the next one and is no card number any
//! more, so the number detectors look at the lines and cells apart as well,
//! and the higher count stands.
//!
//! Design: `docs/architecture/data-loss-prevention.md`.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::{Regex, RegexBuilder};

use crate::common::text::on_one_line;
use crate::domain::entities::dlp::{ContentStatus, DlpDetector, DlpPolicyDocument, PolicyInvalid};

/// Matches are counted up to this many per rule; a count at the cap reads
/// "at least".
pub const MAX_COUNTED_MATCHES: u32 = 1000;

/// Compiled-program size limit for an administrator's pattern or keyword
/// list.
const REGEX_SIZE_LIMIT: usize = 4 << 20;

/// 13 to 19 digits, each optionally followed by one space or dash.
static CARD_CANDIDATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:\d[ -]?){12,18}\d\b").expect("card regex"));

/// Country code, check digits, then 11 to 30 letters or digits with
/// optional single spaces (the printed form groups by four).
static IBAN_CANDIDATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[A-Z]{2}[0-9]{2}(?: ?[A-Z0-9]){11,30}\b").expect("iban regex"));

/// `123-45-6789` or `123 45 6789`; the separators must agree (checked in
/// code: the regex crate has no back-references).
static SSN_CANDIDATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b([0-9]{3})([- ])([0-9]{2})([- ])([0-9]{4})\b").expect("ssn regex")
});

/// Luhn (mod 10) check over digit values.
pub fn luhn_valid(digits: &[u8]) -> bool {
    if digits.is_empty() {
        return false;
    }
    let mut sum = 0u32;
    for (i, &d) in digits.iter().rev().enumerate() {
        let mut v = u32::from(d);
        if i % 2 == 1 {
            v *= 2;
            if v > 9 {
                v -= 9;
            }
        }
        sum += v;
    }
    sum.is_multiple_of(10)
}

/// Whether the number starts like a card of a network that issues that
/// length (Visa, Mastercard, American Express, Discover, JCB, Diners Club,
/// UnionPay). Cuts the false positives Luhn alone lets through (one random
/// number in ten passes Luhn).
fn known_card_network(d: &[u8]) -> bool {
    let n = d.len();
    let prefix = |k: usize| -> u32 {
        d[..k.min(n)]
            .iter()
            .fold(0, |acc, &x| acc * 10 + u32::from(x))
    };
    let (p2, p3, p4, p6) = (prefix(2), prefix(3), prefix(4), prefix(6));
    let visa = d[0] == 4 && matches!(n, 13 | 16 | 19);
    let mastercard = n == 16 && ((51..=55).contains(&p2) || (2221..=2720).contains(&p4));
    let amex = n == 15 && (p2 == 34 || p2 == 37);
    let discover = (16..=19).contains(&n)
        && (p4 == 6011
            || p2 == 65
            || (644..=649).contains(&p3)
            || (622_126..=622_925).contains(&p6));
    let jcb = (16..=19).contains(&n) && (3528..=3589).contains(&p4);
    let diners = (n == 14 && ((300..=305).contains(&p3) || p2 == 36 || p2 == 38))
        || (n == 16 && (p2 == 36 || p2 == 38 || (300..=305).contains(&p3)));
    let unionpay = (16..=19).contains(&n) && p2 == 62;
    visa || mastercard || amex || discover || jcb || diners || unionpay
}

/// Count payment card numbers in `text`.
pub fn count_card_numbers(text: &str, cap: u32) -> u32 {
    let mut count = 0;
    for m in CARD_CANDIDATE.find_iter(text) {
        let digits: Vec<u8> = m
            .as_str()
            .bytes()
            .filter(u8::is_ascii_digit)
            .map(|b| b - b'0')
            .collect();
        if (13..=19).contains(&digits.len()) && luhn_valid(&digits) && known_card_network(&digits) {
            count += 1;
            if count >= cap {
                break;
            }
        }
    }
    count
}

/// IBAN length per country (ISO 13616 registry).
fn iban_length(country: &str) -> Option<usize> {
    Some(match country {
        "NO" => 15,
        "BE" => 16,
        "DK" | "FI" | "FK" | "FO" | "GL" | "NL" | "SD" => 18,
        "MK" | "SI" => 19,
        "AT" | "BA" | "EE" | "KZ" | "LT" | "LU" | "MN" | "XK" => 20,
        "CH" | "HR" | "LI" | "LV" => 21,
        "BG" | "BH" | "CR" | "DE" | "GB" | "GE" | "IE" | "ME" | "RS" | "VA" => 22,
        "AE" | "GI" | "IL" | "IQ" | "OM" | "SO" | "TL" => 23,
        "AD" | "CZ" | "ES" | "MD" | "PK" | "RO" | "SA" | "SE" | "SK" | "TN" | "VG" => 24,
        "LY" | "PT" | "ST" => 25,
        "IS" | "TR" => 26,
        "BI" | "DJ" | "FR" | "GR" | "IT" | "MC" | "MR" | "SM" => 27,
        "AL" | "AZ" | "BY" | "CY" | "DO" | "GT" | "HN" | "HU" | "LB" | "NI" | "PL" | "SV" => 28,
        "BR" | "EG" | "PS" | "QA" | "UA" => 29,
        "JO" | "KW" | "MU" | "YE" => 30,
        "MT" | "SC" => 31,
        "LC" => 32,
        "RU" => 33,
        _ => return None,
    })
}

/// ISO 13616 check: move the first four characters to the end, read
/// letters as 10..35, and the number mod 97 must be 1.
pub fn iban_valid(compact: &str) -> bool {
    let bytes = compact.as_bytes();
    if bytes.len() < 5 || iban_length(&compact[..2]) != Some(bytes.len()) {
        return false;
    }
    let mut rem: u32 = 0;
    for &b in bytes[4..].iter().chain(&bytes[..4]) {
        let v = match b {
            b'0'..=b'9' => u32::from(b - b'0'),
            b'A'..=b'Z' => u32::from(b - b'A') + 10,
            _ => return false,
        };
        rem = if v >= 10 {
            (rem * 100 + v) % 97
        } else {
            (rem * 10 + v) % 97
        };
    }
    rem == 1
}

/// Count IBANs in `text`. A candidate longer than its country's length
/// (an IBAN followed by more capitals, as in "… 00 BIC COBADEFF") is
/// checked on its first `length` characters.
pub fn count_ibans(text: &str, cap: u32) -> u32 {
    let mut count = 0;
    for m in IBAN_CANDIDATE.find_iter(text) {
        let compact: String = m.as_str().chars().filter(|c| *c != ' ').collect();
        let Some(len) = iban_length(&compact[..2]) else {
            continue;
        };
        if compact.len() >= len && iban_valid(&compact[..len]) {
            count += 1;
            if count >= cap {
                break;
            }
        }
    }
    count
}

/// Count US social security numbers in `text`, written with dashes or
/// spaces. Numbers the SSA never issues are skipped: area 000, 666 or
/// 900-999, group 00, serial 0000, and the two that were printed in
/// advertising (078-05-1120, 219-09-9999).
pub fn count_us_ssns(text: &str, cap: u32) -> u32 {
    let mut count = 0;
    for c in SSN_CANDIDATE.captures_iter(text) {
        if c[2] != c[4] {
            continue;
        }
        let (area, group, serial) = (&c[1], &c[3], &c[5]);
        let area_n: u32 = area.parse().unwrap_or(0);
        if area_n == 0 || area_n == 666 || area_n >= 900 || group == "00" || serial == "0000" {
            continue;
        }
        if (area, group, serial) == ("078", "05", "1120")
            || (area, group, serial) == ("219", "09", "9999")
        {
            continue;
        }
        count += 1;
        if count >= cap {
            break;
        }
    }
    count
}

/// One regex matching any of `keywords` as a whole word, ignoring case. A
/// side of a keyword that is not a word character (`C++`, `#tag`) gets no
/// word boundary there, which it could never satisfy.
fn keyword_regex(keywords: &[String]) -> Result<Regex, regex::Error> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let alternatives: Vec<String> = keywords
        .iter()
        .map(|k| k.trim())
        .filter(|k| !k.is_empty())
        .map(|k| {
            let left = if k.chars().next().is_some_and(is_word) {
                r"\b"
            } else {
                ""
            };
            let right = if k.chars().last().is_some_and(is_word) {
                r"\b"
            } else {
                ""
            };
            format!("{left}{}{right}", regex::escape(k))
        })
        .collect();
    RegexBuilder::new(&format!("(?:{})", alternatives.join("|")))
        .case_insensitive(true)
        .size_limit(REGEX_SIZE_LIMIT)
        .build()
}

fn count_regex(re: &Regex, text: &str, cap: u32) -> u32 {
    let mut count = 0;
    for _ in re.find_iter(text) {
        count += 1;
        if count >= cap {
            break;
        }
    }
    count
}

enum Matcher {
    CardNumber,
    Iban,
    UsSsn,
    Regex(Regex),
}

struct CompiledRule {
    key: String,
    label: String,
    min_matches: u32,
    matcher: Matcher,
}

/// What the rules found in one text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evaluation {
    pub status: ContentStatus,
    /// The most sensitive label among the rules that matched.
    pub label: Option<String>,
    /// Matches per rule key, for every rule that reached its
    /// `min_matches`. Counts only.
    pub matches: BTreeMap<String, u32>,
    pub partial: bool,
}

/// A validated policy with its patterns compiled, for one policy version.
pub struct CompiledPolicy {
    pub document: DlpPolicyDocument,
    pub version: i64,
    rules: Vec<CompiledRule>,
}

impl std::fmt::Debug for CompiledPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompiledPolicy")
            .field("version", &self.version)
            .field("rules", &self.rules.len())
            .finish()
    }
}

impl CompiledPolicy {
    /// Validate and compile. A pattern the regex engine refuses (bad
    /// syntax, look-around, too large) is a refusal of the whole policy.
    pub fn compile(document: DlpPolicyDocument, version: i64) -> Result<Self, PolicyInvalid> {
        document.validate()?;
        let mut rules = Vec::with_capacity(document.rules.len());
        for rule in &document.rules {
            let matcher = match rule.detector {
                DlpDetector::CardNumber => Matcher::CardNumber,
                DlpDetector::Iban => Matcher::Iban,
                DlpDetector::UsSsn => Matcher::UsSsn,
                DlpDetector::Keyword => {
                    Matcher::Regex(keyword_regex(&rule.keywords).map_err(|e| {
                        PolicyInvalid(format!("rule '{}': keywords too large: {e}", rule.key))
                    })?)
                }
                DlpDetector::Pattern => {
                    let pattern = rule.pattern.as_deref().unwrap_or_default();
                    Matcher::Regex(
                        RegexBuilder::new(pattern)
                            .size_limit(REGEX_SIZE_LIMIT)
                            .build()
                            .map_err(|e| {
                                PolicyInvalid(format!(
                                    "rule '{}': pattern not accepted: {e}",
                                    rule.key
                                ))
                            })?,
                    )
                }
            };
            rules.push(CompiledRule {
                key: rule.key.clone(),
                label: rule.label.clone(),
                min_matches: rule.min_matches,
                matcher,
            });
        }
        Ok(Self {
            document,
            version,
            rules,
        })
    }

    /// Check one content. `text` is `None` when nothing could be read;
    /// `partial` when there is more in the file than `text`.
    pub fn evaluate(&self, text: Option<&str>, partial: bool) -> Evaluation {
        let Some(text) = text else {
            return Evaluation {
                status: ContentStatus::Unreadable,
                label: None,
                matches: BTreeMap::new(),
                partial: false,
            };
        };
        let line = on_one_line(text);
        let numbers = |count: fn(&str, u32) -> u32| {
            let joined = count(&line, MAX_COUNTED_MATCHES);
            if line == text {
                return joined;
            }
            joined.max(count(text, MAX_COUNTED_MATCHES))
        };
        let mut matches = BTreeMap::new();
        let mut label: Option<&str> = None;
        for rule in &self.rules {
            let n = match &rule.matcher {
                Matcher::CardNumber => numbers(count_card_numbers),
                Matcher::Iban => numbers(count_ibans),
                Matcher::UsSsn => numbers(count_us_ssns),
                Matcher::Regex(re) => count_regex(re, &line, MAX_COUNTED_MATCHES),
            };
            if n >= rule.min_matches {
                matches.insert(rule.key.clone(), n);
                label = self.document.higher(label, Some(rule.label.as_str()));
            }
        }
        Evaluation {
            status: if matches.is_empty() {
                ContentStatus::Clean
            } else {
                ContentStatus::Matched
            },
            label: label.map(str::to_string),
            matches,
            partial,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::entities::dlp::{DlpLabel, DlpRule, UnreadablePolicy};

    // Synthetic test numbers only: card numbers from the networks' public
    // test ranges, IBANs from the ISO 13616 examples, SSNs in unissued-
    // looking but valid-format ranges.

    #[test]
    fn luhn_accepts_test_cards_and_refuses_a_changed_digit() {
        let digits = |s: &str| -> Vec<u8> { s.bytes().map(|b| b - b'0').collect() };
        assert!(luhn_valid(&digits("4111111111111111")));
        assert!(luhn_valid(&digits("378282246310005")));
        assert!(!luhn_valid(&digits("4111111111111112")));
    }

    #[test]
    fn card_numbers_are_found_in_their_usual_spellings() {
        assert_eq!(
            count_card_numbers("card 4111 1111 1111 1111 exp 12/29", 10),
            1
        );
        assert_eq!(count_card_numbers("4111-1111-1111-1111", 10), 1);
        assert_eq!(count_card_numbers("visa:4111111111111111.", 10), 1);
        assert_eq!(count_card_numbers("amex 3782 822463 10005", 10), 1);
        assert_eq!(
            count_card_numbers("mc 5555555555554444 and 5105105105105100", 10),
            2
        );
    }

    /// One random number in ten passes Luhn: the network prefix and the
    /// length cut most of the rest.
    #[test]
    fn numbers_that_are_not_cards_are_not_counted() {
        // Fails Luhn.
        assert_eq!(count_card_numbers("4111 1111 1111 1112", 10), 0);
        // Passes Luhn, no network starts with 0.
        assert_eq!(count_card_numbers("0000 0000 0000 0000", 10), 0);
        // Order numbers, phone numbers, dates: too short.
        assert_eq!(
            count_card_numbers("order 2026-12-22 +1 555 123 4567", 10),
            0
        );
        // A longer run of digits is not a card number.
        assert_eq!(count_card_numbers("41111111111111111111111", 10), 0);
        // Glued to letters: part of a word, not a number.
        assert_eq!(count_card_numbers("x4111111111111111y", 10), 0);
    }

    #[test]
    fn counting_stops_at_the_cap() {
        let text = "4111111111111111 ".repeat(50);
        assert_eq!(count_card_numbers(&text, 5), 5);
    }

    #[test]
    fn ibans_are_found_printed_and_compact() {
        assert_eq!(
            count_ibans("Pay to DE89 3704 0044 0532 0130 00 today", 10),
            1
        );
        assert_eq!(count_ibans("GB82WEST12345698765432", 10), 1);
        assert_eq!(
            count_ibans("IBAN: FR14 2004 1010 0505 0001 3M02 606", 10),
            1
        );
        // Followed by more capitals, as on an invoice.
        assert_eq!(
            count_ibans("DE89 3704 0044 0532 0130 00 BIC COBADEFF", 10),
            1
        );
    }

    #[test]
    fn strings_that_only_look_like_ibans_are_not_counted() {
        // Wrong check digits.
        assert_eq!(count_ibans("DE88 3704 0044 0532 0130 00", 10), 0);
        // Unknown country.
        assert_eq!(count_ibans("ZZ89 3704 0044 0532 0130 00", 10), 0);
        // Too short for its country.
        assert_eq!(count_ibans("DE89 3704 0044 0532", 10), 0);
    }

    #[test]
    fn ssns_need_matching_separators_and_an_issued_range() {
        assert_eq!(count_us_ssns("SSN 536-22-1234", 10), 1);
        assert_eq!(count_us_ssns("SSN 536 22 1234", 10), 1);
        assert_eq!(count_us_ssns("536-22 1234", 10), 0);
        assert_eq!(count_us_ssns("000-22-1234 666-22-1234 912-22-1234", 10), 0);
        assert_eq!(count_us_ssns("536-00-1234 536-22-0000", 10), 0);
        assert_eq!(count_us_ssns("078-05-1120", 10), 0);
        // Unformatted nine digits are not counted (too many false positives).
        assert_eq!(count_us_ssns("536221234", 10), 0);
    }

    fn policy_with(rules: Vec<DlpRule>) -> DlpPolicyDocument {
        DlpPolicyDocument {
            unreadable: UnreadablePolicy::Block,
            labels: vec![
                DlpLabel {
                    key: "internal".into(),
                    name: "Internal".into(),
                    blocks_external: false,
                },
                DlpLabel {
                    key: "secret".into(),
                    name: "Secret".into(),
                    blocks_external: true,
                },
            ],
            rules,
        }
    }

    fn rule(key: &str, detector: DlpDetector, label: &str) -> DlpRule {
        DlpRule {
            key: key.into(),
            name: key.into(),
            detector,
            keywords: vec![],
            pattern: None,
            min_matches: 1,
            label: label.into(),
        }
    }

    #[test]
    fn keywords_match_whole_words_ignoring_case() {
        let mut r = rule("falcon", DlpDetector::Keyword, "secret");
        r.keywords = vec!["Project Falcon".into(), "C++".into()];
        let p = CompiledPolicy::compile(policy_with(vec![r]), 1).unwrap();
        assert_eq!(
            p.evaluate(Some("notes on project falcon."), false).status,
            ContentStatus::Matched
        );
        assert_eq!(
            p.evaluate(Some("we use C++ here"), false).status,
            ContentStatus::Matched
        );
        assert_eq!(
            p.evaluate(Some("projectfalcon"), false).status,
            ContentStatus::Clean
        );
        assert_eq!(
            p.evaluate(Some("Project Falconry"), false).status,
            ContentStatus::Clean
        );
    }

    #[test]
    fn a_pattern_rule_counts_and_respects_min_matches() {
        let mut r = rule("emp", DlpDetector::Pattern, "internal");
        r.pattern = Some(r"EMP-\d{6}".into());
        r.min_matches = 2;
        let p = CompiledPolicy::compile(policy_with(vec![r]), 1).unwrap();
        assert_eq!(
            p.evaluate(Some("EMP-123456"), false).status,
            ContentStatus::Clean
        );
        let e = p.evaluate(Some("EMP-123456 EMP-654321"), false);
        assert_eq!(e.status, ContentStatus::Matched);
        assert_eq!(e.matches.get("emp"), Some(&2));
        assert_eq!(e.label.as_deref(), Some("internal"));
    }

    #[test]
    fn a_pattern_the_engine_refuses_refuses_the_policy() {
        let mut r = rule("bad", DlpDetector::Pattern, "internal");
        r.pattern = Some("(unclosed".into());
        assert!(CompiledPolicy::compile(policy_with(vec![r.clone()]), 1).is_err());
        // Look-around is not supported (and would break linear time).
        r.pattern = Some("a(?=b)".into());
        assert!(CompiledPolicy::compile(policy_with(vec![r]), 1).is_err());
    }

    #[test]
    fn the_most_sensitive_label_wins_and_only_counts_are_kept() {
        let mut kw = rule("kw", DlpDetector::Keyword, "internal");
        kw.keywords = vec!["budget".into()];
        let cards = rule("cards", DlpDetector::CardNumber, "secret");
        let p = CompiledPolicy::compile(policy_with(vec![kw, cards]), 7).unwrap();
        let e = p.evaluate(Some("budget: card 4111 1111 1111 1111"), false);
        assert_eq!(e.label.as_deref(), Some("secret"));
        assert_eq!(e.matches.len(), 2);
        // The stored evaluation names rules and counts, never the number.
        let shown = format!("{e:?}");
        assert!(!shown.contains("4111"), "{shown}");
    }

    // Guards matching against how the text is laid out: a phrase or number
    // over a line break, or over two cells, is found like one on one line.
    #[test]
    fn a_line_break_or_a_cell_border_hides_nothing() {
        let mut falcon = rule("falcon", DlpDetector::Keyword, "secret");
        falcon.keywords = vec!["Project Falcon".into()];
        let mut employee = rule("employee", DlpDetector::Pattern, "internal");
        employee.pattern = Some(r"^Staff: EMP \d{6}.*end$".into());
        let p = CompiledPolicy::compile(
            policy_with(vec![
                falcon,
                employee,
                rule("cards", DlpDetector::CardNumber, "secret"),
                rule("ibans", DlpDetector::Iban, "secret"),
                rule("ssns", DlpDetector::UsSsn, "secret"),
            ]),
            1,
        )
        .unwrap();
        let text = "Staff: EMP 123456 Project Falcon 4111 1111 1111 1111 \
                    IBAN DE89 3704 0044 0532 0130 00 SSN 536 22 1234 end";
        let on_one_line = p.evaluate(Some(text), false);
        assert_eq!(on_one_line.matches.len(), 5);
        for gap in ["\n", "\t", "\t\t"] {
            assert_eq!(
                p.evaluate(Some(&text.replace(' ', gap)), false),
                on_one_line
            );
        }
    }

    // Guards numbers in a spreadsheet: read on one line, the amount in the
    // next cell becomes part of the card number, which then is none.
    #[test]
    fn a_number_in_its_own_cell_is_found_next_to_other_numbers() {
        let p = CompiledPolicy::compile(
            policy_with(vec![
                rule("cards", DlpDetector::CardNumber, "secret"),
                rule("ibans", DlpDetector::Iban, "secret"),
                rule("ssns", DlpDetector::UsSsn, "secret"),
            ]),
            1,
        )
        .unwrap();
        let e = p.evaluate(
            Some("17\t4111111111111111\t250\nAB12\tDE89370400440532013000\t5\n7\t536-22-1234\t9"),
            false,
        );
        assert_eq!(e.matches.get("cards"), Some(&1));
        assert_eq!(e.matches.get("ibans"), Some(&1));
        assert_eq!(e.matches.get("ssns"), Some(&1));
    }

    #[test]
    fn no_text_is_unreadable_and_partial_is_carried() {
        let p = CompiledPolicy::compile(policy_with(vec![]), 1).unwrap();
        assert_eq!(p.evaluate(None, false).status, ContentStatus::Unreadable);
        let e = p.evaluate(Some("hello"), true);
        assert_eq!(e.status, ContentStatus::Clean);
        assert!(e.partial);
    }
}
