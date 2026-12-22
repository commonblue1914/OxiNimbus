//! ICAP client (RFC 3507): one `RESPMOD` per scan, the content sent as an
//! encapsulated HTTP response body in chunked encoding, `Allow: 204` so a
//! clean answer carries no body.
//!
//! Reading the answer, as ICAP antivirus servers write it (c-icap's
//! virus_scan with ClamAV, and the commercial gateways OPSWAT documents):
//!
//! * `204 No Content` → clean.
//! * `200 OK` with a threat header (`X-Infection-Found`, `X-Virus-ID`,
//!   `X-Violations-Found`, `X-Blocked-Reason`, or `X-Response-Info:
//!   Blocked`) → infected.
//! * `200 OK` whose encapsulated HTTP response is not 2xx (the server
//!   replaced the content with a block page) → infected.
//! * `200 OK` otherwise (the content handed back unchanged) → clean.
//! * anything else (4xx, 5xx, unreadable) → a scanner error: the upload
//!   is refused, never passed.

use async_trait::async_trait;
use futures::StreamExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{BoxedStream, CONNECT_TIMEOUT};
use crate::application::ports::antivirus_ports::{
    ScanBody, ScanFailure, ScanFailureKind, ScanVerdict, VirusScannerPort,
};

/// Longest ICAP header block (plus encapsulated HTTP headers) read.
const MAX_HEADERS: usize = 64 * 1024;

pub struct IcapScanner {
    /// `host:port` to connect to.
    authority: String,
    /// `host[:port]` for the `Host` header.
    host: String,
    /// The request line's URI.
    uri: String,
}

impl IcapScanner {
    /// `url`: `icap://host[:port]` (default port 1344); `service`: the
    /// service name (`avscan`).
    pub fn new(url: &str, service: &str) -> Result<Self, String> {
        let rest = url.trim().strip_prefix("icap://").ok_or_else(|| {
            format!("OXICLOUD_ANTIVIRUS_ICAP_URL={url:?} must start with icap://")
        })?;
        // A service in the URL's path wins over the separate setting, as
        // in `icap://host:1344/avscan`.
        let (host, path) = match rest.split_once('/') {
            Some((host, path)) => (host, path.trim_matches('/')),
            None => (rest, ""),
        };
        if host.is_empty() {
            return Err(format!("OXICLOUD_ANTIVIRUS_ICAP_URL={url:?} names no host"));
        }
        let authority = if host
            .rsplit_once(':')
            .is_some_and(|(_, p)| p.parse::<u16>().is_ok())
        {
            host.to_owned()
        } else {
            format!("{host}:1344")
        };
        let service = if path.is_empty() {
            service.trim_matches('/')
        } else {
            path
        };
        Ok(Self {
            uri: format!("icap://{authority}/{service}"),
            host: host.to_owned(),
            authority,
        })
    }

    async fn connect(&self) -> Result<BoxedStream, ScanFailure> {
        match tokio::time::timeout(
            CONNECT_TIMEOUT,
            tokio::net::TcpStream::connect(&self.authority),
        )
        .await
        {
            Ok(Ok(s)) => Ok(Box::pin(s)),
            Ok(Err(e)) => Err(ScanFailure::new(
                ScanFailureKind::Unreachable,
                format!("ICAP {}: {e}", self.authority),
            )),
            Err(_) => Err(ScanFailure::new(
                ScanFailureKind::Unreachable,
                format!(
                    "ICAP {}: no connection within {} s",
                    self.authority,
                    CONNECT_TIMEOUT.as_secs()
                ),
            )),
        }
    }

