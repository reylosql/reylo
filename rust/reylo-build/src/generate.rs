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

use crate::{analysis, files, Dates, Decimals, Features, Networks, Options, Overrides, SharedEnum};
use proc_macro2::{Span, TokenStream, TokenTree};
use quote::quote;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

mod platform;

// Internal to the CLI, like the generator itself.
pub use crate::cache::{cacheable, forget_entry, matching, needs_recheck, newest_entry, rank, read_entry, write_entry};

/// The first line of every file the generator writes, which it looks for before it writes over one.
const MARK: &str = "// Written by `reylo generate:rust-sqlx`";
/// The headers earlier versions wrote, still accepted when writing over a file.
const OLD_MARKS: [&str; 2] = ["// Written by `reylo generate -g rust-sqlx`", "// Written by `reylo generate rust-sqlx`"];

/// The files to read and where to write their modules. Made by [`rust_sqlx`].
#[derive(Clone, Debug, Default)]
pub struct Generator {
    inputs: Vec<String>,
    out: Option<PathBuf>,
    url: Option<String>,
    build_script: bool,
}

/// What stopped a generation: every message, one per line, each naming its file.
#[derive(Clone, PartialEq, Eq)]
pub struct Error(String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The message itself, so that a build script's `.unwrap()` prints it as written.
impl std::fmt::Debug for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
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
            PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").map_err(|_| Error("CARGO_MANIFEST_DIR is not set: reylo_build runs in a build script".into()))?)
        } else {
            std::env::current_dir().map_err(|e| Error(format!("cannot read the working directory: {e}")))?
        };
        let out = match (&self.out, self.build_script) {
            (Some(out), _) => out.clone(),
            (None, true) => "queries.rs".into(),
            (None, false) => return Err(Error("name the file to write every module to, as --out src/queries.rs".into())),
        };
        let inputs = if !self.inputs.is_empty() {
            self.inputs.clone()
        } else if self.build_script {
            vec!["src".to_string()]
        } else {
            default_inputs(&base)?
        };
        let found = files::gather(&inputs, &base).map_err(|errors| Error(errors.join("\n")))?;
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
            return Err(Error(errors.join("\n")));
        }

        let mut modules = Vec::new();
        let mut options = BTreeMap::new();
        let out = if self.build_script { out } else { files::normal(&base.join(out)) };
        let destination = (!self.build_script).then_some(out.as_path());
        for (name, file) in &named {
            match module(file, &shown(&base, file), &base, &mut options, destination, self.url.as_deref()) {
                Ok(generated) => modules.push(Module { file: (*file).clone(), name: name.clone(), tokens: generated.tokens, shared: generated.shared }),
                Err(message) => errors.push(message),
            }
        }
        if !errors.is_empty() {
            return Err(Error(errors.join("\n")));
        }

        if self.build_script {
            let out_dir = PathBuf::from(std::env::var("OUT_DIR").map_err(|_| Error("OUT_DIR is not set: reylo_build runs in a build script".into()))?);
            let out = out_dir.join(out);
            let written = write(&out, &one_file(&modules, &inputs, &base, &out, true)?)?;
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
        Ok(vec![write(&out, &one_file(&modules, &inputs, &base, &out, false)?)?])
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
        return Err(Error("no Cargo.toml here or above: name the .sql files, the directories or a glob to read".into()));
    };
    let text = std::fs::read_to_string(&manifest).unwrap_or_default();
    let dir = manifest.parent().unwrap_or(cwd);
    if text.lines().any(|line| line.trim() == "[package]") {
        return Ok(vec![dir.join("src").to_string_lossy().into_owned()]);
    }
    let metadata = cargo_metadata(&manifest).ok_or_else(|| Error(format!("cannot read the members of the workspace {}: name the .sql files, the directories or a glob to read", manifest.display())))?;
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
        return Err(Error(format!("no member of the workspace {} has a src/ directory", manifest.display())));
    }
    Ok(members)
}

