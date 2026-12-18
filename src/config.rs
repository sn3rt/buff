use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use mlua::{Lua, MetaMethod, Table, Value};
use serde::{Deserialize, Serialize};

use crate::color::{AnsiPalette, Rgb};
use crate::hooks::{register_hook, HookRuntime, HookSelection, HookSummary};

/// Supported clear animation styles powered by `kine` (all `AnimStyle::TRANSITIONS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClearStyle {
    #[default]
    Dissolve,
    Rain,
    Ember,
    Crt,
    Vortex,
    Suction,
    Origami,
    Fade,
}

impl ClearStyle {
    pub fn parse(s: &str) -> Result<Self, String> {
        let lower = s.trim().to_ascii_lowercase();
        let aliased = match lower.as_str() {
            "matrix" => "dissolve",
            "burn" => "ember",
            "swirl" => "vortex",
            "genie" => "suction",
            "fold" => "origami",
            other => other,
        };
        if let Some(style) = kine::config::AnimStyle::from_name(aliased) {
            if let Some(cs) = Self::from_kine(style) {
                return Ok(cs);
            }
        }
        Err(format!(
            "invalid style '{s}': expected one of dissolve, rain, ember, crt, vortex, suction, origami, fade"
        ))
    }

    pub const fn from_kine(style: kine::config::AnimStyle) -> Option<Self> {
        use kine::config::AnimStyle;
        if !style.is_transition() {
            return None;
        }
        match style {
            AnimStyle::Dissolve => Some(Self::Dissolve),
            AnimStyle::Rain => Some(Self::Rain),
            AnimStyle::Ember => Some(Self::Ember),
            AnimStyle::Crt => Some(Self::Crt),
            AnimStyle::Vortex => Some(Self::Vortex),
            AnimStyle::Suction => Some(Self::Suction),
            AnimStyle::Origami => Some(Self::Origami),
            AnimStyle::Fade => Some(Self::Fade),
            AnimStyle::Shockwave => None,
        }
    }

    pub const fn to_kine(self) -> kine::config::AnimStyle {
        use kine::config::AnimStyle;
        match self {
            Self::Dissolve => AnimStyle::Dissolve,
            Self::Rain => AnimStyle::Rain,
            Self::Ember => AnimStyle::Ember,
            Self::Crt => AnimStyle::Crt,
            Self::Vortex => AnimStyle::Vortex,
            Self::Suction => AnimStyle::Suction,
            Self::Origami => AnimStyle::Origami,
            Self::Fade => AnimStyle::Fade,
        }
    }

    pub const fn as_str(self) -> &'static str {
        self.to_kine().as_name()
    }
}

