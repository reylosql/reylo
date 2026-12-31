//! The modules `#[reylo::sql]` expands to, written to one file: `reylo generate:rust-sqlx` writes
//! every module to the file `--out` names, and a build script (`reylo_build::rust_sqlx()`) to one
//! file in Cargo's `OUT_DIR`. Each `.sql` file's module sits at the top of the file, named after the
//! file in snake_case, whatever directory it is in, so `get_user.sql` and `getUser.sql` are each
//! `get_user`, holding `Query`, `Row` and `run`; two files with one name fail the run, naming both.
//!
//! A file written beside the crate's sources checks, as the crate compiles, that each `.sql` file
//! still reads as the text its module was written from: an edited query fails the build until it is
//! generated again, with no database.
//!
//! Each Postgres enum type is declared once, in a module named after its schema in the file's
//! `enums` module (`enums::public::Mood`), the `public` schema's also at the top itself (`Mood`), and
//! each query's module names it as its own (`get_user::Mood`), so every query's value of it is one
//! type.

use crate::packages::{crate_options, package_dir, PackageOptions, TargetFeatures};
use reylo_engine::project::manifest::{self, cargo_metadata};
use crate::{analysis, files, Driver, SharedEnum};
use proc_macro2::{Span, TokenStream, TokenTree};
use quote::quote;
use reylo_engine_core::config::Project;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// Internal to the CLI, like the generator itself.
pub use crate::packages::options_for;
pub use crate::cache::{cacheable, forget_entry, matching, needs_recheck, newest_entry, rank, read_entry, write_entry};

/// The command that writes a driver's modules.
fn command(driver: Driver) -> &'static str {
    match driver {
        Driver::Sqlx => "reylo generate:rust-sqlx",
        Driver::TokioPostgres => "reylo generate:rust-tokio-postgres",
        Driver::Tiberius => "reylo generate:rust-tiberius",
        Driver::Clickhouse => "reylo generate:rust-clickhouse",
    }
}

/// The first line of every file the generator writes, which it looks for before it writes over one.
fn mark(driver: Driver) -> String {
    format!("// Written by `{}`", command(driver))
}

/// Whether the generator wrote `text`, for any driver, so that a crate can move from one to another.
fn ours(text: &str) -> bool {
    [Driver::Sqlx, Driver::TokioPostgres, Driver::Tiberius, Driver::Clickhouse].into_iter().any(|driver| text.starts_with(&mark(driver))) || OLD_MARKS.iter().any(|mark| text.starts_with(mark))
}

/// The headers earlier versions wrote, still accepted when writing over a file.
const OLD_MARKS: [&str; 2] = ["// Written by `reylo generate -g rust-sqlx`", "// Written by `reylo generate rust-sqlx`"];

/// The files to read and where to write their modules. Made by [`rust_sqlx`].
#[derive(Clone, Debug, Default)]
pub struct Generator {
    inputs: Vec<String>,
    out: Option<PathBuf>,
    url: Option<String>,
    build_script: bool,
    driver: Driver,
}

/// What stopped a generation: every message, one per line, each naming its file.
#[derive(Clone, PartialEq, Eq)]
pub struct Error {
    message: String,
    unreachable: bool,
}

impl Error {
    fn new(message: String) -> Error {
        Error { message, unreachable: false }
    }

    /// Whether a database gave no answer, and the cache held none, for a statement. Internal to the CLI.
    #[doc(hidden)]
    pub fn unreachable(&self) -> bool {
        self.unreachable
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// The message itself, so that a build script's `.unwrap()` prints it as written.
impl std::fmt::Debug for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

/// A file the generator wrote, and whether its text changed: one it would write as it already
/// reads is left alone, so that its time stays and Cargo compiles nothing again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Written {
    pub path: PathBuf,
    pub changed: bool,
}

/// The modules of sqlx queries, as `#[reylo::sql]` writes them.
pub fn rust_sqlx() -> Generator {
    Generator::default()
}

/// The modules of tokio-postgres queries, as `#[reylo::tokio_postgres::sql]` writes them.
pub fn rust_tokio_postgres() -> Generator {
    Generator { driver: Driver::TokioPostgres, ..Generator::default() }
}

/// The modules of tiberius queries, as `#[reylo::sql]` writes them.
pub fn rust_tiberius() -> Generator {
    Generator { driver: Driver::Tiberius, ..Generator::default() }
}

/// The modules of queries on the `clickhouse` crate, as `#[reylo::sql]` writes them.
pub fn rust_clickhouse() -> Generator {
    Generator { driver: Driver::Clickhouse, ..Generator::default() }
}

impl Generator {
    /// A `.sql` file, a directory searched for them, or a glob (`src/**/*.sql`), from the working
    /// directory, or from the crate's directory in a build script. With none, the crate's `src/`.
    pub fn input(mut self, path: impl Into<String>) -> Self {
        self.inputs.push(path.into());
        self
    }