/// One statement's module, or the messages that say why it cannot be written, each naming the
/// file, and the line and column where the engine places it. Its Postgres enum types are the file's
/// schema modules'.
fn module(file: &Path, shown: &str, base: &Path, options: &mut BTreeMap<PathBuf, PackageOptions>, destination: Option<&Path>, url: Option<&str>) -> Result<crate::Generated, String> {
    let sql = std::fs::read_to_string(file).map_err(|e| format!("{shown}: cannot read it: {e}"))?;
    let (dialect, analysis) = analysis::analyze_on(project_dir(file), base, &sql, url).map_err(|message| format!("{shown}: {message}"))?;
    let package = package_dir(file);
    if let Some(diagnostics) = analysis["diagnostics"].as_array().filter(|d| !d.is_empty()) {
        return Err(diagnostics.iter().map(|d| diagnostic(shown, &sql, d)).collect::<Vec<_>>().join("\n"));
    }
    let options = options.entry(package.clone()).or_insert_with(|| crate_options(&package));
    options.for_target(&package, file, destination).module(dialect, &analysis, true).map_err(|e| format!("{shown}: {e}"))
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

/// The crate a file belongs to: the nearest directory above it with a `Cargo.toml`, whose features
/// name the crates the modules may use.
fn package_dir(file: &Path) -> PathBuf {
    let parent = file.parent().unwrap_or(file);
    parent.ancestors().find(|d| d.join("Cargo.toml").is_file()).unwrap_or(parent).to_path_buf()
}

/// Both the package and its workspace can set the dependency's features. A change to either
/// must regenerate the modules even when the build script's own dependencies haven't changed.
#[derive(Default)]
pub struct PackageOptions {
    features: (TargetFeatures, TargetFeatures),
    manifests: Vec<PathBuf>,
}

// Cargo features add together, and each type has a fixed order of preference. When
// the target is unknown, every selection lies between the unconditional declarations
// and all declarations. Only a query whose module differs needs the actual target.
#[derive(Clone, Copy, Default)]
pub struct TargetFeatures {
    known: Features,
    possible: Option<Features>,
}

impl TargetFeatures {
    fn resolved(known: Features) -> Self {
        Self { known, possible: None }
    }

    fn module(self, dialect: crate::Dialect, analysis: &Value, shared: bool) -> Result<crate::Generated, String> {
        let render = |features: Features| features.module(dialect, analysis, Span::call_site(), &Overrides::default(), shared).map_err(|e| e.to_string());
        let result = render(self.known);
        if let Some(possible) = self.possible {
            let same = match (&result, render(possible)) {
                (Ok(a), Ok(b)) => a.tokens.to_string() == b.tokens.to_string()
                    && a.shared.len() == b.shared.len()
                    && a.shared.iter().zip(&b.shared).all(|(a, b)| a.qualified == b.qualified && a.tokens.to_string() == b.tokens.to_string()),
                (Err(a), Err(b)) => a == &b,
                _ => false,
            };
            if !same {
                return Err("cannot determine the build target for platform-specific reylo dependencies offline: set CARGO_BUILD_TARGET to the target triple, or fetch the project's dependencies first".into());
            }
        }
        result
    }
}

impl PackageOptions {
    // A file generated under src/ is part of the application even if its SQL comes from
    // tests/. For OUT_DIR (build scripts) and analysis, only the SQL has a source path.
    fn for_target(&self, package: &Path, file: &Path, destination: Option<&Path>) -> TargetFeatures {
        let (normal, development) = self.features;
        let dev = |path: &Path| match path.strip_prefix(package).ok()?.iter().next()?.to_str()? {
            "tests" | "benches" | "examples" => Some(true),
            "src" => Some(false),
            _ => None,
        };
        if destination.and_then(dev).or_else(|| dev(file)) == Some(true) { development } else { normal }
    }
}

/// The crates the modules may name for dates and times, uuids, decimals, vectors, network and MAC
/// addresses and bit strings: the features
/// the crate turns on in its `reylo` dependency, as the macro reads them from its own. In the crate's
/// own build script, so are those its features turned on for this build forward to `reylo`
/// (`vector = ["reylo/pgvector"]`), as Cargo says through `CARGO_FEATURE_<NAME>`.
fn crate_options(package: &Path) -> PackageOptions {
    let manifest = package.join("Cargo.toml");
    let mut options = PackageOptions::default();
    if !manifest.is_file() {
        return options;
    }
    options.manifests.push(manifest.clone());
    let Some(metadata) = cargo_metadata(&manifest) else { return options };
    if let Some(root) = metadata["workspace_root"].as_str() {
        options.manifests.push(Path::new(root).join("Cargo.toml"));
    }
    let same = |a: &str| std::fs::canonicalize(a).ok() == std::fs::canonicalize(&manifest).ok();
    let Some(own) = metadata["packages"].as_array().into_iter().flatten().find(|p| p["manifest_path"].as_str().is_some_and(same)) else { return options };
    let building = std::env::var_os("TARGET").is_some() && std::env::var_os("CARGO_MANIFEST_DIR").is_some_and(|d| std::fs::canonicalize(d).ok() == std::fs::canonicalize(package).ok());
    options.features = options_from_package(own, building);
    options
}

fn options_from_package(own: &Value, building: bool) -> (TargetFeatures, TargetFeatures) {
    let reylo: Vec<&Value> = own["dependencies"].as_array().into_iter().flatten().filter(|d| d["name"] == "reylo" && d["kind"] != "build").collect();
    let mut platform = None;
    if reylo.iter().any(|d| d["target"].is_string()) {
        // Cargo itself knows the configured build target, including .cargo/config.toml.
        // Never write a lockfile or fetch anything just to generate a module.
        if !building {
            if let Some(normal) = platform::resolved(own, "normal") {
                let normal = TargetFeatures::resolved(normal);
                if !reylo.iter().any(|d| d["kind"] == "dev") {
                    return (normal, normal);
                }
                if let Some(dev) = platform::resolved(own, "normal,dev") {
                    let dev = TargetFeatures::resolved(dev);
                    return (if reylo.iter().all(|d| d["kind"] == "dev") { dev } else { normal }, dev);
                }
            }
        }
        platform = platform::Target::current(building);
    }
    declared_features(own, building, reylo, platform.as_ref())
}

fn declared_features(own: &Value, building: bool, mut reylo: Vec<&Value>, platform: Option<&platform::Target>) -> (TargetFeatures, TargetFeatures) {
    let select = |deps: &[&Value]| {
        if !deps.iter().any(|d| d["target"].is_string()) {
            return TargetFeatures::resolved(dependency_features(own, building, deps));
        }
        let active: Vec<_> = deps.iter().copied().filter(|d| d["target"].as_str().is_none_or(|t| platform.is_some_and(|p| p.matches(t)))).collect();
        let known = dependency_features(own, building, &active);
        let possible = platform.is_none().then(|| dependency_features(own, building, deps)).filter(|&all| all != known);
        TargetFeatures { known, possible }
    };
    let development = select(&reylo);
    let all = reylo.len();
    reylo.retain(|d| d["kind"].is_null());
    // If reylo itself is dev-only there are no application queries.
    let normal = if reylo.is_empty() || reylo.len() == all { development } else { select(&reylo) };
    (normal, development)
}

fn dependency_features(own: &Value, building: bool, reylo: &[&Value]) -> Features {
    let mut features: Vec<&str> = reylo.iter().flat_map(|d| d["features"].as_array().into_iter().flatten().filter_map(Value::as_str)).collect();
    let names: Vec<&str> = reylo.iter().map(|d| d["rename"].as_str().unwrap_or("reylo")).collect();
    if building {
        for (feature, enables) in own["features"].as_object().into_iter().flatten() {
            if std::env::var_os(format!("CARGO_FEATURE_{}", feature.to_uppercase().replace('-', "_"))).is_none() {
                continue;
            }
            for enabled in enables.as_array().into_iter().flatten().filter_map(Value::as_str) {
                let Some((dep, name)) = enabled.split_once('/') else { continue };
                if names.contains(&dep.trim_end_matches('?')) {
                    features.push(name);
                }
            }
        }
    } else if let Some(table) = own["features"].as_object() {
        // Outside a build script (`reylo generate:rust-sqlx`), Cargo's active feature env vars
        // are absent; follow the crate's `default` feature transitively so features forwarded from
        // `default` (such as `reylo/sqlx_0_8` or `reylo/chrono`) are seen too.
        let mut stack = vec!["default"];
        let mut seen = std::collections::HashSet::new();
        while let Some(feat) = stack.pop() {
            if !seen.insert(feat) {
                continue;
            }
            for enabled in table.get(feat).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
                if let Some((dep, name)) = enabled.split_once('/') {
                    if names.contains(&dep.trim_end_matches('?')) {
                        features.push(name);
                    }
                } else if table.contains_key(enabled) {
                    stack.push(enabled);
                }
            }
        }
    }
    selected_features(&features)
}

