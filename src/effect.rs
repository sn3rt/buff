use kine::clock::ease_out_cubic;
use kine::effects::crt::CrtCollapse;
use kine::effects::dissolve::{
    DissolveCell, DissolveConfig, DissolveField, DissolveGlyph, FADE_GLYPHS, VISIBILITY_DIST_SQ,
};
use kine::effects::ember::Ember;
use kine::effects::fade::{FadeZoom, DEFAULT_MIN_ZOOM};
use kine::effects::origami::Origami;
use kine::effects::suction::Suction;
use kine::effects::vortex::Vortex;
use kine::effects::DeformField;
use kine::tui::cell_uv;

use crate::color::Rgb;
use crate::config::{AnimationConfig, ClearStyle, ColorsConfig};
use crate::grid::{GridCell, ScreenGrid};

/// Resolved theme colors used during the animation.
#[derive(Debug, Clone, Copy)]
pub struct ResolvedTheme {
    pub bg: Rgb,
    pub fg: Rgb,
    pub tint: Option<Rgb>,
    pub trail: Option<Rgb>,
    pub head: Option<Rgb>,
    pub tint_strength: f32,
}

impl ResolvedTheme {
    pub fn from_config(cfg: &ColorsConfig, probed_bg: Option<Rgb>, probed_fg: Option<Rgb>) -> Self {
        let bg = cfg.bg.or(probed_bg).unwrap_or(Rgb::BLACK);
        let fg = cfg.fg.or(probed_fg).unwrap_or(Rgb::WHITE);
        let tint_strength = if cfg.tint.is_some() {
            cfg.tint_strength.clamp(0.0, 1.0)
        } else {
            0.0
        };
        Self {
            bg,
            fg,
            tint: cfg.tint,
            trail: cfg.trail,
            head: cfg.head,
            tint_strength,
        }
    }
}

/// A single rendered cell in an animation frame.
#[derive(Debug, Clone)]
pub struct DrawCell {
    pub glyph: String,
    pub width: u8,
    pub fg: Rgb,
    pub bg: Option<Rgb>,
    pub bold: bool,
    pub italic: bool,
    /// Render priority: real particles (2) > trails (1) > empty (0).
    priority: u8,
}

/// Dense `rows * cols` frame buffer produced by [`ClearEffect::sample`].
#[derive(Debug, Clone)]
pub struct FrameBuffer {
    pub cols: u16,
    pub rows: u16,
    /// `Some(DrawCell)` at the leading column of a glyph; `None` for empty or wide continuation.
    pub cells: Vec<Option<DrawCell>>,
    pub active_count: usize,
}

