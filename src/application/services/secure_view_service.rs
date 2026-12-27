//! Secure view (M3 phase F): sharing a file or folder so that someone can
//! look at it, watermarked with their own name, but never download it.
//! OpenCloud's "Can view (secure)".
//!
//! **What a secure viewer can reach.** The role `secure_viewer` grants
//! [`Permission::View`] only, and every door that hands out bytes
//! (download, range, zip, thumbnails, versions, WebDAV, the Nextcloud API,
//! WOPI, copy, links, search snippets) asks for `Read`, which the role
//! does not have. What is left is this service: a file's name and kind,
//! a folder's listing, and pages drawn as PNG with the watermark burnt in
//! by the helper process (`infrastructure/services/secure_view`).
//!
//! **Office files** are drawn the same way, from a PDF that one of the
//! organization's Office editors makes of them ([`OfficePdfPort`]). The
//! viewer is never given a session in the editor itself: Collabora has a
//! watermark of its own, but it is the browser that asks for the marked
//! pictures, and one changed line there gets the document without
//! (`docs/architecture/secure-view.md`).
//!
//! **Who may call what.** Everything here asks the engine for `View` on
//! the file or folder first (a stranger gets 404), then whether the
//! organization has secure view on (off: 403, nothing drawn). Every
//! role holds `View`, so an editor can preview the same pages; only a
//! secure viewer is limited to them. Data protection (DLP) applies: the
//! engine refuses `View` to an outsider on a file DLP keeps inside, as it
//! refuses `Read`.
//!
//! **The organization's switch.** Off by default in every mode, as every
//! M3 add-on. While off, no secure-viewer grant can be written (the engine
//! asks [`SecureViewGatePort`] in `set_role`) and no page is drawn; grants
//! made while it was on are kept and work again when it is turned back
//! on. Read and set by any administrator of the organization. A change is
//! seen at once here and within [`CACHE_TTL`] by every other process.
//!
//! Design: `docs/architecture/secure-view.md`.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use uuid::Uuid;

use crate::application::dtos::secure_view_dto::{
    SecureViewFileDto, SecureViewFileEntryDto, SecureViewFolderDto, SecureViewFolderEntryDto,
    SecureViewSettingsDto,
};
use crate::application::ports::authorization_ports::{AdminCallerPort, AuthorizationEngine};
use crate::application::ports::secure_view_ports::{
    OFFICE_KIND, OfficePdfPort, PageRendererPort, SecureViewGatePort, SecureViewSettingsStorePort,
    SecureViewSourcePort, ViewKind, ViewableFile, Watermark,
};
use crate::application::services::office_editor_service::extension_of;
use crate::common::errors::{DomainError, ErrorKind};
use crate::common::tenant_context;
use crate::domain::entities::tenant::TenantId;
use crate::domain::services::authorization::{Permission, Resource, Subject};

/// How stale the switch may be in a process that did not set it.
pub const CACHE_TTL: Duration = Duration::from_secs(15);

/// How long the PDF of an Office file is kept after it was last drawn
/// from: long enough to turn the pages of one.
const PDF_TTL: Duration = Duration::from_secs(10 * 60);
/// How much memory these PDFs may take together, or one file of the
/// largest size that is drawn if that is more.
const PDF_CACHE_BYTES: u64 = 64_000_000;

/// The same content of the same type looks the same, whoever's file it is.
type Look = (String, String);

/// Who is looking: drawn into every page.
#[derive(Debug, Clone, Copy)]
pub struct Viewer<'a> {
    pub id: Uuid,
    pub username: &'a str,
    pub email: &'a str,
}

pub struct SecureViewService {
    settings: Arc<dyn SecureViewSettingsStorePort>,
    source: Arc<dyn SecureViewSourcePort>,
    renderer: Arc<dyn PageRendererPort>,
    office: Arc<dyn OfficePdfPort>,
    max_input_size: u64,
    switch: moka::sync::Cache<TenantId, bool>,
    /// A file is counted once, not once per view.
    page_counts: moka::sync::Cache<Look, u32>,
    /// Every page of an Office file is drawn from the same PDF.
    pdfs: moka::future::Cache<Look, Bytes>,
}

