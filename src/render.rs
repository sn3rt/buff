use std::io::{self, Write};
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyEventKind};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use kine::clock::{Dir, Timeline};

use crate::color::Rgb;
use crate::effect::{ClearEffect, FrameBuffer};

#[derive(Debug, Clone)]
pub struct ClearOptions {
    pub keep_scrollback: bool,
    /// Terminal viewport height in rows (used to push visible content into scrollback).
    pub rows: u16,
    /// Number of occupied rows to scroll into scrollback before clearing when `keep_scrollback` is true.
    pub scroll_lines: u16,
    /// Optional terminal-specific escape sequence returned by the active hook's `post_clear`.
    pub post_clear: Option<String>,
    /// When true (e.g. `buff demo`), restores the user's original screen instead of clearing it.
    pub restore_only: bool,
}

/// RAII terminal guard that guarantees raw mode, alt screen, wrap, and cursor are always restored.
struct TerminalGuard {
    finished: bool,
}

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut out = io::stdout().lock();
        out.write_all(b"\x1b[?2026h\x1b[?1049h\x1b[?25l\x1b[?7l\x1b[?2026l")?;
        out.flush()?;
        Ok(Self { finished: false })
    }

    fn finish(mut self, opts: ClearOptions) -> io::Result<()> {
        self.finished = true;
        let mut buf = Vec::with_capacity(128 + usize::from(opts.scroll_lines) * 2);
        buf.extend_from_slice(b"\x1b[?2026h\x1b[0m\x1b[?1049l");

        if !opts.restore_only {
            write_clear_sequence(&mut buf, &opts);
        }

        buf.extend_from_slice(b"\x1b[?7h\x1b[?25h\x1b[?2026l");

        let mut out = io::stdout().lock();
        out.write_all(&buf)?;
        out.flush()?;
        let _ = disable_raw_mode();
        Ok(())
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if !self.finished {
            let mut out = io::stdout().lock();
            let _ = out.write_all(b"\x1b[0m\x1b[?1049l\x1b[?7h\x1b[?25h\x1b[?2026l");
            let _ = out.flush();
            let _ = disable_raw_mode();
        }
    }
}

/// Emit a direct terminal clear without entering the alternate screen (used for empty screens,
/// non-TTY stdout, or when animation is skipped).
pub fn clear_direct(opts: &ClearOptions) -> io::Result<()> {
    if opts.restore_only {
        return Ok(());
    }
    let mut buf = Vec::with_capacity(64 + usize::from(opts.scroll_lines) * 2);
    write_clear_sequence(&mut buf, opts);
    let mut out = io::stdout().lock();
    out.write_all(&buf)?;
    out.flush()
}

/// Encode the primary-screen clear sequence.
///
/// When `keep_scrollback` is enabled and `scroll_lines > 0`, resets any scroll region,
/// moves to the bottom row, and emits `scroll_lines` line feeds so every occupied line on
/// the screen scrolls into scrollback (without pushing trailing blank rows) before clearing
/// the viewport. Works universally across `forn`, `krax`, `hexe`, `kitty`, and `tmux`.
pub fn write_clear_sequence(buf: &mut Vec<u8>, opts: &ClearOptions) {
    if opts.keep_scrollback {
        if opts.rows > 0 && opts.scroll_lines > 0 {
            let _ = write!(buf, "\x1b[r\x1b[{};1H", opts.rows);
            for _ in 0..opts.scroll_lines {
                buf.extend_from_slice(b"\r\n");
            }
        }
        buf.extend_from_slice(b"\x1b[2J\x1b[H");
    } else {
        buf.extend_from_slice(b"\x1b[2J\x1b[3J\x1b[H");
    }
    if let Some(seq) = opts.post_clear.as_deref() {
        buf.extend_from_slice(seq.as_bytes());
    }
}

/// Play the `kine`-backed clear animation at `fps` over `duration_ms`, then perform an atomic
/// flicker-free clear handoff. Any keypress skips straight to the clear.
pub fn run_animation(
    effect: &ClearEffect,
    duration_ms: u64,
    fps: u32,
    opts: ClearOptions,
) -> io::Result<()> {
    let guard = TerminalGuard::enter()?;

    let dur_ms = duration_ms.clamp(50, u64::from(u32::MAX)) as u32;
    let frame_step = Duration::from_secs_f64(1.0 / (fps.max(10) as f64));
    let start = Instant::now();
    let timeline = Timeline::start(Dir::Out, dur_ms, start);

    let mut frame_buf = Vec::with_capacity(64 * 1024);

    // Render Frame 0 immediately so the transition onto alt-screen is visually seamless.
    let f0 = effect.sample(0.0);
    encode_frame(&f0, &mut frame_buf);
    {
        let mut out = io::stdout().lock();
        out.write_all(&frame_buf)?;
        out.flush()?;
    }

    let mut next_tick = start + frame_step;

    loop {
        let now = Instant::now();
        if now < next_tick {
            let wait = next_tick - now;
            if should_abort_on_event(wait) {
                break;
            }
        } else if should_abort_on_event(Duration::ZERO) {
            break;
        }

        let now = Instant::now();
        let t = timeline.t_out(now);

        let frame = effect.sample(t);
        encode_frame(&frame, &mut frame_buf);
        {
            let mut out = io::stdout().lock();
            out.write_all(&frame_buf)?;
            out.flush()?;
        }

        if timeline.is_finished(now) || frame.is_empty() {
            break;
        }

        next_tick += frame_step;
        let after = Instant::now();
        if next_tick < after {
            next_tick = after;
        }
    }

    guard.finish(opts)
}

