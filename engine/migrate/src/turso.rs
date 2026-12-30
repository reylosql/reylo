//! Turso's own SQL. Turso's engine (`@tursodatabase/database`) writes a SQLite file, which Reylo's
//! SQLite reads, until a project uses one of its own statements, an index of an access method SQLite
//! doesn't have: a full-text index (`create index … using fts`), or a vector one. Its row in
//! `sqlite_schema`, and the internal `using backing_btree` index beside it, are SQL SQLite can't
//! parse, so SQLite refuses the whole file, and only Turso's engine keeps the index's own storage.
//!
//! So a project whose SQL holds such an index, or whose file does, reaches its file through the
//! release of Turso's engine the app runs ([`Host`]): a JavaScript project's own
//! `@tursodatabase/database`, which a JavaScript runtime hosts, or for a Go, Rust or Python project
//! the shared library Turso publishes of the release its lockfile names ([`library`]). Nothing else
//! writes it. Its shadow databases are files on the same engine, through the same
//! (`Server::Sqlite`'s `turso`), so that what Turso's engine takes or refuses, and how it keeps its
//! own SQL, holds in a shadow as it does in the file.

mod api;
mod library;

use crate::db::{Answer, Row, Session, Table};
use crate::sql::{split_statements, Statement, TokenKind};
use crate::{Dialect, Error};
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex, Weak};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// The access methods of Turso's engine that a project's index may name.
const METHODS: &[&str] = &["fts", "toy_vector_sparse_ivf"];

/// Whether the SQLite file at `path` holds Turso's own SQL, which SQLite refuses it for, is in
/// Turso's MVCC journal, or this command already has it open on Turso's engine.
pub fn holds_own_sql(path: &str) -> bool {
    if hosted(path).is_some() {
        return true;
    }
    mvcc(path) || holds_own_index(path)
}

/// Whether the file at `path` is in Turso's MVCC journal: its header's read and write versions, 255,
/// are no SQLite's, which refuses it before its schema.
fn mvcc(path: &str) -> bool {
    let mut header = [0u8; 20];
    path != ":memory:" && std::fs::File::open(path).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut header)).is_ok() && header.starts_with(b"SQLite format 3\0") && header[18] == 255 && header[19] == 255
}

/// Whether SQLite refuses the file at `path` for an index of Turso's own in its schema.
fn holds_own_index(path: &str) -> bool {
    if path == ":memory:" || !Path::new(path).exists() {
        return false;
    }
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX | rusqlite::OpenFlags::SQLITE_OPEN_URI;
    let Ok(db) = rusqlite::Connection::open_with_flags(path, flags) else { return false };
    db.query_row("select count(*) from sqlite_schema", [], |r| r.get::<_, i64>(0)).err().is_some_and(|e| reylo_engine::sqlite::turso_schema(&e))
}

/// Why `path` needs Turso's engine: what its file holds, else the project's SQL, as for a shadow.
fn needs_turso(path: &str) -> String {
    if mvcc(path) {
        format!("{path} needs Turso's own engine, since it's in Turso's MVCC journal")
    } else if holds_own_index(path) {
        format!("{path} needs Turso's own engine, since it holds a full-text or vector index")
    } else {
        "the project's SQL needs Turso's own engine, since it holds a full-text or vector index".into()
    }
}

/// Whether `root` is in a JavaScript project, one with a `package.json` there or in a directory above,
/// which decides only what a refusal advises: the package resolves from `root` with no manifest too.
fn javascript_project(root: &Path) -> bool {
    root.ancestors().any(|d| d.join("package.json").is_file())
}

/// Whether `sql` holds an index of one of Turso's access methods, which only Turso's engine runs. An
/// index of a method it doesn't have is no SQL of Turso's, and SQLite refuses it.
pub fn uses_own_sql(sql: &str) -> bool {
    sql.to_ascii_lowercase().contains("using") && split_statements(sql, Dialect::Sqlite).iter().any(|s| method_index(s).is_some_and(|m| METHODS.contains(&m.as_str())))
}

