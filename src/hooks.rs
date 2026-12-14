#[cfg(test)]
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
#[cfg(test)]
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use mlua::{
    Function, Lua, RegistryKey, Result as LuaResult, String as LuaString, Table, UserData,
    UserDataMethods, Value,
};
use serde::Serialize;

const DEFAULT_SOCKET_TIMEOUT_MS: u64 = 350;
const DEFAULT_EXEC_TIMEOUT_MS: u64 = 500;
const MAX_TIMEOUT_MS: u64 = 10_000;
const DEFAULT_MAX_READ_BYTES: usize = 4 * 1024 * 1024;
const HARD_MAX_READ_BYTES: usize = 16 * 1024 * 1024;

/// How `buff` selects which registered hook to run.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HookSelection {
    #[default]
    Auto,
    None,
    Named(String),
}

impl HookSelection {
    pub fn parse(s: &str) -> Result<Self, String> {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Err("hook name must not be empty".to_string());
        }
        if trimmed.eq_ignore_ascii_case("auto") {
            Ok(Self::Auto)
        } else if trimmed.eq_ignore_ascii_case("none") {
            Ok(Self::None)
        } else {
            Ok(Self::Named(trimmed.to_string()))
        }
    }

    pub fn display_name(&self) -> &str {
        match self {
            Self::Auto => "auto",
            Self::None => "none",
            Self::Named(n) => n.as_str(),
        }
    }
}

/// Serializable metadata for a registered Lua hook (used by `buff config dump` & `doctor`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HookSummary {
    pub name: String,
    pub has_when: bool,
    pub uses_command: bool,
    pub has_post_clear: bool,
}

/// Source of environment variables for hook execution (process env or test override).
#[derive(Debug, Clone, Default)]
pub enum EnvSource {
    #[default]
    Process,
    #[cfg(test)]
    Override(Arc<HashMap<String, String>>),
}

