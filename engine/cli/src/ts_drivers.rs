//! JavaScript driver detection and codec library checks for `reylo generate -g typescript`
//! (ports of `src/installed-drivers.ts` and the library/driver checks in `src/project.ts`).

use reylo_engine::project;
use reylo_engine_core::dialect::Dialect;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

/// `(driver_export, package_or_runtime_names, is_wrapper)`.
type DriverEntry = (&'static str, &'static [&'static str], bool);

const POSTGRES_DRIVERS: &[DriverEntry] = &[
    ("effectDriver", &["effect"], true),
    ("slonikDriver", &["slonik"], false),
    ("drizzlePostgresDriver", &["drizzle-orm"], true),
    ("knexDriver", &["knex"], true),
    ("pgPromiseDriver", &["pg-promise"], false),
    ("pgliteDriver", &["@electric-sql/pglite"], false),
    ("pgDriver", &["pg", "@neondatabase/serverless", "@vercel/postgres", "@neondatabase/vercel-postgres-compat", "pg-promise", "pg-mem"], false),
    ("neonDriver", &["@neondatabase/serverless", "@vercel/postgres", "@neondatabase/vercel-postgres-compat"], false),
    ("postgresJsDriver", &["postgres"], false),
    ("bunPostgresDriver", &["bun"], false),
];

const MYSQL_DRIVERS: &[DriverEntry] = &[
    ("knexDriver", &["knex"], true),
    ("bunMysqlDriver", &["bun"], false),
    ("mariadbDriver", &["mariadb"], false),
    ("mysql2Driver", &["mysql2"], false),
    ("planetscaleDriver", &["@planetscale/database"], false),
];

const SQLITE_DRIVERS: &[DriverEntry] = &[
    ("knexDriver", &["knex"], true),
    ("effectSqliteDriver", &["effect"], true),
    ("durableObjectDriver", &["durable-object"], false),
    ("sqliteWasmDriver", &["@sqlite.org/sqlite-wasm"], false),
    ("sqlJsDriver", &["sql.js", "sql.js-fts5"], false),
    ("syncSqliteDriver", &["node:sqlite", "better-sqlite3", "bun:sqlite", "libsql", "@tursodatabase/database", "@tursodatabase/database-wasm"], false),
    ("bunSqliteDriver", &["bun"], false),
    ("libsqlDriver", &["@libsql/client", "@libsql/client-wasm", "@tursodatabase/serverless"], false),
    ("tursoDriver", &["@tursodatabase/database", "@tursodatabase/database-wasm", "@tursodatabase/sync", "@tursodatabase/serverless"], false),
    ("sqlitePackageDriver", &["sqlite"], false),
    ("sqlite3Driver", &["sqlite3", "@vscode/sqlite3"], false),
    ("d1Driver", &["d1"], false),
];

const CLOUDFLARE: &[&str] = &[
    "wrangler",
    "miniflare",
    "@cloudflare/vite-plugin",
    "@cloudflare/vitest-pool-workers",
    "@cloudflare/workers-types",
    "@opennextjs/cloudflare",
    "@sveltejs/adapter-cloudflare",
    "@astrojs/cloudflare",
    "@nuxthub/core",
    "@react-router/cloudflare",
    "@remix-run/cloudflare",
];

const POSTGRES_CARRIERS: &[(&str, &str)] = &[
    ("@prisma/adapter-pg", "pg"),
    ("@payloadcms/db-postgres", "pg"),
    ("@prisma/adapter-neon", "@neondatabase/serverless"),
    ("@payloadcms/db-vercel-postgres", "@vercel/postgres"),
];

const MYSQL_CARRIERS: &[(&str, &str)] = &[
    ("@prisma/adapter-mariadb", "mariadb"),
    ("@effect/sql-mysql2", "mysql2"),
    ("@prisma/adapter-planetscale", "@planetscale/database"),
];

const SQLITE_CARRIERS: &[(&str, &str)] = &[
    ("@prisma/adapter-better-sqlite3", "better-sqlite3"),
    ("@effect/sql-sqlite-node", "better-sqlite3"),
    ("@prisma/adapter-libsql", "@libsql/client"),
    ("@astrojs/db", "@libsql/client"),
    ("@payloadcms/db-sqlite", "@libsql/client"),
    ("@effect/sql-libsql", "@libsql/client"),
    ("@libsql/kysely-libsql", "@libsql/client"),
    ("@effect/sql-sqlite-bun", "bun:sqlite"),
];

const SKIPPED_DIRS: &[&str] = &["node_modules", "dist", "build", "out", "target", "coverage"];

fn entries(dialect: Dialect) -> Option<&'static [DriverEntry]> {
    match dialect {
        Dialect::Postgres => Some(POSTGRES_DRIVERS),
        Dialect::Mysql => Some(MYSQL_DRIVERS),
        Dialect::Sqlite => Some(SQLITE_DRIVERS),
        Dialect::Clickhouse | Dialect::Sqlserver => None,
    }
}

fn carriers(dialect: Dialect) -> &'static [(&'static str, &'static str)] {
    match dialect {
        Dialect::Postgres => POSTGRES_CARRIERS,
        Dialect::Mysql => MYSQL_CARRIERS,
        Dialect::Sqlite => SQLITE_CARRIERS,
        Dialect::Clickhouse | Dialect::Sqlserver => &[],
    }
}

