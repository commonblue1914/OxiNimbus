//! An organization's data protection (DLP) policy, and the decision it
//! makes about one file (M3 phase D).
//!
//! The policy is the organization's own: an ordered list of sensitivity
//! **labels** (least to most sensitive), **rules** that look for sensitive
//! content in a file's extracted text and apply a label when they match,
//! and what to do with files whose text cannot be read. A label may keep a
//! file inside the organization (`blocks_external`).
//!
//! "Outside the organization" means exactly two audiences: a visitor of a
//! public link, and an external user (a guest invited by email). Members
//! of the organization are never affected.
//!
//! Everything here is pure: [`DlpPolicyDocument::validate`] checks what an
//! administrator sends, and [`decide_egress`] turns what is known about a
//! file into allow or a reason to refuse. Failing closed is decided here,
//! once: a file whose content was never checked under the current policy
//! version is refused, never allowed.
//!
//! Design: `docs/architecture/data-loss-prevention.md`.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// At most this many labels in a policy.
pub const MAX_LABELS: usize = 50;
/// At most this many rules in a policy.
pub const MAX_RULES: usize = 100;
/// At most this many words or phrases in one keyword rule.
pub const MAX_KEYWORDS: usize = 200;
/// Longest word or phrase in a keyword rule, in characters.
pub const MAX_KEYWORD_CHARS: usize = 100;
/// Longest pattern in a pattern rule, in characters.
pub const MAX_PATTERN_CHARS: usize = 500;
/// Longest display name of a label or rule, in characters.
pub const MAX_NAME_CHARS: usize = 100;
/// Highest `min_matches` a rule may ask for.
pub const MAX_MIN_MATCHES: u32 = 1000;

/// What happens to a file DLP cannot read (a picture without OCR, a
/// video, an archive, an encrypted file, a file over the extraction size
/// limit, or text cut at the extraction cap).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UnreadablePolicy {
    /// It may not leave the organization: what was not read was not
    /// checked. The default.
    #[default]
    Block,
    /// It may leave, unless a label keeps it in.
    Allow,
}

impl UnreadablePolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Block => "block",
            Self::Allow => "allow",
        }
    }
}

/// A sensitivity label.
///
/// Unknown fields are refused, here and in the rule and the policy: a
/// misspelt `blocks_external` silently ignored would be a label that keeps
/// nothing in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DlpLabel {
    /// Stable identifier: lowercase letters, digits, `-` and `_`, 1 to 64
    /// characters. Files carry the key, so a label that is still on a file
    /// cannot be removed.
    pub key: String,
    /// What people see.
    pub name: String,
    /// Files with this label may not leave the organization: no public
    /// link, no external user.
    #[serde(default)]
    pub blocks_external: bool,
}

/// What a rule looks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DlpDetector {
    /// Payment card numbers: 13 to 19 digits, optionally grouped with
    /// spaces or dashes, with a valid Luhn check digit and a known card
    /// network prefix.
    CardNumber,
    /// International bank account numbers: the country's length and a
    /// valid ISO 13616 (mod-97) check.
    Iban,
    /// US social security numbers written `123-45-6789` or `123 45 6789`,
    /// excluding numbers the SSA never issues.
    UsSsn,
    /// Any of `keywords`, as whole words, ignoring case.
    Keyword,
    /// A regular expression (`pattern`, Rust `regex` syntax: no
    /// look-around or back-references, so matching time stays linear).
    Pattern,
}

impl DlpDetector {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CardNumber => "card_number",
            Self::Iban => "iban",
            Self::UsSsn => "us_ssn",
            Self::Keyword => "keyword",
            Self::Pattern => "pattern",
        }
    }
}

fn one() -> u32 {
    1
}

/// A rule: when its detector finds at least `min_matches` matches in a
/// file's text, the file gets `label`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DlpRule {
    /// Stable identifier, same form as a label key.
    pub key: String,
    /// What administrators see.
    pub name: String,
    pub detector: DlpDetector,
    /// Words or phrases, for `keyword`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    /// The regular expression, for `pattern`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    /// How many matches it takes. Default 1.
    #[serde(default = "one")]
    pub min_matches: u32,
    /// The key of the label a match applies.
    pub label: String,
}

