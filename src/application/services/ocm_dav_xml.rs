//! Reading a partner's WebDAV answers.
//!
//! When a person here opens a folder that another organization shared
//! with them, this server asks the partner (`PROPFIND`) and shows what
//! comes back. That answer is written by the partner's server, so every
//! value in it is untrusted text:
//!
//! * a listed entry must sit directly inside the folder that was asked
//!   for; anything else (a sibling, a parent, another host's URL) is
//!   dropped, so an answer cannot make the browser show, or later
//!   request, a path outside the share;
//! * names are plain text of bounded length with no separators or control
//!   characters;
//! * the parser does no DTD or entity processing (quick-xml never does),
//!   and stops at a fixed number of entries.
//!
//! Pure: bytes in, entries out. See
//! `docs/architecture/partner-sharing.md` § Shares we receive.

use chrono::{DateTime, Utc};
use quick_xml::Reader;
use quick_xml::events::Event;

/// The properties we ask a partner for: the basics of RFC 4918, plus the
/// three ways peers say what the recipient may do.
pub const PROPFIND_BODY: &str = concat!(
    r#"<?xml version="1.0" encoding="utf-8"?>"#,
    r#"<d:propfind xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns" "#,
    r#"xmlns:ocm="http://open-cloud-mesh.org/ns" "#,
    r#"xmlns:ocs="http://open-collaboration-services.org/ns">"#,
    "<d:prop><d:resourcetype/><d:getcontentlength/><d:getlastmodified/>",
    "<d:getetag/><d:getcontenttype/><oc:permissions/>",
    "<ocm:share-permissions/><ocs:share-permissions/></d:prop></d:propfind>"
);

const MAX_NAME_LEN: usize = 255;
const MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DavXmlError {
    #[error("the answer is not a WebDAV multistatus document")]
    NotMultistatus,
    #[error("the answer lists more than {0} entries")]
    TooManyEntries(usize),
    #[error("the answer does not describe the item that was asked for")]
    NoSelf,
}

/// One item of a partner's listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteEntry {
    /// The last path segment, decoded. Empty for the listed item itself.
    pub name: String,
    pub is_folder: bool,
    pub size: Option<u64>,
    pub modified: Option<DateTime<Utc>>,
    pub etag: Option<String>,
    pub content_type: Option<String>,
    /// What the partner says the recipient may do, when it says.
    pub can_write: Option<bool>,
}

/// A `PROPFIND` answer: the item that was asked for, and with `Depth: 1`
/// what is directly inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteListing {
    pub item: RemoteEntry,
    pub children: Vec<RemoteEntry>,
}

#[derive(Default)]
struct RawResponse {
    href: Option<String>,
    ok: PropSet,
    /// Properties of the propstat being read, and whether its status was
    /// 2xx (no status line counts as OK).
    current: PropSet,
    current_status_ok: Option<bool>,
}

#[derive(Default, Clone)]
struct PropSet {
    is_folder: bool,
    size: Option<u64>,
    modified: Option<DateTime<Utc>>,
    etag: Option<String>,
    content_type: Option<String>,
    can_write: Option<bool>,
}

impl PropSet {
    fn merge(&mut self, other: PropSet) {
        self.is_folder |= other.is_folder;
        self.size = other.size.or(self.size.take());
        self.modified = other.modified.or(self.modified.take());
        self.etag = other.etag.or(self.etag.take());
        self.content_type = other.content_type.or(self.content_type.take());
        self.can_write = other.can_write.or(self.can_write.take());
    }
}

