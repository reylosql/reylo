//! Turso's engine as the shared library Turso publishes for its Go driver, for a project in a
//! language other than JavaScript. The library is a Go module of its own, one release of it for each
//! release of the engine, holding the library of every platform. The project's lockfile names the
//! release; it is fetched once per machine from Go's module proxy, checked against the hash Go's
//! public checksum database recorded for it, and kept in the user's cache.

use crate::terminal::Stream;
use reylo_engine::cache;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

const MODULE: &str = "github.com/tursodatabase/turso-go-platform-libs";

/// This platform's library in the module. The static Linux build (musl) can load none, and Turso
/// publishes none for Windows on Arm.
const LIBRARY: Option<&str> = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    Some("libs/darwin_arm64/libturso_sync_sdk_kit.dylib")
} else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
    Some("libs/darwin_amd64/libturso_sync_sdk_kit.dylib")
} else if cfg!(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")) {
    Some("libs/linux_amd64/libturso_sync_sdk_kit.so")
} else if cfg!(all(target_os = "linux", target_arch = "aarch64", target_env = "gnu")) {
    Some("libs/linux_arm64/libturso_sync_sdk_kit.so")
} else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
    Some("libs/windows_amd64/turso_sync_sdk_kit.dll")
} else {
    None
};

/// The release of Turso's engine a project locks, and the lockfile that does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Locked {
    pub version: String,
    pub lockfile: PathBuf,
}

/// The release of Turso's engine the project at `root` locks for its Go, Rust or Python driver:
/// from the nearest directory at or above it whose lockfiles name one. A directory that locks two
/// is refused, since neither is known to be the one the app runs.
pub fn locked(root: &Path) -> Result<Option<Locked>, String> {
    for dir in root.ancestors() {
        let mut found: Vec<Locked> = Vec::new();
        for (name, read) in LOCKFILES {
            let lockfile = dir.join(name);
            let Ok(text) = std::fs::read_to_string(&lockfile) else { continue };
            for version in read(&text).into_iter().filter(|v| cache::is_version(v)) {
                if found.iter().all(|l| l.version != version) {
                    found.push(Locked { version, lockfile: lockfile.clone() });
                }
            }
        }
        if let [first, second, ..] = &found[..] {
            return Err(format!("{} locks Turso {}, and {} locks {}: align the two", first.lockfile.display(), first.version, second.lockfile.display(), second.version));
        }
        if let Some(locked) = found.pop() {
            return Ok(Some(locked));
        }
    }
    Ok(None)
}

/// Each lockfile read, and the releases of the engine its text names.
type Versions = fn(&str) -> Vec<String>;
const LOCKFILES: [(&str, Versions); 4] = [("go.mod", go_mod), ("Cargo.lock", cargo_lock), ("uv.lock", python_lock), ("poetry.lock", python_lock)];

/// `go.mod` requires the library's module itself, beside the driver that loads it, unless a `replace`
/// of every version, or of the one required, names another release of it. One replaced by another
/// module, or a directory, has no release to match.
fn go_mod(text: &str) -> Vec<String> {
    let (mut required, mut replaced) = (Vec::new(), Vec::new());
    let mut block = "";
    for line in text.lines() {
        let words: Vec<&str> = line.split("//").next().unwrap_or_default().split_whitespace().collect();
        let (directive, rest) = match &words[..] {
            [directive, "("] => {
                block = *directive;
                continue;
            }
            [")"] => {
                block = "";
                continue;
            }
            rest if !block.is_empty() => (block, rest),
            [directive, rest @ ..] => (*directive, rest),
            [] => continue,
        };
        match (directive, rest) {
            ("require", [MODULE, version, ..]) => required.push(*version),
            ("replace", [MODULE, "=>", to @ ..]) => replaced.push((None, if let [MODULE, version] = to { Some(*version) } else { None })),
            ("replace", [MODULE, from, "=>", to @ ..]) => replaced.push((Some(*from), if let [MODULE, version] = to { Some(*version) } else { None })),
            _ => {}
        }
    }
    let release = |version| {
        let exact = replaced.iter().find(|(from, _)| *from == Some(version));
        exact.or_else(|| replaced.iter().find(|(from, _)| from.is_none())).map_or(Some(version), |(_, to)| *to)
    };
    required.into_iter().filter_map(release).filter_map(|v| v.strip_prefix('v').map(String::from)).collect()
}