fn should_abort_on_event(timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let now = Instant::now();
        let remaining = deadline.saturating_duration_since(now);
        match event::poll(remaining) {
            Ok(true) => match event::read() {
                Ok(Event::Key(k)) if k.kind == KeyEventKind::Press => return true,
                Ok(Event::Resize(_, _)) => return true,
                Ok(_) => {
                    if Instant::now() >= deadline {
                        return false;
                    }
                }
                Err(_) => return false,
            },
            _ => return false,
        }
    }
}

/// Encode a `FrameBuffer` into a single Mode-2026 synchronized ANSI byte stream.
pub fn encode_frame(frame: &FrameBuffer, out: &mut Vec<u8>) {
    out.clear();
    // Begin Synchronized Output, reset SGR, clear alt-screen.
    out.extend_from_slice(b"\x1b[?2026h\x1b[0m\x1b[H\x1b[2J");

    let mut cur_fg: Option<Rgb> = None;
    let mut cur_bg: Option<Rgb> = None;
    let mut cur_bold = false;
    let mut cur_italic = false;
    let mut cursor_row: Option<u16> = None;
    let mut cursor_col: Option<u16> = None;

    let cols = frame.cols as usize;
    for row in 0..frame.rows {
        let row_offset = row as usize * cols;
        let mut col = 0u16;
        while col < frame.cols {
            let Some(cell) = &frame.cells[row_offset + col as usize] else {
                col += 1;
                continue;
            };

            if cursor_row != Some(row) || cursor_col != Some(col) {
                let _ = write!(out, "\x1b[{};{}H", row + 1, col + 1);
            }

            if cell.bold != cur_bold || cell.italic != cur_italic {
                out.extend_from_slice(b"\x1b[0m");
                if cell.bold {
                    out.extend_from_slice(b"\x1b[1m");
                }
                if cell.italic {
                    out.extend_from_slice(b"\x1b[3m");
                }
                cur_bold = cell.bold;
                cur_italic = cell.italic;
                cur_fg = None;
                cur_bg = None;
            }

            if cur_fg != Some(cell.fg) {
                let _ = write!(out, "\x1b[38;2;{};{};{}m", cell.fg.r, cell.fg.g, cell.fg.b);
                cur_fg = Some(cell.fg);
            }

            if cur_bg != cell.bg {
                match cell.bg {
                    Some(bg) => {
                        let _ = write!(out, "\x1b[48;2;{};{};{}m", bg.r, bg.g, bg.b);
                    }
                    None => {
                        out.extend_from_slice(b"\x1b[49m");
                    }
                }
                cur_bg = cell.bg;
            }

            out.extend_from_slice(cell.glyph.as_bytes());
            let step = cell.width.max(1) as u16;
            cursor_row = Some(row);
            cursor_col = Some(col.saturating_add(step));
            col = col.saturating_add(step);
        }
    }

    // Reset attributes and close Synchronized Output.
    out.extend_from_slice(b"\x1b[0m\x1b[?2026l");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::AnsiPalette;
    use crate::config::{AnimationConfig, ColorsConfig};
    use crate::effect::ResolvedTheme;
    use crate::grid::parse_vt;

    #[test]
    fn encode_frame_wraps_in_mode_2026_sync_and_contains_glyphs() {
        let grid = parse_vt(
            "Hi!",
            10,
            2,
            Rgb::WHITE,
            Rgb::BLACK,
            &AnsiPalette::default(),
        );
        let theme = ResolvedTheme::from_config(&ColorsConfig::default(), None, None);
        let effect = ClearEffect::new(grid, theme, &AnimationConfig::default(), 1);
        let f0 = effect.sample(0.0);

        let mut buf = Vec::new();
        encode_frame(&f0, &mut buf);
        let s = String::from_utf8(buf).unwrap();
        assert!(s.starts_with("\x1b[?2026h"));
        assert!(s.ends_with("\x1b[?2026l"));
        assert!(s.contains("Hi!"));
    }

    #[test]
    fn clear_sequence_pushes_occupied_rows_into_scrollback_when_keeping_scrollback() {
        let mut buf = Vec::new();
        write_clear_sequence(
            &mut buf,
            &ClearOptions {
                keep_scrollback: true,
                rows: 40,
                scroll_lines: 5,
                post_clear: Some("\x1b_Ga=d,d=A\x1b\\".to_string()),
                restore_only: false,
            },
        );
        let s = String::from_utf8(buf).unwrap();
        assert_eq!(
            s,
            "\x1b[r\x1b[40;1H\r\n\r\n\r\n\r\n\r\n\x1b[2J\x1b[H\x1b_Ga=d,d=A\x1b\\"
        );
    }

    #[test]
    fn clear_sequence_wipes_scrollback_without_scrolling_when_disabled() {
        let mut buf = Vec::new();
        write_clear_sequence(
            &mut buf,
            &ClearOptions {
                keep_scrollback: false,
                rows: 40,
                scroll_lines: 5,
                post_clear: None,
                restore_only: false,
            },
        );
        let s = String::from_utf8(buf).unwrap();
        assert_eq!(s, "\x1b[2J\x1b[3J\x1b[H");
    }
}
