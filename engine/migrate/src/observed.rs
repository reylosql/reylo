//! What Postgres itself says of a file as it runs: after each statement, the tables whose writes the
//! file's transaction blocks, and the tables that statement read from end to end. A shadow's tables
//! are empty, which changes neither: a lock is taken and a scan begun whatever a table holds. So a
//! change made in a `do` block, a function or a domain is seen as one written out is, and no list of
//! statements has to name it.
//!
//! A table's writes wait where it is read under a lock on itself, or where a foreign key made to it is
//! checked against its child's rows. Two tables with nothing else between them, one locked while the
//! other is read, are left out: the one read is as often a few settings as it is large.

use crate::db::Db;
use std::collections::{BTreeMap, BTreeSet};
use syntax::postgres::protobuf::{node::Node as N, AlterTableType as At, ConstrType, Node, RangeVar, SelectStmt};

/// A file with a note of the transaction taken before its first statement and after each.
pub(crate) struct File {
    pub sql: String,
    statements: Vec<Statement>,
}

struct Statement {
    kind: Kind,
    /// The one table whose every row it takes, in whatever order and so by whatever scan ([`copied`]).
    copies: Option<Name>,
    /// Every table it names, once for each time.
    mentions: Vec<Name>,
    /// The line of the file it starts on.
    line: usize,
}

/// What a statement says of a table it read from the start, which a query may leave at the first row
/// it looks for.
#[derive(Debug, PartialEq, Eq)]
enum Kind {
    /// One change of the schema: it takes its lock first, then reads to the end.
    Schema,
    /// An `alter table`, whose own reads the parse tells, and whether it checks a foreign key's rows,
    /// as one written with a new column that has no value yet doesn't.
    Alter { checks_keys: bool },
    /// Rows written or a query: it reads the tables of these names to the end, the one it writes to and
    /// those in its own `from`.
    Rows(Vec<Name>),
    /// A block or a call, whose own statements aren't seen, only what they left.
    Block,
    /// A table given a partition, whose reads the parse tells: one Postgres may skip.
    Partition,
    /// Tables emptied, and the ones that reference them where it cascades: each gets new storage, and its
    /// indexes are built again on no row.
    Truncate,
}

/// A table as a statement writes it, with a schema or without.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Name {
    schema: String,
    name: String,
}

impl Name {
    fn of(r: &RangeVar) -> Name {
        Name { schema: r.schemaname.clone(), name: r.relname.clone() }
    }
}

/// The transaction as a statement left it.
#[derive(Default)]
struct Note {
    /// The tables whose writes it blocks.
    held: BTreeMap<String, Held>,
    /// How many scans of each table it has begun, from end to end and through its indexes.
    scans: BTreeMap<String, (u64, u64)>,
    /// The valid indexes and the checks and foreign keys, by oid.
    made: BTreeMap<String, Made>,
    /// How many columns each table has had, and the file its rows are in.
    columns: BTreeMap<String, u64>,
    files: BTreeMap<String, u64>,
}

#[derive(Clone)]
struct Made {
    table: String,
    /// A foreign key's parent, and the last of its table's columns it is on.
    parent: Option<String>,
    column: u64,
    valid: bool,
}

#[derive(Clone)]
struct Held {
    /// Whether its reads are blocked too.
    reads_too: bool,
    /// Its own name now, and its partitioned table's, each with whether it is the table that name means
    /// with no schema.
    known_as: Vec<(Name, bool)>,
}

impl Held {
    fn is(&self, written: &Name) -> bool {
        self.known_as.iter().any(|(own, visible)| own.name == written.name && if written.schema.is_empty() { *visible } else { own.schema == written.schema })
    }

    /// Whether a statement reads it as one of `names`, tables it takes whole, and names it nowhere else:
    /// a query inside it may stop short, and its scans count as the table's too.
    fn is_read_as<'a>(&self, names: impl IntoIterator<Item = &'a Name>, statement: &Statement) -> bool {
        names.into_iter().any(|name| self.is(name)) && statement.mentions.iter().filter(|name| self.is(name)).count() == 1
    }
}