/// The engine's own crate, which Cargo may lock at a later release than the `turso` crate that asks for
/// it, taken from a registry or git: one taken by path has no release to match.
fn cargo_lock(text: &str) -> Vec<String> {
    packages(text, "turso_core").into_iter().filter(|(_, package)| field(package, "source").is_some()).map(|(version, _)| version).collect()
}

/// The `pyturso` package, whose pre-release `0.9.0rc9` is the engine's `0.9.0-pre.9`.
fn python_lock(text: &str) -> Vec<String> {
    packages(text, "pyturso").into_iter().map(|(version, _)| version.replace("rc", "-pre.")).collect()
}

/// The version of each `[[package]]` of a TOML lockfile named `name`, and its text.
fn packages<'a>(text: &'a str, name: &str) -> Vec<(String, &'a str)> {
    text.split("[[package]]").skip(1).filter(|p| field(p, "name") == Some(name)).filter_map(|p| Some((field(p, "version")?.to_string(), p))).collect()
}

fn field<'a>(package: &'a str, key: &str) -> Option<&'a str> {
    package.lines().find_map(|line| line.strip_prefix(key)?.trim_start().strip_prefix('=').map(|v| v.trim().trim_matches('"')))
}

/// The library of the release `locked` names: from the user's cache, else fetched there first.
pub fn provide(locked: &Locked) -> Result<PathBuf, String> {
    let library = LIBRARY.ok_or(if cfg!(target_env = "musl") { "this is the static build of reylo for Linux, which can't load it: install the build for glibc" } else { "Turso publishes no library of it for this platform" })?;
    // By platform too, since a home directory may be shared between two.
    let path = cache::dir()?.join("turso").join(&locked.version).join(library.trim_start_matches("libs/"));
    if path.is_file() {
        return Ok(path);
    }
    let version = format!("v{}", locked.version);
    let sums = fetch(&format!("https://sum.golang.org/lookup/{MODULE}@{version}"))?.ok_or_else(|| format!("{} locks Turso {}, and Turso has published no library of that release: lock another", locked.lockfile.display(), locked.version))?;
    let expected = recorded(&String::from_utf8_lossy(&sums), &version).ok_or_else(|| format!("Go's checksum database has no hash of Turso's library {version}"))?;
    eprintln!("{}", Stream::Stderr.paint("dim", &format!("» Downloading Turso {} once, the version {} locks", locked.version, locked.lockfile.display())));
    let archive = fetch(&format!("https://proxy.golang.org/{MODULE}/@v/{version}.zip"))?.ok_or_else(|| format!("Go's module proxy has no Turso library {version}"))?;
    let bytes = checked(&archive, &format!("{MODULE}@{version}/{library}"), &expected)?;
    let dir = path.parent().unwrap_or(&path);
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
    // Written beside its place, then moved there, so that a run cut off leaves no half a library.
    let partial = path.with_extension(format!("{}.partial", std::process::id()));
    std::fs::write(&partial, bytes).map_err(|e| format!("cannot write {}: {e}", partial.display()))?;
    if let Err(e) = std::fs::rename(&partial, &path) {
        let _ = std::fs::remove_file(&partial);
        // Another run put it there first, and has it loaded, where Windows lets none replace it.
        if !path.is_file() {
            return Err(format!("cannot move {} into place: {e}", partial.display()));
        }
    }
    Ok(path)
}

/// What `url` holds, or none where its server has no such thing.
fn fetch(url: &str) -> Result<Option<Vec<u8>>, String> {
    match ureq::get(url).call() {
        Ok(mut response) => response.body_mut().with_config().limit(512 * 1024 * 1024).read_to_vec().map(Some).map_err(|e| format!("cannot fetch {url}: {e}")),
        Err(ureq::Error::StatusCode(404 | 410)) => Ok(None),
        Err(e) => Err(format!("cannot fetch {url}: {e}")),
    }
}

/// The hash the checksum database's record gives the module's archive at `version`.
fn recorded(record: &str, version: &str) -> Option<String> {
    record.lines().find_map(|line| line.strip_prefix(MODULE)?.strip_prefix(' ')?.strip_prefix(version)?.strip_prefix(" h1:").map(String::from))
}

