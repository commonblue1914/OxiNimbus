//! clamd client: `zINSTREAM` over a Unix socket or TCP.
//!
//! The stream is sent as length-prefixed chunks (4-byte big-endian length,
//! then the bytes), ended by a zero length; clamd answers one
//! NUL-terminated line: `stream: OK`, `stream: <threat> FOUND`, or an
//! `... ERROR`. A stream longer than clamd's `StreamMaxLength` is cut off
//! by clamd with `INSTREAM size limit exceeded. ERROR` (and often a reset
//! before all bytes are sent).
//!
//! Protocol: clamd(8), "INSTREAM".

use std::path::PathBuf;

use async_trait::async_trait;
use futures::StreamExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{BoxedStream, CONNECT_TIMEOUT};
use crate::application::ports::antivirus_ports::{
    ScanBody, ScanFailure, ScanFailureKind, ScanVerdict, VirusScannerPort,
};

/// Largest chunk sent in one frame. clamd reads frames of any size up to
/// its `StreamMaxLength`; 1 MiB keeps one frame within one read buffer.
const MAX_FRAME: usize = 1024 * 1024;

/// Longest reply read. A verdict line is a few dozen bytes.
const MAX_REPLY: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClamdAddress {
    Unix(PathBuf),
    Tcp(String),
}

impl ClamdAddress {
    /// `/path`, `unix:///path`, `unix:/path` or `tcp://host:port`.
    pub fn parse(value: &str) -> Result<Self, String> {
        let v = value.trim();
        if let Some(rest) = v.strip_prefix("tcp://") {
            let rest = rest.trim_end_matches('/');
            if rest.is_empty() || !rest.contains(':') {
                return Err(format!(
                    "OXICLOUD_ANTIVIRUS_CLAMAV_SOCKET={value:?}: a TCP address needs host:port"
                ));
            }
            return Ok(Self::Tcp(rest.to_owned()));
        }
        let path = v
            .strip_prefix("unix://")
            .or_else(|| v.strip_prefix("unix:"))
            .unwrap_or(v);
        if path.starts_with('/') {
            Ok(Self::Unix(PathBuf::from(path)))
        } else {
            Err(format!(
                "OXICLOUD_ANTIVIRUS_CLAMAV_SOCKET={value:?} is not a socket path, unix:// or tcp:// address"
            ))
        }
    }
}

pub struct ClamdScanner {
    address: ClamdAddress,
}

impl ClamdScanner {
    pub fn new(socket: &str) -> Result<Self, String> {
        Ok(Self {
            address: ClamdAddress::parse(socket)?,
        })
    }

    async fn connect(&self) -> Result<BoxedStream, ScanFailure> {
        let unreachable = |e: std::io::Error| {
            ScanFailure::new(ScanFailureKind::Unreachable, format!("clamd: {e}"))
        };
        let connect = async {
            match &self.address {
                ClamdAddress::Tcp(addr) => tokio::net::TcpStream::connect(addr)
                    .await
                    .map(|s| Box::pin(s) as BoxedStream),
                ClamdAddress::Unix(path) => {
                    #[cfg(unix)]
                    {
                        tokio::net::UnixStream::connect(path)
                            .await
                            .map(|s| Box::pin(s) as BoxedStream)
                    }
                    #[cfg(not(unix))]
                    {
                        let _ = path;
                        Err(std::io::Error::other("Unix sockets need a Unix host"))
                    }
                }
            }
        };
        match tokio::time::timeout(super::CONNECT_TIMEOUT, connect).await {
            Ok(Ok(stream)) => Ok(stream),
            Ok(Err(e)) => Err(unreachable(e)),
            Err(_) => Err(ScanFailure::new(
                ScanFailureKind::Unreachable,
                format!(
                    "clamd: no connection within {} s",
                    CONNECT_TIMEOUT.as_secs()
                ),
            )),
        }
    }
}

