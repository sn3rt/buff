-- Example connection hook for hexe (https://github.com/termworks/hexe).
-- Copy into ~/.config/buff/hooks/hexe.lua and load via `require("hooks.hexe")` in init.lua.
local buff = require("buff")

local function extract_result(reply)
  if not reply.ok then
    error(reply.error or "hexe api returned ok=false")
  end
  local res = reply.result
  if type(res) == "table" then
    res = res[1]
  end
  return res or ""
end

local function capture_via_socket(ctx, path)
  local sock = assert(ctx.unix(path))
  local req = ctx.json.encode({
    call = "screen_text",
    arg = { format = "vt", max_bytes = 1048576 },
  })
  assert(sock:write(string.pack(">I4", #req) .. req))
  local hdr = assert(sock:read_exact(4))
  local len = string.unpack(">I4", hdr)
  local body = assert(sock:read_exact(len))
  sock:close()
  return extract_result(ctx.json.decode(body))
end

buff.hook("hexe", {
  when = function(ctx)
    return ctx.env("HEXE_PANE_API_SOCKET") ~= nil
      or ctx.env("HEXE_PANE_UUID") ~= nil
      or ctx.env("HEXE_SESSION") ~= nil
  end,

  capture = function(ctx)
    local sock_path = ctx.env("HEXE_PANE_API_SOCKET")
    if sock_path then
      local ok, vt = pcall(capture_via_socket, ctx, sock_path)
      if ok and type(vt) == "string" then
        return vt
      end
    end

    local out, err = ctx.exec("hexe", {
      "api",
      "screen_text",
      '{"format":"vt","max_bytes":1048576}',
    })
    if not out then
      return nil, err
    end
    return extract_result(ctx.json.decode(out))
  end,
})