fn unpackaged(name: &str) -> Option<&'static str> {
    match name {
        "node:sqlite" | "d1" | "durable-object" => Some("always"),
        "bun:sqlite" | "bun" => Some("bun"),
        _ => None,
    }
}

/// The names `js.drivers` accepts on `dialect` (src/installed-drivers.ts, `driverNames`).
pub(crate) fn driver_names(dialect: Dialect) -> Option<Vec<&'static str>> {
    let all = entries(dialect)?;
    let mut out: Vec<&'static str> = Vec::new();
    for &(_, names, wrapper) in all {
        if wrapper {
            continue;
        }
        for &n in names {
            if !out.contains(&n) {
                out.push(n);
            }
        }
    }
    for &(carrier, _) in carriers(dialect) {
        if !out.contains(&carrier) {
            out.push(carrier);
        }
    }
    Some(out)
}

/// Validates `js.drivers` against `dialect` (src/project.ts, `driversProblem`).
pub(crate) fn drivers_problem(drivers: &[String], dialect: Dialect, project_file: &str, text: Option<&str>) -> Option<String> {
    let at = |name: Option<&str>| -> String {
        let content = text.unwrap_or("");
        let mut from = 0usize;
        let mut line_start = 0usize;
        for line in content.split_inclusive('\n') {
            let trimmed = line.trim_start_matches([' ', '\t']);
            if let Some(rest) = trimmed.strip_prefix("drivers") {
                if rest.trim_start_matches([' ', '\t']).starts_with(':') {
                    from = line_start + (line.len() - trimmed.len());
                    break;
                }
            }
            line_start += line.len();
        }
        let offset = name.and_then(|n| content[from..].find(n).map(|p| from + p)).unwrap_or(from);
        format!("{project_file}:{}", crate::ts_module::place(content, offset))
    };
    let Some(known) = driver_names(dialect) else {
        return Some(format!("{}: js.drivers: a {} query runs on the one client it is given, so there are no drivers to name. Delete js.drivers.", at(None), dialect.name()));
    };
    if drivers.is_empty() {
        return Some(format!("{}: js.drivers names no driver. Name the drivers the app runs on, or delete js.drivers to read them from the app.", at(None)));
    }
    if let Some(unknown) = drivers.iter().find(|d| !known.contains(&d.as_str())) {
        return Some(format!("{}: js.drivers: {unknown} is no {} driver Reylo runs on. It takes {}.", at(Some(unknown)), dialect.name(), known.join(", ")));
    }
    None
}

fn with_carried(dialect: Dialect, names: &HashSet<String>) -> HashSet<String> {
    let list = carriers(dialect);
    let mut out = HashSet::new();
    for name in names {
        out.insert(name.clone());
        for &(carrier, brings) in list {
            if carrier == name {
                out.insert(brings.to_string());
            }
        }
    }
    out
}

struct ReadApp {
    names: HashSet<String>,
    runtime: HashSet<String>,
    bun: bool,
}

