//! Which Office editors an organization uses, and which one opens a
//! document.
//!
//! **Two keys.** The operator approves editors in the server's settings;
//! each organization's administrators decide whether their people use
//! them, which ones, and which is the default. Without a stored choice an
//! organization that has the server to itself uses them all, and one that
//! shares it uses none until an administrator says so, as with OCR and
//! virus scanning.
//!
//! **One editor per document at a time.** Two editors each keep their own
//! copy of an open document and would overwrite each other, so while one
//! holds the file's lock, whoever opens it for editing joins that one.
//!
//! **Who may call what.** Reading and changing the choice: any
//! administrator of the organization (`require_admin_caller`). Everything
//! else is asked by handlers that checked the caller's right to the file.
//! A change is seen at once here and within [`CACHE_TTL`] by every other
//! process.
//!
//! Design: `docs/architecture/office-editors.md`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures::future::join_all;
use uuid::Uuid;

use crate::application::dtos::office_editor_dto::{
    OfficeEditorDto, OfficeEditorsDto, OfficeSettingsDto, ServerEditorDto, SetOfficeSettingsDto,
};
use crate::application::ports::authorization_ports::{AdminCallerPort, AuthorizationEngine};
use crate::application::ports::office_editor_ports::{
    EditorAction, EditorCapabilities, NewDocumentFormat, OfficeChoice, OfficeEditorPort,
    OfficeSettingsStorePort,
};
use crate::application::ports::secure_view_ports::OfficePdfPort;
use crate::common::errors::DomainError;
use crate::common::tenant_context;
use crate::domain::entities::tenant::TenantId;

/// How stale the choice may be in a process that did not set it.
pub const CACHE_TTL: Duration = Duration::from_secs(15);

/// What a person can do with a file type, in the order a menu shows it.
const MEMBER_ACTIONS: [&str; 3] = [EDIT, VIEW, CONVERT];
pub const EDIT: &str = "edit";
pub const VIEW: &str = "view";
pub const CONVERT: &str = "convert";

type Editor = Arc<dyn OfficeEditorPort>;

pub struct OfficeEditorService {
    /// In the operator's order; the first one is the default's default.
    editors: Vec<Editor>,
    settings: Arc<dyn OfficeSettingsStorePort>,
    enabled_by_default: bool,
    choices: moka::sync::Cache<TenantId, Arc<OfficeChoice>>,
}

/// The editor a document opens in, and how.
pub struct EditorPick {
    pub editor: Editor,
    pub capabilities: Arc<EditorCapabilities>,
    pub action_name: &'static str,
    pub action: EditorAction,
}

/// Why no editor opens a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoEditor {
    /// The organization has Office editing off, or the server no editor.
    Off,
    /// None of the organization's editors opens this type this way, or
    /// not the one that was asked for.
    ForThisType,
    /// It is being edited in an editor the organization no longer allows.
    HeldByDisallowed,
    /// An editor that might open it does not answer.
    Unreachable,
}

impl OfficeEditorService {
    pub fn new(
        editors: Vec<Editor>,
        settings: Arc<dyn OfficeSettingsStorePort>,
        enabled_by_default: bool,
    ) -> Self {
        Self {
            editors,
            settings,
            enabled_by_default,
            choices: moka::sync::Cache::builder()
                .max_capacity(10_000)
                .time_to_live(CACHE_TTL)
                .build(),
        }
    }

    /// Whether the operator set up any editor.
    pub fn available(&self) -> bool {
        !self.editors.is_empty()
    }

    /// The editor with this id. `None` names the first one: tokens from
    /// before there were several do not say.
    pub fn editor(&self, id: Option<&str>) -> Option<&Editor> {
        match id {
            Some(id) => self.editors.iter().find(|e| e.profile().id == id),
            None => self.editors.first(),
        }
    }

    fn default_choice(&self) -> OfficeChoice {
        OfficeChoice {
            enabled: self.enabled_by_default,
            allowed_editors: None,
            default_editor: None,
            new_documents: NewDocumentFormat::default(),
        }
    }

