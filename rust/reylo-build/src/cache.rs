//! The query cache shared by the generators, build scripts and macros. Keep the format and
//! retention in step with src/analyze.ts. Only the top level answers without a live fingerprint.

use reylo_engine::Dialect;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(crate) const ENTRY_VERSION: u64 = 1;
const ENTRIES_KEPT: usize = 4;

fn millis(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

pub fn cacheable(dialect: Dialect, analysis: &Value) -> bool {
    analysis["diagnostics"].as_array().is_some_and(|ds| {
        ds.iter().all(|d| d["server_code"].as_str().is_none_or(|code| reylo_engine::server_errors::kept(dialect, code, d["message"].as_str())))
    })
}

fn valid(entry: &Value) -> bool {
    entry["version"].as_u64() == Some(ENTRY_VERSION)
        && entry["at"].is_u64()
        && entry.get("analyzedAt").is_none_or(Value::is_u64)
        && entry["schema"].is_string()
        && serde_json::from_value(entry["dialect"].clone()).is_ok_and(|dialect| cacheable(dialect, &entry["analysis"]))
}

pub fn read_entry(file: &Path) -> Option<Value> {
    let entry: Value = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
    valid(&entry).then_some(entry)
}

// Reuse one directory walk across the queries in a build. Under queries.lock a writer can update
// just its statement and remember the new directory time. An outside change invalidates the walk.
#[derive(Default)]
struct Listing {
    dir: PathBuf,
    modified: Option<SystemTime>,
    statements: HashMap<String, Vec<PathBuf>>,
}

fn listing(dir: &Path) -> MutexGuard<'static, Listing> {
    static LISTING: std::sync::LazyLock<Mutex<Listing>> = std::sync::LazyLock::new(Mutex::default);
    let mut index = LISTING.lock().unwrap_or_else(|e| e.into_inner());
    let modified = fs::metadata(dir).and_then(|m| m.modified()).ok();
    if index.dir != dir || modified.is_none() || index.modified != modified {
        index.dir = dir.to_owned();
        index.modified = modified;
        index.statements.clear();
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let Some((key, _)) = name.to_str().filter(|n| n.ends_with(".json")).and_then(|n| n.split_once('-')) else { continue };
            index.statements.entry(key.to_owned()).or_default().push(entry.path());
        }
    }
    index
}

fn entries(dir: &Path, statement: &str) -> impl Iterator<Item = PathBuf> {
    listing(dir).statements.get(statement).cloned().unwrap_or_default().into_iter()
}

/// A Postgres session's DateStyle, the one error a Rust build leaves out (`analyze_on`).
#[cfg(feature = "postgres")]
const DATE_STYLE: Option<u64> = Some(reylo_engine::postgres::DATE_STYLE as u64);
#[cfg(not(feature = "postgres"))]
const DATE_STYLE: Option<u64> = None;

/// Whether a diagnostic fails the build.
pub(crate) fn fails(diagnostic: &Value) -> bool {
    diagnostic["code"].as_u64().is_none_or(|code| Some(code) != DATE_STYLE)
}

/// How well an entry answers with no database to hold it to, best last: one that types the
/// statement over an error, which may be only a database without the project's tables, then the
/// newest (`byRank` in src/analyze.ts).
pub fn rank(entry: &Value) -> (bool, Option<u64>) {
    (!entry["analysis"]["diagnostics"].as_array().is_some_and(|ds| ds.iter().any(fails)), entry["at"].as_u64())
}

/// The entry a build reads where no URL names a database: the newest that types the statement, else
/// the newest error.
pub fn newest_entry(queries: &Path, statement: &str) -> Option<Value> {
    entries(queries, statement).filter_map(|p| read_entry(&p)).max_by_key(rank)
}

/// A TTL hit can answer from the current entry, but cannot change the offline choice.
pub fn needs_recheck(file: &Path, entry: Option<&Value>, schema: &str, read: SystemTime) -> bool {
    if let Some(e) = entry {
        if e["schema"] == schema {
            return false;
        }
        if e["at"].as_u64().is_some_and(|at| at >= millis(read)) || previous(e).is_some_and(|p| p["schema"] == schema) {
            return true;
        }
    }
    // Another URL could supply an answer even when the requesting URL has none.
    siblings(file).next().is_some()
}

fn siblings(file: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    let dir = file.parent().unwrap_or(Path::new("."));
    let key = file.file_name().and_then(|n| n.to_str()?.split_once('-')).map_or("", |(k, _)| k);
    entries(dir, key).filter(move |p| p != file)
}

fn previous(entry: &Value) -> Option<&Value> {
    let old = entry.get("previous")?;
    (valid(old) && old["dialect"] == entry["dialect"] && old["schema"] != entry["schema"] && !old["schema"].as_str()?.starts_with("unverified ")).then_some(old)
}

fn analyzed_at(entry: &Value) -> u64 {
    entry["analyzedAt"].as_u64().or_else(|| entry["at"].as_u64()).unwrap_or(0)
}

