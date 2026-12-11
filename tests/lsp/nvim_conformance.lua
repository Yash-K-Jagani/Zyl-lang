-- Neovim headless LSP conformance for the Zyl language server.
-- Run (not part of the stable gate; needs a built `zyl` binary):
--   ZYL_BIN=/path/to/zyl nvim --headless -u NONE -i NONE -l tests/lsp/nvim_conformance.lua

local function fail(message)
  io.stderr:write("nvim-conformance: FAIL: " .. message .. "\n")
  os.exit(1)
end

local zyl_bin = os.getenv("ZYL_BIN")
if not zyl_bin or zyl_bin == "" then
  fail("ZYL_BIN is not set")
end

local root = vim.fn.tempname()
vim.fn.mkdir(root, "p")

local client_id = vim.lsp.start({
  name = "zyl",
  cmd = { zyl_bin, "lsp" },
  root_dir = root,
}, { silent = true })
if not client_id then
  fail("could not start zyl lsp client")
end

local buf = vim.api.nvim_create_buf(false, true)
vim.api.nvim_buf_set_name(buf, root .. "/main.zyl")
vim.fn.bufload(buf)
vim.api.nvim_buf_set_lines(buf, 0, -1, false, {
  "fn f() -> int {",
  "    let x = 1;",
  "    x;",
  "}",
  "fn main() -> () { print(f()); }",
})
vim.lsp.buf_attach_client(buf, client_id)

local function wait_for(predicate, what)
  local ok = vim.wait(10000, predicate, 100)
  if not ok then
    fail("timed out waiting for " .. what)
  end
end

local function codes()
  local out = {}
  for _, diag in ipairs(vim.diagnostic.get(buf)) do
    out[#out + 1] = tostring(diag.code)
  end
  return out
end

local function has_code(wanted)
  for _, code in ipairs(codes()) do
    if code == wanted then
      return true
    end
  end
  return false
end

wait_for(function()
  return has_code("E2003")
end, "E2003 diagnostic")

local uri = vim.uri_from_bufnr(buf)
local function hover(line, character)
  local response = vim.lsp.buf_request_sync(buf, "textDocument/hover", {
    textDocument = { uri = uri },
    position = { line = line, character = character },
  }, 5000)
  if not response then
    return nil
  end
  for _, item in pairs(response) do
    local result = item.result
    if result and result.contents and result.contents.value then
      return result.contents.value
    end
  end
  return nil
end

local hover_text = hover(0, 3)
if not hover_text or not hover_text:find("fn f()", 1, true) then
  fail("hover did not report `fn f()`: " .. tostring(hover_text))
end
io.stdout:write("nvim-conformance: hover ok\n")

-- Malformed buffer: the server must publish a parse diagnostic and stay alive.
vim.api.nvim_buf_set_lines(buf, 0, -1, false, { "fn main( -> () {" })
wait_for(function()
  return has_code("E0001")
end, "E0001 diagnostic after malformed change")
io.stdout:write("nvim-conformance: malformed-input recovery ok\n")

-- Clean buffer clears diagnostics.
vim.api.nvim_buf_set_lines(buf, 0, -1, false, {
  "fn parse() -> int { 3 }",
  "fn main() -> () { print(parse()); }",
})
wait_for(function()
  return #vim.diagnostic.get(buf) == 0
end, "diagnostics to clear")

local client = vim.lsp.get_client_by_id(client_id)
if client then
  client:stop()
end
io.stdout:write("nvim-conformance: PASS\n")
os.exit(0)