/// An organization's policy, as administrators read and write it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DlpPolicyDocument {
    #[serde(default)]
    pub unreadable: UnreadablePolicy,
    /// Least to most sensitive. The order decides which label wins when
    /// several apply.
    #[serde(default)]
    pub labels: Vec<DlpLabel>,
    #[serde(default)]
    pub rules: Vec<DlpRule>,
}

/// Why a policy was refused, for the administrator who sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyInvalid(pub String);

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 64
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

fn valid_name(name: &str) -> bool {
    let trimmed = name.trim();
    !trimmed.is_empty() && trimmed.chars().count() <= MAX_NAME_CHARS
}

impl DlpPolicyDocument {
    /// Check everything that does not need the regex engine. Patterns are
    /// compiled (with size limits) by `dlp_detectors::CompiledPolicy`,
    /// which the service runs right after this.
    pub fn validate(&self) -> Result<(), PolicyInvalid> {
        let bad = |m: String| Err(PolicyInvalid(m));
        if self.labels.len() > MAX_LABELS {
            return bad(format!("at most {MAX_LABELS} labels"));
        }
        if self.rules.len() > MAX_RULES {
            return bad(format!("at most {MAX_RULES} rules"));
        }
        let mut label_keys = std::collections::HashSet::new();
        for label in &self.labels {
            if !valid_key(&label.key) {
                return bad(format!(
                    "label key '{}': use 1 to 64 lowercase letters, digits, '-' or '_'",
                    label.key
                ));
            }
            if !label_keys.insert(label.key.as_str()) {
                return bad(format!("label key '{}' is used twice", label.key));
            }
            if !valid_name(&label.name) {
                return bad(format!(
                    "label '{}': the name must have 1 to {MAX_NAME_CHARS} characters",
                    label.key
                ));
            }
        }
        let mut rule_keys = std::collections::HashSet::new();
        for rule in &self.rules {
            if !valid_key(&rule.key) {
                return bad(format!(
                    "rule key '{}': use 1 to 64 lowercase letters, digits, '-' or '_'",
                    rule.key
                ));
            }
            if !rule_keys.insert(rule.key.as_str()) {
                return bad(format!("rule key '{}' is used twice", rule.key));
            }
            if !valid_name(&rule.name) {
                return bad(format!(
                    "rule '{}': the name must have 1 to {MAX_NAME_CHARS} characters",
                    rule.key
                ));
            }
            if !label_keys.contains(rule.label.as_str()) {
                return bad(format!(
                    "rule '{}' applies label '{}', which the policy does not have",
                    rule.key, rule.label
                ));
            }
            if rule.min_matches == 0 || rule.min_matches > MAX_MIN_MATCHES {
                return bad(format!(
                    "rule '{}': min_matches must be 1 to {MAX_MIN_MATCHES}",
                    rule.key
                ));
            }
            match rule.detector {
                DlpDetector::Keyword => {
                    if rule.pattern.is_some() {
                        return bad(format!(
                            "rule '{}': a keyword rule has no pattern",
                            rule.key
                        ));
                    }
                    if rule.keywords.is_empty() || rule.keywords.len() > MAX_KEYWORDS {
                        return bad(format!(
                            "rule '{}': a keyword rule needs 1 to {MAX_KEYWORDS} keywords",
                            rule.key
                        ));
                    }
                    for word in &rule.keywords {
                        let trimmed = word.trim();
                        if trimmed.is_empty() || trimmed.chars().count() > MAX_KEYWORD_CHARS {
                            return bad(format!(
                                "rule '{}': each keyword must have 1 to {MAX_KEYWORD_CHARS} characters",
                                rule.key
                            ));
                        }
                    }
                }
                DlpDetector::Pattern => {
                    if !rule.keywords.is_empty() {
                        return bad(format!(
                            "rule '{}': a pattern rule has no keywords",
                            rule.key
                        ));
                    }
                    match rule.pattern.as_deref() {
                        Some(p) if !p.is_empty() && p.chars().count() <= MAX_PATTERN_CHARS => {}
                        _ => {
                            return bad(format!(
                                "rule '{}': a pattern rule needs a pattern of 1 to {MAX_PATTERN_CHARS} characters",
                                rule.key
                            ));
                        }
                    }
                }
                DlpDetector::CardNumber | DlpDetector::Iban | DlpDetector::UsSsn => {
                    if !rule.keywords.is_empty() || rule.pattern.is_some() {
                        return bad(format!(
                            "rule '{}': a {} rule takes no keywords or pattern",
                            rule.key,
                            rule.detector.as_str()
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// Position of a label in the sensitivity order; `None` if unknown.
    pub fn rank(&self, key: &str) -> Option<usize> {
        self.labels.iter().position(|l| l.key == key)
    }

    pub fn label(&self, key: &str) -> Option<&DlpLabel> {
        self.labels.iter().find(|l| l.key == key)
    }

    /// The more sensitive of two labels (unknown keys rank lowest).
    pub fn higher<'a>(&self, a: Option<&'a str>, b: Option<&'a str>) -> Option<&'a str> {
        match (a, b) {
            (None, x) | (x, None) => x,
            (Some(a), Some(b)) => {
                if self.rank(b).unwrap_or(0) > self.rank(a).unwrap_or(0) {
                    Some(b)
                } else {
                    Some(a)
                }
            }
        }
    }
}

/// What the rules found in one content (one row of
/// `storage.dlp_content_verdicts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ContentStatus {
    /// Text read, nothing matched.
    Clean,
    /// Text read, at least one rule matched.
    Matched,
    /// No text could be read.
    Unreadable,
}

impl ContentStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::Matched => "matched",
            Self::Unreadable => "unreadable",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "clean" => Some(Self::Clean),
            "matched" => Some(Self::Matched),
            "unreadable" => Some(Self::Unreadable),
            _ => None,
        }
    }
}

/// A verdict as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentVerdict {
    pub policy_version: i64,
    pub status: ContentStatus,
    /// The most sensitive label the matching rules apply.
    pub label: Option<String>,
    /// The text stopped at the extraction cap.
    pub partial: bool,
}

/// A label a person put on a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManualLabel {
    pub label: String,
    /// Set by an administrator's review: the content it reviewed.
    pub reviewed_blob_hash: Option<String>,
}

/// Everything [`decide_egress`] needs to know about one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileProtectionFacts {
    pub blob_hash: String,
    pub manual: Option<ManualLabel>,
    pub verdict: Option<ContentVerdict>,
}