/// The drivers of `dialect` the app at `app` declares (src/installed-drivers.ts, `installedDrivers`).
pub(crate) fn installed_drivers(dialect: Dialect, app: Option<&Path>, dir: Option<&Path>, declared: Option<&[String]>, workspace: bool) -> Option<Vec<String>> {
    let all = entries(dialect)?;
    let read = app.and_then(|a| read_app(a, dir, workspace));
    let names = match &read {
        Some(r) => with_carried(dialect, &r.names),
        None => HashSet::new(),
    };
    let is_bun = read.as_ref().is_some_and(|r| r.bun);
    let has = |name: &str| names.contains(name) || unpackaged(name) == Some("always") || (is_bun && unpackaged(name) == Some("bun"));
    let keep: Vec<&DriverEntry> = if app.is_none() {
        all.iter().collect()
    } else if let Some(decl) = declared {
        let decl_set: HashSet<String> = decl.iter().cloned().collect();
        let named = with_carried(dialect, &decl_set);
        all.iter()
            .filter(|&&(_, from, wrapper)| from.iter().any(|&n| if wrapper { read.is_none() || has(n) } else { named.contains(n) }))
            .collect()
    } else {
        let runtime = match &read {
            Some(r) => with_carried(dialect, &r.runtime),
            None => HashSet::new(),
        };
        let evidence = read.is_some() && all.iter().any(|&(_, from, wrapper)| !wrapper && from.iter().any(|&n| runtime.contains(n)));
        if evidence {
            all.iter().filter(|&&(_, from, _)| from.iter().any(|&n| has(n))).collect()
        } else {
            all.iter().collect()
        }
    };
    // pg-cursor augments pg, not another driver to name in js.drivers (src/installed-drivers.ts).
    let driver_name = |&(driver, _, _): &DriverEntry| {
        if driver == "pgDriver" && (read.is_none() || has("pg-cursor")) {
            "pgCursorDriver".to_string()
        } else {
            driver.to_string()
        }
    };
    Some(keep.into_iter().map(driver_name).collect())
}

fn nearest_package_json(from: &Path) -> Option<PathBuf> {
    let start = if from.is_file() { from.parent()? } else { from };
    start.ancestors().find(|d| d.join("package.json").exists()).map(Path::to_path_buf)
}

fn read_manifest(dir: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(dir.join("package.json")).ok()?;
    serde_json::from_str(&text).ok()
}

fn read_app(app: &Path, dir: Option<&Path>, workspace: bool) -> Option<ReadApp> {
    let app_dir = nearest_package_json(app)?;
    let found = workspace_root(&app_dir);
    let members = found.as_deref().map(workspace_packages);
    let root = match (&found, &members) {
        (Some(f), Some(m)) if f == &app_dir || m.is_member(&app_dir) => Some(f.clone()),
        _ => None,
    };
    if root.as_deref() == Some(app_dir.as_path()) && !workspace {
        return None;
    }
    let empty_packages = HashMap::new();
    let packages = match (&root, &members) {
        (Some(_), Some(m)) => &m.by_name,
        _ => &empty_packages,
    };
    let mut names = HashSet::new();
    let mut runtime = HashSet::new();
    let mut bun = false;
    let mut seen = HashSet::new();

    fn add(
        d: &Path,
        packages: &HashMap<String, PathBuf>,
        seen: &mut HashSet<PathBuf>,
        names: &mut HashSet<String>,
        runtime: &mut HashSet<String>,
        bun: &mut bool,
    ) {
        let canon = normalize_path(d);
        if !seen.insert(canon.clone()) {
            return;
        }
        let Some(m) = read_manifest(&canon) else { return };
        if m["packageManager"].as_str().is_some_and(|s| s.starts_with("bun@")) || m["engines"].get("bun").is_some_and(|v| !v.is_null()) {
            *bun = true;
        }
        for (section, is_runtime) in [
            ("dependencies", true),
            ("optionalDependencies", true),
            ("peerDependencies", true),
            ("devDependencies", false),
        ] {
            let Some(deps) = m.get(section).and_then(Value::as_object) else { continue };
            for (key, spec_val) in deps {
                let spec = spec_val.as_str();
                let target = spec.and_then(alias_target);
                let local_spec = spec.and_then(local_path_spec);
                let mut candidates = vec![key.as_str()];
                if let Some(t) = target {
                    candidates.push(t);
                }
                for name in candidates {
                    if unpackaged(name).is_some() {
                        continue;
                    }
                    names.insert(name.to_string());
                    if is_runtime {
                        runtime.insert(name.to_string());
                    }
                }
                let local = if let Some(p) = local_spec {
                    Some(canon.join(p))
                } else {
                    packages.get(key).or_else(|| target.and_then(|t| packages.get(t))).cloned()
                };
                if let Some(local_dir) = local {
                    add(&local_dir, packages, seen, names, runtime, bun);
                }
            }
        }
    }

    add(&app_dir, packages, &mut seen, &mut names, &mut runtime, &mut bun);
    if let Some(sql_dir) = dir.and_then(nearest_package_json) {
        add(&sql_dir, packages, &mut seen, &mut names, &mut runtime, &mut bun);
    }
    if workspace {
        if let (Some(_), Some(m)) = (&root, &members) {
            for d in &m.dirs {
                add(d, packages, &mut seen, &mut names, &mut runtime, &mut bun);
            }
        }
    }
    if let Some(r) = &root {
        add(r, packages, &mut seen, &mut names, &mut runtime, &mut bun);
    }
    if CLOUDFLARE.iter().any(|t| names.contains(*t)) {
        for name in ["d1", "durable-object"] {
            names.insert(name.to_string());
            runtime.insert(name.to_string());
        }
    }
    if names.contains("@types/bun") || names.contains("bun-types") {
        bun = true;
    }
    let mut check_dirs = vec![app_dir];
    if let Some(r) = root {
        if !check_dirs.contains(&r) {
            check_dirs.push(r);
        }
    }
    for d in check_dirs {
        for f in ["bun.lock", "bun.lockb", "bunfig.toml"] {
            if d.join(f).exists() {
                bun = true;
            }
        }
    }
    Some(ReadApp { names, runtime, bun })
}