/// The access method of an index of one, `create [unique] index … on … using <method> (…)`.
fn method_index(s: &Statement) -> Option<String> {
    let t = &s.tokens;
    let word = |k: usize, w: &str| t.get(k).is_some_and(|x| x.kind == TokenKind::Word && x.upper() == w);
    if !word(0, "CREATE") || !(word(1, "INDEX") || (word(1, "UNIQUE") && word(2, "INDEX"))) {
        return None;
    }
    let on = t.iter().position(|x| x.kind == TokenKind::Word && x.upper() == "ON")?;
    let using = (on..t.len()).find(|&k| word(k, "USING"))?;
    // A name, quoted any way SQLite quotes one, or a string, which Turso's engine takes as a name here.
    let method = t.get(using + 1).filter(|x| matches!(x.kind, TokenKind::Word | TokenKind::Quoted | TokenKind::Str))?;
    t.get(using + 2).is_some_and(|x| x.text == "(").then(|| method.text.trim_matches(['"', '`', '[', ']', '\'']).to_ascii_lowercase())
}


/// The script the JavaScript runtime runs: it opens the file through the project's own
/// `@tursodatabase/database`, says it is ready (or why it can't be), and answers each request, a
/// line of JSON on its input, with a line of JSON on its output that carries the request's number,
/// after a mark no other output of the runtime's begins with. Every value comes back as text, as
/// SQLite's are read: an integer exactly, through the statement's `safeIntegers`, and a blob's
/// bytes in hexadecimal after `\x`.
const SCRIPT: &str = r#"
(async () => {
  const { createRequire } = require("node:module");
  const { join } = require("node:path");
  const { pathToFileURL } = require("node:url");
  const { createInterface } = require("node:readline");
  const [root, file, wanted] = process.argv.slice(-3);
  const send = (m) => process.stdout.write("\u001ereylo " + JSON.stringify(m) + "\n");
  const text = (v) => (v === null || v === undefined ? null : typeof v === "object" ? "\\x" + Buffer.from(v).toString("hex") : String(v));
  let db;
  let connect;
  let experimental;
  try {
    let entry;
    try {
      entry = createRequire(join(root, "package.json")).resolve("@tursodatabase/database");
    } catch (e) {
      send({ id: 0, missing: true, error: String((e && e.message) || e).split("\n")[0] });
      return;
    }
    ({ connect } = await import(pathToFileURL(entry).href));
    // The features Turso's engine opens only when asked to: those it names, or the index methods and
    // what else the file already uses, which it says as it refuses to open it, so that a migration
    // can't use a feature the app doesn't open the file with.
    experimental = wanted === "" ? ["index_method"] : JSON.parse(wanted);
    for (;;) {
      try {
        db = await connect(file, { experimental });
        break;
      } catch (e) {
        const feature = wanted === "" && /the ([a-z_]+) feature is not enabled/.exec(String((e && e.message) || e));
        if (!feature || experimental.includes(feature[1])) throw e;
        experimental = [...experimental, feature[1]];
      }
    }
    send({ id: 0, ready: true, experimental });
  } catch (e) {
    send({ id: 0, error: String((e && e.message) || e) });
    return;
  }
  for await (const line of createInterface({ input: process.stdin })) {
    const r = JSON.parse(line);
    try {
      if (r.op === "exec") {
        await db.exec(r.sql);
        send({ id: r.id });
      } else if (r.op === "run") {
        await (await db.prepare(r.sql)).run(...r.params);
        send({ id: r.id });
      } else if (r.op === "probe") {
        // Whether Turso's engine takes these statements on an empty database of its own, which every
        // feature is on for, so that only what it can't read refuses them.
        // Custom types are none of 0.9's, which refuses to open with their flag.
        const features = [...new Set([...experimental, "views", "strict", "generated_columns", "without_rowid"])];
        const probe = await connect(":memory:", { experimental: [...features, "custom_types"] }).catch(() => connect(":memory:", { experimental: features }));
        try {
          for (const sql of r.sql) await probe.exec(sql);
          send({ id: r.id });
        } finally {
          await probe.close();
        }
      } else {
        const s = await db.prepare(r.sql);
        if (s.safeIntegers) s.safeIntegers(true);
        const columns = s.columns().map((c) => c.name);
        const rows = (await s.raw(true).all()).map((row) => row.map(text));
        // Closed once read: a statement left open that read a pragma's table function inside a
        // transaction can lose the transaction's writes at its commit (seen on the compat Database).
        await s.close?.();
        send({ id: r.id, columns, rows });
      }
    } catch (e) {
      send({ id: r.id, error: String((e && e.message) || e) });
    }
  }
  await db.close();
})();
"#;

