use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::application::dtos::timestamp_helpers::{
    deserialize_flex_datetime_option, epoch_to_datetime,
};
use crate::domain::entities::share::{DropLimits, Share};

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ShareDto {
    pub id: String,
    pub item_id: String,
    pub item_name: Option<String>,
    pub item_type: String,
    pub token: String,
    pub url: String,
    pub has_password: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    /// Creation timestamp (RFC 3339 UTC).
    pub created_at: DateTime<Utc>,
    pub created_by: String,
    pub access_count: u64,
    /// `None` = unlimited.
    pub max_downloads: Option<u32>,
    pub download_count: u64,
    /// `read` (view and download) or `upload_only` (a drop: the visitor
    /// may add files to the folder and can see nothing in it).
    pub permission: String,
    /// The limits of an upload-only link. Absent on a `read` link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload: Option<ShareDropDto>,
}

/// Limits of an upload-only link (a drop).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct ShareDropDto {
    /// Largest single file the link accepts, bytes.
    pub max_file_bytes: u64,
    /// Cap on everything received through the link, bytes. `null` = none
    /// of its own; the drive, user and organisation quotas still apply.
    pub max_total_bytes: Option<u64>,
    /// Cap on the number of files received. `null` = none of its own.
    pub max_files: Option<u32>,
    /// Bytes received so far. Shown to the link's owner only: a visitor
    /// learns nothing about what others uploaded, not even how much.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_received: Option<u64>,
    /// Files received so far. Owner only, like `bytes_received`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_received: Option<u32>,
}

impl ShareDropDto {
    fn from_limits(d: &DropLimits) -> Self {
        Self {
            max_file_bytes: d.max_file_bytes,
            max_total_bytes: d.max_total_bytes,
            max_files: d.max_files,
            bytes_received: Some(d.bytes_received),
            files_received: Some(d.files_received),
        }
    }
}

/// What a successful drop upload answers.
///
/// Deliberately nothing about the stored file: not its id, and not its
/// name. A name collision is resolved by renaming, and echoing
/// `report (2).pdf` would tell the visitor that `report.pdf` already
/// exists in a folder they may not look into.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
pub struct DropReceiptDto {
    pub received: bool,
    /// Bytes the server stored for this upload.
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct CreateShareDto {
    pub item_id: String,
    pub item_name: Option<String>,
    pub item_type: String,
    pub password: Option<String>,
    /// Inbound request accepts an integer epoch second OR an RFC 3339
    /// string — see `timestamp_helpers::deserialize_flex_datetime_option`.
    /// Outbound serialization is always RFC 3339.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_flex_datetime_option"
    )]
    pub expires_at: Option<DateTime<Utc>>,
    /// Optional cap on content downloads. Omit or `null` for unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_downloads: Option<u32>,
    /// `read` (the default) or `upload_only`. Fixed at creation: a link
    /// never changes kind, so a URL handed out for uploads can never
    /// start serving the folder's content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<String>,
    /// Upload-only links: largest single file, bytes. Omit for the
    /// server's default (`OXICLOUD_DROP_DEFAULT_MAX_FILE_BYTES`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_file_bytes: Option<u64>,
    /// Upload-only links: cap on everything received, bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_total_bytes: Option<u64>,
    /// Upload-only links: cap on the number of files received.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_files: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct UpdateShareDto {
    pub password: Option<String>,
    /// See [`CreateShareDto::expires_at`] for the lenient wire contract.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_flex_datetime_option"
    )]
    pub expires_at: Option<DateTime<Utc>>,
    /// Absent leaves the cap alone; `null` removes it; a number sets it.
    // A double `Option` is required: plain `Option<u32>` maps absent and
    // `null` onto the same `None`, making "unlimited" unreachable.
    #[serde(default, deserialize_with = "present_option")]
    pub max_downloads: Option<Option<u32>>,
    /// Upload-only links: new per-file cap, bytes. Absent leaves it alone.
    #[serde(default)]
    pub max_file_bytes: Option<u64>,
    /// Upload-only links. Absent leaves it alone; `null` removes the cap.
    #[serde(default, deserialize_with = "present_option")]
    pub max_total_bytes: Option<Option<u64>>,
    /// Upload-only links. Absent leaves it alone; `null` removes the cap.
    #[serde(default, deserialize_with = "present_option")]
    pub max_files: Option<Option<u32>>,
}

impl UpdateShareDto {
    /// Whether this change opens `link` wider than it is now: a later end
    /// date, no password where there was one, or a higher or removed limit.
    ///
    /// Such a change is held to what a new link would need
    /// (`ShareService::require_link_allowed`). A change that only narrows
    /// the link, or replaces its password, is not.
    pub fn widens(&self, link: &Share) -> bool {
        let drop = link.drop_limits();
        // Compared as dates, not as whole seconds: rounding the request
        // down would let a link creep forward a fraction at a time.
        raises(
            link.expires_at().map(epoch_to_datetime),
            self.expires_at.map(Some),
        ) || (link.has_password() && self.password.as_deref() == Some(""))
            || raises(link.max_downloads(), self.max_downloads)
            || raises(
                drop.map(|d| d.max_file_bytes),
                self.max_file_bytes.map(Some),
            )
            || raises(drop.and_then(|d| d.max_total_bytes), self.max_total_bytes)
            || raises(drop.and_then(|d| d.max_files), self.max_files)
    }
}