impl SecureViewService {
    pub fn new(
        settings: Arc<dyn SecureViewSettingsStorePort>,
        source: Arc<dyn SecureViewSourcePort>,
        renderer: Arc<dyn PageRendererPort>,
        office: Arc<dyn OfficePdfPort>,
        max_input_size: u64,
    ) -> Self {
        Self {
            settings,
            source,
            renderer,
            office,
            max_input_size,
            switch: moka::sync::Cache::builder()
                .max_capacity(10_000)
                .time_to_live(CACHE_TTL)
                .build(),
            page_counts: moka::sync::Cache::builder()
                .max_capacity(50_000)
                .time_to_live(Duration::from_secs(3600))
                .build(),
            pdfs: moka::future::Cache::builder()
                .weigher(|_, pdf: &Bytes| u32::try_from(pdf.len()).unwrap_or(u32::MAX))
                .max_capacity(max_input_size.max(PDF_CACHE_BYTES))
                .time_to_idle(PDF_TTL)
                .build(),
        }
    }

    /// Whether the current organization has secure view on. No tenant in
    /// scope (a wiring bug): off.
    async fn enabled(&self) -> Result<bool, DomainError> {
        let Some(tenant) = tenant_context::current() else {
            return Ok(false);
        };
        if let Some(hit) = self.switch.get(&tenant) {
            return Ok(hit);
        }
        let on = self.settings.get().await?.is_some_and(|s| s.enabled);
        self.switch.insert(tenant, on);
        Ok(on)
    }

    /// Whether the caller's organization has secure view on. For any
    /// signed-in member: it decides whether a client offers the role, and
    /// says nothing an administrator alone should know.
    pub async fn status(&self) -> Result<bool, DomainError> {
        self.enabled().await
    }

    async fn settings_dto(&self) -> Result<SecureViewSettingsDto, DomainError> {
        Ok(match self.settings.get().await? {
            Some(s) => SecureViewSettingsDto {
                enabled: s.enabled,
                updated_by: s.updated_by,
                updated_at: Some(s.updated_at),
            },
            None => SecureViewSettingsDto {
                enabled: false,
                updated_by: None,
                updated_at: None,
            },
        })
    }

    /// The caller's organization's switch, for its administrators.
    pub async fn get_settings_with_perms<C: AdminCallerPort, A: AuthorizationEngine>(
        &self,
        caller_id: Uuid,
        users: &C,
        authorization: &A,
    ) -> Result<SecureViewSettingsDto, DomainError> {
        users.require_admin_caller(authorization, caller_id).await?;
        self.settings_dto().await
    }

    /// Turn secure view on or off for the caller's organization.
    pub async fn set_settings_with_perms<C: AdminCallerPort, A: AuthorizationEngine>(
        &self,
        caller_id: Uuid,
        users: &C,
        authorization: &A,
        enabled: bool,
    ) -> Result<SecureViewSettingsDto, DomainError> {
        users.require_admin_caller(authorization, caller_id).await?;
        let tenant = tenant_context::current().ok_or_else(|| {
            DomainError::internal_error("SecureView", "no tenant in scope to set secure view for")
        })?;
        self.settings.set(enabled, caller_id).await?;
        self.switch.invalidate(&tenant);
        tracing::info!(
            target: "audit",
            event = "tenancy.secure_view_set",
            caller_id = %caller_id,
            tenant_id = %tenant,
            enabled,
            "secure view turned {}",
            if enabled { "on" } else { "off" },
        );
        self.settings_dto().await
    }

