use crate::color::Rgb;
use crate::config::{AnimationConfig, ColorsConfig};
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

/// Dense `rows * cols` frame buffer produced by [`MatrixUpwardEffect::sample`].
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
        // Avoid colliding into an already-placed higher-priority wide glyph to the left.
        if col > 0 {
            if let Some(left) = &self.cells[idx - 1] {
                if left.width == 2 && left.priority >= cell.priority {
                    return;
                }
            }
        }
        // If we are placing a wide glyph, ensure its right slot isn't higher priority.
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

#[derive(Debug, Clone)]
struct Particle {
    cell: GridCell,
    start_t: f32,
    life: f32,
    travel_rows: f32,
    seed: u64,
}

pub struct MatrixUpwardEffect {
    cols: u16,
    rows: u16,
    particles: Vec<Particle>,
    theme: ResolvedTheme,
    glitch: bool,
    trail_length: u8,
    glyphs: Vec<char>,
}

const FADE_GLYPHS: [char; 4] = ['▓', '▒', '░', '·'];

impl MatrixUpwardEffect {
    pub fn new(grid: ScreenGrid, theme: ResolvedTheme, anim: &AnimationConfig, seed: u64) -> Self {
        let cols = grid.cols;
        let rows = grid.rows;
        let mut rng = XorShift64::new(seed ^ ((cols as u64) << 16) ^ (rows as u64) ^ 0x517c_c1b7);

        // Precompute per-column upward Matrix stream parameters with subtle horizontal cohesion.
        let mut col_raw = vec![0.0f32; cols as usize];
        let mut col_speed = vec![1.0f32; cols as usize];
        for c in 0..cols as usize {
            col_raw[c] = rng.next_f32();
            col_speed[c] = 0.85 + rng.next_f32() * 0.60;
        }
        let mut col_delay = vec![0.0f32; cols as usize];
        for c in 0..cols as usize {
            let left = col_raw[c.saturating_sub(1)];
            let mid = col_raw[c];
            let right = col_raw[(c + 1).min(cols.saturating_sub(1) as usize)];
            // Blend 65% own column + 35% neighbors for organic Matrix ribbons.
            let smooth = mid * 0.65 + (left + right) * 0.175;
            col_delay[c] = smooth * 0.28;
        }

        let rows_f = rows.max(1) as f32;
        let mut particles = Vec::with_capacity(grid.cells.len());

        for cell in grid.cells {
            let c_idx = (cell.col as usize).min(cols.saturating_sub(1) as usize);
            let row_norm = cell.row as f32 / rows_f;
            let jitter = rng.next_f32() * 0.08;

            // Upper rows catch the upward suction slightly earlier, peeling top-to-bottom.
            let start_t = (col_delay[c_idx] + row_norm * 0.14 + jitter).clamp(0.0, 0.44);
            let remaining = (0.98 - start_t).max(0.32);
            let life = (remaining * (0.78 + rng.next_f32() * 0.22)).min(remaining);

            // Pull upward decisively so top rows exit viewport and lower rows visibly ascend & dissolve.
            let base_travel = ((cell.row as f32 + 5.0) * 0.70).max(8.0);
            let travel_rows = base_travel * col_speed[c_idx];

            let p_seed = rng.next_u64();
            particles.push(Particle {
                cell,
                start_t,
                life,
                travel_rows,
                seed: p_seed,
            });
        }

        let glyphs: Vec<char> = anim.glyphs.chars().collect();
        let glyphs = if glyphs.is_empty() {
            FADE_GLYPHS.to_vec()
        } else {
            glyphs
        };

        Self {
            cols,
            rows,
            particles,
            theme,
            glitch: anim.glitch,
            trail_length: anim.trail_length,
            glyphs,
        }
    }

