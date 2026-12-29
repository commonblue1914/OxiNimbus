//! What an AI app can do with a person's files: search them, list a
//! folder, read one. Nothing else.
//!
//! Every answer passes the same three questions, in this order, for every
//! file in it:
//!
//! 1. **May the person read it?** `Permission::Read` through the
//!    authorization engine, never `View`: someone a file is shown to
//!    view-only has no right to its text.
//! 2. **May it leave the organization?** Data protection's verdict for the
//!    audience [`EgressAudience::AiApp`], unless the organization decided
//!    that its AI apps count as inside. Members are normally never asked
//!    this; their AI app is not a member.
//! 3. **Is it still the content that was judged?** The text is handed out
//!    by content hash, and the hash is read again after the verdict.
//!
//! With the second question goes a drive's own rule: while AI apps count
//! as outside, a drive that forbids sharing, or sharing with people
//! outside, is closed to them ([`DrivePolicies::keeps_content_in`]).
//!
//! An answer never says more than the person could see in the web app:
//! a path stops at the folder that was shared with them, and the mark an
//! app carries from one page of a listing to the next is sealed
//! ([`CursorSeal`]), because it names the last row the database returned,
//! which can be one that was just left out.
//!
//! Left out, because data protection has no verdict for them: external
//! folders, earlier versions, comments, the trash and folders of partner
//! organizations.
//!
//! What an app read is in the audit log (`ai_connector.file_read`), what
//! it searched for is not.
//!
//! Design: `docs/architecture/ai-connector.md`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use aes_gcm::aead::{Aead, KeyInit, OsRng, Payload};
use aes_gcm::{AeadCore, Aes256Gcm, Key, Nonce};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, SecondsFormat, Utc};
use rand_core::RngCore;
use serde::Serialize;
use uuid::Uuid;

use crate::application::dtos::cursor::PageCursor;
use crate::application::dtos::file_dto::FileDto;
use crate::application::dtos::folder_dto::{
    FolderOrderBy, FolderResourceCursor, ListResourcesOptions,
};
use crate::application::dtos::search_dto::{SearchCriteriaDto, SearchTypeFilter};
use crate::application::ports::ai_connector_ports::{AiFileText, AiFileTextPort, AiProtectedFiles};
use crate::application::ports::authorization_ports::AuthorizationEngine;
use crate::application::ports::comment_ports::FileHead;
use crate::application::ports::dlp_ports::{EgressAudience, EgressGuardPort};
use crate::application::ports::inbound::SearchUseCase;
use crate::application::services::ai_oauth_wire::Addresses;
use crate::application::services::file_retrieval_service::FileRetrievalService;
use crate::application::services::folder_service::FolderService;
use crate::application::services::search_service::SearchService;
use crate::common::errors::{DomainError, ErrorKind};
use crate::domain::entities::dlp::EgressRefusal;
use crate::domain::entities::drive::DrivePolicies;
use crate::domain::repositories::drive_repository::{DriveRepository, DriveRepositoryError};
use crate::domain::services::authorization::{
    GrantCursor, Permission, Resource, ResourceKind, Subject,
};
use crate::infrastructure::repositories::pg::DrivePgRepository;

/// Results of one search. An assistant reads them all; more is noise.
const MAX_RESULTS: usize = 20;
/// Matches asked of search at a time. They are thinned out here, so more
/// are asked for than are shown.
const SEARCH_PAGE: usize = 200;
/// Pages looked through for matches the app may see. Without a second
/// page, the first 200 names in the alphabet decided: an organization
/// with that many protected invoices had no invoice an app could find.
const SEARCH_PAGES: usize = 5;
/// Only files: folders take the first places on a page, and where 200 of
/// them matched no file was found at all.
const SEARCH_FILTER: SearchTypeFilter = SearchTypeFilter::File;
/// Shorter queries match everything (the search index is made of triples).
const MIN_QUERY_BYTES: usize = 3;
const MAX_QUERY_CHARS: usize = 200;
const MAX_SNIPPET_CHARS: usize = 300;
const FOLDER_PAGE: usize = 100;
/// The place a cursor of the top level is sealed for.
const TOP: &str = "top";

/// One answer's share of a long text. Around 8,000 tokens, which leaves a
/// small local model room to think; Claude Code stops at 25,000.
pub const DEFAULT_CHARACTERS: usize = 30_000;
/// Claude's own limit for an answer is about 150,000.
pub const MAX_CHARACTERS: usize = 100_000;

/// Which of the two ways a model reads through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiDoor {
    /// An AI app the person connected (`/mcp`), by this connection.
    App { connection_id: Uuid },
    /// The built-in assistant: the organization's own choice of model,
    /// asked from the web app.
    Assistant,
}

/// On whose behalf, and through which door, a model asks.
#[derive(Debug, Clone, Copy)]
pub struct AiReader {
    pub user_id: Uuid,
    pub door: AiDoor,
    pub protected_files: AiProtectedFiles,
}

impl AiReader {
    fn subject(&self) -> Subject {
        Subject::User(self.user_id)
    }

    /// The audit line for text that went out. Each door has its own event,
    /// so that "what did AI apps read" and "what did the assistant read"
    /// are two filters, and the connector's stays what it was.
    fn note_read(&self, file_id: &str, offset: usize, characters: usize) {
        match self.door {
            AiDoor::App { connection_id } => tracing::info!(
                target: "audit",
                event = "ai_connector.file_read",
                user_id = %self.user_id,
                connection_id = %connection_id,
                file_id = %file_id,
                offset,
                characters,
                "an AI app read a file",
            ),
            AiDoor::Assistant => tracing::info!(
                target: "audit",
                event = "ai_assistant.file_read",
                user_id = %self.user_id,
                file_id = %file_id,
                offset,
                characters,
                "the AI assistant read a file",
            ),
        }
    }

    fn note_closed_drive(&self, resource_type: &'static str, resource_id: Uuid, drive_id: Uuid) {
        match self.door {
            AiDoor::App { connection_id } => tracing::info!(
                target: "audit",
                event = "ai_connector.read_refused",
                reason = "drive_keeps_content_in",
                user_id = %self.user_id,
                connection_id = %connection_id,
                resource_type,
                resource_id = %resource_id,
                drive_id = %drive_id,
                "👮🏻‍♂️ an AI app was refused: the drive's sharing rules keep its content in",
            ),
            AiDoor::Assistant => tracing::info!(
                target: "audit",
                event = "ai_assistant.read_refused",
                reason = "drive_keeps_content_in",
                user_id = %self.user_id,
                resource_type,
                resource_id = %resource_id,
                drive_id = %drive_id,
                "👮🏻‍♂️ the AI assistant was refused: the drive's sharing rules keep its content in",
            ),
        }
    }
}

