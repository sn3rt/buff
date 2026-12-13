use std::process::Command;

use super::{CaptureOutput, DetectedBackend, TermEnv};

/// Capture the calling tmux pane's visible viewport including ANSI escape sequences.
pub fn capture(env: &TermEnv) -> Result<CaptureOutput, String> {
    let mut cmd = Command::new("tmux");
    cmd.args(["capture-pane", "-p", "-e"]);
    let target = env.tmux_pane.as_deref();
    if let Some(pane) = target {
        cmd.args(["-t", pane]);
    }

    let output = cmd
        .output()
        .map_err(|e| format!("failed to run `tmux capture-pane`: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "`tmux capture-pane` exited with {}: {}",
            output.status,
            stderr.trim()
        ));
    }

    let raw_vt = String::from_utf8_lossy(&output.stdout).into_owned();
    let detail = match target {
        Some(p) => format!("tmux capture-pane -p -e -t {p}"),
        None => "tmux capture-pane -p -e".to_string(),
    };

    Ok(CaptureOutput {
        backend: DetectedBackend::Tmux,
        raw_vt,
        detail,
    })
}
