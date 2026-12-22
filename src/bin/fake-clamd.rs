//! A stand-in for clamd, for the test suites.
//!
//! The multi-tenant gate (`tests/multitenant/run.sh`) and the API suite run
//! the server with `OXICLOUD_ANTIVIRUS_SCANNER=clamav` against this, to
//! prove what a real clamd cannot show cheaply: which uploads were SENT
//! (an organization with scanning off must send none), how much of each
//! was sent (the first `OXICLOUD_ANTIVIRUS_MAX_SCAN_SIZE` bytes only), and
//! that an outage refuses uploads rather than letting them through.
//! `tests/antivirus/real-clamav.sh` checks the same client against the
//! real ClamAV image with the EICAR test file.
//!
//! It speaks the one exchange the server uses, `zINSTREAM` over TCP:
//! length-prefixed frames ended by a zero length, answered by one
//! NUL-terminated line. The verdict: `stream: Fake.Test.Signature FOUND`
//! when the bytes contain the marker `OXI-AV-TEST-INFECTED`, else
//! `stream: OK`. `zPING` answers `PONG`.
//!
//! Each scan appends one line to the log file: the bytes received, their
//! BLAKE3 hash and the verdict. Nothing else of the body is kept.
//!
//! Usage: `FAKE_CLAMD_PORT=13310 FAKE_CLAMD_LOG=/tmp/clamd.log fake-clamd`
//! Optional: `FAKE_CLAMD_STREAM_MAX=<bytes>` answers
//! `INSTREAM size limit exceeded. ERROR` past that many bytes, as clamd
//! does past its `StreamMaxLength`.

use std::io::Write;
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const MARKER: &[u8] = b"OXI-AV-TEST-INFECTED";
const THREAT: &str = "Fake.Test.Signature";

struct Settings {
    log: String,
    stream_max: Option<u64>,
}

fn contains_marker(carry: &[u8], frame: &[u8]) -> bool {
    // The marker may straddle two frames: look at the tail of the last
    // frame joined to this one.
    let mut joined = Vec::with_capacity(carry.len() + frame.len());
    joined.extend_from_slice(carry);
    joined.extend_from_slice(frame);
    joined.windows(MARKER.len()).any(|w| w == MARKER)
}

fn log_line(settings: &Settings, line: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&settings.log)
    {
        let _ = f.write_all(line.as_bytes());
    }
}

async fn serve(mut conn: TcpStream, settings: Arc<Settings>) -> std::io::Result<()> {
    // The command: up to and including its terminator (NUL for `z`,
    // newline for `n`).
    let mut command = Vec::new();
    loop {
        let mut byte = [0u8; 1];
        if conn.read(&mut byte).await? == 0 {
            return Ok(());
        }
        if byte[0] == 0 || byte[0] == b'\n' {
            break;
        }
        command.push(byte[0]);
        if command.len() > 64 {
            return Ok(());
        }
    }
    let command = String::from_utf8_lossy(&command).into_owned();
    match command.trim_start_matches(['z', 'n']) {
        "PING" => {
            conn.write_all(b"PONG\0").await?;
            return Ok(());
        }
        "INSTREAM" => {}
        _ => {
            conn.write_all(b"UNKNOWN COMMAND\0").await?;
            return Ok(());
        }
    }

    let mut hasher = blake3::Hasher::new();
    let mut total: u64 = 0;
    let mut infected = false;
    let mut carry: Vec<u8> = Vec::new();
    loop {
        let mut len = [0u8; 4];
        conn.read_exact(&mut len).await?;
        let len = u32::from_be_bytes(len) as usize;
        if len == 0 {
            break;
        }
        let mut frame = vec![0u8; len];
        conn.read_exact(&mut frame).await?;
        total += len as u64;
        if let Some(max) = settings.stream_max
            && total > max
        {
            log_line(&settings, &format!("{total} - size-limit\n"));
            conn.write_all(b"INSTREAM size limit exceeded. ERROR\0")
                .await?;
            return Ok(());
        }
        hasher.update(&frame);
        if !infected && contains_marker(&carry, &frame) {
            infected = true;
        }
        let keep = MARKER.len().saturating_sub(1).min(frame.len());
        carry = frame[frame.len() - keep..].to_vec();
    }

    let verdict = if infected { "infected" } else { "clean" };
    log_line(
        &settings,
        &format!("{total} {} {verdict}\n", hasher.finalize().to_hex()),
    );
    let reply = if infected {
        format!("stream: {THREAT} FOUND\0")
    } else {
        "stream: OK\0".to_owned()
    };
    conn.write_all(reply.as_bytes()).await
}

#[tokio::main]
async fn main() {
    let port: u16 = std::env::var("FAKE_CLAMD_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(13310);
    let settings = Arc::new(Settings {
        log: std::env::var("FAKE_CLAMD_LOG").unwrap_or_else(|_| "/tmp/fake-clamd.log".into()),
        stream_max: std::env::var("FAKE_CLAMD_STREAM_MAX")
            .ok()
            .and_then(|v| v.parse().ok()),
    });
    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .expect("bind fake-clamd port");
    eprintln!("fake-clamd listening on 127.0.0.1:{port}");
    loop {
        let Ok((conn, _)) = listener.accept().await else {
            continue;
        };
        let settings = settings.clone();
        tokio::spawn(async move {
            let _ = serve(conn, settings).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_marker_is_found_across_a_frame_boundary() {
        let (a, b) = MARKER.split_at(7);
        let carry = a.to_vec();
        assert!(contains_marker(&carry, b));
        assert!(!contains_marker(b"", b));
        assert!(contains_marker(b"", MARKER));
    }
}