    /// The current organization's choice. No tenant in scope (a wiring
    /// bug): off.
    async fn choice(&self) -> Result<Arc<OfficeChoice>, DomainError> {
        let Some(tenant) = tenant_context::current() else {
            return Ok(Arc::new(OfficeChoice {
                enabled: false,
                ..self.default_choice()
            }));
        };
        if let Some(hit) = self.choices.get(&tenant) {
            return Ok(hit);
        }
        let choice = Arc::new(match self.settings.get().await? {
            Some(stored) => stored.choice,
            None => self.default_choice(),
        });
        self.choices.insert(tenant, choice.clone());
        Ok(choice)
    }

    /// The editors `choice` allows, its default first.
    fn allowed_by(&self, choice: &OfficeChoice) -> Vec<&Editor> {
        if !choice.enabled {
            return Vec::new();
        }
        let mut allowed: Vec<&Editor> = self
            .editors
            .iter()
            .filter(|e| allows(choice, &e.profile().id))
            .collect();
        // Stable: the rest keep the operator's order.
        allowed.sort_by_key(|e| choice.default_editor.as_deref() != Some(e.profile().id.as_str()));
        allowed
    }

    /// Whether the current organization uses this editor. Asked again at
    /// every request of an editor.
    pub async fn is_allowed(&self, editor_id: &str) -> Result<bool, DomainError> {
        let choice = self.choice().await?;
        Ok(choice.enabled && allows(&choice, editor_id))
    }