    /// `View` on the resource (404 for a stranger, by the engine), then
    /// the organization's switch (403).
    async fn require_view<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        viewer: &Viewer<'_>,
        resource: Resource,
    ) -> Result<(), DomainError> {
        authorization
            .require(Subject::User(viewer.id), Permission::View, resource)
            .await?;
        if self.enabled().await? {
            return Ok(());
        }
        tracing::info!(
            target: "audit",
            event = "secure_view.rejected",
            reason = "secure_view_off",
            caller_id = %viewer.id,
            resource_type = resource.type_str(),
            resource_id = %resource.id(),
            "👮🏻‍♂️ secure view refused: this organization has it turned off",
        );
        Err(DomainError::new(
            ErrorKind::AccessDenied,
            "SecureView",
            "this organization has turned secure view off",
        ))
    }

    fn file_resource(file_id: &str) -> Result<Resource, DomainError> {
        Uuid::parse_str(file_id)
            .map(Resource::File)
            .map_err(|_| DomainError::not_found("File", file_id))
    }

    fn folder_resource(folder_id: &str) -> Result<Resource, DomainError> {
        Uuid::parse_str(folder_id)
            .map(Resource::Folder)
            .map_err(|_| DomainError::not_found("Folder", folder_id))
    }

    /// What the renderer draws a file from: its content, for a kind that
    /// can be drawn and a size the renderer takes, or the PDF of it.
    async fn drawable_content(
        &self,
        file: &ViewableFile,
    ) -> Result<(ViewKind, Bytes), DomainError> {
        let kind = ViewKind::for_mime(&file.mime_type);
        if kind.is_none() && !self.office.extensions().await?.contains(&file_type(file)) {
            return Err(DomainError::cannot_preview(
                "this kind of file cannot be shown in a secure view",
            ));
        }
        if file.size > self.max_input_size {
            return Err(DomainError::cannot_preview(format!(
                "the file is too large to view (the limit is {} MB)",
                self.max_input_size / 1_000_000
            )));
        }
        match kind {
            Some(kind) => Ok((kind, self.source.content(&file.content_hash).await?)),
            None => Ok((ViewKind::Pdf, self.pdf_of(file).await?)),
        }
    }

    /// The PDF of an Office file. Whoever asks while it is being made
    /// waits for the same one.
    async fn pdf_of(&self, file: &ViewableFile) -> Result<Bytes, DomainError> {
        let (hash, ext) = look(file);
        self.pdfs
            .try_get_with((hash.clone(), ext.clone()), async {
                let content = self.source.content(&hash).await?;
                self.office.to_pdf(&ext, content, self.max_input_size).await
            })
            .await
            // Shared with the others who waited, so it cannot be moved out.
            .map_err(|e: Arc<DomainError>| DomainError::new(e.kind, e.entity_type, &*e.message))
    }

    async fn page_count(&self, file: &ViewableFile) -> Result<u32, DomainError> {
        if let Some(n) = self.page_counts.get(&look(file)) {
            return Ok(n);
        }
        let (kind, content) = self.drawable_content(file).await?;
        let n = self.renderer.page_count(kind, content).await?;
        self.page_counts.insert(look(file), n);
        Ok(n)
    }

    /// A file's name, kind and page count.
    pub async fn describe_with_perms<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        viewer: &Viewer<'_>,
        file_id: &str,
    ) -> Result<SecureViewFileDto, DomainError> {
        self.require_view(authorization, viewer, Self::file_resource(file_id)?)
            .await?;
        let file = self.source.file(file_id).await?;
        let kind = kind_of(&file, &self.office.extensions().await?);
        let (page_count, problem) = match kind {
            None => (None, None),
            Some(_) => match self.page_count(&file).await {
                Ok(n) => (Some(n), None),
                Err(e) if e.kind == ErrorKind::CannotPreview => (None, Some(e.message)),
                Err(e) => return Err(e),
            },
        };
        Ok(SecureViewFileDto {
            id: file.id,
            name: file.name,
            mime_type: file.mime_type,
            size: file.size,
            modified_at: file.modified_at,
            kind: kind.map(str::to_owned),
            page_count,
            problem,
        })
    }

    /// Page `page` (from 1) of a file, as PNG, with the viewer's name,
    /// email and the time drawn across it.
    pub async fn render_page_with_perms<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        viewer: &Viewer<'_>,
        file_id: &str,
        page: u32,
    ) -> Result<Vec<u8>, DomainError> {
        self.require_view(authorization, viewer, Self::file_resource(file_id)?)
            .await?;
        let file = self.source.file(file_id).await?;
        let (kind, content) = self.drawable_content(&file).await?;
        let png = self
            .renderer
            .render_page(kind, content, page, &watermark(viewer, chrono::Utc::now()))
            .await?;
        tracing::info!(
            target: "audit",
            event = "secure_view.page_viewed",
            caller_id = %viewer.id,
            file_id = %file.id,
            page,
            "secure view: page {page} of a file drawn for its viewer",
        );
        Ok(png)
    }

    /// A folder's folders and files, for someone who may view it.
    pub async fn list_folder_with_perms<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        viewer: &Viewer<'_>,
        folder_id: &str,
    ) -> Result<SecureViewFolderDto, DomainError> {
        self.require_view(authorization, viewer, Self::folder_resource(folder_id)?)
            .await?;
        let folder = self.source.folder(folder_id).await?;
        let (folders, files) = self.source.children(folder_id).await?;
        let office = self.office.extensions().await?;
        Ok(SecureViewFolderDto {
            id: folder.id,
            name: folder.name,
            folders: folders
                .into_iter()
                .map(|f| SecureViewFolderEntryDto {
                    id: f.id,
                    name: f.name,
                })
                .collect(),
            files: files
                .into_iter()
                .map(|f| SecureViewFileEntryDto {
                    kind: kind_of(&f, &office).map(str::to_owned),
                    id: f.id,
                    name: f.name,
                    mime_type: f.mime_type,
                    size: f.size,
                    modified_at: f.modified_at,
                })
                .collect(),
        })
    }
}

