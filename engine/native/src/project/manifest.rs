//! A Rust crate's own manifest, as Cargo reads it: what it turns on in `reylo`, which Cargo builds once for every
//! crate of a build, with the features of them all.

use serde_json::Value;
use std::path::{Path, PathBuf};

/// `cargo metadata` of the workspace `manifest` is in, without its dependencies' own: the cargo
/// running a build script, else the one on the PATH.
pub fn cargo_metadata(manifest: &Path) -> Option<Value> {
    metadata(manifest).or_else(|| outside(manifest))
}

/// The metadata of a package that lies in a workspace's directory and is no member of it, such as a vendored one, which
/// Cargo builds and refuses to describe there: read through a link from a directory with no workspace above it.
#[cfg(unix)]
fn outside(manifest: &Path) -> Option<Value> {
    use std::hash::{Hash, Hasher};
    let package = manifest.parent()?.canonicalize().ok()?;
    let mut name = std::hash::DefaultHasher::new();
    (&package, std::process::id(), std::thread::current().id()).hash(&mut name);
    let link = std::env::temp_dir().join(format!("reylo-package-{:016x}", name.finish()));
    std::os::unix::fs::symlink(&package, &link).ok()?;
    let read = metadata(&link.join("Cargo.toml"));
    let _ = std::fs::remove_file(&link);
    // By its own path, since the link is gone.
    serde_json::from_str(&read?.to_string().replace(link.to_str()?, package.to_str()?)).ok()
}

#[cfg(not(unix))]
fn outside(_: &Path) -> Option<Value> {
    None
}

fn metadata(manifest: &Path) -> Option<Value> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = std::process::Command::new(cargo).args(["metadata", "--no-deps", "--format-version", "1", "--offline", "--manifest-path"]).arg(manifest).stderr(std::process::Stdio::null()).output().ok()?;
    output.status.success().then(|| serde_json::from_slice(&output.stdout).ok()).flatten()
}

/// The package at `manifest`, in its workspace's metadata.
pub fn package_in<'m>(metadata: &'m Value, manifest: &Path) -> Option<&'m Value> {
    let same = |a: &str| std::fs::canonicalize(a).ok() == std::fs::canonicalize(manifest).ok();
    metadata["packages"].as_array().into_iter().flatten().find(|p| p["manifest_path"].as_str().is_some_and(same))
}

/// The manifests that say what the package at `manifest` depends on: its own, and its workspace's.
pub fn manifests(metadata: &Value, manifest: &Path) -> Vec<PathBuf> {
    let root = metadata["workspace_root"].as_str().map(|root| Path::new(root).join("Cargo.toml"));
    let root = root.filter(|root| root.is_file() && root.canonicalize().ok() != manifest.canonicalize().ok());
    std::iter::once(manifest.to_path_buf()).chain(root).collect()
}

/// The features the package `own` turns on in its dependencies `reylo`. In its build script those its features
/// turned on for this build forward too, as Cargo says through `CARGO_FEATURE_<NAME>`, and elsewhere those its
/// `default` feature does.
pub fn features<'v>(own: &'v Value, building: bool, reylo: &[&'v Value]) -> Vec<&'v str> {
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
    features
}

/// Every feature the package's own features may forward to `reylo` (`fast = ["reylo/chrono"]`).
pub fn forwarded<'v>(own: &'v Value, reylo: &[&Value]) -> Vec<&'v str> {
    let names: Vec<&str> = reylo.iter().map(|d| d["rename"].as_str().unwrap_or("reylo")).collect();
    let enabled = own["features"].as_object().into_iter().flatten().flat_map(|(_, enables)| enables.as_array().into_iter().flatten()).filter_map(Value::as_str);
    enabled.filter_map(|e| e.split_once('/')).filter(|(dep, _)| names.contains(&dep.trim_end_matches('?'))).map(|(_, name)| name).collect()
}

/// Which of the package's targets `file` is in, by the first part of its path there: `src`, `tests`, `build.rs`. As one
/// may be anywhere, Cargo's own word goes first: it names a build script's crate, and gives a test and a bench a
/// directory for their files.
pub fn place(package: &Path, file: Option<&Path>) -> Option<String> {
    if std::env::var("CARGO_CRATE_NAME").is_ok_and(|name| name.starts_with("build_script_")) {
        return Some("build.rs".into());
    }
    if std::env::var_os("CARGO_TARGET_TMPDIR").is_some() {
        return Some("tests".into());
    }
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    real(file?).strip_prefix(real(package)).ok()?.iter().next()?.to_str().map(String::from)
}

