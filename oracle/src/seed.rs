//! The soundness half: seed a case's tables with values that test the types, run every statement
//! over them, and report any value that contradicts what the engine said.
//!
//! Everything runs in a transaction that is rolled back, after `SET CONSTRAINTS ALL DEFERRED`,
//! so a deferrable unique constraint lets the duplicates it would refuse at commit stand while the
//! statements run. Each column has a pool of edge values for its type: NULL, case variants of one
//! string, an empty and an unbounded range, `'infinity'`, `NaN`, an array with a NULL element, an
//! IPv6 address and a /0 network, an open and a closed path; a literal the column's type refuses
//! is dropped from its pool, and a column left with NULL alone is named in a note. Each table gets
//! a base row of the first value of every pool, then one row per value of each pool with the rest
//! of the base row beside it, so every edge value turns up whatever the other columns demand, and
//! a row of NULLs where the table allows it. A row that breaks a unique key gets fresh values in the key's
//! columns and is tried again, so the same values stand twice wherever no immediate key forbids
//! it (a deferrable key, an inheritance parent and its child). A row the table refuses otherwise
//! is skipped (each insert sits in its own savepoint), and the passes repeat so a row that
//! references another table goes in once the referenced row is there.
//!
//! The tables are seeded twice, each time in a transaction of its own, and every statement runs
//! over both states: the edge state holds every pool whole, and the plain state leaves out the
//! values of extreme magnitude (`'infinity'`, `NaN`, SQLite's largest integer), beside which a
//! sum overflows, two dates cannot be subtracted and a series never ends, so a statement the edge
//! state only ever makes fail is still checked. Then every table is emptied in a third
//! transaction, the rows of `setup.sql` included (a materialized view refreshed over them), and
//! every statement runs once more, each parameter given its pool's first value that is not NULL:
//! an aggregate over no rows, and a statement with no parameter that reads a whole table, meet no
//! row only there. A problem found there says so.
//!
//! A statement runs once per assignment of its parameters, each parameter inlined as a literal
//! cast to the type the server gave its placeholder, by oid, so a type outside `search_path`
//! carries its schema. A parameter's pool is its type's, less the values the type refuses; a
//! parameter left with no value leaves its statement unchecked. Every run is bounded by the
//! timeout (`statement_timeout`, set here on this session; in SQLite a progress handler), and a
//! run the timeout stopped is counted apart and is evidence of nothing. Every result row of a
//! run that succeeded is checked:
//!
//! - a column the engine typed non-null holds no NULL, an array it typed with non-null elements
//!   holds no NULL element, and a JSON field it typed non-null is never null;
//! - a statement proven `one` returns exactly one row, one proven `at_most_one` at most one, and
//!   one proven `none` no row;
//! - a Postgres statement returns as many columns as the analysis types;
//! - no two rows agree on every column of the result key, a NULL counting as equal to another;
//! - where the order is total, no two rows in a row tie on every sort key: a sort key that is no
//!   output column is read from a copy of the statement that also selects it.
//!
//! A statement with no run that succeeded is in the report's `unchecked`, with its first error:
//! nothing about it was checked.

use reylo_engine_core::types::{BytesType, ArrayType, Coordinates, DecimalType, DurationType, FloatType, GeometrySubtype, GeometryType, Kind, Size, Slot, StringType, Type};
use reylo_engine_core::dialect::Dialect;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};
use tokio_postgres::error::SqlState;
use tokio_postgres::Client;

/// What the seeding of one case found.
#[derive(Default)]
pub struct Report {
    /// How many statements the analysis calls read-only a run held to the database's refusal of a write.
    pub held: usize,
    /// The values and row counts that contradict the analyses.
    pub problems: Vec<String>,
    pub notes: Vec<String>,
    /// The statements with no run that succeeded, each with why: nothing about them was checked.
    pub unchecked: Vec<(String, String)>,
    /// The statements whose every run on a seeded state failed, each with its first error: only
    /// the empty state, which reads no row, checked them.
    pub empty_only: Vec<(String, String)>,
    /// The statements every run of which ended, with rows or with an error of the database's own,
    /// none stopped by the timeout, and that returned rows on a seeded state: each value tried, on
    /// every state, has the database's answer.
    pub ran_whole: Vec<String>,
    /// The statements some of whose runs over a seeded state were skipped after timing out
    /// ([`TIMEOUTS_BEFORE_SKIPPING`]): checked on fewer values than the others.
    pub cut_off: Vec<String>,
    /// On SQLite, the row that first shows each problem, in each run that shows it.
    pub shown: Vec<Shown>,
    /// Of the problems a reference run was given the rows of, those it returned every row of again
    /// ([`Shown::again`]), whether or not its runs ended.
    pub answered: Vec<String>,
}

/// The row of a run that first shows a problem.
pub struct Shown {
    pub problem: String,
    file: String,
    scenario: Scenario,
    /// Which of the statement's runs on the state, and which of the run's rows.
    run: usize,
    row: usize,
    values: Vec<rusqlite::types::Value>,
}

impl Shown {
    /// Whether `row` is this row again, but for a REAL that is an INTEGER in one of them.
    fn again(&self, row: &[rusqlite::types::Value]) -> bool {
        use rusqlite::types::Value::{Integer, Real};
        self.values.len() == row.len()
            && self.values.iter().zip(row).all(|(a, b)| match (a, b) {
                (Integer(i), Real(f)) | (Real(f), Integer(i)) => *i as f64 == *f,
                _ => a == b,
            })
    }
}

/// The REAL of extreme magnitude a SQLite pool holds in the edge state ([`sqlite_pool`]).
pub(crate) const SQLITE_REAL_EDGE: f64 = 1e19;

/// A seeded state: the edge state holds every pool whole, the plain state leaves out the values of
/// extreme magnitude, and the empty state holds no row in any table.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Scenario {
    Edges,
    Plain,
    Empty,
}

pub(crate) const SCENARIOS: [Scenario; 3] = [Scenario::Edges, Scenario::Plain, Scenario::Empty];

impl Scenario {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Scenario::Edges => "edge values",
            Scenario::Plain => "plain values",
            Scenario::Empty => "no rows",
        }
    }

    /// What a problem found in the state says after the values its run took.
    pub(crate) fn shown(self) -> &'static str {
        match self {
            Scenario::Empty => "; every table empty",
            _ => "",
        }
    }
}

/// The values a Postgres pool holds in the edge state alone.
const EXTREMES: [&str; 3] = ["'NaN'", "'infinity'", "'-infinity'"];

/// What the seeded note says of a table that refused every row and holds none: a statement over
/// it alone runs, and is checked against nothing.
pub(crate) const EMPTY: &str = " (no row at all)";

/// The least time a seeding insert may take, whatever the timeout of the runs: a short timeout
/// must not thin the seeded rows out.
const SEEDING_TIMEOUT_MS: u64 = 5000;

/// How one statement's runs went, over every state and assignment.
#[derive(Default)]
pub(crate) struct Tally {
    pub(crate) ran: usize,
    /// Of the runs that succeeded, those on the empty state, which read no row.
    pub(crate) ran_empty: usize,
    pub(crate) timed_out: usize,
    pub(crate) failed: usize,
    /// The error of the first run that failed.
    pub(crate) first_error: Option<String>,
    /// Why the statement was not run at all.
    pub(crate) refused: Option<String>,
    /// Whether some of its runs over seeded rows were skipped ([`Tally::skips_seeded`]).
    pub(crate) cut_off: bool,
    /// Whether a run where the database refuses a write ended, with rows or with that refusal: the
    /// read-only verdict was held to the database's own word ([`read_only`]).
    pub(crate) held: bool,
}

/// How many of one statement's runs over a seeded state the timeout may stop before its other runs
/// there are skipped: a run the timeout stopped checks nothing and costs the whole timeout, so a
/// statement too slow for its seeded rows would spend its case's time, a run per value of each
/// parameter, on runs that check nothing. Each seeded state, and on MySQL each way of sending the
/// statement, has a budget of its own, since one may run fast where another does not, and the run
/// over empty tables always runs.
pub(crate) const TIMEOUTS_BEFORE_SKIPPING: usize = 4;

impl Tally {
    /// Whether the statement's next run over a seeded state is skipped: [`TIMEOUTS_BEFORE_SKIPPING`]
    /// of its runs have timed out since `from`, the count when this state's runs (and on MySQL,
    /// this way's) began.
    pub(crate) fn skips_seeded(&mut self, from: usize) -> bool {
        let skips = self.timed_out - from >= TIMEOUTS_BEFORE_SKIPPING;
        self.cut_off |= skips;
        skips
    }

    pub(crate) fn fail(&mut self, error: String) {
        self.failed += 1;
        self.first_error.get_or_insert(error.split_whitespace().collect::<Vec<_>>().join(" "));
    }
}

/// The report of a case: a statement without one run that succeeded is unchecked, by its first
/// error, and a run the timeout stopped is named wherever other runs went on.
pub(crate) fn report(statements: &[(String, String, Value)], tallies: &[Tally], timeout_ms: u64, mut problems: Vec<String>, mut notes: Vec<String>) -> Report {
    let mut unchecked = Vec::new();
    let mut empty_only = Vec::new();
    let mut ran_whole = Vec::new();
    let mut cut_off = Vec::new();
    for ((file, _, _), tally) in statements.iter().zip(tallies) {
        if tally.cut_off {
            cut_off.push(file.clone());
            notes.push(format!("{file}: runs over a seeded state were skipped after {TIMEOUTS_BEFORE_SKIPPING} of them timed out there"));
        }
        if tally.refused.is_none() && tally.timed_out == 0 && tally.ran > tally.ran_empty {
            ran_whole.push(file.clone());
        }
        let runs = tally.ran + tally.timed_out + tally.failed;
        let why = || tally.first_error.clone().unwrap_or_else(|| format!("every run timed out ({timeout_ms} ms)"));
        if let Some(why) = &tally.refused {
            unchecked.push((file.clone(), why.clone()));
        } else if tally.ran == 0 {
            unchecked.push((file.clone(), why()));
        } else if tally.ran == tally.ran_empty {
            empty_only.push((file.clone(), why()));
        }
        if tally.timed_out > 0 && (tally.ran > 0 || tally.failed > 0) {
            notes.push(format!("{file}: {} of {runs} run(s) timed out ({timeout_ms} ms) and count for nothing; {} ran", tally.timed_out, tally.ran));
        }
    }
    let held = tallies.iter().filter(|tally| tally.held).count();
    if held > 0 {
        notes.push(format!("{held} of {} statement(s) read-only by the analysis ran where the database refuses a write", statements.len()));
    }
    // A statement no run of which ended where the database refuses a write was not held to it.
    let unheld: Vec<&str> = statements.iter().zip(tallies).filter(|((_, _, analysis), tally)| read_only(analysis) && tally.refused.is_none() && !tally.held).map(|((file, _, _), _)| file.as_str()).collect();
    if !unheld.is_empty() {
        notes.push(format!("read-only by the analysis, and no run where the database refuses a write ended to say so: {}", unheld.join(", ")));
    }
    problems.sort();
    problems.dedup();
    Report { held, problems, notes, unchecked, empty_only, ran_whole, cut_off, ..Report::default() }
}

/// Whether a run's row count breaks its analysis's cardinality: `one` is exactly one row,
/// `at_most_one` one at most, and `none` none at all.
pub(crate) fn beyond(cardinality: &str, rows: usize) -> bool {
    match cardinality {
        "one" => rows != 1,
        "at_most_one" => rows > 1,
        "none" => rows > 0,
        _ => false,
    }
}

/// One table's columns, in attribute order.
struct Table {
    name: String,
    columns: Vec<Column>,
}

#[derive(Clone)]
struct Column {
    name: String,
    /// `format_type` of the column's type, the cast a literal is written with: it carries the
    /// schema of a type outside `search_path`.
    ty: String,
    /// The base type's `typcategory`, `typtype` and `typname`, the element type's for an array or
    /// a domain over one.
    category: String,
    kind: String,
    base: String,
    is_array: bool,
    /// The base type's `typdelim`, which separates an array's elements: `,` for most types, `;`
    /// for `box`, `:` for PostGIS's geometry and geography.
    delimiter: String,
    labels: Vec<String>,
    generated: bool,
}

const TABLES_QUERY: &str = "SELECT c.oid::regclass::text, a.attname::text, pg_catalog.format_type(a.atttypid, a.atttypmod), \
    bt.typcategory::text, bt.typtype::text, bt.typname::text, t.typcategory = 'A', bt.typdelim::text, \
    coalesce((SELECT array_agg(e.enumlabel::text ORDER BY e.enumsortorder) FROM pg_enum e WHERE e.enumtypid = bt.oid), '{}'), \
    a.attgenerated <> '' OR a.attidentity = 'a' \
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
    JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped \
    JOIN pg_type t ON t.oid = a.atttypid \
    JOIN pg_type d ON d.oid = CASE WHEN t.typtype = 'd' THEN t.typbasetype ELSE t.oid END \
    JOIN pg_type bt ON bt.oid = CASE WHEN d.typcategory = 'A' THEN d.typelem ELSE d.oid END \
    WHERE c.relkind IN ('r', 'p') AND n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname !~ '^pg_' \
    ORDER BY c.oid, a.attnum";

/// One type by its oid, as `TABLES_QUERY` answers a column's. The name is asked for with no
/// type modifier (`-1`): without that argument `bpchar` comes back as `character`, which as a
/// cast is `character(1)`.
const TYPE_QUERY: &str = "SELECT pg_catalog.format_type(t.oid, -1), bt.typcategory::text, bt.typtype::text, bt.typname::text, t.typcategory = 'A', bt.typdelim::text, \
    coalesce((SELECT array_agg(e.enumlabel::text ORDER BY e.enumsortorder) FROM pg_enum e WHERE e.enumtypid = bt.oid), '{}') \
    FROM pg_type t \
    JOIN pg_type d ON d.oid = CASE WHEN t.typtype = 'd' THEN t.typbasetype ELSE t.oid END \
    JOIN pg_type bt ON bt.oid = CASE WHEN d.typcategory = 'A' THEN d.typelem ELSE d.oid END \
    WHERE t.oid = $1";

async fn tables(client: &Client) -> Result<Vec<Table>, String> {
    let rows = client.query(TABLES_QUERY, &[]).await.map_err(|e| message(&e))?;
    let mut out: Vec<Table> = Vec::new();
    for row in rows {
        let table: String = row.get(0);
        let column = Column {
            name: row.get(1),
            ty: row.get(2),
            category: row.get(3),
            kind: row.get(4),
            base: row.get(5),
            is_array: row.get(6),
            delimiter: row.get(7),
            labels: row.get(8),
            generated: row.get(9),
        };
        match out.last_mut() {
            Some(t) if t.name == table => t.columns.push(column),
            _ => out.push(Table { name: table, columns: vec![column] }),
        }
    }
    Ok(out)
}

/// The array types whose elements are not separated by a comma, by name, each with its element
/// type's delimiter: `_box` with `;`, PostGIS's `_geometry` and `_geography` with `:`.
async fn delimiters(client: &Client) -> Result<HashMap<String, char>, String> {
    let rows = client
        .query("SELECT t.typname::text, e.typdelim::text FROM pg_type t JOIN pg_type e ON e.oid = t.typelem WHERE t.typcategory = 'A' AND e.typdelim <> ','", &[])
        .await
        .map_err(|e| message(&e))?;
    Ok(rows.iter().filter_map(|r| Some((r.get::<_, String>(0), r.get::<_, String>(1).chars().next()?))).collect())
}

/// The type a placeholder was given, read from the catalog by its oid.
async fn type_of(client: &Client, oid: u32, known: &mut HashMap<u32, Column>) -> Result<Column, String> {
    if let Some(column) = known.get(&oid) {
        return Ok(column.clone());
    }
    let row = client.query_opt(TYPE_QUERY, &[&oid]).await.map_err(|e| message(&e))?.ok_or_else(|| format!("no type has the oid {oid}"))?;
    let column = Column { name: String::new(), ty: row.get(0), category: row.get(1), kind: row.get(2), base: row.get(3), is_array: row.get(4), delimiter: row.get(5), labels: row.get(6), generated: false };
    known.insert(oid, column.clone());
    Ok(column)
}

/// The edge values of one scalar column's type in a state, as SQL literals, NULL first. An
/// array column's pool is built by `accepted_pool`, which checks its element first.
fn pool(col: &Column, scenario: Scenario) -> Vec<String> {
    with_casts(col, scalars(col, scenario))
}

/// The values of a type's pool, NULL first, each cast to the type.
fn with_casts(col: &Column, values: Vec<String>) -> Vec<String> {
    let mut out = vec!["NULL".to_string()];
    out.extend(values.into_iter().map(|v| format!("{v}::{}", col.ty)));
    out
}

/// The literals of the element type's pool in a state, uncast: an array column's are its
/// element's.
fn scalars(col: &Column, scenario: Scenario) -> Vec<String> {
    let literals: &[&str] = match (col.kind.as_str(), col.category.as_str(), col.base.as_str()) {
        ("e", _, _) => &[],
        ("r", _, _) => &["'empty'", "'(,5)'", "'[1,)'", "'[1,3)'"],
        // No range, one, two with a gap between them, and one of dates for the multiranges of
        // dates and times.
        ("m", _, _) => &["'{}'", "'{[1,3)}'", "'{(,5), [7,)}'", "'{[2026-01-01,2026-02-01)}'"],
        (_, "N", _) => &["1", "2", "0", "0.1", "0.10000000000000000001", "'NaN'"],
        (_, "S", _) => &["'a'", "'A'", "'b'", "''", "'a '"],
        (_, "B", _) => &["true", "false"],
        (_, "D", _) => &["'2026-01-01'", "'infinity'", "'-infinity'", "'2026-01-01 12:00'", "'12:00'"],
        (_, "T", _) => &["'1 day'", "'infinity'"],
        (_, "U", "json" | "jsonb") => &["'null'", "'{}'", "'{\"a\": 1}'", "'[]'"],
        // Two of no RFC 9562 variant, one of them with a 7 where the version stands, and one each of
        // versions 4 and 7.
        (_, "U", "uuid") => &["'00000000-0000-0000-0000-000000000001'", "'00000000-0000-0000-0000-000000000002'", "'00000000-0000-7000-0000-000000000003'", "'3f2b5c1e-8d4a-4b6f-9c2d-1e0f5a6b7c8d'", "'019a6b2c-3d4e-7f80-9a1b-2c3d4e5f6071'"],
        // An address of each family, a host inside a network (which cidr refuses), a network, and
        // the networks that hold every address.
        (_, "I", _) => &["'10.0.0.1'", "'192.168.1.5/24'", "'::1'", "'::ffff:10.0.0.1'", "'10.0.0.0/8'", "'2001:db8::/32'", "'0.0.0.0/0'", "'::/0'"],
        // The geometric types, each with a shape that has no extent: a box, a segment and a circle
        // of one point, a polygon of one vertex. A path is open or closed, and a sum of two paths is
        // NULL where either is closed. A line is `{A,B,C}`, of `Ax + By + C = 0`.
        (_, "G", "point") => &["'(1,2)'", "'(-1.5,3)'", "'(0,1)'"],
        (_, "G", "lseg") => &["'[(0,0),(1,1)]'", "'[(1,1),(1,1)]'"],
        (_, "G", "line") => &["'{1,-1,0}'", "'{0,1,-2}'"],
        (_, "G", "box") => &["'(1,1),(0,0)'", "'(2,2),(2,2)'"],
        (_, "G", "path") => &["'[(0,0),(1,1)]'", "'((0,0),(1,1),(1,0))'", "'[(2,2)]'"],
        (_, "G", "polygon") => &["'((0,0),(1,1),(1,0))'", "'((2,2))'"],
        (_, "G", "circle") => &["'<(0,0),1>'", "'<(1,1),0>'"],
        (_, "U", "macaddr") => &["'08:00:2b:01:02:03'", "'00:00:00:00:00:00'", "'ff:ff:ff:ff:ff:ff'"],
        (_, "U", "macaddr8") => &["'08:00:2b:01:02:03:04:05'", "'08:00:2b:01:02:03'", "'00:00:00:00:00:00:00:00'", "'ff:ff:ff:ff:ff:ff:ff:ff'"],
        // No key, one key, a NULL value, and a key that needs quoting.
        (_, "U", "hstore") => &["''", "'a=>1'", "'a=>1, b=>NULL'", "'\"k e\"=>\"v\"'"],
        // pgvector's vectors, of one, two and three dimensions (a typmod keeps the ones of its
        // own), and a zero vector, which has no direction for `<=>` to measure.
        (_, "U", "vector" | "halfvec") => &["'[1]'", "'[1,2]'", "'[1,2,3]'", "'[0,0,0]'"],
        (_, "U", "sparsevec") => &["'{1:1}/3'", "'{}/3'", "'{}/5'"],
        // PostGIS: a point with no SRID (which a typmod's SRID is applied to), one with an SRID,
        // an empty point, another geometry type, and an empty collection.
        (_, "U", "geometry") => &["'POINT(1 2)'", "'SRID=4326;POINT(1 2)'", "'SRID=4326;POINT EMPTY'", "'LINESTRING(0 0,1 1)'", "'GEOMETRYCOLLECTION EMPTY'"],
        (_, "U", "geography") => &["'POINT(1 2)'", "'SRID=4326;POINT EMPTY'", "'LINESTRING(0 0,1 1)'"],
        (_, "U", "box2d") => &["'BOX(0 0,1 1)'", "'BOX(1 2,1 2)'"],
        (_, "U", "box3d") => &["'BOX3D(0 0 0,1 1 1)'"],
        // A point of one and two dimensions, a box, and the point earthdistance's earth domain
        // takes, `ll_to_earth(1, 2)` as the server writes it.
        (_, "U", "cube") => &["'(1,2)'", "'(0)'", "'(0,0),(1,1)'", "'(6373311.758273381, 222560.95080971014, 111314.3802612757)'"],
        (_, "U", "seg") => &["'1 .. 2'", "'0.5'", "'1 ..'"],
        // A valid number of each isn type, short and thirteen digits long: each type takes those
        // it can hold, ean13 every thirteen-digit one, a UPC's included.
        (_, "U", "isbn" | "isbn13" | "ismn" | "ismn13" | "issn" | "issn13" | "ean13" | "upc") => {
            &["'0-306-40615-2'", "'978-0-306-40615-7'", "'M-2306-7118-7'", "'979-0-2306-7118-7'", "'0317-8471'", "'977-0317-847-00-1'", "'012345678905'", "'0012345678905'"]
        }
        _ => &["'1'", "'a'"],
    };
    let mut out: Vec<String> = if col.kind == "e" { col.labels.iter().map(|l| quote(l)).collect() } else { literals.iter().map(|v| v.to_string()).collect() };
    if scenario == Scenario::Plain {
        out.retain(|v| !EXTREMES.contains(&v.as_str()));
    }
    out
}

/// An array type's values, uncast: an empty array, one of an element, the element beside a NULL,
/// and a NULL alone. The element is quoted, so a comma inside it (`'[1,2]'` of a vector) is not
/// a separator, and stands beside the NULL with the type's delimiter. With no element there are
/// the empty array and the NULL alone.
fn arrays(col: &Column, element: Option<&str>) -> Vec<String> {
    let mut out = vec!["'{}'".to_string()];
    if let Some(element) = element {
        let text = element.strip_prefix('\'').and_then(|e| e.strip_suffix('\'')).unwrap_or(element);
        let quoted = format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""));
        out.push(format!("'{{{quoted}}}'"));
        out.push(format!("'{{{quoted}{}NULL}}'", col.delimiter));
    }
    out.push("'{NULL}'".to_string());
    out
}

