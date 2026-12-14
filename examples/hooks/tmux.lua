-- Example connection hook for tmux.
-- Copy into ~/.config/buff/hooks/tmux.lua and load via `require("hooks.tmux")` in init.lua.
local buff = require("buff")

buff.hook("tmux", {
  when = function(ctx)
    return ctx.env("TMUX") ~= nil and ctx.env("TMUX_PANE") ~= nil
  end,

  capture = function(ctx)
    return ctx.exec("tmux", { "capture-pane", "-p", "-e", "-t", ctx.env("TMUX_PANE") })
  end,
})