    /// The one file every module is written to, which the command line must name. In a build script
    /// it is a name in `OUT_DIR`, `queries.rs` where none is given.
    pub fn out(mut self, file: impl Into<PathBuf>) -> Self {
        self.out = Some(file.into());
        self
    }

    /// The database to type the statements by, in place of the project's: `--url` on the command
    /// line. A relative SQLite path in it is read from the project's root, as the project's own is.
    pub fn url(mut self, url: impl Into<String>) -> Self {
        self.url = Some(url.into());
        self
    }

    /// For a build script: inputs read from the crate's directory, the one file written into
    /// `OUT_DIR`, and Cargo told which files to watch.
    pub fn in_build_script(mut self) -> Self {
        self.build_script = true;
        self
    }

    /// Reads every input, analyzes each statement and writes the modules: every file, or none
    /// where any statement fails, with every failure in the error. It runs on the engine's stack
    /// ([`reylo_engine_core::stack::host`]): a module is written from an analysis whose types are
    /// as deep as the statement nests, and a build script's main thread has 1 MiB of stack on
    /// Windows.
    pub fn run(self) -> Result<Vec<Written>, Error> {
        reylo_engine_core::stack::host(|| self.run_here())
    }

    fn run_here(self) -> Result<Vec<Written>, Error> {
        let base = if self.build_script {
            PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").map_err(|_| Error::new("CARGO_MANIFEST_DIR is not set: reylo_build runs in a build script".into()))?)
        } else {
            std::env::current_dir().map_err(|e| Error::new(format!("cannot read the working directory: {e}")))?
        };
        let out = match (&self.out, self.build_script) {
            (Some(out), _) => out.clone(),
            (None, true) => "queries.rs".into(),
            (None, false) => return Err(Error::new("name the file to write every module to, as --out src/queries.rs".into())),
        };
        let inputs = if !self.inputs.is_empty() {
            self.inputs.clone()
        } else if self.build_script {
            vec!["src".to_string()]
        } else {
            default_inputs(&base)?
        };
        let found = files::gather(&inputs, &base).map_err(|errors| Error::new(errors.join("\n")))?;
        let mut errors = Vec::new();

        // Every file's module is named first, so that two files of one name fail before any is analyzed.
        let mut named: BTreeMap<String, &PathBuf> = BTreeMap::new();
        for file in &found {
            let stem = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            match module_name(&stem) {
                None => errors.push(format!("{}: {stem:?} is no Rust module's name: name the file with letters, digits and underscores, starting with a letter, as get_user.sql", shown(&base, file))),
                Some(name) if name == ENUMS => errors.push(format!("{}: the module {ENUMS} holds the enum types: rename the file", shown(&base, file))),
                Some(name) => match named.get(&name) {
                    Some(other) => errors.push(format!("{} and {} are both the module {name}: rename one", shown(&base, other), shown(&base, file))),
                    None => {
                        named.insert(name, file);
                    }
                },
            }
        }
        if !errors.is_empty() {
            return Err(Error::new(errors.join("\n")));
        }

        let mut modules = Vec::new();
        let mut unreachable = false;
        let mut options = BTreeMap::new();
        let out = if self.build_script { out } else { files::normal(&base.join(out)) };
        let destination = (!self.build_script).then_some(out.as_path());
        for (name, file) in &named {
            match module(file, name, &shown(&base, file), &base, &mut options, destination, self.url.as_deref(), self.driver) {
                Ok(generated) => modules.push(Module { file: (*file).clone(), name: name.clone(), tokens: generated.tokens, shared: generated.shared }),
                Err(why) => {
                    unreachable |= why.unreachable;
                    errors.push(why.message);
                }
            }
        }
        if !errors.is_empty() {
            return Err(Error { message: errors.join("\n"), unreachable });
        }

        if self.build_script {
            let out_dir = PathBuf::from(std::env::var("OUT_DIR").map_err(|_| Error::new("OUT_DIR is not set: reylo_build runs in a build script".into()))?);
            let out = out_dir.join(out);
            let written = write(&out, &one_file(&modules, &inputs, &base, &out, true, self.driver)?)?;
            for input in &inputs {
                let dir = if files::is_glob(input) && !base.join(input).exists() { files::glob_root(input) } else { input.as_str() };
                println!("cargo:rerun-if-changed={}", base.join(dir).display());
            }
            for module in &modules {
                println!("cargo:rerun-if-changed={}", module.file.display());
            }
            let mut watched: Vec<PathBuf> = modules.iter().flat_map(|m| analysis::watched(project_dir(&m.file), &base)).collect();
            watched.extend(options.into_values().flat_map(|o| o.manifests));
            watched.sort();
            watched.dedup();
            for file in watched {
                println!("cargo:rerun-if-changed={}", file.display());
            }
            // Never watch DATABASE_URL itself: Cargo saves the value in its fingerprint.
            for name in analysis::BUILD_ENV {
                println!("cargo:rerun-if-env-changed={name}");
            }
            return Ok(vec![written]);
        }
        Ok(vec![write(&out, &one_file(&modules, &inputs, &base, &out, false, self.driver)?)?])
    }
}

/// The module that holds each schema's module of Postgres enum types, a name no query's module may take.
const ENUMS: &str = "enums";

/// A statement's module: its file, its name and its items, and the Postgres enum types it reads from
/// the file's schema modules.
struct Module {
    file: PathBuf,
    name: String,
    tokens: TokenStream,
    shared: Vec<SharedEnum>,
}

/// The `src/` of the crate the working directory is in, found from the nearest `Cargo.toml`, and
/// at a workspace's root, every member's.
fn default_inputs(cwd: &Path) -> Result<Vec<String>, Error> {
    let Some(manifest) = cwd.ancestors().map(|d| d.join("Cargo.toml")).find(|m| m.is_file()) else {
        return Err(Error::new("no Cargo.toml here or above: name the .sql files, the directories or a glob to read".into()));
    };
    let dir = manifest.parent().unwrap_or(cwd);
    if manifest::read(&manifest).is_some() {
        return Ok(vec![dir.join("src").to_string_lossy().into_owned()]);
    }
    let metadata = cargo_metadata(&manifest).ok_or_else(|| Error::new(format!("cannot read the members of the workspace {}: name the .sql files, the directories or a glob to read", manifest.display())))?;
    let members: Vec<String> = metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["manifest_path"].as_str())
        .map(|m| Path::new(m).parent().unwrap_or(dir).join("src"))
        .filter(|src| src.is_dir())
        .map(|src| src.to_string_lossy().into_owned())
        .collect();
    if members.is_empty() {
        return Err(Error::new(format!("no member of the workspace {} has a src/ directory", manifest.display())));
    }
    Ok(members)
}

