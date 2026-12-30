//! The crates a package's own manifest turns on in its `reylo` dependency, which name the Rust types
//! its queries may use. `reylo generate:rust-sqlx` and a build script have no compiled `reylo` to ask,
//! and a macro's says too much: Cargo builds one `reylo-macros` for every crate in the build, with the
//! features of them all.

use crate::analysis::{version, Version};
use crate::{Enabled, Overrides};
use proc_macro2::Span;
use reylo_engine_core::config::RustCodecs;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

mod platform;

/// The crate a file belongs to: the nearest directory above it with a `Cargo.toml`, whose features
/// name the crates the modules may use.
pub(crate) fn package_dir(file: &Path) -> PathBuf {
    let parent = file.parent().unwrap_or(file);
    parent.ancestors().find(|d| d.join("Cargo.toml").is_file()).unwrap_or(parent).to_path_buf()
}

/// Both the package and its workspace can set the dependency's features. A change to either
/// must regenerate the modules even when the build script's own dependencies haven't changed.
#[derive(Default)]
pub struct PackageOptions {
    pub(crate) features: (TargetFeatures, TargetFeatures),
    pub(crate) manifests: Vec<PathBuf>,
}

// Cargo features add together, and each type has a fixed order of preference. When
// the target is unknown, every selection lies between the unconditional declarations
// and all declarations. Only a query whose module differs needs the actual target.
#[derive(Clone, Copy, Default)]
pub struct TargetFeatures {
    pub(crate) known: Enabled,
    pub(crate) possible: Option<Enabled>,
}

impl TargetFeatures {
    pub(crate) fn resolved(known: Enabled) -> Self {
        Self { known, possible: None }
    }