/// Why an app does not get what it asked for, in words an assistant can
/// act on or pass on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiRefusal {
    SearchOff,
    QueryTooShort,
    UnknownFile,
    UnknownFolder,
    BadCursor,
    ExternalFolder,
    ViewOnly,
    /// In a vault: only the person's own browser can read it.
    Encrypted,
    Protected,
    /// Data protection has no verdict yet, or cannot be asked right now.
    NotCheckedYet,
    /// The drive's own rules keep what is in it from outsiders.
    DriveKeepsIn,
    /// Saved while it was being read, twice in a row.
    Changing,
    Empty,
    NoText {
        mime_type: String,
    },
    TooLarge,
    Busy,
    PastTheEnd {
        characters: usize,
    },
}

impl std::fmt::Display for AiRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SearchOff => {
                f.write_str("Search is switched off on this server. Use list_folder to find files.")
            }
            Self::QueryTooShort => f.write_str("Search for at least three characters."),
            Self::UnknownFile => f.write_str(
                "There is no file with this id that this person can open. \
                 Use an id from search or list_folder.",
            ),
            Self::UnknownFolder => f.write_str(
                "There is no folder with this id that this person can open. \
                 Use an id from list_folder, or leave it out to start at the top.",
            ),
            Self::BadCursor => f.write_str(
                "This cursor does not belong to this folder. Leave it out to start again.",
            ),
            Self::ExternalFolder => {
                f.write_str("This folder is on another storage system. AI apps cannot read it.")
            }
            Self::ViewOnly => f.write_str(
                "This file is shared with this person for viewing only. They can look at it in \
                 OxiNimbus, but AI apps cannot read it.",
            ),
            Self::Encrypted => f.write_str(
                "This is in an encrypted vault. Only the person's own browser can read it; the \
                 server and AI apps cannot.",
            ),
            Self::Protected => f.write_str(
                "The organization's data protection rules keep this file inside. AI apps cannot \
                 read it.",
            ),
            Self::NotCheckedYet => f.write_str(
                "The organization's data protection rules have not checked this file yet. Try \
                 again in a few minutes.",
            ),
            Self::DriveKeepsIn => f.write_str(
                "The sharing rules of this drive keep its files inside the organization. AI apps \
                 cannot read them.",
            ),
            Self::Changing => {
                f.write_str("This file is being changed right now. Try again in a moment.")
            }
            Self::Empty => f.write_str(
                "No text was found in this file. It may be a scan or a picture, or empty.",
            ),
            Self::NoText { mime_type } => {
                write!(
                    f,
                    "No text can be read from this kind of file ({mime_type})."
                )
            }
            Self::TooLarge => f.write_str("This file is too large to read text from."),
            Self::Busy => {
                f.write_str("The server is busy reading other documents. Try again in a moment.")
            }
            Self::PastTheEnd { characters } => {
                write!(
                    f,
                    "The offset is past the end: the text has {characters} characters."
                )
            }
        }
    }
}

type Answer<T> = Result<Result<T, AiRefusal>, DomainError>;

/// `search`'s answer. `results` with `id`, `title` and `url` is what
/// ChatGPT requires of a tool of this name.
#[derive(Debug, Serialize)]
pub struct SearchAnswer {
    pub results: Vec<SearchHit>,
    /// More files matched than are shown.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
    /// What to do with the results, said again beside them: a small model
    /// answers from the few words of a snippet and makes up the rest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_step: Option<&'static str>,
}

impl SearchAnswer {
    pub const READ_FIRST: &'static str = "These are files, not their text. Call fetch with the id of a file and read it \
         before you answer from it.";

    pub fn new(results: Vec<SearchHit>, more: bool) -> Self {
        let next_step = (!results.is_empty()).then_some(Self::READ_FIRST);
        Self {
            results,
            more,
            next_step,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct SearchHit {
    pub id: String,
    pub title: String,
    pub url: String,
    pub path: String,
    pub modified_at: String,
    /// Text around the match, when the match is inside the file. Between
    /// marks of omission, so that even a small model takes it for a piece.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
}

/// `fetch`'s answer, in the shape ChatGPT requires.
#[derive(Debug, Serialize)]
pub struct Document {
    pub id: String,
    pub title: String,
    pub text: String,
    pub url: String,
    pub metadata: DocumentMetadata,
}

#[derive(Debug, Serialize)]
pub struct DocumentMetadata {
    pub path: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub modified_at: String,
    /// Where `text` starts in the whole text, in characters.
    pub offset: usize,
    pub total_characters: usize,
    /// Ask again with this `offset` for the next part. Missing at the end.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<usize>,
    /// The file has more text than the server keeps.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cut_off: bool,
}

#[derive(Debug, Serialize)]
pub struct FolderListing {
    pub items: Vec<FolderItem>,
    /// Ask again with this `cursor` for more. Missing at the end.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    File,
    Folder,
}

#[derive(Debug, Serialize)]
pub struct FolderItem {
    pub kind: ItemKind,
    pub id: String,
    pub title: String,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<String>,
    /// Somebody else's, shared with this person.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
}

/// Makes the mark an app carries from one page of a listing to the next
/// unreadable to it.
///
/// The mark is the listing's own cursor: the name and id of the last row
/// the database returned. That row can be one the listing just left out (a
/// protected file, one shared for viewing only, one in a closed drive), and
/// an app that decodes the cursor learns its name. Sealed for one person
/// and one folder, it also opens nowhere else.
pub struct CursorSeal {
    cipher: Aes256Gcm,
}

const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

impl CursorSeal {
    /// From a secret that only this server and its other instances know,
    /// so that a cursor from one of them opens at the next. Without one
    /// (a test), a key that lasts as long as the process.
    pub fn new(server_secret: &[u8]) -> Self {
        let mut own = [0u8; 32];
        let material = if server_secret.is_empty() {
            OsRng.fill_bytes(&mut own);
            &own[..]
        } else {
            server_secret
        };
        let key = blake3::derive_key("oxicloud ai connector listing cursor v1", material);
        Self {
            cipher: Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&key)),
        }
    }

    fn bound_to(reader: Uuid, place: &str) -> Vec<u8> {
        format!("{reader}/{place}").into_bytes()
    }

    fn seal(&self, reader: Uuid, place: &str, cursor: &str) -> String {
        let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
        let sealed = self
            .cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: cursor.as_bytes(),
                    aad: &Self::bound_to(reader, place),
                },
            )
            // AES-GCM only fails on inputs of many gigabytes.
            .expect("sealing a cursor cannot fail");
        let mut out = Vec::with_capacity(NONCE_LEN + sealed.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&sealed);
        URL_SAFE_NO_PAD.encode(out)
    }

    /// `None` for anything [`Self::seal`] did not make for this person and
    /// this place.
    fn open(&self, reader: Uuid, place: &str, sealed: &str) -> Option<String> {
        let bytes = URL_SAFE_NO_PAD.decode(sealed.trim()).ok()?;
        if bytes.len() < NONCE_LEN + TAG_LEN {
            return None;
        }
        let (nonce, sealed) = bytes.split_at(NONCE_LEN);
        let cursor = self
            .cipher
            .decrypt(
                Nonce::from_slice(nonce),
                Payload {
                    msg: sealed,
                    aad: &Self::bound_to(reader, place),
                },
            )
            .ok()?;
        String::from_utf8(cursor).ok()
    }
}