/// Lower case, as [`OfficePdfPort::extensions`]. Empty without one.
fn file_type(file: &ViewableFile) -> String {
    extension_of(&file.name)
}

fn look(file: &ViewableFile) -> Look {
    (file.content_hash.clone(), file_type(file))
}

/// How a file is shown, `None` when it is not. A picture or a PDF is drawn
/// as it is, also where an editor would open it.
fn kind_of(file: &ViewableFile, office: &BTreeSet<String>) -> Option<&'static str> {
    match ViewKind::for_mime(&file.mime_type) {
        Some(kind) => Some(kind.as_str()),
        None => office.contains(&file_type(file)).then_some(OFFICE_KIND),
    }
}

/// The text burnt into a page: who is looking and when, to the minute.
fn watermark(viewer: &Viewer<'_>, now: chrono::DateTime<chrono::Utc>) -> Watermark {
    let who = if viewer.email.trim().is_empty() || viewer.email == viewer.username {
        viewer.username.to_string()
    } else {
        format!("{} · {}", viewer.username, viewer.email)
    };
    Watermark {
        lines: vec![who, now.format("%Y-%m-%d %H:%M UTC").to_string()],
    }
}

#[async_trait]
impl SecureViewGatePort for SecureViewService {
    async fn role_enabled(&self) -> Result<bool, DomainError> {
        self.enabled().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::ports::authorization_ports::test_support::FakeEngine;
    use crate::application::ports::secure_view_ports::{
        MockOfficePdfPort, MockPageRendererPort, MockSecureViewSettingsStorePort,
        MockSecureViewSourcePort, StoredSecureViewSettings, ViewableFolder,
    };

    const FILE: &str = "6f1c2a1e-0000-4000-8000-000000000001";
    const PNG: &[u8] = b"\x89PNG";

    fn viewer() -> Viewer<'static> {
        Viewer {
            id: Uuid::from_u128(7),
            username: "ada",
            email: "ada@example.test",
        }
    }

    fn settings(enabled: Option<bool>) -> MockSecureViewSettingsStorePort {
        let mut s = MockSecureViewSettingsStorePort::new();
        s.expect_get().returning(move || {
            Ok(enabled.map(|enabled| StoredSecureViewSettings {
                enabled,
                updated_by: None,
                updated_at: chrono::Utc::now(),
            }))
        });
        s
    }

    fn pdf_source() -> MockSecureViewSourcePort {
        let mut src = MockSecureViewSourcePort::new();
        src.expect_file().returning(|id| {
            Ok(ViewableFile {
                id: id.to_string(),
                name: "plan.pdf".into(),
                mime_type: "application/pdf".into(),
                size: 10,
                modified_at: 0,
                content_hash: "h".into(),
            })
        });
        src.expect_content()
            .returning(|_| Ok(Bytes::from_static(b"%PDF")));
        src
    }