/// The mark before each answer on the runtime's output, which nothing else it prints begins with.
const MARK: &str = "\u{1e}reylo ";

/// A file on Turso's engine, at the release the project runs. Turso's engine opens it with its index
/// methods and what else the file needs, and its shadows with the same, so that a migration uses no
/// feature the app doesn't open the file with. It locks its file to one process and one opening, so
/// every connection a command opens to one file shares one engine, which closes the file with the
/// last of them.
pub struct Host {
    engine: Arc<tokio::sync::Mutex<Engine>>,
    root: std::path::PathBuf,
    /// The features Turso's engine opened the file with, which its shadows open with too.
    experimental: Vec<String>,
}

struct Engine {
    experimental: Vec<String>,
    through: Through,
}

enum Through {
    /// The project's own `@tursodatabase/database`, in the JavaScript runtime that ran the `reylo`
    /// command, which npm's `reylo` names in `REYLO_NODE`, else `node` on the `PATH`.
    Node(Runtime),
    /// The shared library Turso publishes of the release the project's lockfile names.
    Library(api::Turso, api::Connection),
}

struct Runtime {
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    child: Child,
    next: u64,
}

/// The engine each file is open on, by its path, while a connection holds it.
static OPEN: LazyLock<Mutex<HashMap<String, Weak<tokio::sync::Mutex<Engine>>>>> = LazyLock::new(Default::default);

fn key(path: &str) -> String {
    std::fs::canonicalize(path).map_or_else(|_| path.to_string(), |p| p.to_string_lossy().into_owned())
}

/// The engine `path` is already open on for this command.
fn hosted(path: &str) -> Option<Arc<tokio::sync::Mutex<Engine>>> {
    OPEN.lock().unwrap().get(&key(path)).and_then(Weak::upgrade)
}

/// Whether `@tursodatabase/database` is installed at or above `root`, in `node_modules` or by Yarn's
/// Plug'n'Play, which writes the packages it installed into `.pnp.cjs`.
fn installed(root: &Path) -> bool {
    root.ancestors().any(|d| d.join("node_modules/@tursodatabase/database").exists() || std::fs::read_to_string(d.join(".pnp.cjs")).is_ok_and(|p| p.contains("\"@tursodatabase/database\"")))
}

/// A refusal of Turso's library, with what to do where it is of a full-text index: Turso built its
/// library without one up to 0.9.0-pre.9.
fn unbuilt(refusal: String) -> String {
    if refusal.contains("unknown module name") && refusal.contains("fts") {
        return format!("{refusal}: Turso builds full-text search into its library only after 0.9.0-pre.9, so lock a later release");
    }
    refusal
}

/// The feature Turso's engine names as it refuses to open a file without it.
fn feature_needed(refusal: &str) -> Option<String> {
    let (before, _) = refusal.split_once(" feature is not enabled")?;
    before.rsplit(' ').next().map(String::from)
}

impl Host {
    /// Opens `path` on the release of Turso's engine the project at `root` runs, with the features in
    /// `experimental`, else those the file needs.
    pub async fn open(path: &str, root: &Path, experimental: Option<&[String]>) -> Result<Host, Error> {
        if let Some(engine) = hosted(path) {
            let experimental = engine.lock().await.experimental.clone();
            return Ok(Host { engine, root: root.to_path_buf(), experimental });
        }
        let locked = if installed(root) { None } else { library::locked(root).map_err(|e| Error::new(format!("{}. {e}", needs_turso(path))))? };
        let engine = match locked {
            Some(locked) => Engine::load(path, &locked, experimental)?,
            None => Engine::start(path, root, experimental).await?,
        };
        let experimental = engine.experimental.clone();
        let engine = Arc::new(tokio::sync::Mutex::new(engine));
        OPEN.lock().unwrap().insert(key(path), Arc::downgrade(&engine));
        Ok(Host { engine, root: root.to_path_buf(), experimental })
    }
}

