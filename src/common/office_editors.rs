//! The Office editors an operator approves, from the `OXICLOUD_WOPI_*`
//! settings.
//!
//! One editor needs only `OXICLOUD_WOPI_DISCOVERY_URL`. Several are named
//! in `OXICLOUD_WOPI_EDITORS=collabora,onlyoffice`, each with its own
//! `OXICLOUD_WOPI_EDITOR_<name>_<KEY>` settings ([`KEYS`]), in the manner
//! of `OXICLOUD_STORAGE_ENTRIES`. The order counts: the first one is the
//! default where an organization chose none.

use std::collections::{BTreeMap, BTreeSet};

use crate::application::ports::office_editor_ports::{EditorKind, EditorProfile, ProofPolicy};
use crate::common::config::is_valid_entry_name;

const LIST: &str = "OXICLOUD_WOPI_EDITORS";
const SINGLE: &str = "OXICLOUD_WOPI_DISCOVERY_URL";
const PREFIX: &str = "OXICLOUD_WOPI_EDITOR_";
/// How every setting about named editors starts.
const FAMILY: &str = "OXICLOUD_WOPI_EDITOR";

/// The id of an editor set up through [`SINGLE`] alone. Stored with locks
/// and organization settings, so it stays what it is.
const SINGLE_ID: &str = "default";

/// The settings of one named editor. In the TOML file they are the keys
/// of `[integrations.wopi.editor.<name>]`.
pub const KEYS: &[&str] = &[
    "CALLBACK_URL",
    "DISCOVERY_URL",
    "NAME",
    "PROOF",
    "PUBLIC_URL",
    "TYPE",
];

/// The variable behind one setting of one editor.
pub fn variable(editor: &str, key: &str) -> String {
    format!("{PREFIX}{editor}_{key}")
}

/// The editors `vars` (the process environment) describes, in the
/// operator's order.
///
/// # Errors
///
/// What the operator has to correct. The server does not start: an editor
/// that is quietly missing, or whose signatures are quietly not checked,
/// is worse.
pub fn parse(
    vars: impl IntoIterator<Item = (String, String)>,
) -> Result<Vec<EditorProfile>, String> {
    // Compose files pass settings nobody filled in as empty strings.
    let vars: BTreeMap<String, String> = vars
        .into_iter()
        .filter(|(name, _)| name.starts_with("OXICLOUD_WOPI_"))
        .map(|(name, value)| (name, value.trim().to_owned()))
        .filter(|(_, value)| !value.is_empty())
        .collect();

    let names = match vars.get(LIST) {
        Some(list) => named(list)?,
        None => Vec::new(),
    };
    let expected: BTreeSet<String> = names
        .iter()
        .flat_map(|name| KEYS.iter().map(move |key| variable(name, key)))
        .collect();
    // Also `OXICLOUD_WOPI_EDITORS_<name>_…`, an easy slip.
    if let Some(stray) = vars
        .keys()
        .find(|v| v.starts_with(FAMILY) && *v != LIST && !expected.contains(*v))
    {
        return Err(format!(
            "{stray} belongs to no editor: name the editor in {LIST} and use one of the \
             settings {} (for example {}).",
            KEYS.join(", "),
            variable("collabora", "DISCOVERY_URL"),
        ));
    }

    match (vars.get(SINGLE), names.is_empty()) {
        (Some(_), false) => Err(format!(
            "both {LIST} and {SINGLE} are set. Move the address to {} and remove {SINGLE}.",
            variable("<name>", "DISCOVERY_URL"),
        )),
        (Some(url), true) => Ok(vec![EditorProfile {
            id: SINGLE_ID.to_owned(),
            name: None,
            kind: None,
            discovery_url: address(SINGLE, url)?,
            public_url: None,
            callback_url: None,
            proof: ProofPolicy::Auto,
        }]),
        (None, _) => names.iter().map(|name| profile(&vars, name)).collect(),
    }
}

fn named(list: &str) -> Result<Vec<&str>, String> {
    let names: Vec<&str> = list.split(',').map(str::trim).collect();
    for (at, name) in names.iter().enumerate() {
        // The name is part of a variable's name. With a '-' in it, a shell
        // cannot set that, and reading `.env` ends at that line.
        if !is_valid_entry_name(name) || name.contains('-') {
            return Err(format!(
                "{LIST}: '{name}' is not a usable name. Use 1 to 32 lowercase letters, digits \
                 or '_', and commas between names."
            ));
        }
        if names[..at].contains(name) {
            return Err(format!("{LIST}: '{name}' is listed twice."));
        }
    }
    Ok(names)
}

fn profile(vars: &BTreeMap<String, String>, id: &str) -> Result<EditorProfile, String> {
    let get = |key: &str| vars.get(&variable(id, key)).map(String::as_str);
    let url = |key: &str| {
        get(key)
            .map(|raw| address(&variable(id, key), raw))
            .transpose()
    };
    let kind = get("TYPE")
        .map(|raw| {
            EditorKind::parse(raw).ok_or_else(|| {
                format!(
                    "{}='{raw}' is not one of collabora, onlyoffice, other.",
                    variable(id, "TYPE")
                )
            })
        })
        .transpose()?;
    let proof = get("PROOF")
        .map(|raw| {
            ProofPolicy::parse(raw).ok_or_else(|| {
                format!(
                    "{}='{raw}' is not one of auto, required, off.",
                    variable(id, "PROOF")
                )
            })
        })
        .transpose()?
        .unwrap_or_default();
    Ok(EditorProfile {
        id: id.to_owned(),
        name: get("NAME").map(str::to_owned),
        kind,
        discovery_url: url("DISCOVERY_URL")?.ok_or_else(|| {
            format!(
                "{} is missing: the address of the editor's discovery document, for example \
                 http://collabora:9980/hosting/discovery.",
                variable(id, "DISCOVERY_URL")
            )
        })?,
        public_url: url("PUBLIC_URL")?,
        callback_url: url("CALLBACK_URL")?,
        proof,
    })
}

