//! The modules `reylo generate:rust-sqlx` writes, written by a build script instead. Each input is
//! read from the crate's directory, `src/` where none is given, and every module goes into the one
//! file in Cargo's `OUT_DIR`, each named after its `.sql` file. Cargo runs the script again
//! when a `.sql` file, the project file, a `.env` file or the project's migrations change.
//!
//! A statement that cannot be typed fails the build with one of Cargo's own errors, at its file,
//! line and column, and no file is written:
//!
//! ```text
//! error: app@0.1.0: src/queries/get_user.sql:1:12: column "nme" does not exist (42703)
//! error: build script logged errors
//! ```

use crate::generate::Generator;
use std::path::PathBuf;

/// The modules of sqlx queries, as `#[reylo::sql]` writes them, for a build script:
///
/// ```no_run
/// // build.rs
/// fn main() {
///     reylo_build::rust_sqlx().input("src/queries").out("queries.rs").run();
/// }
/// ```
pub fn rust_sqlx() -> RustSqlx {
    RustSqlx(crate::generate::rust_sqlx().in_build_script())
}

/// The modules of tokio-postgres queries, as `#[reylo::tokio_postgres::sql]` writes them, for a build script:
///
/// ```no_run
/// // build.rs
/// fn main() {
///     reylo_build::rust_tokio_postgres().input("src/queries").out("queries.rs").run();
/// }
/// ```
pub fn rust_tokio_postgres() -> RustTokioPostgres {
    RustTokioPostgres(crate::generate::rust_tokio_postgres().in_build_script())
}

/// The modules of tiberius queries, as `#[reylo::tiberius::sql]` writes them, for a build script:
///
/// ```no_run
/// // build.rs
/// fn main() {
///     reylo_build::rust_tiberius().input("src/queries").out("queries.rs").run();
/// }
/// ```
pub fn rust_tiberius() -> RustTiberius {
    RustTiberius(crate::generate::rust_tiberius().in_build_script())
}

/// The modules of queries on the `clickhouse` crate, as `#[reylo::clickhouse::sql]` writes them, for a build script:
///
/// ```no_run
/// // build.rs
/// fn main() {
///     reylo_build::rust_clickhouse().input("src/queries").out("queries.rs").run();
/// }
/// ```
pub fn rust_clickhouse() -> RustClickhouse {
    RustClickhouse(crate::generate::rust_clickhouse().in_build_script())
}

macro_rules! build_script {
    ($name:ident, $made_by:literal) => {
        /// The `.sql` files a build script reads and the file it writes. Made by
        #[doc = $made_by]
        #[derive(Clone, Debug)]
        pub struct $name(Generator);

        impl $name {
            /// A `.sql` file, a directory searched for them, or a glob (`src/**/*.sql`), from the crate's
            /// directory. With none, the crate's `src/`.
            pub fn input(self, path: impl Into<String>) -> Self {
                Self(self.0.input(path))
            }

            /// The file in `OUT_DIR` every module is written to, `queries.rs` where none is given.
            pub fn out(self, file: impl Into<PathBuf>) -> Self {
                Self(self.0.out(file))
            }

            /// Writes the modules, or, where any statement fails, writes none and fails the build with each
            /// failure as a Cargo error (`cargo::error`), which Cargo shows as it shows its own.
            pub fn run(self) {
                if let Err(error) = self.0.run() {
                    for line in error.to_string().lines() {
                        println!("cargo::error={line}");
                    }
                }
            }
        }
    };
}
build_script!(RustSqlx, "[`rust_sqlx`].");
build_script!(RustTokioPostgres, "[`rust_tokio_postgres`].");
build_script!(RustTiberius, "[`rust_tiberius`].");
build_script!(RustClickhouse, "[`rust_clickhouse`].");
