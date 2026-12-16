use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use kine::color::{
    dist_sq_u8, ember_ramp, lerp_u8, parse_hex, parse_x11, rgbf32_to_u8, Rgb8, RgbF32,
};
use serde::{Deserialize, Serialize};

/// 24-bit sRGB color backed by `kine::color` math.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const BLACK: Rgb = Rgb { r: 0, g: 0, b: 0 };
    pub const WHITE: Rgb = Rgb {
        r: 229,
        g: 229,
        b: 229,
    };
    pub const MATRIX_GREEN: Rgb = Rgb {
        r: 0,
        g: 255,
        b: 102,
    };

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub const fn from_kine(c: Rgb8) -> Self {
        Self {
            r: c[0],
            g: c[1],
            b: c[2],
        }
    }

    pub const fn to_kine(self) -> Rgb8 {
        [self.r, self.g, self.b]
    }

    pub fn from_f32(c: RgbF32) -> Self {
        Self::from_kine(rgbf32_to_u8(c))
    }

    /// Blackbody ember glow color from `kine::color::ember_ramp`.
    pub fn ember_glow(heat: f32) -> Self {
        Self::from_f32(ember_ramp(heat))
    }

    /// Parse `#RGB` or `#RRGGBB` hex color strings via `kine::color::parse_hex`.
    pub fn from_hex(input: &str) -> Result<Self, String> {
        parse_hex(input)
            .map(Self::from_kine)
            .ok_or_else(|| format!("invalid hex color '{input}': expected #RGB or #RRGGBB"))
    }

    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    /// Linearly interpolate from `self` toward `other` by `t` in `[0.0, 1.0]`.
    pub fn lerp(self, other: Rgb, t: f32) -> Rgb {
        Self::from_kine(lerp_u8(self.to_kine(), other.to_kine(), t))
    }

    /// Squared Euclidean RGB distance (matches `kine::effects::dissolve::VISIBILITY_DIST_SQ`).
    pub const fn dist_sq(self, other: Rgb) -> u32 {
        dist_sq_u8(self.to_kine(), other.to_kine())
    }
}

/// ANSI 16-color palette used to convert indexed terminal colors to RGB.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnsiPalette {
    pub colors: [Rgb; 16],
}

impl Default for AnsiPalette {
    fn default() -> Self {
        Self {
            colors: [
                Rgb::new(0x00, 0x00, 0x00), // 0: black
                Rgb::new(0xcd, 0x31, 0x31), // 1: red
                Rgb::new(0x0d, 0xbc, 0x79), // 2: green
                Rgb::new(0xe5, 0xe5, 0x10), // 3: yellow
                Rgb::new(0x24, 0x72, 0xc8), // 4: blue
                Rgb::new(0xbc, 0x3f, 0xbc), // 5: magenta
                Rgb::new(0x11, 0xa8, 0xcd), // 6: cyan
                Rgb::new(0xe5, 0xe5, 0xe5), // 7: white
                Rgb::new(0x66, 0x66, 0x66), // 8: bright black
                Rgb::new(0xf1, 0x4c, 0x4c), // 9: bright red
                Rgb::new(0x23, 0xd1, 0x8b), // 10: bright green
                Rgb::new(0xf5, 0xf5, 0x43), // 11: bright yellow
                Rgb::new(0x3b, 0x8e, 0xea), // 12: bright blue
                Rgb::new(0xd6, 0x70, 0xd6), // 13: bright magenta
                Rgb::new(0x29, 0xb8, 0xdb), // 14: bright cyan
                Rgb::new(0xff, 0xff, 0xff), // 15: bright white
            ],
        }
    }
}

impl AnsiPalette {
    /// Resolve any xterm 256-color index (`0..=255`) into an sRGB color.
    pub fn resolve_indexed(&self, idx: u8) -> Rgb {
        match idx {
            0..=15 => self.colors[idx as usize],
            16..=231 => {
                let n = idx - 16;
                let r = n / 36;
                let g = (n % 36) / 6;
                let b = n % 6;
                const LEVELS: [u8; 6] = [0x00, 0x5f, 0x87, 0xaf, 0xd7, 0xff];
                Rgb::new(LEVELS[r as usize], LEVELS[g as usize], LEVELS[b as usize])
            }
            232..=255 => {
                let gray = 8 + (idx - 232) * 10;
                Rgb::new(gray, gray, gray)
            }
        }
    }
}

/// Probed terminal default foreground and background colors from OSC 10/11.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProbedColors {
    pub fg: Option<Rgb>,
    pub bg: Option<Rgb>,
}

/// Probe the controlling terminal's default foreground (OSC 10) and background (OSC 11)
/// colors with a strict timeout. Never blocks or leaves background reader threads running.
pub fn probe_terminal_colors(timeout: Duration) -> ProbedColors {
    let Ok(mut tty) = OpenOptions::new().read(true).write(true).open("/dev/tty") else {
        return ProbedColors::default();
    };

    let raw_enabled = crossterm::terminal::enable_raw_mode().is_ok();
    if !raw_enabled {
        return ProbedColors::default();
    }

    let result = probe_tty_inner(&mut tty, timeout);
    let _ = crossterm::terminal::disable_raw_mode();
    result
}