/// A column's pool less the values its type refuses, NULL first. An array's elements are the
/// first value of the element type's pool that the element type, its typmod included, accepts:
/// `vector(3)[]` refuses `'{"[1]"}'`.
async fn accepted_pool(client: &Client, col: &Column, scenario: Scenario) -> Result<Vec<String>, String> {
    let candidates = if col.is_array {
        let element_ty = col.ty.strip_suffix("[]").unwrap_or(&col.ty);
        let mut first = None;
        for value in scalars(col, scenario) {
            if try_execute(client, &format!("SELECT {value}::{element_ty}")).await? {
                first = Some(value);
                break;
            }
        }
        with_casts(col, arrays(col, first.as_deref()))
    } else {
        pool(col, scenario)
    };
    let mut out = Vec::with_capacity(candidates.len());
    for value in candidates {
        if value == "NULL" || try_execute(client, &format!("SELECT {value}")).await? {
            out.push(value);
        }
    }
    Ok(out)
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Seed every table with a state's values, inside the transaction the caller opened; the rows
/// inserted per table. A column whose type refuses every value of its pool goes into `bare`.
async fn seed(client: &Client, tables: &[Table], scenario: Scenario, bare: &mut Vec<String>) -> Result<Vec<(String, usize)>, String> {
    let mut pools: Vec<Vec<Vec<String>>> = Vec::with_capacity(tables.len());
    for table in tables {
        let mut columns = Vec::new();
        for column in table.columns.iter().filter(|c| !c.generated) {
            let accepted = accepted_pool(client, column, scenario).await?;
            if accepted.len() == 1 {
                bare.push(format!("{}.{} ({})", table.name, column.name, column.ty));
            }
            columns.push(accepted);
        }
        pools.push(columns);
    }
    let mut inserted: Vec<(String, usize)> = tables.iter().map(|t| (t.name.clone(), 0)).collect();
    let mut fresh = 0;
    for _pass in 0..3 {
        for (t, table) in tables.iter().enumerate() {
            let columns: Vec<&Column> = table.columns.iter().filter(|c| !c.generated).collect();
            if columns.is_empty() {
                continue;
            }
            let pools = &pools[t];
            let base: Vec<String> = pools.iter().map(|p| p.iter().find(|v| *v != "NULL").cloned().unwrap_or_else(|| "NULL".into())).collect();
            let mut rows = vec![base.clone(), vec!["NULL".to_string(); columns.len()]];
            for (i, pool) in pools.iter().enumerate() {
                for value in pool {
                    let mut row = base.clone();
                    row[i] = value.clone();
                    rows.push(row);
                }
            }
            for row in rows {
                if insert(client, &table.name, &columns, row, &mut fresh).await? {
                    inserted[t].1 += 1;
                }
            }
        }
    }
    Ok(inserted)
}

/// Insert one row; a row that breaks a unique key is tried again, up to three times, with fresh
/// values in the columns the server names.
async fn insert(client: &Client, table: &str, columns: &[&Column], mut row: Vec<String>, fresh: &mut usize) -> Result<bool, String> {
    let names: Vec<String> = columns.iter().map(|c| format!("\"{}\"", c.name.replace('"', "\"\""))).collect();
    for _ in 0..4 {
        let sql = format!("SAVEPOINT s; INSERT INTO {table} ({}) VALUES ({}); RELEASE SAVEPOINT s", names.join(", "), row.join(", "));
        let error = match client.batch_execute(&sql).await {
            Ok(()) => return Ok(true),
            Err(e) => e,
        };
        client.batch_execute("ROLLBACK TO SAVEPOINT s; RELEASE SAVEPOINT s").await.map_err(|e| message(&e))?;
        let Some(db) = error.as_db_error() else { return Ok(false) };
        if db.code() != &SqlState::UNIQUE_VIOLATION {
            return Ok(false);
        }
        // "Key (a, b)=(1, 2) already exists."
        let Some(key) = db.detail().and_then(|d| d.strip_prefix("Key (")).and_then(|d| d.split_once(")=")).map(|(k, _)| k.to_string()) else { return Ok(false) };
        for name in key.split(", ") {
            let Some(i) = columns.iter().position(|c| c.name == name.trim_matches('"')) else { return Ok(false) };
            *fresh += 1;
            row[i] = match fresh_value(columns[i], *fresh) {
                Some(v) => v,
                None => return Ok(false),
            };
        }
    }
    Ok(false)
}

/// A value of the column's type no pool holds, for a key column to take.
fn fresh_value(col: &Column, n: usize) -> Option<String> {
    if col.is_array || col.kind == "e" {
        return None;
    }
    Some(match (col.category.as_str(), col.base.as_str()) {
        ("N", _) => format!("{}::{}", 1000 + n, col.ty),
        ("S", _) => format!("'k{n}'::{}", col.ty),
        ("D", _) => format!("('2000-01-01'::date + {n})::{}", col.ty),
        ("U", "uuid") => format!("'00000000-0000-0000-0000-{n:012}'::{}", col.ty),
        ("I", _) => format!("'172.{}.{}.{}'::{}", 16 + (n >> 16) % 16, (n >> 8) % 256, n % 256, col.ty),
        ("U", "macaddr") => format!("'02:00:00:{:02x}:{:02x}:{:02x}'::{}", (n >> 16) % 256, (n >> 8) % 256, n % 256, col.ty),
        ("U", "macaddr8") => format!("'02:00:00:00:00:{:02x}:{:02x}:{:02x}'::{}", (n >> 16) % 256, (n >> 8) % 256, n % 256, col.ty),
        _ => return None,
    })
}

/// Empty every table, inside the transaction the caller opened, and refresh every materialized view
/// over them, which then holds what its query gives over no rows: what the seeding's note says.
/// Each table that holds rows of its own is emptied alone, as a partitioned table's and a parent's
/// rows are its partitions' and children's; a foreign table's rows are its server's, which keeps
/// them.
async fn empty(client: &Client) -> Result<String, String> {
    let relations = client
        .query("SELECT c.oid::regclass::text, c.relkind::text FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE c.relkind IN ('r', 'm', 'f') AND n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname !~ '^pg_' ORDER BY c.oid", &[])
        .await
        .map_err(|e| message(&e))?;
    let of = |kind: &str| -> Vec<String> { relations.iter().filter(|r| r.get::<_, String>(1) == kind).map(|r| r.get::<_, String>(0)).collect() };
    let tables = of("r");
    if !tables.is_empty() {
        let only: Vec<String> = tables.iter().map(|t| format!("ONLY {t}")).collect();
        client.batch_execute(&format!("TRUNCATE {} CASCADE", only.join(", "))).await.map_err(|e| format!("emptying the tables: {}", message(&e)))?;
    }
    let mut kept = of("f");
    for view in of("m") {
        if !try_execute(client, &format!("REFRESH MATERIALIZED VIEW {view}")).await? {
            kept.push(view);
        }
    }
    Ok(if kept.is_empty() { "every table empty".into() } else { format!("every table empty, and {} as it was", kept.join(", ")) })
}

/// Whether `sql` runs, in a savepoint that keeps a failure from ending the transaction.
async fn try_execute(client: &Client, sql: &str) -> Result<bool, String> {
    match client.batch_execute(&format!("SAVEPOINT v; {sql}; RELEASE SAVEPOINT v")).await {
        Ok(()) => Ok(true),
        Err(_) => {
            client.batch_execute("ROLLBACK TO SAVEPOINT v; RELEASE SAVEPOINT v").await.map_err(|e| message(&e))?;
            Ok(false)
        }
    }
}

/// One run of a statement under the session's `statement_timeout`. The server stops a statement only
/// where it looks for interrupts, which it does not do while a finished one frees what it held, as a
/// sort's files on disk: a timeout that passes there stops the session's next command instead. The
/// empty one sent here takes it, so that it counts as this run's.
async fn run(client: &Client, sql: &str) -> Result<Vec<tokio_postgres::SimpleQueryMessage>, tokio_postgres::Error> {
    let messages = client.simple_query(sql).await?;
    client.batch_execute("").await?;
    Ok(messages)
}

/// What a statement's placeholders are bound with.
struct Bound {
    /// The type of each placeholder `$n`, as the cast that names it.
    casts: Vec<String>,
    /// The values of each parameter of the analysis, as literals of its type.
    pools: Vec<Vec<String>>,
    /// How many columns the server's describe gives the statement's result, where it has
    /// parameters.
    described: Option<usize>,
}

/// Each statement's parameters, or why it cannot be run. The types are the server's own answer
/// for the placeholders, by oid: the engine's `type_name` is the bare catalog name, which names
/// nothing, or another type, when the type's schema is not in `search_path`.
async fn parameters(client: &Client, statements: &[(String, String, Value)]) -> Result<Vec<Result<Bound, String>>, String> {
    let mut out = Vec::with_capacity(statements.len());
    let mut known = HashMap::new();
    client.batch_execute("BEGIN").await.map_err(|e| message(&e))?;
    let outcome = async {
        for (_, sql, analysis) in statements {
            // A statement run for nothing binds nothing, whose probes cast values on the server.
            out.push(match unwritten(analysis) {
                Some(why) => Err(why),
                None => bind(client, sql, analysis, &mut known).await?,
            });
        }
        Ok::<(), String>(())
    }
    .await;
    client.batch_execute("ROLLBACK").await.map_err(|e| message(&e))?;
    outcome?;
    Ok(out)
}

/// One statement's parameters: NULL for a parameter the caller may pass null, the values of the
/// pool the parameter's type accepts, and a value no seeded row holds, so an INSERT of a new key
/// runs at all. A parameter no value is left for leaves the statement unchecked.
async fn bind(client: &Client, sql: &str, analysis: &Value, known: &mut HashMap<u32, Column>) -> Result<Result<Bound, String>, String> {
    let params = analysis["params"].as_array().cloned().unwrap_or_default();
    let order: Vec<&str> = analysis["rewritten"]["order"].as_array().map(|o| o.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    if params.is_empty() && order.is_empty() {
        return Ok(Ok(Bound { casts: Vec::new(), pools: Vec::new(), described: None }));
    }
    let rewritten = analysis["rewritten"]["sql"].as_str().unwrap_or(sql);
    client.batch_execute("SAVEPOINT p").await.map_err(|e| message(&e))?;
    let prepared = client.prepare(rewritten).await;
    client.batch_execute("ROLLBACK TO SAVEPOINT p; RELEASE SAVEPOINT p").await.map_err(|e| message(&e))?;
    let statement = match prepared {
        Ok(statement) => statement,
        Err(e) => return Ok(Err(format!("the server does not prepare it: {}", message(&e)))),
    };
    let mut types = Vec::with_capacity(statement.params().len());
    for ty in statement.params() {
        types.push(type_of(client, ty.oid(), known).await?);
    }
    let mut pools = Vec::with_capacity(params.len());
    for p in &params {
        let name = p["name"].as_str().unwrap_or("?");
        // Each placeholder `$n` is the n-th name of `order`.
        let Some(column) = order.iter().position(|n| *n == name).and_then(|n| types.get(n)) else {
            pools.push(vec!["NULL".to_string()]);
            continue;
        };
        let nullable = p["nullable"].as_bool().unwrap_or(false);
        if let Some(listed) = listed_strings(&p["type"]) {
            pools.push(nullable.then(|| "NULL".to_string()).into_iter().chain(listed.iter().map(|v| quote(v))).collect());
            continue;
        }
        let mut values: Vec<String> = accepted_pool(client, column, Scenario::Edges).await?.into_iter().filter(|v| v != "NULL" || nullable).collect();
        if let Some(row) = json_sample(p) {
            values.insert(0, quote(&row));
        }
        if let Some(fresh) = fresh_value(column, 900_000) {
            if try_execute(client, &format!("SELECT {fresh}")).await? {
                values.push(fresh);
            }
        }
        if values.iter().all(|v| v == "NULL") {
            return Ok(Err(format!("no seed value for parameter {name} of type {}", column.ty)));
        }
        pools.push(values);
    }
    Ok(Ok(Bound { casts: types.into_iter().map(|t| t.ty).collect(), pools, described: Some(statement.columns().len()) }))
}

/// An example of a structured parameter, with the right keys, or of a JSON one its type holds to a
/// schema, as the JSON text it is sent as. A generic JSON object can miss every required member, and an
/// empty array tests no row.
pub(crate) fn json_sample(param: &Value) -> Option<String> {
    fn sample(ty: &Type) -> Value {
        match &ty.kind {
            Kind::Struct(row) => Value::Object(row.fields.iter().map(|f| (f.name.clone(), sample(&f.ty))).collect()),
            // A bit string is an array of booleans in the type, but a scalar on the wire.
            Kind::Array(_) if matches!(ty.label.as_deref(), Some("bit" | "varbit")) => Value::from(1),
            // A MySQL SET is sent as its labels, separated by commas. Send one.
            Kind::Array(a) if a.distinct => sample(&a.element.ty),
            Kind::Array(a) => Value::Array(vec![sample(&a.element.ty)]),
            Kind::String(_) => Value::from("a"),
            Kind::Boolean(_) => Value::from(true),
            Kind::Bytes(_) => Value::from("01"),
            Kind::Json(_) => admitted(&ty.schema().unwrap_or(Value::Bool(true))),
            _ => ty.list().and_then(|list| list.texts().next()).map(Value::from).unwrap_or_else(|| Value::from(1)),
        }
    }
    let ty: Type = serde_json::from_value(param["type"].clone()).ok()?;
    (param.get("members").is_some() || ty.schema().is_some()).then(|| sample(&ty).to_string())
}

/// A value a canonical schema admits, with no key and no element it may leave out, but for a list of more
/// elements than a sample is worth, which the database refuses.
fn admitted(schema: &Value) -> Value {
    if let Some(first) = schema["enum"].as_array().and_then(|values| values.first()) {
        return first.clone();
    }
    if let Some(first) = schema["anyOf"].as_array().and_then(|members| members.first()) {
        return admitted(first);
    }
    let kind = schema["type"].as_array().and_then(|kinds| kinds.first()).unwrap_or(&schema["type"]);
    match kind.as_str() {
        Some("object") => {
            let of = |key: &str| schema["properties"].get(key).unwrap_or(&schema["additionalProperties"]);
            Value::Object(schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|key| (key.to_string(), admitted(of(key)))).collect())
        }
        Some("array") => {
            let of = |at: usize| schema["prefixItems"].get(at).unwrap_or(&schema["items"]);
            (0..schema["minItems"].as_u64().unwrap_or(0).min(8) as usize).map(|at| admitted(of(at))).collect()
        }
        Some("string") if schema["format"] == "date-time" => Value::from("2026-01-01T00:00:00Z"),
        Some("string") => Value::from("a"),
        Some("boolean") => Value::from(true),
        Some("null") => Value::Null,
        _ => Value::from(1),
    }
}

/// The strings a parameter's type lists, the only ones a caller may pass, so that a write a CHECK
/// limits to them runs at all.
fn listed_strings(ty: &Value) -> Option<Vec<String>> {
    let ty: Type = serde_json::from_value(ty.clone()).ok()?;
    let list = ty.list().filter(|list| matches!(list.ty.kind, Kind::String(_)))?;
    Some(list.texts().map(String::from).collect())
}

/// A statement's parameters, several assignments: each takes the next value of every pool; then
/// again with the n-th parameter's pool turned n places on, so that two parameters of one type,
/// whose pools are the same, also hold different values. `null` stands in for a pool with no value.
pub(crate) fn assignments<T: Clone + PartialEq>(pools: &[Vec<T>], null: &T) -> Vec<Vec<T>> {
    if pools.is_empty() {
        return vec![Vec::new()];
    }
    let width = pools.iter().map(Vec::len).max().unwrap_or(1);
    let mut out: Vec<Vec<T>> = Vec::new();
    for turned in [false, true] {
        for r in 0..width {
            let row: Vec<T> = pools.iter().enumerate().map(|(n, p)| p.get((r + if turned { n } else { 0 }) % p.len().max(1)).cloned().unwrap_or_else(|| null.clone())).collect();
            if !out.contains(&row) {
                out.push(row);
            }
        }
    }
    out
}

/// The one assignment of the empty state: each pool's first value that is not NULL, or NULL where
/// it holds no other.
fn first_values<T: Clone + PartialEq>(pools: &[Vec<T>], null: &T) -> Vec<T> {
    pools.iter().map(|p| p.iter().find(|v| *v != null).cloned().unwrap_or_else(|| null.clone())).collect()
}

/// How a run went with values in place of the NULLs a database refused, for blaming them.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Fill {
    /// It wrote a row: the NULLs were what was refused.
    Wrote,
    /// It wrote no row, or failed otherwise, or the timeout stopped it: it says nothing. A key the
    /// other values repeat refuses a run whatever the NULLs, and on a row of a write of many that
    /// may come before the one refused, so it says nothing either; and so does a refusal at
    /// another column or constraint, which the database may check before the one refused before,
    /// as a value of a row written before it.
    Nothing,
    /// It was refused at the same column or constraint all the same: the NULLs were not what was
    /// refused, as where they only chose which rows to write.
    Refused,
}

/// Which try's values blame the NULLs: none once one is refused as before, else the first that
/// wrote a row.
pub(crate) fn blamed_values(fills: &[Fill]) -> Option<usize> {
    if fills.contains(&Fill::Refused) {
        return None;
    }
    fills.iter().position(|f| *f == Fill::Wrote)
}

/// Whether the tries say nothing yet: then one more, every parameter given its pool's last value,
/// a value no seeded row holds, so that a write on a key the kept values repeat writes at all. It
/// changes the other parameters too, so it counts only where those values with the NULLs kept are
/// refused as before: otherwise the other values, not the NULLs, made the difference.
pub(crate) fn try_fresh(fills: &[Fill]) -> bool {
    fills.iter().all(|f| *f == Fill::Nothing)
}

/// Whether the rows a run over the simple protocol returned are rows a driver gets. Every driver
/// sends a statement with parameters over the extended protocol, where the server returns the rows
/// of the result its describe gives, and none where that result has no columns: a write an
/// INSTEAD rule rewrites returns the rule's RETURNING over the simple protocol alone.
fn reaches_a_driver(described: Option<usize>) -> bool {
    described != Some(0)
}

/// Whether the server refused a run with a NOT NULL or a CHECK violation, which a NULL bound to a
/// parameter may cause; a timeout or any other error is no such refusal.
fn refuses_null(e: &tokio_postgres::Error) -> bool {
    matches!(e.code(), Some(c) if *c == SqlState::NOT_NULL_VIOLATION || *c == SqlState::CHECK_VIOLATION)
}

/// Each user table's rows written and scans begun in the current transaction, by its name
/// qualified by its schema as capabilities name it (each part bare where it is lowercase letters,
/// digits and underscores not starting with a digit, else in double quotes: `public."a.b"`), as
/// `pg_stat_xact_user_tables` counts them: a run's own are the counts after it less those before.
async fn table_activity(client: &Client) -> Result<HashMap<String, (i64, i64)>, String> {
    let ident = |part: &str| format!("(case when {part}::text ~ '^[a-z_][a-z0-9_]*$' then {part}::text else '\"' || replace({part}::text, '\"', '\"\"') || '\"' end)");
    let messages = client
        .simple_query(&format!("select {} || '.' || {}, n_tup_ins + n_tup_upd + n_tup_del, coalesce(seq_scan, 0) + coalesce(idx_scan, 0) from pg_catalog.pg_stat_xact_user_tables", ident("schemaname"), ident("relname")))
        .await
        .map_err(|e| message(&e))?;
    Ok(messages
        .iter()
        .filter_map(|m| match m {
            tokio_postgres::SimpleQueryMessage::Row(r) => {
                let number = |i: usize| r.get(i).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
                Some((r.get(0)?.to_string(), (number(1), number(2))))
            }
            _ => None,
        })
        .collect())
}

pub(crate) fn message(e: &tokio_postgres::Error) -> String {
    e.as_db_error().map(|d| format!("{} ({})", d.message(), d.code().code())).unwrap_or_else(|| e.to_string())
}

/// Run the statements over seeded rows and report every contradiction, as lines.
/// Why a statement is not run: the engine refused it for a value inside a document its database
/// writes no JSON for ([`reylo_engine_core::schema::UNWRITTEN`]), as SQLite writes a BLOB it reads
/// as JSONB (`x'00'` as `null`, `x'01'` as `true`) or text that isn't JSON. The document's type
/// stands for no value there, so it holds nothing to check, as MySQL's, ClickHouse's and SQL
/// Server's checks take any statement the engine refused.
pub(crate) fn unwritten(analysis: &Value) -> Option<String> {
    let code = u64::from(reylo_engine_core::schema::UNWRITTEN);
    analysis["diagnostics"].as_array()?.iter().find(|d| d["code"].as_u64() == Some(code)).map(|d| format!("the engine refused it: reylo{code}: {}", d["message"].as_str().unwrap_or("")))
}

/// Whether the analysis says the statement writes nothing (`readOnly`). Each database then judges
/// it: the statement runs where the server itself refuses a write, so a verdict is held to what the
/// server lets through rather than to the rule that gave it.
pub(crate) fn read_only(analysis: &Value) -> bool {
    analysis["readOnly"].as_bool() == Some(true)
}

/// Why a server refused a run in a read-only transaction, where that contradicts a read-only
/// verdict. The verdict takes a function at its label, as the planner does, so a write inside one
/// labelled `stable` or `immutable` is the label's: the error's context names each function it ran
/// in. A label that could not be read excuses nothing.
pub(crate) async fn refused_write(client: &Client, e: &tokio_postgres::Error) -> Option<String> {
    let db = e.as_db_error().filter(|db| *db.code() == SqlState::READ_ONLY_SQL_TRANSACTION)?;
    let (names, identifiers) = frames(db.where_().unwrap_or_default());
    if names.is_empty() && identifiers.is_empty() {
        return Some(message(e));
    }
    // A frame names its function by a name its own search_path resolves, and not always with its
    // arguments, so a name excuses the write only where every function of that name, in every
    // schema, is labelled: never a write missed, at the cost of a name whose overloads differ.
    // PL/pgSQL's identifier is read by the server's own parser, which keeps the catalog's spelling.
    let labelled = client
        .query_one(
            "SELECT EXISTS (SELECT FROM pg_catalog.pg_proc WHERE proname::text = ANY ($1::text[] || ARRAY(SELECT parts[cardinality(parts)] FROM unnest($2::text[]) f, LATERAL pg_catalog.parse_ident(f, false) AS i(parts))) GROUP BY proname HAVING bool_and(provolatile <> 'v'))",
            &[&names, &identifiers],
        )
        .await;
    match labelled {
        Ok(row) if row.get::<_, bool>(0) => None,
        Ok(_) => Some(message(e)),
        Err(lookup) => Some(format!("{} (the labels of the functions it ran in were not read: {})", message(e), message(&lookup))),
    }
}

/// The functions an error's context ran in, as its lines name them. A line quoting the name, as SQL
/// functions and the other procedural languages' do (`SQL function "a.b" statement 1`, `PL/Python
/// function "turn"`), holds it as the catalog spells it. PL/pgSQL's names it as an identifier, with its
/// schema where its search_path does not see it, its arguments and the rest of the line
/// (`PL/pgSQL function app."getId"(integer) line 1 at RETURN`), which goes to the server's own
/// `parse_ident`. No other line names a function, the text of a statement included.
fn frames(context: &str) -> (Vec<&str>, Vec<&str>) {
    let mut names = Vec::new();
    let mut identifiers = Vec::new();
    for line in context.lines() {
        if let Some(rest) = line.strip_prefix("PL/pgSQL function ") {
            // `parse_ident` refuses text that doesn't begin with an identifier, as an anonymous block's
            // frame never does; a refusal would abort the transaction it runs in.
            if rest.starts_with(|c: char| c == '"' || c == '_' || c.is_alphabetic()) {
                identifiers.push(rest);
            }
        } else if let Some(rest) = line.strip_prefix("SQL function \"").or_else(|| line.strip_prefix("PL/").and_then(|l| l.split_once(" function \"")).map(|(_, rest)| rest)) {
            if let Some(end) = rest.rfind('"') {
                names.push(&rest[..end]);
            }
        }
    }
    (names, identifiers)
}

/// The problem of a statement the analysis calls read-only that its database refused as a write.
pub(crate) fn not_read_only(file: &str, why: &str, shown: &str) -> String {
    format!("{file}: read-only by the analysis, and the database says otherwise: {why} with ({shown})")
}