fn selected_features(features: &[&str]) -> Features {
    let has = |name: &str| features.contains(&name);
    let options = Options {
        dates: if has("chrono") {
            Some(Dates::Chrono)
        } else if has("time") {
            Some(Dates::Time)
        } else {
            None
        },
        uuid: has("uuid"),
        pgvector: has("pgvector"),
        // As sqlx's own macros prefer them, ipnetwork's type where both are on.
        networks: if has("ipnetwork") {
            Some(Networks::IpNetwork)
        } else if has("ipnet") {
            Some(Networks::IpNet)
        } else {
            None
        },
        mac_address: has("mac_address"),
        bit_vec: has("bit-vec"),
        sqlx_0_8: has("sqlx_0_8"),
        // The files `reylo generate:rust-sqlx` and a build script write run on sqlx.
        drivers: crate::Drivers::Sqlx,
        decimals: if has("rust_decimal") {
            Some(Decimals::RustDecimal)
        } else if has("bigdecimal") {
            Some(Decimals::BigDecimal)
        } else {
            None
        },
    };
    Features { options, jiff: has("jiff") }
}

/// `cargo metadata` of the workspace `manifest` is in, without its dependencies' own: the cargo
/// running a build script, else the one on the PATH.
fn cargo_metadata(manifest: &Path) -> Option<Value> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = std::process::Command::new(cargo).args(["metadata", "--no-deps", "--format-version", "1", "--offline", "--manifest-path"]).arg(manifest).stderr(std::process::Stdio::null()).output().ok()?;
    output.status.success().then(|| serde_json::from_slice(&output.stdout).ok()).flatten()
}

