//! `reylo generate -g typescript`: every `.sql` file the paths name, written into one TypeScript
//! module of an export each, using the same module emitter (`crate::ts_module`) as every JS
//! bundler and the same TypeScript type renderer (`crate::typescript`) as `reylo analyze`.

use crate::analyze::Session;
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
    leading_comment, reylo_import, standard_query, statement_after, strip_comments, without_mark, RESERVED, UNTYPED,
};
use reylo_engine::project::{self, Project};
use reylo_engine::{Failure, Program};
use reylo_engine_core::dialect::Dialect;
use reylo_migrate::commands::paint;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const ANALYSES: u32 = 3;
const ENTRIES_KEPT: usize = 4;
const SCHEMA_TTL: Duration = Duration::from_secs(5);

pub(crate) const USAGE: &str = "Usage: reylo generate <file.sql | directory | 'glob'> ... -g typescript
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
const MARK: &str = "// Written by `reylo generate typescript`";

/// `reylo generate -g typescript` entrypoint from `engine/cli/src/lib.rs`.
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
    eprintln!("reylo generate: {message} (reylo generate -g typescript --help)");
    2
}

fn named_url(url: &str, cwd: &Path) -> Result<String, String> {
    let Some(dialect) = project::dialect_of(url) else {
        return Err("--url names no database Reylo reads: it reads postgres://, postgresql://, mysql://, sqlserver://, file: and sqlite: URLs, SQL Server's ADO.NET connection strings (Server=…;Database=…), and for ClickHouse clickhouse+http:// or clickhouse+https://".into());
    };
    if dialect != Dialect::Sqlite {
        return Ok(url.to_string());
    }
    let path = project::sqlite_path(url, cwd).map_err(|why| format!("--url {url} is no SQLite file Reylo reads: {why}"))?;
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

/// Pooled database sessions + project cache for one `reylo generate -g typescript` run.
struct Runner {
    cwd: PathBuf,
    env: HashMap<String, String>,
    given_url: Option<String>,
    projects: HashMap<PathBuf, Result<Project, String>>,
    /// Keyed by `(dialect, url, base)` so every query on one database shares one connection and `AnswerCache`.
    sessions: HashMap<(Dialect, String, PathBuf, PathBuf), Result<Session, Failure>>,
    /// Cached live schema fingerprint + stamp per `(dialect, url, base)`, trusted for `SCHEMA_TTL`.
    schemas: HashMap<(Dialect, String, PathBuf, PathBuf), (Option<reylo_engine::Schema>, Instant)>,
    warned_unverified: HashSet<String>,
}

impl Runner {
    fn new(cwd: PathBuf, given_url: Option<String>) -> Self {
        let env: HashMap<String, String> = std::env::vars_os()
            .map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned()))
            .collect();
        Runner { cwd, env, given_url, projects: HashMap::new(), sessions: HashMap::new(), schemas: HashMap::new(), warned_unverified: HashSet::new() }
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
    let cache_dir = project_root.join(project.config.dir.as_deref().unwrap_or("reylo")).join(".cache");
    let codecs = serde_json::to_value(&project.config.js.codecs).unwrap_or(Value::Null);
    let configured_drivers = project.config.js.drivers.clone();
    let strict_params = project.strict_params();
    let allow_nested_arrays = project.config.allow_nested_arrays.unwrap_or(false);
    let sqlcommenter = project.config.sqlcommenter.unwrap_or(true);
    let has_geometry_codec = project.config.js.codecs.geometry.is_some();
    let url_runs_command = project.url_runs_command();
    let missing_url = project.missing_url();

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
        None => {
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
            let session_key = (dialect, url.clone(), url_base.clone(), package.clone());
            if !runner.sessions.contains_key(&session_key) {
                let mut opened = Session::open(dialect, &url, &url_base, &package).await;
                if matches!(opened, Err(Failure::Refused(_))) && !given && url_runs_command {
                    if let Ok(Some((fresh, _))) = runner.projects.get(dir).and_then(|r| r.as_ref().ok()).map(Project::analysis_url).transpose().map(|o| o.flatten()) {
                        opened = Session::open(dialect, &fresh, &url_base, &package).await;
                    }
                }
                runner.sessions.insert(session_key.clone(), opened);
            }
            let stmt_key = statement_key(dialect, &sql);
            let queries_dir = cache_dir.join("queries");
            let server = cache_server_id(dialect, &url, &url_base);
            let own_cache = queries_dir.join(format!("{stmt_key}-{}.json", &sha256_hex(&server)[..16]));

            let analysis_result = match runner.sessions.get_mut(&session_key).unwrap() {
                Err(failure) => Err(failure.clone()),
                Ok(session) => {
                    // Read live schema fingerprint + stamp, trusting a cached read for SCHEMA_TTL.
                    let schema_res: Result<Option<reylo_engine::Schema>, Failure> = match runner.schemas.get(&session_key) {
                        Some((cached, at)) if at.elapsed() < SCHEMA_TTL => Ok(cached.clone()),
                        _ => match session.schema().await {
                            Ok(s) => {
                                if let Some((Some(prev), _)) = runner.schemas.get(&session_key) {
                                    if prev != &s {
                                        session.forget();
                                    }
                                }
                                let next = Some(s);
                                runner.schemas.insert(session_key.clone(), (next.clone(), Instant::now()));
                                Ok(next)
                            }
                            Err(Failure::Unreachable(why)) => Err(Failure::Unreachable(why)),
                            Err(_) => {
                                runner.schemas.insert(session_key.clone(), (None, Instant::now()));
                                Ok(None)
                            }
                        },
                    };
                    match schema_res {
                        Err(e) => Err(e),
                        Ok(mut live_schema) => {
                            // Reuse an existing cache entry matching the live schema fingerprint,
                            // skipping entries carrying non-cacheable server errors.
                            let cached_hit = live_schema.as_ref().and_then(|s| {
                                let fp = s.fingerprint.as_str();
                                read_cache_entry(&own_cache)
                                    .filter(|e| e["schema"].as_str() == Some(fp) && cacheable(dialect, &e["analysis"]))
                                    .or_else(|| matching_schema_entry(&queries_dir, &stmt_key, dialect, fp))
                            });
                            if let Some(entry) = cached_hit {
                                Ok(entry["analysis"].clone())
                            } else {
                                let mut final_val: Option<Value> = None;
                                let mut err_out: Option<Failure> = None;
                                for attempt in 1..=ANALYSES {
                                    let label = live_schema.as_ref().map(|s| s.fingerprint.as_str());
                                    match session.analyze_for(&sql, label).await {
                                        Err(e) => {
                                            err_out = Some(e);
                                            break;
                                        }
                                        Ok((mut a, kept, after, again)) => {
                                            if a.diagnostics.is_empty() {
                                                if let Ok(planned) = session.scans(&sql, &a).await {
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
                                                match session.schema().await {
                                                    Ok(s) => Some(s),
                                                    Err(_) => None,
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
                                                    runner.schemas.insert(session_key.clone(), (live_schema.clone(), Instant::now()));
                                                }
                                                if attempt < ANALYSES && again {
                                                    continue;
                                                }
                                                final_val = Some(val);
                                                break;
                                            }
                                            if refused {
                                                let _ = std::fs::remove_file(&own_cache);
                                            } else if kept && cacheable(dialect, &val) {
                                                if let Some(ref s) = live_schema {
                                                    if now_schema.as_ref() == Some(s) {
                                                        write_cache_entry(&cache_dir, &own_cache, &stmt_key, dialect, &s.fingerprint, &val);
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
            match analysis_result {
                Ok(val) => (dialect, val),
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
        codecs: &codecs,
        sqlcommenter,
        allow_nested_arrays,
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
        &codecs,
        allow_nested_arrays && dialect == Dialect::Postgres,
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
        format!("Query<{}, {}, {count}, {}, {}> & QueryColumns<{name}.Row> & {{", types.params, types.row, js_string(dialect.name()), types.query_error),
        "  readonly source: string;".to_string(),
    ];
    if standard.is_some() {
        query_type_lines.push(format!("  readonly \"~standard\": {name}.StandardQuery;"));
    }
    query_type_lines.push("}".to_string());
    let query_type = query_type_lines.join("\n");

    let clean_sql = without_mark(&sql);
    let leading = leading_comment(clean_sql, dialect);
    let notes_joined = analysis.get("notes").and_then(Value::as_array).map(|arr| {
        arr.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n\n")
    });
    let doc = full_doc_comment(&leading.prose, Some(statement_after(clean_sql, &leading)), notes_joined.as_deref(), "");

    let mut export_lines = vec![
        format!("{doc}export const {name} = reylo.{}({definition}) as {query_type};", define_fn(dialect)),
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
    Ok(GeneratedQuery {
        text: export_lines.join("\n"),
        types: type_list,
        imports: mi.imports,
        libraries: libs,
        geojson,
    })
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
            if !old.starts_with(MARK.as_bytes()) {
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

fn read_cache_entry(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&text).ok()?;
    (val["version"].as_u64() == Some(1) && val.get("analysis").is_some_and(Value::is_object)).then_some(val)
}

fn newest_entry(queries_dir: &Path, key: &str) -> Option<Value> {
    let prefix = format!("{key}-");
    let mut best: Option<(f64, Value)> = None;
    for entry in std::fs::read_dir(queries_dir).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(&prefix) || !name.ends_with(".json") {
            continue;
        }
        let Some(val) = read_cache_entry(&entry.path()) else { continue };
        let at = val["at"].as_f64().unwrap_or(f64::NEG_INFINITY);
        if best.as_ref().is_none_or(|(b, _)| at > *b) {
            best = Some((at, val));
        }
    }
    best.map(|(_, v)| v)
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
        project::sqlite_path(url, base).unwrap_or_default()
    } else {
        server_name(url, dialect)
    }
}

/// Whether an analysis may be kept in or served from `reylo/.cache/` on a live run
/// (`reylo_engine::server_errors::kept`).
fn cacheable(dialect: Dialect, analysis: &Value) -> bool {
    items(&analysis["diagnostics"]).iter().all(|d| {
        let Some(code) = d.get("server_code").and_then(Value::as_str) else { return true };
        reylo_engine::server_errors::kept(dialect, code, d.get("message").and_then(Value::as_str))
    })
}

fn matching_schema_entry(queries_dir: &Path, key: &str, dialect: Dialect, schema: &str) -> Option<Value> {
    let prefix = format!("{key}-");
    for entry in std::fs::read_dir(queries_dir).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(&prefix) || !name.ends_with(".json") {
            continue;
        }
        if let Some(val) = read_cache_entry(&entry.path()) {
            if val["schema"].as_str() == Some(schema) && cacheable(dialect, &val["analysis"]) {
                return Some(val);
            }
        }
    }
    None
}

fn write_cache_entry(cache_dir: &Path, own: &Path, stmt_key: &str, dialect: Dialect, schema: &str, analysis: &Value) {
    let queries_dir = cache_dir.join("queries");
    if std::fs::create_dir_all(&queries_dir).is_err() {
        return;
    }
    let ignore = cache_dir.join(".gitignore");
    if !ignore.exists() {
        let _ = std::fs::write(&ignore, "# reylo's cache: written by the type check, the build steps and the migrations; never committed.\n*\n");
    }
    let at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let payload = json!({
        "version": 1,
        "dialect": dialect.name(),
        "schema": schema,
        "analysis": analysis,
        "at": at,
    });
    let tmp = own.with_extension(format!("json.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, format!("{payload}\n")).is_ok() {
        let _ = std::fs::rename(&tmp, own);
        prune_cache_entries(&queries_dir, stmt_key, own);
    } else {
        let _ = std::fs::remove_file(&tmp);
    }
}

fn prune_cache_entries(queries_dir: &Path, stmt_key: &str, written: &Path) {
    let prefix = format!("{stmt_key}-");
    let Ok(entries) = std::fs::read_dir(queries_dir) else { return };
    let mut others: Vec<(f64, PathBuf)> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p != written
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(&prefix) && n.ends_with(".json"))
        })
        .map(|p| {
            let at = read_cache_entry(&p).and_then(|v| v["at"].as_f64()).unwrap_or(f64::NEG_INFINITY);
            (at, p)
        })
        .collect();
    if others.len() < ENTRIES_KEPT {
        return;
    }
    others.sort_by(|a, b| a.0.total_cmp(&b.0));
    let drop_count = others.len() - ENTRIES_KEPT + 1;
    for (_, path) in others.into_iter().take(drop_count) {
        let _ = std::fs::remove_file(path);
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
    if let Some(entry) = read_cache_entry(&own) {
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
    let day = entry["at"]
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
        std::fs::remove_file(&path).unwrap();
    }
}