/// Only a live fingerprint supplies a destination. A cached one may read the current answer,
/// but cannot select a sibling that appeared after the decision not to recheck.
pub fn matching(destination: Option<&Path>, own: Option<&Value>, dialect: Dialect, schema: &str) -> Option<Value> {
    let own = own.filter(|e| e["dialect"] == dialect.name());
    if let Some(entry) = own.filter(|e| e["schema"] == schema) {
        return Some(entry["analysis"].clone());
    }
    let file = destination?;
    let mut best = own.and_then(previous).filter(|e| e["schema"] == schema).cloned();
    for path in siblings(file) {
        let Some(entry) = read_entry(&path).filter(|e| e["dialect"] == dialect.name()) else { continue };
        let hit = if entry["schema"] == schema { Some(&entry) } else { previous(&entry).filter(|e| e["schema"] == schema) };
        if let Some(hit) = hit.filter(|hit| best.as_ref().is_none_or(|b| analyzed_at(hit) > analyzed_at(b))) {
            best = Some(hit.clone());
        }
    }
    let mut hit = best?;
    hit["analyzedAt"] = json!(analyzed_at(&hit));
    publish(file, own, Some(hit.clone()));
    Some(hit["analysis"].take())
}

pub fn write_entry(file: &Path, observed: Option<&Value>, dialect: Dialect, schema: &str, analysis: &Value) {
    publish(file, observed, Some(json!({"version": ENTRY_VERSION, "dialect": dialect.name(), "schema": schema, "analysis": analysis})));
}

pub fn forget_entry(file: &Path, observed: Option<&Value>) {
    publish(file, observed, None);
}

// The same short critical section as in src/analyze.ts. Readers need no lock.
struct Lock(PathBuf);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

