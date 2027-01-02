# reylo-build

Build-script codegen for [`reylo`](https://crates.io/crates/reylo), compiling `.sql` files into typed sqlx or tokio-postgres modules in Cargo's `OUT_DIR`:

```toml
[dependencies]
reylo = "0.13" # Postgres (default); or features = ["mysql"] / ["sqlite"]

[build-dependencies]
reylo-build = "0.13" # Postgres (default); or features = ["mysql"] / ["sqlite"]
```

Match database features such as `mysql` or `sqlite` on both crates.

Generate the module file from `build.rs`:

```rust
fn main() {
    reylo_build::rust_sqlx()
        .input("src/queries")
        .out("queries.rs")
        .run();
}
```

For [tokio-postgres](https://reylo.dev/docs/rust#tokio-postgres), call `reylo_build::rust_tokio_postgres()` instead.

Include it in your crate:

```rust
mod queries {
    include!(concat!(env!("OUT_DIR"), "/queries.rs"));
}
```

See the [Rust build-script docs](https://reylo.dev/docs/rust#build-scripts) for options and feature configuration.
