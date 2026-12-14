-- Example connection hook for Kitty (requires `allow_remote_control yes` or `socket-only`).
-- Copy into ~/.config/buff/hooks/kitty.lua and load via `require("hooks.kitty")` in init.lua.
local buff = require("buff")

local function capture_via_socket(ctx, sock)
  local win_id = ctx.env("KITTY_WINDOW_ID")
  local body = ctx.json.encode({
    cmd = "get-text",
    version = { 0, 14, 2 },
    payload = {
      match = win_id and ("id:" .. win_id) or "state:focused",
      extent = "screen",
      ansi = true,
    },
  })
  assert(sock:write("\27P@kitty-cmd" .. body .. "\27\\"))
  local raw = assert(sock:read_until("\27\\"))
  sock:close()

  local json_str = raw:match("\27P@kitty%-cmd(.*)\27\\$")
  local reply = ctx.json.decode(assert(json_str, "missing @kitty-cmd reply payload"))
  if not reply.ok then
    error(reply.error or "kitty remote control returned ok=false")
  end
  return reply.data or ""
end

buff.hook("kitty", {
  when = function(ctx)
    return ctx.env("KITTY_WINDOW_ID") ~= nil
      or ctx.env("KITTY_LISTEN_ON") ~= nil
      or (ctx.env("TERM") or ""):find("kitty", 1, true) ~= nil
  end,

  capture = function(ctx)
    local listen = ctx.env("KITTY_LISTEN_ON")
    if listen and not ctx.env("KITTY_RC_PASSWORD") then
      local unix_path = listen:match("^unix:([^@].*)$")
      if unix_path then
        local sock = ctx.unix(unix_path)
        if sock then
          local ok, vt = pcall(capture_via_socket, ctx, sock)
          if ok and type(vt) == "string" then
            return vt
          end
        end
      end

      local tcp_addr = listen:match("^tcp:(.+)$")
      if tcp_addr then
        local sock = ctx.tcp(tcp_addr)
        if sock then
          local ok, vt = pcall(capture_via_socket, ctx, sock)
          if ok and type(vt) == "string" then
            return vt
          end
        end
      end
    end

    local args = { "@", "get-text", "--self", "--ansi", "--extent", "screen" }
    local out, err = ctx.exec("kitten", args)
    if out then
      return out
    end
    local out2, err2 = ctx.exec("kitty", args)
    if out2 then
      return out2
    end
    return nil, err2 or err
  end,

  -- Clear visible Kitty graphics placements atomically when clearing the screen.
  post_clear = "\27_Ga=d,d=A\27\\",
})