/// The crates a module may name, for a `.sql` file in `dir`: the features of the nearest crate's
/// `reylo` dependency, or none where `dir` is in no crate or cargo cannot read it. Each crate's are
/// read once, into `read`.
pub fn options_for(dir: &Path, read: &mut BTreeMap<PathBuf, PackageOptions>) -> TargetFeatures {
    let Some(package) = dir.ancestors().find(|d| d.join("Cargo.toml").is_file()) else { return TargetFeatures::default() };
    read.entry(package.to_path_buf()).or_insert_with(|| crate_options(package)).for_target(package, dir, None)
}

/// One statement's module as `reylo analyze --format rust` prints it: the items its `.rs` file
/// would hold, without the check that reads its `.sql` file, which a module printed has no path to.
pub fn module_text(dialect: crate::Dialect, options: TargetFeatures, analysis: &Value) -> Result<String, String> {
    let generated = options.module(dialect, analysis, false)?;
    let mut file: syn::File = syn::parse2(generated.tokens).map_err(|e| format!("the generated module does not parse: {e}"))?;
    crate::readable::readable(&mut file);
    Ok(prettyplease::unparse(&file))
}

/// Every module in one file, at its top, then the `enums` module of each schema's enum types. A
/// build script's file needs no check that each `.sql` file reads as it did, since Cargo runs the
/// script again when one changes.
fn one_file(modules: &[Module], inputs: &[String], base: &Path, out: &Path, build_script: bool) -> Result<String, Error> {
    // Each Postgres enum type once, in its schema's module.
    let mut schemas: BTreeMap<String, BTreeMap<String, &SharedEnum>> = BTreeMap::new();
    for shared in modules.iter().flat_map(|m| &m.shared) {
        let schema = schemas.entry(shared.schema.clone()).or_default();
        match schema.get(&shared.name) {
            Some(other) if other.qualified != shared.qualified => return Err(Error(format!("the enum types {} and {} would both be {ENUMS}::{}::{}: rename one in the database, or generate their queries into separate files", other.qualified, shared.qualified, shared.schema, shared.name))),
            // Queries of different projects read different databases, which can define one type two ways.
            Some(other) if other.tokens.to_string() != shared.tokens.to_string() => return Err(Error(format!("the enum type {} has different labels in the databases these queries read: generate each project's queries into its own file", shared.qualified))),
            _ => {
                schema.insert(shared.name.clone(), shared);
            }
        }
    }
    let mut items = Vec::new();
    for module in modules {
        let ident = syn::parse_str::<syn::Ident>(&module.name).map_err(|e| Error(e.to_string()))?;
        let tokens = enums_from_query(module.tokens.clone());
        let check = if build_script { None } else { Some(check(&module.file, &relative(out.parent().unwrap_or(Path::new("")), &module.file))?) };
        items.push(quote!(pub mod #ident { #check #tokens }));
    }
    let mut tokens = quote!(#(#items)*);
    if !schemas.is_empty() {
        let enums = syn::parse_str::<syn::Ident>(ENUMS).map_err(|e| Error(e.to_string()))?;
        let schema_modules = schemas
            .iter()
            .map(|(schema, enums)| {
                let ident = syn::parse_str::<syn::Ident>(schema).map_err(|e| Error(e.to_string()))?;
                let definitions = enums.values().map(|e| &e.tokens);
                Ok(quote!(#[doc = " The enum types of one database schema, which the queries' modules name."] pub mod #ident { #(#definitions)* }))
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
    let header = format!("{MARK} from {}: edit the queries and run it again, never this file.\n\n", from.join(", "));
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
fn check(file: &Path, include: &str) -> Result<TokenStream, Error> {
    // Lines end in LF, whichever way the checkout writes them: `same_text` reads CRLF as LF.
    let sql = std::fs::read_to_string(file).map_err(|e| Error(format!("cannot read {}: {e}", file.display())))?.replace("\r\n", "\n");
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let message = format!("{name} changed after its module was written: run `reylo generate:rust-sqlx` again");
    Ok(quote! {
        const _: () = assert!(reylo::__private::same_text(include_str!(#include), #sql), #message);
    })
}

fn format_file(header: String, tokens: TokenStream) -> Result<String, Error> {
    let mut file: syn::File = syn::parse2(tokens).map_err(|e| Error(format!("the generated module does not parse: {e}")))?;
    crate::readable::readable(&mut file);
    Ok(header + &prettyplease::unparse(&file))
}

/// Writes `text` to `path` unless it already reads so; refuses to write over a file the generator
/// did not write.
fn write(path: &Path, text: &str) -> Result<Written, Error> {
    match std::fs::read_to_string(path) {
        Ok(old) if old == text => return Ok(Written { path: path.to_path_buf(), changed: false }),
        Ok(old) if !old.starts_with(MARK) && !OLD_MARKS.iter().any(|mark| old.starts_with(mark)) => return Err(Error(format!("{} exists and reylo generate did not write it: move it, or rename the .sql file", path.display()))),
        _ => {}
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| Error(format!("cannot make {}: {e}", dir.display())))?;
    }
    std::fs::write(path, text).map_err(|e| Error(format!("cannot write {}: {e}", path.display())))?;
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
        let header = |base: &Path, input: &str| one_file(&[], &[input.to_string()], base, &dir.join("src").join("queries.rs"), false).unwrap().lines().next().unwrap().to_string();
        let from = |inputs: &str| format!("{MARK} from {inputs}: edit the queries and run it again, never this file.");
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
        assert!(write(&path, &format!("{MARK} from get_user.sql\n")).unwrap_err().0.contains("reylo generate did not write it"));
        std::fs::remove_file(&path).unwrap();
        let text = format!("{MARK} from get_user.sql\n");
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
            let module = module_text(crate::Dialect::Postgres, features, &timestamp_query()).unwrap();
            assert!(module.contains("jiff::Timestamp") && !module.contains("chrono::"), "{module}");
        }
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
        let render = |features| module_text(crate::Dialect::Postgres, features, &timestamp_query());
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
            let (features, development) = (features.known, development.known);
            assert_eq!(features.options.dates, Some(Dates::Chrono));
            assert!(!features.jiff && !features.options.uuid);
            assert!(development.jiff && !development.options.uuid);
        }
        pkg["dependencies"].as_array_mut().unwrap().pop();
        for building in [false, true] {
            let (features, _) = options_from_package(&pkg, building);
            assert!(features.known.jiff && !features.known.options.uuid);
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
            let dates = |file: &Path, out: Option<&Path>| package.for_target(root, file, out).known.options.dates;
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
        let opts = options_from_package(&pkg, false).0.known.options;
        assert!(opts.sqlx_0_8);
        assert_eq!(opts.dates, Some(Dates::Chrono));
        assert!(!opts.uuid);
    }
}
