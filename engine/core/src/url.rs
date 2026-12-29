//! What a database URL names, where every frontend must read it alike: a SQLite URL's file, and
//! a SQL Server connection in either of its spellings ([`sqlserver`]).

use std::path::{Component, Path, PathBuf};

pub mod sqlserver;

/// The file a SQLite URL names, a relative one resolved against `root`, or `:memory:` for the
/// in-memory database (`sqlitePath` in src/project.ts; both are held to sqlite-url-cases.json).
/// `file:./dev.db`, `sqlite:./dev.db`, `sqlite://dev.db`, `file:///abs/dev.db` and `:memory:` are
/// read as SQLite reads a URI and sqlx a `sqlite:` URL: the query and the fragment are no part of the
/// path, which is percent-decoded (`a%3Fb.db` is `a?b.db`), and `:memory:` under any scheme, or a
/// `mode=memory` option, is the in-memory database. A `file://` URL is read as Node's
/// `fileURLToPath` reads it, but for a `..`, which stays as written, or refused where it refuses it,
/// with why (`sqliteUrlProblem`).
pub fn sqlite_path(url: &str, root: &Path) -> Result<String, String> {
    let raw = written_path(url)?;
    let path = Path::new(&raw);
    Ok(if raw == ":memory:" || path.is_absolute() { raw } else { root.join(path).to_string_lossy().into_owned() })
}

/// The name a SQLite URL's database keeps its entries in `reylo/.cache/` by (`#server` in
/// src/analyze.ts; both are held to sqlite-name-cases.json): `root`'s real directory, since the
/// processes that share an entry may spell it two ways (through a link, by a Windows short name, in
/// another drive-letter case), and the URL's path from there without its `.` segments and repeated
/// separators. A link below the root stays as written, so that a database keeps its name where the
/// link is pointed elsewhere or leads nowhere. An absolute path is as the URL writes it. The name is
/// a path to the file itself, which `--url` writes out in full.
///
/// A `..` is taken in the order the system takes it, so that two files opened never share a name.
/// Where a link is followed first, it stays as written after the real directory. Windows takes it
/// from the path's text first, so that one out of a linked root leads beside the link: it is taken
/// from the text here too, and the directory it leads to is the one named by its real path.
pub fn sqlite_name(url: &str, root: &Path) -> Result<String, String> {
    name_in(url, root, cfg!(windows))
}

/// [`sqlite_name`] where a `..` is taken from the text first (`textual`), as on Windows, or not.
fn name_in(url: &str, root: &Path, textual: bool) -> Result<String, String> {
    let raw = written_path(url)?;
    if raw == ":memory:" || Path::new(&raw).has_root() {
        return Ok(raw);
    }
    let mut dir = PathBuf::new();
    for part in root.components() {
        match part {
            Component::ParentDir if textual => {
                dir.pop();
            }
            part => dir.push(part),
        }
    }
    let mut below: Vec<&str> = Vec::new();
    for part in raw.split(std::path::is_separator).filter(|part| !part.is_empty() && *part != ".") {
        if part != ".." || !textual {
            below.push(part);
        } else if below.pop().is_none() {
            dir.pop();
        }
    }
    let mut name = real_dir(&dir);
    name.extend(below);
    Ok(name.to_string_lossy().into_owned())
}