pub async fn check(client: &Client, statements: &[(String, String, Value)], timeout_ms: u64) -> Result<Report, String> {
    let mut problems = Vec::new();
    let mut notes = Vec::new();
    let mut tallies: Vec<Tally> = statements.iter().map(|_| Tally::default()).collect();
    let tables = tables(client).await?;
    let named_tables = crate::reads::tables(client).await?;
    let delimiters = delimiters(client).await?;
    let bound = parameters(client, statements).await?;
    for (tally, bound) in tallies.iter_mut().zip(&bound) {
        tally.refused = bound.as_ref().err().cloned();
    }
    for scenario in SCENARIOS {
        // The timeout is this session's own, and ends with the transaction.
        client
            .batch_execute(&format!("BEGIN; SET LOCAL statement_timeout = {}; SET CONSTRAINTS ALL DEFERRED", timeout_ms.max(SEEDING_TIMEOUT_MS)))
            .await
            .map_err(|e| message(&e))?;
        let outcome = async {
            if scenario == Scenario::Empty {
                notes.push(format!("seeded with {}: {}", scenario.name(), empty(client).await?));
            } else {
                let mut bare = Vec::new();
                let seeded = seed(client, &tables, scenario, &mut bare).await?;
                let mut counts = Vec::with_capacity(seeded.len());
                for (table, inserted) in &seeded {
                    // A table that refused every row may still hold the rows of setup.sql, or of its partitions.
                    let empty = *inserted == 0 && client.query_one(&format!("SELECT NOT EXISTS (SELECT FROM {table})"), &[]).await.map_err(|e| message(&e))?.get::<_, bool>(0);
                    counts.push(format!("{table} {inserted}{}", if empty { EMPTY } else { "" }));
                }
                notes.push(format!("seeded with {}: {}", scenario.name(), counts.join(", ")));
                if scenario == Scenario::Edges && !bare.is_empty() {
                    notes.push(format!("no seed value for {}: the column holds NULL alone", bare.join(", ")));
                }
            }
            client.batch_execute(&format!("SET LOCAL statement_timeout = {timeout_ms}")).await.map_err(|e| message(&e))?;
            for (((file, sql, analysis), tally), bound) in statements.iter().zip(tallies.iter_mut()).zip(&bound) {
                let Ok(bound) = bound else { continue };
                let rewritten = analysis["rewritten"]["sql"].as_str().unwrap_or(sql).to_string();
                let order: Vec<String> = analysis["rewritten"]["order"].as_array().map(|o| o.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
                let params = analysis["params"].as_array().cloned().unwrap_or_default();
                // Each placeholder `$n` is the n-th name of `order`; the value is that parameter's.
                let fill = |base: &str, values: &[String]| {
                    let mut text = base.to_string();
                    for (n, name) in order.iter().enumerate().rev() {
                        let index = params.iter().position(|p| p["name"].as_str() == Some(name)).unwrap_or(n);
                        let literal = values.get(index).cloned().unwrap_or_else(|| "NULL".into());
                        let ty = bound.casts.get(n).cloned().unwrap_or_else(|| "text".into());
                        text = text.replace(&format!("${}", n + 1), &format!("({literal})::{ty}"));
                    }
                    text
                };
                let text_of = |values: &[String]| fill(&rewritten, values);
                // An order the engine says is total is checked on each run: no two rows in a row tie
                // on every sort key. A sort key that is no output column is read from a copy of the
                // statement that selects it too.
                let probe = if analysis["ordered"].as_bool() == Some(true) {
                    let names: Vec<String> = analysis["columns"].as_array().into_iter().flatten().map(|c| c["name"].as_str().unwrap_or("").to_string()).collect();
                    let probe = reylo_engine::engines::postgres::cardinality::sort_probe(&rewritten, &names);
                    if probe.is_none() {
                        problems.push(format!("{file}: ordered, and the oracle cannot read its ORDER BY's sort keys to check it"));
                    }
                    probe
                } else {
                    None
                };
                // Where the capabilities name every table, each run is held to them: a table it
                // writes rows of is one they say it writes, and a table it scans one they name.
                let named = analysis["capabilities"]["tables"].as_object().cloned();
                let runs = if scenario == Scenario::Empty { vec![first_values(&bound.pools, &"NULL".to_string())] } else { assignments(&bound.pools, &"NULL".to_string()) };
                let from = tally.timed_out;
                // The runs made again without the rows the statement's reads leave out.
                let mut reduced = 0;
                for values in runs {
                    if scenario != Scenario::Empty && tally.skips_seeded(from) {
                        break;
                    }
                    let shown = format!("{}{}", values.join(", "), scenario.shown());
                    let text = text_of(&values);
                    // The savepoint goes first on its own: a statement that does not parse fails
                    // the whole query text it is sent in, a savepoint written before it included.
                    // A statement called read-only runs with the transaction read-only, which the
                    // rollback to the savepoint undoes.
                    client.batch_execute(if read_only(analysis) { "SAVEPOINT q; SET LOCAL transaction_read_only = on" } else { "SAVEPOINT q" }).await.map_err(|e| message(&e))?;
                    let before = if named.is_some() { table_activity(client).await? } else { HashMap::new() };
                    let mut outcome = run(client, &text).await;
                    let mut held = read_only(analysis);
                    // A refusal the verdict owns is a problem. One a function's label owns is not,
                    // and the statement runs again as written, for the checks of its rows.
                    if let Err(e) = &outcome {
                        if read_only(analysis) && e.code() == Some(&SqlState::READ_ONLY_SQL_TRANSACTION) {
                            client.batch_execute("ROLLBACK TO SAVEPOINT q").await.map_err(|e| message(&e))?;
                            match refused_write(client, e).await {
                                Some(why) => {
                                    problems.push(not_read_only(file, &why, &shown));
                                    tally.held = true;
                                }
                                None => {
                                    held = false;
                                    outcome = run(client, &text).await;
                                }
                            }
                        }
                    }
                    let messages = match outcome {
                        Ok(m) => m,
                        Err(e) => {
                            client.batch_execute("ROLLBACK TO SAVEPOINT q").await.map_err(|e| message(&e))?;
                            // A run the timeout stopped says nothing of the statement, sound or not.
                            if e.code() == Some(&SqlState::QUERY_CANCELED) {
                                tally.timed_out += 1;
                            } else {
                                tally.fail(message(&e));
                            }
                            if let Some(db) = e.as_db_error() {
                                let fields = [("constraint", db.constraint()), ("table", db.table()), ("column", db.column()), ("dataType", db.datatype()), ("schema", db.schema())];
                                if let Some(why) = crate::errors::contradiction(&analysis["errors"], db.code().code(), &fields) {
                                    problems.push(format!("{file}: {why} with ({shown})"));
                                }
                            }
                            // A NULL the engine let a parameter take, which the database refuses
                            // with a NOT NULL or a CHECK violation, is a parameter typed nullable
                            // that may not be null. The NULLs are given each value of their pools
                            // in turn ([`Fill`]): they are to blame where none of those runs is
                            // refused as before and one writes a row ([`blamed_values`]), and where
                            // all say nothing, by the run with every parameter at a value no row
                            // holds, where those values with the NULLs kept are refused as before
                            // ([`try_fresh`]). Then each NULL that is refused alone, the others given
                            // those values, is named.
                            if refuses_null(&e) {
                                let nulls: Vec<usize> = (0..params.len()).filter(|&i| values.get(i).map(String::as_str) == Some("NULL") && params[i]["nullable"].as_bool().unwrap_or(false) && bound.pools.get(i).is_some_and(|pool| pool.iter().any(|v| v != "NULL"))).collect();
                                let given = |i: usize| -> Vec<&String> { bound.pools[i].iter().filter(|v| *v != "NULL").collect() };
                                let widest = nulls.iter().map(|&i| given(i).len()).max().unwrap_or(0);
                                // Every NULL but `keep`'s given the k-th value of its pool; past the
                                // widest pool, every parameter its pool's last value.
                                let filled = |keep: Option<usize>, k: usize| -> Vec<String> {
                                    let mut other = values.clone();
                                    for i in 0..other.len() {
                                        let pool: Vec<&String> = bound.pools.get(i).map(|p| p.iter().filter(|v| *v != "NULL").collect()).unwrap_or_default();
                                        if Some(i) == keep || pool.is_empty() || (k < widest && !nulls.contains(&i)) {
                                            continue;
                                        }
                                        other[i] = if k < widest { pool[k % pool.len()].clone() } else { pool[pool.len() - 1].clone() };
                                    }
                                    other
                                };
                                // The refusal as the database names it, which a try refused as before names too.
                                let refusal_of = |e: &tokio_postgres::Error| e.as_db_error().map(|d| (d.code().clone(), d.table().map(String::from), d.column().map(String::from), d.constraint().map(String::from)));
                                let before = refusal_of(&e);
                                let mut blamed: Vec<(usize, String)> = Vec::new();
                                let mut fills = Vec::new();
                                for k in 0..=widest {
                                    if nulls.is_empty() || k == widest && !try_fresh(&fills) {
                                        break;
                                    }
                                    if k == widest {
                                        let mut control = filled(None, k);
                                        for &i in &nulls {
                                            control[i] = values[i].clone();
                                        }
                                        client.batch_execute("SAVEPOINT q").await.map_err(|e| message(&e))?;
                                        let outcome = run(client, &text_of(&control)).await;
                                        client.batch_execute("ROLLBACK TO SAVEPOINT q").await.map_err(|e| message(&e))?;
                                        if !matches!(&outcome, Err(f) if refuses_null(f) && refusal_of(f) == before) {
                                            break;
                                        }
                                    }
                                    client.batch_execute("SAVEPOINT q").await.map_err(|e| message(&e))?;
                                    let outcome = run(client, &text_of(&filled(None, k))).await;
                                    client.batch_execute("ROLLBACK TO SAVEPOINT q").await.map_err(|e| message(&e))?;
                                    let fill = match outcome {
                                        Ok(messages) if messages.iter().any(|m| matches!(m, tokio_postgres::SimpleQueryMessage::CommandComplete(n) if *n > 0)) => Fill::Wrote,
                                        Err(f) if refuses_null(&f) && refusal_of(&f) == before => Fill::Refused,
                                        _ => Fill::Nothing,
                                    };
                                    fills.push(fill);
                                    if fill == Fill::Refused {
                                        break;
                                    }
                                }
                                if let Some(k) = blamed_values(&fills) {
                                    {
                                        for &i in &nulls {
                                            if nulls.len() == 1 {
                                                blamed.push((i, message(&e)));
                                                continue;
                                            }
                                            client.batch_execute("SAVEPOINT q").await.map_err(|e| message(&e))?;
                                            let outcome = run(client, &text_of(&filled(Some(i), k))).await;
                                            client.batch_execute("ROLLBACK TO SAVEPOINT q").await.map_err(|e| message(&e))?;
                                            if let Err(alone) = &outcome {
                                                if refuses_null(alone) {
                                                    blamed.push((i, message(alone)));
                                                }
                                            }
                                        }
                                    }
                                }
                                for (i, why) in blamed {
                                    problems.push(format!("{file}: parameter {} typed nullable, and the database refuses its NULL: {why} with ({shown})", params[i]["name"].as_str().unwrap_or("?")));
                                }
                            }
                            continue;
                        }
                    };
                    if let Some(named) = &named {
                        let after = table_activity(client).await?;
                        for (table, &(written, scanned)) in &after {
                            let (was_written, was_scanned) = before.get(table).copied().unwrap_or((0, 0));
                            let access = named.get(table).and_then(Value::as_str);
                            if written > was_written && access != Some("write") {
                                problems.push(format!("{file}: capabilities say {} of {table}, and the run wrote {} of its rows with ({shown})", access.unwrap_or("nothing"), written - was_written));
                            } else if scanned > was_scanned && access.is_none() {
                                problems.push(format!("{file}: capabilities name no {table}, and the run scanned it with ({shown})"));
                            }
                        }
                    }
                    client.batch_execute("ROLLBACK TO SAVEPOINT q").await.map_err(|e| message(&e))?;
                    let writes = analysis["kind"].as_str() != Some("select") || named.as_ref().is_some_and(|tables| tables.values().any(|access| access == "write"));
                    let telling = scenario != Scenario::Empty && reduced < crate::reads::RUNS && (writes || messages.iter().any(|m| matches!(m, tokio_postgres::SimpleQueryMessage::Row(_))));
                    if let Some(reads) = analysis.get("reads").filter(|_| telling) {
                        reduced += 1;
                        let value = |name: &str| order.iter().position(|n| n == name).map(|n| fill(&format!("${}", n + 1), &values));
                        let run = crate::reads::Run { text: &text, writes, tables: &named_tables, value: &value };
                        if let Some(why) = crate::reads::contradiction(client, reads, &run).await? {
                            problems.push(format!("{file}: {why} with ({shown})"));
                        }
                    }
                    tally.ran += 1;
                    tally.held |= held;
                    tally.ran_empty += usize::from(scenario == Scenario::Empty);
                    let rows: Vec<&tokio_postgres::SimpleQueryRow> = if reaches_a_driver(bound.described) {
                        messages.iter().filter_map(|m| match m {
                            tokio_postgres::SimpleQueryMessage::Row(r) => Some(r),
                            _ => None,
                        }).collect()
                    } else {
                        Vec::new()
                    };
                    let cardinality = analysis["cardinality"].as_str().unwrap_or("many");
                    if beyond(cardinality, rows.len()) {
                        problems.push(format!("{file}: proven {cardinality}, returned {} rows with ({shown})", rows.len()));
                    }
                    let columns = analysis["columns"].as_array().cloned().unwrap_or_default();
                    // As many columns as the server's row description gives, which a driver reads
                    // them by: none where it sent none. A statement the analysis refused types
                    // none, and is held to nothing here.
                    let described = if reaches_a_driver(bound.described) {
                        messages.iter().find_map(|m| match m {
                            tokio_postgres::SimpleQueryMessage::RowDescription(described) => Some(described.len()),
                            _ => None,
                        })
                    } else {
                        None
                    };
                    let refused = columns.is_empty() && analysis["diagnostics"].as_array().is_some_and(|d| !d.is_empty());
                    if !refused && described.unwrap_or(0) != columns.len() {
                        problems.push(format!("{file}: typed with {} column(s), returned {} with ({shown})", columns.len(), described.unwrap_or(0)));
                    }
                    if let Some(why) = key_repeats(analysis, &columns, rows.iter().map(|row| (0..columns.len()).map(|i| row.try_get(i).ok().flatten()).collect())) {
                        problems.push(format!("{file}: {why} with ({shown})"));
                    }
                    if let Some(why) = out_of_order(analysis, &columns, rows.iter().map(|row| (0..columns.len()).map(|i| row.try_get(i).ok().flatten()).collect())) {
                        problems.push(format!("{file}: {why} with ({shown})"));
                    }
                    match &probe {
                        Some((None, at)) => {
                            if let Some(why) = ties(&rows, at) {
                                problems.push(format!("{file}: {why} with ({shown})"));
                            }
                        }
                        Some((Some(wrapped), at)) => {
                            client.batch_execute("SAVEPOINT q").await.map_err(|e| message(&e))?;
                            let outcome = run(client, &fill(wrapped, &values)).await;
                            client.batch_execute("ROLLBACK TO SAVEPOINT q").await.map_err(|e| message(&e))?;
                            match outcome {
                                Ok(messages) => {
                                    let rows: Vec<&tokio_postgres::SimpleQueryRow> = messages.iter().filter_map(|m| match m {
                                        tokio_postgres::SimpleQueryMessage::Row(r) => Some(r),
                                        _ => None,
                                    }).collect();
                                    if let Some(why) = ties(&rows, at) {
                                        problems.push(format!("{file}: {why} with ({shown})"));
                                    }
                                }
                                Err(e) if e.code() == Some(&SqlState::QUERY_CANCELED) => {}
                                Err(e) => problems.push(format!("{file}: ordered, and the copy that selects its sort keys failed: {} with ({shown})", message(&e))),
                            }
                        }
                        None => {}
                    }
                    for row in &rows {
                        for (i, col) in columns.iter().enumerate() {
                            let value = row.try_get(i).ok().flatten();
                            let name = col["name"].as_str().unwrap_or("?");
                            if value.is_none() {
                                if !col["nullable"].as_bool().unwrap_or(false) {
                                    problems.push(format!("{file}: column {name} typed non-null is NULL with ({shown})"));
                                }
                                continue;
                            }
                            // The delimiter the catalog gives the array type, by its name without its schema.
                            let delimiter = col["type"]["label"].as_str().map(|n| n.rsplit('.').next().unwrap_or(n).trim_matches('"')).and_then(|t| delimiters.get(t)).copied().unwrap_or(',');
                            if let Some(why) = contradiction_written(&col["type"], value.unwrap_or_default(), col["nullable"].as_bool().unwrap_or(false), delimiter, Dialect::Postgres) {
                                problems.push(format!("{file}: column {name} {why} with ({shown})"));
                            }
                        }
                    }
                }
            }
            Ok::<(), String>(())
        }
        .await;
        client.batch_execute("ROLLBACK").await.map_err(|e| message(&e))?;
        outcome?;
    }
    Ok(report(statements, &tallies, timeout_ms, problems, notes))
}

/// Why the rows of one run contradict an order the analysis says is total, if they do: two rows in
/// a row hold the same text, or both NULL, in every column `at` names, the sort keys.
fn ties(rows: &[&tokio_postgres::SimpleQueryRow], at: &[usize]) -> Option<String> {
    let keys = |row: &tokio_postgres::SimpleQueryRow| at.iter().map(|&i| row.try_get(i).ok().flatten().map(String::from)).collect::<Vec<Option<String>>>();
    rows.windows(2).enumerate().find_map(|(k, pair)| {
        let (a, b) = (keys(pair[0]), keys(pair[1]));
        (a == b).then(|| format!("ordered, and rows {} and {} tie on every sort key, as ({})", k + 1, k + 2, a.iter().map(|v| v.as_deref().map_or_else(|| "NULL".to_string(), |v| format!("'{v}'"))).collect::<Vec<_>>().join(", ")))
    })
}

/// Why the rows of one run contradict the columns the analysis says they are sorted on, if they do:
/// a NULL on the wrong side of a value, or two numbers the wrong way round. Each pair of rows is
/// read column by column while they tie. Text and the other kinds sort by rules the server keeps,
/// so a pair that differs in one is taken as sorted, as is a pair of numbers with no decimal text,
/// such as `NaN`.
pub(crate) fn out_of_order<'r>(analysis: &Value, columns: &[Value], rows: impl Iterator<Item = Vec<Option<&'r str>>>) -> Option<String> {
    let order = analysis["order"].as_array().filter(|o| !o.is_empty())?;
    let keys: Vec<(usize, &str, bool, bool, bool)> = order
        .iter()
        .filter_map(|o| {
            let name = o["column"].as_str()?;
            let at = columns.iter().position(|c| c["name"].as_str() == Some(name))?;
            let number = matches!(columns[at]["type"]["kind"].as_str(), Some("integer" | "decimal" | "float"));
            Some((at, name, o["desc"].as_bool() == Some(true), o["nulls"].as_str() == Some("first"), number))
        })
        .collect();
    if keys.len() != order.len() {
        return Some("order names a column the statement does not return".into());
    }
    let rows: Vec<Vec<Option<&str>>> = rows.collect();
    rows.windows(2).enumerate().find_map(|(k, pair)| {
        for &(at, name, desc, nulls_first, number) in &keys {
            let (a, b) = (pair[0].get(at).copied().flatten(), pair[1].get(at).copied().flatten());
            match (a, b) {
                (None, None) => continue,
                (None, Some(_)) if nulls_first => return None,
                (Some(_), None) if !nulls_first => return None,
                (None, Some(_)) | (Some(_), None) => return Some(format!("sorted on {name} with NULLs {}, and rows {} and {} hold ({a:?}, {b:?})", if nulls_first { "first" } else { "last" }, k + 1, k + 2)),
                (Some(a), Some(b)) => match decimal_cmp(a, b).filter(|_| number) {
                    Some(std::cmp::Ordering::Equal) => continue,
                    Some(ordering) if (ordering == std::cmp::Ordering::Less) != desc => return None,
                    Some(_) => return Some(format!("sorted on {name}{}, and rows {} and {} hold ({a}, {b})", if desc { " descending" } else { "" }, k + 1, k + 2)),
                    None if a == b => continue,
                    None => return None,
                },
            }
        }
        None
    })
}

/// Why the rows of one run contradict the analysis's result key, if they do: two rows agree on
/// every column of the key, a NULL counting as equal to another NULL. Each row is its columns'
/// text, in order, `None` for NULL.
pub(crate) fn key_repeats<'r>(analysis: &Value, columns: &[Value], rows: impl Iterator<Item = Vec<Option<&'r str>>>) -> Option<String> {
    let rows: Vec<Vec<Option<&str>>> = rows.collect();
    analysis["unique"].as_array()?.iter().find_map(|key| one_key_repeats(key.as_array()?, columns, rows.iter().cloned()))
}

fn one_key_repeats<'r>(key: &[Value], columns: &[Value], rows: impl Iterator<Item = Vec<Option<&'r str>>>) -> Option<String> {
    let names: Vec<&str> = key.iter().map(|k| k.as_str().unwrap_or("?")).collect();
    let Some(at) = names.iter().map(|name| columns.iter().position(|c| c["name"].as_str() == Some(name))).collect::<Option<Vec<usize>>>() else {
        return Some(format!("key ({}) names a column the statement does not return", names.join(", ")));
    };
    let mut seen = HashSet::new();
    for row in rows {
        let values: Vec<Option<&str>> = at.iter().map(|&i| row.get(i).copied().flatten()).collect();
        if !seen.insert(values.clone()) {
            if names.is_empty() {
                return Some("an empty key says one row at most, and the statement returned more".into());
            }
            let shown: Vec<String> = values.iter().map(|v| v.map_or_else(|| "NULL".to_string(), |v| format!("'{v}'"))).collect();
            return Some(format!("key ({}) repeats in two rows, as ({})", names.join(", "), shown.join(", ")));
        }
    }
    None
}

/// Why a non-NULL value contradicts its type, if it does: a value outside the strings a text is
/// kept to, a text longer or shorter than its size, a NaN or an infinity in a float or a decimal
/// typed without one, a decimal of more digits than its precision and scale, a time, timestamp or
/// interval finer than its tick or with a part its type leaves out, a bit string or a vector of
/// another length, a geometry of another shape, SRID or coordinates than its type fixes
/// ([`geometry_contradiction`]), a NULL element in an array typed without one, its elements separated by
/// `delimiter`, or a null where JSON a statement built typed a value. A JSON `null` at the top is
/// the column's null to the run time, so it contradicts a column typed non-null.
pub(crate) fn contradiction(ty: &Value, text: &str, nullable: bool, delimiter: char) -> Option<String> {
    contradiction_written(ty, text, nullable, delimiter, Dialect::Postgres)
}