impl EnvSource {
    pub fn get(&self, key: &str) -> Option<String> {
        match self {
            Self::Process => std::env::var(key).ok().filter(|v| !v.is_empty()),
            #[cfg(test)]
            Self::Override(map) => map.get(key).filter(|v| !v.is_empty()).cloned(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct HookCapture {
    pub hook_name: String,
    pub raw_vt: String,
    pub post_clear: Option<String>,
    pub elapsed_ms: f64,
}

#[derive(Debug, Clone)]
pub enum HookAttemptStatus {
    Skipped,
    NotSelected,
    MatchedOk { bytes: usize, elapsed_ms: f64 },
    MatchedErr(String),
}

#[derive(Debug, Clone)]
pub struct HookAttempt {
    pub name: String,
    pub status: HookAttemptStatus,
}

#[derive(Debug, Clone)]
pub struct HookRunReport {
    pub capture: Option<HookCapture>,
    pub attempts: Vec<HookAttempt>,
    pub error: Option<String>,
}

/// Holds the live Lua VM and registered hook table key so hooks defined in `init.lua`
/// (and `require("hooks.*")`) can be invoked during screen capture and `buff doctor`.
pub struct HookRuntime {
    lua: Lua,
    hooks_key: RegistryKey,
    summaries: Vec<HookSummary>,
}

impl std::fmt::Debug for HookRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HookRuntime")
            .field("hooks", &self.summaries)
            .finish()
    }
}

impl HookRuntime {
    pub(crate) fn new(lua: Lua, hooks_key: RegistryKey, summaries: Vec<HookSummary>) -> Self {
        Self {
            lua,
            hooks_key,
            summaries,
        }
    }

    pub fn empty() -> Result<Self, String> {
        let lua = Lua::new();
        let tbl = lua.create_table().map_err(|e| e.to_string())?;
        let key = lua.create_registry_value(tbl).map_err(|e| e.to_string())?;
        Ok(Self {
            lua,
            hooks_key: key,
            summaries: Vec::new(),
        })
    }

    pub fn summaries(&self) -> &[HookSummary] {
        &self.summaries
    }

    pub fn is_empty(&self) -> bool {
        self.summaries.is_empty()
    }

    /// Evaluate registered hooks against the current environment and return the first
    /// successful screen capture plus full per-hook diagnostic attempts.
    pub fn run(&self, selection: &HookSelection, cols: u16, rows: u16) -> HookRunReport {
        self.run_with_env(selection, cols, rows, EnvSource::Process)
    }

    pub fn run_with_env(
        &self,
        selection: &HookSelection,
        cols: u16,
        rows: u16,
        env: EnvSource,
    ) -> HookRunReport {
        let mut report = HookRunReport {
            capture: None,
            attempts: Vec::new(),
            error: None,
        };

        if *selection == HookSelection::None {
            return report;
        }

        let hooks_tbl: Table = match self.lua.registry_value(&self.hooks_key) {
            Ok(t) => t,
            Err(e) => {
                report.error = Some(format!("failed to access hook registry: {e}"));
                return report;
            }
        };

        let hook_count = hooks_tbl.raw_len();
        if hook_count == 0 {
            if let HookSelection::Named(name) = selection {
                report.error = Some(format!("hook '{name}' is not registered (no hooks loaded)"));
            }
            return report;
        }

        if let HookSelection::Named(target) = selection {
            let exists = self.summaries.iter().any(|h| h.name == *target);
            if !exists {
                let names: Vec<&str> = self.summaries.iter().map(|h| h.name.as_str()).collect();
                report.error = Some(format!(
                    "hook '{target}' is not registered (available: {})",
                    names.join(", ")
                ));
                return report;
            }
        }

        let ctx = match build_context(&self.lua, cols, rows, env) {
            Ok(c) => c,
            Err(e) => {
                report.error = Some(format!("failed to build hook context: {e}"));
                return report;
            }
        };

        for idx in 1..=hook_count {
            let Ok(entry) = hooks_tbl.raw_get::<Table>(idx) else {
                continue;
            };
            let name: String = entry.get("name").unwrap_or_else(|_| format!("#{idx}"));

            // If user forced a specific hook by name, skip all others.
            let forced = match selection {
                HookSelection::Named(target) => {
                    if *target != name {
                        report.attempts.push(HookAttempt {
                            name,
                            status: HookAttemptStatus::NotSelected,
                        });
                        continue;
                    }
                    true
                }
                HookSelection::Auto => false,
                HookSelection::None => unreachable!(),
            };

            // Evaluate `when(ctx)` unless explicitly forced by `--hook <name>`.
            if !forced {
                match eval_when(&entry, &ctx) {
                    Ok(true) => {}
                    Ok(false) => {
                        report.attempts.push(HookAttempt {
                            name,
                            status: HookAttemptStatus::Skipped,
                        });
                        continue;
                    }
                    Err(e) => {
                        report.attempts.push(HookAttempt {
                            name,
                            status: HookAttemptStatus::MatchedErr(format!("when() failed: {e}")),
                        });
                        continue;
                    }
                }
            }

            let start = Instant::now();
            match eval_capture(&self.lua, &entry, &ctx) {
                Ok(raw_vt) => {
                    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
                    let post_clear = eval_post_clear(&entry, &ctx).unwrap_or(None);
                    let bytes = raw_vt.len();
                    report.attempts.push(HookAttempt {
                        name: name.clone(),
                        status: HookAttemptStatus::MatchedOk { bytes, elapsed_ms },
                    });
                    report.capture = Some(HookCapture {
                        hook_name: name,
                        raw_vt,
                        post_clear,
                        elapsed_ms,
                    });
                    return report;
                }
                Err(err) => {
                    report.attempts.push(HookAttempt {
                        name,
                        status: HookAttemptStatus::MatchedErr(err),
                    });
                }
            }
        }

        if report.capture.is_none() {
            let errs: Vec<String> = report
                .attempts
                .iter()
                .filter_map(|a| match &a.status {
                    HookAttemptStatus::MatchedErr(e) => Some(format!("{}: {e}", a.name)),
                    _ => None,
                })
                .collect();
            if !errs.is_empty() {
                report.error = Some(errs.join("; "));
            }
        }

        report
    }
}

/// Validate and register a hook table inside `buff.hook(name, spec)`.
pub(crate) fn register_hook(
    lua: &Lua,
    hooks_tbl: &Table,
    name: String,
    spec: Table,
) -> LuaResult<HookSummary> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err(mlua::Error::RuntimeError(
            "config error: hook name must not be empty".to_string(),
        ));
    }
    if name.eq_ignore_ascii_case("auto") || name.eq_ignore_ascii_case("none") {
        return Err(mlua::Error::RuntimeError(format!(
            "config error: hook name '{name}' is reserved"
        )));
    }

    const ALLOWED_KEYS: &[&str] = &["when", "capture", "command", "post_clear"];
    for pair in spec.pairs::<Value, Value>() {
        let (k, _) = pair?;
        let Value::String(ks) = k else {
            return Err(mlua::Error::RuntimeError(format!(
                "config error: hook '{name}' spec keys must be strings"
            )));
        };
        let key_str = ks.to_str()?;
        if !ALLOWED_KEYS.contains(&key_str.as_ref()) {
            return Err(mlua::Error::RuntimeError(format!(
                "config error: unknown key 'hook.{name}.{key_str}'"
            )));
        }
    }

    let when_val: Value = spec.get("when")?;
    let has_when = match &when_val {
        Value::Nil => false,
        Value::Function(_) => true,
        _ => {
            return Err(mlua::Error::RuntimeError(format!(
                "config error: 'hook.{name}.when' must be a function"
            )));
        }
    };

    let capture_val: Value = spec.get("capture")?;
    let command_val: Value = spec.get("command")?;

    let has_capture = match &capture_val {
        Value::Nil => false,
        Value::Function(_) => true,
        _ => {
            return Err(mlua::Error::RuntimeError(format!(
                "config error: 'hook.{name}.capture' must be a function"
            )));
        }
    };

