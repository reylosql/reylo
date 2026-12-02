//! The `.sql` files a command names: a file, a directory searched for `.sql` files, or a glob in
//! quotes, which Reylo expands itself so that `'src/**/*.sql'` reads the same in every shell.
//! `reylo analyze` and `reylo generate` read their paths with it, and `reylo generate typescript`
//! reads them the same way (src/generate.ts): both are held to file-cases.json.

use std::path::{Path, PathBuf};

/// The directories a directory's search leaves out: dependencies and build output.
const SKIPPED: &[&str] = &["node_modules", "dist", "build", "out", "target", "coverage"];

/// The `.sql` files a path names, and those a directory's search left out because git ignores them,
/// which a message saying none was found names.
#[derive(Debug, Default)]
pub struct Found {
    pub files: Vec<PathBuf>,
    pub ignored: Vec<PathBuf>,
}

/// The `.sql` files `path` names, from `cwd`, sorted: the file itself, every `.sql` file under a
/// directory (leaving out [`SKIPPED`], hidden directories and what git ignores below it), or what a
/// glob matches, each directory it matches searched the same way.
pub fn sql_files(path: &str, cwd: &Path) -> Result<Found, String> {
    let mut found = Found::default();
    if is_glob(path) {
        let pattern = cwd.join(path);
        let root = cwd.join(glob_root(path));
        // As a directory's search reads `.SQL` too, on every system.
        let options = glob::MatchOptions { case_sensitive: false, require_literal_leading_dot: true, ..Default::default() };
        let matches = glob::glob_with(&pattern.to_string_lossy(), options).map_err(|e| format!("{path} is not a glob Reylo reads: {}", e.msg))?;
        // A wildcard passes over what a directory's search leaves out, as `**` would otherwise
        // reach into `target/`.
        let left_out = |entry: &Path| entry.strip_prefix(&root).is_ok_and(|rest| rest.components().any(|c| SKIPPED.contains(&c.as_os_str().to_string_lossy().as_ref())));
        for entry in matches.flatten().filter(|entry| !left_out(entry)) {
            if entry.is_dir() {
                search(&entry, &mut found);
            } else if is_sql(&entry) {
                found.files.push(entry);
            }
        }
    } else {
        let full = cwd.join(path);
        if full.is_dir() {
            search(&full, &mut found);
        } else if full.is_file() {
            found.files.push(full);
        } else {
            return Err(format!("{path} does not exist"));
        }
    }
    for list in [&mut found.files, &mut found.ignored] {
        list.sort();
        list.dedup();
    }
    Ok(found)
}

/// Every `.sql` file the paths `inputs` name, from `cwd`, sorted, as `reylo generate` reads them;
/// or why there are none: each path that cannot be read, or [`none_found`].
pub fn gather(inputs: &[String], cwd: &Path) -> Result<Vec<PathBuf>, Vec<String>> {
    let mut found = Found::default();
    let mut errors = Vec::new();
    for input in inputs {
        match sql_files(input, cwd) {
            Ok(more) => {
                found.files.extend(more.files);
                found.ignored.extend(more.ignored);
            }
            Err(message) => errors.push(message),
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    found.files.sort();
    found.files.dedup();
    if found.files.is_empty() {
        return Err(vec![none_found(inputs, &found.ignored, cwd)]);
    }
    Ok(found.files)
}

/// The message for paths that name no `.sql` file, which names the files git ignores among those
/// found, since the files exist and naming one reads it.
pub fn none_found(inputs: &[String], ignored: &[PathBuf], cwd: &Path) -> String {
    let under = format!("no .sql file under {}", inputs.join(", "));
    if ignored.is_empty() {
        return under;
    }
    let mut listed: Vec<String> = ignored.iter().take(5).map(|file| shown(cwd, file)).collect();
    if ignored.len() > 5 {
        let last = listed.pop().unwrap_or_default();
        listed.push(format!("{last} and {} more", ignored.len() - 5));
    }
    format!("{under}: git ignores every one found ({}); name a file to read it", listed.join(", "))
}

/// A path from `cwd`, written with `/` on every system.
fn shown(cwd: &Path, path: &Path) -> String {
    let rest = path.strip_prefix(cwd).unwrap_or(path);
    rest.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/")
}

/// Whether `path` holds a glob's wildcard, which a shell left unexpanded because it was quoted.
pub fn is_glob(path: &str) -> bool {
    path.contains(['*', '?', '['])
}

/// The directory a glob's matches are all under: its path up to the first wildcard.
pub fn glob_root(path: &str) -> &str {
    let wildcard = path.find(['*', '?', '[']).unwrap_or(path.len());
    path[..wildcard].rfind(['/', '\\']).map_or("", |slash| &path[..slash])
}

fn is_sql(path: &Path) -> bool {
    path.extension().is_some_and(|x| x.eq_ignore_ascii_case("sql"))
}

/// Every `.sql` file under `dir` that git does not ignore, into `found`, and those it does into
/// `found.ignored`. Where git ignores `dir` itself it ignores everything under it, so a directory a
/// command names is read whole, as a file it names is.
fn search(dir: &Path, found: &mut Found) {
    let mut files = Vec::new();
    walk(dir, &mut files);
    let ignored = git_ignored(dir, &files);
    if ignored.is_empty() || !git_ignored(dir, &[dir.to_path_buf()]).is_empty() {
        found.files.extend(files);
        return;
    }
    let (left_out, kept): (Vec<PathBuf>, Vec<PathBuf>) = files.into_iter().partition(|f| ignored.contains(f));
    found.files.extend(kept);
    found.ignored.extend(left_out);
}

/// Every `.sql` file under `dir`, leaving out the directories [`SKIPPED`] names and hidden ones but
/// `.server`, whose queries a framework keeps there.
fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            if !SKIPPED.contains(&name.as_str()) && (!name.starts_with('.') || name == ".server") {
                walk(&path, out);
            }
        } else if kind.is_file() && is_sql(&path) {
            out.push(path);
        }
    }
}

