//! Office editors (WOPI clients: Collabora Online, ONLYOFFICE Docs): what
//! an editor is, what it offers, the lock it holds on a file, and the
//! organization's choice of editors.
//!
//! OxiNimbus is the WOPI *host*: it keeps the files, the rights and the
//! versions. An editor is a separate server the operator approved in the
//! server's settings, and everything specific to one of them sits behind
//! [`OfficeEditorPort`].
//!
//! Design: `docs/architecture/office-editors.md`.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::common::errors::DomainError;

/// Which product an editor is. It decides only what the protocol leaves
/// open: how to pass the interface language, how to word a refused save,
/// and how to ask for a PDF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorKind {
    Collabora,
    OnlyOffice,
    /// Any other WOPI client. Gets the protocol and nothing more.
    Other,
}

impl EditorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Collabora => "collabora",
            Self::OnlyOffice => "onlyoffice",
            Self::Other => "other",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "collabora" => Some(Self::Collabora),
            "onlyoffice" => Some(Self::OnlyOffice),
            "other" => Some(Self::Other),
            _ => None,
        }
    }

    /// The product's own name, for a profile the operator did not name.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Collabora => "Collabora Online",
            Self::OnlyOffice => "ONLYOFFICE",
            Self::Other => "Office",
        }
    }
}

/// Whether an editor's requests must carry its signature (WOPI proof key).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProofPolicy {
    /// Checked whenever the editor publishes a key, which Collabora's
    /// container does not do until the operator gives it one.
    #[default]
    Auto,
    /// An editor without a key does not work.
    Required,
    /// Never checked.
    Off,
}

impl ProofPolicy {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "required" => Some(Self::Required),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
}

/// One editor as the operator set it up. `id` is written into access
/// tokens, locks and organization settings, so renaming a profile ends
/// its running sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorProfile {
    pub id: String,
    /// What people read. `None`: the product's own name.
    pub name: Option<String>,
    /// `None`: read from its discovery document.
    pub kind: Option<EditorKind>,
    pub discovery_url: String,
    /// The address a browser reaches the editor at, when that differs from
    /// what its discovery document says.
    pub public_url: Option<String>,
    /// The address the editor reaches this server at. `None`: the server's
    /// own (`OXICLOUD_WOPI_BASE_URL` and its fallbacks).
    pub callback_url: Option<String>,
    pub proof: ProofPolicy,
}

/// What an editor's discovery document says it can do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorCapabilities {
    pub kind: EditorKind,
    /// Extension to action name (`edit`, `view`, `editnew`, `convert`, …)
    /// to its URL template. Ordered, so answers are stable.
    pub actions: BTreeMap<String, BTreeMap<String, EditorAction>>,
    /// Whether it published a key to check its requests with.
    pub signs_requests: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorAction {
    pub url_template: String,
    /// `convert` only: the extension the file is converted to.
    pub target_ext: Option<String>,
}

impl EditorCapabilities {
    pub fn action(&self, ext: &str, action: &str) -> Option<&EditorAction> {
        self.actions.get(ext)?.get(action)
    }
}

/// What to fill into an action's URL template.
#[derive(Debug, Clone, Copy)]
pub struct ActionUrlParams<'a> {
    /// The WOPISrc: where the editor finds the file on this server.
    pub wopi_src: &'a str,
    /// BCP 47, e.g. `de` or `pt-BR`. `None`: the editor's default.
    pub language: Option<&'a str>,
}

/// The signature headers of one request from an editor.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProofHeaders<'a> {
    pub proof: Option<&'a str>,
    pub proof_old: Option<&'a str>,
    /// .NET ticks, as text.
    pub timestamp: Option<&'a str>,
}

/// What came of checking a request's signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofVerdict {
    /// Signed by the editor.
    Signed,
    /// Not checked: the editor has no key, or the operator turned the
    /// check off.
    Unchecked,
    /// Refuse. The stable reason goes to the audit log only.
    Refused(&'static str),
}