/// A directory as the system spells it, as Node's `realpathSync.native` writes it: on Windows without
/// the `\\?\` that `canonicalize` puts before a path. As given where the system cannot say.
pub fn real_dir(dir: &Path) -> PathBuf {
    let Ok(real) = std::fs::canonicalize(dir) else { return dir.to_path_buf() };
    let text = real.to_string_lossy();
    match (text.strip_prefix(r"\\?\UNC\"), text.strip_prefix(r"\\?\")) {
        (Some(share), _) => PathBuf::from(format!(r"\\{share}")),
        (None, Some(path)) => PathBuf::from(path),
        (None, None) => real.clone(),
    }
}

/// The path a SQLite URL writes, decoded, or `:memory:`.
fn written_path(url: &str) -> Result<String, String> {
    let (written, query) = query_of(url);
    if query.split('&').any(|option| option == "mode=memory") {
        return Ok(":memory:".into());
    }
    let scheme = |s: &str| written.get(..s.len()).is_some_and(|p| p.eq_ignore_ascii_case(s));
    let raw = if scheme("file://") {
        file_url_path(&url[7..], cfg!(windows))?
    } else {
        let rest = if scheme("sqlite:") { &written[7..] } else if scheme("file:") { &written[5..] } else { written };
        percent_decode(rest.strip_prefix("//").unwrap_or(rest))
    };
    Ok(raw)
}

/// What an analysis opens for a SQLite URL (`sqliteTarget` in src/project.ts): the file
/// [`sqlite_path`] names, as a SQLite URI that carries the URL's query, which SQLite reads as its
/// own options (`immutable=1`, `vfs=…`, `cache=…`), where it has one; the path alone otherwise. A
/// `mode` is `ro` whatever it asks, since an analysis only reads.
pub fn sqlite_target(url: &str, root: &Path) -> Result<String, String> {
    let path = sqlite_path(url, root)?;
    let query = query_of(url).1;
    if query.is_empty() || path == ":memory:" {
        return Ok(path);
    }
    let options: Vec<&str> = query.split('&').filter(|o| !o.is_empty()).map(|o| if o.starts_with("mode=") { "mode=ro" } else { o }).collect();
    let path = path.replace('\\', "/");
    let encoded: String = path.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~/:".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    Ok(format!("file://{}{encoded}?{}", if path.starts_with('/') { "" } else { "/" }, options.join("&")))
}

/// The `sqlite:` URL that names the file `path`, with `query` as its options where it has any: the
/// inverse of [`sqlite_path`], so the `%`, `?` and `#` that reading would take for an escape, the
/// query and the fragment are escaped (`sqliteUrl` in src/project.ts).
pub fn sqlite_url(path: &str, query: &str) -> String {
    let escaped = path.replace('%', "%25").replace('?', "%3F").replace('#', "%23");
    if query.is_empty() { format!("sqlite:{escaped}") } else { format!("sqlite:{escaped}?{query}") }
}

/// The options a URL carries after its `?`, without its fragment: what [`sqlite_url`] takes again.
pub fn query(url: &str) -> &str {
    query_of(url).1
}

/// A URL without its fragment, split at its query: what comes before the `?`, and what after it.
fn query_of(url: &str) -> (&str, &str) {
    let url = url.split('#').next().unwrap_or_default();
    url.split_once('?').unwrap_or((url, ""))
}

/// The path of a `file://` URL, `rest` being what follows `file://`: its host empty or
/// `localhost`, else on Windows a share (`\\host\path`); on Windows `/C:/x` is `C:\x`. Its
/// query and fragment are no part of the path.
pub fn file_url_path(rest: &str, windows: bool) -> Result<String, String> {
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (host, path) = match rest.find('/') {
        Some(at) => (&rest[..at], &rest[at..]),
        None => (rest, ""),
    };
    let host = if host.eq_ignore_ascii_case("localhost") { "" } else { host };
    if path.to_ascii_lowercase().contains("%2f") || (windows && path.to_ascii_lowercase().contains("%5c")) {
        return Err("its path encodes a separator".into());
    }
    let path = percent_decode(path);
    if !windows {
        if !host.is_empty() {
            return Err(format!("its host must be localhost or empty, not {host}"));
        }
        return Ok(path);
    }
    let path = path.replace('/', "\\");
    if !host.is_empty() {
        return Ok(format!("\\\\{host}{path}"));
    }
    let b = path.as_bytes();
    if b.len() >= 3 && b[0] == b'\\' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        Ok(path[1..].to_string())
    } else {
        Err("its path must be absolute, with a drive letter".into())
    }
}