impl Engine {
    /// The library of the release `locked` names, with `path` open on it.
    fn load(path: &str, locked: &library::Locked, wanted: Option<&[String]>) -> Result<Engine, Error> {
        let refused = |why: String| Error::new(format!("{}. {why}", needs_turso(path)));
        let turso = api::Turso::load(locked).map_err(refused)?;
        let mut experimental = wanted.map_or_else(|| vec!["index_method".to_string()], <[String]>::to_vec);
        loop {
            match api::Connection::open(turso, path, &experimental) {
                Ok(connection) => return Ok(Engine { experimental, through: Through::Library(turso, connection) }),
                Err(e) => match feature_needed(&e).filter(|f| wanted.is_none() && !experimental.contains(f)) {
                    Some(feature) => experimental.push(feature),
                    None => return Err(refused(format!("Turso {} couldn't open the file: {}", locked.version, unbuilt(e))).lost(true)),
                },
            }
        }
    }

    /// The project's own `@tursodatabase/database`, with `path` open on it.
    async fn start(path: &str, root: &Path, experimental: Option<&[String]>) -> Result<Engine, Error> {
        let program = std::env::var_os("REYLO_NODE").unwrap_or_else(|| "node".into());
        let refused = |why: &str| Error::new(format!("{}. Reylo Migrate runs that engine through the project's @tursodatabase/database, and {why}", needs_turso(path)));
        // Where the runtime or the package is missing outside a JavaScript project, the advice to
        // install either fits nothing: the refusal states the limit instead.
        let missing = |advice: String| if javascript_project(root) { refused(&advice) } else { Error::new(format!("{}. Reylo Migrate runs the release of it the project locks, and found none in a go.mod, Cargo.lock, uv.lock or poetry.lock, nor an installed @tursodatabase/database.\n  To deploy to a Turso Cloud URL, which needs no engine here:\n    reylo migrate deploy --url <url>", needs_turso(path))) };
        let mut child = Command::new(&program)
            .args(["-e", SCRIPT, "--"])
            .arg(root)
            .arg(path)
            .arg(experimental.map(|e| serde_json::to_string(e).unwrap_or_default()).unwrap_or_default())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| missing(format!("{} couldn't start to host it ({e}): install Node, or run the command through npm's reylo", program.to_string_lossy())))?;
        let input = child.stdin.take();
        let output = BufReader::new(child.stdout.take().expect("a piped stdout"));
        let mut runtime = Runtime { input, output, child, next: 1 };
        let experimental = match runtime.answer(0).await {
            Ok(ready) if ready.get("ready").is_some() => serde_json::from_value(ready["experimental"].clone()).unwrap_or_default(),
            Ok(_) => return Err(refused("the runtime answered nothing")),
            Err((e, true)) => return Err(missing(format!("the project has none ({e}): install @tursodatabase/database in the project"))),
            Err((e, false)) => return Err(refused(&format!("it couldn't open the file: {e}")).lost(true)),
        };
        Ok(Engine { experimental, through: Through::Node(runtime) })
    }

    /// Runs every statement of `sql`.
    async fn exec(&mut self, sql: &str) -> Result<(), Error> {
        match &mut self.through {
            Through::Node(runtime) => runtime.call(serde_json::json!({ "op": "exec", "sql": sql })).await.map(|_| ()),
            Through::Library(_, connection) => connection.execute(sql).map_err(|e| Error::new(unbuilt(e))),
        }
    }

    /// Runs one statement with its parameters bound.
    async fn run(&mut self, sql: &str, params: &[&str]) -> Result<(), Error> {
        match &mut self.through {
            Through::Node(runtime) => runtime.call(serde_json::json!({ "op": "run", "sql": sql, "params": params })).await.map(|_| ()),
            Through::Library(_, connection) => connection.run(sql, params).map_err(Error::new),
        }
    }

    /// The columns and rows one statement returns.
    async fn rows(&mut self, sql: &str) -> Result<(Vec<String>, Vec<Vec<Option<String>>>), Error> {
        match &mut self.through {
            Through::Node(runtime) => {
                let answer = runtime.call(serde_json::json!({ "op": "rows", "sql": sql })).await?;
                let read = |e: serde_json::Error| Error::new(e.to_string());
                Ok((serde_json::from_value(answer["columns"].clone()).map_err(read)?, serde_json::from_value(answer["rows"].clone()).map_err(read)?))
            }
            Through::Library(_, connection) => connection.query(sql).map_err(Error::new),
        }
    }

    /// Whether Turso's engine takes these statements on an empty database of its own, which every
    /// feature is on for, so that only what it can't read refuses them.
    async fn probe(&mut self, sql: [&str; 2]) -> Result<(), Error> {
        match &mut self.through {
            Through::Node(runtime) => runtime.call(serde_json::json!({ "op": "probe", "sql": sql })).await.map(|_| ()),
            Through::Library(turso, _) => {
                let mut features: Vec<String> = self.experimental.iter().map(String::as_str).chain(["views", "strict", "generated_columns", "without_rowid", "custom_types"]).map(String::from).collect();
                // Custom types are none of 0.9's, which refuses to open with their flag.
                let mut probe = api::Connection::open(*turso, ":memory:", &features).or_else(|_| {
                    features.pop();
                    api::Connection::open(*turso, ":memory:", &features)
                });
                let probe = probe.as_mut().map_err(|e| Error::new(e.clone()))?;
                sql.iter().try_for_each(|sql| probe.execute(sql)).map_err(Error::new)
            }
        }
    }
}