/// One statement's module, or the messages that say why it cannot be written, each naming the
/// file, and the line and column where the engine places it. Its Postgres enum types are the file's
/// schema modules'.
fn module(file: &Path, name: &str, shown: &str, base: &Path, options: &mut BTreeMap<PathBuf, PackageOptions>, destination: Option<&Path>, url: Option<&str>, driver: Driver) -> Result<crate::Generated, analysis::Unanalyzed> {
    // A line ends in LF, as `check` reads it, so that one module is written from every checkout.
    let sql = std::fs::read_to_string(file).map_err(|e| format!("{shown}: cannot read it: {e}"))?.replace("\r\n", "\n");
    let project = analysis::project(project_dir(file), base).map_err(|message| format!("{shown}: {message}"))?;
    let (dialect, analysis) = analysis::analyze_in(&project, &sql, url).map_err(|why| analysis::Unanalyzed { message: format!("{shown}: {why}"), ..why })?;
    let package = package_dir(file);
    let analysis = analysis::sourced(&project, analysis, file, &package);
    if let Some(diagnostics) = analysis["diagnostics"].as_array().filter(|d| !d.is_empty()) {
        return Err(diagnostics.iter().map(|d| diagnostic(shown, &sql, d)).collect::<Vec<_>>().join("\n").into());
    }
    let options = options.entry(package.clone()).or_insert_with(|| crate_options(&package));
    // From a file that is committed, no path of this machine's.
    let from = destination.map_or_else(|| file.to_string_lossy().into_owned(), |out| relative(&package_dir(out), file));
    let written = destination.map_or_else(String::new, |out| relative(&package, out));
    let place = [crate::packages::package_name(&package), written, format!("{driver:?}"), relative(&package, file), sql.clone()];
    let queryable = crate::clauses::Queryable::new(name.to_string(), None, from, &place);
    options.for_target(&package, file, destination).module(dialect, driver, &analysis, &project.config, Some(queryable), true).map_err(|e| format!("{shown}: {e}").into())
}