/// Whether `requested` lifts the limit `current`. For both, an inner `None`
/// is "no limit", the widest there is; an absent request changes nothing.
fn raises<T: PartialOrd>(current: Option<T>, requested: Option<Option<T>>) -> bool {
    match (current, requested) {
        (None, _) | (_, None) => false,
        (Some(_), Some(None)) => true,
        (Some(current), Some(Some(requested))) => requested > current,
    }
}

pub(crate) fn present_option<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    T::deserialize(deserializer).map(Some)
}

impl ShareDto {
    pub fn from_entity(share: &Share, base_url: &str) -> Self {
        let url = format!("{}/s/{}", base_url, share.token());

        Self {
            id: share.id().to_string(),
            item_id: share.item_id().to_string(),
            item_name: share.item_name().map(|s| s.to_string()),
            item_type: share.item_type().to_string(),
            token: share.token().to_string(),
            url,
            has_password: share.has_password(),
            expires_at: share.expires_at().map(epoch_to_datetime),
            created_at: epoch_to_datetime(share.created_at()),
            created_by: share.created_by().to_string(),
            access_count: share.access_count(),
            max_downloads: share.max_downloads(),
            download_count: share.download_count(),
            permission: share.permission().as_str().to_string(),
            upload: share.drop_limits().map(ShareDropDto::from_limits),
        }
    }

    /// The view an anonymous visitor gets: the same link, without what
    /// others did through it. See [`ShareDropDto::bytes_received`].
    pub fn for_visitor(mut self) -> Self {
        if let Some(upload) = self.upload.as_mut() {
            upload.bytes_received = None;
            upload.files_received = None;
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::UpdateShareDto;
    use crate::domain::entities::share::{DropLimits, Share, ShareItemType, SharePermission};
    use uuid::Uuid;

    fn link() -> Share {
        Share::new(
            Uuid::nil().to_string(),
            None,
            ShareItemType::Folder,
            Uuid::nil(),
            None,
        )
        .unwrap()
    }

    fn widens(link: &Share, change: &str) -> bool {
        serde_json::from_str::<UpdateShareDto>(change)
            .unwrap()
            .widens(link)
    }

    /// Reported 2026-12: a link that had ended could be given a new end
    /// date where a new link was refused, because a change to a link met
    /// only two of the rules a new one meets. What counts as opening a
    /// link wider is decided here, one line per control.
    #[test]
    fn a_change_that_opens_a_read_link_wider_is_told_from_one_that_narrows_it() {
        let limited = link()
            .with_expires_at(Some(1_000))
            .with_max_downloads(Some(3))
            .with_password(Some("hash".to_string()));
        for wider in [
            r#"{"expires_at":1001}"#,
            r#"{"expires_at":"1970-01-01T00:16:40.5Z"}"#,
            r#"{"max_downloads":4}"#,
            r#"{"max_downloads":null}"#,
            r#"{"password":""}"#,
            // One widening part is enough, whatever comes with it.
            r#"{"expires_at":1,"max_downloads":null}"#,
        ] {
            assert!(widens(&limited, wider), "{wider}");
        }
        for not_wider in [
            "{}",
            r#"{"expires_at":1000}"#,
            r#"{"expires_at":999,"max_downloads":3,"password":"another"}"#,
            r#"{"max_downloads":2}"#,
            // `null` is read as "not mentioned" for these two.
            r#"{"expires_at":null,"password":null}"#,
        ] {
            assert!(!widens(&limited, not_wider), "{not_wider}");
        }
        // Nothing opens a link that has no limit any wider.
        for change in [
            r#"{"expires_at":33000000000}"#,
            r#"{"max_downloads":1000}"#,
            r#"{"max_downloads":null}"#,
            r#"{"password":""}"#,
        ] {
            assert!(!widens(&link(), change), "{change}");
        }
    }

    #[test]
    fn a_change_that_opens_an_upload_only_link_wider_is_told_from_one_that_narrows_it() {
        let limits = |max_total_bytes, max_files| DropLimits {
            max_file_bytes: 40,
            max_total_bytes,
            max_files,
            bytes_received: 0,
            files_received: 0,
        };
        let drop = |l| {
            link()
                .with_permission(SharePermission::UploadOnly)
                .with_drop_limits(Some(l))
        };
        let limited = drop(limits(Some(100), Some(4)));
        for wider in [
            r#"{"max_file_bytes":41}"#,
            r#"{"max_total_bytes":101}"#,
            r#"{"max_total_bytes":null}"#,
            r#"{"max_files":5}"#,
            r#"{"max_files":null}"#,
        ] {
            assert!(widens(&limited, wider), "{wider}");
        }
        assert!(!widens(
            &limited,
            r#"{"max_file_bytes":40,"max_total_bytes":99,"max_files":4}"#
        ));
        assert!(!widens(
            &drop(limits(None, None)),
            r#"{"max_total_bytes":5,"max_files":5}"#
        ));
    }

    #[test]
    fn update_share_dto_keeps_absent_null_and_number_apart() {
        let absent: UpdateShareDto = serde_json::from_str("{}").unwrap();
        assert_eq!(absent.max_downloads, None);

        let cleared: UpdateShareDto = serde_json::from_str(r#"{"max_downloads":null}"#).unwrap();
        assert_eq!(cleared.max_downloads, Some(None));

        let set: UpdateShareDto = serde_json::from_str(r#"{"max_downloads":5}"#).unwrap();
        assert_eq!(set.max_downloads, Some(Some(5)));
    }
}