/// A table whose writes wait while a statement reads every row of `read`: itself, or the child of a
/// foreign key to it. Each by its oid.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Wait {
    pub table: String,
    pub read: String,
    /// Whether an earlier statement took the lock, and whether it blocks reads too.
    pub earlier: bool,
    pub reads_too: bool,
    /// Whether it is known to read every row while it holds the lock.
    pub sure: bool,
    pub line: usize,
}

/// What a file's run showed: the tables whose writes it blocked, those whose storage only a truncate
/// made new, which copied no row, and what waited.
#[derive(Default)]
pub(crate) struct Seen {
    pub held: BTreeSet<String>,
    pub emptied: BTreeSet<String>,
    pub waits: Vec<Wait>,
}

/// The query that takes a note, prepared once: of the tables there before the file, given by oid. The
/// locks are the ones a write waits for, and one weaker, which a constraint is validated under. What is
/// made is read of the tables locked, and in the first note of every one, for what was there before.
const NOTE: &str = "prepare reylo_note (text, oid[], boolean) as
with held as materialized (
  select l.relation as o, max(array_position(array['ShareUpdateExclusiveLock', 'ShareLock', 'ShareRowExclusiveLock', 'ExclusiveLock', 'AccessExclusiveLock'], l.mode)) as m
  from pg_catalog.pg_locks l
  where l.pid = pg_backend_pid() and l.locktype = 'relation' and l.granted and l.relation = any($2)
    and l.database = (select d.oid from pg_catalog.pg_database d where d.datname = current_database())
  group by 1
), scans as (
  select c.oid as o, coalesce(pg_catalog.pg_stat_get_xact_numscans(c.oid), 0) as whole,
    coalesce((select sum(pg_catalog.pg_stat_get_xact_numscans(x.indexrelid)) from pg_catalog.pg_index x where x.indrelid = c.oid), 0) as keyed
  from unnest($2) c (oid)
), looked as (
  select o from held where m is not null union select t from unnest($2) t where $3
), made as (
  select 'i' || x.indexrelid as o, x.indrelid as t, '' as p, true as v, 0 as c from looked h join pg_catalog.pg_index x on x.indrelid = h.o where x.indisvalid
  union all
  select 'c' || c.oid, c.conrelid, case c.contype when 'f' then c.confrelid::text else '' end, c.convalidated, (select max(k) from unnest(c.conkey) k)
  from looked h join pg_catalog.pg_constraint c on c.conrelid = h.o where c.contype in ('c', 'f')
)
select pg_catalog.set_config($1, pg_catalog.json_build_object(
  'held', (select pg_catalog.json_object_agg(h.o::text, pg_catalog.json_build_array(h.m = 5, (select n.nspname from pg_catalog.pg_namespace n where n.oid = c.relnamespace), c.relname, pg_catalog.pg_table_is_visible(c.oid), (select n.nspname from pg_catalog.pg_namespace n where n.oid = r.relnamespace), r.relname, pg_catalog.pg_table_is_visible(r.oid))) from held h join pg_catalog.pg_class c on c.oid = h.o join pg_catalog.pg_class r on r.oid = coalesce(pg_catalog.pg_partition_root(h.o)::oid, h.o) where h.m > 1),
  'scans', (select pg_catalog.json_object_agg(o::text, pg_catalog.json_build_array(whole, keyed)) from scans where whole + keyed > 0),
  'made', (select pg_catalog.json_agg(pg_catalog.json_build_array(o, t::text, p, v, c)) from made),
  'columns', (select pg_catalog.json_object_agg(c.oid::text, c.relnatts) from looked h join pg_catalog.pg_class c on c.oid = h.o),
  'files', (select pg_catalog.json_object_agg(c.oid::text, c.relfilenode::bigint) from looked h join pg_catalog.pg_class c on c.oid = h.o)
)::text, false);";