    /// Sample the animation state at normalized progress `t` in `[0.0, 1.0]`.
    pub fn sample(&self, t: f32) -> FrameBuffer {
        let t = t.clamp(0.0, 1.0);
        let mut frame = FrameBuffer::new_empty(self.cols, self.rows);
        if t >= 1.0 || self.cols == 0 || self.rows == 0 {
            return frame;
        }

        // Quantized glitch tick (~18 Hz) so Matrix shimmer looks intentional rather than noisy.
        let glitch_tick = (t * 18.0) as u64;
        let bg = self.theme.bg;

        for p in &self.particles {
            if t <= 0.0001 || t <= p.start_t {
                // Exact replica of the original screen before this particle lifts off.
                frame.place(
                    p.cell.col,
                    p.cell.row,
                    DrawCell {
                        glyph: p.cell.glyph.clone(),
                        width: p.cell.width,
                        fg: p.cell.fg,
                        bg: p.cell.bg,
                        bold: p.cell.bold,
                        italic: p.cell.italic,
                        priority: 2,
                    },
                );
                continue;
            }

            let local_p = ((t - p.start_t) / p.life).clamp(0.0, 1.0);
            if local_p >= 1.0 {
                continue;
            }

            // Upward acceleration: eases in smoothly then pulls briskly upward.
            let lift = local_p.powf(1.85) * p.travel_rows;
            let cur_row_f = p.cell.row as f32 - lift;
            let cur_row_i = cur_row_f.round() as i32;

            // Color evolution: optional ignition flash -> theme tint -> smooth ease-out fade into bg.
            let target_tint = self.theme.tint.unwrap_or(p.cell.fg);
            let head_col = self
                .theme
                .head
                .unwrap_or_else(|| target_tint.lerp(Rgb::WHITE, 0.45));
            let trail_base = self
                .theme
                .trail
                .unwrap_or_else(|| target_tint.lerp(bg, 0.35));

            let tint_mix = (local_p * 2.4).min(1.0) * self.theme.tint_strength;
            let mut fg = p.cell.fg.lerp(target_tint, tint_mix);

            // Brief subtle phosphor lift-off spark on start of pull.
            if local_p < 0.18 && self.theme.tint_strength > 0.0 {
                let flash = (1.0 - (local_p / 0.18)) * 0.45 * self.theme.tint_strength;
                fg = fg.lerp(head_col, flash);
            }

            // Smooth ease-out fade toward terminal background.
            let fade = ((local_p - 0.10) / 0.90).clamp(0.0, 1.0);
            let fade_curve = 1.0 - (1.0 - fade).powi(2);
            fg = fg.lerp(bg, fade_curve);

            let cell_bg = p.cell.bg.and_then(|cbg| {
                // Background badges dissolve slightly faster than foreground text.
                let bg_fade = (local_p * 1.35).clamp(0.0, 1.0);
                let faded = cbg.lerp(bg, bg_fade);
                if faded.dist_sq(bg) <= 18 {
                    None
                } else {
                    Some(faded)
                }
            });

            // Place the ascending glyph if still inside viewport and visibly distinct from bg.
            if cur_row_i >= 0 && cur_row_i < self.rows as i32 {
                let fg_visible = fg.dist_sq(bg) > 18;
                if fg_visible || cell_bg.is_some() {
                    let (glyph, width) = self.choose_glyph(p, local_p, glitch_tick);
                    frame.place(
                        p.cell.col,
                        cur_row_i as u16,
                        DrawCell {
                            glyph,
                            width,
                            fg,
                            bg: cell_bg,
                            bold: p.cell.bold && local_p < 0.35,
                            italic: p.cell.italic,
                            priority: 2,
                        },
                    );
                }
            }

            // Emit short-lived Matrix wake trails below the ascending cell.
            if self.trail_length > 0 && lift >= 0.65 && p.cell.glyph != " " {
                let max_trail = (lift.floor() as u8).min(self.trail_length);
                for k in 1..=max_trail {
                    let tr = cur_row_i + k as i32;
                    if tr < 0 || tr >= self.rows as i32 || tr > p.cell.row as i32 {
                        continue;
                    }
                    let decay = (1.0 - local_p) * (0.62 / (k as f32 + 0.35));
                    if decay <= 0.05 {
                        continue;
                    }
                    let trail_fg = bg.lerp(trail_base, decay);
                    if trail_fg.dist_sq(bg) <= 18 {
                        continue;
                    }
                    let trail_char = self.pick_trail_char(p.seed, tr as u64, k, glitch_tick);
                    frame.place(
                        p.cell.col,
                        tr as u16,
                        DrawCell {
                            glyph: trail_char.to_string(),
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

        frame
    }

    fn choose_glyph(&self, p: &Particle, local_p: f32, tick: u64) -> (String, u8) {
        if p.cell.glyph == " " {
            return (" ".to_string(), 1);
        }
        if !self.glitch {
            // Even with glitch disabled, convert wide icons near full fade into single-cell dots
            // only if needed; otherwise keep original glyph intact.
            return (p.cell.glyph.clone(), p.cell.width);
        }

        let h = mix64(p.seed ^ tick.wrapping_mul(0x9e37_79b9_7f4a_7c15));

        // Final evaporation stage: soft shade/dot dissolve.
        if local_p > 0.74 {
            let idx = (((local_p - 0.74) / 0.26) * (FADE_GLYPHS.len() as f32))
                .floor()
                .clamp(0.0, (FADE_GLYPHS.len() - 1) as f32) as usize;
            return (FADE_GLYPHS[idx].to_string(), 1);
        }

        // Wide icons/emojis dissolve into single-width Matrix glyphs once lifted so all icons
        // visibly break apart and clear away without half-cell artifacts.
        if p.cell.width == 2 && local_p > 0.22 {
            let ch = self.glyphs[(h as usize) % self.glyphs.len()];
            return (ch.to_string(), 1);
        }

        // Progressive Matrix shimmer probability for ASCII and single-width icons.
        let shimmer_prob = ((local_p - 0.08) * 1.15).clamp(0.0, 0.85);
        let roll = ((h >> 16) & 0xffff) as f32 / 65535.0;
        if roll < shimmer_prob {
            let ch = self.glyphs[(h as usize) % self.glyphs.len()];
            (ch.to_string(), 1)
        } else {
            (p.cell.glyph.clone(), p.cell.width)
        }
    }

    fn pick_trail_char(&self, seed: u64, row: u64, k: u8, tick: u64) -> char {
        let h = mix64(seed ^ row.wrapping_mul(0xbf58_476d_1ce4_e5b9) ^ (tick >> 1));
        if k >= self.trail_length || (h & 3) == 0 {
            FADE_GLYPHS[((k as usize) + 1).min(FADE_GLYPHS.len() - 1)]
        } else {
            self.glyphs[(h as usize) % self.glyphs.len()]
        }
    }
}

struct XorShift64(u64);

impl XorShift64 {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0xdead_beef_cafe_babe
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32)
    }
}

fn mix64(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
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
        let effect = MatrixUpwardEffect::new(grid, theme, &anim, 42);

        let f0 = effect.sample(0.0);
        assert_eq!(f0.active_count, orig_count);

        let f_mid = effect.sample(0.45);
        assert!(f_mid.active_count > 0);

        let f_end = effect.sample(1.0);
        assert!(f_end.is_empty());
        assert_eq!(f_end.active_count, 0);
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

            let effect = MatrixUpwardEffect::new(grid, theme, &anim, 7);
            for step in 0..=20 {
                let t = step as f32 / 20.0;
                let frame = effect.sample(t);
                for (i, slot) in frame.cells.iter().enumerate() {
                    if let Some(c) = slot {
                        let col = (i % cols as usize) as u16;
                        assert!(col + c.width as u16 <= cols);
                    }
                }
            }
            assert!(effect.sample(1.0).is_empty());
        }
    }
}
