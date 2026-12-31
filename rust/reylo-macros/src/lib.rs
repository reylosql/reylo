//! Procedural macros for `reylo`. Write one-shot queries inline with `reylo::query!("…", args)`, which shares its
//! analysis, offline cache and result shapes with the attribute `#[reylo::sql]`.
//!
//! The attribute `#[reylo::sql("… where id = :id")] pub mod get_user {}` analyzes the
//! statement with Reylo's engine at compile time and fills the module with:
//!
//! - `Params`, a struct of the statement's parameters, one field per `:name` (a text parameter a
//!   `&str`), whose `run(executor)` runs the statement on sqlx and returns what the cardinality
//!   says: `Row` for one row, `Option<Row>` for at most one, `Vec<Row>` for many, and the affected
//!   row count for a write that returns none, and `Query`, the same struct by another name, so a
//!   call reads `get_user::Query { id: 2 }.run(&pool)`;
//! - `Row`, one row, each field typed from the column's type descriptor (`spec/`): a nullable
//!   column `Option<T>`, an array whose elements may be NULL `Vec<Option<T>>`, a
//!   `json_build_object` a struct of its fields; none for a write that returns no rows;
//! - `SQL`, the statement, without the comment it is sent with;
//! - an enum per database enum the statement reads or binds, and a struct per JSON object it
//!   builds.
//!
//! Items the crate writes inside the module's braces are kept, so `impl Row { … }` can sit with the
//! query; the module sees the items of the one around it. Three of them stand in for generated
//! ones: `pub use crate::jobs::QueryJob as Row;` makes the crate's struct the row, and a
//! `pub struct Row { … }` or `pub struct Params { … }` with some of the fields gives those fields
//! the crate's types, as an enum of its own for a column of a database enum. A value a type cannot
//! hold is refused when it is read (`reylo::Exact`); where no Rust type holds a column's values,
//! the expansion fails at the statement and says how to cast it. A statement the database refuses
//! fails at its string with the database's error, and the file, line and column inside the string
//! it points at.
//!
//! `#[reylo::reflect("public.job_kind")]` on an enum of the crate's own checks its variants
//! against the database enum's values, or fills an empty one, and makes it a `reylo::Enum`.
//!
//! The run time is sqlx's: the query runs on the caller's sqlx pool, connection or transaction.
//! Postgres, SQLite and MySQL, whichever the URL's scheme names.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use reylo_engine::project::embedded;
use reylo_engine::project::manifest::{self, Driver};
use std::path::PathBuf;

#[cfg(feature = "query")]
mod list;
#[cfg(feature = "query")]
mod query;

/// An inline query: `reylo::query!("select name from users where id = $1", id).run(&pool)`.
/// Use positional placeholders (`$1` on Postgres, `?` on MySQL and SQLite, or `?1` on SQLite)
/// or named placeholders. Like `format!`, `:id` takes the local `id` or an explicit `id = user.id`.
/// Arguments move into the query; text parameters take `&str`. Each expansion defines its own
/// local row type. Use `#[reylo::sql]` for a named `Row` returned from a function.
#[cfg(feature = "query")]
#[proc_macro]
pub fn query(input: TokenStream) -> TokenStream {
    query::inline(input, None)
}

/// `reylo::query!`, run on sqlx: `reylo::sqlx::query!`.
#[cfg(all(feature = "query", feature = "sqlx"))]
#[proc_macro]
pub fn query_sqlx(input: TokenStream) -> TokenStream {
    query::inline(input, Some(reylo_build::Driver::Sqlx))
}

/// `#[reylo::sql]`, run on sqlx: `#[reylo::sqlx::sql]`.
#[cfg(all(feature = "query", feature = "sqlx"))]
#[proc_macro_attribute]
pub fn sql_sqlx(attr: TokenStream, item: TokenStream) -> TokenStream {
    query::module(attr, item, Some(reylo_build::Driver::Sqlx))
}

/// `reylo::query!`, run on tokio-postgres: `reylo::tokio_postgres::query!`.
#[cfg(all(feature = "query", feature = "tokio_postgres"))]
#[proc_macro]
pub fn query_tokio_postgres(input: TokenStream) -> TokenStream {
    query::inline(input, Some(reylo_build::Driver::TokioPostgres))
}

/// `#[reylo::sql]`, run on tokio-postgres: `#[reylo::tokio_postgres::sql]`.
#[cfg(all(feature = "query", feature = "tokio_postgres"))]
#[proc_macro_attribute]
pub fn sql_tokio_postgres(attr: TokenStream, item: TokenStream) -> TokenStream {
    query::module(attr, item, Some(reylo_build::Driver::TokioPostgres))
}