/// [`contradiction`], where a document in the value is one `dialect` spelled.
pub(crate) fn contradiction_written(ty: &Value, text: &str, nullable: bool, delimiter: char, dialect: Dialect) -> Option<String> {
    let whole: Type = serde_json::from_value(ty.clone()).ok()?;
    // An enum's values, from an enum type, a CHECK list or a literal: the value is one of them,
    // and of the type they are of.
    if let Some(why) = literal_contradiction(&whole, text) {
        return Some(why);
    }
    let ty = whole.base().clone();
    if let Some(why) = fact_contradiction(&ty, text) {
        return Some(why);
    }
    match &ty.kind {
        // A type modifier's length, in code points: `varchar(20)` at most, `char(5)` exactly, as
        // it pads what it stores.
        Kind::String(StringType { size: Some(size), ill_formed: false, .. }) if size.unit.is_none() => {
            let size = if ty.label.as_deref() == Some("bpchar") { size.clone() } else { Size { exact: None, ..size.clone() } };
            length_contradiction(&size, text.chars().count() as u64, "code points")
        }
        // Postgres prints a float's or a `numeric`'s non-finite values so.
        Kind::Float(FloatType { nan, infinity, .. }) | Kind::Decimal(DecimalType { nan, infinity, .. }) if matches!(text, "NaN" | "Infinity" | "-Infinity") => match text {
            "NaN" if !nan => Some("typed without NaN holds NaN".to_string()),
            "Infinity" | "-Infinity" if !infinity => Some(format!("typed without the infinities holds {text}")),
            _ => None,
        },
        Kind::Decimal(decimal) => decimal_contradiction(decimal, text),
        Kind::Time(time) => fraction_contradiction(time.tick.as_deref()?, text),
        Kind::DateTime(dt) => fraction_contradiction(dt.tick.as_deref()?, text),
        Kind::Instant(instant) => fraction_contradiction(instant.tick.as_deref()?, text),
        Kind::Duration(duration) => interval_contradiction(duration, text),
        // A bit string's length is its bits (`bit(7)`, `varbit(5)`), and a vector's its elements.
        Kind::Array(ArrayType { size: Some(size), .. }) if matches!(ty.label.as_deref(), Some("bit" | "varbit")) => length_contradiction(size, text.chars().count() as u64, "bits"),
        Kind::Array(ArrayType { size: Some(size), .. }) if ty.label.as_deref().is_some_and(|n| n.ends_with("vector") || n.ends_with("halfvec")) => {
            let inner = text.trim_start_matches('[').trim_end_matches(']').trim();
            length_contradiction(size, if inner.is_empty() { 0 } else { inner.split(',').count() as u64 }, "elements")
        }
        // A Postgres array, as its text shows it ([`postgres_array`]).
        Kind::Array(array) if postgres_array(&ty) => {
            // Each level over the innermost holds arrays, never NULL, so a NULL the text spells is
            // an element of the innermost level.
            let (mut innermost, mut at) = (array, &ty);
            while let Some((inner, held)) = next_dimension(at) {
                (innermost, at) = (inner, held);
            }
            depth_contradiction(&ty, text)
                .or_else(|| (!innermost.element.nullable && array_has_null(text, delimiter)).then(|| "typed with non-null elements holds a NULL element".to_string()))
                .or_else(|| array.distinct.then(|| repeated(&array_elements(text, delimiter)?)).flatten())
                .or_else(|| match &innermost.element.ty.kind {
                    Kind::JsonEncoded(built) => array_elements(text, delimiter)?.iter().filter(|e| *e != "NULL").find_map(|e| document_contradiction(&built.value, &document(unquoted(e).as_bytes()).ok()??, "", dialect)),
                    _ => None,
                })
        }
        // A JSON value, of the values a CHECK's schema admits, or a document, of what the statement
        // wrote into it. The JSON null at the top is the column's null to the run time.
        Kind::Json(_) | Kind::JsonEncoded(_) => {
            let json = match document(text.as_bytes()) {
                Ok(json) => json?,
                Err(why) => return Some(format!("typed as JSON holds {why}")),
            };
            if json.is_null() && nullable {
                return None;
            }
            json_contradiction(&ty, &json, "", dialect)
        }
        // PostGIS prints a geometry or a geography as the hex of its extended WKB.
        Kind::Geometry(geometry) => geometry_contradiction(geometry, None, &unhex(text)?),
        _ => None,
    }
}

/// The bytes a text of hex digits spells, two digits a byte.
fn unhex(text: &str) -> Option<Vec<u8>> {
    let digits = text.as_bytes();
    (digits.len() % 2 == 0).then_some(())?;
    digits.chunks(2).map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()).collect()
}

/// Why a geometry contradicts the shape, the SRID and the coordinates its type fixes, if it does,
/// as its well-known binary says them: `wkb` from its byte order on, and `srid` the one a database
/// writes apart from it, as MySQL writes four bytes before it. PostGIS's extended WKB marks Z, M
/// and an SRID in its type's high bits, the SRID following the type and 0 where it is absent, and
/// ISO's WKB adds 1000, 2000 or 3000 to the type for Z, M or both.
pub(crate) fn geometry_contradiction(geometry: &GeometryType, srid: Option<u32>, wkb: &[u8]) -> Option<String> {
    let little = *wkb.first()? == 1;
    let word = |at: usize| -> Option<u32> {
        let bytes: [u8; 4] = wkb.get(at..at + 4)?.try_into().ok()?;
        Some(if little { u32::from_le_bytes(bytes) } else { u32::from_be_bytes(bytes) })
    };
    let code = word(1)?;
    let srid = if code & 0x2000_0000 != 0 { word(5)? } else { srid.unwrap_or(0) };
    let (base, iso) = ((code & 0x0fff_ffff) % 1000, (code & 0x0fff_ffff) / 1000);
    let (z, m) = (code & 0x8000_0000 != 0 || matches!(iso, 1 | 3), code & 0x4000_0000 != 0 || matches!(iso, 2 | 3));
    // A shape the format names, by its EWKB type: PostGIS writes a polyhedral surface, a TIN and
    // a triangle as 15, 16 and 17, where its type modifiers number them 13 to 15.
    let shape = match base {
        1 => Some(GeometrySubtype::Point),
        2 => Some(GeometrySubtype::Linestring),
        3 => Some(GeometrySubtype::Polygon),
        4 => Some(GeometrySubtype::Multipoint),
        5 => Some(GeometrySubtype::Multilinestring),
        6 => Some(GeometrySubtype::Multipolygon),
        7 => Some(GeometrySubtype::Geometrycollection),
        8 => Some(GeometrySubtype::Circularstring),
        9 => Some(GeometrySubtype::Compoundcurve),
        10 => Some(GeometrySubtype::Curvepolygon),
        11 => Some(GeometrySubtype::Multicurve),
        12 => Some(GeometrySubtype::Multisurface),
        15 => Some(GeometrySubtype::Polyhedralsurface),
        16 => Some(GeometrySubtype::Tin),
        17 => Some(GeometrySubtype::Triangle),
        _ => None,
    };
    if let Some(subtype) = geometry.subtype.filter(|subtype| shape != Some(*subtype)) {
        return Some(match shape {
            Some(shape) => format!("typed a {subtype:?} holds a {shape:?}"),
            None => format!("typed a {subtype:?} holds a geometry of WKB type {base}"),
        });
    }
    if geometry.srid.is_some_and(|typed| typed != i64::from(srid)) {
        return Some(format!("typed with SRID {} holds a geometry of SRID {srid}", geometry.srid?));
    }
    let coordinates = match (z, m) {
        (false, false) => Coordinates::Xy,
        (true, false) => Coordinates::Xyz,
        (false, true) => Coordinates::Xym,
        (true, true) => Coordinates::Xyzm,
    };
    geometry.coordinates.filter(|typed| *typed != coordinates).map(|typed| format!("typed {typed:?} holds a geometry of {coordinates:?} coordinates"))
}

/// Why a value is none of the values an enum lists, if it is not, as a value of the enum's type
/// compares (`1.50` is the decimal 1.5) and Postgres prints it (`t`, `1e+21`): a string as it is,
/// and any other value of a kind written as text by its text.
pub(crate) fn literal_contradiction(ty: &Type, text: &str) -> Option<String> {
    let Some(e) = ty.list() else { return None };
    let values: Vec<&str> = e.texts().collect();
    let none_of = || format!("typed as one of {values:?} holds {text:?}");
    match &e.ty.kind {
        Kind::Integer(_) | Kind::Decimal(_) => (!values.iter().any(|v| decimal_cmp(text, v) == Some(std::cmp::Ordering::Equal))).then(none_of),
        Kind::Float(_) => {
            let value = text.parse::<f64>().ok();
            (!values.iter().any(|v| v.parse::<f64>().ok() == value && value.is_some())).then(none_of)
        }
        Kind::Boolean(_) => {
            let value = match text {
                "t" | "true" | "1" => "true",
                "f" | "false" | "0" => "false",
                _ => return Some(format!("typed as a boolean holds {text}")),
            };
            (!values.iter().any(|v| *v == value)).then(none_of)
        }
        _ => (!values.iter().any(|v| *v == text)).then(none_of),
    }
}

/// Why a value breaks what a CHECK holds it to, if it does: a number's bounds and divisor, a UUID's
/// version, and a `like` or `ilike` pattern. A regular expression's dialect is the server's own, so it is left to
/// the CHECK itself, which refused any row it does not match. A bound the type holds of itself, as
/// MySQL's `YEAR`, is read the same way, and so is an integer's width: a value its bits and
/// signedness can't hold is one the type was narrower than, as where a server prepares a column
/// as a narrower type than the value it computes.
pub(crate) fn fact_contradiction(ty: &Type, text: &str) -> Option<String> {
    let breaks = |bounds: &reylo_engine_core::types::Bounds| -> Option<String> {
        use std::cmp::Ordering::{Equal, Greater, Less};
        let cmp = |v: &str| decimal_cmp(text, v);
        if let Some(v) = bounds.min.as_deref() {
            if cmp(v) == Some(Less) {
                return Some(format!("typed at least {v} holds {text}"));
            }
        }
        if let Some(v) = bounds.exclusive_min.as_deref() {
            if matches!(cmp(v), Some(Less | Equal)) {
                return Some(format!("typed above {v} holds {text}"));
            }
        }
        if let Some(v) = bounds.max.as_deref() {
            if cmp(v) == Some(Greater) {
                return Some(format!("typed at most {v} holds {text}"));
            }
        }
        if let Some(v) = bounds.exclusive_max.as_deref() {
            if matches!(cmp(v), Some(Greater | Equal)) {
                return Some(format!("typed below {v} holds {text}"));
            }
        }
        None
    };
    let divides = |divisor: &Option<String>| divisor.as_deref().filter(|d| !is_multiple(text, d).unwrap_or(true)).map(|d| format!("typed as a multiple of {d} holds {text}"));
    match &ty.kind {
        Kind::Integer(i) => width_contradiction(i, text).or_else(|| breaks(&i.bounds)).or_else(|| divides(&i.multiple_of)),
        Kind::Float(f) => breaks(&f.bounds).or_else(|| divides(&f.multiple_of)),
        Kind::Decimal(d) => breaks(&d.bounds).or_else(|| divides(&d.multiple_of)),
        // RFC 9562's text form: the version is the 13th hex digit, and the variant the 17th, from
        // 8 to b.
        Kind::Uuid(reylo_engine_core::types::UuidType { versions: Some(versions) }) => {
            let digits: Vec<u32> = text.chars().filter(|c| *c != '-').filter_map(|c| c.to_digit(16)).collect();
            let holds = digits.len() == 32 && versions.iter().any(|v| digits[12] == u32::from(*v)) && (8..=11).contains(&digits[16]);
            (!holds).then(|| format!("typed as a UUID of version {versions:?} holds {text}"))
        }
        // An ECMAScript regular expression, which matches anywhere unless anchored.
        Kind::String(StringType { pattern: Some(pattern), .. }) => (!matches_pattern(pattern, text)).then(|| format!("typed as /{pattern}/ holds {text:?}")),
        Kind::Never => Some(format!("typed as never holds {text:?}")),
        _ => None,
    }
}

/// Why an integer's text is out of what its bits and signedness hold, if it is: from 0 to
/// 2^bits − 1 unsigned, from −2^(bits−1) to 2^(bits−1) − 1 signed. A width past 128 bits, or none,
/// holds anything.
fn width_contradiction(i: &reylo_engine_core::types::IntegerType, text: &str) -> Option<String> {
    use std::cmp::Ordering::{Greater, Less};
    let bits = i.bits.filter(|bits| (1..=128).contains(bits))?;
    let (min, max) = if i.unsigned {
        ("0".to_string(), (u128::MAX >> (128 - bits)).to_string())
    } else {
        ((i128::MIN >> (128 - bits)).to_string(), (i128::MAX >> (128 - bits)).to_string())
    };
    let signed = if i.unsigned { "an unsigned" } else { "a signed" };
    (decimal_cmp(text, &min) == Some(Less) || decimal_cmp(text, &max) == Some(Greater)).then(|| format!("typed as {signed} {bits}-bit integer holds {text}"))
}

/// Two plain decimals in text compared exactly; `None` where either is not one, as a non-finite
/// value or a bound an exponent writes.
fn decimal_cmp(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering::{Greater, Less};
    // The sign, the whole digits without leading zeros, and the fraction without trailing ones.
    fn parts(text: &str) -> Option<(bool, &str, &str)> {
        let (minus, body) = match text.strip_prefix('-') {
            Some(body) => (true, body),
            None => (false, text.strip_prefix('+').unwrap_or(text)),
        };
        let (whole, fraction) = body.split_once('.').unwrap_or((body, ""));
        (!(whole.is_empty() && fraction.is_empty()) && whole.chars().chain(fraction.chars()).all(|c| c.is_ascii_digit())).then(|| (minus, whole.trim_start_matches('0'), fraction.trim_end_matches('0')))
    }
    let ((a_minus, a_whole, a_fraction), (b_minus, b_whole, b_fraction)) = (parts(a)?, parts(b)?);
    let a_zero = a_whole.is_empty() && a_fraction.is_empty();
    let b_zero = b_whole.is_empty() && b_fraction.is_empty();
    match (a_minus && !a_zero, b_minus && !b_zero) {
        (true, false) => return Some(Less),
        (false, true) => return Some(Greater),
        _ => {}
    }
    let magnitude = a_whole.len().cmp(&b_whole.len()).then_with(|| a_whole.cmp(b_whole)).then_with(|| a_fraction.cmp(b_fraction));
    Some(if a_minus && !a_zero { magnitude.reverse() } else { magnitude })
}

/// Whether a decimal number (plain or scientific notation) is a whole multiple of another;
/// `None` where either is not a finite decimal or exceeds `i128` once aligned.
fn is_multiple(value: &str, divisor: &str) -> Option<bool> {
    fn parts(text: &str) -> Option<(String, i32)> {
        let body = text.trim_start_matches(['-', '+']);
        let (mantissa, exp) = match body.split_once(['e', 'E']) {
            Some((m, e)) => (m, e.parse::<i32>().ok()?),
            None => (body, 0),
        };
        let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        if (whole.is_empty() && fraction.is_empty()) || !whole.bytes().chain(fraction.bytes()).all(|b| b.is_ascii_digit()) {
            return None;
        }
        let all = format!("{whole}{fraction}");
        let trimmed = all.trim_start_matches('0');
        if trimmed.is_empty() {
            return Some((String::new(), 0));
        }
        let sig = trimmed.trim_end_matches('0');
        let trailing = trimmed.len() - sig.len();
        let shift = i32::try_from(trailing).ok()?.checked_sub(i32::try_from(fraction.len()).ok()?)?;
        Some((sig.to_string(), exp.checked_add(shift)?))
    }
    let ((v_sig, v_exp), (d_sig, d_exp)) = (parts(value)?, parts(divisor)?);
    if d_sig.is_empty() {
        return None;
    }
    if v_sig.is_empty() {
        return Some(true);
    }
    let base = v_exp.min(d_exp);
    let scale = |sig: &str, exp: i32| -> Option<i128> {
        let zeros = usize::try_from(exp.checked_sub(base)?).ok()?;
        if sig.len().checked_add(zeros)? > 38 {
            return None;
        }
        format!("{sig}{}", "0".repeat(zeros)).parse().ok()
    };
    let (v, d) = (scale(&v_sig, v_exp)?, scale(&d_sig, d_exp)?);
    Some(v % d == 0)
}

/// Why a length breaks a size, if it does.
pub(crate) fn length_contradiction(size: &Size, n: u64, unit: &str) -> Option<String> {
    let ok = size.exact.is_none_or(|e| n == e) && size.min.is_none_or(|m| n >= m) && size.max.is_none_or(|m| n <= m);
    (!ok).then(|| format!("sized {size:?} holds {n} {unit}"))
}

/// Why a decimal's text breaks its precision and scale, if it does: more digits after the point
/// than its scale, or more digits than its precision. A negative scale rounds to tens or hundreds,
/// whose zeros the precision does not count, and a scale above the precision leaves zeros after the
/// point (`0.000123` in a `numeric(3,6)`), which it does not count either.
pub(crate) fn decimal_contradiction(decimal: &DecimalType, text: &str) -> Option<String> {
    let digits = text.trim_start_matches(['-', '+']);
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty() && fraction.is_empty() || !whole.chars().chain(fraction.chars()).all(|c| c.is_ascii_digit()) {
        return None;
    }
    if decimal.max_scale.is_some_and(|max| fraction.len() as i32 > max.max(0)) {
        return Some(format!("typed with a scale of at most {:?} holds {text}", decimal.max_scale));
    }
    let precision = decimal.precision?;
    let whole = whole.trim_start_matches('0');
    let zeros = (-decimal.min_scale.unwrap_or(0)).max(0) as usize;
    if zeros > 0 && !whole.is_empty() && !whole.ends_with(&"0".repeat(zeros)) {
        return Some(format!("typed with a scale of {:?} holds {text}", decimal.min_scale));
    }
    let significant = format!("{whole}{fraction}").trim_start_matches('0').len().saturating_sub(zeros);
    (significant > precision as usize).then(|| format!("typed with a precision of {precision} holds {text}"))
}

/// The fractional digits a tick allows: 3 for `"1/1000"`, 0 for `"1"`, none for a coarser one.
pub(crate) fn tick_digits(tick: &str) -> Option<usize> {
    match tick.split_once('/') {
        Some(("1", denominator)) if denominator.starts_with('1') && denominator[1..].chars().all(|c| c == '0') => Some(denominator.len() - 1),
        None if tick == "1" => Some(0),
        _ => None,
    }
}

/// The `HH:MM:SS[.f]` a time, a timestamp's or an interval's text holds, as its three parts.
fn clock(text: &str) -> Option<(&str, &str, &str)> {
    let at = text.find(':')?;
    let start = text[..at].rfind(|c: char| !c.is_ascii_digit()).map_or(0, |i| i + 1);
    let rest = &text[start..];
    let hours = &rest[..rest.find(':')?];
    let rest = &rest[hours.len() + 1..];
    let minutes = rest.get(..2)?;
    let rest = rest.get(3..)?;
    let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(rest.len());
    Some((hours, minutes, &rest[..end]))
}

/// Why a time's or a timestamp's text is finer than its tick, if it is.
fn fraction_contradiction(tick: &str, text: &str) -> Option<String> {
    let allowed = tick_digits(tick)?;
    let (_, _, seconds) = clock(text)?;
    let digits = seconds.split_once('.').map_or(0, |(_, f)| f.len());
    (digits > allowed).then(|| format!("ticking by {tick} holds {text}"))
}

/// Why an interval's text has a part its type leaves out, or is finer than its tick, if it does.
fn interval_contradiction(duration: &DurationType, text: &str) -> Option<String> {
    // A duration of no stated max may carry any part, at any step.
    let has_days = duration.max.as_deref().is_none_or(|max| max.split('T').next().is_some_and(|date| date.contains('D')));
    if !has_days && text.contains("day") {
        return Some(format!("typed without days holds {text}"));
    }
    let Some((hours, minutes, seconds)) = clock(text) else { return None };
    // Postgres prints a zero interval as `00:00:00`, whatever its fields.
    let zero = hours.trim_start_matches('-').chars().all(|c| c == '0') && minutes == "00" && seconds.chars().all(|c| c == '0' || c == '.');
    // A duration has a tick exactly when it has a time part.
    let Some(tick) = &duration.tick else {
        return (duration.max.is_some() && !zero).then(|| format!("typed without a time holds {text}"));
    };
    let fraction = seconds.split_once('.').map_or(0, |(_, f)| f.len());
    let whole_seconds = seconds.split('.').next().unwrap_or("");
    let coarse = match tick.as_str() {
        "3600" => minutes != "00" || whole_seconds != "00" || fraction > 0,
        "60" => whole_seconds != "00" || fraction > 0,
        tick => tick_digits(tick).is_some_and(|allowed| fraction > allowed),
    };
    coarse.then(|| format!("ticking by {tick} holds {text}"))
}

/// Whether a type structured as an array is one in Postgres's text too: a type written otherwise
/// (`bit`, `vector`) is not one here.
fn postgres_array(ty: &Type) -> bool {
    ty.label.as_deref().is_none_or(|n| n.rsplit('.').next().unwrap_or(n).starts_with('_'))
}

/// The array each value of a Postgres array is another dimension of, and its type: an array of a domain over an array type
/// (`ints[]`) holds each whole, in quotes, with a depth of its own, so its element's name is another's, where a level
/// a statement builds over an array bears that array's.
fn next_dimension(ty: &Type) -> Option<(&ArrayType, &Type)> {
    let Kind::Array(array) = &ty.kind else { return None };
    let of = &array.element.ty;
    let Kind::Array(inner) = &of.kind else { return None };
    (postgres_array(ty) && postgres_array(of) && (of.label.is_none() || of.label == ty.label)).then_some((inner, of))
}

/// Why a Postgres array's text nests shallower than its type, if it does: a type fixes one
/// dimension per level of arrays it nests. A column's array is typed flat, as the project file
/// assumes, and a value of more dimensions is one `.run()` refuses rather than one the type
/// claims, so a deeper text says nothing. An empty array has no dimensions, and fits any.
fn depth_contradiction(ty: &Type, text: &str) -> Option<String> {
    let body = if text.starts_with('[') { &text[text.find('=')? + 1..] } else { text };
    if body.trim() == "{}" {
        return None;
    }
    let depth = body.chars().take_while(|c| *c == '{').count();
    // A type written otherwise in Postgres's text (`vector`) adds no braces.
    let (mut levels, mut at) = (usize::from(postgres_array(ty)), ty);
    while let Some((_, held)) = next_dimension(at) {
        (levels, at) = (levels + 1, held);
    }
    (depth < levels).then(|| format!("typed with {levels} dimensions holds {depth}"))
}

/// Why the elements of an array typed distinct are not, if they are not: two of them the same value,
/// as the same text, a NULL as another NULL.
pub(crate) fn repeated(elements: &[String]) -> Option<String> {
    let mut seen = HashSet::new();
    elements.iter().find(|e| !seen.insert(e.as_str())).map(|e| format!("typed with distinct elements holds {e} twice"))
}

/// The elements of a one-dimensional Postgres array as its text writes them, each as written, quotes
/// and escapes included, so that one value is one text; an unquoted NULL is `NULL`. `None` for an
/// array of more dimensions.
fn array_elements(text: &str, delimiter: char) -> Option<Vec<String>> {
    let body = if text.starts_with('[') { &text[text.find('=')? + 1..] } else { text };
    let inner = body.trim().strip_prefix('{')?.strip_suffix('}')?;
    if inner.trim().is_empty() {
        return Some(Vec::new());
    }
    let (mut out, mut token, mut quoted, mut escaped) = (Vec::new(), String::new(), false, false);
    for c in inner.chars() {
        match c {
            _ if escaped => {
                token.push(c);
                escaped = false;
            }
            '\\' => {
                token.push(c);
                escaped = true;
            }
            '"' => {
                token.push(c);
                quoted = !quoted;
            }
            '{' | '}' if !quoted => return None,
            _ if c == delimiter && !quoted => out.push(std::mem::take(&mut token).trim().to_string()),
            _ => token.push(c),
        }
    }
    out.push(token.trim().to_string());
    Some(out)
}

fn array_has_null(text: &str, delimiter: char) -> bool {
    // An unquoted NULL between delimiters is a NULL element; a quoted "NULL" is a string.
    let mut in_quotes = false;
    let mut token = String::new();
    let mut found = false;
    let mut check = |token: &mut String| {
        if token.trim().eq_ignore_ascii_case("null") {
            found = true;
        }
        token.clear();
    };
    let mut escaped = false;
    for c in text.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' => escaped = true,
            '"' => in_quotes = !in_quotes,
            '{' | '}' if !in_quotes => check(&mut token),
            _ if c == delimiter && !in_quotes => check(&mut token),
            _ if in_quotes => {}
            _ => token.push(c),
        }
    }
    check(&mut token);
    found
}

/// An element of a Postgres array as its value's text, from the text [`array_elements`] gives:
/// without the quotes around it and the backslash before each character escaped in them.
fn unquoted(element: &str) -> String {
    let Some(inner) = element.strip_prefix('"').and_then(|e| e.strip_suffix('"')) else { return element.into() };
    let mut chars = inner.chars();
    std::iter::from_fn(|| chars.next().and_then(|c| if c == '\\' { chars.next() } else { Some(c) })).collect()
}

