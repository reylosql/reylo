//! The `reylo` a Rust or JavaScript project locks. Installed once (Homebrew, the install script,
//! cargo-binstall), `reylo` run inside a Rust project runs the version `Cargo.lock` locks the
//! `reylo` crate at, and inside a JavaScript project runs the version `node_modules/reylo/package.json`
//! installs (so `reylo generate:typescript` emits code matching the project's `reylo/module` run
//! time). Where that is another version than this one, the release's binary of it for this platform,
//! fetched once into the user's cache and checked against the release's `SHA256SUMS`, runs in its
//! place — never a binary inside `node_modules/`. npm's `reylo` command pins its own version, and
//! says so to the binary it runs.

use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Set on the binary this one runs, and by npm's `reylo` command: a `reylo` started with it runs as
/// itself. A user sets it to run the installed version in a project that locks another.
pub const MATCHED: &str = "REYLO_VERSION_MATCHED";

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The name of this platform's binary in a release, as npm's platform packages name it.
const PLATFORM: Option<&str> = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    Some("darwin-arm64")
} else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
    Some("darwin-x64")
} else if cfg!(all(target_os = "linux", target_arch = "x86_64", target_env = "musl")) {
    Some("linux-x64-musl")
} else if cfg!(all(target_os = "linux", target_arch = "aarch64", target_env = "musl")) {
    Some("linux-arm64-musl")
} else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    Some("linux-x64")
} else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    Some("linux-arm64")
} else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
    Some("win32-x64")
} else if cfg!(all(target_os = "windows", target_arch = "aarch64")) {
    Some("win32-arm64")
} else {
    None
};

const EXE: &str = if cfg!(windows) { "reylo.exe" } else { "reylo" };

/// Where the project locks another version of `reylo` than this one: that version's exit status,
/// having run it with `args`. `None` runs this one: outside a Rust or JS project that locks
/// `reylo`, in one that locks this version or holds `reylo` by path in `Cargo.lock`, with
/// [`MATCHED`] set, and for `reylo engine` and `reylo shell`, which a frontend starts and pins itself.
pub fn elsewhere(args: &[String]) -> Option<i32> {
    if std::env::var_os(MATCHED).is_some() || args.first().is_some_and(|a| a == "engine" || a == "shell") {
        return None;
    }
    let cwd = std::env::current_dir().ok()?;
    let js_anchor = js_anchor_dir(args, &cwd);
    let (lock, wanted) = match resolve_lock(&cwd, &js_anchor) {
        Ok(Some(found)) => found,
        Ok(None) => return None,
        Err(why) => {
            eprintln!("reylo: {why}");
            return Some(1);
        }
    };
    if wanted == VERSION {
        return None;
    }
    match binary(&wanted, &lock) {
        Ok(path) => Some(run(&path, args)),
        Err(why) => {
            eprintln!("reylo: {} locks reylo {wanted}, which couldn't be set up: {why}. Install reylo {wanted}, or set {MATCHED}=1 to run this reylo {VERSION}.", lock.display());
            Some(1)
        }
    }
}

/// The version of reylo that reads the module a `generators:` entry's `reylo generate:typescript <args>`
/// writes, run from `dir`, where that is another version than this one: the one `--out`'s JavaScript
/// project installs. A run's built-ins are this reylo, so such an entry would write a module for a run
/// time of another version.
pub fn other_version(args: &[String], dir: &Path) -> Option<String> {
    if args.first().map(String::as_str) != Some("generate:typescript") {
        return None;
    }
    match resolve_lock(dir, &js_anchor_dir(args, dir)) {
        Ok(Some((_, version))) if version != VERSION => Some(version),
        _ => None,
    }
}

/// Resolves the version locked by `Cargo.lock` (from `cwd`) and `node_modules/reylo/package.json`
/// (from `js_anchor`), refusing a mismatch between the two or Yarn Plug'n'Play without `node_modules`.
fn resolve_lock(cwd: &Path, js_anchor: &Path) -> Result<Option<(PathBuf, String)>, String> {
    let cargo = locked_cargo(cwd);
    let js = locked_js(js_anchor)?;
    match (cargo, js) {
        (Some((c_lock, c_ver)), Some((j_lock, j_ver))) if c_ver != j_ver => Err(format!(
            "{} locks reylo {c_ver} and {} installs reylo {j_ver}: align their versions, or set {MATCHED}=1 to run this reylo {VERSION}.",
            c_lock.display(),
            j_lock.display()
        )),
        (Some(c), _) => Ok(Some(c)),
        (None, Some(j)) => Ok(Some(j)),
        (None, None) => Ok(None),
    }
}