impl File {
    /// `sql` with its notes of `tables`, by their oids; none where it doesn't parse. A table
    /// an index could serve is read through it, so that one read from end to end is one no index spares.
    pub fn of(sql: &str, tables: &[&str]) -> Option<File> {
        let mut file = None;
        let oids = tables.join(",");
        let note = |k: usize| format!("execute reylo_note('reylo.note_{k}', current_setting('reylo.note_tables')::oid[], {});", k == 0);
        syntax::postgres::on_deep_stack(|| {
            let Ok(result) = syntax::postgres::parse(sql, 0) else { return };
            let mut noted = format!("set local enable_seqscan = off;\nset local enable_indexonlyscan = off;\nselect pg_catalog.set_config('reylo.note_tables', '{{{oids}}}', false);\n{NOTE}\n{}\n", note(0));
            let mut statements: Vec<Statement> = Vec::new();
            let mut stmts = result.protobuf.stmts.iter().peekable();
            while let Some(raw) = stmts.next() {
                let (at, len) = (raw.stmt_location.max(0) as usize, raw.stmt_len.max(0) as usize);
                let Some(text) = sql.get(at..if len == 0 { sql.len() } else { at + len }) else { return };
                let node = |raw: &syntax::postgres::protobuf::RawStmt| raw.stmt.as_ref().and_then(|s| s.node.as_ref()).is_some_and(writes_out);
                // On a line of its own, past any comment the statement ends with.
                noted.push_str(&format!("{text}\n;\n"));
                // A run of rows written out, as a seed is, takes one note.
                if node(raw) && stmts.peek().is_some_and(|next| node(next)) {
                    continue;
                }
                let kind = raw.stmt.as_ref().and_then(|s| s.node.as_ref()).map_or(Kind::Block, kind);
                let (mut copies, mut mentions) = (None, Vec::new());
                if let Kind::Rows(_) = kind {
                    mentioned(&serde_json::to_value(&raw.stmt).unwrap_or_default(), &mut mentions);
                    copies = raw.stmt.as_ref().and_then(|s| s.node.as_ref()).and_then(query_of).and_then(copied);
                }
                statements.push(Statement { kind, copies, mentions, line: sql[..at].matches('\n').count() });
                noted.push_str(&format!("{}\n", note(statements.len())));
            }
            noted.push_str("deallocate reylo_note;\n");
            file = Some(File { sql: noted, statements });
        });
        file
    }

    /// What its run left in the session's notes; none where they aren't all there, as after a file that
    /// resets every setting.
    pub async fn seen(&self, db: &mut Db) -> Option<Seen> {
        let sql = format!("select pg_catalog.current_setting('reylo.note_' || k, true) as note from pg_catalog.generate_series(0, {}) k order by k.k", self.statements.len());
        let notes: Vec<Note> = db.rows(&sql).await.unwrap_or_default().iter().filter_map(|r| Note::parse(r.text("note"))).collect();
        if notes.len() != self.statements.len() + 1 {
            return None;
        }
        // Each table's file as the statements so far left it: one not noted since wasn't locked, so kept its own.
        let (mut files, mut emptied, mut copied) = (notes[0].files.clone(), BTreeSet::new(), BTreeSet::new());
        for (statement, note) in self.statements.iter().zip(&notes[1..]) {
            for (table, file) in &note.files {
                if files.insert(table.clone(), *file).is_some_and(|was| was != *file) {
                    if statement.kind == Kind::Truncate { &mut emptied } else { &mut copied }.insert(table.clone());
                }
            }
        }
        Some(Seen {
            held: notes.iter().flat_map(|n| n.held.keys().cloned()).collect(),
            emptied: emptied.difference(&copied).cloned().collect(),
            waits: self.between(&notes),
        })
    }

