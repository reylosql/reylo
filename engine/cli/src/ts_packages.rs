//! What a generated TypeScript file needs of the packages around it: a codec's library and
//! GeoJSON's types (ports of the checks in `src/project.ts`), and the paths it is written by.

use reylo_engine::project;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

fn installed_pkg(name: &str, dir: &Path) -> Option<Value> {
    let start = normalize_path(dir);
    for at in start.ancestors() {
        let file = at.join("node_modules").join(name).join("package.json");
        if file.exists() {
            return Some(std::fs::read_to_string(&file).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Object(Default::default())));
        }
    }
    None
}

/// Why a file in `dir` cannot use codec library `library` (src/project.ts, `libraryProblem`).
pub(crate) fn library_problem(library: &str, dir: &Path) -> Option<String> {
    let types_pkg = if library == "big.js" { Some("@types/big.js") } else { None };
    let family = if library == "ip-address" { "inet" } else { "decimal" };
    let setting = format!("js.codecs.{family} is {library} in the project file");
    let Some(pkg) = installed_pkg(library, dir) else {
        let fix = if family == "decimal" { "set js.codecs.decimal to string" } else { "leave js.codecs.inet out" };
        return Some(format!("{setting}, and no {library} is installed where this file can import it: install it (npm install {library}), or {fix}."));
    };
    let typed = pkg.get("types").is_some_and(|v| !v.is_null())
        || pkg.get("typings").is_some_and(|v| !v.is_null())
        || pkg.get("exports").is_some_and(|e| e.to_string().contains("\"types\""));
    if !typed {
        if let Some(tp) = types_pkg {
            if installed_pkg(tp, dir).is_none() {
                return Some(format!("{setting}, which ships no types of its own: install {tp} beside it (npm install --save-dev {tp})."));
            }
        }
    }
    None
}

/// Whether a project may declare a global `Temporal` itself, by the types installed for a file in `dir` (src/project.ts, `ownTemporal`).
pub(crate) fn own_temporal(dir: &Path) -> bool {
    installed_pkg("temporal-spec", dir).is_some() || installed_pkg("temporal-polyfill", dir).is_some_and(|p| p["version"].as_str().is_some_and(|v| v.starts_with("0.")))
}

/// Why a file in `dir` cannot use GeoJSON types (src/project.ts, `geojsonTypesProblem`).
pub(crate) fn geojson_types_problem(dir: &Path) -> Option<String> {
    if installed_pkg("@types/geojson", dir).is_some() {
        return None;
    }
    Some("js.codecs.geometry is GeoJSON in the project file, whose types are @types/geojson's, and @types/geojson is not installed where this file can import it: install it (npm install --save-dev @types/geojson).".into())
}

// ---------------------------------------------------------------------------------------------
// Path helpers.

/// The package directory at or above `from`, else `from` itself (src/project.ts, `packageDir`).
pub(crate) fn package_dir_or_self(from: &Path, env: &HashMap<String, String>) -> PathBuf {
    project::package_dir(from, env).unwrap_or_else(|| normalize_path(from))
}

/// Lexical path normalization (resolving `.` and `..` without touching the filesystem).
pub(crate) fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// Relative path from `base` to `target` with `/` separators (`"."` when equal).
pub(crate) fn relative_posix(base: &Path, target: &Path) -> String {
    let b = normalize_path(base);
    let t = normalize_path(target);
    let b_comps: Vec<Component<'_>> = b.components().collect();
    let t_comps: Vec<Component<'_>> = t.components().collect();
    let mut common = 0;
    while common < b_comps.len() && common < t_comps.len() && b_comps[common] == t_comps[common] {
        common += 1;
    }
    let mut parts: Vec<String> = Vec::new();
    for _ in common..b_comps.len() {
        parts.push("..".to_string());
    }
    for comp in &t_comps[common..] {
        parts.push(comp.as_os_str().to_string_lossy().into_owned());
    }
    if parts.is_empty() { ".".to_string() } else { parts.join("/") }
}