/// For `reylo generate:typescript --out <file>`, anchors `node_modules/reylo` resolution to the
/// target output file's directory (so monorepo builds match the importing package's `reylo`);
/// otherwise uses `cwd`.
fn js_anchor_dir(args: &[String], cwd: &Path) -> PathBuf {
    if args.first().map(String::as_str) != Some("generate:typescript") {
        return cwd.to_path_buf();
    }
    let mut out: Option<&str> = None;
    let mut i = 1;
    while i < args.len() {
        let a = args[i].as_str();
        if (a == "--out" || a == "-o") && i + 1 < args.len() {
            out = Some(args[i + 1].as_str());
            i += 2;
            continue;
        } else if let Some(file) = a.strip_prefix("--out=") {
            out = Some(file);
        }
        i += 1;
    }
    let Some(out_file) = out else { return cwd.to_path_buf() };
    let target = crate::ts_drivers::normalize_path(&cwd.join(out_file));
    let mut dir = target.parent().unwrap_or(cwd);
    while !dir.exists() {
        match dir.parent() {
            Some(p) => dir = p,
            None => return cwd.to_path_buf(),
        }
    }
    dir.to_path_buf()
}

/// The nearest `Cargo.lock` at or above `dir`, and the version it locks the `reylo` crate at, where
/// it locks one from a registry or git, the newest where it locks several. A `version` that is not
/// one Cargo writes ([`is_version`]) locks nothing: it names the cache directory and the release
/// whose binary runs, and a path there would run whatever file it reaches.
fn locked_cargo(dir: &Path) -> Option<(PathBuf, String)> {
    let lock = dir.ancestors().map(|d| d.join("Cargo.lock")).find(|p| p.is_file())?;
    let text = std::fs::read_to_string(&lock).ok()?;
    let mut found: Vec<String> = Vec::new();
    for package in text.split("[[package]]").skip(1) {
        let field = |key: &str| package.lines().find_map(|l| l.trim().strip_prefix(key)?.trim().strip_prefix('=')?.trim().strip_prefix('"')?.strip_suffix('"').map(str::to_string));
        if field("name").as_deref() == Some("reylo") && field("source").is_some() {
            found.extend(field("version").filter(|v| is_version(v)));
        }
    }
    found.sort_by(|a, b| numbers(a).cmp(&numbers(b)));
    Some((lock, found.pop()?))
}

/// The nearest `node_modules/reylo/package.json` at or above `dir` (following symlinks as npm,
/// pnpm, bun and Deno lay them out), returning only its validated semver string so the official
/// release binary is fetched and checked against `SHA256SUMS`. Refuses Yarn Plug'n'Play when a
/// project declares `reylo` with `.pnp.cjs`/`.pnp.mjs` and no `node_modules/reylo`.
fn locked_js(dir: &Path) -> Result<Option<(PathBuf, String)>, String> {
    let mut saw_reylo_dep = false;
    let mut pnp_root: Option<PathBuf> = None;
    for at in dir.ancestors() {
        let pkg_json = at.join("node_modules").join("reylo").join("package.json");
        if pkg_json.is_file() {
            let Ok(text) = std::fs::read_to_string(&pkg_json) else { continue };
            let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
            if val["name"].as_str() != Some("reylo") {
                continue;
            }
            if let Some(v) = val["version"].as_str().filter(|v| is_version(v)) {
                return Ok(Some((pkg_json, v.to_string())));
            }
            return Ok(None);
        }
        if !saw_reylo_dep {
            if let Ok(text) = std::fs::read_to_string(at.join("package.json")) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) {
                    saw_reylo_dep = ["dependencies", "devDependencies", "optionalDependencies", "peerDependencies"]
                        .iter()
                        .any(|sec| val.get(*sec).and_then(|d| d.get("reylo")).is_some());
                }
            }
        }
        if pnp_root.is_none() && (at.join(".pnp.cjs").is_file() || at.join(".pnp.mjs").is_file()) {
            pnp_root = Some(at.to_path_buf());
        }
    }
    if saw_reylo_dep {
        if let Some(root) = pnp_root {
            return Err(format!(
                "{} uses Yarn Plug'n'Play (no node_modules/reylo): run `yarn reylo ...` so the version matches your installed reylo package, or set {MATCHED}=1 to run this reylo {VERSION}.",
                root.display()
            ));
        }
    }
    Ok(None)
}

/// Whether `version` is a version as Cargo writes one: three numbers between dots, then a
/// pre-release or build part of letters, digits, `.`, `-` and `+`. So it is one name in a directory
/// and one segment of a URL, never a path.
fn is_version(version: &str) -> bool {
    let (core, rest) = match version.find(['-', '+']) {
        Some(at) => version.split_at(at),
        None => (version, ""),
    };
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3 && parts.iter().all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) && rest.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
}

/// A version's numbers, to order versions by; a pre-release's suffix ranks it with its release.
fn numbers(version: &str) -> Vec<u64> {
    version.split(['.', '-', '+']).map_while(|part| part.parse().ok()).collect()
}

