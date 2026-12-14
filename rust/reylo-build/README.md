# reylo-build

Build-script codegen for [`reylo`](https://crates.io/crates/reylo), compiling `.sql` files into typed sqlx modules in Cargo's `OUT_DIR`. Add `reylo` as a dependency and `reylo-build` as a build dependency (matching database features such as `mysql` or `sqlite` on both crates):

```toml
[dependencies]
reylo = "0.11" # Postgres (default); or features = ["mysql"] / ["sqlite"]

[build-dependencies]
reylo-build = "0.11" # Postgres (default); or features = ["mysql"] / ["sqlite"]
```

Generate the module file from `build.rs`:

```rust
fn main() {
    reylo_build::rust_sqlx()
        .input("src/queries")
        .out("queries.rs")
        .run();
}
```

Include it in your crate:

```rust
mod queries {
    include!(concat!(env!("OUT_DIR"), "/queries.rs"));
}
```

See the [Rust build-script docs](https://reylo.dev/docs/rust#build-scripts) for options and feature configuration.