/// Parses `npm:<pkg>[@ver]` or `workspace:<pkg>[@ver]` alias targets (src/installed-drivers.ts:235).
fn alias_target(spec: &str) -> Option<&str> {
    let rest = spec.strip_prefix("npm:").or_else(|| spec.strip_prefix("workspace:"))?;
    let end = if rest.starts_with('@') {
        let slash = rest.find('/')?;
        let scope = &rest[1..slash];
        if scope.is_empty() || scope.starts_with('.') || scope.contains('@') {
            return None;
        }
        let after = &rest[slash + 1..];
        let pkg_end = after.find('@').unwrap_or(after.len());
        slash + 1 + pkg_end
    } else {
        rest.find('@').unwrap_or(rest.len())
    };
    let name = &rest[..end];
    let pkg = name.split('/').next_back().unwrap_or("");
    if pkg.is_empty() || pkg.starts_with('.') || pkg.starts_with('@') || pkg.starts_with('/') {
        return None;
    }
    Some(name)
}

/// Parses `workspace:./...`, `workspace:../...`, `workspace:/...`, `file:...`, `link:...`.
fn local_path_spec(spec: &str) -> Option<&str> {
    if let Some(rest) = spec.strip_prefix("workspace:") {
        if rest.starts_with("./") || rest.starts_with("../") || rest.starts_with('/') {
            return Some(rest);
        }
        return None;
    }
    spec.strip_prefix("file:").or_else(|| spec.strip_prefix("link:")).filter(|s| !s.is_empty())
}

fn workspace_root(dir: &Path) -> Option<PathBuf> {
    for d in dir.ancestors() {
        if let Ok(yaml) = std::fs::read_to_string(d.join("pnpm-workspace.yaml")) {
            if yaml.lines().any(|l| l.starts_with("packages") && l["packages".len()..].trim_start_matches([' ', '\t']).starts_with(':')) {
                return Some(d.to_path_buf());
            }
        }
        if let Some(m) = read_manifest(d) {
            if m.get("workspaces").is_some_and(|v| !v.is_null()) {
                return Some(d.to_path_buf());
            }
        }
        for deno in ["deno.json", "deno.jsonc"] {
            if let Ok(t) = std::fs::read_to_string(d.join(deno)) {
                if t.contains("\"workspace\"") && t.split("\"workspace\"").skip(1).any(|rest| rest.trim_start().starts_with(':')) {
                    return Some(d.to_path_buf());
                }
            }
        }
    }
    None
}

struct WorkspaceMembers {
    root: PathBuf,
    included: Vec<String>,
    excluded: Vec<String>,
    by_name: HashMap<String, PathBuf>,
    dirs: Vec<PathBuf>,
}