/// Parse a multistatus answer to a `PROPFIND` on `request_path` (the
/// path of the request URL, still percent-encoded).
pub fn parse_multistatus(
    xml: &[u8],
    request_path: &str,
    max_entries: usize,
) -> Result<RemoteListing, DavXmlError> {
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().trim_text(true);

    let mut stack: Vec<Vec<u8>> = Vec::new();
    let mut responses: Vec<RawResponse> = Vec::new();
    let mut current: Option<RawResponse> = None;
    let mut text = String::new();
    let mut saw_multistatus = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let name = e.local_name().as_ref().to_ascii_lowercase();
                if stack.len() >= MAX_DEPTH {
                    return Err(DavXmlError::NotMultistatus);
                }
                if stack.is_empty() {
                    if name != b"multistatus" {
                        return Err(DavXmlError::NotMultistatus);
                    }
                    saw_multistatus = true;
                }
                if name == b"response" && stack.len() == 1 {
                    if responses.len() > max_entries {
                        return Err(DavXmlError::TooManyEntries(max_entries));
                    }
                    current = Some(RawResponse::default());
                }
                if name == b"propstat"
                    && let Some(r) = current.as_mut()
                {
                    r.current = PropSet::default();
                    r.current_status_ok = None;
                }
                if name == b"collection"
                    && stack.last().is_some_and(|p| p == b"resourcetype")
                    && let Some(r) = current.as_mut()
                {
                    r.current.is_folder = true;
                }
                stack.push(name);
                text.clear();
            }
            Ok(Event::Empty(e)) => {
                let name = e.local_name().as_ref().to_ascii_lowercase();
                if stack.is_empty() {
                    return Err(DavXmlError::NotMultistatus);
                }
                if name == b"collection"
                    && stack.last().is_some_and(|p| p == b"resourcetype")
                    && let Some(r) = current.as_mut()
                {
                    r.current.is_folder = true;
                }
            }
            Ok(Event::Text(t)) => {
                if let Ok(decoded) = t.decode() {
                    push_bounded(&mut text, &decoded);
                }
            }
            Ok(Event::CData(t)) => {
                if let Ok(decoded) = t.decode() {
                    push_bounded(&mut text, &decoded);
                }
            }
            Ok(Event::GeneralRef(r)) => {
                // Character references and the five predefined entities;
                // anything else (a custom entity) contributes nothing.
                if let Ok(Some(ch)) = r.resolve_char_ref() {
                    if !text.is_empty() || !ch.is_whitespace() {
                        text.push(ch);
                    }
                } else if let Ok(name) = r.decode()
                    && let Some(resolved) = quick_xml::escape::resolve_predefined_entity(&name)
                {
                    push_bounded(&mut text, resolved);
                }
            }
            Ok(Event::End(_)) => {
                let Some(name) = stack.pop() else {
                    return Err(DavXmlError::NotMultistatus);
                };
                let value = std::mem::take(&mut text);
                let value = value.trim();
                if let Some(r) = current.as_mut() {
                    let in_prop = stack.iter().any(|p| p == b"prop");
                    match name.as_slice() {
                        b"href" if stack.last().is_some_and(|p| p == b"response") => {
                            r.href.get_or_insert_with(|| value.to_string());
                        }
                        b"status" if stack.last().is_some_and(|p| p == b"propstat") => {
                            r.current_status_ok = Some(status_is_ok(value));
                        }
                        b"propstat" => {
                            if r.current_status_ok.unwrap_or(true) {
                                let done = std::mem::take(&mut r.current);
                                r.ok.merge(done);
                            }
                        }
                        b"getcontentlength" if in_prop => r.current.size = value.parse().ok(),
                        b"getlastmodified" if in_prop => {
                            r.current.modified = DateTime::parse_from_rfc2822(value)
                                .ok()
                                .map(|d| d.with_timezone(&Utc));
                        }
                        b"getetag" if in_prop => {
                            let etag = value.trim_matches('"');
                            if !etag.is_empty() && etag.len() <= 255 {
                                r.current.etag = Some(etag.to_string());
                            }
                        }
                        b"getcontenttype" if in_prop => {
                            if !value.is_empty() && value.len() <= 255 && value.is_ascii() {
                                r.current.content_type = Some(value.to_string());
                            }
                        }
                        b"permissions" if in_prop => {
                            r.current.can_write =
                                r.current.can_write.or(oc_permissions_can_write(value));
                        }
                        b"share-permissions" if in_prop => {
                            if let Some(w) = share_permissions_can_write(value) {
                                r.current.can_write = Some(w);
                            }
                        }
                        _ => {}
                    }
                }
                if name == b"response"
                    && stack.len() == 1
                    && let Some(done) = current.take()
                {
                    responses.push(done);
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(_) => return Err(DavXmlError::NotMultistatus),
        }
    }
    if !saw_multistatus || !stack.is_empty() {
        return Err(DavXmlError::NotMultistatus);
    }

    let base = decoded_path(request_path).ok_or(DavXmlError::NoSelf)?;
    let mut item = None;
    let mut children = Vec::new();
    for response in responses {
        let Some(path) = response.href.as_deref().and_then(decoded_path) else {
            continue;
        };
        let props = response.ok;
        let entry = |name: String| RemoteEntry {
            name,
            is_folder: props.is_folder,
            size: props.size,
            modified: props.modified,
            etag: props.etag.clone(),
            content_type: props.content_type.clone(),
            can_write: props.can_write,
        };
        if path == base {
            item.get_or_insert_with(|| entry(String::new()));
            continue;
        }
        // Directly inside the requested folder, and nowhere else.
        let Some(rest) = path
            .strip_prefix(base.as_str())
            .and_then(|r| r.strip_prefix('/'))
            .or_else(|| {
                if base.is_empty() {
                    path.strip_prefix('/')
                } else {
                    None
                }
            })
        else {
            continue;
        };
        if is_safe_name(rest) {
            children.push(entry(rest.to_string()));
        }
    }
    let item = item.ok_or(DavXmlError::NoSelf)?;
    if children.len() > max_entries {
        return Err(DavXmlError::TooManyEntries(max_entries));
    }
    Ok(RemoteListing { item, children })
}

