//! `reylo generate:typescript`: every `.sql` file the paths name, written into one TypeScript
//! module of an export each, using the same module emitter (`crate::ts_module`) as every JS
//! bundler and the same TypeScript type renderer (`crate::typescript`) as `reylo analyze`.

use crate::analyze::{Lease, Session, SessionKey, Sessions};
use crate::ts_drivers::{
    drivers_problem, geojson_types_problem, installed_drivers, library_problem, normalize_path, package_dir_or_self,
    relative_posix,
};
use crate::ts_module::{
    compiled_text, define_fn, marks_of, module_definition, module_imports, module_libraries, place, DefinitionNames,
    ModuleInput,
};
use crate::typescript::{
    analysis_with_bases, cardinality_type, export_name, full_doc_comment, full_module_types, items, js_string,
    leading_comment, reylo_import, standard_query, statement_after, strip_comments, without_mark, TypeOptions, RESERVED, UNTYPED,
};
use reylo_build::generate::{cacheable, forget_entry, matching, needs_recheck, newest_entry, read_entry, write_entry};
use reylo_engine::project::{self, Project};
use reylo_engine::{Failure, Program};
use reylo_engine_core::dialect::Dialect;
use reylo_migrate::commands::paint;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const ANALYSES: u32 = 3;
/// The checks running at which a database's witness may move before it is no longer read.
const WITNESS_MOVES: u32 = 3;
const SCHEMA_TTL: Duration = Duration::from_secs(5);

pub(crate) const USAGE: &str = "Usage: reylo generate:typescript <file.sql | directory | 'glob'> ...
                      --out <file.ts> [--url <url>]

Writes every .sql file's query into one TypeScript module, typed by the
project's database, or the one --url names. Each is an export named after its
file in camelCase: get_user.sql is getUser, with getUser.Params and
getUser.Row as its types. Two files with one name fail.

A directory is searched for .sql files, skipping node_modules, dist, build, out,
target, coverage, hidden directories, the project's reylo directory and what
git ignores, unless the directory named is one of them. A glob in quotes is
expanded by Reylo.

The module imports reylo's run time and needs no build step or content mapper.
It takes the drivers the package it is written into, or any other package of its
workspace, declares, or those js.drivers names in the project file. Exits with 1
when any statement fails, writing nothing.";

/// The first line of the file the generator writes, checked before overwriting an existing file.
const MARK: &str = "// Written by `reylo generate:typescript`";
/// The headers earlier versions wrote, still accepted when overwriting an existing file.
const OLD_MARKS: [&str; 2] = ["// Written by `reylo generate -g typescript`", "// Written by `reylo generate typescript`"];

/// `reylo generate:typescript`, from `engine/cli/src/lib.rs`.
pub(crate) fn run(paths: &[String], out: Option<&str>, url: Option<&str>) -> i32 {
    if paths.is_empty() {
        return usage("name the .sql files, the directories or a glob to read, as 'src/**/*.sql'");
    }
    let Some(out_arg) = out else {
        return usage("name the file to write with --out, as --out src/queries.ts");
    };
    let ext = Path::new(out_arg).extension().and_then(|e| e.to_str()).unwrap_or("");
    if ext != "ts" && ext != "mts" {
        return usage(&format!("--out names a .ts or .mts file, not {out_arg}"));
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let resolved_url = match url {
        None => None,
        Some(u) => match named_url(u, &cwd) {
            Ok(r) => Some(r),
            Err(problem) => return usage(&problem),
        },
    };
    let out_path = normalize_path(&cwd.join(out_arg));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    match runtime.block_on(generate(paths, &out_path, &cwd, resolved_url.as_deref())) {
        Ok(changed) => {
            let shown = relative_posix(&cwd, &out_path);
            if changed {
                println!("{} Wrote {shown}", paint("green", "✓"));
            } else {
                println!("{}", paint("dim", &format!("» No change to {shown}")));
            }
            0
        }
        Err(errors) => {
            for line in errors {
                eprintln!("{} {line}", paint("bold red", "✗"));
            }
            1
        }
    }
}

fn usage(message: &str) -> i32 {
    eprintln!("reylo generate:typescript: {message} (reylo generate:typescript --help)");
    2
}

fn named_url(url: &str, cwd: &Path) -> Result<String, String> {
    let Some(dialect) = project::dialect_of(url) else {
        return Err("--url names no database Reylo reads: it reads postgres://, postgresql://, mysql://, sqlserver://, file: and sqlite: URLs, SQL Server's ADO.NET connection strings (Server=…;Database=…), and for ClickHouse clickhouse+http:// or clickhouse+https://".into());
    };
    if dialect != Dialect::Sqlite {
        return Ok(url.to_string());
    }
    // Written out as its entries are named, so that it reads those of the project's own URL for the file.
    let path = project::sqlite_name(url, cwd).map_err(|why| format!("--url {url} is no SQLite file Reylo reads: {why}"))?;
    Ok(if path == ":memory:" {
        url.to_string()
    } else {
        reylo_engine_core::url::sqlite_url(&path, reylo_engine_core::url::query(url))
    })
}

struct GeneratedQuery {
    text: String,
    types: Vec<String>,
    imports: Vec<String>,
    libraries: Vec<String>,
    geojson: bool,
}

/// Pooled database sessions + project cache for one `reylo generate:typescript` run.
struct Runner {
    cwd: PathBuf,
    env: HashMap<String, String>,
    given_url: Option<String>,
    projects: HashMap<PathBuf, Result<Project, String>>,
    sessions: Sessions<Cached>,
    /// The connection the last query analyzed its statement through, with the database it reads:
    /// on SQLite, the file's, for a short window of queries that analyze one after another
    /// ([`Lease`]). Every other query lets it go ([`query_of`]).
    lease: Option<(SessionKey, Lease)>,
    warned_unverified: HashSet<String>,
}

/// A schema read and its witness never outlive the session that read them.
struct Cached {
    opened: Result<Session, Failure>,
    package: PathBuf,
    schema: Option<(Option<reylo_engine::Schema>, SystemTime)>,
    witness: Option<Witness>,
}

impl Runner {
    fn new(cwd: PathBuf, given_url: Option<String>) -> Self {
        let env: HashMap<String, String> = std::env::vars_os()
            .map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned()))
            .collect();
        Runner { cwd, env, given_url, projects: HashMap::new(), sessions: Sessions::default(), lease: None, warned_unverified: HashSet::new() }
    }
}