/// Why a file may not leave the organization. The `as_str` values are the
/// `reason` of the `dlp.denied` audit event: stable, never reworded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EgressRefusal {
    /// A rule matched its content and applied a label that keeps it in.
    MatchedRule,
    /// A person (or an administrator's review) put a label on it that
    /// keeps it in.
    Labelled,
    /// Its content has no verdict under the current policy version yet
    /// (new, changed, or the policy changed and the re-scan has not
    /// reached it).
    NotScanned,
    /// Its text could not be read, and the policy blocks such files.
    Unreadable,
    /// Its text was cut at the extraction cap, and the policy blocks
    /// what it could not read.
    PartlyRead,
    /// An older version of a file: versions have no verdict of their own.
    OldVersion,
    /// The policy is on but could not be consulted (database error, or
    /// content search is off so nothing produces verdicts).
    DlpUnavailable,
}

impl EgressRefusal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MatchedRule => "matched_rule",
            Self::Labelled => "labelled",
            Self::NotScanned => "not_scanned",
            Self::Unreadable => "unreadable",
            Self::PartlyRead => "partly_read",
            Self::OldVersion => "old_version",
            Self::DlpUnavailable => "dlp_unavailable",
        }
    }

    /// What the person who tried to share it is told.
    pub fn message(self) -> &'static str {
        match self {
            Self::MatchedRule => {
                "Your organization's data protection rules found sensitive content in this file, so it cannot be shared outside the organization."
            }
            Self::Labelled => "This file's sensitivity label keeps it inside your organization.",
            Self::NotScanned => {
                "This file has not been checked by your organization's data protection rules yet. Try again in a few minutes."
            }
            Self::Unreadable | Self::PartlyRead => {
                "Your organization's data protection rules could not read this file in full, so it cannot be shared outside the organization."
            }
            Self::OldVersion => {
                "Earlier versions of files cannot be shared outside your organization while data protection is on."
            }
            Self::DlpUnavailable => {
                "Your organization's data protection check is unavailable, so nothing can be shared outside the organization right now."
            }
        }
    }
}