pub struct AiFilesService {
    texts: Arc<dyn AiFileTextPort>,
    guard: Arc<dyn EgressGuardPort>,
    search: Option<Arc<SearchService>>,
    files: Arc<FileRetrievalService>,
    folders: Arc<FolderService>,
    drives: Arc<DrivePgRepository>,
    seal: CursorSeal,
}

fn drive_error(e: DriveRepositoryError) -> DomainError {
    DomainError::internal_error("Drive", format!("{e:?}"))
}

impl AiFilesService {
    pub fn new(
        texts: Arc<dyn AiFileTextPort>,
        guard: Arc<dyn EgressGuardPort>,
        search: Option<Arc<SearchService>>,
        files: Arc<FileRetrievalService>,
        folders: Arc<FolderService>,
        drives: Arc<DrivePgRepository>,
        seal: CursorSeal,
    ) -> Self {
        Self {
            texts,
            guard,
            search,
            files,
            folders,
            drives,
            seal,
        }
    }

    /// Of these files, the ones an app may be told about.
    ///
    /// The read check is asked for every page, also in a folder the person
    /// can read, where it says yes to all: it is one query for a member of
    /// the drive, and it is where data protection's rule for the person
    /// themselves (a guest) is applied. For somebody a folder was shared
    /// with it is a look at each file, at most a page of them.
    async fn visible<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        reader: &AiReader,
        file_ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, DomainError> {
        let readable = authorization
            .check_files_read_batch(reader.subject(), file_ids)
            .await?;
        if readable.is_empty() || reader.protected_files == AiProtectedFiles::Allow {
            return Ok(readable);
        }
        let rules = self
            .drives
            .policies_of_files(file_ids)
            .await
            .map_err(drive_error)?;
        // In the order asked, so that the audit log is in it too.
        let readable: Vec<Uuid> = file_ids
            .iter()
            .copied()
            .filter(|id| readable.contains(id) && open_to_outsiders(rules.get(id)))
            .collect();
        Ok(self
            .guard
            .files_allowed_out(EgressAudience::AiApp, reader.subject(), &readable)
            .await)
    }

    /// Of these folders, the ones in a drive that is not closed to apps.
    async fn open_folders(
        &self,
        reader: &AiReader,
        folder_ids: Vec<Uuid>,
    ) -> Result<Vec<Uuid>, DomainError> {
        if folder_ids.is_empty() || reader.protected_files == AiProtectedFiles::Allow {
            return Ok(folder_ids);
        }
        let rules = self
            .drives
            .policies_of_folders(&folder_ids)
            .await
            .map_err(drive_error)?;
        Ok(folder_ids
            .into_iter()
            .filter(|id| open_to_outsiders(rules.get(id)))
            .collect())
    }

    /// Says no, and why, where an app asked for something by name that its
    /// drive keeps in. What is merely left out of a list is not logged: a
    /// search would write a line for every file it passed over.
    fn refuse_closed_drive(
        reader: &AiReader,
        rules: &DrivePolicies,
        resource_type: &'static str,
        resource_id: Uuid,
        drive_id: Uuid,
    ) -> Option<AiRefusal> {
        if reader.protected_files == AiProtectedFiles::Allow || !rules.keeps_content_in() {
            return None;
        }
        reader.note_closed_drive(resource_type, resource_id, drive_id);
        Some(AiRefusal::DriveKeepsIn)
    }

    /// Whether an app may be shown the piece of text search found.
    ///
    /// Not where data protection decides: it decides on what a file says
    /// now, and the index can still hold what the file said before, such as
    /// the card number whose removal is why the file may go out again.
    async fn may_quote_the_index(&self, reader: &AiReader) -> bool {
        reader.protected_files == AiProtectedFiles::Allow || !self.guard.active().await
    }