/// `%XX` escapes decoded, as in a URL's path; a `%` not before two hexadecimal digits is kept, and
/// bytes that are not UTF-8 read as U+FFFD.
pub fn percent_decode(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_written_back_as_a_url_reads_as_itself() {
        for path in ["/tmp/C#/app/dev.db", "/cwd/a?b.db", "/x%20y/dev.db", "/plain/dev.db"] {
            assert_eq!(sqlite_path(&sqlite_url(path, ""), Path::new("/")).unwrap(), path);
            let url = sqlite_url(path, "immutable=1");
            assert!(url.starts_with("sqlite:"), "{url}");
            assert_eq!(sqlite_path(&url, Path::new("/")).unwrap(), path);
            assert_eq!(query(&url), "immutable=1");
        }
    }

    /// Each case is a URL and the file it names under the root `/app`, or `null` where it is
    /// refused; the type check's reader is held to the same cases (tests/project.test.ts).
    #[cfg(unix)]
    #[test]
    fn a_sqlite_url_names_its_file_as_sqlite_reads_it() {
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!("sqlite-url-cases.json")).unwrap();
        let components = |p: &str| Path::new(p).components().map(|c| c.as_os_str().to_owned()).collect::<Vec<_>>();
        for case in &cases {
            let url = case["url"].as_str().unwrap();
            match case["path"].as_str() {
                Some(path) => assert_eq!(components(&sqlite_path(url, Path::new("/app")).unwrap()), components(path), "{url}"),
                None => assert!(sqlite_path(url, Path::new("/app")).is_err(), "{url}"),
            }
            let target = case["target"].as_str().or(case["path"].as_str());
            assert_eq!(sqlite_target(url, Path::new("/app")).ok().as_deref().map(|t| t.replace("/./", "/")), target.map(String::from), "{url}");
            // A target that carries options is a SQLite URI naming the same file.
            if let Some(target) = case["target"].as_str() {
                assert_eq!(components(&sqlite_path(target, Path::new("/elsewhere")).unwrap()), components(case["path"].as_str().unwrap()), "{url}");
            }
        }
    }

    /// Each case is a URL read from a project's real directory or through a link to it, and the name
    /// its entries are kept by, `windows` being Windows' where it is another; the type check is held
    /// to the same cases (tests/project.test.ts), which says what the directories hold.
    #[cfg(unix)]
    #[test]
    fn a_sqlite_database_is_named_from_its_projects_real_directory() {
        let base = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("reylo-sqlite-name-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        for dir in ["a", "b/proj/data", "elsewhere/v1"] {
            std::fs::create_dir_all(base.join(dir)).unwrap();
        }
        for (at, to) in [("a/link", "b/proj"), ("b/proj/current", "elsewhere/v1"), ("b/proj/dangling", "nowhere"), ("b/proj/linked.db", "elsewhere/v1/app.db")] {
            std::os::unix::fs::symlink(base.join(to), base.join(at)).unwrap();
        }
        let path = |text: &str| text.replace("<real>", "<base>/b/proj").replace("<link>", "<base>/a/link").replace("<base>", &base.to_string_lossy());
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!("sqlite-name-cases.json")).unwrap();
        for case in &cases {
            let [root, url, name] = ["root", "url", "name"].map(|key| case[key].as_str().unwrap());
            assert_eq!(name_in(&path(url), Path::new(&path(root)), false).unwrap(), path(name), "{url} from {root}");
            let windows = case["windows"].as_str().unwrap_or(name);
            assert_eq!(name_in(&path(url), Path::new(&path(root)), true).unwrap(), path(windows), "{url} from {root}, as Windows names it");
        }
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_file_url_is_read_as_node_reads_it_on_each_platform() {
        assert_eq!(file_url_path("/var/app.db", false).unwrap(), "/var/app.db");
        assert_eq!(file_url_path("localhost/var/app.db?mode=ro", false).unwrap(), "/var/app.db");
        assert!(file_url_path("host/var/app.db", false).is_err());
        assert!(file_url_path("/var/a%2Fb.db", false).is_err());
        assert_eq!(file_url_path("/C:/app/my%20app.db", true).unwrap(), "C:\\app\\my app.db");
        assert_eq!(file_url_path("localhost/C:/app.db", true).unwrap(), "C:\\app.db");
        assert_eq!(file_url_path("server/share/app.db", true).unwrap(), "\\\\server\\share\\app.db");
        assert!(file_url_path("/app.db", true).is_err());
    }

    #[test]
    fn percent_escapes_decode_and_a_stray_percent_stays() {
        assert_eq!(percent_decode("a%20b%2"), "a b%2");
        assert_eq!(percent_decode("%E2%9C%93%"), "✓%");
        assert_eq!(percent_decode("%+1"), "%+1");
    }
}