    let uses_command = match &command_val {
        Value::Nil => false,
        Value::Table(cmd_tbl) => {
            if cmd_tbl.raw_len() == 0 {
                return Err(mlua::Error::RuntimeError(format!(
                    "config error: 'hook.{name}.command' must be a non-empty array of strings"
                )));
            }
            for i in 1..=cmd_tbl.raw_len() {
                if !matches!(cmd_tbl.raw_get::<Value>(i)?, Value::String(_)) {
                    return Err(mlua::Error::RuntimeError(format!(
                        "config error: 'hook.{name}.command[{i}]' must be a string"
                    )));
                }
            }
            true
        }
        _ => {
            return Err(mlua::Error::RuntimeError(format!(
                "config error: 'hook.{name}.command' must be an array of strings"
            )));
        }
    };

    if has_capture && uses_command {
        return Err(mlua::Error::RuntimeError(format!(
            "config error: hook '{name}' cannot specify both 'capture' and 'command'"
        )));
    }
    if !has_capture && !uses_command {
        return Err(mlua::Error::RuntimeError(format!(
            "config error: hook '{name}' must specify either 'capture' or 'command'"
        )));
    }

    let post_clear_val: Value = spec.get("post_clear")?;
    let has_post_clear = match &post_clear_val {
        Value::Nil => false,
        Value::String(_) | Value::Function(_) => true,
        _ => {
            return Err(mlua::Error::RuntimeError(format!(
                "config error: 'hook.{name}.post_clear' must be a string or function"
            )));
        }
    };

    let entry = lua.create_table()?;
    entry.set("name", name.clone())?;
    entry.set("when", when_val)?;
    entry.set("capture", capture_val)?;
    entry.set("command", command_val)?;
    entry.set("post_clear", post_clear_val)?;

    // Replace existing hook with the same name in-place to preserve registration order.
    let len = hooks_tbl.raw_len();
    let mut replaced = false;
    for i in 1..=len {
        if let Ok(existing) = hooks_tbl.raw_get::<Table>(i) {
            if existing.get::<String>("name").ok().as_deref() == Some(name.as_str()) {
                hooks_tbl.raw_set(i, entry.clone())?;
                replaced = true;
                break;
            }
        }
    }
    if !replaced {
        hooks_tbl.raw_set(len + 1, entry)?;
    }

    Ok(HookSummary {
        name,
        has_when,
        uses_command,
        has_post_clear,
    })
}

fn eval_when(entry: &Table, ctx: &Table) -> Result<bool, String> {
    let val: Value = entry.get("when").map_err(|e| e.to_string())?;
    match val {
        Value::Nil => Ok(true),
        Value::Function(f) => {
            let res: Value = f.call(ctx.clone()).map_err(|e| e.to_string())?;
            Ok(!matches!(res, Value::Nil | Value::Boolean(false)))
        }
        _ => Ok(false),
    }
}

fn eval_capture(_lua: &Lua, entry: &Table, ctx: &Table) -> Result<String, String> {
    if let Ok(Value::Function(f)) = entry.get::<Value>("capture") {
        let multi: mlua::MultiValue = f.call(ctx.clone()).map_err(|e| e.to_string())?;
        let mut iter = multi.into_iter();
        let first = iter.next().unwrap_or(Value::Nil);
        let second = iter.next();
        return match first {
            Value::String(s) => Ok(String::from_utf8_lossy(&s.as_bytes()).into_owned()),
            Value::Nil | Value::Boolean(false) => {
                let err_msg = match second {
                    Some(Value::String(s)) => String::from_utf8_lossy(&s.as_bytes()).into_owned(),
                    _ => "capture() returned nil".to_string(),
                };
                Err(err_msg)
            }
            other => Err(format!(
                "capture() must return a string (got {})",
                other.type_name()
            )),
        };
    }

    if let Ok(Value::Table(cmd_tbl)) = entry.get::<Value>("command") {
        let len = cmd_tbl.raw_len();
        let program: String = cmd_tbl
            .raw_get(1)
            .map_err(|e| format!("invalid command[1]: {e}"))?;
        let mut args = Vec::with_capacity(len.saturating_sub(1));
        for i in 2..=len {
            let arg: String = cmd_tbl
                .raw_get(i)
                .map_err(|e| format!("invalid command[{i}]: {e}"))?;
            args.push(arg);
        }
        let stdout = run_command_with_timeout(
            &program,
            &args,
            None,
            Duration::from_millis(DEFAULT_EXEC_TIMEOUT_MS),
        )?;
        return Ok(String::from_utf8_lossy(&stdout).into_owned());
    }

    Err("hook has neither capture function nor command".to_string())
}

fn eval_post_clear(entry: &Table, ctx: &Table) -> Result<Option<String>, String> {
    let val: Value = entry.get("post_clear").map_err(|e| e.to_string())?;
    match val {
        Value::Nil => Ok(None),
        Value::String(s) => Ok(Some(String::from_utf8_lossy(&s.as_bytes()).into_owned())),
        Value::Function(f) => {
            let res: Value = f.call(ctx.clone()).map_err(|e| e.to_string())?;
            match res {
                Value::Nil | Value::Boolean(false) => Ok(None),
                Value::String(s) => Ok(Some(String::from_utf8_lossy(&s.as_bytes()).into_owned())),
                other => Err(format!(
                    "post_clear() must return string or nil (got {})",
                    other.type_name()
                )),
            }
        }
        _ => Ok(None),
    }
}

