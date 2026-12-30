# reylo-macros

Procedural macros for [`reylo`](https://crates.io/crates/reylo). Depend on `reylo` directly rather than adding this crate to `Cargo.toml`:

- `reylo::sqlx::query!(…)` — inline compile-time typed queries on sqlx (positional or named placeholders)
- `#[reylo::sqlx::sql("…")]` — module attribute for named, reusable query types on sqlx (named `:name` parameters)
- `#[reylo::reflect("…")]` — sync Rust enums with database enums and `CHECK` constraints
- `reylo::migrate!()` — embedded schema migrations

See the [Rust docs](https://reylo.dev/docs/rust) for setup and usage.