fn push_bounded(text: &mut String, more: &str) {
    // No property we read is longer than a URL.
    if text.len() + more.len() <= 8192 {
        text.push_str(more);
    }
}

fn status_is_ok(line: &str) -> bool {
    line.split_whitespace()
        .nth(1)
        .is_some_and(|code| code.len() == 3 && code.starts_with('2'))
}

/// The path of an `href` (an absolute path or an absolute URL), percent-
/// decoded once, without a trailing slash. `None` when it is not a path
/// that could name something: dot segments, empty segments, a backslash,
/// a control character, or bytes that are not UTF-8.
fn decoded_path(href: &str) -> Option<String> {
    let path = match href.split_once("://") {
        Some((scheme, rest))
            if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") =>
        {
            &rest[rest.find('/')?..]
        }
        Some(_) => return None,
        None => href,
    };
    let path = path.split(['?', '#']).next().unwrap_or(path);
    if !path.starts_with('/') {
        return None;
    }
    let mut out = String::with_capacity(path.len());
    for segment in path.trim_end_matches('/').split('/').skip(1) {
        let decoded = percent_encoding::percent_decode_str(segment)
            .decode_utf8()
            .ok()?;
        if !is_safe_name(&decoded) {
            return None;
        }
        out.push('/');
        out.push_str(&decoded);
    }
    Some(out)
}

/// A single path segment that is safe to show and to send back: not
/// empty, not a dot segment, no separator, no control character, at most
/// 255 bytes.
pub fn is_safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
}

/// ownCloud's `oc:permissions` letters: `W` write a file, `C`/`K` create
/// a file or folder inside.
fn oc_permissions_can_write(value: &str) -> Option<bool> {
    if value.is_empty() || value.len() > 16 || !value.bytes().all(|b| b.is_ascii_uppercase()) {
        return None;
    }
    Some(value.contains(['W', 'C', 'K']))
}

