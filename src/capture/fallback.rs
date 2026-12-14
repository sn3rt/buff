/// Build a colorful sample VT screen filled with ASCII, box-drawing, and Nerd Font / Unicode icons
/// for `buff demo`.
pub fn demo_vt_screen(cols: u16, rows: u16) -> String {
    let width = cols.max(20) as usize;
    let bar = "─".repeat(width.saturating_sub(2));
    let lines = [
        format!("\x1b[1;36m╭{bar}╮\x1b[0m"),
        "\x1b[1;36m│\x1b[0m \x1b[1;32m\u{f120} buff\x1b[0m  \x1b[35m\u{e0a0} main\x1b[0m  \x1b[33m★ Matrix-upward dissolve demo\x1b[0m  \x1b[90m60 FPS\x1b[0m".to_string(),
        format!("\x1b[1;36m╰{bar}╯\x1b[0m"),
        String::new(),
        "\x1b[1;34m~/Projects/buff\x1b[0m \x1b[32m❯\x1b[0m \x1b[37mcargo test --release\x1b[0m".to_string(),
        "   \x1b[1;32mCompiling\x1b[0m buff v0.1.0 (/home/vdzee/Projects/buff)".to_string(),
        "    \x1b[1;32mFinished\x1b[0m `release` profile [optimized] target(s) in 1.14s".to_string(),
        "     \x1b[1;32mRunning\x1b[0m unittests src/main.rs".to_string(),
        "test hooks::example_hexe_hook_captures_via_unix_socket ... \x1b[32mok\x1b[0m".to_string(),
        "test hooks::example_forn_hook_captures_via_unix_socket ... \x1b[32mok\x1b[0m".to_string(),
        "test config::lua_theme_generator_compose ... \x1b[32mok\x1b[0m".to_string(),
        "test effect::upward_matrix_dissolve_clears_all ... \x1b[32mok\x1b[0m".to_string(),
        String::new(),
        "  \x1b[38;2;243;139;168m●\x1b[0m \x1b[1mIcons & Unicode:\x1b[0m  🦀 Rust   ❄️  Nix   ⚡ Kitty   🔥 Forn   🪟 tmux   ⬡ Hexe   🌙 Lua".to_string(),
        "  \x1b[38;2;166;227;161m▸\x1b[0m \x1b[38;2;137;180;250mASCII + Box Art:\x1b[0m  ┌──[MATRIX]──┐  ░▒▓█  0xDEADBEEF  λx.x".to_string(),
        "  \x1b[38;2;249;226;175m▸\x1b[0m \x1b[48;2;49;50;68m\x1b[38;2;205;214;244m  Styled background badges fade cleanly too!  \x1b[0m".to_string(),
        String::new(),
        "\x1b[1;34m~/Projects/buff\x1b[0m \x1b[32m❯\x1b[0m \x1b[36mbuff\x1b[0m".to_string(),
    ];

    lines
        .into_iter()
        .take(rows as usize)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Generate a sparse Matrix-glyph veil when no live capture backend is available
/// and `animation.fallback_sweep` is enabled.
pub fn synthetic_sweep_vt(cols: u16, rows: u16, glyphs: &str) -> String {
    let chars: Vec<char> = glyphs.chars().collect();
    if chars.is_empty() || cols == 0 || rows == 0 {
        return String::new();
    }
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15 ^ ((cols as u64) << 16) ^ (rows as u64);
    let mut next_u64 = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    let mut out = String::with_capacity((cols as usize + 1) * rows as usize);
    for r in 0..rows {
        if r > 0 {
            out.push('\n');
        }
        for _c in 0..cols {
            let v = next_u64();
            if v % 5 == 0 {
                let ch = chars[(v as usize / 5) % chars.len()];
                out.push(ch);
            } else {
                out.push(' ');
            }
        }
    }
    out
}
