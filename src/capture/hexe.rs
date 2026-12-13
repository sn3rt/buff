use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;

use super::{CaptureOutput, DetectedBackend, TermEnv};

const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const SOCKET_TIMEOUT: Duration = Duration::from_millis(350);

#[derive(Debug, Deserialize)]
struct HexeApiReply {
    ok: bool,
    #[serde(default)]
    result: serde_json::Value,
    #[serde(default)]
    error: Option<String>,
}

/// Capture the active Hexe pane's visible viewport with VT/ANSI escape sequences.
///
/// Primary path talks directly to `$HEXE_PANE_API_SOCKET` over Hexe's 4-byte big-endian
/// length-prefixed JSON protocol (`screen_text` with `format = "vt"`).
/// Falls back to `hexe api screen_text` if the pane socket variable is not set.
pub fn capture(env: &TermEnv) -> Result<CaptureOutput, String> {
    if let Some(sock_path) = env.hexe_pane_api_socket.as_deref() {
        match capture_via_socket(Path::new(sock_path)) {
            Ok(vt) => {
                return Ok(CaptureOutput {
                    backend: DetectedBackend::Hexe,
                    raw_vt: vt,
                    detail: format!("pane socket ({sock_path})"),
                });
            }
            Err(sock_err) => {
                if let Ok(vt) = capture_via_cli() {
                    return Ok(CaptureOutput {
                        backend: DetectedBackend::Hexe,
                        raw_vt: vt,
                        detail: "hexe api CLI fallback".to_string(),
                    });
                }
                return Err(format!("hexe socket capture failed: {sock_err}"));
            }
        }
    }

    let vt = capture_via_cli()?;
    Ok(CaptureOutput {
        backend: DetectedBackend::Hexe,
        raw_vt: vt,
        detail: "hexe api CLI".to_string(),
    })
}

pub fn capture_via_socket(sock_path: &Path) -> Result<String, String> {
    let mut stream = UnixStream::connect(sock_path)
        .map_err(|e| format!("connect {}: {e}", sock_path.display()))?;
    stream
        .set_read_timeout(Some(SOCKET_TIMEOUT))
        .map_err(|e| format!("set_read_timeout: {e}"))?;
    stream
        .set_write_timeout(Some(SOCKET_TIMEOUT))
        .map_err(|e| format!("set_write_timeout: {e}"))?;

    let req = json!({
        "call": "screen_text",
        "arg": {
            "format": "vt",
            "max_bytes": 1_048_576
        }
    });
    let payload = serde_json::to_vec(&req).map_err(|e| format!("encode request: {e}"))?;
    let len_be = (payload.len() as u32).to_be_bytes();

    stream
        .write_all(&len_be)
        .and_then(|_| stream.write_all(&payload))
        .and_then(|_| stream.flush())
        .map_err(|e| format!("write request: {e}"))?;

    let mut hdr = [0u8; 4];
    stream
        .read_exact(&mut hdr)
        .map_err(|e| format!("read response header: {e}"))?;
    let resp_len = u32::from_be_bytes(hdr) as usize;
    if resp_len == 0 || resp_len > MAX_RESPONSE_BYTES {
        return Err(format!("invalid response length: {resp_len}"));
    }

    let mut body = vec![0u8; resp_len];
    stream
        .read_exact(&mut body)
        .map_err(|e| format!("read response body: {e}"))?;

    parse_api_reply(&body)
}

fn capture_via_cli() -> Result<String, String> {
    let output = Command::new("hexe")
        .args([
            "api",
            "screen_text",
            r#"{"format":"vt","max_bytes":1048576}"#,
        ])
        .output()
        .map_err(|e| format!("failed to run `hexe api`: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "`hexe api screen_text` exited with {}: {}",
            output.status,
            stderr.trim()
        ));
    }

    parse_api_reply(&output.stdout)
}

fn parse_api_reply(body: &[u8]) -> Result<String, String> {
    let reply: HexeApiReply =
        serde_json::from_slice(body).map_err(|e| format!("invalid JSON reply: {e}"))?;

    if !reply.ok {
        return Err(reply
            .error
            .unwrap_or_else(|| "hexe api returned ok=false".to_string()));
    }

    // Wire replies wrap return values in a list: `{"ok":true,"n":1,"result":["..."]}`,
    // while `hexe api` CLI unwraps single results: `{"ok":true,"result":"..."}`.
    match reply.result {
        serde_json::Value::String(s) => Ok(s),
        serde_json::Value::Array(mut arr) if !arr.is_empty() => match arr.remove(0) {
            serde_json::Value::String(s) => Ok(s),
            serde_json::Value::Null => Ok(String::new()),
            other => Err(format!("unexpected screen_text element type: {other}")),
        },
        serde_json::Value::Null => Ok(String::new()),
        other => Err(format!("unexpected screen_text result: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::thread;
    use tempfile::TempDir;

    #[test]
    fn unix_socket_protocol_sends_vt_request_and_unwraps_reply() {
        let tmp = TempDir::new().unwrap();
        let sock_path = tmp.path().join("pane@test.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut hdr = [0u8; 4];
            conn.read_exact(&mut hdr).unwrap();
            let len = u32::from_be_bytes(hdr) as usize;
            let mut req_buf = vec![0u8; len];
            conn.read_exact(&mut req_buf).unwrap();

            let req: serde_json::Value = serde_json::from_slice(&req_buf).unwrap();
            assert_eq!(req["call"], "screen_text");
            assert_eq!(req["arg"]["format"], "vt");

            let reply = json!({
                "ok": true,
                "n": 1,
                "result": ["\u{001b}[32mhello hexe\u{001b}[0m\n"]
            });
            let resp_bytes = serde_json::to_vec(&reply).unwrap();
            conn.write_all(&(resp_bytes.len() as u32).to_be_bytes())
                .unwrap();
            conn.write_all(&resp_bytes).unwrap();
        });

        let captured = capture_via_socket(&sock_path).unwrap();
        server.join().unwrap();
        assert_eq!(captured, "\x1b[32mhello hexe\x1b[0m\n");
    }

    #[test]
    fn parses_both_wire_array_and_cli_unwrapped_replies() {
        let wire = br#"{"ok":true,"n":1,"result":["line1\nline2"]}"#;
        assert_eq!(parse_api_reply(wire).unwrap(), "line1\nline2");

        let cli = br#"{"ok":true,"result":"line1\nline2"}"#;
        assert_eq!(parse_api_reply(cli).unwrap(), "line1\nline2");

        let err = br#"{"ok":false,"error":"refused: screen"}"#;
        assert!(parse_api_reply(err).unwrap_err().contains("refused"));
    }
}