/// A file's stem as a module's name: its words in snake_case, written raw where that is a keyword
/// of any edition, `gen` included, which syn reads as a name and Rust 2024 reserves. Words are ASCII
/// letters and digits, which `_`, `-`, `.` and spaces separate and a capital starts (`getUser` and
/// `get-user` are each `get_user`; `HTTPStatus` is `http_status`). A stem with any other character,
/// or whose name would start with a digit, has none.
pub fn module_name(stem: &str) -> Option<String> {
    let name = file_words(stem)?.join("_");
    if !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    crate::field_ident(&name, Span::call_site()).ok().map(|ident| ident.to_string())
}

/// The words of a file's stem, lowercase: ASCII letters and digits, split at `_`, `-`, `.` and
/// spaces, and before a capital that follows a lowercase letter or a digit, or that starts a word
/// after a run of capitals; none where the stem holds any other character or no word.
fn file_words(stem: &str) -> Option<Vec<String>> {
    if !stem.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ' ')) {
        return None;
    }
    let mut words = Vec::new();
    for part in stem.split(['_', '-', '.', ' ']).filter(|p| !p.is_empty()) {
        let chars: Vec<char> = part.chars().collect();
        let mut word = String::new();
        for (i, &c) in chars.iter().enumerate() {
            let prev = i.checked_sub(1).map(|j| chars[j]);
            let next = chars.get(i + 1).copied();
            let starts = c.is_ascii_uppercase() && prev.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit() || (p.is_ascii_uppercase() && next.is_some_and(|n| n.is_ascii_lowercase())));
            if starts && !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            word.push(c.to_ascii_lowercase());
        }
        words.push(word);
    }
    (!words.is_empty()).then_some(words)
}

/// `file:line:column: message`, the place the engine gives as a byte offset into the statement.
fn diagnostic(shown: &str, sql: &str, d: &Value) -> String {
    let message = d["message"].as_str().unwrap_or("the statement cannot be analyzed");
    let start = d["start"].as_u64().unwrap_or(0) as usize;
    // A byte order mark that opens the file is the encoding's, and no column an editor shows.
    let before = &sql[..start.min(sql.len())];
    let before = before.strip_prefix('\u{feff}').unwrap_or(before);
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    format!("{shown}:{line}:{column}: {message}")
}

/// The directory a `.sql` file's project is resolved from: its own, as `reylo analyze` and the type
/// check resolve it (a relative `REYLO_CONFIG` still reads from the working directory, `base`), so that a file under a folder's `.reylo.yaml`, or a nested `package.json` or
/// `go.mod`, reads that project's file and `.env` files.
fn project_dir(file: &Path) -> &Path {
    file.parent().unwrap_or(file)
}

/// One statement's module as `reylo analyze --format rust` prints it: the items its `.rs` file
/// would hold, without the check that reads its `.sql` file, which a module printed has no path to.
pub fn module_text(dialect: crate::Dialect, options: TargetFeatures, project: &Project, analysis: &Value) -> Result<String, String> {
    let generated = options.module(dialect, Driver::of(dialect).unwrap_or_default(), analysis, project, None, false)?;
    let mut file: syn::File = syn::parse2(generated.tokens).map_err(|e| format!("the generated module does not parse: {e}"))?;
    crate::readable::readable(&mut file);
    Ok(prettyplease::unparse(&file))
}