    fn between(&self, notes: &[Note]) -> Vec<Wait> {
        // What is known first, then a table's own rows before a child's.
        let mut waits: BTreeMap<(bool, bool, String, String), Wait> = BTreeMap::new();
        let (mut known, mut columns) = (notes[0].made.clone(), notes[0].columns.clone());
        for (statement, pair) in self.statements.iter().zip(notes.windows(2)) {
            let (before, after) = (&pair[0], &pair[1]);
            let scanned = |table: &String| {
                let of = |n: &Note| n.scans.get(table).copied().unwrap_or_default();
                (of(after).0 > of(before).0, of(after).1 > of(before).1)
            };
            let mut wait = |table: &String, read: &String, sure: &dyn Fn(Option<&Held>) -> bool| {
                let Some(reads_too) = after.held.get(table).map(|h| h.reads_too) else { return };
                let locked = before.held.get(table);
                let sure = sure(locked);
                waits.entry((!sure, table != read, table.clone(), read.clone())).or_insert_with(|| Wait { table: table.clone(), read: read.clone(), earlier: locked.is_some(), reads_too, sure, line: statement.line });
            };
            // What it made valid: new, or there before and only now checked.
            let made: Vec<(&Made, bool)> = after.made.iter().filter(|(_, m)| m.valid).filter_map(|(o, m)| match known.get(o) {
                None => Some((m, true)),
                Some(was) => (!was.valid).then_some((m, false)),
            }).collect();
            for table in after.held.keys() {
                let (whole, keyed) = scanned(table);
                let copied = || before.held.get(table).is_some_and(|h| h.is_read_as(&statement.copies, statement));
                if !whole && !(keyed && copied()) {
                    continue;
                }
                // One that built an index, or added a check, read the table under the lock that takes.
                let for_it = made.iter().any(|(m, new)| *new && m.table == *table && m.parent.is_none());
                match &statement.kind {
                    Kind::Alter { .. } | Kind::Partition | Kind::Truncate => {}
                    Kind::Schema => wait(table, table, &|_| true),
                    Kind::Rows(names) => wait(table, table, &|locked| for_it || locked.is_some_and(|h| h.is_read_as(names, statement))),
                    Kind::Block => wait(table, table, &|_| for_it),
                }
            }
            // A foreign key's check reads its child, by an index where there is one. A block or a call may have
            // read it for something else, where the key is on a column with no value yet, or was there.
            for (m, new) in made {
                let Some(parent) = &m.parent else { continue };
                let on_a_value = columns.get(&m.table).is_some_and(|had| m.column <= *had);
                let sure = match &statement.kind {
                    Kind::Alter { checks_keys: false } => continue,
                    Kind::Block | Kind::Rows(_) if !(new && on_a_value) => continue,
                    Kind::Partition => false,
                    _ => true,
                };
                if scanned(&m.table) == (false, false) {
                    continue;
                }
                if sure {
                    wait(&m.table, &m.table, &|_| true);
                }
                wait(parent, &m.table, &|_| sure);
            }
            known.extend(after.made.iter().map(|(o, m)| (o.clone(), m.clone())));
            columns.extend(after.columns.iter().map(|(t, n)| (t.clone(), *n)));
        }
        waits.into_values().collect()
    }
}

/// Whether a statement only writes rows it spells out.
fn writes_out(node: &N) -> bool {
    matches!(node, N::InsertStmt(i) if matches!(i.select_stmt.as_ref().and_then(|q| q.node.as_ref()), Some(N::SelectStmt(s)) if !s.values_lists.is_empty()))
}

fn kind(node: &N) -> Kind {
    let of = |r: &Option<RangeVar>| r.iter().map(Name::of).collect::<Vec<_>>();
    match node {
        N::DoStmt(_) | N::CallStmt(_) | N::ExecuteStmt(_) | N::ExplainStmt(_) => Kind::Block,
        N::SelectStmt(_) | N::InsertStmt(_) | N::CreateTableAsStmt(_) => Kind::Rows(query_of(node).map(queried).unwrap_or_default()),
        N::RefreshMatViewStmt(_) => Kind::Rows(vec![]),
        N::UpdateStmt(u) => Kind::Rows(of(&u.relation).into_iter().chain(joined(&u.from_clause)).collect()),
        N::DeleteStmt(d) => Kind::Rows(of(&d.relation).into_iter().chain(joined(&d.using_clause)).collect()),
        N::MergeStmt(m) => Kind::Rows(of(&m.relation).into_iter().chain(m.source_relation.iter().flat_map(|s| from(s))).collect()),
        N::TruncateStmt(_) => Kind::Truncate,
        N::CreateStmt(c) if c.partbound.is_some() => Kind::Partition,
        N::AlterTableStmt(a) => {
            let cmds = || a.cmds.iter().filter_map(|c| match &c.node {
                Some(N::AlterTableCmd(c)) => Some(c),
                _ => None,
            });
            match cmds().any(|c| c.subtype == At::AtAttachPartition as i32) {
                true => Kind::Partition,
                false => Kind::Alter { checks_keys: cmds().any(|c| checks_key(c)) },
            }
        }
        _ => Kind::Schema,
    }
}

