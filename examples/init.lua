-- ~/.config/buff/init.lua
-- Configured in the same style as hexe: assign settings on `buff`, return nothing.
local buff = require("buff")

-- Load theme-generator colors from `~/.config/buff/theme.lua` if present.
pcall(require, "theme")

buff.animation = {
  duration_ms = 550,
  fps = 60,
  glitch = true,
  trail_length = 3,
  -- Optional custom Matrix shimmer glyphs:
  -- glyphs = "ｱｲｳｴｵｶｷｸｹｺｻｼｽｾｿﾀﾁﾂﾃﾄ0123456789▓▒░·",
  fallback_sweep = true,
}

buff.clear = {
  -- Preserve scrollback as backup (emits CSI 2J + CSI H).
  -- Set to false (or pass `-S` / `--clear-scrollback`) to also wipe scrollback (CSI 3J).
  keep_scrollback = true,
  clear_kitty_images = true,
}

buff.capture = {
  -- "auto" prefers the innermost multiplexer: hexe -> tmux -> kitty -> fallback
  backend = "auto",
}