/// Why JSON contradicts its type, if it does, from `path`: a document what the statement wrote into
/// it ([`document_contradiction`]), and any other the schema a CHECK holds it to.
pub(crate) fn json_contradiction(ty: &Type, json: &Value, path: &str, dialect: Dialect) -> Option<String> {
    match &ty.kind {
        Kind::JsonEncoded(built) => document_contradiction(&built.value, json, path, dialect),
        _ => schema_contradiction(&ty.schema().unwrap_or(Value::Bool(true)), json, path),
    }
}

/// Why a document contradicts `value`, what its type says was written into it, if it does: a value
/// its database spells otherwise ([`crate::written::written`]), or one a column of the
/// type would not hold ([`leaf_contradiction`]).
fn document_contradiction(value: &Slot, json: &Value, path: &str, dialect: Dialect) -> Option<String> {
    schema_contradiction(&crate::written::written(value, dialect), json, path).or_else(|| leaf_contradiction(&value.ty, json, path, dialect))
}

/// Why a value inside a document is one no column of its type holds, if it is, by the rules a column's
/// value is held to that no spelling says: a text's length, a number's bounds and digits, a moment's
/// tick, an array's size. A value of a union may be any member's, since JSON doesn't say which.
fn leaf_contradiction(ty: &Type, json: &Value, path: &str, dialect: Dialect) -> Option<String> {
    let inside = |ty: &Type, json: &Value, step: String| leaf_contradiction(ty, json, &format!("{path}{step}"), dialect);
    let at = |why: String| format!("{why} at {}", if path.is_empty() { "the top" } else { path });
    match (&ty.kind, json) {
        (Kind::Union(union), _) if ty.label.is_none() => {
            let reasons: Vec<Option<String>> = union.members.iter().map(|m| document_contradiction(&Slot::non_null(m.clone()), json, path, dialect)).collect();
            if json.is_null() || reasons.iter().any(Option::is_none) { None } else { reasons.into_iter().flatten().next() }
        }
        (Kind::Struct(object), Value::Object(fields)) => fields.iter().find_map(|(key, v)| {
            let field = object.fields.iter().find(|f| f.name == *key).map(|f| &f.ty);
            inside(field.or(object.extra.as_deref().map(|extra| &extra.ty))?, v, format!(".{key}"))
        }),
        (Kind::Map(map), Value::Object(fields)) => fields.iter().find_map(|(key, v)| inside(&map.value.ty, v, format!(".{key}"))),
        (Kind::Tuple(tuple), Value::Array(items)) => {
            let places = tuple.elements.iter().chain(&tuple.optional_elements).map(Some).chain(std::iter::repeat(tuple.rest.as_deref()));
            items.iter().zip(places).enumerate().find_map(|(i, (v, slot))| inside(&slot?.ty, v, format!("[{i}]")))
        }
        (Kind::Array(array), Value::Array(items)) => array
            .size
            .as_ref()
            .and_then(|size| length_contradiction(size, items.len() as u64, "elements").map(at))
            .or_else(|| items.iter().enumerate().find_map(|(i, v)| inside(&array.element.ty, v, format!("[{i}]")))),
        // Postgres writes a type of no form the format has as its text, and a client reads it as its column's.
        (Kind::Opaque, _) if dialect == Dialect::Postgres && !json.is_null() && !json.is_string() => Some(at(format!("holds {json}, typed {} as its text is", ty.short()))),
        (_, Value::String(text)) => scalar_contradiction(ty.base(), text, dialect).map(at),
        (_, Value::Number(number)) => scalar_contradiction(ty.base(), &number.to_string(), dialect).map(at),
        _ => None,
    }
}

/// Why a scalar's text inside a document breaks its type's facts, if it does ([`leaf_contradiction`]).
fn scalar_contradiction(ty: &Type, text: &str, dialect: Dialect) -> Option<String> {
    let finer = |tick: &Option<String>| {
        let (tick, allowed) = (tick.as_deref()?, tick_digits(tick.as_deref()?)?);
        // MySQL writes six digits whatever the type's own are, those past them zeros.
        let digits: String = text.split_once('.')?.1.chars().take_while(char::is_ascii_digit).collect();
        (digits.trim_end_matches('0').len() > allowed).then(|| format!("ticking by {tick} holds {text}"))
    };
    fact_contradiction(ty, text).or_else(|| match &ty.kind {
        Kind::String(StringType { size: Some(size), .. }) => {
            let size = if ty.label.as_deref() == Some("bpchar") { size.clone() } else { Size { exact: None, ..size.clone() } };
            let (n, unit) = crate::mysql::text_length(&size, text);
            length_contradiction(&size, n, unit)
        }
        // Base64, after its protocol type on MySQL, which writes an argument that isn't binary as its own text.
        Kind::Bytes(BytesType { size: Some(size), .. }) if dialect == Dialect::Sqlserver || text.starts_with("base64:type") => {
            let digits = text.rsplit(':').next()?.bytes().filter(|b| !b.is_ascii_whitespace() && *b != b'=').count() as u64;
            length_contradiction(size, digits * 3 / 4, "bytes")
        }
        Kind::Duration(duration) if dialect == Dialect::Postgres => interval_contradiction(duration, text),
        Kind::Duration(duration) => finer(&duration.tick),
        Kind::ZonedDateTime(zoned) => finer(&zoned.tick),
        // A whole number no double of the type's width prints is another type's, which a client would round.
        Kind::Float(float) if text.bytes().all(|b| b.is_ascii_digit() || b == b'-') => {
            let printed = if float.mantissa_bits < 52 { text.parse::<f32>().ok()?.to_string() } else { text.parse::<f64>().ok()?.to_string() };
            (printed != text).then(|| format!("a double holds {text} as {printed}"))
        }
        // A JSON number is read here as a double, which keeps 15 of a decimal's digits.
        Kind::Decimal(decimal) if text.chars().filter(char::is_ascii_digit).count() <= 15 => decimal_contradiction(decimal, text),
        Kind::Time(time) => finer(&time.tick),
        Kind::DateTime(datetime) => finer(&datetime.tick),
        Kind::Instant(instant) => finer(&instant.tick),
        _ => None,
    })
}

/// Why a JSON value contradicts the schema that describes it, if it does: the first place, from
/// `path`, that holds a value the schema admits none of, by the keywords that assert (its bounds,
/// patterns and an integer's width format among them; any other format is a note).
pub(crate) fn schema_contradiction(schema: &Value, json: &Value, path: &str) -> Option<String> {
    let at = if path.is_empty() { "the top" } else { path };
    let refused = || Some(format!("holds {json} at {at}, typed {}", reylo_engine_core::schema::short(schema)));
    let m = match schema {
        Value::Bool(false) => return refused(),
        Value::Object(m) => m,
        _ => return None,
    };
    if json.is_null() && !reylo_engine_core::schema_type::admits(schema, json) {
        return Some(format!("has a null at {at}, typed non-null"));
    }
    if let Some(Value::Array(members)) = m.get("anyOf") {
        // One member but null: its own reason, at its own place.
        let some: Vec<&Value> = members.iter().filter(|s| **s != serde_json::json!({"type": "null"})).collect();
        if let [only] = some.as_slice() {
            return if json.is_null() { None } else { schema_contradiction(only, json, path) };
        }
        return members.iter().all(|s| schema_contradiction(s, json, path).is_some()).then(refused).flatten();
    }
    if m.contains_key("enum") || m.contains_key("not") {
        return (!reylo_engine_core::schema_type::admits(schema, json)).then(refused).flatten();
    }
    let kinds: Vec<&str> = match m.get("type") {
        Some(Value::String(t)) => vec![t.as_str()],
        Some(Value::Array(ts)) => ts.iter().filter_map(Value::as_str).collect(),
        _ => return None,
    };
    let number = |key: &str| m.get(key).and_then(Value::as_number);
    // An integer's width as its format names it, `int8` to `uint64`, beside its bounds.
    let width = |n: &serde_json::Number| match m.get("format").and_then(Value::as_str) {
        Some("int8") => n.as_i64().is_some_and(|v| i8::try_from(v).is_ok()),
        Some("uint8") => n.as_u64().is_some_and(|v| u8::try_from(v).is_ok()),
        Some("int16") => n.as_i64().is_some_and(|v| i16::try_from(v).is_ok()),
        Some("uint16") => n.as_u64().is_some_and(|v| u16::try_from(v).is_ok()),
        Some("int32") => n.as_i64().is_some_and(|v| i32::try_from(v).is_ok()),
        Some("uint32") => n.as_u64().is_some_and(|v| u32::try_from(v).is_ok()),
        Some("int64") => n.is_i64(),
        Some("uint64") => n.is_u64(),
        _ => true,
    };
    let within = |n: &serde_json::Number| number("minimum").is_none_or(|min| !below(n, min)) && number("maximum").is_none_or(|max| !below(max, n));
    let reasons: Vec<Option<String>> = kinds
        .iter()
        .map(|kind| match (*kind, json) {
            ("null", Value::Null) | ("boolean", Value::Bool(_)) => None,
            ("string", Value::String(text)) => match m.get("pattern").and_then(Value::as_str) {
                Some(pattern) if !matches_pattern(pattern, text) => refused(),
                _ => None,
            },
            ("number", Value::Number(n)) if within(n) => None,
            // A number written with a fraction or an exponent is no integer a database writes.
            ("integer", Value::Number(n)) if within(n) && width(n) && (n.is_i64() || n.is_u64()) => None,
            ("array", Value::Array(items)) => {
                let prefix = m.get("prefixItems").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
                let rest = m.get("items").unwrap_or(&Value::Bool(true));
                let count = items.len() as u64;
                if m.get("minItems").and_then(Value::as_u64).is_some_and(|min| count < min) || m.get("maxItems").and_then(Value::as_u64).is_some_and(|max| count > max) {
                    return Some(format!("holds {count} items at {at}, typed {}", reylo_engine_core::schema::short(schema)));
                }
                items.iter().enumerate().find_map(|(i, item)| schema_contradiction(prefix.get(i).unwrap_or(rest), item, &format!("{path}[{i}]")))
            }
            ("object", Value::Object(fields)) => {
                let properties = m.get("properties").and_then(Value::as_object);
                let rest = m.get("additionalProperties").unwrap_or(&Value::Bool(true));
                if let Some(missing) = m.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).find(|k| !fields.contains_key(*k)) {
                    return Some(format!("has no key {path}.{missing}"));
                }
                fields.iter().find_map(|(k, v)| match properties.and_then(|p| p.get(k)) {
                    Some(s) => schema_contradiction(s, v, &format!("{path}.{k}")),
                    None if *rest == Value::Bool(false) => Some(format!("has the key {k:?} at {at}, which its type lacks")),
                    None => schema_contradiction(rest, v, &format!("{path}.{k}")),
                })
            }
            _ => refused(),
        })
        .collect();
    if reasons.iter().any(Option::is_none) {
        None
    } else {
        reasons.into_iter().flatten().next()
    }
}

/// Whether `a` is below `b`, two JSON numbers compared exactly where both are integers.
fn below(a: &serde_json::Number, b: &serde_json::Number) -> bool {
    let whole = |n: &serde_json::Number| n.as_i64().map(i128::from).or_else(|| n.as_u64().map(i128::from));
    match (whole(a), whole(b)) {
        (Some(a), Some(b)) => a < b,
        _ => a.as_f64().unwrap_or(f64::NAN) < b.as_f64().unwrap_or(f64::NAN),
    }
}

/// Whether a text matches a schema's `pattern`, an ECMAScript expression, which matches anywhere
/// unless anchored; one the regex crate can't read holds every text.
fn matches_pattern(pattern: &str, text: &str) -> bool {
    static SEEN: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, Option<regex::Regex>>>> = std::sync::LazyLock::new(Default::default);
    let mut seen = SEEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    seen.entry(pattern.to_string()).or_insert_with(|| regex::Regex::new(pattern).ok()).as_ref().is_none_or(|re| re.is_match(text))
}

// ---------------------------------------------------------------------------------------------
// SQLite
// ---------------------------------------------------------------------------------------------

/// The key an AUTOINCREMENT table is seeded up to: far above any other value, and far enough
/// below the largest integer that every keyless INSERT after it finds a rowid.
const AUTOINCREMENT_TOP: i64 = 1 << 62;

/// One table of a SQLite database, as the seeding fills it.
struct SqliteTable {
    name: String,
    /// The visible columns, by name and declared type.
    columns: Vec<(String, String)>,
    /// The column that is an AUTOINCREMENT key, which never takes the largest integer: the next
    /// INSERT without a key would find the table full.
    autoincrement: Option<usize>,
    rows: Rows,
}

/// How a table takes its rows.
#[derive(Debug, PartialEq)]
enum Rows {
    Inserted,
    /// An external-content FTS table: its index is rebuilt from the content table named here, and
    /// a row inserted into it would be an index entry for a row that is not there.
    Rebuilt(String),
    /// A contentless FTS table, which keeps no rows to read back: it is left empty.
    Left,
}

/// The `content` option of an FTS3, FTS4 or FTS5 table's declaration: the content table of an
/// external-content table, an empty name for a contentless one, and `None` for a table that
/// keeps its own rows, or is no FTS table.
fn fts_content(sql: &str) -> Option<String> {
    let lower = sql.to_ascii_lowercase();
    let using = lower.match_indices("using").map(|(at, _)| at).find(|at| lower[..*at].ends_with(char::is_whitespace) && lower[at + 5..].starts_with(char::is_whitespace))?;
    let module = lower[using + 5..].trim_start();
    if !["fts3", "fts4", "fts5"].iter().any(|m| module.starts_with(m)) {
        return None;
    }
    let open = using + lower[using..].find('(')?;
    let close = lower.rfind(')').filter(|close| *close > open)?;
    // The arguments, split at the commas outside quotes.
    let mut arguments = vec![String::new()];
    let mut quote: Option<char> = None;
    for c in sql[open + 1..close].chars() {
        match quote {
            Some(q) if c == q => quote = None,
            None if matches!(c, '\'' | '"' | '`') => quote = Some(c),
            None if c == '[' => quote = Some(']'),
            None if c == ',' => {
                arguments.push(String::new());
                continue;
            }
            _ => {}
        }
        arguments.last_mut().expect("one argument at least").push(c);
    }
    arguments.iter().find_map(|argument| {
        let (key, value) = argument.split_once('=')?;
        if !key.trim().eq_ignore_ascii_case("content") {
            return None;
        }
        let value = value.trim();
        let bare = ["''", "\"\"", "``", "[]"].iter().find_map(|q| value.strip_prefix(&q[..1]).and_then(|v| v.strip_suffix(&q[1..]))).unwrap_or(value);
        Some(bare.to_string())
    })
}

/// A SQLite connection as the seeding uses one: rusqlite's, or libSQL's engine for a libSQL case
/// ([`crate::libsql`]), with rusqlite's values and errors.
pub trait SqliteDb {
    /// Runs every statement of `sql`.
    fn run_batch(&self, sql: &str) -> Result<(), rusqlite::Error>;
    /// Runs one statement with its parameters bound in order: the rows it changed.
    fn run(&self, sql: &str, values: &[rusqlite::types::Value]) -> Result<usize, rusqlite::Error>;
    /// Runs one statement with its parameters bound in order, each row handed to `each` as it comes.
    fn each_row(&self, sql: &str, values: &[rusqlite::types::Value], each: &mut dyn FnMut(&[rusqlite::types::Value])) -> Result<(), rusqlite::Error>;
    /// The names a statement's columns run under; `None` where it does not prepare.
    fn column_names(&self, sql: &str) -> Option<Vec<String>>;
    fn in_autocommit(&self) -> bool;
    /// Interrupts every run once `at` has passed; `None` lifts it.
    fn set_deadline(&self, at: Option<Instant>);
    /// Records in [`WRITTEN`] each table a row is written to, by a foreign key's action or a trigger
    /// too. libSQL's engine, whose shim exports no such hook, records none.
    fn record_writes(&self) {}
}

impl SqliteDb for rusqlite::Connection {
    fn run_batch(&self, sql: &str) -> Result<(), rusqlite::Error> {
        self.execute_batch(sql)
    }

    fn run(&self, sql: &str, values: &[rusqlite::types::Value]) -> Result<usize, rusqlite::Error> {
        self.execute(sql, rusqlite::params_from_iter(values.iter()))
    }

    fn each_row(&self, sql: &str, values: &[rusqlite::types::Value], each: &mut dyn FnMut(&[rusqlite::types::Value])) -> Result<(), rusqlite::Error> {
        let mut stmt = self.prepare(sql)?;
        let width = stmt.column_count();
        let mut rows = stmt.query(rusqlite::params_from_iter(values.iter()))?;
        while let Some(row) = rows.next()? {
            let row: Vec<rusqlite::types::Value> = (0..width).map(|i| row.get(i)).collect::<Result<_, _>>()?;
            each(&row);
        }
        Ok(())
    }

    fn column_names(&self, sql: &str) -> Option<Vec<String>> {
        Some(self.prepare(sql).ok()?.column_names().into_iter().map(String::from).collect())
    }

    fn in_autocommit(&self) -> bool {
        self.is_autocommit()
    }

    // rusqlite's own progress handler takes the connection as `&mut`, and a run holds it shared,
    // so the deadline is SQLite's handler itself, reading the thread's deadline as libSQL's does.
    fn set_deadline(&self, at: Option<Instant>) {
        DEADLINE.with(|deadline| deadline.set(at));
        unsafe { rusqlite::ffi::sqlite3_progress_handler(self.handle(), if at.is_some() { 1000 } else { 0 }, at.map(|_| past_deadline as unsafe extern "C" fn(*mut std::ffi::c_void) -> std::ffi::c_int), std::ptr::null_mut()) };
    }

    fn record_writes(&self) {
        unsafe { rusqlite::ffi::sqlite3_update_hook(self.handle(), Some(row_written), std::ptr::null_mut()) };
    }
}

thread_local! {
    /// When the run on this thread's SQLite connection is interrupted ([`SqliteDb::set_deadline`]).
    static DEADLINE: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    /// The tables this thread's SQLite connection wrote rows of, as the schema spells them
    /// ([`SqliteDb::record_writes`]).
    static WRITTEN: std::cell::RefCell<BTreeSet<String>> = const { std::cell::RefCell::new(BTreeSet::new()) };
}

/// SQLite's update hook, called for each row written, but one of a WITHOUT ROWID table and those a
/// REPLACE or a DELETE with no WHERE deletes.
unsafe extern "C" fn row_written(_: *mut std::ffi::c_void, _: std::ffi::c_int, _: *const std::ffi::c_char, table: *const std::ffi::c_char, _: i64) {
    let table = unsafe { std::ffi::CStr::from_ptr(table) }.to_string_lossy();
    WRITTEN.with_borrow_mut(|written| written.contains(&*table) || written.insert(table.into_owned()));
}

/// SQLite's progress handler: nonzero, which interrupts the run, once the thread's deadline passed.
unsafe extern "C" fn past_deadline(_: *mut std::ffi::c_void) -> std::ffi::c_int {
    DEADLINE.with(|deadline| deadline.get().is_some_and(|at| Instant::now() >= at)) as std::ffi::c_int
}

/// The rows of a statement that takes no parameters, or its error as text.
fn sqlite_rows<D: SqliteDb + ?Sized>(db: &D, sql: &str) -> Result<Vec<Vec<rusqlite::types::Value>>, String> {
    let mut rows = Vec::new();
    db.each_row(sql, &[], &mut |row| rows.push(row.to_vec())).map_err(|e| e.to_string())?;
    Ok(rows)
}

fn value_text(v: &rusqlite::types::Value) -> String {
    match v {
        rusqlite::types::Value::Text(t) => t.clone(),
        rusqlite::types::Value::Integer(n) => n.to_string(),
        rusqlite::types::Value::Real(f) => f.to_string(),
        _ => String::new(),
    }
}

/// The tables the seeding fills, in the order they were created: no shadow table of a virtual
/// table, whose rows are the virtual table's to write, and none of the tables libSQL keeps a vector
/// index in, which are its own.
fn sqlite_tables<D: SqliteDb + ?Sized>(db: &D) -> Result<Vec<SqliteTable>, String> {
    let listed: Vec<(String, String, String)> = sqlite_rows(
        db,
        "select l.name, l.type, coalesce(s.sql, '') from pragma_table_list l left join sqlite_schema s on s.type = 'table' and s.name = l.name \
         where l.schema = 'main' and l.type in ('table', 'virtual') and l.name not like 'sqlite\\_%' escape '\\' order by s.rowid",
    )?
    .iter()
    .map(|r| (value_text(&r[0]), value_text(&r[1]), value_text(&r[2])))
    .collect();
    // libSQL's list of its vector indexes, each kept in a table named after it; none on SQLite.
    let vector_tables: HashSet<String> = sqlite_rows(db, "select name || '_shadow' from libsql_vector_meta_shadow").unwrap_or_default().iter().map(|r| value_text(&r[0]).to_ascii_lowercase()).chain(["libsql_vector_meta_shadow".to_string()]).collect();
    let mut out = Vec::new();
    for (name, kind, sql) in listed.into_iter().filter(|(name, _, _)| !vector_tables.contains(&name.to_ascii_lowercase())) {
        let columns: Vec<(String, String, bool, i64)> = sqlite_rows(db, &format!("select name, type, hidden, pk from pragma_table_xinfo('{}')", name.replace('\'', "''")))?
            .iter()
            .map(|r| (value_text(&r[0]), value_text(&r[1]), r[2] != rusqlite::types::Value::Integer(0), if let rusqlite::types::Value::Integer(pk) = r[3] { pk } else { 0 }))
            .collect();
        let columns: Vec<(String, String, i64)> = columns.into_iter().filter(|(_, _, hidden, _)| !hidden).map(|(n, t, _, pk)| (n, t, pk)).collect();
        if columns.is_empty() {
            continue;
        }
        let autoincrement = if kind == "table" && sql.to_ascii_lowercase().contains("autoincrement") { columns.iter().position(|(_, _, pk)| *pk > 0) } else { None };
        let rows = match fts_content(&sql).filter(|_| kind == "virtual") {
            Some(content) if content.is_empty() => Rows::Left,
            Some(content) => Rows::Rebuilt(content),
            None => Rows::Inserted,
        };
        out.push(SqliteTable { name, columns: columns.into_iter().map(|(n, t, _)| (n, t)).collect(), autoincrement, rows });
    }
    Ok(out)
}

/// Run `run` with the connection interrupted once `ms` have passed.
pub(crate) fn with_deadline<D: SqliteDb + ?Sized, T>(db: &D, ms: u64, run: impl FnOnce() -> T) -> T {
    db.set_deadline(Some(Instant::now() + Duration::from_millis(ms)));
    let out = run();
    db.set_deadline(None);
    out
}

/// Whether SQLite refused a run with a NOT NULL or a CHECK constraint, which a NULL bound to a
/// parameter may cause; any other error is no such refusal.
fn sqlite_refuses_null(e: &rusqlite::Error) -> bool {
    let text = e.to_string();
    matches!(e, rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::ConstraintViolation) && (text.contains("NOT NULL constraint failed") || text.contains("CHECK constraint failed"))
}

fn interrupted(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::OperationInterrupted)
}

