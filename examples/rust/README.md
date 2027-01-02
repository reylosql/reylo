# Reylo example: Rust

A Rust program that runs typed queries on Postgres through sqlx. The macro types each statement from the database as the crate compiles. It is the setup of [Usage with Rust](https://reylo.dev/docs/rust) in the docs.

## Run it

```sh
engine/build.sh --prepare     # at the repository root, once: fetches the SQLite source the macro's engine builds
cd examples/rust
createdb reylo_example        # any Postgres database you can drop tables in
cp .env.example .env          # DATABASE_URL=postgres://localhost:5432/reylo_example
psql reylo_example -f setup.sql
cargo run                     # runs src/main.rs
cargo test                    # 2 tests pass
```

Running `cargo run` prints ada, the post it creates, the admin's posts, and a search:

```text
ada (admin) joined 2026-10-20T21:35:33.898012Z
created #3 From main.rs
#1 Hello by ada
#2 Again by ada
#3 From main.rs by ada
1 titled like "again", the newest Again
```

Each run adds a post; `setup.sql` starts over. The test rolls its insert back.

Misspell a column in `src/queries.rs` and run `cargo check`: the error shows at that statement, with the line and column in it, such as `column "emial" does not exist (42703)`.

## How Reylo is wired in

- In `Cargo.toml`, `reylo` has the `jiff` feature, which reads `timestamptz` as `jiff::Timestamp`. Its defaults are Postgres, sqlx 0.9 and the macros.
- The `.env` file sets `DATABASE_URL`, which the macro reads as the crate compiles, and the app through `dotenvy`.
- In `src/queries.rs`, each `#[reylo::sql]` fills its module with a `Query`, whose fields are the statement's parameters, and a `Row`. The query `get_user` returns an `Option<Row>`, `list_posts` a `Vec<Row>`, and `create_post`, an insert with `returning`, the `Row` it wrote.
- The `search` function in `src/main.rs` filters, sorts and pages the `posts` query as it runs. The database checks each filter as the crate compiles.
- The analyses are kept in `reylo/.cache/`, so a build with the database unreachable uses the last ones.

## In your own project

- Install from crates.io instead of the path: `cargo add reylo --features jiff`.
- Leave out the empty `[workspace]`, which keeps this crate apart from the repository's own workspace.
- Commit `Cargo.lock`.
