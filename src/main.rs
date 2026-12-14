mod capture;
mod cli;
mod color;
mod config;
mod effect;
mod grid;
mod render;

use std::io::IsTerminal;
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::Parser;

use crate::capture::{capture_screen, fallback, resolve_backend, TermEnv};
use crate::cli::{Cli, Command, ConfigAction, RunOptions};
use crate::color::{probe_terminal_colors, ProbedColors, Rgb};
use crate::config::{load_config, BackendChoice, Config, LoadedConfig};
use crate::effect::{MatrixUpwardEffect, ResolvedTheme};
use crate::render::{clear_direct, run_animation, ClearOptions};

const OSC_PROBE_TIMEOUT: Duration = Duration::from_millis(25);

fn main() -> ExitCode {
    let cli = Cli::parse();

    match cli.command {
        Some(Command::Config { action }) => run_config_cmd(&cli.opts, action),
        Some(Command::Doctor) => run_doctor(&cli.opts),
        Some(Command::Demo) => run_clear(&cli.opts, true),
        None => run_clear(&cli.opts, false),
    }
}

fn load_and_apply_overrides(opts: &RunOptions) -> Result<LoadedConfig, String> {
    let mut loaded = load_config(opts.config.as_deref())?;
    apply_cli_overrides(&mut loaded.config, opts)?;
    Ok(loaded)
}

fn apply_cli_overrides(cfg: &mut Config, opts: &RunOptions) -> Result<(), String> {
    if let Some(ms) = opts.duration_ms {
        if !(50..=10_000).contains(&ms) {
            return Err(format!("--duration must be in 50..=10000 ms (got {ms})"));
        }
        cfg.animation.duration_ms = ms;
    }
    if let Some(fps) = opts.fps {
        if !(10..=240).contains(&fps) {
            return Err(format!("--fps must be in 10..=240 (got {fps})"));
        }
        cfg.animation.fps = fps;
    }
    if opts.keep_scrollback {
        cfg.clear.keep_scrollback = true;
    }
    if opts.clear_scrollback {
        cfg.clear.keep_scrollback = false;
    }
    if opts.no_glitch {
        cfg.animation.glitch = false;
    }
    if let Some(bg_hex) = opts.bg.as_deref() {
        cfg.colors.bg = Some(Rgb::from_hex(bg_hex)?);
    }
    if let Some(tint_arg) = opts.tint.as_deref() {
        let t = tint_arg.trim();
        if t.eq_ignore_ascii_case("none") || t.eq_ignore_ascii_case("original") {
            cfg.colors.tint = None;
        } else {
            cfg.colors.tint = Some(Rgb::from_hex(t)?);
        }
    }
    if let Some(backend_arg) = opts.backend.as_deref() {
        cfg.capture.backend = BackendChoice::parse(backend_arg)?;
    }
    Ok(())
}