/// The SQLite half of the same check, each state in one transaction that is rolled back. Foreign
/// keys are off, as they are by default, so a row may reference nothing and an outer join extends
/// it with NULLs. A pool per declared type, by SQLite's affinity rules; a statement runs once per
/// assignment of its parameters, each bound as a value. SQLite itself rolls the whole transaction
/// back on some errors (SQLITE_FULL on an INSERT of one row, an interrupted write): the state is
/// then seeded again, so the runs after it see the same rows. A reference run is given `awaited`,
/// the rows of the run it is compared with that show a problem, and says which it returned again
/// in the same place, holding to the analysis ([`Report::answered`]).
pub fn check_sqlite<D: SqliteDb + ?Sized>(db: &D, statements: &[(String, String, Value)], timeout_ms: u64, awaited: &[Shown]) -> Result<Report, String> {
    let mut problems = Vec::new();
    let mut shown_by = Vec::new();
    // How many of the rows that show each problem have not been returned again.
    let mut owed: BTreeMap<&String, usize> = BTreeMap::new();
    for s in awaited {
        *owed.entry(&s.problem).or_default() += 1;
    }
    let mut notes = Vec::new();
    let mut tallies: Vec<Tally> = statements.iter().map(|_| Tally::default()).collect();
    let tables = sqlite_tables(db)?;
    // A vector libSQL reads from its text, of each size a vector column of the schema has, for a
    // text parameter, which a vector function takes (`vector(:q)`).
    let mut sizes: Vec<usize> = tables.iter().flat_map(|t| &t.columns).filter_map(|(_, declared)| vector_type(&declared.to_ascii_lowercase()).map(|(_, size)| size)).collect();
    sizes.sort();
    sizes.dedup();
    let vector_texts: Vec<rusqlite::types::Value> = sizes.iter().flat_map(|n| ["1", "0"].map(|v| rusqlite::types::Value::Text(format!("[{}]", vec![v; *n].join(","))))).collect();
    // A driver's row holds each value under the name the statement it ran gives it, which is the key the type must declare.
    for (file, sql, analysis) in statements {
        if let Some(named) = db.column_names(analysis["rewritten"]["sql"].as_str().unwrap_or(sql)) {
            let declared: Vec<&str> = analysis["columns"].as_array().into_iter().flatten().map(|c| c["name"].as_str().unwrap_or("?")).collect();
            // A statement the analysis refused is no module's, whatever columns it lists.
            let refused = analysis["diagnostics"].as_array().is_some_and(|d| !d.is_empty());
            if !refused && !declared.is_empty() && named.iter().map(String::as_str).ne(declared.iter().copied()) {
                problems.push(format!("{file}: columns are declared {declared:?} and run as {named:?}"));
            }
        }
    }
    for ((_, _, analysis), tally) in statements.iter().zip(tallies.iter_mut()) {
        tally.refused = unwritten(analysis);
    }
    db.record_writes();
    for scenario in SCENARIOS {
        let mut refused = HashSet::new();
        let seeded = begin_seeded(db, &tables, scenario, timeout_ms, &mut refused)?;
        notes.push(format!("seeded with {}: {seeded}", scenario.name()));
        let mut again = 0;
        let outcome = (|| -> Result<(), String> {
            for ((file, sql, analysis), tally) in statements.iter().zip(tallies.iter_mut()) {
                if tally.refused.is_some() {
                    continue;
                }
                let text = analysis["rewritten"]["sql"].as_str().unwrap_or(sql).to_string();
                let params = analysis["params"].as_array().cloned().unwrap_or_default();
                let order: Vec<String> = analysis["rewritten"]["order"].as_array().map(|o| o.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
                // A parameter's pool ends with a value no seeded row holds, one of its own, so a
                // write of a new unique key runs at all, as on Postgres.
                let pools: Vec<Vec<rusqlite::types::Value>> = params
                    .iter()
                    .enumerate()
                    .map(|(i, p)| {
                        let nullable = p["nullable"].as_bool().unwrap_or(false);
                        if let Some(listed) = listed_strings(&p["type"]) {
                            return nullable.then_some(rusqlite::types::Value::Null).into_iter().chain(listed.into_iter().map(rusqlite::types::Value::Text)).collect();
                        }
                        let declared = sqlite_declared(&p["type"]);
                        let declared = declared.as_str();
                        let mut values = sqlite_pool(declared, Scenario::Edges, false);
                        if let Some(row) = json_sample(p) {
                            values.insert(0, rusqlite::types::Value::Text(row));
                        }
                        if declared == "text" {
                            values.extend(vector_texts.iter().cloned());
                        }
                        if !nullable {
                            values.retain(|v| *v != rusqlite::types::Value::Null);
                        }
                        values.push(sqlite_fresh(declared, 900_000 + i));
                        values
                    })
                    .collect();
                let cardinality = analysis["cardinality"].as_str().unwrap_or("many");
                let columns = analysis["columns"].as_array().cloned().unwrap_or_default();
                // Each `?` is the n-th name of `order`, and the value is that parameter's.
                let bind = |values: &[rusqlite::types::Value]| -> Vec<rusqlite::types::Value> {
                    order.iter().map(|name| params.iter().position(|p| p["name"].as_str() == Some(name)).and_then(|i| values.get(i).cloned()).unwrap_or(rusqlite::types::Value::Null)).collect()
                };
                let runs = if scenario == Scenario::Empty { vec![first_values(&pools, &rusqlite::types::Value::Null)] } else { assignments(&pools, &rusqlite::types::Value::Null) };
                let from = tally.timed_out;
                for (run, values) in runs.into_iter().enumerate() {
                    if scenario != Scenario::Empty && tally.skips_seeded(from) {
                        break;
                    }
                    let bound = bind(&values);
                    let shown = format!("{}{}", bound.iter().map(|v| format!("{v:?}")).collect::<Vec<_>>().join(", "), scenario.shown());
                    db.run_batch("SAVEPOINT q").map_err(|e| e.to_string())?;
                    // The rows are checked as they come, so a statement that returns rows without
                    // end holds none of them. A row returned before an error or the timeout was
                    // returned all the same, and a value in it that contradicts a type is reported.
                    let mut found = Vec::new();
                    let mut first: BTreeMap<String, (usize, Vec<rusqlite::types::Value>)> = BTreeMap::new();
                    let mut nth = 0;
                    // The rows awaited of this run, in its order, so that each row it returns is
                    // held to the next one alone.
                    let mut due: Vec<&Shown> = awaited.iter().filter(|s| s.file == *file && s.scenario == scenario && s.run == run).collect();
                    due.sort_by_key(|s| s.row);
                    let mut due = due.into_iter().peekable();
                    // SQLite refuses every write of a statement called read-only.
                    if read_only(analysis) {
                        db.run_batch("PRAGMA query_only = on").map_err(|e| e.to_string())?;
                    }
                    WRITTEN.take();
                    let (returned, outcome) = run_sqlite_statement(db, &text, &bound, timeout_ms, |row| {
                        for (i, col) in columns.iter().enumerate() {
                            let name = col["name"].as_str().unwrap_or("?");
                            match row.get(i) {
                                Some(rusqlite::types::Value::Null) if !col["nullable"].as_bool().unwrap_or(false) => {
                                    found.push(format!("{file}: column {name} typed non-null is NULL with ({shown})"));
                                }
                                // A truth value SQLite computes is 1 or 0; a column declared
                                // BOOLEAN holds what was stored, which the run time refuses unless
                                // it is one of them.
                                Some(value) if col["type"]["kind"] == "boolean" && !matches!(value, rusqlite::types::Value::Null | rusqlite::types::Value::Integer(0 | 1)) => {
                                    found.push(format!("{file}: column {name} typed bool holds {value:?} with ({shown})"));
                                }
                                // A column declared 64 bits wide, and what passes one through,
                                // is a BigInt to the run time, which only an INTEGER is.
                                Some(value) if col["type"]["kind"] == "integer" && col["type"]["label"] == "BIGINT" && !matches!(value, rusqlite::types::Value::Null | rusqlite::types::Value::Integer(_)) => {
                                    found.push(format!("{file}: column {name} typed int8 holds {value:?} with ({shown})"));
                                }
                                // A column typed real is read as a REAL: an INTEGER there past 2^53
                                // comes back rounded from a driver that reads numbers, with no
                                // error, and Rust's f64 refuses one.
                                Some(rusqlite::types::Value::Integer(i)) if col["type"]["kind"] == "float" => {
                                    found.push(format!("{file}: column {name} typed real holds the INTEGER {i} with ({shown})"));
                                }
                                // And a column typed integer as an INTEGER, but for what SQLite's
                                // integer arithmetic answers past 64 bits, a REAL of at least
                                // 2^63, which the type leaves out as Postgres's overflow error is.
                                // An INTEGER column outside a STRICT table, which keeps a REAL, is
                                // typed as what it holds.
                                Some(rusqlite::types::Value::Real(f)) if col["type"]["kind"] == "integer" && f.abs() < 9.223372036854775808e18 => {
                                    found.push(format!("{file}: column {name} typed integer holds the REAL {f} with ({shown})"));
                                }
                                // JSON a constructor built is text that parses as that JSON,
                                // each value of the type the engine gave it.
                                Some(value) if is_built(&col["type"]) && *value != rusqlite::types::Value::Null => {
                                    if let Some(why) = built_contradiction(&col["type"], value) {
                                        found.push(format!("{file}: column {name} {why} with ({shown})"));
                                    }
                                }
                                // Integer arithmetic past 64 bits, which SQLite returns as a REAL,
                                // is a limit the docs name, held to no integer's width.
                                Some(rusqlite::types::Value::Real(f)) if col["type"]["kind"] == "integer" && f.abs() >= 9.223372036854775808e18 => {}
                                // A number a literal or a list of literals types, as its text.
                                Some(value @ (rusqlite::types::Value::Integer(_) | rusqlite::types::Value::Real(_))) => {
                                    let number = match value {
                                        rusqlite::types::Value::Integer(n) => n.to_string(),
                                        rusqlite::types::Value::Real(f) => f.to_string(),
                                        _ => unreachable!(),
                                    };
                                    let why = serde_json::from_value::<Type>(col["type"].clone()).ok().and_then(|ty| match &ty.kind {
                                        Kind::Enum(e) | Kind::Literal(e) if matches!(e.ty.kind, Kind::String(_)) => Some(format!("typed as one of {:?} holds the number {number}", e.texts().collect::<Vec<_>>())),
                                        _ => literal_contradiction(&ty, &number).or_else(|| fact_contradiction(&ty, &number)),
                                    });
                                    if let Some(why) = why {
                                        found.push(format!("{file}: column {name} {why} with ({shown})"));
                                    }
                                }
                                Some(rusqlite::types::Value::Text(text)) => {
                                    if let Some(why) = contradiction(&col["type"], text, col["nullable"].as_bool().unwrap_or(false), ',') {
                                        found.push(format!("{file}: column {name} {why} with ({shown})"));
                                    }
                                }
                                Some(rusqlite::types::Value::Blob(bytes)) if !admits_bytes(&col["type"]) => {
                                    found.push(format!("{file}: column {name} typed {} returned a BLOB of {} bytes with ({shown})", col["type"], bytes.len()));
                                }
                                _ => {}
                            }
                        }
                        while let Some(s) = due.next_if(|s| s.row == nth) {
                            if found.is_empty() && s.again(row) {
                                owed.entry(&s.problem).and_modify(|rows| *rows -= 1);
                            }
                        }
                        for problem in found.drain(..) {
                            first.entry(problem).or_insert_with(|| (nth, row.to_vec()));
                        }
                        nth += 1;
                    });
                    for (problem, (row, values)) in first {
                        found.push(problem.clone());
                        shown_by.push(Shown { problem, file: file.clone(), scenario, run, row, values });
                    }
                    // Where the capabilities name every table, a run writes only those they say it does.
                    if let Some(named) = analysis["capabilities"]["tables"].as_object() {
                        for table in WRITTEN.take() {
                            let access = named.get(&table).and_then(Value::as_str);
                            if access != Some("write") {
                                found.push(format!("{file}: capabilities say {} of {table}, and the run wrote its rows with ({shown})", access.unwrap_or("nothing")));
                            }
                        }
                    }
                    if read_only(analysis) {
                        db.run_batch("PRAGMA query_only = off").map_err(|e| e.to_string())?;
                        if let Err(e) = &outcome {
                            if e.sqlite_error_code() == Some(rusqlite::ErrorCode::ReadOnly) {
                                found.push(not_read_only(file, &e.to_string(), &shown));
                                tally.held = true;
                            }
                        }
                    }
                    if db.in_autocommit() {
                        // The error ended the transaction, and the seeded rows went with it.
                        begin_seeded(db, &tables, scenario, timeout_ms, &mut refused)?;
                        again += 1;
                    } else {
                        db.run_batch("ROLLBACK TO q; RELEASE q").map_err(|e| e.to_string())?;
                    }
                    found.sort();
                    found.dedup();
                    problems.extend(found);
                    match outcome {
                        Ok(()) => {
                            tally.ran += 1;
                            tally.held |= read_only(analysis);
                            tally.ran_empty += usize::from(scenario == Scenario::Empty);
                            if beyond(cardinality, returned) {
                                problems.push(format!("{file}: proven {cardinality}, returned {returned} rows with ({shown})"));
                            }
                        }
                        Err(e) => {
                            // A run the timeout stopped says nothing of the statement, sound or not.
                            if interrupted(&e) {
                                tally.timed_out += 1;
                            } else {
                                tally.fail(e.to_string());
                            }
                            if let rusqlite::Error::SqliteFailure(failure, message) = &e {
                                let message = message.clone().unwrap_or_default();
                                if let Some(why) = crate::errors::sqlite_contradiction(&analysis["errors"], failure.extended_code, &message) {
                                    problems.push(format!("{file}: {why} with ({shown})"));
                                }
                            }
                            // A run that failed may have returned fewer rows than it would have, never more.
                            if beyond(cardinality, returned) && (cardinality != "one" || returned > 1) {
                                problems.push(format!("{file}: proven {cardinality}, returned {returned} rows before it failed with ({shown})"));
                            }
                            // A NULL the engine let a parameter take, which SQLite refuses with a
                            // NOT NULL or a CHECK constraint, is a parameter typed nullable that
                            // may not be null. The NULLs are blamed by the runs with values in
                            // their place, as on Postgres ([`Fill`]); then each that is refused
                            // alone, the others given those values, is named.
                            if sqlite_refuses_null(&e) {
                                use rusqlite::types::Value::Null;
                                let nulls: Vec<usize> = (0..params.len()).filter(|&i| values.get(i) == Some(&Null) && params[i]["nullable"].as_bool().unwrap_or(false) && pools.get(i).is_some_and(|pool| pool.iter().any(|v| *v != Null))).collect();
                                let widest = nulls.iter().map(|&i| pools[i].iter().filter(|v| **v != Null).count()).max().unwrap_or(0);
                                // Every NULL but `keep`'s given the k-th value of its pool; past the
                                // widest pool, every parameter its pool's last value.
                                let filled = |keep: Option<usize>, k: usize| -> Vec<rusqlite::types::Value> {
                                    let mut other = values.clone();
                                    for i in 0..other.len() {
                                        let pool: Vec<&rusqlite::types::Value> = pools.get(i).map(|p| p.iter().filter(|v| **v != Null).collect()).unwrap_or_default();
                                        if Some(i) == keep || pool.is_empty() || (k < widest && !nulls.contains(&i)) {
                                            continue;
                                        }
                                        other[i] = if k < widest { pool[k % pool.len()].clone() } else { pool[pool.len() - 1].clone() };
                                    }
                                    other
                                };
                                // How a try went ([`Fill`]), and its refusal of a NULL: SQLite names
                                // the column or the constraint in the message.
                                let before = e.to_string();
                                // A try the timeout stopped says nothing, and leaves the statement
                                // not run whole ([`Report::ran_whole`]).
                                let stopped = std::cell::Cell::new(false);
                                let mut probe = |values: Vec<rusqlite::types::Value>| -> Result<(Fill, Option<String>), String> {
                                    db.run_batch("SAVEPOINT q").map_err(|e| e.to_string())?;
                                    let (_, outcome) = run_sqlite_statement(db, &text, &bind(&values), timeout_ms, |_| {});
                                    // Read before the rollback, which writes no row.
                                    let wrote = outcome.is_ok() && sqlite_rows(db, "SELECT changes()").ok().and_then(|rows| rows.first().and_then(|r| r.first()).cloned()).is_some_and(|n| matches!(n, rusqlite::types::Value::Integer(n) if n > 0));
                                    if db.in_autocommit() {
                                        begin_seeded(db, &tables, scenario, timeout_ms, &mut refused)?;
                                        again += 1;
                                    } else {
                                        db.run_batch("ROLLBACK TO q; RELEASE q").map_err(|e| e.to_string())?;
                                    }
                                    Ok(match outcome {
                                        Err(f) if interrupted(&f) => {
                                            stopped.set(true);
                                            (Fill::Nothing, None)
                                        }
                                        Ok(()) if wrote => (Fill::Wrote, None),
                                        Err(f) if sqlite_refuses_null(&f) && f.to_string() == before => (Fill::Refused, Some(f.to_string())),
                                        Err(f) if sqlite_refuses_null(&f) => (Fill::Nothing, Some(f.to_string())),
                                        _ => (Fill::Nothing, None),
                                    })
                                };
                                let mut fills = Vec::new();
                                for k in 0..=widest {
                                    if nulls.is_empty() || k == widest && !try_fresh(&fills) {
                                        break;
                                    }
                                    if k == widest {
                                        let mut control = filled(None, k);
                                        for &i in &nulls {
                                            control[i] = values[i].clone();
                                        }
                                        if probe(control)?.0 != Fill::Refused {
                                            break;
                                        }
                                    }
                                    let (fill, _) = probe(filled(None, k))?;
                                    fills.push(fill);
                                    if fill == Fill::Refused {
                                        break;
                                    }
                                }
                                let ran = blamed_values(&fills);
                                if let Some(k) = ran {
                                    for &i in &nulls {
                                        let why = if nulls.len() == 1 { Some(e.to_string()) } else { probe(filled(Some(i), k))?.1 };
                                        if let Some(why) = why {
                                            problems.push(format!("{file}: parameter {} typed nullable, and the database refuses its NULL: {why} with ({shown})", params[i]["name"].as_str().unwrap_or("?")));
                                        }
                                    }
                                }
                                if stopped.get() {
                                    tally.timed_out += 1;
                                }
                            }
                        }
                    }
                }
            }
            Ok(())
        })();
        if !db.in_autocommit() {
            db.run_batch("ROLLBACK").map_err(|e| e.to_string())?;
        }
        outcome?;
        if again > 0 {
            notes.push(format!("seeded again {again} time(s) with {}: a statement's error ended the transaction", scenario.name()));
        }
    }
    let answered = owed.into_iter().filter(|(_, rows)| *rows == 0).map(|(problem, _)| problem.clone()).collect();
    Ok(Report { shown: shown_by, answered, ..report(statements, &tallies, timeout_ms, problems, notes) })
}

/// Whether a SQLite value's type admits a BLOB: bytes, a type not known, or a union with either.
fn admits_bytes(ty: &Value) -> bool {
    match ty["kind"].as_str() {
        Some("bytes" | "unknown") | None => true,
        Some("union") => ty["members"].as_array().is_some_and(|members| members.iter().any(admits_bytes)),
        _ => false,
    }
}

/// Whether a SQLite column's type is JSON the run time parses: a document a constructor built, or
/// JSON a CHECK holds to a schema.
fn is_built(ty: &Value) -> bool {
    ty["kind"] == "json_encoded" || (ty["kind"] == "json" && ty.get("schema").is_some())
}

/// The declared type a SQLite parameter's pool is laid out by: the affinity's name the engine's
/// type for it stands for.
fn sqlite_declared(ty: &Value) -> String {
    let Ok(ty) = serde_json::from_value::<Type>(ty.clone()) else { return String::new() };
    match (&ty.kind, ty.label.as_deref()) {
        (Kind::Integer(_), Some("BIGINT")) => "int8",
        (Kind::Integer(_), _) => "integer",
        (Kind::Float(_), _) => "real",
        (Kind::String(_), _) => "text",
        (Kind::Bytes(_), _) => "blob",
        (Kind::Boolean(_), _) => "bool",
        (Kind::Union(_), Some(name)) => return name.to_string(),
        _ => "",
    }
    .to_string()
}

/// Why a SQLite value typed as built JSON contradicts its type, if it does: it is no text, the
/// text is no JSON ([`document`]), or the JSON is not of its type, down to each value
/// ([`json_contradiction`]).
fn built_contradiction(ty: &Value, value: &rusqlite::types::Value) -> Option<String> {
    let ty: Type = serde_json::from_value(ty.clone()).ok()?;
    let rusqlite::types::Value::Text(text) = value else { return Some(format!("typed as built JSON holds {value:?}, which is no text")) };
    match document(text.as_bytes()) {
        Ok(json) => json_contradiction(&ty, &json?, "", Dialect::Sqlite),
        Err(why) => Some(format!("typed as built JSON holds {why}")),
    }
}

/// A JSON document a database wrote, as its bytes: an error naming them where they are no UTF-8
/// or no JSON, which every JSON writer's output must be (RFC 8259 §8.1), and none where it is JSON
/// whose numbers serde_json cannot hold, past a double's range (SQLite's infinity, `9.0e+999`,
/// and a Postgres `numeric` of 400 digits are JSON, which JSON.parse reads), which leaves the
/// document unchecked by its schema. SQLite's infinity is read as the largest double, which a
/// schema of numbers admits as it does the infinity.
pub(crate) fn document(bytes: &[u8]) -> Result<Option<Value>, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| format!("{:?}, which is no UTF-8 ({e})", String::from_utf8_lossy(bytes)))?;
    if let Err(e) = serde_json::from_str::<serde::de::IgnoredAny>(text) {
        return Err(format!("{text:?}, which is no JSON ({e})"));
    }
    Ok(serde_json::from_str::<Value>(text).or_else(|_| serde_json::from_str::<Value>(&text.replace("9.0e+999", "1.0e308"))).ok())
}


/// Run one statement under the timeout, each row handed to `each` as it comes: the rows it
/// returned, and its error if it failed.
fn run_sqlite_statement<D: SqliteDb + ?Sized>(db: &D, sql: &str, values: &[rusqlite::types::Value], timeout_ms: u64, mut each: impl FnMut(&[rusqlite::types::Value])) -> (usize, Result<(), rusqlite::Error>) {
    let mut returned = 0;
    let outcome = with_deadline(db, timeout_ms, || {
        db.each_row(sql, values, &mut |row| {
            returned += 1;
            each(row);
        })
    });
    (returned, outcome)
}

/// The edge values of a declared SQLite type in a state, NULL first, by the affinity SQLite gives
/// the name. The largest integer is in the edge state alone, and never in an AUTOINCREMENT key.
/// A column of a table that is not STRICT is seeded with its declared type's values alone: the
/// other kinds SQLite lets such a column hold are outside what its type promises.
fn sqlite_pool(declared: &str, scenario: Scenario, autoincrement: bool) -> Vec<rusqlite::types::Value> {
    use rusqlite::types::Value::{Blob, Integer, Null, Real, Text};
    let t = declared.to_ascii_lowercase();
    let text = || vec![Text("a".into()), Text("A".into()), Text(String::new()), Text("a ".into())];
    let edges = scenario == Scenario::Edges;
    let mut out = vec![Null];
    // A libSQL vector column, whose vector index takes a vector of its own type and size alone, or
    // NULL: a 32-bit one as its blob of little-endian floats or as its text, a 64-bit one as its
    // blob of doubles with the type's byte after them. Ones, zeros (no direction, so no cosine
    // distance), and at the edges infinities and NaNs.
    if let Some((bits, size)) = vector_type(&t) {
        let f32s = |v: f32| Blob((0..size).flat_map(|_| v.to_le_bytes()).collect());
        let f64s = |v: f64| Blob((0..size).flat_map(|_| v.to_le_bytes()).chain([2]).collect());
        let written = |v: &str| Text(format!("[{}]", vec![v; size].join(",")));
        match bits {
            32 => {
                out.extend([f32s(1.0), f32s(0.0), written("1"), written("-1.5")]);
                if edges {
                    out.extend([f32s(f32::INFINITY), f32s(f32::NAN)]);
                }
            }
            64 => {
                out.extend([f64s(1.0), f64s(0.0)]);
                if edges {
                    out.push(f64s(f64::INFINITY));
                }
            }
            _ => {}
        }
        return out;
    }
    if t.contains("int") {
        out.extend([Integer(1), Integer(2), Integer(0), Integer(-1)]);
        if edges {
            out.push(Integer(if autoincrement { AUTOINCREMENT_TOP } else { i64::MAX }));
        }
    } else if t.contains("char") || t.contains("clob") || t.contains("text") {
        out.extend(text());
    } else if t.contains("blob") {
        out.extend([Blob(vec![0]), Blob(Vec::new())]);
        // Blobs whose first byte is a JSONB header, which SQLite's JSON functions read as JSONB:
        // `true`, `{}`, and an INT whose text is a raw NUL, which is no JSON.
        if edges {
            out.extend([Blob(vec![0x01]), Blob(vec![0x0c]), Blob(vec![0x13, 0x00])]);
        }
    } else if t.contains("real") || t.contains("floa") || t.contains("doub") {
        out.extend([Real(1.5), Real(0.0), Real(-0.0), Real(0.1 + 0.2)]);
        // Past every integer, where a conversion to one saturates, and no further: SQLite answers
        // NULL for a NaN (a documented limit), which arithmetic makes of an infinity (`inf - inf`,
        // `inf * 0`), and a product of as many of these as a statement may multiply stays finite.
        if edges {
            out.push(Real(SQLITE_REAL_EDGE));
        }
    } else if t.is_empty() {
        out.extend([Integer(1), Text("a".into())]);
    } else {
        out.extend([Integer(1), Real(1.5), Text("1".into()), Text("x".into())]);
    }
    out
}

