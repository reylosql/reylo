//! `reylo generate:blood`: every `.sql` file the paths name, written into one Blood module of a
//! function each, over Blood's own `sql` package. The statements are read by the same reader as
//! `reylo generate:typescript` (`crate::generate`).
//!
//! Blood has no inline macros, and a `@derive` is a pure function of a type, with no file or database
//! to read, so the types are written ahead of time. A package can't implement `sql.FromVal` for a
//! type of `std`'s, and `sql.Row` fails with no word of the column, so each row has a reader of its
//! own, through the helpers of `helpers.blood` the module uses.

mod types;

use crate::generate::{self, Runner, Stopped};
use crate::ts_module::place;
use crate::ts_packages::{normalize_path, relative_posix};
use crate::typescript::{export_name, items, leading_comment, untyped_params};
use reylo_engine_core::config::BloodCodecs;
use reylo_engine_core::dialect::Dialect;
use reylo_engine_core::lex::lex;
use reylo_migrate::commands::paint;
use reylo_migrate::terminal::Stream;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub(crate) const USAGE: &str = "Usage: reylo generate:blood [<file.sql | directory | 'glob'> ...]
                     --out <file.blood> [--namespace <name>] [--url <url>]
                     [--check]

A preview: what it writes may change in any release.

Writes every .sql file's query into one Blood module, typed by the project's
database or --url. Each is a function named after its file, get_user.sql as
get_user, which runs on Blood's sql package. Reads Postgres and SQLite, the
databases that package has drivers for.

Reads the current directory when no paths are given. The namespace is the
package's name in the nearest package.blood and the file's own, as
shop.queries for src/queries.blood, unless --namespace names another.

--check compares without writing the file. Exits with 1 when any statement
fails or --check finds a difference, and with 2 when the database can't be
reached and reylo/.cache/ holds no analysis from before. Any of them writes
nothing.";

/// The first line of the file the generator writes, checked before overwriting an existing file.
const MARK: &str = "// Written by `reylo generate:blood`.\n";
const HELPERS: &str = include_str!("helpers.blood");

