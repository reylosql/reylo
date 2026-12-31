//! Cargo's `--filter-platform` filters the resolved graph, not the dependency declarations
//! in `metadata --no-deps`. A generator must work offline, even before a first build.

use reylo_engine::project::manifest;
use std::env;
use std::path::{Path, PathBuf};
use syn::{Expr, Lit};

/// Only the direct dependencies, from Cargo's own feature resolver. A fresh project may
/// not have a lockfile or the sources yet; then use the declarations and rustc's cfgs.
pub(super) fn resolved(own: &serde_json::Value, edges: &str) -> Option<crate::Enabled> {
    let manifest = own["manifest_path"].as_str()?;
    // A workspace root's manifest alone selects the default members, not necessarily the root.
    let metadata = manifest::cargo_metadata(Path::new(manifest))?;
    let package = manifest::package_in(&metadata, Path::new(manifest))?["id"].as_str()?;
    let output = std::process::Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args(["tree", "--frozen", "--edges", edges, "--depth", "1", "--prefix", "none", "--no-dedupe", "--color", "never", "--format", "{p}|{f}"])
        .args(["--manifest-path", manifest, "--package", package])
        .output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = std::str::from_utf8(&output.stdout).ok()?;
    // A resolved graph can legitimately have no reylo on this platform.
    let Some(dep) = text.lines().skip(1).find(|s| s.starts_with("reylo v")) else { return Some(crate::Enabled::default()) };
    let (_, features) = dep.rsplit_once('|')?;
    Some(crate::Enabled::named(&features.split(',').collect::<Vec<_>>()))
}

// Without a frozen graph, the host is a safe default only if Cargo has no config
// that could set build.target. Don't try to reproduce Cargo's TOML merge rules.
fn has_config() -> bool {
    let Ok(cwd) = env::current_dir() else { return true };
    let home = env::var_os("CARGO_HOME").filter(|s| !s.is_empty()).map(PathBuf::from).or_else(|| env::home_dir().map(|dir| dir.join(".cargo")));
    cwd.ancestors().map(|dir| dir.join(".cargo")).chain(home).any(|dir| {
        ["config", "config.toml"].iter().any(|name| dir.join(name).try_exists().unwrap_or(true))
    })
}

pub(crate) struct Target {
    triple: String,
    // None in a build script: Cargo already supplies the target's cfgs, including rustflags.
    cfg: Option<Vec<String>>,
}

impl Target {
    pub(super) fn current(building: bool) -> Option<Self> {
        if building {
            return Some(Self { triple: env::var("TARGET").ok()?, cfg: None });
        }
        let target = env::var("CARGO_BUILD_TARGET").ok();
        if target.is_none() && has_config() {
            return None;
        }
        let mut rustc = std::process::Command::new(env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()));
        rustc.args(["--print", "host-tuple", "--print", "cfg"]);
        if let Some(target) = &target {
            rustc.arg("--target").arg(target);
        }
        let output = rustc.output().ok().filter(|o| o.status.success())?;
        let output = std::str::from_utf8(&output.stdout).ok()?;
        let mut lines = output.lines();
        let host = lines.next()?;
        Some(Self { triple: target.unwrap_or_else(|| host.to_owned()), cfg: Some(lines.map(str::to_owned).collect()) })
    }

    pub(super) fn matches(&self, target: &str) -> bool {
        let Some(cfg) = target.strip_prefix("cfg(").and_then(|s| s.strip_suffix(')')) else { return self.triple == target };
        syn::parse_str::<Expr>(cfg).is_ok_and(|expr| self.matches_cfg(&expr))
    }

    fn matches_cfg(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Path(path) => self.has(&path.path, None),
            Expr::Assign(pair) => {
                let (Expr::Path(key), Expr::Lit(value)) = (&*pair.left, &*pair.right) else { return false };
                let Lit::Str(s) = &value.lit else { return false };
                self.has(&key.path, Some(&s.value()))
            }
            Expr::Call(call) => {
                let Expr::Path(op) = &*call.func else { return false };
                match op.path.get_ident().map(ToString::to_string).as_deref() {
                    Some("all") => call.args.iter().all(|e| self.matches_cfg(e)),
                    Some("any") => call.args.iter().any(|e| self.matches_cfg(e)),
                    Some("not") if call.args.len() == 1 => !self.matches_cfg(&call.args[0]),
                    _ => false,
                }
            }
            Expr::Lit(value) => matches!(&value.lit, Lit::Bool(b) if b.value),
            _ => false,
        }
    }

    fn has(&self, path: &syn::Path, value: Option<&str>) -> bool {
        let Some(key) = path.get_ident() else { return false };
        let key = key.to_string();
        if let Some(cfg) = &self.cfg {
            return cfg.contains(&value.map_or_else(|| key.clone(), |s| format!("{key}={s:?}")));
        }
        env::var(format!("CARGO_CFG_{}", key.to_ascii_uppercase())).is_ok_and(|values| value.map_or(values.is_empty(), |v| values.split(',').any(|s| s == v)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_the_build_target_not_every_dependency_on_the_same_crate() {
        let target = Target { triple: "x86_64-unknown-linux-gnu".into(), cfg: Some(vec!["unix".into(), "target_os=\"linux\"".into()]) };
        assert!(target.matches("x86_64-unknown-linux-gnu"));
        assert!(!target.matches("x86_64-pc-windows-msvc"));
        assert!(!target.matches("cfg(any())"));
        assert!(target.matches(r#"cfg(all(unix, not(windows), any(target_os = "linux", target_os = "macos")))"#));
        assert!(!target.matches(r#"cfg(any(windows, target_os = "macos"))"#));
    }
}