    /// The person's own search, thinned out to what the app may know of.
    ///
    /// Search answers from a cache that a withdrawn permission does not
    /// empty, and finds names without asking data protection, so every hit
    /// is asked again here.
    pub async fn search_with_perms<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        reader: &AiReader,
        here: &Addresses,
        query: &str,
    ) -> Answer<SearchAnswer> {
        let Some(search) = &self.search else {
            return Ok(Err(AiRefusal::SearchOff));
        };
        let query: String = query.trim().chars().take(MAX_QUERY_CHARS).collect();
        if query.len() < MIN_QUERY_BYTES {
            return Ok(Err(AiRefusal::QueryTooShort));
        }
        let snippets = self.may_quote_the_index(reader).await;
        let query = query.as_str();
        let (results, more) = gather(
            |page: usize| {
                async move {
                    let found = search
                        .search(
                            SearchCriteriaDto {
                                name_contains: Some(query.to_string()),
                                type_filter: SEARCH_FILTER,
                                limit: SEARCH_PAGE,
                                offset: page * SEARCH_PAGE,
                                ..SearchCriteriaDto::default()
                            },
                            reader.user_id,
                        )
                        .await?;
                    // An id that is no UUID is a file on external storage.
                    let hits: Vec<(Uuid, Option<String>)> = found
                        .files
                        .iter()
                        .filter_map(|hit| {
                            Some((Uuid::parse_str(&hit.id).ok()?, hit.snippet.clone()))
                        })
                        .collect();
                    let ids: Vec<Uuid> = hits.iter().map(|(id, _)| *id).collect();
                    let visible = self.visible(authorization, reader, &ids).await?;
                    let hits = hits.into_iter().filter(|(id, _)| visible.contains(id));
                    Ok((hits.collect(), found.has_more))
                }
            },
            |wanted: Vec<(Uuid, Option<String>)>| {
                async move {
                    // Read again: search's cache keeps a file for minutes after
                    // it went into the trash or got another name, and this
                    // lookup knows neither.
                    let ids: Vec<String> = wanted.iter().map(|(id, _)| id.to_string()).collect();
                    let mut files: HashMap<String, FileDto> = self
                        .files
                        .get_files_by_ids(&ids)
                        .await?
                        .into_iter()
                        .map(|file| (file.id.clone(), file))
                        .collect();
                    Ok(wanted
                        .into_iter()
                        .filter_map(|(id, snippet)| {
                            let file = files.remove(&id.to_string())?;
                            Some(SearchHit {
                                url: file_page(here, file.folder_id.as_deref(), &file.id),
                                id: file.id,
                                title: file.name,
                                path: file.path,
                                modified_at: stamp(file.modified_at),
                                snippet: snippet.filter(|_| snippets).as_deref().map(glimpse),
                            })
                        })
                        .collect())
                }
            },
        )
        .await?;
        Ok(Ok(SearchAnswer::new(results, more)))
    }

    /// A file's text, or one part of it.
    pub async fn fetch_with_perms<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        reader: &AiReader,
        here: &Addresses,
        file_id: &str,
        offset: usize,
        max_characters: usize,
    ) -> Answer<Document> {
        let Ok(id) = Uuid::parse_str(file_id.trim()) else {
            return Ok(Err(AiRefusal::UnknownFile));
        };
        match authorization
            .require(reader.subject(), Permission::Read, Resource::File(id))
            .await
        {
            Ok(()) => {}
            Err(e) if e.kind == ErrorKind::NotFound => return Ok(Err(AiRefusal::UnknownFile)),
            // Known to the person, but not to read.
            Err(e) if e.kind == ErrorKind::AccessDenied => return Ok(Err(AiRefusal::ViewOnly)),
            // A vault's content is ciphertext to the server: said as what
            // it is, not as a failure of the server.
            Err(e) if e.kind == ErrorKind::ClientEncryptedUnsupported => {
                return Ok(Err(AiRefusal::Encrypted));
            }
            Err(e) => return Err(e),
        }
        let drive_id = match self.drives.get_drive_id_and_policies_for_file(id).await {
            Ok((drive_id, rules)) => {
                if let Some(refusal) =
                    Self::refuse_closed_drive(reader, &rules, "file", id, drive_id)
                {
                    return Ok(Err(refusal));
                }
                drive_id
            }
            Err(DriveRepositoryError::NotFound(_)) => return Ok(Err(AiRefusal::UnknownFile)),
            Err(e) => return Err(drive_error(e)),
        };
        let cleared = cleared_text(self.guard.as_ref(), self.texts.as_ref(), reader, id).await?;
        let (head, text, cut_off) = match cleared {
            Ok(cleared) => cleared,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let total_characters = text.chars().count();
        if offset > 0 && offset >= total_characters {
            return Ok(Err(AiRefusal::PastTheEnd {
                characters: total_characters,
            }));
        }
        let shown = part(&text, offset, max_characters.clamp(1, MAX_CHARACTERS));
        let end = offset + shown.chars().count();

        let id = id.to_string();
        let Some(file) = self
            .files
            .get_files_by_ids(std::slice::from_ref(&id))
            .await?
            .pop()
        else {
            return Ok(Err(AiRefusal::UnknownFile));
        };
        reader.note_read(&id, offset, end - offset);
        let folder = self.open_folder_of(authorization, reader, &file).await?;
        let path = match &folder {
            Some(folder) => {
                self.path_as_they_see_it(reader, drive_id, folder, &file)
                    .await?
            }
            None => head.name.clone(),
        };
        Ok(Ok(Document {
            url: file_page(here, folder.as_deref(), &id),
            text: shown.to_string(),
            metadata: DocumentMetadata {
                path,
                mime_type: head.mime_type,
                size_bytes: head.size,
                modified_at: stamp(file.modified_at),
                offset,
                total_characters,
                next_offset: (end < total_characters).then_some(end),
                cut_off,
            },
            title: head.name,
            id,
        }))
    }

    /// The folder a file is in, if the person can open it. If not, they
    /// were only handed the file, and where it lies is not theirs to know.
    async fn open_folder_of<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        reader: &AiReader,
        file: &FileDto,
    ) -> Result<Option<String>, DomainError> {
        let Some(folder) = file.folder_id.clone() else {
            return Ok(None);
        };
        let open = match Uuid::parse_str(&folder) {
            Ok(id) => self.reads_folder(authorization, reader, id).await?,
            Err(_) => false,
        };
        Ok(open.then_some(folder))
    }

    /// Where a file is, as far up as the person can see. A member of the
    /// drive sees all of it. Somebody a folder was shared with sees from
    /// that folder down: the folders above it were never shown to them,
    /// and their names (a customer, a case, a person) are not theirs to
    /// learn through an app either.
    async fn path_as_they_see_it(
        &self,
        reader: &AiReader,
        drive_id: Uuid,
        folder_id: &str,
        file: &FileDto,
    ) -> Result<String, DomainError> {
        let member = self
            .drives
            .list_readable_by(reader.user_id)
            .await
            .map_err(drive_error)?
            .iter()
            .any(|drive| drive.drive.id == drive_id);
        if member {
            return Ok(file.path.clone());
        }
        // The walk the web app's breadcrumb uses: it stops at the topmost
        // folder the person was given.
        let seen = match self
            .folders
            .get_ancestors_with_perms(folder_id, reader.subject(), false)
            .await
        {
            Ok(seen) => seen.ancestors,
            Err(e) if e.kind == ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        Ok(path_below(seen.iter().map(|f| f.name.as_str()), &file.name))
    }

    /// What is in a folder; without one, where to start: the person's
    /// drives and what others shared with them.
    pub async fn list_folder_with_perms<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        reader: &AiReader,
        here: &Addresses,
        folder_id: Option<&str>,
        cursor: Option<&str>,
    ) -> Answer<FolderListing> {
        match folder_id.map(str::trim).filter(|id| !id.is_empty()) {
            Some(id) => self.folder(authorization, reader, here, id, cursor).await,
            None => self.top(authorization, reader, here, cursor).await,
        }
    }

    async fn folder<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        reader: &AiReader,
        here: &Addresses,
        folder_id: &str,
        cursor: Option<&str>,
    ) -> Answer<FolderListing> {
        // Asked first: that a folder is external is only for those to know
        // who can open it.
        let Ok(id) = Uuid::parse_str(folder_id) else {
            return Ok(Err(AiRefusal::UnknownFolder));
        };
        // `require`, not `check`: an app that tries folder ids leaves a
        // line in the audit log, as it does with file ids.
        match authorization
            .require(reader.subject(), Permission::Read, Resource::Folder(id))
            .await
        {
            Ok(()) => {}
            Err(e) if matches!(e.kind, ErrorKind::NotFound | ErrorKind::AccessDenied) => {
                return Ok(Err(AiRefusal::UnknownFolder));
            }
            Err(e) if e.kind == ErrorKind::ClientEncryptedUnsupported => {
                return Ok(Err(AiRefusal::Encrypted));
            }
            Err(e) => return Err(e),
        }
        let mounts = self.folders.mount_router();
        if mounts.is_mount_id(folder_id) {
            return Ok(Err(AiRefusal::ExternalFolder));
        }
        // A folder tree is in one drive, so this answers for all below.
        match self.drives.get_drive_id_and_policies_for_folder(id).await {
            Ok((drive_id, rules)) => {
                if let Some(refusal) =
                    Self::refuse_closed_drive(reader, &rules, "folder", id, drive_id)
                {
                    return Ok(Err(refusal));
                }
            }
            Err(DriveRepositoryError::NotFound(_)) => return Ok(Err(AiRefusal::UnknownFolder)),
            Err(e) => return Err(drive_error(e)),
        }
        let place = id.to_string();
        let cursor = match cursor {
            None => None,
            Some(sealed) => match self
                .seal
                .open(reader.user_id, &place, sealed)
                .as_deref()
                .and_then(FolderResourceCursor::decode)
            {
                Some(cursor) => Some(cursor),
                None => return Ok(Err(AiRefusal::BadCursor)),
            },
        };
        let listed = self
            .folders
            .list_resources_paged_with_perms(
                folder_id,
                reader.subject(),
                ListResourcesOptions {
                    limit: FOLDER_PAGE,
                    cursor,
                    order_by: FolderOrderBy::Name,
                    kinds: Some(&[ResourceKind::Folder, ResourceKind::File]),
                    reverse: false,
                },
            )
            .await;
        let (rows, next_cursor) = match listed {
            Err(e) if e.kind == ErrorKind::NotFound => return Ok(Err(AiRefusal::UnknownFolder)),
            other => other?,
        };
        let file_ids: Vec<Uuid> = rows
            .iter()
            .filter(|r| r.resource_type == "file")
            .map(|r| r.id)
            .collect();
        let visible = self.visible(authorization, reader, &file_ids).await?;
        let items = rows
            .into_iter()
            .filter_map(|row| {
                let id = row.id.to_string();
                if row.resource_type == "file" {
                    visible.contains(&row.id).then(|| FolderItem {
                        kind: ItemKind::File,
                        url: file_page(here, Some(folder_id), &id),
                        id,
                        title: row.name,
                        mime_type: row.mime_type,
                        size_bytes: u64::try_from(row.size).ok(),
                        modified_at: Some(stamp(row.modified_at)),
                        shared: false,
                    })
                } else {
                    (!mounts.is_mount_id(&id)).then(|| folder_item(here, id, row.name, false))
                }
            })
            .collect();
        Ok(Ok(FolderListing {
            items,
            next_cursor: next_cursor.map(|c| self.seal.seal(reader.user_id, &place, &c)),
        }))
    }

    async fn top<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        reader: &AiReader,
        here: &Addresses,
        cursor: Option<&str>,
    ) -> Answer<FolderListing> {
        const BY_NAME: &str = "name";
        let cursor = match cursor {
            None => None,
            Some(sealed) => match self
                .seal
                .open(reader.user_id, TOP, sealed)
                .as_deref()
                .and_then(GrantCursor::decode)
            {
                Some(c) if c.order_by == BY_NAME && !c.reverse => Some(c),
                _ => return Ok(Err(AiRefusal::BadCursor)),
            },
        };
        let mounts = self.folders.mount_router();
        let mut items = Vec::new();
        if cursor.is_none() {
            let drives = self
                .drives
                .list_readable_by(reader.user_id)
                .await
                .map_err(drive_error)?;
            let closed = |rules: DrivePolicies| {
                reader.protected_files == AiProtectedFiles::Block && rules.keeps_content_in()
            };
            for drive in drives.iter() {
                let root = drive.drive.root_folder_id;
                let id = root.to_string();
                if !mounts.is_mount_id(&id)
                    && !closed(drive.drive.typed_policies())
                    && self.reads_folder(authorization, reader, root).await?
                {
                    let name = drive.root_folder_name.clone();
                    items.push(folder_item(here, id, name, false));
                }
            }
        }

        let (shared, next_cursor) = authorization
            .list_incoming_resources_paged(
                reader.subject(),
                &[ResourceKind::Folder, ResourceKind::File],
                FOLDER_PAGE as u32,
                cursor,
                BY_NAME,
                false,
            )
            .await?;
        // Grants for viewing only, and ones that have run out, are in this
        // list too.
        let mut folder_ids = Vec::new();
        let mut file_ids = Vec::new();
        for grant in &shared {
            match grant.resource_type {
                ResourceKind::File => file_ids.push(grant.resource_id),
                ResourceKind::Folder => {
                    let id = grant.resource_id;
                    if !mounts.is_mount_id(&id.to_string())
                        && self.reads_folder(authorization, reader, id).await?
                    {
                        folder_ids.push(id);
                    }
                }
                ResourceKind::Drive => {}
            }
        }
        let folder_ids: Vec<String> = self
            .open_folders(reader, folder_ids)
            .await?
            .iter()
            .map(Uuid::to_string)
            .collect();
        let visible = self.visible(authorization, reader, &file_ids).await?;
        let file_ids: Vec<String> = file_ids
            .iter()
            .filter(|id| visible.contains(id))
            .map(Uuid::to_string)
            .collect();
        // Neither lookup finds what is in the trash.
        let (folders, files) = tokio::try_join!(
            self.folders.get_folders_by_ids(&folder_ids),
            self.files.get_files_by_ids(&file_ids),
        )?;
        let mut found: HashMap<String, FolderItem> = folders
            .into_iter()
            .map(|f| (f.id.clone(), folder_item(here, f.id, f.name, true)))
            .collect();
        found.extend(files.into_iter().map(|f| {
            (
                f.id.clone(),
                FolderItem {
                    kind: ItemKind::File,
                    url: file_page(here, None, &f.id),
                    id: f.id,
                    title: f.name,
                    mime_type: Some(f.mime_type.to_string()),
                    size_bytes: Some(f.size),
                    modified_at: Some(stamp(f.modified_at)),
                    shared: true,
                },
            )
        }));
        items.extend(
            shared
                .iter()
                .filter_map(|grant| found.remove(&grant.resource_id.to_string())),
        );
        Ok(Ok(FolderListing {
            items,
            next_cursor: next_cursor.map(|c| self.seal.seal(reader.user_id, TOP, &c.encode())),
        }))
    }

    async fn reads_folder<A: AuthorizationEngine>(
        &self,
        authorization: &A,
        reader: &AiReader,
        id: Uuid,
    ) -> Result<bool, DomainError> {
        authorization
            .check(reader.subject(), Permission::Read, Resource::Folder(id))
            .await
    }
}