fn acquire(path: PathBuf) -> Option<Lock> {
    for delay in [1, 2, 4, 8, 16] {
        match fs::create_dir(&path) {
            Ok(()) => return Some(Lock(path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return None,
        }
        if fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|m| m.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(60)) {
            let _ = fs::remove_dir(&path);
        }
        std::thread::sleep(Duration::from_millis(delay));
    }
    None
}

fn publish(file: &Path, observed: Option<&Value>, next: Option<Value>) {
    let Some(dir) = file.parent() else { return };
    let Some(cache) = dir.parent() else { return };
    let Some((statement, _)) = file.file_name().and_then(|n| n.to_str()).and_then(|n| n.split_once('-')) else { return };
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let Some(_lock) = acquire(cache.join("queries.lock")) else { return };
    // Do not promote an old answer over a concurrent write, or delete that write on refusal.
    if read_entry(file).as_ref() != observed {
        return;
    }
    let Some(mut entry) = next else {
        let _ = fs::remove_file(file);
        return;
    };
    entry["at"] = json!(millis(SystemTime::now()));
    entry.as_object_mut().unwrap().remove("previous");
    if let Some(old) = observed.filter(|e| e["dialect"] == entry["dialect"]) {
        let keep = if old["schema"] == entry["schema"] || old["schema"].as_str().unwrap().starts_with("unverified ") { previous(old) } else { Some(old) };
        if let Some(mut prior) = keep.filter(|e| e["schema"] != entry["schema"]).cloned() {
            prior.as_object_mut().unwrap().remove("previous");
            entry["previous"] = prior;
        }
    }
    let ignore = cache.join(".gitignore");
    if !ignore.exists() {
        let _ = fs::write(ignore, "# reylo's cache: written by the type check, the build steps and the migrations; never committed.\n*\n");
    }
    // Threads of one build can write the same statement. Only the creator owns the temporary
    // file, and only a successful rename publishes the pair or permits eviction.
    let mut index = listing(dir);
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let tmp = file.with_extension(format!("json.{}.{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let Ok(mut out) = fs::File::create_new(&tmp) else { return };
    let written = writeln!(out, "{entry}");
    drop(out);
    if written.is_err() || fs::rename(&tmp, file).is_err() {
        let _ = fs::remove_file(tmp);
        return;
    }
    // Older build scripts did not bound the set. Trim it on replacements too, errors first, so that
    // builds on databases without the tables never evict the analysis an offline build reads.
    let files = index.statements.entry(statement.to_owned()).or_default();
    if !files.iter().any(|p| p == file) {
        files.push(file.to_owned());
    }
    if files.len() > ENTRIES_KEPT {
        let mut oldest = files.iter().filter(|p| p.as_path() != file).map(|p| (read_entry(p).as_ref().map(rank), p.clone())).collect::<Vec<_>>();
        oldest.sort();
        for (_, path) in oldest.iter().take(oldest.len() - ENTRIES_KEPT + 1) {
            if fs::remove_file(path).is_ok() {
                files.retain(|p| p != path);
            }
        }
    }
    index.modified = fs::metadata(dir).and_then(|m| m.modified()).ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_promotion_cannot_replace_a_newer_analysis() {
        let dir = std::env::temp_dir().join(format!("reylo-cache-{}", std::process::id()));
        let queries = dir.join("queries");
        let file = queries.join("statement-server.json");
        let dialect = Dialect::Postgres;
        let write = |schema: &str| write_entry(&file, read_entry(&file).as_ref(), dialect, schema, &json!({"diagnostics": [], "of": schema}));
        write("a");
        write("b");
        let before = read_entry(&file);
        let later = SystemTime::now() + Duration::from_secs(1);
        assert!(needs_recheck(&file, before.as_ref(), "a", later));
        assert!(!needs_recheck(&file, before.as_ref(), "b", later));
        assert!(!needs_recheck(&file, before.as_ref(), "c", later));
        write("c");
        assert_eq!(matching(Some(&file), before.as_ref(), dialect, "a").unwrap()["of"], "a");
        forget_entry(&file, before.as_ref());
        let current = read_entry(&file).unwrap();
        assert_eq!(current["schema"], "c");
        assert_eq!(current["previous"]["schema"], "b");
        assert!(current["previous"].get("previous").is_none());
        assert!(matching(Some(&file), Some(&current), dialect, "a").is_none());
        assert!(matching(None, Some(&current), dialect, "b").is_none());
        assert_eq!(matching(None, Some(&current), dialect, "c").unwrap()["of"], "c");
        assert_eq!(matching(Some(&file), Some(&current), dialect, "b").unwrap()["of"], "b");
        assert_eq!(newest_entry(&queries, "statement").unwrap()["schema"], "b");
        for i in 0..6 {
            let other = queries.join(format!("statement-{i}.json"));
            write_entry(&other, None, dialect, "d", &json!({"diagnostics": []}));
            assert!(other.exists());
        }
        assert_eq!(fs::read_dir(&queries).unwrap().count(), ENTRIES_KEPT);
        let existing = queries.join("statement-5.json");
        fs::copy(&existing, queries.join("statement-legacy.json")).unwrap();
        write_entry(&existing, read_entry(&existing).as_ref(), dialect, "e", &json!({"diagnostics": []}));
        assert_eq!(fs::read_dir(&queries).unwrap().count(), ENTRIES_KEPT);
        assert_eq!(read_entry(&existing).unwrap()["previous"]["schema"], "d");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_error_answers_only_where_no_database_typed_the_statement() {
        let queries = std::env::temp_dir().join(format!("reylo-cached-errors-{}", std::process::id()));
        fs::create_dir_all(&queries).unwrap();
        let error = |code: u64| json!([{"message": "relation \"users\" does not exist", "start": 0, "length": 1, "code": code, "server_code": "42P01"}]);
        let write = |server: &str, at: u64, diagnostics: Value| fs::write(queries.join(format!("s-{server}.json")), json!({"version": ENTRY_VERSION, "dialect": "postgres", "schema": server, "at": at, "analysis": {"diagnostics": diagnostics}}).to_string()).unwrap();
        let answers = || newest_entry(&queries, "s").unwrap()["schema"].as_str().unwrap().to_string();
        write("empty", 1, error(6));
        assert_eq!(answers(), "empty");
        write("dev", 2, json!([]));
        assert_eq!(answers(), "dev");
        write("empty", 3, error(6));
        assert_eq!(answers(), "dev");
        // The dev database refuses it now, so its own older analysis is gone.
        write("dev", 4, error(6));
        assert_eq!(answers(), "dev");
        #[cfg(feature = "postgres")]
        {
            write("dev", 4, error(reylo_engine::postgres::DATE_STYLE.into()));
            write("empty", 5, error(6));
            assert_eq!(answers(), "dev");
        }
        // Nor do errors evict it.
        write("dev", 4, json!([]));
        for i in 0..6 {
            write_entry(&queries.join(format!("s-{i}.json")), None, Dialect::Postgres, "none", &json!({"diagnostics": error(6)}));
        }
        assert_eq!(fs::read_dir(&queries).unwrap().count(), ENTRIES_KEPT);
        assert_eq!(answers(), "dev");
        fs::remove_dir_all(queries).unwrap();
    }

    #[test]
    fn a_sibling_arriving_after_the_ttl_check_needs_a_live_fingerprint() {
        let dir = std::env::temp_dir().join(format!("reylo-late-sibling-{}", std::process::id()));
        let own = dir.join("queries/statement-own.json");
        let other = dir.join("queries/statement-other.json");
        assert!(!needs_recheck(&own, None, "a", SystemTime::now()));
        write_entry(&other, None, Dialect::Postgres, "a", &json!({"diagnostics": []}));
        assert!(matching(None, None, Dialect::Postgres, "a").is_none());
        assert!(!own.exists());
        assert!(matching(Some(&own), None, Dialect::Postgres, "a").is_some());
        assert!(own.exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