/// Build the `ctx` Lua table containing generic I/O primitives for hooks.
fn build_context(lua: &Lua, cols: u16, rows: u16, env: EnvSource) -> LuaResult<Table> {
    let ctx = lua.create_table()?;

    // ctx.size = { cols = ..., rows = ... }
    let size_tbl = lua.create_table()?;
    size_tbl.set("cols", cols)?;
    size_tbl.set("rows", rows)?;
    ctx.set("size", size_tbl)?;

    // ctx.env(name) -> string | nil
    let env_fn = lua.create_function(move |_, name: String| Ok(env.get(&name)))?;
    ctx.set("env", env_fn)?;

    // ctx.unix(path [, opts]) -> Socket | (nil, err)
    let unix_fn = lua.create_function(|lua, (path, opts): (String, Option<Table>)| {
        let timeout = parse_timeout_opt(opts.as_ref(), DEFAULT_SOCKET_TIMEOUT_MS)?;
        match UnixStream::connect(&path) {
            Ok(stream) => {
                let _ = stream.set_read_timeout(Some(timeout));
                let _ = stream.set_write_timeout(Some(timeout));
                let ud = lua.create_userdata(LuaSocket {
                    inner: InnerSocket::Unix(stream),
                })?;
                Ok((Value::UserData(ud), Value::Nil))
            }
            Err(e) => {
                let msg = lua.create_string(format!("unix connect '{path}': {e}"))?;
                Ok((Value::Nil, Value::String(msg)))
            }
        }
    })?;
    ctx.set("unix", unix_fn)?;

    // ctx.tcp(addr [, opts]) -> Socket | (nil, err)
    let tcp_fn = lua.create_function(|lua, (addr, opts): (String, Option<Table>)| {
        let timeout = parse_timeout_opt(opts.as_ref(), DEFAULT_SOCKET_TIMEOUT_MS)?;
        let sock_addr = match addr.to_socket_addrs().and_then(|mut it| {
            it.next()
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "no address"))
        }) {
            Ok(a) => a,
            Err(e) => {
                let msg = lua.create_string(format!("tcp resolve '{addr}': {e}"))?;
                return Ok((Value::Nil, Value::String(msg)));
            }
        };
        match TcpStream::connect_timeout(&sock_addr, timeout) {
            Ok(stream) => {
                let _ = stream.set_read_timeout(Some(timeout));
                let _ = stream.set_write_timeout(Some(timeout));
                let ud = lua.create_userdata(LuaSocket {
                    inner: InnerSocket::Tcp(stream),
                })?;
                Ok((Value::UserData(ud), Value::Nil))
            }
            Err(e) => {
                let msg = lua.create_string(format!("tcp connect '{addr}': {e}"))?;
                Ok((Value::Nil, Value::String(msg)))
            }
        }
    })?;
    ctx.set("tcp", tcp_fn)?;

    // ctx.exec(program [, args [, opts]]) -> stdout | (nil, err)
    let exec_fn = lua.create_function(
        |lua, (program, args, opts): (String, Option<Table>, Option<Table>)| {
            let mut arg_vec = Vec::new();
            if let Some(tbl) = args {
                for i in 1..=tbl.raw_len() {
                    let s: String = tbl.raw_get(i)?;
                    arg_vec.push(s);
                }
            }
            let timeout = parse_timeout_opt(opts.as_ref(), DEFAULT_EXEC_TIMEOUT_MS)?;
            let stdin_bytes: Option<Vec<u8>> = match opts.as_ref() {
                Some(o) => match o.get::<Value>("stdin")? {
                    Value::String(s) => Some(s.as_bytes().to_vec()),
                    Value::Nil => None,
                    _ => {
                        return Err(mlua::Error::RuntimeError(
                            "ctx.exec opts.stdin must be a string".to_string(),
                        ));
                    }
                },
                None => None,
            };

            match run_command_with_timeout(&program, &arg_vec, stdin_bytes.as_deref(), timeout) {
                Ok(stdout) => {
                    let s = lua.create_string(&stdout)?;
                    Ok((Value::String(s), Value::Nil))
                }
                Err(err) => {
                    let msg = lua.create_string(err)?;
                    Ok((Value::Nil, Value::String(msg)))
                }
            }
        },
    )?;
    ctx.set("exec", exec_fn)?;

    // ctx.json = { encode = fn, decode = fn }
    let json_tbl = lua.create_table()?;
    let encode_fn: Function = lua.create_function(|_, val: Value| {
        serde_json::to_string(&val)
            .map_err(|e| mlua::Error::RuntimeError(format!("json.encode: {e}")))
    })?;
    let decode_fn: Function = lua.create_function(|lua, raw: LuaString| {
        let parsed: serde_json::Value = serde_json::from_slice(&raw.as_bytes())
            .map_err(|e| mlua::Error::RuntimeError(format!("json.decode: {e}")))?;
        json_to_lua(lua, &parsed)
    })?;
    json_tbl.set("encode", encode_fn)?;
    json_tbl.set("decode", decode_fn)?;
    ctx.set("json", json_tbl)?;

    Ok(ctx)
}

