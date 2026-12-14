use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "buff",
    version,
    about = "Fancy upward Matrix-style terminal clear command for Kitty, tmux, and Hexe"
)]
pub struct Cli {
    #[command(flatten)]
    pub opts: RunOptions,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Args, Default)]
pub struct RunOptions {
    /// Animation duration in milliseconds (overrides Lua animation.duration_ms).
    #[arg(short = 'd', long = "duration", value_name = "MS")]
    pub duration_ms: Option<u64>,

    /// Target frame rate (overrides Lua animation.fps).
    #[arg(short = 'f', long = "fps", value_name = "FPS")]
    pub fps: Option<u32>,

    /// Preserve scrollback buffer as backup (overrides Lua clear.keep_scrollback).
    #[arg(
        short = 'x',
        long = "keep-scrollback",
        conflicts_with = "clear_scrollback"
    )]
    pub keep_scrollback: bool,

    /// Also clear the scrollback buffer (emits CSI 3J; overrides Lua clear.keep_scrollback).
    #[arg(
        short = 'S',
        long = "clear-scrollback",
        conflicts_with = "keep_scrollback"
    )]
    pub clear_scrollback: bool,

    /// Override terminal background color to fade into (#RGB or #RRGGBB).
    #[arg(long = "bg", value_name = "HEX")]
    pub bg: Option<String>,

    /// Override Matrix pull tint color (#RGB, #RRGGBB, or "original"/"none").
    #[arg(short = 't', long = "tint", value_name = "HEX|original")]
    pub tint: Option<String>,

    /// Disable Matrix glyph shimmer/mutation during upward lift.
    #[arg(long = "no-glitch")]
    pub no_glitch: bool,

    /// Override capture backend detection (auto, hexe, tmux, forn, kitty, none).
    #[arg(long = "backend", value_name = "BACKEND")]
    pub backend: Option<String>,

    /// Load configuration from a specific Lua file instead of ~/.config/buff/init.lua.
    #[arg(short = 'c', long = "config", value_name = "PATH")]
    pub config: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Inspect and validate Lua configuration (check, paths, dump).
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Show detected backend, terminal colors, and capture diagnostics without clearing.
    Doctor,
    /// Preview the upward Matrix dissolve animation on a built-in colorful screen.
    Demo,
}

#[derive(Debug, Subcommand)]
pub enum ConfigAction {
    /// Validate the Lua config file and exit non-zero on errors.
    Check,
    /// Print resolved config paths and Lua module search directories.
    Paths,
    /// Print the final effective configuration as JSON.
    Dump,
}