impl Runtime {
    async fn call(&mut self, mut request: serde_json::Value) -> Result<serde_json::Value, Error> {
        let id = self.next;
        self.next += 1;
        request["id"] = id.into();
        let mut line = request.to_string();
        line.push('\n');
        let input = self.input.as_mut().ok_or_else(|| Error::new("Turso's JavaScript runtime stopped".into()))?;
        input.write_all(line.as_bytes()).await.map_err(|e| Error::new(e.to_string()))?;
        input.flush().await.map_err(|e| Error::new(e.to_string()))?;
        self.answer(id).await.map_err(|(e, _)| e)
    }

    /// The answer to request `id`: the next marked line of the runtime's output, whose number must be
    /// `id`. An error it gives is one, with whether the project has no `@tursodatabase/database`.
    /// Anything else the runtime prints goes on to stderr.
    async fn answer(&mut self, id: u64) -> Result<serde_json::Value, (Error, bool)> {
        loop {
            let mut line = String::new();
            if self.output.read_line(&mut line).await.map_err(|e| (Error::new(e.to_string()), false))? == 0 {
                return Err((Error::new("Turso's JavaScript runtime stopped".into()), false));
            }
            let Some(json) = line.strip_prefix(MARK) else {
                eprint!("{line}");
                continue;
            };
            let answer: serde_json::Value = serde_json::from_str(json).map_err(|e| (Error::new(format!("couldn't read an answer from Turso's JavaScript runtime: {e}")), false))?;
            if answer["id"].as_u64() != Some(id) {
                return Err((Error::new(format!("Turso's JavaScript runtime answered request {} instead of {id}", answer["id"])), false));
            }
            return match answer.get("error").and_then(|e| e.as_str()) {
                Some(e) => Err((Error::new(e.to_string()), answer.get("missing").is_some())),
                None => Ok(answer),
            };
        }
    }
}

impl Drop for Runtime {
    /// Its input closed, the runtime closes the file and stops; one that hasn't within five seconds
    /// is stopped.
    fn drop(&mut self) {
        drop(self.input.take());
        for _ in 0..50 {
            if self.child.try_wait().is_ok_and(|status| status.is_some()) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let _ = self.child.start_kill();
    }
}

impl Session for Host {
    fn dialect(&self) -> Dialect {
        Dialect::Sqlite
    }