pub fn default_glyphs() -> String {
    kine::effects::dissolve::DISSOLVE_GLYPHS.iter().collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorsConfig {
    /// Background color to fade into. `None` probes the terminal via OSC 11 (fallback `#000000`).
    pub bg: Option<Rgb>,
    /// Default foreground color. `None` probes the terminal via OSC 10 (fallback `#e5e5e5`).
    pub fg: Option<Rgb>,
    /// Matrix pull/dissolve accent tint. `None` preserves each cell's original color.
    pub tint: Option<Rgb>,
    /// Trailing wake color behind ascending glyphs. `None` derives automatically from `tint`/`fg`.
    pub trail: Option<Rgb>,
    /// Brief bright lift-off spark color. `None` derives automatically from `tint`/`fg`.
    pub head: Option<Rgb>,
    /// Blend strength toward `tint` during upward lift (`0.0..=1.0`).
    pub tint_strength: f32,
    /// Optional ANSI 0..15 palette overrides from a theme generator.
    pub palette: AnsiPalette,
}

impl Default for ColorsConfig {
    fn default() -> Self {
        Self {
            bg: None,
            fg: None,
            tint: Some(Rgb::MATRIX_GREEN),
            trail: None,
            head: None,
            tint_strength: 0.72,
            palette: AnsiPalette::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnimationConfig {
    pub style: ClearStyle,
    pub duration_ms: u64,
    pub fps: u32,
    pub glitch: bool,
    pub trail_length: u8,
    pub glyphs: String,
    pub fallback_sweep: bool,
}

impl Default for AnimationConfig {
    fn default() -> Self {
        Self {
            style: ClearStyle::Dissolve,
            duration_ms: 550,
            fps: 60,
            glitch: true,
            trail_length: 3,
            glyphs: default_glyphs(),
            fallback_sweep: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClearConfig {
    /// Keep scrollback buffer intact as backup (`\x1b[2J\x1b[H` instead of adding `\x1b[3J`).
    pub keep_scrollback: bool,
    /// Omit trailing empty / `buff` / `clear` prompt rows when pushing the screen into scrollback.
    pub trim_prompt: bool,
}

impl Default for ClearConfig {
    fn default() -> Self {
        Self {
            keep_scrollback: true,
            trim_prompt: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct CaptureConfig {
    pub hook: HookSelection,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Config {
    pub colors: ColorsConfig,
    pub animation: AnimationConfig,
    pub clear: ClearConfig,
    pub capture: CaptureConfig,
}

#[derive(Debug, Clone)]
pub struct ConfigPaths {
    pub config_dir: PathBuf,
    pub init_file: PathBuf,
    pub lua_dir: PathBuf,
    pub explicit_override: bool,
}

impl ConfigPaths {
    pub fn resolve(override_path: Option<&Path>) -> Self {
        if let Some(p) = override_path {
            let init_file = p.to_path_buf();
            let config_dir = init_file
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."));
            let lua_dir = config_dir.join("lua");
            return Self {
                config_dir,
                init_file,
                lua_dir,
                explicit_override: true,
            };
        }

        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("."));

        let config_dir = base.join("buff");
        let init_file = config_dir.join("init.lua");
        let lua_dir = config_dir.join("lua");
        Self {
            config_dir,
            init_file,
            lua_dir,
            explicit_override: false,
        }
    }
}

#[derive(Debug)]
pub struct LoadedConfig {
    pub config: Config,
    pub paths: ConfigPaths,
    pub loaded_from_file: bool,
    pub hooks: HookRuntime,
}

/// Load `buff` configuration and registered connection hooks from Lua (`init.lua`),
/// following `hexe`'s module style.
///
/// Missing default `init.lua` silently yields defaults and an empty hook registry;
/// an explicit `--config` path that does not exist returns an error.
pub fn load_config(override_path: Option<&Path>) -> Result<LoadedConfig, String> {
    let paths = ConfigPaths::resolve(override_path);

    if !paths.init_file.exists() {
        if paths.explicit_override {
            return Err(format!(
                "config file not found: {}",
                paths.init_file.display()
            ));
        }
        return Ok(LoadedConfig {
            config: Config::default(),
            paths,
            loaded_from_file: false,
            hooks: HookRuntime::empty()?,
        });
    }

    let source = std::fs::read_to_string(&paths.init_file)
        .map_err(|e| format!("failed to read {}: {e}", paths.init_file.display()))?;

    let (config, hooks) = eval_lua_config(&source, &paths)?;
    Ok(LoadedConfig {
        config,
        paths,
        loaded_from_file: true,
        hooks,
    })
}

fn eval_lua_config(source: &str, paths: &ConfigPaths) -> Result<(Config, HookRuntime), String> {
    let lua = Lua::new();

    // Prepend `~/.config/buff` and `~/.config/buff/lua` to `package.path` so `require("theme")`
    // and `require("hooks.hexe")` resolve files next to `init.lua`.
    configure_package_path(&lua, paths)?;

    // Backing store tables for the strict `buff` module proxies and hook registry.
    let store = lua.create_table().map_err(fmt_lua_err)?;
    let colors_store = lua.create_table().map_err(fmt_lua_err)?;
    let animation_store = lua.create_table().map_err(fmt_lua_err)?;
    let clear_store = lua.create_table().map_err(fmt_lua_err)?;
    let capture_store = lua.create_table().map_err(fmt_lua_err)?;
    let setup_slot = lua.create_table().map_err(fmt_lua_err)?;
    let hooks_tbl = lua.create_table().map_err(fmt_lua_err)?;
    let summaries: Arc<Mutex<Vec<HookSummary>>> = Arc::new(Mutex::new(Vec::new()));

    store
        .set("colors", colors_store.clone())
        .map_err(fmt_lua_err)?;
    store
        .set("animation", animation_store.clone())
        .map_err(fmt_lua_err)?;
    store
        .set("clear", clear_store.clone())
        .map_err(fmt_lua_err)?;
    store
        .set("capture", capture_store.clone())
        .map_err(fmt_lua_err)?;

    let buff_mod = build_buff_module(
        &lua,
        &colors_store,
        &animation_store,
        &clear_store,
        &capture_store,
        &setup_slot,
        &hooks_tbl,
        Arc::clone(&summaries),
    )?;

    // Register `package.preload["buff"]` so `local buff = require("buff")` works everywhere.
    let package: Table = lua.globals().get("package").map_err(fmt_lua_err)?;
    let preload: Table = package.get("preload").map_err(fmt_lua_err)?;
    let mod_ref = buff_mod.clone();
    let loader = lua
        .create_function(move |_, ()| Ok(mod_ref.clone()))
        .map_err(fmt_lua_err)?;
    preload.set("buff", loader).map_err(fmt_lua_err)?;

    let chunk_name = format!("@{}", paths.init_file.display());
    let ret: Value = lua
        .load(source)
        .set_name(chunk_name)
        .eval()
        .map_err(fmt_lua_err)?;

    // Determine effective root table:
    // 1. Always read assignments made onto `buff.colors`, `buff.animation`, etc.
    // 2. If `buff.setup({...})` was called, merge that table.
    // 3. Else if the file returned a plain table (not the `buff` module itself), merge it.
    let mut cfg = Config::default();
    apply_root_table(&mut cfg, &store)?;

    if let Ok(Value::Table(setup_tbl)) = setup_slot.get::<Value>("table") {
        apply_root_table(&mut cfg, &setup_tbl)?;
    }

    if let Value::Table(ret_tbl) = ret {
        let is_buff_mod = ret_tbl
            .get::<Value>("__is_buff_module")
            .ok()
            .and_then(|v| v.as_boolean())
            .unwrap_or(false);
        if !is_buff_mod {
            apply_root_table(&mut cfg, &ret_tbl)?;
        }
    }

    let hooks_key = lua.create_registry_value(hooks_tbl).map_err(fmt_lua_err)?;
    let hook_summaries = summaries.lock().map(|g| g.clone()).unwrap_or_default();
    let runtime = HookRuntime::new(lua, hooks_key, hook_summaries);

    Ok((cfg, runtime))
}

fn configure_package_path(lua: &Lua, paths: &ConfigPaths) -> Result<(), String> {
    let package: Table = lua.globals().get("package").map_err(fmt_lua_err)?;
    let existing: String = package.get("path").unwrap_or_default();
    let dir = paths.config_dir.to_string_lossy();
    let lua_dir = paths.lua_dir.to_string_lossy();
    let mut new_path = format!("{dir}/?.lua;{dir}/?/init.lua;{lua_dir}/?.lua;{lua_dir}/?/init.lua");
    if !existing.is_empty() {
        new_path.push(';');
        new_path.push_str(&existing);
    }
    package.set("path", new_path).map_err(fmt_lua_err)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_buff_module(
    lua: &Lua,
    colors_store: &Table,
    animation_store: &Table,
    clear_store: &Table,
    capture_store: &Table,
    setup_slot: &Table,
    hooks_tbl: &Table,
    summaries: Arc<Mutex<Vec<HookSummary>>>,
) -> Result<Table, String> {
    let colors_proxy = make_section_proxy(
        lua,
        "colors",
        colors_store.clone(),
        &[
            "bg",
            "fg",
            "tint",
            "trail",
            "head",
            "tint_strength",
            "palette",
        ],
    )?;
    let animation_proxy = make_section_proxy(
        lua,
        "animation",
        animation_store.clone(),
        &[
            "style",
            "duration_ms",
            "fps",
            "glitch",
            "trail_length",
            "glyphs",
            "fallback_sweep",
        ],
    )?;
    let clear_proxy = make_section_proxy(
        lua,
        "clear",
        clear_store.clone(),
        &["keep_scrollback", "trim_prompt"],
    )?;
    let capture_proxy = make_section_proxy(lua, "capture", capture_store.clone(), &["hook"])?;

    let sections = lua.create_table().map_err(fmt_lua_err)?;
    sections
        .set("colors", colors_proxy.clone())
        .map_err(fmt_lua_err)?;
    sections
        .set("animation", animation_proxy.clone())
        .map_err(fmt_lua_err)?;
    sections
        .set("clear", clear_proxy.clone())
        .map_err(fmt_lua_err)?;
    sections
        .set("capture", capture_proxy.clone())
        .map_err(fmt_lua_err)?;

    let slot_ref = setup_slot.clone();
    let setup_fn = lua
        .create_function(move |_, tbl: Table| {
            slot_ref.set("table", tbl.clone())?;
            Ok(tbl)
        })
        .map_err(fmt_lua_err)?;

    let hooks_ref = hooks_tbl.clone();
    let hook_fn = lua
        .create_function(move |lua, (name, spec): (String, Table)| {
            let summary = register_hook(lua, &hooks_ref, name, spec)?;
            if let Ok(mut list) = summaries.lock() {
                if let Some(existing) = list.iter_mut().find(|h| h.name == summary.name) {
                    *existing = summary;
                } else {
                    list.push(summary);
                }
            }
            Ok(())
        })
        .map_err(fmt_lua_err)?;

    let buff = lua.create_table().map_err(fmt_lua_err)?;
    let mt = lua.create_table().map_err(fmt_lua_err)?;

    let sections_get = sections.clone();
    mt.set(
        MetaMethod::Index.name(),
        lua.create_function(
            move |_, (_tbl, key): (Table, String)| -> mlua::Result<Value> {
                if key == "__is_buff_module" {
                    return Ok(Value::Boolean(true));
                }
                if key == "setup" {
                    return Ok(Value::Function(setup_fn.clone()));
                }
                if key == "hook" {
                    return Ok(Value::Function(hook_fn.clone()));
                }
                let v: Value = sections_get.get(key.as_str())?;
                if v.is_nil() {
                    return Err(mlua::Error::RuntimeError(format!(
                        "config error: unknown section 'buff.{key}'"
                    )));
                }
                Ok(v)
            },
        )
        .map_err(fmt_lua_err)?,
    )
    .map_err(fmt_lua_err)?;

    let sections_set = sections;
    mt.set(
        MetaMethod::NewIndex.name(),
        lua.create_function(move |_, (_tbl, key, val): (Table, String, Value)| {
            let section_val: Value = sections_set.get(key.as_str())?;
            let Value::Table(section_proxy) = section_val else {
                return Err(mlua::Error::RuntimeError(format!(
                    "config error: unknown section 'buff.{key}'"
                )));
            };
            let Value::Table(src_tbl) = val else {
                return Err(mlua::Error::RuntimeError(format!(
                    "config error: 'buff.{key}' must be a table"
                )));
            };
            // Merge each entry through the section proxy so keys are validated and
            // split files (e.g. init.lua + theme.lua) compose cleanly without clobbering.
            for pair in src_tbl.pairs::<Value, Value>() {
                let (k, v) = pair?;
                section_proxy.set(k, v)?;
            }
            Ok(())
        })
        .map_err(fmt_lua_err)?,
    )
    .map_err(fmt_lua_err)?;

    buff.set_metatable(Some(mt));
    Ok(buff)
}

fn make_section_proxy(
    lua: &Lua,
    section: &'static str,
    store: Table,
    allowed: &'static [&'static str],
) -> Result<Table, String> {
    let proxy = lua.create_table().map_err(fmt_lua_err)?;
    let mt = lua.create_table().map_err(fmt_lua_err)?;

    let store_get = store.clone();
    mt.set(
        MetaMethod::Index.name(),
        lua.create_function(
            move |_, (_tbl, key): (Table, String)| -> mlua::Result<Value> {
                if !allowed.contains(&key.as_str()) {
                    return Err(mlua::Error::RuntimeError(format!(
                        "config error: unknown key '{section}.{key}'"
                    )));
                }
                store_get.get(key)
            },
        )
        .map_err(fmt_lua_err)?,
    )
    .map_err(fmt_lua_err)?;

    mt.set(
        MetaMethod::NewIndex.name(),
        lua.create_function(move |_, (_tbl, key, val): (Table, Value, Value)| {
            let Value::String(ks) = key else {
                return Err(mlua::Error::RuntimeError(format!(
                    "config error: '{section}' keys must be strings"
                )));
            };
            let key_str = ks.to_str()?;
            if !allowed.contains(&key_str.as_ref()) {
                return Err(mlua::Error::RuntimeError(format!(
                    "config error: unknown key '{section}.{key_str}'"
                )));
            }
            store.set(key_str.as_ref(), val)?;
            Ok(())
        })
        .map_err(fmt_lua_err)?,
    )
    .map_err(fmt_lua_err)?;

    proxy.set_metatable(Some(mt));
    Ok(proxy)
}

fn apply_root_table(cfg: &mut Config, root: &Table) -> Result<(), String> {
    for pair in root.pairs::<Value, Value>() {
        let (k, v) = pair.map_err(fmt_lua_err)?;
        let key = match k {
            Value::String(s) => s.to_str().map_err(fmt_lua_err)?.to_string(),
            _ => return Err("config error: top-level keys must be strings".to_string()),
        };
        let Value::Table(sub) = v else {
            return Err(format!("config error: '{key}' must be a table"));
        };
        match key.as_str() {
            "colors" => apply_colors(&mut cfg.colors, &sub)?,
            "animation" => apply_animation(&mut cfg.animation, &sub)?,
            "clear" => apply_clear(&mut cfg.clear, &sub)?,
            "capture" => apply_capture(&mut cfg.capture, &sub)?,
            other => {
                return Err(format!("config error: unknown section '{other}'"));
            }
        }
    }
    Ok(())
}

fn apply_colors(colors: &mut ColorsConfig, tbl: &Table) -> Result<(), String> {
    for pair in tbl.pairs::<Value, Value>() {
        let (k, v) = pair.map_err(fmt_lua_err)?;
        let key = match k {
            Value::String(s) => s.to_str().map_err(fmt_lua_err)?.to_string(),
            _ => return Err("config error: 'colors' keys must be strings".to_string()),
        };
        match key.as_str() {
            "bg" => colors.bg = parse_optional_color("colors.bg", v)?,
            "fg" => colors.fg = parse_optional_color("colors.fg", v)?,
            "tint" => colors.tint = parse_optional_color("colors.tint", v)?,
            "trail" => colors.trail = parse_optional_color("colors.trail", v)?,
            "head" => colors.head = parse_optional_color("colors.head", v)?,
            "tint_strength" => {
                let n = parse_f32("colors.tint_strength", v)?;
                if !(0.0..=1.0).contains(&n) {
                    return Err(format!(
                        "config error: 'colors.tint_strength' must be between 0.0 and 1.0 (got {n})"
                    ));
                }
                colors.tint_strength = n;
            }
            "palette" => {
                let Value::Table(pal_tbl) = v else {
                    return Err("config error: 'colors.palette' must be a table".to_string());
                };
                for p in pal_tbl.pairs::<Value, Value>() {
                    let (idx_val, col_val) = p.map_err(fmt_lua_err)?;
                    let idx = match idx_val {
                        Value::Integer(i) if (0..=15).contains(&i) => i as usize,
                        Value::Integer(i) => {
                            return Err(format!(
                                "config error: 'colors.palette[{i}]' out of range 0..15"
                            ));
                        }
                        _ => {
                            return Err(
                                "config error: 'colors.palette' keys must be integers 0..15"
                                    .to_string(),
                            );
                        }
                    };
                    let Value::String(s) = col_val else {
                        return Err(format!(
                            "config error: 'colors.palette[{idx}]' must be a hex color string"
                        ));
                    };
                    let hex = s.to_str().map_err(fmt_lua_err)?;
                    colors.palette.colors[idx] = Rgb::from_hex(&hex)
                        .map_err(|e| format!("config error: colors.palette[{idx}]: {e}"))?;
                }
            }
            other => {
                return Err(format!("config error: unknown key 'colors.{other}'"));
            }
        }
    }
    Ok(())
}

fn apply_animation(anim: &mut AnimationConfig, tbl: &Table) -> Result<(), String> {
    for pair in tbl.pairs::<Value, Value>() {
        let (k, v) = pair.map_err(fmt_lua_err)?;
        let key = match k {
            Value::String(s) => s.to_str().map_err(fmt_lua_err)?.to_string(),
            _ => return Err("config error: 'animation' keys must be strings".to_string()),
        };
        match key.as_str() {
            "style" => {
                let Value::String(s) = v else {
                    return Err("config error: 'animation.style' must be a string".to_string());
                };
                let name = s.to_str().map_err(fmt_lua_err)?;
                anim.style = ClearStyle::parse(&name)
                    .map_err(|e| format!("config error: animation.style: {e}"))?;
            }
            "duration_ms" => {
                let n = parse_u64("animation.duration_ms", v)?;
                if !(50..=10_000).contains(&n) {
                    return Err(format!(
                        "config error: 'animation.duration_ms' must be in 50..=10000 (got {n})"
                    ));
                }
                anim.duration_ms = n;
            }
            "fps" => {
                let n = parse_u64("animation.fps", v)?;
                if !(10..=240).contains(&n) {
                    return Err(format!(
                        "config error: 'animation.fps' must be in 10..=240 (got {n})"
                    ));
                }
                anim.fps = n as u32;
            }
            "glitch" => anim.glitch = parse_bool("animation.glitch", v)?,
            "trail_length" => {
                let n = parse_u64("animation.trail_length", v)?;
                if n > 12 {
                    return Err(format!(
                        "config error: 'animation.trail_length' must be in 0..=12 (got {n})"
                    ));
                }
                anim.trail_length = n as u8;
            }
            "glyphs" => {
                let Value::String(s) = v else {
                    return Err("config error: 'animation.glyphs' must be a string".to_string());
                };
                let gs = s.to_str().map_err(fmt_lua_err)?.to_string();
                if gs.chars().next().is_none() {
                    return Err("config error: 'animation.glyphs' must not be empty".to_string());
                }
                anim.glyphs = gs;
            }
            "fallback_sweep" => {
                anim.fallback_sweep = parse_bool("animation.fallback_sweep", v)?;
            }
            other => {
                return Err(format!("config error: unknown key 'animation.{other}'"));
            }
        }
    }
    Ok(())
}

fn apply_clear(clear: &mut ClearConfig, tbl: &Table) -> Result<(), String> {
    for pair in tbl.pairs::<Value, Value>() {
        let (k, v) = pair.map_err(fmt_lua_err)?;
        let key = match k {
            Value::String(s) => s.to_str().map_err(fmt_lua_err)?.to_string(),
            _ => return Err("config error: 'clear' keys must be strings".to_string()),
        };
        match key.as_str() {
            "keep_scrollback" => clear.keep_scrollback = parse_bool("clear.keep_scrollback", v)?,
            "trim_prompt" => clear.trim_prompt = parse_bool("clear.trim_prompt", v)?,
            other => {
                return Err(format!("config error: unknown key 'clear.{other}'"));
            }
        }
    }
    Ok(())
}

fn apply_capture(capture: &mut CaptureConfig, tbl: &Table) -> Result<(), String> {
    for pair in tbl.pairs::<Value, Value>() {
        let (k, v) = pair.map_err(fmt_lua_err)?;
        let key = match k {
            Value::String(s) => s.to_str().map_err(fmt_lua_err)?.to_string(),
            _ => return Err("config error: 'capture' keys must be strings".to_string()),
        };
        match key.as_str() {
            "hook" => {
                let Value::String(s) = v else {
                    return Err("config error: 'capture.hook' must be a string".to_string());
                };
                let h = s.to_str().map_err(fmt_lua_err)?;
                capture.hook = HookSelection::parse(&h)
                    .map_err(|e| format!("config error: capture.hook: {e}"))?;
            }
            other => {
                return Err(format!("config error: unknown key 'capture.{other}'"));
            }
        }
    }
    Ok(())
}

fn parse_optional_color(field: &str, v: Value) -> Result<Option<Rgb>, String> {
    match v {
        Value::Nil | Value::Boolean(false) => Ok(None),
        Value::String(s) => {
            let text = s.to_str().map_err(fmt_lua_err)?;
            let trimmed = text.trim();
            if trimmed.eq_ignore_ascii_case("none")
                || trimmed.eq_ignore_ascii_case("auto")
                || trimmed.eq_ignore_ascii_case("original")
            {
                return Ok(None);
            }
            Rgb::from_hex(trimmed)
                .map(Some)
                .map_err(|e| format!("config error: {field}: {e}"))
        }
        _ => Err(format!(
            "config error: '{field}' must be a hex color string, 'none'/'auto', or false"
        )),
    }
}

fn parse_f32(field: &str, v: Value) -> Result<f32, String> {
    match v {
        Value::Number(n) => Ok(n as f32),
        Value::Integer(i) => Ok(i as f32),
        _ => Err(format!("config error: '{field}' must be a number")),
    }
}

fn parse_u64(field: &str, v: Value) -> Result<u64, String> {
    match v {
        Value::Integer(i) if i >= 0 => Ok(i as u64),
        Value::Number(n) if n >= 0.0 && n.fract() == 0.0 => Ok(n as u64),
        _ => Err(format!(
            "config error: '{field}' must be a non-negative integer"
        )),
    }
}

fn parse_bool(field: &str, v: Value) -> Result<bool, String> {
    match v {
        Value::Boolean(b) => Ok(b),
        _ => Err(format!("config error: '{field}' must be a boolean")),
    }
}

fn fmt_lua_err(err: mlua::Error) -> String {
    err.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn missing_default_config_returns_defaults() {
        let tmp = TempDir::new().unwrap();
        let paths = ConfigPaths {
            config_dir: tmp.path().to_path_buf(),
            init_file: tmp.path().join("init.lua"),
            lua_dir: tmp.path().join("lua"),
            explicit_override: false,
        };
        assert!(!paths.init_file.exists());
        let cfg = Config::default();
        assert_eq!(cfg.animation.duration_ms, 550);
        assert_eq!(cfg.animation.fps, 60);
        assert!(cfg.clear.keep_scrollback);
    }

    #[test]
    fn explicit_missing_config_errors() {
        let tmp = TempDir::new().unwrap();
        let missing = tmp.path().join("nope.lua");
        assert!(load_config(Some(&missing)).is_err());
    }

    #[test]
    fn hexe_style_init_and_theme_require_compose_cleanly() {
        let tmp = TempDir::new().unwrap();
        let theme_path = tmp.path().join("theme.lua");
        let init_path = tmp.path().join("init.lua");

        std::fs::write(
            &theme_path,
            r##"
            local buff = require("buff")
            buff.colors = {
                bg = "#1e1e2e",
                fg = "#cdd6f4",
                tint = "#a6e3a1",
                trail = "#40a02b",
                head = "#f5e0dc",
                palette = {
                    [0] = "#45475a",
                    [1] = "#f38ba8",
                    [15] = "#a6adc8",
                },
            }
            "##,
        )
        .unwrap();

        std::fs::write(
            &init_path,
            r##"
            local buff = require("buff")
            require("theme")

            buff.colors.tint_strength = 0.55
            buff.animation = {
                style = "ember",
                duration_ms = 480,
                fps = 90,
                glitch = false,
                trail_length = 4,
            }
            buff.clear = {
                keep_scrollback = false,
            }
            buff.capture.hook = "hexe"
            "##,
        )
        .unwrap();

        let loaded = load_config(Some(&init_path)).unwrap();
        assert!(loaded.loaded_from_file);
        let c = loaded.config;
        assert_eq!(c.colors.bg, Some(Rgb::new(0x1e, 0x1e, 0x2e)));
        assert_eq!(c.colors.fg, Some(Rgb::new(0xcd, 0xd6, 0xf4)));
        assert_eq!(c.colors.tint, Some(Rgb::new(0xa6, 0xe3, 0xa1)));
        assert_eq!(c.colors.trail, Some(Rgb::new(0x40, 0xa0, 0x2b)));
        assert_eq!(c.colors.head, Some(Rgb::new(0xf5, 0xe0, 0xdc)));
        assert!((c.colors.tint_strength - 0.55).abs() < 1e-6);
        assert_eq!(c.colors.palette.colors[0], Rgb::new(0x45, 0x47, 0x5a));
        assert_eq!(c.colors.palette.colors[1], Rgb::new(0xf3, 0x8b, 0xa8));
        assert_eq!(c.colors.palette.colors[15], Rgb::new(0xa6, 0xad, 0xc8));
        assert_eq!(c.animation.style, ClearStyle::Ember);
        assert_eq!(c.animation.duration_ms, 480);
        assert_eq!(c.animation.fps, 90);
        assert!(!c.animation.glitch);
        assert_eq!(c.animation.trail_length, 4);
        assert!(!c.clear.keep_scrollback);
        assert_eq!(c.capture.hook, HookSelection::Named("hexe".to_string()));
    }

    #[test]
    fn rejects_unknown_section_and_nested_typos() {
        let tmp = TempDir::new().unwrap();
        let bad_section = tmp.path().join("bad1.lua");
        std::fs::write(
            &bad_section,
            r##"
            local buff = require("buff")
            buff.clors = { bg = "#000000" }
            "##,
        )
        .unwrap();
        let err1 = load_config(Some(&bad_section)).unwrap_err();
        assert!(err1.contains("buff.clors"), "got: {err1}");

        let bad_key = tmp.path().join("bad2.lua");
        std::fs::write(
            &bad_key,
            r##"
            local buff = require("buff")
            buff.colors = { tnt = "#00ff00" }
            "##,
        )
        .unwrap();
        let err2 = load_config(Some(&bad_key)).unwrap_err();
        assert!(err2.contains("colors.tnt"), "got: {err2}");
    }

    #[test]
    fn supports_setup_and_plain_table_return_and_disable_tint() {
        let tmp = TempDir::new().unwrap();
        let p = tmp.path().join("setup.lua");
        std::fs::write(
            &p,
            r#"
            local buff = require("buff")
            return buff.setup({
                colors = { tint = "original" },
            })
            "#,
        )
        .unwrap();
        let loaded = load_config(Some(&p)).unwrap();
        assert_eq!(loaded.config.colors.tint, None);
    }
}
