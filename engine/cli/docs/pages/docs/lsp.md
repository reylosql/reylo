# LSP

> Configure Reylo's SQL language server (reylo lsp) in VS Code, Zed, Neovim, and Helix for diagnostics, hover types, completion, and go-to-definition.

Run `reylo lsp` in your editor for live database diagnostics, inferred types on hover, schema completion, and go-to-definition.

<video className="lsp-demo not-prose" controls muted playsInline preload="none" poster="/demo/reylo-lsp-first.webp" width={1344} height={756} aria-label="reylo lint prints two database errors in a terminal; then, in an editor, hovering a table shows its schema, hovering a column shows its inferred type, and go-to-definition jumps to create table">
  <source src="/demo/reylo-lsp.av1.mp4" type="video/mp4; codecs=av01.0.08M.08" />
  <source src="/demo/reylo-lsp.mp4" type="video/mp4; codecs=avc1.64002A" />
</video>

## Setup

Install the extension for your editor, or point any LSP client at `reylo lsp`:

**VS Code**:

```bash
code --install-extension reylo.reylo
```

**Zed**, `settings.json`:

```json
{
  "auto_install_extensions": { "sql": true, "reylo-lsp": true }
}
```

**Neovim**, `init.lua`:

```lua
vim.lsp.config("reylo", {
  cmd = { "reylo", "lsp" },
  filetypes = { "sql" },
  root_markers = { ".reylo.yaml", "package.json" },
})
vim.lsp.enable("reylo")
```

**Helix**, `languages.toml`:

```toml
[language-server.reylo]
command = "reylo"
args = ["lsp"]

[[language]]
name = "sql"
language-servers = ["reylo"]
```

The VS Code and Zed extensions run your workspace's `node_modules/.bin/reylo` first, falling back to `reylo` on your `PATH`. In VS Code, set `reylo.path` to use another binary, or run **Reylo: Restart the language server**.

Each file resolves its project and database from its own directory, just like `reylo analyze`. When a SQL edit resolves a different project root or database URL, `reylo lsp` discards the previous database's schema, diagnostics, and inferred types even if the new database is unreachable.

## Features

What `reylo lsp` provides as you edit a `.sql` file:

- **Live diagnostics.** Syntax errors update on every edit from the dialect's grammar. Database errors, such as `column u.emial does not exist` with SQLSTATE `42703`, appear from your database after a 250 ms pause. Hover any squiggle to read the full error.
- **Inferred types on hover.** Hover a column to see its inferred type (`posts.published_at timestamptz?`) and result type. Hover a table to list its declared columns (`posts ( id int4, … )`). Hover `select` to see the query's cardinality (`-- SELECT (many)`) alongside its parameters and columns.
- **Schema completion.** Completion suggests tables and columns along with their types.
- **Go to definition.** Jump from a table or column to its `create table` in `reylo/`. Jump from an alias to its definition, or from a parameter to its first use.

Run [`reylo lint`](https://reylo.dev/docs/cli#reylo-lint) with `--watch` to see the same database errors in your terminal or CI loop.

Analysis and schema reads run off the editor's message loop, so a locked table or unreachable server doesn't block edits. Each uses two workers, so one blocked project doesn't stall another. Each project's jobs stay in order.

## Files without a database

Projects without a configured database still get syntax errors and completion from their own SQL. Set a default dialect:

**VS Code**, `settings.json`:

```json
{
  "reylo.dialect": "postgres"
}
```

**Other editors**:

```bash
reylo lsp --dialect postgres
```

## URLs that run commands

Opening a `.sql` file never runs shell commands from `.reylo.yaml`. A `direct_url` containing `$(command)` runs only once you opt in:

**VS Code**, `settings.json`:

```json
{
  "reylo.allowUrlCommand": true
}
```

**Other editors**:

```bash
reylo lsp --allow-url-command
```