/// Read clamd's reply up to its NUL (or end of stream).
async fn read_reply(conn: &mut BoxedStream) -> std::io::Result<String> {
    let mut reply = Vec::with_capacity(64);
    let mut buf = [0u8; 256];
    loop {
        let n = conn.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        reply.extend_from_slice(&buf[..n]);
        if reply.contains(&0) || reply.len() >= MAX_REPLY {
            break;
        }
    }
    let end = reply.iter().position(|b| *b == 0).unwrap_or(reply.len());
    Ok(String::from_utf8_lossy(&reply[..end]).trim().to_owned())
}

/// What a reply line means.
pub fn parse_reply(reply: &str) -> Result<ScanVerdict, ScanFailure> {
    // clamd prefixes the reply with the stream's name ("stream: ").
    let body = reply.strip_prefix("stream:").unwrap_or(reply).trim();
    if body == "OK" {
        return Ok(ScanVerdict::Clean);
    }
    if let Some(threat) = body.strip_suffix(" FOUND") {
        return Ok(ScanVerdict::Infected {
            threat: threat.trim().to_owned(),
        });
    }
    if reply.contains("size limit exceeded") {
        return Err(ScanFailure::new(
            ScanFailureKind::StreamLimit,
            format!("clamd: {reply}"),
        ));
    }
    Err(ScanFailure::new(
        ScanFailureKind::Protocol,
        format!("clamd answered {reply:?}"),
    ))
}