fn run_config_cmd(opts: &RunOptions, action: ConfigAction) -> ExitCode {
    match action {
        ConfigAction::Paths => {
            let paths = config::ConfigPaths::resolve(opts.config.as_deref());
            println!(
                "init:       {} ({})",
                paths.init_file.display(),
                if paths.init_file.exists() {
                    "found"
                } else {
                    "not found — using defaults"
                }
            );
            println!("config_dir: {}", paths.config_dir.display());
            println!("lua_dir:    {}", paths.lua_dir.display());
            println!(
                "require:    {}/?.lua;{}/?.lua",
                paths.config_dir.display(),
                paths.lua_dir.display()
            );
            ExitCode::SUCCESS
        }
        ConfigAction::Check => match load_and_apply_overrides(opts) {
            Ok(loaded) => {
                if loaded.loaded_from_file {
                    println!("ok: {}", loaded.paths.init_file.display());
                } else {
                    println!(
                        "ok: defaults (no file at {})",
                        loaded.paths.init_file.display()
                    );
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        },
        ConfigAction::Dump => match load_and_apply_overrides(opts) {
            Ok(loaded) => match serde_json::to_string_pretty(&loaded.config) {
                Ok(json) => {
                    println!("{json}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("failed to serialize config: {e}");
                    ExitCode::FAILURE
                }
            },
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        },
    }
}

fn run_doctor(opts: &RunOptions) -> ExitCode {
    let loaded = match load_and_apply_overrides(opts) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("config error: {e}");
            return ExitCode::FAILURE;
        }
    };

    let env = TermEnv::from_process();
    let selected = resolve_backend(loaded.config.capture.backend, &env);
    let is_tty = std::io::stdout().is_terminal() && std::io::stdin().is_terminal();

    println!("buff doctor");
    println!("-----------");
    println!(
        "config:       {} ({})",
        loaded.paths.init_file.display(),
        if loaded.loaded_from_file {
            "loaded"
        } else {
            "defaults"
        }
    );
    println!("tty:          {}", if is_tty { "yes" } else { "no" });
    if let Ok((cols, rows)) = crossterm::terminal::size() {
        println!("size:         {cols}x{rows}");
    } else {
        println!("size:         unavailable");
    }
    println!(
        "backend:      {selected} (configured: {:?})",
        loaded.config.capture.backend
    );
    println!(
        "env:          HEXE_PANE_API_SOCKET={} TMUX_PANE={} FORN_SOCKET={} KITTY_WINDOW_ID={} KITTY_LISTEN_ON={} TERM={}",
        env.hexe_pane_api_socket.as_deref().unwrap_or("-"),
        env.tmux_pane.as_deref().unwrap_or("-"),
        env.forn_socket.as_deref().unwrap_or("-"),
        env.kitty_window_id.as_deref().unwrap_or("-"),
        env.kitty_listen_on.as_deref().unwrap_or("-"),
        env.term.as_deref().unwrap_or("-"),
    );

    let probed = if is_tty {
        probe_terminal_colors(OSC_PROBE_TIMEOUT)
    } else {
        ProbedColors::default()
    };
    let theme = ResolvedTheme::from_config(&loaded.config.colors, probed.bg, probed.fg);
    println!(
        "colors.bg:    {} (lua={}, osc11={})",
        theme.bg.to_hex(),
        loaded
            .config
            .colors
            .bg
            .map(Rgb::to_hex)
            .unwrap_or_else(|| "auto".into()),
        probed.bg.map(Rgb::to_hex).unwrap_or_else(|| "-".into()),
    );
    println!(
        "colors.fg:    {} (lua={}, osc10={})",
        theme.fg.to_hex(),
        loaded
            .config
            .colors
            .fg
            .map(Rgb::to_hex)
            .unwrap_or_else(|| "auto".into()),
        probed.fg.map(Rgb::to_hex).unwrap_or_else(|| "-".into()),
    );
    println!(
        "colors.tint:  {} (strength={:.2})",
        theme
            .tint
            .map(Rgb::to_hex)
            .unwrap_or_else(|| "original".into()),
        theme.tint_strength
    );
    println!(
        "scrollback:   {}",
        if loaded.config.clear.keep_scrollback {
            "keep (backup)"
        } else {
            "clear (CSI 3J)"
        }
    );

    match capture_screen(loaded.config.capture.backend, &env) {
        Ok(cap) => {
            println!(
                "capture:      ok via {} ({}) — {} bytes",
                cap.backend,
                cap.detail,
                cap.raw_vt.len()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            println!("capture:      fallback ({e})");
            ExitCode::SUCCESS
        }
    }
}

fn run_clear(opts: &RunOptions, demo_mode: bool) -> ExitCode {
    let loaded = match load_and_apply_overrides(opts) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("buff: {e}");
            return ExitCode::FAILURE;
        }
    };
    let cfg = loaded.config;
    let env = TermEnv::from_process();
    let clear_opts = ClearOptions {
        keep_scrollback: cfg.clear.keep_scrollback,
        clear_kitty_images: cfg.clear.clear_kitty_images,
        is_native_kitty: env.is_native_kitty(),
        restore_only: demo_mode,
    };

    // If not attached to a real interactive TTY, perform a clean standard clear immediately.
    if !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
        let _ = clear_direct(clear_opts);
        return ExitCode::SUCCESS;
    }

    let Ok((cols, rows)) = crossterm::terminal::size() else {
        let _ = clear_direct(clear_opts);
        return ExitCode::SUCCESS;
    };

    if cols == 0 || rows == 0 {
        let _ = clear_direct(clear_opts);
        return ExitCode::SUCCESS;
    }

    // 1. Capture live screen BEFORE emitting anything to the terminal (or build demo screen).
    let captured_vt = if demo_mode {
        Some(fallback::demo_vt_screen(cols, rows))
    } else {
        match capture_screen(cfg.capture.backend, &env) {
            Ok(cap) => Some(cap.raw_vt),
            Err(_) if cfg.animation.fallback_sweep => Some(fallback::synthetic_sweep_vt(
                cols,
                rows,
                &cfg.animation.glyphs,
            )),
            Err(_) => None,
        }
    };

    let Some(raw_vt) = captured_vt else {
        let _ = clear_direct(clear_opts);
        return ExitCode::SUCCESS;
    };

    // 2. Only probe OSC 10/11 when Lua didn't already supply both bg and fg.
    let probed = if cfg.colors.bg.is_none() || cfg.colors.fg.is_none() {
        probe_terminal_colors(OSC_PROBE_TIMEOUT)
    } else {
        ProbedColors::default()
    };
    let theme = ResolvedTheme::from_config(&cfg.colors, probed.bg, probed.fg);

    // 3. Parse captured VT into exact cell grid.
    let grid = grid::parse_vt(&raw_vt, cols, rows, theme.fg, theme.bg, &cfg.colors.palette);
    if grid.is_empty() {
        let _ = clear_direct(clear_opts);
        return ExitCode::SUCCESS;
    }

    // 4. Seed animation from current nanosecond clock and run synchronized 60 FPS dissolve.
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x1337_cafe);

    let effect = MatrixUpwardEffect::new(grid, theme, &cfg.animation, seed);
    if let Err(e) = run_animation(
        &effect,
        cfg.animation.duration_ms,
        cfg.animation.fps,
        clear_opts,
    ) {
        let _ = clear_direct(clear_opts);
        eprintln!("buff: render error: {e}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