/// The binary of `version` for this platform: from the cache, else fetched from the release.
fn binary(version: &str, lock: &Path) -> Result<PathBuf, String> {
    let platform = PLATFORM.ok_or("Reylo's releases have no binary for this platform")?;
    let dir = cache()?.join("versions").join(version);
    let path = dir.join(EXE);
    if path.is_file() {
        return Ok(path);
    }
    let base = format!("{}/releases/download/v{version}", env!("CARGO_PKG_REPOSITORY"));
    let asset = format!("reylo-{platform}.tar.gz");
    eprintln!("reylo: {} locks reylo {version}: downloading it once, into {}", lock.display(), dir.display());
    let sums = String::from_utf8(fetch(&format!("{base}/SHA256SUMS"))?).map_err(|_| "the release's SHA256SUMS is not text")?;
    let expected = sums
        .lines()
        .find_map(|line| {
            let (sum, name) = line.split_once(char::is_whitespace)?;
            (name.trim().trim_start_matches('*') == asset).then(|| sum.to_ascii_lowercase())
        })
        .ok_or_else(|| format!("the release's SHA256SUMS lists no {asset}"))?;
    let archive = fetch(&format!("{base}/{asset}"))?;
    let actual: String = Sha256::digest(&archive).iter().map(|b| format!("{b:02x}")).collect();
    if actual != expected {
        return Err(format!("{asset}'s SHA-256 is {actual}, and the release's SHA256SUMS says {expected}"));
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
    let mut entries = tar::Archive::new(flate2::read::GzDecoder::new(archive.as_slice()));
    let mut binary = None;
    for entry in entries.entries().map_err(|e| format!("cannot read {asset}: {e}"))? {
        let mut entry = entry.map_err(|e| format!("cannot read {asset}: {e}"))?;
        if entry.path().ok().is_some_and(|p| p.file_name().is_some_and(|n| n == EXE)) {
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).map_err(|e| format!("cannot read {asset}: {e}"))?;
            binary = Some(bytes);
            break;
        }
    }
    let bytes = binary.ok_or_else(|| format!("{asset} holds no {EXE}"))?;
    // Written beside its place, then moved there, so that a run cut off leaves no half a binary.
    let partial = dir.join(format!("{EXE}.{}.partial", std::process::id()));
    std::fs::write(&partial, bytes).map_err(|e| format!("cannot write {}: {e}", partial.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o755)).map_err(|e| format!("cannot make {} executable: {e}", partial.display()))?;
    }
    std::fs::rename(&partial, &path).map_err(|e| format!("cannot move {} into place: {e}", partial.display()))?;
    Ok(path)
}

/// The user's cache directory for Reylo: `~/Library/Caches/reylo` on macOS, `%LOCALAPPDATA%\reylo`
/// on Windows, else `$XDG_CACHE_HOME/reylo` or `~/.cache/reylo`.
fn cache() -> Result<PathBuf, String> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(target_os = "macos") {
        var("HOME").map(|h| h.join("Library/Caches"))
    } else if cfg!(windows) {
        var("LOCALAPPDATA")
    } else {
        var("XDG_CACHE_HOME").or_else(|| var("HOME").map(|h| h.join(".cache")))
    };
    Ok(base.ok_or("no cache directory: HOME is not set")?.join("reylo"))
}

fn fetch(url: &str) -> Result<Vec<u8>, String> {
    let mut response = ureq::get(url).call().map_err(|e| format!("cannot fetch {url}: {e}"))?;
    response.body_mut().with_config().limit(512 * 1024 * 1024).read_to_vec().map_err(|e| format!("cannot fetch {url}: {e}"))
}