fn address(variable: &str, raw: &str) -> Result<String, String> {
    match url::Url::parse(raw) {
        Ok(url) if matches!(url.scheme(), "http" | "https") && url.has_host() => Ok(raw.to_owned()),
        _ => Err(format!(
            "{variable}='{raw}' is not an http:// or https:// address."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(vars: &[(&str, &str)]) -> Result<Vec<EditorProfile>, String> {
        parse(vars.iter().map(|(k, v)| (k.to_string(), v.to_string())))
    }

    const COLLABORA: (&str, &str) = (
        "OXICLOUD_WOPI_EDITOR_collabora_DISCOVERY_URL",
        "http://collabora:9980/hosting/discovery",
    );

    #[test]
    fn nothing_set_is_no_editor() {
        assert_eq!(parsed(&[]), Ok(vec![]));
        // An empty value in a Compose file is not a setting.
        assert_eq!(
            parsed(&[(SINGLE, ""), (LIST, " "), (COLLABORA.0, "")]),
            Ok(vec![])
        );
    }

    /// Installs from before there were several editors set this alone.
    #[test]
    fn one_address_is_one_editor() {
        let editors = parsed(&[(SINGLE, "http://office:9980/hosting/discovery")]).unwrap();
        assert_eq!(editors.len(), 1);
        assert_eq!(editors[0].id, "default");
        assert_eq!(editors[0].proof, ProofPolicy::Auto);
        assert_eq!(editors[0].kind, None);
    }

    #[test]
    fn several_editors_keep_the_operators_order() {
        let editors = parsed(&[
            (LIST, "only_office, collabora"),
            COLLABORA,
            ("OXICLOUD_WOPI_EDITOR_collabora_PROOF", "required"),
            (
                "OXICLOUD_WOPI_EDITOR_only_office_DISCOVERY_URL",
                "https://docs.example/hosting/discovery",
            ),
            ("OXICLOUD_WOPI_EDITOR_only_office_TYPE", "OnlyOffice"),
            ("OXICLOUD_WOPI_EDITOR_only_office_NAME", "Docs"),
            (
                "OXICLOUD_WOPI_EDITOR_only_office_CALLBACK_URL",
                "http://oxicloud:8086",
            ),
        ])
        .unwrap();
        let ids: Vec<&str> = editors.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["only_office", "collabora"]);
        assert_eq!(editors[0].kind, Some(EditorKind::OnlyOffice));
        assert_eq!(editors[0].name.as_deref(), Some("Docs"));
        assert_eq!(
            editors[0].callback_url.as_deref(),
            Some("http://oxicloud:8086")
        );
        assert_eq!(editors[1].proof, ProofPolicy::Required);
        assert_eq!(editors[1].public_url, None);
    }

    /// Each of these would otherwise leave an editor missing, or running
    /// with a setting the operator believes is in force.
    #[test]
    fn a_mistake_stops_the_server_and_names_the_setting() {
        let list = (LIST, "collabora");
        for (vars, names) in [
            (vec![(LIST, "Collabora")], LIST),
            (vec![(LIST, "a,,b")], LIST),
            (vec![(LIST, "my-office")], LIST),
            (vec![(LIST, "a,a")], "listed twice"),
            (vec![list], COLLABORA.0),
            (vec![COLLABORA], COLLABORA.0),
            (
                vec![list, COLLABORA, (SINGLE, "http://x/hosting/discovery")],
                SINGLE,
            ),
            (
                vec![
                    list,
                    COLLABORA,
                    ("OXICLOUD_WOPI_EDITOR_collabora_PROOFS", "required"),
                ],
                "collabora_PROOFS",
            ),
            // The list's own name with a setting behind it: the server ran
            // on without the signatures the operator asked for.
            (
                vec![
                    list,
                    COLLABORA,
                    ("OXICLOUD_WOPI_EDITORS_collabora_PROOF", "required"),
                ],
                "EDITORS_collabora_PROOF",
            ),
            (
                vec![
                    list,
                    COLLABORA,
                    ("OXICLOUD_WOPI_EDITOR_collabora_PROOF", "yes"),
                ],
                "collabora_PROOF=",
            ),
            (
                vec![
                    list,
                    COLLABORA,
                    ("OXICLOUD_WOPI_EDITOR_collabora_TYPE", "word"),
                ],
                "collabora_TYPE=",
            ),
            (vec![(SINGLE, "collabora:9980/hosting/discovery")], SINGLE),
        ] {
            let error = parsed(&vars).expect_err(&format!("{vars:?} must be refused"));
            assert!(error.contains(names), "{vars:?}: {error}");
        }
    }
}