    /// A statement's module, in the crates its project's `rust.codecs` picks among those enabled.
    pub(crate) fn module(self, dialect: crate::Dialect, driver: crate::Driver, analysis: &Value, codecs: RustCodecs, shared: bool) -> Result<crate::Generated, String> {
        let render = |enabled: Enabled| enabled.features(enabled, codecs).on(driver).module(dialect, analysis, Span::call_site(), &Overrides::default(), shared).map_err(|e| e.to_string());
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
    pub(crate) fn for_target(&self, package: &Path, file: &Path, destination: Option<&Path>) -> TargetFeatures {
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
pub(crate) fn crate_options(package: &Path) -> PackageOptions {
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
    let Some(own) = package_in(&metadata, &manifest) else { return options };
    let building = std::env::var_os("TARGET").is_some() && std::env::var_os("CARGO_MANIFEST_DIR").is_some_and(|d| std::fs::canonicalize(d).ok() == std::fs::canonicalize(package).ok());
    options.features = options_from_package(own, building);
    options
}

pub(crate) fn options_from_package(own: &Value, building: bool) -> (TargetFeatures, TargetFeatures) {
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

pub(crate) fn declared_features(own: &Value, building: bool, mut reylo: Vec<&Value>, platform: Option<&platform::Target>) -> (TargetFeatures, TargetFeatures) {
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

/// Every feature the package's own features may forward to `reylo` (`fast = ["reylo/chrono"]`).
fn forwarded_features(own: &Value, reylo: &[&Value]) -> Enabled {
    let names: Vec<&str> = reylo.iter().map(|d| d["rename"].as_str().unwrap_or("reylo")).collect();
    let enabled = own["features"].as_object().into_iter().flatten().flat_map(|(_, enables)| enables.as_array().into_iter().flatten()).filter_map(Value::as_str);
    Enabled::named(&enabled.filter_map(|e| e.split_once('/')).filter(|(dep, _)| names.contains(&dep.trim_end_matches('?'))).map(|(_, name)| name).collect::<Vec<_>>())
}

fn dependency_features(own: &Value, building: bool, reylo: &[&Value]) -> Enabled {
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
    Enabled::named(&features)
}

/// The package at `manifest`, in its workspace's metadata.
fn package_in<'m>(metadata: &'m Value, manifest: &Path) -> Option<&'m Value> {
    let same = |a: &str| std::fs::canonicalize(a).ok() == std::fs::canonicalize(manifest).ok();
    metadata["packages"].as_array().into_iter().flatten().find(|p| p["manifest_path"].as_str().is_some_and(same))
}

/// How long to go without asking cargo again of a manifest it couldn't read.
const UNREAD_TTL: Duration = Duration::from_secs(10);

/// The crates a manifest turns on in `reylo`, and those it may: through one of the package's own
/// features, whose state no macro is told, or for some build targets.
#[derive(Clone, Copy, Default)]
struct Asked {
    known: Enabled,
    possible: Enabled,
}

impl Asked {
    /// The crates turned on, without a family whose crate one of those it may turn on would change: one
    /// the build has `on`, since what no crate in the build turned on, this one didn't.
    fn settled(self, on: Enabled) -> Enabled {
        self.known.settled(self.possible.and(on))
    }
}

/// What a package's own manifest says of the crates its macros use.
#[derive(Clone, Default)]
pub struct Own {
    normal: Asked,
    development: Asked,
    /// Of the build script's own code.
    build: Asked,
    /// The manifests that say so, the package's and its workspace's, for Cargo to watch: it doesn't count
    /// the features a package asks of a dependency among the package's own inputs.
    pub manifests: Vec<PathBuf>,
}

impl Own {
    /// Whether the package may turn on a date library itself for the code in `file`. One whose manifest
    /// cargo can't read may.
    pub fn dates(&self, package: &Path, file: Option<&Path>) -> bool {
        let asked: &[Asked] = if place(package, file).as_deref() == Some("build.rs") { &[self.build] } else { &[self.normal, self.development] };
        self.manifests.is_empty() || asked.iter().any(|asked| asked.known.or(asked.possible).dates())
    }

    /// The crates the manifest turns on for the code in `file`, in a build that has `on`. A family is left
    /// out where the manifest alone doesn't settle its crate ([`Asked::settled`]).
    pub fn features(&self, package: &Path, file: Option<&Path>, on: Enabled) -> Enabled {
        let (normal, development) = (self.normal.settled(on), self.development.settled(on));
        match place(package, file).as_deref() {
            Some("tests" | "benches" | "examples") => development,
            Some("build.rs") => self.build.settled(on),
            // A unit test in src/ may name a crate only the dev-dependencies turn on.
            _ => normal.filled(development),
        }
    }
}

/// The first part of `file`'s path in the package: `src`, `tests`, `build.rs`.
fn place(package: &Path, file: Option<&Path>) -> Option<String> {
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    real(file?).strip_prefix(real(package)).ok()?.iter().next()?.to_str().map(String::from)
}

/// What the manifest of the package at `package` says ([`Own`]), for a macro, whose own features are the
/// whole build's; nothing where cargo can't read it. Kept while the manifests that say so are as they were.
pub fn own(package: &Path) -> Own {
    static OWN: Mutex<Vec<(PathBuf, Instant, Vec<Version>, Own)>> = Mutex::new(Vec::new());
    let mut held = OWN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    held.retain(|(dir, at, was, own)| dir != package || if own.manifests.is_empty() { at.elapsed() < UNREAD_TTL } else { own.manifests.iter().map(|path| version(path)).eq(was.iter().copied()) });
    if let Some((_, _, _, own)) = held.iter().find(|(dir, _, _, _)| dir == package) {
        return own.clone();
    }
    // As they were before the read, so that one edited while cargo reads it is read again.
    let before: BTreeMap<PathBuf, Version> = package.ancestors().map(|dir| dir.join("Cargo.toml")).map(|path| { let was = version(&path); (path, was) }).collect();
    let own = read_own(&package.join("Cargo.toml")).unwrap_or_default();
    let versions = own.manifests.iter().map(|path| before.get(path).copied().unwrap_or_else(|| version(path))).collect();
    held.push((package.to_path_buf(), Instant::now(), versions, own.clone()));
    own
}

fn read_own(manifest: &Path) -> Option<Own> {
    let metadata = cargo_metadata(manifest)?;
    let own = asked_features(package_in(&metadata, manifest)?);
    let root = metadata["workspace_root"].as_str().map(|root| Path::new(root).join("Cargo.toml"));
    let mut manifests = vec![manifest.to_path_buf()];
    manifests.extend(root.filter(|root| root.canonicalize().ok() != manifest.canonicalize().ok()));
    Some(Own { manifests, ..own })
}

fn asked_features(own: &Value) -> Own {
    let (build, reylo): (Vec<&Value>, Vec<&Value>) = own["dependencies"].as_array().into_iter().flatten().filter(|d| d["name"] == "reylo").partition(|d| d["kind"] == "build");
    let asked = |reylo: Vec<&Value>| {
        let forwarded = forwarded_features(own, &reylo);
        // Without the platform, which cargo would have to be asked for beside the build it is running.
        let (normal, development) = declared_features(own, false, reylo, None);
        let asked = |target: TargetFeatures| Asked { known: target.known, possible: target.possible.unwrap_or_default().or(forwarded) };
        (asked(normal), asked(development))
    };
    let (normal, development) = asked(reylo);
    Own { normal, development, build: asked(build).0, manifests: Vec::new() }
}

/// `cargo metadata` of the workspace `manifest` is in, without its dependencies' own: the cargo
/// running a build script, else the one on the PATH.
pub(crate) fn cargo_metadata(manifest: &Path) -> Option<Value> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Dates, Decimals, Features, Networks};

    /// What a macro in `file` uses in a crate whose manifest is `own`, in a build whose crates turn on `build`.
    fn used_in(file: &str, own: &serde_json::Value, build: &[&str]) -> Features {
        let own = asked_features(own);
        let on = Enabled::named(build);
        on.features(own.features(Path::new("/app"), Some(&Path::new("/app").join(file)), on), RustCodecs::default())
    }

    fn used(own: &serde_json::Value, build: &[&str]) -> Features {
        used_in("src/main.rs", own, build)
    }

    fn package(features: &[&str], table: serde_json::Value) -> serde_json::Value {
        serde_json::json!({ "dependencies": [{ "name": "reylo", "kind": null, "features": features }], "features": table })
    }

    const ALL: &[&str] = &["jiff", "chrono", "time", "rust_decimal", "bigdecimal", "ipnetwork", "ipnet"];

    #[test]
    fn a_macros_types_are_its_own_crates_whatever_else_is_built() {
        let none = serde_json::json!({});
        let worker = ["postgres", "chrono", "bigdecimal", "ipnet"];
        for build in [&worker[..], ALL] {
            let used = used(&package(&worker, none.clone()), build);
            assert_eq!((used.jiff, used.options.dates, used.options.decimals, used.options.networks), (false, Some(Dates::Chrono), Some(Decimals::BigDecimal), Some(Networks::IpNet)), "{build:?}");
        }
        assert_eq!(used(&package(&["time"], none.clone()), ALL).options.dates, Some(Dates::Time));
        assert!(used(&package(&["jiff"], none.clone()), ALL).jiff);
        // A crate that turns on none of a family takes what the build has, as before.
        assert!(used(&package(&["postgres"], none), ALL).jiff);
        // No manifest to read, as outside Cargo.
        assert!(Enabled::named(ALL).features(Own::default().features(Path::new("/app"), None, Enabled::named(ALL)), RustCodecs::default()).jiff);
        // One crate of each family is nothing to settle, so no manifest is read.
        assert!(Enabled::named(ALL).ambiguous() && !Enabled::named(&["jiff", "bigdecimal", "ipnet", "uuid"]).ambiguous());
    }

    #[test]
    fn a_crate_that_asks_for_no_date_library_is_told_from_one_that_may() {
        let dates_in = |file: &str, own: &serde_json::Value| Own { manifests: vec!["Cargo.toml".into()], ..asked_features(own) }.dates(Path::new("/app"), Some(&Path::new("/app").join(file)));
        let dates = |own: serde_json::Value| dates_in("src/main.rs", &own);
        let none = serde_json::json!({});
        assert!(!dates(package(&["postgres", "rust_decimal"], none.clone())));
        assert!(dates(package(&["jiff"], none.clone())) && dates(package(&["time"], none)));
        assert!(dates(package(&["postgres"], serde_json::json!({ "modern": ["reylo/jiff"] }))));
        assert!(Own::default().dates(Path::new("/app"), None));
        // A build script's code is built with the build-dependencies, and no other code is.
        let build = |features: &[&str]| serde_json::json!({ "dependencies": [{ "name": "reylo", "kind": null, "features": ["postgres"] }, { "name": "reylo", "kind": "build", "features": features }] });
        assert!(dates_in("build.rs", &build(&["jiff"])) && !dates_in("src/main.rs", &build(&["jiff"])) && !dates_in("build.rs", &build(&["postgres"])));
        let jiff = Enabled::named(&["jiff", "uuid"]);
        assert!(jiff.needs_own(true) && !jiff.needs_own(false) && !Enabled::named(&["chrono"]).needs_own(true));
        // In a parameter's array, and in none of a statement's.
        assert!(crate::holds_duration(&serde_json::json!({ "params": [{ "type": { "kind": "array", "element": { "type": { "kind": "duration" } } } }] })));
        assert!(!crate::holds_duration(&serde_json::json!({ "columns": [{ "name": "duration", "type": { "kind": "integer" } }] })));
    }

    #[test]
    fn a_manifest_is_read_again_once_it_changes() {
        let dir = std::env::temp_dir().join(format!("reylo-build-manifest-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "").unwrap();
        let on = Enabled::named(ALL);
        for (library, dates) in [("chrono", Dates::Chrono), ("time", Dates::Time), ("chrono", Dates::Chrono)] {
            std::fs::write(dir.join("Cargo.toml"), format!("[package]\nname = \"kept\"\nversion = \"0.0.0\"\nedition = \"2021\"\n[dependencies]\nreylo = {{ version = \"0\", features = [\"{library}\"] }}\n")).unwrap();
            for _ in 0..2 {
                assert_eq!(on.features(own(&dir).features(&dir, None, on), RustCodecs::default()).options.dates, Some(dates), "{library}");
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_feature_of_the_crates_own_leaves_the_choice_to_the_build() {
        // `--features jiff` is not said to a macro: the build's features are all it has to go by.
        let optional = package(&["chrono"], serde_json::json!({ "jiff": ["reylo/jiff"] }));
        assert!(used(&optional, &["jiff", "chrono"]).jiff);
        assert_eq!(used(&optional, &["chrono"]).options.dates, Some(Dates::Chrono));
        // One no crate in the build turned on is off, so it unsettles nothing.
        let modern = package(&["time"], serde_json::json!({ "modern": ["reylo/jiff"] }));
        assert_eq!(used(&modern, &["time", "chrono"]).options.dates, Some(Dates::Time));
        assert!(used(&modern, ALL).jiff);
        // One that could not change the crate used leaves it settled, and so does a default one.
        assert!(used(&package(&["jiff"], serde_json::json!({ "legacy": ["reylo/chrono"] })), ALL).jiff);
        assert_eq!(used(&package(&["postgres"], serde_json::json!({ "default": ["db"], "db": ["reylo/chrono"] })), ALL).options.dates, Some(Dates::Chrono));
    }

    #[test]
    fn tests_use_the_dev_dependencies_crates_and_a_build_script_the_build_dependencies() {
        let dev = |normal: &[&str]| serde_json::json!({ "dependencies": [
            { "name": "reylo", "kind": null, "features": normal },
            { "name": "reylo", "kind": "dev", "features": ["chrono"] },
            { "name": "reylo", "kind": "build", "features": ["bigdecimal"] }
        ] });
        let time = dev(&["time"]);
        assert_eq!(used_in("src/lib.rs", &time, ALL).options.dates, Some(Dates::Time));
        assert_eq!(used_in("tests/dates.rs", &time, ALL).options.dates, Some(Dates::Chrono));
        // One that names no date library takes the build's.
        let build = used_in("build.rs", &time, ALL);
        assert_eq!((build.jiff, build.options.decimals), (true, Some(Decimals::BigDecimal)));
        // A unit test in src/, where only the dev-dependencies name a date library.
        assert_eq!(used_in("src/lib.rs", &dev(&["postgres"]), ALL).options.dates, Some(Dates::Chrono));
    }
}