/// The file `name` of a module's archive, once the archive has the hash `expected`. Go's `h1:` hash
/// is the SHA-256 of a list of the archive's files sorted by name, each as its own SHA-256 and name.
fn checked(archive: &[u8], name: &str, expected: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    let files = files(archive).ok_or("Turso's library came as no archive that reads")?;
    let list: String = files.iter().map(|(name, bytes)| format!("{:x}  {name}\n", Sha256::digest(bytes))).collect();
    let actual = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(list));
    if actual != expected {
        return Err(format!("Turso's library has the hash h1:{actual}, and Go's checksum database says h1:{expected}"));
    }
    files.into_iter().find(|(file, _)| file == name).map(|(_, bytes)| bytes).ok_or_else(|| format!("Turso's library has no {name}"))
}

/// Every file of a zip archive, by name, as its central directory lists them: stored or deflated,
/// as Go writes a module's.
fn files(zip: &[u8]) -> Option<BTreeMap<String, Vec<u8>>> {
    let short = |at: usize| Some(u16::from_le_bytes(zip.get(at..at + 2)?.try_into().ok()?) as usize);
    let long = |at: usize| Some(u32::from_le_bytes(zip.get(at..at + 4)?.try_into().ok()?) as usize);
    let end = zip.windows(4).rposition(|w| w == b"PK\x05\x06")?;
    let (count, mut at) = (short(end + 10)?, long(end + 16)?);
    let mut files = BTreeMap::new();
    for _ in 0..count {
        let (method, packed, size, name, local) = (short(at + 10)?, long(at + 20)?, long(at + 24)?, short(at + 28)?, long(at + 42)?);
        let data = local + 30 + short(local + 26)? + short(local + 28)?;
        let data = zip.get(data..data + packed)?;
        let mut bytes = Vec::with_capacity(size);
        match method {
            0 => bytes.extend_from_slice(data),
            8 => drop(flate2::read::DeflateDecoder::new(data).read_to_end(&mut bytes).ok()?),
            _ => return None,
        }
        files.insert(String::from_utf8(zip.get(at + 46..at + 46 + name)?.to_vec()).ok()?, bytes);
        at += 46 + name + short(at + 30)? + short(at + 32)?;
    }
    Some(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("reylo-turso-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("app/src")).unwrap();
        dir
    }

    #[test]
    fn each_language_s_lockfile_names_the_release_of_the_engine() {
        let cases = [
            ("go.mod", "module app\n\nrequire turso.tech/database/tursogo v0.9.0-pre.9\n\nrequire (\n\tgithub.com/ebitengine/purego v0.9.1 // indirect\n\tgithub.com/tursodatabase/turso-go-platform-libs v0.9.0-pre.9 // indirect\n)\n"),
            ("go.mod", "module app\n\nrequire github.com/tursodatabase/turso-go-platform-libs v0.9.0-pre.9\n\nexclude (\n\tgithub.com/tursodatabase/turso-go-platform-libs v0.9.0-pre.1\n)\n"),
            ("go.mod", "require github.com/tursodatabase/turso-go-platform-libs v0.8.4 // indirect\nreplace github.com/tursodatabase/turso-go-platform-libs => github.com/tursodatabase/turso-go-platform-libs v0.9.0-pre.9\n"),
            ("go.mod", "require github.com/tursodatabase/turso-go-platform-libs v0.8.4\nreplace (\n\tgithub.com/tursodatabase/turso-go-platform-libs v0.8.4 => github.com/tursodatabase/turso-go-platform-libs v0.9.0-pre.9\n)\n"),
            ("go.mod", "replace github.com/tursodatabase/turso-go-platform-libs v0.8.3 => github.com/tursodatabase/turso-go-platform-libs v0.8.4\nrequire github.com/tursodatabase/turso-go-platform-libs v0.9.0-pre.9\n"),
            ("Cargo.lock", "version = 4\n\n[[package]]\nname = \"turso\"\nversion = \"0.9.0-pre.8\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\ndependencies = [\n \"turso_core\",\n]\n\n[[package]]\nname = \"turso_core\"\nversion = \"0.9.0-pre.9\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n"),
            ("uv.lock", "version = 1\n\n[[package]]\nname = \"pyturso\"\nversion = \"0.9.0rc9\"\nsource = { registry = \"https://pypi.org/simple\" }\n"),
            ("poetry.lock", "[[package]]\nname = \"pyturso\"\nversion = \"0.9.0rc9\"\ndescription = \"\"\n"),
        ];
        for (name, text) in cases {
            let d = dir("each");
            std::fs::write(d.join(name), text).unwrap();
            assert_eq!(locked(&d.join("app/src")).unwrap(), Some(Locked { version: "0.9.0-pre.9".into(), lockfile: d.join(name) }), "{text}");
            std::fs::remove_dir_all(&d).unwrap();
        }
    }

    #[test]
    fn the_nearest_directory_that_locks_the_engine_decides_and_one_that_locks_two_is_refused() {
        let d = dir("nearest");
        let go = |v: &str| format!("module app\nrequire {MODULE} {v}\n");
        std::fs::write(d.join("go.mod"), go("v0.8.3")).unwrap();
        // The crate by path, a module replaced by a directory, and a version that would be a path lock nothing.
        assert_eq!(go_mod(&format!("require {MODULE} v0.8.4\nreplace {MODULE} => ../libs\n")), Vec::<String>::new());
        std::fs::write(d.join("app/Cargo.lock"), "[[package]]\nname = \"turso_core\"\nversion = \"0.8.4\"\n").unwrap();
        std::fs::write(d.join("app/go.mod"), go("v../../0.8.4")).unwrap();
        assert_eq!(locked(&d.join("app/src")).unwrap().unwrap().version, "0.8.3");
        std::fs::write(d.join("app/go.mod"), go("v0.8.4")).unwrap();
        assert_eq!(locked(&d.join("app/src")).unwrap().unwrap().version, "0.8.4");
        std::fs::write(d.join("app/uv.lock"), "[[package]]\nname = \"pyturso\"\nversion = \"0.8.2\"\n").unwrap();
        assert!(locked(&d.join("app/src")).unwrap_err().ends_with("uv.lock locks 0.8.2: align the two"));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn an_archive_is_taken_only_with_the_hash_go_recorded() {
        use base64::Engine;
        // `m@v1.0.0/b.txt` stored, then `m@v1.0.0/a.txt` deflated.
        let archive = base64::engine::general_purpose::STANDARD.decode("UEsDBBQAAAAAAAAAIQB0CBeWBAAAAAQAAAAOAAAAbUB2MS4wLjAvYi50eHR0d28KUEsDBBQAAAAIAAAAIQCfqBf4BgAAAAQAAAAOAAAAbUB2MS4wLjAvYS50eHTLz0vlAgBQSwECFAMUAAAAAAAAACEAdAgXlgQAAAAEAAAADgAAAAAAAAAAAAAAgAEAAAAAbUB2MS4wLjAvYi50eHRQSwECFAMUAAAACAAAACEAn6gX+AYAAAAEAAAADgAAAAAAAAAAAAAAgAEwAAAAbUB2MS4wLjAvYS50eHRQSwUGAAAAAAIAAgB4AAAAYgAAAAAA").unwrap();
        let sum = "n15RfqgLFCR1b1nnj6dU8kb74PaHEu0EbviHrRyndA0=";
        assert_eq!(checked(&archive, "m@v1.0.0/a.txt", sum).unwrap(), b"one\n");
        assert!(checked(&archive, "m@v1.0.0/c.txt", sum).unwrap_err().contains("has no m@v1.0.0/c.txt"));
        assert!(checked(&archive[..60], "m@v1.0.0/a.txt", sum).unwrap_err().contains("no archive that reads"));
        assert!(checked(&archive, "m@v1.0.0/a.txt", "AAAA").unwrap_err().contains("Go's checksum database says h1:AAAA"));
        let record = format!("71761943\n{MODULE} v0.8.4 h1:pRMo=\n{MODULE} v0.8.4/go.mod h1:bo+L=\n\ngo.sum database tree\n");
        assert_eq!(recorded(&record, "v0.8.4").as_deref(), Some("pRMo="));
        assert_eq!(recorded(&record, "v0.8"), None);
    }
}
