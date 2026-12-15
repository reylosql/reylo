# reylo-macros

Procedural macros for [`reylo`](https://crates.io/crates/reylo). Depend on `reylo` directly rather than adding this crate to `Cargo.toml`:

- `#[reylo::query("…")]` — compile-time typed queries on sqlx
- `#[reylo::reflect("…")]` — sync Rust enums with database enums and `CHECK` constraints
- `reylo::migrate!()` — embedded schema migrations

See the [Rust docs](https://reylo.dev/docs/rust) for setup and usage.