/// A driver Reylo's queries run on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Driver {
    Sqlx,
    TokioPostgres,
    Tiberius,
    Clickhouse,
}

impl Driver {
    /// Its features in `reylo`.
    fn features(self) -> &'static [&'static str] {
        match self {
            Driver::Sqlx => &["sqlx_0_9", "sqlx_0_8"],
            Driver::TokioPostgres => &["tokio_postgres_0_7"],
            Driver::Tiberius => &["tiberius_0_13"],
            Driver::Clickhouse => &["clickhouse_0_15"],
        }
    }
}

/// How a package's dependencies ask for a driver.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Asks {
    No,
    /// By `reylo`'s default features alone, which a package leaves on without a thought of sqlx.
    ByDefault,
    /// Through a feature of the package's own, which nothing says is on, or on some build targets.
    Maybe,
    Yes,
}

/// The dependencies on `reylo` of a package's code, of its tests, benches and examples, and of its build script,
/// and what each asks for.
#[derive(Clone, Default, Debug)]
pub struct Drivers {
    code: Vec<(Driver, Asks)>,
    development: Vec<(Driver, Asks)>,
    build: Vec<(Driver, Asks)>,
}

impl Drivers {
    /// What the package `own` asks for, as `cargo metadata` gives it.
    pub fn of(own: &Value) -> Drivers {
        let dependencies: Vec<&Value> = own["dependencies"].as_array().into_iter().flatten().collect();
        let (build, development): (Vec<&Value>, Vec<&Value>) = dependencies.iter().copied().filter(|d| d["name"] == "reylo").partition(|d| d["kind"] == "build");
        // The code is built without the dev-dependencies, but where `reylo` is one of them alone.
        let code: Vec<&Value> = development.iter().copied().filter(|d| d["kind"].is_null()).collect();
        let code = if code.is_empty() { development.clone() } else { code };
        let has_sqlx = |kinds: &[Value]| dependencies.iter().any(|d| d["name"] == "sqlx" && kinds.contains(&d["kind"]));
        let asks = |reylo: &[&Value], has_sqlx: bool| {
            let everywhere: Vec<&Value> = reylo.iter().copied().filter(|d| !d["target"].is_string()).collect();
            let on = features(own, false, &everywhere);
            let may = [features(own, false, reylo), forwarded(own, reylo)].concat();
            let by_default = reylo.iter().any(|d| d["uses_default_features"] != false) || on.contains(&"default");
            [Driver::Sqlx, Driver::TokioPostgres, Driver::Tiberius, Driver::Clickhouse].map(|driver| {
                let named = |names: &[&str]| driver.features().iter().any(|feature| names.contains(feature));
                let by_default = by_default && driver == Driver::Sqlx;
                (driver, match () {
                    // With a `sqlx` of its own, the package means the one that is on by default.
                    () if named(&on) || by_default && has_sqlx => Asks::Yes,
                    () if named(&may) => Asks::Maybe,
                    () if by_default => Asks::ByDefault,
                    () => Asks::No,
                })
            }).to_vec()
        };
        let (normal, dev, building) = (Value::Null, Value::from("dev"), Value::from("build"));
        Drivers { code: asks(&code, has_sqlx(&[normal.clone()])), development: asks(&development, has_sqlx(&[normal, dev])), build: asks(&build, has_sqlx(&[building])) }
    }

    /// Whether any of the package's code asks for `driver`, or may.
    pub fn may(&self, driver: Driver) -> bool {
        [&self.code, &self.development, &self.build].into_iter().flatten().any(|(other, asks)| *other == driver && *asks != Asks::No)
    }

