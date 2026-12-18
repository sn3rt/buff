# buff

A fast, Rust-based animated `clear` command that captures your live terminal screen and pulls all ASCII text, styling, and Nerd Font / Unicode icons upward in a fading Matrix-style dissolve before clearing the screen.

`buff` is **terminal-agnostic**: no terminal or multiplexer protocol is hardcoded inside the binary. Instead, you plug in your own connection hooks in Lua (in the same `init.lua` + `require()` style as [hexe](https://github.com/termworks/hexe))—or pipe VT output via `--stdin`. Reference hooks for **hexe**, **forn**, **tmux**, and **Kitty** are provided in [`examples/hooks/`](examples/hooks/).

## Features

- **Pluggable Lua connection hooks (`buff.hook`)**:
  - Connect to any terminal or multiplexer via built-in Rust primitives: `ctx.env`, `ctx.unix`, `ctx.tcp`, `ctx.exec`, `ctx.json`, and `ctx.size`.
  - Register hooks in innermost-first order (`require("hooks.krax")`, `require("hooks.hexe")`, `require("hooks.tmux")`, `require("hooks.forn")`, `require("hooks.kitty")`) so nested environments resolve cleanly.
  - Optional `post_clear` string/callback per hook (e.g. clearing Kitty graphics placements atomically on exit).
  - Ready-to-use examples in [`examples/hooks/`](examples/hooks/):
    - [`examples/hooks/krax.lua`](examples/hooks/krax.lua) — `$KRAX_SOCKET` + `$KRAX_PANE` (4-byte BE JSON, the pane's own screen).
    - [`examples/hooks/hexe.lua`](examples/hooks/hexe.lua) — `$HEXE_PANE_API_SOCKET` (4-byte BE JSON) with `hexe api` CLI fallback.
    - [`examples/hooks/forn.lua`](examples/hooks/forn.lua) — `$FORN_SOCKET` (4-byte BE JSON).
    - [`examples/hooks/tmux.lua`](examples/hooks/tmux.lua) — `tmux capture-pane -p -e -t "$TMUX_PANE"`.
    - [`examples/hooks/kitty.lua`](examples/hooks/kitty.lua) — `$KITTY_LISTEN_ON` Unix/TCP socket with `kitten @ get-text` fallback + graphics `post_clear`.
- **External piping (`--stdin`)**: feed VT/ANSI output from any external script or language (`my-capture-tool | buff --stdin`).
- **Multiple clear animation styles powered by [kine](https://github.com/sn3rt/kine)** (all `AnimStyle::TRANSITIONS`):
  - `dissolve` *(default)* — staggered upward Matrix pull, ignition flash, shimmer, fading wake trails, and clean wide-icon dissolution.
  - `rain` — falling Matrix rain curtain wiping down across the screen.
  - `ember` — noise-driven upward burn with glowing blackbody ember rims.
  - `crt` — two-stage CRT power-off scanline & dot collapse.
  - `vortex` — inward radial swirl collapse.
  - `suction` — upward funnel suction toward top-center.
  - `origami` — accordion fold with alternating panel shading.
  - `fade` — smooth ease-out cubic fade & zoom.
- **Theme-generator friendly Lua config**: `~/.config/buff/init.lua` loads `~/.config/buff/theme.lua` via `require("theme")` (including optional ANSI `0..15` palette overrides).
- **Scrollback as backup**: preserves scrollback by default (`keep_scrollback = true`); pass `-S` / `--clear-scrollback` (or set `buff.clear.keep_scrollback = false`) to wipe scrollback too.
- **Instant skip**: press any key mid-animation to jump straight to the cleared screen.

## Quick Start

### Nix Flake & direnv

```sh
direnv allow
cargo build --release
# Or build/run directly via Nix:
nix build
nix run -- -c examples/init.lua demo
```

### Install Example Config & Hooks

```sh
mkdir -p ~/.config/buff/hooks
cp examples/init.lua examples/theme.lua ~/.config/buff/
cp examples/hooks/*.lua ~/.config/buff/hooks/
buff config check
buff doctor
```

### Shell Alias

```sh
alias clear='buff'
```

### Kitty Note

If you use [`examples/hooks/kitty.lua`](examples/hooks/kitty.lua), enable remote control in `~/.config/kitty/kitty.conf`:

```conf
allow_remote_control yes
# Or socket-only for extra security:
# allow_remote_control socket-only
# listen_on unix:/tmp/kitty
```

## Writing Your Own Connection Hook

Create a Lua file in `~/.config/buff/hooks/myterm.lua` (or register inline in `init.lua`) and `require("hooks.myterm")` in your `init.lua`:

```lua
local buff = require("buff")

-- Simple subprocess shorthand:
buff.hook("wezterm", {
  when = function(ctx)
    return ctx.env("WEZTERM_PANE") ~= nil
  end,
  command = { "wezterm", "cli", "get-text", "--escapes" },
})

-- Or custom socket / JSON protocol:
buff.hook("custom-mux", {
  when = function(ctx)
    return ctx.env("MY_MUX_SOCK") ~= nil
  end,
  capture = function(ctx)
    local sock = assert(ctx.unix(ctx.env("MY_MUX_SOCK"), { timeout_ms = 300 }))
    local req = ctx.json.encode({ cmd = "capture", ansi = true })
    assert(sock:write(string.pack(">I4", #req) .. req))
    local len = string.unpack(">I4", assert(sock:read_exact(4)))
    local reply = ctx.json.decode(assert(sock:read_exact(len)))
    sock:close()
    return reply.vt
  end,
  -- Optional extra escape sequence emitted atomically on clear (string or function(ctx)):
  post_clear = nil,
})
```

### Hook Context (`ctx`) Reference

| Primitive | Signature | Description |
| --- | --- | --- |
| `ctx.env` | `ctx.env(name) -> string?` | Read non-empty environment variable |
| `ctx.size` | `{ cols = number, rows = number }` | Current terminal dimensions |
| `ctx.exec` | `ctx.exec(bin, args?, opts?) -> string \| (nil, err)` | Run subprocess without shell (`opts.timeout_ms`, `opts.stdin`) |
| `ctx.unix` | `ctx.unix(path, opts?) -> Socket \| (nil, err)` | Connect to Unix domain socket (`opts.timeout_ms`) |
| `ctx.tcp` | `ctx.tcp(addr, opts?) -> Socket \| (nil, err)` | Connect to TCP socket (`opts.timeout_ms`) |
| `ctx.json` | `ctx.json.encode(val)` / `ctx.json.decode(str)` | JSON encode/decode (`null` decodes to Lua `nil`) |

`Socket` methods: `sock:write(bytes)`, `sock:read_exact(n)`, `sock:read_until(delim, max_bytes?)`, `sock:read_all(max_bytes?)`, `sock:close()`. Lua 5.4's built-in `string.pack` / `string.unpack` is available for binary framing.

### Piping from External Scripts

Any language can feed VT/ANSI viewport bytes directly without writing a Lua hook:

```sh
my-terminal-capture-script | buff --stdin
```

## CLI Flags

```text
buff [OPTIONS] [COMMAND]

Options:
  -s, --style <STYLE>        Clear animation style: dissolve, rain, ember, crt, vortex, suction, origami, fade
  -d, --duration <MS>        Animation duration in ms (default: 550)
  -f, --fps <FPS>            Target frame rate (default: 60)
  -x, --keep-scrollback      Preserve scrollback buffer
  -S, --clear-scrollback     Also clear scrollback buffer (CSI 3J)
      --bg <HEX>             Override background color (#RGB or #RRGGBB)
  -t, --tint <HEX|original>  Override Matrix tint color (or "original")
      --no-glitch            Disable Matrix glyph shimmer
      --hook <NAME|auto|none> Select registered hook ("auto", "none", or name)
      --stdin                Read captured VT/ANSI viewport bytes from stdin
  -c, --config <PATH>        Use an alternate Lua config file

Commands:
  config <check|paths|dump>  Validate and inspect Lua config & registered hooks
  doctor                     Diagnose hooks, colors, and live capture health
  demo                       Preview the dissolve effect without clearing
```