fn parse_timeout_opt(opts: Option<&Table>, default_ms: u64) -> LuaResult<Duration> {
    let Some(tbl) = opts else {
        return Ok(Duration::from_millis(default_ms));
    };
    match tbl.get::<Value>("timeout_ms")? {
        Value::Nil => Ok(Duration::from_millis(default_ms)),
        Value::Integer(ms) if ms > 0 => Ok(Duration::from_millis((ms as u64).min(MAX_TIMEOUT_MS))),
        Value::Number(ms) if ms > 0.0 => Ok(Duration::from_millis((ms as u64).min(MAX_TIMEOUT_MS))),
        _ => Err(mlua::Error::RuntimeError(
            "opts.timeout_ms must be a positive number".to_string(),
        )),
    }
}

enum InnerSocket {
    Unix(UnixStream),
    Tcp(TcpStream),
    Closed,
}

impl InnerSocket {
    fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        match self {
            Self::Unix(s) => {
                s.write_all(bytes)?;
                s.flush()
            }
            Self::Tcp(s) => {
                s.write_all(bytes)?;
                s.flush()
            }
            Self::Closed => Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "socket is closed",
            )),
        }
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> std::io::Result<()> {
        match self {
            Self::Unix(s) => s.read_exact(buf),
            Self::Tcp(s) => s.read_exact(buf),
            Self::Closed => Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "socket is closed",
            )),
        }
    }

    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Unix(s) => s.read(buf),
            Self::Tcp(s) => s.read(buf),
            Self::Closed => Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "socket is closed",
            )),
        }
    }
}

struct LuaSocket {
    inner: InnerSocket,
}

impl UserData for LuaSocket {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method_mut("write", |lua, this, data: LuaString| {
            match this.inner.write_all(&data.as_bytes()) {
                Ok(()) => Ok((Value::Boolean(true), Value::Nil)),
                Err(e) => {
                    let msg = lua.create_string(format!("socket write: {e}"))?;
                    Ok((Value::Nil, Value::String(msg)))
                }
            }
        });

        methods.add_method_mut("read_exact", |lua, this, n: usize| {
            if n > HARD_MAX_READ_BYTES {
                let msg = lua.create_string(format!(
                    "socket read_exact: requested {n} bytes exceeds max {HARD_MAX_READ_BYTES}"
                ))?;
                return Ok((Value::Nil, Value::String(msg)));
            }
            let mut buf = vec![0u8; n];
            match this.inner.read_exact(&mut buf) {
                Ok(()) => Ok((Value::String(lua.create_string(&buf)?), Value::Nil)),
                Err(e) => {
                    let msg = lua.create_string(format!("socket read_exact: {e}"))?;
                    Ok((Value::Nil, Value::String(msg)))
                }
            }
        });

        methods.add_method_mut(
            "read_until",
            |lua, this, (delim, max_bytes): (LuaString, Option<usize>)| {
                let delim_bytes = delim.as_bytes();
                if delim_bytes.is_empty() {
                    let msg =
                        lua.create_string("socket read_until: delimiter must not be empty")?;
                    return Ok((Value::Nil, Value::String(msg)));
                }
                let limit = max_bytes
                    .unwrap_or(DEFAULT_MAX_READ_BYTES)
                    .min(HARD_MAX_READ_BYTES);
                let mut out = Vec::with_capacity(4096);
                let mut chunk = [0u8; 4096];

                loop {
                    if let Some(pos) = find_subslice(&out, &delim_bytes) {
                        out.truncate(pos + delim_bytes.len());
                        return Ok((Value::String(lua.create_string(&out)?), Value::Nil));
                    }
                    if out.len() >= limit {
                        let msg = lua.create_string(format!(
                            "socket read_until: exceeded max {limit} bytes without delimiter"
                        ))?;
                        return Ok((Value::Nil, Value::String(msg)));
                    }
                    let want = chunk.len().min(limit - out.len());
                    match this.inner.read(&mut chunk[..want]) {
                        Ok(0) => {
                            let msg = lua.create_string(
                                "socket read_until: EOF before delimiter was found",
                            )?;
                            return Ok((Value::Nil, Value::String(msg)));
                        }
                        Ok(n) => out.extend_from_slice(&chunk[..n]),
                        Err(e) => {
                            let msg = lua.create_string(format!("socket read_until: {e}"))?;
                            return Ok((Value::Nil, Value::String(msg)));
                        }
                    }
                }
            },
        );