/// The files among `files` that git ignores: none where git is missing or `dir` is in no repository.
fn git_ignored(dir: &Path, files: &[PathBuf]) -> Vec<PathBuf> {
    use std::io::Write;
    if files.is_empty() {
        return Vec::new();
    }
    let Ok(mut child) = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["check-ignore", "--stdin", "-z"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return Vec::new();
    };
    let list: Vec<u8> = files.iter().flat_map(|f| f.to_string_lossy().into_owned().into_bytes().into_iter().chain([0])).collect();
    // The list is written while git's answer is read: git writes each ignored path as it reads it,
    // and stops reading once a full pipe stops its writes.
    let writer = child.stdin.take().map(|mut stdin| std::thread::spawn(move || drop(stdin.write_all(&list))));
    let Ok(out) = child.wait_with_output() else { return Vec::new() };
    if let Some(writer) = writer {
        let _ = writer.join();
    }
    // Git writes each path as it was given, but with `/` for `\` on Windows.
    let slashed = |s: &str| s.replace('\\', "/");
    let answered: std::collections::HashSet<String> = out.stdout.split(|b| *b == 0).filter(|s| !s.is_empty()).map(|s| slashed(&String::from_utf8_lossy(s))).collect();
    files.iter().filter(|f| answered.contains(&slashed(&f.to_string_lossy()))).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("reylo-files-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        for file in ["src/a.sql", "src/users/get.sql", "src/users/notes.md", "src/posts/list.SQL", "src/target/skip.sql", "src/.hidden/skip.sql", "other/x.sql"] {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "select 1").unwrap();
        }
        dir
    }

    fn names(dir: &Path, files: Vec<PathBuf>) -> Vec<String> {
        files.iter().map(|f| f.strip_prefix(dir).unwrap().to_string_lossy().replace('\\', "/")).collect()
    }

    #[test]
    fn a_directory_is_searched_leaving_out_build_output_and_hidden_ones() {
        let dir = tree();
        assert_eq!(names(&dir, sql_files("src", &dir).unwrap().files), ["src/a.sql", "src/posts/list.SQL", "src/users/get.sql"]);
    }

    #[test]
    fn a_glob_is_expanded_and_the_directories_it_matches_searched() {
        let dir = tree();
        assert_eq!(names(&dir, sql_files("src/**/*.sql", &dir).unwrap().files), ["src/a.sql", "src/posts/list.SQL", "src/users/get.sql"]);
        assert_eq!(names(&dir, sql_files("src/u*", &dir).unwrap().files), ["src/users/get.sql"]);
    }

    #[test]
    fn a_file_is_itself_and_a_missing_path_is_refused() {
        let dir = tree();
        assert_eq!(names(&dir, sql_files("other/x.sql", &dir).unwrap().files), ["other/x.sql"]);
        assert_eq!(sql_files("nowhere", &dir).unwrap_err(), "nowhere does not exist");
    }

    /// Every case of file-cases.json, which `reylo generate typescript` is held to as well
    /// (tests/generate.test.ts): the files the paths name, or the messages that say why there are none.
    #[test]
    fn the_paths_read_as_file_cases_says() {
        let table: serde_json::Value = serde_json::from_str(include_str!("file-cases.json")).unwrap();
        let dir = std::env::temp_dir().join(format!("reylo-file-cases-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for file in table["tree"].as_array().unwrap() {
            let path = dir.join(file.as_str().unwrap());
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "select 1").unwrap();
        }
        std::fs::write(dir.join(".gitignore"), table["gitignore"].as_str().unwrap()).unwrap();
        assert!(std::process::Command::new("git").arg("-C").arg(&dir).args(["init", "-q"]).status().unwrap().success(), "git init");
        let strings = |v: &serde_json::Value| v.as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_string()).collect::<Vec<_>>();
        for case in table["cases"].as_array().unwrap() {
            let paths = strings(&case["paths"]);
            let got = match gather(&paths, &dir) {
                Ok(files) => serde_json::json!({ "files": names(&dir, files) }),
                Err(errors) => serde_json::json!({ "error": errors }),
            };
            let want = if case.get("files").is_some() { serde_json::json!({ "files": case["files"] }) } else { serde_json::json!({ "error": case["error"] }) };
            assert_eq!(got, want, "{}", case["case"]);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_globs_root_is_its_path_up_to_the_wildcard() {
        assert_eq!(glob_root("src/**/*.sql"), "src");
        assert_eq!(glob_root("src/queries/*.sql"), "src/queries");
        assert_eq!(glob_root("*.sql"), "");
    }
}