/// Whether a clause of an `alter table` may check a foreign key against the rows there: one added on its
/// own or validated, one whose column changes, and one written with a new column that has a value.
fn checks_key(cmd: &syntax::postgres::protobuf::AlterTableCmd) -> bool {
    let is = |c: &Node, kinds: &[ConstrType]| matches!(&c.node, Some(N::Constraint(c)) if kinds.iter().any(|k| c.contype == *k as i32));
    match At::try_from(cmd.subtype) {
        Ok(At::AtValidateConstraint | At::AtAlterConstraint | At::AtAlterColumnType) => true,
        Ok(At::AtAddConstraint) => cmd.def.as_ref().is_some_and(|d| is(d, &[ConstrType::ConstrForeign])),
        Ok(At::AtAddColumn) => match cmd.def.as_ref().and_then(|d| d.node.as_ref()) {
            Some(N::ColumnDef(d)) => d.raw_default.is_some() || d.constraints.iter().any(|c| is(c, &[ConstrType::ConstrDefault, ConstrType::ConstrGenerated, ConstrType::ConstrIdentity])),
            _ => false,
        },
        _ => false,
    }
}

/// The tables a statement's tree names, each time it does.
fn mentioned(tree: &serde_json::Value, names: &mut Vec<Name>) {
    match tree {
        serde_json::Value::Object(o) => {
            let written = |key: &str| o.get(key).and_then(|v| v.as_str()).unwrap_or_default().to_string();
            if !written("relname").is_empty() {
                names.push(Name { schema: written("schemaname"), name: written("relname") });
            }
            o.values().for_each(|v| mentioned(v, names));
        }
        serde_json::Value::Array(a) => a.iter().for_each(|v| mentioned(v, names)),
        _ => {}
    }
}

/// The query a statement is, or takes its rows from.
fn query_of(node: &N) -> Option<&SelectStmt> {
    let from = match node {
        N::SelectStmt(s) => return Some(s),
        N::InsertStmt(i) => &i.select_stmt,
        N::CreateTableAsStmt(c) => &c.query,
        _ => return None,
    };
    query_of(from.as_ref()?.node.as_ref()?)
}

/// The one table a query takes every row of: named alone in its `from`, with no filter, no limit and
/// nothing that makes one row of many. A function or a query among its columns could, so one with either
/// is left out.
fn copied(s: &SelectStmt) -> Option<Name> {
    let narrows = s.where_clause.is_some() || s.limit_count.is_some() || s.limit_offset.is_some() || s.having_clause.is_some() || s.with_clause.is_some();
    let groups = [&s.distinct_clause, &s.group_clause, &s.window_clause, &s.values_lists].iter().any(|clause| !clause.is_empty());
    let calls = |clause: &Vec<Node>| serde_json::to_value(clause).map_or(true, |tree| names_a(&tree, &["FuncCall", "SubLink"]));
    let [Node { node: Some(N::RangeVar(table)) }] = s.from_clause.as_slice() else { return None };
    (!narrows && !groups && s.larg.is_none() && !calls(&s.target_list) && !calls(&s.sort_clause)).then(|| Name::of(table))
}

/// Whether a tree holds a node of one of these kinds.
fn names_a(tree: &serde_json::Value, kinds: &[&str]) -> bool {
    match tree {
        serde_json::Value::Object(o) => o.iter().any(|(key, v)| kinds.contains(&key.as_str()) || names_a(v, kinds)),
        serde_json::Value::Array(a) => a.iter().any(|v| names_a(v, kinds)),
        _ => false,
    }
}

/// The tables a query's own `from` names, both sides of a union's; none under a limit, which may stop
/// it short.
fn queried(s: &SelectStmt) -> Vec<Name> {
    if s.limit_count.is_some() {
        return vec![];
    }
    [&s.larg, &s.rarg].into_iter().flatten().flat_map(|side| queried(side)).chain(joined(&s.from_clause)).collect()
}

fn joined(items: &[Node]) -> Vec<Name> {
    items.iter().flat_map(from).collect()
}

fn from(item: &Node) -> Vec<Name> {
    match &item.node {
        Some(N::RangeVar(r)) => vec![Name::of(r)],
        Some(N::JoinExpr(j)) => [&j.larg, &j.rarg].into_iter().flatten().flat_map(|side| from(side)).collect(),
        _ => vec![],
    }
}