        methods.add_method_mut("read_all", |lua, this, max_bytes: Option<usize>| {
            let limit = max_bytes
                .unwrap_or(DEFAULT_MAX_READ_BYTES)
                .min(HARD_MAX_READ_BYTES);
            let mut out = Vec::with_capacity(4096);
            let mut chunk = [0u8; 4096];

            loop {
                if out.len() >= limit {
                    break;
                }
                let want = chunk.len().min(limit - out.len());
                match this.inner.read(&mut chunk[..want]) {
                    Ok(0) => break,
                    Ok(n) => out.extend_from_slice(&chunk[..n]),
                    Err(e) if !out.is_empty() => {
                        let _ = e;
                        break;
                    }
                    Err(e) => {
                        let msg = lua.create_string(format!("socket read_all: {e}"))?;
                        return Ok((Value::Nil, Value::String(msg)));
                    }
                }
            }
            Ok((Value::String(lua.create_string(&out)?), Value::Nil))
        });

        methods.add_method_mut("close", |_, this, ()| {
            this.inner = InnerSocket::Closed;
            Ok(true)
        });
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn json_to_lua(lua: &Lua, val: &serde_json::Value) -> LuaResult<Value> {
    match val {
        serde_json::Value::Null => Ok(Value::Nil),
        serde_json::Value::Bool(b) => Ok(Value::Boolean(*b)),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(Value::Integer(i))
            } else {
                Ok(Value::Number(n.as_f64().unwrap_or(0.0)))
            }
        }
        serde_json::Value::String(s) => Ok(Value::String(lua.create_string(s)?)),
        serde_json::Value::Array(arr) => {
            let tbl = lua.create_table_with_capacity(arr.len(), 0)?;
            for (i, item) in arr.iter().enumerate() {
                tbl.raw_set(i + 1, json_to_lua(lua, item)?)?;
            }
            Ok(Value::Table(tbl))
        }
        serde_json::Value::Object(map) => {
            let tbl = lua.create_table_with_capacity(0, map.len())?;
            for (k, v) in map {
                tbl.set(k.as_str(), json_to_lua(lua, v)?)?;
            }
            Ok(Value::Table(tbl))
        }
    }
}