    /// The editor that opens a file of type `ext`.
    ///
    /// `wanted` is the one the person picked, `held_by` the one whose lock
    /// is live. `actions` are tried in order over all editors before the
    /// next, so an organization's default that can only show a type gives
    /// way to one that can edit it, and one that did not answer when it was
    /// last asked gives way to one that did.
    pub async fn pick(
        &self,
        ext: &str,
        actions: &[&'static str],
        wanted: Option<&str>,
        held_by: Option<&str>,
    ) -> Result<Result<EditorPick, NoEditor>, DomainError> {
        let choice = self.choice().await?;
        let mut candidates = self.allowed_by(&choice);
        if candidates.is_empty() {
            return Ok(Err(NoEditor::Off));
        }
        if let Some(holder) = held_by {
            candidates.retain(|e| e.profile().id == holder);
            if candidates.is_empty() {
                return Ok(Err(NoEditor::HeldByDisallowed));
            }
        } else if let Some(wanted) = wanted {
            candidates.retain(|e| e.profile().id == wanted);
        } else {
            // Stable, like the default.
            candidates.sort_by_key(|e| !e.answered());
        }
        let (known, unreachable) = answering(candidates).await;
        Ok(first_able(&known, ext, actions).ok_or(if unreachable {
            NoEditor::Unreachable
        } else {
            NoEditor::ForThisType
        }))
    }

    /// The editors of the caller's organization and what each opens, for
    /// any signed-in member.
    pub async fn member_editors(&self) -> Result<OfficeEditorsDto, DomainError> {
        let choice = self.choice().await?;
        let allowed = self.allowed_by(&choice);
        let enabled = !allowed.is_empty();
        let (known, _) = answering(allowed).await;
        Ok(OfficeEditorsDto {
            enabled,
            new_documents: choice.new_documents,
            editors: known
                .iter()
                .map(|(editor, capabilities)| OfficeEditorDto {
                    id: editor.profile().id.clone(),
                    name: display_name(editor.as_ref(), Some(capabilities)),
                    extensions: member_extensions(capabilities),
                })
                .collect(),
        })
    }

    async fn settings_dto(&self) -> Result<OfficeSettingsDto, DomainError> {
        let stored = self.settings.get().await?;
        let (updated_by, updated_at) = match &stored {
            Some(s) => (s.updated_by, Some(s.updated_at)),
            None => (None, None),
        };
        let choice = stored.map_or_else(|| self.default_choice(), |s| s.choice);
        let editors = join_all(self.editors.iter().map(|editor| async move {
            let reachable = editor.reachable().await;
            let capabilities = editor.capabilities().await.ok();
            ServerEditorDto {
                id: editor.profile().id.clone(),
                name: display_name(editor.as_ref(), capabilities.as_deref()),
                reachable,
                signs_requests: capabilities.as_ref().map(|c| c.signs_requests),
                extension_count: capabilities.map_or(0, |c| c.actions.len()),
            }
        }))
        .await;
        Ok(OfficeSettingsDto {
            available: self.available(),
            enabled: choice.enabled,
            editors,
            allowed_editors: choice.allowed_editors,
            default_editor: choice.default_editor,
            new_documents: choice.new_documents,
            updated_by,
            updated_at,
        })
    }

    /// The caller's organization's choice, for its administrators.
    pub async fn get_settings_with_perms<C: AdminCallerPort, A: AuthorizationEngine>(
        &self,
        caller_id: Uuid,
        users: &C,
        authorization: &A,
    ) -> Result<OfficeSettingsDto, DomainError> {
        users.require_admin_caller(authorization, caller_id).await?;
        self.settings_dto().await
    }

    /// Replace the caller's organization's choice. Documents already open
    /// in an editor that is taken away can still be saved there.
    pub async fn set_settings_with_perms<C: AdminCallerPort, A: AuthorizationEngine>(
        &self,
        caller_id: Uuid,
        users: &C,
        authorization: &A,
        wanted: SetOfficeSettingsDto,
    ) -> Result<OfficeSettingsDto, DomainError> {
        users.require_admin_caller(authorization, caller_id).await?;
        let tenant = tenant_context::current().ok_or_else(|| {
            DomainError::internal_error(
                "OfficeSettings",
                "no tenant in scope to set Office editing for",
            )
        })?;
        let before = self.settings.get().await?;
        let choice = self.validated(wanted, before.as_ref().map(|s| &s.choice))?;
        self.settings.set(&choice, caller_id).await?;
        self.choices.invalidate(&tenant);
        tracing::info!(
            target: "audit",
            event = "tenancy.office_editing_set",
            caller_id = %caller_id,
            tenant_id = %tenant,
            enabled = choice.enabled,
            allowed_editors = ?choice.allowed_editors,
            default_editor = ?choice.default_editor,
            new_documents = choice.new_documents.as_str(),
            "Office editing settings changed",
        );
        self.settings_dto().await
    }

    /// Only editors of this server, and a default that is one of the
    /// allowed. An id already stored stays valid after the operator took
    /// the editor away, so an unrelated change is not refused for it.
    fn validated(
        &self,
        wanted: SetOfficeSettingsDto,
        before: Option<&OfficeChoice>,
    ) -> Result<OfficeChoice, DomainError> {
        let known = |id: &str| {
            self.editor(Some(id)).is_some()
                || before.is_some_and(|b| {
                    b.default_editor.as_deref() == Some(id)
                        || b.allowed_editors
                            .as_ref()
                            .is_some_and(|ids| ids.iter().any(|known| known == id))
                })
        };
        let named = wanted.allowed_editors.iter().flatten();
        if let Some(unknown) = named.chain(&wanted.default_editor).find(|id| !known(id)) {
            return Err(DomainError::validation_error(format!(
                "this server has no Office editor '{unknown}'"
            )));
        }
        let allowed_editors = wanted
            .allowed_editors
            .map(|ids| Vec::from_iter(BTreeSet::from_iter(ids)));
        if allowed_editors.as_ref().is_some_and(Vec::is_empty) && wanted.enabled {
            return Err(DomainError::validation_error(
                "choose at least one Office editor, or turn Office editing off",
            ));
        }
        if let (Some(allowed), Some(default)) = (&allowed_editors, &wanted.default_editor)
            && !allowed.contains(default)
        {
            return Err(DomainError::validation_error(
                "the default Office editor must be one of the allowed ones",
            ));
        }
        Ok(OfficeChoice {
            enabled: wanted.enabled,
            allowed_editors,
            default_editor: wanted.default_editor,
            new_documents: wanted.new_documents,
        })
    }
}

impl OfficeEditorService {
    /// The organization's editors that make PDFs. Whoever looks at one
    /// does not choose: any that can will do.
    async fn pdf_makers(&self) -> Result<Vec<(Editor, Arc<EditorCapabilities>)>, DomainError> {
        let choice = self.choice().await?;
        let (known, _) = answering(self.allowed_by(&choice)).await;
        Ok(known
            .into_iter()
            .filter(|(editor, capabilities)| editor.makes_pdfs(capabilities))
            .map(|(editor, capabilities)| (editor.clone(), capabilities))
            .collect())
    }
}

/// Whether an editor opens a type, and so can print it.
fn opens(capabilities: &EditorCapabilities, ext: &str) -> bool {
    capabilities
        .actions
        .get(ext)
        .is_some_and(|actions| actions.contains_key(VIEW) || actions.contains_key(EDIT))
}

#[async_trait]
impl OfficePdfPort for OfficeEditorService {
    async fn extensions(&self) -> Result<BTreeSet<String>, DomainError> {
        let makers = self.pdf_makers().await?;
        Ok(makers
            .iter()
            .flat_map(|(_, c)| c.actions.keys().filter(|ext| opens(c, ext)))
            .cloned()
            .collect())
    }

