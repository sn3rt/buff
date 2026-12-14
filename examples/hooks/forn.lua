-- Example connection hook for forn terminal ($FORN_SOCKET).
-- Copy into ~/.config/buff/hooks/forn.lua and load via `require("hooks.forn")` in init.lua.
local buff = require("buff")

buff.hook("forn", {
  when = function(ctx)
    return ctx.env("FORN_SOCKET") ~= nil
  end,

  capture = function(ctx)
    local sock = assert(ctx.unix(ctx.env("FORN_SOCKET")))
    local req = ctx.json.encode({
      call = "screen_text",
      arg = { format = "vt", max_bytes = 1048576 },
    })
    assert(sock:write(string.pack(">I4", #req) .. req))
    local hdr = assert(sock:read_exact(4))
    local len = string.unpack(">I4", hdr)
    local body = assert(sock:read_exact(len))
    sock:close()

    local reply = ctx.json.decode(body)
    if not reply.ok then
      return nil, reply.error or "forn api returned ok=false"
    end
    local res = reply.result
    if type(res) == "table" then
      res = res[1]
    end
    return res or ""
  end,
})