    fn turso(&self) -> Option<(std::path::PathBuf, Vec<String>)> {
        Some((self.root.clone(), self.experimental.clone()))
    }

    fn rows<'a>(&'a mut self, sql: &'a str) -> Answer<'a, Vec<Row>> {
        Box::pin(async move {
            let table = self.table(sql, usize::MAX).await?.unwrap_or_default();
            Ok(table.rows.into_iter().map(|values| Row::new(table.columns.clone(), values)).collect())
        })
    }

    fn exec<'a>(&'a mut self, sql: &'a str) -> Answer<'a, ()> {
        Box::pin(async move {
            // An alter table Turso's engine writes back into a full-text index as SQL it can't read again
            // (a column renamed to a name that needs quotes, or one the index's weights name, which the
            // rename leaves as they were) would leave a file it can't open: after each, every such index
            // is made again from its new text, on an empty table of its own in a database of Turso's
            // own, and one it refuses fails the statement, so the migration rolls back. Every index of an
            // access method is made again, its method's name quoted or not, but Turso's own storage's;
            // an index's table is matched in any case, as Turso's engine writes it lowercase where
            // SQLite made it.
            let mut engine = self.engine.lock().await;
            if !sql.to_ascii_lowercase().contains("alter") {
                return engine.exec(sql).await;
            }
            for statement in split_statements(sql, Dialect::Sqlite) {
                engine.exec(&statement.text).await?;
                if !statement.tokens.first().is_some_and(|x| x.upper() == "ALTER") {
                    continue;
                }
                let (_, pairs) = engine.rows("select t.sql as t, i.sql as i from sqlite_schema i join sqlite_schema t on t.type = 'table' and t.name = i.tbl_name collate nocase where i.type = 'index' and i.sql like '%using%'").await?;
                for pair in &pairs {
                    let [Some(table), Some(index)] = &pair[..] else { continue };
                    // An index of an access method, known by its own `using` clause, but Turso's own storage's.
                    if !split_statements(index, Dialect::Sqlite).first().and_then(method_index).is_some_and(|m| m != "backing_btree") {
                        continue;
                    }
                    if let Err(e) = engine.probe([table, index]).await {
                        return Err(Error::new(format!("{} would leave a file Turso can't open again, since it can't read the full-text index back: {}: drop the index before the change, and create it again after", statement.text, e.message)));
                    }
                }
            }
            Ok(())
        })
    }

