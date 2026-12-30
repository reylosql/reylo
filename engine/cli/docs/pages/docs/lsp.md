# LSP

> Configure Reylo's SQL language server (reylo lsp) in VS Code, Zed, Neovim, and Helix for diagnostics, hover types, completion, and go-to-definition.

Run `reylo lsp` in your editor for live database diagnostics, inferred types on hover, schema completion, and go-to-definition.

<video className="lsp-demo not-prose" controls muted playsInline preload="none" poster="/demo/reylo-lsp-first.webp" width={1344} height={756} aria-label="reylo lint prints a database error in a terminal, laid out like a tsc error; then, in an editor, hovering a table shows its schema, hovering a column shows its inferred type, and go-to-definition jumps to create table">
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

The VS Code and Zed extensions run your workspace's `node_modules/.bin/reylo`, or else the `reylo` on your `PATH`. In VS Code, set `reylo.path` to use another binary, and run **Reylo: Restart the language server** to restart it.

Each file finds its project and database from its own directory, as with `reylo analyze`. If a SQL edit leads to another project root or database URL, `reylo lsp` drops the previous database's schema, diagnostics, and inferred types, even if it can't reach the new one.

## Features

What you get as you edit a `.sql` file.

### Live diagnostics

Syntax errors update on every edit, from the dialect's grammar. Your live database's own errors appear after a 250 ms pause. Hover over a squiggle to read the SQLSTATE error:

<img className="dk-shot not-prose" src="/demo/lsp-diagnostics.webp" width={1180} height={600} alt="VS Code showing a red squiggle under u.emial with a hover popup reading column u.emial does not exist reylo(42703)" loading="lazy" />

To see the same errors in your terminal, run [`reylo lint`](https://reylo.dev/docs/linting) with `--watch`.

### Inferred types on hover

Hover over a column to see its database type and nullability, or over a table name to see its declared columns:

  <img className="dk-shot" src="/demo/lsp-hover-column.webp" width={1120} height={580} alt="VS Code hovering p.published_at to show posts.published_at timestamptz? and In this result: published_at: timestamptz?" loading="lazy" />
  <img className="dk-shot" src="/demo/lsp-hover-table.webp" width={1120} height={840} alt="VS Code hovering users to show the declared columns of the users table" loading="lazy" />

Hover over `select` to see the query's cardinality, parameters, and result columns.

### Schema completion

Type a table alias or a column prefix to complete table and column names, with their types from the live database:

<img className="dk-shot not-prose" src="/demo/lsp-completion.webp" width={1120} height={580} alt="VS Code completion popup after typing u. listing bio, created_at, email, id, and name with users.bio text?" loading="lazy" />

### Go to definition

Jump from any table or column to its `create table` in `reylo/`. Go to definition also works on aliases and parameters:

<img className="dk-shot not-prose" src="/demo/lsp-definition.webp" width={1360} height={880} alt="VS Code cursor landed on create table posts in schema.sql after jumping from a SQL query" loading="lazy" />

A locked table or an unreachable server doesn't block your edits. Analysis and schema reads run off the editor's message loop, on two workers each. Each project's jobs stay in order.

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