fn probe_tty_inner(tty: &mut std::fs::File, timeout: Duration) -> ProbedColors {
    if tty.write_all(b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\").is_err() || tty.flush().is_err() {
        return ProbedColors::default();
    }

    let fd = tty.as_raw_fd();
    let deadline = Instant::now() + timeout;
    let mut buf = Vec::with_capacity(128);
    let mut tmp = [0u8; 128];

    loop {
        let parsed = parse_osc_color_replies(&buf);
        if parsed.fg.is_some() && parsed.bg.is_some() {
            return parsed;
        }

        let now = Instant::now();
        if now >= deadline {
            return parsed;
        }

        let remaining_ms = (deadline - now).as_millis().min(i32::MAX as u128) as i32;
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` is a valid pointer to a single `pollfd` struct.
        let rc = unsafe { libc::poll(&mut pfd, 1, remaining_ms) };
        if rc <= 0 || (pfd.revents & libc::POLLIN) == 0 {
            return parse_osc_color_replies(&buf);
        }

        match tty.read(&mut tmp) {
            Ok(0) => return parse_osc_color_replies(&buf),
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if buf.len() > 2048 {
                    return parse_osc_color_replies(&buf);
                }
            }
            Err(_) => return parse_osc_color_replies(&buf),
        }
    }
}

/// Parse OSC 10 and OSC 11 replies out of a raw terminal response buffer.
///
/// Accepts `ESC ] 10;rgb:RRRR/GGGG/BBBB (BEL | ESC \)`, as well as 1-, 2-, and 3-digit hex forms.
pub fn parse_osc_color_replies(buf: &[u8]) -> ProbedColors {
    let mut out = ProbedColors::default();
    let mut i = 0;
    while i + 2 < buf.len() {
        if buf[i] == 0x1b && buf[i + 1] == b']' {
            let start = i + 2;
            if let Some((end, next)) = find_osc_terminator(buf, start) {
                if let Ok(payload) = std::str::from_utf8(&buf[start..end]) {
                    if let Some(rest) = payload.strip_prefix("10;") {
                        if let Some(rgb) = parse_x11(rest).map(Rgb::from_kine) {
                            out.fg = Some(rgb);
                        }
                    } else if let Some(rest) = payload.strip_prefix("11;") {
                        if let Some(rgb) = parse_x11(rest).map(Rgb::from_kine) {
                            out.bg = Some(rgb);
                        }
                    }
                }
                i = next;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn find_osc_terminator(buf: &[u8], start: usize) -> Option<(usize, usize)> {
    let mut j = start;
    while j < buf.len() {
        if buf[j] == 0x07 {
            return Some((j, j + 1));
        }
        if buf[j] == 0x1b && j + 1 < buf.len() && buf[j + 1] == b'\\' {
            return Some((j, j + 2));
        }
        j += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_parsing_handles_short_and_long_forms() {
        assert_eq!(
            Rgb::from_hex("#1e1e2e").unwrap(),
            Rgb::new(0x1e, 0x1e, 0x2e)
        );
        assert_eq!(Rgb::from_hex("#0f8").unwrap(), Rgb::new(0x00, 0xff, 0x88));
        assert_eq!(
            Rgb::from_hex("  #AABBCC ").unwrap(),
            Rgb::new(0xaa, 0xbb, 0xcc)
        );
        assert!(Rgb::from_hex("1e1e2e").is_err());
        assert!(Rgb::from_hex("#12345").is_err());
        assert!(Rgb::from_hex("#zzzzzz").is_err());
    }

    #[test]
    fn lerp_converges_smoothly() {
        let a = Rgb::new(0, 255, 100);
        let b = Rgb::new(30, 30, 46);
        assert_eq!(a.lerp(b, 0.0), a);
        assert_eq!(a.lerp(b, 1.0), b);
        assert_eq!(a.lerp(b, 0.5), Rgb::new(15, 143, 73));
    }

    #[test]
    fn osc_reply_parser_supports_st_and_bel() {
        let raw = b"\x1b]10;rgb:cdd6/d6d6/f4f4\x1b\\\x1b]11;rgb:1e1e/1e1e/2e2e\x07";
        let probed = parse_osc_color_replies(raw);
        assert_eq!(probed.fg, Some(Rgb::new(0xcd, 0xd6, 0xf4)));
        assert_eq!(probed.bg, Some(Rgb::new(0x1e, 0x1e, 0x2e)));

        let short = b"\x1b]11;rgb:10/20/30\x1b\\";
        let probed2 = parse_osc_color_replies(short);
        assert_eq!(probed2.fg, None);
        assert_eq!(probed2.bg, Some(Rgb::new(0x10, 0x20, 0x30)));
    }

    #[test]
    fn indexed_256_color_lookup_works() {
        let pal = AnsiPalette::default();
        assert_eq!(pal.resolve_indexed(0), Rgb::BLACK);
        assert_eq!(pal.resolve_indexed(16), Rgb::new(0, 0, 0));
        assert_eq!(pal.resolve_indexed(231), Rgb::new(255, 255, 255));
        assert_eq!(pal.resolve_indexed(232), Rgb::new(8, 8, 8));
        assert_eq!(pal.resolve_indexed(255), Rgb::new(238, 238, 238));
    }
}
