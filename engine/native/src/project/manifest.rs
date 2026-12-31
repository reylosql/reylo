//! A Rust crate's own manifest: what it turns on in `reylo`, which Cargo builds once for every crate of a build, with
//! the features of them all.

use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};

/// What the package at `manifest` says of its dependencies and features, in the form of `cargo metadata`, and the
/// manifests that say so: its own, and its workspace's where it takes a dependency from there. Cargo isn't asked, as
/// it refuses to describe some of the packages it builds, such as one vendored in a workspace's directory.
pub fn read(manifest: &Path) -> Option<(Value, Vec<PathBuf>)> {
    let table = |path: &Path| toml::from_str::<Value>(&std::fs::read_to_string(path).ok()?).ok();
    let own = table(manifest).filter(|own| own["package"].is_object())?;
    // A path with `..` in it doesn't name the directories above the file.
    let manifest = if manifest.components().any(|part| part == Component::ParentDir) { manifest.canonicalize() } else { std::path::absolute(manifest) }.ok()?;
    // Its workspace is its own, the one it names, or the nearest above it.
    let workspace = std::cell::LazyCell::new(|| {
        let dir = manifest.parent()?;
        let rooted = |path: PathBuf| table(&path).filter(|root| root["workspace"].is_object()).map(|root| (path, root));
        match own["package"]["workspace"].as_str() {
            Some(root) => rooted(dir.join(root).join("Cargo.toml")),
            None => dir.ancestors().find_map(|dir| rooted(dir.join("Cargo.toml"))),
        }
    });
    // From the 2024 edition a member may turn off the default features its workspace leaves on.
    let edition = || {
        let own = &own["package"]["edition"];
        let edition = if own["workspace"] == true { &workspace.as_ref()?.1["workspace"]["package"]["edition"] } else { own };
        edition.as_str()?.parse::<u32>().ok()
    };
    let mut dependencies = Vec::new();
    let mut root = None;
    let targets = own["target"].as_object().into_iter().flatten().map(|(target, tables)| (Some(target), tables));
    for (target, tables) in std::iter::once((None, &own)).chain(targets) {
        for (kind, names) in [(None, ["dependencies"; 2]), (Some("dev"), ["dev-dependencies", "dev_dependencies"]), (Some("build"), ["build-dependencies", "build_dependencies"])] {
            for (key, given) in names.iter().find_map(|name| tables[name].as_object()).into_iter().flatten() {
                let shared = if given["workspace"] == true {
                    let (path, workspace) = workspace.as_ref()?;
                    root = Some(path.clone()).filter(|path| *path != manifest);
                    Some(workspace["workspace"]["dependencies"].get(key)?)
                } else {
                    None
                };
                let both = || shared.into_iter().chain([given]);
                let name = both().find_map(|of| of["package"].as_str()).unwrap_or(key);
                let features: Vec<&Value> = both().filter_map(|of| of["features"].as_array()).flatten().collect();
                let defaults = |of: &Value| of.get("default-features").or(of.get("default_features")).and_then(Value::as_bool);
                let member = defaults(given).filter(|on| *on || shared.is_none() || edition() >= Some(2024));
                let defaults = member.or_else(|| defaults(shared?)).unwrap_or(true);
                dependencies.push(json!({ "name": name, "rename": (name != key).then_some(key), "kind": kind, "target": target, "uses_default_features": defaults, "features": features }));
            }
        }
    }
    let package = json!({ "name": own["package"]["name"], "manifest_path": manifest.to_string_lossy(), "dependencies": dependencies, "features": own["features"] });
    Some((package, std::iter::once(manifest.clone()).chain(root).collect()))
}

/// The manifest of the package a macro is expanded in, whose directory is `package`: a script of one file is its own.
pub fn compiled(package: &Path) -> PathBuf {
    std::env::var_os("CARGO_MANIFEST_PATH").map(PathBuf::from).filter(|path| path.parent() == Some(package)).unwrap_or_else(|| package.join("Cargo.toml"))
}

/// `cargo metadata` of the workspace `manifest` is in, without its dependencies' own: the cargo
/// running a build script, else the one on the PATH.
pub fn cargo_metadata(manifest: &Path) -> Option<Value> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = std::process::Command::new(cargo).args(["metadata", "--no-deps", "--format-version", "1", "--offline", "--manifest-path"]).arg(manifest).stderr(std::process::Stdio::null()).output().ok()?;
    output.status.success().then(|| serde_json::from_slice(&output.stdout).ok()).flatten()
}

/// The package at `manifest`, in its workspace's metadata.
pub fn package_in<'m>(metadata: &'m Value, manifest: &Path) -> Option<&'m Value> {
    let same = |a: &str| std::fs::canonicalize(a).ok() == std::fs::canonicalize(manifest).ok();
    metadata["packages"].as_array().into_iter().flatten().find(|p| p["manifest_path"].as_str().is_some_and(same))
}