pub(crate) fn run(paths: &[String], out: Option<&str>, url: Option<&str>, namespace: Option<&str>, check: bool) -> i32 {
    let usage = |message: &str| {
        eprintln!("reylo generate:blood: {message} (reylo generate:blood --help)");
        2
    };
    let Some(shown) = out else {
        return usage("name the file to write with --out, as --out src/queries.blood");
    };
    if Path::new(shown).extension().and_then(|e| e.to_str()) != Some("blood") {
        return usage(&format!("--out names a .blood file, not {shown}"));
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let out = normalize_path(&cwd.join(shown));
    let namespace = match namespace.map_or_else(|| namespace_of(&out), |n| Ok(n.to_string())) {
        Ok(name) => name,
        Err(why) => return usage(&why),
    };
    if !namespace.split('.').all(identifier) {
        return usage(&format!("--namespace takes a Blood namespace, as shop.queries, not {namespace}"));
    }
    let url = match url.map(|u| generate::named_url(u, &cwd)).transpose() {
        Ok(url) => url,
        Err(why) => return usage(&why),
    };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    let written = runtime
        .block_on(module(paths, &cwd, url, &namespace))
        .and_then(|text| save(&out, &text, check).map_err(|why| vec![format!("{shown}: {why}")].into()));
    match written {
        Ok(true) => println!("{} Wrote {shown}", paint("green", "✓")),
        Ok(false) => println!("{}", paint("dim", &format!("» No change to {shown}"))),
        Err(Stopped { errors, unreachable }) => {
            for line in errors {
                eprintln!("{} {line}", Stream::Stderr.paint("bold red", "✗"));
            }
            return if unreachable { 2 } else { 1 };
        }
    }
    0
}

/// The namespace a file has by default: its package's name, then its own.
fn namespace_of(out: &Path) -> Result<String, String> {
    let stem = out.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
    let manifest = out.ancestors().skip(1).map(|dir| dir.join("package.blood")).find(|file| file.is_file());
    let named = manifest.as_deref().and_then(|file| std::fs::read_to_string(file).ok()).and_then(|text| package_name(&text));
    match named {
        Some(package) => Ok(format!("{package}.{stem}")),
        None => Err("no package.blood above the file names a package: name the namespace with --namespace, as --namespace shop.queries".into()),
    }
}

/// `name: "shop"` of a `Package { ... }`: its own, the first in the file, never a dependency's.
fn package_name(manifest: &str) -> Option<String> {
    let body = &manifest[manifest.find("Package")?..];
    let own = body.lines().map(|line| line.split("//").next().unwrap_or_default()).find_map(|line| {
        let at = line.find("name:")?;
        (!line[..at].contains("Dep")).then(|| line[at + 5..].trim_start())
    })?;
    own.strip_prefix('"')?.split('"').next().map(str::to_string)
}

fn save(path: &Path, text: &str, check: bool) -> Result<bool, String> {
    match std::fs::read_to_string(path) {
        // Git can change line endings on checkout.
        Ok(old) if old.replace("\r\n", "\n") == text => return Ok(false),
        Ok(old) if !old.starts_with(MARK.trim_end()) => {
            return Err("reylo generate:blood did not write this file: name another one with --out".into());
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("cannot read it: {e}")),
    }
    if check {
        return Err("missing or out of date: run reylo generate:blood without --check".into());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create its directory: {e}"))?;
    }
    std::fs::write(path, text).map_err(|e| format!("cannot write it: {e}"))?;
    Ok(true)
}

async fn module(inputs: &[String], base: &Path, url: Option<String>, namespace: &str) -> Result<String, Stopped> {
    let here = [String::from(".")];
    let files = reylo_build::files::gather(if inputs.is_empty() { &here } else { inputs }, base)?;
    let mut runner = Runner::new(base.to_path_buf(), url);
    let mut errors = Vec::new();
    let mut named = BTreeMap::<String, PathBuf>::new();
    for file in files {
        let shown = relative_posix(base, &file);
        match snake(file.file_stem().and_then(|s| s.to_str()).unwrap_or_default()) {
            None => errors.push(format!("{shown}: a query is named after its file: use letters, digits, - and _, starting with a letter")),
            Some(name) => {
                if let Some(first) = named.insert(name.clone(), file) {
                    errors.push(format!("{} and {shown} are both {name}: rename one", relative_posix(base, &first)));
                }
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors.into());
    }
    let accepts = |dialect: Dialect| match dialect {
        Dialect::Postgres | Dialect::Sqlite => Ok(()),
        other => Err(format!("Blood's sql package has no {} driver: generate:blood reads Postgres and SQLite", other.title())),
    };
    let mut module = Module { names: named.keys().cloned().collect(), ..Default::default() };
    for (name, file) in &named {
        let shown = relative_posix(base, file);
        let read = generate::read(&mut runner, accepts, file, base, |project, dialect, sql, analysis| {
            let refused: Vec<String> = items(&analysis["diagnostics"])
                .iter()
                .map(|d| format!("{shown}:{}: {}", place(&sql, d["start"].as_u64().unwrap_or_default() as usize), d["message"].as_str().unwrap_or_default()))
                .collect();
            if !refused.is_empty() {
                return Err(refused);
            }
            if project.strict_params() {
                let placeholders: Vec<_> = lex(&sql, dialect).map(|l| l.placeholders.into_iter().map(|p| (p.name, p.start, p.end)).collect()).unwrap_or_default();
                let project_file = project.file.as_deref().map_or_else(|| ".reylo.yaml".into(), |f| relative_posix(base, f));
                let untyped = untyped_params(&sql, &analysis, &placeholders, &project_file);
                if !untyped.is_empty() {
                    return Err(untyped.iter().map(|d| format!("{shown}:{}: {}", place(&sql, d.start), d.message)).collect());
                }
            }
            module.codecs = project.config.blood.codecs;
            module.commented = project.config.sqlcommenter.unwrap_or(true);
            module.nested = project.config.allow_nested_arrays.unwrap_or(false);
            let about = leading_comment(&sql, dialect).prose;
            module.query(dialect, name, &relative_posix(&project.root, file), &about, &analysis).map_err(|why| vec![format!("{shown}: {why}")])
        })
        .await;
        errors.extend(read.err().into_iter().flatten());
    }
    if errors.is_empty() {
        Ok(module.finish(namespace))
    } else {
        Err(Stopped { errors, unreachable: runner.unreachable })
    }
}

/// The file being written: the types its queries share, then each query's own with its function.
#[derive(Default)]
struct Module {
    shared: BTreeMap<String, String>,
    queries: String,
    /// Every query's name.
    names: BTreeSet<String>,
    /// Each type's definition, so that one name never means two types.
    defined: BTreeMap<String, String>,
    /// The types the query being written defines, in order.
    own: Vec<String>,
    /// The types that query's project picks, `blood.codecs` in its project file.
    codecs: BloodCodecs,
    /// That query's file, which its errors name.
    source: String,
    /// Whether the type being written is a parameter's.
    sending: bool,
    /// Whether that type is a member's of a `::row(…)`, which is sent as JSON.
    member: bool,
    /// Whether a Postgres array can hold arrays, `allow_nested_arrays` in the project file.
    nested: bool,
    /// Whether each statement ends with a comment naming its file, `sqlcommenter` in the project file.
    commented: bool,
    /// The JSON Schema the cast of the parameter being written gives it.
    written: Option<Value>,
    /// Whether the JSON being written holds an `f64`, whose NaN and infinities JSON has no form for.
    floats: bool,
}

impl Module {
    fn define(&mut self, name: &str, definition: String) -> Result<(), String> {
        if reserved(name) {
            return Err(format!("a type would be named {name}, which Blood has: rename the file"));
        }
        match self.defined.get(name) {
            Some(same) if *same == definition => {}
            Some(_) => return Err(format!("two types would be named {name}: rename one of the files, or alias the column")),
            None => {
                self.defined.insert(name.into(), definition.clone());
                self.own.push(definition);
            }
        }
        Ok(())
    }

    fn query(&mut self, dialect: Dialect, name: &str, source: &str, about: &str, analysis: &Value) -> Result<(), String> {
        if name.starts_with("reylo_") {
            return Err(format!("{name} is a name the module's own helpers may have: rename the file"));
        }
        self.source = source.into();
        let title = pascal(name.trim_start_matches("r#")).ok_or("the file's name makes no type's name")?;
        let text = analysis["rewritten"]["sql"].as_str().ok_or("the analysis has no SQL")?;
        let params = items(&analysis["params"]);

        let mut fields = Vec::new();
        let mut binds = BTreeMap::new();
        for param in params {
            let raw = param["name"].as_str().unwrap_or_default();
            let id = field(raw).ok_or_else(|| format!("name the parameter {raw:?} with letters, digits and _"))?;
            let ty = self.param(dialect, param, &part(&title, raw))?;
            let (spelled, bind) = ty.param(param, &format!("p.{id}"));
            fields.push(format!("{}    pub {id}: {spelled},\n", comment(param)));
            // What refuses a value names the query and the parameter.
            binds.insert(raw, bind.replace('~', &format!("{}, {}", literal(source), literal(raw))));
        }
        let takes = if fields.is_empty() {
            String::new()
        } else {
            self.define(&format!("{title}Params"), format!("pub struct {title}Params {{\n{}}}\n", fields.concat()))?;
            format!("p: {title}Params")
        };
        // SQLite's `?` is bound once for each place, so a parameter written twice is sent twice.
        let sent = items(&analysis["rewritten"]["order"])
            .iter()
            .map(|n| binds.get(n.as_str().unwrap_or_default()).cloned().ok_or_else(|| format!("no type for parameter {n}")))
            .collect::<Result<Vec<_>, _>>()?;

        let row = format!("{title}Row");
        // `query` and `returning` differ in the connection the driver takes: a statement that writes needs the writer's.
        let runner = if analysis["kind"] == "select" { ".Query" } else { ".Returning" };
        let (returns, read) = match analysis["cardinality"].as_str().unwrap_or_default() {
            "none" => ("i64".to_string(), None),
            "one" => (row, Some("reylo_one")),
            "at_most_one" => (format!("Option<{row}>"), Some("reylo_at_most_one")),
            "many" => (format!("Vec<{row}>"), Some("reylo_read")),
            other => return Err(format!("no Blood result for the cardinality {other:?}")),
        };
        let reader = if read.is_none() { String::new() } else { self.row(dialect, &title, items(&analysis["columns"]))? };

        let listed = body(dialect, analysis, text);
        let out = &mut self.queries;
        for definition in self.own.drain(..) {
            out.push_str(&definition);
            out.push('\n');
        }
        out.push_str(&reader);
        for line in lines(about) {
            out.push_str(format!("/// {line}").trim_end());
            out.push('\n');
        }
        if !about.is_empty() {
            out.push_str("///\n");
        }
        out.push_str(&format!("/// `{source}`\npub fn {name}({takes}) -> {returns} needs {{ sql.Db }} fails {{ {} }} {{\n", if read.is_some() || sent.iter().any(|bind| bind.contains(")?")) { "sql.Error, Unreadable" } else { "sql.Error" }));
        let values = sent.join(", ");
        let values = if values.len() <= 100 { values } else { format!("\n        {},\n    ", sent.join(",\n        ")) };
        if let Some(body) = listed {
            let query = format!("{}_query", name.trim_start_matches("r#"));
            if self.names.contains(&query) {
                return Err(format!("{query} is the name of this list before it runs, and of another file's query: rename one of the two"));
            }
            let given = if takes.is_empty() { "" } else { "p" };
            let tag = if self.commented { tag(source) } else { String::new() };
            let (before, after) = if dialect == Dialect::Sqlite { (format!("{tag} "), String::new()) } else { (String::new(), format!(" {tag}")) };
            let values = if sent.iter().any(|bind| bind.contains(")?")) { format!("try {{ [{values}] }}") } else { format!(".Ok([{values}])") };
            let of = format!("({}, {}, {})", literal(before.trim_start()), literal(body), literal(after.trim_end()));
            out.push_str(&format!("    {query}({given}).run()?\n}}\n\n/// `{source}` before it runs, to filter, sort and page.\npub fn {query}({takes}) -> List<{title}Row> {{\n"));
            out.push_str(&format!("    reylo_unrun({}, .{}, {}, {of}, {values})\n}}\n\n", literal(source), if dialect == Dialect::Sqlite { "Sqlite" } else { "Postgres" }, literal(&format!("\"{}\"", name.trim_start_matches("r#")))));
            return Ok(());
        }
        // The statement as Reylo analyzed it, without the whitespace after it.
        let text = text.trim_end_matches(SPACE);
        let sql = literal(&if self.commented { commented(text, source, dialect) } else { text.to_string() });
        out.push_str(&match read {
            None => format!("    sql.frag({sql}).prepare()?.exec([{values}])?\n}}\n\n"),
            Some(read) => format!("    {read}({}, reylo_rows({runner}, {sql}, [{values}])?)?\n}}\n\n", literal(source)),
        });
        Ok(())
    }

    /// The row's struct, defined, and its reader.
    fn row(&mut self, dialect: Dialect, title: &str, columns: &[Value]) -> Result<String, String> {
        let mut seen = BTreeSet::new();
        let mut names = Vec::new();
        let mut fields = String::new();
        let mut reads = String::new();
        for (slot, column) in columns.iter().enumerate() {
            let raw = column["name"].as_str().unwrap_or_default();
            let id = field(raw).ok_or_else(|| format!("the column {raw:?} makes no field's name: alias it, as `as total`"))?;
            if !seen.insert(id.clone()) {
                return Err(format!("two columns are named {raw}: alias one"));
            }
            let ty = self.column(dialect, column, &part(title, raw))?;
            fields.push_str(&format!("{}    pub {id}: {},\n", comment(column), ty.name(column)));
            reads.push_str(&format!("            {id}: {},\n", ty.read(column, &format!("r.vals[reylo_at(map, {slot}, mut seen)]"))));
            names.push(literal(raw));
        }
        let row = format!("{title}Row");
        self.define(&row, format!("@derive(Eq, Show)\npub struct {row} {{\n{fields}}}\n"))?;
        Ok(format!(
            "impl ReyloRow for {row} {{\n    fn columns() -> Vec<str> {{ [{}] }}\n    fn read(r: sql.Record, map: [u32], mut seen: u64) -> Self fails {{ sql.Error, ReyloMisread }} {{\n        {row} {{\n{reads}        }}\n    }}\n}}\n\n",
            names.join(", ")
        ))
    }

    fn finish(self, namespace: &str) -> String {
        let shared: String = self.shared.values().map(|definition| format!("{definition}\n")).collect();
        let body = format!("{shared}{}", self.queries);
        let (public, private) = helpers(&body);
        format!("{MARK}namespace {namespace}\n\n{}\n", format!("{public}{body}{private}").trim_end())
    }
}

/// The text of a list's statement a query can go around, up to its last token: one that says nothing of its rows that the
/// query around it would undo, whose columns that query can name.
fn body<'a>(dialect: Dialect, analysis: &Value, text: &'a str) -> Option<&'a str> {
    let outer = analysis.get("outer").filter(|outer| !outer.is_null() && analysis["cardinality"] == "many")?;
    if ["order", "limit", "lock", "writes"].iter().any(|says| outer[says] == true) {
        return None;
    }
    // SQLite reads two names as one whatever their case.
    let named = |column: &Value| column["name"].as_str().map(|name| if dialect == Dialect::Sqlite { name.to_ascii_lowercase() } else { name.into() });
    let names: Option<BTreeSet<String>> = items(&analysis["columns"]).iter().map(named).collect();
    if names?.len() != items(&analysis["columns"]).len() {
        return None;
    }
    Some(outer["end"].as_u64().map_or(text, |end| &text[..end as usize]).trim_end_matches(SPACE))
}