impl WorkspaceMembers {
    fn is_member(&self, dir: &Path) -> bool {
        if !dir.join("package.json").exists() {
            return false;
        }
        let rel = relative_posix(&self.root, dir);
        let file = format!("{rel}/package.json");
        self.included.iter().any(|g| glob_matches(&file, &format!("{g}/package.json")))
            && !self.excluded.iter().any(|g| glob_matches(&file, &format!("{g}/package.json")))
    }
}

fn workspace_packages(root: &Path) -> WorkspaceMembers {
    let mut globs: Vec<String> = Vec::new();
    if let Ok(yaml) = std::fs::read_to_string(root.join("pnpm-workspace.yaml")) {
        let mut lines = yaml.lines();
        while let Some(line) = lines.next() {
            if let Some(rest) = line.strip_prefix("packages") {
                if let Some(after_colon) = rest.trim_start_matches([' ', '\t']).strip_prefix(':') {
                    let trimmed = after_colon.trim();
                    if let Some(flow) = trimmed.strip_prefix('[').and_then(|s| s.split(']').next()) {
                        globs.extend(flow.split(',').map(str::to_string));
                    } else {
                        for item_line in lines.by_ref() {
                            let t = item_line.trim();
                            if t.is_empty() || t.starts_with('#') {
                                continue;
                            }
                            let Some(after_dash) = t.strip_prefix('-') else { break };
                            let item = after_dash.split('#').next().unwrap_or("").trim();
                            if !item.is_empty() {
                                globs.push(item.to_string());
                            }
                        }
                    }
                    break;
                }
            }
        }
    }
    for f in ["package.json", "deno.json", "deno.jsonc"] {
        if let Ok(raw) = std::fs::read_to_string(root.join(f)) {
            let text = if f == "package.json" {
                raw
            } else {
                raw.lines().map(|l| if l.trim_start().starts_with("//") { "" } else { l }).collect::<Vec<_>>().join("\n")
            };
            if let Ok(m) = serde_json::from_str::<Value>(&text) {
                let ws = m
                    .get("workspaces")
                    .and_then(|w| w.as_array().or_else(|| w.get("packages").and_then(Value::as_array)))
                    .or_else(|| m.get("workspace").and_then(Value::as_array));
                if let Some(arr) = ws {
                    for w in arr {
                        if let Some(s) = w.as_str() {
                            globs.push(s.to_string());
                        }
                    }
                }
            }
        }
    }
    let mut included = Vec::new();
    let mut excluded = Vec::new();
    for g in globs {
        let g = g.trim().trim_matches(|c| c == '"' || c == '\'');
        if let Some(rest) = g.strip_prefix('!') {
            let cleaned = clean_glob(rest);
            if !cleaned.is_empty() {
                excluded.push(cleaned);
            }
        } else {
            let cleaned = clean_glob(g);
            if !cleaned.is_empty() {
                included.push(cleaned);
            }
        }
    }
    let mut members = WorkspaceMembers {
        root: root.to_path_buf(),
        included,
        excluded,
        by_name: HashMap::new(),
        dirs: Vec::new(),
    };
    let mut found_dirs = Vec::new();
    collect_dirs(root, 10, &mut found_dirs);
    for d in found_dirs {
        if !members.is_member(&d) {
            continue;
        }
        if let Some(name) = read_manifest(&d).and_then(|m| m["name"].as_str().map(String::from)) {
            members.by_name.insert(name, d.clone());
        }
        members.dirs.push(d);
    }
    members
}

fn clean_glob(g: &str) -> String {
    g.trim_start_matches("./").trim_end_matches('/').to_string()
}

fn collect_dirs(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if !ft.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') || SKIPPED_DIRS.contains(&name_str.as_ref()) {
            continue;
        }
        let path = entry.path();
        out.push(path.clone());
        collect_dirs(&path, depth - 1, out);
    }
}

/// Glob matching over `/`-separated path segments (`*`, `?`, `**`, `{a,b}`), matching Node's
/// `matchesGlob` for workspace patterns like `packages/*`, `apps/**`, `packages/{api,worker}`.
fn glob_matches(path: &str, pattern: &str) -> bool {
    let s_segs: Vec<&str> = path.split('/').collect();
    expand_braces(pattern).iter().any(|expanded| {
        let p_segs: Vec<&str> = expanded.split('/').collect();
        match_segs(&s_segs, &p_segs)
    })
}