impl FrameBuffer {
    fn new_empty(cols: u16, rows: u16) -> Self {
        Self {
            cols,
            rows,
            cells: vec![None; cols as usize * rows as usize],
            active_count: 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.active_count == 0
    }

    fn place(&mut self, col: u16, row: u16, cell: DrawCell) {
        if col >= self.cols || row >= self.rows {
            return;
        }
        if cell.width == 2 && col + 1 >= self.cols {
            return;
        }
        let idx = row as usize * self.cols as usize + col as usize;
        if let Some(existing) = &self.cells[idx] {
            if existing.priority > cell.priority {
                return;
            }
        }
        if col > 0 {
            if let Some(left) = &self.cells[idx - 1] {
                if left.width == 2 && left.priority >= cell.priority {
                    return;
                }
            }
        }
        if cell.width == 2 {
            if let Some(right) = &self.cells[idx + 1] {
                if right.priority > cell.priority {
                    return;
                }
            }
            if self.cells[idx + 1].is_some() {
                self.cells[idx + 1] = None;
                self.active_count = self.active_count.saturating_sub(1);
            }
        }
        if self.cells[idx].is_none() {
            self.active_count += 1;
        }
        self.cells[idx] = Some(cell);
    }
}

enum EffectEngine {
    Dissolve {
        field: DissolveField,
        glyphs: Vec<char>,
    },
    Ember(Ember),
    Crt(CrtCollapse),
    Vortex(Vortex),
    Suction(Suction),
    Origami(Origami),
    Fade,
}

/// Terminal clear animation engine backed by `kine`.
pub struct ClearEffect {
    cols: u16,
    rows: u16,
    cells: Vec<GridCell>,
    theme: ResolvedTheme,
    engine: EffectEngine,
}

impl ClearEffect {
    pub fn new(grid: ScreenGrid, theme: ResolvedTheme, anim: &AnimationConfig, seed: u64) -> Self {
        let cols = grid.cols;
        let rows = grid.rows;
        let seed32 = (seed ^ (seed >> 32)) as u32;

        let engine = match anim.style {
            ClearStyle::Dissolve => {
                let cfg = DissolveConfig {
                    trail_length: anim.trail_length,
                    tint_strength: theme.tint_strength,
                    glitch: anim.glitch,
                };
                let glyphs: Vec<char> = anim.glyphs.chars().collect();
                let field = DissolveField::new(cols, rows, 0, seed, cfg);
                EffectEngine::Dissolve { field, glyphs }
            }
            ClearStyle::Ember => EffectEngine::Ember(Ember {
                seed: seed32,
                ..Default::default()
            }),
            ClearStyle::Crt => EffectEngine::Crt(CrtCollapse::default()),
            ClearStyle::Vortex => EffectEngine::Vortex(Vortex::default()),
            ClearStyle::Suction => EffectEngine::Suction(Suction {
                anchor: (0.5, 0.0),
                pinch: 0.85,
            }),
            ClearStyle::Origami => EffectEngine::Origami(Origami::default()),
            ClearStyle::Fade => EffectEngine::Fade,
        };

        Self {
            cols,
            rows,
            cells: grid.cells,
            theme,
            engine,
        }
    }

    /// Sample the animation state at normalized progress `t` in `[0.0, 1.0]`.
    pub fn sample(&self, t: f32) -> FrameBuffer {
        let mut frame = FrameBuffer::new_empty(self.cols, self.rows);
        if !t.is_finite() || self.cols == 0 || self.rows == 0 {
            return frame;
        }
        let t = t.clamp(0.0, 1.0);
        if t >= 1.0 {
            return frame;
        }
        if t <= 0.0001 {
            for cell in &self.cells {
                place_unchanged(&mut frame, cell);
            }
            return frame;
        }

        match &self.engine {
            EffectEngine::Dissolve { field, glyphs } => {
                self.sample_dissolve(&mut frame, field, glyphs, t);
            }
            EffectEngine::Ember(fx) => {
                self.sample_deform(&mut frame, fx, t, true);
            }
            EffectEngine::Crt(fx) => {
                self.sample_deform(&mut frame, fx, t, false);
            }
            EffectEngine::Vortex(fx) => {
                self.sample_deform(&mut frame, fx, t, false);
            }
            EffectEngine::Suction(fx) => {
                self.sample_deform(&mut frame, fx, t, false);
            }
            EffectEngine::Origami(fx) => {
                self.sample_deform(&mut frame, fx, t, false);
            }
            EffectEngine::Fade => {
                self.sample_fade(&mut frame, t);
            }
        }

        frame
    }