/// Generates the single TypeScript module for `inputs` at `out`, returning `Ok(changed)`.
async fn generate(inputs: &[String], out: &Path, base: &Path, url: Option<&str>) -> Result<bool, Vec<String>> {
    let found = reylo_build::files::gather(inputs, base)?;
    let mut errors: Vec<String> = Vec::new();
    let mut named: BTreeMap<String, PathBuf> = BTreeMap::new();
    for file in &found {
        let where_file = relative_posix(base, file);
        let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        match export_name(stem) {
            None => errors.push(format!("{where_file}: {} is no export's name: name the file with letters, digits and underscores, starting with a letter, as get_user.sql", js_string(stem))),
            Some(name) if RESERVED.contains(&name.as_str()) => errors.push(format!("{where_file}: {name} is a word JavaScript reserves: rename the file")),
            Some(name) => {
                if let Some(first) = named.get(&name) {
                    errors.push(format!("{} and {where_file} are both the export {name}: rename one", relative_posix(base, first)));
                } else {
                    named.insert(name, file.clone());
                }
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }

    let mut runner = Runner::new(base.to_path_buf(), url.map(str::to_string));
    let mut queries: Vec<GeneratedQuery> = Vec::new();
    for (name, file) in &named {
        match query_of(&mut runner, name, file, base, out).await {
            Ok(q) => queries.push(q),
            Err(errs) => errors.extend(errs),
        }
    }
    runner.lease = None;
    if !errors.is_empty() {
        return Err(errors);
    }

    let decimal_imports: HashSet<&str> = queries
        .iter()
        .flat_map(|q| q.imports.iter().map(String::as_str))
        .filter(|i| i.starts_with("import ReyloDecimal "))
        .collect();
    if decimal_imports.len() > 1 {
        return Err(vec!["the queries' projects name different decimal libraries in js.codecs.decimal: generate each project's queries into a file of its own".into()]);
    }

    let out_dir = out.parent().unwrap_or(base);
    let mut unique_libs: Vec<&str> = Vec::new();
    for q in &queries {
        for lib in &q.libraries {
            if !unique_libs.contains(&lib.as_str()) {
                unique_libs.push(lib.as_str());
            }
        }
    }
    let mut problems: Vec<String> = Vec::new();
    for lib in unique_libs {
        if let Some(p) = library_problem(lib, out_dir) {
            problems.push(p);
        }
    }
    if queries.iter().any(|q| q.geojson) {
        if let Some(p) = geojson_types_problem(out_dir) {
            problems.push(p);
        }
    }
    if !problems.is_empty() {
        let out_shown = relative_posix(base, out);
        return Err(problems.into_iter().map(|p| format!("{out_shown}: {p}")).collect());
    }

    let out_pkg = package_dir_or_self(out_dir, &runner.env);
    let from: Vec<String> = inputs
        .iter()
        .map(|input| {
            let p = relative_posix(&out_pkg, &base.join(input));
            let trailing_sep = input.ends_with('/') || (cfg!(windows) && input.ends_with('\\'));
            if trailing_sep && p != "." { format!("{p}/") } else { p }
        })
        .collect();

    let all_type_refs: Vec<&str> = queries.iter().flat_map(|q| q.types.iter().map(String::as_str)).collect();
    let mut unique_imports: Vec<&str> = Vec::new();
    for q in &queries {
        for imp in &q.imports {
            if !unique_imports.contains(&imp.as_str()) {
                unique_imports.push(imp.as_str());
            }
        }
    }
    let mut lines: Vec<String> = vec![
        format!("{MARK} from {}: edit the queries and run it again, never this file.", from.join(", ")),
        r#"import * as reylo from "reylo/module";"#.to_string(),
        reylo_import(&all_type_refs),
    ];
    for imp in unique_imports {
        lines.push(imp.to_string());
    }
    for q in &queries {
        lines.push(format!("\n{}", q.text));
    }
    lines.push(String::new());
    let text = lines.join("\n");
    write_output(out, &text, &relative_posix(base, out))
}

async fn query_of(runner: &mut Runner, name: &str, file: &Path, base: &Path, out: &Path) -> Result<GeneratedQuery, Vec<String>> {
    // The connection the last query analyzed through passes to this one only where this one reads
    // the same database, and back to the runner only from a query that analyzed its statement
    // through it and is written: one that finds its statement cached or reads no database lets it
    // go, and so does one that fails, since a run with an error writes nothing.
    let mut carried = runner.lease.take();
    let where_file = relative_posix(base, file);
    let bytes = std::fs::read(file).map_err(|e| vec![format!("{where_file}: cannot read it: {e}")])?;
    let sql = String::from_utf8(bytes).map_err(|_| vec![format!("{where_file}: cannot read it: {where_file} is not UTF-8: save it as UTF-8")])?;
    let dir = file.parent().unwrap_or(base);
    let project = match runner.projects.entry(dir.to_path_buf()).or_insert_with(|| Project::resolve_from(dir, &runner.cwd, runner.env.clone())) {
        Ok(p) => p,
        Err(msg) => return Err(vec![format!("{where_file}: {msg}")]),
    };

    // Extract project settings we need before mutably borrowing `runner.sessions`.
    let project_root = project.root.clone();
    let package = project.package.clone();
    let project_file_path = project.file.clone();
    let project_file_shown = project.file.as_deref().map(|f| relative_posix(base, f)).unwrap_or_else(|| ".reylo.yaml".into());
    let cache_dir = project.home().map_err(|msg| vec![format!("{where_file}: {msg}")])?.join(".cache");
    let options = TypeOptions::new(&project.config);
    project.need("js.drivers").map_err(|msg| vec![format!("{where_file}: {msg}")])?;
    let configured_drivers = project.config.js.drivers.clone();
    let strict_params = project.strict_params();
    let sqlcommenter = project.config.sqlcommenter.unwrap_or(true);
    let has_geometry_codec = project.config.js.codecs.geometry.is_some();
    let url_runs_command = project.url_runs_command();
    let missing_url = project.missing_url();
    let require_live = project.require_live().map_err(|msg| vec![format!("{where_file}: {msg}")])?;
    // A command the URL runs may take a while, and wait on a person.
    if url_runs_command && runner.given_url.is_none() {
        carried = None;
    }

    let (resolved_url, url_source, given) = if let Some(u) = &runner.given_url {
        (Some(u.clone()), "--url".to_string(), true)
    } else {
        match project.analysis_url() {
            Ok(Some((u, src))) if !u.is_empty() => (Some(u), src, false),
            Ok(_) => (None, String::new(), false),
            Err(msg) => return Err(vec![format!("{where_file}: {msg}")]),
        }
    };

    // Determine dialect and analyze (live with session pooling, or offline from reylo/.cache/).
    let (dialect, raw_analysis) = match resolved_url {
        None if require_live => return Err(vec![format!("{where_file}: REYLO_REQUIRE_LIVE=1: {missing_url}")]),
        None => {
            carried = None;
            let Some((d, entry)) = offline_any_dialect(&cache_dir, &sql) else {
                return Err(vec![format!("{where_file}: {missing_url}")]);
            };
            if let Some(drivers) = &configured_drivers {
                let raw_yaml = project_file_path.as_deref().and_then(|p| std::fs::read_to_string(p).ok());
                if let Some(problem) = drivers_problem(drivers, d, &project_file_shown, raw_yaml.as_deref()) {
                    return Err(vec![format!("{where_file}: {problem}")]);
                }
            }
            warn_unverified(&mut runner.warned_unverified, "no database URL is set", &project_root, &cache_dir, &entry);
            (d, entry["analysis"].clone())
        }
        Some(url) => {
            let Some(dialect) = project::dialect_of(&url) else {
                return Err(vec![format!("{where_file}: Cannot tell the database from the URL ({url_source}): reylo reads postgres://, postgresql://, mysql://, sqlserver://, file: and sqlite: URLs, SQL Server's ADO.NET connection strings (Server=…;Database=…), and for ClickHouse clickhouse+http:// or clickhouse+https://, the URL of its HTTP interface.")]);
            };
            let url_base = if given { runner.cwd.clone() } else { project_root.clone() };
            if dialect == Dialect::Sqlite {
                if let Err(why) = project::sqlite_path(&url, &url_base) {
                    return Err(vec![format!("{where_file}: Cannot read the SQLite URL {url} ({url_source}): {why}.")]);
                }
            }
            // Validate `js.drivers` if declared.
            if let Some(drivers) = &configured_drivers {
                let raw_yaml = project_file_path.as_deref().and_then(|p| std::fs::read_to_string(p).ok());
                if let Some(problem) = drivers_problem(drivers, dialect, &project_file_shown, raw_yaml.as_deref()) {
                    return Err(vec![format!("{where_file}: {problem}")]);
                }
            }
            let session_key = SessionKey::new(url.clone(), dialect, &url_base, project, given);
            // Another database's connection is let go before this one's session opens.
            let mut lease = carried.take().filter(|(leased, _)| *leased == session_key).map_or_else(Lease::default, |(_, lease)| lease);
            let mut analyzed = false;
            let cached = runner.sessions.get_or_open(&session_key, async {
                let mut opened = Session::open(dialect, &url, &url_base, &package).await;
                if matches!(opened, Err(Failure::Refused(_))) && !given && url_runs_command {
                    if let Ok(Some((fresh, _))) = project.analysis_url() {
                        opened = Session::open(dialect, &fresh, &url_base, &package).await;
                    }
                }
                Cached { opened, package: package.clone(), schema: None, witness: None }
            }).await;
            // Share the connection, not the previous package's permission to read its disk
            // cache without a fresh fingerprint. The schema may have changed in between.
            if cached.package != package {
                cached.package = package;
                cached.schema = None;
                cached.witness = None;
                if let Ok(session) = &mut cached.opened {
                    session.forget();
                }
            }
            let stmt_key = statement_key(dialect, &sql);
            let queries_dir = cache_dir.join("queries");
            let server = cache_server_id(dialect, &url, &url_base);
            let own_cache = queries_dir.join(format!("{stmt_key}-{}.json", &sha256_hex(&server)[..16]));

            let analysis_result = match &mut cached.opened {
                Err(failure) => Err(failure.clone()),
                Ok(session) => {
                    let entry = read_entry(&own_cache);
                    let started = SystemTime::now();
                    let mut destination = None;
                    // Read live schema fingerprint + stamp, trusting a cached read for SCHEMA_TTL.
                    let schema_res: Result<Option<reylo_engine::Schema>, Failure> = match &cached.schema {
                        Some((cached, at)) if at.elapsed().is_ok_and(|age| age < SCHEMA_TTL)
                            && !cached.as_ref().is_some_and(|s| needs_recheck(&own_cache, entry.as_ref(), &s.fingerprint, *at)) => Ok(cached.clone()),
                        _ => match session.schema(&mut lease).await {
                            Ok(s) => {
                                destination = Some(own_cache.as_path());
                                if let Some((Some(prev), _)) = &cached.schema {
                                    if prev != &s {
                                        session.forget();
                                    }
                                }
                                let next = Some(s);
                                cached.schema = Some((next.clone(), started));
                                Ok(next)
                            }
                            Err(Failure::Unreachable(why)) => Err(Failure::Unreachable(why)),
                            Err(_) => {
                                cached.schema = Some((None, started));
                                Ok(None)
                            }
                        },
                    };
                    match schema_res {
                        Err(e) => Err(e),
                        Ok(mut live_schema) => {
                            let cached_hit = live_schema.as_ref().and_then(|s| matching(destination, entry.as_ref(), dialect, &s.fingerprint));
                            if let Some(hit) = cached_hit {
                                Ok(hit)
                            } else {
                                analyzed = true;
                                let mut final_val: Option<Value> = None;
                                let mut err_out: Option<Failure> = None;
                                for attempt in 1..=ANALYSES {
                                    let label = live_schema.as_ref().map(|s| s.fingerprint.as_str());
                                    match session.analyze_for(&sql, label, &mut lease).await {
                                        Err(e) => {
                                            err_out = Some(e);
                                            break;
                                        }
                                        Ok((mut a, kept, after, again)) => {
                                            if a.diagnostics.is_empty() {
                                                if let Ok(planned) = session.scans(&sql, &a, &mut lease).await {
                                                    reylo_engine::scans::note(&mut a, &planned.scans, dialect.title());
                                                }
                                            }
                                            let val = serde_json::to_value(&a).unwrap_or(Value::Null);
                                            let refused = items(&val["diagnostics"]).iter().any(|d| d["code"].as_u64().is_some_and(|c| UNTYPED.contains(&c)));
                                            // Recheck schema fingerprint + stamp after analysis so we
                                            // never store an analysis under a schema it wasn't checked against.
                                            let now_schema = if dialect == Dialect::Clickhouse {
                                                after.map(|fp| reylo_engine::Schema { fingerprint: fp, stamp: None }).or_else(|| live_schema.clone())
                                            } else if live_schema.is_some() {
                                                let known = cached.witness.take();
                                                let seen = if Witness::asked(known.as_ref()) { session.witness(&url).await } else { None };
                                                if let Some(held) = Witness::held(known.as_ref(), seen.as_deref()) {
                                                    cached.witness = Some(held);
                                                    live_schema.clone()
                                                } else {
                                                    let read = session.schema(&mut lease).await.ok();
                                                    cached.witness = Some(Witness::after(known, seen, read.is_some()));
                                                    read
                                                }
                                            } else {
                                                None
                                            };
                                            let moved = live_schema.is_some() && now_schema.is_some() && now_schema != live_schema;
                                            let replica_retry = !kept && again;
                                            if moved || replica_retry {
                                                session.forget();
                                                if moved {
                                                    live_schema = now_schema;
                                                    cached.schema = Some((live_schema.clone(), started));
                                                }
                                                if attempt < ANALYSES && again {
                                                    continue;
                                                }
                                                final_val = Some(val);
                                                break;
                                            }
                                            if refused {
                                                forget_entry(&own_cache, entry.as_ref());
                                            } else if kept && cacheable(dialect, &val) {
                                                if let Some(ref s) = live_schema {
                                                    if now_schema.as_ref() == Some(s) {
                                                        write_entry(&own_cache, entry.as_ref(), dialect, &s.fingerprint, &val);
                                                    }
                                                }
                                            }
                                            final_val = Some(val);
                                            break;
                                        }
                                    }
                                }
                                match (final_val, err_out) {
                                    (Some(v), _) => Ok(v),
                                    (_, Some(e)) => Err(e),
                                    (None, None) => unreachable!(),
                                }
                            }
                        }
                    }
                }
            };
            // A query that analyzed passes its connection on, until the window is done.
            carried = (analyzed && lease.continues()).then_some((session_key, lease));
            match analysis_result {
                Ok(val) => (dialect, val),
                Err(Failure::Unreachable(why)) if require_live => {
                    let reason = cannot_connect(dialect, &url, &url_base, &url_source, &why);
                    return Err(vec![format!("{where_file}: REYLO_REQUIRE_LIVE=1: {reason}")]);
                }
                Err(Failure::Unreachable(why)) => {
                    match offline_fallback(runner, &cache_dir, &project_root, dialect, &url, &url_base, &url_source, given, &sql, &where_file, &why) {
                        Ok(val) => (dialect, val),
                        Err(err) => return Err(vec![err]),
                    }
                }
                Err(other) => return Err(vec![format!("{where_file}: {other}")]),
            }
        }
    };

    let analysis = analysis_with_bases(&raw_analysis);
    if let Some(d) = items(&analysis["diagnostics"]).iter().find(|d| matches!(d["code"].as_u64(), Some(20 | 21))) {
        return Err(vec![format!("{where_file}: {}", d["message"].as_str().unwrap_or_default())]);
    }
    if let Some(d) = items(&analysis["diagnostics"]).iter().find(|d| d["code"].as_u64().is_some_and(|c| UNTYPED.contains(&c))) {
        let start = d["start"].as_u64().unwrap_or(0) as usize;
        return Err(vec![format!("{where_file}:{}: {}", place(&sql, start), d["message"].as_str().unwrap_or_default())]);
    }

    let (params, placeholders): (Vec<String>, Vec<(String, usize, usize)>) = if dialect == Dialect::Mysql {
        let p_names: Vec<String> = items(&analysis["params"]).iter().map(|p| p["name"].as_str().unwrap_or_default().to_string()).collect();
        let order = items(&analysis["rewritten"]["order"]);
        let spans = items(&analysis["rewritten"]["spans"]);
        let phs: Vec<(String, usize, usize)> = spans
            .iter()
            .enumerate()
            .filter_map(|(k, sp)| {
                let arr = sp.as_array()?;
                let n = order.get(k)?.as_str()?.to_string();
                Some((n, arr.first()?.as_u64()? as usize, arr.get(1)?.as_u64()? as usize))
            })
            .collect();
        (p_names, phs)
    } else {
        // Mask a leading UTF-8 BOM with three spaces so byte offsets stay aligned with `sql`, as
        // `engine/core/src/api.rs` does before lexing.
        let masked;
        let lex_input = if let Some(rest) = sql.strip_prefix('\u{feff}') {
            masked = format!("   {rest}");
            masked.as_str()
        } else {
            sql.as_str()
        };
        match reylo_engine_core::lex::lex(lex_input, dialect) {
            Ok(lexed) => (lexed.params, lexed.placeholders.into_iter().map(|p| (p.name, p.start, p.end)).collect()),
            Err(e) => return Err(vec![format!("{where_file}: {}", e.message)]),
        }
    };

    let compiled = compiled_text(&analysis);
    let marks = marks_of(&analysis, &compiled, dialect);
    let source = relative_posix(&project_root, file);
    let drivers = installed_drivers(dialect, Some(out), Some(dir), configured_drivers.as_deref(), true);
    let input = ModuleInput {
        analysis: &analysis,
        raw: &sql,
        params: &params,
        marks,
        source: &source,
        dialect,
        codecs: &options.codecs,
        sqlcommenter,
        allow_nested_arrays: options.allow_nested_arrays,
        drivers: drivers.as_deref(),
    };
    let libs = module_libraries(&input);
    for lib in &libs {
        if let Some(missing) = library_problem(lib, dir) {
            return Err(vec![format!("{where_file}: {missing}")]);
        }
    }

    let types = full_module_types(
        &sql,
        &analysis,
        dialect,
        &placeholders,
        strict_params,
        &project_file_shown,
        &options,
    )
    .map_err(|e| vec![format!("{where_file}: {e}")])?;
    if !types.diagnostics.is_empty() {
        return Err(types.diagnostics.iter().map(|d| format!("{where_file}:{}: {}", place(&sql, d.start), d.message)).collect());
    }

    let mi = module_imports(&input);
    let def_names = DefinitionNames {
        raw: js_string(&sql),
        sql: js_string(&compiled),
        params: json!(params).to_string(),
        piece_prefix: "reylo.",
    };
    let definition = module_definition(&input, &def_names, true);
    let standard = standard_query(types.columns.as_deref(), analysis["ordered"].as_bool() == Some(true));
    let count = cardinality_type(types.cardinality.as_deref());
    let mut query_type_lines = vec![
        // Reference the namespace members declared below rather than repeating parameter, row and
        // error types inline: structurally identical types with no duplicate definitions.
        format!("Query<{name}.Params, {name}.Row, {count}, {}, {name}.QueryError> & QueryColumns<{name}.Row> & {{", js_string(dialect.name())),
        "  readonly source: string;".to_string(),
    ];
    if standard.is_some() {
        query_type_lines.push(format!("  readonly \"~standard\": {name}.StandardQuery;"));
    }
    query_type_lines.push("}".to_string());
    let query_type = query_type_lines.join("\n");

    let clean_sql = without_mark(&sql);
    let leading = leading_comment(clean_sql, dialect);
    // Leave advisory EXPLAIN scan notes out of generated files: on empty or freshly migrated
    // databases planner tie-breakers can vary between runs (`reylo lint` reports missing indexes).
    // Deterministic notes from the analysis itself (such as nesting-depth caveats) stay.
    let notes_joined: String = items(&analysis["notes"])
        .iter()
        .filter_map(Value::as_str)
        .filter(|n| !reylo_engine::scans::is_note(n))
        .collect::<Vec<_>>()
        .join("\n\n");
    let doc = full_doc_comment(
        &leading.prose,
        Some(statement_after(clean_sql, &leading)),
        (!notes_joined.is_empty()).then_some(notes_joined.as_str()),
        "",
    );

    let mut export_lines = vec![
        format!("{doc}export const {name} = /* @__PURE__ */ reylo.{}({definition}) as {query_type};", define_fn(dialect)),
        format!("export declare namespace {name} {{"),
        format!("  type Params = {};", indent(&types.params)),
        format!("  type Row = {};", indent(&types.row)),
        format!("  type QueryError = {};", indent(&types.query_error)),
    ];
    if let Some(std_q) = &standard {
        export_lines.push(format!("  interface StandardQuery {}", indent(std_q)));
    }
    export_lines.push("}".to_string());

    let geojson = has_geometry_codec
        && [types.params.as_str(), types.row.as_str(), types.columns.as_deref().unwrap_or("")]
            .iter()
            .any(|t| strip_comments(t, false).contains(r#"import("geojson")"#));

    let type_list = vec![types.params, types.row, types.columns.unwrap_or_default(), count];
    runner.lease = carried;
    Ok(GeneratedQuery {
        text: export_lines.join("\n"),
        types: type_list,
        imports: mi.imports,
        libraries: libs,
        geojson,
    })
}

/// What is known of a database's witness ([`Session::witness`]).
#[derive(Clone, Debug, PartialEq)]
enum Witness {
    /// None read yet: the next check of an analysis reads one before its read of the schema.
    Wanted,
    /// The witness read just before the last read of the schema, and at how many checks running it
    /// had moved.
    Read(String, u32),
    /// The database gives none, and is not asked again.
    None,
}

impl Witness {
    /// Whether a check after an analysis reads a witness first. A database's first check is a read of
    /// the schema alone: a witness pays only from the second on.
    fn asked(known: Option<&Witness>) -> bool {
        matches!(known, Some(Witness::Wanted | Witness::Read(..)))
    }

    /// What is known where the witness just read, `seen`, is the one read just before the last read
    /// of the schema, which then holds with no other read; `None` where the schema must be read.
    fn held(known: Option<&Witness>, seen: Option<&str>) -> Option<Witness> {
        match (known, seen) {
            (Some(Witness::Read(kept, _)), Some(seen)) if kept == seen => Some(Witness::Read(seen.to_string(), 0)),
            _ => None,
        }
    }

    /// What is known after a read of the schema just after the witness `seen` was read, where `read`
    /// says whether the schema's read succeeded. One that moves at every check, as on a busy server,
    /// costs a round trip for nothing, and is not read again once it has moved at `WITNESS_MOVES`.
    fn after(known: Option<Witness>, seen: Option<String>, read: bool) -> Witness {
        match (known, seen) {
            (None, _) => Witness::Wanted,
            (Some(Witness::None), _) | (Some(_), None) => Witness::None,
            (Some(_), Some(_)) if !read => Witness::Wanted,
            (Some(Witness::Read(_, moved)), Some(_)) if moved + 1 >= WITNESS_MOVES => Witness::None,
            (Some(Witness::Read(_, moved)), Some(seen)) => Witness::Read(seen, moved + 1),
            (Some(Witness::Wanted), Some(seen)) => Witness::Read(seen, 0),
        }
    }
}

fn indent(ty: &str) -> String {
    ty.replace('\n', "\n  ")
}

fn write_output(path: &Path, text: &str, name: &str) -> Result<bool, Vec<String>> {
    match std::fs::read(path) {
        Ok(old) => {
            if old == text.as_bytes() {
                return Ok(false);
            }
            if !old.starts_with(MARK.as_bytes()) && !OLD_MARKS.iter().any(|mark| old.starts_with(mark.as_bytes())) {
                return Err(vec![format!("{name} exists and reylo generate did not write it: move it, or name another file with --out")]);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(vec![format!("{name}: cannot read it: {e}")]),
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| vec![format!("{name}: cannot create directory: {e}")])?;
    }
    std::fs::write(path, text).map_err(|e| vec![format!("{name}: cannot write it: {e}")])?;
    Ok(true)
}

// ---------------------------------------------------------------------------------------------
// Offline `reylo/.cache/` fallback (matching `src/analyze.ts` and `rust/reylo-build/src/analysis.rs`).

fn dialect_cache_fingerprint(dialect: Dialect) -> String {
    match dialect {
        Dialect::Postgres => reylo_engine::postgres::Postgres::default().fingerprint(),
        Dialect::Mysql => reylo_engine::mysql::Mysql::default().fingerprint(),
        Dialect::Sqlite => reylo_engine::sqlite::Sqlite::default().fingerprint(),
        Dialect::Sqlserver => reylo_engine::sqlserver::Sqlserver::default().fingerprint(),
        Dialect::Clickhouse => reylo_engine::clickhouse::Clickhouse::default().fingerprint(),
    }
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn statement_key(dialect: Dialect, sql: &str) -> String {
    let fp = dialect_cache_fingerprint(dialect);
    let payload = json!([1, fp, dialect.name(), sql]).to_string();
    sha256_hex(&payload)[..32].to_string()
}

fn offline_any_dialect(cache_dir: &Path, sql: &str) -> Option<(Dialect, Value)> {
    let queries_dir = cache_dir.join("queries");
    let mut best: Option<(f64, Dialect, Value)> = None;
    for dialect in [Dialect::Postgres, Dialect::Sqlite, Dialect::Mysql, Dialect::Clickhouse, Dialect::Sqlserver] {
        let key = statement_key(dialect, sql);
        if let Some(entry) = newest_entry(&queries_dir, &key) {
            let at = entry["at"].as_f64().unwrap_or(f64::NEG_INFINITY);
            if best.as_ref().is_none_or(|(b, _, _)| at > *b) {
                best = Some((at, dialect, entry));
            }
        }
    }
    best.map(|(_, d, v)| (d, v))
}

fn cache_server_id(dialect: Dialect, url: &str, base: &Path) -> String {
    if dialect == Dialect::Sqlite {
        project::sqlite_name(url, base).unwrap_or_default()
    } else {
        server_name(url, dialect)
    }
}

fn offline_fallback(
    runner: &mut Runner,
    cache_dir: &Path,
    project_root: &Path,
    dialect: Dialect,
    url: &str,
    url_base: &Path,
    url_source: &str,
    given: bool,
    sql: &str,
    where_file: &str,
    why: &str,
) -> Result<Value, String> {
    let allow_others = dialect == Dialect::Sqlite && !given;
    if let Some(entry) = offline_for_database(cache_dir, dialect, url, url_base, sql, allow_others) {
        let reason = cannot_connect(dialect, url, url_base, url_source, why);
        warn_unverified(&mut runner.warned_unverified, &reason, project_root, cache_dir, &entry);
        Ok(entry["analysis"].clone())
    } else {
        let cache_name = relative_posix(project_root, cache_dir);
        let elsewhere = offline_for_database(cache_dir, dialect, url, url_base, sql, true).is_some();
        let next = if elsewhere {
            format!("{cache_name} has this statement's analysis from another database only, which a build reads where no database URL is set: run the type check or a build where this database can be reached, or build with no URL")
        } else {
            format!("{cache_name} has no analysis of this statement, so run the type check or a build where the database can be reached first")
        };
        Err(format!("{where_file}: {}; {next}.", cannot_connect(dialect, url, url_base, url_source, why)))
    }
}

fn offline_for_database(cache_dir: &Path, dialect: Dialect, url: &str, base: &Path, sql: &str, others: bool) -> Option<Value> {
    let queries_dir = cache_dir.join("queries");
    let key = statement_key(dialect, sql);
    let server = cache_server_id(dialect, url, base);
    let own = queries_dir.join(format!("{key}-{}.json", &sha256_hex(&server)[..16]));
    if let Some(entry) = read_entry(&own) {
        return Some(entry);
    }
    if others {
        newest_entry(&queries_dir, &key)
    } else {
        None
    }
}

fn server_name(url: &str, dialect: Dialect) -> String {
    // A SQL Server connection, in either spelling, by the name the engine reads it under.
    if dialect == Dialect::Sqlserver {
        return reylo_engine_core::url::sqlserver::Connection::parse(url).map(|c| c.name()).unwrap_or_default();
    }
    let (base, query) = url.split_once('?').unwrap_or((url, ""));
    let (scheme, rest) = base.split_once("://").unwrap_or(("", base));
    let (authority, path) = match rest.find('/') {
        Some(p) => (&rest[..p], &rest[p..]),
        None => (rest, ""),
    };
    let (user, host) = match authority.rfind('@') {
        Some(a) => (authority[..a].split(':').next().unwrap_or(""), &authority[a + 1..]),
        None => ("", authority),
    };
    let choosing: &[&str] = match dialect {
        Dialect::Postgres => &["dbname", "host", "hostaddr", "options", "port", "user"],
        Dialect::Mysql => &["socket", "socketPath"],
        Dialect::Clickhouse => &["ch_database", "clickhouse_setting_database", "http_header_x-clickhouse-database", "pathname"],
        Dialect::Sqlserver | Dialect::Sqlite => &[],
    };
    let chosen: Vec<&str> = if query.is_empty() {
        Vec::new()
    } else {
        query
            .split('&')
            .filter(|pair| {
                let raw_name = pair.split('=').next().unwrap_or("");
                let decoded = reylo_engine_core::url::percent_decode(raw_name);
                let name = if decoded.to_ascii_lowercase().starts_with("http_header_") {
                    decoded.to_ascii_lowercase()
                } else {
                    decoded
                };
                choosing.contains(&name.as_str())
            })
            .collect()
    };
    if chosen.is_empty() {
        format!("{scheme}://{user}@{host}{path}")
    } else {
        format!("{scheme}://{user}@{host}{path}?{}", chosen.join("&"))
    }
}

fn cannot_connect(dialect: Dialect, url: &str, base: &Path, source: &str, why: &str) -> String {
    let suffix = if why.is_empty() { String::new() } else { format!(": {why}") };
    if dialect == Dialect::Sqlite {
        let p = project::sqlite_path(url, base).unwrap_or_else(|_| url.to_string());
        format!("Cannot open the database {p} ({source}){suffix}")
    } else if dialect == Dialect::Sqlserver {
        // A SQL Server connection, in either spelling, as the engine shows it.
        format!("Cannot connect to the database at {} ({source}){suffix}", reylo_engine_core::url::sqlserver::shown(url))
    } else {
        // Strip credentials, query strings and fragments; apply last host/port/dbname query overrides
        // matching `Session.where()` in `src/analyze.ts`.
        let bare = url.split('#').next().unwrap_or(url);
        let (before_q, query) = bare.split_once('?').unwrap_or((bare, ""));
        let where_db = if let Some((_, rest)) = before_q.split_once("://") {
            let (authority, path) = match rest.find('/') {
                Some(p) => (&rest[..p], &rest[p..]),
                None => (rest, ""),
            };
            let hostport = authority.rsplit('@').next().unwrap_or(authority);
            let (mut host, mut port) = if hostport.starts_with('[') {
                match hostport.find(']') {
                    Some(end) => (&hostport[..=end], hostport[end + 1..].strip_prefix(':').unwrap_or("")),
                    None => (hostport, ""),
                }
            } else if let Some((h, p)) = hostport.rsplit_once(':') {
                (h, p)
            } else {
                (hostport, "")
            };
            let mut q_host: Option<String> = None;
            let mut q_port: Option<String> = None;
            let mut q_dbname: Option<String> = None;
            for pair in query.split('&').filter(|p| !p.is_empty()) {
                let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
                let key = reylo_engine_core::url::percent_decode(k);
                let val = reylo_engine_core::url::percent_decode(v);
                if val.is_empty() {
                    continue;
                }
                match key.as_str() {
                    "host" => q_host = Some(val),
                    "port" => q_port = Some(val),
                    "dbname" => q_dbname = Some(val),
                    _ => {}
                }
            }
            if let Some(ref h) = q_host {
                host = h.as_str();
            }
            if host.is_empty() {
                host = "localhost";
            }
            if let Some(ref p) = q_port {
                port = p.as_str();
            }
            let port_part = if port.is_empty() { String::new() } else { format!(":{port}") };
            let db_part = match q_dbname {
                Some(db) => format!("/{db}"),
                None => path.to_string(),
            };
            format!("{host}{port_part}{db_part}")
        } else {
            "the database".to_string()
        };
        format!("Cannot connect to the database at {where_db} ({source}){suffix}")
    }
}

fn warn_unverified(warned: &mut HashSet<String>, why: &str, project_root: &Path, cache_dir: &Path, entry: &Value) {
    if !warned.insert(why.to_string()) {
        return;
    }
    let cache_name = relative_posix(project_root, cache_dir);
    let lower = {
        let mut chars = why.chars();
        match chars.next() {
            Some(c) => format!("{}{}", c.to_lowercase(), chars.as_str()),
            None => String::new(),
        }
    };
    let day = entry.get("analyzedAt").unwrap_or(&entry["at"])
        .as_f64()
        .filter(|n| n.is_finite())
        .map(|ms| format!(", analyzed {}", format_utc_date((ms / 1000.0) as i64)))
        .unwrap_or_default();
    eprintln!("reylo: {lower}; building from {cache_name}/{day}");
}

/// Formats Unix epoch seconds as `YYYY-MM-DD` (Howard Hinnant's civil-from-days algorithm).
fn format_utc_date(secs: i64) -> String {
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use reylo_migrate::db::Db;

    #[test]
    fn usage_lines_fit_80_columns() {
        for line in USAGE.lines() {
            assert!(line.chars().count() <= 80, "{line:?} is wider than 80 columns");
        }
    }

    #[test]
    fn format_utc_date_matches_iso_dates() {
        assert_eq!(format_utc_date(0), "1970-01-01");
        assert_eq!(format_utc_date(1_794_009_600), "2026-11-07");
    }

    #[test]
    fn write_output_refuses_non_utf8_existing_file() {
        let path = std::env::temp_dir().join(format!("reylo-utf16-{}.ts", std::process::id()));
        let _ = std::fs::remove_file(&path);
        // UTF-16LE BOM + "export {}"
        std::fs::write(&path, [0xff, 0xfe, b'e', 0, b'x', 0, b'p', 0]).unwrap();
        let err = write_output(&path, &format!("{MARK} from a.sql\n"), "out.ts").unwrap_err();
        assert!(err[0].contains("exists and reylo generate did not write it"), "{err:?}");
        // A file an earlier version wrote, under either of its headers, is still overwritten cleanly.
        for old in OLD_MARKS {
            std::fs::write(&path, format!("{old} from a.sql\n")).unwrap();
            assert_eq!(write_output(&path, &format!("{MARK} from a.sql\n"), "out.ts").unwrap(), true);
        }
        std::fs::remove_file(&path).unwrap();
    }

    /// The databases the cache's tests run on: a SQLite file always, and a database of its own on
    /// each server `REYLO_TEST_PG` and `REYLO_TEST_MYSQL` name, with the server's URL and the
    /// database's name to drop it by.
    async fn test_databases(root: &Path) -> Vec<(String, Option<(String, String)>)> {
        std::fs::write(root.join("test.db"), b"").unwrap();
        let mut databases = vec![(format!("file:{}", root.join("test.db").display()), None)];
        let name = format!("reylo_generate_{}", std::process::id());
        for var in ["REYLO_TEST_PG", "REYLO_TEST_MYSQL"] {
            let Ok(server) = std::env::var(var) else { continue };
            let mut admin = Db::connect(&server, root).await.unwrap();
            admin.exec(&format!("drop database if exists {name}")).await.unwrap();
            admin.exec(&format!("create database {name}")).await.unwrap();
            databases.push((reylo_migrate::db::with_database(&server, &name), Some((server, name.clone()))));
        }
        databases
    }

    /// A project of its own under `root`, whose `q/` holds `s<n>.sql` for each of `statements`.
    fn test_project(root: &Path, label: &str, statements: &[&str]) -> PathBuf {
        let dir = root.join(label);
        std::fs::create_dir_all(dir.join("q")).unwrap();
        std::fs::write(dir.join("package.json"), "{}").unwrap();
        std::fs::write(dir.join(".reylo.yaml"), "{}\n").unwrap();
        for (n, sql) in statements.iter().enumerate() {
            std::fs::write(dir.join("q").join(format!("s{n}.sql")), sql).unwrap();
        }
        dir
    }

    /// An analysis is kept only under the schema it read, however the schema changes between one
    /// statement and the next: a table made after one statement, read by the next, and dropped
    /// before a third leaves the second's entry under the schema with the table, never under the
    /// schema before and after it, and a later run that finds the table gone refuses the second
    /// statement, as a run with no cache does.
    #[test]
    fn an_analysis_is_kept_under_the_schema_it_read_whatever_changes_between_statements() {
        let root = std::env::temp_dir().join(format!("reylo-between-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            for (url, server) in test_databases(&root).await {
                let url = named_url(&url, &root).unwrap();
                let dialect = project::dialect_of(&url).unwrap();
                let mut db = Db::connect(&url, &root).await.unwrap();
                db.exec("create table t (id integer primary key, name varchar(40) not null)").await.unwrap();
                let statements = ["select * from t where id > 0", "select * from x", "select * from t where id > 1"];
                let file = |dir: &Path, n: usize| dir.join("q").join(format!("s{n}.sql"));
                let dir = test_project(&root, &format!("{}-between", dialect.name()), &statements);
                let out = dir.join("query.ts");
                let mut runner = Runner::new(dir.clone(), Some(url.clone()));
                let fingerprint = async |runner: &mut Runner| runner.sessions.values_mut().next().unwrap().opened.as_mut().unwrap().schema(&mut Lease::default()).await.unwrap().fingerprint;
                assert!(query_of(&mut runner, "s0", &file(&dir, 0), &dir, &out).await.is_ok(), "{dialect:?}");
                let before = fingerprint(&mut runner).await;
                db.exec("create table x (b integer)").await.unwrap();
                let with_x = fingerprint(&mut runner).await;
                let read = query_of(&mut runner, "s1", &file(&dir, 1), &dir, &out).await;
                assert!(read.is_ok(), "{dialect:?}: {:?}", read.err());
                db.exec("drop table x").await.unwrap();
                assert!(query_of(&mut runner, "s2", &file(&dir, 2), &dir, &out).await.is_ok(), "{dialect:?}");
                assert_eq!(fingerprint(&mut runner).await, before, "{dialect:?}: the schema is the one before");
                // Each statement's entry is under the schema it read: the second's under the one with x.
                let entry = |sql: &str| {
                    let key = statement_key(dialect, sql);
                    let found: Vec<Value> = std::fs::read_dir(dir.join("reylo/.cache/queries")).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(&key)).filter_map(|e| read_entry(&e.path())).collect();
                    assert_eq!(found.len(), 1, "{dialect:?}: {sql}");
                    found.into_iter().next().unwrap()
                };
                let kept: Vec<Value> = statements.iter().map(|sql| entry(sql)).collect();
                assert_eq!(kept.iter().map(|e| e["schema"].as_str().unwrap()).collect::<Vec<_>>(), [before.as_str(), with_x.as_str(), before.as_str()], "{dialect:?}");
                assert!(items(&kept[1]["analysis"]["columns"]).iter().any(|c| c["name"] == "b"), "{dialect:?}: the second statement read x");
                // A later run, with that cache and with none, finds x gone.
                let clean = test_project(&root, &format!("{}-between-clean", dialect.name()), &statements);
                let mut results = Vec::new();
                for project in [&dir, &clean] {
                    let mut later = Runner::new(project.clone(), Some(url.clone()));
                    results.push(query_of(&mut later, "s1", &file(project, 1), project, &project.join("query.ts")).await.map(|q| q.text).map_err(|e| e.join("\n")));
                }
                assert!(results[0].is_err(), "{dialect:?}: {:?}", results[0]);
                assert_eq!(results[0], results[1], "{dialect:?}");
                // A fresh run reads t in another package. Its fingerprint must not validate the
                // first package's cached answer when it enters that package after t is gone.
                let peer = test_project(&root, &format!("{}-peer", dialect.name()), &statements);
                let mut shared = Runner::new(root.clone(), Some(url.clone()));
                query_of(&mut shared, "s0", &file(&peer, 0), &root, &out).await.unwrap();
                db.exec("drop table t").await.unwrap();
                assert!(query_of(&mut shared, "s0", &file(&dir, 0), &root, &out).await.is_err(), "{dialect:?}: reused a stale answer across packages");
                drop((runner, shared, db));
                if let Some((server, name)) = server {
                    let force = if dialect == Dialect::Postgres { " with (force)" } else { "" };
                    Db::connect(&server, &root).await.unwrap().exec(&format!("drop database if exists {name}{force}")).await.unwrap();
                }
            }
        });
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Queries of two SQLite files, two of each in turn, in one run, the second of each two read
    /// through the connection the first carried and the first through a new one, are written as a
    /// run of each project alone writes them; one that fails lets its connection go.
    #[test]
    fn queries_of_two_sqlite_files_in_turn_are_written_as_each_alone() {
        let root = std::env::temp_dir().join(format!("reylo-in-turn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let statements = ["select * from t", "select id from t where id > :min", "select nope from t", "select t.id, u.id as other from t join t u on u.id = t.id"];
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let mut projects = Vec::new();
            for (label, column) in [("a", "a_only text not null"), ("b", "b_only integer")] {
                let db = root.join(format!("{label}.db"));
                std::fs::write(&db, b"").unwrap();
                let url = format!("file:{}", db.display());
                Db::connect(&url, &root).await.unwrap().exec(&format!("create table t (id integer primary key, {column})")).await.unwrap();
                let dirs = ["run", "alone"].map(|run| {
                    let dir = test_project(&root, &format!("{label}-{run}"), &statements);
                    std::fs::write(dir.join(".reylo.yaml"), format!("direct_url: {url}\n")).unwrap();
                    dir
                });
                projects.push((url, dirs));
            }
            let mut runner = Runner::new(root.clone(), None);
            let file = |dir: &Path, n: usize| dir.join("q").join(format!("s{n}.sql"));
            for two in [0..2, 2..4] {
                for (url, [run, alone]) in &projects {
                    for n in two.clone() {
                        let written = query_of(&mut runner, &format!("s{n}"), &file(run, n), &root, &root.join("query.ts")).await.map(|q| q.text);
                        assert_eq!(runner.lease.is_none(), written.is_err(), "{url}: {}", statements[n]);
                        let wanted = query_of(&mut Runner::new(root.clone(), None), &format!("s{n}"), &file(alone, n), &root, &root.join("query.ts")).await.map(|q| q.text);
                        // An error names its file, in the project of its own.
                        let wanted = wanted.map_err(|errors| errors.into_iter().map(|e| e.replace("-alone/", "-run/")).collect::<Vec<_>>());
                        assert_eq!(written, wanted, "{url}: {}", statements[n]);
                    }
                }
            }
        });
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A query that analyzes its statement and is written gives its connection to the file to the
    /// next query, until a window of them is done, and every other query lets it go, a cached one or
    /// one that fails: the file is held only from such a query to the next, so that another process
    /// can take a file in WAL mode, which an open connection holds shared, for itself.
    #[test]
    fn a_connection_is_carried_only_from_one_analyzed_query_to_the_next() {
        let root = std::env::temp_dir().join(format!("reylo-carried-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let db = root.join("app.db");
        std::fs::write(&db, b"").unwrap();
        let url = format!("file:{}", db.display());
        // Whether another connection takes the file for itself at once.
        async fn free(url: &str, root: &Path) -> bool {
            let Db::Sqlite(other) = Db::connect(url, root).await.unwrap() else { unreachable!() };
            other.busy_timeout(Duration::ZERO).unwrap();
            other.execute_batch("pragma locking_mode = exclusive; begin exclusive;").is_ok()
        }
        let statements: Vec<String> = (0..reylo_engine::WINDOW + 2).map(|n| format!("select id, name from t where id > {n}")).collect();
        let statements: Vec<&str> = statements.iter().map(String::as_str).collect();
        let dir = test_project(&root, "carried", &statements);
        let file = |n: usize| dir.join("q").join(format!("s{n}.sql"));
        let out = dir.join("query.ts");
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let Db::Sqlite(app) = Db::connect(&url, &root).await.unwrap() else { unreachable!() };
            app.execute_batch("pragma journal_mode = wal; create table t (id integer primary key, name text not null);").unwrap();
            drop(app);
            // Queries that miss the cache one after another share one connection until the window is
            // done: only the one carried from the first counts to the last.
            let mut runner = Runner::new(dir.clone(), Some(url.clone()));
            for n in 0..statements.len() {
                assert!(query_of(&mut runner, &format!("s{n}"), &file(n), &dir, &out).await.is_ok());
                assert_eq!(free(&url, &root).await, (n + 1) % reylo_engine::WINDOW == 0, "{n}");
            }
            drop(runner);
            // Each edited file misses the cache: one that reads, a file that can't be read, another
            // that reads, one SQLite refuses, and one that reads, followed by the cached ones.
            std::fs::write(file(0), format!("{} -- edited", statements[0])).unwrap();
            std::fs::write(file(1), format!("{} -- edited", statements[1])).unwrap();
            std::fs::write(file(2), "select nope from t").unwrap();
            std::fs::write(file(3), format!("{} -- edited", statements[3])).unwrap();
            let unread = dir.join("q").join("unread.sql");
            std::fs::write(&unread, [0xff, 0xfe]).unwrap();
            let mut runner = Runner::new(dir.clone(), Some(url.clone()));
            assert!(query_of(&mut runner, "s0", &file(0), &dir, &out).await.is_ok());
            assert!(!free(&url, &root).await, "the edited query's connection is kept for the next");
            assert!(query_of(&mut runner, "unread", &unread, &dir, &out).await.is_err());
            assert!(runner.lease.is_none() && free(&url, &root).await, "a file that can't be read lets the connection go");
            assert!(query_of(&mut runner, "s1", &file(1), &dir, &out).await.is_ok());
            assert!(!free(&url, &root).await);
            assert!(query_of(&mut runner, "s2", &file(2), &dir, &out).await.is_err());
            assert!(runner.lease.is_none() && free(&url, &root).await, "a statement SQLite refuses lets the connection go");
            assert!(query_of(&mut runner, "s3", &file(3), &dir, &out).await.is_ok());
            assert!(!free(&url, &root).await);
            for n in 4..statements.len() {
                assert!(query_of(&mut runner, &format!("s{n}"), &file(n), &dir, &out).await.is_ok());
                assert!(runner.lease.is_none() && free(&url, &root).await, "{n}: a cached query lets the connection go");
            }
        });
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A witness is first read at a database's second check; an unchanged one stands for the read of
    /// the schema and starts its count of moves again; one that moved calls for the read, and after
    /// three moves running, or none given, the schema is read at every check, as before.
    #[test]
    fn a_witness_skips_a_read_only_while_it_is_unchanged() {
        let read = |w: &str, moved| Witness::Read(w.to_string(), moved);
        assert!(!Witness::asked(None));
        assert_eq!(Witness::after(None, None, true), Witness::Wanted);
        assert_eq!(Witness::after(None, None, false), Witness::Wanted);
        assert!(Witness::asked(Some(&Witness::Wanted)));
        assert_eq!(Witness::held(Some(&Witness::Wanted), Some("w")), None);
        assert_eq!(Witness::after(Some(Witness::Wanted), Some("w".into()), true), read("w", 0));
        assert_eq!(Witness::after(Some(Witness::Wanted), Some("w".into()), false), Witness::Wanted);
        assert_eq!(Witness::after(Some(Witness::Wanted), None, true), Witness::None);
        // Unchanged: the read is skipped and the count of moves starts again.
        assert!(Witness::asked(Some(&read("w", 2))));
        assert_eq!(Witness::held(Some(&read("w", 2)), Some("w")), Some(read("w", 0)));
        // Changed: the schema is read, and the new witness kept.
        assert_eq!(Witness::held(Some(&read("w", 0)), Some("v")), None);
        assert_eq!(Witness::after(Some(read("w", 0)), Some("v".into()), true), read("v", 1));
        assert_eq!(Witness::after(Some(read("v", 1)), Some("u".into()), true), read("u", 2));
        assert_eq!(Witness::after(Some(read("u", 2)), Some("t".into()), true), Witness::None);
        assert_eq!(Witness::after(Some(read("w", 2)), Some("v".into()), false), Witness::Wanted);
        assert_eq!(Witness::held(Some(&read("w", 0)), None), None);
        assert_eq!(Witness::after(Some(read("w", 0)), None, true), Witness::None);
        // None given: never asked again, and nothing stands for a read.
        assert!(!Witness::asked(Some(&Witness::None)));
        assert_eq!(Witness::held(Some(&Witness::None), None), None);
        assert_eq!(Witness::after(Some(Witness::None), None, true), Witness::None);
    }
}