/// Walks search's pages until enough is found that an app may know of.
///
/// `page` gives what of one page of matches the app may see, and whether
/// search has matches after it; `still_there` reads a handful of them
/// again and gives back those that are still files. Stops at
/// [`MAX_RESULTS`] or after [`SEARCH_PAGES`] pages, and says whether there
/// is, or may be, more.
async fn gather<C, T, P, S>(
    mut page: impl FnMut(usize) -> P,
    mut still_there: impl FnMut(Vec<C>) -> S,
) -> Result<(Vec<T>, bool), DomainError>
where
    P: Future<Output = Result<(Vec<C>, bool), DomainError>>,
    S: Future<Output = Result<Vec<T>, DomainError>>,
{
    let mut results = Vec::with_capacity(MAX_RESULTS);
    let mut more = false;
    for number in 0..SEARCH_PAGES {
        let (candidates, has_more) = page(number).await?;
        let mut candidates = candidates.into_iter();
        loop {
            // One more than fits, to know whether there are more.
            let wanted: Vec<C> = candidates
                .by_ref()
                .take(MAX_RESULTS + 1 - results.len())
                .collect();
            if wanted.is_empty() {
                break;
            }
            for hit in still_there(wanted).await? {
                if results.len() == MAX_RESULTS {
                    return Ok((results, true));
                }
                results.push(hit);
            }
        }
        if results.len() == MAX_RESULTS || !has_more {
            return Ok((results, has_more));
        }
        // The last page looked at, and matches are left.
        more = number + 1 == SEARCH_PAGES;
    }
    Ok((results, more))
}