    fn exec_with<'a>(&'a mut self, sql: &'a str, params: &'a [&'a str]) -> Answer<'a, ()> {
        Box::pin(async move { self.engine.lock().await.run(sql, params).await })
    }

    fn table<'a>(&'a mut self, sql: &'a str, keep: usize) -> Answer<'a, Option<Table>> {
        Box::pin(async move {
            let (columns, mut rows) = self.engine.lock().await.rows(sql).await?;
            let total = rows.len();
            rows.truncate(keep);
            Ok(Some(Table { columns, rows, total }))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_s_sql_is_turso_s_own_where_it_holds_an_index_of_one_of_its_methods() {
        assert!(uses_own_sql("create table t (a); create index t_fts on t using fts (a);"));
        assert!(uses_own_sql("create unique index \"t v\" on t using toy_vector_sparse_ivf (e)"));
        assert!(!uses_own_sql("create virtual table t using fts5 (a); select 'using fts (a)';"));
        assert!(!uses_own_sql("create index t_a on t (a)"));
        assert!(!uses_own_sql("create index t_x on t using ftx (a)"));
        assert!(uses_own_sql("create index t_fts on t using 'fts' (a)"));
    }

    #[tokio::test]
    async fn the_key_check_counts_the_rows_sqlite_s_foreign_key_check_counts_on_the_same_schemas() {
        let schemas = [
            "create table p (id text primary key); create table c (p int references p (id)); insert into p values ('01'); insert into c values (1);",
            "create table p (id primary key); create table c (p int references p (id)); insert into p values ('1'); insert into c values (1);",
            "create table p (id int primary key); create table c (p text references p (id)); insert into p values (1); insert into c values ('1'), ('2');",
            "create table p (name text collate nocase unique); create table c (p text references p (name)); insert into p values ('Ada'); insert into c values ('ADA'), ('Grace');",
            "create table p (a int, b int, primary key (a, b)) without rowid; create table c (x int, y int, foreign key (x, y) references p); insert into p values (1, 2); insert into c values (1, 2), (1, 3), (null, 3);",
            "create table t (id integer primary key, up int references t (id)); insert into t values (1, null), (2, 1), (3, 9);",
            "create table \"odd \"\"name\" (id integer primary key); create table c (p int references \"odd \"\"name\" (id), q int references gone (id)); insert into c values (1, 1);",
        ];
        for schema in schemas {
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            conn.execute_batch(&format!("pragma foreign_keys = off; {schema}")).unwrap();
            let expected = conn.prepare("pragma foreign_key_check").unwrap().query_map([], |_| Ok(())).unwrap().count();
            let mut db = crate::db::Db::Sqlite(conn);
            assert_eq!(crate::keys::broken_keys(&mut db).await.unwrap(), expected, "{schema}");
        }
        // A key SQLite can't hold fails its check, and this one.
        for schema in [
            "create table p (a int, b int); create table c (x references p (a)); insert into c values (1);",
            "create table p (a int, b int, primary key (a, b)); create table c (x references p); insert into c values (1);",
            "create table p (a int, b int, unique (a, b)); create table c (x int, y int, foreign key (x, y) references p (a, a)); insert into c values (1, 1);",
            "create table t (id integer primary key); create view v as select id from t; create table c (x references v (id)); insert into c values (1);",
        ] {
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            conn.execute_batch(&format!("pragma foreign_keys = off; {schema}")).unwrap();
            let refused = conn.prepare("pragma foreign_key_check").and_then(|mut s| s.query([]).and_then(|mut r| r.next().map(|_| ())));
            assert!(refused.is_err_and(|e| e.to_string().contains("foreign key mismatch")), "{schema}");
            let mut db = crate::db::Db::Sqlite(conn);
            assert!(crate::keys::broken_keys(&mut db).await.unwrap_err().message.starts_with("foreign key mismatch - \"c\" referencing "), "{schema}");
        }
        // Turso's engine, unlike SQLite, refuses a key whose columns are the parent key's in another order.
        for schema in ["create table p (a int, b int, primary key (a, b)); create table c (x int, y int, foreign key (x, y) references p (b, a));", "create table p (a int, b int, unique (b, a)); create table c (x int, y int, foreign key (x, y) references p (a, b));"] {
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            conn.execute_batch(schema).unwrap();
            let mut db = crate::db::Db::Sqlite(conn);
            assert!(crate::keys::broken_keys(&mut db).await.is_err(), "{schema}");
        }
    }

    #[test]
    fn a_file_in_turso_s_mvcc_journal_is_turso_s() {
        let dir = std::env::temp_dir().join(format!("reylo-turso-mvcc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("app.db");
        rusqlite::Connection::open(&path).unwrap().execute_batch("create table t (a)").unwrap();
        assert!(!holds_own_sql(&path.to_string_lossy()));
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[18] = 255;
        bytes[19] = 255;
        std::fs::write(&path, bytes).unwrap();
        assert!(holds_own_sql(&path.to_string_lossy()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sqlite_refuses_a_file_turso_writes_an_index_of_its_own_into() {
        let dir = std::env::temp_dir().join(format!("reylo-turso-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("app.db");
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("create table docs (id integer primary key, body text)").unwrap();
        assert!(!holds_own_sql(&path.to_string_lossy()));
        conn.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_WRITABLE_SCHEMA, true).unwrap();
        conn.execute("insert into sqlite_schema (type, name, tbl_name, rootpage, sql) values ('index', 'docs_fts', 'docs', 0, 'CREATE INDEX docs_fts ON docs USING fts (body)')", []).unwrap();
        drop(conn);
        assert!(holds_own_sql(&path.to_string_lossy()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