fn run_command_with_timeout(
    program: &str,
    args: &[String],
    stdin_data: Option<&[u8]>,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if stdin_data.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn `{program}`: {e}"))?;

    if let Some(input) = stdin_data {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(input);
        }
    }

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    let stdout_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut r) = stdout_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });

    let stderr_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut r) = stderr_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err(format!(
                        "`{program}` timed out after {}ms",
                        timeout.as_millis()
                    ));
                }
                thread::sleep(Duration::from_millis(2));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(format!("failed waiting on `{program}`: {e}"));
            }
        }
    };

    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();

    if !status.success() {
        let err_text = String::from_utf8_lossy(&stderr).trim().to_string();
        return Err(if err_text.is_empty() {
            format!("`{program}` exited with {status}")
        } else {
            format!("`{program}` exited with {status}: {err_text}")
        });
    }

    Ok(stdout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::load_config;
    use std::net::TcpListener;
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn env_from(pairs: &[(&str, &str)]) -> EnvSource {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        EnvSource::Override(Arc::new(map))
    }

    fn examples_init() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/init.lua")
    }

    #[test]
    fn examples_init_registers_all_hooks_in_innermost_order() {
        let loaded = load_config(Some(&examples_init())).unwrap();
        let names: Vec<&str> = loaded
            .hooks
            .summaries()
            .iter()
            .map(|h| h.name.as_str())
            .collect();
        assert_eq!(names, vec!["krax", "hexe", "tmux", "forn", "kitty"]);
        let kitty = loaded
            .hooks
            .summaries()
            .iter()
            .find(|h| h.name == "kitty")
            .unwrap();
        assert!(kitty.has_post_clear);
    }

    #[test]
    fn example_krax_hook_captures_via_unix_socket() {
        let tmp = TempDir::new().unwrap();
        let sock_path = tmp.path().join("krax.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut hdr = [0u8; 4];
            conn.read_exact(&mut hdr).unwrap();
            let len = u32::from_be_bytes(hdr) as usize;
            let mut req_buf = vec![0u8; len];
            conn.read_exact(&mut req_buf).unwrap();

            let req: serde_json::Value = serde_json::from_slice(&req_buf).unwrap();
            assert_eq!(req["call"], "screen_text");
            assert_eq!(req["args"][0], "pane-1");
            assert_eq!(req["args"][1]["format"], "vt");

            let reply = serde_json::json!({
                "ok": true,
                "n": 1,
                "result": ["\u{001b}[33mhello krax\u{001b}[0m\n"]
            });
            let resp = serde_json::to_vec(&reply).unwrap();
            conn.write_all(&(resp.len() as u32).to_be_bytes()).unwrap();
            conn.write_all(&resp).unwrap();
        });

        let loaded = load_config(Some(&examples_init())).unwrap();
        let sock_str = sock_path.to_string_lossy().into_owned();
        let report = loaded.hooks.run_with_env(
            &HookSelection::Auto,
            80,
            24,
            env_from(&[
                ("KRAX_SOCKET", &sock_str),
                ("KRAX_PANE", "pane-1"),
                ("FORN_SOCKET", "/tmp/outer-forn.sock"),
            ]),
        );
        server.join().unwrap();

        let cap = report.capture.expect("krax hook should capture");
        assert_eq!(cap.hook_name, "krax");
        assert_eq!(cap.raw_vt, "\x1b[33mhello krax\x1b[0m\n");
        assert_eq!(cap.post_clear, None);
    }

    #[test]
    fn example_hexe_hook_captures_via_unix_socket() {
        let tmp = TempDir::new().unwrap();
        let sock_path = tmp.path().join("pane@test.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut hdr = [0u8; 4];
            conn.read_exact(&mut hdr).unwrap();
            let len = u32::from_be_bytes(hdr) as usize;
            let mut req_buf = vec![0u8; len];
            conn.read_exact(&mut req_buf).unwrap();

            let req: serde_json::Value = serde_json::from_slice(&req_buf).unwrap();
            assert_eq!(req["call"], "screen_text");
            assert_eq!(req["arg"]["format"], "vt");

            let reply = serde_json::json!({
                "ok": true,
                "n": 1,
                "result": ["\u{001b}[32mhello hexe\u{001b}[0m\n"]
            });
            let resp = serde_json::to_vec(&reply).unwrap();
            conn.write_all(&(resp.len() as u32).to_be_bytes()).unwrap();
            conn.write_all(&resp).unwrap();
        });

        let loaded = load_config(Some(&examples_init())).unwrap();
        let sock_str = sock_path.to_string_lossy().into_owned();
        let report = loaded.hooks.run_with_env(
            &HookSelection::Auto,
            80,
            24,
            env_from(&[
                ("HEXE_PANE_API_SOCKET", &sock_str),
                ("KITTY_WINDOW_ID", "1"),
            ]),
        );
        server.join().unwrap();

        let cap = report.capture.expect("hexe hook should capture");
        assert_eq!(cap.hook_name, "hexe");
        assert_eq!(cap.raw_vt, "\x1b[32mhello hexe\x1b[0m\n");
        assert_eq!(cap.post_clear, None);
    }

    #[test]
    fn example_forn_hook_captures_via_unix_socket() {
        let tmp = TempDir::new().unwrap();
        let sock_path = tmp.path().join("forn.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut hdr = [0u8; 4];
            conn.read_exact(&mut hdr).unwrap();
            let len = u32::from_be_bytes(hdr) as usize;
            let mut req_buf = vec![0u8; len];
            conn.read_exact(&mut req_buf).unwrap();

            let req: serde_json::Value = serde_json::from_slice(&req_buf).unwrap();
            assert_eq!(req["call"], "screen_text");
            assert_eq!(req["arg"]["format"], "vt");

            let reply = serde_json::json!({
                "ok": true,
                "n": 1,
                "result": ["\u{001b}[36mhello forn\u{001b}[0m\n"]
            });
            let resp = serde_json::to_vec(&reply).unwrap();
            conn.write_all(&(resp.len() as u32).to_be_bytes()).unwrap();
            conn.write_all(&resp).unwrap();
        });

        let loaded = load_config(Some(&examples_init())).unwrap();
        let sock_str = sock_path.to_string_lossy().into_owned();
        let report = loaded.hooks.run_with_env(
            &HookSelection::Auto,
            80,
            24,
            env_from(&[("FORN_SOCKET", &sock_str), ("KITTY_WINDOW_ID", "7")]),
        );
        server.join().unwrap();

        let cap = report.capture.expect("forn hook should capture");
        assert_eq!(cap.hook_name, "forn");
        assert_eq!(cap.raw_vt, "\x1b[36mhello forn\x1b[0m\n");
    }

    #[test]
    fn example_kitty_hook_captures_via_unix_and_tcp_sockets_with_post_clear() {
        // 1. Unix socket path
        let tmp = TempDir::new().unwrap();
        let sock_path = tmp.path().join("kitty.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let n = conn.read(&mut buf).unwrap();
            let req = std::str::from_utf8(&buf[..n]).unwrap();
            assert!(req.starts_with("\x1bP@kitty-cmd"));
            assert!(req.contains("\"match\":\"id:42\""));
            assert!(req.contains("\"ansi\":true"));

            let reply = b"\x1bP@kitty-cmd{\"ok\":true,\"data\":\"\\u001b[35mhello kitty\\n\",\"error\":null}\x1b\\";
            conn.write_all(reply).unwrap();
        });

        let loaded = load_config(Some(&examples_init())).unwrap();
        let listen_unix = format!("unix:{}", sock_path.display());
        let report = loaded.hooks.run_with_env(
            &HookSelection::Auto,
            80,
            24,
            env_from(&[("KITTY_LISTEN_ON", &listen_unix), ("KITTY_WINDOW_ID", "42")]),
        );
        server.join().unwrap();

        let cap = report.capture.expect("kitty unix hook should capture");
        assert_eq!(cap.hook_name, "kitty");
        assert_eq!(cap.raw_vt, "\x1b[35mhello kitty\n");
        assert_eq!(cap.post_clear.as_deref(), Some("\x1b_Ga=d,d=A\x1b\\"));

        // 2. TCP socket path
        let tcp_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = tcp_listener.local_addr().unwrap();
        let tcp_server = thread::spawn(move || {
            let (mut conn, _) = tcp_listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let n = conn.read(&mut buf).unwrap();
            let req = std::str::from_utf8(&buf[..n]).unwrap();
            assert!(req.contains("\"cmd\":\"get-text\""));
            conn.write_all(b"\x1bP@kitty-cmd{\"ok\":true,\"data\":\"kitty tcp\"}\x1b\\")
                .unwrap();
        });

        let listen_tcp = format!("tcp:{addr}");
        let report_tcp = loaded.hooks.run_with_env(
            &HookSelection::Named("kitty".to_string()),
            80,
            24,
            env_from(&[("KITTY_LISTEN_ON", &listen_tcp)]),
        );
        tcp_server.join().unwrap();

        let cap_tcp = report_tcp.capture.expect("kitty tcp hook should capture");
        assert_eq!(cap_tcp.raw_vt, "kitty tcp");
    }

    #[test]
    fn falls_through_when_earlier_matching_hook_errors() {
        let tmp = TempDir::new().unwrap();
        let init_path = tmp.path().join("init.lua");
        std::fs::write(
            &init_path,
            r#"
            local buff = require("buff")
            buff.hook("broken", {
                when = function() return true end,
                capture = function() return nil, "socket offline" end,
            })
            buff.hook("backup", {
                when = function() return true end,
                capture = function(ctx)
                    return "size=" .. ctx.size.cols .. "x" .. ctx.size.rows
                end,
                post_clear = function() return "\27[0m" end,
            })
            "#,
        )
        .unwrap();

        let loaded = load_config(Some(&init_path)).unwrap();
        let report = loaded
            .hooks
            .run_with_env(&HookSelection::Auto, 120, 40, env_from(&[]));
        let cap = report.capture.expect("should fall through to backup hook");
        assert_eq!(cap.hook_name, "backup");
        assert_eq!(cap.raw_vt, "size=120x40");
        assert_eq!(cap.post_clear.as_deref(), Some("\x1b[0m"));
        assert!(matches!(
            report.attempts[0].status,
            HookAttemptStatus::MatchedErr(_)
        ));
    }

    #[test]
    fn command_shorthand_and_exec_timeout_work() {
        let tmp = TempDir::new().unwrap();
        let init_path = tmp.path().join("init.lua");
        std::fs::write(
            &init_path,
            r#"
            local buff = require("buff")
            buff.hook("echo_cmd", {
                command = { "printf", "from-command-hook" },
            })
            buff.hook("slow_cmd", {
                capture = function(ctx)
                    return ctx.exec("sleep", { "2" }, { timeout_ms = 50 })
                end,
            })
            "#,
        )
        .unwrap();

        let loaded = load_config(Some(&init_path)).unwrap();
        let r1 = loaded.hooks.run_with_env(
            &HookSelection::Named("echo_cmd".to_string()),
            80,
            24,
            env_from(&[]),
        );
        assert_eq!(r1.capture.unwrap().raw_vt, "from-command-hook");

        let start = Instant::now();
        let r2 = loaded.hooks.run_with_env(
            &HookSelection::Named("slow_cmd".to_string()),
            80,
            24,
            env_from(&[]),
        );
        assert!(r2.capture.is_none());
        assert!(r2.error.unwrap().contains("timed out"));
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn validates_hook_registration_and_unknown_selection() {
        let tmp = TempDir::new().unwrap();

        let bad_key = tmp.path().join("bad_key.lua");
        std::fs::write(
            &bad_key,
            r#"
            local buff = require("buff")
            buff.hook("demo", { captur = function() return "" end })
            "#,
        )
        .unwrap();
        assert!(load_config(Some(&bad_key))
            .unwrap_err()
            .contains("hook.demo.captur"));

        let reserved = tmp.path().join("reserved.lua");
        std::fs::write(
            &reserved,
            r#"
            local buff = require("buff")
            buff.hook("auto", { capture = function() return "" end })
            "#,
        )
        .unwrap();
        assert!(load_config(Some(&reserved))
            .unwrap_err()
            .contains("reserved"));

        let both = tmp.path().join("both.lua");
        std::fs::write(
            &both,
            r#"
            local buff = require("buff")
            buff.hook("dup", {
                capture = function() return "" end,
                command = { "printf", "hi" },
            })
            "#,
        )
        .unwrap();
        assert!(load_config(Some(&both))
            .unwrap_err()
            .contains("cannot specify both"));

        let loaded = load_config(Some(&examples_init())).unwrap();
        let r_none = loaded
            .hooks
            .run_with_env(&HookSelection::None, 80, 24, env_from(&[]));
        assert!(r_none.capture.is_none());
        assert!(r_none.error.is_none());

        let r_missing = loaded.hooks.run_with_env(
            &HookSelection::Named("ghostty".to_string()),
            80,
            24,
            env_from(&[]),
        );
        assert!(r_missing.error.unwrap().contains("not registered"));
    }
}