/// Every module in one file, at its top, then the `enums` module of each schema's enum types. A
/// build script's file needs no check that each `.sql` file reads as it did, since Cargo runs the
/// script again when one changes.
fn one_file(modules: &[Module], inputs: &[String], base: &Path, out: &Path, build_script: bool, driver: Driver) -> Result<String, Error> {
    // Each Postgres enum type once, in its schema's module.
    let mut schemas: BTreeMap<String, BTreeMap<String, &SharedEnum>> = BTreeMap::new();
    for shared in modules.iter().flat_map(|m| &m.shared) {
        let schema = schemas.entry(shared.schema.clone()).or_default();
        match schema.get(&shared.name) {
            Some(other) if other.qualified != shared.qualified => return Err(Error::new(format!("the enum types {} and {} would both be {ENUMS}::{}::{}: rename one in the database, or generate their queries into separate files", other.qualified, shared.qualified, shared.schema, shared.name))),
            // Queries of different projects read different databases, which can define one type two ways.
            Some(other) if other.tokens.to_string() != shared.tokens.to_string() => return Err(Error::new(format!("the enum type {} has different labels in the databases these queries read: generate each project's queries into its own file", shared.qualified))),
            _ => {
                schema.insert(shared.name.clone(), shared);
            }
        }
    }
    let mut items = Vec::new();
    for module in modules {
        let ident = syn::parse_str::<syn::Ident>(&module.name).map_err(|e| Error::new(e.to_string()))?;
        let tokens = enums_from_query(module.tokens.clone());
        let check = if build_script { None } else { Some(check(&module.file, &relative(out.parent().unwrap_or(Path::new("")), &module.file), driver)?) };
        // A field has its column's or its parameter's own name, `createdAt` too.
        items.push(quote!(#[allow(non_snake_case)] pub mod #ident { #check #tokens }));
    }
    let mut tokens = quote!(#(#items)*);
    if !schemas.is_empty() {
        let enums = syn::parse_str::<syn::Ident>(ENUMS).map_err(|e| Error::new(e.to_string()))?;
        let schema_modules = schemas
            .iter()
            .map(|(schema, enums)| {
                let ident = syn::parse_str::<syn::Ident>(schema).map_err(|e| Error::new(e.to_string()))?;
                let definitions = enums.values().map(|e| &e.tokens);
                Ok(quote!(#[doc = " The enum types of one database schema, which the queries' modules name."] #[allow(non_snake_case)] pub mod #ident { #(#definitions)* }))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let spread = schemas.contains_key("public").then(|| quote!(#[allow(unused_imports)] pub use self::#enums::public::*;));
        tokens = quote!(#tokens #[doc = " Each database schema's enum types, a module per schema."] pub mod #enums { #(#schema_modules)* } #spread);
    }
    // The inputs from the crate the file is written into, where its command is run again, so that
    // every checkout, wherever it ran the command, writes the same header; a build script's inputs
    // are read from the crate already, as given.
    // A glob that ends in a separator matches directories alone, so it keeps it.
    let package = package_dir(&files::normal(out));
    let from: Vec<String> = if build_script {
        inputs.to_vec()
    } else {
        inputs
            .iter()
            .map(|input| {
                let path = relative(&package, &files::normal(&base.join(input)));
                if input.ends_with(std::path::is_separator) && path != "." { format!("{path}/") } else { path }
            })
            .collect()
    };
    let header = format!("{} from {}: edit the queries and run it again, never this file.\n\n", mark(driver), from.join(", "));
    format_file(header, tokens)
}

/// `tokens`, a query's module, with the stand-in for the file's top, `__reylo_shared_root`, written
/// as the path to the file's `enums` module from it.
fn enums_from_query(tokens: TokenStream) -> TokenStream {
    let enums = syn::Ident::new(ENUMS, Span::call_site());
    tokens
        .into_iter()
        .flat_map(|tree| -> Vec<TokenTree> {
            match tree {
                TokenTree::Ident(ident) if ident == "__reylo_shared_root" => quote!(super::#enums).into_iter().collect(),
                TokenTree::Group(group) => {
                    let mut inner = proc_macro2::Group::new(group.delimiter(), enums_from_query(group.stream()));
                    inner.set_span(group.span());
                    vec![TokenTree::Group(inner)]
                }
                other => vec![other],
            }
        })
        .collect()
}

/// `const _: () = assert!(…)`: the crate fails to compile, saying why, once the `.sql` file at
/// `include` (from the generated file) no longer reads as the text it was written from.
fn check(file: &Path, include: &str, driver: Driver) -> Result<TokenStream, Error> {
    // Lines end in LF, whichever way the checkout writes them: `same_text` reads CRLF as LF.
    let sql = std::fs::read_to_string(file).map_err(|e| Error::new(format!("cannot read {}: {e}", file.display())))?.replace("\r\n", "\n");
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let message = format!("{name} changed after its module was written: run `{}` again", command(driver));
    Ok(quote! {
        const _: () = assert!(reylo::__private::same_text(include_str!(#include), #sql), #message);
    })
}

fn format_file(header: String, tokens: TokenStream) -> Result<String, Error> {
    let mut file: syn::File = syn::parse2(tokens).map_err(|e| Error::new(format!("the generated module does not parse: {e}")))?;
    crate::readable::readable(&mut file);
    Ok(header + &prettyplease::unparse(&file))
}

/// Writes `text` to `path` unless it already reads so; refuses to write over a file the generator
/// did not write.
fn write(path: &Path, text: &str) -> Result<Written, Error> {
    match std::fs::read_to_string(path) {
        Ok(old) if old == text => return Ok(Written { path: path.to_path_buf(), changed: false }),
        Ok(old) if !ours(&old) => return Err(Error::new(format!("{} exists and reylo generate did not write it: move it, or rename the .sql file", path.display()))),
        _ => {}
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| Error::new(format!("cannot make {}: {e}", dir.display())))?;
    }
    std::fs::write(path, text).map_err(|e| Error::new(format!("cannot write {}: {e}", path.display())))?;
    Ok(Written { path: path.to_path_buf(), changed: true })
}

/// The deepest directory every one of `dirs` is in.
fn common_dir<'a>(mut dirs: impl Iterator<Item = &'a Path>) -> PathBuf {
    let Some(first) = dirs.next() else { return PathBuf::new() };
    let mut common = first.to_path_buf();
    for dir in dirs {
        while !dir.starts_with(&common) {
            if !common.pop() {
                return PathBuf::new();
            }
        }
    }
    common
}

/// `to` from the directory `from`, with `/` between its parts, as `include_str!` reads it on
/// every system.
fn relative(from: &Path, to: &Path) -> String {
    let common = common_dir([from, to].into_iter());
    let ups = from.strip_prefix(&common).map_or(0, |rest| rest.components().count());
    let down = to.strip_prefix(&common).unwrap_or(to);
    let mut parts: Vec<String> = std::iter::repeat("..".to_string()).take(ups).collect();
    parts.extend(down.components().map(|c| c.as_os_str().to_string_lossy().into_owned()));
    if parts.is_empty() {
        ".".into()
    } else {
        parts.join("/")
    }
}

/// A path from the working directory, written with `/`, as the type check writes it.
fn shown(base: &Path, path: &Path) -> String {
    match path.strip_prefix(base) {
        Ok(rest) => rest.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"),
        Err(_) => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::{declared_features, options_from_package};
    use crate::{Dates, Enabled, Features};
    use reylo_engine_core::config::{Rust, RustCodecs, RustDates, RustDecimal};

    fn asking(codecs: RustCodecs) -> Project {
        Project { rust: Rust { codecs }, ..Default::default() }
    }

    fn picked(target: TargetFeatures) -> Features {
        target.known.features(target.known, &Project::default())
    }

    #[test]
    fn a_module_reads_the_enum_types_from_the_files_enums_module() {
        let tokens = quote!(pub use __reylo_shared_root::public::Mood as Mood;);
        assert_eq!(enums_from_query(tokens).to_string(), quote!(pub use super::enums::public::Mood as Mood;).to_string());
    }

    #[test]
    fn a_module_is_named_after_its_file_in_snake_case() {
        assert_eq!(module_name("get_user").as_deref(), Some("get_user"));
        assert_eq!(module_name("get-user").as_deref(), Some("get_user"));
        assert_eq!(module_name("getUser").as_deref(), Some("get_user"));
        assert_eq!(module_name("GetUser").as_deref(), Some("get_user"));
        assert_eq!(module_name("HTTPStatus").as_deref(), Some("http_status"));
        assert_eq!(module_name("user2Posts").as_deref(), Some("user2_posts"));
        assert_eq!(module_name("list users.v2").as_deref(), Some("list_users_v2"));
        assert_eq!(module_name("type").as_deref(), Some("r#type"));
        assert_eq!(module_name("Gen").as_deref(), Some("r#gen"));
        assert_eq!(module_name("1st"), None);
        assert_eq!(module_name("self"), None);
        assert_eq!(module_name("é"), None);
        assert_eq!(module_name("__"), None);
    }

    #[test]
    fn a_path_is_written_from_the_file_that_includes_it() {
        assert_eq!(relative(Path::new("/a/src"), Path::new("/a/src/queries/get.sql")), "queries/get.sql");
        assert_eq!(relative(Path::new("/a/src/out"), Path::new("/a/src/queries/get.sql")), "../queries/get.sql");
        assert_eq!(relative(Path::new("/a/src"), Path::new("/a/src")), ".");
    }

    #[test]
    fn the_common_directory_is_the_deepest_one_every_file_is_in() {
        let dirs = [Path::new("/a/src/q/users"), Path::new("/a/src/q/posts"), Path::new("/a/src/q")];
        assert_eq!(common_dir(dirs.into_iter()), PathBuf::from("/a/src/q"));
        assert_eq!(common_dir([Path::new("/a/src/q")].into_iter()), PathBuf::from("/a/src/q"));
    }

    #[test]
    fn the_header_names_the_inputs_from_the_crate_the_file_is_written_into() {
        let dir = std::env::temp_dir().join(format!("reylo-header-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "").unwrap();
        let header = |base: &Path, input: &str| one_file(&[], &[input.to_string()], base, &dir.join("src").join("queries.rs"), false, Driver::Sqlx).unwrap().lines().next().unwrap().to_string();
        let from = |inputs: &str| format!("{} from {inputs}: edit the queries and run it again, never this file.", mark(Driver::Sqlx));
        // Wherever the command ran, so that it runs again from the crate's directory.
        assert_eq!(header(&dir.join("src"), "queries"), from("src/queries"));
        assert_eq!(header(&dir, "src/queries"), from("src/queries"));
        assert_eq!(header(&dir, "."), from("."));
        assert_eq!(header(&dir.join("src"), "../src/queries/*/"), from("src/queries/*/"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_diagnostic_is_placed_by_line_and_column() {
        let sql = "select id\nfrom userz";
        let d = serde_json::json!({ "message": "relation \"userz\" does not exist", "start": 15 });
        assert_eq!(diagnostic("q/get.sql", sql, &d), "q/get.sql:2:6: relation \"userz\" does not exist");
    }

    #[test]
    fn a_file_it_did_not_write_is_left_alone() {
        let dir = std::env::temp_dir().join(format!("reylo-generate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("get_user.rs");
        std::fs::write(&path, "fn main() {}\n").unwrap();
        assert!(write(&path, &format!("{} from get_user.sql\n", mark(Driver::Sqlx))).unwrap_err().message.contains("reylo generate did not write it"));
        std::fs::remove_file(&path).unwrap();
        let text = format!("{} from get_user.sql\n", mark(Driver::Sqlx));
        assert_eq!(write(&path, &text).unwrap().changed, true);
        assert_eq!(write(&path, &text).unwrap().changed, false);
        // A file an earlier version wrote, under either of its headers, is still overwritten cleanly.
        for old in OLD_MARKS {
            std::fs::write(&path, format!("{old} from get_user.sql\n")).unwrap();
            assert_eq!(write(&path, &text).unwrap().changed, true);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn timestamp_query() -> Value {
        serde_json::json!({
            "columns": [{ "name": "at", "type": { "kind": "instant", "label": "timestamptz" }, "nullable": false }],
            "cardinality": "one", "params": [], "rewritten": { "sql": "select now() as at", "order": [] }
        })
    }

    #[test]
    fn jiff_takes_precedence_over_the_other_date_features() {
        let pkg = serde_json::json!({
            "dependencies": [{ "name": "reylo", "features": ["time", "chrono", "jiff"] }]
        });
        for building in [false, true] {
            let (features, _) = options_from_package(&pkg, building);
            let module = module_text(crate::Dialect::Postgres, features, &Project::default(), &timestamp_query()).unwrap();
            assert!(module.contains("jiff::Timestamp") && !module.contains("chrono::"), "{module}");
        }
    }

    #[test]
    fn the_project_picks_among_the_crates_the_features_turn_on() {
        let all = Enabled::named(&["time", "chrono", "jiff", "rust_decimal", "bigdecimal", "ipnetwork", "ipnet"]);
        for dates in [RustDates::Jiff, RustDates::Chrono, RustDates::Time] {
            let features = all.features(all, &asking(RustCodecs { dates: Some(dates), ..Default::default() }));
            assert_eq!((features.jiff, features.options.dates), match dates {
                RustDates::Jiff => (true, None),
                RustDates::Chrono => (false, Some(Dates::Chrono)),
                RustDates::Time => (false, Some(Dates::Time)),
            });
            // The families it leaves out keep their order.
            assert_eq!((features.options.decimals, features.options.networks), (Some(crate::Decimals::RustDecimal), Some(crate::Networks::IpNetwork)));
        }
        // A crate whose feature is off is never swapped for one that is on: the error names it.
        let target = TargetFeatures::resolved(Enabled::named(&["jiff", "rust_decimal"]));
        let chrono = asking(RustCodecs { dates: Some(RustDates::Chrono), decimal: Some(RustDecimal::BigDecimal), ..Default::default() });
        let e = module_text(crate::Dialect::Postgres, target, &chrono, &timestamp_query()).unwrap_err();
        assert_eq!(e, "at is a date or time, which the project file reads as chrono's (rust.codecs.dates): enable reylo's chrono feature");
    }

    #[test]
    fn an_unknown_target_only_blocks_modules_that_depend_on_it() {
        let app = serde_json::json!({ "features": ["postgres", "chrono"] });
        let mysql = serde_json::json!({ "target": "cfg(windows)", "features": ["mysql"] });
        let uuid = serde_json::json!({ "target": "cfg(unix)", "features": ["uuid"] });
        let dev = serde_json::json!({ "target": "cfg(windows)", "kind": "dev", "features": ["jiff"] });
        let (normal, _) = declared_features(&Value::Null, false, vec![&app, &mysql], None);
        assert!(normal.possible.is_none());
        let (normal, tests) = declared_features(&Value::Null, false, vec![&app, &mysql, &uuid, &dev], None);
        let render = |features| module_text(crate::Dialect::Postgres, features, &Project::default(), &timestamp_query());
        assert!(render(normal).unwrap().contains("chrono::DateTime"));
        assert!(render(tests).unwrap_err().contains("CARGO_BUILD_TARGET"));
        let (normal, _) = declared_features(&Value::Null, false, vec![&app, &dev], None);
        assert!(normal.possible.is_none());
    }

    #[test]
    fn generated_types_use_the_runtime_dependency_before_dev_or_build_features() {
        let mut pkg = serde_json::json!({
            "dependencies": [
                { "name": "reylo", "kind": "build", "features": ["jiff", "uuid"] },
                { "name": "reylo", "kind": "dev", "features": ["jiff"] },
                { "name": "reylo", "kind": null, "features": ["chrono"] }
            ]
        });
        for building in [false, true] {
            let (features, development) = options_from_package(&pkg, building);
            let (features, development) = (picked(features), picked(development));
            assert_eq!(features.options.dates, Some(Dates::Chrono));
            assert!(!features.jiff && !features.options.uuid);
            assert!(development.jiff && !development.options.uuid);
        }
        pkg["dependencies"].as_array_mut().unwrap().pop();
        for building in [false, true] {
            let (features, _) = options_from_package(&pkg, building);
            assert!(picked(features).jiff && !picked(features).options.uuid);
        }
    }

    #[test]
    fn only_development_targets_see_a_dev_dependency_date_feature() {
        let pkg = serde_json::json!({
            "dependencies": [
                { "name": "reylo", "kind": null, "features": ["postgres"] },
                { "name": "reylo", "kind": "dev", "features": ["chrono"] }
            ]
        });
        let root = Path::new("app");
        for building in [false, true] {
            let package = PackageOptions { features: options_from_package(&pkg, building), manifests: Vec::new() };
            let dates = |file: &Path, out: Option<&Path>| picked(package.for_target(root, file, out)).options.dates;
            assert_eq!(dates(Path::new("app/src/q.sql"), None), None);
            for folder in ["tests", "benches", "examples"] {
                let file = root.join(folder).join("q.sql");
                let out = root.join(folder).join("queries.rs");
                assert_eq!(dates(&file, None), Some(Dates::Chrono));
                assert_eq!(dates(Path::new("app/q.sql"), Some(&out)), Some(Dates::Chrono));
                assert_eq!(dates(&file, Some(Path::new("app/src/queries.rs"))), None);
            }
        }
    }

    #[test]
    fn standalone_crate_options_follows_default_features_transitively() {
        let pkg = serde_json::json!({
            "dependencies": [
                { "name": "reylo", "rename": "db_reylo", "features": ["mysql"] }
            ],
            "features": {
                "default": ["legacy"],
                "legacy": ["db_reylo?/sqlx_0_8", "db_reylo/chrono", "default"],
                "extra": ["db_reylo/uuid"]
            }
        });
        let opts = picked(options_from_package(&pkg, false).0).options;
        assert!(opts.sqlx_0_8);
        assert_eq!(opts.dates, Some(Dates::Chrono));
        assert!(!opts.uuid);
    }
}