/// A comment's lines, where Blood ends one: at a carriage return too.
fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().flat_map(|line| line.split('\r'))
}

/// The comment the database keeps on a column, as its field's.
fn comment(of: &Value) -> String {
    of["comment"].as_str().into_iter().flat_map(lines).map(|line| format!("{}\n", format!("    /// {line}").trim_end())).collect()
}

/// The helpers `body` calls, and those they call, in the order `helpers.blood` has them: the type a
/// caller sees, and the private rest.
fn helpers(body: &str) -> (String, String) {
    let all: Vec<(&str, &str)> = HELPERS
        .trim()
        .split("\n\n")
        .map(|text| {
            let named = |kind: &str| text.find(kind).map(|at| &text[at + kind.len()..]);
            let rest = ["priv fn ", "priv trait ", "priv struct ", "pub struct ", "pub enum ", "impl std.Show for ", "pub fn "].into_iter().find_map(named).expect("each helper is one of these");
            let name = rest.split(['(', '<', ' ', '.']).next().unwrap_or_default();
            // `Nested` has a `List` of its own.
            (if name == "List" { "List<" } else { name }, text)
        })
        .collect();
    let calls = |text: &str, name: &str| {
        let word = |c: char| c == '_' || c.is_ascii_alphanumeric();
        text.match_indices(name).any(|(at, _)| (name.ends_with('<') || !text[at + name.len()..].starts_with(word)) && !text[..at].ends_with(word))
    };
    let mut used: BTreeSet<usize> = (0..all.len()).filter(|&i| calls(body, all[i].0)).collect();
    loop {
        let more: Vec<usize> = (0..all.len()).filter(|i| !used.contains(i) && used.iter().any(|&u| calls(all[u].1, all[*i].0))).collect();
        if more.is_empty() {
            break;
        }
        used.extend(more);
    }
    let written = |public: bool| used.iter().filter(|&&i| (all[i].1.contains("\npub ") || all[i].0 == "Unreadable") == public).map(|&i| format!("{}\n\n", all[i].1)).collect();
    (written(true), written(false))
}

