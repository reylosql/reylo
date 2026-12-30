//! Where Reylo keeps what it fetches once for a user: another version of itself, and a database
//! engine it loads as a library.

use std::path::PathBuf;

/// The user's cache directory for Reylo: `~/Library/Caches/reylo` on macOS, `%LOCALAPPDATA%\reylo`
/// on Windows, else `$XDG_CACHE_HOME/reylo` or `~/.cache/reylo`.
pub fn dir() -> Result<PathBuf, String> {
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

/// Whether `version` is a version as Cargo writes one: three numbers between dots, then a
/// pre-release or build part of letters, digits, `.`, `-` and `+`. So it is one name in a directory
/// and one segment of a URL, never a path.
pub fn is_version(version: &str) -> bool {
    let (core, rest) = match version.find(['-', '+']) {
        Some(at) => version.split_at(at),
        None => (version, ""),
    };
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3 && parts.iter().all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) && rest.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
}