    /// The ICAP head and the two encapsulated HTTP header blocks.
    fn request_head(&self, len: u64) -> Vec<u8> {
        let req_hdr = "GET /upload HTTP/1.1\r\nHost: oxicloud\r\n\r\n";
        let res_hdr = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\n\r\n"
        );
        let mut head = format!(
            "RESPMOD {uri} ICAP/1.0\r\n\
             Host: {host}\r\n\
             User-Agent: oxicloud-antivirus\r\n\
             Allow: 204\r\n\
             Encapsulated: req-hdr=0, res-hdr={res_at}, res-body={body_at}\r\n\
             \r\n",
            uri = self.uri,
            host = self.host,
            res_at = req_hdr.len(),
            body_at = req_hdr.len() + res_hdr.len(),
        )
        .into_bytes();
        head.extend_from_slice(req_hdr.as_bytes());
        head.extend_from_slice(res_hdr.as_bytes());
        head
    }
}

/// An ICAP answer's status, headers and what follows them.
struct IcapResponse {
    status: u16,
    headers: Vec<(String, String)>,
    rest: Vec<u8>,
}

impl IcapResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

async fn read_response(conn: &mut BoxedStream) -> Result<IcapResponse, ScanFailure> {
    let protocol =
        |what: String| ScanFailure::new(ScanFailureKind::Protocol, format!("ICAP: {what}"));
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(end) = header_end(&buf) {
            break end;
        }
        if buf.len() > MAX_HEADERS {
            return Err(protocol("header block too large".into()));
        }
        let n = conn
            .read(&mut chunk)
            .await
            .map_err(|e| protocol(e.to_string()))?;
        if n == 0 {
            return Err(protocol(format!(
                "connection closed after {} bytes of answer",
                buf.len()
            )));
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let status = status_line
        .strip_prefix("ICAP/1.0 ")
        .and_then(|s| s.get(..3))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| protocol(format!("status line {status_line:?}")))?;
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect();
    Ok(IcapResponse {
        status,
        headers,
        rest: buf[end..].to_vec(),
    })
}

/// The threat a `200` names in its headers, if any.
fn threat_from_headers(resp: &IcapResponse) -> Option<String> {
    if let Some(v) = resp.header("X-Infection-Found") {
        // `Type=0; Resolution=2; Threat=Eicar-Signature;`
        let threat = v
            .split(';')
            .filter_map(|p| p.trim().split_once('='))
            .find(|(k, _)| k.eq_ignore_ascii_case("Threat"))
            .map(|(_, t)| t.trim().to_owned())
            .filter(|t| !t.is_empty());
        return Some(threat.unwrap_or_else(|| v.to_owned()));
    }
    for name in ["X-Virus-ID", "X-Violations-Found", "X-Blocked-Reason"] {
        if let Some(v) = resp.header(name) {
            let v = v.trim();
            return Some(if v.is_empty() {
                format!("blocked ({name})")
            } else {
                v.to_owned()
            });
        }
    }
    if resp
        .header("X-Response-Info")
        .is_some_and(|v| v.eq_ignore_ascii_case("blocked"))
    {
        return Some("blocked by the ICAP server".to_owned());
    }
    None
}

/// The encapsulated HTTP status of a `200`, read from `res-hdr`.
async fn encapsulated_http_status(
    conn: &mut BoxedStream,
    resp: &IcapResponse,
) -> Result<Option<u16>, ScanFailure> {
    let Some(encapsulated) = resp.header("Encapsulated") else {
        return Ok(None);
    };
    let offset = |name: &str| {
        encapsulated
            .split(',')
            .filter_map(|p| p.trim().split_once('='))
            .find(|(k, _)| k.trim() == name)
            .and_then(|(_, v)| v.trim().parse::<usize>().ok())
    };
    let Some(res_hdr) = offset("res-hdr") else {
        return Ok(None);
    };
    let mut buf = resp.rest.clone();
    let mut chunk = [0u8; 4096];
    while header_end(&buf[res_hdr.min(buf.len())..]).is_none() {
        if buf.len() > MAX_HEADERS {
            break;
        }
        match conn.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let block = String::from_utf8_lossy(&buf[res_hdr.min(buf.len())..]);
    Ok(block
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok()))
}