fn expand_braces(pattern: &str) -> Vec<String> {
    let bytes = pattern.as_bytes();
    let Some(open) = bytes.iter().position(|&b| b == b'{') else {
        return vec![pattern.to_string()];
    };
    let mut depth = 0usize;
    let mut parts: Vec<(usize, usize)> = Vec::new();
    let mut part_start = open + 1;
    let mut close = None;
    for (i, &b) in bytes.iter().enumerate().skip(open) {
        match b {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    parts.push((part_start, i));
                    close = Some(i);
                    break;
                }
            }
            b',' if depth == 1 => {
                parts.push((part_start, i));
                part_start = i + 1;
            }
            _ => {}
        }
    }
    let Some(close_idx) = close else {
        return vec![pattern.to_string()];
    };
    let prefix = &pattern[..open];
    let suffix = &pattern[close_idx + 1..];
    let mut out = Vec::new();
    for (s, e) in parts {
        for mid in expand_braces(&pattern[s..e]) {
            for tail in expand_braces(suffix) {
                out.push(format!("{prefix}{mid}{tail}"));
            }
        }
    }
    out
}

fn match_segs(s: &[&str], p: &[&str]) -> bool {
    if p.is_empty() {
        return s.is_empty();
    }
    if p[0] == "**" {
        for k in 0..=s.len() {
            if match_segs(&s[k..], &p[1..]) {
                return true;
            }
        }
        return false;
    }
    if s.is_empty() {
        return false;
    }
    seg_matches(s[0], p[0]) && match_segs(&s[1..], &p[1..])
}

fn seg_matches(text: &str, pat: &str) -> bool {
    let t: Vec<char> = text.chars().collect();
    let p: Vec<char> = pat.chars().collect();
    let (mut ti, mut pi) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            ti += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = Some(pi);
            star_t = ti;
            pi += 1;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

// ---------------------------------------------------------------------------------------------
// Codec library installation checks (src/project.ts, `libraryProblem`, `geojsonTypesProblem`).

fn installed_pkg(name: &str, dir: &Path) -> Option<Value> {
    let start = normalize_path(dir);
    for at in start.ancestors() {
        let file = at.join("node_modules").join(name).join("package.json");
        if file.exists() {
            return Some(std::fs::read_to_string(&file).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Object(Default::default())));
        }
    }
    None
}

/// Why a file in `dir` cannot use codec library `library` (src/project.ts, `libraryProblem`).
pub(crate) fn library_problem(library: &str, dir: &Path) -> Option<String> {
    let types_pkg = if library == "big.js" { Some("@types/big.js") } else { None };
    let family = if library == "ip-address" { "inet" } else { "decimal" };
    let setting = format!("js.codecs.{family} is {library} in the project file");
    let Some(pkg) = installed_pkg(library, dir) else {
        let fix = if family == "decimal" { "set js.codecs.decimal to string" } else { "leave js.codecs.inet out" };
        return Some(format!("{setting}, and no {library} is installed where this file can import it: install it (npm install {library}), or {fix}."));
    };
    let typed = pkg.get("types").is_some_and(|v| !v.is_null())
        || pkg.get("typings").is_some_and(|v| !v.is_null())
        || pkg.get("exports").is_some_and(|e| e.to_string().contains("\"types\""));
    if !typed {
        if let Some(tp) = types_pkg {
            if installed_pkg(tp, dir).is_none() {
                return Some(format!("{setting}, which ships no types of its own: install {tp} beside it (npm install --save-dev {tp})."));
            }
        }
    }
    None
}

/// Why a file in `dir` cannot use GeoJSON types (src/project.ts, `geojsonTypesProblem`).
pub(crate) fn geojson_types_problem(dir: &Path) -> Option<String> {
    if installed_pkg("@types/geojson", dir).is_some() {
        return None;
    }
    Some("js.codecs.geometry is GeoJSON in the project file, whose types are @types/geojson's, and @types/geojson is not installed where this file can import it: install it (npm install --save-dev @types/geojson).".into())
}

// ---------------------------------------------------------------------------------------------
// Path helpers.