/// Blood's reserved words (`compiler/syntax/parse/token/kinds.blood`), each written `r#word` as a name.
const KEYWORDS: &[&str] = &[
    "Self", "String", "Substring", "all", "as", "assert", "break", "buf", "bundle", "catch", "const", "continue", "copy", "default", "defer", "dyn",
    "else", "ensures", "enum", "errdefer", "extern", "fail", "fails", "false", "fn", "for", "fork", "from", "if", "impl", "in", "is", "layer", "let",
    "linear", "loop", "match", "move", "mut", "namespace", "needs", "priv", "prop", "provide", "pub", "quote", "race", "race_ok", "recur", "region",
    "requires", "return", "scope", "self", "service", "shareable", "simd", "struct", "test", "trait", "true", "try", "type", "view", "where", "while",
    "with_timeout",
];

/// The types a module names bare, which one of its own would hide.
const RESERVED_TYPES: &[&str] = &["Bound", "Eq", "List", "Map", "Nested", "Option", "Range", "Result", "Self", "Show", "String", "Substring", "Unreadable", "Vec"];

/// Whether a type of this name would hide one the module names, its own helpers' among them.
fn reserved(name: &str) -> bool {
    RESERVED_TYPES.contains(&name) || name.starts_with("Reylo")
}

fn identifier(name: &str) -> bool {
    name.starts_with(|c: char| c == '_' || c.is_ascii_alphabetic()) && name != "_" && name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
}