/// Whether a build that has one of `reylo` has them all: those for some targets alone are for the same ones.
pub fn together(reylo: &[&Value]) -> bool {
    reylo.iter().all(|dependency| dependency["target"] == reylo[0]["target"])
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
    let named = |variable: &str| std::env::var(variable).ok();
    let krate = named("CARGO_CRATE_NAME").unwrap_or_default();
    let is = |name: &str| name.replace('-', "_") == krate;
    // A library or a binary may have a build script's name, or a test's.
    let own = named("CARGO_BIN_NAME").is_some() || named("CARGO_PKG_NAME").is_some_and(|name| is(&name));
    if krate.starts_with("build_script_") && !own {
        return Some("build.rs".into());
    }
    if named("CARGO_TARGET_TMPDIR").is_some() {
        return Some("tests".into());
    }
    let Some(file) = file else {
        // An editor names no file: a test, a bench or an example is a crate named for its own.
        let holds = |dir: &&str| std::fs::read_dir(package.join(dir)).is_ok_and(|files| files.flatten().any(|file| file.path().file_stem().is_some_and(|name| is(&name.to_string_lossy()))));
        return ["tests", "benches", "examples"].into_iter().filter(|_| !own).find(holds).map(String::from);
    };
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    real(file).strip_prefix(real(package)).ok()?.iter().next()?.to_str().map(String::from)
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
            let everywhere: Vec<&Value> = reylo.iter().copied().filter(|d| !d["target"].is_string() || together(reylo)).collect();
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
        // One on some build targets alone may be off here, but where the code has no other.
        let windows = |defaults: bool| json!({ "name": "reylo", "kind": null, "uses_default_features": defaults, "features": [tokio], "target": "cfg(windows)" });
        assert_eq!(only(&own(vec![reylo(true, &[]), sqlx.clone(), windows(false)], json!({})), "src/main.rs"), None);
        assert_eq!(only(&own(vec![windows(true)], json!({})), "src/main.rs"), Some(Driver::TokioPostgres));
        assert_eq!(only(&json!(null), "src/main.rs"), None);
    }

    /// The dependencies and features a package's metadata names, in one order.
    fn said(own: &Value) -> (Vec<String>, Value) {
        let mut dependencies: Vec<String> = own["dependencies"].as_array().unwrap().iter().map(|d| {
            let mut features: Vec<&str> = d["features"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
            features.sort();
            features.dedup();
            format!("{} {} {} {} {} {features:?}", d["name"], d["rename"], d["kind"], d["target"], d["uses_default_features"])
        }).collect();
        dependencies.sort();
        (dependencies, own["features"].clone())
    }

    #[test]
    fn a_manifest_is_read_as_cargo_reads_it() {
        let dir = std::env::temp_dir().canonicalize().unwrap().join(format!("reylo-manifest-{}", std::process::id()));
        let write = |path: &str, text: &str| {
            std::fs::create_dir_all(dir.join(path).join("src")).unwrap();
            std::fs::write(dir.join(path).join("src/lib.rs"), "").unwrap();
            std::fs::write(dir.join(path).join("Cargo.toml"), text).unwrap();
        };
        let package = |name: &str, rest: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2021\"\n{rest}");
        write("", "[workspace]\nmembers = [\"every\", \"named\", \"later\", \"shared\"]\n[workspace.package]\nedition = \"2024\"\n[workspace.dependencies]\nreylo = { version = \"0\", features = [\"chrono\"] }\nplain = \"1\"\nbare = { version = \"1\", default-features = false }\nold = { version = \"1\", default_features = false }\nalias = { package = \"reylo\", version = \"0\" }\n");
        write("every", &package("every", r#"
[features]
default = ["db"]
db = ["reylo/uuid"]
[dependencies]
reylo = { workspace = true, features = ["tokio_postgres_0_7"] }
plain = { workspace = true, default-features = false }
bare = { workspace = true, default-features = true }
old.workspace = true
alias.workspace = true
text = "1"
off = { version = "1", default-features = false }
[dependencies.renamed]
package = "reylo"
version = "0"
features = ["jiff"]
[dev-dependencies]
bare.workspace = true
[build-dependencies]
reylo = "0"
[target.'cfg(windows)'.dependencies]
reylo = { version = "0", features = ["time"] }
[target.x86_64-unknown-linux-gnu.dev-dependencies]
plain.workspace = true
"#));
        write("named", &package("named", "workspace = \"..\"\n[dependencies]\nreylo.workspace = true\n"));
        let off = "[dependencies]\nplain = { workspace = true, default-features = false }\nbare = { workspace = true, default-features = true }\n";
        write("later", &package("later", off).replace("2021", "2024"));
        write("shared", &package("shared", off).replace("edition = \"2021\"", "edition.workspace = true"));
        for name in ["every", "named", "later", "shared"] {
            let manifest = dir.join(name).join("Cargo.toml");
            let (own, by) = read(&manifest).unwrap();
            let cargo = cargo_metadata(&manifest).unwrap();
            let cargo = said(package_in(&cargo, &manifest).unwrap());
            assert_eq!(said(&own).0, cargo.0, "{name}");
            assert!(own["features"].as_object().into_iter().flatten().all(|(feature, on)| cargo.1[feature] == *on), "{name}");
            assert_eq!(by.iter().map(|path| path.canonicalize().unwrap()).collect::<Vec<_>>(), [manifest, dir.join("Cargo.toml")], "{name}");
        }
        // What cargo won't describe: a package no member of the workspace it is in, one of whose members isn't here.
        write("", "[workspace]\nmembers = [\"gone\"]\n[workspace.dependencies]\nreylo = { version = \"0\", features = [\"tokio_postgres_0_7\"] }\n");
        write("vendored", &package("vendored", "[dependencies]\nreylo.workspace = true\n"));
        let manifest = dir.join("vendored/Cargo.toml");
        assert!(cargo_metadata(&manifest).is_none());
        let (own, by) = read(&manifest).unwrap();
        assert_eq!(only(&own, "src/lib.rs"), Some(Driver::TokioPostgres));
        assert_eq!(by, [manifest, dir.join("Cargo.toml")]);
        assert!(read(&dir.join("Cargo.toml")).is_none() && read(&dir.join("none/Cargo.toml")).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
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
