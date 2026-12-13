use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;

use super::{CaptureOutput, DetectedBackend, TermEnv};

const SOCKET_TIMEOUT: Duration = Duration::from_millis(350);

#[derive(Debug, Deserialize)]
struct KittyReply {
    ok: bool,
    #[serde(default)]
    data: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

/// Capture the calling Kitty window's visible viewport with ANSI escape sequences.
///
/// Uses a fast direct Unix socket request when `$KITTY_LISTEN_ON` is `unix:...` without
/// password auth, falling back automatically to `kitten @ get-text --self --ansi --extent screen`
/// (and `kitty @ ...`) which also handles TTY remote control and passwords.
pub fn capture(env: &TermEnv) -> Result<CaptureOutput, String> {
    if env.kitty_rc_password.is_none() {
        if let Some(listen) = env.kitty_listen_on.as_deref() {
            if let Some(sock_path) = listen.strip_prefix("unix:") {
                if !sock_path.starts_with('@') {
                    if let Ok(vt) = capture_via_unix_socket(
                        Path::new(sock_path),
                        env.kitty_window_id.as_deref(),
                    ) {
                        return Ok(CaptureOutput {
                            backend: DetectedBackend::Kitty,
                            raw_vt: vt,
                            detail: format!("kitty unix socket ({sock_path})"),
                        });
                    }
                }
            }
        }
    }

    let mut last_err = String::new();
    for bin in ["kitten", "kitty"] {
        match capture_via_cli(bin) {
            Ok(vt) => {
                return Ok(CaptureOutput {
                    backend: DetectedBackend::Kitty,
                    raw_vt: vt,
                    detail: format!("{bin} @ get-text --self --ansi --extent screen"),
                });
            }
            Err(e) => {
                last_err = e;
            }
        }
    }

    Err(format!(
        "kitty screen capture failed (ensure `allow_remote_control yes` or `socket-only` in kitty.conf): {last_err}"
    ))
}

fn capture_via_cli(bin: &str) -> Result<String, String> {
    let output = Command::new(bin)
        .args(["@", "get-text", "--self", "--ansi", "--extent", "screen"])
        .output()
        .map_err(|e| format!("failed to run `{bin} @ get-text`: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "`{bin} @ get-text` exited with {}: {}",
            output.status,
            stderr.trim()
        ));
    }

    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

pub fn capture_via_unix_socket(
    sock_path: &Path,
    window_id: Option<&str>,
) -> Result<String, String> {
    let mut stream = UnixStream::connect(sock_path)
        .map_err(|e| format!("connect {}: {e}", sock_path.display()))?;
    stream
        .set_read_timeout(Some(SOCKET_TIMEOUT))
        .map_err(|e| format!("set_read_timeout: {e}"))?;
    stream
        .set_write_timeout(Some(SOCKET_TIMEOUT))
        .map_err(|e| format!("set_write_timeout: {e}"))?;

    let mut payload = json!({
        "extent": "screen",
        "ansi": true,
    });
    if let Some(id) = window_id {
        payload["match"] = json!(format!("id:{id}"));
    } else {
        payload["match"] = json!("state:focused");
    }

    let cmd = json!({
        "cmd": "get-text",
        "version": [0, 14, 2],
        "payload": payload,
    });

    let body = serde_json::to_string(&cmd).map_err(|e| format!("encode kitty cmd: {e}"))?;
    let frame = format!("\x1bP@kitty-cmd{body}\x1b\\");
    stream
        .write_all(frame.as_bytes())
        .and_then(|_| stream.flush())
        .map_err(|e| format!("write kitty frame: {e}"))?;

    let mut resp = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                resp.extend_from_slice(&chunk[..n]);
                if resp.windows(2).any(|w| w == b"\x1b\\") {
                    break;
                }
                if resp.len() > 4 * 1024 * 1024 {
                    return Err("kitty response exceeded 4 MiB".to_string());
                }
            }
            Err(e) if !resp.is_empty() && resp.windows(2).any(|w| w == b"\x1b\\") => {
                let _ = e;
                break;
            }
            Err(e) => return Err(format!("read kitty reply: {e}")),
        }
    }

    parse_kitty_dcs_reply(&resp)
}

fn parse_kitty_dcs_reply(raw: &[u8]) -> Result<String, String> {
    const PREFIX: &[u8] = b"\x1bP@kitty-cmd";
    let start = raw
        .windows(PREFIX.len())
        .position(|w| w == PREFIX)
        .ok_or_else(|| "missing @kitty-cmd reply prefix".to_string())?
        + PREFIX.len();
    let end = raw[start..]
        .windows(2)
        .position(|w| w == b"\x1b\\")
        .ok_or_else(|| "missing ST terminator in kitty reply".to_string())?
        + start;

    let reply: KittyReply = serde_json::from_slice(&raw[start..end])
        .map_err(|e| format!("invalid kitty JSON reply: {e}"))?;

    if !reply.ok {
        return Err(reply
            .error
            .unwrap_or_else(|| "kitty remote control returned ok=false".to_string()));
    }

    Ok(reply.data.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::thread;
    use tempfile::TempDir;

    #[test]
    fn parses_kitty_dcs_reply() {
        let raw = b"\x1bP@kitty-cmd{\"ok\":true,\"data\":\"\\u001b[36mkitty\\n\"}\x1b\\";
        assert_eq!(parse_kitty_dcs_reply(raw).unwrap(), "\x1b[36mkitty\n");
    }

    #[test]
    fn unix_socket_kitty_roundtrip() {
        let tmp = TempDir::new().unwrap();
        let sock_path = tmp.path().join("kitty.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let n = conn.read(&mut buf).unwrap();
            let req = std::str::from_utf8(&buf[..n]).unwrap();
            assert!(req.starts_with("\x1bP@kitty-cmd"));
            assert!(req.contains("\"match\":\"id:42\""));
            assert!(req.contains("\"ansi\":true"));

            let reply = b"\x1bP@kitty-cmd{\"ok\":true,\"data\":\"hello kitty\"}\x1b\\";
            conn.write_all(reply).unwrap();
        });

        let text = capture_via_unix_socket(&sock_path, Some("42")).unwrap();
        server.join().unwrap();
        assert_eq!(text, "hello kitty");
    }
}
