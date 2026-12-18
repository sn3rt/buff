-- ~/.config/buff/init.lua
-- Configured in the same style as hexe: assign settings on `buff`, register hooks, return nothing.
local buff = require("buff")

-- Load theme-generator colors from `~/.config/buff/theme.lua` if present.
pcall(require, "theme")

-- Register terminal/multiplexer connection hooks in innermost-first order.
-- Copy the hooks you use from `examples/hooks/` into `~/.config/buff/hooks/`
-- (or write your own inline with `buff.hook(name, { when = ..., capture = ... })`).
require("hooks.krax")
require("hooks.hexe")
require("hooks.tmux")
require("hooks.forn")
require("hooks.kitty")

buff.animation = {
  -- Clear animation style powered by kine:
  -- "dissolve" (default upward Matrix pull), "rain", "ember", "crt", "vortex", "suction", "origami", "fade"
  style = "dissolve",
  duration_ms = 550,
  fps = 60,
  glitch = true,
  trail_length = 3,
  -- Optional custom Matrix shimmer glyphs (dissolve style):
  -- glyphs = "ｱｲｳｴｵｶｷｸｹｺｻｼｽｾｿﾀﾁﾂﾃﾄ0123456789ABCDEF",
  fallback_sweep = true,
}

buff.clear = {
  -- Preserve scrollback as backup (pushes occupied screen lines into scrollback before clearing).
  -- Set to false (or pass `-S` / `--clear-scrollback`) to also wipe scrollback (CSI 3J).
  keep_scrollback = true,
  -- Omit trailing empty / `buff` / `clear` prompt rows when pushing into scrollback.
  trim_prompt = true,
}

buff.capture = {
  -- "auto" evaluates registered hooks in order; set to a hook name to force one, or "none".
  hook = "auto",
}