/// Runs `binary` with `args` in this process's place, as far as the platform allows: on Unix it
/// replaces this process, and elsewhere this one waits for it and exits with its status.
fn run(binary: &Path, args: &[String]) -> i32 {
    let mut command = std::process::Command::new(binary);
    command.args(args).env(MATCHED, "1");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let error = command.exec();
        eprintln!("reylo: cannot run {}: {error}", binary.display());
        1
    }
    #[cfg(not(unix))]
    match command.status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            eprintln!("reylo: cannot run {}: {error}", binary.display());
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{is_version, js_anchor_dir, locked_cargo, locked_js, numbers, resolve_lock};

    #[test]
    fn a_projects_lock_names_the_version_it_runs() {
        let dir = std::env::temp_dir().join(format!("reylo-matched-{}", std::process::id()));
        let nested = dir.join("crates/app");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(
            dir.join("Cargo.lock"),
            "version = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"reylo\"\nversion = \"0.8.2\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"00\"\n\n[[package]]\nname = \"reylo-macros\"\nversion = \"0.8.2\"\n",
        )
        .unwrap();
        // Found from a directory under the lock's.
        assert_eq!(locked_cargo(&nested).map(|(_, v)| v), Some("0.8.2".to_string()));
        // `reylo` by path, as a checkout of Reylo's own repository holds it, is no version to run.
        std::fs::write(dir.join("Cargo.lock"), "[[package]]\nname = \"reylo\"\nversion = \"0.8.2\"\n").unwrap();
        assert_eq!(locked_cargo(&nested), None);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(numbers("0.10.0") > numbers("0.9.1"));
    }

    #[test]
    fn a_version_that_is_a_path_locks_nothing() {
        let dir = std::env::temp_dir().join(format!("reylo-matched-path-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let lock = |version: &str| format!("[[package]]\nname = \"reylo\"\nversion = \"{version}\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n");
        // A path in place of the version would be joined to the cache directory and run from there.
        for version in ["/tmp/payload", "../../payload", "0.8.2/../../payload", "C:\\payload", "0.8", "0.8.x", ""] {
            assert!(!is_version(version), "{version}");
            std::fs::write(dir.join("Cargo.lock"), lock(version)).unwrap();
            assert_eq!(locked_cargo(&dir), None, "{version}");
        }
        for version in ["0.8.2", "0.8.0-beta.0", "1.0.0-rc.1+build.5", "10.20.30"] {
            assert!(is_version(version), "{version}");
            std::fs::write(dir.join("Cargo.lock"), lock(version)).unwrap();
            assert_eq!(locked_cargo(&dir).map(|(_, v)| v), Some(version.to_string()), "{version}");
        }
        // One the lock holds beside a real version is passed over, not run.
        std::fs::write(dir.join("Cargo.lock"), format!("{}{}", lock("0.8.2"), lock("9.9.9/../../payload"))).unwrap();
        assert_eq!(locked_cargo(&dir).map(|(_, v)| v), Some("0.8.2".to_string()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn js_node_modules_and_pnp_and_conflict_resolution() {
        let dir = std::env::temp_dir().join(format!("reylo-matched-js-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = dir.join("apps/web");
        std::fs::create_dir_all(app.join("node_modules/reylo")).unwrap();
        std::fs::write(app.join("node_modules/reylo/package.json"), r#"{"name":"reylo","version":"0.11.0"}"#).unwrap();

        // Anchoring to `--out apps/web/src/queries.ts` finds apps/web's node_modules/reylo.
        let args: Vec<String> = ["generate:typescript", "sql", "--out", "apps/web/src/queries.ts"].iter().map(|s| s.to_string()).collect();
        let anchor = js_anchor_dir(&args, &dir);
        assert_eq!(anchor, app);
        assert_eq!(locked_js(&anchor).unwrap().map(|(_, v)| v), Some("0.11.0".into()));

        // Conflicting Cargo.lock and node_modules/reylo refuses loudly.
        std::fs::write(dir.join("Cargo.lock"), "[[package]]\nname = \"reylo\"\nversion = \"0.10.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n").unwrap();
        let err = resolve_lock(&dir, &anchor).unwrap_err();
        assert!(err.contains("0.10.0") && err.contains("0.11.0"), "{err}");

        // Matching versions agree cleanly.
        std::fs::write(dir.join("Cargo.lock"), "[[package]]\nname = \"reylo\"\nversion = \"0.11.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n").unwrap();
        assert_eq!(resolve_lock(&dir, &anchor).unwrap().map(|(_, v)| v), Some("0.11.0".into()));

        // Path-traversal version in package.json is ignored.
        std::fs::write(app.join("node_modules/reylo/package.json"), r#"{"name":"reylo","version":"../../evil"}"#).unwrap();
        assert_eq!(locked_js(&app).unwrap(), None);

        // Yarn PnP with reylo declared (at root or in a workspace member) refuses with guidance; without reylo, passes through.
        let pnp = dir.join("pnp-app");
        let pnp_member = pnp.join("packages/web");
        std::fs::create_dir_all(&pnp_member).unwrap();
        std::fs::write(pnp.join(".pnp.cjs"), "").unwrap();
        std::fs::write(pnp.join("package.json"), r#"{"name":"other","dependencies":{}}"#).unwrap();
        assert_eq!(locked_js(&pnp).unwrap(), None);
        std::fs::write(pnp_member.join("package.json"), r#"{"name":"web","dependencies":{"reylo":"^0.11.0"}}"#).unwrap();
        assert!(locked_js(&pnp_member).unwrap_err().contains("yarn reylo"));
        // Relative `--out` with `..` normalizes past sibling directories.
        let api = dir.join("apps/api");
        std::fs::create_dir_all(&api).unwrap();
        let rel_args: Vec<String> = ["generate:typescript", "sql", "--out", "../web/src/queries.ts"].iter().map(|s| s.to_string()).collect();
        assert_eq!(js_anchor_dir(&rel_args, &api), app);

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
