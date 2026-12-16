use unicode_width::UnicodeWidthStr;

use crate::color::{AnsiPalette, Rgb};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridCell {
    pub col: u16,
    pub row: u16,
    pub glyph: String,
    pub width: u8,
    pub fg: Rgb,
    pub bg: Option<Rgb>,
    pub bold: bool,
    pub italic: bool,
}

#[derive(Debug, Clone)]
pub struct ScreenGrid {
    pub cols: u16,
    pub rows: u16,
    pub cells: Vec<GridCell>,
}

impl ScreenGrid {
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    /// Number of top rows containing visible content (`0` if empty, up to `rows`).
    /// Used to push only the occupied rows into scrollback without dumping trailing blank lines.
    pub fn content_lines(&self) -> u16 {
        self.cells
            .iter()
            .map(|c| c.row.saturating_add(1))
            .max()
            .unwrap_or(0)
            .min(self.rows)
    }
}

/// Parse captured VT/ANSI viewport text into a positioned grid of visible cells.
pub fn parse_vt(
    raw_vt: &str,
    cols: u16,
    rows: u16,
    default_fg: Rgb,
    default_bg: Rgb,
    palette: &AnsiPalette,
) -> ScreenGrid {
    if cols == 0 || rows == 0 {
        return ScreenGrid {
            cols,
            rows,
            cells: Vec::new(),
        };
    }

    let normalized = normalize_captured_vt(raw_vt);
    // `vt100` panics on 1-row or 1-column screens when scrolling or placing wide chars.
    let parse_rows = rows.max(2);
    let parse_cols = cols.max(2);
    let mut parser = vt100::Parser::new(parse_rows, parse_cols, 0);
    parser.process(normalized.as_bytes());
    let screen = parser.screen();

    let mut cells = Vec::new();

    for row in 0..rows {
        let mut col = 0u16;
        while col < cols {
            let Some(cell) = screen.cell(row, col) else {
                col += 1;
                continue;
            };

            if cell.is_wide_continuation() {
                col += 1;
                continue;
            }

            let raw_fg = resolve_vt_color(cell.fgcolor(), palette);
            let raw_bg = resolve_vt_color(cell.bgcolor(), palette);

            let (fg, bg) = if cell.inverse() {
                let inv_fg = raw_bg.unwrap_or(default_bg);
                let inv_bg = Some(raw_fg.unwrap_or(default_fg));
                (inv_fg, inv_bg)
            } else {
                (raw_fg.unwrap_or(default_fg), raw_bg)
            };

            // Treat background identical to terminal background as transparent/default.
            let effective_bg = bg.filter(|b| *b != default_bg);

            let contents = cell.contents();
            let has_visible_glyph = !contents.is_empty() && !contents.chars().all(|c| c == ' ');

            if has_visible_glyph || effective_bg.is_some() {
                let glyph = if has_visible_glyph {
                    contents.to_string()
                } else {
                    " ".to_string()
                };

                let width = if cell.is_wide() {
                    2
                } else {
                    UnicodeWidthStr::width(glyph.as_str()).clamp(1, 2) as u8
                };

                if col.saturating_add(width as u16) <= cols {
                    cells.push(GridCell {
                        col,
                        row,
                        glyph,
                        width,
                        fg,
                        bg: effective_bg,
                        bold: cell.bold(),
                        italic: cell.italic(),
                    });
                }

                col = col.saturating_add(width as u16);
            } else {
                col += 1;
            }
        }
    }

    ScreenGrid { cols, rows, cells }
}

/// Strip a single trailing newline (so the final row does not scroll row 0 off the top)
/// and normalize bare LF (`\n`) into CRLF (`\r\n`) for VT100 column-0 alignment.
fn normalize_captured_vt(raw: &str) -> String {
    let trimmed = raw
        .strip_suffix("\r\n")
        .or_else(|| raw.strip_suffix('\n'))
        .unwrap_or(raw);

    let mut out = String::with_capacity(trimmed.len() + 64);
    let mut prev_cr = false;
    for ch in trimmed.chars() {
        if ch == '\n' && !prev_cr {
            out.push('\r');
            out.push('\n');
        } else {
            out.push(ch);
        }
        prev_cr = ch == '\r';
    }
    out
}

fn resolve_vt_color(color: vt100::Color, palette: &AnsiPalette) -> Option<Rgb> {
    match color {
        vt100::Color::Default => None,
        vt100::Color::Idx(i) => Some(palette.resolve_indexed(i)),
        vt100::Color::Rgb(r, g, b) => Some(Rgb::new(r, g, b)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_exact_rows_without_scrolling_top_line() {
        let vt = "row0\nrow1\nrow2\n";
        let grid = parse_vt(vt, 10, 3, Rgb::WHITE, Rgb::BLACK, &AnsiPalette::default());

        let r0: String = grid
            .cells
            .iter()
            .filter(|c| c.row == 0)
            .map(|c| c.glyph.as_str())
            .collect();
        let r2: String = grid
            .cells
            .iter()
            .filter(|c| c.row == 2)
            .map(|c| c.glyph.as_str())
            .collect();
        assert_eq!(r0, "row0");
        assert_eq!(r2, "row2");
        assert_eq!(grid.content_lines(), 3);

        let partial = parse_vt(
            "a\nb\n",
            10,
            20,
            Rgb::WHITE,
            Rgb::BLACK,
            &AnsiPalette::default(),
        );
        assert_eq!(partial.content_lines(), 2);

        let empty = parse_vt("", 10, 20, Rgb::WHITE, Rgb::BLACK, &AnsiPalette::default());
        assert_eq!(empty.content_lines(), 0);
    }

    #[test]
    fn parses_truecolor_indexed_inverse_and_styled_spaces() {
        let vt = "\x1b[38;2;10;20;30mA\x1b[0m\x1b[7mB\x1b[0m\x1b[48;2;40;50;60m \x1b[0m";
        let bg = Rgb::new(0x1e, 0x1e, 0x2e);
        let fg = Rgb::new(0xcd, 0xd6, 0xf4);
        let grid = parse_vt(vt, 10, 2, fg, bg, &AnsiPalette::default());

        assert_eq!(grid.cells.len(), 3);
        assert_eq!(grid.cells[0].glyph, "A");
        assert_eq!(grid.cells[0].fg, Rgb::new(10, 20, 30));
        assert_eq!(grid.cells[0].bg, None);

        assert_eq!(grid.cells[1].glyph, "B");
        assert_eq!(grid.cells[1].fg, bg);
        assert_eq!(grid.cells[1].bg, Some(fg));

        assert_eq!(grid.cells[2].glyph, " ");
        assert_eq!(grid.cells[2].bg, Some(Rgb::new(40, 50, 60)));
    }

    #[test]
    fn tracks_wide_emoji_and_nerd_font_icons_cleanly() {
        let vt = "🦀\u{f120}X";
        let grid = parse_vt(vt, 10, 2, Rgb::WHITE, Rgb::BLACK, &AnsiPalette::default());

        assert_eq!(grid.cells[0].glyph, "🦀");
        assert_eq!(grid.cells[0].col, 0);
        assert_eq!(grid.cells[0].width, 2);

        assert_eq!(grid.cells[1].glyph, "\u{f120}");
        assert_eq!(grid.cells[1].col, 2);

        let last = grid.cells.last().unwrap();
        assert_eq!(last.glyph, "X");
        assert!(last.col >= 3);
    }
}
