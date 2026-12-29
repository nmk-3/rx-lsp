-- Run from the project root with rx-lsp on PATH:
-- nvim --headless -u NONE -l tests/neovim.lua
local function wait_until(f, msg)
  assert(vim.wait(5000, f, 10), msg)
end
local function read(path)
  return vim.json.decode(table.concat(vim.fn.readfile(path), '\n'))
end
local samples = read('tests/languages.json')
local config = read('editors/rx-lsp.json')
dofile('editors/neovim.lua')
for _, lang in ipairs(config.languages) do
  local buf = vim.api.nvim_create_buf(true, false)
  vim.api.nvim_set_current_buf(buf)
  vim.api.nvim_buf_set_name(buf, vim.fn.getcwd() .. '/rx-example.' .. lang)
  local before, after = unpack(samples[lang])
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, {before})
  vim.bo[buf].filetype = ({csharp = 'cs', bash = 'sh'})[lang] or lang
  local function diagnostics()
    return vim.diagnostic.get(buf, {severity = vim.diagnostic.severity.ERROR})
  end
  wait_until(function() return #diagnostics() == 1 end, 'no diagnostic for ' .. lang)
  local diag = diagnostics()[1]
  assert(diag.source == 'rx-lsp', lang)
  local client = assert(vim.lsp.get_clients({name = 'rx_lsp', bufnr = buf})[1])
  local response = assert(client:request_sync('textDocument/hover', {
    textDocument = { uri = vim.uri_from_bufnr(buf) },
    position = { line = 0, character = diag.col },
  }, 2000, buf))
  assert(response.result and response.result.contents.value, 'no hover for ' .. lang)
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, {after})
  wait_until(function() return #diagnostics() == 0 end, 'stale diagnostic for ' .. lang)
  vim.api.nvim_buf_delete(buf, {force = true})
  print('PASS ' .. lang)
end
vim.lsp.stop_client(vim.lsp.get_clients({name='rx_lsp'}))