    async fn to_pdf(&self, ext: &str, content: Bytes, at_most: u64) -> Result<Bytes, DomainError> {
        let makers = self.pdf_makers().await?;
        match makers.iter().find(|(_, c)| opens(c, ext)) {
            Some((editor, _)) => editor.to_pdf(ext, content, at_most).await,
            None => Err(DomainError::cannot_preview(
                "no Office editor can show this file",
            )),
        }
    }
}

/// A name and its extension. `.profile` is a name without one.
pub fn split_name(name: &str) -> (&str, Option<&str>) {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => (stem, Some(ext)),
        _ => (name, None),
    }
}

/// What an editor's actions are looked up by. Empty without one.
pub fn extension_of(name: &str) -> String {
    split_name(name).1.unwrap_or_default().to_lowercase()
}

type Known<'a> = (&'a Editor, Arc<EditorCapabilities>);

/// The editors that say what they can do, and whether one did not.
async fn answering(candidates: Vec<&Editor>) -> (Vec<Known<'_>>, bool) {
    let asked = candidates.len();
    // At once: each may keep us waiting. What failed is logged there.
    let answers = join_all(candidates.into_iter().map(|editor| async move {
        let capabilities = editor.capabilities().await.ok()?;
        Some((editor, capabilities))
    }));
    let known: Vec<_> = answers.await.into_iter().flatten().collect();
    let unreachable = known.len() < asked;
    (known, unreachable)
}

/// Each action over all editors before the next.
fn first_able(known: &[Known<'_>], ext: &str, actions: &[&'static str]) -> Option<EditorPick> {
    actions.iter().find_map(|&action_name| {
        known.iter().find_map(|(editor, capabilities)| {
            let action = capabilities.action(ext, action_name)?.clone();
            Some(EditorPick {
                editor: Editor::clone(editor),
                capabilities: capabilities.clone(),
                action_name,
                action,
            })
        })
    })
}

fn allows(choice: &OfficeChoice, editor_id: &str) -> bool {
    choice
        .allowed_editors
        .as_ref()
        .is_none_or(|ids| ids.iter().any(|id| id == editor_id))
}

/// The operator's name for it, else the product's, else its id.
pub fn display_name(
    editor: &dyn OfficeEditorPort,
    capabilities: Option<&EditorCapabilities>,
) -> String {
    let profile = editor.profile();
    match (&profile.name, capabilities) {
        (Some(name), _) => name.clone(),
        (None, Some(c)) => c.kind.display_name().to_owned(),
        (None, None) => profile
            .kind
            .map_or_else(|| profile.id.clone(), |k| k.display_name().to_owned()),
    }
}