    /// The one of `drivers` that the package at `package` runs the code in `file` on, where its manifest says:
    /// none where it asks for two, or may.
    pub fn only(&self, package: &Path, file: Option<&Path>, drivers: &[Driver]) -> Option<Driver> {
        let asks = match place(package, file).as_deref() {
            Some("tests" | "benches" | "examples") => &self.development,
            Some("build.rs") => &self.build,
            _ => &self.code,
        };
        let which = |asked: &[Asks]| asks.iter().filter(|(driver, asks)| drivers.contains(driver) && asked.contains(asks)).map(|(driver, _)| *driver).collect::<Vec<_>>();
        let left = if which(&[Asks::Yes]).is_empty() { which(&[Asks::Maybe, Asks::ByDefault]) } else { which(&[Asks::Yes, Asks::Maybe]) };
        (left.len() == 1).then(|| left[0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn only(own: &Value, file: &str) -> Option<Driver> {
        Drivers::of(own).only(Path::new("/app"), Some(&Path::new("/app").join(file)), &[Driver::Sqlx, Driver::TokioPostgres])
    }

    #[test]
    fn a_crate_runs_on_the_driver_it_depends_on() {
        let reylo = |defaults: bool, features: &[&str]| json!({ "name": "reylo", "kind": null, "uses_default_features": defaults, "features": features });
        let (sqlx, tokio) = (json!({ "name": "sqlx", "kind": null }), "tokio_postgres_0_7");
        let own = |dependencies: Vec<Value>, features: Value| json!({ "dependencies": dependencies, "features": features });
        for (dependencies, features, driver) in [
            (vec![reylo(true, &[])], json!({}), Some(Driver::Sqlx)),
            (vec![reylo(true, &[]), sqlx.clone()], json!({}), Some(Driver::Sqlx)),
            (vec![reylo(false, &["sqlx_0_8"])], json!({}), Some(Driver::Sqlx)),
            (vec![reylo(false, &["default"])], json!({}), Some(Driver::Sqlx)),
            (vec![reylo(false, &[tokio])], json!({}), Some(Driver::TokioPostgres)),
            // sqlx on by default, beside the one it asks for.
            (vec![reylo(true, &[tokio])], json!({}), Some(Driver::TokioPostgres)),
            (vec![reylo(true, &[tokio]), sqlx.clone()], json!({}), None),
            // The code has none of the tests' dependencies.
            (vec![reylo(true, &[tokio]), json!({ "name": "sqlx", "kind": "dev" })], json!({}), Some(Driver::TokioPostgres)),
            (vec![reylo(false, &[tokio, "sqlx_0_9"])], json!({}), None),
            // Through features of its own: the default ones are on, and nothing says whether another is.
            (vec![reylo(false, &[])], json!({ "default": ["db"], "db": ["reylo/tokio_postgres_0_7"] }), Some(Driver::TokioPostgres)),
            (vec![reylo(false, &[])], json!({ "db": ["reylo?/tokio_postgres_0_7"] }), Some(Driver::TokioPostgres)),
            (vec![reylo(false, &[])], json!({ "a": ["reylo/tokio_postgres_0_7"], "b": ["reylo/sqlx_0_9"] }), None),
            (vec![reylo(true, &[]), sqlx.clone()], json!({ "fast": ["reylo/tokio_postgres_0_7"] }), None),
            (vec![reylo(true, &[])], json!({ "fast": ["reylo/tokio_postgres_0_7"] }), None),
            (vec![reylo(false, &[tokio])], json!({ "legacy": ["reylo/sqlx_0_9"] }), None),
            (vec![reylo(false, &[])], json!({}), None),
        ] {
            assert_eq!(only(&own(dependencies.clone(), features.clone()), "src/main.rs"), driver, "{dependencies:?} {features}");
        }
        // One on some build targets alone may be off here.
        let windows = json!({ "name": "reylo", "kind": null, "uses_default_features": false, "features": [tokio], "target": "cfg(windows)" });
        assert_eq!(only(&own(vec![reylo(true, &[]), sqlx.clone(), windows], json!({})), "src/main.rs"), None);
        assert_eq!(only(&json!(null), "src/main.rs"), None);
    }

    #[test]
    fn tests_and_a_build_script_run_on_their_own_dependencies() {
        let reylo = |kind: Value, features: &[&str]| json!({ "name": "reylo", "kind": kind, "uses_default_features": false, "features": features });
        let own = json!({ "dependencies": [reylo(Value::Null, &["sqlx_0_9"]), reylo(json!("dev"), &["tokio_postgres_0_7"]), reylo(json!("build"), &["tokio_postgres_0_7"])] });
        assert_eq!(["src/lib.rs", "tests/rows.rs", "build.rs"].map(|file| only(&own, file)), [Some(Driver::Sqlx), None, Some(Driver::TokioPostgres)]);
        // SQL Server's beside one of Postgres's, which a migration run may be on, and a query is not.
        let two = json!({ "dependencies": [reylo(Value::Null, &["tokio_postgres_0_7", "tiberius_0_13"])] });
        assert_eq!(only(&two, "src/lib.rs"), Some(Driver::TokioPostgres));
        assert_eq!(Drivers::of(&two).only(Path::new("/app"), None, &[Driver::TokioPostgres, Driver::Tiberius]), None);
        // One that only its tests have.
        assert_eq!(only(&json!({ "dependencies": [reylo(json!("dev"), &["tokio_postgres_0_7"])] }), "src/lib.rs"), Some(Driver::TokioPostgres));
    }
}
