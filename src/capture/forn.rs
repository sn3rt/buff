use std::path::Path;

use super::hexe::capture_via_socket;
use super::{CaptureOutput, DetectedBackend, TermEnv};

/// Capture the active `forn` terminal window's visible viewport with VT/ANSI
/// escape sequences over `$FORN_SOCKET` (same 4-byte big-endian length-prefixed
/// JSON wire protocol and `screen_text` verb as `hexe`).
pub fn capture(env: &TermEnv) -> Result<CaptureOutput, String> {
    let sock_path = env
        .forn_socket
        .as_deref()
        .ok_or_else(|| "FORN_SOCKET is not set".to_string())?;

    let vt = capture_via_socket(Path::new(sock_path))
        .map_err(|e| format!("forn socket capture failed: {e}"))?;

    Ok(CaptureOutput {
        backend: DetectedBackend::Forn,
        raw_vt: vt,
        detail: format!("forn socket ({sock_path})"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;
    use std::thread;
    use tempfile::TempDir;

    #[test]
    fn captures_vt_screen_from_forn_socket() {
        let tmp = TempDir::new().unwrap();
        let sock_path = tmp.path().join("forn-test.sock");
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

            let reply = serde_json::json!({
                "ok": true,
                "n": 1,
                "result": ["\u{001b}[36mhello forn\u{001b}[0m\n"]
            });
            let resp_bytes = serde_json::to_vec(&reply).unwrap();
            conn.write_all(&(resp_bytes.len() as u32).to_be_bytes())
                .unwrap();
            conn.write_all(&resp_bytes).unwrap();
        });

        let env = TermEnv {
            forn_socket: Some(sock_path.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let out = capture(&env).unwrap();
        server.join().unwrap();
        assert_eq!(out.backend, DetectedBackend::Forn);
        assert_eq!(out.raw_vt, "\x1b[36mhello forn\x1b[0m\n");
    }
}