impl Note {
    fn parse(text: &str) -> Option<Note> {
        let json: serde_json::Value = serde_json::from_str(text).ok()?;
        let object = |key: &str| json.get(key).and_then(|v| v.as_object()).into_iter().flatten();
        let string = |v: &serde_json::Value, k: usize| Some(v.get(k)?.as_str()?.to_string());
        let known = |v: &serde_json::Value, k: usize| Some((Name { schema: string(v, k)?, name: string(v, k + 1)? }, v.get(k + 2)?.as_bool()?));
        let count = |v: &serde_json::Value, k: usize| v.get(k).and_then(|n| n.as_u64()).unwrap_or(0);
        Some(Note {
            held: object("held").filter_map(|(table, h)| Some((table.clone(), Held { reads_too: h.get(0)?.as_bool()?, known_as: vec![known(h, 1)?, known(h, 4)?] }))).collect(),
            scans: object("scans").map(|(table, n)| (table.clone(), (count(n, 0), count(n, 1)))).collect(),
            made: json
                .get("made")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .filter_map(|m| Some((string(m, 0)?, Made { table: string(m, 1)?, parent: string(m, 2).filter(|p| !p.is_empty()), valid: m.get(3)?.as_bool()?, column: count(m, 4) })))
                .collect(),
            columns: object("columns").map(|(table, n)| (table.clone(), n.as_u64().unwrap_or(0))).collect(),
            files: object("files").map(|(table, n)| (table.clone(), n.as_u64().unwrap_or(0))).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each made as `(oid, table, parent, valid, column)`; both tables have three columns.
    fn at(held: &[(&str, bool)], scans: &[(&str, (u64, u64))], made: &[(&str, &str, &str, bool, u64)]) -> Note {
        Note {
            held: held.iter().map(|(t, a)| (t.to_string(), Held { reads_too: *a, known_as: vec![(Name { schema: "public".into(), name: if *t == "1" { "t" } else { "u" }.into() }, true)] })).collect(),
            scans: scans.iter().map(|(t, n)| (t.to_string(), *n)).collect(),
            made: made.iter().map(|(o, t, p, valid, column)| (o.to_string(), Made { table: t.to_string(), parent: Some(p.to_string()).filter(|p| !p.is_empty()), valid: *valid, column: *column })).collect(),
            columns: ["1", "2", "3"].map(|t| (t.to_string(), 3)).into(),
            files: BTreeMap::new(),
        }
    }

    fn file(sql: &str) -> File {
        File::of(sql, &["1", "2", "3"]).unwrap()
    }

    /// Each wait as `table<read`, with `^` for a lock taken earlier and `?` for one not known to be
    /// held through the read.
    fn waits(sql: &str, notes: &[Note]) -> Vec<String> {
        let file = file(sql);
        assert_eq!(file.statements.len() + 1, notes.len());
        file.between(notes).iter().map(|w| format!("{}<{}{}{}", w.table, w.read, if w.earlier { "^" } else { "" }, if w.sure { "" } else { "?" })).collect()
    }

    #[test]
    fn a_table_waits_while_it_is_read_from_end_to_end_under_its_lock() {
        let none = || at(&[], &[], &[]);
        let locked = || at(&[("1", true)], &[], &[]);
        let add = "alter table t add column c int;";
        // The lock without a read, the read without a lock, a read before the lock, and one by an index.
        assert!(waits(add, &[none(), locked()]).is_empty());
        assert!(waits("update t set n = 1;", &[none(), at(&[], &[("1", (1, 0))], &[])]).is_empty());
        assert!(waits(&format!("update t set n = 1; {add}"), &[none(), at(&[], &[("1", (1, 0))], &[]), at(&[("1", true)], &[("1", (1, 0))], &[])]).is_empty());
        assert!(waits(&format!("{add} update t set c = 1 where id = 1;"), &[none(), locked(), at(&[("1", true)], &[("1", (0, 1))], &[])]).is_empty());
        // A count left from the transaction before is no read of this one's.
        assert!(waits(add, &[at(&[], &[("1", (3, 0))], &[]), at(&[("1", true)], &[("1", (3, 0))], &[])]).is_empty());
        let then = |second: &str| waits(&format!("{add} {second}"), &[none(), locked(), at(&[("1", true)], &[("1", (1, 0))], &[])]);
        for whole in ["update t set c = 1;", "delete from t where c is null;", "insert into u select id from t;", "create table w as select * from u join t using (id);", "select count(*) from t;", "update u set n = 1 from t;"] {
            assert_eq!(then(whole), ["1<1^"], "{whole}");
        }
        // One that may stop at the first row it looks for.
        for part in ["insert into u select 1 where not exists (select 1 from t);", "insert into u select id from t limit 10;", "update t set c = 1 where id in (select id from t limit 10);", "with x as (select id from t limit 1) delete from t using x where t.id = x.id;", "do $$ begin perform 1; end $$;", "call p();"] {
            assert_eq!(then(part), ["1<1^?"], "{part}");
        }
        assert_eq!(waits("alter domain d set not null;", &[none(), at(&[("1", false)], &[("1", (1, 0))], &[])]), ["1<1"]);
        // An `alter table` that begins to look for a null in a column with no value: the parse tells its reads.
        assert!(waits("alter table t add column c int not null;", &[none(), at(&[("1", true)], &[("1", (1, 0))], &[])]).is_empty());
        // A table emptied, whose index is built again on no row.
        assert!(waits("truncate t;", &[none(), at(&[("1", true)], &[("1", (1, 0))], &[])]).is_empty());
        // Another table read under the lock is left out.
        assert!(waits(&format!("{add} update u set n = 1;"), &[none(), locked(), at(&[("1", true)], &[("2", (1, 0))], &[])]).is_empty());
        // A partition's reads are told by the parse.
        assert!(waits("create table p partition of t for values in (1);", &[none(), at(&[("1", true)], &[("1", (1, 0))], &[])]).is_empty());
    }

    #[test]
    fn a_table_copied_in_a_keys_order_is_read_whole_by_its_index() {
        let locked = || at(&[("1", true)], &[], &[]);
        let then = |second: &str| waits(&format!("alter table t add column c int; {second}"), &[at(&[], &[], &[]), locked(), at(&[("1", true)], &[("1", (0, 1))], &[])]);
        for copy in ["insert into u select id, n + 1 from t order by id;", "create table w as select * from only public.t order by id desc;", "select id from t order by id;", "insert into archive.t select id from public.t order by id;", "create table archive.t as select id from public.t order by id;", "insert into archive.t select id from t order by id;", "create table archive.t as select id from t order by id;"] {
            assert_eq!(then(copy), ["1<1^"], "{copy}");
        }
        for part in [
            "insert into u select id from t order by id limit 10;",
            "insert into u select id from t order by id offset 10;",
            "insert into u select id from t where id > 5 order by id;",
            "insert into u select max(id) from t;",
            "insert into u select distinct id from t;",
            "insert into u select id from t group by id;",
            "insert into u select (select max(id) from u) from t;",
            "insert into u select t.id from t join w on w.id = t.id;",
            "insert into u select id from t, w;",
            "insert into u select id from api.t order by id;",
            "insert into t select id from public.t order by id;",
            "insert into archive.t select id from t where id in (select id from public.t limit 5) order by id;",
            "insert into u select id from (select id from t order by id limit 5) s;",
            "insert into u select id from t union select 1;",
            "with x as (select 1) insert into u select id from t where id in (select * from x);",
            "insert into t select id + 100 from t order by id;",
            "update t set c = 1 where id = 1;",
            "do $$ begin perform 1; end $$;",
        ] {
            assert!(then(part).is_empty(), "{part}: {:?}", then(part));
        }
        // A name with no schema means the table only where the search_path finds that one.
        let hidden = || {
            let mut note = locked();
            note.held.get_mut("1").unwrap().known_as[0].1 = false;
            note
        };
        let add = "alter table public.t add column c int;";
        for (copy, asks) in [("insert into u select id from t order by id;", 0), ("insert into u select id from public.t order by id;", 1), ("insert into t select id from public.t order by id;", 1)] {
            let last = Note { scans: [("1".to_string(), (0, 1))].into(), ..hidden() };
            assert_eq!(waits(&format!("{add} {copy}"), &[at(&[], &[], &[]), hidden(), last]).len(), asks, "{copy}");
        }
        // The copy before the lock.
        assert!(waits("insert into u select id from t order by id; alter table t add column c int;", &[at(&[], &[], &[]), at(&[], &[("1", (0, 1))], &[]), at(&[("1", true)], &[("1", (0, 1))], &[])]).is_empty());
    }

    #[test]
    fn a_foreign_keys_parent_waits_where_its_childs_rows_are_checked() {
        let none = || at(&[], &[], &[]);
        let key = |valid: bool, column: u64| [("c9", "1", "2", valid, column)];
        let both = &[("1", false), ("2", false)][..];
        let add = "alter table t add foreign key (p) references u;";
        let block = "do $$ begin perform 1; end $$;";
        for sql in [add, block, "alter table t add column p int default 1 references u;"] {
            assert_eq!(waits(sql, &[none(), at(both, &[("1", (0, 1))], &key(true, 2))]), ["1<1", "2<1"], "{sql}");
        }
        // One made with no check, one there before, and one on a new column, scanned for its index.
        assert!(waits(add, &[none(), at(both, &[], &key(true, 2))]).is_empty());
        assert!(waits(add, &[at(&[], &[], &key(true, 2)), at(both, &[("1", (1, 0))], &key(true, 2))]).is_empty());
        assert!(waits("alter table t add column p int unique references u;", &[none(), at(both, &[("1", (1, 0))], &key(true, 4))]).is_empty());
        // Two children of one parent, each its own: which of them holds rows is for the caller to say, and
        // what is known of a table stands before what may be.
        let two = [("c8", "3", "2", true, 2), ("c9", "1", "2", true, 2)];
        assert_eq!(waits(block, &[none(), at(&[("1", false), ("2", false), ("3", false)], &[("1", (1, 0)), ("3", (1, 0))], &two)]), ["1<1", "3<3", "2<1", "2<3", "1<1?", "3<3?"]);
        // One validated in a statement of its own, under the lock that added it.
        let validate = format!("{add} alter table t validate constraint k;");
        assert_eq!(waits(&validate, &[none(), at(both, &[], &key(false, 2)), at(both, &[("1", (1, 0))], &key(true, 2))]), ["1<1^", "2<1^"]);
        // A block that read the child for something else, then took a lock beside the key.
        assert_eq!(waits(block, &[none(), at(both, &[("1", (1, 0))], &key(true, 4))]), ["1<1?"]);
        assert_eq!(waits(block, &[at(&[], &[], &key(false, 2)), at(both, &[("1", (1, 0))], &key(true, 2))]), ["1<1?"]);
        // A partition attached, whose own reads the parse tells.
        assert_eq!(waits("alter table p attach partition t default;", &[none(), at(both, &[("1", (1, 0))], &key(true, 2))]), ["2<1?"]);
    }

    #[test]
    fn a_block_is_known_to_block_only_by_what_it_made() {
        let none = || at(&[], &[], &[]);
        let index = [("i9", "1", "", true, 0)];
        let block = "do $$ begin perform 1; end $$;";
        assert_eq!(waits(block, &[none(), at(&[("1", true)], &[("1", (1, 0))], &[])]), ["1<1?"]);
        for call in [block, "select make_index();"] {
            assert_eq!(waits(call, &[none(), at(&[("1", false)], &[("1", (1, 0))], &index)]), ["1<1"], "{call}");
        }
        assert_eq!(waits(block, &[at(&[], &[], &index), at(&[("1", false)], &[("1", (1, 0))], &index)]), ["1<1?"]);
    }

    #[test]
    fn a_file_is_noted_a_statement_at_a_time() {
        let of = file("-- a comment; not a statement\nalter table t add column c text default ';'; -- after\nselect 1 -- no semicolon");
        assert_eq!(of.statements.iter().map(|s| (&s.kind, s.line)).collect::<Vec<_>>(), [(&Kind::Alter { checks_keys: true }, 1), (&Kind::Rows(vec![]), 2)]);
        assert_eq!(syntax::postgres::parse(&of.sql, 0).unwrap().protobuf.stmts.len(), 10, "three settings, the note's query, three notes, the file's two statements and the end");
        // Rows written out one insert after another take one note.
        let seed = file(&format!("create table s (id int);\n{}alter table t add column c int;", "insert into s values (1);\n".repeat(50)));
        assert_eq!(seed.statements.len(), 3);
        assert_eq!(seed.sql.matches("insert into s").count(), 50);
        assert!(File::of("alter table", &[]).is_none());
    }
}