/// `share-permissions` in either namespace: OCM's JSON array of words, or
/// OCS's bit mask (2 update, 4 create).
fn share_permissions_can_write(value: &str) -> Option<bool> {
    if value.starts_with('[') {
        let words: Vec<String> = serde_json::from_str(value).ok()?;
        return Some(words.iter().any(|w| w == "write"));
    }
    let mask: u32 = value.parse().ok()?;
    Some(mask & (2 | 4) != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOLDER: &str = r#"<?xml version="1.0"?>
<d:multistatus xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns" xmlns:ocm="http://open-cloud-mesh.org/ns">
  <d:response>
    <d:href>/dav/ocm/5e2d/</d:href>
    <d:propstat>
      <d:prop>
        <d:resourcetype><d:collection/></d:resourcetype>
        <d:getlastmodified>Thu, 24 Dec 2026 10:00:00 GMT</d:getlastmodified>
        <d:getetag>"root-etag"</d:getetag>
        <oc:permissions>SRDNVCK</oc:permissions>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
    <d:propstat>
      <d:prop><d:getcontentlength/><d:getcontenttype/></d:prop>
      <d:status>HTTP/1.1 404 Not Found</d:status>
    </d:propstat>
  </d:response>
  <d:response>
    <d:href>/dav/ocm/5e2d/Quarterly%20report.pdf</d:href>
    <d:propstat>
      <d:prop>
        <d:resourcetype/>
        <d:getcontentlength>48213</d:getcontentlength>
        <d:getlastmodified>Wed, 23 Dec 2026 08:30:00 GMT</d:getlastmodified>
        <d:getetag>"abc123"</d:getetag>
        <d:getcontenttype>application/pdf</d:getcontenttype>
        <oc:permissions>SRDNVW</oc:permissions>
      </d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
  <d:response>
    <d:href>/dav/ocm/5e2d/Drafts/</d:href>
    <d:propstat>
      <d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop>
      <d:status>HTTP/1.1 200 OK</d:status>
    </d:propstat>
  </d:response>
</d:multistatus>"#;

    #[test]
    fn a_folder_listing_is_read() {
        let listing = parse_multistatus(FOLDER.as_bytes(), "/dav/ocm/5e2d", 100).unwrap();
        assert!(listing.item.is_folder);
        assert_eq!(listing.item.etag.as_deref(), Some("root-etag"));
        assert_eq!(listing.item.can_write, Some(true));
        // A 404 propstat contributes nothing.
        assert_eq!(listing.item.size, None);
        assert_eq!(listing.children.len(), 2);
        let file = &listing.children[0];
        assert_eq!(file.name, "Quarterly report.pdf");
        assert!(!file.is_folder);
        assert_eq!(file.size, Some(48213));
        assert_eq!(file.content_type.as_deref(), Some("application/pdf"));
        assert_eq!(file.etag.as_deref(), Some("abc123"));
        assert_eq!(
            file.modified.unwrap().to_rfc3339(),
            "2026-12-23T08:30:00+00:00"
        );
        assert_eq!(file.can_write, Some(true));
        let folder = &listing.children[1];
        assert_eq!(folder.name, "Drafts");
        assert!(folder.is_folder);
        assert_eq!(folder.can_write, None);
    }

    #[test]
    fn the_request_path_may_be_encoded_or_end_in_a_slash() {
        let xml = FOLDER.replace("/dav/ocm/5e2d", "/dav/ocm/my%20share");
        for request in [
            "/dav/ocm/my%20share",
            "/dav/ocm/my%20share/",
            "/dav/ocm/my share",
        ] {
            let listing = parse_multistatus(xml.as_bytes(), request, 100).unwrap();
            assert_eq!(listing.children.len(), 2, "{request}");
        }
    }

    #[test]
    fn absolute_hrefs_and_other_prefixes_are_understood() {
        let xml = FOLDER.replace("<d:href>/dav", "<d:href>https://cloud.example/dav");
        let listing = parse_multistatus(xml.as_bytes(), "/dav/ocm/5e2d", 100).unwrap();
        assert_eq!(listing.children.len(), 2);
        // Unprefixed element names (a default namespace) read the same.
        let bare = FOLDER.replace("d:", "").replace("xmlns:d=", "xmlns=");
        let listing = parse_multistatus(bare.as_bytes(), "/dav/ocm/5e2d", 100).unwrap();
        assert_eq!(listing.children.len(), 2);
    }

    // The answer is the partner's. It must not be able to list, and so
    // make the browser request, anything outside the folder asked for.
    #[test]
    fn entries_outside_the_requested_folder_are_dropped() {
        let outside = |href: &str| {
            let xml = FOLDER.replace("/dav/ocm/5e2d/Drafts/", href);
            let listing = parse_multistatus(xml.as_bytes(), "/dav/ocm/5e2d", 100).unwrap();
            listing
                .children
                .iter()
                .map(|c| c.name.clone())
                .collect::<Vec<_>>()
        };
        for href in [
            "/dav/ocm/other-share/secret.txt",
            "/dav/ocm/5e2d/../other/secret.txt",
            "/dav/ocm/5e2d/%2e%2e/secret.txt",
            "/dav/ocm/5e2d/a/b/too-deep.txt",
            "/dav/ocm/5e2d-suffix/file.txt",
            "/dav/ocm/5e2d/a%2Fb",
            "/dav/ocm/5e2d/a%5Cb",
            "/dav/ocm/5e2d/bad%00name",
            "/dav/ocm/5e2d/bad%0Aname",
            "/dav/ocm/5e2d//",
            "/",
            "ftp://cloud.example/dav/ocm/5e2d/x",
            "relative/path",
            "/dav/ocm/5e2d/%FF%FE",
        ] {
            assert_eq!(outside(href), ["Quarterly report.pdf"], "{href}");
        }
    }

    #[test]
    fn a_file_answer_has_no_children() {
        let xml = r#"<d:multistatus xmlns:d="DAV:" xmlns:ocs="http://open-collaboration-services.org/ns">
          <d:response><d:href>/public.php/webdav/</d:href><d:propstat><d:prop>
            <d:resourcetype/><d:getcontentlength>12</d:getcontentlength>
            <ocs:share-permissions>1</ocs:share-permissions>
          </d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
        </d:multistatus>"#;
        let listing = parse_multistatus(xml.as_bytes(), "/public.php/webdav", 10).unwrap();
        assert!(!listing.item.is_folder);
        assert_eq!(listing.item.size, Some(12));
        assert_eq!(listing.item.can_write, Some(false));
        assert!(listing.children.is_empty());
    }

    #[test]
    fn permissions_are_read_in_every_form_peers_use() {
        assert_eq!(oc_permissions_can_write("SRDNVCK"), Some(true));
        assert_eq!(oc_permissions_can_write("SRDNVW"), Some(true));
        assert_eq!(oc_permissions_can_write("SR"), Some(false));
        assert_eq!(oc_permissions_can_write(""), None);
        assert_eq!(oc_permissions_can_write("not letters"), None);
        assert_eq!(
            share_permissions_can_write(r#"["share","read","write"]"#),
            Some(true)
        );
        assert_eq!(share_permissions_can_write(r#"["read"]"#), Some(false));
        assert_eq!(share_permissions_can_write("31"), Some(true));
        assert_eq!(share_permissions_can_write("17"), Some(false));
        assert_eq!(share_permissions_can_write("x"), None);
    }

    #[test]
    fn escaped_text_is_decoded() {
        let xml = FOLDER.replace("Quarterly%20report.pdf", "Q&amp;A%20&#x263A;.pdf");
        let listing = parse_multistatus(xml.as_bytes(), "/dav/ocm/5e2d", 100).unwrap();
        assert_eq!(listing.children[0].name, "Q&A ☺.pdf");
    }

    #[test]
    fn answers_that_are_not_listings_are_refused() {
        for bad in [
            "",
            "<html><body>Sign in</body></html>",
            "{\"error\":\"nope\"}",
            "<d:multistatus xmlns:d=\"DAV:\"><d:response>",
            "<d:error xmlns:d=\"DAV:\"/>",
        ] {
            assert_eq!(
                parse_multistatus(bad.as_bytes(), "/dav/ocm/5e2d", 100),
                Err(DavXmlError::NotMultistatus),
                "{bad:?}"
            );
        }
        // A well-formed listing of something else.
        assert_eq!(
            parse_multistatus(FOLDER.as_bytes(), "/dav/ocm/another", 100),
            Err(DavXmlError::NoSelf)
        );
    }

    #[test]
    fn a_listing_is_capped() {
        assert_eq!(
            parse_multistatus(FOLDER.as_bytes(), "/dav/ocm/5e2d", 1),
            Err(DavXmlError::TooManyEntries(1))
        );
        assert!(parse_multistatus(FOLDER.as_bytes(), "/dav/ocm/5e2d", 2).is_ok());
    }

    #[test]
    fn a_custom_entity_expands_to_nothing() {
        let xml = format!(
            "<!DOCTYPE x [<!ENTITY big \"{}\">]>{}",
            "A".repeat(100),
            FOLDER
                .replace("Quarterly%20report.pdf", "x&big;&big;.pdf")
                .replace("<?xml version=\"1.0\"?>", "")
        );
        let listing = parse_multistatus(xml.as_bytes(), "/dav/ocm/5e2d", 100).unwrap();
        assert_eq!(listing.children[0].name, "x.pdf");
    }

    #[test]
    fn safe_names() {
        assert!(is_safe_name("report.pdf"));
        assert!(is_safe_name("Ünïcode ☺"));
        for bad in ["", ".", "..", "a/b", "a\\b", "a\u{0}b", "a\nb"] {
            assert!(!is_safe_name(bad), "{bad:?}");
        }
        assert!(!is_safe_name(&"a".repeat(256)));
    }
}