/// A column's or a parameter's own name as a field's.
fn field(name: &str) -> Option<String> {
    identifier(name).then(|| if KEYWORDS.contains(&name) { format!("r#{name}") } else { name.to_string() })
}

/// A name no alias changes, a JSON key's or a `::rows(…)` member's, as a field that isn't one of
/// `seen`, and without what marks a keyword: a character Blood's names can't hold is `_` in it.
fn plain(name: &str, seen: &mut BTreeSet<String>) -> Option<(String, String)> {
    let mut plain: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    if plain.starts_with(|c: char| c.is_ascii_digit()) {
        plain.insert(0, '_');
    }
    let id = field(&plain).filter(|_| plain.contains(|c| c != '_'))?;
    seen.insert(id.clone()).then_some((id, plain))
}

/// The type of a query's parameter or column, whose name its row's and its parameters' own types have first.
fn part(title: &str, raw: &str) -> String {
    match titled(raw).as_str() {
        own @ ("Row" | "Params") => format!("{title}{own}Value"),
        own => format!("{title}{own}"),
    }
}

/// A field's name as the end of its type's: `_1` is no word, so it stays as it is.
fn titled(name: &str) -> String {
    pascal(name).unwrap_or_else(|| name.to_string())
}

fn pascal(raw: &str) -> Option<String> {
    let mut name = export_name(raw)?;
    name[..1].make_ascii_uppercase();
    Some(name)
}