/// One approved editor.
#[async_trait]
pub trait OfficeEditorPort: Send + Sync + 'static {
    fn profile(&self) -> &EditorProfile;

    /// What it can do. Read from the editor and kept; a stale answer is
    /// used while the editor cannot be reached.
    async fn capabilities(&self) -> Result<Arc<EditorCapabilities>, DomainError>;

    /// Whether it answered when it was last asked. [`Self::capabilities`]
    /// does not say: it goes on answering for an editor that is down.
    fn answered(&self) -> bool;

    /// Whether it answers now. It is not asked again within seconds, and
    /// one that takes too long counts as one that does not.
    async fn reachable(&self) -> bool;

    /// The address of `action`, ready for a browser.
    fn action_url(
        &self,
        kind: EditorKind,
        action: &EditorAction,
        params: ActionUrlParams<'_>,
    ) -> String;

    /// Whether this editor signed the request. `url` is the address it
    /// was told to call, with the request's own path and query, never
    /// what a proxy made of it.
    async fn check_proof(
        &self,
        access_token: &str,
        url: &str,
        headers: ProofHeaders<'_>,
    ) -> ProofVerdict;

    /// Whether [`Self::to_pdf`] works with it. ONLYOFFICE has a converter
    /// too, but fetches the file itself, from an address that would have
    /// to be opened for it.
    fn makes_pdfs(&self, capabilities: &EditorCapabilities) -> bool {
        capabilities.kind == EditorKind::Collabora
    }

    /// The content of a file as a PDF of at most `at_most` bytes. The
    /// editor is told its type and nothing else, not even its name.
    /// `CannotPreview`: it cannot read this file.
    async fn to_pdf(&self, ext: &str, content: Bytes, at_most: u64) -> Result<Bytes, DomainError>;
}

// ── Locks ───────────────────────────────────────────────────────────────

/// A lock as stored, whoever holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorLock {
    pub lock_id: String,
    pub editor: String,
    pub user_id: Uuid,
    pub expires_at: DateTime<Utc>,
    /// Whether it still binds. Judged by the database's clock.
    pub live: bool,
}

/// What an editor asks of a file's lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockRequest<'a> {
    /// Take it, or renew it when it is already this one.
    Acquire(&'a str),
    /// Exchange `old` for `new` in one step.
    Exchange {
        old: &'a str,
        new: &'a str,
    },
    /// Extend it. Also asked before a save is written under it, so that
    /// one that merely ran out counts again.
    Renew(&'a str),
    Release(&'a str),
}

/// What the store does with the row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockStep<'a> {
    /// Write this lock id, held by the asking editor.
    Write(&'a str),
    Delete,
    /// Refused. The answer carries the lock that is live, if any.
    Conflict,
}

/// The WOPI lock rules, on the row as it is while the file is locked
/// against every other lock request.
///
/// Two of them are more lenient than the protocol, and both for the same
/// reason: a lock that ran out while its editor was still working (a
/// suspended laptop, a stopped container) and that NOBODY took since is
/// honoured. Refusing would leave the editor with changes it can no
/// longer save, and nobody else is protected by the refusal.
///
/// A lock belongs to the editor that took it: another editor presenting
/// the same value is refused, so a document stays in one editor until it
/// is closed there.
pub fn lock_step<'a>(
    current: Option<&EditorLock>,
    editor: &str,
    request: LockRequest<'a>,
) -> LockStep<'a> {
    let ours = |id: &str| current.is_some_and(|c| c.editor == editor && c.lock_id == id);
    let live = current.is_some_and(|c| c.live);
    match request {
        LockRequest::Acquire(id) => {
            if !live || ours(id) {
                LockStep::Write(id)
            } else {
                LockStep::Conflict
            }
        }
        LockRequest::Exchange { old, new } => {
            // `new` already in place: a retry of an exchange whose answer
            // was lost.
            if ours(old) || ours(new) {
                LockStep::Write(new)
            } else {
                LockStep::Conflict
            }
        }
        LockRequest::Renew(id) => {
            if ours(id) {
                LockStep::Write(id)
            } else {
                LockStep::Conflict
            }
        }
        LockRequest::Release(id) => {
            if ours(id) {
                LockStep::Delete
            } else {
                LockStep::Conflict
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockOutcome {
    Granted,
    /// The live lock that is in the way, `None` when the file is unlocked
    /// (which refuses a renewal, a release and an exchange).
    Conflict(Option<EditorLock>),
}

/// Where locks are kept. One row per file, under row-level security.
#[async_trait]
pub trait EditorLockStorePort: Send + Sync + 'static {
    /// Carry out `request` for `editor` by [`lock_step`], atomically
    /// against every other request and against a write of the file's
    /// content. `NotFound` when the file is gone.
    async fn apply(
        &self,
        file_id: Uuid,
        editor: &str,
        user_id: Uuid,
        request: LockRequest<'_>,
        ttl_secs: u64,
    ) -> Result<LockOutcome, DomainError>;

    /// The live lock on a file.
    async fn current(&self, file_id: Uuid) -> Result<Option<EditorLock>, DomainError>;

    /// Delete the rows, of every tenant, that ran out more than
    /// `older_than_secs` ago.
    async fn purge_expired(&self, older_than_secs: u64) -> Result<u64, DomainError>;
}

// ── The organization's choice ───────────────────────────────────────────

/// What "New document" makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum NewDocumentFormat {
    /// `.odt`, `.ods`, `.odp`
    #[default]
    OpenDocument,
    /// `.docx`, `.xlsx`, `.pptx`
    Microsoft,
}

impl NewDocumentFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenDocument => "opendocument",
            Self::Microsoft => "microsoft",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "opendocument" => Some(Self::OpenDocument),
            "microsoft" => Some(Self::Microsoft),
            _ => None,
        }
    }
}

