pub mod fallback;
pub mod forn;
pub mod hexe;
pub mod kitty;
pub mod tmux;

use std::fmt;

use crate::config::BackendChoice;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectedBackend {
    Hexe,
    Tmux,
    Forn,
    Kitty,
    None,
}

impl fmt::Display for DetectedBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Hexe => f.write_str("hexe"),
            Self::Tmux => f.write_str("tmux"),
            Self::Forn => f.write_str("forn"),
            Self::Kitty => f.write_str("kitty"),
            Self::None => f.write_str("none"),
        }
    }
}

/// Snapshot of relevant terminal/multiplexer environment variables.
#[derive(Debug, Clone, Default)]
pub struct TermEnv {
    pub hexe_pane_api_socket: Option<String>,
    pub hexe_pane_uuid: Option<String>,
    pub hexe_session: Option<String>,
    pub tmux: Option<String>,
    pub tmux_pane: Option<String>,
    pub forn_socket: Option<String>,
    pub kitty_window_id: Option<String>,
    pub kitty_listen_on: Option<String>,
    pub kitty_rc_password: Option<String>,
    pub term: Option<String>,
}

impl TermEnv {
    pub fn from_process() -> Self {
        let non_empty = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        Self {
            hexe_pane_api_socket: non_empty("HEXE_PANE_API_SOCKET"),
            hexe_pane_uuid: non_empty("HEXE_PANE_UUID"),
            hexe_session: non_empty("HEXE_SESSION"),
            tmux: non_empty("TMUX"),
            tmux_pane: non_empty("TMUX_PANE"),
            forn_socket: non_empty("FORN_SOCKET"),
            kitty_window_id: non_empty("KITTY_WINDOW_ID"),
            kitty_listen_on: non_empty("KITTY_LISTEN_ON"),
            kitty_rc_password: non_empty("KITTY_RC_PASSWORD"),
            term: non_empty("TERM"),
        }
    }

    /// Detect the active backend, giving priority to the innermost multiplexer
    /// (`hexe` > `tmux` > `forn` > `kitty` > `none`).
    pub fn detect_backend(&self) -> DetectedBackend {
        if self.hexe_pane_api_socket.is_some()
            || self.hexe_pane_uuid.is_some()
            || self.hexe_session.is_some()
        {
            return DetectedBackend::Hexe;
        }
        if self.tmux.is_some() && self.tmux_pane.is_some() {
            return DetectedBackend::Tmux;
        }
        if self.forn_socket.is_some() {
            return DetectedBackend::Forn;
        }
        if self.is_kitty_outer() {
            return DetectedBackend::Kitty;
        }
        DetectedBackend::None
    }

    /// True when running natively in Kitty (not nested inside tmux or hexe).
    pub fn is_native_kitty(&self) -> bool {
        self.detect_backend() == DetectedBackend::Kitty
    }

    pub fn is_kitty_outer(&self) -> bool {
        self.kitty_window_id.is_some()
            || self.kitty_listen_on.is_some()
            || self
                .term
                .as_deref()
                .map(|t| t == "xterm-kitty" || t.contains("kitty"))
                .unwrap_or(false)
    }
}

#[derive(Debug, Clone)]
pub struct CaptureOutput {
    pub backend: DetectedBackend,
    pub raw_vt: String,
    pub detail: String,
}

pub fn resolve_backend(choice: BackendChoice, env: &TermEnv) -> DetectedBackend {
    match choice {
        BackendChoice::Auto => env.detect_backend(),
        BackendChoice::Hexe => DetectedBackend::Hexe,
        BackendChoice::Tmux => DetectedBackend::Tmux,
        BackendChoice::Forn => DetectedBackend::Forn,
        BackendChoice::Kitty => DetectedBackend::Kitty,
        BackendChoice::None => DetectedBackend::None,
    }
}

/// Attempt to capture the current visible viewport using the chosen or auto-detected backend.
pub fn capture_screen(choice: BackendChoice, env: &TermEnv) -> Result<CaptureOutput, String> {
    let backend = resolve_backend(choice, env);
    match backend {
        DetectedBackend::Hexe => hexe::capture(env),
        DetectedBackend::Tmux => tmux::capture(env),
        DetectedBackend::Forn => forn::capture(env),
        DetectedBackend::Kitty => kitty::capture(env),
        DetectedBackend::None => Err("no supported terminal capture backend detected".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nesting_precedence_prefers_hexe_then_tmux_then_kitty() {
        let mut env = TermEnv {
            kitty_window_id: Some("1".into()),
            term: Some("xterm-kitty".into()),
            ..Default::default()
        };
        assert_eq!(env.detect_backend(), DetectedBackend::Kitty);
        assert!(env.is_native_kitty());

        env.tmux = Some("/tmp/tmux-1000/default,123,0".into());
        env.tmux_pane = Some("%0".into());
        assert_eq!(env.detect_backend(), DetectedBackend::Tmux);
        assert!(!env.is_native_kitty());

        env.hexe_pane_api_socket = Some("/run/user/1000/hexe/pane@abc.sock".into());
        assert_eq!(env.detect_backend(), DetectedBackend::Hexe);
        assert!(!env.is_native_kitty());
    }

    #[test]
    fn explicit_choice_overrides_auto_detection() {
        let env = TermEnv {
            kitty_window_id: Some("1".into()),
            ..Default::default()
        };
        assert_eq!(
            resolve_backend(BackendChoice::Tmux, &env),
            DetectedBackend::Tmux
        );
        assert_eq!(
            resolve_backend(BackendChoice::None, &env),
            DetectedBackend::None
        );
    }
}