/// `GetUser`, `get-user` and `get_user` as `get_user`.
fn snake(stem: &str) -> Option<String> {
    let mut name = String::new();
    for c in export_name(stem)?.chars() {
        if c.is_ascii_uppercase() {
            name.push('_');
        }
        name.push(c.to_ascii_lowercase());
    }
    Some(if KEYWORDS.contains(&name.as_str()) { format!("r#{name}") } else { name })
}

/// The whitespace of a statement: a name can end in any other, as a no-break space.
const SPACE: [char; 6] = [' ', '\t', '\n', '\r', '\x0c', '\x0b'];

/// The sqlcommenter comment that names a file.
fn tag(source: &str) -> String {
    let mut file = String::new();
    for b in source.bytes() {
        match b {
            b'\'' => file.push_str("\\'"),
            b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'(' | b')' => file.push(b as char),
            b if b.is_ascii_alphanumeric() => file.push(b as char),
            b => file.push_str(&format!("%{b:02X}")),
        }
    }
    format!("/*file='{file}'*/")
}

/// The statement with a sqlcommenter comment naming its file, as every language's has it
/// (`src/sqlcommenter.ts`, all held to `tests/sqlcommenter-cases.json`): at its end, or on SQLite, which names a column
/// after its text, and ClickHouse at its start.
fn commented(text: &str, source: &str, dialect: Dialect) -> String {
    let tag = tag(source);
    if matches!(dialect, Dialect::Sqlite | Dialect::Clickhouse) {
        return format!("{tag} {text}");
    }
    let body = text.trim_end_matches(|c| c == ';' || SPACE.contains(&c));
    let semicolon = if text[body.len()..].contains(';') { ";" } else { "" };
    // A line comment on the last line would take the tag in.
    let line = if body.lines().last().is_some_and(|last| last.contains("--") || last.contains('#')) { "\n" } else { " " };
    format!("{body}{line}{tag}{semicolon}")
}