/// The package directory at or above `from`, else `from` itself (src/project.ts, `packageDir`).
pub(crate) fn package_dir_or_self(from: &Path, env: &HashMap<String, String>) -> PathBuf {
    project::package_dir(from, env).unwrap_or_else(|| normalize_path(from))
}

/// Lexical path normalization (resolving `.` and `..` without touching the filesystem).
pub(crate) fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// Relative path from `base` to `target` with `/` separators (`"."` when equal).
pub(crate) fn relative_posix(base: &Path, target: &Path) -> String {
    let b = normalize_path(base);
    let t = normalize_path(target);
    let b_comps: Vec<Component<'_>> = b.components().collect();
    let t_comps: Vec<Component<'_>> = t.components().collect();
    let mut common = 0;
    while common < b_comps.len() && common < t_comps.len() && b_comps[common] == t_comps[common] {
        common += 1;
    }
    let mut parts: Vec<String> = Vec::new();
    for _ in common..b_comps.len() {
        parts.push("..".to_string());
    }
    for comp in &t_comps[common..] {
        parts.push(comp.as_os_str().to_string_lossy().into_owned());
    }
    if parts.is_empty() { ".".to_string() } else { parts.join("/") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_drivers_handles_cloudflare_bare_declared_and_libsql() {
        let dir = std::env::temp_dir().join(format!("reylo-ts-drivers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // pg-cursor augments pg, including when js.drivers names pg explicitly.
        std::fs::write(dir.join("package.json"), r#"{"dependencies":{"pg":"*"}}"#).unwrap();
        assert_eq!(installed_drivers(Dialect::Postgres, Some(&dir), Some(&dir), None, true).unwrap(), vec!["pgDriver"]);
        std::fs::write(dir.join("package.json"), r#"{"dependencies":{"pg":"*","pg-cursor":"*"}}"#).unwrap();
        for declared in [None, Some(["pg".to_string()].as_slice())] {
            assert_eq!(installed_drivers(Dialect::Postgres, Some(&dir), Some(&dir), declared, true).unwrap(), vec!["pgCursorDriver"]);
        }

        // Bare package -> all 12 SQLite drivers.
        std::fs::write(dir.join("package.json"), r#"{"type":"module"}"#).unwrap();
        assert_eq!(installed_drivers(Dialect::Sqlite, Some(&dir), Some(&dir), None, true).unwrap().len(), 12);

        // Wrangler -> durableObjectDriver, syncSqliteDriver, d1Driver.
        std::fs::write(dir.join("package.json"), r#"{"type":"module","devDependencies":{"wrangler":"*"}}"#).unwrap();
        assert_eq!(
            installed_drivers(Dialect::Sqlite, Some(&dir), Some(&dir), None, true).unwrap(),
            vec!["durableObjectDriver", "syncSqliteDriver", "d1Driver"]
        );

        // Declared `js.drivers: [d1]`.
        assert_eq!(
            installed_drivers(Dialect::Sqlite, Some(&dir), Some(&dir), Some(&["d1".to_string()]), true).unwrap(),
            vec!["d1Driver"]
        );

        // `@libsql/client`.
        std::fs::write(dir.join("package.json"), r#"{"type":"module","dependencies":{"@libsql/client":"*"}}"#).unwrap();
        assert_eq!(
            installed_drivers(Dialect::Sqlite, Some(&dir), Some(&dir), None, true).unwrap(),
            vec!["durableObjectDriver", "syncSqliteDriver", "libsqlDriver", "d1Driver"]
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn relative_posix_computes_sibling_and_parent_paths() {
        assert_eq!(relative_posix(Path::new("/a/b"), Path::new("/a/b")), ".");
        assert_eq!(relative_posix(Path::new("/a/b"), Path::new("/a/b/src/q.sql")), "src/q.sql");
        assert_eq!(relative_posix(Path::new("/a/b/c"), Path::new("/a/b/src/q.sql")), "../src/q.sql");
    }

    #[test]
    fn workspace_glob_supports_brace_alternation() {
        assert!(glob_matches("packages/api/package.json", "packages/{api,worker}/package.json"));
        assert!(glob_matches("packages/worker/package.json", "packages/{api,worker}/package.json"));
        assert!(!glob_matches("packages/web/package.json", "packages/{api,worker}/package.json"));
        assert!(glob_matches("apps/a/b/package.json", "{apps,libs}/**/package.json"));
    }
}