/// What an administrator chose for their organization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfficeChoice {
    pub enabled: bool,
    /// `None`: every editor of the server, also ones added later.
    pub allowed_editors: Option<Vec<String>>,
    /// `None`: the first allowed one, in the operator's order.
    pub default_editor: Option<String>,
    pub new_documents: NewDocumentFormat,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredOfficeChoice {
    pub choice: OfficeChoice,
    pub updated_by: Option<Uuid>,
    pub updated_at: DateTime<Utc>,
}

/// The CURRENT tenant's choice (`tenant_context`), under row-level
/// security.
#[cfg_attr(test, mockall::automock)]
#[async_trait]
pub trait OfficeSettingsStorePort: Send + Sync + 'static {
    /// `None` when the organization never stored one.
    async fn get(&self) -> Result<Option<StoredOfficeChoice>, DomainError>;

    async fn set(&self, choice: &OfficeChoice, updated_by: Uuid) -> Result<(), DomainError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(editor: &str, id: &str, live: bool) -> EditorLock {
        EditorLock {
            lock_id: id.into(),
            editor: editor.into(),
            user_id: Uuid::nil(),
            expires_at: Utc::now(),
            live,
        }
    }

    #[test]
    fn a_free_file_can_be_taken_and_nothing_else() {
        use LockRequest::*;
        assert_eq!(lock_step(None, "a", Acquire("x")), LockStep::Write("x"));
        for r in [Renew("x"), Release("x"), Exchange { old: "x", new: "y" }] {
            assert_eq!(lock_step(None, "a", r), LockStep::Conflict, "{r:?}");
        }
    }

    #[test]
    fn the_holder_renews_exchanges_saves_and_releases() {
        use LockRequest::*;
        let c = held("a", "x", true);
        assert_eq!(lock_step(Some(&c), "a", Acquire("x")), LockStep::Write("x"));
        assert_eq!(lock_step(Some(&c), "a", Renew("x")), LockStep::Write("x"));
        assert_eq!(lock_step(Some(&c), "a", Release("x")), LockStep::Delete);
        for (old, new) in [("x", "y"), ("w", "x")] {
            assert_eq!(
                lock_step(Some(&c), "a", Exchange { old, new }),
                LockStep::Write(new)
            );
        }
    }

    /// The point of a lock: anyone presenting another value is refused
    /// while it is live, whatever they ask.
    #[test]
    fn a_live_lock_refuses_every_other_value() {
        use LockRequest::*;
        let c = held("a", "x", true);
        for r in [
            Acquire("y"),
            Renew("y"),
            Release("y"),
            Exchange { old: "y", new: "z" },
        ] {
            assert_eq!(lock_step(Some(&c), "a", r), LockStep::Conflict, "{r:?}");
        }
    }

    /// A document stays in the editor it was opened in: a 409 hands the
    /// lock value to the asker, so a second editor could otherwise replay
    /// it and save over the first one's session.
    #[test]
    fn another_editor_cannot_use_the_same_value() {
        use LockRequest::*;
        let c = held("a", "x", true);
        for r in [Acquire("x"), Renew("x"), Release("x")] {
            assert_eq!(lock_step(Some(&c), "b", r), LockStep::Conflict, "{r:?}");
        }
    }

    /// A lock that ran out is anyone's to take, but until someone does,
    /// the editor that held it can still save: refusing would strand its
    /// changes and protect nobody.
    #[test]
    fn a_lock_that_ran_out_is_honoured_until_someone_takes_the_file() {
        use LockRequest::*;
        let c = held("a", "x", false);
        assert_eq!(lock_step(Some(&c), "a", Renew("x")), LockStep::Write("x"));
        assert_eq!(lock_step(Some(&c), "b", Acquire("y")), LockStep::Write("y"));
        let taken = held("b", "y", true);
        assert_eq!(lock_step(Some(&taken), "a", Renew("x")), LockStep::Conflict);
    }
}