/// A string literal: SQL over several lines as a raw string, which reads as the file does.
fn literal(text: &str) -> String {
    let plain = text.chars().all(|c| c == '\n' || c == '\t' || !c.is_control());
    if plain && (text.contains('\n') || text.contains(['"', '\\', '$'])) {
        let marks = (1..).map(|n| "#".repeat(n)).find(|m| !text.contains(&format!("\"{m}"))).expect("a run of # longer than any in the text");
        return format!("r{marks}\"{text}\"{marks}");
    }
    quoted(text)
}

/// A string literal on one line, which text can be interpolated into.
fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '$' => out.push_str("$$"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_namespace_is_the_package_s_own_name_and_the_file_s() {
        assert_eq!(package_name("Package {\n    name: \"shop\"\n    deps: [Dep { name: \"sql\" }]\n}").as_deref(), Some("shop"));
        assert_eq!(package_name("Package {\n    deps: [\n        Dep { name: \"sql\" }\n    ]\n    name: \"shop\" // ours\n}").as_deref(), Some("shop"));
        assert_eq!(package_name("Workspace { members: [\"app\"] }"), None);
    }

    #[test]
    fn a_literal_holds_any_statement() {
        assert_eq!(literal("id"), "\"id\"");
        assert_eq!(literal("where id = $1\n"), "r#\"where id = $1\n\"#");
        assert_eq!(literal("select \"#\""), "r##\"select \"#\"\"##");
        assert_eq!(literal("a = $1\r\n"), "\"a = $$1\\r\\n\"");
    }

    #[test]
    fn a_name_that_blood_reserves_is_a_raw_identifier() {
        assert_eq!(field("test").as_deref(), Some("r#test"));
        assert_eq!(field("count(*)"), None);
        assert_eq!(snake("GetUser").as_deref(), Some("get_user"));
        assert_eq!(snake("get-user").as_deref(), Some("get_user"));
        assert_eq!(snake("match").as_deref(), Some("r#match"));
    }

    #[test]
    fn a_name_no_alias_changes_is_one_field_or_refused() {
        let mut seen = BTreeSet::new();
        let mut named = |name| plain(name, &mut seen).map(|(id, _)| id);
        assert_eq!(named("two words").as_deref(), Some("two_words"));
        assert_eq!(named("two_words"), None);
        assert_eq!(named("2nd").as_deref(), Some("_2nd"));
        assert_eq!(named("type").as_deref(), Some("r#type"));
        assert_eq!(named("日本"), None);
        assert_eq!((titled("_1").as_str(), titled("two_words").as_str()), ("_1", "TwoWords"));
    }

    #[test]
    fn a_statement_names_its_file_as_every_language_s_does() {
        let cases = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/sqlcommenter-cases.json")).unwrap();
        for case in items(&serde_json::from_str::<Value>(&cases).unwrap()["cases"]) {
            let text = |key: &str| case[key].as_str().unwrap_or_default();
            let dialect = [Dialect::Mysql, Dialect::Sqlite, Dialect::Sqlserver, Dialect::Clickhouse].into_iter().find(|d| d.name() == text("dialect")).unwrap_or(Dialect::Postgres);
            assert_eq!(commented(text("sql"), text("file"), dialect), text("sent"), "{}", text("why"));
        }
    }

    #[test]
    fn each_helper_has_a_name_of_its_own() {
        let mut seen = BTreeSet::new();
        for text in HELPERS.trim().split("\n\n") {
            let named = text.split("priv fn ").nth(1).map(|rest| rest.split(['(', '<']).next().unwrap_or_default());
            assert!(named.is_none_or(|name| seen.insert(name)), "{named:?} twice");
        }
    }

    #[test]
    fn a_list_a_query_can_go_around_has_one_to_filter() {
        let column = |name: &str| serde_json::json!({ "name": name, "type": { "kind": "integer", "bits": 64 } });
        let analysis = |outer: Value, names: &[&str]| serde_json::json!({
            "kind": "select", "cardinality": "many", "outer": outer, "params": [],
            "rewritten": { "sql": "select id from posts; -- all", "order": [] }, "columns": names.iter().map(|name| column(name)).collect::<Vec<_>>(),
        });
        let text = "select id from posts; -- all";
        let of = |dialect, outer, names: &[&str]| body(dialect, &analysis(outer, names), text).map(str::to_string);
        assert_eq!(of(Dialect::Postgres, serde_json::json!({ "end": 20 }), &["id", "ID"]).as_deref(), Some("select id from posts"));
        assert_eq!(of(Dialect::Sqlite, serde_json::json!({ "end": 20 }), &["id", "ID"]), None);
        for says in ["order", "limit", "lock", "writes"] {
            assert_eq!(of(Dialect::Postgres, serde_json::json!({ says: true }), &["id"]), None, "{says}");
        }
        assert_eq!(of(Dialect::Postgres, Value::Null, &["id"]), None);
        let written = |commented, names: &[&str]| {
            let mut module = Module { commented, names: names.iter().map(|name| name.to_string()).collect(), ..Default::default() };
            module.query(Dialect::Postgres, "all_posts", "all_posts.sql", "", &analysis(serde_json::json!({ "end": 20 }), &["id"])).map(|()| module.queries)
        };
        let queries = written(true, &[]).unwrap();
        assert!(queries.contains("    all_posts_query().run()?\n}\n\n/// `all_posts.sql` before it runs, to filter, sort and page.\npub fn all_posts_query() -> List<AllPostsRow> {\n"), "{queries}");
        assert!(queries.contains("reylo_unrun(\"all_posts.sql\", .Postgres, r#\"\"all_posts\"\"#, (\"\", \"select id from posts\", \" /*file='all_posts.sql'*/\"), .Ok([]))"), "{queries}");
        assert!(written(false, &[]).unwrap().contains("(\"\", \"select id from posts\", \"\")"));
        assert!(written(true, &["all_posts_query"]).unwrap_err().contains("rename one of the two"));
        // `Nested` has a `List` of its own.
        assert!(!helpers("Nested<i64>").0.contains("struct List<") && helpers(&queries).0.contains("pub fn List.run<T: ReyloRow>("));
    }

    #[test]
    fn a_module_has_the_helpers_it_calls_and_no_other() {
        let (public, text) = helpers("created_at: reylo_timestamp(v)?,");
        assert!(text.contains("fn reylo_timestamp(") && text.contains("fn reylo_text("));
        assert!(!text.contains("fn reylo_time(") && !text.contains("fn reylo_json<"));
        assert_eq!(public, "");
        assert_eq!(comment(&serde_json::json!({ "comment": "One.\rTwo.\r\nThree." })), "    /// One.\n    /// Two.\n    /// Three.\n");
        assert_eq!(helpers("nothing"), (String::new(), String::new()));
        // A query that returns rows takes the error a caller sees, its message and the private reader.
        let (public, private) = helpers("reylo_read(\"queries/a.sql\", rows)?");
        assert!(public.contains("pub struct Unreadable {") && public.contains("impl std.Show for Unreadable {") && !public.contains("reylo_"));
        assert!(private.contains("priv trait ReyloRow {") && private.contains("fn reylo_why(") && !private.contains("Unreadable {\n    pub"));
    }
}