fn member_extensions(capabilities: &EditorCapabilities) -> BTreeMap<String, Vec<String>> {
    capabilities
        .actions
        .iter()
        .filter_map(|(ext, actions)| {
            let usable: Vec<String> = MEMBER_ACTIONS
                .iter()
                // Converting is for what cannot be edited as it is.
                .filter(|&&a| a != CONVERT || !actions.contains_key(EDIT))
                .filter(|&&a| actions.contains_key(a))
                .map(|&a| a.to_owned())
                .collect();
            (!usable.is_empty()).then(|| (ext.clone(), usable))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::ports::office_editor_ports::{
        ActionUrlParams, EditorKind, EditorProfile, MockOfficeSettingsStorePort, ProofHeaders,
        ProofPolicy, ProofVerdict, StoredOfficeChoice,
    };
    use crate::common::errors::ErrorKind;

    struct FakeEditor {
        profile: EditorProfile,
        /// `None`: never answered.
        actions: Option<&'static [(&'static str, &'static [&'static str])]>,
        /// Answered once and does not now.
        stopped: bool,
    }

    #[async_trait]
    impl OfficeEditorPort for FakeEditor {
        fn profile(&self) -> &EditorProfile {
            &self.profile
        }

        async fn capabilities(&self) -> Result<Arc<EditorCapabilities>, DomainError> {
            let actions = self
                .actions
                .ok_or_else(|| DomainError::transient_backend("OfficeEditor", "down"))?;
            Ok(Arc::new(EditorCapabilities {
                kind: self.profile.kind.unwrap_or(EditorKind::Other),
                signs_requests: true,
                actions: actions
                    .iter()
                    .map(|(ext, names)| {
                        let actions = names
                            .iter()
                            .map(|n| {
                                let action = EditorAction {
                                    url_template: format!("https://{}/{n}?", self.profile.id),
                                    target_ext: None,
                                };
                                (n.to_string(), action)
                            })
                            .collect();
                        (ext.to_string(), actions)
                    })
                    .collect(),
            }))
        }

        fn answered(&self) -> bool {
            self.actions.is_some() && !self.stopped
        }

        async fn reachable(&self) -> bool {
            self.answered()
        }

        fn action_url(
            &self,
            _: EditorKind,
            action: &EditorAction,
            _: ActionUrlParams<'_>,
        ) -> String {
            action.url_template.clone()
        }

        async fn check_proof(&self, _: &str, _: &str, _: ProofHeaders<'_>) -> ProofVerdict {
            ProofVerdict::Signed
        }

        async fn to_pdf(&self, ext: &str, _: Bytes, _: u64) -> Result<Bytes, DomainError> {
            Ok(format!("%PDF of {ext} by {}", self.profile.id).into())
        }
    }

    fn editor(
        id: &str,
        actions: Option<&'static [(&'static str, &'static [&'static str])]>,
    ) -> Editor {
        editor_of(None, id, actions)
    }

    fn editor_of(
        kind: Option<EditorKind>,
        id: &str,
        actions: Option<&'static [(&'static str, &'static [&'static str])]>,
    ) -> Editor {
        Arc::new(FakeEditor {
            profile: EditorProfile {
                id: id.to_owned(),
                name: None,
                kind,
                discovery_url: String::new(),
                public_url: None,
                callback_url: None,
                proof: ProofPolicy::Auto,
            },
            actions,
            stopped: false,
        })
    }

    /// One edits OpenDocument files and shows Word files, the other edits
    /// Word files and converts old ones.
    fn two_editors() -> Vec<Editor> {
        vec![
            editor(
                "a",
                Some(&[("odt", &["edit", "view"]), ("docx", &["view"])]),
            ),
            editor(
                "b",
                Some(&[
                    ("docx", &["edit", "view", "convert"]),
                    ("doc", &["view", "convert"]),
                    ("odt", &["edit"]),
                ]),
            ),
        ]
    }

    fn choice(allowed: Option<&[&str]>, default: Option<&str>) -> OfficeChoice {
        OfficeChoice {
            enabled: true,
            allowed_editors: allowed.map(|ids| ids.iter().map(|s| s.to_string()).collect()),
            default_editor: default.map(str::to_owned),
            new_documents: NewDocumentFormat::OpenDocument,
        }
    }

    fn service(editors: Vec<Editor>, stored: Option<OfficeChoice>) -> OfficeEditorService {
        let mut store = MockOfficeSettingsStorePort::new();
        store.expect_get().returning(move || {
            Ok(stored.clone().map(|choice| StoredOfficeChoice {
                choice,
                updated_by: None,
                updated_at: chrono::Utc::now(),
            }))
        });
        OfficeEditorService::new(editors, Arc::new(store), true)
    }

    async fn picked(
        svc: &OfficeEditorService,
        ext: &str,
        actions: &[&'static str],
        wanted: Option<&str>,
        held_by: Option<&str>,
    ) -> Result<(String, &'static str), NoEditor> {
        svc.pick(ext, actions, wanted, held_by)
            .await
            .expect("the store answers")
            .map(|p| (p.editor.profile().id.clone(), p.action_name))
    }

    #[tokio::test]
    async fn the_default_opens_what_it_can_and_another_takes_the_rest() {
        let svc = service(two_editors(), None);
        let edit = [EDIT, VIEW];
        assert_eq!(
            picked(&svc, "odt", &edit, None, None).await,
            Ok(("a".into(), EDIT))
        );
        // The first editor only shows Word files; the second edits them.
        assert_eq!(
            picked(&svc, "docx", &edit, None, None).await,
            Ok(("b".into(), EDIT))
        );
        assert_eq!(
            picked(&svc, "png", &edit, None, None).await,
            Err(NoEditor::ForThisType)
        );

        let svc = service(two_editors(), Some(choice(None, Some("b"))));
        assert_eq!(
            picked(&svc, "odt", &edit, None, None).await,
            Ok(("b".into(), EDIT))
        );
        assert_eq!(
            picked(&svc, "odt", &edit, Some("a"), None).await,
            Ok(("a".into(), EDIT))
        );
    }

    /// The organization's list is what counts, also for someone who asks
    /// for an editor by name.
    #[tokio::test]
    async fn an_editor_that_is_not_allowed_never_opens_anything() {
        let svc = service(two_editors(), Some(choice(Some(&["a"]), None)));
        assert_eq!(
            picked(&svc, "docx", &[EDIT, VIEW], None, None).await,
            Ok(("a".into(), VIEW))
        );
        assert_eq!(
            picked(&svc, "docx", &[EDIT, VIEW], Some("b"), None).await,
            Err(NoEditor::ForThisType)
        );
        assert!(svc.is_allowed("a").await.unwrap());
        assert!(!svc.is_allowed("b").await.unwrap());

        let off = OfficeChoice {
            enabled: false,
            ..choice(None, None)
        };
        let svc = service(two_editors(), Some(off));
        assert_eq!(
            picked(&svc, "odt", &[EDIT], None, None).await,
            Err(NoEditor::Off)
        );
        assert!(!svc.is_allowed("a").await.unwrap());
    }

    /// Two editors on one document would overwrite each other: while one
    /// has it open, everyone joins that one, whatever they asked for.
    #[tokio::test]
    async fn an_open_document_stays_in_its_editor() {
        let svc = service(two_editors(), None);
        assert_eq!(
            picked(&svc, "odt", &[EDIT], Some("a"), Some("b")).await,
            Ok(("b".into(), EDIT))
        );
        let svc = service(two_editors(), Some(choice(Some(&["a"]), None)));
        assert_eq!(
            picked(&svc, "odt", &[EDIT], None, Some("b")).await,
            Err(NoEditor::HeldByDisallowed)
        );
    }

    /// A view-only file is drawn from a PDF, which only Collabora makes
    /// for us, and only one the organization uses: its administrators
    /// decided which servers see their files.
    #[tokio::test]
    async fn pdfs_come_from_a_collabora_the_organization_uses() {
        let editors = || {
            vec![
                editor_of(
                    Some(EditorKind::OnlyOffice),
                    "onlyoffice",
                    Some(&[("odt", &["edit"]), ("docx", &["edit"])]),
                ),
                editor_of(
                    Some(EditorKind::Collabora),
                    "collabora",
                    Some(&[
                        ("odt", &["edit"]),
                        ("ppt", &["view"]),
                        ("doc", &["convert"]),
                    ]),
                ),
            ]
        };
        let pdf = async |svc: &OfficeEditorService, ext: &str| {
            svc.to_pdf(ext, Bytes::new(), 100).await.map_err(|e| e.kind)
        };
        let svc = service(editors(), Some(choice(None, Some("onlyoffice"))));
        assert_eq!(
            svc.extensions().await.unwrap(),
            BTreeSet::from(["odt".to_owned(), "ppt".to_owned()])
        );
        assert_eq!(pdf(&svc, "odt").await.unwrap(), "%PDF of odt by collabora");
        assert_eq!(pdf(&svc, "docx").await, Err(ErrorKind::CannotPreview));

        let svc = service(editors(), Some(choice(Some(&["onlyoffice"]), None)));
        assert!(svc.extensions().await.unwrap().is_empty());
        assert_eq!(pdf(&svc, "odt").await, Err(ErrorKind::CannotPreview));
    }

    #[tokio::test]
    async fn an_editor_that_is_down_is_skipped_and_named_when_it_matters() {
        let editors = || {
            vec![
                editor("down", None),
                editor("up", Some(&[("odt", &["edit"])])),
            ]
        };
        let svc = service(editors(), None);
        assert_eq!(
            picked(&svc, "odt", &[EDIT], None, None).await,
            Ok(("up".into(), EDIT))
        );
        assert_eq!(
            picked(&svc, "docx", &[EDIT], None, None).await,
            Err(NoEditor::Unreachable)
        );
        let listed = svc.member_editors().await.unwrap();
        assert!(listed.enabled);
        assert_eq!(listed.editors.len(), 1);
    }

    /// An editor's document is kept while it is down, so for as long as
    /// this server ran, one that had answered once was called running and
    /// opened as the default: an empty frame, with another one ready.
    #[tokio::test]
    async fn an_editor_that_stopped_gives_way_to_one_that_runs() {
        let stopped = |id: &str, actions| -> Editor {
            Arc::new(FakeEditor {
                profile: editor(id, None).profile().clone(),
                actions: Some(actions),
                stopped: true,
            })
        };
        let editors = vec![
            stopped("a", &[("odt", &["edit"]), ("ods", &["edit"])]),
            editor("b", Some(&[("odt", &["edit"]), ("ods", &["view"])])),
        ];
        let svc = service(editors, Some(choice(None, Some("a"))));
        let edit = [EDIT, VIEW];
        assert_eq!(
            picked(&svc, "odt", &edit, None, None).await,
            Ok(("b".into(), EDIT))
        );
        // Still the one that may edit it, the one a person picked, and the
        // one the document is open in: it may be back.
        for (ext, wanted, held_by) in [
            ("ods", None, None),
            ("odt", Some("a"), None),
            ("odt", None, Some("a")),
        ] {
            let pick = picked(&svc, ext, &edit, wanted, held_by).await;
            assert_eq!(pick, Ok(("a".into(), EDIT)));
        }
        let shown = svc.settings_dto().await.unwrap().editors;
        let reachable: Vec<_> = shown.iter().map(|e| e.reachable).collect();
        assert_eq!(reachable, [false, true]);
        assert_eq!(shown[0].extension_count, 2);
    }

    #[tokio::test]
    async fn members_see_editors_in_order_with_what_they_can_do() {
        let svc = service(two_editors(), Some(choice(None, Some("b"))));
        let listed = svc.member_editors().await.unwrap();
        let ids: Vec<_> = listed.editors.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["b", "a"]);
        let b = &listed.editors[0].extensions;
        // Converting is offered only where editing is not.
        assert_eq!(b["docx"], ["edit", "view"]);
        assert_eq!(b["doc"], ["view", "convert"]);
    }

    /// A server without an editor says so, and stays quiet otherwise.
    #[tokio::test]
    async fn no_editor_is_off() {
        let svc = service(Vec::new(), None);
        assert!(!svc.available());
        assert!(!svc.member_editors().await.unwrap().enabled);
        assert_eq!(
            picked(&svc, "odt", &[EDIT], None, None).await,
            Err(NoEditor::Off)
        );
    }

    #[test]
    fn a_choice_names_editors_of_this_server() {
        let svc = service(two_editors(), None);
        let wanted = |allowed: Option<&[&str]>, default: Option<&str>| {
            let c = choice(allowed, default);
            SetOfficeSettingsDto {
                enabled: c.enabled,
                allowed_editors: c.allowed_editors,
                default_editor: c.default_editor,
                new_documents: c.new_documents,
            }
        };
        assert!(svc.validated(wanted(None, None), None).is_ok());
        assert!(svc.validated(wanted(Some(&["b"]), Some("b")), None).is_ok());
        for refused in [
            wanted(Some(&["c"]), None),
            wanted(None, Some("c")),
            wanted(Some(&["a"]), Some("b")),
            wanted(Some(&[]), None),
        ] {
            assert!(svc.validated(refused.clone(), None).is_err(), "{refused:?}");
        }
        // The operator took "c" away since: the stored choice still saves.
        let before = choice(Some(&["a", "c"]), Some("c"));
        assert!(
            svc.validated(wanted(Some(&["a", "c"]), Some("c")), Some(&before))
                .is_ok()
        );
    }
}
