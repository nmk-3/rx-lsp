-- Neovim 0.11+. The server can run alongside an existing language server.
vim.lsp.config('rx_lsp', {
  cmd = { 'rx-lsp', '--stdio' },
  filetypes = {
    'rust', 'python', 'javascript', 'javascriptreact', 'typescript', 'typescriptreact',
    'c', 'cpp', 'go', 'java', 'cs', 'csharp', 'php', 'ruby', 'swift', 'kotlin',
    'bash', 'sh', 'lua', 'html', 'css', 'json', 'jsonc', 'json5', 'regex', 'regexp',
  },
  root_markers = { '.git' },
  workspace_required = false,
})
vim.lsp.enable('rx_lsp')
