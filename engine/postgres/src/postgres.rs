//! The Postgres analysis, round by round.
//!
//! The statement's placeholders are rewritten to `$n` and the host describes it. From the
//! describe come the parameter types and the result columns; from the catalog, `NOT NULL` for
//! every column with provenance; from the parse tree, the outer joins that null a table's
//! columns, the expression rules ([`crate::infer`]), the JSON constructors
//! ([`crate::jsonshape`]) and the row-count proof ([`crate::cardinality`]). Everything that needs
//! the database goes through [`Host`], which records what it cannot answer yet; `analyze` then
//! returns `None`, the host answers, and the next call replays with more.

use crate::analysis::{bare, bare_of, constant_key, diag, lexed, KeyClause, ResultTarget};
use crate::analyze::{self, Analysis as Parsed};
use crate::api::{Analysis, Asks, Column, DbError, Diagnostic, Param, RawDescribe, Scope, Stored};
use crate::cardinality::{self, by_relation, Catalog, Facts, RelationQuery};
use crate::dialect::Dialect;
use crate::host::{as_bool, as_str, as_strings, as_u32, Host, Lazy};
use crate::infer::{self, Coercion, Trust};
use crate::jsonshape;
use crate::levels::Columns;
use crate::lex::{self, Lexed, Rewritten, Target};
use crate::pgtypes::{not_null_rows, TypeRegistry, RELATION_TYPES_QUERY, TYPE_QUERY};
use crate::returning::{self, Rows};
use crate::types::{Cardinality, CheckFacts, DescribedColumn, DescribedStatement, Kind as TyKind, NonFinite, StatementKind, Type, GEOMETRIC};
use reylo_engine_core::literal::{Held, Literal};
use syntax::postgres::protobuf::node::Node as NodeEnum;
use reylo_engine_core::kept::kept;
use serde_json::{json, Value};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

/// Each SELECT or RETURNING target's span in the described result, where known.
type TargetPlaces = Vec<Option<std::ops::Range<usize>>>;

/// How many statements one analysis may synthesize to settle its columns beside those the
/// queries it writes stand for ([`QUERY_PROBES`]): a view's statement, a JSON constructor
/// context. Each is a describe, asked together with the others ([`Engine::prewarm_tree`]), so the
/// cap bounds the work rather than the rounds; past it a column is as nullable as the probes left
/// unsettled leave it.
const MAX_PROBES: usize = 24;
/// How many statements each query a statement writes (a SELECT, an arm or a branch of a set
/// operation, a WITH query, a derived table, a subquery), and each one its JSON is read through
/// ([`Engine::shapes`]), may add to [`MAX_PROBES`]: its own probe, as an arm or an item another
/// query reads, and the leaf probe of its expressions. The probes a
/// statement needs grow with the queries it writes, a `UNION ALL` of fifteen WITH queries' rows
/// some forty of them, so a fixed cap would leave a long statement's columns nullable where a
/// short one of the same shape has them settled; this one keeps the work linear in the statement.
const QUERY_PROBES: usize = 2;
/// How many times one analysis may settle a probe at all, the same statement under another
/// assumption included, and how many more each query it writes may add.
const MAX_PROBE_CALLS: usize = 64;
const QUERY_PROBE_CALLS: usize = 4;

/// The first oid a user's database gives an object: every type below it is built in.
const FIRST_NORMAL_OID: u32 = 16384;

// The catalog queries below are public so that a host with a driver of its own can bind their
// parameters by type: each casts every parameter in its text, and the doc comment names them.
//
// Every operator, function, type and table each one names is `pg_catalog`'s, spelled so
// (`OPERATOR(pg_catalog.=)`, parenthesized where it meets another, since that spelling takes no
// operator's precedence): a search path that names `pg_catalog` after a schema of the user's puts
// the user's objects of the same names first, and an `=` of theirs that answers NULL would empty
// a query's answer. Every literal is typed, and every call an exact match of a built-in that takes
// no polymorphic argument, so an overload created in `pg_catalog` itself cannot be a closer match:
// an array is read by subscript over `generate_series` and built with `ARRAY(SELECT …)`, never
// through `unnest` or `array_agg`. Every conversion is one a built-in `pg_cast` row makes (`oid`
// to `int8`, `int2` to `int4`, `name` or `"char"` to `text`, a `reg*` type to `oid`), never one
// through text, which has no such row and so may be a user's `CREATE CAST`. And no construct
// looks `=` up by name: no `IN (…)`, `NULLIF`, `IS DISTINCT FROM` or simple `CASE`.

/// The pairs of `$1`, an `oid[]` of relations, and `$2`, the `int2[]` of attribute numbers beside
/// them, `$3` of each, as a `FROM` item `u(rel, att)`.
macro_rules! pairs {
    () => {
        "(SELECT c.attrelid AS rel, c.attnum AS att FROM pg_catalog.pg_attribute c WHERE c.attrelid OPERATOR(pg_catalog.=) $1::pg_catalog.oid AND c.attnum OPERATOR(pg_catalog.>) 0) AS u"
    };
}

/// `$1` is a relation's oid: its columns with a NOT NULL a read may trust.
pub const ATTNOTNULL_QUERY: &str = concat!(
    "SELECT a.attrelid::pg_catalog.int8, a.attnum::pg_catalog.int4 FROM pg_catalog.pg_attribute a JOIN ",
    pairs!(),
    " ON a.attrelid OPERATOR(pg_catalog.=) u.rel AND a.attnum OPERATOR(pg_catalog.=) u.att WHERE a.attnotnull AND ",
    not_null_rows!("a.attrelid", "a.attname")
);

/// The functions constraint `k`'s expression calls, ordered by oid, each with its `pg_proc` row
/// `p` and its extension's `pg_extension` row `e`, if any.
macro_rules! check_functions {
    () => {
        "FROM pg_catalog.pg_depend d JOIN pg_catalog.pg_proc p ON p.oid OPERATOR(pg_catalog.=) d.refobjid \
      LEFT JOIN pg_catalog.pg_depend x ON x.classid OPERATOR(pg_catalog.=) 'pg_catalog.pg_proc'::pg_catalog.regclass::pg_catalog.oid \
        AND x.objid OPERATOR(pg_catalog.=) p.oid AND x.deptype OPERATOR(pg_catalog.=) 'e'::pg_catalog.\"char\" \
      LEFT JOIN pg_catalog.pg_extension e ON e.oid OPERATOR(pg_catalog.=) x.refobjid \
      WHERE d.classid OPERATOR(pg_catalog.=) 'pg_catalog.pg_constraint'::pg_catalog.regclass::pg_catalog.oid AND d.objid OPERATOR(pg_catalog.=) k.oid \
        AND d.refclassid OPERATOR(pg_catalog.=) 'pg_catalog.pg_proc'::pg_catalog.regclass::pg_catalog.oid"
    };
}

/// One array of `$value` over the functions constraint `k` calls, ordered by oid; NULL where it
/// calls none.
macro_rules! check_function_array {
    ($value:literal) => {
        concat!("CASE WHEN EXISTS (SELECT 1 ", check_functions!(), ") THEN ARRAY(SELECT ", $value, " ", check_functions!(), " ORDER BY p.oid) END")
    };
}

/// The base type of column type `t`: a domain's, else the type itself.
macro_rules! base_type {
    () => {
        "(CASE WHEN t.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\" THEN t.typbasetype ELSE t.oid END)"
    };
}

/// `$1` is a relation's oid:
/// one row per validated, enforced CHECK on a column of it, the table's on that column alone (and
/// inherited by any child a scan reads) or the column's domain's, where the column holds `text`
/// or `varchar` under a deterministic collation, `json` or `jsonb`, an integer, a float or `numeric`, a
/// `uuid`, or an array: `(relation, attnum, the column's name, the CHECK as the server prints it, and per
/// function the CHECK calls, its name, its extension's name and that extension's version, in three
/// arrays, then the column's type and that type's base type, and whether its collation is
/// deterministic)`. A CHECK `NOT ENFORCED` (PostgreSQL
/// 18) is never validated, so `convalidated` leaves it out. A table's CHECK says nothing where the
/// table, or a partition or child a scan reads, is a foreign table, whose rows the server never
/// checks; a domain's input function checks every value. Nothing is read under `standard_conforming_strings` off, where the
/// server prints a string's backslashes doubled and the parser would read them so. The only
/// CHECKs that can match are the relation's own and those of a domain one of its columns is
/// declared as, whose `conrelid` is 0: both are found through `pg_constraint`'s index on
/// `(conrelid, contypid)` before each is tested against a column, so the work follows the
/// relation's CHECKs and not every CHECK in the database. A domain the test below reads must be in
/// that array of column types too.
pub const CHECKS_QUERY: &str = concat!(
    "SELECT a.attrelid::pg_catalog.int8, a.attnum::pg_catalog.int4, a.attname::pg_catalog.text, pg_catalog.pg_get_expr(k.conbin, k.conrelid, true), ",
    check_function_array!("p.proname::pg_catalog.text"),
    ", ",
    check_function_array!("coalesce(e.extname::pg_catalog.text, ''::pg_catalog.text)"),
    ", ",
    check_function_array!("coalesce(e.extversion, ''::pg_catalog.text)"),
    ", a.atttypid::pg_catalog.int8, ",
    base_type!(),
    "::pg_catalog.int8, coalesce((SELECT o.collisdeterministic FROM pg_catalog.pg_collation o WHERE o.oid OPERATOR(pg_catalog.=) a.attcollation), true) FROM ",
    pairs!(),
    " JOIN pg_catalog.pg_attribute a ON a.attrelid OPERATOR(pg_catalog.=) u.rel AND a.attnum OPERATOR(pg_catalog.=) u.att AND NOT a.attisdropped \
    JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) a.atttypid \
    JOIN pg_catalog.pg_constraint k ON (k.conrelid OPERATOR(pg_catalog.=) $1::pg_catalog.oid \
        OR (k.conrelid OPERATOR(pg_catalog.=) '0'::pg_catalog.oid AND k.contypid OPERATOR(pg_catalog.=) ANY (ARRAY(SELECT v.atttypid FROM pg_catalog.pg_attribute v \
          WHERE v.attrelid OPERATOR(pg_catalog.=) $1::pg_catalog.oid AND v.attnum OPERATOR(pg_catalog.>) 0 AND NOT v.attisdropped)))) \
      AND k.contype OPERATOR(pg_catalog.=) 'c'::pg_catalog.\"char\" AND k.convalidated \
      AND ((k.conrelid OPERATOR(pg_catalog.=) a.attrelid AND k.conkey[1] OPERATOR(pg_catalog.=) a.attnum AND k.conkey[2] IS NULL \
          AND ",
    crate::cardinality::held_by_scans!("a.attrelid"),
    ") \
        OR (t.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\" AND k.contypid OPERATOR(pg_catalog.=) t.oid)) \
    WHERE pg_catalog.current_setting('standard_conforming_strings'::pg_catalog.text) OPERATOR(pg_catalog.=) 'on'::pg_catalog.text \
      AND (",
    base_type!(),
    " OPERATOR(pg_catalog.=) ANY (ARRAY['pg_catalog.text'::pg_catalog.regtype::pg_catalog.oid, 'pg_catalog.varchar'::pg_catalog.regtype::pg_catalog.oid]) \
        AND coalesce((SELECT o.collisdeterministic FROM pg_catalog.pg_collation o WHERE o.oid OPERATOR(pg_catalog.=) a.attcollation), true) \
        OR ",
    base_type!(),
    " OPERATOR(pg_catalog.=) ANY (ARRAY['pg_catalog.json'::pg_catalog.regtype::pg_catalog.oid, 'pg_catalog.jsonb'::pg_catalog.regtype::pg_catalog.oid]) \
        OR ",
    base_type!(),
    " OPERATOR(pg_catalog.=) ANY (ARRAY['pg_catalog.int2'::pg_catalog.regtype::pg_catalog.oid, 'pg_catalog.int4'::pg_catalog.regtype::pg_catalog.oid, 'pg_catalog.int8'::pg_catalog.regtype::pg_catalog.oid, 'pg_catalog.float4'::pg_catalog.regtype::pg_catalog.oid, 'pg_catalog.float8'::pg_catalog.regtype::pg_catalog.oid, 'pg_catalog.numeric'::pg_catalog.regtype::pg_catalog.oid, 'pg_catalog.uuid'::pg_catalog.regtype::pg_catalog.oid]) \
        OR t.typcategory OPERATOR(pg_catalog.=) 'A'::pg_catalog.\"char\")"
);
// A CHECK's conkey lists the attributes it reads. Zero is a reference
// to the entire row, so it covers every column, including on a child.
macro_rules! check_reads { ($attnum:literal) => { concat!(
    "(", $attnum, " OPERATOR(pg_catalog.=) ANY (k.conkey) OR '0'::pg_catalog.int2 OPERATOR(pg_catalog.=) ANY (k.conkey))"
) } }
// The query of the rows [`REFUSES_NULL_QUERY`] documents, with `$enforced` the condition a CHECK meets to count.
macro_rules! refuses_null_query { ($enforced:literal) => { concat!(
    "WITH RECURSIVE rels(name, oid) AS (SELECT x.name, c.oid FROM ",
    cardinality::relation!("x"),
    " JOIN pg_catalog.pg_class c ON c.oid OPERATOR(pg_catalog.=) ",
    cardinality::relation_named!("x.name"),
    "), \
    domains(attrelid, attnum, oid) AS ( \
      SELECT a.attrelid, a.attnum, t.oid FROM pg_catalog.pg_class c \
        JOIN pg_catalog.pg_attribute a ON a.attrelid OPERATOR(pg_catalog.=) c.oid AND a.attnum OPERATOR(pg_catalog.>) 0 AND NOT a.attisdropped \
        JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) a.atttypid AND t.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\" \
      WHERE c.oid OPERATOR(pg_catalog.=) ANY (SELECT r.oid FROM rels r) \
      UNION SELECT d.attrelid, d.attnum, t.oid FROM domains d JOIN pg_catalog.pg_type b ON b.oid OPERATOR(pg_catalog.=) d.oid \
        JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) b.typbasetype AND t.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\"), \
    tree(root, rel, routed) AS (SELECT r.oid, r.oid, true FROM rels r \
      UNION SELECT t.root, i.inhrelid, t.routed AND p.relkind OPERATOR(pg_catalog.=) 'p'::pg_catalog.\"char\" FROM tree t \
        JOIN pg_catalog.pg_inherits i ON i.inhparent OPERATOR(pg_catalog.=) t.rel JOIN pg_catalog.pg_class p ON p.oid OPERATOR(pg_catalog.=) t.rel), \
    generated(root, name, not_null, checks, domains, expression, routed, strict) AS MATERIALIZED (SELECT DISTINCT t.root, d.attname::pg_catalog.text, \
        d.attnotnull OR EXISTS (WITH RECURSIVE types(oid) AS (SELECT d.atttypid \
          UNION SELECT b.typbasetype FROM types y JOIN pg_catalog.pg_type b ON b.oid OPERATOR(pg_catalog.=) y.oid AND b.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\") \
          SELECT 1 FROM types y JOIN pg_catalog.pg_type o ON o.oid OPERATOR(pg_catalog.=) y.oid WHERE o.typnotnull), \
        ARRAY(SELECT pg_catalog.pg_get_expr(k.conbin, k.conrelid, true) FROM pg_catalog.pg_constraint k \
          WHERE k.contype OPERATOR(pg_catalog.=) 'c'::pg_catalog.\"char\" AND k.conrelid OPERATOR(pg_catalog.=) d.attrelid AND ",
    check_reads!("d.attnum"), " ",
    $enforced,
    "), \
        ARRAY(WITH RECURSIVE types(oid) AS (SELECT d.atttypid \
          UNION SELECT b.typbasetype FROM types y JOIN pg_catalog.pg_type b ON b.oid OPERATOR(pg_catalog.=) y.oid AND b.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\") \
          SELECT pg_catalog.pg_get_expr(k.conbin, '0'::pg_catalog.oid, true) FROM types y \
          JOIN pg_catalog.pg_constraint k ON k.contypid OPERATOR(pg_catalog.=) y.oid AND k.contype OPERATOR(pg_catalog.=) 'c'::pg_catalog.\"char\"), \
        pg_catalog.pg_get_expr(e.adbin, e.adrelid, true), t.routed, \
        NOT EXISTS (SELECT 1 FROM pg_catalog.regexp_matches(e.adbin::pg_catalog.text, ':(?:op)?funcid ([0-9]+)'::pg_catalog.text, 'g'::pg_catalog.text) AS m(found) \
          LEFT JOIN pg_catalog.pg_proc p ON p.oid OPERATOR(pg_catalog.=) (m.found[1])::pg_catalog.oid WHERE p.proisstrict IS NOT TRUE) FROM tree t \
        JOIN pg_catalog.pg_class f ON f.oid OPERATOR(pg_catalog.=) t.rel AND f.relkind OPERATOR(pg_catalog.<>) ALL ('{f,p}'::pg_catalog.\"char\"[]) \
        JOIN pg_catalog.pg_attribute d ON d.attrelid OPERATOR(pg_catalog.=) t.rel AND d.attnum OPERATOR(pg_catalog.>) 0 AND NOT d.attisdropped \
          AND d.attgenerated OPERATOR(pg_catalog.<>) ''::pg_catalog.\"char\" \
        JOIN pg_catalog.pg_attrdef e ON e.adrelid OPERATOR(pg_catalog.=) d.attrelid AND e.adnum OPERATOR(pg_catalog.=) d.attnum) \
    SELECT r.name, a.attnum::pg_catalog.int4, a.attname::pg_catalog.text, \
      a.attnotnull OR c.relkind OPERATOR(pg_catalog.=) ANY ('{v,m}'::pg_catalog.\"char\"[]) OR EXISTS (SELECT 1 FROM domains d JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) d.oid \
        WHERE d.attrelid OPERATOR(pg_catalog.=) a.attrelid AND d.attnum OPERATOR(pg_catalog.=) a.attnum AND t.typnotnull), \
      ARRAY(SELECT pg_catalog.pg_get_expr(k.conbin, k.conrelid, true) FROM pg_catalog.pg_constraint k \
        WHERE k.contype OPERATOR(pg_catalog.=) 'c'::pg_catalog.\"char\" AND k.conrelid OPERATOR(pg_catalog.=) c.oid AND ",
    check_reads!("a.attnum"),
    " AND c.relkind OPERATOR(pg_catalog.<>) 'f'::pg_catalog.\"char\" ",
    $enforced,
    "), \
      ARRAY(SELECT pg_catalog.pg_get_expr(k.conbin, '0'::pg_catalog.oid, true) FROM domains d \
        JOIN pg_catalog.pg_constraint k ON k.contypid OPERATOR(pg_catalog.=) d.oid AND k.contype OPERATOR(pg_catalog.=) 'c'::pg_catalog.\"char\" \
        WHERE d.attrelid OPERATOR(pg_catalog.=) a.attrelid AND d.attnum OPERATOR(pg_catalog.=) a.attnum), \
      c.relkind OPERATOR(pg_catalog.=) ANY ('{v,m}'::pg_catalog.\"char\"[]), NULL::pg_catalog.text, NULL::pg_catalog.bool, NULL::pg_catalog.bool \
    FROM rels r JOIN pg_catalog.pg_class c ON c.oid OPERATOR(pg_catalog.=) r.oid \
      JOIN pg_catalog.pg_attribute a ON a.attrelid OPERATOR(pg_catalog.=) c.oid AND a.attnum OPERATOR(pg_catalog.>) 0 AND NOT a.attisdropped \
    UNION ALL SELECT r.name, NULL::pg_catalog.int4, g.name, g.not_null, g.checks, g.domains, false, g.expression, g.routed, g.strict \
    FROM rels r JOIN generated g ON g.root OPERATOR(pg_catalog.=) r.oid"
) } }
/// Whether each column of the named relations refuses null, for a parameter written to it
/// ([`Engine::nullable_params`]): `(relation, attnum, column, whether its NOT NULL or a domain of
/// its type's declared NOT NULL refuses it, or the relation is a view, whose columns say nothing
/// of what the table or the rule or trigger behind it takes, the enforced CHECKs of the table that
/// read the column, the CHECKs of every domain of its type, whether the relation is a view, and
/// none, three times)`; and beside them a row of the same for each generated column of every relation a
/// write to it may put a row in, with no attnum, never a view, then its expression, whether an
/// INSERT can put a row there: the relation itself, and a partition, which an INSERT's rows are
/// routed to, but not a child of plain inheritance, which only an UPDATE reaches; and whether every
/// function its operators, calls and casts run is strict, by the oids the stored expression holds;
/// each CHECK and expression as the server prints it. A CHECK
/// refuses null where it tests the column `IS NOT NULL` among its conjuncts ([`not_null_check`]); a
/// NOT VALID one still checks every row written. A generated column that refuses null, by any of
/// these, refuses it in the columns its expression is NULL for wherever they are ([`refused_by_generated`]),
/// read from every relation a write to the relation may put a row in: the relation and each of its
/// partitions and children, as each one computes its columns, since a partition may compute one by
/// another expression than its parent's (`x + 1` under a parent's `coalesce(x, 0)`) and a child may
/// add a generated column of its own, but neither a partitioned table, which holds no row, nor a
/// foreign table, which enforces no NOT NULL. A
/// foreign table's CHECKs check nothing, and are left out, and so is a CHECK `NOT ENFORCED`, which
/// `conenforced` says (PostgreSQL 18; before it every CHECK is enforced, and the column does not
/// exist, so [`REFUSES_NULL_QUERY_BEFORE_18`] reads none). `$1` is a relation's name as the
/// statement writes it, schema-qualified or resolved through the search path ([`RelationQuery`]);
/// the relation is named as `$1` names it.
pub const REFUSES_NULL_QUERY: RelationQuery = RelationQuery::new(refuses_null_query!("AND k.conenforced "));
/// [`REFUSES_NULL_QUERY`] for a server before PostgreSQL 18 ([`Trust::jsonb_casts_raise`] says which).
pub const REFUSES_NULL_QUERY_BEFORE_18: RelationQuery = RelationQuery::new(refuses_null_query!(""));
// A descendant's CHECK can constrain an element or field. Return its
// expression and routing like a generation expression, with no NOT NULL
// flag. Match by name: a child's attribute numbers can differ from its parent's.
macro_rules! part_refusals_query { ($enforced:literal) => { concat!(
    refuses_null_query!($enforced),
    " UNION ALL SELECT DISTINCT r.name, NULL::pg_catalog.int4, a.attname::pg_catalog.text, NULL::pg_catalog.bool, \
        NULL::pg_catalog.text[], NULL::pg_catalog.text[], false, pg_catalog.pg_get_expr(k.conbin, k.conrelid, true), t.routed, NULL::pg_catalog.bool \
      FROM rels r JOIN tree t ON t.root OPERATOR(pg_catalog.=) r.oid AND t.rel OPERATOR(pg_catalog.<>) t.root \
      JOIN pg_catalog.pg_class c ON c.oid OPERATOR(pg_catalog.=) t.rel AND c.relkind OPERATOR(pg_catalog.<>) 'f'::pg_catalog.\"char\" \
      JOIN pg_catalog.pg_constraint k ON k.conrelid OPERATOR(pg_catalog.=) t.rel AND k.contype OPERATOR(pg_catalog.=) 'c'::pg_catalog.\"char\" \
      JOIN pg_catalog.pg_attribute a ON a.attrelid OPERATOR(pg_catalog.=) t.rel AND ",
    check_reads!("a.attnum"),
    " WHERE a.attnum OPERATOR(pg_catalog.>) 0 AND NOT a.attisdropped ",
    $enforced
) } }
pub(crate) const PART_REFUSALS_QUERY: RelationQuery = RelationQuery::new(part_refusals_query!("AND k.conenforced "));
pub(crate) const PART_REFUSALS_QUERY_BEFORE_18: RelationQuery = RelationQuery::new(part_refusals_query!(""));

fn refusals_query(trust: &Trust, parts: bool) -> RelationQuery {
    match (parts, trust.jsonb_casts_raise) {
        (false, false) => REFUSES_NULL_QUERY,
        (false, true) => REFUSES_NULL_QUERY_BEFORE_18,
        (true, false) => PART_REFUSALS_QUERY,
        (true, true) => PART_REFUSALS_QUERY_BEFORE_18,
    }
}
/// The comment of each column that has one (`COMMENT ON COLUMN`): `(relation, attnum, the
/// comment)`. `$1` is a relation's oid.
pub const COMMENTS_QUERY: &str = concat!(
    "SELECT u.rel::pg_catalog.int8, u.att::pg_catalog.int4, d.description FROM ",
    pairs!(),
    " JOIN pg_catalog.pg_description d ON d.objoid OPERATOR(pg_catalog.=) u.rel \
      AND d.classoid OPERATOR(pg_catalog.=) 'pg_catalog.pg_class'::pg_catalog.regclass::pg_catalog.oid AND d.objsubid OPERATOR(pg_catalog.=) u.att"
);
/// `$1` is `oid[]` of relations.
pub const RELNAMES_QUERY: &str =
    "SELECT c.oid::pg_catalog.int8, c.relname::pg_catalog.text FROM pg_catalog.pg_class c WHERE c.oid OPERATOR(pg_catalog.=) ANY ($1::pg_catalog.oid[])";
/// The columns of the relation an INSERT writes (`$1`, its name as the statement writes it), in
/// attnum order, each with whether a row must write it: `NOT NULL`, its own or a domain's along the
/// domain's chain, and nothing to fill it, neither a default, an identity, a generation expression
/// nor a domain's default. A `NOT NULL` is the one a write meets, valid or not.
pub const REQUIRED_COLUMNS_QUERY: &str = concat!(
    "WITH RECURSIVE cols AS (SELECT a.attname, a.attnum, a.attnotnull, a.atthasdef, a.attidentity, a.attgenerated, a.atttypid \
      FROM pg_catalog.pg_attribute a WHERE a.attrelid OPERATOR(pg_catalog.=) ",
    crate::cardinality::relation_named!("$1::pg_catalog.text"),
    " AND a.attnum OPERATOR(pg_catalog.>) 0 AND NOT a.attisdropped), \
    chain(attnum, typ, depth) AS (SELECT cols.attnum, cols.atttypid, 0 FROM cols \
      UNION ALL SELECT c.attnum, t.typbasetype, c.depth OPERATOR(pg_catalog.+) 1 FROM chain c JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) c.typ \
        WHERE t.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\" AND c.depth OPERATOR(pg_catalog.<) 32) \
    SELECT cols.attname::pg_catalog.text, cols.attnum::pg_catalog.int4, \
      ((cols.attnotnull OR coalesce(pg_catalog.bool_or(t.typnotnull), false)) AND NOT cols.atthasdef \
        AND cols.attidentity OPERATOR(pg_catalog.=) ''::pg_catalog.\"char\" AND cols.attgenerated OPERATOR(pg_catalog.=) ''::pg_catalog.\"char\" \
        AND NOT coalesce(pg_catalog.bool_or(t.typdefaultbin IS NOT NULL), false)) AS required \
    FROM cols LEFT JOIN chain ON chain.attnum OPERATOR(pg_catalog.=) cols.attnum \
      LEFT JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) chain.typ AND t.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\" \
    GROUP BY cols.attname, cols.attnum, cols.attnotnull, cols.atthasdef, cols.attidentity, cols.attgenerated ORDER BY cols.attnum"
);
/// Every column of a relation the parse names, by name, so provenance and `NOT NULL` are settled
/// without a second round for the tables the statement itself reads. `$1` is the relation's name
/// as the statement writes it, schema-qualified or resolved through the search path
/// ([`RelationQuery`]). The fifth column is a view's defining SELECT, on its first column; a
/// materialized view has none here, since its rows are those of its last REFRESH, which the
/// tables' constraints of today say nothing of: it is a stored relation, its columns nullable and
/// its keys its own unique indexes. The fourth column is the `NOT NULL` a write meets, which checks every new row
/// whether or not the constraint is valid; the seventh is the one a read may trust (see
/// `not_null_rows`); the eighth, whether the column holds what is written to it, which a
/// generated column does not; the ninth, the relation's name as `$1` gives it; the tenth and the
/// eleventh, the column's type and its type modifier (`numeric(10,2)`'s), which a parameter
/// written whole to it takes. Last is a single-column primary key's qualified name and type, on that
/// column and on each unambiguous foreign key to it. A key serving both roles is neither.
/// A NOT ENFORCED constraint cannot be validated (pg_constraint.c, CreateConstraintEntry).
/// A partitioned parent's key covers its partitions, unlike plain inheritance. The copies
/// of a foreign key Postgres makes for the partitions aren't competing keys. From PostgreSQL 18 each
/// NOT NULL is a constraint too, so the lookup names the kinds it wants: it would otherwise look for
/// a key from every column's.
pub const RELATION_COLUMNS_QUERY: RelationQuery = RelationQuery::new(concat!(
    "SELECT c.oid::pg_catalog.int8, c.relname::pg_catalog.text, a.attnum::pg_catalog.int4, a.attnotnull, \
    CASE WHEN c.relkind OPERATOR(pg_catalog.=) 'v'::pg_catalog.\"char\" AND a.attnum OPERATOR(pg_catalog.=) 1 THEN pg_catalog.pg_get_viewdef(c.oid) END, \
    a.attname::pg_catalog.text, a.attnotnull AND ",
    not_null_rows!("c.oid", "a.attname"),
    ", a.attgenerated OPERATOR(pg_catalog.=) ''::pg_catalog.\"char\", x.name, a.atttypid::pg_catalog.int8, a.atttypmod, \
    (SELECT ARRAY[ns.nspname::pg_catalog.text, t.relname::pg_catalog.text, b.attname::pg_catalog.text, pg_catalog.textin(pg_catalog.oidout(b.atttypid))] \
     FROM pg_catalog.pg_constraint k \
     JOIN pg_catalog.pg_class t ON t.oid OPERATOR(pg_catalog.=) (CASE WHEN k.contype OPERATOR(pg_catalog.=) 'f'::pg_catalog.\"char\" THEN k.confrelid ELSE k.conrelid END) \
     JOIN pg_catalog.pg_namespace ns ON ns.oid OPERATOR(pg_catalog.=) t.relnamespace \
     JOIN pg_catalog.pg_constraint p ON p.conrelid OPERATOR(pg_catalog.=) t.oid AND p.contype OPERATOR(pg_catalog.=) 'p'::pg_catalog.\"char\" \
     JOIN pg_catalog.pg_attribute b ON b.attrelid OPERATOR(pg_catalog.=) t.oid AND b.attnum OPERATOR(pg_catalog.=) p.conkey[1] \
     WHERE k.conrelid OPERATOR(pg_catalog.=) c.oid AND k.contype OPERATOR(pg_catalog.=) ANY ('{p,f}'::pg_catalog.\"char\"[]) \
       AND k.conkey[1] OPERATOR(pg_catalog.=) a.attnum AND k.conkey[2] IS NULL AND k.convalidated \
       AND (k.oid OPERATOR(pg_catalog.=) p.oid OR (k.contype OPERATOR(pg_catalog.=) 'f'::pg_catalog.\"char\" AND k.confkey[1] OPERATOR(pg_catalog.=) b.attnum)) \
       AND p.conkey[2] IS NULL AND p.convalidated AND k.conparentid OPERATOR(pg_catalog.=) '0'::pg_catalog.oid \
       AND c.relkind OPERATOR(pg_catalog.=) ANY ('{r,p}'::pg_catalog.\"char\"[]) AND t.relkind OPERATOR(pg_catalog.=) ANY ('{r,p}'::pg_catalog.\"char\"[]) \
       AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_inherits i WHERE i.inhrelid OPERATOR(pg_catalog.=) c.oid OR i.inhrelid OPERATOR(pg_catalog.=) t.oid \
         OR (c.relkind OPERATOR(pg_catalog.=) 'r'::pg_catalog.\"char\" AND i.inhparent OPERATOR(pg_catalog.=) c.oid) \
         OR (t.relkind OPERATOR(pg_catalog.=) 'r'::pg_catalog.\"char\" AND i.inhparent OPERATOR(pg_catalog.=) t.oid)) \
       AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_constraint f WHERE f.conrelid OPERATOR(pg_catalog.=) c.oid AND f.oid OPERATOR(pg_catalog.<>) k.oid \
         AND f.conparentid OPERATOR(pg_catalog.=) '0'::pg_catalog.oid \
         AND (f.contype OPERATOR(pg_catalog.=) 'f'::pg_catalog.\"char\" OR (f.contype OPERATOR(pg_catalog.=) 'p'::pg_catalog.\"char\" AND f.conkey[2] IS NULL)) \
         AND a.attnum OPERATOR(pg_catalog.=) ANY (f.conkey)) \
       AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_constraint f WHERE f.conrelid OPERATOR(pg_catalog.=) t.oid AND f.contype OPERATOR(pg_catalog.=) 'f'::pg_catalog.\"char\" \
         AND b.attnum OPERATOR(pg_catalog.=) ANY (f.conkey))) FROM ",
    cardinality::relation!("x"),
    " JOIN pg_catalog.pg_class c ON c.oid OPERATOR(pg_catalog.=) ",
    cardinality::relation_named!("x.name"),
    " JOIN pg_catalog.pg_attribute a ON a.attrelid OPERATOR(pg_catalog.=) c.oid AND a.attnum OPERATOR(pg_catalog.>) 0 AND NOT a.attisdropped"
));
/// What the catalog says of the names the expression rules read ([`crate::infer::Trust`]): `$1` is
/// `text[]` of operator names, `$2` the `text[]` of function names. Each row is `(what, a name, an
/// `int8[]` of type oids, two `int8`s)`:
///
/// - `user b`, `user l`, `user f`: an infix operator, a prefix one or a function of a user's or an
///   extension's (an oid from 16384 on) of one of those names, with its argument types, how many
///   of them have defaults, and its bits: 1 variadic, 2 returns a set, 4 volatile, 8 not an
///   aggregate. Only one some built-in type converts to at an argument, or that takes no
///   argument, a default or a variadic one: the others are `opaque b`, `opaque l`, `opaque f`,
///   one row per name and number of arguments, the bits or-ed, which only a call of untyped
///   operands may reach.
/// - `builtin b`, `builtin l`, `builtin f`: a built-in overload of a name a user also defined,
///   whose arguments are all among the common types below, with the type it returns and how
///   many of its arguments have defaults. A function's also where `implicit` has a row, since a
///   call of any name then resolves by its arguments' types, a call among them included.
/// - `returns`: a function name of those (the second column) every built-in overload of which
///   returns one type, with that type.
/// - `reach`: per argument type of a user's overload (the fourth column), the built-in types the
///   server converts to it implicitly (`can_coerce_type`): the same base type, an implicit cast
///   between the base types, an array of elements that convert so, and for a polymorphic type
///   every type it takes; `any` is an argument type every type is taken to convert to; `total` an infix
///   operator of an extension's, with its argument types, that is NULL only for a NULL: a strict one a
///   btree operator family orders by, or the negator of one, whose NULL an index would refuse, or one
///   that runs a function of the server's own, as citext's LIKE does, which the search path finds and no
///   other operator of the name takes a domain over its types before; `base`
///   is such an argument type that is a domain (the fourth column) beside its base type (the
///   fifth), which is the type the server reports a column of the domain as.
/// - `key`: a type of a user's (the fourth column) that a column of a unique index has, and
///   whether (1, else 0) the `=` an untyped value beside such a column resolves to, the visible one
///   of exactly that type, or else of a domain's base type, is the btree equality of the operator
///   family of every unique index's key of that type (`pg_amop`): only then does `col = 'x'` pin
///   such a key. An enum's, or a domain's over one, is the built-in `=(anyenum, anyenum)` where no
///   `=` of a user's takes the enum, exactly, through a domain over it or by a polymorphic
///   argument, and no implicit cast converts it.
/// - `implicit`: a type a user's implicit cast function converts to a built-in type: a built-in
///   one, by its base type or its elements as the server reads them, or a type of a user's, a
///   composite, an enum or an extension's, as the cast names it.
/// - `converts`: an implicit cast of a user's by a function between two types of one category, its
///   source type (the fourth column) beside its target (the fifth), as the cast names them, and
///   `array` (the second) where the source is an array type: Postgres runs one where it converts a
///   value to the common type of several (`coalesce`, `CASE`, `ARRAY[…]`, `UNION`), which it picks
///   only among types of one category. `converts across`: the same between types of two
///   categories, which it runs only on the elements of arrays it converts, every array type being
///   of one category. `converts items`: every array type whose elements are of the source type, or
///   of a domain over it, beside every one of the target's, which the server converts element by
///   element through it.
/// - `through`: a function name (the second column) every built-in overload of which takes each
///   argument as it is, of any type (`anyelement`, `anyarray`, `anynonarray`, `anyenum`,
///   `anyrange`, `anymultirange`, `"any"`, `record`, `record[]`), so no implicit cast runs on one:
///   the `anycompatible` family, which converts its arguments to a common type, is not one.
/// - `rows`: every built-in type that is a row (the third column): a catalog's row type, `record`,
///   or a domain over a row type. `scalars`: every type of a user's that is no row and no array (the
///   third column): a base type, an enum, a range, a multirange, or a domain over one of them. A
///   call of one argument over a row may read a column of it (`ParseFuncOrColumn`).
/// - `enums`: every enum (the third column) no cast is from and no argument of a user's overload takes, by
///   its own type, a domain over it or a pseudo-type: an operator over a value of one, or a cast of it, is a
///   built-in one.
/// - `column`: a function name (the second column) that some row type, a table's, a view's or a
///   composite type's, has an attribute of, or that names an OUT, INOUT or TABLE parameter of some
///   function, a column of the rows it returns: such a call over such a row is that column.
/// - `type`: a function name a user's type also has, a row type (a table's, a view's or a composite
///   type) aside: a call of one argument may be a cast to such a type, and never to a row's
///   (`FuncNameAsType`).
/// - `cast`: a type a cast may target and keep its argument's nullability, with its oid: a
///   built-in one, or a type of a user's, an array type included, that no other type has the name
///   of; no user's type has a built-in one's name, and no user's cast function targets it. A
///   domain, with the oid of the type its cast converts to: the ultimate base type, domains over
///   domains resolved, or that base's element type, domains resolved, where the base is an array.
///   Where the base is an array the row also names that array type, the cast converting each
///   element, as a cast to an array type does. Listed where each of those types is one of these,
///   by the same tests of its name and its casts, a domain having no cast of its own. An array
///   type's row names itself as that array and its element type, domains resolved, as the type its
///   cast converts each element to, however the cast spells it (`int4[]` or `_int4`).
/// - `cast from`: a built-in type no user's type has the name of, but a user's cast function
///   targets, with its oid and the built-in types that function's source is the base type of: a
///   cast to it from any other built-in type is a built-in one.
/// - `version`, the server version number, which sets the JSON constructors available, what a
///   cast of JSON null does, which aggregates are built in and what `JSON_ARRAY(query)` returns over no rows.
/// - `deterministic`, from a database that holds no nondeterministic collation ([`DETERMINISTIC_ONLY`]).
/// - `path cast`, from a database where a user's implicit cast, of any method, converts some type
///   to `path`, with those types: a `+` over a path and a value of one of them can be `path +
///   path` ([`PATHS_CAST_FROM`]).
///
/// Every operator, function and type the query calls or names is spelled as `pg_catalog`'s
/// (`OPERATOR(pg_catalog.=)`, parenthesized, since that spelling takes no operator's precedence):
/// a user's of the same name, which a search path naming `pg_catalog` after its schema puts first,
/// never answers it. Every call in it, of a function or an operator, is an exact match of a
/// built-in that takes no polymorphic argument (`generate_series` of two `int4`s, `bit_or` of an
/// `int4`, `to_number` and `current_setting` of `text`, the comparisons of two `oid`s): an
/// overload created in `pg_catalog` itself, as an extension whose control file names that schema
/// may, cannot be a closer match, and one of the same types cannot be created beside it. So an
/// array is read by its subscripts and built with `ARRAY(SELECT …)`, never through `unnest`,
/// `cardinality`, `array_agg` or `<@`. Every conversion in it is one a built-in `pg_cast` row
/// makes (`oid` to `int8`, an `oid` written as one), never one through text or between arrays,
/// which have no such row and so may be a user's `CREATE CAST`, and every one is written: an operand
/// the server converts on its own (a `regproc` beside an `oid`) matches no built-in exactly, and an
/// operator of exactly its types created in `pg_catalog` would be the closer match.
pub const TRUST_QUERY: &str = "WITH RECURSIVE \
    domains(t, b, depth) AS (SELECT t.oid, t.typbasetype, 1 FROM pg_catalog.pg_type t WHERE t.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\" \
    UNION ALL SELECT d.t, t.typbasetype, d.depth OPERATOR(pg_catalog.+) 1 FROM domains d JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) d.b AND t.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\" \
    WHERE d.depth OPERATOR(pg_catalog.<) 32), \
    bases(t, b) AS (SELECT d.t, d.b FROM domains d JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) d.b AND t.typtype OPERATOR(pg_catalog.<>) 'd'::pg_catalog.\"char\"), \
    users(kind, name, args, n, defaults, flags) AS ( \
    SELECT o.oprkind::pg_catalog.text, o.oprname::pg_catalog.text, \
    CASE WHEN o.oprleft OPERATOR(pg_catalog.=) '0'::pg_catalog.oid THEN ARRAY[o.oprright::pg_catalog.int8] WHEN o.oprright OPERATOR(pg_catalog.=) '0'::pg_catalog.oid THEN ARRAY[o.oprleft::pg_catalog.int8] \
    ELSE ARRAY[o.oprleft::pg_catalog.int8, o.oprright::pg_catalog.int8] END, \
    CASE WHEN o.oprleft OPERATOR(pg_catalog.=) '0'::pg_catalog.oid OR o.oprright OPERATOR(pg_catalog.=) '0'::pg_catalog.oid THEN 1 ELSE 2 END, \
    0, coalesce((p.proretset::pg_catalog.int4 OPERATOR(pg_catalog.*) 2) OPERATOR(pg_catalog.+) ((p.provolatile OPERATOR(pg_catalog.=) 'v'::pg_catalog.\"char\")::pg_catalog.int4 OPERATOR(pg_catalog.*) 4), 6) \
    FROM pg_catalog.pg_operator o LEFT JOIN pg_catalog.pg_proc p ON p.oid OPERATOR(pg_catalog.=) o.oprcode::pg_catalog.oid \
    WHERE o.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND o.oprname::pg_catalog.text OPERATOR(pg_catalog.=) ANY ($1::pg_catalog.text[]) \
    UNION ALL SELECT 'f', p.proname::pg_catalog.text, \
    ARRAY(SELECT p.proargtypes[i]::pg_catalog.int8 FROM pg_catalog.generate_series(0, p.pronargs OPERATOR(pg_catalog.-) 1) AS i ORDER BY i), \
    p.pronargs::pg_catalog.int4, p.pronargdefaults, \
    (p.provariadic OPERATOR(pg_catalog.<>) '0'::pg_catalog.oid)::pg_catalog.int4 OPERATOR(pg_catalog.+) (p.proretset::pg_catalog.int4 OPERATOR(pg_catalog.*) 2) \
    OPERATOR(pg_catalog.+) ((p.provolatile OPERATOR(pg_catalog.=) 'v'::pg_catalog.\"char\")::pg_catalog.int4 OPERATOR(pg_catalog.*) 4) OPERATOR(pg_catalog.+) ((p.prokind OPERATOR(pg_catalog.<>) 'a'::pg_catalog.\"char\")::pg_catalog.int4 OPERATOR(pg_catalog.*) 8) \
    FROM pg_catalog.pg_proc p WHERE p.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND p.proname::pg_catalog.text OPERATOR(pg_catalog.=) ANY ($2::pg_catalog.text[])), \
    targets(u, b) AS (SELECT DISTINCT a.u, coalesce(x.b, a.u) FROM (SELECT u.args[i]::pg_catalog.oid AS u FROM users u CROSS JOIN LATERAL pg_catalog.generate_series(1, u.n) AS i) a \
    LEFT JOIN bases x ON x.t OPERATOR(pg_catalog.=) a.u), \
    sources(s, b) AS (SELECT t.oid, coalesce(x.b, t.oid) FROM pg_catalog.pg_type t LEFT JOIN bases x ON x.t OPERATOR(pg_catalog.=) t.oid \
    WHERE t.oid OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid AND (t.typtype OPERATOR(pg_catalog.<>) 'p'::pg_catalog.\"char\" OR t.oid OPERATOR(pg_catalog.=) ANY ('{2249,2287}'::pg_catalog.oid[]))), \
    arrays(t, e) AS NOT MATERIALIZED (SELECT t.oid, coalesce(x.b, t.typelem) FROM pg_catalog.pg_type t LEFT JOIN bases x ON x.t OPERATOR(pg_catalog.=) t.typelem \
    WHERE t.typelem OPERATOR(pg_catalog.<>) '0'::pg_catalog.oid AND t.typlen OPERATOR(pg_catalog.=) (-1)), \
    reach(u, s) AS ( \
    SELECT g.u, s.s FROM targets g JOIN sources s ON s.b OPERATOR(pg_catalog.=) g.b \
    UNION SELECT g.u, s.s FROM targets g JOIN pg_catalog.pg_cast c ON c.casttarget OPERATOR(pg_catalog.=) g.b AND c.castcontext OPERATOR(pg_catalog.=) 'i'::pg_catalog.\"char\" \
    JOIN sources s ON s.b OPERATOR(pg_catalog.=) c.castsource \
    UNION SELECT i.u, s.s FROM (SELECT g.u, g.b, ga.e FROM targets g JOIN arrays ga ON ga.t OPERATOR(pg_catalog.=) g.b \
      UNION ALL SELECT g.u, g.b, c.castsource FROM targets g JOIN arrays ga ON ga.t OPERATOR(pg_catalog.=) g.b \
      JOIN pg_catalog.pg_cast c ON c.casttarget OPERATOR(pg_catalog.=) ga.e AND c.castcontext OPERATOR(pg_catalog.=) 'i'::pg_catalog.\"char\") i \
    JOIN arrays sa ON sa.e OPERATOR(pg_catalog.=) i.e JOIN sources s ON s.b OPERATOR(pg_catalog.=) sa.t \
    WHERE NOT EXISTS (SELECT 1 FROM pg_catalog.pg_cast c WHERE c.castsource OPERATOR(pg_catalog.=) s.b AND c.casttarget OPERATOR(pg_catalog.=) i.b) \
    UNION SELECT g.u, s.s FROM targets g JOIN sources s ON true JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) s.b \
    WHERE CASE WHEN g.u OPERATOR(pg_catalog.=) ANY ('{2277,5078}'::pg_catalog.oid[]) THEN s.b OPERATOR(pg_catalog.=) ANY (SELECT a.t FROM arrays a) \
    WHEN g.u OPERATOR(pg_catalog.=) ANY ('{2776,5079}'::pg_catalog.oid[]) THEN NOT (s.b OPERATOR(pg_catalog.=) ANY (SELECT a.t FROM arrays a)) \
    WHEN g.u OPERATOR(pg_catalog.=) '3500'::pg_catalog.oid THEN t.typtype OPERATOR(pg_catalog.=) 'e'::pg_catalog.\"char\" \
    WHEN g.u OPERATOR(pg_catalog.=) ANY ('{3831,5080}'::pg_catalog.oid[]) THEN t.typtype OPERATOR(pg_catalog.=) 'r'::pg_catalog.\"char\" \
    WHEN g.u OPERATOR(pg_catalog.=) ANY ('{4537,4538}'::pg_catalog.oid[]) THEN t.typtype OPERATOR(pg_catalog.=) 'm'::pg_catalog.\"char\" \
    WHEN g.u OPERATOR(pg_catalog.=) '2249'::pg_catalog.oid THEN t.typtype OPERATOR(pg_catalog.=) 'c'::pg_catalog.\"char\" OR s.s OPERATOR(pg_catalog.=) '2249'::pg_catalog.oid \
    WHEN g.u OPERATOR(pg_catalog.=) '2287'::pg_catalog.oid THEN s.s OPERATOR(pg_catalog.=) '2287'::pg_catalog.oid OR t.typelem OPERATOR(pg_catalog.=) ANY (SELECT c.oid FROM pg_catalog.pg_type c WHERE c.typtype OPERATOR(pg_catalog.=) 'c'::pg_catalog.\"char\") \
    ELSE false END), \
    pseudo(u) AS (SELECT g.u FROM targets g JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) g.u \
    WHERE t.typtype OPERATOR(pg_catalog.=) 'p'::pg_catalog.\"char\" AND NOT (g.u OPERATOR(pg_catalog.=) ANY ('{2277,5078,2776,5079,3500,3831,5080,4537,4538,2249,2287}'::pg_catalog.oid[]))), \
    reached(kind, name, args, n, defaults, flags, reached) AS (SELECT u.*, \
    u.defaults OPERATOR(pg_catalog.>) 0 OR (u.flags OPERATOR(pg_catalog.&) 1) OPERATOR(pg_catalog.=) 1 OR u.n OPERATOR(pg_catalog.=) 0 \
    OR EXISTS (SELECT 1 FROM pg_catalog.generate_series(1, u.n) AS i \
    WHERE u.args[i]::pg_catalog.oid OPERATOR(pg_catalog.=) ANY (SELECT r.u FROM reach r UNION ALL SELECT p.u FROM pseudo p)) \
    FROM users u), \
    converting AS (SELECT c.oid FROM pg_catalog.pg_cast c WHERE c.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND c.castcontext OPERATOR(pg_catalog.=) 'i'::pg_catalog.\"char\" \
    AND c.castmethod OPERATOR(pg_catalog.=) 'f'::pg_catalog.\"char\" AND c.casttarget OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid) \
    SELECT 'user '::pg_catalog.text OPERATOR(pg_catalog.||) r.kind, r.name, r.args, r.defaults::pg_catalog.int8, r.flags::pg_catalog.int8 FROM reached r WHERE r.reached \
    UNION ALL SELECT 'opaque '::pg_catalog.text OPERATOR(pg_catalog.||) r.kind, r.name, NULL, r.n::pg_catalog.int8, pg_catalog.bit_or(r.flags)::pg_catalog.int8 FROM reached r \
    WHERE NOT r.reached GROUP BY r.kind, r.name, r.n \
    UNION ALL SELECT 'builtin '::pg_catalog.text OPERATOR(pg_catalog.||) o.oprkind::pg_catalog.text, o.oprname::pg_catalog.text, \
    CASE WHEN o.oprleft OPERATOR(pg_catalog.=) '0'::pg_catalog.oid THEN ARRAY[o.oprright::pg_catalog.int8] ELSE ARRAY[o.oprleft::pg_catalog.int8, o.oprright::pg_catalog.int8] END, o.oprresult::pg_catalog.int8, NULL \
    FROM pg_catalog.pg_operator o WHERE o.oid OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid AND o.oprname::pg_catalog.text OPERATOR(pg_catalog.=) ANY (SELECT r.name FROM reached r WHERE r.kind OPERATOR(pg_catalog.<>) 'f'::pg_catalog.text) \
    AND o.oprkind OPERATOR(pg_catalog.=) ANY ('{b,l}'::pg_catalog.\"char\"[]) \
    AND (o.oprleft OPERATOR(pg_catalog.=) '0'::pg_catalog.oid OR o.oprleft OPERATOR(pg_catalog.=) ANY ('{25,1043,1042,19,18,21,23,20,1700,700,701,16,2950,17,1082,1083,1266,1114,1184,1186,114,3802,26,869,650,829,774,790,1560,1562,142,3614,3615}'::pg_catalog.oid[])) AND o.oprright OPERATOR(pg_catalog.=) ANY ('{25,1043,1042,19,18,21,23,20,1700,700,701,16,2950,17,1082,1083,1266,1114,1184,1186,114,3802,26,869,650,829,774,790,1560,1562,142,3614,3615}'::pg_catalog.oid[]) \
    UNION ALL SELECT 'builtin f', p.proname::pg_catalog.text, \
    ARRAY(SELECT p.proargtypes[i]::pg_catalog.int8 FROM pg_catalog.generate_series(0, p.pronargs OPERATOR(pg_catalog.-) 1) AS i ORDER BY i), p.prorettype::pg_catalog.int8, p.pronargdefaults::pg_catalog.int8 \
    FROM pg_catalog.pg_proc p WHERE p.oid OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid AND (p.proname::pg_catalog.text OPERATOR(pg_catalog.=) ANY (SELECT r.name FROM reached r WHERE r.kind OPERATOR(pg_catalog.=) 'f'::pg_catalog.text) OR (p.proname::pg_catalog.text OPERATOR(pg_catalog.=) ANY ($2::pg_catalog.text[]) AND EXISTS (SELECT 1 FROM converting))) \
    AND p.provariadic OPERATOR(pg_catalog.=) '0'::pg_catalog.oid \
    AND NOT EXISTS (SELECT 1 FROM pg_catalog.generate_series(0, p.pronargs OPERATOR(pg_catalog.-) 1) AS i WHERE NOT (p.proargtypes[i] OPERATOR(pg_catalog.=) ANY ('{25,1043,1042,19,18,21,23,20,1700,700,701,16,2950,17,1082,1083,1266,1114,1184,1186,114,3802,26,869,650,829,774,790,1560,1562,142,3614,3615}'::pg_catalog.oid[]))) \
    UNION ALL SELECT DISTINCT 'returns', p.proname::pg_catalog.text, NULL::pg_catalog.int8[], p.prorettype::pg_catalog.int8, NULL::pg_catalog.int8 \
    FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) p.prorettype WHERE p.oid OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid AND (p.proname::pg_catalog.text OPERATOR(pg_catalog.=) ANY (SELECT r.name FROM reached r WHERE r.kind OPERATOR(pg_catalog.=) 'f'::pg_catalog.text) OR (p.proname::pg_catalog.text OPERATOR(pg_catalog.=) ANY ($2::pg_catalog.text[]) AND EXISTS (SELECT 1 FROM converting))) \
    AND t.typtype OPERATOR(pg_catalog.<>) 'p'::pg_catalog.\"char\" \
    AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_proc o WHERE o.oid OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid AND o.proname OPERATOR(pg_catalog.=) p.proname AND o.prorettype OPERATOR(pg_catalog.<>) p.prorettype) \
    UNION ALL SELECT 'reach', NULL, ARRAY(SELECT r.s::pg_catalog.int8 FROM reach r WHERE r.u OPERATOR(pg_catalog.=) g.u ORDER BY r.s), g.u::pg_catalog.int8, NULL FROM (SELECT DISTINCT r.u FROM reach r) g \
    UNION ALL SELECT 'any', NULL, NULL, p.u::pg_catalog.int8, NULL FROM pseudo p \
    UNION ALL SELECT 'total', o.oprname::pg_catalog.text, ARRAY[o.oprleft::pg_catalog.int8, o.oprright::pg_catalog.int8], NULL, NULL \
    FROM pg_catalog.pg_operator o JOIN pg_catalog.pg_proc p ON p.oid OPERATOR(pg_catalog.=) o.oprcode::pg_catalog.oid JOIN pg_catalog.pg_language l ON l.oid OPERATOR(pg_catalog.=) p.prolang \
    WHERE o.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND o.oprname::pg_catalog.text OPERATOR(pg_catalog.=) ANY ($1::pg_catalog.text[]) \
    AND o.oprkind OPERATOR(pg_catalog.=) 'b'::pg_catalog.\"char\" AND o.oprresult OPERATOR(pg_catalog.=) '16'::pg_catalog.oid AND p.proisstrict \
    AND EXISTS (SELECT 1 FROM pg_catalog.pg_depend d WHERE d.classid OPERATOR(pg_catalog.=) '2617'::pg_catalog.oid AND d.objid OPERATOR(pg_catalog.=) o.oid AND d.deptype OPERATOR(pg_catalog.=) 'e'::pg_catalog.\"char\") \
    AND (l.lanname OPERATOR(pg_catalog.=) 'internal'::pg_catalog.name OR (l.lanname OPERATOR(pg_catalog.=) 'c'::pg_catalog.name AND EXISTS (SELECT 1 FROM pg_catalog.pg_amop m \
      WHERE m.amopopr OPERATOR(pg_catalog.=) ANY (ARRAY[o.oid, o.oprnegate::pg_catalog.oid]) AND m.amopmethod OPERATOR(pg_catalog.=) '403'::pg_catalog.oid))) \
    AND pg_catalog.pg_operator_is_visible(o.oid) \
    AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_operator x LEFT JOIN bases l ON l.t OPERATOR(pg_catalog.=) x.oprleft LEFT JOIN bases r ON r.t OPERATOR(pg_catalog.=) x.oprright \
      WHERE x.oprname OPERATOR(pg_catalog.=) o.oprname AND x.oid OPERATOR(pg_catalog.<>) o.oid \
      AND coalesce(l.b, x.oprleft) OPERATOR(pg_catalog.=) o.oprleft AND coalesce(r.b, x.oprright) OPERATOR(pg_catalog.=) o.oprright) \
    UNION ALL SELECT 'base', NULL, NULL, g.u::pg_catalog.int8, g.b::pg_catalog.int8 FROM targets g WHERE g.u OPERATOR(pg_catalog.<>) g.b \
    UNION ALL SELECT 'key', NULL, NULL, y.c::pg_catalog.int8, (CASE WHEN y.r IS NOT NULL AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_index i \
        CROSS JOIN LATERAL pg_catalog.generate_series(0, i.indnkeyatts OPERATOR(pg_catalog.-) 1) AS k(n) \
        JOIN pg_catalog.pg_attribute a ON a.attrelid OPERATOR(pg_catalog.=) i.indrelid AND a.attnum OPERATOR(pg_catalog.=) i.indkey[k.n] \
        JOIN pg_catalog.pg_opclass oc ON oc.oid OPERATOR(pg_catalog.=) i.indclass[k.n] \
        WHERE i.indisunique AND a.atttypid OPERATOR(pg_catalog.=) y.c AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_amop m WHERE m.amopfamily OPERATOR(pg_catalog.=) oc.opcfamily \
          AND m.amoplefttype OPERATOR(pg_catalog.=) oc.opcintype AND m.amoprighttype OPERATOR(pg_catalog.=) oc.opcintype AND m.amopstrategy OPERATOR(pg_catalog.=) 3 AND m.amopopr OPERATOR(pg_catalog.=) y.r)) THEN 1 ELSE 0 END)::pg_catalog.int8 \
      FROM (SELECT c.c, coalesce((SELECT o.oid FROM pg_catalog.pg_operator o WHERE o.oprname OPERATOR(pg_catalog.=) '='::pg_catalog.name AND o.oprleft OPERATOR(pg_catalog.=) c.c AND o.oprright OPERATOR(pg_catalog.=) c.c \
          AND pg_catalog.pg_operator_is_visible(o.oid)), (SELECT o.oid FROM pg_catalog.pg_operator o JOIN bases x ON x.t OPERATOR(pg_catalog.=) c.c WHERE o.oprname OPERATOR(pg_catalog.=) '='::pg_catalog.name \
          AND o.oprleft OPERATOR(pg_catalog.=) x.b AND o.oprright OPERATOR(pg_catalog.=) x.b AND pg_catalog.pg_operator_is_visible(o.oid)), \
          (SELECT o.oid FROM pg_catalog.pg_operator o CROSS JOIN (SELECT coalesce((SELECT x.b FROM bases x WHERE x.t OPERATOR(pg_catalog.=) c.c), c.c) AS e) v \
          JOIN pg_catalog.pg_type et ON et.oid OPERATOR(pg_catalog.=) v.e AND et.typtype OPERATOR(pg_catalog.=) 'e'::pg_catalog.\"char\" \
          WHERE o.oid OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid AND o.oprname OPERATOR(pg_catalog.=) '='::pg_catalog.name \
          AND o.oprleft OPERATOR(pg_catalog.=) '3500'::pg_catalog.oid AND o.oprright OPERATOR(pg_catalog.=) '3500'::pg_catalog.oid \
          AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_operator u WHERE u.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND u.oprname OPERATOR(pg_catalog.=) '='::pg_catalog.name \
            AND (u.oprleft OPERATOR(pg_catalog.=) ANY (ARRAY[c.c, v.e, '2283'::pg_catalog.oid, '2776'::pg_catalog.oid, '3500'::pg_catalog.oid, '5077'::pg_catalog.oid, '5079'::pg_catalog.oid]) \
            OR u.oprright OPERATOR(pg_catalog.=) ANY (ARRAY[c.c, v.e, '2283'::pg_catalog.oid, '2776'::pg_catalog.oid, '3500'::pg_catalog.oid, '5077'::pg_catalog.oid, '5079'::pg_catalog.oid]) \
            OR u.oprleft OPERATOR(pg_catalog.=) ANY (SELECT x.t FROM bases x WHERE x.b OPERATOR(pg_catalog.=) v.e) \
            OR u.oprright OPERATOR(pg_catalog.=) ANY (SELECT x.t FROM bases x WHERE x.b OPERATOR(pg_catalog.=) v.e))) \
          AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_cast k WHERE k.castsource OPERATOR(pg_catalog.=) v.e AND k.castcontext OPERATOR(pg_catalog.=) 'i'::pg_catalog.\"char\"))) AS r \
        FROM (SELECT DISTINCT a.atttypid AS c FROM pg_catalog.pg_index i CROSS JOIN LATERAL pg_catalog.generate_series(0, i.indnkeyatts OPERATOR(pg_catalog.-) 1) AS k(n) \
          JOIN pg_catalog.pg_attribute a ON a.attrelid OPERATOR(pg_catalog.=) i.indrelid AND a.attnum OPERATOR(pg_catalog.=) i.indkey[k.n] \
          WHERE i.indisunique AND a.atttypid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid) c) y \
    UNION ALL SELECT 'rows', NULL, ARRAY(SELECT t.oid::pg_catalog.int8 FROM pg_catalog.pg_type t WHERE t.oid OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid \
    AND (t.typtype OPERATOR(pg_catalog.=) 'c'::pg_catalog.\"char\" OR t.oid OPERATOR(pg_catalog.=) '2249'::pg_catalog.oid OR EXISTS (SELECT 1 FROM bases x JOIN pg_catalog.pg_type b ON b.oid OPERATOR(pg_catalog.=) x.b \
    WHERE x.t OPERATOR(pg_catalog.=) t.oid AND b.typtype OPERATOR(pg_catalog.=) 'c'::pg_catalog.\"char\")) ORDER BY t.oid), NULL, NULL \
    UNION ALL SELECT 'scalars', NULL, ARRAY(SELECT t.oid::pg_catalog.int8 FROM pg_catalog.pg_type t WHERE t.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid \
    AND t.typcategory OPERATOR(pg_catalog.<>) 'A'::pg_catalog.\"char\" AND (t.typtype OPERATOR(pg_catalog.=) ANY ('{b,e,r,m}'::pg_catalog.\"char\"[]) OR EXISTS (SELECT 1 FROM bases x \
    JOIN pg_catalog.pg_type b ON b.oid OPERATOR(pg_catalog.=) x.b WHERE x.t OPERATOR(pg_catalog.=) t.oid AND b.typtype OPERATOR(pg_catalog.<>) 'c'::pg_catalog.\"char\")) ORDER BY t.oid), NULL, NULL \
    UNION ALL SELECT 'enums', NULL, ARRAY(SELECT e.oid::pg_catalog.int8 FROM pg_catalog.pg_type e WHERE e.typtype OPERATOR(pg_catalog.=) 'e'::pg_catalog.\"char\" \
    AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_cast c WHERE c.castsource OPERATOR(pg_catalog.=) e.oid) \
    AND NOT EXISTS (SELECT 1 FROM targets g WHERE g.b OPERATOR(pg_catalog.=) e.oid OR g.u OPERATOR(pg_catalog.=) ANY ('{2776,5079,3500}'::pg_catalog.oid[]) OR g.u OPERATOR(pg_catalog.=) ANY (SELECT p.u FROM pseudo p)) ORDER BY e.oid), NULL, NULL \
    UNION ALL SELECT 'column', a.attname::pg_catalog.text, NULL, NULL, NULL FROM pg_catalog.pg_attribute a \
    WHERE a.attnum OPERATOR(pg_catalog.>) '0'::pg_catalog.int2 AND NOT a.attisdropped AND a.attname::pg_catalog.text OPERATOR(pg_catalog.=) ANY ($2::pg_catalog.text[]) \
    AND EXISTS (SELECT 1 FROM pg_catalog.pg_type t WHERE t.typrelid OPERATOR(pg_catalog.=) a.attrelid) GROUP BY a.attname \
    UNION ALL SELECT 'column', x.name, NULL, NULL, NULL FROM (SELECT p.proargnames[i] AS name FROM pg_catalog.pg_proc p CROSS JOIN LATERAL pg_catalog.generate_series(1, 100) AS i \
    WHERE p.proargmodes IS NOT NULL AND p.proargmodes[i] OPERATOR(pg_catalog.=) ANY ('{o,b,t}'::pg_catalog.\"char\"[])) x \
    WHERE x.name OPERATOR(pg_catalog.=) ANY ($2::pg_catalog.text[]) GROUP BY x.name \
    UNION ALL SELECT 'implicit', NULL, NULL, s.s::pg_catalog.int8, NULL FROM sources s \
    WHERE EXISTS (SELECT 1 FROM pg_catalog.pg_cast c WHERE c.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND c.castcontext OPERATOR(pg_catalog.=) 'i'::pg_catalog.\"char\" AND c.castmethod OPERATOR(pg_catalog.=) 'f'::pg_catalog.\"char\" \
    AND c.casttarget OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid AND (c.castsource OPERATOR(pg_catalog.=) s.b OR c.castsource OPERATOR(pg_catalog.=) ANY (SELECT a.e FROM arrays a WHERE a.t OPERATOR(pg_catalog.=) s.b))) \
    UNION ALL SELECT 'implicit', NULL, NULL, c.castsource::pg_catalog.int8, NULL FROM pg_catalog.pg_cast c \
    WHERE c.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND c.castcontext OPERATOR(pg_catalog.=) 'i'::pg_catalog.\"char\" AND c.castmethod OPERATOR(pg_catalog.=) 'f'::pg_catalog.\"char\" \
    AND c.casttarget OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid AND c.castsource OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid \
    UNION ALL SELECT 'casts from', NULL, NULL, c.castsource::pg_catalog.int8, NULL FROM pg_catalog.pg_cast c \
    WHERE c.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND c.castcontext OPERATOR(pg_catalog.=) 'i'::pg_catalog.\"char\" AND c.casttarget OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid GROUP BY c.castsource \
    UNION ALL SELECT CASE WHEN s.typcategory OPERATOR(pg_catalog.=) t.typcategory THEN 'converts'::pg_catalog.text ELSE 'converts across'::pg_catalog.text END, \
    CASE WHEN c.castsource OPERATOR(pg_catalog.=) ANY (SELECT a.t FROM arrays a) THEN 'array'::pg_catalog.text END, NULL, \
    c.castsource::pg_catalog.int8, c.casttarget::pg_catalog.int8 FROM pg_catalog.pg_cast c \
    JOIN pg_catalog.pg_type s ON s.oid OPERATOR(pg_catalog.=) c.castsource JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) c.casttarget \
    WHERE c.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND c.castcontext OPERATOR(pg_catalog.=) 'i'::pg_catalog.\"char\" AND c.castmethod OPERATOR(pg_catalog.=) 'f'::pg_catalog.\"char\" \
    AND c.castsource OPERATOR(pg_catalog.<>) c.casttarget \
    UNION ALL SELECT 'converts items', NULL, NULL, sa.t::pg_catalog.int8, ta.t::pg_catalog.int8 FROM pg_catalog.pg_cast c \
    JOIN arrays sa ON sa.e OPERATOR(pg_catalog.=) c.castsource JOIN arrays ta ON ta.e OPERATOR(pg_catalog.=) c.casttarget \
    WHERE c.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND c.castcontext OPERATOR(pg_catalog.=) 'i'::pg_catalog.\"char\" AND c.castmethod OPERATOR(pg_catalog.=) 'f'::pg_catalog.\"char\" \
    AND c.castsource OPERATOR(pg_catalog.<>) c.casttarget \
    UNION ALL SELECT 'through', p.proname::pg_catalog.text, NULL, NULL, NULL FROM pg_catalog.pg_proc p \
    WHERE p.oid OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid AND p.proname::pg_catalog.text OPERATOR(pg_catalog.=) ANY ($2::pg_catalog.text[]) GROUP BY p.proname \
    HAVING NOT pg_catalog.bool_or(EXISTS (SELECT 1 FROM pg_catalog.generate_series(0, p.pronargs OPERATOR(pg_catalog.-) 1) AS i \
    WHERE NOT (p.proargtypes[i] OPERATOR(pg_catalog.=) ANY ('{2283,2277,2776,3500,3831,4537,2276,2249,2287}'::pg_catalog.oid[])))) \
    UNION ALL SELECT 'type', t.typname::pg_catalog.text, NULL, NULL, NULL FROM pg_catalog.pg_type t \
    WHERE t.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND t.typname::pg_catalog.text OPERATOR(pg_catalog.=) ANY ($2::pg_catalog.text[]) AND t.typrelid OPERATOR(pg_catalog.=) '0'::pg_catalog.oid \
    UNION ALL SELECT 'cast', t.typname::pg_catalog.text, \
    CASE WHEN a.t IS NOT NULL THEN ARRAY[a.t::pg_catalog.int8] END, \
    t.oid::pg_catalog.int8, \
    coalesce(a.e, d.b)::pg_catalog.int8 FROM pg_catalog.pg_type t \
    LEFT JOIN bases d ON d.t OPERATOR(pg_catalog.=) t.oid \
    LEFT JOIN arrays a ON a.t OPERATOR(pg_catalog.=) CASE WHEN t.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\" THEN d.b ELSE t.oid END \
    WHERE ((t.oid OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid AND t.typnamespace OPERATOR(pg_catalog.=) '11'::pg_catalog.oid \
    AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_type u WHERE u.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND u.typname OPERATOR(pg_catalog.=) t.typname)) \
    OR (t.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND t.typtype OPERATOR(pg_catalog.=) ANY ('{b,c,e,m,r}'::pg_catalog.\"char\"[]) \
    AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_type u WHERE u.oid OPERATOR(pg_catalog.<>) t.oid AND u.typname OPERATOR(pg_catalog.=) t.typname)) \
    OR (t.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND t.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\" \
    AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_type u WHERE u.oid OPERATOR(pg_catalog.<>) t.oid AND u.typname OPERATOR(pg_catalog.=) t.typname) \
    AND EXISTS (SELECT 1 FROM bases s JOIN pg_catalog.pg_type b ON b.oid OPERATOR(pg_catalog.=) s.b LEFT JOIN arrays a ON a.t OPERATOR(pg_catalog.=) b.oid JOIN pg_catalog.pg_type c ON c.oid OPERATOR(pg_catalog.=) coalesce(a.e, b.oid) WHERE s.t OPERATOR(pg_catalog.=) t.oid \
    AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_type u WHERE u.oid OPERATOR(pg_catalog.<>) b.oid AND u.typname OPERATOR(pg_catalog.=) b.typname) \
    AND (b.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid OR b.typnamespace OPERATOR(pg_catalog.=) '11'::pg_catalog.oid) \
    AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_cast k WHERE k.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND k.casttarget OPERATOR(pg_catalog.=) b.oid AND k.castmethod OPERATOR(pg_catalog.=) 'f'::pg_catalog.\"char\") \
    AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_type u WHERE u.oid OPERATOR(pg_catalog.<>) c.oid AND u.typname OPERATOR(pg_catalog.=) c.typname) \
    AND (c.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid OR c.typnamespace OPERATOR(pg_catalog.=) '11'::pg_catalog.oid) \
    AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_cast k WHERE k.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND k.casttarget OPERATOR(pg_catalog.=) c.oid AND k.castmethod OPERATOR(pg_catalog.=) 'f'::pg_catalog.\"char\")))) \
    AND (t.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\" OR NOT EXISTS (SELECT 1 FROM pg_catalog.pg_cast c WHERE c.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND c.casttarget OPERATOR(pg_catalog.=) t.oid AND c.castmethod OPERATOR(pg_catalog.=) 'f'::pg_catalog.\"char\")) \
    UNION ALL SELECT 'cast from', t.typname::pg_catalog.text, \
    ARRAY(SELECT DISTINCT s.s::pg_catalog.int8 FROM pg_catalog.pg_cast c JOIN sources s ON s.b OPERATOR(pg_catalog.=) c.castsource \
    WHERE c.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND c.casttarget OPERATOR(pg_catalog.=) t.oid AND c.castmethod OPERATOR(pg_catalog.=) 'f'::pg_catalog.\"char\"), t.oid::pg_catalog.int8, NULL \
    FROM pg_catalog.pg_type t \
    WHERE t.oid OPERATOR(pg_catalog.<) '16384'::pg_catalog.oid AND t.typnamespace OPERATOR(pg_catalog.=) '11'::pg_catalog.oid \
    AND EXISTS (SELECT 1 FROM pg_catalog.pg_cast c WHERE c.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND c.casttarget OPERATOR(pg_catalog.=) t.oid AND c.castmethod OPERATOR(pg_catalog.=) 'f'::pg_catalog.\"char\") \
    AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_type u WHERE u.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid AND u.typname OPERATOR(pg_catalog.=) t.typname) \
    UNION ALL SELECT 'version', pg_catalog.current_setting('server_version_num'::pg_catalog.text), NULL, NULL, NULL \
    UNION ALL SELECT 'deterministic', NULL, NULL, NULL, NULL \
    WHERE NOT EXISTS (SELECT 1 FROM pg_catalog.pg_collation c WHERE NOT c.collisdeterministic) \
    UNION ALL SELECT 'path cast', NULL, ARRAY(SELECT c.castsource::pg_catalog.int8 FROM pg_catalog.pg_cast c WHERE c.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid \
    AND c.casttarget OPERATOR(pg_catalog.=) '602'::pg_catalog.oid AND c.castcontext OPERATOR(pg_catalog.=) 'i'::pg_catalog.\"char\" ORDER BY 1), NULL, NULL \
    WHERE EXISTS (SELECT 1 FROM pg_catalog.pg_cast c WHERE c.oid OPERATOR(pg_catalog.>=) '16384'::pg_catalog.oid \
    AND c.casttarget OPERATOR(pg_catalog.=) '602'::pg_catalog.oid AND c.castcontext OPERATOR(pg_catalog.=) 'i'::pg_catalog.\"char\")";
/// The tag of [`TRUST_QUERY`]'s row that says the database holds no nondeterministic collation.
const DETERMINISTIC_ONLY: &str = "deterministic";
/// The tag of [`TRUST_QUERY`]'s row of the types a user's implicit cast converts to `path`.
const PATHS_CAST_FROM: &str = "path cast";

/// `$1` is a relation's name as the statement writes it ([`RelationQuery`]): one row per unique index of
/// it where it is a plain or a partitioned table, `(the name, the index's key columns with NULL for
/// a key part that is an expression, the index's predicate as the server prints it)`, and for such
/// a table with no unique index one row of the name beside NULLs. These are the indexes an `ON
/// CONFLICT (…)` may infer as its arbiter (the planner's `infer_arbiter_indexes`), and more: an
/// invalid one is listed too, so a missing row is a missing index. The index of a key `WITHOUT
/// OVERLAPS` (PostgreSQL 18) is unique by name and an exclusion constraint in fact, which the
/// planner infers for no column list, so it is none of them. A view, whose write goes to another
/// relation, has no row.
pub const ARBITERS_QUERY: RelationQuery = RelationQuery::new(concat!(
    "SELECT x.name, \
      CASE WHEN i.indexrelid IS NOT NULL THEN ARRAY(SELECT a.attname::pg_catalog.text \
        FROM pg_catalog.generate_series(0, i.indnkeyatts::pg_catalog.int4 OPERATOR(pg_catalog.-) 1) AS k \
        LEFT JOIN pg_catalog.pg_attribute a ON a.attrelid OPERATOR(pg_catalog.=) i.indrelid AND a.attnum OPERATOR(pg_catalog.=) i.indkey[k] \
          AND i.indkey[k] OPERATOR(pg_catalog.>) 0 \
        ORDER BY k) END, \
      pg_catalog.pg_get_expr(i.indpred, i.indrelid, true) \
    FROM ",
    cardinality::relation!("x"),
    " JOIN pg_catalog.pg_class c ON c.oid OPERATOR(pg_catalog.=) ",
    cardinality::relation_named!("x.name"),
    " AND c.relkind OPERATOR(pg_catalog.=) ANY ('{r,p}'::pg_catalog.\"char\"[]) \
    LEFT JOIN pg_catalog.pg_index i ON i.indrelid OPERATOR(pg_catalog.=) c.oid AND i.indisunique AND NOT i.indisexclusion"
));

/// The analysis of a Postgres statement as its author wrote it: lexed, its structured parameters
/// expanded, and replayed through `host`. The direct entry for a host that links this crate.
pub fn analyze(sql: &str, host: &Host) -> Lazy<Analysis> {
    host.on_engine_stack(|host| analyze_here(sql, host))
}

fn analyze_here(sql: &str, host: &Host) -> Lazy<Analysis> {
    // Postgres types every use of `$1` as one parameter, which a cast or a column converts.
    let typing = crate::uses::Typing::Shared(&analyze::converted_at);
    // Every analysis of this round reads the session from the same answers.
    let session = Session::default();
    let mut analysis = crate::uses::analyze(sql, Dialect::Postgres, host, typing, &|sql| {
        crate::structured::analyze(sql, Dialect::Postgres, host, &|sql, marked, _| analyze_plain(sql, host, marked, &session), &|_, _| None, &|diagnostics| bare_of(sql, Dialect::Postgres, diagnostics))
    })?;
    let refused = row_value_diagnostics(sql, &analysis);
    analysis.diagnostics.extend(refused);
    Some(analysis)
}

/// Each parameter that is a row value. Postgres reads one by its fields' order, which the database a statement
/// runs on may have otherwise than this one, so no language takes one: a member of a `::row` is read by name.
/// Inside a range, or an array of arrays, one is read by its order even there.
fn row_value_diagnostics(sql: &str, analysis: &Analysis) -> Vec<Diagnostic> {
    let params = &analysis.params;
    let Ok(lexed) = lex::lex(sql, Dialect::Postgres) else { return Vec::new() };
    let numbered = |name: &str| name.starts_with(|c: char| c.is_ascii_digit());
    // A parameter's name in the row, and as the statement then reads it.
    let member = |name: &str| if numbered(name) { format!("value_{name}") } else { name.rsplit('.').next().unwrap_or(name).to_string() };
    let read = |name: &str| if name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') { format!("input.{name}") } else { format!("input.\"{name}\"") };
    // One row takes them all.
    let row: Vec<String> = params.iter().filter(|p| !read_from_text(&p.ty)).filter_map(|p| Some(format!("{} {}", member(&p.name), row_value(&p.ty)?))).collect();
    let row = row.join(", ");
    let insert = analysis.kind == Some(StatementKind::Insert) && sql.to_ascii_lowercase().contains("values");
    let mut out = Vec::new();
    for param in params {
        let Some(at) = lexed.placeholders.iter().find(|p| p.name == param.name) else { continue };
        let written = &sql[at.start..at.end];
        let mut refuse = |message: String| out.push(diag(message, at.start, at.end - at.start, crate::structured::CODE));
        let in_text = |what: String, row: String| format!("{what} is {row}, which holds a row value inside a range or an array of arrays, where Postgres reads it by position. Take it as jsonb, and build the value in the statement.");
        if let Some(of) = row_value(&param.ty) {
            refuse(if read_from_text(&param.ty) {
                in_text(format!("The parameter {written}"), of)
            } else {
                format!(
                    "The parameter {written} is a row value of {of}, which Postgres reads by position. Take it as a member of a ::row, which goes by its fields' names: {}read \"from :input::row({row}) as input\", and write {} in its place.{}",
                    if numbered(&param.name) { "name the statement's parameters, " } else { "" },
                    read(&member(&param.name)),
                    if insert { " An insert then takes \"select …\" for its \"values (…)\"." } else { "" }
                )
            });
            continue;
        }
        let rows = match &param.ty.kind {
            TyKind::Array(rows) => &rows.element.ty.kind,
            row => row,
        };
        if let TyKind::Struct(row) = rows {
            for (f, of) in row.fields.iter().filter(|f| read_from_text(&f.ty)).filter_map(|f| Some((f, row_value(&f.ty)?))) {
                refuse(in_text(format!("The member {} of {written}", f.name), of));
            }
        }
    }
    out
}

/// One engine's whole run of a statement ([`Engine::run`]), and what it found beside the analysis.
struct Ran {
    analysis: Analysis,
    /// [`Engine::column_oids`].
    column_oids: Vec<u32>,
    /// [`Engine::belied`].
    belied: Vec<String>,
}

impl Ran {
    /// The run of `sql`, made again in a later round only until it is settled: a statement whose
    /// functions' bodies are read in place takes more rounds after its own.
    fn of(sql: &str, lexed: &Lexed, marked: &[String], host: &Host, session: &Session) -> Lazy<Arc<Ran>> {
        host.settled("postgres::run", sql, &marked.to_vec(), || {
            let engine = Engine::new(host, session);
            let analysis = engine.run(sql, lexed, marked)?;
            Some(Ran { analysis, column_oids: engine.column_oids.take(), belied: engine.belied.take() })
        })
    }
}

/// The analysis of a statement without structured parameters; `marked` names the parameters cast
/// to `nullable(…)`.
fn analyze_plain(sql: &str, host: &Host, marked: &[String], session: &Session) -> Lazy<Analysis> {
    let lexed = match lexed(sql, Dialect::Postgres) {
        Ok(l) => l,
        Err(bare) => return Some(bare),
    };
    // Asked with the statement's first round, so that one that reads no body costs no round.
    let rewritten = lex::rewrite(sql, &lexed, Target::Dollar);
    let parsed = analyze::analyze(&rewritten.sql).ok();
    let is_select = parsed.as_ref().is_some_and(|p| p.statement == "select");
    if is_select {
        crate::bodies::ask(parsed.as_ref().map_or(&[], |p| p.functions.as_slice()), host);
    }
    let ran = Ran::of(sql, &lexed, marked, host, session)?;
    let analysis = ran.analysis.clone();
    if !is_select {
        return Some(analysis);
    }
    // The statement with each call replaced by the body it runs, analyzed as a statement of its own:
    // what that says narrows what the statement as written says, column for column.
    let nullable: HashSet<String> = analysis.rewritten.order.iter().enumerate().filter(|(_, n)| marked.contains(n)).map(|(k, _)| (k + 1).to_string()).collect();
    let expanded = host.settled("bodies::expand", &analysis.rewritten.sql, &nullable, || crate::bodies::expand(&analysis.rewritten.sql, &nullable, host, session))?;
    let Some(expanded) = expanded.as_ref() else { return Some(analysis) };
    let Some((text, order)) = crate::bodies::renumbered(&expanded.sql) else { return Some(analysis) };
    // An argument the body reads as a parameter of its own may be null.
    let inner_marked: Vec<String> = order.iter().enumerate().filter(|(_, old)| nullable.contains(*old) || expanded.fresh.contains(*old)).map(|(i, _)| (i + 1).to_string()).collect();
    // An argument a body reads twice is one value, written twice here.
    let Ok(inner_lexed) = lex::lex(&text, Dialect::Postgres) else { return Some(analysis) };
    let read = Ran::of(&text, &inner_lexed, &inner_marked, host, session)?;
    // A function whose body belies its label runs again for each call, where its body in place is a
    // subquery the server may run once: what that says of the rows holds of the expansion alone.
    let rows = ran.belied.is_empty();
    let (mut analysis, narrowed) = narrowed(analysis, &ran.column_oids, read.analysis.clone(), &read.column_oids, rows);
    analysis.notes = expanded.notes.clone();
    // The tables the body reads and the functions read through, which no parse of the statement
    // as written gives.
    if narrowed {
        let (first, through) = (analyze::analyze(&analysis.rewritten.sql).ok(), analyze::analyze(&text).ok());
        let own: Vec<String> = first.iter().flat_map(|p| p.read_set.iter().chain(&p.write_set).cloned()).collect();
        let mut tables: Vec<String> = own.iter().cloned().filter(|t| first.iter().any(|p| p.read_set.contains(t))).chain(through.iter().flat_map(|p| p.read_set.iter().cloned())).collect();
        tables.sort_unstable();
        tables.dedup();
        analysis.tables = Some(reylo_engine_core::fresh::Tables { read: tables, write: through.map(|p| p.write_set).unwrap_or_default(), functions: expanded.functions.clone(), expanded: Some(text) });
    }
    Some(analysis)
}

/// What the statement with its functions' bodies in place says of `analysis`, where it describes to
/// the same columns of the same types: a column not null, a type it holds more of (a JSON shape), the
/// smaller of the two cardinalities. Each claim is the statement's own, so taking either is sound.
/// What it says of the rows (the cardinality, the keys, the order) only where `rows`. With whether
/// it changed anything.
fn narrowed(mut analysis: Analysis, declared: &[u32], read: Analysis, found: &[u32], rows: bool) -> (Analysis, bool) {
    let same = declared == found && analysis.columns.len() == read.columns.len() && analysis.columns.iter().zip(&read.columns).all(|(a, b)| a.name == b.name);
    if !same || read.columns.is_empty() {
        return (analysis, false);
    }
    let mut changed = false;
    for (column, body) in analysis.columns.iter_mut().zip(read.columns) {
        changed |= column.nullable && !body.nullable;
        changed |= column.ty != body.ty;
        column.nullable &= body.nullable;
        column.ty = body.ty;
        column.comment = column.comment.take().or(body.comment);
    }
    if !rows {
        return (analysis, changed);
    }
    let rank = |c: &Cardinality| match c {
        Cardinality::None => 0,
        Cardinality::One => 1,
        Cardinality::AtMostOne => 2,
        Cardinality::Many => 3,
    };
    if rank(&read.cardinality) < rank(&analysis.cardinality) {
        analysis.cardinality = read.cardinality;
        analysis.cardinality_reason = read.cardinality_reason;
        changed = true;
    }
    if analysis.cardinality == Cardinality::Many {
        changed |= read.unique.iter().any(|key| !analysis.unique.contains(key));
        changed |= !analysis.ordered && read.ordered;
        let mut unique = std::mem::take(&mut analysis.unique);
        unique.extend(read.unique.into_iter().filter(|key| !unique.contains(key)).collect::<Vec<_>>());
        let inside = |key: &Vec<String>, other: &Vec<String>| key.len() > other.len() && other.iter().all(|c| key.contains(c));
        let kept: Vec<Vec<String>> = unique.iter().filter(|key| !unique.iter().any(|other| inside(key, other))).cloned().collect();
        analysis.key = shortest_key(&kept, &analysis.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>());
        analysis.unique = kept;
        analysis.ordered |= read.ordered;
        // The same ORDER BY sorts both, and the bodies may say more of how far its columns go, but
        // only for a type with no collation: a body's text sorts under the body's collation where the
        // planner inlines the function, and under the declared one where it does not.
        let columns = &analysis.columns;
        let plain = |column: &str| columns.iter().find(|c| c.name == column).is_some_and(|c| uncollated(&c.ty));
        let order: Vec<_> = read.order.into_iter().enumerate().take_while(|(i, o)| analysis.order.get(*i) == Some(o) || plain(&o.column)).map(|(_, o)| o).collect();
        if order.len() > analysis.order.len() {
            analysis.order = order;
            changed = true;
        }
    } else {
        analysis.key = None;
        analysis.unique.clear();
        analysis.order.clear();
        analysis.ordered = false;
    }
    (analysis, changed)
}

/// The described statement alone, for a host that renders its own types and reads its own JSON
/// shapes and row counts: the parameter types in `$n` order and
/// each result column's type and nullability, settled the way [`analyze`] settles them. `sql` is
/// already in the server's `$n` form and is described as it is, and a parameter may be null,
/// because such a host binds whatever its caller sends. `Some(Err)` is the server's refusal of
/// the statement itself.
pub fn describe(sql: &str, host: &Host) -> Lazy<Result<DescribedStatement, DbError>> {
    host.on_engine_stack(|host| {
        let session = Session::default();
        let engine = Engine::new(host, &session);
        let parsed = analyze::analyze(sql).ok();
        let trust = session.statement_trust(host, sql, parsed.as_ref());
        let relations = relations_of(parsed.as_ref());
        engine.described(sql, parsed.as_ref(), &relations, trust.as_ref(), &[]).map(|r| r.map(|(_, described)| described))
    })
}

/// One column's type where what the statement builds settles it ([`shaped`]): the type, whether the
/// column may be NULL, and the paths inside it whose type the engine could not read.
#[derive(Debug, Clone, PartialEq)]
pub struct Shaped {
    pub ty: Type,
    pub nullable: bool,
    pub unresolved: Vec<String>,
}

/// What [`shaped`] reads of a statement.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShapedStatement {
    /// Per result column, its type where what the statement builds settles it: the JSON its
    /// constructors build, the fields of a row or an array of rows, the JSON or the rows it reads
    /// straight from a WITH query or a derived table. `None` where the describe's type stands.
    pub columns: Vec<Option<Shaped>>,
}

/// The types the columns of `sql` take from what it builds, for a host that renders every other
/// column from [`describe`] itself: the rules [`analyze`] types them by, read by the same code. `sql`
/// is in the server's `$n` form and is described as it is, and a parameter may be null, as
/// [`describe`] takes them, so a column built from a parameter may be nullable here where
/// [`analyze`], whose parameters are non-null unless the statement says otherwise, reads it non-null.
/// Neither the bodies of the SQL functions the statement calls nor what it writes narrow these
/// types, as they narrow [`analyze`]'s. `Some(Err)` is the server's refusal of the statement itself.
pub fn shaped(sql: &str, host: &Host) -> Lazy<Result<ShapedStatement, DbError>> {
    host.on_engine_stack(|host| {
        let session = Session::default();
        let engine = Engine::new(host, &session);
        let parsed = analyze::analyze(sql).ok();
        let trust = session.statement_trust(host, sql, parsed.as_ref());
        let relations = relations_of(parsed.as_ref());
        let described = engine.described(sql, parsed.as_ref(), &relations, trust.as_ref(), &[]);
        let columns = columns_where(true, sql, host).map(|columns| engine.labelled(columns));
        engine.prewarm_shapes(sql, trust.as_ref(), columns.as_ref());
        let (Some(described), Some(trust), Some(columns)) = (described, trust, columns) else { return None };
        let (raw, described) = match described {
            Ok(d) => d,
            Err(e) => return Some(Err(e)),
        };
        let trust = Trust { param_types: raw.params.clone(), ..trust };
        let (columns, _) = engine.shaped_columns(sql, &described.columns, &trust, &columns, &raw.params)?;
        let columns: Vec<Option<Shaped>> = columns.into_iter().map(|c| c.map(|c| Shaped { ty: reylo_engine_core::shape::settled(c.ty), ..c })).collect();
        Some(Ok(ShapedStatement { columns }))
    })
}

/// Which of the names the expression rules read are the built-ins, as the catalog says, and what
/// it says of the overloads of the others: one session-scoped query. A server that refuses it
/// leaves every name shadowed.
pub fn trust(host: &Host) -> Lazy<Trust> {
    shared_trust(host).map(|trust| Trust::clone(&trust))
}

/// [`trust`], read once from the session's answer for every round and statement that shares it
/// ([`Host::read`]).
fn shared_trust(host: &Host) -> Lazy<Arc<Trust>> {
    let operators = infer::postgres_operator_names();
    let functions = infer::postgres_function_names();
    host.read(TRUST_QUERY, vec![json!(operators), json!(functions)], Scope::Session)
}

impl reylo_engine_core::api::Reading for Trust {
    fn read(rows: Result<&[Vec<Value>], &DbError>) -> Trust {
        trust_of(rows)
    }
}

/// [`trust`] as `rows` say, the answer to [`TRUST_QUERY`] of the names the expression rules read.
fn trust_of(rows: Result<&[Vec<Value>], &DbError>) -> Trust {
    let (operators, functions) = (infer::postgres_operator_names(), infer::postgres_function_names());
    let asked: HashSet<String> = operators.iter().chain(functions).map(|n| n.to_string()).collect();
    let mut trust = Trust { shadowed: HashSet::new(), asked: Some(Arc::new(asked)), cast_targets: Some(Default::default()), ..Default::default() };
    match rows {
        Ok(rows) => {
            // A domain's row names by oid the type its cast converts to, and the array type where
            // that cast converts each element; those types' own rows name them.
            let cast_names: HashMap<u32, &str> = rows.iter().filter(|row| row.first().and_then(as_str) == Some("cast")).filter_map(|row| Some((row.get(3).and_then(as_u32)?, row.get(1).and_then(as_str)?))).collect();
            for row in rows {
                match row.first().and_then(as_str) {
                    Some("cast") => {
                        if let Some(name) = row.get(1).and_then(as_str) {
                            if let Some(oid) = row.get(3).and_then(as_u32) {
                                Arc::make_mut(&mut trust.cast_oids).insert(name.to_string(), oid);
                            }
                            match row.get(4).and_then(as_u32) {
                                Some(oid) => {
                                    if let Some(to) = cast_names.get(&oid).copied() {
                                        let array = row.get(2).and_then(Value::as_array).and_then(|array| array.first()).and_then(as_u32);
                                        // An array type names itself: a cast to it may target it,
                                        // and converts each element to its element type.
                                        if array.is_some() && array == row.get(3).and_then(as_u32) {
                                            Arc::make_mut(trust.cast_targets.get_or_insert_default()).insert(name.to_string());
                                        }
                                        let coercion = match array {
                                            Some(array) => cast_names.get(&array).map(|array| Coercion::Elements { to: to.to_string(), array: array.to_string() }),
                                            None if row.get(2).is_none_or(Value::is_null) => Some(Coercion::Value { to: to.to_string() }),
                                            None => None,
                                        };
                                        if let Some(coercion) = coercion {
                                            Arc::make_mut(&mut trust.coercions).insert(name.to_string(), coercion);
                                        }
                                    }
                                }
                                None => {
                                    Arc::make_mut(trust.cast_targets.get_or_insert_default()).insert(name.to_string());
                                }
                            }
                        }
                    }
                    Some(DETERMINISTIC_ONLY) => trust.deterministic_only = true,
                    Some(PATHS_CAST_FROM) => trust.paths_cast_from = row.get(2).and_then(Value::as_array).into_iter().flatten().filter_map(as_u32).collect(),
                    _ => {}
                }
            }
            let catalog = crate::resolution::Overloads::read(rows, &mut trust.shadowed);
            trust.jsonb_casts_raise = catalog.server_version.is_some_and(|v| v < 180000);
            trust.overloads = Some(crate::resolution::Shared(Arc::new(catalog)));
        }
        Err(_) => trust.shadowed.extend(operators.iter().chain(functions).map(|n| n.to_string())),
    }
    trust
}

/// The catalog the row-count proof reads for a statement that calls `functions` and reads
/// `relations`: which of those functions return a set, the unique keys of those relations, and
/// every operator a set-returning function implements. A view among the relations comes with its
/// defining statement and the keys of the tables that statement reads, as an analysis reads them.
pub fn catalog(host: &Host, functions: &[String], relations: &[String]) -> Lazy<Catalog> {
    catalog_in(host, functions, relations, &Session::default())
}

/// [`catalog`], in an analysis that reads the session once ([`Session`]).
pub(crate) fn catalog_in(host: &Host, functions: &[String], relations: &[String], session: &Session) -> Lazy<Catalog> {
    host.settled("postgres::catalog", "", &(functions.to_vec(), relations.to_vec()), || catalog_here(host, functions, relations, session)).map(|catalog| Catalog::clone(&catalog))
}

fn catalog_here(host: &Host, functions: &[String], relations: &[String], session: &Session) -> Lazy<Catalog> {
    let relations = sorted(relations.to_vec());
    let engine = Engine::new(host, session);
    let prefetched = engine.prefetch(&relations);
    let operators = session.operators(host);
    let rows = catalog_rows(host, functions, &relations, Reads::ALL);
    let trust = session.trust(host);
    let (Some(()), Some(operators), Some(rows), Some(trust)) = (prefetched, operators, rows, trust) else { return None };
    let (views, view_relations, view_functions) = engine.viewed(&relations)?;
    let view_rows = if views.is_empty() { None } else { Some(catalog_rows(host, &view_functions, &view_relations, Reads::ALL)?) };
    let mut catalog = build_catalog(operators, rows);
    if let Some(rows) = view_rows {
        merge_keys(&mut catalog, build_catalog(operators, rows));
    }
    let mut catalog = Catalog::of(catalog);
    crate::bodies::belied_labels(&mut catalog, host)?;
    catalog.views = views;
    trusted(&mut catalog, trust);
    Some(catalog)
}

/// Whether the text of a statement alone says that how it is read turns on its relations' columns.
fn reads_by_columns(sql: &str) -> bool {
    crate::levels::needed(sql) || infer::narrows_by_name(sql) || infer::subscripts(sql)
}

/// The columns [`jsonshape::plan`] reads for `sql`, for a host that plans the shapes itself: none,
/// and no question, for a statement whose shapes do not turn on them.
pub fn shape_columns(sql: &str, host: &Host) -> Lazy<Columns> {
    host.on_engine_stack(|host| columns_where(jsonshape::needs_columns(sql), sql, host))
}

fn columns_where(needed: bool, sql: &str, host: &Host) -> Lazy<Columns> {
    if !needed {
        return Some(Columns::default());
    }
    let relations = relations_of(analyze::analyze(sql).ok().as_ref());
    if relations.is_empty() {
        return Some(Columns::default());
    }
    let rows = by_relation(host, cardinality::COLUMNS_QUERY, &relations)?;
    Some(Columns::from_rows(&rows.unwrap_or_default()))
}

/// What the trust check says that the row-count proof reads: whether `=` is only the built-in
/// one, which operators a user defined, and which types no user's cast function targets.
fn trusted(catalog: &mut Catalog, trust: &Trust) {
    catalog.null_equals = trust.null_equals;
    catalog.equality_shadowed = !trust.builtin("=");
    catalog.user_operators = Arc::new(trust.shadowed.clone());
    catalog.cast_targets = trust.cast_targets.clone();
    catalog.overloads = trust.overloads.clone();
    catalog.deterministic_only = trust.deterministic_only;
}

/// What an analysis asks of the session ([`Scope::Session`]), each read once: the host's answers do
/// not change while it runs, whichever of its statements, engines, catalogs and function bodies
/// reads them. What
/// a statement says of itself (`null_equals`, its parameters) goes on a copy of its trust, never on
/// this one.
#[derive(Default)]
pub(crate) struct Session {
    trust: OnceCell<Lazy<Arc<Trust>>>,
    operators: OnceCell<Lazy<Operators>>,
}

impl Session {
    /// The session's [`trust`].
    pub(crate) fn trust(&self, host: &Host) -> Lazy<&Trust> {
        self.trust.get_or_init(|| shared_trust(host)).as_deref()
    }

    /// Whether a predicate may be reused depends on the statement's own calls, even when
    /// the host only asks for the described columns or their shapes.
    fn statement_trust(&self, host: &Host, sql: &str, parsed: Option<&Parsed>) -> Lazy<Trust> {
        let (trust, immutable) = (self.trust(host), immutable(host, parsed, self));
        Some(Trust { null_equals: infer::compares_with_null(sql), immutable: Some(Arc::new(immutable?)), ..trust?.clone() })
    }

    /// The session's [`set_returning_operators`].
    fn operators(&self, host: &Host) -> Lazy<&Operators> {
        self.operators.get_or_init(|| set_returning_operators(host)).as_ref()
    }
}

/// The operators and field selections that might return a set or vary between calls.
struct Operators {
    set_returning: Arc<HashSet<String>>,
    attributes: Option<Arc<HashSet<String>>>,
    acting_attributes: Option<Arc<HashSet<String>>>,
    aggregate_attributes: Option<HashSet<String>>,
    mutable: Arc<HashSet<String>>,
    /// Whether an unwritten conversion may run a function that is not immutable.
    mutable_conversions: bool,
}

/// The session's [`Operators`].
fn set_returning_operators(host: &Host) -> Lazy<Operators> {
    let operators = host.rows(cardinality::SET_RETURNING_OPERATORS_QUERY, vec![], Scope::Session);
    let attributes = host.rows(cardinality::ATTRIBUTE_FUNCTIONS_QUERY, vec![], Scope::Session);
    // A server that refuses the question leaves every operator mutable.
    let mutable = host.rows(cardinality::MUTABLE_OPERATORS_QUERY, vec![], Scope::Session).map(|rows| match rows {
        Ok(rows) => (rows.iter().filter_map(|r| r.first().and_then(as_str).map(String::from)).collect(), rows.iter().any(|r| r.first().is_some_and(Value::is_null))),
        Err(_) => (infer::postgres_operator_names().into_iter().map(String::from).collect::<HashSet<String>>(), true),
    });
    let attributes = attributes?.ok();
    let (mutable, mutable_conversions) = mutable?;
    Some(Operators {
        set_returning: Arc::new(operators?.unwrap_or_default().iter().filter_map(|r| r.first().and_then(as_str).map(String::from)).collect()),
        attributes: attributes.as_deref().map(|rows| rows.iter().filter(|r| r.get(1).and_then(as_bool) == Some(true)).filter_map(|r| r.first().and_then(as_str).map(String::from)).collect()).map(Arc::new),
        acting_attributes: attributes.as_deref().map(crate::errors::acting_attributes).map(Arc::new),
        aggregate_attributes: attributes.as_deref().map(|rows| rows.iter().filter(|r| r.get(3).and_then(as_bool) != Some(false)).filter_map(|r| r.first().and_then(as_str).map(String::from)).collect()),
        mutable: Arc::new(mutable),
        mutable_conversions,
    })
}

/// What the catalog says of the functions `functions` names and of every operator, for the
/// narrowing of expressions ([`infer::Immutable`]): the functions whose every overload is
/// immutable, a user's or an extension's `language sql` one left out, since its body may belie
/// its label; those whose every overload is an aggregate; the operators a function that is not
/// immutable implements; and the field selections that may call a function twice.
fn immutable(host: &Host, parsed: Option<&Parsed>, session: &Session) -> Lazy<infer::Immutable> {
    let functions = parsed.map(|p| p.functions.as_slice()).unwrap_or(&[]);
    let rows = if functions.is_empty() { Some(Ok(Vec::new())) } else { host.query_each(cardinality::FUNCTIONS_QUERY, functions.iter().map(|f| vec![json!([f])]), Scope::Statement) };
    let operators = session.operators(host)?;
    let mut immutable = infer::Immutable { mutable_operators: operators.mutable.clone(), mutable_conversions: operators.mutable_conversions, field_calls: operators.acting_attributes.clone(), set_returning_fields: operators.attributes.clone(), aggregate_fields: operators.aggregate_attributes.clone(), ..Default::default() };
    for row in rows?.unwrap_or_default() {
        let Some(name) = row.first().and_then(as_str) else { continue };
        let flag = |at: usize| row.get(at).and_then(as_bool);
        if flag(2) == Some(false) && flag(3) == Some(false) && flag(5) == Some(false) {
            immutable.functions.insert(name.to_string());
        }
        if flag(6) == Some(true) {
            immutable.aggregates.insert(name.to_string());
        }
        // Without the eighth column, any overload may be an aggregate.
        if flag(7) != Some(false) {
            immutable.some_aggregate.insert(name.to_string());
        }
        immutable.listed.insert(name.to_string());
    }
    Some(immutable)
}

/// Each call of one of `names` the statement makes, as the parse tree holds it: named with no
/// schema (a name qualified with one is somebody else's function), with its argument count,
/// whether one is `VARIADIC`, and where the statement writes its name.
fn paired_calls(rewritten: &Rewritten, names: &[&str]) -> Vec<crate::analysis::PairedCall> {
    fn walk(v: &Value, names: &[&str], rewritten: &Rewritten, out: &mut Vec<crate::analysis::PairedCall>) {
        match v {
            Value::Object(map) => {
                if let Some(call) = map.get("FuncCall") {
                    let parts: Vec<&str> = call.get("funcname").and_then(Value::as_array).into_iter().flatten().filter_map(|n| n.pointer("/node/String/sval").and_then(Value::as_str)).collect();
                    if let ([name], Some(location)) = (parts.as_slice(), call.get("location").and_then(Value::as_u64)) {
                        if names.contains(name) {
                            let count = call.get("args").and_then(Value::as_array).map_or(0, Vec::len);
                            let variadic = call.get("func_variadic").and_then(Value::as_bool).unwrap_or(false);
                            // A quoted name's location is its opening quote's.
                            let start = rewritten.to_original(location as usize);
                            let quoted = rewritten.sql.as_bytes().get(location as usize) == Some(&b'"');
                            out.push(crate::analysis::PairedCall { name: name.to_string(), count, variadic, at: Some((start, name.len() + if quoted { 2 } else { 0 })), view: None });
                        }
                    }
                }
                map.values().for_each(|child| walk(child, names, rewritten, out));
            }
            Value::Array(items) => items.iter().for_each(|child| walk(child, names, rewritten, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Ok(parsed) = crate::stack::view(&rewritten.sql) {
        if let Ok(tree) = parsed.json() {
            walk(tree, names, rewritten, &mut out);
        }
    }
    out
}

/// A key, a referencing column and a parameter can differ in width. In particular
/// Postgres describes the parameter of `varchar_column = $1` as text.
fn compatible_id(left: u32, right: u32) -> bool {
    use crate::pgtypes::oid;
    let both = |types: &[u32]| types.contains(&left) && types.contains(&right);
    both(&[oid::INT2, oid::INT4, oid::INT8]) || both(&[oid::TEXT, oid::VARCHAR]) || both(&[oid::UUID])
}

fn column_identity(column: u32, key: &Value) -> Option<String> {
    let parts = as_strings(key)?;
    let (ty, names) = parts.split_last()?;
    if names.len() != 3 || !compatible_id(column, ty.parse().ok()?) {
        return None;
    }
    Some(names.iter().map(|s| crate::pgtypes::quote_ident(s)).collect::<Vec<_>>().join("."))
}

/// A catalog query of `$1` a relation's oid, asked of each of `pairs`' relations once, with what it
/// says of their other columns too, which nothing reads.
fn by_oid(host: &Host, sql: &str, pairs: &[(u32, i32)]) -> Lazy<Result<Vec<Vec<Value>>, DbError>> {
    let mut relations: Vec<u32> = pairs.iter().map(|(r, _)| *r).collect();
    relations.sort_unstable();
    relations.dedup();
    host.query_each(sql, relations.iter().map(|r| vec![json!(r)]), Scope::Statement)
}

/// Which of the catalog's rows [`catalog_rows`] reads beside the columns and the functions.
#[derive(Clone, Copy)]
struct Reads {
    /// The unique keys, which only the row count, the result's keys and its order read.
    keys: bool,
    /// The triggers and rules, which say what a write returns and leaves out beside the row count.
    triggers: bool,
}

impl Reads {
    const ALL: Reads = Reads { keys: true, triggers: true };
}

/// The rows the row-count proof's catalog is built from: the unique keys, columns and skipping
/// triggers of `relations`, and which of `functions` return a set or are volatile; of the keys and
/// the triggers, those `reads` names, and none of the others.
fn catalog_rows(host: &Host, functions: &[String], relations: &[String], reads: Reads) -> Lazy<CatalogRows> {
    let none = || Some(Ok(Vec::new()));
    let keys = if reads.keys { by_relation(host, cardinality::UNIQUE_KEYS_QUERY, relations) } else { none() };
    let columns = by_relation(host, cardinality::COLUMNS_QUERY, relations);
    let functions = if functions.is_empty() { none() } else { host.query_each(cardinality::FUNCTIONS_QUERY, functions.iter().map(|f| vec![json!([f])]), Scope::Statement) };
    let triggers = if reads.triggers { by_relation(host, cardinality::TRIGGERS_QUERY, relations) } else { none() };
    let (Some(keys), Some(columns), Some(functions), Some(triggers)) = (keys, columns, functions, triggers) else { return None };
    // A catalog that does not say which triggers and rules act on the relations is read as one
    // where every one of them acts on every event: a write may then skip its row, change it, or be
    // rewritten.
    let triggers = triggers.unwrap_or_else(|_| relations.iter().map(|r| vec![json!(r), json!(28), json!(28), json!([]), json!([]), json!(28)]).collect());
    Some(CatalogRows { keys: keys.unwrap_or_default(), columns: columns.unwrap_or_default(), functions: functions.unwrap_or_default(), triggers })
}

/// Whether an index's expression part, as the server prints it, holds a SQL/JSON output clause
/// (`RETURNING`), or does not parse.
fn returns_sql_json(part: &str) -> bool {
    *kept("postgres::returns_sql_json", part, || returns_sql_json_here(part))
}

fn returns_sql_json_here(part: &str) -> bool {
    fn walk(v: &Value) -> bool {
        match v {
            Value::Object(map) => map.get("output").is_some_and(|o| o.get("type_name").is_some_and(|t| !t.is_null())) || map.values().any(walk),
            Value::Array(items) => items.iter().any(walk),
            _ => false,
        }
    }
    crate::stack::view(&format!("SELECT {part}")).map_or(true, |parsed| parsed.json().map_or(true, walk))
}

/// The rows of the row-count proof's catalog queries, as the host answered them.
struct CatalogRows {
    keys: Vec<Vec<Value>>,
    columns: Vec<Vec<Value>>,
    functions: Vec<Vec<Value>>,
    triggers: Vec<Vec<Value>>,
}

/// The comments the main statement's types carry ([`Engine::comments`]).
#[derive(Default)]
struct Comments {
    /// Per result column, its column's comment.
    columns: Vec<Option<String>>,
    /// Per column a parameter is written to, by relation and attribute, its comment.
    written: HashMap<(u32, i32), String>,
}

struct Engine<'a> {
    host: &'a Host<'a>,
    /// What the analysis asks of the session, which its engines share.
    session: &'a Session,
    registry: RefCell<TypeRegistry>,
    /// The parse-named relations' columns: relation oid → (name, attnum → NOT NULL).
    relations: RefCell<HashMap<u32, (String, HashMap<i32, bool>)>>,
    /// The same columns by relation name, in attnum order: column name → NOT NULL. An INSERT
    /// or an UPDATE names the columns it writes, or their positions.
    columns_by_name: RefCell<HashMap<String, BTreeMap<i32, (String, bool)>>>,
    /// The parse-named relations' columns that hold what is written to them, by (relation oid,
    /// attnum): no generated column, whose value an UPDATE computes again.
    stored: RefCell<HashSet<(u32, i32)>>,
    /// The parse-named relations' columns' types and type modifiers, by (relation oid, attnum).
    column_types: RefCell<HashMap<(u32, i32), (u32, i32)>>,
    identities: RefCell<HashMap<(u32, i32), String>>,
    /// Each prefetched relation's oid, by its name as the statement writes it.
    oids_by_name: RefCell<HashMap<String, u32>>,
    /// The defining SELECT of each of those that is a view. The catalog holds no NOT NULL for a
    /// view's columns, so they are settled from this statement instead. Not a materialized
    /// view's: its rows are those the statement returned at its last REFRESH.
    views: RefCell<HashMap<u32, String>>,
    /// Those of the views the statement reads, and of the ones those read, by the name each goes by there.
    definitions: RefCell<HashMap<String, String>>,
    /// The WITH queries being settled, outermost first: the statement text of each, the output
    /// positions taken as nullable for a read from inside itself, and whether such a read happened.
    with_stack: RefCell<Vec<(String, HashSet<usize>, bool)>>,
    /// The statements probed so far. The budget is on distinct statements, which is what costs
    /// a describe; settling one again under another assumption costs nothing.
    probed: RefCell<HashSet<String>>,
    /// The statements whose describe was asked ahead ([`Engine::prewarm_tree`]), the analyzed
    /// statement first: one set for the columns' probes and the JSON shapes', as the budget is.
    prewarmed: RefCell<HashSet<String>>,
    /// The statements being probed right now, outermost first. A statement that comes to probe
    /// itself (a whole-row leaf reads as a whole row in its own leaf probe) proves nothing by it.
    probing: RefCell<Vec<String>>,
    /// Every `probe` call so far, whatever the statement: a bound on the work one analysis does.
    probe_calls: Cell<usize>,
    /// What each probe settled to, by its text and what its drafter said of it, for the rest of the
    /// analysis: settled again, a probe would settle every probe it reads again, which a chain of
    /// WITH queries doubles at each link.
    settled: RefCell<HashMap<(String, Option<bool>), Option<DescribedStatement>>>,
    /// How many times a probe met itself among the probes being settled ([`Engine::probing`]),
    /// or a WITH query read itself and took the assumption it is being settled under
    /// ([`Engine::with_stack`]): an outcome that rests on either is not kept.
    assumptions: Cell<usize>,
    /// Per placeholder of the main statement, the cast a probe pins on it.
    casts: RefCell<Vec<Option<String>>>,
    /// Whether `casts` holds the statement's describe's answer yet.
    pinned: Cell<bool>,
    /// The JSON Schemas the CHECKs of each column a parameter is written to hold it to, with the
    /// validators that read them ([`Engine::checks`]).
    written: RefCell<HashMap<(u32, i32), Vec<(String, Validators)>>>,
    /// The strings the CHECKs of each column a parameter is written to keep it to
    /// ([`check_values`]).
    written_values: RefCell<HashMap<(u32, i32), Vec<String>>>,
    /// What the CHECKs of each column a parameter is written to hold it to ([`check_facts`]).
    written_facts: RefCell<HashMap<(u32, i32), CheckFacts>>,
    /// The comment of each result column of the main statement and of each column it writes a
    /// parameter to ([`Engine::comments`]).
    comments: RefCell<Comments>,
    /// The type of each column the main statement's describe reports.
    column_oids: RefCell<Vec<u32>>,
    /// The functions the statement calls whose label their body belies ([`crate::bodies::belied_labels`]).
    belied: RefCell<Vec<String>>,
    /// How many distinct statements the analysis may probe, and how many probe calls it may make
    /// ([`Engine::allow`]).
    limits: Cell<Limits>,
    /// The rows the statement writes that need not be as its targets hold them, which every other
    /// statement the analysis reads of it reads as its RETURNING does ([`Engine::written_through`]).
    written_rows: RefCell<Option<WrittenRows>>,
    /// Whether the JSON shapes are read with jsonb's edits of objects ([`jsonshape::plan`]).
    edited: Cell<bool>,
}

struct WrittenColumn {
    param: i32,
    relation: u32,
    attribute: i32,
    /// For a bare assignment, the operation whose rules could redirect it.
    event: u32,
}

/// The relations a write returns rows of that need not be as the relations hold them
/// ([`Engine::written_through`]).
struct WrittenRows {
    /// The events that redirect writes to each such relation.
    targets: HashMap<u32, u32>,
    /// Whether an INSTEAD rule puts its own RETURNING list in place of every reference to the
    /// statement's target.
    taken_over: bool,
}

impl WrittenRows {
    /// Every column of `described` read from such a relation as nullable, holding anything of its
    /// type, and a whole row of it as no row the relation stores, whose fields are as nullable. Under an INSTEAD rule, every column of the statement itself, and of any other statement
    /// every one but a column of another relation, which reads no reference to the target.
    fn mark(&self, raw: &RawDescribe, described: &mut DescribedStatement, own: bool) {
        for (col, raw) in described.columns.iter_mut().zip(&raw.columns) {
            let target = self.targets.contains_key(&raw.table);
            let others = raw.table != 0 && !target;
            if (self.taken_over && (own || !others)) || (raw.attnum > 0 && target) {
                *col = DescribedColumn { nullable: true, nullable_items: None, distinct_items: false, values: None, document: None, document_unsure: false, non_finite: Default::default(), facts: Default::default(), whole_row: false, ..col.clone() };
            }
        }
    }
}

/// What one analysis may spend on probes ([`MAX_PROBES`], [`QUERY_PROBES`]).
#[derive(Clone, Copy)]
struct Limits {
    probes: usize,
    calls: usize,
}

/// The validators one CHECK's call is read by ([`crate::schema_type::postgres_validator`]).
type Validators = &'static [&'static crate::schema_type::Validator];

/// How many WITH queries or derived tables deep a JSON column is followed into the statement that
/// builds it: `WITH a AS (…), b AS (SELECT j FROM a) SELECT j FROM b` is two.
const MAX_ITEM_DEPTH: usize = 4;

/// The parameters the caller may pass null for, by number, and each one cast to `nullable(…)`
/// that is written whole to a column refusing null ([`Engine::nullable_params`]).
struct Nullable {
    params: HashSet<i32>,
    refused: Vec<(i32, String, String)>,
}

impl<'a> Engine<'a> {
    fn new(host: &'a Host<'a>, session: &'a Session) -> Engine<'a> {
        Engine { host, session, identities: RefCell::new(HashMap::new()), registry: RefCell::new(TypeRegistry::with_builtins()), relations: RefCell::new(HashMap::new()), columns_by_name: RefCell::new(HashMap::new()), oids_by_name: RefCell::new(HashMap::new()), stored: RefCell::new(HashSet::new()), column_types: RefCell::new(HashMap::new()), written_facts: RefCell::new(HashMap::new()), views: RefCell::new(HashMap::new()), definitions: RefCell::new(HashMap::new()), with_stack: RefCell::new(Vec::new()), probed: RefCell::new(HashSet::new()), prewarmed: RefCell::new(HashSet::new()), probing: RefCell::new(Vec::new()), probe_calls: Cell::new(0), settled: RefCell::new(HashMap::new()), assumptions: Cell::new(0), casts: RefCell::new(Vec::new()), pinned: Cell::new(false), written: RefCell::new(HashMap::new()), written_values: RefCell::new(HashMap::new()), comments: RefCell::new(Comments::default()), limits: Cell::new(Limits { probes: MAX_PROBES, calls: MAX_PROBE_CALLS }), written_rows: RefCell::new(None), edited: Cell::new(false), column_oids: RefCell::new(Vec::new()), belied: RefCell::new(Vec::new()) }
    }

    fn run(&self, sql: &str, lexed: &Lexed, marked: &[String]) -> Lazy<Analysis> {
        let mut diagnostics = Vec::new();
        let mut notes = Vec::new();
        let rewritten = lex::rewrite(sql, lexed, Target::Dollar);
        // The parameters cast to `nullable(…)`, by the number the rewrite gave each.
        let marked: HashSet<i32> = rewritten.order.iter().enumerate().filter(|(_, name)| marked.contains(name)).map(|(k, _)| k as i32 + 1).collect();
        // What only the reads after the analysis turn on, asked in its first round, which a request
        // for the columns alone never makes ([`Asks::Columns`]).
        let whole = self.host.asks() == Asks::Analysis;
        if whole {
            crate::errors::prefetch(&rewritten.sql, self.host);
            crate::capabilities::prefetch(&rewritten.sql, self.host);
        }
        let (parsed, writes) = match analyze::with_writes(&rewritten.sql) {
            Ok((p, writes)) => (Some(p), writes),
            // A statement of a kind the analysis does not read (DDL, a session setting, EXPLAIN)
            // is a command, typed from the describe alone. A file of several statements, which
            // the server would refuse to describe, says what a typed file holds and how to leave
            // a migration out of the type check, as on the other databases. `AnalyzeError` words
            // both for a host that has no tsconfig.json to leave a file out of.
            Err(analyze::AnalyzeError::UnsupportedStatement) => return self.command(sql, lexed, rewritten),
            Err(analyze::AnalyzeError::NotOneStatement(n)) if n > 1 => {
                diagnostics.push(diag(lex::several_statements(), 0, sql.trim_end().len(), 10));
                return Some(bare(sql, lexed, Dialect::Postgres, diagnostics));
            }
            // A statement that nests deeper than the analysis reads is the server's to describe
            // alone, which fails nothing, since its types are still sound, but is said on the hover.
            Err(analyze::AnalyzeError::TooDeep) => {
                notes.push(analyze::too_deep_note());
                (None, analyze::Writes::default())
            }
            Err(_) => (None, analyze::Writes::default()),
        };
        // A parameter as a whole sort or group key is an error the parse alone finds, reported
        // beside whatever the server says of the statement.
        diagnostics.extend(constant_key_diagnostics(sql, lexed, &rewritten));
        // The first round asks for everything at once: the session facts, the describe, and
        // what the parse alone names — the relations' columns, column types and unique keys,
        // the functions, and every probe that carries no placeholder. Only what depends on the
        // describe (a type it reports that no named relation holds, a probe that pins a
        // parameter's type) waits for a second round.
        let relations = relations_of(parsed.as_ref());
        // A parameter's TypeScript type carries null only where the statement lets the caller
        // pass one (see `nullable_params`); every other parameter is a non-null value.
        let nullable = self.nullable_params(parsed.as_ref(), &writes.parts, &relations, &marked);
        // A parameter cast to `nullable(…)` and written whole to a column that refuses null would
        // be refused at run time for the null its type allows: an error at the parameter.
        for (n, relation, column) in nullable.iter().flat_map(|n| &n.refused) {
            let Some(at) = rewritten.order.get(*n as usize - 1).and_then(|name| lexed.placeholders.iter().find(|p| &p.name == name)) else { continue };
            let written = &sql[at.start..at.end];
            diagnostics.push(diag(format!("The parameter {written} is cast to nullable(…), but it is written to {relation}.{column}, which refuses null: cast it to its type alone."), at.start, at.end - at.start, crate::structured::CODE));
        }
        let nullable = nullable.map(|n| n.params);
        let trust = self.session.statement_trust(self.host, &rewritten.sql, parsed.as_ref()).zip(nullable.clone()).map(|(mut trust, nullable)| {
            trust.non_null_params = true;
            trust.nullable_params = nullable;
            trust
        });
        let operators = self.session.operators(self.host);
        let written = parsed.as_ref().map_or(Some(Vec::new()), |p| self.columns_of(&p.filled, &relations, None));
        // Each parameter that is a column of the SELECT that feeds an INSERT, with the column it is written to,
        // where each of its uses is one of that SELECT's: any other may be given a value the column refuses,
        // which the SELECT keeps from being written, or gives no row for.
        let selecting = |n: i32| parsed.iter().flat_map(|p| p.selected.iter().zip(&p.selecting)).filter(move |((param, ..), _)| *param == n).map(|(_, insert)| *insert);
        let one_select = |n: i32| {
            let uses = usize::try_from(n - 1).ok().and_then(|i| lexed.params.get(i)).map(|name| lexed.placeholders.iter().filter(|p| p.name == *name).count());
            uses == Some(selecting(n).count()) && selecting(n).all(|insert| selecting(n).next() == Some(insert))
        };
        let selected = parsed.as_ref().map_or(Some(Vec::new()), |p| self.columns_of(&p.selected.iter().filter(|(n, ..)| one_select(*n)).cloned().collect::<Vec<_>>(), &relations, None));
        // Each parameter written whole and bare, the SELECT that feeds an INSERT included, with its column.
        let bare_written = parsed.as_ref().map_or(Some(Vec::new()), |p| self.columns_of(&p.bare, &relations, Some(&writes.events)));
        let described = match (&written, &selected) {
            (Some(written), Some(selected)) => self.described(&rewritten.sql, parsed.as_ref(), &relations, trust.as_ref(), &written.iter().chain(selected).map(|w| (w.relation, w.attribute)).collect::<Vec<_>>()),
            _ => None,
        };
        let functions: &[String] = parsed.as_ref().map(|p| p.functions.as_slice()).unwrap_or(&[]);
        // A request for the columns alone reads no unique key, and the triggers and rules only of a
        // statement that writes, where they say which columns its rows hold a value in and which
        // an INSERT must write: the row count and the result's keys read without them are not its
        // answer.
        let reads = Reads { keys: whole, triggers: whole || parsed.as_ref().is_none_or(|p| !p.write_set.is_empty()) };
        let view_rows_of = |functions: &[String], relations: &[String]| catalog_rows(self.host, functions, relations, reads);
        let catalog_rows = catalog_rows(self.host, functions, &relations, reads);
        // The views the statement reads give the row-count proof the keys their statements keep,
        // from the keys of the tables they read, which are asked apart from the statement's own.
        let viewed = self.viewed(&relations);
        let view_rows = match &viewed {
            Some((definitions, _, _)) if definitions.is_empty() => Some(None),
            Some((_, relations, functions)) => view_rows_of(functions, relations).map(Some),
            None => None,
        };
        self.prewarm_shapes(&rewritten.sql, trust.as_ref(), catalog_rows.as_ref().map(|rows| self.labelled(Columns::from_rows(&rows.columns))).as_ref());
        // The unique indexes of every table an `ON CONFLICT (…)` names its arbiter's columns for.
        let conflicts = conflict_targets(&rewritten.sql);
        let arbiters = if conflicts.is_empty() {
            Some(Ok(Vec::new()))
        } else {
            let relations = sorted(conflicts.iter().map(|c| c.relation.clone()).collect());
            by_relation(self.host, ARBITERS_QUERY, &relations)
        };
        // The columns each INSERT's rows must write, the statement's own and its WITH queries',
        // asked in this first round too: every one, before any answer is read.
        let inserts = insert_targets(&rewritten.sql);
        let asked: Vec<_> = inserts.iter().map(|target| self.host.query(REQUIRED_COLUMNS_QUERY, vec![json!(target.relation)], Scope::Statement)).collect();
        let required: Option<Vec<_>> = asked.into_iter().collect();
        let (Some(described), Some(trust), Some(operators), Some(catalog_rows), Some(arbiters), Some(written), Some(selected), Some(bare_written), Some(required), Some(view_rows), Some((view_definitions, _, _))) = (described, trust, operators, catalog_rows, arbiters, written, selected, bare_written, required, view_rows, viewed) else { return None };
        let (raw, mut described) = match described {
            Ok(d) => d,
            Err(e) => {
                diagnostics.push(db_diagnostic(sql, &rewritten, &e));
                return Some(bare(sql, lexed, Dialect::Postgres, diagnostics));
            }
        };
        *self.column_oids.borrow_mut() = raw.columns.iter().map(|c| c.oid).collect();
        let trust = Trust { param_types: raw.params.clone(), ..trust };
        // The catalog the row-count proof reads, with what the describe and the trust settled.
        let mut catalog = build_catalog(operators, catalog_rows);
        if let Some(rows) = view_rows {
            merge_keys(&mut catalog, build_catalog(operators, rows));
        }
        catalog.columns = self.labelled(std::mem::take(&mut catalog.columns));
        let mut catalog = Catalog::of(catalog);
        *self.belied.borrow_mut() = crate::bodies::belied_labels(&mut catalog, self.host)?;
        self.definitions.borrow_mut().clone_from(&view_definitions);
        catalog.views = view_definitions;
        catalog.not_null = self.not_null_columns();
        catalog.param_types = raw.params.clone();
        trusted(&mut catalog, &trust);
        let arbiters = arbiters.unwrap_or_default();
        for target in &conflicts {
            if let Some(message) = unmatched_conflict(target, &arbiters, &catalog) {
                let start = rewritten.to_original(target.start).min(sql.len());
                let length = sql[start..].find(')').map_or(1, |close| close + 1);
                diagnostics.push(diag(message, start, length, 13));
            }
        }
        self.write_narrowed(&rewritten.sql, &trust, &catalog, &raw, &mut described);
        // A JSON object of an odd count of arguments, which Postgres prepares and refuses when it
        // runs; only the built-in constructors, which a user's function of the name may shadow.
        let constructors: Vec<&str> = ["json_build_object", "jsonb_build_object"].into_iter().filter(|n| trust.builtin(n)).collect();
        diagnostics.extend(crate::analysis::odd_pairs(sql, &paired_calls(&rewritten, &constructors)));
        // An INSERT that leaves out a column its rows must write, or writes DEFAULT to one: the
        // server prepares it and refuses each row it inserts. A row trigger that runs before the
        // insert or in its place may fill the column, and a rule may rewrite the insert, so then
        // nothing is said.
        for (target, required) in inserts.iter().zip(required) {
            let filled_elsewhere = catalog.row_triggers.get(&target.relation).is_some_and(|events| events & cardinality::TRIGGER_ROW_INSERT != 0)
                || catalog.rewritten.get(&target.relation).is_some_and(|events| events & cardinality::TRIGGER_ROW_INSERT != 0);
            if !filled_elsewhere {
                if let Some(message) = unwritten(target, &required.unwrap_or_default()) {
                    let start = rewritten.to_original(target.start).min(sql.len());
                    let length = rewritten.to_original(target.end).min(sql.len()).saturating_sub(start);
                    diagnostics.push(diag(message, start, length, 16));
                }
            }
        }

        // What the statement builds: the JSON its constructors build, the JSON it reads straight from
        // a WITH query or a derived table, and the fields of the rows it reads whole.
        let (shaped, places) = self.shaped_columns(&rewritten.sql, &described.columns, &trust, &catalog.columns, &raw.params)?;
        // The values each column holds, where they are all known ([`crate::literals`]).
        let held = Held::read(described.columns.len(), |tested| self.values(&rewritten.sql, &trust, &catalog.columns, tested));
        let registry = self.registry.borrow();
        let mut unresolved = Vec::new();
        let mut columns = Vec::with_capacity(described.columns.len());
        let comments = self.comments.borrow();
        for (position, (col, shaped)) in described.columns.iter().zip(shaped).enumerate() {
            let ((ty, whole), nullable) = match shaped {
                Some(shaped) => {
                    unresolved.extend(shaped.unresolved.iter().map(|p| format!("{}: {p}", col.name)));
                    ((shaped.ty, None), shaped.nullable)
                }
                None => {
                    let ty = column_type(col, &registry);
                    (held.narrow(position, &ty).filter(|_| holds_constants(col, &registry)).unwrap_or((ty, None)), col.nullable)
                }
            };
            let comment = comments.columns.get(position).cloned().flatten();
            let delimiter = registry.delimiter(col.type_oid);
            let pg_type = raw.columns.get(position).map(|c| (c.oid, c.typmod));
            columns.push(Column { name: col.name.clone(), ty, nullable, comment, delimiter, described: None, identity: None, whole, pg_type });
        }
        // Each parameter's columns by its number, gathered once: those it is written to, and those
        // it is written to whole and bare.
        let by_number = |list: &[WrittenColumn]| {
            let mut out: Vec<Vec<(u32, i32)>> = vec![Vec::new(); lexed.params.len()];
            for w in list {
                if let Some(columns) = usize::try_from(w.param).ok().and_then(|n| n.checked_sub(1)).and_then(|k| out.get_mut(k)) {
                    columns.push((w.relation, w.attribute));
                }
            }
            out
        };
        let (written_to, selected_to, bare_written_to) = (by_number(&written), by_number(&selected), by_number(&bare_written));
        // The values of the listed column each is compared with, where the statement uses it for nothing else.
        let mut compared = match raw.params.iter().any(|&oid| registry.holds_strings(oid)) && catalog.columns.lists() {
            true => crate::literals::params(&rewritten.sql, &catalog.columns, &catalog.views, &trust),
            false => HashMap::new(),
        };
        let bare_numbers: HashSet<i32> = parsed.as_ref().map(|p| p.bare.iter().map(|(n, _, _)| *n).collect()).unwrap_or_default();
        let params: Vec<Param> = lexed
            .params
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let o = raw.params.get(i).copied().unwrap_or(0);
                let nullable = nullable.as_ref().is_some_and(|n| n.contains(&(i as i32 + 1)));
                // A parameter written whole to a JSON column a CHECK holds to a JSON Schema takes
                // the values that schema admits, and those of every such column it fills.
                let sources = self.written.borrow();
                let stored_in = || written_to[i].iter().chain(&selected_to[i]);
                let schemas: Vec<(String, Validators)> = stored_in().flat_map(|(rel, att)| sources.get(&(*rel, *att)).cloned().unwrap_or_default()).collect();
                let document = if schemas.is_empty() { None } else { crate::schema_type::checked_type(&schemas) };
                // A bare parameter written whole to a string column a CHECK keeps to a list of
                // strings takes those strings alone, as its read does: the CHECK refuses every
                // other value the write could give the column. A cast one is its cast's type,
                // which may change the value on the way (`varchar(3)` cuts it short).
                let kept = self.written_values.borrow();
                let bare = bare_numbers.contains(&(i as i32 + 1));
                let values = stored_in()
                    .filter(|_| bare)
                    .filter_map(|(rel, att)| kept.get(&(*rel, *att)))
                    .fold(None, |known: Option<Vec<String>>, values| Some(match known {
                        Some(known) => known.into_iter().filter(|v| values.contains(v)).collect(),
                        None => values.clone(),
                    }));
                // A bare parameter written whole to a column is described as the column's type, but
                // without its type modifier, which it takes: `numeric(10,2)`'s precision and scale,
                // `varchar(20)`'s size. The server rounds 1.234 written to such a column, and refuses
                // a longer string, so the column's type is the stricter one, never the looser.
                let modified = {
                    let types = self.column_types.borrow();
                    let mut typmods = bare_written_to[i].iter().map(|(rel, att)| types.get(&(*rel, *att)).filter(|(t, _)| *t == o).map(|(_, m)| *m));
                    let first = typmods.next().flatten();
                    first.filter(|m| *m >= 0 && typmods.all(|other| other == Some(*m)))
                };
                let ty = modified.map_or_else(|| registry.render(o), |m| registry.render_typmod(o, m));
                // A bare parameter written whole to a column the CHECKs hold to bounds, a divisor or a
                // pattern takes them, as it takes the strings above.
                let held = self.written_facts.borrow();
                let facts = written_to[i]
                    .iter()
                    .filter(|_| bare)
                    .filter_map(|(rel, att)| held.get(&(*rel, *att)))
                    .fold(CheckFacts::default(), |known, facts| known.and(facts.clone()));
                // A parameter written to columns that share one comment carries it.
                let mut noted = written_to[i].iter().map(|(rel, att)| comments.written.get(&(*rel, *att)));
                let first = noted.next().flatten();
                let comment = first.filter(|c| noted.all(|other| other == Some(*c))).cloned();
                let stored = stored_in().next().filter(|_| ty.is_json() || bare && registry.holds_strings(o)).and_then(|(rel, att)| self.column_name(*rel, *att));
                let stored = stored.map(|name| Stored { name, select: selecting(i as i32 + 1).next().filter(|_| written_to[i].is_empty()) });
                Param { nullable, comment, delimiter: registry.delimiter(o), compared: compared.remove(&(i as i32 + 1)), stored, ..Param::new(name.clone(), strict_items(facts.apply(with_values(ty, values.as_deref(), registry.holds_strings(o)).with_document(document.as_ref())))) }
            })
            .collect();
        // Row count.
        let (cardinality, reason) = self.cardinality(&rewritten.sql, &lex::first_word(sql, lexed, Dialect::Postgres), parsed.as_ref(), &described, &trust, &catalog);
        let unique = result_keys(&rewritten.sql, parsed.as_ref(), &cardinality, &columns, &trust, &catalog);
        let key = shortest_key(&unique, &columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>());
        let order = result_order(&rewritten.sql, parsed.as_ref(), &cardinality, &columns, &trust, &catalog);
        let ordered = total_order(&rewritten.sql, parsed.as_ref(), &cardinality, &columns, &trust, &catalog);

        let spans = column_spans(sql, &rewritten);
        let targets = result_targets(sql, &rewritten);
        let mut analysis = Analysis {
            foreign_key_writes: false,
            kind: parsed.as_ref().map(|p| StatementKind::of(p.statement)),
            comment: None,
            params,
            columns,
            cardinality,
            cardinality_reason: reason,
            key,
            unique,
            order,
            ordered,
            outer: cardinality::outer(&rewritten.sql, parsed.as_ref().map(|p| p.has_locking)),
            value: false,
            rewritten,
            sql_mode: None,
            style: lexed.style,
            diagnostics,
            unresolved,
            structured: Vec::new(),
            errors: None,
            capabilities: None,
            read_only: false,
            notes,
            tables: None,
            does: None,
            places: Default::default(),
            update_reads: Vec::new(),
        };
        if !self.identities.borrow().is_empty() {
            self.identify(&mut analysis, &raw, &trust, &catalog.columns, &bare_written, &places);
        }
        crate::analysis::names(sql, Dialect::Postgres, &mut analysis, targets.as_deref(), &|i| spans.get(i).copied());
        Some(analysis)
    }

    /// Each relation's columns, by the relation's name as the statement writes it, every row of which
    /// a scan reads holds a value ([`Catalog::not_null`]).
    fn not_null_columns(&self) -> HashMap<String, HashSet<String>> {
        let relations = self.relations.borrow();
        let by_name = self.columns_by_name.borrow();
        let oids = self.oids_by_name.borrow();
        oids.iter()
            .filter_map(|(asked, oid)| {
                let (_, reads) = relations.get(oid)?;
                let columns = by_name.get(asked)?;
                Some((asked.clone(), columns.iter().filter(|(attnum, _)| reads.get(attnum) == Some(&true)).map(|(_, (name, _))| name.clone()).collect()))
            })
            .collect()
    }

    /// The columns of an UPDATE's or a DELETE's RETURNING list its WHERE is strict in, non-null
    /// ([`infer::write_narrowing`]), where nothing changes the row between the WHERE and the
    /// RETURNING: no rewrite rule, and no view, takes the write over; and for the target's own
    /// columns, no row trigger runs before the change or in its place (on an UPDATE, a delete's
    /// and an insert's too, which a row moved to another partition runs), and an UPDATE neither
    /// writes the column nor computes it again as a generated one.
    fn write_narrowed(&self, sql: &str, trust: &Trust, catalog: &Catalog, raw: &RawDescribe, described: &mut DescribedStatement) {
        let Some(found) = infer::write_narrowing(sql, trust, &catalog.columns) else { return };
        if found.columns.len() != described.columns.len() || found.columns.len() != raw.columns.len() {
            return;
        }
        let event = if found.update { cardinality::TRIGGER_ROW_UPDATE } else { cardinality::TRIGGER_ROW_DELETE };
        if catalog.rewritten.get(&found.target).is_some_and(|events| events & event != 0) {
            return;
        }
        let events = if found.update { cardinality::TRIGGER_ROW_INSERT | cardinality::TRIGGER_ROW_UPDATE | cardinality::TRIGGER_ROW_DELETE } else { cardinality::TRIGGER_ROW_DELETE };
        let triggered = catalog.row_triggers.get(&found.target).is_some_and(|mask| mask & events != 0);
        let stored = self.stored.borrow();
        for ((read, col), raw) in found.columns.iter().zip(described.columns.iter_mut()).zip(&raw.columns) {
            let Some((name, read)) = read else { continue };
            if *name != col.name {
                continue;
            }
            let holds = match read {
                infer::WriteRead::Joined => true,
                infer::WriteRead::Target(column) => !triggered && !found.assigned.contains(column) && (!found.update || stored.contains(&(raw.table, raw.attnum))),
            };
            if holds {
                col.nullable = false;
            }
        }
    }

    /// A statement of a kind the analysis does not read (DDL, a session setting, a transaction's
    /// control, EXPLAIN, CALL), typed from the server's describe alone: its parameters take the
    /// types the server gives them, and its columns, where it returns rows, may each be NULL, since
    /// nothing reads where they come from. One that returns none runs as a write does.
    fn command(&self, sql: &str, lexed: &Lexed, rewritten: Rewritten) -> Lazy<Analysis> {
        if copies_through_the_connection(&rewritten.sql) {
            let message = "COPY ... FROM STDIN and COPY ... TO STDOUT move their data through the connection, outside a statement's parameters and rows, so a typed .sql file cannot hold one: run it through the driver's own COPY support";
            return Some(bare(sql, lexed, Dialect::Postgres, vec![diag(message, 0, sql.trim_end().len(), 10)]));
        }
        let raw = match self.host.describe(&rewritten.sql)? {
            Ok(raw) => raw,
            Err(e) => {
                let mut d = db_diagnostic(sql, &rewritten, &e);
                d.message = lex::refused_command(&d.message);
                return Some(bare(sql, lexed, Dialect::Postgres, vec![d]));
            }
        };
        let mut oids = raw.params.clone();
        oids.extend(raw.columns.iter().map(|c| c.oid));
        self.types(&oids)?;
        let kind = lex::first_word(sql, lexed, Dialect::Postgres);
        // Postgres binds a parameter only in the commands it analyzes when it prepares them
        // (EXPLAIN, CALL, CREATE TABLE ... AS); in any other the server takes none, and a run that
        // passes one fails.
        let mut diagnostics = Vec::new();
        if let Some(at) = lexed.params.get(raw.params.len()).and_then(|name| lexed.placeholders.iter().find(|p| &p.name == name)) {
            let written = &sql[at.start..at.end];
            diagnostics.push(diag(format!("Postgres binds no parameter in this {} statement, so {written} cannot be passed: write its value into the statement", kind.to_ascii_uppercase()), at.start, at.end - at.start, 1));
            return Some(bare(sql, lexed, Dialect::Postgres, diagnostics));
        }
        let registry = self.registry.borrow();
        let columns: Vec<Column> = raw.columns.iter().map(|c| Column { delimiter: registry.delimiter(c.oid), ..Column::new(c.name.clone(), registry.render(c.oid), true) }).collect();
        let params = lexed.params.iter().zip(&raw.params).map(|(name, &o)| Param { delimiter: registry.delimiter(o), ..Param::new(name.clone(), strict_items(registry.render(o))) }).collect();
        // A CALL returns its OUT parameters' values as one row, and a procedure with none no row.
        let call = crate::stack::view(&rewritten.sql)
            .is_ok_and(|parsed| matches!(parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|n| n.node.as_ref()), Some(NodeEnum::CallStmt(_))));
        let cardinality = match columns.is_empty() {
            true => Cardinality::None,
            false if call => Cardinality::One,
            false => Cardinality::Many,
        };
        Some(Analysis {
            foreign_key_writes: false,
            // None of the five, `SELECT … INTO` included, which creates the table it fills.
            kind: Some(StatementKind::Other),
            comment: None,
            params,
            columns,
            cardinality,
            cardinality_reason: None,
            key: None,
            unique: Vec::new(),
            order: Vec::new(),
            ordered: false,
            outer: None,
            value: false,
            rewritten,
            sql_mode: None,
            style: lexed.style,
            diagnostics,
            unresolved: Vec::new(),
            structured: Vec::new(),
            errors: None,
            capabilities: None,
            read_only: false,
            notes: Vec::new(),
            tables: None,
            does: None,
            places: Default::default(),
            update_reads: Vec::new(),
        })
    }

    fn cardinality(&self, sql: &str, first_word: &str, parsed: Option<&Parsed>, described: &DescribedStatement, trust: &Trust, catalog: &Catalog) -> (Cardinality, Option<String>) {
        let Some(parsed) = parsed else {
            // Syntax of a server newer than the parser, or a statement nested past its bound. A command with no columns returns no rows; a query with none, such as `SELECT FROM t`, returns an empty row per row it reads, and one in parentheses has no first word.
            let query = matches!(first_word, "" | "select" | "with" | "values" | "table");
            let rows = if described.columns.is_empty() && !query { Cardinality::None } else { Cardinality::Many };
            return (rows, Some("the statement did not parse locally".into()));
        };
        // By the top statement, not `kind`: a SELECT over a data-modifying WITH is a mutation,
        // and its rows are still a SELECT's.
        if parsed.statement != "select" {
            if !parsed.has_returning || described.columns.is_empty() {
                return (Cardinality::None, None);
            }
            return match cardinality::dml(sql, trust, catalog) {
                Some(Ok(cardinality::Cardinality::One)) => (Cardinality::One, None),
                Some(Ok(cardinality::Cardinality::AtMostOne)) => (Cardinality::AtMostOne, None),
                Some(Err(why)) => (Cardinality::Many, Some(why)),
                None => (Cardinality::Many, None),
            };
        }
        match cardinality::exactly_one(sql, Dialect::Postgres, trust, catalog) {
            Ok(()) => (Cardinality::One, None),
            Err(_) => match cardinality::at_most_one(sql, Dialect::Postgres, trust, catalog) {
                Ok(()) => (Cardinality::AtMostOne, None),
                Err(why) => (Cardinality::Many, Some(why)),
            },
        }
    }

    // -----------------------------------------------------------------------------------------
    // Catalog
    // -----------------------------------------------------------------------------------------

    /// Load the types `oids` need, element and base types included, asking the host for the
    /// ones the registry lacks. One round per level of nesting.
    fn types(&self, oids: &[u32]) -> Lazy<()> {
        loop {
            let mut missing = Vec::new();
            {
                let registry = self.registry.borrow();
                for o in oids {
                    if *o != 0 {
                        registry.missing(*o, &mut missing);
                    }
                }
            }
            if missing.is_empty() {
                return Some(());
            }
            missing.sort_unstable();
            let rows = self.host.query_each(TYPE_QUERY, missing.iter().map(|o| vec![json!([o])]), Scope::Statement)?;
            let mut registry = self.registry.borrow_mut();
            registry.insert_rows(&rows.unwrap_or_default());
            for o in &missing {
                registry.insert_unknown(*o);
            }
        }
    }

    /// The views among `relations`, and the views those read: each view's name to its defining
    /// SELECT, and the relations their statements read that `relations` does not name, with the
    /// functions their statements call. Each such relation is prefetched, so a view among them is
    /// known a round later, and the answer waits until every one is.
    fn viewed(&self, relations: &[String]) -> Lazy<(HashMap<String, String>, Vec<String>, Vec<String>)> {
        let mut definitions = HashMap::new();
        let mut extra = Vec::new();
        let mut functions = Vec::new();
        let mut answered = true;
        let mut seen: HashSet<String> = relations.iter().cloned().collect();
        let mut queue: Vec<String> = relations.to_vec();
        while let Some(name) = queue.pop() {
            // The relation by its name as the statement writes it, `public.kv` as well as `kv`.
            let definition = {
                let known = self.relations.borrow();
                let views = self.views.borrow();
                let oid = self.oids_by_name.borrow().get(&name).copied().or_else(|| known.iter().find(|(_, (n, _))| analyze::relation_name("", n) == name).map(|(oid, _)| *oid));
                oid.and_then(|oid| views.get(&oid).cloned())
            };
            let Some(definition) = definition else { continue };
            let parsed = analyze::analyze(&definition).ok();
            functions.extend(parsed.iter().flat_map(|p| p.functions.iter().cloned()));
            let unread: Vec<String> = relations_of(parsed.as_ref()).into_iter().filter(|n| seen.insert(n.clone())).collect();
            definitions.insert(name, definition);
            // Unanswered, a view among them is only read a round later, and until then the views
            // are not all known: which list a relation is asked in turns on the views known so far.
            answered &= self.prefetch(&unread).is_some();
            extra.extend(unread.iter().cloned());
            queue.extend(unread);
        }
        answered.then(|| (definitions, sorted(extra), sorted(functions)))
    }

    /// Describe can report an origin even for a cast to the same type. Require a bare
    /// reference as well. For a parameter the server reports only a type: every occurrence
    /// must point directly to the same key in the statement's own scope.
    fn identify(
        &self, analysis: &mut Analysis, raw: &RawDescribe, trust: &Trust,
        columns: &Columns, bare_written: &[WrittenColumn], places: &[Option<std::ops::Range<usize>>],
    ) -> Option<()> {
        use crate::levels::{Level, Withs};
        use crate::resolution::{Kind, Operand};
        use syntax::postgres::protobuf::{AExprKind, Node};

        fn name(n: &Node) -> Option<&str> {
            if let NodeEnum::String(s) = n.node.as_ref()? { Some(&s.sval) } else { None }
        }
        let tree = crate::stack::view(&analysis.rewritten.sql).ok()?;
        let [stmt] = tree.protobuf.stmts.as_slice() else { return None };
        let top = stmt.stmt.as_ref()?.node.as_ref()?;
        let predicate = match top {
            NodeEnum::SelectStmt(s) => s.where_clause.as_deref(),
            NodeEnum::InsertStmt(_) => None,
            NodeEnum::DeleteStmt(s) => s.where_clause.as_deref(),
            NodeEnum::UpdateStmt(s) => s.where_clause.as_deref(),
            NodeEnum::MergeStmt(s) => s.join_condition.as_deref(),
            _ => return None,
        };
        let names = self.columns_by_name.borrow();
        let oids = self.oids_by_name.borrow();
        let types = self.column_types.borrow();
        let ids = self.identities.borrow();
        // The alias list and * count live columns, not attribute numbers.
        // Check both catalog reads agree, then index once even for a wide star.
        let mut attributes = HashMap::new();
        for (relation, known) in names.iter() {
            let (Some(&oid), Some(ordered)) = (oids.get(relation), columns.of(relation)) else { continue };
            if !ordered.iter().eq(known.values().map(|(name, _)| name)) { continue }
            for (position, &att) in known.keys().enumerate() {
                if ids.contains_key(&(oid, att)) {
                    attributes.insert((relation.as_str(), position), (oid, att));
                }
            }
        }
        let resolve = |level: &Level, parts: &[Node]| {
            let (last, prefix) = parts.split_last()?;
            let column = name(last)?;
            let qualifier = prefix.iter().map(name).collect::<Option<Vec<_>>>()?;
            attributes.get(&level.source_of(&qualifier, column)?).copied()
        };

        let mut uses = vec![Vec::new(); raw.params.len()];
        // A parameter's value, or with `elements` each element of the built-in array it is (a
        // list of IDs), compared with the key by the built-in `=` or `<>`, on the side given.
        let mut record = |number: i32, key, compared: Option<(&str, usize)>, elements: bool| {
            let i = usize::try_from(number).ok()?.checked_sub(1)?;
            let described = *raw.params.get(i)?;
            let ty = if elements { crate::pgtypes::builtin_element_of(described)? } else { described };
            let column = types.get(&key)?.0;
            if !compatible_id(column, ty) { return None }
            if let Some((operator, side)) = compared {
                let mut operands = [Operand::Is(column); 2];
                operands[side] = Operand::Param(Some(ty));
                trust.resolves(Kind::Infix, operator, &operands)?;
            }
            uses[i].push(ids.get(&key)?);
            Some(())
        };
        let mut equalities = |level: &Level, clause: &Node| {
            let key = |n: &Node| match &n.node {
                Some(NodeEnum::ColumnRef(c)) => resolve(level, &c.fields),
                _ => None,
            };
            let param = |n: &Node| match &n.node {
                Some(NodeEnum::ParamRef(p)) => Some(p.number),
                _ => None,
            };
            let mut pending = vec![clause];
            while let Some(node) = pending.pop() {
                let e = match node.node.as_ref() {
                    Some(NodeEnum::BoolExpr(b)) => {
                        pending.extend(&b.args);
                        continue;
                    }
                    Some(NodeEnum::AExpr(e)) => e,
                    _ => continue,
                };
                let [operator] = e.name.as_slice() else { continue };
                let Some(operator @ ("=" | "<>")) = name(operator) else { continue };
                let (Some(l), Some(r)) = (e.lexpr.as_deref(), e.rexpr.as_deref()) else { continue };
                match AExprKind::try_from(e.kind) {
                    Ok(AExprKind::AexprOp) => {
                        for (p, c, side) in [(l, r, 0), (r, l, 1)] {
                            if let (Some(key), Some(number)) = (key(c), param(p)) {
                                record(number, key, Some((operator, side)), false);
                            }
                        }
                    }
                    // `key = ANY (:ids)` and `key = ALL (:ids)` compare each element with the key.
                    Ok(AExprKind::AexprOpAny | AExprKind::AexprOpAll) => {
                        if let (Some(key), Some(number)) = (key(l), param(r)) {
                            record(number, key, Some((operator, 1)), true);
                        }
                    }
                    // `key IN (:a, :b)`, or NOT IN, compares each item with the key, at the key's type where
                    // every item is a parameter. Another value among them would take part in
                    // choosing the type the items are converted to.
                    Ok(AExprKind::AexprIn) => {
                        let Some(NodeEnum::List(list)) = &r.node else { continue };
                        if let (Some(key), Some(numbers)) = (key(l), list.items.iter().map(param).collect::<Option<Vec<_>>>()) {
                            for number in numbers {
                                record(number, key, Some((operator, 1)), false);
                            }
                        }
                    }
                    _ => {}
                }
            }
        };
        // A set operation has no single result scope. Its WITH queries still
        // have assignment destinations, resolved separately from that scope.
        let scope = jsonshape::top_context(top).map(|(targets, from, with)| {
            let withs = Withs::default().with(with, columns);
            let level = Level::with_joins(&from, &withs, columns, Some(top), &mut equalities);
            if let Some(clause) = predicate {
                equalities(&level, clause);
            }
            (targets, level)
        });
        // An INSTEAD rule can redirect a bare assignment and substitute an
        // expression for RETURNING even when Describe names the original key.
        let written = self.written_rows.borrow();
        for w in bare_written {
            if !written.as_ref().and_then(|rows| rows.targets.get(&w.relation)).is_some_and(|events| events & w.event != 0) {
                record(w.param, (w.relation, w.attribute), None, false);
            }
        }
        // Each parameter's appearances in the tree the walk reads, which repeats one a row
        // comparison compares more than once (`row_comparisons`), so that every one is a use.
        let counts = match uses.iter().any(|keys| !keys.is_empty()) {
            true => crate::literals::appearances(tree.json().ok()?),
            false => HashMap::new(),
        };
        for ((param, keys), number) in analysis.params.iter_mut().zip(uses).zip(1..) {
            if let Some(first) = keys.first() {
                if keys.iter().all(|key| key == first) && counts.get(&number) == Some(&keys.len()) {
                    param.identity = Some(first.to_string());
                }
            }
        }

        let Some((targets, level)) = scope else { return Some(()) };
        if written.as_ref().is_some_and(|rows| rows.taken_over) {
            return Some(());
        }
        // Use the same places as the shape analysis, including the server's
        // widths when more than one star can expand. An origin alone cannot
        // distinguish a bare read from the same column cast to its own type.
        let rows = Rows::of(top);
        for (target, place) in targets.iter().zip(places) {
            let (Some(NodeEnum::ResTarget(t)), Some(place)) = (&target.node, place) else { continue };
            let Some(val) = t.val.as_deref() else { continue };
            let Some(NodeEnum::ColumnRef(c)) = &val.node else { continue };
            let returned = rows.as_ref().and_then(|rows| rows.read(c, &|_| false));
            let c = returned.as_ref().map_or(c, |(column, _)| column);
            let mut mark = |i: usize, key| {
                let col = &raw.columns[i];
                let origin = (col.table, col.attnum);
                if key == Some(origin) && types.get(&origin).is_some_and(|t| t.0 == col.oid) {
                    analysis.columns[i].identity = ids.get(&origin).cloned();
                }
            };
            if jsonshape::is_star(val) {
                let (_, prefix) = c.fields.split_last()?;
                let qualifier = prefix.iter().map(name).collect::<Option<Vec<_>>>()?;
                let Some(sources) = level.star_sources(&qualifier).filter(|s| s.len() == place.len()) else { continue };
                for (i, (relation, position)) in place.clone().zip(sources) {
                    mark(i, relation.and_then(|r| attributes.get(&(r, position)).copied()));
                }
            } else if place.len() == 1 {
                mark(place.start, resolve(&level, &c.fields));
            }
        }
        Some(())
    }

    /// Every column and every column type of the named relations, in one round, so `settle`
    /// and `types` have their answers before the describe is back.
    fn prefetch(&self, relations: &[String]) -> Lazy<()> {
        if relations.is_empty() {
            return Some(());
        }
        let columns = by_relation(self.host, RELATION_COLUMNS_QUERY, relations);
        let types = by_relation(self.host, RELATION_TYPES_QUERY, relations);
        let (Some(columns), Some(types)) = (columns, types) else { return None };
        let mut known = self.relations.borrow_mut();
        for row in columns.unwrap_or_default() {
            let (Some(oid), Some(name), Some(attnum), Some(written)) = (row.first().and_then(as_u32), row.get(1).and_then(as_str), row.get(2).and_then(as_u32), row.get(3).and_then(as_bool)) else { continue };
            // A read trusts only a valid NOT NULL that holds through the inheritance tree; a
            // write meets the constraint as it stands, valid or not.
            let read = row.get(6).and_then(as_bool).unwrap_or(false);
            known.entry(oid).or_insert_with(|| (name.to_string(), HashMap::new())).1.insert(attnum as i32, read);
            if row.get(7).and_then(as_bool) == Some(true) {
                self.stored.borrow_mut().insert((oid, attnum as i32));
            }
            if let (Some(type_oid), Some(typmod)) = (row.get(9).and_then(as_u32), row.get(10).and_then(Value::as_i64)) {
                self.column_types.borrow_mut().insert((oid, attnum as i32), (type_oid, typmod as i32));
                if let Some(key) = row.get(11).and_then(|key| column_identity(type_oid, key)) {
                    self.identities.borrow_mut().insert((oid, attnum as i32), key);
                }
            }
            // The columns by the relation's name as the statement writes it (`public.kv` or
            // `kv`), which is how the parse names what a parameter is written to.
            let asked = row.get(8).and_then(as_str).unwrap_or(name);
            if let Some(column) = row.get(5).and_then(as_str) {
                self.columns_by_name.borrow_mut().entry(asked.to_string()).or_default().insert(attnum as i32, (column.to_string(), written));
            }
            self.oids_by_name.borrow_mut().insert(asked.to_string(), oid);
            if let Some(definition) = row.get(4).and_then(as_str) {
                self.views.borrow_mut().insert(oid, definition.trim_end().trim_end_matches(';').to_string());
            }
        }
        self.registry.borrow_mut().insert_rows(&types.unwrap_or_default());
        Some(())
    }

    /// The parameters the caller may pass null for, by number: each one cast to `nullable(…)`
    /// (`marked`), and each one written bare to a column, element or field
    /// that may hold null, wherever it is written (a parameter that also fills a column that
    /// refuses null cannot be null). A column refuses null by its `NOT NULL`, by its domain's
    /// (declared `not null`, or checking `VALUE IS NOT NULL`), or by a CHECK that tests it `IS NOT
    /// NULL` ([`not_null_check`]). Any other cast parameter is its cast's type, which the cast states
    /// whole, and nothing else lets a parameter take null: not a `coalesce` of it, not a null test.
    /// The rules take every other parameter as a non-null value, which is what its TypeScript type
    /// promises. Beside them, each marked parameter written whole to a column that refuses null, as
    /// `(parameter, relation, column)`.
    fn nullable_params(&self, parsed: Option<&Parsed>, parts: &[analyze::PartialWrite], relations: &[String], marked: &HashSet<i32>) -> Lazy<Nullable> {
        let mut out = Nullable { params: marked.clone(), refused: Vec::new() };
        let Some(parsed) = parsed else { return Some(out) };
        let checked: Vec<&(i32, String, analyze::Filled)> = parsed.filled.iter().chain(&parsed.selected).filter(|(n, _, _)| marked.contains(n)).collect();
        if parsed.bare.is_empty() && parts.is_empty() && checked.is_empty() {
            return Some(out);
        }
        let mut written: Vec<String> = parsed.bare.iter().chain(checked.iter().copied()).map(|(_, relation, _)| relation.clone()).collect();
        written.extend(parts.iter().map(|p| p.relation.clone()));
        written.sort();
        written.dedup();
        let trust = self.session.trust(self.host);
        // Which CHECKs are enforced is a column only PostgreSQL 18 has, so the query waits on the
        // server's version, which `trust` holds.
        let refusing = trust.and_then(|trust| by_relation(self.host, refusals_query(trust, !parts.is_empty()), &written));
        let prefetched = self.prefetch(relations);
        let (refusing, ()) = (refusing?, prefetched?);
        // Per relation, by attribute: whether the column refuses null.
        let mut refuses: HashMap<(String, i32), bool> = HashMap::new();
        // A view's column may refuse null, by its table or a rule or trigger behind it, but need
        // not: a parameter cast to `nullable(…)` is the caller's word that it may be null there.
        let mut views: HashSet<String> = HashSet::new();
        // Per relation, each column's attribute by name, and the expressions of the generated
        // columns that refuse null of the relation and of each partition and child of it, each
        // with whether every function it runs is strict.
        let mut attributes = HashMap::new();
        let mut generated: HashMap<String, HashSet<(String, bool)>> = HashMap::new();
        let mut inherited: HashMap<String, HashSet<(String, bool)>> = HashMap::new();
        let mut child_checks: HashMap<(&str, &str), Vec<(bool, &str)>> = HashMap::new();
        let rows = refusing.unwrap_or_default();
        for row in &rows {
            // A generation expression or a descendant's CHECK. Only an
            // UPDATE that includes children reaches plain inheritance.
            if let (Some(relation), Some(Value::Null), Some(column), Some(expression)) = (row.first().and_then(as_str), row.get(1), row.get(2).and_then(as_str), row.get(7).and_then(as_str)) {
                let routed = row.get(8).and_then(as_bool) != Some(false);
                if row.get(3) == Some(&Value::Null) {
                    child_checks.entry((relation, column)).or_default().push((routed, expression));
                } else if row.get(3).and_then(as_bool).is_some_and(|not_null| refused(column, not_null, row.get(4), row.get(5))) {
                    (if routed { &mut generated } else { &mut inherited }).entry(relation.to_string()).or_default().insert((expression.to_string(), row.get(9).and_then(as_bool) == Some(true)));
                }
                continue;
            }
            let (Some(relation), Some(attnum), Some(column), Some(not_null)) = (row.first().and_then(as_str), row.get(1).and_then(as_u32), row.get(2).and_then(as_str), row.get(3).and_then(as_bool)) else { continue };
            if row.get(6).and_then(as_bool) == Some(true) {
                views.insert(relation.to_string());
            }
            refuses.insert((relation.to_string(), attnum as i32), refused(column, not_null, row.get(4), row.get(5)));
            attributes.insert((relation, column), (attnum as i32, row));
        }
        for (relation, expressions) in &generated {
            for column in refused_by_generated(expressions) {
                if let Some(&(attnum, _)) = attributes.get(&(relation.as_str(), column.as_str())) {
                    refuses.insert((relation.clone(), attnum), true);
                }
            }
        }
        // The columns only a child of plain inheritance refuses null in, for the writes that reach it.
        let mut by_children: HashSet<(String, i32)> = HashSet::new();
        for (relation, expressions) in &inherited {
            for column in refused_by_generated(expressions) {
                if let Some(&(attnum, _)) = attributes.get(&(relation.as_str(), column.as_str())) {
                    by_children.insert((relation.clone(), attnum));
                }
            }
        }
        let columns = self.columns_by_name.borrow();
        // The column `column` of `relation` names, and whether it refuses null; a column the
        // refusals do not name keeps its NOT NULL alone.
        let column_of = |n: i32, relation: &String, column: &analyze::Filled| {
            let known = columns.get(relation)?;
            let (attnum, (name, not_null)) = match column {
                analyze::Filled::Name(name) => known.iter().find(|(_, (c, _))| c == name),
                analyze::Filled::Position(i) => known.iter().nth(*i),
            }?;
            let reaches = by_children.contains(&(relation.clone(), *attnum)) && parsed.inherited_fills.iter().any(|(m, r, c)| *m == n && r == relation && c == column);
            Some((name.clone(), reaches || refuses.get(&(relation.clone(), *attnum)).copied().unwrap_or(*not_null)))
        };
        let mut fills: HashMap<i32, bool> = HashMap::new();
        for (n, relation, column) in &parsed.bare {
            if let Some((_, refused)) = column_of(*n, relation, column) {
                *fills.entry(*n).or_insert(true) &= !refused;
            }
        }
        // NOT NULL on the container says nothing about a part. A CHECK
        // or generated column can constrain a part, and a view can hide it.
        let container = |part: &analyze::PartialWrite| {
            use analyze::Reach;
            let rel = part.relation.as_str();
            let key = (rel, part.column.as_str());
            let &(attnum, row) = attributes.get(&key)?;
            if row.get(6).and_then(as_bool)? || generated.contains_key(rel) || (part.reach == Reach::All && inherited.contains_key(rel)) {
                return None;
            }
            // IS NOT NULL on a composite tests its fields too. On an array
            // it only tests the container, unless another conjunct goes further.
            let container_only = |check: &str| part.path.first() == Some(&analyze::Part::Element) && not_null_check(check, &part.column, true);
            let reaches = |routed| part.reach == Reach::All || (part.reach == Reach::Routed && routed);
            if !row.get(5)?.as_array()?.is_empty() || !row.get(4)?.as_array()?.iter().all(|v| v.as_str().is_some_and(container_only))
                || child_checks.get(&key).into_iter().flatten().any(|&(routed, check)| reaches(routed) && !container_only(check)) {
                return None;
            }
            let oid = *self.oids_by_name.borrow().get(rel)?;
            self.column_types.borrow().get(&(oid, attnum)).map(|&(ty, _)| ty)
        };
        for part in parts {
            *fills.entry(part.param).or_insert(true) &= container(part).is_some_and(|oid| nullable_part(&self.registry.borrow(), oid, &part.path));
        }
        out.params.extend(fills.into_iter().filter(|(_, nullable)| *nullable).map(|(n, _)| n));
        for (n, relation, column) in checked {
            if views.contains(relation) {
                continue;
            }
            if let Some((name, true)) = column_of(*n, relation, column) {
                out.refused.push((*n, relation.clone(), name));
            }
        }
        Some(out)
    }

    /// Resolve a parameter's destination by name or place. Keep its event with it
    /// even when some other assignment's column cannot be resolved.
    fn columns_of(&self, filled: &[(i32, String, analyze::Filled)], relations: &[String], events: Option<&[u32]>) -> Lazy<Vec<WrittenColumn>> {
        if filled.is_empty() {
            return Some(Vec::new());
        }
        self.prefetch(relations)?;
        let columns = self.columns_by_name.borrow();
        let oids = self.oids_by_name.borrow();
        let mut out = Vec::new();
        for (i, (n, relation, column)) in filled.iter().enumerate() {
            let (Some(known), Some(oid)) = (columns.get(relation), oids.get(relation)) else { continue };
            let attnum = match column {
                analyze::Filled::Name(name) => known.iter().find(|(_, (c, _))| c == name).map(|(a, _)| *a),
                analyze::Filled::Position(i) => known.keys().nth(*i).copied(),
            };
            if let Some(attnum) = attnum {
                out.push(WrittenColumn { param: *n, relation: *oid, attribute: attnum, event: events.map_or(0, |events| events[i]) });
            }
        }
        Some(out)
    }

    /// A column of a relation the statement names, as it names the relation (`orders.details`).
    fn column_name(&self, relation: u32, attribute: i32) -> Option<String> {
        let oids = self.oids_by_name.borrow();
        let name = oids.iter().filter(|(_, oid)| **oid == relation).map(|(name, _)| name).min()?;
        let (column, _) = self.columns_by_name.borrow().get(name)?.get(&attribute)?.clone();
        Some(format!("{name}.{column}"))
    }

    /// Per column of `sql`, described as `described`, its type where what the statement builds
    /// settles it ([`Shaped`]): the JSON its own constructors build, the fields of a whole row of no
    /// type the catalog has or of an array of rows, the JSON or the rows it reads straight from a
    /// WITH query or a derived table, and a WITH query's SEARCH or CYCLE column of rows. `None`
    /// where the describe's type stands. Where the statement edits objects, the second reading
    /// fills in what the first could not type ([`jsonshape::holds_edit`]).
    fn shaped_columns(&self, sql: &str, described: &[DescribedColumn], trust: &Trust, columns: &Columns, params: &[u32]) -> Lazy<(Vec<Option<Shaped>>, TargetPlaces)> {
        let first = self.read_columns(sql, described, trust, columns, params);
        if !jsonshape::holds_edit(sql) {
            return first;
        }
        self.edited.set(true);
        let edited = self.read_columns(sql, described, trust, columns, params);
        self.edited.set(false);
        let ((first, places), (edited, _)) = (first?, edited?);
        let shaped = described.iter().zip(first).zip(edited).map(|((col, was), now)| match (was, now) {
            (Some(mut was), Some(now)) => {
                if jsonshape::refine(&mut was.ty, &now.ty) {
                    was.nullable &= now.nullable;
                    was.unresolved = now.unresolved;
                }
                Some(was)
            }
            (None, Some(now)) if !jsonshape::untyped(&now.ty) => Some(Shaped { nullable: col.nullable && now.nullable, ..now }),
            (was, _) => was,
        });
        // The places are the first reading's, which the edits do not move.
        Some((shaped.collect(), places))
    }

    /// [`Engine::shaped_columns`] in one reading of `sql` ([`jsonshape::plan`]).
    fn read_columns(&self, sql: &str, described: &[DescribedColumn], trust: &Trust, columns: &Columns, params: &[u32]) -> Lazy<(Vec<Option<Shaped>>, TargetPlaces)> {
        let (plan, outcomes) = self.shapes(sql, trust, columns, params, MAX_ITEM_DEPTH)?;
        // Each target's shape, in the column the target is.
        let places = self.places(sql, described.len(), trust)?;
        let mut targets: Vec<Option<&jsonshape::Shape>> = vec![None; places.len()];
        for (target, shape) in &plan.columns {
            if let Some(slot) = targets.get_mut(*target) {
                *slot = Some(shape);
            }
        }
        let shapes = crate::analysis::by_column(targets, &places, described.len(), None);
        let open = shapes.iter().any(Option::is_none);
        let built = if open { self.built(sql, described, trust, columns, params, MAX_ITEM_DEPTH)? } else { vec![None; described.len()] };
        let mut shape_oids = Vec::new();
        for (_, shape) in &plan.columns {
            jsonshape::oids(shape, &outcomes, params, &mut shape_oids);
        }
        self.types(&shape_oids)?;
        self.stored_checks(outcomes.iter().flatten().flat_map(|o| o.columns.iter()).chain(described), trust)?;

        let record = |c: &DescribedColumn| c.type_oid == crate::pgtypes::oid::RECORD || c.type_oid == crate::pgtypes::oid::RECORD_ARRAY;
        let generated = if described.iter().any(record) { self.generated_rows(sql, described.len(), trust)? } else { vec![None; described.len()] };
        let registry = self.registry.borrow();
        let mut out = Vec::with_capacity(described.len());
        for (position, ((col, built), shape)) in described.iter().zip(&built).zip(shapes).enumerate() {
            // A whole row of no type the catalog has, or an array of them, whose shape reads to
            // the row's fields; else the describe's type stands.
            let rows_of_table = |c: &DescribedColumn| registry.get(c.type_oid).is_some_and(|t| t.kind == crate::pgtypes::TypeKind::Array && t.elem.and_then(|e| registry.get(e)).is_some_and(|e| e.kind == crate::pgtypes::TypeKind::Composite));
            let row = shape.filter(|_| record(col) || rows_of_table(col)).and_then(|shape| jsonshape::resolve_row(shape, &outcomes, &registry, params)).map(|r| jsonshape::Resolved { ty: named_as(r.ty, col.type_oid, &registry), ..r });
            out.push(match (shape, built) {
                (Some(shape), _) if jsonshape::is_json(&registry, col.type_oid) => {
                    let resolved = jsonshape::resolve(shape, &outcomes, &registry, params);
                    // The document under the column's own type's name, `json` or `jsonb`. The
                    // statement's describe and its shape each read the same value soundly, so it is
                    // NULL only where both say it may be.
                    let ty = Type { label: registry.render(col.type_oid).label, ..resolved.ty };
                    Some(Shaped { ty, nullable: col.nullable && !resolved.non_null, unresolved: resolved.unresolved })
                }
                // A whole row of no type the catalog has, or an array of them: the row's fields,
                // as a probe of its columns reads them.
                (Some(_), _) if row.is_some() => {
                    let resolved = row.expect("a row's fields");
                    Some(Shaped { ty: resolved.ty, nullable: col.nullable && !resolved.non_null, unresolved: resolved.unresolved })
                }
                // The item's own result settled whether the column is NULL, an outer join here
                // included; what it builds is its document.
                (None, Some(built)) => Some(Shaped { ty: Type { label: registry.render(col.type_oid).label, ..built.ty.clone() }, nullable: col.nullable || !built.non_null, unresolved: built.unresolved.clone() }),
                // A WITH query's SEARCH or CYCLE column of rows.
                _ if record(col) && generated[position].is_some() => Some(Shaped { ty: generated[position].clone().expect("a generated column's type"), nullable: col.nullable, unresolved: Vec::new() }),
                _ => None,
            });
        }
        Some((out, places))
    }

    /// Ask for the describes the JSON shapes of `sql` read ahead of the rounds that read them: the
    /// probes that carry no placeholder at once, and once the describe has said what they are pinned
    /// with, every probe and every probe that settles them, pinned. The shapes are read only after
    /// the columns are settled, rounds later.
    fn prewarm_shapes(&self, sql: &str, trust: Option<&Trust>, columns: Option<&Columns>) {
        for probe in &jsonshape::probes_ahead(sql) {
            self.prewarm(&probe.sql);
        }
        // The widths of several `*`s, which place the columns' shapes ([`Engine::places`]).
        if infer::target_widths(sql).is_some_and(|widths| widths.iter().filter(|w| w.is_none()).count() > 1) {
            for probe in jsonshape::star_probes(sql).iter().flatten() {
                self.prewarm(probe);
            }
        }
        // The widths of the items a `*` shows several of ([`Engine::star_spans`]).
        for read in infer::item_reads(sql).map(|(reads, _)| reads).unwrap_or_default() {
            let infer::ItemRead::Star { items: Some(items) } = read else { continue };
            if items.len() > 1 {
                for probe in items.iter().filter_map(|(name, _)| jsonshape::item_star_probe(sql, name.as_deref()?)) {
                    self.prewarm(&probe);
                }
            }
        }
        if let (true, Some(trust), Some(columns)) = (self.pinned.get(), trust, columns) {
            self.prewarmed.borrow_mut().insert(sql.to_string());
            for edited in [false, true].into_iter().filter(|edited| !edited || jsonshape::holds_edit(sql)) {
                for probe in jsonshape::plan(sql, Dialect::Postgres, trust, columns, edited, false).statements() {
                    self.prewarm_probe(&probe.sql, trust);
                }
            }
        }
    }

    /// The values each result column of `sql` holds ([`crate::literals::columns`]).
    fn values(&self, sql: &str, trust: &Trust, columns: &Columns, tested: bool) -> Option<(Vec<Option<Vec<Literal>>>, bool)> {
        let written = match self.written_rows.borrow().as_ref().filter(|rows| !rows.targets.is_empty()) {
            Some(rows) => self.oids_by_name.borrow().iter().filter(|(_, oid)| rows.targets.contains_key(oid)).map(|(name, _)| name.clone()).collect(),
            None => HashSet::new(),
        };
        crate::literals::columns(sql, crate::literals::Reads { columns, views: &self.definitions.borrow(), written: &written, trust, tested })
    }

    /// The JSON shapes `sql`'s own constructors build, with the describes of the probes they read
    /// and the JSON each probe column reads from a WITH query or a derived table ([`Engine::built`]).
    fn shapes(&self, sql: &str, trust: &Trust, columns: &Columns, params: &[u32], depth: usize) -> Lazy<(jsonshape::Plan, Vec<Option<jsonshape::Outcome>>)> {
        let mut plan = jsonshape::plan(sql, Dialect::Postgres, trust, columns, self.edited.get(), false);
        // The server refuses a probe for one value it holds, which says nothing of the others there.
        if self.drafts(&plan, trust).iter().zip(&plan.shared).any(|((_, one), shared)| *shared && matches!(one, Some(None))) {
            plan = jsonshape::plan(sql, Dialect::Postgres, trust, columns, self.edited.get(), true);
        }
        let described = self.drafts(&plan, trust);
        let mut pending = described.iter().any(|(_, one)| one.is_none());
        // A whole row an outer join may null is read again with the row there, over the same
        // `FROM` its probe was described over, for the fields an object that exists holds: after
        // every probe, since a field without it is only less precise.
        let mut present = Vec::with_capacity(plan.probes.len());
        for (i, (probe, (text, one))) in plan.probes.iter().zip(&described).enumerate() {
            let read = match (plan.present.get(i).and_then(Option::as_ref), one) {
                (Some(read), Some(Some(_))) => if *text == probe.sql { Some(read.sql.as_str()) } else { read.wider.as_deref() },
                _ => None,
            };
            present.push(match read.map(|read| self.draft(read, trust, false)) {
                Some(None) => {
                    pending = true;
                    None
                }
                Some(Some(found)) => found,
                None => None,
            });
        }
        let mut outcomes: Vec<Option<jsonshape::Outcome>> = Vec::with_capacity(plan.probes.len());
        for (((text, one), present), (unsure, written)) in described.into_iter().zip(present).zip(plan.unsure.iter().zip(&plan.written)) {
            let Some(Some(mut d)) = one else {
                outcomes.push(None);
                continue;
            };
            for &at in unsure {
                if let Some(column) = d.columns.get_mut(at) {
                    column.nullable_items = Some(true);
                }
            }
            let present = present.filter(|p| p.columns.len() == d.columns.len()).map(|p| p.columns.iter().map(|c| c.nullable).collect());
            // The probe described, which may be the wider one: its FROMs around hold the outer joins
            // that can null a row the narrow one reads.
            let outer_join = analyze::analyze(text).map(|a| a.has_outer_join).unwrap_or(true);
            let mut built = match self.built(text, &d.columns, trust, columns, params, depth) {
                Some(built) => built,
                None => {
                    pending = true;
                    Vec::new()
                }
            };
            for &at in written {
                let registry = self.registry.borrow();
                let array = |c: &&mut DescribedColumn| registry.get(registry.resolve_domain(c.type_oid)).is_some_and(|t| t.kind == crate::pgtypes::TypeKind::Array);
                if let Some(column) = d.columns.get_mut(at).filter(array) {
                    (column.type_oid, column.nullable_items) = (crate::pgtypes::oid::JSON, None);
                    built.get_mut(at).into_iter().for_each(|built| *built = None);
                }
            }
            let read = |tested: bool| self.values(text, trust, columns, tested).map(|(values, _)| values).filter(|v| v.len() == d.columns.len()).unwrap_or_default();
            let mut values = read(false);
            if values.iter().any(Option::is_some) {
                let left = read(true);
                let registry = self.registry.borrow();
                // An enum the database names keeps its whole list, since a client declares one type by the
                // name, but for the one value a WHERE or a branch of a CASE leaves, by which its object is
                // told from another branch's. Any other list is what the tests left.
                let named = |c: &DescribedColumn| registry.get(registry.resolve_domain(c.type_oid)).is_some_and(|t| t.kind == crate::pgtypes::TypeKind::Enum);
                values = values.into_iter().zip(left).zip(&d.columns).map(|((whole, left), c)| left.filter(|left| left.len() == 1 || !named(c)).or(whole)).collect();
            }
            outcomes.push(Some(jsonshape::Outcome { columns: d.columns, outer_join, present, built, values }));
        }
        if pending {
            return None;
        }
        Some((plan, outcomes))
    }

    /// Per probe of `plan`, the text that was described and its describe.
    fn drafts<'p>(&self, plan: &'p jsonshape::Plan, trust: &Trust) -> Vec<(&'p str, Lazy<Option<DescribedStatement>>)> {
        // Each statement the JSON is read through is a query of its own, allowed what one is: a
        // column's are never another's, nor those that settle the statement's other columns.
        let limits = self.limits.get();
        let queries = plan.statements().filter(|p| !self.probed.borrow().contains(&p.sql)).count();
        self.limits.set(Limits { probes: limits.probes + QUERY_PROBES * queries, calls: limits.calls + QUERY_PROBE_CALLS * queries });
        let read = |((probe, plain), &held): ((&'p jsonshape::Probe, &'p Option<jsonshape::Probe>), &bool)| {
            // A bare name read as an item's whole row may be a column of a FROM around it, which the narrow probe leaves out: such a probe is read over every FROM around it.
            let around_first = probe.wider.is_some() && infer::whole_row_names(&probe.sql).is_none_or(|names| !names.is_empty());
            fn forms(probe: &jsonshape::Probe, wide: bool) -> impl Iterator<Item = &str> {
                Some(probe.sql.as_str()).filter(|_| !wide).into_iter().chain(probe.wider.as_deref())
            }
            let mut one = ("", Some(None));
            for sql in forms(probe, around_first).chain(plain.iter().flat_map(|plain| forms(plain, around_first))) {
                one = (sql, self.draft(sql, trust, held));
                if !matches!(one.1, Some(None)) {
                    break;
                }
            }
            one
        };
        plan.probes.iter().zip(&plan.plain).zip(&plan.held).map(read).collect()
    }

    /// Per column of `sql`, described as `described`, the JSON a WITH query or a derived table
    /// builds in it, for a JSON column `sql` reads straight from one ([`infer::ItemRead::Column`]):
    /// the shape of the item's constructor, resolved, or for a column the item reads the same way
    /// from an item of its own, that one's, `depth` levels down at most. Such a column is as
    /// nullable as the item's result and the joins of `sql` make it, which settling it already
    /// says; `coalesce(c, '[]')` of one is its array and never NULL, as `coalesce(c, '{}')` is its object
    /// of any keys. A `*` over an item reads each of
    /// the item's columns by the name the result gives it. Each target's reads go in the columns the
    /// target is ([`Engine::places`]). The item's column goes by the name its alias or the WITH
    /// clause gives it and is found by its place, so a name the item's result holds twice finds none.
    fn built(&self, sql: &str, described: &[DescribedColumn], trust: &Trust, columns: &Columns, params: &[u32], depth: usize) -> Lazy<Vec<Option<jsonshape::Built>>> {
        let none = vec![None; described.len()];
        let json = |c: &DescribedColumn| jsonshape::is_json(&self.registry.borrow(), c.type_oid) || self.row_or_rows(c.type_oid);
        if depth == 0 || !described.iter().any(json) {
            return Some(none);
        }
        let Some((reads, queries)) = infer::item_reads(sql) else { return Some(none) };
        let places = self.places(sql, described.len(), trust)?;
        if places.len() != reads.len() {
            return Some(none);
        }
        let spans = self.star_spans(sql, &reads, &places, trust)?;
        // Each column read straight from an item, by its name there, the empty value `coalesce(…,
        // '[]')` or `coalesce(…, '{}')` defaults it to, and for one a `*` shows, the name its item
        // goes by.
        let mut wanted: Vec<(usize, usize, &str, Option<infer::Empty>, Option<&str>)> = Vec::new();
        for ((read, place), spans) in reads.iter().zip(&places).zip(&spans) {
            match (read, place) {
                (infer::ItemRead::Column { item, column }, Some(place)) => wanted.push((place.start, *item, column.as_str(), None, None)),
                (infer::ItemRead::Defaulted { item, column, to }, Some(place)) => wanted.push((place.start, *item, column.as_str(), Some(*to), None)),
                // A `*` reads each of an item's columns by the name the result gives it.
                (infer::ItemRead::Star { items: Some(items) }, _) => {
                    for ((name, _), (item, span)) in items.iter().zip(spans) {
                        let infer::Item::Query(item) = item else { continue };
                        wanted.extend(span.clone().into_iter().flatten().map(|at| (at, *item, described[at].name.as_str(), None, name.as_deref())));
                    }
                }
                _ => {}
            }
        }
        let mut out = none;
        let mut pending = false;
        for (at, item, column, defaulted, star) in wanted {
            let col = &described[at];
            if !json(col) {
                continue;
            }
            match self.item_built(&queries[item], column, self.row_or_rows(col.type_oid), trust, columns, params, depth) {
                // A LATERAL item's column a `*` shows is what `item.column` is over the statement's
                // FROM and WHERE, which reads the item in its own context ([`jsonshape::plan`]).
                Some(None) if queries[item].lateral && star.is_some() => {
                    let Some(probe) = star.and_then(|name| jsonshape::column_probe(sql, name, column)) else { continue };
                    match self.probe(&probe, trust) {
                        Some(Some(found)) if found.columns.len() == 1 => match self.read_columns(&probe, &found.columns, trust, columns, params) {
                            Some((mut shaped, _)) => out[at] = shaped.swap_remove(0).map(|s| jsonshape::Built { ty: s.ty, non_null: !s.nullable, unresolved: s.unresolved }),
                            None => pending = true,
                        },
                        Some(_) => {}
                        None => pending = true,
                    }
                }
                Some(found) => {
                    // An empty default keeps what the item builds only where it is one of that
                    // kind: `'[]'` an array, `'{}'` an object of any keys.
                    out[at] = found.and_then(|b| match defaulted {
                        None => Some(b),
                        Some(infer::Empty::Array) => jsonshape::is_list(&b.ty).then_some(jsonshape::Built { non_null: true, ..b }),
                        Some(infer::Empty::Object) => jsonshape::is_record(&b.ty).then_some(jsonshape::Built { non_null: true, ..b }),
                    })
                }
                None => pending = true,
            }
        }
        if pending {
            return None;
        }
        Some(out)
    }

    /// The JSON one item's column `column` holds ([`Engine::built`]).
    /// Whether every bare name an item reads as an item's whole row is that row in place: Postgres reads a bare name as a column of any query in scope first, so it is not where a table the statement reads, at any depth, has a column of the name, or, for a LATERAL item, an item beside it does (`c` is `cc.c` in `cc, LATERAL (SELECT to_jsonb(c) FROM t c)`).
    fn names_clear(&self, query: &infer::ItemQuery, trust: &Trust) -> Lazy<bool> {
        let Some(names) = infer::whole_row_names(&query.sql) else { return Some(false) };
        if names.is_empty() {
            return Some(true);
        }
        if names.iter().any(|n| self.columns_by_name.borrow().values().any(|columns| columns.values().any(|(name, _)| name == n))) {
            return Some(false);
        }
        let Some(around) = query.around.as_ref().filter(|a| query.lateral && a.reads_beside()) else { return Some(true) };
        let Some(beside) = self.probe(&around.beside(), trust)? else { return Some(false) };
        Some(beside.columns.iter().all(|c| !names.contains(&c.name)))
    }

    /// Where each target of `sql`'s select list, or of a write's RETURNING list, lies among its
    /// `count` result columns ([`crate::analysis::places`]). One `*` is what the other targets leave; of
    /// several, each is as wide as the server describes it alone in the statement's scope
    /// ([`jsonshape::star_probes`]). Empty where the statement has no such list.
    fn places(&self, sql: &str, count: usize, trust: &Trust) -> Lazy<TargetPlaces> {
        let Some(mut widths) = infer::target_widths(sql) else { return Some(Vec::new()) };
        if widths.iter().filter(|w| w.is_none()).count() > 1 {
            let mut pending = false;
            for (width, probe) in widths.iter_mut().zip(jsonshape::star_probes(sql)) {
                let Some(probe) = probe.filter(|_| width.is_none()) else { continue };
                match self.probe(&probe, trust) {
                    Some(described) => *width = described.map(|d| d.columns.len()),
                    None => pending = true,
                }
            }
            if pending {
                return None;
            }
        }
        Some(crate::analysis::places(&widths, count))
    }

    /// For each `*` among `reads` ([`infer::ItemRead::Star`]), the columns each of its items is,
    /// among the `*`'s own (`places`): one item's are all of them; of several, each item is as wide
    /// as the server describes `SELECT <item>.*` over the statement's FROM, and one of unknown width
    /// takes what the others leave ([`crate::analysis::places`]), as a target among targets does.
    /// Empty for every other read, and for a `*` whose items are not known.
    #[allow(clippy::type_complexity)]
    fn star_spans(&self, sql: &str, reads: &[infer::ItemRead], places: &[Option<std::ops::Range<usize>>], trust: &Trust) -> Lazy<Vec<Vec<(infer::Item, Option<std::ops::Range<usize>>)>>> {
        let mut out = Vec::with_capacity(reads.len());
        let mut pending = false;
        for (read, place) in reads.iter().zip(places) {
            let (infer::ItemRead::Star { items: Some(items) }, Some(place)) = (read, place) else {
                out.push(Vec::new());
                continue;
            };
            if let [(_, item)] = items.as_slice() {
                out.push(vec![(*item, Some(place.clone()))]);
                continue;
            }
            let mut widths = Vec::with_capacity(items.len());
            // An item of no name has no `SELECT <item>.*` to describe: its width is what the others leave.
            for (name, _) in items {
                widths.push(match name.as_deref().and_then(|name| jsonshape::item_star_probe(sql, name)).map(|probe| self.probe(&probe, trust)) {
                    Some(Some(described)) => described.map(|d| d.columns.len()),
                    Some(None) => {
                        pending = true;
                        None
                    }
                    None => None,
                });
            }
            let spans = crate::analysis::places(&widths, place.len()).into_iter().map(|span| span.map(|s| place.start + s.start..place.start + s.end));
            out.push(items.iter().map(|(_, item)| *item).zip(spans).collect());
        }
        if pending {
            return None;
        }
        Some(out)
    }

    /// Whether a type is a row, or an array of rows, as opposed to anything else a probe's column holds.
    fn row_or_rows(&self, type_oid: u32) -> bool {
        if matches!(type_oid, crate::pgtypes::oid::RECORD | crate::pgtypes::oid::RECORD_ARRAY) {
            return true;
        }
        let registry = self.registry.borrow();
        registry.get(type_oid).is_some_and(|t| t.kind == crate::pgtypes::TypeKind::Array && t.elem.and_then(|e| registry.get(e)).is_some_and(|e| e.kind == crate::pgtypes::TypeKind::Composite))
    }

    fn item_built(&self, query: &infer::ItemQuery, column: &str, rows: bool, trust: &Trust, columns: &Columns, params: &[u32], depth: usize) -> Lazy<Option<jsonshape::Built>> {
        if query.sql.is_empty() || query.known.is_some() {
            return Some(None);
        }
        // A subquery that reads the items before it describes over them.
        let described = match self.probe(&query.sql, trust)? {
            Some(_) if !self.names_clear(query, trust)? => return Some(None),
            Some(described) => described,
            // Described in place and built alone: only where no bare name in it can read another value in place.
            None if !self.names_clear(query, trust)? => return Some(None),
            None => {
                let Some(around) = query.around.as_ref().filter(|_| rows) else { return Some(None) };
                let Some(described) = self.probe(&around.with(&query.sql), trust)? else { return Some(None) };
                described
            }
        };
        let named = |i: usize, c: &DescribedColumn| query.columns.get(i).cloned().unwrap_or_else(|| c.name.clone());
        let mut at = described.columns.iter().enumerate().filter(|(i, c)| named(*i, c) == column).map(|(i, _)| i);
        let (Some(at), None) = (at.next(), at.next()) else { return Some(None) };
        let (plan, outcomes) = self.shapes(&query.sql, trust, columns, params, depth - 1)?;
        let places = self.places(&query.sql, described.columns.len(), trust)?;
        let Some((_, shape)) = plan.columns.iter().find(|(target, _)| places.get(*target) == Some(&Some(at..at + 1))) else {
            let mut inner = self.built(&query.sql, &described.columns, trust, columns, params, depth - 1)?;
            return Some(inner.swap_remove(at));
        };
        let mut oids = Vec::new();
        jsonshape::oids(shape, &outcomes, params, &mut oids);
        self.types(&oids)?;
        self.stored_checks(outcomes.iter().flatten().flat_map(|o| o.columns.iter()), trust)?;
        let is_record = self.row_or_rows(described.columns[at].type_oid);
        let resolved = if is_record {
            let registry = self.registry.borrow();
            let Some(row) = jsonshape::resolve_row(shape, &outcomes, &registry, params) else { return Some(None) };
            jsonshape::Resolved { ty: named_as(row.ty, described.columns[at].type_oid, &registry), ..row }
        } else {
            jsonshape::resolve(shape, &outcomes, &self.registry.borrow(), params)
        };
        Some(Some(jsonshape::Built { ty: resolved.ty, non_null: resolved.non_null, unresolved: resolved.unresolved }))
    }

    /// A stored row among `columns`, read whole or inside a JSON document, keeps the JSON Schema
    /// a CHECK holds its JSON columns to, the strings a CHECK keeps its string columns to and the
    /// non-finite values a CHECK keeps out of its numbers, as a bare read of them does: the
    /// registry learns them. The strings only where `=` is the
    /// built-in one a CHECK resolved to ([`Engine::check_rows`]).
    fn stored_checks<'c>(&self, columns: impl Iterator<Item = &'c DescribedColumn>, trust: &Trust) -> Lazy<()> {
        let stored: Vec<u32> = columns.filter(|c| c.whole_row).map(|c| c.type_oid).collect();
        let mut rows: Vec<(u32, i32)> = stored.iter().flat_map(|o| self.registry.borrow().row_json_columns(*o)).collect();
        for key in stored.iter().flat_map(|o| {
            let registry = self.registry.borrow();
            let mut keys = registry.row_string_columns(*o);
            keys.extend(registry.row_number_columns(*o));
            keys.extend(registry.row_array_columns(*o));
            keys
        }) {
            if !rows.contains(&key) {
                rows.push(key);
            }
        }
        if !rows.is_empty() {
            let checks = self.check_rows(&rows, trust)?;
            let mut registry = self.registry.borrow_mut();
            registry.documents.extend(checks.documents);
            registry.values.extend(checks.values);
            registry.items.extend(checks.items);
            registry.non_finite.extend(checks.non_finite);
            registry.facts.extend(checks.facts);
        }
        Some(())
    }

    /// The tables on the nullable side of an outer join, with the ones a strict WHERE reduced only
    /// by tests that may hold of NULL put back ([`witness_holds`]), or that may call a function of
    /// the missing row ([`analyze::Witness`]). A WITH query among them brings the relations it
    /// reads, which is where the describe traces its columns. `sql` is the statement `parsed` reads.
    fn unreduced(&self, sql: &str, parsed: &Parsed, trust: &Trust) -> Lazy<Vec<String>> {
        let (level, rows) = if parsed.reductions.is_empty() { (None, Vec::new()) } else { self.top_level(sql, parsed)? };
        let column = |w: &analyze::Witness| witness_column(level.as_ref(), &rows, w);
        let called = self.function_names(parsed.reductions.iter().flat_map(|(_, witnesses)| witnesses).filter(|w| column(w).is_none()).map(|w| w.field()))?;
        let mut tables = parsed.nullable_tables.clone();
        for (relation, witnesses) in &parsed.reductions {
            if !witnesses.iter().any(|w| witness_reads(w, column(w), &called, trust)) {
                tables.push(relation.clone());
            }
        }
        Some(parsed.nulled_tables(tables))
    }

    /// The FROM of `sql`'s top SELECT as [`crate::levels::Level`] reads it, with the rows of
    /// [`cardinality::COLUMNS_QUERY`] it reads them by, asked of the relations `parsed` names as
    /// the row-count proof asks them: which item a name of its WHERE or of an ON qualifies, and the
    /// columns that item shows for certain. `None` for any other statement.
    fn top_level(&self, sql: &str, parsed: &Parsed) -> Lazy<(Option<crate::levels::Level>, Vec<Vec<Value>>)> {
        use crate::levels::{Level, Withs};
        let rows = by_relation(self.host, cardinality::COLUMNS_QUERY, &relations_of(Some(parsed)))?.unwrap_or_default();
        let level = crate::stack::view(sql).ok().and_then(|tree| match tree.protobuf.stmts.first()?.stmt.as_deref()?.node.as_ref()? {
            NodeEnum::SelectStmt(s) => {
                let columns = Columns::from_rows(&rows);
                Some(Level::of(&s.from_clause, &Withs::default().with(s.with_clause.as_ref(), &columns), &columns))
            }
            _ => None,
        });
        Some((level, rows))
    }

    /// Which of `names` some function goes by, of any schema, arity or kind
    /// ([`cardinality::FUNCTIONS_QUERY`]): each one where the catalog will not say.
    fn function_names<'n>(&self, names: impl Iterator<Item = &'n str>) -> Lazy<HashSet<String>> {
        let names = sorted(names.map(String::from).collect());
        if names.is_empty() {
            return Some(HashSet::new());
        }
        Some(match self.host.query_each(cardinality::FUNCTIONS_QUERY, names.iter().map(|f| vec![json!([f])]), Scope::Statement)? {
            Ok(rows) => rows.iter().filter_map(|r| r.first().and_then(as_str).map(String::from)).collect(),
            Err(_) => names.into_iter().collect(),
        })
    }

    /// Ask for a probe's describe ahead of the round that reads it, when nothing has to be
    /// pinned on it first: `probe` finds the answer waiting.
    fn prewarm(&self, sql: &str) {
        if lex::lex(sql, Dialect::Postgres).is_ok_and(|l| l.placeholders.is_empty()) {
            let _ = self.host.describe(sql);
        }
    }

    /// The columns of the relations `sql` reads, for a statement with a scalar subquery, where an
    /// aggregate is the subquery's own only if a column it reads is one of the subquery's FROM
    /// ([`crate::levels`]), for one with a subscript, which reads JSON only on a `jsonb` column
    /// ([`infer::subscripts`]), and for one over a relation [`crate::implied`] knows a CHECK or a list of
    /// values of; no columns for any other statement. `sql` is in the server's `$n` form. For the main
    /// statement this is the question the row-count proof asks of the same relations, so it costs no
    /// query of its own.
    fn level_columns(&self, sql: &str) -> Lazy<Columns> {
        let columns = self.labelled(columns_where(true, sql, self.host)?);
        Some(if columns.checked() || columns.lists() || reads_by_columns(sql) { columns } else { Columns::default() })
    }

    /// `columns` with the labels of each enum one is of, whose type was read with its relation
    /// ([`Engine::prefetch`]).
    fn labelled(&self, columns: Columns) -> Columns {
        let registry = self.registry.borrow();
        columns.with_labels(|ty| registry.get(ty).filter(|ty| ty.kind == crate::pgtypes::TypeKind::Enum).map(|ty| ty.labels.clone()))
    }

    /// Ask for the describe of every probe settling `sql` may read, its own and theirs in turn,
    /// once the casts a probe is pinned with are known: the statements its FROM items run, its
    /// leaf probe, its set operation's arms. Each probe settles the next only once described, so
    /// asked one by one they would take a round each; every one of their texts follows from the
    /// SQL, so all of them are asked at once. A guess `probe` never reads costs one describe, and
    /// no more of them than the probes one analysis may settle are asked, the columns' and the
    /// JSON shapes' together ([`Engine::prewarmed`]).
    fn prewarm_tree(&self, sql: &str, trust: &Trust) {
        if let Some((_, queries)) = infer::item_reads(sql) {
            for query in queries.iter().filter(|q| !q.sql.is_empty()) {
                self.prewarm_probe(&query.sql, trust);
            }
        }
        // The columns a leaf plan reads are a catalog query, answered in a later round when not
        // yet asked; the leaves wait for it where the plan needs them, and go on without them where
        // only a CHECK might, as they would where the relations hold none.
        let Some(columns) = self.level_columns(sql).or_else(|| (!reads_by_columns(sql)).then(Columns::default)) else { return };
        let plan = infer::plan(sql, Dialect::Postgres, trust, &columns);
        if let Some(set) = &plan.set_op {
            self.prewarm_probe(&set.left, trust);
            self.prewarm_probe(&set.right, trust);
        }
        if let (Some(leaves), true) = (&plan.leaves, plan.reads_leaves()) {
            self.prewarm_probe(leaves, trust);
            plan.given.iter().for_each(|given| self.prewarm_probe(&given.probe, trust));
        }
    }

    /// Allow the analysis of `sql` the probes the queries it writes may need ([`QUERY_PROBES`],
    /// [`QUERY_PROBE_CALLS`]) beside the fixed ones, before it probes anything.
    fn allow(&self, sql: &str) {
        let queries = crate::stack::view(sql).map_or(0, |parsed| parsed.protobuf.nodes().iter().filter(|(node, ..)| matches!(node, syntax::postgres::NodeRef::SelectStmt(_))).count());
        self.limits.set(Limits { probes: MAX_PROBES + QUERY_PROBES * queries, calls: MAX_PROBE_CALLS + QUERY_PROBE_CALLS * queries });
    }

    fn prewarm_probe(&self, sql: &str, trust: &Trust) {
        {
            let mut prewarmed = self.prewarmed.borrow_mut();
            if prewarmed.len() > self.limits.get().probes || !prewarmed.insert(sql.to_string()) {
                return;
            }
        }
        let _ = self.host.describe(&self.pin(sql));
        self.prewarm_tree(sql, trust);
    }

    // -----------------------------------------------------------------------------------------
    // Describe, settle, refine
    // -----------------------------------------------------------------------------------------

    /// The describe of `sql` (the `$n` form) with its columns' nullability settled and refined.
    /// What it needs is asked in the same round as the parse-named relations' columns and types
    /// and every probe that carries no placeholder. `Some(Err)` is the server's refusal.
    fn described(&self, sql: &str, parsed: Option<&Parsed>, relations: &[String], trust: Option<&Trust>, written: &[(u32, i32)]) -> Lazy<Result<(RawDescribe, DescribedStatement), DbError>> {
        self.allow(sql);
        let raw = self.host.describe(sql);
        let prefetched = self.prefetch(relations);
        // Which targets a write returns rows of that they need not hold, asked in the first round:
        // every probe settled after it reads those rows so.
        let written_rows = self.written_through(sql, parsed);
        if let Some((_, queries)) = infer::item_reads(sql) {
            for query in queries.iter().filter(|q| !q.sql.is_empty()) {
                self.prewarm(&query.sql);
            }
        }
        // The columns that say whose an aggregate in a scalar subquery is, which `refine` reads:
        // no probe waits on them.
        let columns = self.level_columns(sql).unwrap_or_default();
        if let Some(trust) = trust {
            let plan = infer::plan(sql, Dialect::Postgres, trust, &columns);
            if let Some(set) = &plan.set_op {
                self.prewarm(&set.left);
                self.prewarm(&set.right);
            }
            if let (Some(leaves), true) = (&plan.leaves, plan.reads_leaves()) {
                self.prewarm(leaves);
                plan.given.iter().for_each(|given| self.prewarm(&given.probe));
            }
        }
        let (Some(raw), Some(trust), Some(())) = (raw, trust, prefetched) else { return None };
        let raw = match raw {
            Ok(r) => r,
            Err(e) => return Some(Err(e)),
        };
        // The parameters' types, by the number this statement gives each, which a call over a
        // parameter is resolved with. A probe's plan reads them by the same numbers: a probe is
        // planned over its own text, which keeps the statement's `$n`, and only the describe of it
        // is renumbered from 1 (`Engine::pin`), whose parameter types no plan reads.
        let trust = &Trust { param_types: raw.params.clone(), ..trust.clone() };
        // Types for the parameters and the columns, and the casts probes pin on the parameters.
        let mut oids: Vec<u32> = raw.params.clone();
        oids.extend(raw.columns.iter().map(|c| c.oid));
        let types = self.types(&oids);
        let checks = self.checks(sql, &raw, parsed, written, false, trust);
        let comments = self.comments(sql, &raw, parsed, written);
        // The casts are set before the first probe, which is pinned with them: a probe described
        // before them and again after would be two texts, each a describe and a round.
        if raw.params.iter().any(|o| *o != 0 && self.registry.borrow().get(*o).is_none()) {
            return None;
        }
        *self.casts.borrow_mut() = raw.params.iter().map(|o| self.registry.borrow().get(*o).map(|t| t.cast_name.clone()).filter(|c| !c.is_empty())).collect();
        self.pinned.set(true);
        self.prewarmed.borrow_mut().insert(sql.to_string());
        self.prewarm_tree(sql, trust);
        // Every statement the analysis reads of this one, its own probes first, reads the rows it
        // returns as the write returns them.
        *self.written_rows.borrow_mut() = written_rows?;
        // Nullability from provenance, then from the SQL.
        let settled = self.settle(sql, &raw, parsed, trust);
        let (Some(()), Some(mut described), Some(checks), Some(comments)) = (types, settled, checks, comments) else { return None };
        *self.comments.borrow_mut() = comments;
        self.stored_sublinks(sql, &mut described, trust);
        for (col, raw) in described.columns.iter_mut().zip(&raw.columns) {
            // The strings a CHECK keeps the column to, where its `=` is the built-in one
            // ([`Engine::check_rows`]); a column no CHECK lists keeps what it had.
            if let Some(values) = checks.values.get(&(raw.table, raw.attnum)) {
                col.values = Some(values.clone());
            }
            if let Some(document) = checks.documents.get(&(raw.table, raw.attnum)) {
                col.document = Some(document.clone());
            }
            if let Some(kept_out) = checks.non_finite.get(&(raw.table, raw.attnum)) {
                col.non_finite = *kept_out;
            }
            if let Some(facts) = checks.facts.get(&(raw.table, raw.attnum)) {
                col.facts = facts.clone();
            }
        }
        // A UUID a target makes whole has the version of the function that made it (`uuidv7()`).
        if let Some(versions) = infer::uuid_versions(sql, trust) {
            let count = described.columns.len();
            for (col, version) in described.columns.iter_mut().zip(crate::analysis::by_column(versions, &infer::target_places(sql, count), count, None)) {
                if let (Some(version), crate::pgtypes::oid::UUID) = (version, col.type_oid) {
                    col.facts.version = Some(version);
                    col.facts.version_not_null = true;
                }
            }
        }
        *self.written.borrow_mut() = written.iter().filter_map(|key| Some((*key, checks.sources.get(key)?.clone()))).collect();
        *self.written_values.borrow_mut() = written.iter().filter_map(|key| Some((*key, checks.values.get(key)?.clone()))).collect();
        *self.written_facts.borrow_mut() = written.iter().filter_map(|key| Some((*key, checks.facts.get(key)?.clone()))).collect();
        self.refine(sql, &mut described, trust)?;
        with_check_items(&self.own_columns(sql, parsed, &raw), &raw, &checks, &mut described);
        self.written_values(sql, parsed, &raw, &mut described, trust)?;
        self.without_missing_rows(sql, parsed, &raw, &mut described);
        if let Some(written) = self.written_rows.borrow().as_ref() {
            written.mark(&raw, &mut described, true);
        }
        Some(Ok((raw, described)))
    }

    /// The columns of an INSERT's, an UPDATE's or a MERGE's RETURNING list that read the target's
    /// column of the row the statement wrote, non-null where the statement writes a non-null value
    /// to that column in every row it returns ([`infer::written_returning`]) and nothing changes
    /// the value on its way to the row: no row trigger runs before the write or in its place on the
    /// relation or any partition or child of it, for any event the write sets off (a row an UPDATE
    /// moves to another partition is deleted and inserted); no rewrite rule acts on the write and no
    /// view takes it; the relation and its partitions are no foreign tables, whose wrapper returns a
    /// row of its own; and no cast a user or an extension defined turns a value of its type into the
    /// column's, which a string literal and a bare parameter never need, as the server reads them as
    /// that type. Each result column must read the column by its provenance too. The catalog
    /// query that names the triggers and the rules must have answered. A probe is narrowed this
    /// way too, as a data-modifying WITH query is.
    fn written_values(&self, sql: &str, parsed: Option<&Parsed>, raw: &RawDescribe, described: &mut DescribedStatement, trust: &Trust) -> Lazy<()> {
        if parsed.is_none_or(|p| !matches!(p.statement, "insert" | "update" | "merge") || !p.has_returning) {
            return Some(());
        }
        use crate::resolution::{Kind, Operand};
        let columns = columns_where(true, sql, self.host)?;
        let Some(found) = infer::written_returning(sql, trust, &columns) else { return Some(()) };
        if found.columns.len() != raw.columns.len() || found.columns.len() != described.columns.len() || found.columns.iter().chain(&found.leaf_columns).all(Option::is_none) {
            return Some(());
        }
        let rules = by_relation(self.host, cardinality::TRIGGERS_QUERY, std::slice::from_ref(&found.target))?;
        // Column `n` of the SELECT an INSERT reads its rows from: non-null as its own analysis says.
        let selected = match &found.select {
            Some(select) => self.probe(select, trust)?,
            None => None,
        };
        let Ok(rules) = rules else { return Some(()) };
        // A host that answers without the rules' column reports none: every write is then taken
        // as one a rule may rewrite.
        let acted_on = rules.iter().filter(|row| row.first().and_then(as_str) == Some(found.target.as_str())).any(|row| {
            let triggered = row.get(3).and_then(Value::as_array).into_iter().flatten().filter_map(as_u32).fold(row.get(1).and_then(as_u32).unwrap_or(28), |events, fires| events | fires);
            let rewritten = row.get(2).map_or(Some(28), as_u32).unwrap_or(28);
            ((triggered | rewritten) as i32 & found.events) != 0
        });
        if acted_on {
            return Some(());
        }
        let written = {
            let oids = self.oids_by_name.borrow();
            let by_name = self.columns_by_name.borrow();
            let relations = self.relations.borrow();
            let registry = self.registry.borrow();
            let (Some(oid), Some(known)) = (oids.get(&found.target), by_name.get(&found.target)) else { return Some(()) };
            let attnum = |column: &str| known.iter().find(|(_, (name, _))| name == column).map(|(attnum, _)| *attnum);
            // A column every row a scan of the relation reads holds a value in ([`Catalog::not_null`]).
            let reads = relations.get(oid).map(|(_, reads)| reads);
            let not_null = |column: &str| attnum(column).is_some_and(|a| reads.is_some_and(|reads| reads.get(&a) == Some(&true)));
            let source = selected.as_ref();
            let selected = |i: usize| source.and_then(|s| s.columns.get(i)).is_some_and(|c| !c.nullable);
            let ty = |leaf: &infer::WrittenLeaf| match leaf {
                infer::WrittenLeaf::Target(column) | infer::WrittenLeaf::Excluded(column) => columns.type_of(&found.target, column),
                infer::WrittenLeaf::Selected(i) => source.and_then(|s| s.columns.get(*i)).map(|c| c.type_oid),
                infer::WrittenLeaf::Other => None,
            };
            // No user's or extension's cast turns a value of the type into the column's, a domain's by
            // its base type.
            let uncast = |column: &str, from: Option<u32>| {
                let to = columns.type_of(&found.target, column).and_then(|t| registry.get(registry.resolve_domain(t)));
                to.is_some_and(|to| trust.resolves(Kind::Cast, &to.name, &[from.map_or(Operand::Opaque, Operand::Is)]).is_some())
            };
            let written = found.non_null(&not_null, &selected, &ty, &uncast);
            for ((column, raw), col) in found.columns.iter().zip(&raw.columns).zip(described.columns.iter_mut()) {
                if column.as_deref().is_some_and(|column| raw.table == *oid && attnum(column) == Some(raw.attnum) && written.contains(column)) {
                    col.nullable = false;
                }
            }
            // Each leaf of the list's expressions that reads a column of the new row written a value.
            found.leaf_columns.iter().map(|c| c.as_ref().is_some_and(|c| written.contains(c))).collect::<Vec<bool>>()
        };
        // An expression of the list reads a column written a value as that value: its leaf is
        // non-null, and the expression is read again over the leaves.
        let Some(probe) = found.plan.leaves.as_ref().filter(|_| found.plan.reads_leaves() && written.contains(&true)) else { return Some(()) };
        let Some(mut leaves) = self.leaf_columns(probe, found.plan.plain_leaves.as_deref(), &found.plan.operands, &found.plan.given, trust)? else { return Some(()) };
        if leaves.len() != written.len() {
            return Some(());
        }
        for (leaf, written) in leaves.iter_mut().zip(&written) {
            if *written {
                leaf.nullable = false;
            }
        }
        let count = described.columns.len();
        for (col, claim) in described.columns.iter_mut().zip(found.plan.claims(count)) {
            if claim.is_some_and(|claim| infer::resolve(claim, Some(&leaves)).non_null) {
                col.nullable = false;
            }
        }
        Some(())
    }

    /// PostgreSQL 18's `RETURNING old.*` and `new.*`, and a MERGE's source where the MERGE acts
    /// without one, read a row that may not exist, whatever the provenance the describe reports
    /// for them says: such a column is nullable. A probe is settled this way too, since it carries
    /// the statement's WITH queries, and a data-modifying one may return such a row.
    fn without_missing_rows(&self, sql: &str, parsed: Option<&Parsed>, raw: &RawDescribe, described: &mut DescribedStatement) {
        if parsed.is_none_or(|p| p.kind != analyze::StatementKind::Mutation) {
            return;
        }
        let known = self.columns_by_name.borrow();
        let columns = |relation: &str| known.get(relation).map(|columns| columns.values().map(|(name, _)| name.clone()).collect::<Vec<_>>());
        let origins: Vec<bool> = raw.columns.iter().map(|c| c.table != 0).collect();
        for (col, missing) in described.columns.iter_mut().zip(missing_rows(sql, &origins, &columns)) {
            if missing {
                col.nullable = true;
            }
        }
    }

    /// The RETURNING of an INSERT, an UPDATE or a MERGE gives the row as it was written, which a
    /// view's statement says nothing of: a row written through a view need not pass the view's
    /// WHERE, and an INSTEAD OF trigger returns a row of its own making. A column read from such a
    /// target is nullable, and takes nothing the view's statement or a CHECK says of its values. A
    /// DELETE returns a row the relation held, through a view too, and keeps its types where no
    /// WITH query of it writes.
    ///
    /// An INSTEAD rule on the statement's event puts its own RETURNING list in place of every
    /// reference to the target, inside an expression too, so under one every column is nullable.
    /// A rule that runs ALSO, or for another event, leaves the statement's own row. A probe is
    /// settled this way too, as a data-modifying WITH query is; the statement that reads one
    /// writes the target as well, so a column it reads from it steps back with it. So does a column
    /// of every other statement the analysis reads of it, which reads the target's rows where the
    /// statement reads the rows it wrote, as a JSON value of its RETURNING list does
    /// ([`WrittenRows::mark`]).
    fn written_through(&self, sql: &str, parsed: Option<&Parsed>) -> Lazy<Option<WrittenRows>> {
        let Some(parsed) = parsed.filter(|p| p.kind == analyze::StatementKind::Mutation && !p.write_set.is_empty()) else { return Some(None) };
        let plain_delete = parsed.statement == "delete" && !parsed.nested_writes;
        let rules = by_relation(self.host, cardinality::TRIGGERS_QUERY, &parsed.write_set)?;
        // The statement's own event, where it is the statement's one write: a MERGE's is either,
        // and so is that of a statement with a write in a WITH query, whose own event is not
        // that write's.
        let events = match parsed.statement {
            "insert" if !parsed.nested_writes => cardinality::TRIGGER_ROW_INSERT,
            "update" if !parsed.nested_writes => cardinality::TRIGGER_ROW_UPDATE,
            "delete" if !parsed.nested_writes => cardinality::TRIGGER_ROW_DELETE,
            _ => cardinality::TRIGGER_ROW_INSERT | cardinality::TRIGGER_ROW_UPDATE | cardinality::TRIGGER_ROW_DELETE,
        } as u32;
        // A host that answers without the INSTEAD rules' column is read by the rules' one, and
        // one without that reports none: every write is then taken as one a rule may take over,
        // and so is every write where the catalog did not answer.
        let redirected = |name: &str| match &rules {
            Ok(rows) => rows.iter().filter(|row| row.first().and_then(as_str) == Some(name))
                .fold(0, |mask, row| mask | row.get(5).or(row.get(2)).map_or(Some(events), as_u32).unwrap_or(0)),
            Err(_) => events,
        };
        let (oids, views) = (self.oids_by_name.borrow(), self.views.borrow());
        let targets = parsed.write_set.iter().filter_map(|name| {
            let oid = *oids.get(name)?;
            let mask = if views.contains_key(&oid) && !plain_delete { events } else { redirected(name) & events };
            (mask != 0).then_some((oid, mask))
        }).collect();
        // The statement's own target, under an INSTEAD rule on the statement's own event.
        let own = match parsed.statement {
            "insert" => cardinality::TRIGGER_ROW_INSERT,
            "update" => cardinality::TRIGGER_ROW_UPDATE,
            "delete" => cardinality::TRIGGER_ROW_DELETE,
            _ => 0,
        } as u32;
        let taken_over = own != 0 && returning::target(sql).is_some_and(|name| redirected(&name) & own != 0);
        Some(Some(WrittenRows { targets, taken_over }))
    }

    /// [`own_columns`] over the relations the parse named.
    fn own_columns(&self, sql: &str, parsed: Option<&Parsed>, raw: &RawDescribe) -> Vec<bool> {
        let (relations, by_name, oids) = (self.relations.borrow(), self.columns_by_name.borrow(), self.oids_by_name.borrow());
        let (width, names) = (|key: &str| table_width(&relations, &oids, key), |key: &str| column_names(&by_name, key));
        own_columns(sql, parsed, raw, &relations, &Tables { width: &width, names: &names })
    }

    /// Per result column that reads a table's column as it is, and per column of `written`, what
    /// its CHECKs say of its values: the strings they keep it to ([`check_values`]; the caller
    /// takes them only where `=` is the built-in one a CHECK resolved to), the JSON Schema they
    /// hold it to ([`check_documents`]), and whether they keep an array's elements non-null
    /// ([`check_items`]). The describe names a column's table and attribute only for a bare
    /// reference (through a view or a subquery too), so an expression over the column is never
    /// one. Nothing read through a set operation, whose provenance names the leftmost arm only
    /// ([`own_columns`]). With `checked_only`, only the JSON, string, float, `numeric` and
    /// array columns, the ones a CHECK says something of.
    fn checks(&self, sql: &str, raw: &RawDescribe, parsed: Option<&Parsed>, written: &[(u32, i32)], checked_only: bool, trust: &Trust) -> Lazy<Checks> {
        let own = self.own_columns(sql, parsed, raw);
        let json = |oid: u32| {
            let registry = self.registry.borrow();
            !checked_only || jsonshape::is_json(&registry, oid) || registry.holds_strings(oid) || registry.is_number(oid) || registry.get(registry.resolve_domain(oid)).is_some_and(|t| t.kind == crate::pgtypes::TypeKind::Array)
        };
        let mut pairs: Vec<(u32, i32)> = raw.columns.iter().zip(&own).filter(|(c, own)| **own && c.table != 0 && c.attnum > 0 && json(c.oid)).map(|(c, _)| (c.table, c.attnum)).collect();
        pairs.extend(written.iter().filter(|p| !pairs.contains(p)).copied().collect::<Vec<_>>());
        self.check_rows(&pairs, trust)
    }

    /// The comment of each result column, by position, that reads a column as it is, and of each
    /// column of `written`, by relation and attribute. The describe names a column's table and attribute only for a
    /// bare reference, so an expression over the column has none; nothing read through a set
    /// operation, whose provenance names the leftmost arm only ([`own_columns`]). A column read
    /// through a view names the view's column, whose own comment is the one it takes; one the view
    /// leaves without a comment takes that of the column the view's definition reads it from, where
    /// it reads one as it is.
    fn comments(&self, sql: &str, raw: &RawDescribe, parsed: Option<&Parsed>, written: &[(u32, i32)]) -> Lazy<Comments> {
        let own = self.own_columns(sql, parsed, raw);
        let mut pairs: Vec<(u32, i32)> = raw.columns.iter().zip(&own).filter(|(c, own)| **own && c.table != 0 && c.attnum > 0).map(|(c, _)| (c.table, c.attnum)).collect();
        pairs.extend(written.iter().copied());
        // Each view column's source, through views of views as far as the definitions are known.
        let mut sources: HashMap<(u32, i32), (u32, i32)> = HashMap::new();
        let mut pending = false;
        let mut i = 0;
        while i < pairs.len() {
            let (relation, attnum) = pairs[i];
            i += 1;
            let Some(definition) = self.views.borrow().get(&relation).cloned() else { continue };
            match self.host.describe(&definition) {
                Some(Ok(view)) => {
                    let own = self.own_columns(&definition, analyze::analyze(&definition).ok().as_ref(), &view);
                    let at = attnum as usize - 1;
                    let Some(source) = view.columns.get(at).filter(|c| own[at] && c.table != 0 && c.attnum > 0).map(|c| (c.table, c.attnum)) else { continue };
                    sources.insert((relation, attnum), source);
                    if !pairs.contains(&source) {
                        pairs.push(source);
                    }
                }
                Some(Err(_)) => {}
                None => pending = true,
            }
        }
        if pending {
            return None;
        }
        if pairs.is_empty() {
            return Some(Comments { columns: vec![None; raw.columns.len()], written: HashMap::new() });
        }
        pairs.sort_unstable();
        pairs.dedup();
        let rows = by_oid(self.host, COMMENTS_QUERY, &pairs)?;
        let stored: HashMap<(u32, i32), String> = rows
            .unwrap_or_default()
            .iter()
            .filter_map(|r| Some(((as_u32(r.first()?)?, as_u32(r.get(1)?)? as i32), as_str(r.get(2)?)?.to_string())))
            .filter(|(_, comment)| !comment.is_empty())
            .collect();
        let mut by_column = HashMap::new();
        for pair in &pairs {
            let mut at = *pair;
            // A view's source is never itself: a definition reads other relations.
            for _ in 0..=sources.len() {
                if let Some(comment) = stored.get(&at) {
                    by_column.insert(*pair, comment.clone());
                    break;
                }
                match sources.get(&at) {
                    Some(source) => at = *source,
                    None => break,
                }
            }
        }
        // By position, so that a column read through a set operation takes no comment where another
        // column of the statement reads the one its provenance names.
        let columns = raw.columns.iter().zip(&own).map(|(c, own)| by_column.get(&(c.table, c.attnum)).filter(|_| *own).cloned()).collect();
        let written = written.iter().filter_map(|key| Some((*key, by_column.get(key)?.clone()))).collect();
        Some(Comments { columns, written })
    }

    /// What the CHECKs of each column of `pairs`, by relation and attribute, say of its values
    /// ([`Engine::checks`]). The strings a CHECK keeps a column to only where each `=` it compares
    /// them with is the built-in one: where no user defined an `=`, or where the types of its
    /// operands, as the server prints them, resolve it to the built-in ([`check_values`]); the
    /// non-finite values it keeps out of a number, and the bounds, the divisor and the pattern it
    /// holds a value to, only where each comparison is too ([`check_non_finite`], [`check_facts`]).
    fn check_rows(&self, pairs: &[(u32, i32)], trust: &Trust) -> Lazy<Checks> {
        if pairs.is_empty() {
            return Some(Checks::default());
        }
        let rows = by_oid(self.host, CHECKS_QUERY, pairs)?;
        let registry = self.registry.borrow();
        let mut out = Checks::default();
        let mut schemas: HashMap<(u32, i32), Vec<(String, Validators)>> = HashMap::new();
        for row in rows.unwrap_or_default() {
            let (Some(rel), Some(att), Some(name), Some(text)) = (row.first().and_then(as_u32), row.get(1).and_then(as_u32), row.get(2).and_then(as_str), row.get(3).and_then(as_str)) else { continue };
            let key = (rel, att as i32);
            let types = (row.get(7).and_then(as_u32), row.get(8).and_then(as_u32));
            // An element under a nondeterministic collation may equal a listed string and differ from it.
            let deterministic = row.get(9).and_then(as_bool).unwrap_or(false);
            // An array's list is its elements', which no test of the whole array gives: its text is `{a}`.
            let array = types.1.and_then(|base| registry.get(base)).is_some_and(|t| t.kind == crate::pgtypes::TypeKind::Array);
            let listed = if array { deterministic.then(|| check_array_values(text, name, types, trust)).flatten() } else { check_values(text, name, types, trust) };
            if let Some(values) = listed {
                // Every CHECK holds, so a value is in each one's list.
                out.values.entry(key).and_modify(|known| known.retain(|v| values.contains(v))).or_insert(values);
            }
            if let Some(kept_out) = check_non_finite(text, name, types, trust).filter(|k| !k.is_none()) {
                let known = out.non_finite.entry(key).or_default();
                *known = known.and(kept_out);
            }
            let calls: Vec<(String, String, String)> = match (row.get(4).and_then(as_strings), row.get(5).and_then(as_strings), row.get(6).and_then(as_strings)) {
                (Some(names), Some(extensions), Some(versions)) => names.into_iter().zip(extensions).zip(versions).map(|((n, e), v)| (n, e, v)).collect(),
                _ => Vec::new(),
            };
            if let Some(mut facts) = check_facts(text, name, types, deterministic, trust) {
                // A built-in function is pinned, so the catalog records no dependency on it: a call
                // of `uuid_extract_version` that resolved to a user's function, as one over a domain
                // may, lists it among the calls.
                if calls.iter().any(|(n, _, _)| n == "uuid_extract_version") {
                    (facts.version, facts.version_not_null) = (None, false);
                }
                if !facts.is_none() {
                    let known = out.facts.remove(&key).unwrap_or_default();
                    out.facts.insert(key, known.and(facts));
                }
            }
            // A built-in function is pinned, so the catalog records no dependency on it: a call of
            // `array_position` that resolved to a user's function lists it among the calls, and so
            // does a cast that runs one, which may turn NULL into a value.
            if check_items(text, name, calls.is_empty()) && !calls.iter().any(|(n, _, _)| n == "array_position") {
                out.items.insert(key);
            }
            // A built-in function is pinned, so the catalog records no dependency on it: a call of
            // `jsonb_typeof` that resolved to a user's function lists it among the calls.
            if !calls.iter().any(|(n, _, _)| n == "jsonb_typeof" || n == "json_typeof") {
                for kind in check_json_kinds(text, name, trust) {
                    schemas.entry(key).or_default().push((kind.to_string(), JSON_KIND));
                }
            }
            for (function, args) in check_documents(text, name) {
                // The function the CHECK calls under that name, which the catalog names by its
                // extension: every function of that name it depends on must be the one validator.
                let mut called = calls.iter().filter(|(n, _, _)| *n == function);
                let Some((_, extension, version)) = called.next() else { continue };
                if called.any(|(_, e, v)| e != extension || v != version) {
                    continue;
                }
                let Some((validators, arity, schema_at, document_at)) = crate::schema_type::postgres_validator(&function, extension) else { continue };
                if let (true, Some(CheckArg::Schema(schema)), Some(CheckArg::Column)) = (args.len() == arity, args.get(schema_at), args.get(document_at)) {
                    schemas.entry(key).or_default().push((schema.clone(), validators));
                }
            }
        }
        for (key, texts) in schemas {
            if let Some(document) = crate::schema_type::checked_type(&texts) {
                out.documents.insert(key, document);
            }
            out.sources.insert(key, texts);
        }
        Some(out)
    }

    /// Mark the result columns a scalar or `ARRAY` subquery fills with stored rows of a table, or
    /// an `array_agg` of a table's whole row aggregates them into ([`sublink_rows`]), where the
    /// name can only be that table's whole row: it names no column of any table the statement
    /// reads, and every FROM item of the statement is a table whose columns the engine read. The
    /// column's type confirms it: the table's row type, or an array of it. A user's `array_agg`
    /// may build any row, so the built-in one alone counts.
    fn stored_sublinks(&self, sql: &str, described: &mut DescribedStatement, trust: &Trust) {
        let Some(mut rows) = sublink_rows(sql) else { return };
        if !trust.builtin("array_agg") {
            for target in &mut rows.targets {
                if target.as_ref().is_some_and(|t| t.3) {
                    *target = None;
                }
            }
        }
        if rows.targets.iter().all(Option::is_none) {
            return;
        }
        let count = described.columns.len();
        let targets = crate::analysis::by_column(std::mem::take(&mut rows.targets), &infer::target_places(sql, count), count, None);
        let columns = self.columns_by_name.borrow();
        let relations = self.relations.borrow();
        let registry = self.registry.borrow();
        let unambiguous = |name: &str| !SYSTEM_COLUMNS.contains(&name) && rows.tables.iter().all(|t| columns.get(t).is_some_and(|c| c.values().all(|(column, _)| column != name)));
        for (col, target) in described.columns.iter_mut().zip(&targets) {
            let Some((relation, name, array, _)) = target else { continue };
            let oid = relations.iter().find(|(_, (n, _))| n == relation).map(|(o, _)| *o);
            let row_type = if *array { registry.get(col.type_oid).and_then(|t| t.elem) } else { Some(col.type_oid) };
            let of = row_type.and_then(|o| registry.get(o)).and_then(|t| t.relid);
            if oid.is_some() && of == oid && unambiguous(name) {
                col.whole_row = true;
            }
        }
    }

    /// A described statement's columns with their nullability from provenance: the catalog's
    /// `NOT NULL`, unless the column's table sits on the nullable side of an outer join, or the
    /// statement's shape hides which relation produced a column.
    fn settle(&self, sql: &str, raw: &RawDescribe, parsed: Option<&Parsed>, trust: &Trust) -> Lazy<DescribedStatement> {
        // A column of a view: the view's own statement is settled like any other (its columns
        // trace to the base tables, its joins null a side, its expressions follow the rules),
        // and column `attnum` of the view is column `attnum - 1` of that result.
        let mut view_columns: HashMap<u32, Option<Vec<DescribedColumn>>> = HashMap::new();
        let definitions: Vec<(u32, String)> = {
            let views = self.views.borrow();
            let mut oids: Vec<u32> = raw.columns.iter().map(|c| c.table).filter(|t| views.contains_key(t)).collect();
            oids.sort_unstable();
            oids.dedup();
            oids.into_iter().map(|o| (o, views[&o].clone())).collect()
        };
        let mut pending = false;
        for (oid, definition) in definitions {
            match self.probe(&definition, trust) {
                Some(outcome) => {
                    view_columns.insert(oid, outcome.map(|d| d.columns));
                }
                None => pending = true,
            }
        }
        if pending {
            return None;
        }
        // The parse-named relations were prefetched; a column from any other relation (a view's
        // base table, a relation the parse could not name) is asked for by oid.
        let known = self.relations.borrow();
        let pairs: Vec<(u32, i32)> = raw.columns.iter().filter(|c| c.table != 0 && c.attnum > 0 && !known.contains_key(&c.table)).map(|c| (c.table, c.attnum)).collect();
        let rels: Vec<u32> = {
            let mut r: Vec<u32> = pairs.iter().map(|(r, _)| *r).collect();
            r.sort_unstable();
            r.dedup();
            r
        };
        let not_null = if pairs.is_empty() {
            Some(Ok(Vec::new()))
        } else {
            by_oid(self.host, ATTNOTNULL_QUERY, &pairs)
        };
        let nullable_tables: Vec<String> = match parsed {
            Some(p) => self.unreduced(sql, p, trust)?,
            None => Vec::new(),
        };
        let nullable_tables: &[String] = &nullable_tables;
        let relnames = if nullable_tables.is_empty() || rels.is_empty() {
            Some(Ok(Vec::new()))
        } else {
            self.host.query_each(RELNAMES_QUERY, rels.iter().map(|r| vec![json!([r])]), Scope::Statement)
        };
        let (Some(not_null), Some(relnames)) = (not_null, relnames) else { return None };
        let mut not_null: HashSet<(u32, i32)> = not_null
            .unwrap_or_default()
            .iter()
            .filter_map(|r| Some((as_u32(r.first()?)?, as_u32(r.get(1)?)? as i32)))
            .collect();
        let mut nulled_rels: HashSet<u32> = relnames
            .unwrap_or_default()
            .iter()
            .filter_map(|r| {
                let (o, name) = (as_u32(r.first()?)?, as_str(r.get(1)?)?);
                nullable_tables.iter().any(|t| t == name).then_some(o)
            })
            .collect();
        for col in &raw.columns {
            if let Some((name, atts)) = known.get(&col.table) {
                if atts.get(&col.attnum).copied().unwrap_or(false) {
                    not_null.insert((col.table, col.attnum));
                }
                if nullable_tables.iter().any(|t| t == name) {
                    nulled_rels.insert(col.table);
                }
            }
        }
        // Without a parse tree nothing degrades and nothing is nulled by a join, which is
        // wrong in the unsafe direction, so a statement the parser cannot read keeps every
        // column nullable.
        let grouping = parsed.is_none_or(|p| p.has_grouping_sets);
        // A table read twice where an outer join nulls one reading: the describe names the table
        // of a column, never which reading. An outer join nulls a table by its name, though, so
        // every reading of it, and the relations of a WITH query it nulls: a column of a nulled
        // table is nullable whichever reading it comes from, and one of a table no join nulls is
        // as the catalog says.
        let repeated = parsed.is_some_and(|p| p.has_repeated_table) && !nullable_tables.is_empty();
        let hidden = grouping;
        // Under the top SELECT's grouping sets, a column no set nulls keeps its provenance.
        let grouping_nulled = if grouping && parsed.is_some() { infer::grouping_nulled(sql, trust).map(|n| crate::analysis::by_column(n, &infer::target_places(sql, raw.columns.len()), raw.columns.len(), true)) } else { None };
        // A set operation anywhere: provenance names the leftmost arm's column, which says
        // nothing about the other arms ([`own_columns`]). Such a column stays nullable; one
        // read from a WITH query is settled from that query's own probe, whose arms are combined.
        let own = self.own_columns(sql, parsed, raw);
        // A table read twice: an `alias.column` names its reading, though, the table the alias is
        // a reading of, or the one a subquery's column reads, and whether an outer join on the
        // way to it nulls it. A column whose provenance a set operation leaves unsure is no column
        // `own` vouches for, and is read here for none.
        let by_name = self.columns_by_name.borrow();
        let oids = self.oids_by_name.borrow();
        let (width, names) = (|key: &str| table_width(&known, &oids, key), |key: &str| column_names(&by_name, key));
        let aliased = if repeated && !grouping { aliased_columns(sql, raw.columns.len(), &Tables { width: &width, names: &names }) } else { Vec::new() };
        drop((by_name, oids));
        // A column read straight from a WITH query, a derived table or a function in FROM is as
        // nullable as that item's own result says, whatever the catalog says of the table column
        // behind it. Each item answers by its place in the FROM, so a table read twice changes
        // nothing there.
        // Following an item can prefetch a relation its statement reads, which writes the cache:
        // the borrow is let go for it and taken again after.
        drop(known);
        let item_columns = if grouping { Some(Vec::new()) } else { self.item_columns(sql, &raw.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), trust) };
        let Some(item_columns) = item_columns else { return None };
        let known = self.relations.borrow();
        let registry = self.registry.borrow();
        let columns: Vec<DescribedColumn> = raw
            .columns
            .iter()
            .zip(&own)
            .enumerate()
            .map(|(i, (col, own))| {
                let degraded = (hidden && grouping_nulled.as_ref().and_then(|n| n.get(i)).copied().unwrap_or(true)) || !own;
                // A whole-row reference (attribute 0) of the relation whose row type the column is.
                let own_row = col.table != 0 && col.attnum == 0 && !degraded && registry.get(col.oid).and_then(|t| t.relid) == Some(col.table);
                let declared = || match view_columns.get(&col.table) {
                    Some(columns) => columns.as_ref().and_then(|c| c.get(col.attnum as usize - 1)).is_none_or(|c| c.nullable),
                    None => !not_null.contains(&(col.table, col.attnum)),
                };
                let reading = aliased.get(i).and_then(Option::as_ref).filter(|(relation, _)| known.get(&col.table).is_some_and(|(name, _)| name == relation));
                let nullable = if col.table != 0 && col.attnum > 0 && !degraded {
                    declared() || reading.map_or(nulled_rels.contains(&col.table), |(_, nulled)| *nulled)
                } else if own_row && known.contains_key(&col.table) {
                    // A row the scan read is a row, whatever its columns hold: NULL only where an
                    // outer join nulls the relation, which the statement names, so its name says.
                    nulled_rels.contains(&col.table)
                } else if col.table != 0 && col.attnum < 0 && !degraded && known.contains_key(&col.table) {
                    // A system column (`ctid`, `xmin`, `tableoid`) is the scanned row's own, never
                    // NULL in a row that is there.
                    reading.map_or(nulled_rels.contains(&col.table), |(_, nulled)| *nulled)
                } else {
                    true
                };
                // A view's column holds what the view's own statement gives it, and so keeps the
                // JSON Schema a CHECK holds the column it reads to.
                let (document, document_unsure) = match view_columns.get(&col.table) {
                    Some(Some(columns)) if col.attnum > 0 && !degraded => columns.get(col.attnum as usize - 1).map_or((None, false), |c| (c.document.clone(), c.document_unsure)),
                    _ => (None, false),
                };
                // A whole-row reference (attribute 0) of the relation whose row type the column is,
                // or a view's column that is one in the view's own statement.
                let from_view = match view_columns.get(&col.table) {
                    Some(Some(columns)) if col.attnum > 0 && !degraded => columns.get(col.attnum as usize - 1).is_some_and(|c| c.whole_row),
                    _ => false,
                };
                let whole_row = from_view || own_row;
                // A bare name read as an alias's row is the row where the describe names it so,
                // whatever else degrades the column's provenance ([`DescribedColumn::own_row`]).
                let read_whole = col.table != 0 && col.attnum == 0 && registry.get(col.oid).and_then(|t| t.relid) == Some(col.table);
                DescribedColumn { name: col.name.clone(), type_oid: col.oid, typmod: col.typmod, type_name: registry.name(col.oid), nullable, nullable_items: None, distinct_items: false, nested: None, values: None, document, document_unsure, non_finite: Default::default(), facts: Default::default(), whole_row, own_row: read_whole }
            })
            .collect();
        let columns = columns
            .into_iter()
            .enumerate()
            .map(|(i, col)| match item_columns.get(i) {
                // An outer join nulls any other item by its place, and a reading of a WITH query
                // it nulls by place stays nulled while the query's name does: a strict WHERE
                // reduces the join by the name, where the query is read once. A reading no outer
                // join nulls is the query's own result, however another reading of it is joined.
                // What the item settled of its column's values holds here too.
                Some(Some((with, item))) => DescribedColumn {
                    nullable: item.nullable || with.as_ref().is_some_and(|query| nullable_tables.iter().any(|t| t == query)),
                    document: col.document.clone().or_else(|| item.document.as_ref().map(|(document, _)| document.clone())),
                    document_unsure: match &col.document {
                        Some(_) => col.document_unsure,
                        None => item.document.as_ref().is_some_and(|(_, unsure)| *unsure),
                    },
                    values: col.values.clone().or_else(|| item.values.clone()),
                    ..col
                },
                _ => col,
            })
            .collect();
        Some(DescribedStatement { param_oids: raw.params.clone(), columns })
    }

    /// Per result column of `sql` that is a bare reference to a column of one of its FROM items
    /// with a statement of its own ([`infer::ItemQuery`]: a WITH query, a derived table, a
    /// function): the WITH query's name for a reading of one an outer join nulls by its place,
    /// and whether the item's own settled result has the column nullable, or an outer join nulls
    /// an item that is no WITH query. A `*` over such an item is its columns in order.
    ///
    /// A recursive WITH query reads itself, so its columns' nullability is a fixed point, and
    /// the greatest one is sound. Every column starts as non-null for the reads the query makes
    /// of itself; the query is settled under that assumption; a column that comes out nullable
    /// all the same joins the assumption as nullable, and the query is settled again, until
    /// nothing changes. What survives holds by induction over the iterations: the rows of the
    /// non-recursive arm are non-null on their own account, each later row is non-null given
    /// the rows it was computed from, and a UNION is non-null only where both arms are.
    fn item_columns(&self, sql: &str, names: &[&str], trust: &Trust) -> Lazy<Vec<Option<(Option<String>, ItemColumn)>>> {
        use infer::ItemRead;
        let count = names.len();
        // The subqueries that read the items before them, of which only the columns shown non-null are settled.
        let mut partly: HashSet<usize> = HashSet::new();
        // The items whose every column is settled, by the SQL or a describe of their own: what a
        // `*` over them expands to, where the others hold only the columns read by name.
        let mut whole: HashSet<usize> = HashSet::new();
        let Some((reads, queries)) = infer::item_reads(sql) else { return Some(Vec::new()) };
        // The columns each target is, asked beside the items' own probes.
        let places = self.places(sql, count, trust);
        let read = |i: usize| reads.iter().any(|r| !matches!(r, ItemRead::Defaulted { .. }) && r.reads(i));
        let mut settled: HashMap<usize, Vec<ItemColumn>> = HashMap::new();
        let mut pending = false;
        for (i, query) in queries.iter().enumerate().filter(|(i, _)| read(*i)) {
            // An item whose every column the SQL settles: a built-in set-returning function that no
            // user's function of the name may stand in for, or `JSON_TABLE`.
            if let Some(known) = query.known.as_ref().filter(|k| k.builtin.is_none_or(|name| !trust.checked(name))) {
                settled.insert(i, known.columns.iter().map(|c| ItemColumn { name: c.name.clone(), nullable: c.nullable, document: None, values: None }).collect());
                whole.insert(i);
                continue;
            }
            if query.sql.is_empty() {
                continue;
            }
            // The query reading itself: assume only outputs the server actually described,
            // by position since the two reads may rename them. Another name can be a call. A
            // probe binds nothing, so the statement read from may be one with NULL in place of the
            // query's placeholders (`jsonshape::select_text`): it is the same query.
            let same = jsonshape::without_placeholders(&query.sql);
            if let Some(entry) = self.with_stack.borrow_mut().iter_mut().find(|(text, _, _)| *text == query.sql || jsonshape::without_placeholders(text) == same) {
                entry.2 = true;
                self.assumptions.set(self.assumptions.get() + 1);
                let Ok(raw) = self.host.describe(&self.pin(&entry.0))? else { continue };
                let named = raw.columns.iter().enumerate().map(|(at, c)| ItemColumn {
                    name: query.columns.get(at).cloned().unwrap_or_else(|| c.name.clone()),
                    nullable: entry.1.contains(&at),
                    document: None,
                    values: None,
                });
                settled.insert(i, named.collect());
                continue;
            }
            let mut assumed = HashSet::new();
            // The type of the one value a function's probe describes.
            let mut value_type = None;
            loop {
                self.with_stack.borrow_mut().push((query.sql.clone(), assumed.clone(), false));
                let outcome = self.probe(&query.sql, trust);
                let (_, _, read_itself) = self.with_stack.borrow_mut().pop().expect("the entry pushed above");
                let described = match outcome {
                    Some(Some(described)) => match self.names_clear(query, trust) {
                        Some(true) => described,
                        Some(false) => break,
                        None => {
                            pending = true;
                            break;
                        }
                    },
                    // A LATERAL subquery that reads the items before it is read by the rules alone,
                    // its columns' leaves proving nothing: a column they prove non-null is so, and
                    // any other is left to its provenance, as it was.
                    Some(None) if query.lateral => {
                        match self.lateral_arms(query, trust) {
                            None => {
                                pending = true;
                                break;
                            }
                            Some(Some(columns)) => {
                                partly.insert(i);
                                settled.insert(i, columns);
                                break;
                            }
                            Some(None) => {}
                        }
                        partly.insert(i);
                        let Some(proven) = self.lateral_expressions(query, trust) else {
                            pending = true;
                            break;
                        };
                        if let Some(columns) = infer::lateral_columns(&query.sql, trust) {
                            let columns = columns.into_iter().enumerate().map(|(at, (name, non_null))| (at, (name, non_null || proven.get(at).copied().unwrap_or(false)))).filter(|(_, (_, non_null))| *non_null);
                            settled.insert(i, columns.map(|(at, (name, _))| ItemColumn { name: query.columns.get(at).cloned().unwrap_or(name), nullable: false, document: None, values: None }).collect());
                        }
                        break;
                    }
                    // An item the server will not describe alone proves nothing.
                    Some(None) => break,
                    None => {
                        pending = true;
                        break;
                    }
                };
                if let [value] = described.columns.as_slice() {
                    value_type = Some(value.type_oid);
                }
                let columns: Vec<ItemColumn> = described
                    .columns
                    .iter()
                    .enumerate()
                    .map(|(i, c)| ItemColumn { name: query.columns.get(i).cloned().unwrap_or_else(|| c.name.clone()), nullable: c.nullable, document: c.document.clone().map(|document| (document, c.document_unsure)), values: c.values.clone() })
                    .collect();
                let refuted: Vec<usize> = columns.iter().enumerate().filter_map(|(at, c)| (c.nullable && !assumed.contains(&at)).then_some(at)).collect();
                if !read_itself || refuted.is_empty() {
                    settled.insert(i, columns);
                    whole.insert(i);
                    break;
                }
                assumed.extend(refuted);
            }
            // WITH ORDINALITY's ordinal, after the function's value: second where that value is
            // no row, a base type, an enum or an array, which a domain or a composite may hide.
            if let Some((name, after_value)) = &query.ordinality {
                use crate::pgtypes::TypeKind;
                let scalar = value_type.is_some_and(|o| self.registry.borrow().get(o).is_some_and(|t| matches!(t.kind, TypeKind::Base | TypeKind::Enum | TypeKind::Array)));
                if !after_value || scalar {
                    settled.entry(i).or_default().push(ItemColumn { name: name.clone(), nullable: false, document: None, values: None });
                }
            }
        }
        let (false, Some(places)) = (pending, places) else { return None };
        if places.len() != reads.len() {
            return Some(Vec::new());
        }
        let spans = self.star_spans(sql, &reads, &places, trust)?;
        // The subqueries joined LEFT on `true` that return exactly one row, which the join never
        // pads with NULLs ([`infer::ItemQuery::paired`]).
        let mut exact: HashSet<usize> = HashSet::new();
        for (i, query) in queries.iter().enumerate().filter(|(i, q)| q.paired && read(*i)) {
            if self.exactly_one(&query.sql, trust)? {
                exact.insert(i);
            }
        }
        // An item an outer join nulls, but for a WHERE test strict in one of its columns that holds
        // of NULL nowhere and reads a column ([`witness_reads`]), or one paired with every row that
        // returns exactly one.
        let witnesses: Vec<&analyze::Witness> = queries.iter().enumerate().filter(|(i, _)| read(*i)).flat_map(|(_, q)| &q.reduced).collect();
        let (level, rows) = match (witnesses.is_empty(), analyze::analyze(sql)) {
            (false, Ok(parsed)) => self.top_level(sql, &parsed)?,
            _ => (None, Vec::new()),
        };
        let column = |w: &analyze::Witness| witness_column(level.as_ref(), &rows, w);
        let called = self.function_names(witnesses.iter().filter(|w| column(w).is_none()).map(|w| w.field()))?;
        let nulled = |item: usize| queries[item].with.is_none() && queries[item].nulled && !exact.contains(&item) && !queries[item].reduced.iter().any(|w| witness_reads(w, column(w), &called, trust));
        let answer = |item: usize, column: &ItemColumn| (queries[item].with.clone().filter(|_| queries[item].nulled), ItemColumn { nullable: column.nullable || nulled(item), ..column.clone() });
        // A column the item did not settle, of an item an outer join nulls by its place: NULL
        // wherever the join finds no row, whatever it reads. By its provenance it may be a column
        // of a relation the join does not null, as a LATERAL subquery's that selects a column of
        // the table before it (`left join lateral (select o.customer …) x`).
        let unsettled = |item: usize, name: &str| nulled(item).then(|| (None, ItemColumn { name: name.to_string(), nullable: true, document: None, values: None }));
        let mut out = vec![None; count];
        for ((read, place), spans) in reads.into_iter().zip(places).zip(spans) {
            let Some(place) = place else { continue };
            let at = place.start;
            match read {
                ItemRead::Other | ItemRead::Table | ItemRead::Defaulted { .. } => {}
                ItemRead::Column { item, column } => {
                    let mut named = settled.get(&item).into_iter().flatten().filter(|c| c.name == column);
                    out[at] = match (named.next(), named.next()) {
                        (Some(found), None) => Some(answer(item, found)),
                        _ => unsettled(item, column.as_str()),
                    };
                }
                // A bare name is the one item's whose settled columns hold it, where no table beside
                // it has a column of the name, as the catalog says, and the functions beside it are
                // the built-ins. Unsettled, it is NULL wherever an outer join nulls any item it may be.
                ItemRead::Bare { items, column, tables, builtins } => {
                    let by_name = self.columns_by_name.borrow();
                    let lacking = |t: &String| by_name.get(t).is_some_and(|columns| columns.values().all(|(name, _)| *name != column));
                    let resolved = tables.iter().all(lacking) && builtins.iter().all(|b| !trust.checked(b));
                    let mut named = items.iter().flat_map(|item| settled.get(item).into_iter().flatten().filter(|c| c.name == column).map(move |c| (*item, c)));
                    out[at] = match (resolved, named.next(), named.next()) {
                        (true, Some((item, found)), None) => Some(answer(item, found)),
                        _ => items.iter().find_map(|item| unsettled(*item, column.as_str())),
                    };
                }
                // Each item's columns of a `*`, where it was described whole and fills its share: a
                // WITH query's SEARCH and CYCLE columns follow its statement's, and say nothing.
                ItemRead::Star { .. } => {
                    let star = place.clone();
                    for (item, span) in spans {
                        let infer::Item::Query(item) = item else { continue };
                        let Some(place) = span else {
                            // Where an outer join nulls an item whose columns the `*`'s are not told
                            // apart from, any of them may be one of its, which provenance may trace to
                            // a table the join does not null (a LATERAL item's column of the table
                            // before it).
                            if nulled(item) {
                                for at in star.clone() {
                                    out[at] = Some((None, ItemColumn { name: names[at].to_string(), nullable: true, document: None, values: None }));
                                }
                            }
                            continue;
                        };
                        match settled.get(&item).filter(|columns| whole.contains(&item) && columns.len() + queries[item].extra == place.len()) {
                            Some(columns) => {
                                for (at, c) in place.zip(columns) {
                                    out[at] = Some(answer(item, c));
                                }
                            }
                            // A subquery settled in part: each column by its name, the others left to their provenance.
                            None => match settled.get(&item).filter(|_| partly.contains(&item)) {
                                Some(columns) => {
                                    let span = &names[place.clone()];
                                    for (at, name) in place.zip(span) {
                                        // A name two columns share says which of them it is no more than the settled columns do.
                                        let shared = span.iter().filter(|n| *n == name).count() > 1;
                                        let mut named = columns.iter().filter(|c| c.name == *name);
                                        out[at] = match (shared, named.next(), named.next()) {
                                            (false, Some(found), None) => Some(answer(item, found)),
                                            _ => unsettled(item, name),
                                        };
                                    }
                                }
                                None => {
                                    for at in place {
                                        out[at] = unsettled(item, names[at]);
                                    }
                                }
                            },
                        }
                    }
                }
            }
        }
        Some(out)
    }

    /// The types of the SEARCH and CYCLE columns of the statement's WITH queries that it reads,
    /// which the describe types `record` and `record[]`: a CYCLE's path is an array of rows of the
    /// columns it names, a depth-first SEARCH's sequence an array of rows of the columns it
    /// searches by, and a breadth-first one's a row of its depth, `*DEPTH*`, and those columns.
    /// Per result column, `None` where it is no such column for certain.
    fn generated_rows(&self, sql: &str, count: usize, trust: &Trust) -> Lazy<Vec<Option<Type>>> {
        use infer::ItemRead;
        use syntax::postgres::protobuf::CommonTableExpr;
        let none = vec![None; count];
        let Ok(parsed) = crate::stack::view(sql) else { return Some(none) };
        let with = match parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|n| n.node.as_ref()) {
            Some(NodeEnum::SelectStmt(s)) => s.with_clause.clone(),
            _ => None,
        };
        let ctes: Vec<CommonTableExpr> = with.map(|w| w.ctes).unwrap_or_default().into_iter().filter_map(|n| match n.node {
            Some(NodeEnum::CommonTableExpr(c)) if c.search_clause.is_some() || c.cycle_clause.is_some() => Some(*c),
            _ => None,
        }).collect();
        if ctes.is_empty() {
            return Some(none);
        }
        let Some((reads, queries)) = infer::item_reads(sql) else { return Some(none) };
        // The columns a WITH query's clauses add after its own, in the order Postgres adds them:
        // the SEARCH's sequence, the CYCLE's mark and the CYCLE's path.
        let added = |item: usize| -> Option<(&CommonTableExpr, Vec<String>)> {
            let cte = ctes.iter().find(|c| Some(&c.ctename) == queries[item].with.as_ref())?;
            let mut names = Vec::new();
            names.extend(cte.search_clause.as_ref().map(|c| c.search_seq_column.clone()));
            if let Some(c) = &cte.cycle_clause {
                names.extend([c.cycle_mark_column.clone(), c.cycle_path_column.clone()]);
            }
            (names.len() == queries[item].extra).then_some((cte, names))
        };
        let places = self.places(sql, count, trust)?;
        if places.len() != reads.len() {
            return Some(none);
        }
        let spans = self.star_spans(sql, &reads, &places, trust)?;
        // A `*`'s columns of such a query end with the columns its clauses add.
        let mut at: Vec<Option<(usize, String)>> = vec![None; count];
        for ((read, place), spans) in reads.iter().zip(&places).zip(spans) {
            match (read, place) {
                (ItemRead::Column { item, column }, Some(place)) => at[place.start] = Some((*item, column.clone())),
                (ItemRead::Star { .. }, _) => {
                    for (item, place) in spans {
                        let (infer::Item::Query(item), Some(place)) = (item, place) else { continue };
                        if let Some((_, names)) = added(item).filter(|(_, names)| names.len() <= place.len()) {
                            for (slot, name) in at[place.end - names.len()..place.end].iter_mut().zip(names) {
                                *slot = Some((item, name));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let names = |nodes: &[syntax::postgres::protobuf::Node]| nodes.iter().filter_map(|n| match n.node.as_ref() {
            Some(NodeEnum::String(s)) => Some(s.sval.clone()),
            _ => None,
        }).collect::<Vec<_>>();
        let mut out = Vec::with_capacity(count);
        for slot in at {
            let Some((item, column)) = slot else {
                out.push(None);
                continue;
            };
            let Some((cte, _)) = added(item) else {
                out.push(None);
                continue;
            };
            // Which rows the column holds: the columns of each, whether it is an array of them,
            // and whether a row leads with its depth.
            let (listed, array, depth) = match (&cte.search_clause, &cte.cycle_clause) {
                (Some(search), _) if search.search_seq_column == column => (names(&search.search_col_list), !search.search_breadth_first, search.search_breadth_first),
                (_, Some(cycle)) if cycle.cycle_path_column == column => (names(&cycle.cycle_col_list), true, false),
                _ => {
                    out.push(None);
                    continue;
                }
            };
            let Some(described) = self.probe(&queries[item].sql, trust)? else {
                out.push(None);
                continue;
            };
            // The clauses list the WITH query's own columns, by the names its WITH clause gives
            // them, never a reading's alias (`from t as r(a, b)`). That alias cannot rename the
            // columns the clauses add, nor give another column one of their names: Postgres
            // refuses either reference as missing or ambiguous.
            let own = names(&cte.aliascolnames);
            let named = |i: usize, c: &DescribedColumn| own.get(i).cloned().unwrap_or_else(|| c.name.clone());
            let found: Option<Vec<&DescribedColumn>> = listed.iter().map(|name| described.columns.iter().enumerate().find(|(i, c)| named(*i, c) == *name).map(|(_, c)| c)).collect();
            let Some(found) = found else {
                out.push(None);
                continue;
            };
            self.types(&found.iter().map(|c| c.type_oid).chain([crate::pgtypes::oid::INT8]).collect::<Vec<_>>())?;
            let registry = self.registry.borrow();
            let mut fields: Vec<crate::types::Field> = Vec::new();
            if depth {
                fields.push(crate::types::Field::new("*DEPTH*", registry.render(crate::pgtypes::oid::INT8), false));
            }
            fields.extend(listed.iter().zip(&found).map(|(name, c)| crate::types::Field::new(name.clone(), registry.render(c.type_oid), c.nullable)));
            let row = Type::structure(fields).named("record");
            out.push(Some(match array {
                true => Type::new(TyKind::Array(crate::types::ArrayType::of(crate::types::Slot::non_null(row)))).named("_record"),
                false => row,
            }));
        }
        Some(out)
    }

    /// What a LATERAL set operation that reads the items before it says of its columns, the ones it
    /// keeps non-null: each arm is described over those items, as the set operation is not alone.
    /// `None` inside where it is no set operation, or an arm cannot be described.
    /// Per column of a subquery that reads the items before it, whether its expression is non-null by what the columns it reads hold: the leaves are described over those items, where the subquery alone cannot be. Empty where it can't be told.
    fn lateral_expressions(&self, query: &infer::ItemQuery, trust: &Trust) -> Lazy<Vec<bool>> {
        let Some(around) = &query.around else { return Some(Vec::new()) };
        // Most select lists need no question: their columns are plain, or non-null whatever they read, as an array of rows is.
        if infer::plan(&query.sql, Dialect::Postgres, trust, &Columns::default()).head.iter().flatten().all(|e| infer::resolve(e, None).non_null) {
            return Some(Vec::new());
        }
        let columns = self.level_columns(&query.sql)?;
        let plan = infer::plan(&query.sql, Dialect::Postgres, trust, &columns);
        let Some(leaves) = plan.leaves.as_ref().filter(|_| plan.set_op.is_none() && !plan.star && plan.reads_leaves()) else { return Some(Vec::new()) };
        let plain = plan.plain_leaves.as_ref().map(|plain| around.with(plain));
        let given: Vec<infer::Given> = plan.given.iter().map(|given| infer::Given { probe: around.with(&given.probe), leaves: given.leaves.clone() }).collect();
        let Some(described) = self.leaf_columns(&around.with(leaves), plain.as_deref(), &plan.operands, &given, trust)? else { return Some(Vec::new()) };
        Some(plan.head.iter().map(|claim| claim.as_ref().is_some_and(|e| infer::resolve(e, Some(&described)).non_null)).collect())
    }

    fn lateral_arms(&self, query: &infer::ItemQuery, trust: &Trust) -> Lazy<Option<Vec<ItemColumn>>> {
        let Some(around) = &query.around else { return Some(None) };
        let Some(set) = infer::plan(&query.sql, Dialect::Postgres, trust, &Columns::default()).set_op else { return Some(None) };
        let (left, right) = (self.probe(&around.with(&set.left), trust), self.probe(&around.with(&set.right), trust));
        let (Some(left), Some(right)) = (left, right) else { return None };
        let (Some(mut left), Some(mut right)) = (left, right) else { return Some(None) };
        infer::convert_arms(&mut left.columns, &mut right.columns, trust);
        let Some(facts) = infer::combine(set.kind, &left.columns, &right.columns) else { return Some(None) };
        let kept = facts.iter().zip(&left.columns).enumerate().filter(|(_, (fact, _))| fact.non_null);
        Some(Some(kept.map(|(at, (_, column))| ItemColumn { name: query.columns.get(at).cloned().unwrap_or_else(|| column.name.clone()), nullable: false, document: None, values: None }).collect()))
    }

    /// Settle what the describe left open about expression columns from the SQL itself. A column
    /// only ever becomes non-null here, and a probe that cannot be described proves nothing.
    fn refine(&self, sql: &str, described: &mut DescribedStatement, trust: &Trust) -> Lazy<()> {
        // An array a DISTINCT aggregate builds holds no two equal elements, whatever the probes say.
        if let Some(distinct) = infer::distinct_arrays(sql, trust).filter(|d| d.contains(&true)) {
            let count = described.columns.len();
            let places = self.places(sql, count, trust)?;
            for (col, distinct) in described.columns.iter_mut().zip(crate::analysis::by_column(distinct, &places, count, false)) {
                col.distinct_items |= distinct;
            }
        }
        let columns = self.level_columns(sql)?;
        let plan = infer::plan(sql, Dialect::Postgres, trust, &columns);
        // Per column: whether it is non-null, and what the statement says of an array's elements.
        let mut reads: Vec<Option<infer::JsonRead>> = Vec::new();
        let facts: Vec<Option<(bool, Option<bool>, Option<infer::Nesting>, Option<bool>)>> = match &plan.set_op {
            Some(set) => {
                let left = self.probe(&set.left, trust);
                let right = self.probe(&set.right, trust);
                let (Some(left), Some(right)) = (left, right) else { return None };
                let (Some(mut left), Some(mut right)) = (left, right) else { return Some(()) };
                infer::convert_arms(&mut left.columns, &mut right.columns, trust);
                let Some(facts) = infer::combine(set.kind, &left.columns, &right.columns) else { return Some(()) };
                // A set operation's array is one of an arm's, and an INTERSECT's is one of each. An
                // arm's elements are its innermost ones where it nests ([`crate::postgres::nest`]),
                // so the arms' say something together only where they nest alike.
                let items = left.columns.iter().zip(&right.columns).map(|(l, r)| match set.kind {
                    infer::SetKind::Union | infer::SetKind::Intersect if l.nested != r.nested => None,
                    infer::SetKind::Union => match (l.nullable_items, r.nullable_items) {
                        (Some(true), _) | (_, Some(true)) => Some(true),
                        (Some(false), Some(false)) => Some(false),
                        _ => None,
                    },
                    infer::SetKind::Intersect => match (l.nullable_items, r.nullable_items) {
                        (Some(false), _) | (_, Some(false)) => Some(false),
                        (Some(true), _) | (_, Some(true)) => Some(true),
                        _ => None,
                    },
                    infer::SetKind::Except => l.nullable_items,
                });
                // An arm's nesting holds where both arms' agree, and an EXCEPT's is its left arm's.
                let nested = left.columns.iter().zip(&right.columns).map(|(l, r)| match set.kind {
                    infer::SetKind::Except => l.nested,
                    _ if l.nested == r.nested => l.nested,
                    _ => None,
                });
                facts.into_iter().zip(items).zip(nested).map(|((f, items), nested)| Some((f.non_null, items, nested, items))).collect()
            }
            None => {
                let claims = plan.claims(described.columns.len());
                let registry = self.registry.borrow();
                let is_array = |o: u32| registry.get(registry.resolve_domain(o)).is_some_and(|t| t.kind == crate::pgtypes::TypeKind::Array);
                let open = claims.iter().zip(&described.columns).any(|(claim, col)| claim.is_some() && (col.nullable || is_array(col.type_oid)));
                drop(registry);
                if !open {
                    return Some(());
                }
                let leaves = match &plan.leaves {
                    Some(probe) if plan.reads_leaves() => self.leaf_columns(probe, plan.plain_leaves.as_deref(), &plan.operands, &plan.given, trust)?,
                    _ => None,
                };
                // The types the rules name are read before they are asked which are arrays: one
                // the registry has not read may be an array, whose elements say nothing.
                let mut named = Vec::new();
                for claim in claims.iter().flatten() {
                    infer::named_types(claim, leaves.as_deref(), &mut named);
                }
                self.types(&named)?;
                let registry = self.registry.borrow();
                let is_array = |o: u32| registry.get(registry.resolve_domain(o)).is_none_or(|t| t.kind == crate::pgtypes::TypeKind::Array);
                // Elements nest only where their type is read: one not read says nothing.
                let surely_array = |o: u32| registry.get(registry.resolve_domain(o)).map(|t| t.kind == crate::pgtypes::TypeKind::Array);
                reads = claims.iter().map(|claim| claim.and_then(|e| infer::json_read(e, leaves.as_deref()))).collect();
                claims
                    .iter()
                    .map(|claim| {
                        claim.map(|e| {
                            let leaves = leaves.as_deref();
                            (infer::resolve(e, leaves).non_null, infer::items_nullable(e, leaves, &is_array), infer::nesting(e, leaves, &surely_array), infer::collected_items(e, leaves, &is_array))
                        })
                    })
                    .collect()
            }
        };
        if facts.len() != described.columns.len() {
            return Some(());
        }
        // An array of a domain over an array type (`ARRAY[x]` of such a column, which the describe
        // reports by its base type) holds the domain's values, each one value however its base
        // type nests: Postgres builds it as an array of the domain, as the describe says it is.
        let registry = self.registry.borrow();
        let of_array_domains = |type_oid: u32| {
            registry.get(type_oid).filter(|t| t.kind == crate::pgtypes::TypeKind::Array).and_then(|t| registry.get(t.elem?)).is_some_and(|e| {
                e.kind == crate::pgtypes::TypeKind::Domain && registry.get(registry.resolve_domain(e.oid)).is_none_or(|base| base.kind == crate::pgtypes::TypeKind::Array)
            })
        };
        for (col, fact) in described.columns.iter_mut().zip(facts) {
            if let Some((non_null, items, nested, collected)) = fact {
                if non_null {
                    col.nullable = false;
                }
                col.nested = nested.filter(|_| !of_array_domains(col.type_oid));
                // An array that collects arrays holds their elements ([`infer::collected_items`]).
                col.nullable_items = match col.nested {
                    Some(infer::Nesting { element: Some(_), .. }) => collected,
                    _ => items,
                };
            }
        }
        drop(registry);
        // `ARRAY(SELECT …)`'s elements are its subquery's one column, which the subquery's own FROM
        // and WHERE settle, over the items of this statement it may read. A column of arrays is the
        // rows of an array of more dimensions, whose elements are the arrays' own: non-null where
        // the subquery's own analysis says so of them.
        if plan.set_op.is_none() {
            let subqueries = match infer::array_subqueries(sql).filter(|s| s.iter().any(Option::is_some)) {
                Some(s) => crate::analysis::by_column(s, &self.places(sql, described.columns.len(), trust)?, described.columns.len(), None),
                None => Vec::new(),
            };
            let mut pending = false;
            for (col, subquery) in described.columns.iter_mut().zip(&subqueries) {
                let Some(subquery) = subquery else { continue };
                match self.probe(subquery, trust) {
                    Some(Some(settled)) => {
                        let registry = self.registry.borrow();
                        let no_array = |o: u32| registry.get(registry.resolve_domain(o)).is_some_and(|t| t.kind != crate::pgtypes::TypeKind::Array);
                        if matches!(settled.columns.as_slice(), [only] if !only.nullable && (no_array(only.type_oid) || only.nullable_items == Some(false))) {
                            col.nullable_items = Some(false);
                        }
                    }
                    Some(None) => {}
                    None => pending = true,
                }
            }
            if pending {
                return None;
            }
            // `x IN (SELECT …)` is NULL only where a comparison of `x` with a value of the subquery is.
            let compared = match infer::quantified_subqueries(sql).filter(|s| s.iter().any(Option::is_some)) {
                Some(s) => crate::analysis::by_column(s, &self.places(sql, described.columns.len(), trust)?, described.columns.len(), None),
                None => Vec::new(),
            };
            let mut pending = false;
            for (col, comparison) in described.columns.iter_mut().zip(&compared) {
                let Some(comparison) = comparison else { continue };
                match self.probe(comparison, trust) {
                    Some(Some(settled)) if matches!(settled.columns.as_slice(), [only] if !only.nullable) => col.nullable = false,
                    Some(_) => {}
                    None => pending = true,
                }
            }
            if pending {
                return None;
            }
            // A scalar subquery is its one row's value where it returns exactly one row, as the
            // row-count proof finds of it alone, and NULL only where that value is: what a describe
            // of it over the statement's FROM says.
            let subqueries = match infer::scalar_subqueries(sql).filter(|s| s.iter().any(Option::is_some)) {
                Some(s) => crate::analysis::by_column(s, &self.places(sql, described.columns.len(), trust)?, described.columns.len(), None),
                None => Vec::new(),
            };
            let mut pending = false;
            for (col, subquery) in described.columns.iter_mut().zip(&subqueries) {
                let Some((alone, around)) = subquery.as_ref().filter(|_| col.nullable) else { continue };
                // The value is described only where the row count holds, which most scalar
                // lookups do not.
                match self.exactly_one(alone, trust) {
                    Some(true) => match self.probe(around, trust) {
                        Some(Some(settled)) => {
                            if let [only] = settled.columns.as_slice() {
                                col.nullable = only.nullable;
                            }
                        }
                        Some(None) => {}
                        None => pending = true,
                    },
                    Some(false) => {}
                    None => pending = true,
                }
            }
            if pending {
                return None;
            }
        }
        // A read of a JSON column at literal keys holds what the column's schema says is there:
        // that schema, or the strings it keeps a text read to.
        for (col, read) in described.columns.iter_mut().zip(reads) {
            match read {
                Some(read) if read.text => col.values = read.strings(),
                Some(read) if !read.schema.is_boolean() => (col.document, col.document_unsure) = (Some(read.schema), !read.as_written),
                _ => {}
            }
        }
        Some(())
    }

    /// Whether the row-count proof finds that `sql`, a statement of its own, returns exactly one
    /// row, under the catalog an analysis of it reads ([`catalog`]).
    fn exactly_one(&self, sql: &str, trust: &Trust) -> Lazy<bool> {
        let Ok(parsed) = analyze::analyze(sql) else { return Some(false) };
        let catalog = catalog_in(self.host, &parsed.functions, &relations_of(Some(&parsed)), self.session)?;
        Some(cardinality::exactly_one(sql, Dialect::Postgres, trust, &catalog).is_ok())
    }

    /// The columns of a plan's leaf probe, or of the probe with its cast operands written as NULL
    /// where the server describes no statement that selects them ([`infer::Plan::plain_leaves`]),
    /// those operands then of no type. A leaf a branch of a CASE reads is never NULL where it is not in
    /// the rows that take the branch ([`infer::Plan::given`]).
    fn leaf_columns(&self, probe: &str, plain: Option<&str>, operands: &[usize], given: &[infer::Given], trust: &Trust) -> Lazy<Option<Vec<DescribedColumn>>> {
        let mut columns = match (self.draft(probe, trust, false)?, plain) {
            (Some(described), _) => described.columns,
            (None, Some(plain)) => {
                let Some(described) = self.draft(plain, trust, false)? else { return Some(None) };
                let mut columns = described.columns;
                for at in operands {
                    if let Some(column) = columns.get_mut(*at) {
                        column.type_oid = crate::pgtypes::oid::UNKNOWN;
                    }
                }
                columns
            }
            (None, None) => return Some(None),
        };
        // Each is a query of its own, allowed what one is ([`Engine::shapes`]).
        let limits = self.limits.get();
        let given: Vec<&infer::Given> = given.iter().filter(|given| given.leaves.iter().any(|&at| columns.get(at).is_some_and(|column| column.nullable))).collect();
        let queries = given.iter().filter(|given| !self.probed.borrow().contains(&given.probe)).count();
        self.limits.set(Limits { probes: limits.probes + QUERY_PROBES * queries, calls: limits.calls + QUERY_PROBE_CALLS * queries });
        let mut pending = false;
        for given in given {
            match self.draft(&given.probe, trust, false) {
                Some(Some(read)) if read.columns.len() == given.leaves.len() => {
                    for (&at, read) in given.leaves.iter().zip(&read.columns) {
                        if let Some(column) = columns.get_mut(at) {
                            column.nullable &= read.nullable;
                        }
                    }
                }
                Some(_) => {}
                None => pending = true,
            }
        }
        (!pending).then_some(Some(columns))
    }

    /// Describe a statement the main one holds, or one that selects a column of it, the way the main
    /// one is described, refinement included. `Some(None)` is a probe the database refused, which
    /// proves nothing.
    fn probe(&self, sql: &str, trust: &Trust) -> Lazy<Option<DescribedStatement>> {
        self.probe_as(sql, trust, None)
    }

    /// [`Engine::probe`] of a statement drafted to read values of another's expressions, with
    /// whether the groups its aggregates stand for hold a row ([`Trust::drafted`]).
    fn draft(&self, sql: &str, trust: &Trust, held: bool) -> Lazy<Option<DescribedStatement>> {
        self.probe_as(sql, trust, Some(held))
    }

    fn probe_as(&self, sql: &str, trust: &Trust, drafted: Option<bool>) -> Lazy<Option<DescribedStatement>> {
        if self.probing.borrow().iter().any(|p| p == sql) {
            self.assumptions.set(self.assumptions.get() + 1);
            return Some(None);
        }
        let key = (sql.to_string(), drafted);
        if let Some(outcome) = self.settled.borrow().get(&key) {
            return Some(outcome.clone());
        }
        if self.probe_calls.get() >= self.limits.get().calls {
            return Some(None);
        }
        self.probe_calls.set(self.probe_calls.get() + 1);
        if !self.probed.borrow().contains(sql) {
            if self.probed.borrow().len() >= self.limits.get().probes {
                return Some(None);
            }
            self.probed.borrow_mut().insert(sql.to_string());
        }
        let assumptions = self.assumptions.get();
        self.probing.borrow_mut().push(sql.to_string());
        let outcome = if trust.drafted == drafted { self.probe_inner(sql, trust) } else { self.probe_inner(sql, &Trust { drafted, ..trust.clone() }) };
        self.probing.borrow_mut().pop();
        if let (true, Some(settled)) = (self.assumptions.get() == assumptions, &outcome) {
            self.settled.borrow_mut().insert(key, settled.clone());
        }
        outcome
    }

    fn probe_inner(&self, sql: &str, trust: &Trust) -> Lazy<Option<DescribedStatement>> {
        let pinned = self.pin(sql);
        let raw = self.host.describe(&pinned)?;
        let Ok(raw) = raw else { return Some(None) };
        let parsed = analyze::analyze(sql).ok();
        // A view's statement may read relations the top statement does not name, a view among
        // them, whose own statement then settles its columns: their catalog rows, read as the top
        // statement's are. A probe over the top statement's relations asks nothing more.
        let unread: Vec<String> = {
            let known = self.relations.borrow();
            relations_of(parsed.as_ref()).into_iter().filter(|n| !known.values().any(|(name, _)| name == n)).collect()
        };
        self.prefetch(&unread)?;
        let mut oids: Vec<u32> = raw.columns.iter().map(|c| c.oid).collect();
        oids.extend(raw.params.iter().copied());
        let types = self.types(&oids);
        // A JSON column a JSON constructor reads keeps the schema its CHECKs hold it to, and a
        // string column the strings they keep it to.
        let checks = self.checks(sql, &raw, parsed.as_ref(), &[], true, trust);
        let settled = self.settle(sql, &raw, parsed.as_ref(), trust);
        let (Some(()), Some(mut described), Some(checks)) = (types, settled, checks) else { return None };
        self.stored_sublinks(sql, &mut described, trust);
        for (col, raw) in described.columns.iter_mut().zip(&raw.columns) {
            // The strings a CHECK keeps the column to, where its `=` is the built-in one
            // ([`Engine::check_rows`]); a column no CHECK lists keeps what it had.
            if let Some(values) = checks.values.get(&(raw.table, raw.attnum)) {
                col.values = Some(values.clone());
            }
            if let Some(document) = checks.documents.get(&(raw.table, raw.attnum)) {
                col.document = Some(document.clone());
            }
            if let Some(kept_out) = checks.non_finite.get(&(raw.table, raw.attnum)) {
                col.non_finite = *kept_out;
            }
            if let Some(facts) = checks.facts.get(&(raw.table, raw.attnum)) {
                col.facts = facts.clone();
            }
        }
        self.refine(sql, &mut described, trust)?;
        with_check_items(&self.own_columns(sql, parsed.as_ref(), &raw), &raw, &checks, &mut described);
        self.written_values(sql, parsed.as_ref(), &raw, &mut described, trust)?;
        self.without_missing_rows(sql, parsed.as_ref(), &raw, &mut described);
        if let Some(written) = self.written_through(sql, parsed.as_ref())? {
            written.mark(&raw, &mut described, true);
        }
        if let Some(written) = self.written_rows.borrow().as_ref() {
            written.mark(&raw, &mut described, false);
        }
        Some(Some(described))
    }

    /// A probe reads the main statement's placeholders, some of them only, and the server cannot
    /// type `$2` in a statement that never mentions `$1`: pin the type the main describe settled
    /// on each, and number them from 1 in their order, which a probe that is only described is
    /// free to.
    fn pin(&self, sql: &str) -> String {
        let Ok(lexed) = lex::lex(sql, Dialect::Postgres) else { return sql.to_string() };
        if lexed.placeholders.is_empty() {
            return sql.to_string();
        }
        let mut numbers: Vec<usize> = lexed.placeholders.iter().filter_map(|p| p.name.parse::<usize>().ok()).collect();
        numbers.sort_unstable();
        numbers.dedup();
        let casts = self.casts.borrow();
        lex::rewrite_with(sql, &lexed, Target::Dollar, &|name, rendered| {
            let Some(n) = name.parse::<usize>().ok() else { return rendered.to_string() };
            let at = numbers.iter().position(|m| *m == n).map_or(n, |i| i + 1);
            match casts.get(n.wrapping_sub(1)).cloned().flatten() {
                Some(c) => format!("(${at}::{c})"),
                None => format!("${at}"),
            }
        })
        .sql
    }
}

/// An `ON CONFLICT (a, b)` that names its arbiter index by plain columns alone.
#[derive(Debug, Clone, PartialEq)]
struct ConflictTarget {
    /// The INSERT's target, as the statement writes it.
    relation: String,
    columns: Vec<String>,
    /// Whether the columns are followed by a WHERE, which a partial index's predicate is matched by.
    filtered: bool,
    /// Where the column list opens, in the statement's text.
    start: usize,
}

/// The conflict targets of every INSERT in a statement that are lists of plain columns. `ON
/// CONSTRAINT name` names its index, and a target with an expression (`(lower(email))`) is matched
/// against index expressions the build does not compare: neither is one.
fn conflict_targets(sql: &str) -> Vec<ConflictTarget> {
    kept("postgres::conflict_targets", sql, || conflict_targets_here(sql)).as_ref().clone()
}

fn conflict_targets_here(sql: &str) -> Vec<ConflictTarget> {
    let Ok(parsed) = crate::stack::view(sql) else { return Vec::new() };
    let Ok(tree) = parsed.json() else { return Vec::new() };
    fn walk(v: &Value, out: &mut Vec<ConflictTarget>) {
        match v {
            Value::Object(map) => {
                if let Some(target) = map.get("InsertStmt").and_then(target) {
                    out.push(target);
                }
                map.values().for_each(|child| walk(child, out));
            }
            Value::Array(items) => items.iter().for_each(|child| walk(child, out)),
            _ => {}
        }
    }
    fn target(insert: &Value) -> Option<ConflictTarget> {
        let relation = insert.get("relation")?;
        let name = relation.get("relname")?.as_str()?;
        let relation = analyze::relation_name(relation.get("schemaname").and_then(Value::as_str).unwrap_or(""), name);
        let infer = insert.get("on_conflict_clause")?.get("infer")?;
        if infer.get("conname").and_then(Value::as_str).is_some_and(|c| !c.is_empty()) {
            return None;
        }
        let columns: Vec<String> = infer
            .get("index_elems")?
            .as_array()?
            .iter()
            .map(|e| {
                let elem = e.get("node")?.get("IndexElem")?;
                let name = elem.get("name")?.as_str().filter(|n| !n.is_empty())?;
                elem.get("expr").is_none_or(Value::is_null).then(|| name.to_string())
            })
            .collect::<Option<_>>()?;
        if columns.is_empty() {
            return None;
        }
        let filtered = infer.get("where_clause").is_some_and(|w| !w.is_null());
        let start = usize::try_from(infer.get("location")?.as_i64()?).ok()?;
        Some(ConflictTarget { relation, columns, filtered, start })
    }
    let mut out = Vec::new();
    walk(&tree, &mut out);
    out
}

/// Every parameter that is, bare or under casts and collations, a whole key of an ORDER BY (a
/// statement's, a window's or an aggregate's), a GROUP BY, a window's PARTITION BY or a DISTINCT
/// ON, anywhere in the statement: its offset in `sql`, the clause, and whether the clause has no
/// other key. A key that only holds a parameter (`case :sort when 'name' then name end`) is none,
/// and neither is a grouping set's.
fn constant_keys(sql: &str) -> Vec<(usize, KeyClause, bool)> {
    kept("postgres::constant_keys", sql, || constant_keys_here(sql)).as_ref().clone()
}

fn constant_keys_here(sql: &str) -> Vec<(usize, KeyClause, bool)> {
    let Ok(parsed) = crate::stack::view(sql) else { return Vec::new() };
    let Ok(tree) = parsed.json() else { return Vec::new() };
    fn param(wrapper: &Value) -> Option<usize> {
        let node = wrapper.get("node")?;
        if let Some(p) = node.get("ParamRef") {
            return usize::try_from(p.get("location")?.as_i64()?).ok();
        }
        node.get("TypeCast").or_else(|| node.get("CollateClause")).and_then(|c| c.get("arg")).and_then(param)
    }
    fn keys(list: Option<&Value>, clause: KeyClause, out: &mut Vec<(usize, KeyClause, bool)>) {
        let items = list.and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        out.extend(items.iter().filter_map(param).map(|at| (at, clause, items.len() == 1)));
    }
    fn walk(v: &Value, out: &mut Vec<(usize, KeyClause, bool)>) {
        match v {
            Value::Object(map) => {
                if let Some(sort) = map.get("SortBy") {
                    out.extend(sort.get("node").and_then(param).map(|at| (at, KeyClause::OrderBy, true)));
                }
                if let Some(select) = map.get("SelectStmt") {
                    keys(select.get("group_clause"), KeyClause::GroupBy, out);
                    keys(select.get("distinct_clause"), KeyClause::DistinctOn, out);
                }
                // A window named in a WINDOW clause, or written in a call's OVER.
                for window in [map.get("WindowDef"), map.get("FuncCall").and_then(|f| f.get("over"))].into_iter().flatten() {
                    keys(window.get("partition_clause"), KeyClause::PartitionBy, out);
                }
                map.values().for_each(|child| walk(child, out));
            }
            Value::Array(items) => items.iter().for_each(|child| walk(child, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(&tree, &mut out);
    out
}

/// The errors of [`constant_keys`], at the placeholders as the author wrote them.
fn constant_key_diagnostics(sql: &str, lexed: &Lexed, rewritten: &Rewritten) -> Vec<Diagnostic> {
    let mut found = constant_keys(&rewritten.sql);
    found.sort_by_key(|&(at, ..)| at);
    found
        .into_iter()
        .filter_map(|(at, clause, alone)| {
            let start = rewritten.to_original(at);
            let p = lexed.placeholders.iter().find(|p| p.start == start)?;
            Some(constant_key(sql, p.start, p.end, clause, alone))
        })
        .collect()
}

/// Why the server refuses every execution of an INSERT with this conflict target, when it does:
/// no unique index of the table has exactly the target's columns as its key, so the planner infers
/// no arbiter ("there is no unique or exclusion constraint matching the ON CONFLICT
/// specification", raised when the statement is planned, after it prepared). `rows` are
/// [`ARBITERS_QUERY`]'s. An index matches only when its key columns are the target's as a set, it
/// has no expression among them, and its predicate, if it has one, follows from the target's
/// WHERE: an implication the build does not judge, so a partial index of those columns is taken
/// to match a target with a WHERE, and never one without. Nothing is said of a relation the rows
/// do not list, or one a rule rewrites the INSERT of.
fn unmatched_conflict(target: &ConflictTarget, rows: &[Vec<Value>], catalog: &Catalog) -> Option<String> {
    if catalog.rewritten.get(&target.relation).is_some_and(|events| events & cardinality::TRIGGER_ROW_INSERT != 0) {
        return None;
    }
    let mut listed = false;
    let mut partial: Option<&str> = None;
    let wanted: HashSet<&str> = target.columns.iter().map(String::as_str).collect();
    for row in rows.iter().filter(|row| row.first().and_then(as_str) == Some(target.relation.as_str())) {
        listed = true;
        let Some(parts) = row.get(1).and_then(Value::as_array) else { continue };
        let key: Option<HashSet<&str>> = parts.iter().map(Value::as_str).collect();
        if key.is_none_or(|key| key != wanted) {
            continue;
        }
        match row.get(2).and_then(as_str) {
            Some(predicate) if !target.filtered => partial = Some(predicate),
            _ => return None,
        }
    }
    if !listed {
        return None;
    }
    let columns = target.columns.join(", ");
    Some(match partial {
        Some(predicate) => format!(
            "ON CONFLICT ({columns}) matches no unique index of `{}`: its unique index on ({columns}) is partial (WHERE {predicate}), and only a target that repeats the predicate, ON CONFLICT ({columns}) WHERE …, infers it. The server prepares this statement and refuses every execution (42P10).",
            target.relation
        ),
        None => format!(
            "ON CONFLICT ({columns}) matches no unique index or constraint of `{}`: none has exactly ({columns}) as its key. The server prepares this statement and refuses every execution (42P10).",
            target.relation
        ),
    })
}

/// Per result column of a data-modifying statement, whether the provenance the describe reports
/// for it is of a row the statement may not have ([`crate::returning`]): the old row of an INSERT,
/// the new row of a DELETE, either by the name RETURNING gives it, or a MERGE's source where the
/// MERGE acts on a target row the source does not match. Such a column is NULL there whatever its
/// table's `NOT NULL` says. `origins` says which result columns the describe traced to a table's
/// column (a reference, also under a cast that changes nothing, and a field of a whole row,
/// `(old).name`); an expression that carries no provenance is the expression rules' to settle,
/// which read the same rows. `columns` are a relation's column names, in order: what a `*` expands
/// to, and what a bare name is before it is a row. When the statement's columns cannot be told
/// apart (a `*` over more than the target relation, or over a relation of unknown columns, or a
/// data-modifying WITH query that reads a missing row, whose columns the statement can read
/// through any expression), every column may be NULL.
fn missing_rows(sql: &str, origins: &[bool], columns: &dyn Fn(&str) -> Option<Vec<String>>) -> Vec<bool> {
    let count = origins.len();
    let none = vec![false; count];
    let Ok(parsed) = crate::stack::view(sql) else { return none };
    let Some(top) = parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|n| n.node.as_ref()) else { return none };
    // (the rows RETURNING can name, the target relation, the RETURNING list)
    fn shape(node: &NodeEnum) -> Option<(Rows, String, &[syntax::postgres::protobuf::Node])> {
        let (relation, clause) = match node {
            NodeEnum::InsertStmt(s) => (s.relation.as_ref()?, &s.returning_clause),
            NodeEnum::UpdateStmt(s) => (s.relation.as_ref()?, &s.returning_clause),
            NodeEnum::DeleteStmt(s) => (s.relation.as_ref()?, &s.returning_clause),
            NodeEnum::MergeStmt(s) => (s.relation.as_ref()?, &s.returning_clause),
            _ => return None,
        };
        Some((Rows::of(node)?, analyze::relation_name(&relation.schemaname, &relation.relname), jsonshape::returning(clause)))
    }
    let reads_missing = |rows: &Rows, relation: &str, node: &syntax::postgres::protobuf::Node| {
        let known = columns(relation);
        rows.reads_missing(node, &|name| known.as_ref().is_some_and(|k| k.iter().any(|c| c == name)))
    };
    // A data-modifying WITH query under the statement: its RETURNING can feed any column.
    let with = match top {
        NodeEnum::SelectStmt(s) => s.with_clause.as_ref(),
        NodeEnum::InsertStmt(i) => i.with_clause.as_ref(),
        NodeEnum::UpdateStmt(u) => u.with_clause.as_ref(),
        NodeEnum::DeleteStmt(d) => d.with_clause.as_ref(),
        NodeEnum::MergeStmt(m) => m.with_clause.as_ref(),
        _ => None,
    };
    for cte in with.map(|w| w.ctes.as_slice()).unwrap_or_default() {
        let Some(NodeEnum::CommonTableExpr(c)) = cte.node.as_ref() else { continue };
        let Some((rows, relation, returning)) = c.ctequery.as_deref().and_then(|q| q.node.as_ref()).and_then(shape) else { continue };
        if !rows.all_present() && returning.iter().any(|r| reads_missing(&rows, &relation, r)) {
            return vec![true; count];
        }
    }
    let Some((rows, relation, returning)) = shape(top) else { return none };
    if rows.all_present() {
        return none;
    }
    let mut out = Vec::with_capacity(count);
    for target in returning {
        let Some(NodeEnum::ResTarget(rt)) = target.node.as_ref() else { return vec![true; count] };
        let Some(val) = rt.val.as_deref() else { return vec![true; count] };
        let star = match val.node.as_ref() {
            Some(NodeEnum::ColumnRef(c)) => match c.fields.split_last() {
                Some((last, qualifier)) if matches!(last.node, Some(NodeEnum::AStar(_))) => Some(qualifier),
                _ => None,
            },
            _ => None,
        };
        let missing = reads_missing(&rows, &relation, val);
        match star {
            None => out.push(missing),
            // `o.*`, the target's own `*`, and a `*` with nothing joined in are the target
            // relation's columns; any other has a width the parse does not show.
            Some(qualifier) => {
                let qualifier = match qualifier {
                    [] => Some(None),
                    [one] => jsonshape::last_string(std::slice::from_ref(one)).map(Some),
                    _ => None,
                };
                let known = qualifier.filter(|q| rows.star_of_target(q.as_deref())).and_then(|_| columns(&relation));
                let Some(known) = known else { return vec![true; count] };
                out.extend(std::iter::repeat(missing).take(known.len()));
            }
        }
    }
    if out.len() != count {
        return vec![true; count];
    }
    out.iter().zip(origins).map(|(missing, origin)| *missing && *origin).collect()
}

/// The system columns every table has, which a bare name reads before any row.
const SYSTEM_COLUMNS: &[&str] = &["tableoid", "xmin", "cmin", "xmax", "cmax", "ctid"];

/// What [`sublink_rows`] finds in a SELECT.
struct SublinkRows {
    /// Per target of the SELECT: for a scalar or `ARRAY` subquery whose one target is the whole
    /// row of a table of its own FROM, a scalar subquery whose one target is an `array_agg` of
    /// such a row, or an `array_agg` of the whole row of a table of the SELECT's FROM (either
    /// `array_agg` alone or under `coalesce(…, <empty array literal>)`), that table, the name the
    /// row goes by there, whether the value is an array of rows, and whether it is an `array_agg`.
    targets: Vec<Option<(String, String, bool, bool)>>,
    /// Every table a FROM anywhere in the statement names.
    tables: Vec<String>,
}

/// [`own_provenance`], and each column a set operation elsewhere in the statement leaves sure
/// of: one [`aliased_columns`] follows to a reading of the table the describe names it from,
/// through derived tables and LATERAL subqueries and no set operation, whose provenance is that
/// reading's column. `relations` names the parse-named relations by oid.
fn own_columns(sql: &str, parsed: Option<&Parsed>, raw: &RawDescribe, relations: &HashMap<u32, (String, HashMap<i32, bool>)>, tables: &Tables) -> Vec<bool> {
    let mut own = own_provenance(sql, parsed, raw.columns.len());
    if parsed.is_none() || own.iter().all(|o| *o) {
        return own;
    }
    for ((own, col), reading) in own.iter_mut().zip(&raw.columns).zip(aliased_columns(sql, raw.columns.len(), tables)) {
        *own |= reading.is_some_and(|(table, _)| col.attnum > 0 && relations.get(&col.table).is_some_and(|(name, _)| *name == table));
    }
    own
}

/// A table's columns' names in order, by the name a statement gives the table.
fn column_names(by_name: &HashMap<String, BTreeMap<i32, (String, bool)>>, name: &str) -> Option<Vec<String>> {
    by_name.get(name).map(|columns| columns.values().map(|(column, _)| column.clone()).collect())
}

/// A table's width: its columns the catalog read, by the name the statement gives the table.
fn table_width(relations: &HashMap<u32, (String, HashMap<i32, bool>)>, oids: &HashMap<String, u32>, key: &str) -> Option<usize> {
    oids.get(key).and_then(|oid| relations.get(oid)).map(|(_, columns)| columns.len())
}

/// Per result column of `sql`, whether the provenance the describe reports for it is its own. A
/// set operation's columns trace to its leftmost arm, so where the statement holds one anywhere,
/// only a bare reference to a column of a table in its own FROM is sure to be that column,
/// whatever its WITH queries and subqueries hold: one read through a WITH query, a derived table
/// or a `*` may come from any arm. A statement the parser cannot read owns none.
fn own_provenance(sql: &str, parsed: Option<&Parsed>, count: usize) -> Vec<bool> {
    match parsed {
        Some(p) if !p.has_set_op => return vec![true; count],
        None => return vec![false; count],
        Some(_) => {}
    }
    // Each target's columns by its place ([`crate::analysis::places`]): one `*` is what the others leave, and
    // a column of none, as between two of them, owns nothing.
    let star = |r: &infer::ItemRead| r.is_star();
    // A `*` of tables alone is their columns, each its own as a bare reference to it is.
    let tables = |r: &infer::ItemRead| matches!(r, infer::ItemRead::Star { items: Some(items) } if items.iter().all(|(_, item)| *item == infer::Item::Table));
    let Some(reads) = infer::target_reads(sql) else { return vec![false; count] };
    let widths: Vec<Option<usize>> = reads.iter().map(|r| (!star(r)).then_some(1)).collect();
    let mut out = vec![false; count];
    for (read, place) in reads.iter().zip(crate::analysis::places(&widths, count)) {
        if let Some(place) = place.filter(|_| tables(read) || matches!(read, infer::ItemRead::Table)) {
            out[place].fill(true);
        }
    }
    out
}

/// A parameter's type, whose array takes no null item, as every frontend types one and `.run()`
/// checks: a NULL in `= any(:ids)` matches nothing. An array in a member of a row takes them.
fn strict_items(mut ty: Type) -> Type {
    let mut at = &mut ty;
    while let TyKind::Array(a) = &mut at.kind {
        a.element.nullable = false;
        at = &mut a.element.ty;
    }
    ty
}

/// Mark the arrays of `described` whose elements a CHECK keeps non-null ([`check_items`]): a bare
/// read of the column, by its own provenance ([`own_columns`]). After [`Engine::refine`], which
/// says what the statement's SQL says of an array's elements, and knows nothing of a CHECK.
fn with_check_items(own: &[bool], raw: &RawDescribe, checks: &Checks, described: &mut DescribedStatement) {
    for ((col, raw), own) in described.columns.iter_mut().zip(&raw.columns).zip(own) {
        if *own && checks.items.contains(&(raw.table, raw.attnum)) {
            col.nullable_items = Some(false);
        }
    }
}

/// The targets of a SELECT that are a scalar or `ARRAY` subquery returning the whole rows of one
/// of its own FROM's tables (`(select c from child c …)`, `array(select c from child c …)`), or an
/// `array_agg` of the whole row of one of the SELECT's own (`array_agg(e)`, `array_agg(e.*)`) or
/// of a scalar subquery's own (`(select array_agg(c) from child c …)`), alone or under
/// `coalesce(…, '{}')`, and every table a FROM of the statement names. `None` where a name could mean something the
/// statement's text does not show: a FROM item that is no plain table (a function, a derived
/// table, `JSON_TABLE`), a table named with its schema, or one named like a WITH query. A bare
/// name reads a column of any FROM in scope before it reads a row, which
/// [`Engine::stored_sublinks`] rules out with the tables' columns.
fn sublink_rows(sql: &str) -> Option<SublinkRows> {
    use syntax::postgres::protobuf::node::Node as N;
    use syntax::postgres::protobuf::{Node, SetOperation, SubLinkType};
    use syntax::postgres::NodeRef;
    let parsed = crate::stack::view(sql).ok()?;
    let (mut tables, mut ctes) = (Vec::new(), Vec::new());
    for (node, _, _, _) in parsed.protobuf.nodes() {
        match node {
            NodeRef::RangeVar(r) if r.schemaname.is_empty() => tables.push(r.relname.clone()),
            NodeRef::CommonTableExpr(c) => ctes.push(c.ctename.clone()),
            NodeRef::RangeVar(_) | NodeRef::RangeSubselect(_) | NodeRef::RangeFunction(_) | NodeRef::RangeTableFunc(_) | NodeRef::RangeTableSample(_) | NodeRef::JsonTable(_) => return None,
            _ => {}
        }
    }
    if tables.iter().any(|t| ctes.contains(t)) {
        return None;
    }
    /// The table of a FROM item that goes by `name`: the alias where it has one, else its name.
    fn named(item: &Node, name: &str) -> Option<String> {
        match item.node.as_ref()? {
            N::RangeVar(r) => (r.alias.as_ref().map_or(r.relname.as_str(), |a| a.aliasname.as_str()) == name).then(|| r.relname.clone()),
            N::JoinExpr(j) if j.alias.is_none() => j.larg.as_deref().and_then(|l| named(l, name)).or_else(|| j.rarg.as_deref().and_then(|r| named(r, name))),
            _ => None,
        }
    }
    /// The name a bare `e` or `e.*` reads a whole row by.
    fn whole(node: &Node) -> Option<String> {
        let N::ColumnRef(c) = node.node.as_ref()? else { return None };
        match c.fields.as_slice() {
            [name] | [name, Node { node: Some(N::AStar(_)) }] => match name.node.as_ref()? {
                N::String(s) => Some(s.sval.clone()),
                _ => None,
            },
            _ => None,
        }
    }
    /// Whether a value is an empty array written as a literal: `'{}'`, `array[]`, cast or not.
    fn empty(node: &Node) -> bool {
        match node.node.as_ref() {
            Some(N::TypeCast(c)) => c.arg.as_deref().is_some_and(empty),
            Some(N::AConst(c)) => matches!(&c.val, Some(syntax::postgres::protobuf::a_const::Val::Sval(s)) if s.sval.trim() == "{}"),
            Some(N::AArrayExpr(a)) => a.elements.is_empty(),
            _ => false,
        }
    }
    /// The table and the name of the whole row an `array_agg` of a table's whole row in `from`
    /// aggregates (`array_agg(e)`, `array_agg(e.*)`), alone or with an empty array literal for no
    /// rows (`coalesce(array_agg(e), '{}')`): an array of the rows the query aggregates, each a
    /// stored row, or NULL where an outer join nulled the table, which the array's own elements
    /// say.
    fn aggregated(value: &Node, from: &[Node]) -> Option<(String, String)> {
        match value.node.as_ref()? {
            N::CoalesceExpr(c) => match c.args.as_slice() {
                [agg, default] if empty(default) => aggregated(agg, from).filter(|_| matches!(agg.node, Some(N::FuncCall(_)))),
                _ => None,
            },
            N::FuncCall(f) => {
                let [arg] = f.args.as_slice() else { return None };
                if crate::infer::builtin_name(&f.funcname).as_deref() != Some("array_agg") || f.agg_star || f.agg_within_group {
                    return None;
                }
                let name = whole(arg)?;
                Some((from.iter().find_map(|item| named(item, &name))?, name))
            }
            _ => None,
        }
    }
    let N::SelectStmt(select) = parsed.protobuf.stmts.first()?.stmt.as_deref()?.node.as_ref()? else { return None };
    let row = |target: &Node| -> Option<(String, String, bool, bool)> {
        let N::ResTarget(t) = target.node.as_ref()? else { return None };
        let value = t.val.as_deref()?;
        if matches!(value.node.as_ref()?, N::FuncCall(_) | N::CoalesceExpr(_)) {
            let (relation, name) = aggregated(value, &select.from_clause)?;
            return Some((relation, name, true, true));
        }
        let N::SubLink(s) = value.node.as_ref()? else { return None };
        let array = s.sub_link_type == SubLinkType::ArraySublink as i32;
        if !array && s.sub_link_type != SubLinkType::ExprSublink as i32 {
            return None;
        }
        let N::SelectStmt(inner) = s.subselect.as_deref()?.node.as_ref()? else { return None };
        if inner.op != SetOperation::SetopNone as i32 {
            return None;
        }
        let [only] = inner.target_list.as_slice() else { return None };
        let N::ResTarget(only) = only.node.as_ref()? else { return None };
        // A scalar subquery's own `array_agg` of a whole row of its FROM: the subquery's, since no
        // table the statement reads has a column of the name ([`Engine::stored_sublinks`]).
        if !array {
            if let Some((relation, name)) = aggregated(only.val.as_deref()?, &inner.from_clause) {
                return Some((relation, name, true, true));
            }
        }
        let N::ColumnRef(c) = only.val.as_deref()?.node.as_ref()? else { return None };
        let [field] = c.fields.as_slice() else { return None };
        let N::String(name) = field.node.as_ref()? else { return None };
        let relation = inner.from_clause.iter().find_map(|item| named(item, &name.sval))?;
        Some((relation, name.sval.clone(), array, false))
    };
    if select.op != SetOperation::SetopNone as i32 {
        return None;
    }
    let tables = tables.iter().map(|t| analyze::relation_name("", t)).collect();
    Some(SublinkRows { targets: select.target_list.iter().map(row).collect(), tables })
}

/// What a column's CHECKs say of its values ([`Engine::checks`]), by relation and attribute.
#[derive(Default)]
struct Checks {
    values: HashMap<(u32, i32), Vec<String>>,
    /// The array columns a CHECK keeps every element of non-null ([`check_items`]).
    items: HashSet<(u32, i32)>,
    documents: HashMap<(u32, i32), Value>,
    non_finite: HashMap<(u32, i32), NonFinite>,
    /// The bounds, the divisor and the pattern a CHECK holds each column's values to.
    facts: HashMap<(u32, i32), CheckFacts>,
    /// The schemas behind each document, which a parameter written to several columns meets all of.
    sources: HashMap<(u32, i32), Vec<(String, Validators)>>,
}

/// One column of a FROM item's own settled result ([`Engine::item_columns`]): its name, whether it
/// may be NULL, and the schema, with whether it is unsure ([`DescribedColumn::document_unsure`]), and
/// the strings the item settled its values to, as for a read of a JSON column at literal keys inside
/// it ([`infer::json_read`]).
#[derive(Debug, Clone)]
struct ItemColumn {
    name: String,
    nullable: bool,
    document: Option<(Value, bool)>,
    values: Option<Vec<String>>,
}

/// A described column as a type, a result column's or a probe's: what the catalog says of it, with
/// what its statement's analysis says of an array it builds (`array[x, null]` holds a NULL element)
/// and of the values, the document and the non-finite values a CHECK keeps it to or out of.
pub(crate) fn column_type(col: &DescribedColumn, registry: &TypeRegistry) -> Type {
    let ty = if col.whole_row { registry.render_row(col.type_oid) } else { nest(col, registry) };
    // A built array of arrays carries its elements' nullability at its innermost level ([`nest`]).
    let items = if col.nested.is_some() { None } else { col.nullable_items };
    col.facts.apply(col.non_finite.apply(with_values(with_distinct(with_items(ty, items), col.distinct_items), col.values.as_deref(), registry.holds_strings(col.type_oid)).with_document(col.document.as_ref())))
}

/// Whether a column holds the constants the statement writes there as it writes them, and so narrows to
/// them ([`crate::literals`]): a built-in type does, and an enum, whose constants are its labels. Any other
/// type of a user's reads each with an input function of its own.
pub(crate) fn holds_constants(col: &DescribedColumn, registry: &TypeRegistry) -> bool {
    !col.whole_row && (col.type_oid < FIRST_NORMAL_OID || registry.get(col.type_oid).is_some_and(|ty| ty.kind == crate::pgtypes::TypeKind::Enum))
}

/// One argument of a function a CHECK calls, as [`check_documents`] reads it.
#[derive(Debug, Clone, PartialEq)]
enum CheckArg {
    /// A string constant, cast or not to `json`, `jsonb` or `text`: a schema's text.
    Schema(String),
    /// The column itself (`VALUE` in a domain's), cast or not to `json` or `jsonb`.
    Column,
    Other,
}

/// The calls of a CHECK, as the server prints it, that hold the column `column` (`VALUE` in a
/// domain's) to something: each function's name and arguments, where the call stands alone,
/// among the conjuncts of an AND (each one holds), or beside `column IS NULL` under an OR, which
/// lets NULL through as well. A strict function that answers true or false for every value is
/// NULL only for a NULL, so a row such a CHECK lets in holds a value the call is true of; which
/// functions are such a validator, and which arguments hold the schema and the value, is
/// [`crate::schema_type::postgres_validator`]'s to say.
fn check_documents(text: &str, column: &str) -> Vec<(String, Vec<CheckArg>)> {
    use syntax::postgres::protobuf::node::Node as N;
    use syntax::postgres::protobuf::Node;
    let Ok(parsed) = crate::stack::view(&format!("SELECT {text}")) else { return Vec::new() };
    let Some(N::SelectStmt(select)) = parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|s| s.node.as_ref()) else { return Vec::new() };
    let Some(N::ResTarget(target)) = select.target_list.first().and_then(|t| t.node.as_ref()) else { return Vec::new() };
    fn uncast<'n>(node: &'n Node, through: &[&str]) -> &'n Node {
        match node.node.as_ref() {
            Some(N::TypeCast(t)) => {
                let name = t.type_name.as_ref().and_then(crate::infer::scalar_name).unwrap_or_default();
                match (through.contains(&name.as_str()), t.arg.as_deref()) {
                    (true, Some(arg)) => uncast(arg, through),
                    _ => node,
                }
            }
            _ => node,
        }
    }
    let is_column = |node: &Node| match uncast(node, &["json", "jsonb"]).node.as_ref() {
        Some(N::ColumnRef(c)) => matches!(c.fields.as_slice(), [f] if matches!(f.node.as_ref(), Some(N::String(s)) if s.sval == column || s.sval == "value")),
        _ => false,
    };
    let arg = |node: &Node| match uncast(node, &["json", "jsonb", "text"]).node.as_ref() {
        Some(N::AConst(c)) => match &c.val {
            Some(syntax::postgres::protobuf::a_const::Val::Sval(s)) => CheckArg::Schema(s.sval.clone()),
            _ => CheckArg::Other,
        },
        _ if is_column(node) => CheckArg::Column,
        _ => CheckArg::Other,
    };
    fn calls(node: &Node, is_column: &dyn Fn(&Node) -> bool, arg: &dyn Fn(&Node) -> CheckArg, out: &mut Vec<(String, Vec<CheckArg>)>) {
        use syntax::postgres::protobuf::{BoolExprType, NullTestType};
        match node.node.as_ref() {
            Some(N::BoolExpr(b)) if b.boolop == BoolExprType::AndExpr as i32 => {
                for a in &b.args {
                    calls(a, is_column, arg, out);
                }
            }
            Some(N::BoolExpr(b)) if b.boolop == BoolExprType::OrExpr as i32 && b.args.len() == 2 => {
                let null_test = |a: &Node| matches!(a.node.as_ref(), Some(N::NullTest(t)) if t.nulltesttype == NullTestType::IsNull as i32 && t.arg.as_deref().is_some_and(is_column));
                match (null_test(&b.args[0]), null_test(&b.args[1])) {
                    (true, false) => calls(&b.args[1], is_column, arg, out),
                    (false, true) => calls(&b.args[0], is_column, arg, out),
                    _ => {}
                }
            }
            Some(N::FuncCall(f)) if !f.agg_star && !f.func_variadic && f.agg_filter.is_none() && f.over.is_none() => {
                if let Some(name) = crate::jsonshape::last_string(&f.funcname) {
                    out.push((name, f.args.iter().map(arg).collect()));
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Some(val) = target.val.as_deref() {
        calls(val, &is_column, &arg, &mut out);
    }
    out
}

/// `ty` as the union of `values` when it is a string a CHECK keeps to them; the labels of an enum
/// say the same of a column whose type is one.
pub fn with_values(ty: Type, values: Option<&[String]>, string: bool) -> Type {
    match values {
        Some(values) if string => crate::pgtypes::with_values(ty, values),
        _ => ty,
    }
}

/// Whether the CHECK requires `column IS NOT NULL` in any conjunct
/// (a whole write), or does only that in every conjunct (an array write).
fn not_null_check(text: &str, column: &str, only: bool) -> bool {
    use syntax::postgres::protobuf::node::Node as N;
    use syntax::postgres::protobuf::{BoolExprType, NullTestType};
    let Ok(parsed) = crate::stack::view(&format!("SELECT {text}")) else { return false };
    let Some(N::SelectStmt(select)) = parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|s| s.node.as_ref()) else { return false };
    let Some(N::ResTarget(target)) = select.target_list.first().and_then(|t| t.node.as_ref()) else { return false };
    fn conjunct(node: &syntax::postgres::protobuf::Node, column: &str, only: bool) -> bool {
        match node.node.as_ref() {
            Some(N::BoolExpr(b)) if b.boolop == BoolExprType::AndExpr as i32 => {
                let test = |a| conjunct(a, column, only);
                if only { b.args.iter().all(test) } else { b.args.iter().any(test) }
            }
            Some(N::NullTest(t)) if t.nulltesttype == NullTestType::IsNotNull as i32 => match t.arg.as_deref().and_then(|a| a.node.as_ref()) {
                Some(N::ColumnRef(c)) => matches!(c.fields.as_slice(), [f] if matches!(f.node.as_ref(), Some(N::String(s)) if s.sval == column)),
                _ => false,
            },
            _ => false,
        }
    }
    target.val.as_deref().is_some_and(|v| conjunct(v, column, only))
}

/// Whether a column refuses null: by its NOT NULL or a domain's declared NOT NULL (`not_null`), by
/// an enforced CHECK that tests it `IS NOT NULL` (`checks`), or by a CHECK of a domain of its type
/// that tests `VALUE IS NOT NULL` (`domains`), each a list of CHECKs as the server prints them
/// ([`not_null_check`]). The one judgment for a column a parameter is written to and for a generated
/// column, whose refusal reaches the columns it reads ([`refused_by_generated`]).
fn refused(column: &str, not_null: bool, checks: Option<&Value>, domains: Option<&Value>) -> bool {
    let any = |checks: Option<&Value>, name: &str| checks.and_then(as_strings).unwrap_or_default().iter().any(|check| not_null_check(check, name, false));
    not_null || any(checks, column) || any(domains, "value")
}

/// A subscript need not address an array (jsonb has subscripts too).
/// Only follow known types, stopping at a domain whose constraints may
/// refuse NULL even where its base type would accept it.
fn nullable_part(registry: &TypeRegistry, mut oid: u32, path: &[analyze::Part]) -> bool {
    use analyze::Part;
    use crate::pgtypes::TypeKind;
    for part in path {
        let Some(ty) = registry.get(oid) else { return false };
        let next = match (part, ty.kind) {
            (Part::Element, TypeKind::Array) => ty.elem,
            (Part::Field(name), TypeKind::Composite) => ty.fields.iter().find(|f| &f.name == name).map(|f| f.type_oid),
            _ => None,
        };
        let Some(next) = next else { return false };
        oid = next;
    }
    registry.get(oid).is_some_and(|t| !matches!(t.kind, TypeKind::Domain | TypeKind::Other))
}

/// The columns generated columns that refuse null refuse it in, of their expressions, each with
/// whether every function it runs is strict: those an expression is NULL for wherever they are NULL
/// ([`infer::nulls_with`]). A column it reads otherwise, as through `coalesce`, may be NULL, and so
/// may each one beside a function that is not strict, since one may be a cast the server runs and
/// does not print. No generated column reads another, which the server refuses, so none is
/// followed through one.
fn refused_by_generated(expressions: &HashSet<(String, bool)>) -> HashSet<String> {
    use syntax::postgres::protobuf::node::Node as N;
    let refused = |expression: &str| -> Vec<String> {
        let Ok(parsed) = crate::stack::view(&format!("SELECT {expression}")) else { return Vec::new() };
        let Some(N::SelectStmt(select)) = parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|s| s.node.as_ref()) else { return Vec::new() };
        let Some(N::ResTarget(target)) = select.target_list.first().and_then(|t| t.node.as_ref()) else { return Vec::new() };
        let Some(value) = target.val.as_deref() else { return Vec::new() };
        infer::nulls_with(value)
            .into_iter()
            .filter_map(|column| match column.as_slice() {
                [column] => Some(column.clone()),
                _ => None,
            })
            .collect()
    };
    expressions.iter().filter(|(_, strict)| *strict).flat_map(|(expression, _)| refused(expression)).collect()
}

/// Whether a CHECK on array column `column` (`VALUE` in a domain's) keeps every element non-null:
/// one of its conjuncts is `array_position(column, NULL) IS NULL`, which holds only where no
/// element is NULL. The caller makes sure the call is the built-in `array_position`, and says
/// whether a NULL under casts of casts stays NULL (`casts`, where the CHECK calls no user's
/// function): a NULL cast once from a literal always does.
fn check_items(text: &str, column: &str, casts: bool) -> bool {
    use syntax::postgres::protobuf::node::Node as N;
    use syntax::postgres::protobuf::{BoolExprType, NullTestType};
    let Ok(parsed) = crate::stack::view(&format!("SELECT {text}")) else { return false };
    let Some(N::SelectStmt(select)) = parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|s| s.node.as_ref()) else { return false };
    let Some(N::ResTarget(target)) = select.target_list.first().and_then(|t| t.node.as_ref()) else { return false };
    fn null(node: &syntax::postgres::protobuf::Node, casts: bool) -> bool {
        match node.node.as_ref() {
            Some(N::TypeCast(t)) => match t.arg.as_deref() {
                Some(a) if matches!(a.node.as_ref(), Some(N::AConst(_))) => null(a, casts),
                Some(a) => casts && null(a, casts),
                None => false,
            },
            Some(N::AConst(c)) => c.isnull,
            _ => false,
        }
    }
    fn conjunct(node: &syntax::postgres::protobuf::Node, column: &str, casts: bool) -> bool {
        match node.node.as_ref() {
            Some(N::BoolExpr(b)) if b.boolop == BoolExprType::AndExpr as i32 => b.args.iter().any(|a| conjunct(a, column, casts)),
            Some(N::NullTest(t)) if t.nulltesttype == NullTestType::IsNull as i32 => match t.arg.as_deref().and_then(|a| a.node.as_ref()) {
                Some(N::FuncCall(f)) => {
                    let name: Vec<&str> = f.funcname.iter().filter_map(|n| match n.node.as_ref() {
                        Some(N::String(s)) => Some(s.sval.as_str()),
                        _ => None,
                    }).collect();
                    matches!(name.as_slice(), ["array_position"] | ["pg_catalog", "array_position"])
                        && matches!(f.args.as_slice(), [array, element] if null(element, casts) && matches!(array.node.as_ref(), Some(N::ColumnRef(c)) if matches!(c.fields.as_slice(), [f] if matches!(f.node.as_ref(), Some(N::String(s)) if s.sval == column || s.sval == "value"))))
                }
                _ => false,
            },
            _ => false,
        }
    }
    target.val.as_deref().is_some_and(|v| conjunct(v, column, casts))
}

/// The strings a CHECK keeps `column` to (`VALUE` for a domain): `col = ANY (ARRAY['a'::text, …])`
/// or `col = 'a'`, alone, in an AND or beside `col IS NULL` in an OR.
/// The column's type and base type are given by `types`. The restriction holds
/// where every `=` the CHECK compares with resolves to the built-in for the types its operands
/// print with: the server prints every conversion of an operator's operand, so a bare column is
/// of its own type and a cast one of the cast's.
fn check_values(text: &str, column: &str, types: (Option<u32>, Option<u32>), trust: &Trust) -> Option<Vec<String>> {
    use crate::resolution::{Kind, Operand};
    use syntax::postgres::protobuf::node::Node as N;
    let parsed = crate::stack::view(&format!("SELECT {text}")).ok()?;
    let Some(N::SelectStmt(select)) = parsed.protobuf.stmts.first()?.stmt.as_deref()?.node.as_ref() else { return None };
    let Some(N::ResTarget(target)) = select.target_list.first()?.node.as_ref() else { return None };
    /// A cast to a string type that keeps the value whole: one with a length (`varchar(1)`) cuts it,
    /// so `x::varchar(1) IN ('a', 'b')` lets `'ab'` in, and one to an array reads it, so
    /// `x::text[]::text = '{a}'` lets `'{ a }'` in.
    fn uncast(node: &syntax::postgres::protobuf::Node) -> &syntax::postgres::protobuf::Node {
        match node.node.as_ref() {
            Some(N::TypeCast(t)) => {
                let name = t.type_name.as_ref().filter(|n| n.typmods.is_empty()).and_then(crate::infer::scalar_name).unwrap_or_default();
                match (["text", "varchar"].contains(&name.as_str()), t.arg.as_deref()) {
                    (true, Some(arg)) => uncast(arg),
                    _ => node,
                }
            }
            _ => node,
        }
    }
    // The type a printed operand has: its outermost cast's, where it has one. The server prints a
    // type's name bare only where the name reads as that type, schema-qualified elsewhere.
    fn named(name: Option<String>) -> Operand {
        match name.as_deref() {
            Some("text") => Operand::Is(crate::pgtypes::oid::TEXT),
            Some("varchar") => Operand::Is(crate::pgtypes::oid::VARCHAR),
            _ => Operand::Opaque,
        }
    }
    let cast_type = |node: &syntax::postgres::protobuf::Node| match node.node.as_ref() {
        Some(N::TypeCast(t)) => Some(named(t.type_name.as_ref().and_then(crate::infer::scalar_name))),
        _ => None,
    };
    // A bare column is of its type, which a domain's CHECK reads as `VALUE` of the base type.
    let column_type = |node: &syntax::postgres::protobuf::Node| {
        cast_type(node).unwrap_or(match (node.node.as_ref(), types) {
            (Some(N::ColumnRef(c)), (Some(declared), Some(base))) => match c.fields.as_slice() {
                [f] if matches!(f.node.as_ref(), Some(N::String(s)) if s.sval == "value" && column != "value") => Operand::Is(base),
                _ if declared == base => Operand::Is(base),
                _ => Operand::Opaque,
            },
            _ => Operand::Opaque,
        })
    };
    let is_column = |node: &syntax::postgres::protobuf::Node| match uncast(node).node.as_ref() {
        Some(N::ColumnRef(c)) => matches!(c.fields.as_slice(), [f] if matches!(f.node.as_ref(), Some(N::String(s)) if s.sval == column || s.sval == "value")),
        _ => false,
    };
    let string = |node: &syntax::postgres::protobuf::Node| match uncast(node).node.as_ref() {
        Some(N::AConst(c)) => match &c.val {
            Some(syntax::postgres::protobuf::a_const::Val::Sval(s)) => Some(s.sval.clone()),
            _ => None,
        },
        _ => None,
    };
    // A value's type, a literal printed bare being of no type an `=` over strings takes.
    let value_type = |node: &syntax::postgres::protobuf::Node| cast_type(node).unwrap_or(Operand::Opaque);
    type Comparisons = Vec<[crate::resolution::Operand; 2]>;
    struct Read<'a> {
        is_column: &'a dyn Fn(&syntax::postgres::protobuf::Node) -> bool,
        string: &'a dyn Fn(&syntax::postgres::protobuf::Node) -> Option<String>,
        column_type: &'a dyn Fn(&syntax::postgres::protobuf::Node) -> crate::resolution::Operand,
        value_type: &'a dyn Fn(&syntax::postgres::protobuf::Node) -> crate::resolution::Operand,
    }
    fn list(node: &syntax::postgres::protobuf::Node, read: &Read, compared: &mut Comparisons) -> Option<Vec<String>> {
        use syntax::postgres::protobuf::{AExprKind, BoolExprType, NullTestType};
        match node.node.as_ref()? {
            N::BoolExpr(b) if b.boolop == BoolExprType::AndExpr as i32 => {
                let mut lists = b.args.iter().filter_map(|a| list(a, read, compared));
                let first = lists.next()?;
                Some(lists.fold(first, |kept, other| kept.into_iter().filter(|v| other.contains(v)).collect()))
            }
            N::BoolExpr(b) if b.boolop == BoolExprType::OrExpr as i32 && b.args.len() == 2 => {
                let null_test = |a: &syntax::postgres::protobuf::Node| matches!(a.node.as_ref(), Some(N::NullTest(t)) if t.nulltesttype == NullTestType::IsNull as i32 && t.arg.as_deref().is_some_and(read.is_column));
                match (null_test(&b.args[0]), null_test(&b.args[1])) {
                    (true, false) => list(&b.args[1], read, compared),
                    (false, true) => list(&b.args[0], read, compared),
                    _ => None,
                }
            }
            N::AExpr(e) if crate::jsonshape::last_string(&e.name).as_deref() == Some("=") && e.name.len() == 1 => {
                let (l, r) = (e.lexpr.as_deref()?, e.rexpr.as_deref()?);
                if e.kind == AExprKind::AexprOpAny as i32 && (read.is_column)(l) {
                    // The elements are of the array's cast's type, or else of the one they share.
                    let (array, element) = match r.node.as_ref()? {
                        N::TypeCast(t) => (t.arg.as_deref()?, Some(named(t.type_name.as_ref().and_then(|n| crate::infer::builtin_name(&n.names))))),
                        _ => (r, None),
                    };
                    let Some(N::AArrayExpr(a)) = array.node.as_ref() else { return None };
                    let element = element.unwrap_or_else(|| {
                        let types: Vec<_> = a.elements.iter().map(|e| (read.value_type)(e)).collect();
                        match types.first() {
                            Some(first) if types.iter().all(|t| t == first) => *first,
                            _ => crate::resolution::Operand::Opaque,
                        }
                    });
                    compared.push([(read.column_type)(l), element]);
                    a.elements.iter().map(read.string).collect()
                } else if e.kind == AExprKind::AexprOp as i32 {
                    match ((read.is_column)(l), (read.is_column)(r)) {
                        (true, false) => {
                            compared.push([(read.column_type)(l), (read.value_type)(r)]);
                            (read.string)(r).map(|v| vec![v])
                        }
                        (false, true) => {
                            compared.push([(read.value_type)(l), (read.column_type)(r)]);
                            (read.string)(l).map(|v| vec![v])
                        }
                        _ => None,
                    }
                } else {
                    None
                }
            }
            _ => None,
        }
    }
    let mut compared = Vec::new();
    let read = Read { is_column: &is_column, string: &string, column_type: &column_type, value_type: &value_type };
    let values = list(target.val.as_deref()?, &read, &mut compared)?;
    compared.iter().all(|[l, r]| trust.resolves(Kind::Infix, "=", &[*l, *r]).is_some()).then_some(values)
}

/// The schema a CHECK of `jsonb_typeof` is read as, whose meaning no validator's version changes.
const JSON_KIND: Validators = &[&crate::schema_type::REYLO];

/// What a CHECK, as the server prints it, says of a JSON column's kind, each as the JSON Schema of
/// that kind: `jsonb_typeof(column) = 'object'` or `'array'` (`json_typeof` for a `json` column,
/// `VALUE` in a domain's), among the conjuncts of an AND, or beside `column IS NULL` under an OR,
/// which only lets NULL through as well. Such a CHECK refuses JSON's `null`, whose kind is `null`.
/// Only where `=` over text is the built-in; the caller makes sure the call is.
fn check_json_kinds(text: &str, column: &str, trust: &Trust) -> Vec<&'static str> {
    use crate::resolution::{Kind, Operand};
    use syntax::postgres::protobuf::node::Node as N;
    use syntax::postgres::protobuf::{AExprKind, BoolExprType, Node, NullTestType};
    let Ok(parsed) = crate::stack::view(&format!("SELECT {text}")) else { return Vec::new() };
    let Some(N::SelectStmt(select)) = parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|s| s.node.as_ref()) else { return Vec::new() };
    let Some(N::ResTarget(target)) = select.target_list.first().and_then(|t| t.node.as_ref()) else { return Vec::new() };
    let names_column = |node: &Node| matches!(node.node.as_ref(), Some(N::ColumnRef(c)) if matches!(c.fields.as_slice(), [f] if matches!(f.node.as_ref(), Some(N::String(s)) if s.sval == column || s.sval == "value")));
    let typeof_column = |node: &Node| {
        let Some(N::FuncCall(f)) = node.node.as_ref() else { return false };
        let name = crate::infer::builtin_name(&f.funcname);
        matches!(name.as_deref(), Some("jsonb_typeof" | "json_typeof")) && matches!(f.args.as_slice(), [arg] if names_column(arg))
    };
    let kind = |node: &Node| -> Option<&'static str> {
        let Some(N::TypeCast(t)) = node.node.as_ref() else { return None };
        let Some(N::AConst(c)) = t.arg.as_deref().and_then(|a| a.node.as_ref()) else { return None };
        match &c.val {
            Some(syntax::postgres::protobuf::a_const::Val::Sval(s)) if s.sval == "object" => Some(r#"{"type":"object"}"#),
            Some(syntax::postgres::protobuf::a_const::Val::Sval(s)) if s.sval == "array" => Some(r#"{"type":"array"}"#),
            _ => None,
        }
    };
    fn kinds(node: &Node, typeof_column: &dyn Fn(&Node) -> bool, kind: &dyn Fn(&Node) -> Option<&'static str>, names_column: &dyn Fn(&Node) -> bool, out: &mut Vec<&'static str>) {
        match node.node.as_ref() {
            Some(N::BoolExpr(b)) if b.boolop == BoolExprType::AndExpr as i32 => b.args.iter().for_each(|a| kinds(a, typeof_column, kind, names_column, out)),
            Some(N::BoolExpr(b)) if b.boolop == BoolExprType::OrExpr as i32 && b.args.len() == 2 => {
                let null_test = |a: &Node| matches!(a.node.as_ref(), Some(N::NullTest(t)) if t.nulltesttype == NullTestType::IsNull as i32 && t.arg.as_deref().is_some_and(names_column));
                match (null_test(&b.args[0]), null_test(&b.args[1])) {
                    (true, false) => kinds(&b.args[1], typeof_column, kind, names_column, out),
                    (false, true) => kinds(&b.args[0], typeof_column, kind, names_column, out),
                    _ => {}
                }
            }
            Some(N::AExpr(e)) if e.kind == AExprKind::AexprOp as i32 && e.name.len() == 1 && crate::jsonshape::last_string(&e.name).as_deref() == Some("=") => {
                let (Some(l), Some(r)) = (e.lexpr.as_deref(), e.rexpr.as_deref()) else { return };
                let found = if typeof_column(l) { kind(r) } else if typeof_column(r) { kind(l) } else { None };
                out.extend(found);
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Some(value) = target.val.as_deref() {
        kinds(value, &typeof_column, &kind, &names_column, &mut out);
    }
    let text_type = Operand::Is(crate::pgtypes::oid::TEXT);
    if trust.resolves(Kind::Infix, "=", &[text_type, text_type]).is_none() {
        return Vec::new();
    }
    out
}

/// The strings a CHECK, as the server prints it, keeps the elements of array column `column` to
/// (`VALUE` in a domain's): `column <@ ARRAY['a'::text, …]` or `ARRAY['a'::text, …] @> column`,
/// among the conjuncts of an AND, or beside `column IS NULL` under an OR. `<@` finds NULL in no
/// list, so such a CHECK refuses a NULL element too; it looks at elements alone, so it says nothing
/// of an array's dimensions. Only over `text[]` and `varchar[]`, under a deterministic collation
/// ([`CHECKS_QUERY`]), where `<@` resolves to the built-in for the column's type.
pub fn check_array_values(text: &str, column: &str, types: (Option<u32>, Option<u32>), trust: &Trust) -> Option<Vec<String>> {
    use crate::pgtypes::oid;
    use crate::resolution::{Kind, Operand};
    use syntax::postgres::protobuf::node::Node as N;
    use syntax::postgres::protobuf::{AExprKind, BoolExprType, Node, NullTestType};
    let array_type = types.1.filter(|base| [oid::TEXT_ARRAY, oid::VARCHAR_ARRAY].contains(base))?;
    let parsed = crate::stack::view(&format!("SELECT {text}")).ok()?;
    let Some(N::SelectStmt(select)) = parsed.protobuf.stmts.first()?.stmt.as_deref()?.node.as_ref() else { return None };
    let Some(N::ResTarget(target)) = select.target_list.first()?.node.as_ref() else { return None };
    /// A cast to a string type, as the server prints one around a column of a domain: with no
    /// length, which would cut each element (`arr::varchar(1)[]`).
    fn uncast(node: &Node) -> &Node {
        match node.node.as_ref() {
            Some(N::TypeCast(t)) => {
                let name = t.type_name.as_ref().filter(|n| n.typmods.is_empty()).and_then(|n| crate::infer::builtin_name(&n.names)).unwrap_or_default();
                match (["text", "varchar"].contains(&name.as_str()), t.arg.as_deref()) {
                    (true, Some(arg)) => uncast(arg),
                    _ => node,
                }
            }
            _ => node,
        }
    }
    let names_column = |node: &Node| matches!(uncast(node).node.as_ref(), Some(N::ColumnRef(c)) if matches!(c.fields.as_slice(), [f] if matches!(f.node.as_ref(), Some(N::String(s)) if s.sval == column || s.sval == "value")));
    /// The strings of an `ARRAY[…]`, cast or not; a NULL among them is no value `<@` matches.
    fn strings(node: &Node) -> Option<Vec<String>> {
        let Some(N::AArrayExpr(a)) = uncast(node).node.as_ref() else { return None };
        let mut out = Vec::new();
        for element in &a.elements {
            let Some(N::AConst(c)) = uncast(element).node.as_ref() else { return None };
            match &c.val {
                _ if c.isnull => {}
                Some(syntax::postgres::protobuf::a_const::Val::Sval(s)) => out.push(s.sval.clone()),
                _ => return None,
            }
        }
        Some(out)
    }
    fn list(node: &Node, names_column: &dyn Fn(&Node) -> bool) -> Option<Vec<String>> {
        match node.node.as_ref()? {
            N::BoolExpr(b) if b.boolop == BoolExprType::AndExpr as i32 => {
                let mut lists = b.args.iter().filter_map(|a| list(a, names_column));
                let first = lists.next()?;
                Some(lists.fold(first, |kept, other| kept.into_iter().filter(|v| other.contains(v)).collect()))
            }
            N::BoolExpr(b) if b.boolop == BoolExprType::OrExpr as i32 && b.args.len() == 2 => {
                let null_test = |a: &Node| matches!(a.node.as_ref(), Some(N::NullTest(t)) if t.nulltesttype == NullTestType::IsNull as i32 && t.arg.as_deref().is_some_and(names_column));
                match (null_test(&b.args[0]), null_test(&b.args[1])) {
                    (true, false) => list(&b.args[1], names_column),
                    (false, true) => list(&b.args[0], names_column),
                    _ => None,
                }
            }
            N::AExpr(e) if e.kind == AExprKind::AexprOp as i32 && e.name.len() == 1 => {
                let (l, r) = (e.lexpr.as_deref()?, e.rexpr.as_deref()?);
                match crate::jsonshape::last_string(&e.name).as_deref()? {
                    "<@" if names_column(l) => strings(r),
                    "@>" if names_column(r) => strings(l),
                    _ => None,
                }
            }
            _ => None,
        }
    }
    let values = list(target.val.as_deref()?, &names_column)?;
    let operand = Operand::Is(array_type);
    let resolved = trust.resolves(Kind::Infix, "<@", &[operand, operand]).is_some() && trust.resolves(Kind::Infix, "@>", &[operand, operand]).is_some();
    resolved.then_some(values)
}

/// The non-finite values a CHECK on float or `numeric` column `column` (`VALUE` in a domain's),
/// whose type and base type `types` names, keeps out of it. Postgres orders those types'
/// values `-Infinity`, then the finite ones, then `Infinity`, then NaN, which equals itself, so
/// a comparison of the bare column with a constant is true or false of each non-finite value:
/// `price < 1e9` is false of NaN and of `Infinity`, and `price >= 0` of `-Infinity` alone. A
/// CHECK that is NULL lets the row in, so a value is kept out where the whole CHECK is false of
/// it, and anything else it tests (another column, a function, a cast of the column) may be
/// true of it. Only where each comparison's operator resolves to the built-in for the types its
/// operands print with, as [`check_values`] asks of `=`.
pub fn check_non_finite(text: &str, column: &str, types: (Option<u32>, Option<u32>), trust: &Trust) -> Option<NonFinite> {
    use crate::pgtypes::oid;
    use crate::resolution::{Kind, Operand};
    use syntax::postgres::protobuf::node::Node as N;
    use syntax::postgres::protobuf::{a_const::Val, AExprKind, BoolExprType, Node, NullTestType};
    let parsed = crate::stack::view(&format!("SELECT {text}")).ok()?;
    let Some(N::SelectStmt(select)) = parsed.protobuf.stmts.first()?.stmt.as_deref()?.node.as_ref() else { return None };
    let Some(N::ResTarget(target)) = select.target_list.first()?.node.as_ref() else { return None };
    let check = target.val.as_deref()?;

    /// A value of a float or a `numeric`, by where it sorts.
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    enum Value {
        MinusInfinity,
        Finite,
        Infinity,
        NaN,
    }
    // A literal's text as the types' input functions read it: NaN, the infinities in either
    // spelling, or a finite number.
    fn text_value(text: &str) -> Option<Value> {
        let text = text.trim().to_ascii_lowercase();
        let (minus, body) = match text.strip_prefix('-') {
            Some(body) => (true, body),
            None => (false, text.strip_prefix('+').unwrap_or(&text)),
        };
        match body {
            "nan" if !minus => Some(Value::NaN),
            "infinity" | "inf" => Some(if minus { Value::MinusInfinity } else { Value::Infinity }),
            _ => body.parse::<f64>().ok().filter(|v| v.is_finite()).map(|_| Value::Finite),
        }
    }
    fn number_type(cast: &syntax::postgres::protobuf::TypeCast) -> Option<u32> {
        match crate::infer::scalar_name(cast.type_name.as_ref()?)?.as_str() {
            "numeric" => Some(oid::NUMERIC),
            "float8" => Some(oid::FLOAT8),
            "float4" => Some(oid::FLOAT4),
            "int2" => Some(oid::INT2),
            "int4" => Some(oid::INT4),
            "int8" => Some(oid::INT8),
            _ => None,
        }
    }
    // The innermost literal, through the casts between number types the server prints
    // (`'1000000000'::numeric::double precision`), each of which keeps a non-finite value.
    fn literal(node: &Node) -> Option<Value> {
        match node.node.as_ref()? {
            N::TypeCast(t) => number_type(t).and_then(|_| literal(t.arg.as_deref()?)),
            N::AConst(c) => match c.val.as_ref()? {
                Val::Ival(_) | Val::Fval(_) => Some(Value::Finite),
                Val::Sval(s) => text_value(&s.sval),
                _ => None,
            },
            _ => None,
        }
    }
    // A constant's value and its type: its outermost cast's, or a bare literal's own, an integer
    // or a `numeric` written with a point; a bare string's type is the other operand's.
    fn constant(node: &Node) -> Option<(Value, Operand)> {
        let value = literal(node)?;
        let ty = match node.node.as_ref()? {
            N::TypeCast(t) => Operand::Is(number_type(t)?),
            N::AConst(c) => match c.val.as_ref()? {
                Val::Ival(_) => Operand::Is(oid::INT4),
                Val::Fval(_) => Operand::Is(oid::NUMERIC),
                _ => Operand::Unknown,
            },
            _ => return None,
        };
        Some((value, ty))
    }
    // The bare column, of its type, which a domain's CHECK reads as `VALUE` of the base type.
    let column_type = |node: &Node| -> Option<Operand> {
        let Some(N::ColumnRef(c)) = node.node.as_ref() else { return None };
        let [f] = c.fields.as_slice() else { return None };
        let Some(N::String(s)) = f.node.as_ref() else { return None };
        match types {
            (Some(_), Some(base)) if s.sval == "value" && column != "value" => Some(Operand::Is(base)),
            (Some(declared), Some(base)) if s.sval == column => Some(if declared == base { Operand::Is(base) } else { Operand::Opaque }),
            _ if s.sval == column => Some(Operand::Opaque),
            _ => None,
        }
    };
    // Whether `left op right` holds of two values, one of them non-finite.
    fn holds(op: &str, left: Value, right: Value) -> Option<bool> {
        Some(match op {
            "<" => left < right,
            "<=" => left <= right,
            ">" => left > right,
            ">=" => left >= right,
            "=" => left == right,
            "<>" | "!=" => left != right,
            _ => return None,
        })
    }
    type Compared = Vec<(String, [Operand; 2])>;
    // Whether the CHECK is true or false of the column holding `value`; `None` where it may be
    // either, or NULL.
    fn eval(node: &Node, value: Value, column_type: &dyn Fn(&Node) -> Option<Operand>, compared: &mut Compared) -> Option<bool> {
        match node.node.as_ref()? {
            N::BoolExpr(b) => {
                let args: Vec<Option<bool>> = b.args.iter().map(|a| eval(a, value, column_type, compared)).collect();
                if b.boolop == BoolExprType::AndExpr as i32 {
                    if args.contains(&Some(false)) { Some(false) } else if args.iter().all(|a| *a == Some(true)) { Some(true) } else { None }
                } else if b.boolop == BoolExprType::OrExpr as i32 {
                    if args.contains(&Some(true)) { Some(true) } else if args.iter().all(|a| *a == Some(false)) { Some(false) } else { None }
                } else if b.boolop == BoolExprType::NotExpr as i32 && args.len() == 1 {
                    args[0].map(|a| !a)
                } else {
                    None
                }
            }
            // A non-finite value is not NULL.
            N::NullTest(t) if t.arg.as_deref().and_then(column_type).is_some() => Some(t.nulltesttype == NullTestType::IsNotNull as i32),
            N::AExpr(e) if e.name.len() == 1 => {
                let op = crate::jsonshape::last_string(&e.name)?;
                let (l, r) = (e.lexpr.as_deref()?, e.rexpr.as_deref()?);
                if e.kind == AExprKind::AexprOp as i32 {
                    if let (Some(column), Some((constant, ty))) = (column_type(l), constant(r)) {
                        compared.push((op.clone(), [column, ty]));
                        holds(&op, value, constant)
                    } else if let (Some((constant, ty)), Some(column)) = (constant(l), column_type(r)) {
                        compared.push((op.clone(), [ty, column]));
                        holds(&op, constant, value)
                    } else {
                        None
                    }
                } else if e.kind == AExprKind::AexprOpAny as i32 || e.kind == AExprKind::AexprOpAll as i32 {
                    // `IN (…)` and `NOT IN (…)`, as the server prints them: `= ANY (ARRAY[…])`, `<> ALL (ARRAY[…])`.
                    let column = column_type(l)?;
                    let Some(N::AArrayExpr(array)) = r.node.as_ref() else { return None };
                    let mut each = Vec::new();
                    for element in &array.elements {
                        let (constant, ty) = constant(element)?;
                        compared.push((op.clone(), [column, ty]));
                        each.push(holds(&op, value, constant)?);
                    }
                    Some(if e.kind == AExprKind::AexprOpAny as i32 { each.contains(&true) } else { !each.contains(&false) })
                } else {
                    None
                }
            }
            _ => None,
        }
    }
    let mut compared = Vec::new();
    let mut kept_out = |value| eval(check, value, &column_type, &mut compared) == Some(false);
    let out = NonFinite { nan: kept_out(Value::NaN), infinity: kept_out(Value::Infinity), minus_infinity: kept_out(Value::MinusInfinity) };
    compared.iter().all(|(op, operands)| trust.resolves(Kind::Infix, op, operands).is_some()).then_some(out)
}

/// The bounds, the divisor and the pattern a CHECK, as the server prints it, holds the column
/// `column` to (`VALUE` in a domain's), whose type and base type `types` names: from each conjunct
/// of an AND, each of which restricts, or the one test beside `column IS NULL` under an OR, which only
/// lets NULL through as well. A bound compares the bare column with a number (`age >= 0`), a
/// divisor is `qty % 5 = 0`, and a pattern is `~~`, `~~*`, `~` or `~*` of a string column, whose cast
/// to `text` the server prints, with a string. Anything else in the CHECK says nothing here, and
/// may stand beside these. A pattern needs a `text` or a `varchar` under a deterministic collation:
/// `char(n)` reads its padding back, and a nondeterministic collation matches other than the bytes.
/// Only where each operator resolves to the built-in for the types its operands print with, as
/// [`check_values`] asks of `=`.
pub fn check_facts(text: &str, column: &str, types: (Option<u32>, Option<u32>), deterministic: bool, trust: &Trust) -> Option<CheckFacts> {
    use crate::pgtypes::oid;
    use crate::resolution::{Kind, Operand};
    use syntax::postgres::protobuf::node::Node as N;
    use syntax::postgres::protobuf::{a_const::Val, AExprKind, BoolExprType, Node, NullTestType};
    let parsed = crate::stack::view(&format!("SELECT {text}")).ok()?;
    let Some(N::SelectStmt(select)) = parsed.protobuf.stmts.first()?.stmt.as_deref()?.node.as_ref() else { return None };
    let Some(N::ResTarget(target)) = select.target_list.first()?.node.as_ref() else { return None };
    let check = target.val.as_deref()?;

    // A number type, but for one with a modifier, whose cast rounds (`2.55::numeric(3,1)`).
    fn number_type(cast: &syntax::postgres::protobuf::TypeCast) -> Option<u32> {
        let name = cast.type_name.as_ref()?;
        if !name.typmods.is_empty() {
            return None;
        }
        match crate::infer::scalar_name(name)?.as_str() {
            "numeric" => Some(oid::NUMERIC),
            "float8" => Some(oid::FLOAT8),
            "float4" => Some(oid::FLOAT4),
            "int2" => Some(oid::INT2),
            "int4" => Some(oid::INT4),
            "int8" => Some(oid::INT8),
            _ => None,
        }
    }
    // A number's canonical text: no sign but a minus, no zeros but the ones it needs, and no
    // exponent, which a non-finite value or a literal past a plain decimal leaves out.
    fn canonical(text: &str) -> Option<String> {
        let text = text.trim();
        let (minus, body) = match text.strip_prefix('-') {
            Some(body) => (true, body),
            None => (false, text.strip_prefix('+').unwrap_or(text)),
        };
        let (whole, fraction) = body.split_once('.').unwrap_or((body, ""));
        if whole.is_empty() && fraction.is_empty() || !whole.chars().chain(fraction.chars()).all(|c| c.is_ascii_digit()) {
            return None;
        }
        let whole = whole.trim_start_matches('0');
        let fraction = fraction.trim_end_matches('0');
        let digits = match (whole.is_empty(), fraction.is_empty()) {
            (true, true) => return Some("0".to_string()),
            (false, true) => whole.to_string(),
            (true, false) => format!("0.{fraction}"),
            (false, false) => format!("{whole}.{fraction}"),
        };
        Some(if minus { format!("-{digits}") } else { digits })
    }
    // Whether a float reads back as `text`, which a value of that float prints as.
    fn prints_as_real(text: &str) -> bool {
        text.parse::<f32>().is_ok_and(|f| f.to_string() == text)
    }
    fn prints_as_double(text: &str) -> bool {
        text.parse::<f64>().is_ok_and(|f| f.to_string() == text)
    }
    // Whether a `real` holds `text` exactly, so that widening it to a `double precision` keeps what it
    // prints as: 0.5 does, and 0.1 widens to 0.10000000149011612.
    fn exact_in_real(text: &str) -> bool {
        prints_as_real(text) && text.parse::<f32>().ok().map(f64::from) == text.parse::<f64>().ok()
    }
    // A number and its type, through the casts between number types the server prints
    // (`'1000000000'::numeric::double precision`) where each keeps the value it is given: the
    // outermost cast's type, or a bare literal's own. A cast to a whole number rounds a fraction, a
    // cast to a float rounds what it cannot print, and a float's cast to `numeric` drops digits.
    fn number(node: &Node) -> Option<(String, Operand)> {
        fn text(node: &Node) -> Option<String> {
            match node.node.as_ref()? {
                N::TypeCast(t) => {
                    let inner = t.arg.as_deref()?;
                    let value = text(inner)?;
                    let from = match inner.node.as_ref() {
                        Some(N::TypeCast(i)) => number_type(i),
                        _ => None,
                    };
                    let kept = match number_type(t)? {
                        oid::INT2 | oid::INT4 | oid::INT8 => !value.contains('.'),
                        oid::FLOAT4 => prints_as_real(&value),
                        oid::FLOAT8 if from == Some(oid::FLOAT4) => exact_in_real(&value),
                        oid::FLOAT8 => prints_as_double(&value),
                        _ => !matches!(from, Some(oid::FLOAT4 | oid::FLOAT8)),
                    };
                    kept.then_some(value)
                }
                N::AConst(c) => match c.val.as_ref()? {
                    Val::Ival(i) => Some(i.ival.to_string()),
                    Val::Fval(f) => canonical(&f.fval),
                    Val::Sval(s) => canonical(&s.sval),
                    _ => None,
                },
                _ => None,
            }
        }
        let value = text(node)?;
        let ty = match node.node.as_ref()? {
            N::TypeCast(t) => Operand::Is(number_type(t)?),
            N::AConst(c) => match c.val.as_ref()? {
                Val::Ival(_) => Operand::Is(oid::INT4),
                Val::Fval(_) => Operand::Is(oid::NUMERIC),
                _ => Operand::Unknown,
            },
            _ => return None,
        };
        Some((value, ty))
    }
    // The bare column, of its type, which a domain's CHECK reads as `VALUE` of the base type.
    let bare = |node: &Node| -> Option<Operand> {
        let Some(N::ColumnRef(c)) = node.node.as_ref() else { return None };
        let [f] = c.fields.as_slice() else { return None };
        let Some(N::String(s)) = f.node.as_ref() else { return None };
        match types {
            (Some(_), Some(base)) if s.sval == "value" && column != "value" => Some(Operand::Is(base)),
            (Some(declared), Some(base)) if s.sval == column => Some(if declared == base { Operand::Is(base) } else { Operand::Opaque }),
            _ if s.sval == column => Some(Operand::Opaque),
            _ => None,
        }
    };
    // The column as text, for a pattern: bare, or under the server's own cast of a `varchar`.
    let string_column = |node: &Node| -> Option<Operand> {
        let string = |t: Option<u32>| matches!(t, Some(oid::TEXT | oid::VARCHAR));
        if !string(types.1) {
            return None;
        }
        match node.node.as_ref()? {
            N::TypeCast(t) if crate::infer::scalar_name(t.type_name.as_ref()?).as_deref() == Some("text") => bare(t.arg.as_deref()?).map(|_| Operand::Is(oid::TEXT)),
            _ => bare(node),
        }
    };
    // A string constant and its type, a bare string's being the other operand's.
    fn string_constant(node: &Node) -> Option<(String, Operand)> {
        match node.node.as_ref()? {
            N::TypeCast(t) if crate::infer::scalar_name(t.type_name.as_ref()?).as_deref() == Some("text") => Some((string_constant(t.arg.as_deref()?)?.0, Operand::Is(oid::TEXT))),
            N::AConst(c) => match c.val.as_ref()? {
                Val::Sval(s) => Some((s.sval.clone(), Operand::Unknown)),
                _ => None,
            },
            _ => None,
        }
    }
    // `uuid_extract_version` of the bare column, a `uuid`, and the type of the column it reads.
    let version_of = |node: &Node| -> Option<Operand> {
        let N::FuncCall(f) = node.node.as_ref()? else { return None };
        let [arg] = f.args.as_slice() else { return None };
        let plain = !f.agg_star && !f.func_variadic && f.over.is_none() && f.agg_order.is_empty() && f.agg_filter.is_none();
        (plain && types.1 == Some(oid::UUID) && crate::infer::builtin_name(&f.funcname).as_deref() == Some("uuid_extract_version")).then_some(())?;
        bare(arg)
    };
    type Compared = Vec<(String, [Operand; 2])>;
    let mut out = CheckFacts::default();
    let mut compared: Compared = Vec::new();
    // The operand types of each `uuid_extract_version` the facts rest on.
    let mut called: Vec<Operand> = Vec::new();
    let mut read = |node: &Node| -> Option<()> {
        // `uuid_extract_version(id) IS NOT NULL`, which keeps out every UUID of a variant other
        // than RFC 9562's, whose version the function leaves NULL.
        if let N::NullTest(t) = node.node.as_ref()? {
            if t.nulltesttype != NullTestType::IsNotNull as i32 {
                return None;
            }
            called.push(version_of(t.arg.as_deref()?)?);
            out = std::mem::take(&mut out).and(CheckFacts { version_not_null: true, ..CheckFacts::default() });
            return Some(());
        }
        let N::AExpr(e) = node.node.as_ref()? else { return None };
        if e.kind != AExprKind::AexprOp as i32 || e.name.len() != 1 {
            return None;
        }
        let op = crate::jsonshape::last_string(&e.name)?;
        let (l, r) = (e.lexpr.as_deref()?, e.rexpr.as_deref()?);
        match op.as_str() {
            "<" | "<=" | ">" | ">=" => {
                // A constant on the left reads as the mirrored comparison of the column.
                let exclusive = !op.ends_with('=');
                let (value, above, constant_ty) = if let (Some(ty), Some((value, constant_ty))) = (bare(l), number(r)) {
                    compared.push((op.clone(), [ty, constant_ty]));
                    (value, op.starts_with('>'), constant_ty)
                } else if let (Some((value, constant_ty)), Some(ty)) = (number(l), bare(r)) {
                    compared.push((op.clone(), [constant_ty, ty]));
                    (value, op.starts_with('<'), constant_ty)
                } else {
                    return None;
                };
                // A `real` and a `double precision` compare widened, so a `real` that prints as the
                // constant can pass on the wrong side of it (`real` 0.1 is above `0.1::float8`).
                let widened = matches!((types.1, constant_ty), (Some(oid::FLOAT4), Operand::Is(oid::FLOAT8)) | (Some(oid::FLOAT8), Operand::Is(oid::FLOAT4)));
                if widened && !exact_in_real(&value) {
                    return None;
                }
                let one = CheckFacts { min: above.then(|| (value.clone(), exclusive)), max: (!above).then(|| (value.clone(), exclusive)), ..CheckFacts::default() };
                out = std::mem::take(&mut out).and(one);
            }
            // `uuid_extract_version(id) = 7`, a version from 1 to 8, the function's `smallint` compared
            // with the constant's type.
            "=" if version_of(l).is_some() || version_of(r).is_some() => {
                let (column, value, operands) = match (version_of(l), version_of(r)) {
                    (Some(column), _) => {
                        let (value, ty) = number(r)?;
                        (column, value, [Operand::Is(oid::INT2), ty])
                    }
                    (None, Some(column)) => {
                        let (value, ty) = number(l)?;
                        (column, value, [ty, Operand::Is(oid::INT2)])
                    }
                    (None, None) => return None,
                };
                let version = value.parse::<u8>().ok().filter(|v| (1..=8).contains(v))?;
                compared.push((op.clone(), operands));
                called.push(column);
                out = std::mem::take(&mut out).and(CheckFacts { version: Some(version), ..CheckFacts::default() });
            }
            "=" => {
                let (left, zero) = if number(r).is_some_and(|(v, _)| v == "0") { (l, r) } else if number(l).is_some_and(|(v, _)| v == "0") { (r, l) } else { return None };
                let N::AExpr(modulo) = left.node.as_ref()? else { return None };
                if modulo.kind != AExprKind::AexprOp as i32 || crate::jsonshape::last_string(&modulo.name)?.as_str() != "%" {
                    return None;
                }
                let ty = bare(modulo.lexpr.as_deref()?)?;
                let (divisor, divisor_ty) = number(modulo.rexpr.as_deref()?)?;
                let (_, zero_ty) = number(zero)?;
                compared.push(("%".to_string(), [ty, divisor_ty]));
                compared.push(("=".to_string(), [divisor_ty, zero_ty]));
                // A value is a multiple of a divisor and of its negation; every value is one of 1.
                let divisor = divisor.trim_start_matches('-').to_string();
                if divisor != "0" && divisor != "1" {
                    out = std::mem::take(&mut out).and(CheckFacts { multiple_of: Some(divisor), ..CheckFacts::default() });
                }
            }
            // A LIKE, as the ECMAScript regex of the same values (its escape the default backslash),
            // and a case-sensitive regular expression, where an ECMAScript expression matches
            // exactly the values it finds a match in ([`reylo_engine_core::pattern::from_postgres_regex`]).
            // An ILIKE and a case-insensitive expression are tested too, and say nothing: case
            // folding depends on collation and locale.
            "~~" | "~~*" | "~" | "~*" if deterministic => {
                let ty = string_column(l)?;
                let (source, constant_ty) = string_constant(r)?;
                compared.push((op.clone(), [ty, constant_ty]));
                let pattern = match op.as_str() {
                    "~~" => reylo_engine_core::pattern::from_like(&source, Some('\\')),
                    "~" => reylo_engine_core::pattern::from_postgres_regex(&source),
                    _ => None,
                };
                if let Some(pattern) = pattern {
                    out = std::mem::take(&mut out).and(CheckFacts { pattern: Some(pattern), ..CheckFacts::default() });
                }
            }
            _ => return None,
        }
        Some(())
    };
    // The tests every row meets: each conjunct, and the one test beside `column IS NULL` under an OR.
    fn tests<'n>(node: &'n Node, bare: &dyn Fn(&Node) -> Option<Operand>, each: &mut Vec<&'n Node>) {
        match node.node.as_ref() {
            Some(N::BoolExpr(b)) if b.boolop == BoolExprType::AndExpr as i32 => b.args.iter().for_each(|a| tests(a, bare, each)),
            Some(N::BoolExpr(b)) if b.boolop == BoolExprType::OrExpr as i32 => {
                let is_null = |a: &Node| matches!(a.node.as_ref(), Some(N::NullTest(t)) if t.nulltesttype == NullTestType::IsNull as i32 && t.arg.as_deref().and_then(bare).is_some());
                if let [a, b] = b.args.as_slice() {
                    if is_null(a) {
                        tests(b, bare, each);
                    } else if is_null(b) {
                        tests(a, bare, each);
                    }
                }
            }
            Some(_) => each.push(node),
            None => {}
        }
    }
    let mut each = Vec::new();
    tests(check, &bare, &mut each);
    for node in each {
        read(node);
    }
    let resolved = compared.iter().all(|(op, operands)| trust.resolves(Kind::Infix, op, operands).is_some());
    (resolved && called.iter().all(|column| trust.resolves(Kind::Function, "uuid_extract_version", std::slice::from_ref(column)).is_some())).then_some(out)
}

/// A described column's type, a built array of arrays at its depth ([`infer::Nesting`]) under the
/// result's name: its levels of rows over the innermost arrays, each of which collects arrays of
/// the element type, each flat as a column's array is, or else holds the result's elements and no
/// arrays. Either way the elements are as `nullable_items` says ([`with_items`]). Each level is non-null, and of the depth
/// it shows. The column's type modifier is its elements', which the arrays it collects share,
/// since Postgres reports one only where every element has it.
pub fn nest(col: &DescribedColumn, registry: &crate::pgtypes::TypeRegistry) -> Type {
    let level = |element: Type| crate::types::ArrayType::of(crate::types::Slot::non_null(element));
    let Type { kind, label, comment, title, ext } = registry.render_typmod(col.type_oid, col.typmod);
    let named = |kind| Type { kind, label: label.clone(), comment: comment.clone(), title: title.clone(), ext: ext.clone() };
    match (col.nested, kind) {
        (Some(infer::Nesting { rows, element }), TyKind::Array(array)) => {
            // The arrays the innermost ones collect are of the type the statement reads them as
            // (a domain's kept), where their elements are of the type the server described:
            // `array_append` of an `int4[]` and a `bigint` is an `int8[]`.
            let base = |oid: u32| registry.get(registry.resolve_domain(oid)).and_then(|t| t.elem);
            let element = element.map(|oid| if base(oid) == base(col.type_oid) { oid } else { col.type_oid });
            let mut inner = match element {
                Some(oid) => named(TyKind::Array(level(with_items(registry.render_typmod(oid, col.typmod), col.nullable_items)))),
                None => with_items(named(TyKind::Array(array)), col.nullable_items),
            };
            for _ in 0..rows {
                inner = named(TyKind::Array(level(inner)));
            }
            inner
        }
        (_, kind) => named(kind),
    }
}

/// `ty` with what the statement says of its elements, when it is an array.
pub fn with_items(mut ty: Type, nullable_items: Option<bool>) -> Type {
    if let (TyKind::Array(a), Some(nullable)) = (&mut ty.kind, nullable_items) {
        a.element.nullable = nullable;
    }
    ty
}

/// `ty` as a set where `distinct` says its elements are a `DISTINCT` aggregate's (`array_agg(DISTINCT
/// x)`, `jsonb_agg(DISTINCT x)`), when it is an array: the aggregate keeps one of each set of
/// elements its argument's equality finds equal, NULL among them. The database's own equality is
/// what `distinct` states (the format's rule 3), whatever a reader's equality finds of the values
/// it writes, so two elements a document or a driver writes alike stay two.
pub fn with_distinct(mut ty: Type, distinct: bool) -> Type {
    if let TyKind::Array(a) = &mut ty.kind {
        a.distinct |= distinct;
    }
    ty
}

/// Whether a strict test that reduced an outer join holds of NULL nowhere: every cast it rests on
/// keeps its argument's nullability, and every operator and function is the built-in one, or
/// resolves to it for its operands' types, the test's column of the type `column` reads. A user's
/// operator may be true of NULL, so a test that rests on one does not prove the joined row exists.
/// The caller knows its `q.f` is a column ([`analyze::Witness`]).
fn witness_holds(witness: &analyze::Witness, column: crate::resolution::Operand, trust: &Trust) -> bool {
    use crate::resolution::Operand;
    // Under `transform_null_equals`, `x = NULL` is `x IS NULL`, which holds of NULL.
    if trust.null_equals && witness.calls.iter().any(infer::StrictCall::null_equality) {
        return false;
    }
    witness.calls.iter().filter(|call| trust.call_checked(call)).all(|call| {
        let operands: Vec<Operand> = call
            .args
            .iter()
            .map(|a| match a.node.as_ref() {
                Some(NodeEnum::ColumnRef(c)) if bare_fields(c).as_ref() == Some(&witness.column) => column,
                _ => infer::fixed_operand(a, trust).unwrap_or(Operand::Opaque),
            })
            .collect();
        trust.resolves(call.kind, &call.name, &operands).is_some()
    })
}

/// Where a witness's `q.f` is a column of the item `q` for certain
/// ([`crate::levels::Level::has_column`]), the type its test reads it as: the catalog's for a
/// table's column (`rows`, those of [`cardinality::COLUMNS_QUERY`]), and a domain's or any other
/// item's of no type the build vouches for. `None` where it may be the call `f(q)`.
fn witness_column(level: Option<&crate::levels::Level>, rows: &[Vec<Value>], witness: &analyze::Witness) -> Option<crate::resolution::Operand> {
    use crate::resolution::Operand;
    let [q, f] = witness.column.as_slice() else { return None };
    let level = level.filter(|level| level.has_column(q, f))?;
    let typed = || -> Option<Operand> {
        let (relation, at) = level.source_of(&[q.as_str()], f)?;
        let row = rows.iter().find(|r| r.first().and_then(as_str) == Some(relation))?;
        let types = |column: usize| row.get(column)?.as_array()?.get(at).and_then(as_u32);
        match (types(2), types(5)) {
            (Some(base), Some(declared)) if base == declared => Some(Operand::Is(base)),
            _ => None,
        }
    };
    Some(typed().unwrap_or(Operand::Opaque))
}

/// Whether a witness proves the joined row exists: its `q.f` reads a column of `q`'s row, of the
/// type `column` gives it, or is no call, since no function goes by `f` (`called` holds the names
/// some function goes by), and its test holds of NULL nowhere ([`witness_holds`]).
fn witness_reads(witness: &analyze::Witness, column: Option<crate::resolution::Operand>, called: &HashSet<String>, trust: &Trust) -> bool {
    match column {
        Some(read) => witness_holds(witness, read, trust),
        None => !called.contains(witness.field()) && witness_holds(witness, crate::resolution::Operand::Opaque, trust),
    }
}

/// A column reference's names, where each is a plain name.
fn bare_fields(c: &syntax::postgres::protobuf::ColumnRef) -> Option<Vec<String>> {
    c.fields.iter().map(|f| match f.node.as_ref() {
        Some(NodeEnum::String(s)) => Some(s.sval.clone()),
        _ => None,
    }).collect()
}

/// The relations a statement reads or writes, as the parse names them, sorted. The parser's walk
/// collects them through a hash set, so each parse lists them in another order; a query that
/// carried that order would be a new need every round, and the replay would settle only when two
/// rounds happened to agree.
fn relations_of(parsed: Option<&Parsed>) -> Vec<String> {
    let Some(parsed) = parsed else { return Vec::new() };
    sorted(parsed.read_set.iter().chain(&parsed.write_set).cloned().collect())
}

fn sorted(mut names: Vec<String>) -> Vec<String> {
    names.sort_unstable();
    names.dedup();
    names
}

/// The keys, column types, domains and collations of another catalog's relations, and what it
/// knows of functions, added to `into`: those of the tables a view reads and the functions it
/// calls.
fn merge_keys(into: &mut Facts, from: Facts) {
    into.columns.merge(from.columns);
    for (rel, keys) in from.unique_keys {
        into.unique_keys.entry(rel).or_insert(keys);
    }
    for (rel, keys) in from.partial_keys {
        into.partial_keys.entry(rel).or_insert(keys);
    }
    for (rel, keys) in from.nulls_not_distinct {
        into.nulls_not_distinct.entry(rel).or_insert(keys);
    }
    for (rel, checks) in from.checks {
        into.checks.entry(rel).or_insert(checks);
    }
    for (rel, types) in from.column_types {
        into.column_types.entry(rel).or_insert(types);
    }
    for (rel, columns) in from.nondeterministic {
        into.nondeterministic.entry(rel).or_insert(columns);
    }
    // Which columns are of a domain, and each column's declared type, say which `=` a comparison
    // with a key column of a table the view reads resolves to, as with the statement's own tables.
    for (rel, columns) in from.domains {
        into.domains.entry(rel).or_insert(columns);
    }
    into.domain_bases.extend(from.domain_bases);
    for (rel, types) in from.declared_types {
        into.declared_types.entry(rel).or_insert(types);
    }
    into.single_row.extend(from.single_row);
    into.functions.extend(from.functions);
    into.set_returning.extend(from.set_returning);
    into.volatile.extend(from.volatile);
    into.labelled.extend(from.labelled);
}

fn build_catalog(operators: &Operators, rows: CatalogRows) -> Facts {
    let mut catalog = Facts { set_returning_operators: operators.set_returning.clone(), set_returning_attributes: operators.attributes.clone().unwrap_or_default(), acting_attributes: operators.acting_attributes.clone(), mutable_operators: operators.mutable.clone(), columns: Columns::from_rows(&rows.columns), ..Facts::default() };
    for row in rows.columns {
        if let (Some(rel), Some(cols)) = (row.first().and_then(as_str), row.get(1).and_then(as_strings)) {
            let types: Vec<Option<u32>> = row.get(2).and_then(Value::as_array).map(|a| a.iter().map(as_u32).collect()).unwrap_or_default();
            // A host that answers without the fourth column reports no collation: every column
            // is then taken as one whose equality is not identity.
            let deterministic: Vec<bool> = row.get(3).and_then(Value::as_array).map(|a| a.iter().map(|v| as_bool(v).unwrap_or(false)).collect()).unwrap_or_default();
            // A host that answers without the fifth column reports no sequence.
            if row.get(4).and_then(as_bool).unwrap_or(false) {
                catalog.single_row.insert(rel.to_string());
            }
            if types.len() == cols.len() {
                for (i, col) in cols.iter().enumerate() {
                    if !deterministic.get(i).copied().unwrap_or(false) {
                        catalog.nondeterministic.entry(rel.to_string()).or_default().insert(col.clone());
                    }
                }
                // A host that answers without the sixth column reports no domain: every column
                // whose type is one a domain may have is then taken as one of a domain.
                let declared: Option<Vec<Option<u32>>> = row.get(5).and_then(Value::as_array).map(|a| a.iter().map(as_u32).collect());
                for (i, ty) in types.iter().enumerate() {
                    let domain = match &declared {
                        Some(declared) => declared.get(i).copied().flatten() != *ty,
                        None => true,
                    };
                    if let (true, Some(ty)) = (domain, ty) {
                        catalog.domains.entry(rel.to_string()).or_default().insert(cols[i].clone());
                        catalog.domain_bases.insert(*ty);
                    }
                    if let Some(declared) = declared.as_ref().and_then(|d| d.get(i).copied().flatten()) {
                        catalog.declared_types.entry(rel.to_string()).or_default().insert(cols[i].clone(), declared);
                    }
                }
                let known = catalog.column_types.entry(rel.to_string()).or_default();
                for (col, ty) in cols.into_iter().zip(types) {
                    if let Some(ty) = ty {
                        known.insert(col, ty);
                    }
                }
            }
        }
    }
    for row in rows.keys {
        if let (Some(rel), Some(parts)) = (row.first().and_then(as_str), row.get(1).and_then(as_strings)) {
            // A part with a type is an expression, which goes by its text behind the mark no
            // column's name holds; a host that reports no types reports no expression.
            let types: Vec<Option<u32>> = row.get(2).and_then(Value::as_array).map(|a| a.iter().map(as_u32).collect()).unwrap_or_default();
            let parts: Vec<String> = parts.into_iter().enumerate().map(|(k, part)| match types.get(k).copied().flatten() {
                Some(_) => format!("{}{part}", cardinality::EXPRESSION),
                None => part,
            }).collect();
            // SQL/JSON's RETURNING (`JSON_VALUE(doc, '$.e' RETURNING ci_text)`) converts to its type
            // with no dependency of the index on it, at any depth, so the catalog cannot say which
            // collation the part compares under: an expression part with a collation that holds
            // one is no key. A host that does not say which parts have one takes each to. A cast
            // of a column to a domain under a nondeterministic one counts in the one shape whose
            // statement must spell it node for node.
            let known: Vec<u32> = row.get(4).and_then(Value::as_array).map(|a| a.iter().map(|k| as_u32(k).unwrap_or(1)).collect()).unwrap_or_default();
            let no_key = |k: usize, part: &String| match (cardinality::expression(part), known.get(k)) {
                (None, _) | (_, Some(0)) => false,
                (Some(text), Some(2)) => !cardinality::cast_column(text),
                (Some(text), _) => returns_sql_json(text),
            };
            if parts.iter().enumerate().any(|(k, part)| no_key(k, part)) {
                continue;
            }
            // A cast to a domain compares under its nondeterministic collation: equal values of it
            // may differ, and a value beside it is compared under that collation too.
            for (part, _) in parts.iter().zip(&known).filter(|(_, known)| **known == 2) {
                catalog.nondeterministic.entry(rel.to_string()).or_default().insert(part.clone());
            }
            // An expression part's type goes under the part's own name, beside the relation's
            // columns, for the comparison with it.
            if let Some(columns) = catalog.column_types.get_mut(rel) {
                for (part, ty) in parts.iter().zip(&types) {
                    if let (Some(_), Some(ty)) = (cardinality::expression(part), ty) {
                        columns.insert(part.clone(), *ty);
                    }
                }
            }
            // Each column part's CHECKs on it alone, as a JSON array of their texts.
            let checks = row.get(6).and_then(Value::as_array).into_iter().flatten().map(|c| c.as_str().and_then(|c| serde_json::from_str::<Vec<String>>(c).ok()).unwrap_or_default());
            for (part, checks) in parts.iter().zip(checks).filter(|(part, checks)| cardinality::expression(part).is_none() && !checks.is_empty()) {
                catalog.checks.entry(rel.to_string()).or_default().entry(part.clone()).or_insert(checks);
            }
            if row.get(5).and_then(Value::as_bool).unwrap_or(false) {
                catalog.nulls_not_distinct.entry(rel.to_string()).or_default().push((parts.clone(), row.get(3).and_then(as_str).map(String::from)));
            }
            match row.get(3).and_then(as_str) {
                Some(predicate) => catalog.partial_keys.entry(rel.to_string()).or_default().push((parts, predicate.to_string())),
                None => catalog.unique_keys.entry(rel.to_string()).or_default().push(parts),
            }
        }
    }
    for row in rows.triggers {
        if let (Some(rel), Some(events)) = (row.first().and_then(as_str), row.get(1).and_then(as_u32)) {
            let fired: Vec<u32> = row.get(3).and_then(Value::as_array).into_iter().flatten().filter_map(as_u32).collect();
            let bodies = row.get(4).and_then(as_strings).unwrap_or_default();
            let every = fired.iter().fold(events, |events, fires| events | fires);
            if every != 0 {
                catalog.row_triggers.insert(rel.to_string(), every as i32);
            }
            let events = fired.iter().zip(&bodies).filter(|(fires, body)| !cardinality::keeps_the_row(body, **fires as i32)).fold(events, |events, (fires, _)| events | fires);
            if events != 0 {
                catalog.skipping_triggers.insert(rel.to_string(), events as i32);
            }
            // A host that answers without the third column reports no rules: every write is then
            // taken as one a rule may rewrite.
            let rewritten = row.get(2).map_or(Some(28), as_u32).unwrap_or(0);
            if rewritten != 0 {
                catalog.rewritten.insert(rel.to_string(), rewritten as i32);
            }
        }
    }
    for row in rows.functions {
        if let (Some(name), Some(retset)) = (row.first().and_then(as_str), row.get(1).and_then(as_bool)) {
            if retset {
                catalog.set_returning.insert(name.to_string());
            }
            // A host that answers without the third column reports no volatility: every call is
            // then taken as volatile, which refuses a key pinned to any call.
            if row.get(2).and_then(as_bool).unwrap_or(true) {
                catalog.volatile.insert(name.to_string());
            }
            // A host that answers without the fourth column reports no `language sql` function:
            // every function is then taken at its label.
            if row.get(3).and_then(as_bool).unwrap_or(false) {
                catalog.labelled.insert(name.to_string());
            }
            // A host that answers without the fifth column reports no function's origin: every
            // function is then taken as a user's, whose value may turn on its rows' order.
            if row.get(4).and_then(as_bool).unwrap_or(true) {
                catalog.user_functions.insert(name.to_string());
            }
            // Without the sixth column, every function is taken as not immutable.
            if row.get(5).and_then(as_bool).unwrap_or(true) || catalog.volatile.contains(name) {
                catalog.mutable.insert(name.to_string());
            }
            catalog.functions.insert(name.to_string());
        }
    }
    catalog
}

/// What a FROM item's name reads, for a column read as `name.column` and a `*` over it.
#[derive(Debug, Clone)]
enum Reading {
    /// A reading of the table of this name, and whether an outer join nulls it; `key` is the name
    /// the statement gives it, which the catalog's column names go by ([`analyze::relation_name`]),
    /// and `renamed` the alias's column list, which renames its first columns.
    Table { table: String, nulled: bool, key: String, renamed: Vec<String> },
    /// A subquery's columns in order, each by the name it goes by, where the text says it, and the
    /// table reading it is, where it is a bare column of a table its own FROM reads ([`query_columns`]).
    Query(Vec<(Option<String>, Option<(String, bool)>)>),
}

/// One result column: the name it goes by, where the text says it for certain ([`jsonshape::certain_name`]), and the table reading it is.
type ColumnReading = (Option<String>, Option<(String, bool)>);

/// What the catalog says of a table by the name a statement gives it ([`analyze::relation_name`]),
/// schema and all: how many columns it has, and their names in order.
struct Tables<'a> {
    width: &'a dyn Fn(&str) -> Option<usize>,
    names: &'a dyn Fn(&str) -> Option<Vec<String>>,
}

/// For each result column that the top SELECT's target list, or a write's RETURNING list, writes
/// as `alias.column`, or that `alias.*` or a bare `*` expands to, where the alias is a table of the
/// top FROM (a write's target among them, and its old and new rows by their names, nulled where
/// the statement may not have the row), or a derived table or a LATERAL subquery whose column of
/// that name is such a column of its own FROM, as deep as they nest ([`query_columns`]): that
/// table's name, and whether an outer join on the way to it nulls the reading (a WHERE that rules
/// the NULLs out is not read, which leaves the column nullable). The way crosses no set operation
/// and no grouping set, so the describe's provenance is that reading's column.
/// `tables` says how many columns a table has, which `alias.*` expands to, and their names; a bare
/// `*` is every FROM item's in turn, as Postgres expands it. Nothing where a star of an item it
/// does not answer for hides which target is which column, or the targets are not the columns.
fn aliased_columns(sql: &str, count: usize, tables: &Tables) -> Vec<Option<(String, bool)>> {
    let Ok(parsed) = crate::stack::view(sql) else { return Vec::new() };
    let Some(top) = parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|n| n.node.as_ref()) else { return Vec::new() };
    let Some((targets, from, with)) = jsonshape::top_context(top) else { return Vec::new() };
    // A RETURNING list's old and new rows are the target's, read by its name.
    let rows = Rows::of(top);
    let mut targets_read = Vec::with_capacity(targets.len());
    for target in targets {
        let Some(NodeEnum::ResTarget(rt)) = target.node.as_ref() else { return Vec::new() };
        let (val, missing) = match (&rows, rt.val.as_deref()) {
            (Some(rows), Some(val)) => rows.returned(val),
            (_, val) => (val.cloned().unwrap_or_default(), false),
        };
        targets_read.push((val, jsonshape::certain_name(rt), missing));
    }
    let ctes = cte_names(&[], with);
    let (mut readings, mut order) = (HashMap::new(), Vec::new());
    for item in &from {
        from_readings(item, false, &ctes, tables, &mut readings, &mut order);
    }
    // A MERGE's RETURNING expands its source and its target in an order of its own.
    if matches!(top, NodeEnum::MergeStmt(_)) {
        order.push(None);
    }
    let Some(out) = target_readings(&targets_read, &from, &readings, &order, tables, false) else { return Vec::new() };
    if out.len() != count {
        return Vec::new();
    }
    out.into_iter().map(|(_, reading)| reading).collect()
}

/// The names of the WITH queries in scope inside a query with this WITH clause, beside those of
/// the queries around it.
fn cte_names(around: &[String], with: Option<&syntax::postgres::protobuf::WithClause>) -> Vec<String> {
    let mut names = around.to_vec();
    names.extend(with.iter().flat_map(|w| w.ctes.iter()).filter_map(|c| match c.node.as_ref() {
        Some(NodeEnum::CommonTableExpr(c)) => Some(c.ctename.clone()),
        _ => None,
    }));
    names
}

/// What each name of a FROM item reads, into `out`; `order` gets each item's reading in the order a
/// bare `*` expands them, `None` for one it does not count: a reading of no table, of a table named
/// with its schema, a function, a subquery [`query_columns`] does not follow, or a join that merges
/// its sides' columns or hides them behind an alias.
fn from_readings(node: &syntax::postgres::protobuf::Node, nulled: bool, ctes: &[String], tables: &Tables, out: &mut HashMap<String, Option<Reading>>, order: &mut Vec<Option<Reading>>) {
    use syntax::postgres::protobuf::JoinType;
    match node.node.as_ref() {
        Some(NodeEnum::RangeVar(rv)) => {
            let alias = rv.alias.as_ref().map_or(rv.relname.clone(), |a| a.aliasname.clone());
            let renamed = rv.alias.iter().flat_map(|a| a.colnames.iter()).map(|n| jsonshape::last_string(std::slice::from_ref(n)).unwrap_or_default()).collect();
            let table = (!(rv.schemaname.is_empty() && ctes.contains(&rv.relname))).then(|| Reading::Table { table: rv.relname.clone(), nulled, key: analyze::relation_name(&rv.schemaname, &rv.relname), renamed });
            order.push(table.clone());
            out.insert(alias, table);
        }
        Some(NodeEnum::JoinExpr(j)) => {
            if j.is_natural || !j.using_clause.is_empty() || j.alias.is_some() {
                order.push(None);
            }
            // A join with an alias of its own hides the names inside it.
            if j.alias.is_some() {
                return;
            }
            let (left, right) = match j.jointype {
                t if t == JoinType::JoinLeft as i32 => (nulled, true),
                t if t == JoinType::JoinRight as i32 => (true, nulled),
                t if t == JoinType::JoinFull as i32 => (true, true),
                _ => (nulled, nulled),
            };
            for (side, nulled) in [(j.larg.as_deref(), left), (j.rarg.as_deref(), right)] {
                if let Some(side) = side {
                    from_readings(side, nulled, ctes, tables, out, order);
                }
            }
        }
        Some(NodeEnum::RangeSubselect(r)) => {
            let reading = r.subquery.as_deref().and_then(jsonshape::as_select).and_then(|s| query_columns(s, ctes, tables)).map(|mut columns| {
                // `(…) c (a, b)` renames the first columns.
                for (column, name) in columns.iter_mut().zip(r.alias.iter().flat_map(|a| a.colnames.iter())) {
                    column.0 = jsonshape::last_string(std::slice::from_ref(name));
                }
                Reading::Query(columns.into_iter().map(|(name, reading)| (name, reading.map(|(table, n)| (table, n || nulled)))).collect())
            });
            order.push(reading.clone());
            if let Some(a) = &r.alias {
                out.insert(a.aliasname.clone(), reading);
            }
        }
        Some(NodeEnum::RangeFunction(f)) => {
            order.push(None);
            if let Some(a) = &f.alias {
                out.insert(a.aliasname.clone(), None);
            }
        }
        _ => order.push(None),
    }
}

/// A subquery's columns, a derived table's or a LATERAL one's, as [`target_readings`] reads them
/// over its own FROM. `None` for a set operation, whose provenance is its leftmost arm's, a
/// `VALUES` list, and grouping sets, which null a key in the rows of a set that leaves it out.
fn query_columns(select: &syntax::postgres::protobuf::SelectStmt, ctes: &[String], tables: &Tables) -> Option<Vec<ColumnReading>> {
    use syntax::postgres::protobuf::SetOperation;
    if (select.op != SetOperation::SetopNone as i32 && select.op != 0) || !select.values_lists.is_empty() || jsonshape::has_grouping_sets(select) {
        return None;
    }
    let ctes = cte_names(ctes, select.with_clause.as_ref());
    let (mut readings, mut order) = (HashMap::new(), Vec::new());
    for item in &select.from_clause {
        from_readings(item, false, &ctes, tables, &mut readings, &mut order);
    }
    let targets: Vec<(syntax::postgres::protobuf::Node, Option<String>, bool)> = select
        .target_list
        .iter()
        .map(|t| match t.node.as_ref() {
            Some(NodeEnum::ResTarget(rt)) => Some((rt.val.as_deref().cloned().unwrap_or_default(), jsonshape::certain_name(rt), false)),
            _ => None,
        })
        .collect::<Option<_>>()?;
    target_readings(&targets, &select.from_clause, &readings, &order, tables, true)
}

/// Each result column of a select list over a FROM whose names read `readings`: its name, where the
/// text says it, and the table reading it is, nulled where `missing` says the row may not be there.
/// `None` where a `*` hides which target is which column. In a `nested` query a bare name is a
/// column of a query around it where its own FROM has none of the name, so it is followed only to
/// a table the catalog says has the column, under its own names.
fn target_readings(targets: &[(syntax::postgres::protobuf::Node, Option<String>, bool)], from: &[syntax::postgres::protobuf::Node], readings: &HashMap<String, Option<Reading>>, order: &[Option<Reading>], tables: &Tables, nested: bool) -> Option<Vec<ColumnReading>> {
    use syntax::postgres::protobuf::Node;
    // A table reading's columns' names as the statement sees them: the catalog's, the first ones
    // renamed by the alias's column list. `None` where the catalog's do not answer for the table.
    let visible = |key: &str, renamed: &[String]| -> Option<Vec<String>> {
        let mut names = (tables.names)(key).filter(|names| Some(names.len()) == (tables.width)(key))?;
        for (name, new) in names.iter_mut().zip(renamed) {
            name.clone_from(new);
        }
        Some(names)
    };
    // A reading's columns, as a `*` over it expands them.
    let expand = |reading: &Reading, missing: bool| -> Option<Vec<ColumnReading>> {
        Some(match reading {
            Reading::Table { table, nulled, key, renamed } => {
                let width = (tables.width)(key)?;
                let names: Vec<Option<String>> = match visible(key, renamed) {
                    Some(names) => names.into_iter().map(Some).collect(),
                    None => vec![None; width],
                };
                names.into_iter().map(|name| (name, Some((table.clone(), *nulled || missing)))).collect()
            }
            Reading::Query(columns) => columns.iter().map(|(name, r)| (name.clone(), r.clone().map(|(table, nulled)| (table, nulled || missing)))).collect(),
        })
    };
    // The column of this name of a reading: a subquery's one column of the name, where the
    // statement reads it (two would be ambiguous, so the one the text names is it).
    let column = |reading: &Reading, name: &str| -> Option<(String, bool)> {
        match reading {
            Reading::Table { table, nulled, .. } => Some((table.clone(), *nulled)),
            Reading::Query(columns) => {
                let mut named = columns.iter().filter(|(n, _)| n.as_deref() == Some(name));
                match (named.next(), named.next()) {
                    (Some((_, reading)), None) => reading.clone(),
                    _ => None,
                }
            }
        }
    };
    let mut out = Vec::with_capacity(targets.len());
    for (val, name, missing) in targets {
        // `(x).*` is as many columns as `x` has fields, which nothing here counts.
        if matches!(val.node.as_ref(), Some(NodeEnum::AIndirection(i)) if i.indirection.iter().any(|n| matches!(n.node, Some(NodeEnum::AStar(_))))) {
            return None;
        }
        let bare_star = jsonshape::is_star(val) && matches!(val.node.as_ref(), Some(NodeEnum::ColumnRef(c)) if c.fields.len() == 1);
        if bare_star {
            // A bare `*` is every FROM item's columns in turn, a join's left side's then its
            // right side's, and a write's target's first.
            for reading in order {
                out.extend(expand(reading.as_ref()?, *missing)?);
            }
            continue;
        }
        if jsonshape::is_star(val) {
            // `a.*` is every column of what `a` reads, in order, as `a.column` is one.
            let alias = match val.node.as_ref() {
                Some(NodeEnum::ColumnRef(c)) if c.fields.len() == 2 => match c.fields[0].node.as_ref() {
                    Some(NodeEnum::String(alias)) => Some(alias.sval.as_str()),
                    _ => None,
                },
                _ => None,
            };
            out.extend(expand(alias.and_then(|a| readings.get(a).cloned().flatten()).as_ref()?, *missing)?);
            continue;
        }
        let reading = match val.node.as_ref() {
            Some(NodeEnum::ColumnRef(c)) if c.fields.len() == 2 => match (c.fields[0].node.as_ref(), c.fields[1].node.as_ref()) {
                (Some(NodeEnum::String(alias)), Some(NodeEnum::String(name))) => readings.get(&alias.sval).cloned().flatten().and_then(|r| column(&r, &name.sval)),
                _ => None,
            },
            // A bare name reads the FROM's one item where the FROM is one table or one subquery
            // and nothing else, as an INSERT's RETURNING reads its target.
            Some(NodeEnum::ColumnRef(c)) if c.fields.len() == 1 => match (from, c.fields[0].node.as_ref()) {
                ([Node { node: Some(NodeEnum::RangeVar(rv)) }], Some(NodeEnum::String(name))) => {
                    let reading = readings.get(rv.alias.as_ref().map_or(&rv.relname, |a| &a.aliasname)).cloned().flatten();
                    let own = |r: &Reading| match r {
                        Reading::Table { key, renamed, .. } => visible(key, renamed).is_some_and(|names| names.contains(&name.sval)),
                        Reading::Query(_) => false,
                    };
                    reading.filter(|r| !nested || own(r)).and_then(|r| column(&r, &name.sval))
                }
                ([Node { node: Some(NodeEnum::RangeSubselect(r)) }], Some(NodeEnum::String(name))) => r.alias.as_ref().and_then(|a| readings.get(&a.aliasname).cloned().flatten()).and_then(|reading| column(&reading, &name.sval)),
                _ => None,
            },
            _ => None,
        };
        out.push((name.clone(), reading.map(|(table, nulled)| (table, nulled || *missing))));
    }
    Some(out)
}

/// The relation an INSERT writes and which of its columns each row writes.
struct InsertTarget {
    /// As the statement names it (`users`, `archive.users`).
    relation: String,
    /// The bytes of the name in the statement's `$n` text.
    start: usize,
    end: usize,
    /// The column list, where the statement writes one.
    columns: Option<Vec<String>>,
    /// How many values each row has, where the statement writes no column list: they fill the
    /// first columns. `None` where a `*` hides the count.
    width: Option<usize>,
    /// The positions (in the column list, or among the columns) a row writes `DEFAULT` to.
    defaults: Vec<usize>,
}

/// A relation's name in a message, in double quotes: as [`analyze::relation_name`] writes it where
/// that quotes a part already (`"Users"`, `public."a.b"`).
fn shown(relation: &str) -> String {
    if relation.contains('"') {
        relation.to_string()
    } else {
        format!("\"{relation}\"")
    }
}

/// Each INSERT the statement runs, as [`InsertTarget`] reads it: the top statement, a WITH before it
/// allowed, and every data-modifying WITH query that is an INSERT.
fn insert_targets(sql: &str) -> Vec<InsertTarget> {
    let Ok(parsed) = crate::stack::view(sql) else { return Vec::new() };
    let Some(top) = parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|n| n.node.as_ref()) else { return Vec::new() };
    // A data-modifying WITH query stands only at the top, where it runs whatever reads it.
    let with = match top {
        NodeEnum::SelectStmt(s) => s.with_clause.as_ref(),
        NodeEnum::InsertStmt(i) => i.with_clause.as_ref(),
        NodeEnum::UpdateStmt(u) => u.with_clause.as_ref(),
        NodeEnum::DeleteStmt(d) => d.with_clause.as_ref(),
        NodeEnum::MergeStmt(m) => m.with_clause.as_ref(),
        _ => None,
    };
    let queries = with.map(|w| w.ctes.as_slice()).unwrap_or_default().iter().filter_map(|cte| match cte.node.as_ref() {
        Some(NodeEnum::CommonTableExpr(c)) => c.ctequery.as_deref().and_then(|q| q.node.as_ref()),
        _ => None,
    });
    queries.chain([top]).filter_map(|node| match node {
        NodeEnum::InsertStmt(insert) => insert_target(sql, insert),
        _ => None,
    }).collect()
}

/// One INSERT ([`insert_targets`]).
fn insert_target(sql: &str, insert: &syntax::postgres::protobuf::InsertStmt) -> Option<InsertTarget> {
    let rv = insert.relation.as_ref()?;
    let relation = analyze::relation_name(&rv.schemaname, &rv.relname);
    let start = usize::try_from(rv.location).ok()?;
    let end = sql[start..].find(|c: char| c.is_whitespace() || c == '(').map_or(sql.len(), |i| start + i);
    let columns = (!insert.cols.is_empty()).then(|| {
        insert.cols.iter().filter_map(|c| match c.node.as_ref() {
            Some(NodeEnum::ResTarget(rt)) => Some(rt.name.clone()),
            _ => None,
        }).collect::<Vec<_>>()
    });
    let (mut width, mut defaults) = (Some(0), Vec::new());
    match insert.select_stmt.as_deref().and_then(|n| n.node.as_ref()) {
        // DEFAULT VALUES writes no column.
        None => {}
        Some(NodeEnum::SelectStmt(select)) if !select.values_lists.is_empty() => {
            width = None;
            let mut starred = false;
            for row in &select.values_lists {
                let Some(NodeEnum::List(items)) = row.node.as_ref() else { return None };
                width = Some(width.map_or(items.items.len(), |w: usize| w.min(items.items.len())));
                // The items after a `(composite).*` are not at their own positions.
                let star = items.items.iter().position(crate::infer::spreads);
                starred |= star.is_some();
                for (i, item) in items.items.iter().enumerate().take(star.unwrap_or(usize::MAX)) {
                    if matches!(item.node.as_ref(), Some(NodeEnum::SetToDefault(_))) && !defaults.contains(&i) {
                        defaults.push(i);
                    }
                }
            }
            if starred {
                width = None;
            }
        }
        Some(NodeEnum::SelectStmt(select)) if select.op == syntax::postgres::protobuf::SetOperation::SetopNone as i32 => {
            let star = select.target_list.iter().any(|t| matches!(t.node.as_ref(), Some(NodeEnum::ResTarget(rt)) if rt.val.as_deref().is_some_and(crate::infer::spreads)));
            width = (!star).then_some(select.target_list.len());
        }
        _ => width = None,
    }
    Some(InsertTarget { relation, start, end, columns, width, defaults })
}

/// What the INSERT leaves unwritten of the columns [`REQUIRED_COLUMNS_QUERY`] says each row must
/// write, as the message that says so.
fn unwritten(target: &InsertTarget, rows: &[Vec<Value>]) -> Option<String> {
    let columns: Vec<(String, bool)> = rows.iter().filter_map(|r| Some((as_str(r.first()?)?.to_string(), as_bool(r.get(2)?)?))).collect();
    let missing: Vec<&str> = columns
        .iter()
        .enumerate()
        .filter(|(_, (_, required))| *required)
        .filter(|(i, (name, _))| match &target.columns {
            Some(list) => match list.iter().position(|c| c == name) {
                Some(at) => target.defaults.contains(&at),
                None => true,
            },
            // Positional values fill the first columns; with no count, nothing is known.
            None => target.width.is_some_and(|w| *i >= w || target.defaults.contains(i)),
        })
        .map(|(_, (name, _))| name.as_str())
        .collect();
    let quoted: Vec<String> = missing.iter().map(|m| format!("\"{m}\"")).collect();
    match quoted.as_slice() {
        [] => None,
        [one] => Some(format!("Column {one} of {} is NOT NULL with no default, and this insert leaves it out or writes DEFAULT to it, so Postgres refuses every row it inserts.", shown(&target.relation))),
        many => Some(format!("Columns {} of {} are NOT NULL with no default, and this insert leaves them out or writes DEFAULT to them, so Postgres refuses every row it inserts.", many.join(", "), shown(&target.relation))),
    }
}

/// How the top statement writes its result columns: its target list, the first arm's of a set
/// operation, whose names are the result's, or a write's `RETURNING`. `None` for any other statement,
/// and for one the parser does not read.
fn result_targets(sql: &str, rewritten: &Rewritten) -> Option<Vec<ResultTarget>> {
    let parsed = crate::stack::view(&rewritten.sql).ok()?;
    let top = parsed.protobuf.stmts.first()?.stmt.as_deref()?.node.as_ref()?;
    let items = match top {
        NodeEnum::SelectStmt(s) => {
            let mut first = &**s;
            while let Some(left) = first.larg.as_deref() {
                first = left;
            }
            // `values (1, 2)`: named column1 and column2 by the server, by nothing in the statement.
            if let Some(row) = first.values_lists.first() {
                let width = match row.node.as_ref()? {
                    NodeEnum::List(list) => list.items.len(),
                    _ => return None,
                };
                return Some(vec![ResultTarget::Unnamed(None); width]);
            }
            first.target_list.as_slice()
        }
        NodeEnum::InsertStmt(s) => jsonshape::returning(&s.returning_clause),
        NodeEnum::UpdateStmt(s) => jsonshape::returning(&s.returning_clause),
        NodeEnum::DeleteStmt(s) => jsonshape::returning(&s.returning_clause),
        NodeEnum::MergeStmt(s) => jsonshape::returning(&s.returning_clause),
        _ => return None,
    };
    items
        .iter()
        .map(|item| {
            let NodeEnum::ResTarget(rt) = item.node.as_ref()? else { return None };
            let val = rt.val.as_deref()?;
            Some(match val.node.as_ref()? {
                _ if crate::infer::spreads(val) => ResultTarget::Star,
                _ if !rt.name.is_empty() => ResultTarget::Named,
                NodeEnum::ColumnRef(_) => ResultTarget::Named,
                _ => {
                    let start = rewritten.to_original(rt.location.max(0) as usize).min(sql.len());
                    ResultTarget::Unnamed(Some((start, sql[start..].bytes().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'"')).count().max(1))))
                }
            })
        })
        .collect()
}

/// Where each result column is written, by its index, as far as the top statement's target list
/// says: the name an alias gives it (`as x`), else a column's own name (the `id` of `mt.id`), else
/// the target's first word. Nothing from a `*` on, which stands for columns the list does not name.
fn column_spans(sql: &str, rewritten: &Rewritten) -> Vec<(usize, usize)> {
    let Ok(parsed) = crate::stack::view(&rewritten.sql) else { return Vec::new() };
    let Some(top) = parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|n| n.node.as_ref()) else { return Vec::new() };
    let Some((items, _, _)) = jsonshape::top_context(top) else { return Vec::new() };
    let targets: Vec<&syntax::postgres::protobuf::ResTarget> = items.iter().map_while(|i| match i.node.as_ref() {
        Some(NodeEnum::ResTarget(rt)) => Some(&**rt),
        _ => None,
    }).collect();
    let starts: Vec<usize> = targets.iter().map(|rt| rewritten.to_original(rt.location.max(0) as usize).min(sql.len())).collect();
    let mut spans = Vec::new();
    for (k, rt) in targets.iter().enumerate() {
        if rt.val.as_deref().is_some_and(crate::infer::spreads) {
            break;
        }
        let start = starts[k];
        let text = &sql[start..starts.get(k + 1).copied().unwrap_or(sql.len()).max(start)];
        let found = if !rt.name.is_empty() {
            word_after_as(text, &rt.name)
        } else {
            match rt.val.as_deref().and_then(|v| v.node.as_ref()) {
                Some(NodeEnum::ColumnRef(c)) => jsonshape::last_string(&c.fields).and_then(|name| word(text, &name)),
                _ => None,
            }
        };
        spans.push(match found {
            Some((at, length)) => (start + at, length),
            None => (start, sql[start..].bytes().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'"')).count()),
        });
    }
    spans
}

/// The first place `name` stands in `text` as a whole word, unquoted in any case or quoted as it is.
fn word(text: &str, name: &str) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let quoted = format!("\"{}\"", name.replace('"', "\"\""));
    let mut i = 0;
    while i < bytes.len() {
        if text[i..].starts_with(&quoted) {
            return Some((i, quoted.len()));
        }
        let boundary = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_' || bytes[i - 1] == b'"');
        if boundary && text.len() >= i + name.len() && text.is_char_boundary(i + name.len()) && text[i..i + name.len()].eq_ignore_ascii_case(name) {
            let next = bytes.get(i + name.len());
            if !next.is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'"') {
                return Some((i, name.len()));
            }
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// The alias `name` where `as` gives it: the first `as` in `text` followed by the name.
fn word_after_as(text: &str, name: &str) -> Option<(usize, usize)> {
    let lower = text.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = lower[from..].find("as") {
        let i = from + at;
        let before = i == 0 || !(lower.as_bytes()[i - 1].is_ascii_alphanumeric() || lower.as_bytes()[i - 1] == b'_');
        let rest = &text[i + 2..];
        let gap = rest.len() - rest.trim_start().len();
        if before && gap > 0 {
            if let Some((0, length)) = word(&rest[gap..], name) {
                return Some((i + 2 + gap, length));
            }
        }
        from = i + 2;
    }
    None
}

/// Whether the statement is a COPY that streams through the connection (`FROM STDIN`, `TO
/// STDOUT`), which no driver's query call carries.
fn copies_through_the_connection(sql: &str) -> bool {
    let Ok(parsed) = crate::stack::view(sql) else { return false };
    matches!(parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|n| n.node.as_ref()), Some(NodeEnum::CopyStmt(c)) if c.filename.is_empty())
}

/// A failed describe as a diagnostic on the author's text: the server's message, at the
/// characters its position points at.
fn db_diagnostic(sql: &str, rewritten: &Rewritten, e: &DbError) -> Diagnostic {
    let at = e.position.filter(|p| *p > 0).map(|p| rewritten.sql.char_indices().nth(p - 1).map_or(sql.len(), |(b, _)| rewritten.to_original(b).min(sql.len())));
    let start = match at {
        // A position at the end of the text, or in the whitespace after it, is the end of input
        // ("syntax error at end of input"): the statement's last word, where it stops short.
        // Postgres's whitespace is ASCII alone (a no-break space is part of a name to it), which
        // also keeps the start after the separator on a character's boundary.
        Some(at) if sql[at..].trim_matches(is_space).is_empty() => {
            let end = sql.trim_end_matches(is_space).len();
            sql[..end].rfind(|c: char| is_space(c) || matches!(c, '(' | ',' | ';')).map_or(0, |i| i + 1).min(end.saturating_sub(1))
        }
        Some(at) => at,
        None => 0,
    };
    let length = sql[start..].bytes().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'"' | b'$' | b':' | b'@')).count();
    let message = match &e.code {
        Some(code) => format!("{} ({code})", e.message),
        None => e.message.clone(),
    };
    Diagnostic { server_code: e.code.clone(), ..diag(message, start, length, 6) }
}

/// Whitespace as Postgres's scanner reads it: space, tab, newline, carriage return, form feed and
/// vertical tab.
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c' | '\x0b')
}

/// The key Standard Query publishes: the fewest columns, then the earliest in the output, whatever
/// order `unique` lists them in.
fn shortest_key(unique: &[Vec<String>], columns: &[&str]) -> Option<Vec<String>> {
    let position = |name: &String| columns.iter().position(|c| c == name);
    unique.iter().min_by_key(|key| (key.len(), key.iter().map(position).collect::<Vec<_>>())).cloned()
}

/// The result keys of a statement ([`Analysis::unique`]): for a SELECT that can return more than
/// one row, each set of columns [`cardinality::result_keys`] proves identify its rows. None where
/// the cardinality already says the result holds one row at most or none, and none for the rows of
/// a write's RETURNING.
fn result_keys(sql: &str, parsed: Option<&Parsed>, cardinality: &Cardinality, columns: &[Column], trust: &Trust, catalog: &Catalog) -> Vec<Vec<String>> {
    if *cardinality != Cardinality::Many || !parsed.is_some_and(|p| p.statement == "select") {
        return Vec::new();
    }
    let identifies: Vec<bool> = columns.iter().map(|c| identifies(&c.ty)).collect();
    let named: Vec<(String, bool)> = columns.iter().map(|c| (c.name.clone(), c.nullable)).collect();
    cardinality::result_keys(sql, trust, catalog, &named, &identifies)
}

/// Whether a value of `ty` is read whole as a number, a string or an enum's label, and so stays as
/// distinct as the database keeps it: a bit string, a vector, a built-in geometric value and an
/// extension's own type are each read from their text. A SQL array (`{1}` and `[0:0]={1}` read
/// alike), a JSON document (two large numbers read alike) or a row value may not be, so no key
/// holds one.
/// A row's or an array of rows' type under the names its oid has: a table's row keeps the table's name at every depth, and one of no catalog type stays `record`.
fn named_as(mut ty: Type, type_oid: u32, registry: &TypeRegistry) -> Type {
    let Some(array) = registry.get(type_oid).filter(|t| t.kind == crate::pgtypes::TypeKind::Array) else { return ty };
    let element = array.elem.map(|e| registry.render(e).label);
    ty.label = registry.render(type_oid).label;
    if let (TyKind::Array(a), Some(label)) = (&mut ty.kind, element) {
        a.element.ty.label = label;
    }
    ty
}

/// Whether an array type's name is the one Postgres gives the arrays of a type: the type's own after a `_`, in the
/// same schema, as `public._address` is of `public.address`.
fn names_array_of(array: &str, of: &str) -> bool {
    let parts = |name: &str| name.rsplit_once('.').map_or((String::new(), name.to_string()), |(schema, name)| (schema.to_string(), name.to_string()));
    let ((schema, array), (of_schema, of)) = (parts(array), parts(of));
    schema == of_schema && array.trim_matches('"').strip_prefix('_') == Some(of.trim_matches('"'))
}

/// The row type a value of `ty` is of, or holds in an array or a range, as a cast names `ty`.
fn row_value(ty: &Type) -> Option<String> {
    let label = ty.label.as_deref();
    match &ty.kind {
        TyKind::Struct(_) => label.filter(|_| ty.is_row_value()).map(String::from),
        TyKind::Array(array) => {
            let element = row_value(&array.element.ty)?;
            // An array type's own name says no more than its element's, except an array of a domain's
            // (`_known_address`), which its element's base doesn't name.
            let own = |label: &&str| array.element.ty.label.as_deref().is_some_and(|of| *label != of && !names_array_of(label, of));
            Some(label.filter(own).map_or_else(|| format!("{element}[]"), String::from))
        }
        TyKind::Range(range) | TyKind::Multirange(range) => row_value(&range.subtype).and(label.map(String::from)),
        _ => None,
    }
}

/// Whether a value of `ty` holds a row value that Postgres reads from its text wherever it is: in a range, or in an
/// array whose elements are arrays, of a domain over one.
fn read_from_text(ty: &Type) -> bool {
    match &ty.kind {
        TyKind::Struct(row) => row.fields.iter().any(|f| read_from_text(&f.ty)),
        TyKind::Array(array) if matches!(array.element.ty.kind, TyKind::Array(_)) => row_value(&array.element.ty).is_some(),
        TyKind::Array(array) => read_from_text(&array.element.ty),
        TyKind::Range(_) | TyKind::Multirange(_) => row_value(ty).is_some(),
        _ => false,
    }
}

/// Whether a value of `ty` is told apart from another by its value alone, so that a key of it
/// identifies a row. Not an array: Postgres's equality compares where its index starts
/// (`'[0:1]={1,2}'` is not `'{1,2}'`), which is no part of its value, so two arrays the database
/// tells apart may be one value.
fn identifies(ty: &Type) -> bool {
    match &ty.kind {
        TyKind::Json(_) | TyKind::JsonEncoded(_) | TyKind::Unknown | TyKind::Array(_) => false,
        TyKind::Struct(_) => ty.label.as_deref().is_some_and(|label| GEOMETRIC.contains(&label)),
        TyKind::Opaque => ty.label.as_deref() != Some("record"),
        _ => true,
    }
}

/// The columns of a statement's result its ORDER BY sorts on ([`Analysis::order`]), for a SELECT
/// that can return more than one row, as [`cardinality::result_order`] reads them.
fn result_order(sql: &str, parsed: Option<&Parsed>, cardinality: &Cardinality, columns: &[Column], trust: &Trust, catalog: &Catalog) -> Vec<crate::types::SortKey> {
    if *cardinality != Cardinality::Many || !parsed.is_some_and(|p| p.statement == "select") {
        return Vec::new();
    }
    let plain: Vec<bool> = columns.iter().map(|c| uncollated(&c.ty)).collect();
    let named: Vec<(String, bool)> = columns.iter().map(|c| (c.name.clone(), c.nullable)).collect();
    cardinality::result_order(sql, trust, catalog, &named, &plain)
}

/// Whether a statement's ORDER BY orders its rows totally ([`Analysis::ordered`]): for a SELECT that
/// can return more than one row, as [`cardinality::total_order`] proves; never where the
/// cardinality already says the result holds one row at most or none.
fn total_order(sql: &str, parsed: Option<&Parsed>, cardinality: &Cardinality, columns: &[Column], trust: &Trust, catalog: &Catalog) -> bool {
    if *cardinality != Cardinality::Many || !parsed.is_some_and(|p| p.statement == "select") {
        return false;
    }
    // A type with no collation orders its values by one equality whatever the statement writes; a
    // string's order is its collation's, which may be one under which two values tie.
    let plain: Vec<bool> = columns.iter().map(|c| uncollated(&c.ty)).collect();
    let named: Vec<(String, bool)> = columns.iter().map(|c| (c.name.clone(), c.nullable)).collect();
    cardinality::total_order(sql, trust, catalog, &named, &plain)
}

/// Whether values of `ty` have no collation: a number, a truth value, bytes, a UUID or a time.
fn uncollated(ty: &Type) -> bool {
    matches!(ty.base().kind, TyKind::Boolean(_) | TyKind::Integer(_) | TyKind::Float(_) | TyKind::Decimal(_) | TyKind::Bytes(_) | TyKind::Uuid(_) | TyKind::Date(_) | TyKind::Time(_) | TyKind::DateTime(_) | TyKind::Instant(_) | TyKind::Duration(_))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Answer, RawColumn, RawDescribe};
    use crate::pgtypes::oid;

    /// A server that describes every statement as one text column per target and answers every
    /// catalog query with no rows: enough for the replay to run to its end.
    /// How many result columns the top statement's own target list names (the leftmost arm's
    /// for a set operation), which is what the fake describer reports.
    fn target_count(sql: &str) -> usize {
        fn arm(s: &syntax::postgres::protobuf::SelectStmt) -> usize {
            match s.larg.as_deref() {
                Some(left) => arm(left),
                None => s.target_list.len(),
            }
        }
        let parsed = crate::stack::parse(sql).expect("the probe parses");
        match parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|n| n.node.as_ref()) {
            Some(syntax::postgres::NodeEnum::SelectStmt(s)) => arm(s).max(1),
            // DDL describes with no columns, as Postgres does.
            Some(syntax::postgres::NodeEnum::CreateStmt(_) | syntax::postgres::NodeEnum::AlterTableStmt(_) | syntax::postgres::NodeEnum::CopyStmt(_)) => 0,
            _ => 1,
        }
    }

    fn replay(sql: &str) -> Analysis {
        let mut answers: HashMap<String, Answer> = HashMap::new();
        for _ in 0..64 {
            let host = Host::new(&answers);
            if let Some(analysis) = analyze(sql, &host) {
                return analysis;
            }
            let needs = host.needs();
            assert!(!needs.is_empty(), "no answer and no need");
            for need in needs {
                match need {
                    crate::api::Need::Describe { id, sql } => {
                        let columns = (0..target_count(&sql)).map(|i| RawColumn { name: format!("c{i}"), oid: 25, table: 0, attnum: 0, typmod: -1 }).collect();
                        answers.insert(id, Answer::Describe { describe: RawDescribe { params: vec![], columns } });
                    }
                    crate::api::Need::Query { id, .. } => {
                        answers.insert(id, Answer::Rows { rows: vec![].into() });
                    }
                }
            }
        }
        panic!("the replay did not converge");
    }

    #[test]
    fn a_probe_numbers_its_placeholders_from_one_and_pins_their_types() {
        // A probe that reads only the statement's `$2` and `$3` would leave `$1` untyped.
        let none = HashMap::new();
        let host = Host::new(&none);
        let session = Session::default();
        let engine = Engine::new(&host, &session);
        *engine.casts.borrow_mut() = vec![Some("int4".into()), Some("text".into()), None];
        assert_eq!(engine.pin("WITH a AS (SELECT $2 AS x) SELECT x FROM a WHERE x = $3"), "WITH a AS (SELECT ($1::text) AS x) SELECT x FROM a WHERE x = $2");
        assert_eq!(engine.pin("SELECT $1 + $1"), "SELECT ($1::int4) + ($1::int4)");
    }

    #[test]
    fn a_repeated_parameter_is_described_as_written_and_with_each_use_apart() {
        // Both in the first round: the statement as the server runs it, and the one with each use
        // that converts the value a parameter of its own ([`crate::uses`]).
        let none = HashMap::new();
        let host = Host::new(&none);
        assert!(analyze("select :q::text as q from users where email like :q", &host).is_none());
        let needs = format!("{:?}", host.needs());
        assert!(needs.contains("select $1::text as q from users where email like $1"), "{needs}");
        assert!(needs.contains("select $1::text as q from users where email like $2"), "{needs}");
        // Uses the server types as one, with nothing to convert them, are not split.
        let host = Host::new(&none);
        assert!(analyze("select id from users where name like :q or email like :q", &host).is_none());
        let needs = format!("{:?}", host.needs());
        assert!(needs.contains("where name like $1 or email like $1") && !needs.contains("email like $2"), "{needs}");
    }

    #[test]
    fn a_column_is_placed_at_the_name_it_takes() {
        let spans = |sql: &str| {
            let lexed = lex::lex(sql, Dialect::Postgres).unwrap();
            column_spans(sql, &lex::rewrite(sql, &lexed, Target::Dollar)).into_iter().map(|(start, length)| sql[start..start + length].to_string()).collect::<Vec<_>>()
        };
        // A column's own name, an alias, a quoted alias, and a function's first word.
        assert_eq!(spans("select m.id, mt.id, count(*) from member m join member_team mt on true"), ["id", "id", "count"]);
        assert_eq!(spans("select a AS X, b as \"X\", c y from t"), ["X", "\"X\"", "c"]);
        // Through placeholders, whose rewritten text is shorter or longer than the author's.
        assert_eq!(spans("select :first::int as x, :second::text as x"), ["x", "x"]);
        // Nothing from a star on, and nothing for a set operation, which names no one target list.
        assert_eq!(spans("select id, *, id from t"), ["id"]);
        assert!(spans("select 1 as x union select 2").is_empty());
        // A RETURNING list.
        assert_eq!(spans("insert into t (a) values (1) returning id, a as id"), ["id", "id"]);
        // The fix reads the value from a WITH.
        let a = replay("with input as (select concat('%', :q::text, '%') as pattern) select 1 as one from input where input.pattern like input.pattern");
        assert!(a.diagnostics.iter().all(|d| d.code != 3), "{:?}", a.diagnostics);
    }

    #[test]
    fn the_published_key_is_the_shortest_then_the_earliest_in_the_output() {
        let key = |sets: &[&[&str]], columns: &[&str]| shortest_key(&sets.iter().map(|s| s.iter().map(|c| c.to_string()).collect()).collect::<Vec<Vec<String>>>(), columns);
        // `select email, id from users`, whose primary key `unique` lists first.
        assert_eq!(key(&[&["id"], &["email"]], &["email", "id"]), Some(vec!["email".to_string()]));
        assert_eq!(key(&[&["a", "b"], &["id"]], &["a", "b", "id"]), Some(vec!["id".to_string()]));
        assert_eq!(key(&[], &["a"]), None);
    }

    #[test]
    fn a_parameter_as_a_whole_sort_or_group_key_is_an_error_at_its_place() {
        let keys = |sql: &str| replay(sql).diagnostics.iter().filter(|d| d.code == 17).map(|d| (d.start, d.length, d.message.clone())).collect::<Vec<_>>();
        let at = |sql: &str, written: &str| sql.find(written).unwrap();
        // Bare, cast either way, collated, named or positional: each sorts every row by one value.
        for sql in ["select id from users order by :sort", "select id from users order by :sort::text desc", "select id from users order by cast(:sort as text)", "select id from users order by :sort::text collate \"C\""] {
            let found = keys(sql);
            assert_eq!(found.iter().map(|(s, l, _)| (*s, *l)).collect::<Vec<_>>(), [(at(sql, ":sort"), 5)], "{sql}");
            assert_eq!(found[0].2, "order by :sort sorts every row by the same value, since a parameter is a value and not a column's name; choose the column with case :sort when 'name' then name end");
        }
        let sql = "select id from users order by $1::text";
        assert_eq!(keys(sql).iter().map(|(s, l, _)| (*s, *l)).collect::<Vec<_>>(), [(at(sql, "$1"), 2)]);
        assert!(keys(sql)[0].2.starts_with("order by $1 sorts every row"));
        // GROUP BY, alone and beside another key.
        let found = keys("select count(*) as n from users group by :g::text");
        assert_eq!(found[0].2, "group by :g puts every row in one group, since a parameter is a value and not a column's name; choose the column with case :g when 'name' then name end");
        assert!(keys("select count(*) as n from users group by name, :g::text")[0].2.starts_with("group by :g groups every row by the same value"));
        // A window's keys, DISTINCT ON, and an aggregate's ORDER BY.
        let sql = "select row_number() over (partition by :p::text order by :o::text) as n from users";
        assert_eq!(keys(sql).iter().map(|(s, _, m)| (*s, m.split(',').next().unwrap().to_string())).collect::<Vec<_>>(), [(at(sql, ":p"), "partition by :p puts every row in one partition".to_string()), (at(sql, ":o"), "order by :o sorts every row by the same value".to_string())]);
        assert_eq!(keys("select row_number() over w as n from users window w as (partition by :p::text)").len(), 1);
        assert!(keys("select distinct on (:d::text) id from users")[0].2.starts_with("distinct on (:d) keeps a single row"));
        assert!(keys("select distinct on (:d::text, name) id from users")[0].2.starts_with("distinct on :d compares every row by the same value"));
        assert_eq!(keys("select string_agg(name, ',' order by :o::text) as names from users").len(), 1);
        // In a subquery, a WITH query and a set operation's ORDER BY, as the parse finds them.
        let found = |sql: &str| constant_keys(sql).into_iter().map(|(at, clause, _)| (at, clause)).collect::<Vec<_>>();
        let sql = "select id from (select id from users order by $1::text limit 3) t";
        assert_eq!(found(sql), [(at(sql, "$1"), KeyClause::OrderBy)]);
        let sql = "with t as (select name from users group by $1::text, name) select name from t";
        assert_eq!(found(sql), [(at(sql, "$1"), KeyClause::GroupBy)]);
        let sql = "select id from users where id in (select id from users order by $1::text limit 3)";
        assert_eq!(found(sql), [(at(sql, "$1"), KeyClause::OrderBy)]);
        assert_eq!(keys("select id from users union select id from users order by :s::text").len(), 1);
        // A key that holds a parameter chooses a column with it; a position, a LIMIT, a plain
        // DISTINCT and a grouping set's key are no such key.
        for sql in [
            "select id, name from users order by case :sort::text when 'name' then name end",
            "select id from users order by case when :desc::bool then id end desc, id",
            "select id from users order by 1 limit :n::int",
            "select id, :tag::text as tag from users order by 2",
            "select distinct name from users",
            "select name, count(*) as n from users group by rollup (name)",
            "select id from users order by lower(:x::text) || name",
        ] {
            assert_eq!(keys(sql), [], "{sql}");
        }
        // The rest of the statement is typed all the same.
        let a = replay("select id from users order by :sort::text");
        assert_eq!(a.columns.len(), 1);
    }

    #[test]
    fn several_statements_say_how_to_leave_a_migration_out_and_one_command_is_typed() {
        // Several statements are refused before the server is asked, which would refuse to
        // describe them.
        let sql = "create table users (id integer primary key);\ncreate table posts (id integer primary key);\n";
        let none = HashMap::new();
        let host = Host::new(&none);
        let a = analyze(sql, &host).expect("refused without a round trip");
        assert!(host.needs().is_empty());
        assert_eq!(a.diagnostics.iter().map(|d| (d.code, d.start, d.length)).collect::<Vec<_>>(), [(10, 0, sql.trim_end().len())]);
        assert_eq!(a.diagnostics[0].message, "A typed .sql file holds one statement and this one holds several, so if it is a migration or a schema file, leave it out of the type check with \"exclude\" in tsconfig.json, as in \"exclude\": [\"db/**\"].");
        // One statement of another kind is a command, typed from the describe: no rows here.
        let a = replay("/* the tags */ CREATE TABLE tags (id integer primary key)");
        assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
        assert_eq!((a.kind, a.cardinality, a.columns.len(), a.params.len()), (Some(StatementKind::Other), Cardinality::None, 0, 0));
        // A placeholder the server does not bind in it is an error at the placeholder.
        let sql = "alter table tags alter id set default :id";
        let a = replay(sql);
        assert_eq!(a.diagnostics.iter().map(|d| (d.code, &sql[d.start..d.start + d.length])).collect::<Vec<_>>(), [(1, ":id")]);
        assert_eq!(a.diagnostics[0].message, "Postgres binds no parameter in this ALTER statement, so :id cannot be passed: write its value into the statement");
        // A COPY through the connection is refused without a round trip; one from a file is a command.
        let host = Host::new(&none);
        let a = analyze("copy tags from stdin", &host).expect("refused without a round trip");
        assert!(host.needs().is_empty());
        assert_eq!(a.diagnostics.iter().map(|d| d.code).collect::<Vec<_>>(), [10]);
        assert!(replay("copy tags from '/tmp/tags.csv'").diagnostics.is_empty());
    }

    #[test]
    fn a_subquery_whose_one_target_is_a_tables_whole_row_returns_its_stored_rows() {
        let targets = |sql: &str| sublink_rows(sql).map(|r| r.targets);
        let row = |table: &str, name: &str, array: bool| Some((table.to_string(), name.to_string(), array, false));
        let agg = |table: &str, name: &str| Some((table.to_string(), name.to_string(), true, true));
        assert_eq!(
            targets("SELECT p.id, array(SELECT c FROM child c WHERE c.pid = p.id), (SELECT c FROM child c LIMIT 1), (SELECT child FROM child) FROM parent p"),
            Some(vec![None, row("child", "c", true), row("child", "c", false), row("child", "child", false)])
        );
        // A join of tables, and the alias hides the table's own name.
        assert_eq!(targets("SELECT (SELECT c FROM parent p JOIN child c ON c.pid = p.id LIMIT 1)"), Some(vec![row("child", "c", false)]));
        assert_eq!(targets("SELECT (SELECT child FROM child c LIMIT 1)"), Some(vec![None]));
        // What is no whole row of a table of the subquery's own FROM.
        assert_eq!(targets("SELECT (SELECT row(1, 'a')::child FROM child LIMIT 1), (SELECT c.* FROM child c LIMIT 1), (SELECT x.c FROM child x LIMIT 1)"), Some(vec![None, None, None]));
        assert_eq!(targets("SELECT (SELECT c FROM child c UNION ALL SELECT c FROM child c LIMIT 1)"), Some(vec![None]));
        // Where a name could mean what the text does not show, nothing is read.
        assert_eq!(targets("SELECT (SELECT c FROM child c, generate_series(1, 2) g LIMIT 1)"), None);
        assert_eq!(targets("SELECT (SELECT c FROM child c LIMIT 1) FROM (SELECT 1) s"), None);
        assert_eq!(targets("SELECT (SELECT c FROM public.child c LIMIT 1)"), None);
        assert_eq!(targets("WITH child AS (SELECT 1 AS x) SELECT (SELECT c FROM child c LIMIT 1)"), None);
        assert_eq!(targets("SELECT 1 UNION SELECT 2"), None);
        // An `array_agg` of a whole row of the SELECT's own FROM, bare or starred, ordered,
        // filtered or over a window, beside one of a column, of a built row and of another FROM's.
        assert_eq!(
            targets("SELECT array_agg(c), array_agg(c.* ORDER BY c.id), array_agg(c) FILTER (WHERE c.id > 0), array_agg(c) OVER (), array_agg(c.id), array_agg(row(c.id)), pg_catalog.array_agg(p) FROM parent p JOIN child c ON c.pid = p.id GROUP BY p.id"),
            Some(vec![agg("child", "c"), agg("child", "c"), agg("child", "c"), agg("child", "c"), None, None, agg("parent", "p")])
        );
        // A scalar subquery's own, and one with an empty array literal for no rows; not under
        // `ARRAY(…)`, and not with a default that may hold other rows.
        assert_eq!(
            targets("SELECT (SELECT array_agg(c) FROM child c), (SELECT coalesce(array_agg(c.* ORDER BY c.id), '{}') FROM child c WHERE c.pid = p.id), (SELECT coalesce(array_agg(c), array[]::child[]) FROM child c), coalesce(array_agg(p), '{}'::parent[]) FROM parent p GROUP BY p.id"),
            Some(vec![agg("child", "c"), agg("child", "c"), agg("child", "c"), agg("parent", "p")])
        );
        assert_eq!(
            targets("SELECT array(SELECT array_agg(c) FROM child c), (SELECT coalesce(array_agg(c), array[row(1)::child]) FROM child c), (SELECT coalesce('{}', array_agg(c)) FROM child c), (SELECT array_agg(c) || '{}' FROM child c) FROM parent p"),
            Some(vec![None, None, None, None])
        );
        assert_eq!(targets("SELECT array_agg(child) FROM child c"), Some(vec![None]));
        assert_eq!(targets("SELECT array_agg(c) FROM (SELECT 1) c"), None);
    }

    #[test]
    fn a_check_holds_a_json_column_to_the_schema_it_prints() {
        // As PostgreSQL 18 printed the CHECKs of wiki/json-schema-checks/postgres/catalog.sql.
        let schema = r#"{"type": "object", "properties": {"name": {"type": "string", "pattern": "^\\d+$", "description": "it's café é"}}, "required": ["name"]}"#;
        let printed = r#"'{"type": "object", "properties": {"name": {"type": "string", "pattern": "^\\d+$", "description": "it''s café é"}}, "required": ["name"]}'::json"#;
        let call = |f: &str| vec![(f.to_string(), vec![CheckArg::Schema(schema.into()), CheckArg::Column])];
        assert_eq!(check_documents(&format!("jsonb_matches_schema({printed}, data)"), "data"), call("jsonb_matches_schema"));
        assert_eq!(check_documents(&format!("jsonb_matches_schema({printed}, VALUE)"), "doc"), call("jsonb_matches_schema"));
        assert_eq!(check_documents(&format!("json_matches_schema({printed}, data)"), "data"), call("json_matches_schema"));
        assert_eq!(check_documents(&format!("jsonb_matches_schema({printed}, data::jsonb)"), "data"), call("jsonb_matches_schema"));
        assert_eq!(check_documents(&format!("data IS NULL OR jsonb_matches_schema({printed}, data)"), "data"), call("jsonb_matches_schema"));
        assert_eq!(check_documents(&format!("jsonb_matches_schema({printed}, data) AND jsonb_typeof(data) = 'object'::text"), "data"), call("jsonb_matches_schema"));
        assert_eq!(check_documents(&format!("jsv.jsonb_matches_schema({printed}, data)"), "data"), call("jsonb_matches_schema"));
        let jsonb = check_documents(r#"jsonb_matches_schema('{"type": "string"}'::jsonb::json, data)"#, "data");
        assert_eq!(jsonb, vec![("jsonb_matches_schema".to_string(), vec![CheckArg::Schema(r#"{"type": "string"}"#.into()), CheckArg::Column])]);
        // Another column's value, or an OR that lets more than NULL through, holds nothing.
        let two = check_documents(r#"jsonb_matches_schema('{"type": "string"}'::json, a) AND jsonb_matches_schema('{"type": "integer"}'::json, b)"#, "b");
        assert_eq!(two.iter().map(|(_, args)| args[1].clone()).collect::<Vec<_>>(), [CheckArg::Other, CheckArg::Column]);
        assert_eq!(check_documents(&format!("data = '1'::jsonb OR jsonb_matches_schema({printed}, data)"), "data"), vec![]);
    }

    #[test]
    fn a_check_keeps_null_out_of_an_array_column() {
        assert!(check_items("array_position(tags, NULL::text) IS NULL", "tags", false));
        assert!(check_items("array_position(VALUE, NULL::text) IS NULL", "labels", false));
        assert!(check_items("pg_catalog.array_position(tags, NULL::text) IS NULL", "tags", false));
        assert!(check_items("array_position(scores, NULL::integer) IS NULL AND cardinality(scores) > 0", "scores", false));
        // An OR lets a NULL element through, and another column's elements say nothing of this one.
        assert!(!check_items("array_position(tags, NULL::text) IS NULL OR cardinality(tags) = 0", "tags", false));
        assert!(!check_items("array_position(other, NULL::text) IS NULL", "tags", false));
        assert!(!check_items("array_position(tags, 'x'::text) IS NULL", "tags", false));
        assert!(!check_items("array_position(tags, NULL::text) IS NOT NULL", "tags", false));
        assert!(!check_items("NOT (NULL::text = ANY (tags))", "tags", false));
        // A NULL under two casts is NULL only where neither runs a user's function.
        assert!(check_items("array_position(words, NULL::text::word) IS NULL", "words", true));
        assert!(!check_items("array_position(words, NULL::text::word) IS NULL", "words", false));
    }

    #[test]
    fn a_check_keeps_a_string_column_to_the_list_it_prints() {
        let list = |items: &[&str]| Some(items.iter().map(|s| s.to_string()).collect::<Vec<String>>());
        let check_values = |text: &str, column: &str| check_values(text, column, (Some(oid::TEXT), Some(oid::TEXT)), &Trust::default());
        assert_eq!(check_values("status = ANY (ARRAY['active'::text, 'banned'::text])", "status"), list(&["active", "banned"]));
        assert_eq!(check_values("v::text = ANY (ARRAY['x'::character varying, 'y'::character varying]::text[])", "v"), list(&["x", "y"]));
        assert_eq!(check_values("VALUE = ANY (ARRAY['ok'::text, 'sad'::text])", "mood"), list(&["ok", "sad"]));
        assert_eq!(check_values("status IS NULL OR status = ANY (ARRAY['a'::text, 'b'::text])", "status"), list(&["a", "b"]));
        assert_eq!(check_values("status = ANY (ARRAY['a'::text, 'b'::text]) AND length(status) > 0", "status"), list(&["a", "b"]));
        assert_eq!(check_values("status = 'active'::text", "status"), list(&["active"]));
        // A cast to an array reads the text, `{ a }` as `{a}`, so the text compared is not the column's.
        assert_eq!(check_values("labels::text[]::text = '{a}'::text", "labels"), None);
        // A NULL in the list lets any value pass (`'z' = NULL` is NULL, and a CHECK passes on NULL).
        assert_eq!(check_values("status = ANY (ARRAY['a'::text, NULL::text])", "status"), None);
        for other in [
            "status <> ALL (ARRAY['a'::text, 'b'::text])",
            "status = ANY (ARRAY['a'::text]) OR status = 'b'::text",
            "lower(status) = ANY (ARRAY['a'::text])",
            "other = ANY (ARRAY['a'::text])",
            "status OPERATOR(public.=) 'a'::text",
        ] {
            assert_eq!(check_values(other, "status"), None, "{other}");
        }
        assert_eq!(with_values(Type::string().named("text"), Some(&["a".to_string()]), true), Type::one_of(Type::string().named("text"), vec!["a".into()]));
    }

    /// Whether `sql`'s outer join on `users` stays reduced, by [`Engine::unreduced`] over a catalog
    /// whose `users` has the columns `id` (`int8`), `email` (`text`), `code` (a domain over `text`)
    /// and `format` (`text`), where functions go by `format` and `pg_typeof`, and under `trust`.
    fn users_reduced(sql: &str, trust: &Trust) -> bool {
        let parsed = analyze::analyze(sql).unwrap();
        assert!(parsed.reductions.iter().any(|(relation, _)| relation == "users"), "the parse reduces the join: {sql}");
        let mut answers: HashMap<String, Answer> = HashMap::new();
        for _ in 0..8 {
            let host = Host::new(&answers);
            let session = Session::default();
            if let Some(tables) = Engine::new(&host, &session).unreduced(sql, &parsed, trust) {
                return !tables.iter().any(|t| t == "users");
            }
            for need in host.needs() {
                let crate::api::Need::Query { id, sql, params, .. } = need else { panic!("only catalog queries") };
                // A relation's query takes its name, the functions' query an array of names.
                let relation = |name: &str| params.first() == Some(&json!(name));
                let asked = |name: &str| params.first() == Some(&json!([name]));
                let rows = if sql == cardinality::COLUMNS_QUERY.sql() && (relation("users") || relation("public.users")) {
                    vec![vec![params[0].clone(), json!(["id", "email", "code", "format"]), json!([oid::INT8, oid::TEXT, oid::TEXT, oid::TEXT]), json!([true, true, true, true]), json!(false), json!([oid::INT8, oid::TEXT, 30000, oid::TEXT])]]
                } else if sql == cardinality::FUNCTIONS_QUERY && (asked("format") || asked("pg_typeof")) {
                    vec![vec![params[0][0].clone(), json!(false), json!(false), json!(false), json!(false), json!(false), json!(false), json!(false)]]
                } else {
                    Vec::new()
                };
                answers.insert(id, Answer::Rows { rows: rows.into() });
            }
        }
        panic!("no answer")
    }

    #[test]
    fn a_strict_where_reduces_an_outer_join_where_its_operands_resolve_to_the_built_in() {
        use crate::resolution::{Overloads, Shared};
        // pgvector's `=`, which no built-in type converts to.
        let rows = vec![vec![json!("opaque b"), json!("="), Value::Null, json!(2), json!(0)], vec![json!("builtin b"), json!("="), json!([oid::TEXT, oid::TEXT]), json!(oid::BOOL), Value::Null]];
        let mut trust = Trust::default();
        trust.overloads = Some(Shared(Arc::new(Overloads::read(&rows, &mut trust.shadowed))));
        let held = |sql: &str| users_reduced(sql, &trust);
        assert!(held("SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id WHERE u.email = 'x'"));
        assert!(!held("SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id WHERE u.code = 'x'"), "a domain's column");
        assert!(!held("SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id WHERE u.email = p.title"), "another column, of no type the test reads");
        assert!(held("SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id WHERE u.email IS NOT NULL"));
        // An alias's name for a column is of that column's type.
        assert!(held("SELECT p.id FROM posts p LEFT JOIN users AS u(i, e) ON u.i = p.author_id WHERE u.e = 'x'"));
        assert!(!held("SELECT p.id FROM posts p LEFT JOIN users AS u(i, c, e) ON u.i = p.author_id WHERE u.e = 'x'"), "the domain's column, renamed");
    }

    #[test]
    fn a_test_of_a_name_the_row_has_no_column_of_reduces_no_outer_join_where_a_function_goes_by_it() {
        let trust = Trust::default();
        let held = |sql: &str| users_reduced(sql, &trust);
        // `u.pg_typeof` is the call `pg_typeof(u)`, which answers for the missing row.
        assert!(!held("SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id WHERE u.pg_typeof IS NOT NULL"));
        assert!(!held("SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id JOIN teams t ON t.id = u.pg_typeof"));
        // A column of the row is read before any function of its name.
        assert!(held("SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id WHERE u.format IS NOT NULL"));
        // No column and no function: a column the catalog leaves out, as a system column is.
        assert!(held("SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id WHERE u.ctid IS NOT NULL"));
        // An alias's column list names the first columns in place of their own names.
        assert!(!held("SELECT p.id FROM posts p LEFT JOIN users AS u(a, b, c, d) ON u.a = p.author_id WHERE u.format IS NOT NULL"));
        assert!(held("SELECT p.id FROM posts p LEFT JOIN users AS u(a, b, c) ON u.a = p.author_id WHERE u.format IS NOT NULL"));
        assert!(held("SELECT p.id FROM posts p LEFT JOIN users AS u(a, b, c, pg_typeof) ON u.a = p.author_id WHERE u.pg_typeof IS NOT NULL"));
        assert!(!held("SELECT p.id FROM posts p LEFT JOIN users AS u(a, b, c, d) ON u.a = p.author_id JOIN teams t ON t.name = u.format"));
        // A schema's table, and a WITH query's columns, read from its statement.
        assert!(held("SELECT p.id FROM posts p LEFT JOIN public.users u ON u.id = p.author_id WHERE u.format IS NOT NULL"));
        assert!(held("WITH users AS (SELECT 1 AS id, text 'x' AS format) SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id WHERE u.format IS NOT NULL"));
        // A WHERE that tests a call leaves a later inner join's test of a column to prove the row.
        assert!(held("SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id JOIN teams t ON t.id = u.id WHERE u.pg_typeof IS NOT NULL"));
        // A WITH query of the name is no table of the catalog's.
        assert!(!held("WITH users AS (SELECT 1 AS id) SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id WHERE u.format IS NOT NULL"));
        assert!(held("WITH users AS (SELECT 1 AS id) SELECT p.id FROM posts p LEFT JOIN users u ON u.id = p.author_id WHERE u.id IS NOT NULL"));
    }

    #[test]
    fn a_check_keeps_its_strings_where_its_equality_resolves_to_the_built_in() {
        use crate::resolution::{Overloads, Shared};
        let list = |items: &[&str]| Some(items.iter().map(|s| s.to_string()).collect::<Vec<String>>());
        // PostGIS's `=`, which `text` converts to; and pgvector's, which no built-in type does.
        let row = |tag: &str, args: Value, a: Value| vec![json!(tag), json!("="), args, a, json!(0)];
        let rows = vec![
            row("user b", json!([20200, 20200]), json!(0)),
            vec![json!("reach"), Value::Null, json!([oid::TEXT, oid::BYTEA]), json!(20200), Value::Null],
            row("opaque b", Value::Null, json!(2)),
            vec![json!("builtin b"), json!("="), json!([oid::TEXT, oid::TEXT]), json!(oid::BOOL), Value::Null],
        ];
        let mut trust = Trust::default();
        trust.overloads = Some(Shared(Arc::new(Overloads::read(&rows, &mut trust.shadowed))));
        let text = (Some(oid::TEXT), Some(oid::TEXT));
        assert_eq!(check_values("status = ANY (ARRAY['a'::text, 'b'::text])", "status", text, &trust), list(&["a", "b"]));
        assert_eq!(check_values("status = 'a'::text", "status", text, &trust), list(&["a"]));
        // `varchar` converts to `text` alone: only built-ins are candidates.
        let varchar = (Some(oid::VARCHAR), Some(oid::VARCHAR));
        assert_eq!(check_values("v::text = ANY (ARRAY['x'::character varying]::text[])", "v", varchar, &trust), list(&["x"]));
        assert_eq!(check_values("v = 'x'::character varying", "v", varchar, &trust), list(&["x"]));
        // A domain's own CHECK reads `VALUE`, of the base type; a domain column's type may have
        // an `=` of its own.
        assert_eq!(check_values("VALUE = ANY (ARRAY['ok'::text])", "mood", (Some(30000), Some(oid::TEXT)), &trust), list(&["ok"]));
        assert_eq!(check_values("mood = 'ok'::text", "mood", (Some(30000), Some(oid::TEXT)), &trust), None);
        // A value of no type an `=` over strings takes, or one an untyped column's CHECK compares.
        assert_eq!(check_values("status = 'a'", "status", text, &trust), None);
        assert_eq!(check_values("status = ANY (ARRAY['a'::text])", "status", (None, None), &trust), None);
        // Shadowed with nothing said of its overloads, `=` proves nothing.
        let shadowed = Trust { shadowed: ["=".to_string()].into_iter().collect(), ..Default::default() };
        assert_eq!(check_values("status = 'a'::text", "status", text, &shadowed), None);
        assert_eq!(with_values(Type::string().named("bpchar"), Some(&["a".to_string()]), false), Type::string().named("bpchar"));
    }

    #[test]
    fn a_check_holds_a_uuid_to_its_version_only_beside_a_non_null_one() {
        use crate::types::{Kind as K, UuidType};
        let trust = Trust::default();
        let facts = |text: &str| check_facts(text, "id", (Some(oid::UUID), Some(oid::UUID)), true, &trust).unwrap();
        let version = |facts: CheckFacts| match facts.apply(Type::uuid()).kind {
            K::Uuid(UuidType { versions }) => versions.and_then(|v| v.first().copied()),
            _ => panic!(),
        };
        // `uuid_extract_version` is NULL for a UUID of a variant other than RFC 9562's, and a CHECK
        // lets NULL through.
        assert_eq!(version(facts("uuid_extract_version(id) = 7")), None);
        assert_eq!(version(facts("(uuid_extract_version(id) = 7) AND (uuid_extract_version(id) IS NOT NULL)")), Some(7));
        assert_eq!(version(facts("(uuid_extract_version(id) IS NOT NULL) AND (4 = uuid_extract_version(id))")), Some(4));
        assert_eq!(version(facts("(id IS NULL) OR ((uuid_extract_version(id) = 7) AND (uuid_extract_version(id) IS NOT NULL))")), Some(7));
        // Two CHECKs together.
        assert_eq!(version(facts("uuid_extract_version(id) = 7").and(facts("uuid_extract_version(id) IS NOT NULL"))), Some(7));
        // No version outside 1 to 8, and none of another column or of a column of another type.
        assert_eq!(version(facts("(uuid_extract_version(id) = 9) AND (uuid_extract_version(id) IS NOT NULL)")), None);
        assert!(facts("(uuid_extract_version(other) = 7) AND (uuid_extract_version(other) IS NOT NULL)").is_none());
        assert!(check_facts("(uuid_extract_version(id) = 7) AND (uuid_extract_version(id) IS NOT NULL)", "id", (Some(oid::TEXT), Some(oid::TEXT)), true, &trust).unwrap().is_none());
        // A domain's, on `VALUE`.
        assert_eq!(check_facts("(uuid_extract_version(VALUE) = 7) AND (uuid_extract_version(VALUE) IS NOT NULL)", "value", (Some(16500), Some(oid::UUID)), true, &trust).unwrap().version, Some(7));
        // A function of the name a user also defined proves nothing.
        let shadowed = Trust { shadowed: HashSet::from(["uuid_extract_version".to_string()]), ..Trust::default() };
        assert_eq!(check_facts("(uuid_extract_version(id) = 7) AND (uuid_extract_version(id) IS NOT NULL)", "id", (Some(oid::UUID), Some(oid::UUID)), true, &shadowed), None);
    }

    #[test]
    fn a_check_holds_a_value_to_bounds_a_divisor_and_a_pattern() {
        use crate::types::{Bounds, DecimalType, Kind as K};
        let trust = Trust::default();
        let facts = |text: &str, column: &str, ty: u32| check_facts(text, column, (Some(ty), Some(ty)), true, &trust).unwrap();
        let bound = |v: &str, exclusive| Some((v.to_string(), exclusive));
        // Each CHECK as PostgreSQL 18 prints it.
        let age = facts("age >= 0 AND age <= 150", "age", oid::INT4);
        assert_eq!((age.min.clone(), age.max.clone()), (bound("0", false), bound("150", false)));
        let int4 = |t: Type| match t.kind { K::Integer(i) => (i.bounds, i.multiple_of), _ => panic!() };
        assert_eq!(int4(age.apply(Type::integer(32))).0, Bounds { min: Some("0".into()), max: Some("150".into()), ..Bounds::default() });
        // A whole number's bounds are inclusive, and one its width implies is left out.
        assert_eq!(int4(facts("pos > 0", "pos", oid::INT4).apply(Type::integer(32))).0, Bounds { min: Some("1".into()), ..Bounds::default() });
        assert_eq!(int4(facts("small >= '-40000'::integer", "small", oid::INT2).apply(Type::integer(16))).0, Bounds::default());
        assert_eq!(facts("0 < x", "x", oid::INT4).min, bound("0", true));
        // A decimal keeps the bound as the constraint states it.
        let rate = facts("rate > 0::numeric AND rate < '1.50'::numeric", "rate", oid::NUMERIC);
        match rate.apply(Type::decimal(DecimalType::default())).kind {
            K::Decimal(d) => assert_eq!(d.bounds, Bounds { exclusive_min: Some("0".into()), exclusive_max: Some("1.5".into()), ..Bounds::default() }),
            _ => panic!(),
        }
        // Bounds a double reads as one compare digit by digit: the tighter is the larger, and a
        // minimum above its maximum is a CHECK no value meets.
        assert_eq!(facts("n >= 9007199254740992::numeric AND n >= 9007199254740993::numeric", "n", oid::NUMERIC).min, bound("9007199254740993", false));
        let none = facts("n >= 0.10000000000000000001 AND n <= 0.1", "n", oid::NUMERIC);
        none.apply(Type::decimal(DecimalType::default())).check().unwrap();
        assert_eq!(none.apply(Type::decimal(DecimalType::default())), Type::decimal(DecimalType::default()));
        // The tighter of two bounds, and NULL let through beside one.
        assert_eq!(facts("x > 1 AND x >= 5", "x", oid::INT4).min, bound("5", false));
        assert_eq!(facts("x IS NULL OR x > 10", "x", oid::INT4).min, bound("10", true));
        // A divisor.
        assert_eq!(int4(facts("(qty % 5) = 0", "qty", oid::INT4).apply(Type::integer(32))).1, Some("5".to_string()));
        assert_eq!(facts("(half % 0.5) = 0::numeric", "half", oid::NUMERIC).multiple_of, Some("0.5".to_string()));
        assert_eq!(facts("(qty % 1) = 0", "qty", oid::INT4).multiple_of, None);
        // A pattern, on a varchar through the server's own cast, and a domain's on `VALUE`.
        let pattern = |text: &str, ty: u32| facts(text, "e", ty).pattern;
        assert_eq!(pattern("(e)::text ~~ 'a%'::text", oid::VARCHAR).as_deref(), Some("^a"));
        // A case-sensitive regular expression is the ECMAScript regex of the values it finds a
        // match in, where one matches exactly those; an ILIKE and a case-insensitive expression
        // say nothing.
        assert_eq!(pattern("e ~ '^a'::text", oid::TEXT).as_deref(), Some("^a"));
        assert_eq!(pattern("((e)::text ~ '^[A-Z]{3}$'::text)", oid::VARCHAR).as_deref(), Some("^[A-Z]{3}$"));
        assert_eq!(pattern("e ~ '^\\d+$'::text", oid::TEXT), None);
        assert_eq!(pattern("e ~~* 'a%'::text", oid::TEXT), None);
        assert_eq!(pattern("e ~* 'a'::text", oid::TEXT), None);
        assert_eq!(check_facts("(VALUE)::text ~~ '%@%'::text", "value", (Some(16500), Some(oid::VARCHAR)), true, &trust).unwrap().pattern.as_deref(), Some("@"));
        // Not a padded string, nor a nondeterministic collation's.
        assert_eq!(pattern("e ~~ 'a%'::text", oid::BPCHAR), None);
        assert_eq!(check_facts("e ~~ 'a%'::text", "e", (Some(oid::TEXT), Some(oid::TEXT)), false, &trust).unwrap().pattern, None);
        // What says nothing: an alternative, a negation, another column, a cast of the column, a
        // non-finite or exponent constant.
        for text in ["x > 10 OR x < 0", "NOT x < 0", "other > 0", "(x)::numeric > 1.5", "x > 'Infinity'::double precision", "x < '1e3'::numeric", "(x + 1) > 0"] {
            assert!(facts(text, "x", oid::INT4).is_none(), "{text}");
        }
        // What can be read stands beside what cannot.
        assert_eq!(facts("x > 0 AND other > 0", "x", oid::INT4).min, bound("0", true));
        // A CHECK no value can meet says nothing.
        assert_eq!(int4(facts("x > 5 AND x < 1", "x", oid::INT4).apply(Type::integer(32))).0, Bounds::default());
        assert_eq!(int4(facts("x > 5 AND x < 6", "x", oid::INT4).apply(Type::integer(32))).0, Bounds::default());
        assert_eq!(int4(facts("x >= 5 AND x < 5", "x", oid::INT4).apply(Type::integer(32))).0, Bounds::default());
        assert_eq!(int4(facts("x > 2147483647", "x", oid::INT4).apply(Type::integer(32))).0, Bounds::default());
        match facts("x >= 5::numeric AND x < 5::numeric", "x", oid::NUMERIC).apply(Type::decimal(DecimalType::default())).kind {
            K::Decimal(d) => assert_eq!(d.bounds, Bounds::default()),
            _ => panic!(),
        }
        // A cast that changes its constant says nothing: each passes a value past the constant it prints.
        assert_eq!(facts("a <= ((2.5)::integer)::numeric", "a", oid::NUMERIC).max, None);
        assert_eq!(facts("b < ((1.5)::integer)::double precision", "b", oid::FLOAT8).max, None);
        assert_eq!(facts("a <= 2.55::numeric(3,1)", "a", oid::NUMERIC).max, None);
        assert_eq!(facts("(q % ((2.5)::integer)::numeric) = 0::numeric", "q", oid::NUMERIC).multiple_of, None);
        assert_eq!(facts("b >= (0.30000000000000001)::double precision", "b", oid::FLOAT8).min, None);
        assert_eq!(facts("a <= ((0.30000000000000004)::double precision)::numeric", "a", oid::NUMERIC).max, None);
        assert_eq!(facts("b <= ((0.1)::real)::double precision", "b", oid::FLOAT8).max, None);
        // One that keeps it does.
        assert_eq!(facts("a <= (2)::numeric", "a", oid::NUMERIC).max, bound("2", false));
        assert_eq!(facts("c < '1000000000'::numeric::double precision", "c", oid::FLOAT8).max, bound("1000000000", true));
        assert_eq!(facts("b >= (0.3)::double precision", "b", oid::FLOAT8).min, bound("0.3", false));
        // A `real` beside a `double precision` compares widened, so only a constant both hold exactly is read.
        assert_eq!(facts("f > (0.1)::double precision", "f", oid::FLOAT4).min, None);
        assert_eq!(facts("b <= (0.1)::real", "b", oid::FLOAT8).max, None);
        assert_eq!(facts("f >= (0)::double precision", "f", oid::FLOAT4).min, bound("0", false));
        assert_eq!(facts("f >= (0.5)::double precision", "f", oid::FLOAT4).min, bound("0.5", false));
        assert_eq!(facts("f >= (0.1)::real", "f", oid::FLOAT4).min, bound("0.1", false));
    }

    #[test]
    fn a_check_keeps_non_finite_values_out_of_a_number() {
        let kept = |text: &str, column: &str, ty: u32| check_non_finite(text, column, (Some(ty), Some(ty)), &Trust::default());
        let out = |nan, infinity, minus_infinity| Some(NonFinite { nan, infinity, minus_infinity });
        // Each CHECK as PostgreSQL 18 prints it.
        assert_eq!(kept("a <> 'NaN'::numeric", "a", oid::NUMERIC), out(true, false, false));
        assert_eq!(kept("b >= 0::numeric", "b", oid::NUMERIC), out(false, false, true));
        assert_eq!(kept("c < '1000000000'::numeric::double precision", "c", oid::FLOAT8), out(true, true, false));
        assert_eq!(kept("c >= '-1'::integer::double precision AND c <= 1::double precision", "c", oid::FLOAT8), out(true, true, true));
        assert_eq!(kept("e >= '-1.5'::numeric AND e <= 1000::numeric", "e", oid::NUMERIC), out(true, true, true));
        assert_eq!(kept("f > '-100'::integer::double precision AND f < 100.25::double precision", "f", oid::FLOAT4), out(true, true, true));
        assert_eq!(kept("g <> ALL (ARRAY['NaN'::double precision, 'Infinity'::double precision, '-Infinity'::double precision])", "g", oid::FLOAT8), out(true, true, true));
        assert_eq!(kept("h IS NULL OR h <> 'NaN'::numeric", "h", oid::NUMERIC), out(true, false, false));
        assert_eq!(kept("NOT i = 'NaN'::double precision", "i", oid::FLOAT8), out(true, false, false));
        assert_eq!(kept("j > '-5'::integer::numeric", "j", oid::NUMERIC), out(false, false, true));
        assert_eq!(kept("l = ANY (ARRAY[1::double precision, 2.5::double precision])", "l", oid::FLOAT8), out(true, true, true));
        // A domain's CHECK reads `VALUE`, of the base type.
        assert_eq!(check_non_finite("VALUE > 0::numeric AND VALUE < '1000000000'::numeric", "k", (Some(30000), Some(oid::NUMERIC)), &Trust::default()), out(true, true, true));
        // NaN equals itself and sorts after every other value, `Infinity` before it.
        assert_eq!(kept("x <= 'NaN'::numeric", "x", oid::NUMERIC), out(false, false, false));
        assert_eq!(kept("x < 'Infinity'::double precision", "x", oid::FLOAT8), out(true, true, false));
        assert_eq!(kept("x > 0::numeric", "x", oid::NUMERIC), out(false, false, true));
        assert_eq!(kept("1000::numeric > x", "x", oid::NUMERIC), out(true, true, false));
        assert_eq!(kept("x <> '-inf'::double precision AND x <> 'INFINITY'::double precision", "x", oid::FLOAT8), out(false, true, true));
        // What may be true of a non-finite value keeps nothing out: another column, a cast of the
        // column (which may fail instead), a function, an OR with any of them.
        assert_eq!(kept("x < 10::numeric OR y > 0::numeric", "x", oid::NUMERIC), out(false, false, false));
        assert_eq!(kept("x < y", "x", oid::NUMERIC), out(false, false, false));
        assert_eq!(kept("x::integer > 0", "x", oid::NUMERIC), out(false, false, false));
        assert_eq!(kept("abs(x) < 10::numeric", "x", oid::NUMERIC), out(false, false, false));
        // Shadowed with nothing said of its overloads, `<` proves nothing.
        let shadowed = Trust { shadowed: ["<".to_string()].into_iter().collect(), ..Default::default() };
        assert_eq!(check_non_finite("x < 10::numeric", "x", (Some(oid::NUMERIC), Some(oid::NUMERIC)), &shadowed), None);
        // The type has one flag for both infinities.
        let numeric = Type::decimal(crate::types::DecimalType { infinity: true, nan: true, ..Default::default() });
        assert_eq!(NonFinite { nan: true, infinity: true, minus_infinity: false }.apply(numeric.clone()), Type::decimal(crate::types::DecimalType { infinity: true, ..Default::default() }));
        assert_eq!(NonFinite { nan: false, infinity: true, minus_infinity: true }.apply(numeric), Type::decimal(crate::types::DecimalType { nan: true, ..Default::default() }));
    }

    #[test]
    fn a_conflict_target_no_unique_index_matches_is_refused() {
        let target = |sql: &str| conflict_targets(sql).into_iter().next();
        let name = target("INSERT INTO bar (id, name) VALUES ($1, $2) ON CONFLICT (name) DO NOTHING").expect("a target");
        assert_eq!(name, ConflictTarget { relation: "bar".into(), columns: vec!["name".into()], filtered: false, start: 55 });
        let pair = target("INSERT INTO app.bar AS b (id, name) VALUES ($1, $2) ON CONFLICT (name, id) WHERE id > 0 DO UPDATE SET name = excluded.name").expect("a target");
        assert_eq!((pair.relation.as_str(), pair.columns.len(), pair.filtered), ("app.bar", 2, true));
        // One inside a WITH query is read too.
        assert_eq!(conflict_targets("WITH i AS (INSERT INTO bar (id) VALUES ($1) ON CONFLICT (id) DO NOTHING RETURNING id) SELECT id FROM i").len(), 1);
        // No target, a named constraint and an expression are not lists of columns.
        for sql in [
            "INSERT INTO bar (id) VALUES ($1)",
            "INSERT INTO bar (id) VALUES ($1) ON CONFLICT DO NOTHING",
            "INSERT INTO bar (id) VALUES ($1) ON CONFLICT ON CONSTRAINT bar_pkey DO NOTHING",
            "INSERT INTO bar (id, name) VALUES ($1, $2) ON CONFLICT (lower(name)) DO NOTHING",
            "INSERT INTO bar (id, name) VALUES ($1, $2) ON CONFLICT (id, (name || 'x')) DO NOTHING",
        ] {
            assert_eq!(target(sql), None, "{sql}");
        }

        // `bar` has a primary key on id, a unique index on (a, b), one on lower(name), and a
        // partial one on email; `empty` has no unique index; `v` is a view and has no row.
        let rows = vec![
            vec![json!("bar"), json!(["id"]), Value::Null],
            vec![json!("bar"), json!(["b", "a"]), Value::Null],
            vec![json!("bar"), json!([null]), Value::Null],
            vec![json!("bar"), json!(["email"]), json!("active")],
            vec![json!("empty"), Value::Null, Value::Null],
        ];
        let check = |relation: &str, columns: &[&str], filtered: bool, catalog: &Catalog| {
            unmatched_conflict(&ConflictTarget { relation: relation.into(), columns: columns.iter().map(|c| c.to_string()).collect(), filtered, start: 0 }, &rows, catalog)
        };
        let none = Catalog::default();
        assert_eq!(check("bar", &["id"], false, &none), None);
        assert_eq!(check("bar", &["a", "b"], false, &none), None, "the key's columns in any order");
        assert_eq!(check("bar", &["id", "id"], false, &none), None, "a column named twice is one");
        assert!(check("bar", &["name"], false, &none).is_some_and(|m| m.contains("none has exactly (name)")));
        assert!(check("bar", &["a"], false, &none).is_some(), "half of a key");
        assert!(check("bar", &["a", "b", "id"], false, &none).is_some(), "more than a key");
        assert!(check("empty", &["id"], false, &none).is_some());
        // A partial index is inferred only by a target with a WHERE that implies its predicate.
        assert!(check("bar", &["email"], false, &none).is_some_and(|m| m.contains("is partial (WHERE active)")));
        assert_eq!(check("bar", &["email"], true, &none), None);
        // A relation the rows do not list, and one whose INSERT a rule rewrites.
        assert_eq!(check("v", &["id"], false, &none), None);
        let mut ruled = Catalog::default();
        ruled.rewritten.insert("empty".into(), cardinality::TRIGGER_ROW_INSERT);
        assert_eq!(check("empty", &["id"], false, &ruled), None);
    }

    #[test]
    fn returning_reads_a_row_the_statement_may_not_have() {
        let columns = |relation: &str| (relation != "unknown").then(|| vec!["id".to_string(), "name".to_string()]);
        // Every column traced to a table's column, which is what the answer is about.
        let missing = |sql: &str, count: usize| missing_rows(sql, &vec![true; count], &columns);
        assert_eq!(missing("INSERT INTO users (id, name) VALUES ($1, $2) RETURNING old.name, new.name, name", 3), vec![true, false, false]);
        assert_eq!(missing("DELETE FROM users WHERE id = $1 RETURNING old.name, new.name, new.*", 4), vec![false, true, true, true]);
        assert_eq!(missing("UPDATE users SET name = $1 WHERE id = $2 RETURNING old.name, new.name", 2), vec![false, false]);
        assert_eq!(missing("INSERT INTO users VALUES ($1, $2) ON CONFLICT (id) DO UPDATE SET name = excluded.name RETURNING old.*", 2), vec![true, true]);
        // By the names the clause gives the rows, which hide the default ones.
        assert_eq!(missing("INSERT INTO users (id, name) VALUES ($1, $2) RETURNING WITH (OLD AS o, NEW AS n) o.name, n.name, o.*, n.*", 6), vec![true, false, true, true, false, false]);
        assert_eq!(missing("DELETE FROM users WHERE id = $1 RETURNING WITH (NEW AS n) n.name, old.name, *", 4), vec![true, false, false, false]);
        // A relation of the name is read first: the table `old`, the target under the alias `new`.
        assert_eq!(missing("INSERT INTO old (id, name) VALUES ($1, $2) RETURNING old.name, new.name", 2), vec![false, false]);
        assert_eq!(missing("DELETE FROM users AS new WHERE id = $1 RETURNING new.name, old.name", 2), vec![false, false]);
        assert_eq!(missing("INSERT INTO old (id, name) VALUES ($1, $2) RETURNING WITH (OLD AS was) was.name, old.name", 2), vec![true, false]);
        // A field of the whole row and a cast that changes nothing keep their provenance.
        assert_eq!(missing("INSERT INTO users (id, name) VALUES ($1, $2) RETURNING (old).name, old.name::text, (new).name", 3), vec![true, true, false]);
        // A bare name is a column before it is a row.
        assert_eq!(missing("INSERT INTO users (id, name) VALUES ($1, $2) RETURNING WITH (OLD AS name) name, name.id", 2), vec![false, true]);
        // An expression carries no provenance: the expression rules settle it.
        assert_eq!(missing_rows("INSERT INTO users (id, name) VALUES ($1, $2) RETURNING old.name, old.name || '!', old.id IS NULL", &[true, false, false], &columns), vec![true, false, false]);
        // A MERGE that inserts has no old row for that action; one that never deletes always has a new one.
        let merge = "MERGE INTO users u USING (SELECT 1 AS id) s ON u.id = s.id WHEN MATCHED THEN UPDATE SET name = 'x' WHEN NOT MATCHED THEN INSERT (id, name) VALUES (s.id, 'n') RETURNING old.name, new.name, s.id";
        assert_eq!(missing(merge, 3), vec![true, false, false]);
        // One that acts where the source matches nothing returns rows with no source row.
        let by_source = "MERGE INTO users u USING src s ON u.id = s.id WHEN MATCHED THEN UPDATE SET name = s.name WHEN NOT MATCHED BY SOURCE THEN UPDATE SET name = 'gone' RETURNING s.name, u.name, name, label, old.name";
        assert_eq!(missing(by_source, 5), vec![true, false, false, true, false]);
        // A data-modifying WITH query that reads a missing row may feed any column.
        assert_eq!(missing("WITH i AS (INSERT INTO users VALUES ($1, 'n') RETURNING old.name AS n) SELECT n, 1 FROM i", 2), vec![true, true]);
        assert_eq!(missing("WITH i AS (INSERT INTO users VALUES ($1, 'n') RETURNING WITH (OLD AS o) o.name AS n) SELECT n, 1 FROM i", 2), vec![true, true]);
        assert_eq!(missing("WITH i AS (INSERT INTO users VALUES ($1, 'n') RETURNING new.name AS n) SELECT n, 1 FROM i", 2), vec![false, false]);
        // A `*` over a relation of unknown columns, or over more than the target, hides which column is which.
        assert_eq!(missing("INSERT INTO unknown VALUES ($1, $2) RETURNING new.*, old.name", 3), vec![true, true, true]);
        assert_eq!(missing("DELETE FROM users USING other WHERE other.id = users.id RETURNING *, new.name", 5), vec![true, true, true, true, true]);
        assert_eq!(missing("SELECT 1, 2", 2), vec![false, false]);
    }

    /// A server with one table, `users (id int primary key, name text not null)`, that describes
    /// every statement as `name` columns of it, one per name in `names`, and types `$1` and `$2`
    /// as text and int.
    fn replay_users(sql: &str, names: &[&str]) -> Analysis {
        let mut answers: HashMap<String, Answer> = HashMap::new();
        for _ in 0..64 {
            let host = Host::new(&answers);
            if let Some(analysis) = analyze(sql, &host) {
                return analysis;
            }
            for need in host.needs() {
                match need {
                    crate::api::Need::Describe { id, .. } => {
                        let columns = names.iter().map(|name| RawColumn { name: name.to_string(), oid: 25, table: 16400, attnum: 2, typmod: -1 }).collect();
                        answers.insert(id, Answer::Describe { describe: RawDescribe { params: vec![25, 23], columns } });
                    }
                    crate::api::Need::Query { id, sql, .. } => {
                        let rows = match sql.as_str() {
                            q if q == RELATION_COLUMNS_QUERY.sql() => vec![
                                vec![json!(16400), json!("users"), json!(1), json!(true), Value::Null, json!("id"), json!(true)],
                                vec![json!(16400), json!("users"), json!(2), json!(true), Value::Null, json!("name"), json!(true)],
                            ],
                            q if q == cardinality::UNIQUE_KEYS_QUERY.sql() => vec![vec![json!("users"), json!(["id"]), json!([null]), Value::Null]],
                            q if q == cardinality::COLUMNS_QUERY.sql() => vec![vec![json!("users"), json!(["id", "name"]), json!([23, 25]), json!([true, true]), json!(false)]],
                            _ => vec![],
                        };
                        answers.insert(id, Answer::Rows { rows: rows.into() });
                    }
                }
            }
        }
        panic!("the replay did not converge");
    }

    #[test]
    fn a_parameter_written_bare_to_a_column_takes_its_type_modifier() {
        // A server with one table, `items (id int4, name varchar(20), price numeric(10,2), tags
        // varchar(8)[])`, describing each statement's parameters as the types given.
        let columns = [("id", 23, -1), ("name", 1043, 24), ("price", 1700, (10 << 16 | 2) + 4), ("tags", 1015, 12)];
        let shown = |sql: &str, params: &[u32]| {
            let mut answers: HashMap<String, Answer> = HashMap::new();
            for _ in 0..64 {
                let host = Host::new(&answers);
                if let Some(a) = analyze(sql, &host) {
                    assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
                    return a.params.iter().map(|p| format!("{}: {}", p.name, p.ty.short())).collect::<Vec<_>>().join(", ");
                }
                for need in host.needs() {
                    match need {
                        crate::api::Need::Describe { id, .. } => {
                            answers.insert(id, Answer::Describe { describe: RawDescribe { params: params.to_vec(), columns: vec![] } });
                        }
                        crate::api::Need::Query { id, sql, .. } => {
                            let rows = match sql.as_str() {
                                q if q == RELATION_COLUMNS_QUERY.sql() => columns
                                    .iter()
                                    .enumerate()
                                    .map(|(i, (name, typid, typmod))| vec![json!(16400), json!("items"), json!(i + 1), json!(false), Value::Null, json!(name), json!(false), json!(true), json!("items"), json!(typid), json!(typmod)])
                                    .collect(),
                                _ => vec![],
                            };
                            answers.insert(id, Answer::Rows { rows: rows.into() });
                        }
                    }
                }
            }
            panic!("the replay did not converge");
        };
        // Written whole and bare, by an INSERT's VALUES, the SELECT that feeds an INSERT, and an
        // UPDATE's SET: the column's modifier, an array's for its elements.
        let modified = "name: varchar(≤20, ¬NUL), price: numeric(10,2), tags: varchar(≤8, ¬NUL)[]";
        assert_eq!(shown("INSERT INTO items (name, price, tags) VALUES (:name, :price, :tags)", &[1043, 1700, 1015]), modified);
        assert_eq!(shown("INSERT INTO items (name, price, tags) SELECT :name, :price, :tags", &[1043, 1700, 1015]), modified);
        assert_eq!(shown("UPDATE items SET name = :name, price = :price, tags = :tags WHERE id = :id", &[1043, 1700, 1015, 23]), format!("{modified}, id: int4"));
        // A cast one is its cast's type, and one only compared with a column is the server's.
        assert_eq!(shown("INSERT INTO items (name, price) VALUES (:name::text, :price::numeric)", &[25, 1700]), "name: text(¬NUL), price: numeric");
        assert_eq!(shown("SELECT id FROM items WHERE name = :name AND price = :price", &[1043, 1700]), "name: varchar(¬NUL), price: numeric");
    }

    #[test]
    fn a_parameter_may_be_null_cast_to_nullable_or_written_bare_to_a_column_that_holds_null() {
        // A server with one table, `users (id int primary key, name text not null, email text,
        // score numeric, n int, doc jsonb, meta json not null, nick text check (nick is not null),
        // mail required_email, code text check (code <> '' and code is not null), tag tag_text)`,
        // where the domain `required_email` is declared `not null` and the domain `tag_text`
        // checks `VALUE IS NOT NULL`, describing every statement with no result column and every
        // parameter as text.
        let columns = [("id", true), ("name", true), ("email", false), ("score", false), ("n", false), ("doc", false), ("meta", true), ("nick", false), ("mail", false), ("code", false), ("tag", false)];
        let refusals = |i: usize, name: &str| -> Vec<Value> {
            let (not_null, checks, domain): (bool, Vec<&str>, Vec<&str>) = match name {
                "id" | "name" | "meta" | "mail" => (true, vec![], vec![]),
                "nick" => (false, vec!["nick IS NOT NULL"], vec![]),
                "code" => (false, vec!["code <> ''::text AND code IS NOT NULL"], vec![]),
                "tag" => (false, vec![], vec!["VALUE IS NOT NULL"]),
                "score" => (false, vec!["score > 0::numeric"], vec![]),
                _ => (false, vec![], vec![]),
            };
            vec![json!("users"), json!(i + 1), json!(name), json!(not_null), json!(checks), json!(domain)]
        };
        let analyzed = |sql: &str| {
            let mut answers: HashMap<String, Answer> = HashMap::new();
            for _ in 0..64 {
                let host = Host::new(&answers);
                if let Some(a) = analyze(sql, &host) {
                    return a;
                }
                for need in host.needs() {
                    match need {
                        crate::api::Need::Describe { id, sql } => {
                            let count = lex::lex(&sql, Dialect::Postgres).map(|l| l.placeholders.len()).unwrap_or(0);
                            answers.insert(id, Answer::Describe { describe: RawDescribe { params: vec![25; count], columns: vec![] } });
                        }
                        crate::api::Need::Query { id, sql, .. } => {
                            let rows = match sql.as_str() {
                                q if q == RELATION_COLUMNS_QUERY.sql() => columns.iter().enumerate().map(|(i, (name, not_null))| vec![json!(16400), json!("users"), json!(i + 1), json!(not_null), Value::Null, json!(name), json!(not_null)]).collect(),
                                q if q == REFUSES_NULL_QUERY.sql() => columns.iter().enumerate().map(|(i, (name, _))| refusals(i, name)).collect(),
                                q if q == cardinality::UNIQUE_KEYS_QUERY.sql() => vec![vec![json!("users"), json!(["id"]), json!([null]), Value::Null], vec![json!("users"), json!(["email"]), json!([null]), Value::Null]],
                                _ => vec![],
                            };
                            answers.insert(id, Answer::Rows { rows: rows.into() });
                        }
                    }
                }
            }
            panic!("the replay did not converge");
        };
        let nullable = |sql: &str| {
            let a = analyzed(sql);
            assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
            a.params.iter().map(|p| format!("{}{}", p.name, if p.nullable { "?" } else { "" })).collect::<Vec<_>>().join(" ")
        };
        // Written whole and bare to a column that may hold null, in an INSERT's rows, by name and
        // by place, the SELECT that feeds an INSERT, an UPDATE's SET and an upsert's, a row
        // value's elements included: as nullable as the column.
        assert_eq!(nullable("INSERT INTO users (name, email) VALUES (:name, :email) ON CONFLICT (email) DO UPDATE SET name = excluded.name RETURNING id"), "name email?");
        assert_eq!(nullable("INSERT INTO users (name, email, score, n, doc, meta) VALUES (:name, :email, :score, :n, :doc, :meta), (:a, :b, :c, :d, :e, :f)"), "name email? score? n? doc? meta a b? c? d? e? f");
        assert_eq!(nullable("INSERT INTO users VALUES (:id, :name, :email)"), "id name email?");
        assert_eq!(nullable("INSERT INTO users (name, email) SELECT :name, :email"), "name email?");
        assert_eq!(nullable("UPDATE users SET email = :email, name = :name, n = :n WHERE id = :id"), "email? name n? id");
        assert_eq!(nullable("UPDATE users SET (name, email) = (:name, :email) WHERE id = :id"), "name email? id");
        assert_eq!(nullable("INSERT INTO users (name) VALUES ('a') ON CONFLICT (id) DO UPDATE SET email = :email, name = :name"), "email? name");
        // A column that refuses null otherwise: a CHECK that tests it IS NOT NULL (among others),
        // a domain declared NOT NULL, a domain that checks VALUE IS NOT NULL. A CHECK a null
        // passes, `score > 0`, leaves the column nullable.
        assert_eq!(nullable("INSERT INTO users (name, nick, mail, code, tag) VALUES (:name, :nick, :mail, :code, :tag)"), "name nick mail code tag");
        assert_eq!(nullable("UPDATE users SET nick = :nick, mail = :mail, code = :code, tag = :tag, score = :score WHERE id = :id"), "nick mail code tag score? id");
        // A cast parameter is its cast's type, never null, however it is written; so is an expression.
        assert_eq!(nullable("INSERT INTO users (name, email) VALUES (:name::text, :email::text) ON CONFLICT (email) DO UPDATE SET name = excluded.name RETURNING id"), "name email");
        assert_eq!(nullable("INSERT INTO users (name, email, score, n, doc, meta) VALUES (:name::text, :email::text, :score::numeric, :n::int, :doc::jsonb, :meta::json)"), "name email score n doc meta");
        assert_eq!(nullable("UPDATE users SET email = CAST(:email AS text), n = :n::int, doc = :doc::json::jsonb, score = lower(:s)::numeric WHERE id = :id::int"), "email n doc s id");
        assert_eq!(nullable("UPDATE users SET (name, email) = (:name::text, :email::text) WHERE id = :id::int"), "name email id");
        assert_eq!(nullable("INSERT INTO users (name, email) SELECT :name::text, :email::text"), "name email");
        // Tested for NULL, or compared with IS NOT DISTINCT FROM: a value all the same.
        assert_eq!(nullable("SELECT id FROM users WHERE (:doc::json IS NULL OR n = :x::int) AND email IS NOT DISTINCT FROM :e AND :k::int IS NOT NULL"), "doc x e k");
        // Cast to `nullable(…)`, whatever the type, through the WITH query that selects it once
        // too: the caller may pass null. An argument of `coalesce`, first or not, is a value.
        assert_eq!(nullable("UPDATE users SET n = coalesce(:n::int, n), doc = :doc::nullable(jsonb), email = :email::nullable(text), name = coalesce(name, :e) WHERE id = :id::int"), "n doc? email? e id");
        assert_eq!(nullable("UPDATE users SET name = coalesce(CAST(:name AS text), name), meta = coalesce(:meta, meta) WHERE id = :id"), "name meta id");
        assert_eq!(nullable("WITH input AS (SELECT :q::nullable(timestamp with time zone) AS q) SELECT id FROM users, input WHERE input.q IS NULL OR name = input.q::text"), "q?");
        assert_eq!(nullable("WITH input AS (SELECT :q::text AS q) SELECT id FROM users, input WHERE name = coalesce(input.q, name)"), "q");
        // Cast to `nullable(…)` and written whole to a column that refuses null, by its NOT NULL,
        // a CHECK or a domain: an error at the parameter, whose null the database would refuse.
        let sql = "INSERT INTO users (name, nick, mail, email) VALUES (:name::nullable(text), :nick::nullable(text), :mail::nullable(text), :email::nullable(text))";
        let refused = analyzed(sql);
        let at = |d: &crate::api::Diagnostic| (sql[d.start..d.start + d.length].to_string(), d.message.clone(), d.code);
        let said = |p: &str, column: &str| format!("The parameter {p} is cast to nullable(…), but it is written to users.{column}, which refuses null: cast it to its type alone.");
        assert_eq!(refused.diagnostics.iter().map(at).collect::<Vec<_>>(), [
            (":name::nullable(text)".to_string(), said(":name", "name"), crate::structured::CODE),
            (":nick::nullable(text)".to_string(), said(":nick", "nick"), crate::structured::CODE),
            (":mail::nullable(text)".to_string(), said(":mail", "mail"), crate::structured::CODE),
        ]);
        // Written whole by the one SELECT that feeds the INSERT, as a VALUES item is.
        let sql = "INSERT INTO users (name, email) SELECT :name::nullable(text), :email::nullable(text)";
        let refused = analyzed(sql);
        let at = |d: &crate::api::Diagnostic| (sql[d.start..d.start + d.length].to_string(), d.message.clone(), d.code);
        assert_eq!(refused.diagnostics.iter().map(at).collect::<Vec<_>>(), [(":name::nullable(text)".to_string(), said(":name", "name"), crate::structured::CODE)]);
    }

    #[test]
    fn postgres_19_syntax_is_read_by_the_parser() {
        let unparsed = Some("the statement did not parse locally");
        let repack = replay_users("REPACK users", &[]);
        assert_eq!((repack.cardinality, repack.columns.len()), (Cardinality::None, 0));
        assert_ne!(repack.cardinality_reason.as_deref(), unparsed);
        for query in ["SELECT FROM users ORDER BY first_value(id) IGNORE NULLS OVER ()", "(SELECT FROM users ORDER BY first_value(id) IGNORE NULLS OVER ())"] {
            let a = replay_users(query, &[]);
            assert_eq!((a.cardinality, a.columns.len()), (Cardinality::Many, 0), "{query}");
            assert_ne!(a.cardinality_reason.as_deref(), unparsed, "{query}");
        }
        let window = replay_users("SELECT first_value(id) IGNORE NULLS OVER (ORDER BY id) AS f FROM users", &["f"]);
        assert_eq!(window.cardinality, Cardinality::Many);
        assert_ne!(window.cardinality_reason.as_deref(), unparsed);
        // An alias an older Postgres reads with no `AS`.
        let alias = replay_users("SELECT id ignore FROM users", &["ignore"]);
        assert_eq!(alias.cardinality, Cardinality::Many);
        assert_ne!(alias.cardinality_reason.as_deref(), unparsed);
    }

    #[test]
    fn a_statement_at_the_depth_bound_is_analyzed_whole_and_one_past_it_falls_back_to_the_describe() {
        // From a thread with a small stack, as a tokio worker or a Postgres backend may call: the
        // parse, the walks of the expression rules, the row-count proof and the JSON shapes all run
        // on the engine's own stack.
        let small = |sql: String| std::thread::scope(|s| std::thread::Builder::new().stack_size(256 << 10).spawn_scoped(s, move || replay_users(&sql, &["x"])).unwrap().join().unwrap());
        for &(shape, n) in crate::stack::BOUNDS {
            // Keyed where the shape leaves the WHERE free, so the proof has something to prove
            // (`replay_users` types `$1` as text and `$2` as int).
            let sql = crate::stack::nested(shape, n);
            let keyed = !sql.contains(" where ");
            let at = small(if keyed { format!("{sql} where name = :name and id = :id") } else { sql });
            // The key proves at most one row, but for `json_build_object`, which this replay's
            // catalog does not hold.
            let rows = if keyed && shape != "json" { "at_most_one" } else { "many" };
            assert_eq!((at.kind, at.cardinality.as_str()), (Some(StatementKind::Select), rows), "{shape} at {n}: {:?}", at.cardinality_reason);
            let past = small(crate::stack::nested(shape, n + 1));
            assert_eq!((past.kind, past.cardinality), (None, Cardinality::Many), "{shape} at {}", n + 1);
            assert_eq!(past.cardinality_reason.as_deref(), Some("the statement did not parse locally"));
            assert!(past.columns.iter().all(|c| c.nullable), "{shape} at {}", n + 1);
            assert!(past.diagnostics.is_empty(), "{:?}", past.diagnostics);
            assert_eq!(past.notes, vec![crate::analyze::too_deep_note()], "{shape} at {}", n + 1);
            assert!(at.notes.is_empty(), "{shape} at {n}: {:?}", at.notes);
        }
    }

    #[test]
    fn every_analysis_over_the_same_trust_answer_reads_one_trust() {
        let asked: HashMap<String, Answer> = HashMap::new();
        let host = Host::new(&asked);
        assert!(trust(&host).is_none());
        let needs = host.needs();
        let [crate::api::Need::Query { id, .. }] = needs.as_slice() else { panic!("one query, not {needs:?}") };
        let answer = || Answer::Rows { rows: vec![vec![json!("opaque f"), json!("lower"), Value::Null, json!(1), json!(8)]].into() };
        let answers = HashMap::from([(id.clone(), answer())]);
        // Each round's session, and a later statement's over the answers it was given, which share the rows.
        let (round, later, copied) = (Session::default(), Session::default(), answers.clone());
        let read = round.trust(&Host::new(&answers)).unwrap();
        assert!(read.shadowed.contains("lower") && std::ptr::eq(read, later.trust(&Host::new(&copied)).unwrap()));
        // The same rows answered again are read again.
        let (again, refreshed) = (Session::default(), HashMap::from([(id.clone(), answer())]));
        let fresh = again.trust(&Host::new(&refreshed)).unwrap();
        assert!(!std::ptr::eq(read, fresh) && fresh.shadowed == read.shadowed);
    }

    fn version_row(version: u32) -> Vec<Value> {
        vec![json!("version"), json!(version.to_string()), Value::Null, Value::Null, Value::Null]
    }

    #[test]
    fn a_strict_json_aggregate_needs_a_server_that_has_it() {
        let before = trust_of(Ok(&[version_row(150000), vec![json!("opaque f"), json!("jsonb_agg_strict"), Value::Null, json!(1), json!(0)], vec![json!("opaque f"), json!("jsonb_object_agg_strict"), Value::Null, json!(2), json!(0)]]));
        let since = trust_of(Ok(&[version_row(160000)]));
        for (name, arity) in [("json_agg_strict", 1), ("jsonb_agg_strict", 1), ("json_object_agg_strict", 2), ("jsonb_object_agg_strict", 2)] {
            assert!(!before.builtin(name) && !before.aggregates(name, arity));
            assert!(since.builtin(name) && since.aggregates(name, arity));
        }
        assert!(before.builtin("jsonb_agg") && !before.sql_json_aggregates());
        assert!(!since.aggregates("jsonb_object_agg", 1) && since.aggregates("jsonb_object_agg", 2));
        assert!(!since.empty_json_array() && trust_of(Ok(&[version_row(190000)])).empty_json_array());
    }

    #[test]
    fn the_trust_query_says_whether_the_server_casts_a_jsonb_null() {
        let read = |rows: Result<Vec<Vec<Value>>, DbError>| {
            let mut answers: HashMap<String, Answer> = HashMap::new();
            let host = Host::new(&answers);
            assert!(trust(&host).is_none());
            let needs = host.needs();
            let [crate::api::Need::Query { id, sql, .. }] = needs.as_slice() else { panic!("one query, not {needs:?}") };
            assert_eq!(sql, TRUST_QUERY);
            answers.insert(id.clone(), match rows {
                Ok(rows) => Answer::Rows { rows: rows.into() },
                Err(error) => Answer::Error { error },
            });
            trust(&Host::new(&answers)).unwrap()
        };
        let row = |tag: &str, name: Value| vec![json!(tag), name, Value::Null, Value::Null, Value::Null];
        let shadow = vec![json!("opaque f"), json!("lower"), Value::Null, json!(1), json!(8)];
        // Before 18 a cast of a JSON null raises an error where 18 returns an SQL NULL.
        let before = read(Ok(vec![shadow.clone(), row("cast", json!("int4")), version_row(170000)]));
        assert!(before.jsonb_casts_raise);
        assert!(before.shadowed.contains("lower") && before.cast_targets.as_ref().unwrap().contains("int4"));
        assert!(!before.shadowed.contains("version") && !before.cast_targets.as_ref().unwrap().contains("version"));
        let later = read(Ok(vec![shadow, row("cast", json!("int4")), version_row(180000)]));
        assert!(!later.jsonb_casts_raise && later.overloads.is_some());
        // A database that holds no nondeterministic collation says so with one row.
        assert!(!later.deterministic_only && read(Ok(vec![row("deterministic", Value::Null)])).deterministic_only);
        // One where a user's implicit cast converts some type to `path` names those types.
        let path_cast = vec![json!("path cast"), Value::Null, json!([25]), Value::Null, Value::Null];
        assert!(later.paths_cast_from.is_empty() && read(Ok(vec![path_cast])).paths_cast_from == [25]);
        // A server that refuses the query shadows every name, and no cast keeps its argument's
        // nullability.
        let refused = read(Err(DbError { message: "permission denied".into(), code: None, position: None }));
        assert!(refused.shadowed.contains("=") && refused.shadowed.contains("count") && refused.overloads.is_none());
        assert!(refused.cast_targets.as_ref().unwrap().is_empty() && !refused.deterministic_only);
    }

    #[test]
    fn a_position_the_parse_reports_is_an_offset_in_the_text_it_read() {
        // Postgres's parser leaves comments out of what it parses; a location is still an offset in
        // the text with them, which is where a diagnostic is put.
        let sql = "/* upsert */ INSERT INTO bar (id, name) -- the row\n VALUES ($1, $2) /* é */ ON CONFLICT (name) DO NOTHING";
        let target = conflict_targets(sql).into_iter().next().expect("a target");
        assert_eq!(&sql[target.start..target.start + 6], "(name)");
        let compare = "SELECT 1 /* é */ FROM bar -- by name\n WHERE name = $1 AND /* id */ id > $2";
        let at = |needle: &str| compare[..compare.find(needle).unwrap()].chars().count() + 1;
        assert_eq!(analyze::params_at_position(compare, at("= $1")), [1]);
        assert_eq!(analyze::params_at_position(compare, at("$2")), [2]);
        assert_eq!(analyze::params_at_position(compare, at("> $2")), [2]);
    }

    #[test]
    fn a_probe_that_reads_as_its_own_leaf_ends() {
        // `u` is a whole-row leaf, and in its leaf probe `SELECT u AS a0 FROM users u` it is one
        // again: without a guard the probe would probe itself without end.
        let analysis = replay("SELECT u AS whole FROM users u");
        assert_eq!(analysis.columns.len(), 1);
    }

    #[test]
    fn a_round_names_the_same_needs_however_the_parse_orders_its_tables() {
        // The parser's walk lists a statement's tables in hash order, which differs between parses; a
        // need that carried that order would be new every round and the replay would not settle.
        let sql = "SELECT a.x FROM alpha a JOIN beta b ON b.id = a.id JOIN gamma g ON g.id = b.id JOIN delta d ON d.id = g.id";
        let answers: HashMap<String, Answer> = HashMap::new();
        let round = || {
            let host = Host::new(&answers);
            assert!(analyze(sql, &host).is_none());
            host.needs()
        };
        let first = round();
        for _ in 0..16 {
            assert_eq!(round(), first);
        }
    }

    #[test]
    fn a_recursive_with_query_is_settled_from_its_own_arms() {
        // The UNION ALL sits inside the WITH query, so the statement's provenance is not to be
        // trusted, but the column read from the query takes what the query's own probe proves:
        // `1` is never null, and `n + 1` is not once `n < 5` holds.
        let seq = replay("WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < 5) SELECT n FROM seq");
        assert_eq!(seq.columns.iter().map(|c| c.nullable).collect::<Vec<_>>(), vec![false]);
        // `b` starts NULL and `a` takes it over: the fixed point proves neither.
        let pair = replay("WITH RECURSIVE pair(a, b) AS (SELECT 1, NULL::int UNION ALL SELECT b, b FROM pair WHERE a < 3) SELECT a, b FROM pair");
        assert_eq!(pair.columns.iter().map(|c| c.nullable).collect::<Vec<_>>(), vec![true, true]);
    }

    /// A server with the docs' tables, `users (id int primary key, name text not null)`, `posts (id
    /// int primary key, user_id int, title text not null)` and `events (id int primary key, kind
    /// text not null check (kind in ('click', 'key')), note text)`, that describes a statement by
    /// its text: `describe` gives each result column's name, type and provenance.
    fn replay_docs(sql: &str, describe: &dyn Fn(&str) -> Vec<RawColumn>) -> Analysis {
        let analysis = replay_docs_with(describe, &|host| analyze(sql, host));
        assert!(analysis.diagnostics.is_empty(), "{sql}: {:?}", analysis.diagnostics);
        analysis
    }

    fn replay_docs_with<T>(describe: &dyn Fn(&str) -> Vec<RawColumn>, run: &dyn Fn(&Host) -> Lazy<T>) -> T {
        let mut answers: HashMap<String, Answer> = HashMap::new();
        let composite = |oid: u32, name: &str, rel: u32, fields: &[(&str, u32, bool)]| {
            vec![
                json!(oid), json!(name), json!("c"), json!(0), json!(0), Value::Null, json!(name),
                json!(fields.iter().map(|f| f.0).collect::<Vec<_>>()), json!(fields.iter().map(|f| f.1).collect::<Vec<_>>()), json!(fields.iter().map(|f| f.2).collect::<Vec<_>>()),
                json!(rel), json!((1..=fields.len() as i32).collect::<Vec<_>>()),
            ]
        };
        let tables: [(u32, u32, &str, Vec<(&str, u32, bool)>); 3] = [
            (16400, 90001, "users", vec![("id", 23, true), ("name", 25, true)]),
            (16410, 90002, "posts", vec![("id", 23, true), ("user_id", 23, false), ("title", 25, true)]),
            (16420, 90003, "events", vec![("id", 23, true), ("kind", 25, true), ("note", 25, false)]),
        ];
        for _ in 0..64 {
            let host = Host::new(&answers);
            if let Some(done) = run(&host) {
                return done;
            }
            for need in host.needs() {
                match need {
                    crate::api::Need::Describe { id, sql } => {
                        answers.insert(id, Answer::Describe { describe: RawDescribe { params: vec![], columns: describe(&sql) } });
                    }
                    crate::api::Need::Query { id, sql, .. } => {
                        let rows = match sql.as_str() {
                            q if q == RELATION_COLUMNS_QUERY.sql() => tables
                                .iter()
                                .flat_map(|(rel, _, name, fields)| fields.iter().enumerate().map(move |(i, f)| vec![json!(rel), json!(name), json!(i + 1), json!(f.2), Value::Null, json!(f.0), json!(f.2)]))
                                .collect(),
                            q if q == TYPE_QUERY || q == RELATION_TYPES_QUERY.sql() => tables.iter().map(|(rel, oid, name, fields)| composite(*oid, name, *rel, fields)).collect(),
                            CHECKS_QUERY => vec![vec![json!(16420), json!(2), json!("kind"), json!("kind = ANY (ARRAY['click'::text, 'key'::text])"), Value::Null, Value::Null, Value::Null]],
                            _ => vec![],
                        };
                        answers.insert(id, Answer::Rows { rows: rows.into() });
                    }
                }
            }
        }
        panic!("the replay did not converge");
    }

    #[test]
    fn the_row_count_catalog_reads_a_view_by_the_keys_its_statement_keeps() {
        // A host that runs the proof itself asks for the catalog of the relations a statement
        // reads; a view among them comes with its defining statement and the keys of the tables it
        // reads, through a view over a view too.
        // `c_v` reads `x`, which reads `y`, which reads `todos`; `a_v` reads `y` and `z`, so which
        // prefetch asks for `y` turns on how much of `c_v`'s chain is known yet.
        let views = [
            (16500, "recent_todos", " SELECT open_todos.id, open_todos.title FROM open_todos;"),
            (16490, "open_todos", " SELECT todos.id, todos.title FROM todos WHERE NOT todos.done;"),
            (16510, "a_v", " SELECT y.id, y.title FROM y JOIN z ON z.id = y.id;"),
            (16520, "c_v", " SELECT x.id, x.title FROM x;"),
            (16530, "x", " SELECT y.id, y.title FROM y;"),
            (16540, "y", " SELECT todos.id, todos.title FROM todos;"),
            (16480, "todos", ""),
            (16550, "z", ""),
        ];
        let settle = |relations: &[&str]| -> Catalog {
            let relations: Vec<String> = relations.iter().map(|r| r.to_string()).collect();
            let mut answers = HashMap::new();
            for _ in 0..16 {
                let host = Host::new(&answers);
                if let Some(catalog) = catalog(&host, &[], &relations) {
                    return catalog;
                }
                for need in host.needs() {
                    let crate::api::Need::Query { id, sql, params, .. } = need else { panic!("the catalog asks for no describe") };
                    let named = |name: &str| params[0] == name;
                    let rows = match sql.as_str() {
                        q if q == RELATION_COLUMNS_QUERY.sql() => views
                            .iter()
                            .filter(|(_, name, _)| named(name))
                            .map(|(oid, name, definition)| vec![json!(oid), json!(name), json!(1), json!(true), if definition.is_empty() { Value::Null } else { json!(definition) }, json!("id"), json!(true)])
                            .collect(),
                        q if q == cardinality::UNIQUE_KEYS_QUERY.sql() && named("todos") => vec![vec![json!("todos"), json!(["id"]), json!([null]), Value::Null]],
                        _ => vec![],
                    };
                    answers.insert(id, Answer::Rows { rows: rows.into() });
                }
            }
            panic!("the catalog did not settle");
        };
        let names = |c: &Catalog| c.views.keys().map(String::as_str).collect::<std::collections::BTreeSet<_>>().into_iter().map(String::from).collect::<Vec<_>>();
        let at_most_one = |sql: &str, c: &Catalog| cardinality::at_most_one(sql, reylo_engine_core::dialect::Dialect::Postgres, &Trust::default(), c);
        let catalog = settle(&["recent_todos"]);
        assert_eq!(names(&catalog), ["open_todos", "recent_todos"]);
        assert_eq!(catalog.unique_keys.get("todos"), Some(&vec![vec!["id".to_string()]]));
        assert_eq!(at_most_one("SELECT title FROM recent_todos WHERE id = $1", &catalog), Ok(()));
        assert!(at_most_one("SELECT title FROM recent_todos WHERE title = $1", &catalog).is_err());
        let catalog = settle(&["a_v", "c_v"]);
        assert_eq!(names(&catalog), ["a_v", "c_v", "x", "y"]);
        assert_eq!(at_most_one("SELECT title FROM c_v WHERE id = $1", &catalog), Ok(()));
    }

    #[test]
    fn a_star_of_a_reading_is_its_tables_columns_by_that_reading() {
        let names = |name: &str| (name == "users").then(|| vec!["id".to_string(), "name".to_string(), "email".to_string()]);
        let width = Tables { width: &|name: &str| (name == "users").then_some(3), names: &names };
        let users = |nulled: bool| Some(("users".to_string(), nulled));
        assert_eq!(aliased_columns("select a.*, b.name from users a left join users b on b.id > a.id", 4, &width), [users(false), users(false), users(false), users(true)]);
        assert_eq!(aliased_columns("select a.name, b.* from users a left join users b on b.id > a.id", 4, &width), [users(false), users(true), users(true), users(true)]);
        assert_eq!(aliased_columns("select a.*, b.* from users a full join users b on b.id = a.id", 6, &width), [users(true), users(true), users(true), users(true), users(true), users(true)]);
        // A bare star, a star of an item whose width is not known, and a count that does not add up say nothing.
        assert_eq!(aliased_columns("select * from users a left join users b on b.id > a.id", 6, &width), [users(false), users(false), users(false), users(true), users(true), users(true)]);
        assert_eq!(aliased_columns("select b.name, * from users a right join users b on b.id > a.id", 7, &width), [users(false), users(true), users(true), users(true), users(false), users(false), users(false)]);
        assert!(aliased_columns("select * from users a left join users b using (id)", 5, &width).is_empty());
        assert_eq!(aliased_columns("select * from users a, (select 1) b", 4, &width), [users(false), users(false), users(false), None]);
        assert!(aliased_columns("select * from other.users a left join users b on true", 6, &width).is_empty());
        assert!(aliased_columns("select p.*, a.name from users a left join posts p on p.user_id = a.id", 4, &width).is_empty());
        assert!(aliased_columns("select a.* from users a left join users b on b.id > a.id", 4, &width).is_empty());
        // `(x).*` counts as many columns as `x` has fields, and a table named with its schema may
        // be another `users`: neither may offset the count of the other.
        assert!(aliased_columns("select a.*, b.id, (b.addr).* from other.users a left join users b on true", 5, &Tables { width: &|name: &str| (name == "users").then_some(2), names: &names }).is_empty());
        assert!(aliased_columns("select a.*, b.name from other.users a left join users b on true", 4, &width).is_empty());
        assert!(aliased_columns("select a.name, (b.addr).* from users a left join users b on true", 3, &width).is_empty());
    }

    #[test]
    fn a_subquerys_column_is_the_reading_its_own_from_reads() {
        let names = |name: &str| matches!(name, "users" | "public.users").then(|| vec!["id".to_string(), "name".to_string(), "email".to_string()]);
        let width = Tables { width: &|name: &str| matches!(name, "users" | "public.users").then_some(3), names: &names };
        let users = |nulled: bool| Some(("users".to_string(), nulled));
        // A LATERAL subquery's and a derived table's bare columns, as deep as they nest, renamed
        // by the alias's column list, and nulled by an outer join on the way to them.
        assert_eq!(aliased_columns("select c.name, c.n from posts s, lateral (select u.name, 1 as n from users u where u.id = s.user_id) c", 2, &width), [users(false), None]);
        assert_eq!(aliased_columns("select c.x from (select d.name from (select u.name from users u) d) c (x)", 1, &width), [users(false)]);
        assert_eq!(aliased_columns("select c.name from posts s left join lateral (select u.name from users u) c on true", 1, &width), [users(true)]);
        assert_eq!(aliased_columns("select c.name from posts s, lateral (select u.name from posts p left join users u on u.id = p.user_id) c", 1, &width), [users(true)]);
        assert_eq!(aliased_columns("select c.* from posts s, lateral (select u.*, 2 from users u) c", 4, &width), [users(false), users(false), users(false), None]);
        assert_eq!(aliased_columns("select name from (select name from users) c", 1, &width), [users(false)]);
        // A set operation or grouping sets on the way, a WITH query's name, a name read from a
        // query around the subquery, and a name two of its columns go by say nothing of it.
        assert_eq!(aliased_columns("select c.name from (select u.name from users u union all select 'x') c", 1, &width), [None]);
        assert_eq!(aliased_columns("select c.name from (select u.name from users u group by grouping sets ((u.name), ())) c", 1, &width), [None]);
        assert_eq!(aliased_columns("with users as (select 'x' as name) select c.name from (select u.name from users u) c", 1, &width), [None]);
        assert_eq!(aliased_columns("select c.name from (with users as (select 'x' as name) select u.name from users u) c", 1, &width), [None]);
        assert_eq!(aliased_columns("select c.name from users s, lateral (select s.name from posts p) c", 1, &width), [None]);
        assert_eq!(aliased_columns("select c.name from (select u.name, lower(u.email) as name from users u) c", 1, &width), [None]);
        // A bare name in a subquery is its own table's only where the catalog says the table has
        // the column under that name: else it is a column of a query around it.
        assert_eq!(aliased_columns("select c.name from posts s, lateral (select name from users) c", 1, &width), [users(false)]);
        assert_eq!(aliased_columns("select c.name from users s, lateral (select name from users u (a, b)) c", 1, &width), [None]);
        assert_eq!(aliased_columns("select c.name from users s, lateral (select name from other.users) c", 1, &width), [None]);
        assert_eq!(aliased_columns("select c.title from posts s, lateral (select title from users) c", 1, &width), [None]);
        assert_eq!(aliased_columns("select c.name from posts s, lateral (select name from public.users) c", 1, &width), [users(false)]);
        // A star of a table inside a subquery shows its columns by the catalog's names, the first
        // ones renamed by the alias's column list.
        assert_eq!(aliased_columns("select c.name from posts s, lateral (select u.* from users u) c", 1, &width), [users(false)]);
        assert_eq!(aliased_columns("select c.a, c.name from (select u.* from users u (a)) c", 2, &width), [users(false), users(false)]);
        assert_eq!(aliased_columns("select c.id from (select u.* from users u (a)) c", 1, &width), [None]);
        assert_eq!(aliased_columns("select c.name from (select * from users u, posts p) c", 1, &width), [None]);
        // A table named with its schema is the one the catalog answers for by that name.
        assert_eq!(aliased_columns("select c.name from (select u.* from public.users u) c", 1, &width), [users(false)]);
        assert_eq!(aliased_columns("select c.name from (select u.* from other.users u) c", 1, &width), [None]);
    }

    /// The describe of the statements [`replay_docs`]'s tables answer for whole rows: the probes
    /// select the whole row as `a0`, and every other statement has one JSON column.
    fn whole_rows_describe(sql: &str) -> Vec<RawColumn> {
        let column = |name: &str, oid: u32, table: u32, attnum: i32| RawColumn { name: name.into(), oid, table, attnum, typmod: -1 };
        if sql.contains(" e AS a0") {
            vec![column("a0", 90003, 16420, 0)]
        } else if sql.contains(" p AS a0") {
            vec![column("a0", 90002, 16410, 0)]
        } else if sql.contains(" u AS a0") {
            vec![column("a0", 90001, 16400, 0)]
        } else if sql.starts_with("SELECT e,") || sql == "SELECT e FROM events e" {
            vec![column("e", 90003, 16420, 0)]
        } else {
            vec![column("rows", 3802, 0, 0)]
        }
    }

    #[test]
    fn a_tables_whole_row_is_a_row_unless_an_outer_join_nulls_it() {
        let describe = whole_rows_describe;
        let items = |sql: &str| -> (Type, bool) {
            let a = replay_docs(sql, &describe);
            match jsonshape::content(a.columns[0].ty.clone()).kind {
                TyKind::Array(array) => (array.element.ty, array.element.nullable),
                other => panic!("{sql}: {other:?}"),
            }
        };
        // A row of a table no outer join nulls is never NULL, and keeps its CHECK's union.
        let (row, nullable) = items("SELECT jsonb_agg(e ORDER BY e.id) AS rows FROM events e");
        assert!(!nullable);
        let TyKind::Struct(record) = row.kind else { panic!("{row:?}") };
        assert_eq!(record.fields[1].ty, Type::one_of(crate::pgtypes::text().named("text"), vec!["click".into(), "key".into()]));
        assert!(!record.fields[1].nullable && record.fields[2].nullable);
        // The preserved side of an outer join is a row; the nulled side is NULL where nothing matched,
        // unless a strict test of the WHERE rejects those rows.
        assert!(!items("SELECT jsonb_agg(u) AS rows FROM users u LEFT JOIN posts p ON p.user_id = u.id").1);
        assert!(items("SELECT jsonb_agg(p) AS rows FROM users u LEFT JOIN posts p ON p.user_id = u.id").1);
        assert!(!items("SELECT jsonb_agg(p) AS rows FROM users u LEFT JOIN posts p ON p.user_id = u.id WHERE p.title > ''").1);
        assert!(items("SELECT jsonb_agg(p) AS rows FROM users u LEFT JOIN posts p ON p.user_id = u.id WHERE p.title > '' OR u.id = 1").1);
        assert!(items("SELECT jsonb_agg(u) AS rows FROM users u FULL JOIN posts p ON p.user_id = u.id").1);
        // A bare read of the row keeps the union too.
        let a = replay_docs("SELECT e FROM events e", &describe);
        assert!(!a.columns[0].nullable);
        let TyKind::Struct(record) = &a.columns[0].ty.kind else { panic!("{:?}", a.columns[0].ty) };
        assert_eq!(record.fields[1].ty, Type::one_of(crate::pgtypes::text().named("text"), vec!["click".into(), "key".into()]));
    }

    #[test]
    fn a_host_that_renders_its_own_columns_reads_what_the_statement_builds_as_analyze_does() {
        for (sql, built) in [
            ("SELECT jsonb_agg(e ORDER BY e.id) AS rows FROM events e", true),
            ("SELECT jsonb_agg(p) AS rows FROM users u LEFT JOIN posts p ON p.user_id = u.id", true),
            ("SELECT e FROM events e", false),
        ] {
            let analysis = replay_docs(sql, &whole_rows_describe);
            let shaped = replay_docs_with(&whole_rows_describe, &|host| shaped(sql, host)).expect("a statement the server describes");
            assert_eq!(shaped.columns.len(), analysis.columns.len(), "{sql}");
            for (shaped, column) in shaped.columns.iter().zip(&analysis.columns) {
                match shaped {
                    Some(shaped) => assert_eq!((&shaped.ty, shaped.nullable), (&column.ty, column.nullable), "{sql}"),
                    None => assert!(!built, "{sql}: the statement builds {}", column.name),
                }
            }
            assert_eq!(shaped.columns.iter().any(Option::is_some), built, "{sql}");
        }
    }

    #[test]
    fn a_derived_table_or_a_with_query_over_a_schema_qualified_table_is_settled() {
        // A server with `users (id int not null, name text not null)` and `app.accounts (id int
        // not null, note text)`. The catalog's rows by name never match a schema-qualified name,
        // so each probe of a query over `app.accounts` asks for that relation again, while the
        // statement around it settles, and its columns' `NOT NULL` is read by oid.
        const USERS: u32 = 16400;
        const ACCOUNTS: u32 = 16600;
        let not_null: HashSet<(u32, i32)> = HashSet::from([(USERS, 1), (USERS, 2), (ACCOUNTS, 1)]);
        let column = |name: &str, oid: u32, table: u32, attnum: i32| RawColumn { name: name.into(), oid, table, attnum, typmod: -1 };
        let analyzed = |sql: &str| {
            let mut answers: HashMap<String, Answer> = HashMap::new();
            for _ in 0..64 {
                let host = Host::new(&answers);
                if let Some(a) = analyze(sql, &host) {
                    assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
                    return a.columns.into_iter().map(|c| (c.name, c.ty, c.nullable)).collect::<Vec<_>>();
                }
                for need in host.needs() {
                    match need {
                        crate::api::Need::Describe { id, sql } => {
                            let columns = if sql.contains("app.accounts") {
                                vec![column("id", 23, ACCOUNTS, 1), column("note", 25, ACCOUNTS, 2)]
                            } else {
                                vec![column("id", 23, USERS, 1), column("name", 25, USERS, 2)]
                            };
                            answers.insert(id, Answer::Describe { describe: RawDescribe { params: vec![], columns } });
                        }
                        crate::api::Need::Query { id, sql, params, .. } => {
                            let rows = match sql.as_str() {
                                q if q == RELATION_COLUMNS_QUERY.sql() && params[0] == "users" => {
                                    ["id", "name"].iter().enumerate().map(|(i, c)| vec![json!(USERS), json!("users"), json!(i + 1), json!(true), Value::Null, json!(c), json!(true)]).collect()
                                }
                                ATTNOTNULL_QUERY => {
                                    let rel: u32 = serde_json::from_value(params[0].clone()).unwrap();
                                    not_null.iter().filter(|(r, _)| *r == rel).map(|(r, a)| vec![json!(r), json!(a)]).collect()
                                }
                                _ => vec![],
                            };
                            answers.insert(id, Answer::Rows { rows: rows.into() });
                        }
                    }
                }
            }
            panic!("the replay did not converge");
        };
        let int = |name: &str, nullable: bool| (name.to_string(), Type::integer(32).named("int4"), nullable);
        let text = |name: &str, nullable: bool| (name.to_string(), crate::pgtypes::text().named("text"), nullable);
        assert_eq!(analyzed("select s.id, s.note from (select id, note from app.accounts) s"), [int("id", false), text("note", true)]);
        assert_eq!(analyzed("with a as (select id, note from app.accounts) select id, note from a"), [int("id", false), text("note", true)]);
        assert_eq!(analyzed("select s.id, s.name from (select id, name from users) s"), [int("id", false), text("name", false)]);
        assert_eq!(analyzed("with u as (select id, name from users) select id, name from u"), [int("id", false), text("name", false)]);
    }

    #[test]
    fn own_provenance_lines_up_with_the_columns() {
        let own = |sql: &str, count: usize| own_provenance(sql, analyze::analyze(sql).ok().as_ref(), count);
        let with = "WITH a AS (SELECT p.title AS t, p.title AS t2 FROM posts p UNION ALL SELECT u.email, u.email FROM users u), e AS (SELECT)";
        // A bare column of a table of the statement's own FROM is its own beside a set operation.
        assert_eq!(own(&format!("{with} SELECT a.t, u.name FROM a, users u"), 2), vec![false, true]);
        // One `*` is the columns the other targets leave: one among as many targets as columns,
        // none among more. A `*` of tables alone is their columns, its own as theirs are.
        assert_eq!(own(&format!("{with}, b AS (SELECT 1 AS n) SELECT b.*, u.name FROM b, users u"), 2), vec![false, true]);
        assert_eq!(own(&format!("{with} SELECT e.*, u.name FROM e, users u"), 1), vec![true]);
        assert_eq!(own(&format!("{with} SELECT u.*, a.t FROM a, users u"), 4), vec![true, true, true, false]);
        assert_eq!(own(&format!("{with} SELECT * FROM users u JOIN posts p ON p.user_id = u.id"), 5), vec![true; 5]);
        // Two may be two columns and none, so no position says which column a target is.
        assert_eq!(own(&format!("{with} SELECT a.*, u.name, e.* FROM a, users u, e"), 3), vec![false; 3]);
    }

    #[test]
    fn an_error_at_the_end_of_input_is_on_the_last_word() {
        for sql in ["select id from member where\n", "select id from member where", "select id from t where id = :id and\n\n"] {
            let lexed = lex::lex(sql, Dialect::Postgres).unwrap();
            let rewritten = lex::rewrite(sql, &lexed, Target::Dollar);
            let last = sql.trim_end().rsplit(' ').next().unwrap();
            for position in [rewritten.sql.trim_end().chars().count() + 1, rewritten.sql.chars().count() + 1] {
                let e = DbError { message: "syntax error at end of input".into(), code: Some("42601".into()), position: Some(position) };
                let d = db_diagnostic(sql, &rewritten, &e);
                assert_eq!(&sql[d.start..d.start + d.length], last, "{sql:?} at {position}");
            }
        }
        // A no-break space is part of a name to Postgres, and the start never lands inside one.
        let sql = "select 1 +\u{a0}-";
        let lexed = lex::lex(sql, Dialect::Postgres).unwrap();
        let rewritten = lex::rewrite(sql, &lexed, Target::Dollar);
        let d = db_diagnostic(sql, &rewritten, &DbError { message: "syntax error at end of input".into(), code: Some("42601".into()), position: Some(sql.chars().count() + 1) });
        assert_eq!(&sql[d.start..d.start + d.length], "+");
        // A position inside the text stays where it is.
        let sql = "select idd from t";
        let lexed = lex::lex(sql, Dialect::Postgres).unwrap();
        let rewritten = lex::rewrite(sql, &lexed, Target::Dollar);
        let d = db_diagnostic(sql, &rewritten, &DbError { message: "column \"idd\" does not exist".into(), code: None, position: Some(8) });
        assert_eq!(&sql[d.start..d.start + d.length], "idd");
    }

    #[test]
    fn a_column_read_as_it_is_carries_its_comment() {
        // A server with a table `users (id int, age int, email text)` and a view `adults` of
        // `SELECT id, age AS years FROM users`, with `COMMENT ON COLUMN` on `users.id`,
        // `users.age` and `adults.id`. The describe names each column's origin as Postgres does:
        // the view's own column for a read through the view, nothing for an expression.
        const USERS: u32 = 16400;
        const ADULTS: u32 = 16500;
        let definition = "SELECT id, age AS years FROM users";
        let column = |name: &str, oid: u32, table: u32, attnum: i32| RawColumn { name: name.into(), oid, table, attnum, typmod: -1 };
        let describe = |sql: &str| -> RawDescribe {
            let count = lex::lex(sql, Dialect::Postgres).map(|l| l.placeholders.len()).unwrap_or(0);
            let columns = match sql {
                "SELECT id, age, age AS years, lower(email), count(*) OVER () FROM users" => {
                    vec![column("id", 23, USERS, 1), column("age", 23, USERS, 2), column("years", 23, USERS, 2), column("lower", 25, 0, 0), column("count", 20, 0, 0)]
                }
                "SELECT id, years FROM adults" => vec![column("id", 23, ADULTS, 1), column("years", 23, ADULTS, 2)],
                s if s == definition => vec![column("id", 23, USERS, 1), column("years", 23, USERS, 2)],
                "SELECT age FROM users UNION ALL SELECT age FROM users" => vec![column("age", 23, USERS, 2)],
                "WITH a AS (SELECT id FROM users UNION ALL SELECT age FROM users) SELECT a.id, u.id AS uid FROM a, users u" => vec![column("id", 23, USERS, 1), column("uid", 23, USERS, 1)],
                "UPDATE users SET age = $1, email = $2 WHERE id = $3 RETURNING age" => vec![column("age", 23, USERS, 2)],
                _ => vec![],
            };
            RawDescribe { params: vec![23; count], columns }
        };
        let relation = |oid: u32, name: &str, columns: &[&str], view: Option<&str>| -> Vec<Vec<Value>> {
            columns.iter().enumerate().map(|(i, c)| vec![json!(oid), json!(name), json!(i + 1), json!(false), if i == 0 { json!(view) } else { Value::Null }, json!(c), json!(false)]).collect()
        };
        let comments: HashMap<(u32, i32), &str> = HashMap::from([((USERS, 1), "The user's id"), ((USERS, 2), "Age (in years)"), ((ADULTS, 1), "An adult's id\nfrom users")]);
        let analyzed = |sql: &str| {
            let mut answers: HashMap<String, Answer> = HashMap::new();
            for _ in 0..64 {
                let host = Host::new(&answers);
                if let Some(a) = analyze(sql, &host) {
                    assert!(a.diagnostics.is_empty(), "{sql}: {:?}", a.diagnostics);
                    return a;
                }
                for need in host.needs() {
                    match need {
                        crate::api::Need::Describe { id, sql } => {
                            answers.insert(id, Answer::Describe { describe: describe(&sql) });
                        }
                        crate::api::Need::Query { id, sql, params, .. } => {
                            let rows = match sql.as_str() {
                                q if q == RELATION_COLUMNS_QUERY.sql() => match params[0].as_str().unwrap() {
                                    "users" => relation(USERS, "users", &["id", "age", "email"], None),
                                    "adults" => relation(ADULTS, "adults", &["id", "years"], Some(definition)),
                                    _ => Vec::new(),
                                },
                                COMMENTS_QUERY => {
                                    let rel: u32 = serde_json::from_value(params[0].clone()).unwrap();
                                    comments.iter().filter(|((r, _), _)| *r == rel).map(|((r, a), c)| vec![json!(r), json!(a), json!(c)]).collect()
                                }
                                _ => vec![],
                            };
                            answers.insert(id, Answer::Rows { rows: rows.into() });
                        }
                    }
                }
            }
            panic!("the replay did not converge");
        };
        let columns = |sql: &str| analyzed(sql).columns.into_iter().map(|c| c.comment).collect::<Vec<_>>();
        let some = |c: &str| Some(c.to_string());
        // A column keeps its comment under an alias; an expression over it has none.
        assert_eq!(columns("SELECT id, age, age AS years, lower(email), count(*) OVER () FROM users"), [some("The user's id"), some("Age (in years)"), some("Age (in years)"), None, None]);
        // Through a view: the view's column's own comment, else the one of the column it reads.
        assert_eq!(columns("SELECT id, years FROM adults"), [some("An adult's id\nfrom users"), some("Age (in years)")]);
        // A set operation's provenance names its leftmost arm only.
        assert_eq!(columns("SELECT age FROM users UNION ALL SELECT age FROM users"), [None]);
        // Even where another column reads the column that provenance names.
        assert_eq!(columns("WITH a AS (SELECT id FROM users UNION ALL SELECT age FROM users) SELECT a.id, u.id AS uid FROM a, users u"), [None, some("The user's id")]);
        // A parameter written to a column carries the column's comment; one compared with a column
        // is typed by the server, which names no column.
        let update = analyzed("UPDATE users SET age = :age, email = :email WHERE id = :id RETURNING age");
        assert_eq!(update.columns.iter().map(|c| c.comment.clone()).collect::<Vec<_>>(), [some("Age (in years)")]);
        assert_eq!(update.params.iter().map(|p| (p.name.as_str(), p.comment.clone())).collect::<Vec<_>>(), [("age", some("Age (in years)")), ("email", None), ("id", None)]);
    }
}