/// The text of a file the person may read, once the module's other two
/// questions have a yes as well.
async fn cleared_text(
    guard: &dyn EgressGuardPort,
    texts: &dyn AiFileTextPort,
    reader: &AiReader,
    file_id: Uuid,
) -> Answer<(FileHead, String, bool)> {
    // Once more if somebody saves in between: the second time round the
    // new content has been judged.
    for _ in 0..2 {
        let head = match texts.head(file_id).await {
            Err(e) if e.kind == ErrorKind::NotFound => return Ok(Err(AiRefusal::UnknownFile)),
            other => other?,
        };
        if reader.protected_files == AiProtectedFiles::Block {
            if let Err(refusal) = may_leave(guard, reader, file_id).await? {
                return Ok(Err(refusal));
            }
            let still = match texts.head(file_id).await {
                Err(e) if e.kind == ErrorKind::NotFound => {
                    return Ok(Err(AiRefusal::UnknownFile));
                }
                other => other?,
            };
            if still.content_hash != head.content_hash {
                continue;
            }
        }
        let judged_only = reader.protected_files == AiProtectedFiles::Block && guard.active().await;
        let answer = texts.text(&head, reader.user_id, judged_only).await?;
        // The text may be newer than the yes above (the file was read again
        // in between, as after an upgrade): asked again about what goes out.
        if judged_only && let Err(refusal) = may_leave(guard, reader, file_id).await? {
            return Ok(Err(refusal));
        }
        return Ok(match answer {
            AiFileText::Text { text, cut_off } => Ok((head, text, cut_off)),
            AiFileText::Empty => Err(AiRefusal::Empty),
            AiFileText::Unsupported => Err(AiRefusal::NoText {
                mime_type: head.mime_type,
            }),
            AiFileText::TooLarge => Err(AiRefusal::TooLarge),
            AiFileText::Busy => Err(AiRefusal::Busy),
        });
    }
    Ok(Err(AiRefusal::Changing))
}

/// Data protection's answer for this file and an AI app.
async fn may_leave(guard: &dyn EgressGuardPort, reader: &AiReader, file_id: Uuid) -> Answer<()> {
    match guard
        .require_file_out(EgressAudience::AiApp, reader.subject(), file_id)
        .await
    {
        Ok(()) => Ok(Ok(())),
        Err(e) if e.kind == ErrorKind::DataProtectionBlocked => {
            Ok(Err(if waits_for_a_verdict(&e) {
                AiRefusal::NotCheckedYet
            } else {
                AiRefusal::Protected
            }))
        }
        Err(e) => Err(e),
    }
}

/// The reasons that pass with time: no verdict yet, or nobody to ask.
const PASSING: [EgressRefusal; 2] = [EgressRefusal::NotScanned, EgressRefusal::DlpUnavailable];

/// Whether data protection refused only for now. A refusal carries its
/// reason as the sentence for the person who shares, and nothing else, so
/// that is what is compared; a test keeps those sentences apart from the
/// ones that mean "never".
fn waits_for_a_verdict(refusal: &DomainError) -> bool {
    PASSING
        .iter()
        .any(|reason| refusal.message == reason.message())
}

/// No rules found is no yes: the file went, or is not this organization's.
fn open_to_outsiders(rules: Option<&DrivePolicies>) -> bool {
    rules.is_some_and(|rules| !rules.keeps_content_in())
}

/// A path in the form the rest of the server writes it, of the folders a
/// person sees above a file.
fn path_below<'a>(folders: impl Iterator<Item = &'a str>, file_name: &'a str) -> String {
    let mut path = String::new();
    for name in folders.chain(std::iter::once(file_name)) {
        path.push('/');
        path.push_str(name);
    }
    path
}

/// What search found in a file, marked as the piece it is.
fn glimpse(found: &str) -> String {
    format!("… {} …", part(found.trim(), 0, MAX_SNIPPET_CHARS))
}

fn folder_item(here: &Addresses, id: String, title: String, shared: bool) -> FolderItem {
    FolderItem {
        kind: ItemKind::Folder,
        url: here.page(&format!("/files/{id}")),
        id,
        title,
        mime_type: None,
        size_bytes: None,
        modified_at: None,
        shared,
    }
}

/// The page of the web app that opens a file. Without a folder the person
/// can open, the list of what was shared with them does.
fn file_page(here: &Addresses, folder_id: Option<&str>, file_id: &str) -> String {
    here.page(&match folder_id {
        Some(folder) => format!("/files/{folder}?file={file_id}"),
        None => format!("/shared-with-me?file={file_id}"),
    })
}