    fn service(
        enabled: Option<bool>,
        source: MockSecureViewSourcePort,
        renderer: MockPageRendererPort,
    ) -> SecureViewService {
        service_with(converter(&[]), enabled, source, renderer)
    }

    /// An Office editor that makes PDFs of these file types.
    fn converter(extensions: &'static [&'static str]) -> MockOfficePdfPort {
        let mut office = MockOfficePdfPort::new();
        office
            .expect_extensions()
            .returning(|| Ok(extensions.iter().map(|e| e.to_string()).collect()));
        office
    }

    fn service_with(
        office: MockOfficePdfPort,
        enabled: Option<bool>,
        source: MockSecureViewSourcePort,
        renderer: MockPageRendererPort,
    ) -> SecureViewService {
        SecureViewService::new(
            Arc::new(settings(enabled)),
            Arc::new(source),
            Arc::new(renderer),
            Arc::new(office),
            50_000_000,
        )
    }

    fn document(name: &'static str) -> ViewableFile {
        ViewableFile {
            id: FILE.into(),
            name: name.into(),
            mime_type: "application/octet-stream".into(),
            size: 10,
            modified_at: 0,
            content_hash: "h".into(),
        }
    }

    fn in_tenant<F: std::future::Future>(f: F) -> impl std::future::Future<Output = F::Output> {
        tenant_context::scope(TenantId(Uuid::from_u128(1)), f)
    }

    // The page a viewer gets carries their name, email and the time: the
    // renderer is handed exactly that watermark, never an empty one.
    #[tokio::test]
    async fn a_page_is_drawn_with_the_viewers_watermark() {
        let mut renderer = MockPageRendererPort::new();
        renderer
            .expect_render_page()
            .withf(|kind, _, page, mark| {
                *kind == ViewKind::Pdf
                    && *page == 2
                    && mark.lines[0] == "ada · ada@example.test"
                    && mark.lines[1].ends_with(" UTC")
            })
            .times(1)
            .returning(|_, _, _, _| Ok(PNG.to_vec()));
        let svc = service(Some(true), pdf_source(), renderer);
        let engine = FakeEngine::granting(vec![Subject::User(viewer().id)]);
        let png = in_tenant(svc.render_page_with_perms(&engine, &viewer(), FILE, 2))
            .await
            .unwrap();
        assert_eq!(png, PNG);
    }

    // A stranger gets the engine's 404 and the file is never read.
    #[tokio::test]
    async fn a_stranger_gets_not_found_and_nothing_is_read() {
        let mut source = MockSecureViewSourcePort::new();
        source.expect_file().never();
        source.expect_content().never();
        let mut renderer = MockPageRendererPort::new();
        renderer.expect_render_page().never();
        let svc = service(Some(true), source, renderer);
        let engine = FakeEngine::granting(vec![]);
        let err = in_tenant(svc.render_page_with_perms(&engine, &viewer(), FILE, 1))
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::NotFound);
    }

    // Off (never set, or turned off) refuses with 403 after the grant
    // check, and draws nothing.
    #[tokio::test]
    async fn nothing_is_drawn_while_the_organization_has_it_off() {
        for stored in [None, Some(false)] {
            let mut renderer = MockPageRendererPort::new();
            renderer.expect_render_page().never();
            let svc = service(stored, pdf_source(), renderer);
            let engine = FakeEngine::granting(vec![Subject::User(viewer().id)]);
            let err = in_tenant(svc.render_page_with_perms(&engine, &viewer(), FILE, 1))
                .await
                .unwrap_err();
            assert_eq!(err.kind, ErrorKind::AccessDenied, "{stored:?}");
        }
    }

    // Without an editor that converts it, an Office file is listed with kind
    // null and refused with CannotPreview, its content never read.
    #[tokio::test]
    async fn other_kinds_of_file_are_refused_unread() {
        let mut source = MockSecureViewSourcePort::new();
        source.expect_file().returning(|id| {
            Ok(ViewableFile {
                id: id.to_string(),
                name: "plan.docx".into(),
                mime_type:
                    "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
                        .into(),
                size: 10,
                modified_at: 0,
                content_hash: "h".into(),
            })
        });
        source.expect_content().never();
        let svc = service(Some(true), source, MockPageRendererPort::new());
        let engine = FakeEngine::granting(vec![Subject::User(viewer().id)]);
        let err = in_tenant(svc.render_page_with_perms(&engine, &viewer(), FILE, 1))
            .await
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::CannotPreview);
        let dto = in_tenant(svc.describe_with_perms(&engine, &viewer(), FILE))
            .await
            .unwrap();
        assert_eq!((dto.kind, dto.page_count, dto.problem), (None, None, None));
    }

    // An Office file is drawn from the PDF an editor makes of it, once for
    // all its pages and viewers, and the renderer never sees the original.
    // The converter is told the type, not the name: the PDF is shown for
    // every file with this content, and Collabora prints names into some.
    #[tokio::test]
    async fn an_office_file_is_drawn_from_one_pdf() {
        let mut source = MockSecureViewSourcePort::new();
        source
            .expect_file()
            .returning(|_| Ok(document("Plan.DOCX")));
        source
            .expect_content()
            .times(1)
            .returning(|_| Ok(Bytes::from_static(b"PK")));
        let mut office = converter(&["docx"]);
        office
            .expect_to_pdf()
            .withf(|ext, content, _| ext == "docx" && content.as_ref() == b"PK")
            .times(1)
            .returning(|_, _, _| Ok(Bytes::from_static(b"%PDF")));
        let mut renderer = MockPageRendererPort::new();
        renderer
            .expect_page_count()
            .withf(|kind, content| *kind == ViewKind::Pdf && content.as_ref() == b"%PDF")
            .times(1)
            .returning(|_, _| Ok(2));
        renderer
            .expect_render_page()
            .withf(|kind, content, _, mark| {
                *kind == ViewKind::Pdf
                    && content.as_ref() == b"%PDF"
                    && mark.lines[0] == "ada · ada@example.test"
            })
            .times(2)
            .returning(|_, _, _, _| Ok(PNG.to_vec()));
        let svc = service_with(office, Some(true), source, renderer);
        let engine = FakeEngine::granting(vec![Subject::User(viewer().id)]);
        let dto = in_tenant(svc.describe_with_perms(&engine, &viewer(), FILE))
            .await
            .unwrap();
        assert_eq!(
            (dto.kind.as_deref(), dto.page_count),
            (Some("office"), Some(2))
        );
        for page in 1..=2 {
            in_tenant(svc.render_page_with_perms(&engine, &viewer(), FILE, page))
                .await
                .unwrap();
        }
    }

    // A file the editor cannot read (a password) says why, as a broken PDF
    // does. An editor that is busy is an error to try again after, and is
    // not remembered.
    #[tokio::test]
    async fn an_office_file_that_cannot_be_converted_says_so() {
        let mut source = MockSecureViewSourcePort::new();
        source.expect_file().returning(|_| Ok(document("a.docx")));
        source
            .expect_content()
            .returning(|_| Ok(Bytes::from_static(b"PK")));
        let mut office = converter(&["docx"]);
        let mut answers = vec![
            DomainError::cannot_preview("the file has a password"),
            DomainError::transient_backend("OfficeEditor", "busy"),
        ];
        office
            .expect_to_pdf()
            .returning(move |_, _, _| Err(answers.pop().expect("asked twice")));
        let svc = service_with(office, Some(true), source, MockPageRendererPort::new());
        let engine = FakeEngine::granting(vec![Subject::User(viewer().id)]);
        let busy = in_tenant(svc.describe_with_perms(&engine, &viewer(), FILE)).await;
        assert_eq!(busy.unwrap_err().kind, ErrorKind::TransientBackend);
        let dto = in_tenant(svc.describe_with_perms(&engine, &viewer(), FILE))
            .await
            .unwrap();
        assert_eq!(dto.kind.as_deref(), Some("office"));
        assert_eq!(dto.problem.as_deref(), Some("the file has a password"));
    }

    // A folder says which files can be opened. A picture stays with the
    // page renderer, also where an editor would open it.
    #[tokio::test]
    async fn a_folder_offers_the_office_files_an_editor_converts() {
        let mut source = MockSecureViewSourcePort::new();
        source.expect_folder().returning(|id| {
            Ok(ViewableFolder {
                id: id.into(),
                name: "f".into(),
            })
        });
        source.expect_children().returning(|_| {
            let picture = ViewableFile {
                mime_type: "image/png".into(),
                ..document("photo.png")
            };
            Ok((
                vec![],
                vec![document("a.docx"), document("b.pages"), picture],
            ))
        });
        let svc = service_with(
            converter(&["docx", "png"]),
            Some(true),
            source,
            MockPageRendererPort::new(),
        );
        let engine = FakeEngine::granting(vec![Subject::User(viewer().id)]);
        let folder = in_tenant(svc.list_folder_with_perms(&engine, &viewer(), FILE))
            .await
            .unwrap();
        let kinds: Vec<_> = folder.files.iter().map(|f| f.kind.as_deref()).collect();
        assert_eq!(kinds, [Some("office"), None, Some("image")]);
    }

    // A file over the size limit is refused before its content is read.
    #[tokio::test]
    async fn a_file_over_the_limit_is_not_read() {
        let mut source = MockSecureViewSourcePort::new();
        source.expect_file().returning(|id| {
            Ok(ViewableFile {
                id: id.to_string(),
                name: "big.pdf".into(),
                mime_type: "application/pdf".into(),
                size: 50_000_001,
                modified_at: 0,
                content_hash: "h".into(),
            })
        });
        source.expect_content().never();
        let svc = service(Some(true), source, MockPageRendererPort::new());
        let engine = FakeEngine::granting(vec![Subject::User(viewer().id)]);
        let dto = in_tenant(svc.describe_with_perms(&engine, &viewer(), FILE))
            .await
            .unwrap();
        assert_eq!(dto.kind.as_deref(), Some("pdf"));
        assert!(dto.page_count.is_none());
        assert!(dto.problem.unwrap().contains("too large"));
    }

    // The page count is asked once per content, not once per look.
    #[tokio::test]
    async fn the_page_count_is_cached_by_content() {
        let mut renderer = MockPageRendererPort::new();
        renderer
            .expect_page_count()
            .times(1)
            .returning(|_, _| Ok(3));
        let svc = service(Some(true), pdf_source(), renderer);
        let engine = FakeEngine::granting(vec![Subject::User(viewer().id)]);
        for _ in 0..2 {
            let dto = in_tenant(svc.describe_with_perms(&engine, &viewer(), FILE))
                .await
                .unwrap();
            assert_eq!(dto.page_count, Some(3));
        }
    }

    // The gate the engine asks before writing a secure-viewer grant is
    // the same switch, per organization. (Outside a tenant scope a
    // single-tenant server reads the default tenant's switch and a
    // multi-tenant one reads none, per `tenant_context::current`. The mode
    // is process-wide, so it is not flipped here.)
    #[tokio::test]
    async fn the_grant_gate_follows_the_switch() {
        let on = service(
            Some(true),
            MockSecureViewSourcePort::new(),
            MockPageRendererPort::new(),
        );
        assert!(in_tenant(on.role_enabled()).await.unwrap());
        assert!(in_tenant(on.status()).await.unwrap());
        let off = service(
            None,
            MockSecureViewSourcePort::new(),
            MockPageRendererPort::new(),
        );
        assert!(!in_tenant(off.role_enabled()).await.unwrap());
        assert!(!in_tenant(off.status()).await.unwrap());
    }

    #[test]
    fn the_watermark_names_the_viewer_once_when_email_is_the_username() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-23T18:05:59Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let same = Viewer {
            id: Uuid::nil(),
            username: "x@example.test",
            email: "x@example.test",
        };
        assert_eq!(
            watermark(&same, now).lines,
            vec!["x@example.test", "2026-12-23 18:05 UTC"]
        );
    }
}