    fn sample_dissolve(
        &self,
        frame: &mut FrameBuffer,
        field: &DissolveField,
        glyphs: &[char],
        t: f32,
    ) {
        let bg = self.theme.bg;

        for cell in &self.cells {
            match field.eval_cell(cell.col, cell.row, cell.width, t, glyphs.len()) {
                DissolveCell::Unchanged => place_unchanged(frame, cell),
                DissolveCell::Gone => {}
                DissolveCell::InFlight(inflight) => {
                    let cur_row = (f32::from(cell.row) - inflight.lift_rows).round() as i32;

                    let target_tint = self.theme.tint.unwrap_or(cell.fg);
                    let head_col = self
                        .theme
                        .head
                        .unwrap_or_else(|| target_tint.lerp(Rgb::WHITE, 0.45));
                    let trail_base = self
                        .theme
                        .trail
                        .unwrap_or_else(|| target_tint.lerp(bg, 0.35));

                    let mut fg = cell.fg.lerp(target_tint, inflight.tint_mix);
                    if inflight.flash_mix > 0.0 {
                        fg = fg.lerp(head_col, inflight.flash_mix);
                    }
                    fg = fg.lerp(bg, inflight.fg_fade);

                    let cell_bg = cell.bg.and_then(|cbg| {
                        let faded = cbg.lerp(bg, inflight.bg_fade);
                        (faded.dist_sq(bg) > VISIBILITY_DIST_SQ).then_some(faded)
                    });

                    if cur_row >= 0 && cur_row < i32::from(self.rows) {
                        let fg_visible = fg.dist_sq(bg) > VISIBILITY_DIST_SQ;
                        if fg_visible || cell_bg.is_some() {
                            let (glyph, width) = resolve_dissolve_glyph(
                                &cell.glyph,
                                cell.width,
                                inflight.glyph,
                                glyphs,
                            );
                            frame.place(
                                cell.col,
                                cur_row as u16,
                                DrawCell {
                                    glyph,
                                    width,
                                    fg,
                                    bg: cell_bg,
                                    bold: cell.bold && inflight.keep_bold,
                                    italic: cell.italic,
                                    priority: 2,
                                },
                            );
                        }
                    }

                    if cell.glyph != " " {
                        for trail in inflight.trails {
                            let tr = cur_row + i32::from(trail.offset_rows);
                            if tr < 0 || tr >= i32::from(self.rows) {
                                continue;
                            }
                            let trail_fg = bg.lerp(trail_base, trail.decay);
                            if trail_fg.dist_sq(bg) <= VISIBILITY_DIST_SQ {
                                continue;
                            }
                            let (glyph, _) = resolve_dissolve_glyph("·", 1, trail.glyph, glyphs);
                            frame.place(
                                cell.col,
                                tr as u16,
                                DrawCell {
                                    glyph,
                                    width: 1,
                                    fg: trail_fg,
                                    bg: None,
                                    bold: false,
                                    italic: false,
                                    priority: 1,
                                },
                            );
                        }
                    }
                }
            }
        }
    }

    fn sample_deform<F: DeformField>(
        &self,
        frame: &mut FrameBuffer,
        field: &F,
        t: f32,
        use_ember_ramp: bool,
    ) {
        let bg = self.theme.bg;
        let cols_f = f32::from(self.cols.max(1));
        let rows_f = f32::from(self.rows.max(1));

        for cell in &self.cells {
            let (u, v) = cell_uv(cell.col, cell.row, self.cols, self.rows);
            let s = field.sample(u, v, t);
            if s.alpha <= 0.02 || !s.u.is_finite() || !s.v.is_finite() {
                continue;
            }

            let out_col = (s.u * cols_f - 0.5).round() as i32;
            let out_row = (s.v * rows_f - 0.5).round() as i32;
            if out_col < 0
                || out_col >= i32::from(self.cols)
                || out_row < 0
                || out_row >= i32::from(self.rows)
            {
                continue;
            }

            // Apply surface shading (e.g. Origami panels), then heat glow (Ember/CRT), then fade.
            let mut fg = bg.lerp(cell.fg, s.shade.clamp(0.0, 1.0));
            if s.heat > 0.01 {
                let glow = if use_ember_ramp {
                    Rgb::ember_glow(s.heat)
                } else {
                    self.theme
                        .head
                        .or(self.theme.tint)
                        .unwrap_or(Rgb::WHITE)
                        .lerp(Rgb::WHITE, 0.5)
                };
                fg = fg.lerp(glow, s.heat.clamp(0.0, 1.0));
            }
            fg = bg.lerp(fg, s.alpha.clamp(0.0, 1.0));

            let cell_bg = cell.bg.and_then(|cbg| {
                let shaded = bg.lerp(cbg, (s.shade * s.alpha).clamp(0.0, 1.0));
                (shaded.dist_sq(bg) > VISIBILITY_DIST_SQ).then_some(shaded)
            });

            if fg.dist_sq(bg) <= VISIBILITY_DIST_SQ && cell_bg.is_none() {
                continue;
            }

            // Dissolve wide icons cleanly into shade blocks once heavily faded or burned.
            let (glyph, width) = if s.alpha < 0.35 && cell.glyph != " " {
                let idx = (((1.0 - s.alpha / 0.35) * FADE_GLYPHS.len() as f32).floor() as usize)
                    .min(FADE_GLYPHS.len() - 1);
                (FADE_GLYPHS[idx].to_string(), 1)
            } else {
                let w = if cell.width == 2 && (out_col as u16) + 1 >= self.cols {
                    1
                } else {
                    cell.width
                };
                if w == 1 && cell.width == 2 {
                    ("·".to_string(), 1)
                } else {
                    (cell.glyph.clone(), w)
                }
            };

            frame.place(
                out_col as u16,
                out_row as u16,
                DrawCell {
                    glyph,
                    width,
                    fg,
                    bg: cell_bg,
                    bold: cell.bold && s.alpha > 0.5,
                    italic: cell.italic,
                    priority: 2,
                },
            );
        }
    }