/// A libSQL vector type, as a column declares it (`F32_BLOB(3)`, `FLOAT64(3)`): its float's width,
/// 32 or 64, or 0 for the other widths, and its size.
fn vector_type(declared: &str) -> Option<(u32, usize)> {
    let (name, size) = declared.trim().split_once('(')?;
    let size = size.strip_suffix(')')?.trim().parse::<usize>().ok().filter(|n| *n > 0)?;
    let bits = match name.trim() {
        "f32_blob" | "float32" => 32,
        "f64_blob" | "float64" => 64,
        "f16_blob" | "float16" | "fb16_blob" | "floatb16" | "f8_blob" | "float8" | "f1bit_blob" | "float1bit" => 0,
        _ => return None,
    };
    Some((bits, size))
}

/// A value of a declared SQLite type no seeded row holds, the `n`th, by the affinity SQLite gives
/// the name.
fn sqlite_fresh(declared: &str, n: usize) -> rusqlite::types::Value {
    use rusqlite::types::Value::{Blob, Integer, Real, Text};
    let t = declared.to_ascii_lowercase();
    if t.contains("int") {
        Integer(n as i64)
    } else if t.contains("char") || t.contains("clob") || t.contains("text") || t.is_empty() {
        Text(format!("k{n}"))
    } else if t.contains("blob") {
        Blob(n.to_be_bytes().to_vec())
    } else if t.contains("real") || t.contains("floa") || t.contains("doub") {
        Real(n as f64 + 0.5)
    } else {
        Integer(n as i64)
    }
}

/// Open the transaction and seed it, or empty every table in it for the empty state. When SQLite
/// ends the transaction over a row's insert, the rows before it are gone too: the seeding starts
/// again, without that row.
fn begin_seeded<D: SqliteDb + ?Sized>(db: &D, tables: &[SqliteTable], scenario: Scenario, timeout_ms: u64, refused: &mut HashSet<(usize, usize)>) -> Result<String, String> {
    loop {
        db.run_batch("BEGIN").map_err(|e| e.to_string())?;
        if scenario == Scenario::Empty {
            return empty_sqlite(db, tables, timeout_ms);
        }
        if let Some(seeded) = seed_sqlite(db, tables, scenario, timeout_ms, refused)? {
            return Ok(seeded);
        }
    }
}

/// Delete every table's rows, inside the transaction the caller opened, twice for the rows a
/// trigger writes as others go; then rebuild an FTS table that indexes another table's rows from
/// them, and empty a contentless one's index. What the seeding's note says.
fn empty_sqlite<D: SqliteDb + ?Sized>(db: &D, tables: &[SqliteTable], timeout_ms: u64) -> Result<String, String> {
    let quoted = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
    let mut kept = Vec::new();
    for pass in 0..2 {
        for table in tables {
            let sql = match &table.rows {
                Rows::Inserted => format!("delete from {}", quoted(&table.name)),
                Rows::Rebuilt(_) if pass == 1 => format!("insert into {0} ({0}) values ('rebuild')", quoted(&table.name)),
                Rows::Left if pass == 1 => format!("insert into {0} ({0}) values ('delete-all')", quoted(&table.name)),
                _ => continue,
            };
            let outcome = with_deadline(db, timeout_ms.max(SEEDING_TIMEOUT_MS), || db.run_batch(&sql));
            if db.in_autocommit() {
                return Err(format!("emptying {} ended the transaction: {}", table.name, outcome.err().map(|e| e.to_string()).unwrap_or_default()));
            }
            if let (1, Err(e)) = (pass, outcome) {
                kept.push(format!("{} ({e})", table.name));
            }
        }
    }
    Ok(if kept.is_empty() { "every table empty".into() } else { format!("every table empty but {}", kept.join(", ")) })
}