/// A statement, typed by the database at compile time: `#[reylo::sql("select …")] pub mod get_user {}`.
#[cfg(feature = "query")]
#[proc_macro_attribute]
pub fn sql(attr: TokenStream, item: TokenStream) -> TokenStream {
    query::module(attr, item, None)
}

/// What the `query!`, `filter!` and `order_by!` of a query's own module expand to.
#[cfg(feature = "query")]
#[doc(hidden)]
#[proc_macro]
pub fn list(input: TokenStream) -> TokenStream {
    list::expand(input)
}

/// The project's migrations, its lock and its `schema.sql`, compiled into the crate:
/// `reylo::migrate!().run(&pool)` runs `reylo migrate deploy` with them, and `.status(&pool)`
/// `reylo migrate status`. Each file is included as it stands at the build, so Cargo compiles the
/// crate again when one changes, the lock among them, which `reylo migrate dev` writes when it adds
/// a migration. Cargo watches no directory for a macro, so a file added where no lock lists the
/// migrations, or a lock or `schema.sql` made after the build, needs the build script line the
/// docs give (`cargo:rerun-if-changed=reylo/migrations`).
///
/// It runs on the driver the crate depends on, and on sqlx where it has several: on another of them by its
/// own name, as `reylo::tokio_postgres::migrate!()`.
#[proc_macro]
pub fn migrate(input: TokenStream) -> TokenStream {
    match migrates_on() {
        Ok((Driver::Sqlx, manifests)) => migrations(input, manifests, quote!(::reylo::migrate::Migrator)),
        Ok((Driver::TokioPostgres, manifests)) => migrations(input, manifests, quote!(::reylo::tokio_postgres::Migrator)),
        Ok((Driver::Tiberius, manifests)) => migrations(input, manifests, quote!(::reylo::tiberius::Migrator)),
        // Which Reylo Migrate runs none on.
        Ok((Driver::Clickhouse, _)) => unreachable!("no migrations run on the clickhouse crate"),
        Err(e) => e.to_compile_error().into(),
    }
}

/// The driver `reylo::migrate!()` runs on, and the manifests that say so.
fn migrates_on() -> syn::Result<(Driver, Vec<PathBuf>)> {
    let on = [(cfg!(feature = "sqlx"), Driver::Sqlx), (cfg!(feature = "tokio_postgres"), Driver::TokioPostgres), (cfg!(feature = "tiberius"), Driver::Tiberius)];
    let on: Vec<Driver> = on.into_iter().filter(|(on, _)| *on).map(|(_, driver)| driver).collect();
    if let [driver] = on[..] {
        return Ok((driver, Vec::new()));
    }
    // Cargo builds one `reylo` for every crate in the build, so this crate's own manifest says which is its.
    let krate = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let manifest = krate.join("Cargo.toml");
    let span = proc_macro2::Span::call_site();
    let metadata = manifest::cargo_metadata(&manifest);
    let drivers = metadata.as_ref().and_then(|metadata| Some(manifest::Drivers::of(manifest::package_in(metadata, &manifest)?)));
    let manifests = metadata.as_ref().map(|metadata| manifest::manifests(metadata, &manifest)).unwrap_or_default();
    match drivers.as_ref().and_then(|drivers| drivers.only(&krate, span.unwrap().local_file().as_deref(), &on)) {
        Some(driver) => Ok((driver, manifests)),
        None if on.contains(&Driver::Sqlx) && drivers.is_none_or(|drivers| drivers.may(Driver::Sqlx)) => Ok((Driver::Sqlx, manifests)),
        None => Err(syn::Error::new(span, "this crate has tokio-postgres and tiberius: name the one its migrations run on, reylo::tokio_postgres::migrate!() or reylo::tiberius::migrate!()")),
    }
}

/// `reylo::migrate!()`, run on tokio-postgres: `reylo::tokio_postgres::migrate!().run(&mut client)`.
#[cfg(feature = "tokio_postgres")]
#[proc_macro]
pub fn migrate_tokio_postgres(input: TokenStream) -> TokenStream {
    migrations(input, Vec::new(), quote!(::reylo::tokio_postgres::Migrator))
}

/// `reylo::migrate!()`, run on tiberius: `reylo::tiberius::migrate!().run(&mut client)`.
#[cfg(feature = "tiberius")]
#[proc_macro]
pub fn migrate_tiberius(input: TokenStream) -> TokenStream {
    migrations(input, Vec::new(), quote!(::reylo::tiberius::Migrator))
}