/// May this file leave the organization under this policy?
///
/// In order:
/// 1. An administrator's review of exactly this content decides alone: its
///    label keeps the file in or lets it out, whatever the rules found.
/// 2. A person's label that keeps files in, keeps it in.
/// 3. No verdict for the current policy version: refused (fail closed).
/// 4. A rule matched and its label keeps files in: refused.
/// 5. Unreadable or partly read content: as the policy says.
/// 6. Otherwise it may leave.
pub fn decide_egress(
    policy: &DlpPolicyDocument,
    version: i64,
    facts: &FileProtectionFacts,
) -> Result<(), EgressRefusal> {
    let blocks = |key: &str| policy.label(key).is_some_and(|l| l.blocks_external);

    if let Some(manual) = &facts.manual {
        if manual.reviewed_blob_hash.as_deref() == Some(facts.blob_hash.as_str()) {
            return if blocks(&manual.label) {
                Err(EgressRefusal::Labelled)
            } else {
                Ok(())
            };
        }
        if blocks(&manual.label) {
            return Err(EgressRefusal::Labelled);
        }
    }

    let Some(verdict) = facts
        .verdict
        .as_ref()
        .filter(|v| v.policy_version == version)
    else {
        return Err(EgressRefusal::NotScanned);
    };
    if verdict.label.as_deref().is_some_and(blocks) {
        return Err(EgressRefusal::MatchedRule);
    }
    if policy.unreadable == UnreadablePolicy::Block {
        if verdict.status == ContentStatus::Unreadable {
            return Err(EgressRefusal::Unreadable);
        }
        if verdict.partial {
            return Err(EgressRefusal::PartlyRead);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> DlpPolicyDocument {
        DlpPolicyDocument {
            unreadable: UnreadablePolicy::Block,
            labels: vec![
                DlpLabel {
                    key: "public".into(),
                    name: "Public".into(),
                    blocks_external: false,
                },
                DlpLabel {
                    key: "confidential".into(),
                    name: "Confidential".into(),
                    blocks_external: true,
                },
            ],
            rules: vec![DlpRule {
                key: "cards".into(),
                name: "Payment cards".into(),
                detector: DlpDetector::CardNumber,
                keywords: vec![],
                pattern: None,
                min_matches: 1,
                label: "confidential".into(),
            }],
        }
    }

    fn verdict(status: ContentStatus, label: Option<&str>, partial: bool) -> ContentVerdict {
        ContentVerdict {
            policy_version: 3,
            status,
            label: label.map(str::to_string),
            partial,
        }
    }

    fn facts(
        manual: Option<(&str, Option<&str>)>,
        v: Option<ContentVerdict>,
    ) -> FileProtectionFacts {
        FileProtectionFacts {
            blob_hash: "h1".into(),
            manual: manual.map(|(label, reviewed)| ManualLabel {
                label: label.into(),
                reviewed_blob_hash: reviewed.map(str::to_string),
            }),
            verdict: v,
        }
    }

    #[test]
    fn a_clean_current_verdict_lets_the_file_out() {
        let f = facts(None, Some(verdict(ContentStatus::Clean, None, false)));
        assert_eq!(decide_egress(&policy(), 3, &f), Ok(()));
    }

    /// Fail closed: no verdict, or one from an older policy version, is
    /// never read as "nothing found".
    #[test]
    fn a_missing_or_stale_verdict_refuses() {
        assert_eq!(
            decide_egress(&policy(), 3, &facts(None, None)),
            Err(EgressRefusal::NotScanned)
        );
        let mut stale = verdict(ContentStatus::Clean, None, false);
        stale.policy_version = 2;
        assert_eq!(
            decide_egress(&policy(), 3, &facts(None, Some(stale))),
            Err(EgressRefusal::NotScanned)
        );
    }

    #[test]
    fn a_rule_label_that_blocks_refuses_and_one_that_does_not_lets_out() {
        let f = facts(
            None,
            Some(verdict(ContentStatus::Matched, Some("confidential"), false)),
        );
        assert_eq!(
            decide_egress(&policy(), 3, &f),
            Err(EgressRefusal::MatchedRule)
        );
        let f = facts(
            None,
            Some(verdict(ContentStatus::Matched, Some("public"), false)),
        );
        assert_eq!(decide_egress(&policy(), 3, &f), Ok(()));
    }

    #[test]
    fn unreadable_and_partly_read_content_follow_the_switch() {
        let unreadable = facts(None, Some(verdict(ContentStatus::Unreadable, None, false)));
        let partial = facts(None, Some(verdict(ContentStatus::Clean, None, true)));
        assert_eq!(
            decide_egress(&policy(), 3, &unreadable),
            Err(EgressRefusal::Unreadable)
        );
        assert_eq!(
            decide_egress(&policy(), 3, &partial),
            Err(EgressRefusal::PartlyRead)
        );
        let mut allow = policy();
        allow.unreadable = UnreadablePolicy::Allow;
        assert_eq!(decide_egress(&allow, 3, &unreadable), Ok(()));
        assert_eq!(decide_egress(&allow, 3, &partial), Ok(()));
    }

    /// A person's blocking label wins over a clean verdict, and also
    /// refuses before the content was ever scanned.
    #[test]
    fn a_manual_blocking_label_refuses_whatever_the_content() {
        let f = facts(
            Some(("confidential", None)),
            Some(verdict(ContentStatus::Clean, None, false)),
        );
        assert_eq!(
            decide_egress(&policy(), 3, &f),
            Err(EgressRefusal::Labelled)
        );
        let f = facts(Some(("confidential", None)), None);
        assert_eq!(
            decide_egress(&policy(), 3, &f),
            Err(EgressRefusal::Labelled)
        );
    }

    /// A person's NON-blocking label does not lower what the rules found.
    #[test]
    fn a_manual_label_cannot_lower_what_a_rule_found() {
        let f = facts(
            Some(("public", None)),
            Some(verdict(ContentStatus::Matched, Some("confidential"), false)),
        );
        assert_eq!(
            decide_egress(&policy(), 3, &f),
            Err(EgressRefusal::MatchedRule)
        );
    }

    /// An administrator's review of exactly this content decides alone —
    /// and stops applying once the content changes.
    #[test]
    fn a_review_decides_only_for_the_content_it_reviewed() {
        let reviewed_clear = facts(
            Some(("public", Some("h1"))),
            Some(verdict(ContentStatus::Matched, Some("confidential"), false)),
        );
        assert_eq!(decide_egress(&policy(), 3, &reviewed_clear), Ok(()));
        // Not scanned at all, still cleared by the review.
        let unscanned = facts(Some(("public", Some("h1"))), None);
        assert_eq!(decide_egress(&policy(), 3, &unscanned), Ok(()));
        // The file was edited since: the review no longer applies.
        let edited = facts(
            Some(("public", Some("h0"))),
            Some(verdict(ContentStatus::Matched, Some("confidential"), false)),
        );
        assert_eq!(
            decide_egress(&policy(), 3, &edited),
            Err(EgressRefusal::MatchedRule)
        );
        // A review that applies a blocking label keeps the file in.
        let reviewed_block = facts(
            Some(("confidential", Some("h1"))),
            Some(verdict(ContentStatus::Clean, None, false)),
        );
        assert_eq!(
            decide_egress(&policy(), 3, &reviewed_block),
            Err(EgressRefusal::Labelled)
        );
    }

    #[test]
    fn the_default_document_blocks_unreadable_files() {
        let doc: DlpPolicyDocument = serde_json::from_str("{}").unwrap();
        assert_eq!(doc.unreadable, UnreadablePolicy::Block);
        assert!(doc.validate().is_ok());
    }

    #[test]
    fn validation_refuses_what_would_not_work() {
        let ok = policy();
        assert!(ok.validate().is_ok());

        let mut p = policy();
        p.labels[1].key = "Confidential".into();
        assert!(p.validate().is_err(), "uppercase key");

        let mut p = policy();
        p.labels.push(p.labels[0].clone());
        assert!(p.validate().is_err(), "duplicate label key");

        let mut p = policy();
        p.rules[0].label = "secret".into();
        assert!(p.validate().is_err(), "unknown label");

        let mut p = policy();
        p.rules[0].min_matches = 0;
        assert!(p.validate().is_err(), "min_matches 0");

        let mut p = policy();
        p.rules[0].detector = DlpDetector::Keyword;
        assert!(p.validate().is_err(), "keyword rule without keywords");
        p.rules[0].keywords = vec!["  ".into()];
        assert!(p.validate().is_err(), "blank keyword");
        p.rules[0].keywords = vec!["Project Falcon".into()];
        assert!(p.validate().is_ok());

        let mut p = policy();
        p.rules[0].detector = DlpDetector::Pattern;
        assert!(p.validate().is_err(), "pattern rule without pattern");
        p.rules[0].pattern = Some("x".repeat(MAX_PATTERN_CHARS + 1));
        assert!(p.validate().is_err(), "pattern too long");

        let mut p = policy();
        p.rules[0].pattern = Some("x".into());
        assert!(p.validate().is_err(), "card rule with a pattern");

        let mut p = policy();
        p.labels[0].name = " ".into();
        assert!(p.validate().is_err(), "blank name");
    }

    /// A typo in a field that keeps files in must not be read as "keeps
    /// nothing in".
    #[test]
    fn unknown_fields_are_refused() {
        let typo = r#"{"labels":[{"key":"c","name":"C","blocks_externa1":true}]}"#;
        assert!(serde_json::from_str::<DlpPolicyDocument>(typo).is_err());
        let rule_typo = r#"{"labels":[{"key":"c","name":"C"}],
            "rules":[{"key":"r","name":"R","detector":"iban","label":"c","min_match":2}]}"#;
        assert!(serde_json::from_str::<DlpPolicyDocument>(rule_typo).is_err());
    }

    #[test]
    fn the_higher_label_follows_the_list_order() {
        let p = policy();
        assert_eq!(
            p.higher(Some("public"), Some("confidential")),
            Some("confidential")
        );
        assert_eq!(
            p.higher(Some("confidential"), Some("public")),
            Some("confidential")
        );
        assert_eq!(p.higher(None, Some("public")), Some("public"));
        assert_eq!(p.higher(None, None), None);
    }

    /// The audit `reason` values are a stable contract.
    #[test]
    fn refusal_reasons_are_stable() {
        let all = [
            (EgressRefusal::MatchedRule, "matched_rule"),
            (EgressRefusal::Labelled, "labelled"),
            (EgressRefusal::NotScanned, "not_scanned"),
            (EgressRefusal::Unreadable, "unreadable"),
            (EgressRefusal::PartlyRead, "partly_read"),
            (EgressRefusal::OldVersion, "old_version"),
            (EgressRefusal::DlpUnavailable, "dlp_unavailable"),
        ];
        for (r, s) in all {
            assert_eq!(r.as_str(), s);
        }
    }
}