#[async_trait]
impl VirusScannerPort for ClamdScanner {
    fn name(&self) -> &'static str {
        "clamav"
    }

    async fn scan(&self, mut body: ScanBody, len: u64) -> Result<ScanVerdict, ScanFailure> {
        let mut conn = self.connect().await?;
        let protocol =
            |e: std::io::Error| ScanFailure::new(ScanFailureKind::Protocol, format!("clamd: {e}"));

        let sent: Result<u64, ScanFailure> = async {
            conn.write_all(b"zINSTREAM\0").await.map_err(protocol)?;
            let mut sent: u64 = 0;
            while let Some(chunk) = body.next().await {
                let chunk = chunk.map_err(|e| {
                    ScanFailure::new(ScanFailureKind::ContentUnreadable, e.to_string())
                })?;
                for frame in chunk.chunks(MAX_FRAME) {
                    conn.write_all(&(frame.len() as u32).to_be_bytes())
                        .await
                        .map_err(protocol)?;
                    conn.write_all(frame).await.map_err(protocol)?;
                }
                sent += chunk.len() as u64;
            }
            conn.write_all(&0u32.to_be_bytes())
                .await
                .map_err(protocol)?;
            conn.flush().await.map_err(protocol)?;
            Ok(sent)
        }
        .await;

        match sent {
            Ok(sent) if sent != len => Err(ScanFailure::new(
                ScanFailureKind::ContentUnreadable,
                format!("read {sent} of {len} bytes for the scan"),
            )),
            Ok(_) => parse_reply(&read_reply(&mut conn).await.map_err(protocol)?),
            // clamd cuts a stream over its StreamMaxLength off mid-send; its
            // reply, when it is still there, says so.
            Err(write_failure) if write_failure.kind == ScanFailureKind::Protocol => {
                match read_reply(&mut conn).await {
                    Ok(reply) if reply.contains("size limit exceeded") => {
                        Err(parse_reply(&reply).unwrap_err())
                    }
                    _ => Err(write_failure),
                }
            }
            Err(other) => Err(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use tokio::net::TcpListener;

    #[test]
    fn addresses_parse_as_opencloud_writes_them() {
        assert_eq!(
            ClamdAddress::parse("/run/clamav/clamd.ctl").unwrap(),
            ClamdAddress::Unix("/run/clamav/clamd.ctl".into())
        );
        assert_eq!(
            ClamdAddress::parse("unix:///tmp/clamd.sock").unwrap(),
            ClamdAddress::Unix("/tmp/clamd.sock".into())
        );
        assert_eq!(
            ClamdAddress::parse("tcp://clamav:3310").unwrap(),
            ClamdAddress::Tcp("clamav:3310".into())
        );
        assert!(ClamdAddress::parse("clamav:3310").is_err());
        assert!(ClamdAddress::parse("tcp://clamav").is_err());
    }

    #[test]
    fn replies_are_read_as_verdicts() {
        assert_eq!(parse_reply("stream: OK").unwrap(), ScanVerdict::Clean);
        assert_eq!(
            parse_reply("stream: Eicar-Signature FOUND").unwrap(),
            ScanVerdict::Infected {
                threat: "Eicar-Signature".into()
            }
        );
        assert_eq!(
            parse_reply("INSTREAM size limit exceeded. ERROR")
                .unwrap_err()
                .kind,
            ScanFailureKind::StreamLimit
        );
        assert_eq!(
            parse_reply("stream: Can't allocate memory ERROR")
                .unwrap_err()
                .kind,
            ScanFailureKind::Protocol
        );
        assert_eq!(parse_reply("").unwrap_err().kind, ScanFailureKind::Protocol);
    }

    /// A clamd stand-in that decodes INSTREAM exactly, flags a marker
    /// string, and answers like clamd. Returns the bytes it received.
    async fn fake_clamd(listener: TcpListener) -> Vec<u8> {
        let (mut s, _) = listener.accept().await.unwrap();
        let mut cmd = [0u8; 10];
        s.read_exact(&mut cmd).await.unwrap();
        assert_eq!(&cmd, b"zINSTREAM\0");
        let mut got = Vec::new();
        loop {
            let mut len = [0u8; 4];
            s.read_exact(&mut len).await.unwrap();
            let len = u32::from_be_bytes(len) as usize;
            if len == 0 {
                break;
            }
            let mut frame = vec![0u8; len];
            s.read_exact(&mut frame).await.unwrap();
            got.extend_from_slice(&frame);
        }
        let reply: &[u8] = if got.windows(6).any(|w| w == b"MARKER") {
            b"stream: Test-Marker FOUND\0"
        } else {
            b"stream: OK\0"
        };
        s.write_all(reply).await.unwrap();
        got
    }

    fn body(parts: Vec<&'static [u8]>) -> ScanBody {
        Box::pin(futures::stream::iter(
            parts.into_iter().map(|p| Ok(Bytes::from_static(p))),
        ))
    }

    #[tokio::test]
    async fn sends_the_stream_in_frames_and_reads_the_verdict() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(fake_clamd(listener));
        let scanner = ClamdScanner::new(&format!("tcp://{addr}")).unwrap();
        let verdict = scanner
            .scan(body(vec![b"hello ", b"world"]), 11)
            .await
            .unwrap();
        assert_eq!(verdict, ScanVerdict::Clean);
        assert_eq!(server.await.unwrap(), b"hello world");

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(fake_clamd(listener));
        let scanner = ClamdScanner::new(&format!("tcp://{addr}")).unwrap();
        let verdict = scanner
            .scan(body(vec![b"xx MARK", b"ER yy"]), 12)
            .await
            .unwrap();
        assert_eq!(
            verdict,
            ScanVerdict::Infected {
                threat: "Test-Marker".into()
            }
        );
    }

    /// Nothing listening: the scan fails as unreachable (503 upstream),
    /// never as clean.
    #[tokio::test]
    async fn no_daemon_is_unreachable() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let scanner = ClamdScanner::new(&format!("tcp://{addr}")).unwrap();
        let err = scanner.scan(body(vec![b"x"]), 1).await.unwrap_err();
        assert_eq!(err.kind, ScanFailureKind::Unreachable);
    }

    /// Content that ends before its declared length was not fully seen by
    /// the scanner: never a verdict.
    #[tokio::test]
    async fn a_short_body_is_not_a_verdict() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(fake_clamd(listener));
        let scanner = ClamdScanner::new(&format!("tcp://{addr}")).unwrap();
        let err = scanner.scan(body(vec![b"abc"]), 10).await.unwrap_err();
        assert_eq!(err.kind, ScanFailureKind::ContentUnreadable);
    }
}
