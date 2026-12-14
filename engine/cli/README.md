# reylo-cli

The `reylo` binary for SQL type inference, code generation, and schema migrations:

```sh
cargo binstall reylo-cli
```

Common commands:

- `reylo generate -g rust-sqlx --out src/queries.rs` — generate typed sqlx modules from `.sql` files
- `reylo analyze src/queries` — inspect inferred types and diagnostics for `.sql` files
- `reylo db push` and `reylo migrate` — diff `schema.sql` and manage SQL migrations
- `reylo lint src/queries` — lint `.sql` files against your database schema

Other install methods and the full command reference are at [reylo.dev/docs/cli](https://reylo.dev/docs/cli).