fn stamp(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// `max` characters of `text` from character `offset` on.
fn part(text: &str, offset: usize, max: usize) -> &str {
    let at = |n: usize, from: usize| {
        text[from..]
            .char_indices()
            .nth(n)
            .map_or(text.len(), |(i, _)| from + i)
    };
    let start = at(offset, 0);
    &text[start..at(max, start)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;

    /// Says yes to everything, or no for one reason, and counts how often
    /// it was asked.
    struct Guard {
        refuses: Option<EgressRefusal>,
        /// How many questions get a yes before the refusal applies.
        yes_first: usize,
        asked: AtomicUsize,
    }

    #[async_trait]
    impl EgressGuardPort for Guard {
        async fn active(&self) -> bool {
            true
        }
        async fn files_allowed_out(
            &self,
            _: EgressAudience,
            _: Subject,
            ids: &[Uuid],
        ) -> HashSet<Uuid> {
            ids.iter()
                .copied()
                .filter(|_| self.refuses.is_none())
                .collect()
        }
        async fn require_file_out(
            &self,
            audience: EgressAudience,
            _: Subject,
            _: Uuid,
        ) -> Result<(), DomainError> {
            assert_eq!(audience, EgressAudience::AiApp);
            let before = self.asked.fetch_add(1, Ordering::SeqCst);
            match self.refuses {
                None => Ok(()),
                Some(_) if before < self.yes_first => Ok(()),
                // As data protection itself says no.
                Some(reason) => Err(DomainError::data_protection_blocked(
                    "File",
                    reason.message(),
                )),
            }
        }
        async fn require_subtree_out(
            &self,
            _: EgressAudience,
            _: Subject,
            _: Uuid,
        ) -> Result<(), DomainError> {
            unreachable!("an AI app reads one file at a time")
        }
        async fn require_version_out(
            &self,
            _: EgressAudience,
            _: Subject,
            _: Uuid,
        ) -> Result<(), DomainError> {
            unreachable!("an AI app gets no earlier versions")
        }
    }

    /// A file whose content is, at each look, the next of `contents`; the
    /// last one stays.
    struct File {
        contents: Vec<&'static str>,
        looks: AtomicUsize,
    }

    impl File {
        fn saved(contents: &[&'static str]) -> Self {
            Self {
                contents: contents.to_vec(),
                looks: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait]
    impl AiFileTextPort for File {
        async fn head(&self, id: Uuid) -> Result<FileHead, DomainError> {
            let look = self.looks.fetch_add(1, Ordering::SeqCst);
            let content = self.contents[look.min(self.contents.len() - 1)];
            if content.is_empty() {
                return Err(DomainError::not_found("File", id.to_string()));
            }
            Ok(FileHead {
                id,
                name: "a.txt".into(),
                mime_type: "text/plain".into(),
                size: 1,
                content_hash: content.into(),
                created_by: None,
                updated_by: None,
            })
        }
        async fn text(&self, head: &FileHead, _: Uuid, _: bool) -> Result<AiFileText, DomainError> {
            Ok(AiFileText::Text {
                text: format!("text of {}", head.content_hash),
                cut_off: false,
            })
        }
    }

    /// What an app gets, and how often data protection was asked.
    async fn read(
        contents: &[&'static str],
        protected_files: AiProtectedFiles,
        lets_out: bool,
    ) -> (Result<String, AiRefusal>, usize) {
        let refuses = (!lets_out).then_some(EgressRefusal::Labelled);
        read_past(contents, protected_files, refuses).await
    }

    async fn read_past(
        contents: &[&'static str],
        protected_files: AiProtectedFiles,
        refuses: Option<EgressRefusal>,
    ) -> (Result<String, AiRefusal>, usize) {
        read_with(contents, protected_files, refuses, 0).await
    }

    async fn read_with(
        contents: &[&'static str],
        protected_files: AiProtectedFiles,
        refuses: Option<EgressRefusal>,
        yes_first: usize,
    ) -> (Result<String, AiRefusal>, usize) {
        let guard = Guard {
            refuses,
            yes_first,
            asked: AtomicUsize::new(0),
        };
        let reader = AiReader {
            user_id: Uuid::nil(),
            door: AiDoor::Assistant,
            protected_files,
        };
        let answer = cleared_text(&guard, &File::saved(contents), &reader, Uuid::nil())
            .await
            .unwrap();
        (
            answer.map(|(_, text, _)| text),
            guard.asked.load(Ordering::SeqCst),
        )
    }

    #[tokio::test]
    async fn data_protection_decides_before_an_app_reads() {
        use AiProtectedFiles::{Allow, Block};
        // Asked before the text is fetched and once more after it.
        assert_eq!(read(&["a"], Block, true).await, (Ok("text of a".into()), 2));
        assert_eq!(
            read(&["a"], Block, false).await,
            (Err(AiRefusal::Protected), 1)
        );
        // The organization runs its own AI: nothing leaves.
        assert_eq!(
            read(&["a"], Allow, false).await,
            (Ok("text of a".into()), 0)
        );
    }

    // The file was cleared, then read again before its text was fetched
    // (as every file is after an upgrade), and the new verdict says no:
    // the text that was fetched is the new one and must not go out.
    #[tokio::test]
    async fn a_verdict_that_changed_while_the_text_was_fetched_counts() {
        use AiProtectedFiles::Block;
        assert_eq!(
            read_with(&["a"], Block, Some(EgressRefusal::Labelled), 1).await,
            (Err(AiRefusal::Protected), 2)
        );
        assert_eq!(
            read_with(&["a"], Block, Some(EgressRefusal::NotScanned), 1).await,
            (Err(AiRefusal::NotCheckedYet), 2)
        );
    }

    // The verdict is about the content the file had when it was asked for.
    // Without the second look, a save between the two hands an app content
    // nobody judged.
    #[tokio::test]
    async fn an_app_only_reads_content_that_was_judged() {
        use AiProtectedFiles::Block;
        assert_eq!(
            read(&["a", "b"], Block, true).await,
            (Ok("text of b".into()), 3)
        );
        assert_eq!(
            read(&["a", "b", "c", "d"], Block, true).await,
            (Err(AiRefusal::Changing), 2)
        );
        // Into the trash while it was judged.
        assert_eq!(
            read(&["a", ""], Block, true).await,
            (Err(AiRefusal::UnknownFile), 1)
        );
    }

    // "The rules keep this file inside" sent a person to their
    // administrator about a file that was merely new: its check had not
    // run yet, and a minute later the same question had another answer.
    #[tokio::test]
    async fn a_file_not_checked_yet_is_not_called_protected() {
        use AiProtectedFiles::Block;
        use EgressRefusal::*;
        for (reason, told) in [
            (NotScanned, AiRefusal::NotCheckedYet),
            (DlpUnavailable, AiRefusal::NotCheckedYet),
            (MatchedRule, AiRefusal::Protected),
            (Labelled, AiRefusal::Protected),
            (Unreadable, AiRefusal::Protected),
            (PartlyRead, AiRefusal::Protected),
            (OldVersion, AiRefusal::Protected),
        ] {
            let (answer, _) = read_past(&["a"], Block, Some(reason)).await;
            assert_eq!(answer, Err(told), "{reason:?}");
        }
        // The reason is told apart by its sentence. Two reasons that came
        // to share one would turn "never" into "try again".
        let lasting = [MatchedRule, Labelled, Unreadable, PartlyRead, OldVersion];
        for passing in PASSING {
            for lasting in lasting {
                assert_ne!(passing.message(), lasting.message());
            }
        }
        assert!(AiRefusal::NotCheckedYet.to_string().contains("Try again"));
    }

    // The cursor of a listing is the name and id of the last row the
    // database returned, in base64. When that row was a file the listing
    // had just left out (protected, or shared for viewing only), an app
    // that decoded next_cursor read the name it was not to see.
    #[test]
    fn a_cursor_tells_an_app_nothing_and_opens_only_where_it_was_made() {
        let seal = CursorSeal::new(b"a secret of this server");
        let (ada, ben) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let hidden = FolderResourceCursor {
            order_by: FolderOrderBy::Name,
            resource_id: Uuid::from_u128(77),
            sort_str: Some("salaries 2026.xlsx".into()),
            sort_int: Some(1),
            sort_ts: None,
            reverse: false,
        }
        .encode();
        let sealed = seal.seal(ada, "folder-1", &hidden);

        assert_eq!(
            seal.open(ada, "folder-1", &sealed).as_deref(),
            Some(&*hidden)
        );
        assert!(FolderResourceCursor::decode(&sealed).is_none());
        let bytes = URL_SAFE_NO_PAD.decode(&sealed).unwrap();
        let readable = String::from_utf8_lossy(&bytes);
        assert!(!readable.contains("salaries") && !sealed.contains(&hidden));
        assert!(!readable.contains(&Uuid::from_u128(77).to_string()));
        // Never the same twice: two pages cannot be compared either.
        assert_ne!(seal.seal(ada, "folder-1", &hidden), sealed);

        // Somebody else's, another folder's, another server's, one that
        // was changed, and what an app made up itself.
        assert_eq!(seal.open(ben, "folder-1", &sealed), None);
        assert_eq!(seal.open(ada, "folder-2", &sealed), None);
        assert_eq!(seal.open(ada, TOP, &sealed), None);
        let other = CursorSeal::new(b"another server");
        assert_eq!(other.open(ada, "folder-1", &sealed), None);
        let mut changed = sealed.clone();
        changed.replace_range(20..21, if &sealed[20..21] == "A" { "B" } else { "A" });
        assert_eq!(seal.open(ada, "folder-1", &changed), None);
        for made_up in ["", "x", "not base64!", &hidden] {
            assert_eq!(seal.open(ada, "folder-1", made_up), None, "{made_up}");
        }
        // Without a secret a server makes its own, not one anybody knows.
        let (one, two) = (CursorSeal::new(b""), CursorSeal::new(b""));
        assert_eq!(two.open(ada, TOP, &one.seal(ada, TOP, &hidden)), None);
    }

    // fetch gave the whole path of a file whenever its folder could be
    // read. Somebody who was given one folder learned the names of all the
    // folders above it, which the web app never shows them.
    #[test]
    fn a_path_starts_at_what_the_person_was_given() {
        assert_eq!(
            path_below(["Handover", "2026"].into_iter(), "notes.txt"),
            "/Handover/2026/notes.txt"
        );
        assert_eq!(path_below([].into_iter(), "notes.txt"), "/notes.txt");
    }

    #[test]
    fn a_drive_that_keeps_its_content_in_is_closed_to_apps() {
        let open = DrivePolicies::default();
        assert!(open_to_outsiders(Some(&open)));
        for closed in [
            DrivePolicies {
                forbid_sharing: true,
                ..DrivePolicies::default()
            },
            DrivePolicies {
                forbid_external_sharing: true,
                ..DrivePolicies::default()
            },
        ] {
            assert!(!open_to_outsiders(Some(&closed)));
        }
        // Links to anybody are another rule; an app reads for a member.
        let no_links = DrivePolicies {
            forbid_public_links: true,
            ..DrivePolicies::default()
        };
        assert!(open_to_outsiders(Some(&no_links)));
        // A file whose drive was not found is not let out.
        assert!(!open_to_outsiders(None));

        let reader = |protected_files| AiReader {
            user_id: Uuid::nil(),
            door: AiDoor::Assistant,
            protected_files,
        };
        let closed = DrivePolicies {
            forbid_external_sharing: true,
            ..DrivePolicies::default()
        };
        let refused = |reader: &AiReader, rules: &DrivePolicies| {
            AiFilesService::refuse_closed_drive(reader, rules, "file", Uuid::nil(), Uuid::nil())
        };
        assert_eq!(
            refused(&reader(AiProtectedFiles::Block), &closed),
            Some(AiRefusal::DriveKeepsIn)
        );
        assert_eq!(refused(&reader(AiProtectedFiles::Block), &open), None);
        // The organization runs its own AI: nothing leaves.
        assert_eq!(refused(&reader(AiProtectedFiles::Allow), &closed), None);
    }

    // A small model answered from the few words search showed it, as if
    // they were the file. Marked as a piece, it goes and reads.
    // Search used to look at its first page only: with 200 matches there
    // that the app may not see, a file the person can read was "not
    // found". Each case: pages of (visible matches, more after it), ids
    // that are gone by the second look, then what comes out.
    #[tokio::test]
    async fn search_reads_on_until_it_has_enough_or_nothing_is_left() {
        type Pages = Vec<(Vec<u32>, bool)>;
        type Case = (Pages, Vec<u32>, Vec<u32>, bool, usize);
        let cases: Vec<Case> = vec![
            // Nothing to see on the first page, one file on the second.
            (
                vec![(vec![], true), (vec![7], false)],
                vec![],
                vec![7],
                false,
                2,
            ),
            // More than fits: twenty, and the app is told there are more.
            (
                vec![((0..30).collect(), false)],
                vec![],
                (0..20).collect(),
                true,
                1,
            ),
            // Exactly twenty and nothing after them.
            (
                vec![((0..20).collect(), false)],
                vec![],
                (0..20).collect(),
                false,
                1,
            ),
            // Files in the trash do not take a place.
            (
                vec![((0..25).collect(), false)],
                (0..5).collect(),
                (5..25).collect(),
                false,
                1,
            ),
            // Five pages without enough: it stops, and says more may be there.
            (vec![(vec![1], true); 9], vec![], vec![1; 5], true, 5),
            // The last page allowed was also search's last.
            (
                vec![
                    (vec![], true),
                    (vec![], true),
                    (vec![], true),
                    (vec![], true),
                    (vec![2], false),
                ],
                vec![],
                vec![2],
                false,
                5,
            ),
        ];
        for (pages, gone, expected, more, asked) in cases {
            let mut calls = 0;
            let (pages, gone) = (&pages, &gone);
            let answer = gather(
                |number: usize| {
                    calls += 1;
                    async move { Ok(pages[number].clone()) }
                },
                |wanted: Vec<u32>| {
                    assert!(wanted.len() <= MAX_RESULTS + 1);
                    async move { Ok(wanted.into_iter().filter(|id| !gone.contains(id)).collect()) }
                },
            )
            .await
            .unwrap();
            assert_eq!(answer, (expected, more), "{pages:?}");
            assert_eq!(calls, asked, "{pages:?}");
        }
    }

    #[test]
    fn what_search_found_is_marked_as_a_piece() {
        assert_eq!(
            glimpse(" the heron lands at dawn "),
            "… the heron lands at dawn …"
        );
        assert_eq!(
            glimpse(&"é".repeat(MAX_SNIPPET_CHARS + 50)).chars().count(),
            MAX_SNIPPET_CHARS + 4
        );
        // Folders take the first places of a page: asked for all kinds,
        // search found no file once 200 folders matched.
        assert!(SEARCH_FILTER.includes_files() && !SEARCH_FILTER.includes_folders());
    }

    #[test]
    fn a_long_text_comes_in_parts_that_add_up() {
        let text = "aé日😀b".repeat(7);
        let total = text.chars().count();
        for size in [1, 3, 10, total, total + 5] {
            let mut offset = 0;
            let mut whole = String::new();
            while offset < total {
                let piece = part(&text, offset, size);
                assert!(piece.chars().count() <= size && !piece.is_empty());
                whole.push_str(piece);
                offset += piece.chars().count();
            }
            assert_eq!(whole, text);
        }
        assert_eq!(part(&text, total + 1, 5), "");
        assert_eq!(part("", 0, 5), "");
    }

    #[test]
    fn a_file_links_to_a_page_the_person_can_open() {
        let here = Addresses::new("https://cloud.example/base/");
        assert_eq!(
            file_page(&here, Some("f"), "x"),
            "https://cloud.example/base/files/f?file=x"
        );
        assert_eq!(
            file_page(&here, None, "x"),
            "https://cloud.example/base/shared-with-me?file=x"
        );
    }
}