#[async_trait]
impl VirusScannerPort for IcapScanner {
    fn name(&self) -> &'static str {
        "icap"
    }

    async fn scan(&self, mut body: ScanBody, len: u64) -> Result<ScanVerdict, ScanFailure> {
        let mut conn = self.connect().await?;
        let protocol =
            |e: std::io::Error| ScanFailure::new(ScanFailureKind::Protocol, format!("ICAP: {e}"));

        conn.write_all(&self.request_head(len))
            .await
            .map_err(protocol)?;
        let mut sent: u64 = 0;
        while let Some(chunk) = body.next().await {
            let chunk = chunk
                .map_err(|e| ScanFailure::new(ScanFailureKind::ContentUnreadable, e.to_string()))?;
            if chunk.is_empty() {
                continue;
            }
            conn.write_all(format!("{:x}\r\n", chunk.len()).as_bytes())
                .await
                .map_err(protocol)?;
            conn.write_all(&chunk).await.map_err(protocol)?;
            conn.write_all(b"\r\n").await.map_err(protocol)?;
            sent += chunk.len() as u64;
        }
        if sent != len {
            return Err(ScanFailure::new(
                ScanFailureKind::ContentUnreadable,
                format!("read {sent} of {len} bytes for the scan"),
            ));
        }
        conn.write_all(b"0\r\n\r\n").await.map_err(protocol)?;
        conn.flush().await.map_err(protocol)?;

        let resp = read_response(&mut conn).await?;
        match resp.status {
            204 => Ok(ScanVerdict::Clean),
            200 => {
                if let Some(threat) = threat_from_headers(&resp) {
                    return Ok(ScanVerdict::Infected { threat });
                }
                match encapsulated_http_status(&mut conn, &resp).await? {
                    Some(code) if !(200..300).contains(&code) => Ok(ScanVerdict::Infected {
                        threat: format!("blocked by the ICAP server (HTTP {code})"),
                    }),
                    _ => Ok(ScanVerdict::Clean),
                }
            }
            other => Err(ScanFailure::new(
                ScanFailureKind::Protocol,
                format!("ICAP answered {other}"),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use tokio::net::TcpListener;

    #[test]
    fn urls_take_a_default_port_and_service() {
        let s = IcapScanner::new("icap://127.0.0.1:1344", "avscan").unwrap();
        assert_eq!(s.authority, "127.0.0.1:1344");
        assert_eq!(s.uri, "icap://127.0.0.1:1344/avscan");
        let s = IcapScanner::new("icap://scanner", "/srv_clamav/").unwrap();
        assert_eq!(s.authority, "scanner:1344");
        assert_eq!(s.uri, "icap://scanner:1344/srv_clamav");
        let s = IcapScanner::new("icap://scanner:11344/virus_scan", "avscan").unwrap();
        assert_eq!(s.uri, "icap://scanner:11344/virus_scan");
        assert!(IcapScanner::new("http://scanner", "avscan").is_err());
        assert!(IcapScanner::new("icap:///avscan", "avscan").is_err());
    }

    /// An ICAP stand-in: reads the request (head + chunked body to the
    /// terminating zero chunk), records the de-chunked body, answers with
    /// `answer`.
    async fn fake_icap(listener: TcpListener, answer: &'static [u8]) -> (String, Vec<u8>) {
        let (mut s, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        // ICAP head + req-hdr + res-hdr: three blank-line-terminated blocks.
        let mut blocks = 0;
        let mut pos = 0;
        while blocks < 3 {
            let n = s.read(&mut chunk).await.unwrap();
            buf.extend_from_slice(&chunk[..n]);
            while let Some(end) = header_end(&buf[pos..]) {
                pos += end;
                blocks += 1;
                if blocks == 3 {
                    break;
                }
            }
        }
        let head = String::from_utf8_lossy(&buf[..pos]).into_owned();
        let mut rest = buf[pos..].to_vec();
        let mut body = Vec::new();
        loop {
            let Some(line_end) = rest.windows(2).position(|w| w == b"\r\n") else {
                let n = s.read(&mut chunk).await.unwrap();
                rest.extend_from_slice(&chunk[..n]);
                continue;
            };
            let size =
                usize::from_str_radix(std::str::from_utf8(&rest[..line_end]).unwrap(), 16).unwrap();
            while rest.len() < line_end + 2 + size + 2 {
                let n = s.read(&mut chunk).await.unwrap();
                rest.extend_from_slice(&chunk[..n]);
            }
            body.extend_from_slice(&rest[line_end + 2..line_end + 2 + size]);
            rest.drain(..line_end + 2 + size + 2);
            if size == 0 {
                break;
            }
        }
        s.write_all(answer).await.unwrap();
        (head, body)
    }

    async fn scan_with(
        answer: &'static [u8],
    ) -> (Result<ScanVerdict, ScanFailure>, String, Vec<u8>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(fake_icap(listener, answer));
        let scanner = IcapScanner::new(&format!("icap://{addr}"), "avscan").unwrap();
        let body: ScanBody = Box::pin(futures::stream::iter(vec![
            Ok(Bytes::from_static(b"hello ")),
            Ok(Bytes::from_static(b"world")),
        ]));
        let verdict = scanner.scan(body, 11).await;
        let (head, got) = server.await.unwrap();
        (verdict, head, got)
    }

    #[tokio::test]
    async fn a_204_is_clean_and_the_body_arrives_whole() {
        let (verdict, head, body) = scan_with(b"ICAP/1.0 204 No Content\r\n\r\n").await;
        assert_eq!(verdict.unwrap(), ScanVerdict::Clean);
        assert_eq!(body, b"hello world");
        assert!(head.starts_with("RESPMOD icap://127.0.0.1:"), "{head}");
        assert!(head.contains("/avscan ICAP/1.0\r\n"), "{head}");
        assert!(head.contains("Allow: 204\r\n"), "{head}");
        assert!(head.contains("Content-Length: 11\r\n"), "{head}");
    }

    /// c-icap's virus_scan answer to EICAR.
    #[tokio::test]
    async fn an_infection_header_is_infected() {
        let (verdict, _, _) = scan_with(
            b"ICAP/1.0 200 OK\r\nX-Infection-Found: Type=0; Resolution=2; Threat=Eicar-Signature;\r\nEncapsulated: res-hdr=0, res-body=19\r\n\r\nHTTP/1.1 403 Forbidden\r\n\r\n",
        )
        .await;
        assert_eq!(
            verdict.unwrap(),
            ScanVerdict::Infected {
                threat: "Eicar-Signature".into()
            }
        );
    }

    /// A gateway that replaces the content with a block page and names
    /// nothing in its headers.
    #[tokio::test]
    async fn a_replaced_response_is_blocked() {
        let (verdict, _, _) = scan_with(
            b"ICAP/1.0 200 OK\r\nEncapsulated: res-hdr=0, res-body=24\r\n\r\nHTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n",
        )
        .await;
        assert!(matches!(verdict.unwrap(), ScanVerdict::Infected { .. }));
    }

    /// A 200 that hands the content back unchanged is clean.
    #[tokio::test]
    async fn an_unchanged_200_is_clean() {
        let (verdict, _, _) = scan_with(
            b"ICAP/1.0 200 OK\r\nEncapsulated: res-hdr=0, res-body=19\r\n\r\nHTTP/1.1 200 OK\r\n\r\n",
        )
        .await;
        assert_eq!(verdict.unwrap(), ScanVerdict::Clean);
    }

    /// An ICAP error is a refusal, never a pass.
    #[tokio::test]
    async fn an_icap_error_is_a_failure() {
        let (verdict, _, _) = scan_with(b"ICAP/1.0 500 Server Error\r\n\r\n").await;
        assert_eq!(verdict.unwrap_err().kind, ScanFailureKind::Protocol);
    }
}
