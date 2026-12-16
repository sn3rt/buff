mod capture;
mod cli;
mod color;
mod config;
mod effect;
mod grid;
mod hooks;
mod render;

use std::io::{IsTerminal, Read};
use std::process::ExitCode;
use std::time::Duration;

use clap::Parser;
use serde::Serialize;

use crate::capture::fallback;
use crate::cli::{Cli, Command, ConfigAction, RunOptions};
use crate::color::{probe_terminal_colors, ProbedColors, Rgb};
use crate::config::{load_config, ClearStyle, Config, LoadedConfig};
use crate::effect::{ClearEffect, ResolvedTheme};
use crate::hooks::{HookAttemptStatus, HookSelection, HookSummary};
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
    if let Some(style_arg) = opts.style.as_deref() {
        cfg.animation.style = ClearStyle::parse(style_arg)?;
    }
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
    if let Some(hook_arg) = opts.hook.as_deref() {
        cfg.capture.hook = HookSelection::parse(hook_arg)?;
    }
    Ok(())
}

#[derive(Serialize)]
struct ConfigDump<'a> {
    #[serde(flatten)]
    config: &'a Config,
    hooks: &'a [HookSummary],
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
                    println!(
                        "ok: {} ({} hook{})",
                        loaded.paths.init_file.display(),
                        loaded.hooks.summaries().len(),
                        if loaded.hooks.summaries().len() == 1 {
                            ""
                        } else {
                            "s"
                        }
                    );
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
            Ok(loaded) => {
                let dump = ConfigDump {
                    config: &loaded.config,
                    hooks: loaded.hooks.summaries(),
                };
                match serde_json::to_string_pretty(&dump) {
                    Ok(json) => {
                        println!("{json}");
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("failed to serialize config: {e}");
                        ExitCode::FAILURE
                    }
                }
            }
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

    let is_tty = std::io::stdout().is_terminal() && std::io::stdin().is_terminal();
    let size = crossterm::terminal::size().ok();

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
    if let Some((cols, rows)) = size {
        println!("size:         {cols}x{rows}");
    } else {
        println!("size:         unavailable");
    }
    println!(
        "style:        {} ({}ms @ {} fps)",
        loaded.config.animation.style.as_str(),
        loaded.config.animation.duration_ms,
        loaded.config.animation.fps,
    );
    println!(
        "hook mode:    {}",
        loaded.config.capture.hook.display_name()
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

    if loaded.hooks.is_empty() {
        println!("hooks:        none registered");
        println!(
            "hint:         copy examples/hooks/{{krax,hexe,tmux,forn,kitty}}.lua into {}/hooks/ and require() them in init.lua",
            loaded.paths.config_dir.display()
        );
        return ExitCode::SUCCESS;
    }

    if loaded.config.capture.hook == HookSelection::None {
        let names: Vec<&str> = loaded
            .hooks
            .summaries()
            .iter()
            .map(|h| h.name.as_str())
            .collect();
        println!("hooks ({}):   {} (disabled)", names.len(), names.join(", "));
        println!("capture:      skipped (hook mode = none)");
        return ExitCode::SUCCESS;
    }

    let (cols, rows) = size.unwrap_or((80, 24));
    let report = loaded.hooks.run(&loaded.config.capture.hook, cols, rows);

    println!("hooks ({}):", loaded.hooks.summaries().len());
    for (idx, attempt) in report.attempts.iter().enumerate() {
        let status_str = match &attempt.status {
            HookAttemptStatus::Skipped => "skipped (when=false)".to_string(),
            HookAttemptStatus::NotSelected => "not selected".to_string(),
            HookAttemptStatus::MatchedOk { bytes, elapsed_ms } => {
                format!("ok — {bytes} bytes in {elapsed_ms:.1}ms")
            }
            HookAttemptStatus::MatchedErr(err) => format!("error — {err}"),
        };
        println!("  [{}] {:<12} {status_str}", idx + 1, attempt.name);
    }

    if let Some(cap) = report.capture {
        println!(
            "capture:      ok via hook '{}' ({} bytes, {:.1}ms, post_clear={})",
            cap.hook_name,
            cap.raw_vt.len(),
            cap.elapsed_ms,
            if cap.post_clear.is_some() {
                "yes"
            } else {
                "no"
            }
        );
    } else if let Some(err) = report.error {
        println!("capture:      fallback ({err})");
    } else {
        println!("capture:      fallback (no hook matched)");
    }

    ExitCode::SUCCESS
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

    // When reading VT from piped stdin (`--stdin`), only stdout needs to be a TTY.
    let stdout_is_tty = std::io::stdout().is_terminal();
    let interactive = if opts.stdin {
        stdout_is_tty
    } else {
        stdout_is_tty && std::io::stdin().is_terminal()
    };

    let mut clear_opts = ClearOptions {
        keep_scrollback: cfg.clear.keep_scrollback,
        rows: 0,
        scroll_lines: 0,
        post_clear: None,
        restore_only: demo_mode,
    };

    if !interactive {
        let _ = clear_direct(&clear_opts);
        return ExitCode::SUCCESS;
    }

    let Ok((cols, rows)) = crossterm::terminal::size() else {
        let _ = clear_direct(&clear_opts);
        return ExitCode::SUCCESS;
    };

    if cols == 0 || rows == 0 {
        let _ = clear_direct(&clear_opts);
        return ExitCode::SUCCESS;
    }

    clear_opts.rows = rows;
    // Default to scrolling the full viewport if we don't have a live captured grid.
    clear_opts.scroll_lines = rows;

    // 1. Capture live screen BEFORE emitting anything to the terminal.
    let mut from_live_capture = false;
    let captured_vt = if demo_mode {
        Some(fallback::demo_vt_screen(cols, rows))
    } else if opts.stdin {
        let mut buf = Vec::new();
        match std::io::stdin().read_to_end(&mut buf) {
            Ok(_) if !buf.is_empty() => {
                from_live_capture = true;
                Some(String::from_utf8_lossy(&buf).into_owned())
            }
            _ => None,
        }
    } else {
        let report = loaded.hooks.run(&cfg.capture.hook, cols, rows);
        if let Some(cap) = report.capture {
            clear_opts.post_clear = cap.post_clear;
            from_live_capture = true;
            Some(cap.raw_vt)
        } else if cfg.animation.fallback_sweep {
            Some(fallback::synthetic_sweep_vt(
                cols,
                rows,
                &cfg.animation.glyphs,
            ))
        } else {
            None
        }
    };

    let Some(raw_vt) = captured_vt else {
        let _ = clear_direct(&clear_opts);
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
    if from_live_capture {
        clear_opts.scroll_lines = grid.scrollback_lines(cfg.clear.trim_prompt);
    }
    if grid.is_empty() {
        let _ = clear_direct(&clear_opts);
        return ExitCode::SUCCESS;
    }

    // 4. Seed animation via `kine::hash::next_seed()` and run synchronized dissolve.
    let seed = kine::hash::next_seed();

    let effect = ClearEffect::new(grid, theme, &cfg.animation, seed);
    if let Err(e) = run_animation(
        &effect,
        cfg.animation.duration_ms,
        cfg.animation.fps,
        clear_opts.clone(),
    ) {
        let _ = clear_direct(&clear_opts);
        eprintln!("buff: render error: {e}");
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}