    fn sample_fade(&self, frame: &mut FrameBuffer, t: f32) {
        let bg = self.theme.bg;
        let eased = ease_out_cubic(f64::from(t));
        let fz = FadeZoom::close(eased, DEFAULT_MIN_ZOOM);
        if fz.alpha <= 0.02 {
            return;
        }

        let cols_f = f32::from(self.cols.max(1));
        let rows_f = f32::from(self.rows.max(1));
        let zoom = fz.zoom as f32;

        for cell in &self.cells {
            let (u, v) = cell_uv(cell.col, cell.row, self.cols, self.rows);
            let zu = 0.5 + (u - 0.5) * zoom;
            let zv = 0.5 + (v - 0.5) * zoom;
            let out_col = (zu * cols_f - 0.5).round() as i32;
            let out_row = (zv * rows_f - 0.5).round() as i32;
            if out_col < 0
                || out_col >= i32::from(self.cols)
                || out_row < 0
                || out_row >= i32::from(self.rows)
            {
                continue;
            }

            let fg = bg.lerp(cell.fg, fz.alpha);
            let cell_bg = cell.bg.and_then(|cbg| {
                let faded = bg.lerp(cbg, fz.alpha);
                (faded.dist_sq(bg) > VISIBILITY_DIST_SQ).then_some(faded)
            });
            if fg.dist_sq(bg) <= VISIBILITY_DIST_SQ && cell_bg.is_none() {
                continue;
            }

            let width = if cell.width == 2 && (out_col as u16) + 1 >= self.cols {
                continue;
            } else {
                cell.width
            };

            frame.place(
                out_col as u16,
                out_row as u16,
                DrawCell {
                    glyph: cell.glyph.clone(),
                    width,
                    fg,
                    bg: cell_bg,
                    bold: cell.bold && fz.alpha > 0.5,
                    italic: cell.italic,
                    priority: 2,
                },
            );
        }
    }
}

fn place_unchanged(frame: &mut FrameBuffer, cell: &GridCell) {
    frame.place(
        cell.col,
        cell.row,
        DrawCell {
            glyph: cell.glyph.clone(),
            width: cell.width,
            fg: cell.fg,
            bg: cell.bg,
            bold: cell.bold,
            italic: cell.italic,
            priority: 2,
        },
    );
}

fn resolve_dissolve_glyph(
    orig: &str,
    orig_width: u8,
    choice: DissolveGlyph,
    glyphs: &[char],
) -> (String, u8) {
    if orig == " " {
        return (" ".to_string(), 1);
    }
    match choice {
        DissolveGlyph::Original => (orig.to_string(), orig_width),
        DissolveGlyph::Matrix(idx) => {
            if let Some(&ch) = glyphs.get(idx) {
                (ch.to_string(), 1)
            } else {
                (orig.to_string(), orig_width)
            }
        }
        DissolveGlyph::Evaporate(idx) => {
            let ch = FADE_GLYPHS[idx.min(FADE_GLYPHS.len() - 1)];
            (ch.to_string(), 1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::AnsiPalette;
    use crate::grid::parse_vt;

    #[test]
    fn frame_zero_matches_original_and_frame_one_is_completely_empty() {
        let vt = "\x1b[31mHello\x1b[0m 🦀 \u{f120}\n\x1b[32mMatrix World!\x1b[0m";
        let grid = parse_vt(vt, 40, 10, Rgb::WHITE, Rgb::BLACK, &AnsiPalette::default());
        let orig_count = grid.cells.len();
        assert!(orig_count > 10);

        let theme = ResolvedTheme::from_config(&ColorsConfig::default(), None, None);
        let anim = AnimationConfig::default();
        let effect = ClearEffect::new(grid, theme, &anim, 42);

        let f0 = effect.sample(0.0);
        assert_eq!(f0.active_count, orig_count);

        let f_mid = effect.sample(0.45);
        assert!(f_mid.active_count > 0);

        let f_end = effect.sample(1.0);
        assert!(f_end.is_empty());
        assert_eq!(f_end.active_count, 0);
    }

    #[test]
    fn all_kine_styles_match_endpoints_and_stay_in_bounds() {
        let styles = [
            ClearStyle::Dissolve,
            ClearStyle::Ember,
            ClearStyle::Crt,
            ClearStyle::Vortex,
            ClearStyle::Suction,
            ClearStyle::Origami,
            ClearStyle::Fade,
        ];
        let vt = "\x1b[36mHeader 🦀\x1b[0m\n\x1b[32mLine two \u{f120}\x1b[0m\n\x1b[48;2;40;50;60m badge \x1b[0m";
        let theme = ResolvedTheme::from_config(&ColorsConfig::default(), None, None);

        for style in styles {
            let grid = parse_vt(vt, 40, 12, Rgb::WHITE, Rgb::BLACK, &AnsiPalette::default());
            let orig = grid.cells.len();
            let anim = AnimationConfig {
                style,
                ..Default::default()
            };
            let effect = ClearEffect::new(grid, theme, &anim, 123);

            assert_eq!(effect.sample(0.0).active_count, orig, "{style:?} at t=0");
            let mid = effect.sample(0.45);
            for (i, slot) in mid.cells.iter().enumerate() {
                if let Some(c) = slot {
                    let col = (i % 40) as u16;
                    assert!(col + u16::from(c.width) <= 40, "{style:?} out of bounds");
                }
            }
            assert!(effect.sample(1.0).is_empty(), "{style:?} at t=1");
            assert!(effect.sample(f32::NAN).is_empty(), "{style:?} at NaN");
        }
    }

    #[test]
    fn handles_edge_case_grid_sizes_and_no_glitch_or_original_tint() {
        for (cols, rows) in [(1, 1), (80, 24), (200, 60)] {
            let grid = parse_vt(
                "A🦀B\nC\u{f120}D",
                cols,
                rows,
                Rgb::WHITE,
                Rgb::BLACK,
                &AnsiPalette::default(),
            );
            let colors = ColorsConfig {
                tint: None,
                ..Default::default()
            };
            let theme = ResolvedTheme::from_config(&colors, None, None);
            let anim = AnimationConfig {
                glitch: false,
                trail_length: 0,
                ..Default::default()
            };

            let effect = ClearEffect::new(grid, theme, &anim, 7);
            for step in 0..=20 {
                let t = step as f32 / 20.0;
                let frame = effect.sample(t);
                for (i, slot) in frame.cells.iter().enumerate() {
                    if let Some(c) = slot {
                        let col = (i % cols as usize) as u16;
                        assert!(col + u16::from(c.width) <= cols);
                    }
                }
            }
            assert!(effect.sample(1.0).is_empty());
        }
    }
}
