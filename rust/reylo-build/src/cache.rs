//! The query cache shared by the generators, build scripts and macros. Keep the format and
//! retention in step with src/analyze.ts. Only the top level answers without a live fingerprint.

use reylo_engine::Dialect;
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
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

fn entries(queries: &Path, statement: &str) -> impl Iterator<Item = PathBuf> {
    let prefix = format!("{statement}-");
    fs::read_dir(queries).into_iter().flatten().flatten().filter_map(move |e| {
        let name = e.file_name();
        let name = name.to_str()?;
        (name.starts_with(&prefix) && name.ends_with(".json")).then(|| e.path())
    })
}

pub fn newest_entry(queries: &Path, statement: &str) -> Option<Value> {
    entries(queries, statement).filter_map(|p| read_entry(&p)).max_by_key(|e| e["at"].as_u64())
}

/// A process with a still-trusted fingerprint must not promote history over another process's
/// newer write without asking the database again.
#[cfg(any(feature = "generate", feature = "postgres", feature = "mysql"))]
pub fn changed_since(entry: Option<&Value>, schema: &str, read: SystemTime) -> bool {
    entry.is_some_and(|e| e["schema"] != schema && e["at"].as_u64().is_some_and(|at| at >= millis(read)))
}

fn previous(entry: &Value) -> Option<&Value> {
    let old = entry.get("previous")?;
    (valid(old) && old["dialect"] == entry["dialect"] && old["schema"] != entry["schema"] && !old["schema"].as_str()?.starts_with("unverified ")).then_some(old)
}

fn analyzed_at(entry: &Value) -> u64 {
    entry["analyzedAt"].as_u64().or_else(|| entry["at"].as_u64()).unwrap_or(0)
}

/// Keep the URL's own current hit read-only. On a switch, prefer the most recently analyzed
/// matching answer, without changing another URL's offline choice.
pub fn matching(file: &Path, own: Option<&Value>, dialect: Dialect, schema: &str) -> Option<Value> {
    let own = own.filter(|e| e["dialect"] == dialect.name());
    if let Some(entry) = own.filter(|e| e["schema"] == schema) {
        return Some(entry["analysis"].clone());
    }
    let statement = file.file_name()?.to_str()?.split_once('-')?.0;
    let mut best = own.and_then(previous).filter(|e| e["schema"] == schema).cloned();
    for path in entries(file.parent()?, statement).filter(|p| p != file) {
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
    let Some(_lock) = acquire(dir.join(format!("{statement}.lock"))) else { return };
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
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let tmp = file.with_extension(format!("json.{}.{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let Ok(mut out) = fs::File::create_new(&tmp) else { return };
    let written = writeln!(out, "{entry}");
    drop(out);
    if written.is_err() || fs::rename(&tmp, file).is_err() {
        let _ = fs::remove_file(tmp);
        return;
    }
    // Older build scripts did not bound the set. Trim it on replacements too.
    let others = entries(dir, statement).filter(|p| p != file).collect::<Vec<_>>();
    if others.len() >= ENTRIES_KEPT {
        let mut oldest = others.into_iter().map(|p| (read_entry(&p).and_then(|e| e["at"].as_u64()), p)).collect::<Vec<_>>();
        oldest.sort();
        for (_, path) in oldest.iter().take(oldest.len() - ENTRIES_KEPT + 1) {
            let _ = fs::remove_file(path);
        }
    }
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
        write("c");
        assert_eq!(matching(&file, before.as_ref(), dialect, "a").unwrap()["of"], "a");
        forget_entry(&file, before.as_ref());
        let current = read_entry(&file).unwrap();
        assert_eq!(current["schema"], "c");
        assert_eq!(current["previous"]["schema"], "b");
        assert!(current["previous"].get("previous").is_none());
        assert!(matching(&file, Some(&current), dialect, "a").is_none());
        assert_eq!(matching(&file, Some(&current), dialect, "b").unwrap()["of"], "b");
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
}