/// The crate's directory, and the folder of the source file that holds the code at `span`, its links
/// resolved: the crate's where the compiler names no file.
fn folder(span: proc_macro2::Span) -> syn::Result<(PathBuf, PathBuf)> {
    let krate = std::env::var("CARGO_MANIFEST_DIR").map(PathBuf::from).map_err(|_| syn::Error::new(span, "CARGO_MANIFEST_DIR is not set"))?;
    let folder = span.unwrap().local_file().and_then(|file| Some(file.canonicalize().ok()?.parent()?.to_path_buf()));
    Ok((krate.clone(), folder.unwrap_or(krate)))
}

/// Items that name each file to Cargo, as `include_str!` does, in functions nothing calls, whose text
/// rustc writes to no output: a manifest can name a private registry or hold a token in a git
/// dependency's URL, and a project file may hold more than the settings the macros read.
fn watched(files: impl IntoIterator<Item = PathBuf>) -> TokenStream2 {
    let files = files.into_iter().map(|path| path.to_string_lossy().into_owned());
    quote!(#(const _: fn() = || { let _ = ::core::include_bytes!(#files); };)*)
}

fn migrations(input: TokenStream, manifests: Vec<PathBuf>, migrator: TokenStream2) -> TokenStream {
    if !input.is_empty() {
        let input = TokenStream2::from(input);
        return syn::Error::new_spanned(input, "reylo's migrate!() takes nothing: it reads the migrations of the project's reylo/ directory, or of the one .reylo.yaml's `dir` names").to_compile_error().into();
    }
    embed(manifests, migrator).unwrap_or_else(|e| e.to_compile_error()).into()
}

fn embed(manifests: Vec<PathBuf>, migrator: TokenStream2) -> syn::Result<TokenStream2> {
    let span = proc_macro2::Span::call_site();
    let (krate, folder) = folder(span)?;
    let project = embedded::code_dir(&krate, &folder, &std::env::vars().collect());
    let (root, home) = embedded::home(&project).map_err(|e| syn::Error::new(span, e))?;
    // As messages show the project's paths, `reylo/migrations` on every platform.
    let shown = home.strip_prefix(&root).unwrap_or(&home).to_string_lossy().replace('\\', "/");
    let shown = if shown.is_empty() { ".".to_string() } else { shown };
    let dir = home.join("migrations");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Err(syn::Error::new(span, format!("there is no {}/migrations directory ({}): reylo migrate init makes one", shown, dir.display())));
    };
    let mut files: Vec<(String, PathBuf)> = entries.filter_map(Result::ok).map(|e| (e.file_name().to_string_lossy().into_owned(), e.path())).filter(|(name, _)| !name.starts_with('.')).collect();
    files.sort();
    // Each migration with its text; any other entry, a directory among them, by its name alone,
    // which deploy and status name as a stray, as they do on the command line.
    let files = files.iter().map(|(name, path)| {
        if name.ends_with(".sql") && path.is_file() {
            let path = path.to_string_lossy();
            quote!((#name, ::core::include_str!(#path)))
        } else {
            quote!((#name, ""))
        }
    });
    let included = |path: PathBuf| {
        if path.is_file() {
            let path = path.to_string_lossy().into_owned();
            quote!(::core::option::Option::Some(::core::include_str!(#path)))
        } else {
            quote!(::core::option::Option::None)
        }
    };
    if let Some(error) = embedded::old_lock(&home, &shown) {
        return Err(syn::Error::new(span, error));
    }
    let lock = included(home.join("reylo.lock"));
    // A schema the project file declares is held by the commands of development and CI, and a deploy
    // runs none of its commands.
    let schema = if embedded::declares_schema(&project, &home).map_err(|e| syn::Error::new(span, e))? {
        quote!(::core::option::Option::None)
    } else {
        included(home.join("schema.sql"))
    };
    // Compile in the exclusions alone: the project file can hold a database password.
    let (exclude, settings) = embedded::exclude(&project).map_err(|e| syn::Error::new(span, e))?;
    let read = watched(settings.into_iter().chain(manifests));
    Ok(quote!({
        #read
        #migrator::__new(#shown, &[#(#files),*], #lock, #schema, #exclude)
    }))
}

/// One of the crate's enums as a database enum: `#[reylo::reflect("public.job_kind")]` names a
/// Postgres enum type, and `#[reylo::reflect("events.kind")]` a column whose values a `CHECK`
/// constraint or a MySQL `ENUM` lists; the database says which. A name that is both is the type,
/// and the column is written with its schema (`public.events.kind`). The variants are the values'
/// names, as a query's module names them; an enum with none is given them all. It goes on an enum:
/// a struct would reflect a table's row, which it does not write.
#[cfg(feature = "query")]
#[proc_macro_attribute]
pub fn reflect(attr: TokenStream, item: TokenStream) -> TokenStream {
    query::reflect(attr, item)
}
