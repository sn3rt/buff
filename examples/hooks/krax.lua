-- Example connection hook for krax (terminal multiplexer, $KRAX_SOCKET).
-- Copy into ~/.config/buff/hooks/krax.lua and load via `require("hooks.krax")`
-- in init.lua, BEFORE `require("hooks.forn")`: inside krax running in forn
-- both sockets are set, and the innermost one (krax's pane) is the screen
-- you are clearing.
local buff = require("buff")

buff.hook("krax", {
  when = function(ctx)
    return ctx.env("KRAX_SOCKET") ~= nil and ctx.env("KRAX_PANE") ~= nil
  end,

  capture = function(ctx)
    local sock = assert(ctx.unix(ctx.env("KRAX_SOCKET"), { timeout_ms = 300 }))
    -- Name our own pane: "focused" may be another client's pane.
    local req = ctx.json.encode({
      call = "screen_text",
      args = { ctx.env("KRAX_PANE"), { format = "vt" } },
    })
    assert(sock:write(string.pack(">I4", #req) .. req))
    local len = string.unpack(">I4", assert(sock:read_exact(4)))
    local reply = ctx.json.decode(assert(sock:read_exact(len)))
    sock:close()

    if not reply.ok then
      return nil, reply.error or "krax api returned ok=false"
    end
    return reply.result[1] or ""
  end,
})