/// Seed every table with a base row and one row per pool value of each column; a row that breaks
/// a unique key gets fresh values in the key's columns and is tried again. An FTS table that
/// indexes another table's rows is rebuilt from them once they are in. What each table got, or
/// `None` when a row's insert ended the transaction: the row is then in `refused`.
fn seed_sqlite<D: SqliteDb + ?Sized>(db: &D, tables: &[SqliteTable], scenario: Scenario, timeout_ms: u64, refused: &mut HashSet<(usize, usize)>) -> Result<Option<String>, String> {
    let quoted = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
    let mut out = Vec::new();
    let mut fresh = 0usize;
    for (t, table) in tables.iter().enumerate() {
        if table.rows != Rows::Inserted {
            continue;
        }
        let columns = &table.columns;
        let pools: Vec<Vec<rusqlite::types::Value>> = columns.iter().enumerate().map(|(i, (_, ty))| sqlite_pool(ty, scenario, table.autoincrement == Some(i))).collect();
        let base: Vec<rusqlite::types::Value> = pools.iter().map(|p| p.get(1).cloned().unwrap_or(rusqlite::types::Value::Null)).collect();
        let mut rows = vec![base.clone(), vec![rusqlite::types::Value::Null; columns.len()]];
        for (i, pool) in pools.iter().enumerate() {
            for v in pool {
                let mut row = base.clone();
                row[i] = v.clone();
                rows.push(row);
            }
        }
        let names: Vec<String> = columns.iter().map(|(n, _)| quoted(n)).collect();
        let marks: Vec<&str> = columns.iter().map(|_| "?").collect();
        let sql = format!("insert into {} ({}) values ({})", quoted(&table.name), names.join(", "), marks.join(", "));
        let mut inserted = 0;
        for (r, mut row) in rows.into_iter().enumerate() {
            if refused.contains(&(t, r)) {
                continue;
            }
            for _ in 0..4 {
                let outcome = with_deadline(db, timeout_ms.max(SEEDING_TIMEOUT_MS), || db.run(&sql, &row));
                if db.in_autocommit() {
                    refused.insert((t, r));
                    return Ok(None);
                }
                match outcome {
                    Ok(_) => {
                        inserted += 1;
                        break;
                    }
                    Err(rusqlite::Error::SqliteFailure(e, Some(message))) if e.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE || e.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_PRIMARYKEY => {
                        // "UNIQUE constraint failed: t.a, t.b"
                        let failed: Vec<String> = message.split(": ").nth(1).unwrap_or("").split(", ").filter_map(|c| c.split('.').nth(1).map(String::from)).collect();
                        let mut changed = false;
                        for column in failed {
                            if let Some(i) = columns.iter().position(|(n, _)| *n == column) {
                                fresh += 1;
                                // A value of the column's own type: a REAL key given text would hold
                                // what its type does not promise, outside a STRICT table.
                                row[i] = sqlite_fresh(&columns[i].1, 1000 + fresh);
                                changed = true;
                            }
                        }
                        if !changed {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        }
        let empty = inserted == 0 && sqlite_rows(db, &format!("select not exists (select 1 from {})", quoted(&table.name))).is_ok_and(|rows| rows.first().and_then(|r| r.first()) == Some(&rusqlite::types::Value::Integer(1)));
        out.push(format!("{} {inserted}{}", table.name, if empty { EMPTY } else { "" }));
    }
    for table in tables {
        match &table.rows {
            Rows::Inserted => {}
            Rows::Left => out.push(format!("{} left empty (contentless)", table.name)),
            Rows::Rebuilt(content) => {
                let outcome = with_deadline(db, timeout_ms.max(SEEDING_TIMEOUT_MS), || db.run_batch(&format!("insert into {0} ({0}) values ('rebuild')", quoted(&table.name))));
                if db.in_autocommit() {
                    return Err(format!("rebuilding {} from {content} ended the transaction: {}", table.name, outcome.err().map(|e| e.to_string()).unwrap_or_default()));
                }
                out.push(match outcome {
                    Ok(()) => format!("{} rebuilt from {content}", table.name),
                    Err(e) => format!("{} not rebuilt from {content} ({e})", table.name),
                });
            }
        }
    }
    Ok(Some(out.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::types::Value::{Integer, Real};
    use serde_json::json;

    #[test]
    fn a_postgis_geometry_is_held_against_the_shape_srid_and_coordinates_its_typmod_fixes() {
        // SRID=4326;POINT(1 2) as PostGIS prints it: the hex of its extended WKB.
        let point = "0101000020E6100000000000000000F03F0000000000000040";
        let typed = json!({ "kind": "geometry", "srid": 4326, "subtype": "point", "coordinates": "xy", "label": "public.geometry" });
        assert_eq!(contradiction(&typed, point, false, ','), None);
        let other = json!({ "kind": "geometry", "srid": 3857, "label": "public.geometry" });
        assert_eq!(contradiction(&other, point, false, ',').as_deref(), Some("typed with SRID 3857 holds a geometry of SRID 4326"));
        let solid = json!({ "kind": "geometry", "coordinates": "xyz", "label": "public.geometry" });
        assert_eq!(contradiction(&solid, point, false, ',').as_deref(), Some("typed Xyz holds a geometry of Xy coordinates"));
        // POINT(1 2) with no SRID, which PostGIS writes without the flag: SRID 0.
        assert_eq!(contradiction(&other, "0101000000000000000000F03F0000000000000040", false, ',').as_deref(), Some("typed with SRID 3857 holds a geometry of SRID 0"));
        // An empty CIRCULARSTRING, a curve: a geometry that claims no shape holds it, and a point's does not.
        let curve = "010800000000000000";
        assert_eq!(contradiction(&json!({ "kind": "geometry", "label": "public.geometry" }), curve, false, ','), None);
        assert_eq!(contradiction(&json!({ "kind": "geometry", "subtype": "point", "label": "public.geometry" }), curve, false, ',').as_deref(), Some("typed a Point holds a Circularstring"));
    }

    fn column(category: &str, base: &str) -> Column {
        Column { name: "c".into(), ty: base.into(), category: category.into(), kind: "b".into(), base: base.into(), is_array: false, delimiter: ",".into(), labels: Vec::new(), generated: false }
    }

    #[test]
    fn an_integer_is_held_to_its_width() {
        let integer = |ty: Value| serde_json::from_value::<Type>(ty).unwrap();
        let tiny = integer(json!({"kind": "integer", "bits": 8}));
        let unsigned = integer(json!({"kind": "integer", "bits": 8, "unsigned": true}));
        let huge = integer(json!({"kind": "integer", "bits": 128}));
        assert_eq!(fact_contradiction(&tiny, "-128"), None);
        assert_eq!(fact_contradiction(&tiny, "127"), None);
        assert_eq!(fact_contradiction(&tiny, "2026").as_deref(), Some("typed as a signed 8-bit integer holds 2026"));
        assert!(fact_contradiction(&tiny, "-129").is_some());
        assert_eq!(fact_contradiction(&unsigned, "255"), None);
        assert!(fact_contradiction(&unsigned, "256").is_some());
        assert!(fact_contradiction(&unsigned, "-1").is_some());
        assert_eq!(fact_contradiction(&huge, "-170141183460469231731687303715884105728"), None);
        assert!(fact_contradiction(&huge, "170141183460469231731687303715884105728").is_some());
    }

    #[test]
    fn a_blob_contradicts_a_type_that_admits_no_bytes() {
        let utf8 = json!({"kind": "string", "encoding": "UTF-8", "ill_formed": true});
        assert!(!admits_bytes(&utf8));
        assert!(!admits_bytes(&json!({"kind": "integer", "bits": 64})));
        assert!(admits_bytes(&json!({"kind": "bytes"})));
        assert!(admits_bytes(&json!({"kind": "unknown"})));
        assert!(admits_bytes(&json!({"kind": "union", "members": [utf8, {"kind": "bytes"}], "label": "TEXT"})));
    }

    /// The type of a document `value` was written into.
    fn written(value: Value) -> Value {
        json!({"kind": "json_encoded", "value": {"type": value}})
    }

    #[test]
    fn built_json_is_held_to_its_schema_down_to_each_value() {
        let text = |s: &str| rusqlite::types::Value::Text(s.into());
        let utf8 = json!({"kind": "string", "encoding": "UTF-8", "ill_formed": true});
        let ty = written(json!({"kind": "struct", "fields": [
            {"name": "id", "type": {"kind": "integer", "bits": 64}},
            {"name": "r", "type": {"kind": "float", "exponent_bits": 11, "mantissa_bits": 52, "infinity": true}, "nullable": true},
            {"name": "doc", "type": {"kind": "json"}, "nullable": true},
            {"name": "tags", "type": {"kind": "array", "element": {"type": utf8}}},
            {"name": "pair", "type": {"kind": "json", "schema": {"$schema": "https://json-schema.org/draft/2020-12/schema", "type": "array", "prefixItems": [{"type": "integer"}, {"type": "string"}], "items": false, "minItems": 2}}},
        ]}));
        assert_eq!(built_contradiction(&ty, &text(r#"{"id":1,"r":9.0e+999,"doc":null,"tags":["a"],"pair":[1,"a"]}"#)), None);
        assert_eq!(built_contradiction(&ty, &text(r#"{"id":1,"r":null,"doc":{"a":1},"tags":[],"pair":[1,"a"]}"#)), None);
        for (bad, why) in [
            (r#"{"id":1.5,"r":1,"doc":1,"tags":[],"pair":[1,"a"]}"#, "holds 1.5 at .id, typed int64"),
            (r#"{"id":"1","r":1,"doc":1,"tags":[],"pair":[1,"a"]}"#, "holds \"1\" at .id, typed int64"),
            (r#"{"r":1,"doc":1,"tags":[],"pair":[1,"a"]}"#, "has no key .id"),
            (r#"{"id":1,"r":1,"doc":1,"tags":[],"pair":[1,"a"],"x":1}"#, "has the key \"x\" at the top, which its type lacks"),
            (r#"{"id":null,"r":1,"doc":1,"tags":[],"pair":[1,"a"]}"#, "has a null at .id, typed non-null"),
            (r#"{"id":1,"r":1,"doc":1,"tags":[null],"pair":[1,"a"]}"#, "has a null at .tags[0], typed non-null"),
            (r#"{"id":1,"r":1,"doc":1,"tags":"[]","pair":[1,"a"]}"#, "holds \"[]\" at .tags, typed string[]"),
            (r#"{"id":1,"r":1,"doc":1,"tags":[],"pair":[1,2]}"#, "holds 2 at .pair[1], typed string"),
        ] {
            assert_eq!(built_contradiction(&ty, &text(bad)).as_deref(), Some(why), "{bad}");
        }
        assert!(built_contradiction(&ty, &text("[1]")).is_some_and(|why| why.starts_with("holds [1] at the top, typed {")));
        assert!(built_contradiction(&ty, &text("not json")).is_some_and(|why| why.contains("which is no JSON")));
        assert_eq!(built_contradiction(&ty, &Integer(1)).as_deref(), Some("typed as built JSON holds Integer(1), which is no text"));
        // A JSON value inside the document may be JSON's null only where it is nullable.
        let checked = json!({"$schema": "https://json-schema.org/draft/2020-12/schema", "type": "string"});
        let leaf = |nullable: bool| written(json!({"kind": "struct", "fields": [{"name": "k", "type": {"kind": "json", "schema": checked}, "nullable": nullable}]}));
        assert_eq!(built_contradiction(&leaf(true), &text(r#"{"k":null}"#)), None);
        assert_eq!(built_contradiction(&leaf(false), &text(r#"{"k":null}"#)).as_deref(), Some("has a null at .k, typed non-null"));
    }

    #[test]
    fn a_postgres_array_nests_as_deep_as_its_type_says() {
        let int4 = json!({"kind": "integer", "bits": 32, "label": "int4"});
        let flat = json!({"kind": "array", "label": "_int4", "element": {"nullable": true, "type": int4}});
        let rows = json!({"kind": "array", "label": "_int4", "element": {"type": {"kind": "array", "label": "_int4", "element": {"type": int4}}}});
        // An array holds at least the depth its type shows. A column's array is typed flat, and a
        // value of more dimensions is one `.run()` refuses, which the type does not claim.
        assert_eq!(contradiction(&flat, "{1,NULL}", false, ','), None);
        assert_eq!(contradiction(&flat, "{{1,2},{3,4}}", false, ','), None);
        assert_eq!(contradiction(&rows, "{{1,2},{3,4}}", false, ','), None);
        assert_eq!(contradiction(&rows, "{1,2}", false, ',').as_deref(), Some("typed with 2 dimensions holds 1"));
        assert_eq!(contradiction(&rows, "[0:1]={{1},{2}}", false, ','), None);
        // An empty array fits any depth, and a NULL is an element of the innermost level.
        assert_eq!(contradiction(&rows, "{}", false, ','), None);
        assert_eq!(contradiction(&rows, "{{1,NULL}}", false, ',').as_deref(), Some("typed with non-null elements holds a NULL element"));
        // An array of a domain over an array holds each whole, so a NULL there is an element of its own.
        let whole = json!({"kind": "array", "label": "public._ints", "element": {"type": flat}});
        assert_eq!(contradiction(&whole, r#"{"{1,NULL}","{{1},{2}}"}"#, false, ','), None);
        assert_eq!(contradiction(&whole, r#"{"{1}",NULL}"#, false, ',').as_deref(), Some("typed with non-null elements holds a NULL element"));
        // A vector is an array in the type but no braces in Postgres's text, so it adds no dimension.
        let float4 = json!({"kind": "float", "exponent_bits": 8, "mantissa_bits": 23});
        let vector = json!({"kind": "array", "label": "public.vector", "element": {"type": float4}});
        let vectors = json!({"kind": "array", "label": "public._vector", "element": {"type": {"kind": "array", "label": "public._vector", "element": {"type": vector}}}});
        assert_eq!(contradiction(&vectors, r#"{{"[1,2]"}}"#, false, ','), None);
        assert_eq!(contradiction(&vectors, r#"{"[1,2]"}"#, false, ',').as_deref(), Some("typed with 2 dimensions holds 1"));
    }

    #[test]
    fn a_postgres_document_is_of_the_kind_its_schema_says() {
        let int8 = json!({"kind": "integer", "bits": 64, "label": "int8"});
        let list = json!({"kind": "array", "element": {"type": int8}});
        let object = json!({"kind": "struct", "fields": [{"name": "ids", "type": list.clone()}]});
        assert_eq!(contradiction(&written(list.clone()), "[1, 2]", false, ','), None);
        assert_eq!(contradiction(&written(object.clone()), r#"{"ids": []}"#, false, ','), None);
        // `coalesce(jsonb_agg(…), '{}')` over no rows is `{}`, which no list admits.
        assert_eq!(contradiction(&written(list.clone()), "{}", false, ',').as_deref(), Some("holds {} at the top, typed int64[]"));
        assert_eq!(contradiction(&written(object.clone()), r#"{"ids": {}}"#, false, ',').as_deref(), Some("holds {} at .ids, typed int64[]"));
        // The JSON null at the top is the column's null to the run time: wrong only where the column is non-null.
        assert_eq!(contradiction(&written(object.clone()), "null", false, ',').as_deref(), Some("has a null at the top, typed non-null"));
        assert_eq!(contradiction(&written(object.clone()), "null", true, ','), None);
        // Every key is there, and a leaf is of the form Postgres writes its type in.
        assert_eq!(contradiction(&written(object), "{}", false, ',').as_deref(), Some("has no key .ids"));
        assert_eq!(contradiction(&written(list.clone()), r#"["1"]"#, false, ',').as_deref(), Some(r#"holds "1" at [0], typed int64"#));
        // A Postgres array is written with as many levels as its value has, which `.run()` refuses past its type's one.
        let ints = json!({"kind": "array", "label": "_int4", "element": {"type": {"kind": "integer", "bits": 32, "label": "int4"}}});
        assert_eq!(contradiction(&written(ints.clone()), "[[1, 2], [3, 4]]", false, ','), None);
        assert!(contradiction_written(&written(ints), "[[1, 2]]", false, ',', Dialect::Sqlserver).is_some());
        // Each document of an array of them is held to its own type.
        let many = json!({"kind": "array", "label": "_jsonb", "element": {"nullable": true, "type": written(list)}});
        assert_eq!(contradiction(&many, r#"{"[1, 2]",NULL}"#, false, ','), None);
        assert_eq!(contradiction(&many, r#"{"[\"1\"]"}"#, false, ',').as_deref(), Some(r#"holds "1" at [0], typed int64"#));
        // A leaf is held to what a column of its type holds.
        let holds = |ty: Value, text: &str| contradiction_written(&written(ty), text, false, ',', Dialect::Postgres);
        assert_eq!(holds(json!({"kind": "string", "size": {"max": 2}, "label": "varchar"}), r#""ab""#), None);
        assert!(holds(json!({"kind": "string", "size": {"max": 2}, "label": "varchar"}), r#""abc""#).is_some());
        assert!(holds(json!({"kind": "decimal", "precision": 4, "max_scale": 2, "label": "numeric"}), "12.345").is_some());
        assert!(holds(json!({"kind": "instant", "tick": "1", "label": "timestamptz"}), r#""2026-01-01T12:00:00.5+00:00""#).is_some());
        assert!(holds(json!({"kind": "array", "size": {"max": 1}, "element": {"type": int8}}), "[1, 2]").is_some());
        let spot = json!({"kind": "struct", "label": "public.spot", "fields": [{"name": "x", "type": int8}, {"name": "y", "type": int8}]});
        assert!(holds(spot.clone(), r#""(1,2)""#).is_some());
        assert_eq!(holds(json!({"kind": "struct", "label": "point", "fields": spot["fields"]}), r#""(1,2)""#), None);
        // A bit string is its text.
        let bits = json!({"kind": "array", "label": "bit", "element": {"type": {"kind": "boolean"}}});
        assert_eq!(contradiction(&written(bits.clone()), r#""101""#, false, ','), None);
        assert!(contradiction(&written(bits), "[true]", false, ',').is_some());
    }

    #[test]
    fn a_leaf_inside_a_document_is_of_the_form_its_database_writes_its_type_in() {
        let postgres = Dialect::Postgres;
        let holds = |ty: &Value, value: Value, dialect| json_contradiction(&serde_json::from_value(written(ty.clone())).unwrap(), &value, "", dialect).is_none();
        let int4 = json!({"kind": "integer", "bits": 32, "label": "int4"});
        assert!(holds(&int4, json!(1), postgres) && holds(&int4, json!(-2147483648), postgres));
        for bad in [json!(1.5), json!(1.0), json!("1"), json!(2147483648i64)] {
            assert!(!holds(&int4, bad.clone(), postgres), "{bad}");
        }
        assert!(holds(&json!({"kind": "integer", "bits": 32, "label": "oid"}), json!("1"), postgres));
        let cases: [(Value, &[&str], &[&str]); 7] = [
            (json!({"kind": "date", "infinity": true, "label": "date"}), &["2026-01-01", "0044-03-15 BC", "294276-12-31", "infinity", "-infinity"], &["2026-01-01T00:00:00", "2020-01-01T00:00:00-08:00", "26-01-01", "1/1/2026"]),
            (json!({"kind": "date", "label": "date"}), &["2026-01-01"], &["infinity"]),
            (json!({"kind": "datetime", "tick": "1/1000000", "infinity": true, "label": "timestamp"}), &["2026-01-01T12:00:00", "2026-01-01T12:00:00.5", "4714-11-24T00:00:00 BC", "-infinity"], &["2026-01-01 12:00:00", "2026-01-01T12:00:00+00:00", "2026-01-01"]),
            (json!({"kind": "instant", "tick": "1/1000000", "infinity": true, "label": "timestamptz"}), &["2025-12-31T22:30:00-08:00", "2026-01-01T12:00:00.123456+05:30", "1799-12-31T19:03:58-04:56:02", "0044-03-15T12:00:00-07:52:58 BC", "2026-07-08T12:59:00+168:59", "infinity"], &["2026-01-01T12:00:00", "2026-01-01T12:00:00Z", "2026-01-01T12:00:00+00", "2026-01-01T12:00:00+1000:00", "2026-01-01"]),
            (json!({"kind": "time", "tick": "1/1000000", "label": "time"}), &["12:00:00", "24:00:00", "12:00:00.25"], &["12:00:00+05:30", "12:00", "1 day"]),
            (json!({"kind": "time", "tick": "1/1000000", "offset": true, "label": "timetz"}), &["12:00:00+00", "12:00:00-08", "12:00:00.25+05:30", "12:00:00+05:30:15", "12:00:00-04:56:02"], &["12:00:00"]),
            (json!({"kind": "uuid", "label": "uuid"}), &["3f2b5c1e-8d4a-4b6f-9c2d-1e0f5a6b7c8d"], &["3F2B5C1E-8D4A-4B6F-9C2D-1E0F5A6B7C8D", "{3f2b5c1e-8d4a-4b6f-9c2d-1e0f5a6b7c8d}", "a"]),
        ];
        // SQL Server's `for json` writes a uniqueidentifier in upper case.
        let uuid = json!({"kind": "uuid", "label": "uniqueidentifier"});
        assert!(holds(&uuid, json!("3F2B5C1E-8D4A-4B6F-9C2D-1E0F5A6B7C8D"), Dialect::Sqlserver));
        assert!(!holds(&uuid, json!("3f2b5c1e-8d4a-4b6f-9c2d-1e0f5a6b7c8d"), Dialect::Sqlserver));
        for (t, good, bad) in cases {
            for text in good {
                assert!(holds(&t, json!(text), postgres), "{t} admits {text}");
            }
            for text in bad {
                assert!(!holds(&t, json!(text), postgres), "{t} refuses {text}");
            }
            assert!(!holds(&t, json!(1), postgres), "{t} refuses a number");
        }
    }

    #[test]
    fn a_key_refilled_after_a_unique_conflict_keeps_its_column_s_type() {
        // 0.0 and -0.0 are one key, so the edge state refills one of them.
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("create table t (k real primary key, n int, s text unique)").unwrap();
        let tables = sqlite_tables(&db).unwrap();
        begin_seeded(&db, &tables, Scenario::Edges, 5000, &mut HashSet::new()).unwrap();
        let kinds = |column: &str| -> Vec<String> { db.prepare(&format!("select distinct typeof({column}) from t")).unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect() };
        assert!(kinds("k").iter().all(|k| k == "real" || k == "null"), "{:?}", kinds("k"));
        assert!(kinds("s").iter().all(|k| k == "text" || k == "null"), "{:?}", kinds("s"));
        // The refilled key is a REAL no pool holds.
        assert!(db.query_row("select count(*) from t where k > 1000 and k < 1e10", [], |r| r.get::<_, i64>(0)).unwrap() >= 1);
    }

    #[test]
    fn the_plain_state_holds_no_extreme_value() {
        for (category, base) in [("N", "numeric"), ("D", "timestamptz"), ("T", "interval")] {
            let edges = pool(&column(category, base), Scenario::Edges);
            let plain = pool(&column(category, base), Scenario::Plain);
            assert!(edges.iter().any(|v| EXTREMES.iter().any(|x| v.starts_with(x))), "{base}: the edge state keeps its extremes");
            assert!(!plain.iter().any(|v| EXTREMES.iter().any(|x| v.starts_with(x))), "{base}: {plain:?}");
            assert!(plain.len() > 1, "{base}: the plain state keeps a value");
        }
        assert!(sqlite_pool("INTEGER", Scenario::Edges, false).contains(&Integer(i64::MAX)));
        assert!(!sqlite_pool("INTEGER", Scenario::Plain, false).contains(&Integer(i64::MAX)));
        assert!(sqlite_pool("REAL", Scenario::Edges, false).contains(&Real(SQLITE_REAL_EDGE)));
        assert!(!sqlite_pool("REAL", Scenario::Plain, false).contains(&Real(SQLITE_REAL_EDGE)));
        // Sixteen of them multiply to a finite number, and the first past every integer.
        assert!(SQLITE_REAL_EDGE.powi(16).is_finite() && SQLITE_REAL_EDGE > i64::MAX as f64);
    }

    #[test]
    fn an_autoincrement_key_never_takes_the_largest_integer() {
        for scenario in SCENARIOS {
            let pool = sqlite_pool("INTEGER", scenario, true);
            assert!(pool.iter().all(|v| !matches!(v, Integer(n) if *n > AUTOINCREMENT_TOP)), "{scenario:?}: {pool:?}");
        }
        assert!(sqlite_pool("INTEGER", Scenario::Edges, true).contains(&Integer(AUTOINCREMENT_TOP)));
    }

    #[test]
    fn the_network_types_have_pools_of_their_own() {
        let inet = pool(&column("I", "inet"), Scenario::Edges);
        for value in ["'10.0.0.1'::inet", "'::1'::inet", "'0.0.0.0/0'::inet", "'::/0'::inet"] {
            assert!(inet.iter().any(|v| v == value), "{value} in {inet:?}");
        }
        assert!(pool(&column("U", "macaddr"), Scenario::Edges).contains(&"'08:00:2b:01:02:03'::macaddr".to_string()));
        assert!(pool(&column("U", "macaddr8"), Scenario::Edges).contains(&"'08:00:2b:01:02:03:04:05'::macaddr8".to_string()));
        // A type with no pool gets the two generic literals, which the type itself then accepts or refuses.
        assert_eq!(pool(&column("U", "tsm_handler"), Scenario::Edges), ["NULL", "'1'::tsm_handler", "'a'::tsm_handler"]);
        assert_eq!(fresh_value(&column("I", "inet"), 900_000).as_deref(), Some("'172.29.187.160'::inet"));
    }

    #[test]
    fn the_extension_types_have_pools_of_their_own() {
        // Vectors of several dimensions share a pool: a typmod keeps the ones of its own.
        let mut vector = column("U", "vector");
        vector.ty = "vector(3)".into();
        assert_eq!(pool(&vector, Scenario::Edges), ["NULL", "'[1]'::vector(3)", "'[1,2]'::vector(3)", "'[1,2,3]'::vector(3)", "'[0,0,0]'::vector(3)"]);
        assert!(pool(&column("U", "halfvec"), Scenario::Edges).contains(&"'[1,2,3]'::halfvec".to_string()));
        assert!(pool(&column("U", "sparsevec"), Scenario::Edges).contains(&"'{1:1}/3'::sparsevec".to_string()));
        assert!(pool(&column("U", "geometry"), Scenario::Edges).contains(&"'SRID=4326;POINT EMPTY'::geometry".to_string()));
        assert!(pool(&column("U", "geography"), Scenario::Edges).contains(&"'POINT(1 2)'::geography".to_string()));
        assert!(pool(&column("U", "box2d"), Scenario::Edges).contains(&"'BOX(0 0,1 1)'::box2d".to_string()));
        assert!(pool(&column("U", "box3d"), Scenario::Edges).contains(&"'BOX3D(0 0 0,1 1 1)'::box3d".to_string()));
        assert!(pool(&column("U", "seg"), Scenario::Edges).contains(&"'1 .. 2'::seg".to_string()));
        // earthdistance's earth is a domain over cube, so its pool is cube's, the earth point included.
        let mut earth = column("U", "cube");
        earth.ty = "earth".into();
        assert!(pool(&earth, Scenario::Edges).contains(&"'(6373311.758273381, 222560.95080971014, 111314.3802612757)'::earth".to_string()));
        for isn in ["isbn", "isbn13", "ean13", "issn", "ismn", "upc"] {
            assert!(pool(&column("U", isn), Scenario::Edges).contains(&format!("'0-306-40615-2'::{isn}")), "{isn}");
        }
        // A multirange, built-in or an extension's, has a pool of its own as a range has.
        let mut multirange = column("R", "int4multirange");
        multirange.kind = "m".into();
        assert_eq!(pool(&multirange, Scenario::Edges), ["NULL", "'{}'::int4multirange", "'{[1,3)}'::int4multirange", "'{(,5), [7,)}'::int4multirange", "'{[2026-01-01,2026-02-01)}'::int4multirange"]);
    }

    #[test]
    fn an_array_quotes_its_element_and_separates_it_with_the_types_delimiter() {
        let mut vectors = column("U", "vector");
        vectors.ty = "vector(2)[]".into();
        vectors.is_array = true;
        assert_eq!(with_casts(&vectors, arrays(&vectors, Some("'[1]'"))), ["NULL", "'{}'::vector(2)[]", "'{\"[1]\"}'::vector(2)[]", "'{\"[1]\",NULL}'::vector(2)[]", "'{NULL}'::vector(2)[]"]);
        assert_eq!(arrays(&vectors, Some("'[1,2]'")), ["'{}'", "'{\"[1,2]\"}'", "'{\"[1,2]\",NULL}'", "'{NULL}'"]);
        let mut geometries = column("U", "geometry");
        geometries.delimiter = ":".into();
        assert_eq!(arrays(&geometries, Some("'POINT(1 2)'"))[2], "'{\"POINT(1 2)\":NULL}'");
        let mut boxes = column("G", "box");
        boxes.delimiter = ";".into();
        assert_eq!(arrays(&boxes, Some("'(1,1),(0,0)'"))[2], "'{\"(1,1),(0,0)\";NULL}'");
        // A quote or a backslash inside the element is escaped for the array's own syntax.
        assert_eq!(arrays(&column("S", "text"), Some(r#"'a"b\c'"#))[1], r#"'{"a\"b\\c"}'"#);
        // With no element the type accepts there is the empty array and the NULL alone.
        assert_eq!(arrays(&vectors, None), ["'{}'", "'{NULL}'"]);
    }

    #[test]
    fn a_null_element_is_found_between_the_types_own_delimiters() {
        let points = json!({"kind": "array", "label": "public._geometry", "element": {"type": {"kind": "geometry", "label": "public.geometry"}}});
        let point = "0101000000000000000000F03F0000000000000040";
        // An array of geometries separates its elements with a colon, of boxes with a semicolon.
        assert_eq!(contradiction(&points, &format!("{{{point}:NULL}}"), false, ':').as_deref(), Some("typed with non-null elements holds a NULL element"));
        assert_eq!(contradiction(&points, &format!("{{{point}:{point}}}"), false, ':'), None);
        assert!(array_has_null("{(1,1),(0,0);NULL}", ';'));
        assert!(!array_has_null("{(1,1),(0,0);(2,2),(1,1)}", ';'));
        // A comma is no separator there, nor a colon in an array of text.
        assert!(!array_has_null("{NULL:x}", ','));
        assert!(array_has_null("{a,NULL}", ','));
        assert!(!array_has_null(r#"{"NULL",b}"#, ','));
    }

    #[test]
    fn a_decimal_counts_the_digits_its_precision_holds() {
        let decimal = |precision: u32, scale: i32| DecimalType { precision: Some(precision), min_scale: Some(scale), max_scale: Some(scale), ..Default::default() };
        // A scale above the precision leaves zeros after the point that are no significant digits.
        assert_eq!(decimal_contradiction(&decimal(3, 6), "0.000123"), None);
        assert!(decimal_contradiction(&decimal(3, 6), "0.001230").is_some());
        assert_eq!(decimal_contradiction(&decimal(10, 2), "-99999999.99"), None);
        assert!(decimal_contradiction(&decimal(10, 2), "999999999.99").is_some());
        assert_eq!(decimal_contradiction(&decimal(5, 2), "0.50"), None);
        // A negative scale's zeros before the point are not counted either.
        assert_eq!(decimal_contradiction(&decimal(5, -2), "9999900"), None);
        assert!(decimal_contradiction(&decimal(5, -2), "99999900").is_some());
    }

    #[test]
    fn the_content_option_of_an_fts_table() {
        assert_eq!(fts_content("CREATE VIRTUAL TABLE r USING fts5(title, content='recipes', content_rowid='id')").as_deref(), Some("recipes"));
        assert_eq!(fts_content("create virtual table r using fts5 (title, body, content = \"my recipes\")").as_deref(), Some("my recipes"));
        assert_eq!(fts_content("create virtual table r\nusing\tfts4(content=recipes, title)").as_deref(), Some("recipes"));
        assert_eq!(fts_content("create virtual table r using fts5(word, content='')").as_deref(), Some(""));
        assert_eq!(fts_content("create virtual table r using fts5(word, content=)").as_deref(), Some(""));
        assert_eq!(fts_content("create virtual table r using fts5(title, 'content=x, y', tokenize = 'porter')"), None);
        assert_eq!(fts_content("create virtual table r using fts5(title, content)"), None);
        assert_eq!(fts_content("create virtual table r using rtree(id, content='x')"), None);
        assert_eq!(fts_content("create table using_fts5 (content text default 'content=x')"), None);
    }

    #[test]
    fn an_error_s_context_names_the_functions_it_ran_in() {
        let context = "SQL statement \"select nextval('turns'), 'SQL function \"x\"'\"\nPL/pgSQL function app.\"getId\"(integer) line 1 at PERFORM\nSQL function \"app.turn\" statement 1\nSQL function \"bump\" during inlining\nPL/Python function \"pyturn\"\nPL/pgSQL function \"position\".bump(integer) line 1 at RETURN\nPL/pgSQL function inline_code_block line 1 at RETURN\nPL/pgSQL function 1x line 1\nwhile scanning block 0";
        let (names, identifiers) = frames(context);
        assert_eq!(names, ["app.turn", "bump", "pyturn"]);
        assert_eq!(identifiers, ["app.\"getId\"(integer) line 1 at PERFORM", "\"position\".bump(integer) line 1 at RETURN", "inline_code_block line 1 at RETURN"]);
    }

    /// A statement counts as held where a run held it, whatever its other runs did: never for a run
    /// that ended outside the read-only mode alone.
    #[test]
    fn a_read_only_verdict_counts_as_held_by_the_run_that_held_it() {
        let analyzed = |file: &str| (file.to_string(), String::new(), json!({ "readOnly": true }));
        let statements = vec![analyzed("ran_unheld.sql"), analyzed("failed_held.sql")];
        let tallies = vec![Tally { ran: 3, ..Tally::default() }, Tally { failed: 3, held: true, ..Tally::default() }];
        let notes = report(&statements, &tallies, 1000, Vec::new(), Vec::new()).notes;
        assert!(notes.iter().any(|n| n.starts_with("1 of 2 statement(s) read-only")), "{notes:?}");
        assert!(notes.iter().any(|n| n.ends_with("to say so: ran_unheld.sql")), "{notes:?}");
    }

    /// The verdict is read by the name the engine writes it under: by another, no statement would
    /// be read-only, and the check would pass on nothing.
    #[test]
    fn the_read_only_verdict_is_read_by_the_engine_s_own_name() {
        let mut analysis = reylo_engine_core::analysis::bare_of("select 1", reylo_engine_core::dialect::Dialect::Postgres, Vec::new());
        assert!(!read_only(&serde_json::to_value(&analysis).unwrap()));
        analysis.read_only = true;
        assert!(read_only(&serde_json::to_value(&analysis).unwrap()));
    }

    #[test]
    fn a_statement_with_no_run_that_succeeded_is_unchecked() {
        let statements: Vec<(String, String, Value)> = ["ran.sql", "failed.sql", "timed_out.sql", "refused.sql", "mixed.sql"].iter().map(|f| (f.to_string(), String::new(), json!({}))).collect();
        let mut failed = Tally::default();
        failed.fail("integer\n  overflow".into());
        failed.fail("another error".into());
        failed.timed_out = 1;
        let tallies = vec![
            Tally { ran: 3, ..Tally::default() },
            failed,
            Tally { timed_out: 4, ..Tally::default() },
            Tally { refused: Some("no seed value for parameter v of type vector".into()), ..Tally::default() },
            Tally { ran: 1, timed_out: 2, ..Tally::default() },
        ];
        let report = report(&statements, &tallies, 250, vec!["b".into(), "a".into(), "b".into()], Vec::new());
        assert_eq!(
            report.unchecked,
            [
                ("failed.sql".to_string(), "integer overflow".to_string()),
                ("timed_out.sql".to_string(), "every run timed out (250 ms)".to_string()),
                ("refused.sql".to_string(), "no seed value for parameter v of type vector".to_string()),
            ]
        );
        assert_eq!(report.problems, ["a", "b"]);
        // A run the timeout stopped is named beside the runs that went on, and is never a run.
        assert_eq!(report.notes, ["failed.sql: 1 of 3 run(s) timed out (250 ms) and count for nothing; 0 ran", "mixed.sql: 2 of 3 run(s) timed out (250 ms) and count for nothing; 1 ran"]);
        assert!(report.empty_only.is_empty());
        // A statement whose only runs that succeeded read empty tables is named apart, by the
        // first error of a run on a seeded one.
        let mut empty = Tally { ran: 1, ran_empty: 1, ..Tally::default() };
        empty.fail("division by zero".into());
        let report = super::report(&statements[..1], &[empty], 250, Vec::new(), Vec::new());
        assert!(report.unchecked.is_empty());
        assert_eq!(report.empty_only, [("ran.sql".to_string(), "division by zero".to_string())]);
        // Each seeded state's runs have a budget of timeouts of their own: four timed out before
        // this state's runs began leave it its own four, after which the rest are skipped, and the
        // statement is named among those checked on fewer values.
        let mut slow = Tally { timed_out: 4, ..Tally::default() };
        let from = slow.timed_out;
        slow.timed_out += 3;
        assert!(!slow.skips_seeded(from));
        slow.timed_out += 1;
        assert!(slow.skips_seeded(from));
        let report = super::report(&statements[..1], &[slow], 250, Vec::new(), Vec::new());
        assert_eq!(report.cut_off, ["ran.sql"]);
        assert!(report.notes.contains(&"ran.sql: runs over a seeded state were skipped after 4 of them timed out there".to_string()));
    }

    #[test]
    fn a_statement_refused_for_a_value_its_database_writes_no_json_for_is_not_run() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        // SQLite reads the BLOB as JSONB: `x'00'` is `null` in a column that is never NULL.
        db.execute_batch("create table t (b blob not null)").unwrap();
        let never = json!({"kind": "json", "schema": {"type": "array", "prefixItems": [{"not": {}}], "items": false, "minItems": 1, "maxItems": 1}});
        let refused = json!({"code": 25, "message": "SQLite reads a blob inside a JSON document as JSONB", "start": 0, "length": 1});
        let statement = |diagnostics: Value| ("s.sql".to_string(), String::new(), json!({"rewritten": {"sql": "select json_array(b) as v from t", "order": []}, "params": [], "columns": [{"name": "v", "type": never, "nullable": false}], "cardinality": "many", "diagnostics": diagnostics}));
        let report = check_sqlite(&db, &[statement(json!([refused]))], 1000, &[]).unwrap();
        assert!(report.problems.is_empty(), "{:?}", report.problems);
        assert_eq!(report.unchecked, [("s.sql".to_string(), "the engine refused it: reylo25: SQLite reads a blob inside a JSON document as JSONB".to_string())]);
        // The same types with no refusal are held as any statement's.
        let report = check_sqlite(&db, &[statement(json!([]))], 1000, &[]).unwrap();
        assert!(report.problems.iter().any(|p| p.contains("has a null at [0], typed non-null")), "{:?}", report.problems);
    }

    #[test]
    fn a_reference_run_that_never_ends_answers_for_the_rows_it_returns_again() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        let run = |value: &str, awaited: &[super::Shown]| {
            let sql = format!("with recursive n(x) as (select 1 union all select x + 1 from n) select {value} as v from n");
            let analysis = json!({"rewritten": {"sql": sql, "order": []}, "params": [], "columns": [{"name": "v", "type": {"kind": "float"}, "nullable": false}], "cardinality": "many", "diagnostics": []});
            check_sqlite(&db, &[("s.sql".to_string(), String::new(), analysis)], 50, awaited).unwrap()
        };
        let found = run("1", &[]);
        assert_eq!(found.problems, ["s.sql: column v typed real holds the INTEGER 1 with ()", "s.sql: column v typed real holds the INTEGER 1 with (; every table empty)"]);
        assert!(found.ran_whole.is_empty());
        // The same row, of its type, in each run that shows the problem.
        assert_eq!(run("1.0", &found.shown).answered, found.problems);
        // Another value there, though the row comes later; and the problem itself again.
        for other in ["2.0", "iif(x < 3, 2.0, 1.0)", "1"] {
            assert_eq!(run(other, &found.shown).answered, Vec::<String>::new(), "{other}");
        }
        // Rows that show a problem each, in one run: each is answered by its own.
        let found = run("iif(x < 100, x, 0.5)", &[]);
        assert_eq!(found.problems.len(), 2 * 99);
        let answered = run("iif(x < 100, iif(x = 7, 8.0, x * 1.0), 0.5)", &found.shown).answered;
        assert_eq!(answered.len(), found.problems.len() - 2);
        assert!(!answered.iter().any(|p| p.contains("INTEGER 7 ")));
    }

    #[test]
    fn a_result_the_describe_gives_no_columns_returns_no_row_to_a_driver() {
        assert!(!reaches_a_driver(Some(0)));
        assert!(reaches_a_driver(Some(2)) && reaches_a_driver(None));
    }

    #[test]
    fn a_row_count_is_held_to_the_cardinality() {
        assert!(!beyond("one", 1) && beyond("one", 0) && beyond("one", 2));
        assert!(!beyond("at_most_one", 0) && !beyond("at_most_one", 1) && beyond("at_most_one", 2));
        assert!(!beyond("none", 0) && beyond("none", 1));
        assert!(!beyond("many", 0) && !beyond("many", 3));
    }

    #[test]
    fn an_assignment_takes_the_next_value_of_every_pool() {
        let pool = |values: &[&str]| values.iter().map(|v| v.to_string()).collect::<Vec<String>>();
        let null = "NULL".to_string();
        assert_eq!(assignments(&[], &null), [Vec::<String>::new()]);
        assert_eq!(assignments(&[pool(&["1", "2", "3"]), pool(&["'a'"])], &null), [["1", "'a'"], ["2", "'a'"], ["3", "'a'"]]);
        // Two parameters of one type hold the same values, then different ones.
        let int4 = pool(&["NULL", "1", "2", "3"]);
        assert_eq!(assignments(&[int4.clone(), int4.clone()], &null), [["NULL", "NULL"], ["1", "1"], ["2", "2"], ["3", "3"], ["NULL", "1"], ["1", "2"], ["2", "3"], ["3", "NULL"]]);
        assert_eq!(assignments(&[int4.clone()], &null), [["NULL"], ["1"], ["2"], ["3"]]);
        // The empty state's one assignment holds no NULL a pool can do without.
        assert_eq!(first_values(&[int4, pool(&["NULL"])], &null), ["1", "NULL"]);
    }

    #[test]
    fn float_multiple_of_and_never_catch_contradictions() {
        assert_eq!(is_multiple("1.5", "0.5"), Some(true));
        assert_eq!(is_multiple("-1.50", "0.5"), Some(true));
        assert_eq!(is_multiple("0", "0.5"), Some(true));
        assert_eq!(is_multiple("1.5e2", "5"), Some(true));
        assert_eq!(is_multiple("1e-05", "0.5"), Some(false));
        assert_eq!(is_multiple("1e+20", "3"), Some(false));
        assert_eq!(is_multiple("1e50", "3"), None);
        assert_eq!(is_multiple("NaN", "0.5"), None);
        let float_half = Type::new(Kind::Float(FloatType { exponent_bits: 11, mantissa_bits: 52, multiple_of: Some("0.5".into()), ..FloatType::default() }));
        assert_eq!(fact_contradiction(&float_half, "1.5"), None);
        assert!(fact_contradiction(&float_half, "1e-05").is_some());
        assert!(fact_contradiction(&Type::never(), "anything").is_some());
    }
}
