//! Expression columns, read off the SQL that computes them.
//!
//! The describe tier settles a plain column from its provenance: the table and attribute the
//! engine reports, the catalog's `NOT NULL`, the join analysis. An expression column has no
//! provenance. Postgres reports table oid 0 for `count(*)`, so there is no `attnotnull` to read,
//! and SQLite reports no declared type for it at all. The expression is in the statement,
//! though, and a small set of SQL constructs carries its own nullability and type:
//!
//! - `count(…)` is never NULL, over no rows and under `GROUP BY` alike. Every other aggregate
//!   is NULL over no rows and proves nothing, unless it always has a row: where every group of
//!   its query holds one ([`nonempty_input`]), or as a window function whose frame always holds
//!   the current row, it follows its argument.
//! - A literal other than `NULL` is never NULL.
//! - A cast, a `||`, a comparison, `AND`/`OR`/`NOT`, and (on Postgres) arithmetic are non-null
//!   when every operand is. SQLite turns a division by zero and a NaN into NULL, so it gets no
//!   arithmetic at all.
//! - `coalesce(a, b, …)` is non-null when any argument is; a `CASE` when every branch and an
//!   `ELSE` are; `EXISTS`, `IS [NOT] NULL`, `IS [NOT] TRUE` and `IS [NOT] DISTINCT FROM` never
//!   are NULL.
//! - A scalar subquery is non-null only when it is an ungrouped aggregate, which returns exactly
//!   one row, and its one column is non-null. The aggregate has to be the subquery's own: one
//!   that reads only columns of a query around it belongs to that query ([`crate::levels`]).
//! - A column reference inside an expression is a leaf. Its answer is the provenance one: the
//!   describer selects the leaves over the statement's own `FROM` as a probe and describes that,
//!   so the catalog and the outer-join degradation apply to it exactly as to a plain column.
//! - A set operation's arms are statements of their own. The describer describes each, so an arm
//!   that selects plain columns keeps their provenance, and a column is non-null when it is in
//!   every arm of a `UNION`, in either arm of an `INTERSECT`, and in the left arm of an `EXCEPT`.
//!
//! Everything else proves nothing and stays nullable, because a column typed non-null that can be
//! NULL crashes a client and a column left nullable only costs it a check. On Postgres a rule
//! also stands down when the database could resolve its operator, function, or cast to something
//! a user or an extension created ([`Trust`]): a call of a name a user also defined reads as the
//! built-in only where its operands' types resolve it to the built-in ([`crate::resolution`]),
//! which is settled once the leaf probe has typed the columns it reads ([`Expr::Call`]).
//!
//! SQLite additionally gets a type for an expression column from the same rules: `count` is
//! `int8` as on Postgres, a literal is its kind, a cast is its target, `||` is text, a comparison
//! is a boolean, and `reylo_html` is text. Postgres already describes every type, so there the
//! rules only ever settle nullability.
//!
//! SQLite has no parse tree of its own to offer, so both dialects are read with Postgres's grammar, the
//! parser `jsonshape` already reads SQLite statements with. What it cannot parse, and what parses
//! as something the rules do not recognise, proves nothing.
//!
//! This module is pure: `plan` reads the parse tree, `resolve` and `combine` turn the probes'
//! describes into answers. The describer owns the round trips.

use crate::dialect::Dialect;
use crate::types::DescribedColumn;
use crate::jsonshape::{as_select, last_string, select_text, single_target, target_named_by_with, top_context};
use crate::levels::{Columns, Level, Withs};
use crate::pgtypes::oid;
use crate::resolution::{Kind, Operand, Shared};
use crate::returning::Rows;
use crate::schema_type::JsonStep;
use syntax::postgres::protobuf::{self, node::Node as NodeEnum, Node, ParseResult, RawStmt, SelectStmt};
use reylo_engine_core::kept::{kept, kept_beside};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

/// The operators whose Postgres built-ins return a value for every pair of non-null operands (or
/// raise: a division by zero is an error, never NULL). `!=` parses as `<>`. Every built-in
/// overload of each was read in `pg_operator` on PostgreSQL 18: the pattern matches (`LIKE` is
/// `~~`, `ILIKE` `~~*`, `SIMILAR TO` and the regular expressions `~`), the bit, network and
/// shift operators, the containment and overlap of arrays, ranges, geometry, JSON and text
/// search, JSON's key tests and path deletion, and the prefix `|/`, `||/`, `@` and `~`. Not `#`,
/// whose geometric overloads (`line_interpt`, `lseg_interpt`, `box_intersect`) are NULL where
/// nothing intersects, nor `->`, `->>` and `#>>`, NULL for a missing key. One overload of `+` is
/// NULL for non-null operands: `path + path` (`path_add`) where either path is closed, which
/// [`Ty::Add`] stands down for. Of the built-in overloads of these names, it is the only one whose
/// routine the PostgreSQL 18 sources let return NULL for non-null input.
pub const POSTGRES_OPERATORS: &[&str] = &[
    "+", "-", "*", "/", "%", "||", "=", "<>", "<", ">", "<=", ">=",
    "~~", "!~~", "~~*", "!~~*", "~", "!~", "~*", "!~*",
    "&", "|", "<<", ">>", "^", "&&", "@>", "<@", "?", "?|", "?&", "#-", "|/", "||/", "@",
];
/// The operators a prefix form of is in [`POSTGRES_OPERATORS`]: the signs, the roots, absolute
/// value and bitwise not.
const POSTGRES_PREFIX_OPERATORS: &[&str] = &["-", "+", "|/", "||/", "@", "~"];
/// The pattern matches, whose result is a truth value: `LIKE`, `ILIKE`, `SIMILAR TO` and the
/// regular expressions.
const POSTGRES_MATCH_OPERATORS: &[&str] = &["~~", "!~~", "~~*", "!~~*", "~", "!~", "~*", "!~*"];
/// SQLite's: concatenation and comparison only. Its arithmetic answers NULL for a division by
/// zero and for a NaN (`1e999 - 1e999`), so no arithmetic operator is total there.
const SQLITE_OPERATORS: &[&str] = &["||", "=", "==", "<>", "!=", "<", ">", "<=", ">="];
/// The functions a rule reads by name: `count`, plus the aggregates that make a subquery
/// return exactly one row.
pub const FUNCTIONS: &[&str] = &["count", "sum", "avg", "min", "max", "json_agg", "jsonb_agg"];

/// Postgres built-ins that answer NULL only for a NULL argument: a non-null input never yields
/// NULL (an invalid one raises an error instead). Nothing here answers NULL for a valid input
/// the way `nullif`, `substring` with no match or `array_length` of an empty array do, and no
/// aggregate is here: an aggregate over no rows is NULL.
///
/// The list is by name, so a name stays here only when no overload of it answers NULL for valid
/// arguments. The ones that do are by overload in [`POSTGRES_TOTAL_FOR`], by field in
/// [`POSTGRES_DATE_PARTS`], by the type of their bounds (`substring`), or nowhere. The overloads were checked
/// against the routines that the PostgreSQL 18 sources let return NULL for non-null input
/// (typedpg derives that list from them, `builtin_nullability.rs`).
pub const POSTGRES_TOTAL: &[&str] = &[
    "initcap", "casefold", "length", "char_length", "character_length", "octet_length", "btrim", "ltrim", "rtrim", "md5", "hashtext", "hashtextextended",
    "reverse", "repeat", "replace", "left", "right", "lpad", "rpad", "translate", "ascii", "chr", "split_part", "strpos", "starts_with",
    "regexp_replace", "quote_ident", "quote_literal", "encode", "decode", "convert_to", "convert_from", "sha224", "sha256", "sha384", "sha512", "pg_column_size", "to_hex", "to_timestamp", "to_date", "uuidv7",
    "abs", "round", "floor", "ceil", "ceiling", "trunc", "sign", "sqrt", "cbrt", "exp", "ln", "log", "power", "mod",
    "date_trunc", "date_bin", "age", "make_date", "make_timestamp", "make_timestamptz", "nextval",
    // `make_interval` and `make_time` raise for a value out of range; `x AT TIME ZONE z` and `x AT
    // LOCAL` call `timezone`, which keeps an infinite timestamp infinite and raises for an unknown
    // zone. `position(a IN b)` is `strpos`, and every overload of `substr` takes integer bounds.
    "make_interval", "make_time", "timezone", "position", "substr",
    // A range's or a multirange's tests of itself: an empty one is no bound's, never NULL.
    "isempty", "lower_inc", "upper_inc", "lower_inf", "upper_inf",
    // The advisory locks, which wait or answer whether they took or let go of the lock.
    "pg_advisory_lock", "pg_advisory_lock_shared", "pg_advisory_unlock", "pg_advisory_unlock_shared",
    "pg_advisory_xact_lock", "pg_advisory_xact_lock_shared", "pg_try_advisory_lock", "pg_try_advisory_lock_shared",
    "pg_try_advisory_xact_lock", "pg_try_advisory_xact_lock_shared",
    "cardinality", "array_to_string", "array_append", "array_prepend", "array_cat", "array_remove",
    "to_json", "to_jsonb", "row_to_json", "array_to_json", "json_typeof", "jsonb_typeof", "json_strip_nulls", "jsonb_strip_nulls", "jsonb_pretty",
    // What `x SIMILAR TO p` and `x LIKE p ESCAPE e` call on their pattern.
    "similar_to_escape", "like_escape",
];
/// Defines [`POSTGRES_NO_ARGUMENT_NEVER_NULL`], the names, and the type each returns from one
/// list, so that neither is kept apart from the other.
macro_rules! no_argument_never_null {
    ($(($name:literal, $ty:expr)),* $(,)?) => {
        /// Postgres built-ins of no argument that never answer NULL, each with the type it returns: the
        /// server's version, start and settings, the session's process, database, encoding and trigger
        /// depth, the transaction's id and snapshot, which a call takes where there is none yet, and the
        /// write-ahead log's position, which raises rather than answering NULL on a standby. Every other
        /// built-in of no argument is in `oracle/overloads.txt` with why it is not here: some answer NULL
        /// (`current_schema()` where no schema of the search path exists, `pg_current_xact_id_if_assigned()`
        /// before a write, `inet_client_addr()` over a Unix socket), and the rest return a row or a set,
        /// or read a statistics view's counters.
        pub const POSTGRES_NO_ARGUMENT_NEVER_NULL: &[&str] = &[$($name),*];
        /// The type each of [`POSTGRES_NO_ARGUMENT_NEVER_NULL`] returns.
        const NO_ARGUMENT_TYPES: &[(&str, u32)] = &[$(($name, $ty)),*];
    };
}
no_argument_never_null! {
    ("version", oid::TEXT), ("pg_backend_pid", oid::INT4), ("current_database", oid::NAME), ("pg_advisory_unlock_all", VOID),
    ("txid_current", oid::INT8), ("pg_current_xact_id", XID8), ("txid_current_snapshot", TXID_SNAPSHOT), ("pg_current_snapshot", PG_SNAPSHOT),
    ("pg_export_snapshot", oid::TEXT), ("lastval", oid::INT8), ("pg_trigger_depth", oid::INT4), ("pg_my_temp_schema", OID),
    ("pi", oid::FLOAT8), ("timeofday", oid::TEXT), ("getpgusername", oid::NAME), ("getdatabaseencoding", oid::NAME), ("pg_client_encoding", oid::NAME),
    ("get_current_ts_config", REGCONFIG), ("unicode_version", oid::TEXT), ("pg_postmaster_start_time", oid::TIMESTAMPTZ),
    ("pg_conf_load_time", oid::TIMESTAMPTZ), ("pg_is_in_recovery", oid::BOOL), ("pg_is_wal_replay_paused", oid::BOOL),
    ("pg_get_wal_replay_pause_state", oid::TEXT), ("pg_current_wal_lsn", PG_LSN), ("pg_current_wal_insert_lsn", PG_LSN),
    ("pg_current_wal_flush_lsn", PG_LSN), ("pg_switch_wal", PG_LSN), ("pg_log_standby_snapshot", PG_LSN), ("pg_jit_available", oid::BOOL),
    ("pg_numa_available", oid::BOOL), ("pg_notification_queue_usage", oid::FLOAT8), ("pg_reload_conf", oid::BOOL), ("pg_rotate_logfile", oid::BOOL),
    ("pg_replication_origin_session_is_setup", oid::BOOL), ("pg_event_trigger_table_rewrite_oid", OID),
    ("pg_event_trigger_table_rewrite_reason", oid::INT4)
}
/// The types of [`POSTGRES_NO_ARGUMENT_NEVER_NULL`] the build names nowhere else.
const OID: u32 = 26;
const VOID: u32 = 2278;
const TXID_SNAPSHOT: u32 = 2970;
const PG_LSN: u32 = 3220;
const REGCONFIG: u32 = 3734;
const PG_SNAPSHOT: u32 = 5038;
const XID8: u32 = 5069;
/// The type a built-in of [`POSTGRES_NO_ARGUMENT_NEVER_NULL`] returns, where `name` is one.
fn no_argument_never_null(name: &str) -> Option<u32> {
    NO_ARGUMENT_TYPES.iter().find(|(n, _)| *n == name).map(|(_, ty)| *ty)
}
/// Postgres built-ins that are [`POSTGRES_TOTAL`] in their form of one argument only:
/// `current_setting(name)` raises for a setting that does not exist, where `current_setting(name,
/// missing_ok)` answers NULL for it.
pub const POSTGRES_TOTAL_ONE_ARGUMENT: &[&str] = &["current_setting"];
/// Whether a call of the built-in set-returning function `name` with `arity` arguments returns one
/// value per row that is never NULL, as a select list's target: a function of [`FROM_FUNCTIONS`]
/// of one column that is never NULL, by a count of arguments it takes. A NULL argument leaves a
/// strict function that returns a set with no row rather than a NULL one.
pub(crate) fn never_null_series(name: &str, arity: usize) -> bool {
    FROM_FUNCTIONS.iter().any(|(n, min, max, shown)| *n == name && (*min..=*max).contains(&arity) && matches!(shown, [(_, false)]))
}
/// `extract(field FROM x)` and `date_part(field, x)`: NULL for an infinite timestamp, date or
/// interval, unless the field grows with time, for which they answer an infinity. Those fields,
/// by the names the server takes for them, are total on every source; any other is total where the
/// source is a time of day, which has no infinity.
pub const POSTGRES_DATE_PARTS: &[&str] = &["extract", "date_part"];
/// The functions that read JSON at a path, as `#>` and `#>>` do ([`Reader::extract_path`]).
const POSTGRES_JSON_PATHS: &[&str] = &["json_extract_path", "jsonb_extract_path", "json_extract_path_text", "jsonb_extract_path_text"];
const MONOTONIC_FIELDS: &[&str] = &["year", "years", "decade", "decades", "century", "centuries", "millennium", "millennia", "epoch"];
/// `time` and `timetz`, the sources of `extract` that have no infinity.
const TIMES_OF_DAY: &[u32] = &[oid::TIME, TIMETZ];
const TIMETZ: u32 = 1266;
/// The integer types, whose bounds `substring(x FROM n FOR m)` takes; its other overloads take a
/// pattern and are NULL where it does not match.
const INTEGER_TYPES: &[u32] = &[oid::INT2, oid::INT4, oid::INT8];
/// The ordered-set aggregates that are NULL only over no row or no non-null value to order, or for
/// a NULL fraction: where every group holds a row ([`nonempty_input`]), they follow their arguments.
pub const POSTGRES_ORDERED_SET: &[&str] = &["percentile_cont", "percentile_disc", "mode"];
/// The window functions that read their argument at a row of the frame: non-null where the frame
/// always holds a row and the argument is non-null. `nth_value` reads a row the frame may lack.
pub const POSTGRES_FRAME_VALUES: &[&str] = &["first_value", "last_value"];
/// `enum_range`, which answers an array of an enum's labels in order, never NULL nor holding one,
/// whatever its arguments (which only say the type, and the bounds where they are not NULL).
pub const POSTGRES_ENUM_RANGE: &str = "enum_range";
/// The constructors of the built-in range types, each named as its type, with the type's oid: a
/// NULL bound is an unbounded end and a NULL flags argument an error, so a call answers a range
/// whatever its arguments. A range type of a user's has a constructor of its name too, which is
/// a function of the user's.
pub const POSTGRES_RANGE_CONSTRUCTORS: &[(&str, u32)] = &[("int4range", 3904), ("numrange", 3906), ("tsrange", 3908), ("tstzrange", 3910), ("daterange", 3912), ("int8range", 3926)];
/// The constructors of the built-in multirange types, each named as its type, with the type's
/// oid: of no argument the empty one, and of ranges, or of an array of them, NULL for a NULL
/// argument and an error for a NULL range among them.
pub const POSTGRES_MULTIRANGE_CONSTRUCTORS: &[(&str, u32)] =
    &[("int4multirange", 4451), ("nummultirange", 4532), ("tsmultirange", 4533), ("tstzmultirange", 4534), ("datemultirange", 4535), ("int8multirange", 4536)];

/// The type a built-in range or multirange constructor returns, where `name` and `arity` are
/// one's.
fn constructed(name: &str, arity: usize) -> Option<(u32, bool)> {
    if let Some((_, oid)) = POSTGRES_RANGE_CONSTRUCTORS.iter().find(|(n, _)| *n == name) {
        return matches!(arity, 2 | 3).then_some((*oid, true));
    }
    let (_, oid) = POSTGRES_MULTIRANGE_CONSTRUCTORS.iter().find(|(n, _)| *n == name)?;
    (arity <= 1).then_some((*oid, arity == 0))
}
/// Whether `name` is one of the set-returning functions among the ones the rules read: those of
/// [`FROM_FUNCTIONS`], and `unnest`. A target that calls one may be no row or several
/// ([`one_value`]).
fn set_returning(name: &str) -> bool {
    name == "unnest" || FROM_FUNCTIONS.iter().any(|(n, ..)| *n == name)
}
/// Built-in types none of which is an array: the cast targets [`POSTGRES_CASTS`] names.
const POSTGRES_SCALARS: &[u32] = &[
    oid::TEXT, oid::VARCHAR, oid::BPCHAR, oid::NAME, oid::INT2, oid::INT4, oid::INT8, oid::NUMERIC, oid::FLOAT4, oid::FLOAT8, oid::BOOL,
    oid::UUID, oid::BYTEA, oid::DATE, oid::TIME, oid::TIMESTAMP, oid::TIMESTAMPTZ, oid::INTERVAL, oid::JSON, oid::JSONB, MONEY, 600, 601, PATH, 603, 604,
    628, 718,
];
/// Postgres built-ins that are [`POSTGRES_TOTAL`] only for some types of their first argument:
/// `lower` and `upper` of an empty or unbounded range are NULL, and so is `to_char` of an
/// `'infinity'` timestamp or interval, while their text and number overloads never are. A first
/// argument whose type the build cannot name proves nothing.
pub const POSTGRES_TOTAL_FOR: &[(&str, &[u32])] = &[("lower", TEXT_TYPES), ("upper", TEXT_TYPES), ("to_char", NUMBER_TYPES)];
/// The string types the text overloads take, as a leaf or a cast reports them.
const TEXT_TYPES: &[u32] = &[oid::TEXT, oid::VARCHAR, oid::BPCHAR, oid::NAME];
/// The number types `to_char`'s number overloads take.
const NUMBER_TYPES: &[u32] = &[oid::INT2, oid::INT4, oid::INT8, oid::NUMERIC, oid::FLOAT4, oid::FLOAT8];
/// The number types in the order each converts implicitly to the ones after it ([`Ty::Common`]).
const NUMBER_ORDER: [u32; 6] = [oid::INT2, oid::INT4, oid::INT8, oid::NUMERIC, oid::FLOAT4, oid::FLOAT8];
/// `money`, which `sum` returns over itself ([`Ty::Sum`]).
const MONEY: u32 = 790;
/// The [`POSTGRES_TOTAL`] functions that return `jsonb`, which the cast rule below asks about.
const POSTGRES_JSONB: &[&str] = &["to_jsonb", "jsonb_strip_nulls"];
/// The cast targets `jsonb` has a cast function to. Since PostgreSQL 18 each answers SQL NULL
/// for a JSON null (`'null'::jsonb::int`), where 17 and earlier raised an error: on 18 a cast to
/// one of them keeps its argument's nullability only where the argument is no `jsonb` value
/// ([`Trust::jsonb_casts_raise`] says which server it is).
const POSTGRES_JSONB_NULL_CASTS: &[&str] = &["bool", "numeric", "int2", "int4", "int8", "float4", "float8"];
/// The first oid a database assigns to an object of its own (`FirstNormalObjectId`): a type from
/// there on may be a domain over any type.
const FIRST_USER_OID: u32 = 16384;
/// Postgres built-ins that never answer NULL, whatever their arguments: the clock and random
/// functions, the constructors that turn a NULL argument into an empty string or a JSON null,
/// `set_config`, which answers the setting it leaves and resets one given NULL, and `enum_first` and `enum_last`, whose argument only says the enum, and which raise for an enum
/// with no label. A `VARIADIC` call is read as nothing, since `concat(VARIADIC NULL::text[])` is NULL.
/// `uuidv4` is PostgreSQL 18's; `uuidv7` is NULL for a NULL shift, so it is in [`POSTGRES_TOTAL`],
/// and never NULL without one.
pub const POSTGRES_NEVER_NULL: &[&str] = &[
    "now", "clock_timestamp", "statement_timestamp", "transaction_timestamp", "gen_random_uuid", "uuidv4", "random",
    "concat", "quote_nullable", "num_nulls", "num_nonnulls", "set_config",
    "json_build_object", "json_build_array", "jsonb_build_object", "jsonb_build_array", "enum_first", "enum_last",
];
/// The type a never-null built-in of [`POSTGRES_NEVER_NULL`] returns, where it is the one type
/// whatever the arguments: none is an array, so an array built of its values holds no NULL
/// element (`array_agg(now())`). `random` of no argument is a `float8`.
fn never_null_type(name: &str) -> Option<u32> {
    Some(match name {
        "now" | "clock_timestamp" | "statement_timestamp" | "transaction_timestamp" => oid::TIMESTAMPTZ,
        "gen_random_uuid" | "uuidv4" => oid::UUID,
        "random" => oid::FLOAT8,
        "concat" | "quote_nullable" | "set_config" => oid::TEXT,
        "num_nulls" | "num_nonnulls" => oid::INT4,
        "json_build_object" | "json_build_array" => oid::JSON,
        "jsonb_build_object" | "jsonb_build_array" => oid::JSONB,
        _ => return None,
    })
}
/// The type an SQL value function returns: `current_timestamp` and the rest, each of one type.
fn sql_value_type(op: i32) -> Option<u32> {
    use protobuf::SqlValueFunctionOp as Op;
    Some(match Op::try_from(op).ok()? {
        Op::SvfopCurrentDate => oid::DATE,
        Op::SvfopCurrentTime | Op::SvfopCurrentTimeN => oid::TIMETZ,
        Op::SvfopCurrentTimestamp | Op::SvfopCurrentTimestampN => oid::TIMESTAMPTZ,
        Op::SvfopLocaltime | Op::SvfopLocaltimeN => oid::TIME,
        Op::SvfopLocaltimestamp | Op::SvfopLocaltimestampN => oid::TIMESTAMP,
        Op::SvfopCurrentRole | Op::SvfopCurrentUser | Op::SvfopUser | Op::SvfopSessionUser | Op::SvfopCurrentCatalog => oid::NAME,
        // NULL where no schema of the search path exists, which the reader settles first.
        Op::SvfopCurrentSchema | Op::SqlvalueFunctionOpUndefined => return None,
    })
}
/// Postgres built-ins that answer NULL only when their first argument is NULL: `concat_ws` skips
/// a NULL value but not a NULL separator, and `format` writes a NULL value as nothing (`%s`), as
/// `NULL` (`%L`) or raises (`%I`), but answers NULL for a NULL format.
pub const POSTGRES_FIRST_ARG: &[&str] = &["concat_ws", "format"];
/// Built-in operators that answer NULL for a NULL operand: the comparisons, arithmetic, JSON
/// access and pattern matching. `||` is not one: `NULL::int[] || ARRAY[1]` is `{1}`.
pub const POSTGRES_STRICT_OPERATORS: &[&str] = &[
    "=", "<>", "<", ">", "<=", ">=", "+", "-", "*", "/", "%", "^", "->", "->>", "#>", "#>>", "~~", "~~*", "!~~", "!~~*", "~", "~*", "!~", "!~*",
    "&", "|", "#", "<<", ">>", "&&", "@>", "<@", "?", "?|", "?&", "#-",
];
/// Those of them whose every built-in infix operator answers a boolean, as `&&` of two `tsquery` does not.
const POSTGRES_COMPARISONS: &[&str] = &["=", "<>", "<", ">", "<=", ">=", "~~", "~~*", "!~~", "!~~*", "~", "~*", "!~", "!~*", "@>", "<@", "?", "?|", "?&"];
/// Built-in functions that answer NULL for a NULL argument in every overload (`proisstrict`),
/// which is all a strict predicate asks of them, whatever they answer for other input: `lower` of
/// an empty range is NULL too, and that only removes more rows.
pub const POSTGRES_STRICT: &[&str] = &[
    "lower", "upper", "initcap", "casefold", "length", "char_length", "character_length", "octet_length", "bit_length", "btrim", "ltrim", "rtrim",
    "md5", "hashtext", "hashtextextended", "reverse", "repeat", "replace", "left", "right", "lpad", "rpad", "translate", "ascii", "chr", "split_part", "strpos", "position",
    "starts_with", "substr", "substring", "regexp_replace", "quote_ident", "to_hex", "to_char", "to_date", "to_timestamp",
    "abs", "round", "floor", "ceil", "ceiling", "trunc", "sign", "sqrt", "cbrt", "exp", "ln", "log", "power", "mod",
    "date_trunc", "date_bin", "date_part", "extract", "age",
];
/// The functions the rules read with a built-in of one argument that takes a row (`"any"`,
/// `anyelement`, `anynonarray`, `record`, or a variadic `"any"`): a call of one over a row is that
/// function, never a column of the row.
const POSTGRES_ROW_TAKERS: &[&str] = &[
    "count", "row_to_json", "to_json", "to_jsonb", "array_agg", "json_agg", "jsonb_agg", "concat", "num_nulls", "num_nonnulls",
    "quote_nullable", "quote_literal", "pg_column_size", "json_build_object", "json_build_array", "jsonb_build_object", "jsonb_build_array",
];
/// The functions the rules read with a built-in that may return a row: `min` and `max` of a
/// `record` (PostgreSQL 16 on), and `lag`, `lead`, `first_value`, `last_value`, `any_value`,
/// `percentile_disc` and `mode` of an `anyelement`. What they return proves nothing of its type.
const POSTGRES_ROW_RESULTS: &[&str] = &["min", "max", "lag", "lead", "first_value", "last_value", "any_value", "percentile_disc", "mode"];
/// The never-null functions the rules read that take no argument but two (`random(min, max)`):
/// a call of one is no call of theirs, and only a call of none is never NULL.
const POSTGRES_NO_ARGUMENT: &[&str] = &["now", "clock_timestamp", "statement_timestamp", "transaction_timestamp", "gen_random_uuid", "uuidv4", "random"];
/// The window functions a rule reads (see `Reader::call`).
pub const POSTGRES_WINDOW: &[&str] = &["row_number", "rank", "dense_rank", "percent_rank", "cume_dist", "ntile", "lag", "lead"];
/// Postgres aggregates that answer NULL only over no rows or over nothing but NULLs. Where every
/// group holds a row ([`nonempty_input`]) they are non-null on a non-null argument.
/// The types `min` and `max` have an overload of each, which returns it: any other argument
/// converts to one (`max(name)` and `max(varchar)` are `max(text)`), or is of a type the build
/// does not name here.
const MIN_MAX_TYPES: &[u32] = &[
    oid::INT2, oid::INT4, oid::INT8, oid::NUMERIC, oid::FLOAT4, oid::FLOAT8, oid::DATE, oid::TIME, oid::TIMESTAMP, oid::TIMESTAMPTZ, oid::INTERVAL, MONEY, oid::TEXT,
    oid::BPCHAR,
];

/// The type a built-in aggregate of [`POSTGRES_GROUPED`] returns over its argument's, where the
/// build names it for certain.
fn aggregate_type(name: &str) -> Ty {
    match name {
        "sum" => Ty::Sum,
        "avg" => Ty::Avg,
        "min" | "max" => Ty::Exact(MIN_MAX_TYPES),
        "bit_and" | "bit_or" => Ty::Exact(&[oid::INT2, oid::INT4, oid::INT8]),
        // `any_value(anyelement)` returns its argument as it is, and `string_agg` the type of its
        // values, `text` or `bytea`, which its delimiter shares.
        "any_value" | "string_agg" => Ty::Shared,
        "bool_and" | "bool_or" | "every" => Ty::Is(oid::BOOL),
        _ => Ty::Unknown,
    }
}

pub const POSTGRES_GROUPED: &[&str] = &["sum", "avg", "min", "max", "bit_and", "bit_or", "bool_and", "bool_or", "every", "string_agg", "any_value"];
/// Postgres aggregates that answer NULL only over no rows: a group's `array_agg` is an array,
/// NULL elements and all.
pub const POSTGRES_GROUPED_NEVER_NULL: &[&str] = &["array_agg"];
/// Postgres's JSON aggregates, which answer NULL only over no rows too: a group's `json_agg` is a
/// JSON array and its `json_object_agg` an object. A NULL value is written as a JSON null unless
/// the aggregate is strict. A NULL key is an error.
pub const POSTGRES_GROUPED_JSON: &[&str] = &[
    "json_agg", "jsonb_agg", "json_agg_strict", "jsonb_agg_strict", "json_object_agg", "jsonb_object_agg",
    "json_object_agg_strict", "jsonb_object_agg_strict", "json_object_agg_unique", "jsonb_object_agg_unique",
    "json_object_agg_unique_strict", "jsonb_object_agg_unique_strict",
];

/// An object aggregate takes a key and a value, an array aggregate a value alone. A call of
/// the former with one argument can instead be a row's field of the same name.
pub(crate) fn json_aggregate_arity(name: &str) -> Option<usize> {
    POSTGRES_GROUPED_JSON.contains(&name).then_some(if name.contains("object_agg") { 2 } else { 1 })
}

/// Whether a SELECT may return a row its WHERE never passed: one whose GROUP BY may expand to
/// the empty grouping set, which returns that set's row whatever it reads, and one with no GROUP BY
/// that aggregates, which returns its one row over no rows: it has a HAVING, or something that
/// may be its own aggregate ([`may_aggregate`]) outside its FROM, WHERE and WITH (its select
/// list, DISTINCT ON, ORDER BY, windows), or in a subquery there where the call may read this
/// SELECT's FROM ([`Level::may_read`], all of it where `level` is unknown). Such a SELECT reads
/// its FROM only inside its aggregates, so what it reads outside them is a constant or a column
/// of a query around it, which its WHERE tested in no row it may return: the WHERE narrows
/// nothing there. `json` is the SELECT as its tree's JSON holds it where the caller has that
/// ([`crate::stack::Tree::statement_json`]); else it is written out here.
pub(crate) fn untested(s: &SelectStmt, json: Option<&serde_json::Value>, trust: &Trust, level: Option<&Level>) -> bool {
    if !s.group_clause.is_empty() {
        return !groups_formed_from_rows(s);
    }
    if s.having_clause.is_some() {
        return true;
    }
    let written;
    let json = match json {
        Some(json) => json,
        None => match serde_json::to_value(s) {
            Ok(json) => {
                written = json;
                &written
            }
            Err(_) => return true,
        },
    };
    let Some(clauses) = json.as_object() else { return true };
    // Every clause but the FROM, the WHERE, the WITH and a set operation's arms. A field's name is
    // never a node's kind, so walking each clause reads what walking the whole SELECT would.
    clauses.iter().any(|(clause, v)| !matches!(clause.as_str(), "from_clause" | "where_clause" | "with_clause" | "larg" | "rarg") && calls_aggregate(v, false, trust, level))
}

/// Whether what a SELECT's tree holds may call an aggregate of that SELECT, `inside` a query nested in
/// it or not.
fn calls_aggregate(v: &serde_json::Value, inside: bool, trust: &Trust, level: Option<&Level>) -> bool {
    match v {
        serde_json::Value::Object(map) => map.iter().any(|(key, child)| match key.as_str() {
            // A sublink's test (`count(*) in (…)`) belongs to this query; only its subquery is nested.
            "SubLink" => child.as_object().is_some_and(|sub| sub.iter().any(|(k, c)| calls_aggregate(c, inside || k != "testexpr", trust, level))),
            "JsonArrayQueryConstructor" => calls_aggregate(child, true, trust, level),
            "FuncCall" => {
                let windowed = child.get("over").is_some_and(|o| !o.is_null());
                (!windowed && may_aggregate(child, trust) && (!inside || level.is_none_or(|l| l.may_read(child)))) || calls_aggregate(child, inside, trust, level)
            }
            // A field can be an aggregate of this SELECT only if it can read a row
            // here and the row has no column of that name.
            "ColumnRef" | "AIndirection" => {
                (trust.immutable.as_ref().is_some_and(|i| field_call(key, child, i.aggregate_fields.as_ref(), level)) && (!inside || level.is_none_or(|l| l.may_read(child)))) || calls_aggregate(child, inside, trust, level)
            }
            // SQL/JSON's aggregates are nodes of their own, a window call no aggregate either.
            "JsonArrayAgg" | "JsonObjectAgg" => (crate::levels::windowed(key, child) == Some(false) && (!inside || level.is_none_or(|l| l.may_read(child)))) || calls_aggregate(child, inside, trust, level),
            _ => calls_aggregate(child, inside, trust, level),
        }),
        serde_json::Value::Array(items) => items.iter().any(|i| calls_aggregate(i, inside, trust, level)),
        _ => false,
    }
}

/// Whether an expression reads the one row it is computed for and no other: it calls no window function,
/// and no aggregate.
pub(crate) fn reads_one_row(expr: &Node, trust: &Trust) -> bool {
    fn windowed(v: &serde_json::Value) -> bool {
        match v {
            serde_json::Value::Object(map) => map.iter().any(|(key, child)| key == "GroupingFunc" || crate::levels::windowed(key, child) == Some(true) || windowed(child)),
            serde_json::Value::Array(items) => items.iter().any(windowed),
            _ => false,
        }
    }
    serde_json::to_value(expr).is_ok_and(|tree| !windowed(&tree) && !calls_aggregate(&tree, false, trust, None))
}

/// Whether a call, as its JSON holds it, may be an aggregate: one its syntax says is (`*`,
/// DISTINCT, ORDER BY, FILTER, WITHIN GROUP), a built-in aggregate, or a name a user may have
/// made one: any but a built-in the rules read as a scalar function, unless the catalog says no
/// overload of it is an aggregate.
pub(crate) fn may_aggregate(f: &serde_json::Value, trust: &Trust) -> bool {
    let set = |key: &str| f.get(key).is_some_and(|v| v.as_bool() == Some(true) || v.as_array().is_some_and(|a| !a.is_empty()) || v.is_object());
    if set("agg_star") || set("agg_distinct") || set("agg_order") || set("agg_filter") || set("agg_within_group") {
        return true;
    }
    let names: Vec<&str> = f.get("funcname").and_then(serde_json::Value::as_array).into_iter().flatten().filter_map(|n| n.pointer("/node/String/sval").and_then(serde_json::Value::as_str)).collect();
    let Some(name) = (match names.as_slice() {
        [name] | ["pg_catalog", name] => Some(*name),
        _ => None,
    }) else { return true };
    if AGGREGATE_NAMES.iter().any(|list| list.contains(&name)) {
        return true;
    }
    if postgres_function_names().contains(&name) && trust.builtin(name) {
        return false;
    }
    trust.immutable.as_ref().is_none_or(|i| !i.listed.contains(name) || i.some_aggregate.contains(name))
}

/// Whether a call aggregates for certain: its syntax says so (`*`, DISTINCT, ORDER BY, FILTER,
/// WITHIN GROUP), it is a built-in aggregate no user's overload shadows, or the catalog says every
/// function of its name is one. A window call is its query's window, no aggregate of it.
pub(crate) fn surely_aggregate(f: &serde_json::Value, trust: &Trust) -> bool {
    if f.get("over").is_some_and(|o| !o.is_null()) {
        return false;
    }
    let set = |key: &str| f.get(key).is_some_and(|v| v.as_bool() == Some(true) || v.as_array().is_some_and(|a| !a.is_empty()) || v.is_object());
    if set("agg_star") || set("agg_distinct") || set("agg_order") || set("agg_filter") || set("agg_within_group") {
        return true;
    }
    let names: Vec<&str> = f.get("funcname").and_then(serde_json::Value::as_array).into_iter().flatten().filter_map(|n| n.pointer("/node/String/sval").and_then(serde_json::Value::as_str)).collect();
    let (["pg_catalog", name] | [name]) = names.as_slice() else { return false };
    let arity = f.get("args").and_then(serde_json::Value::as_array).map_or(0, Vec::len);
    if POSTGRES_GROUPED_JSON.contains(name) {
        return trust.aggregates(name, arity);
    }
    (AGGREGATE_NAMES.iter().any(|list| list.contains(name)) && trust.aggregates(name, arity)) || trust.immutable.as_ref().is_some_and(|i| i.aggregates.contains(*name))
}

/// Every built-in aggregate a rule reads, by name.
const AGGREGATE_NAMES: &[&[&str]] = &[FUNCTIONS, POSTGRES_GROUPED, POSTGRES_GROUPED_NEVER_NULL, POSTGRES_GROUPED_JSON, POSTGRES_ORDERED_SET];

/// What a call of a built-in aggregate of these families gives, which both readings of a call
/// take, whether or not a user also defined the name: a JSON document, an array of its argument's
/// values, or one value of its argument's of the type [`aggregate_type`] names. Where the call has
/// its rows ([`Reader::has_its_rows`]) each is NULL only as its argument makes it; anywhere else it
/// may see no rows and be NULL.
#[derive(Clone, Copy)]
enum Aggregate {
    Json,
    Array,
    Value(Ty),
}

fn aggregate(name: &str, arity: usize) -> Option<Aggregate> {
    if !matches!(arity, 1 | 2) {
        return None;
    }
    if let Some(expected) = json_aggregate_arity(name) {
        (arity == expected).then_some(Aggregate::Json)
    } else if POSTGRES_GROUPED_NEVER_NULL.contains(&name) {
        Some(Aggregate::Array)
    } else {
        POSTGRES_GROUPED.contains(&name).then(|| Aggregate::Value(aggregate_type(name)))
    }
}

/// Every operator name a Postgres rule reads, which is what a host asks the catalog about, as of
/// the function names ([`postgres_function_names`]): the ones it trusts to answer for every pair of
/// non-null operands, the ones it reads as strict, and the JSON shapes' ([`crate::jsonshape::POSTGRES_OPERATORS`]).
pub fn postgres_operator_names() -> Vec<&'static str> {
    let mut names = POSTGRES_OPERATORS.to_vec();
    for name in POSTGRES_STRICT_OPERATORS.iter().chain(crate::jsonshape::POSTGRES_OPERATORS) {
        if !names.contains(name) {
            names.push(name);
        }
    }
    names
}

/// Every function name a Postgres rule reads, which is what a host asks the catalog about: a
/// name a user or an extension has also defined is shadowed, and its rule proves nothing
/// ([`Trust::shadowed`]). Gathered from the rules' lists once, in their order, since every rule
/// that reads a call asks whether its name is one of them.
pub fn postgres_function_names() -> &'static [&'static str] {
    static NAMES: std::sync::LazyLock<Vec<&'static str>> = std::sync::LazyLock::new(|| {
        let mut names: Vec<&'static str> = Vec::new();
        let typed = POSTGRES_TOTAL_FOR.iter().map(|(name, _)| *name).collect::<Vec<_>>();
        let constructors = POSTGRES_RANGE_CONSTRUCTORS.iter().chain(POSTGRES_MULTIRANGE_CONSTRUCTORS).map(|(name, _)| *name).collect::<Vec<_>>();
        let lists: &[&[&'static str]] = &[
            FUNCTIONS, POSTGRES_TOTAL, &typed, POSTGRES_NEVER_NULL, POSTGRES_NO_ARGUMENT_NEVER_NULL, POSTGRES_TOTAL_ONE_ARGUMENT, POSTGRES_FIRST_ARG,
            POSTGRES_GROUPED, POSTGRES_GROUPED_NEVER_NULL, POSTGRES_GROUPED_JSON, POSTGRES_ORDERED_SET, POSTGRES_STRICT, POSTGRES_WINDOW,
            POSTGRES_FRAME_VALUES, POSTGRES_DATE_PARTS, &["substring", "uuid_extract_version", POSTGRES_ENUM_RANGE, "unnest"], POSTGRES_JSON_PATHS, crate::jsonshape::POSTGRES_FUNCTIONS,
            &constructors, crate::cardinality::BYTEA_ALWAYS,
        ];
        let from = FROM_FUNCTIONS.iter().map(|(name, ..)| *name).collect::<Vec<_>>();
        for list in lists.iter().copied().chain([from.as_slice()]) {
            for name in list.iter() {
                if !names.contains(name) {
                    names.push(*name);
                }
            }
        }
        names
    });
    &NAMES
}
/// SQLite's cast targets with a type of their own, by the name Postgres's parser gives them
/// (`INTEGER` parses as `int4`, `REAL` as `float4`). A cast to anything else still carries its
/// argument's nullability on SQLite, but not a type: `CAST(x AS NUMERIC)` may be either class.
const SQLITE_CASTS: &[(&str, u32)] = &[
    ("int2", oid::INT2),
    ("int4", oid::INT4),
    ("int8", oid::INT8),
    ("float4", oid::FLOAT8),
    ("float8", oid::FLOAT8),
    ("text", oid::TEXT),
    ("varchar", oid::VARCHAR),
];
/// Postgres's built-in cast targets by the name Postgres's parser gives them, so a cast names its type
/// for a rule that reads one ([`Expr::Guarded`]). A target outside the list proves its argument's
/// nullability as before and names no type.
pub const POSTGRES_CASTS: &[(&str, u32)] = &[
    ("text", oid::TEXT),
    ("varchar", oid::VARCHAR),
    ("bpchar", oid::BPCHAR),
    ("name", oid::NAME),
    ("int2", oid::INT2),
    ("int4", oid::INT4),
    ("int8", oid::INT8),
    ("numeric", oid::NUMERIC),
    ("float4", oid::FLOAT4),
    ("float8", oid::FLOAT8),
    ("bool", oid::BOOL),
    ("uuid", oid::UUID),
    ("bytea", oid::BYTEA),
    ("date", oid::DATE),
    ("time", oid::TIME),
    ("timestamp", oid::TIMESTAMP),
    ("timestamptz", oid::TIMESTAMPTZ),
    ("interval", oid::INTERVAL),
    ("json", oid::JSON),
    ("jsonb", oid::JSONB),
    ("money", MONEY),
    // The geometric types, whose casts a `+` reads ([`May::path`]).
    ("point", 600),
    ("lseg", 601),
    ("path", PATH),
    ("box", 603),
    ("polygon", 604),
    ("line", 628),
    ("circle", 718),
];
/// The types a cast to `time` or `timetz` keeps the nullability of: every source of one but
/// `timestamp` and `timestamptz`, whose infinities have no time of day and cast to NULL
/// (`'infinity'::timestamp::time`, `'infinity'::timestamptz::timetz`).
const TIME_CAST_SOURCES: &[u32] = &[oid::TEXT, oid::VARCHAR, oid::BPCHAR, oid::NAME, oid::TIME, TIMETZ, oid::INTERVAL];
/// SQLite cast targets whose result is never NULL for a non-null argument, shown for `INTEGER`,
/// `REAL` and `TEXT`: `CAST('abc' AS INTEGER)` is 0, not NULL.
const SQLITE_TOTAL_CASTS: &[&str] = &["int2", "int4", "int8", "float4", "float8", "text", "varchar"];

/// What the SQL says about one expression.
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    /// Never NULL, of this type where the SQL names one.
    NonNull(Option<u32>),
    /// Nothing the rules recognise: nullable and untyped.
    Unknown,
    /// A column the reader has no leaf probe for: one inside a scalar subquery, whose `FROM` the
    /// probe over the outer one does not read, or any under grouping sets. Nullable and untyped,
    /// as `Unknown`; an array built from it says nothing of its elements, as a column's array.
    /// The type the catalog gives it, where it is a column of a table in the innermost FROM for
    /// certain, says only whether an array built of it nests ([`Nesting`]).
    Unread(Option<u32>),
    /// The inner expression's type, nullable whatever the inner proves: a `CASE` with no `ELSE`,
    /// a scalar subquery that may match no row, SQLite's `total()`.
    Nullable(Box<Expr>),
    /// The inner expression, NULL where the second is too: a `CASE` with no `ELSE` whose `WHEN`s name every
    /// value a CHECK lists for a column, which takes none of them only where the column is NULL.
    NullWith(Box<Expr>, Box<Expr>),
    /// Column `n` of the leaf probe: a column reference, answered by its provenance.
    Leaf(usize),
    /// Column `n` of the leaf probe, read as the whole row of this relation: non-null when the
    /// probe describes it as the relation's whole row ([`DescribedColumn::own_row`]), and so not a
    /// column that shares the alias's name, of a type of that name or any other, because a row of
    /// a table that no outer join nulls always exists.
    Row(usize, String),
    /// Non-null when every operand is: an operator, a cast, a `CASE` with an `ELSE`.
    Every(Vec<Expr>, Ty),
    /// Non-null when any operand is: `coalesce`.
    Any(Vec<Expr>, Ty),
    /// The inner expression, which proves non-null only when its type is one of these: the first
    /// argument of a function that is total for some overloads ([`POSTGRES_TOTAL_FOR`]).
    Guarded(Box<Expr>, &'static [u32]),
    /// The inner expression, which proves non-null only where it holds no `jsonb` value for
    /// certain: the argument of a cast to a number or a boolean ([`POSTGRES_JSONB_NULL_CASTS`]).
    NotJsonb(Box<Expr>),
    /// The inner array cast to a number or a boolean array: a JSON null among its elements becomes
    /// NULL, so they are non-null only where none is `jsonb` ([`may_hold_jsonb`]). The array itself, and its type, are the inner one's.
    NotJsonbItems(Box<Expr>),
    /// The inner expression, which cannot be NULL where it is read: a column inside a CASE arm
    /// that runs only where it is not NULL. Its type is the inner one's.
    Narrowed(Box<Expr>),
    /// The inner expression, of the type the leaf probe's column at this place has where the rules
    /// name none: the server's own type of the expression, which the probe selects whole
    /// ([`Reader::typed_operand`]).
    TypedAs(Box<Expr>, usize),
    /// An array built from these elements: `ARRAY[a, b]`, `array_agg(x)` whose elements are the
    /// values of `x`, or a literal. The array itself is never NULL when `non_null` says so; its
    /// elements are as these are ([`items_nullable`]), once `ARRAY[…]` has converted them to their
    /// common type where `converted` says how.
    Array { non_null: bool, items: Vec<Expr>, converted: Option<Box<Conversion>> },
    /// An element `unnest` gives of the inner array: non-null where the array is a column's whose
    /// elements the leaf probe says are never NULL, as a CHECK keeps them ([`column_items`]).
    Unnested(Box<Expr>),
    /// The JSON a column holds read at literal keys and indexes (`doc -> 'a' -> 0`,
    /// `doc #>> '{a,0}'`, `doc['a'][0]`, `jsonb_extract_path(doc, 'a', '0')`): the column, one step
    /// per operator, call or subscript ([`JsonStep`]), whether the last gives text (`->>`, `#>>`,
    /// `_text`) rather than JSON, whether every server reads the keys as they are written
    /// ([`keys_as_written`]), and whether a test of the statement finds a read inside it. Typed and
    /// non-null as the JSON Schema a CHECK holds the column to says ([`json_read`]).
    JsonPath { base: Box<Expr>, path: Vec<JsonStep>, text: bool, as_written: bool, tested: bool },
    /// A call of an operator or a function whose name a user or an extension also defined: what
    /// the built-in's rule says of it where its arguments' types resolve it to the built-in
    /// ([`Check`]), and nothing elsewhere.
    Call(Box<Call>),
    /// The one argument of a call Postgres may read as a column of it: non-null as the inner
    /// expression is only where its type is one the build knows is no row ([`is_scalar`]), its
    /// type the inner one's. A call `f(x)` no function matches is `x.f` where `x` is a row
    /// (`ParseFuncOrColumn`), which is NULL where that column is.
    NotRow(Box<Expr>, Option<Shared>),
    /// `then` where every check of one of the sets in `when` holds, `otherwise` elsewhere: a
    /// column a strict test narrows, where the test calls a name a user also defined.
    Trusted(Box<Trusted>),
    /// An operand of a `+`, which may be a path where its type is one of these, which a user's
    /// implicit cast converts to `path` ([`Trust::paths_cast_from`]), or where the rules name no
    /// type for it. Its fact is the inner one's.
    CastsToPath(Box<Expr>, Vec<u32>),
    /// An [`Expr::Any`], an [`Expr::Every`] or an [`Expr::Call`] whose operands Postgres first
    /// converts to their common type ([`Conversion`]): `coalesce`, `greatest`, `least`, a `CASE`'s
    /// results, a `VALUES` column, the value and the default of `lag` and `lead`, and the arrays of
    /// `||` and `array_cat`.
    Converted(Box<Converted>),
}

/// See [`Expr::Converted`].
#[derive(Debug, Clone, PartialEq)]
pub struct Converted {
    pub values: Expr,
    pub conversion: Conversion,
}

/// How Postgres converts several values to one common type (`select_common_type`), which is one of
/// the values' own types: converting a value to another's may run an implicit cast of a user's by
/// a function, which may answer NULL for a value that is not, where a built-in cast never does
/// ([`crate::resolution::Overloads::may_convert`]). Such a value proves nothing, nor do the
/// elements of an array converted element by element through one.
#[derive(Debug, Clone, PartialEq)]
pub struct Conversion {
    /// What each value is to the conversion, in order.
    roles: Vec<Role>,
    /// Per value, the type the SQL fixes where the rules name none: a parameter's, which its
    /// describe gives.
    fixed: Vec<Option<u32>>,
    /// The catalog's casts; `None` where the server would not answer the catalog query, so that a
    /// value beside one of another type may be converted through anything.
    casts: Option<Shared>,
}

/// What one value is to a [`Conversion`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Role {
    /// Converted to the common type, which its type may be.
    Converted,
    /// Not converted, but its type may be the common type: the left side of `x IN (…)`, which
    /// the list's items are converted to.
    Beside,
    /// Neither: an untyped literal or NULL, which takes the common type through that type's input
    /// function, an argument of a type of its own (`lag`'s offset), or an item of `x IN (…)` that
    /// reads a column, which Postgres compares with `x` on its own.
    Apart,
}

impl Conversion {
    /// Whether the value at `at`, among values of these types, may pass through a user's cast
    /// function, or for `items` its elements may.
    fn may_convert(&self, at: usize, types: &[Option<u32>], items: bool) -> bool {
        let role = |i: usize| self.roles.get(i).copied().unwrap_or(Role::Converted);
        if role(at) != Role::Converted {
            return false;
        }
        let ty = |i: usize| types.get(i).copied().flatten().or_else(|| self.fixed.get(i).copied().flatten());
        let from = ty(at);
        let others = (0..types.len()).filter(|i| *i != at && role(*i) != Role::Apart).map(ty);
        match &self.casts {
            Some(casts) if items => casts.0.may_convert_items(from, others),
            Some(casts) => casts.0.may_convert(from, others),
            None => others.into_iter().any(|to| to.is_none() || to != from),
        }
    }

    /// The facts of the values once converted: each that may pass through a user's cast function
    /// nullable. An array the statement builds, of a type the build does not name, is converted
    /// element by element, which keeps it an array, unless some such cast is from an array type.
    fn settle(&self, facts: &mut [Fact], values: &[Expr], leaves: Option<&[DescribedColumn]>) {
        let types: Vec<Option<u32>> = facts.iter().map(|f| f.type_oid).collect();
        let arrays_convert = self.casts.as_ref().is_none_or(|casts| casts.0.converts_arrays()) && !one_array_type(values, leaves);
        for (at, fact) in facts.iter_mut().enumerate() {
            let built_array = matches!(values.get(at), Some(Expr::Array { .. }));
            if fact.non_null && (arrays_convert || !built_array) && self.may_convert(at, &types, false) {
                fact.non_null = false;
            }
        }
    }
}

/// A call [`Expr::Call`] reads: its arguments, each read once, and what holds of it where every
/// check resolves to the built-in: one, or for a list or a range each comparison it makes of them
/// (`x IN (a, b)`).
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub checks: Vec<Check>,
    pub args: Vec<Expr>,
    pub claim: Claim,
}

/// What a built-in's rule says of a call, in terms of its arguments.
#[derive(Debug, Clone, PartialEq)]
pub enum Claim {
    /// Non-null when the first `n` arguments are, or all of them for `None`; of the type the
    /// built-in returns, or else the one `Ty` names.
    Every(Option<usize>, Ty),
    /// Never NULL, of this type or else the one the built-in returns.
    NonNull(Option<u32>),
    /// An array of the arguments' values (`array_agg`), never NULL itself where the flag says so.
    Array(bool),
    /// `array_remove`, which is NULL only for a NULL array, whatever it removes; the flag says it
    /// removes NULL, so that no element is.
    Removed(bool),
    /// May be NULL whatever the arguments are, of the type the built-in returns, or else the one
    /// `Ty` names: an aggregate that may see no rows (`sum(x)` with no GROUP BY).
    Nullable(Ty),
}

/// See [`Expr::Trusted`].
#[derive(Debug, Clone, PartialEq)]
pub struct Trusted {
    pub when: Vec<Vec<Check>>,
    pub then: Expr,
    pub otherwise: Expr,
}

/// Whether a call of `name` over these operands resolves to the built-in ([`Trust::resolves`]), or to a
/// comparison of an extension's that is NULL only for a NULL as well ([`crate::resolution::Overloads::is_total`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    kind: Kind,
    name: String,
    args: Vec<Arg>,
    overloads: Option<Shared>,
}

/// One operand of a [`Check`].
#[derive(Debug, Clone, PartialEq)]
pub enum Arg {
    /// Its type as the server reads it, settled by the SQL: an untyped literal, a parameter, a
    /// typed literal.
    Fixed(Operand),
    /// The type the call's argument at this position resolves to.
    At(usize),
    /// The type this expression resolves to.
    Of(Expr),
}

impl Check {
    /// The check of a call of a name no user defined, which is always the built-in.
    fn builtin() -> Check {
        Check { kind: Kind::Function, name: String::new(), args: Vec::new(), overloads: None }
    }

    /// What [`crate::resolution::Overloads::resolve`] says of the call, the arguments' types read
    /// from their facts, or from `leaves` for an operand of its own.
    fn resolve(&self, args: &[Fact], leaves: Option<&[DescribedColumn]>) -> Option<Option<u32>> {
        let Some(overloads) = self.overloads.as_ref() else { return Some(None) };
        let typed = |t: Option<u32>| t.map_or(Operand::Opaque, Operand::Is);
        let operands: Vec<Operand> = self
            .args
            .iter()
            .map(|a| match a {
                Arg::Fixed(o) => *o,
                Arg::At(i) => typed(args.get(*i).and_then(|f| f.type_oid)),
                Arg::Of(e) => typed(resolve(e, leaves).type_oid),
            })
            .collect();
        overloads.0.resolve(self.kind, &self.name, &operands).or_else(|| overloads.0.is_total(self.kind, &self.name, &operands).then_some(Some(oid::BOOL)))
    }

    fn reads_leaf(&self) -> bool {
        self.args.iter().any(|a| matches!(a, Arg::Of(e) if reads_leaf(e)))
    }
}

impl Trusted {
    fn holds(&self, leaves: Option<&[DescribedColumn]>) -> bool {
        self.when.iter().any(|set| set.iter().all(|c| c.resolve(&[], leaves).is_some()))
    }

    fn reads_leaf(&self) -> bool {
        reads_leaf(&self.then) || reads_leaf(&self.otherwise) || self.when.iter().flatten().any(Check::reads_leaf)
    }
}

impl Call {
    /// The fact of the call, with its arguments' facts, where the check holds.
    fn fact(&self, leaves: Option<&[DescribedColumn]>) -> Option<(Fact, Vec<Fact>)> {
        let facts: Vec<Fact> = self.args.iter().map(|a| resolve(a, leaves)).collect();
        Some((self.over(&facts, leaves)?, facts))
    }

    /// The fact of the call over its arguments' facts, where the check holds.
    fn over(&self, facts: &[Fact], leaves: Option<&[DescribedColumn]>) -> Option<Fact> {
        let results: Vec<Option<u32>> = self.checks.iter().map(|check| check.resolve(facts, leaves)).collect::<Option<_>>()?;
        let result = results.first().copied().flatten();
        Some(match &self.claim {
            Claim::Every(first, ty) => {
                let read = &facts[..first.unwrap_or(facts.len()).min(facts.len())];
                Fact { non_null: !read.is_empty() && read.iter().all(|f| f.non_null), type_oid: result.or(ty.of(facts)) }
            }
            Claim::NonNull(ty) => Fact { non_null: true, type_oid: ty.or(result) },
            Claim::Array(non_null) => Fact { non_null: *non_null, type_oid: None },
            Claim::Removed(_) => Fact { non_null: facts.first().is_some_and(|f| f.non_null), type_oid: result },
            Claim::Nullable(ty) => Fact { non_null: false, type_oid: result.or(ty.of(facts)) },
        })
    }
}

/// The type an [`Expr::Every`] or [`Expr::Any`] carries.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ty {
    /// This type, whatever the operands are: `||` is text, a comparison a boolean.
    Is(u32),
    /// The operands' type when they all agree on one: `coalesce`, `CASE`.
    Shared,
    /// The type Postgres resolves operands of several number types to (`select_common_type`):
    /// `coalesce(sum(x), 0)` is `numeric` where `sum(x)` is. Each of `int2`, `int4`, `int8`,
    /// `numeric`, `float4` and `float8` converts implicitly to every one after it, and `float8`
    /// is the category's preferred type, so the last of them among the operands wins. Only where
    /// no user's cast between built-in types takes part ([`Reader::common`]).
    Common,
    /// What `sum` returns over its argument's type: `int8` over `int2` and `int4`, `numeric` over
    /// `int8` and `numeric`, the type itself over `float4`, `float8`, `money` and `interval`.
    Sum,
    /// What `avg` returns over its argument's type: `numeric` over an integer or `numeric`,
    /// `float8` over a float, `interval` over `interval`.
    Avg,
    /// The first operand's type where it is one of these, which the built-in has an overload of
    /// that returns it: `max(int4)` is `int4`, while `max(name)` is the built-in `max(text)`,
    /// whose `text` the build would misname as `name`.
    Exact(&'static [u32]),
    /// `text` when every operand is a string type: Postgres's `||` over strings. Over anything
    /// else (an array, `jsonb`, a string beside a number) the build names no type.
    Concat,
    /// Nothing the build can name, of `array_append` and `array_prepend`, which add a value to an
    /// array as one element ([`items_nullable`]).
    Appends,
    /// The operands' type when they all agree on a number type the built-in arithmetic has an
    /// operator of that type for (`int4 + int4` is `int4`), `%` having none for a float: an
    /// arithmetic operator over two values of one type, or a prefix sign.
    Arith { modulo: bool },
    /// An infix `+`: typed as [`Ty::Arith`], and NULL where every operand may be a path, since
    /// `path + path` is NULL where either path is closed ([`May::path`]).
    Add,
    /// Nothing the build can name.
    Unknown,
    /// Nothing the build can name, of a value that may be of any type whatever its operands are: a
    /// cast to a type the build does not name ([`May::path`]).
    Opaque,
}

/// `path`, the one type a built-in `+` over non-null operands answers NULL for ([`Ty::Add`]).
const PATH: u32 = 602;

/// The two arms of a set operation at the top of a statement, as statements of their own.
#[derive(Debug, Clone, PartialEq)]
pub struct SetOp {
    pub kind: SetKind,
    pub left: String,
    pub right: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SetKind {
    Union,
    Intersect,
    Except,
}

/// What one statement's expression columns need.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    /// The result columns before the first `*` of the target list, in order: `None` where the
    /// build claims nothing, which is every plain column reference, since its provenance already
    /// answers.
    pub head: Vec<Option<Expr>>,
    /// The result columns after the last `*`, in order. Empty unless the target list has one.
    pub tail: Vec<Option<Expr>>,
    /// Whether a `*` sits between the two, so the result has columns the plan cannot count.
    pub star: bool,
    /// `SELECT <the leaves> FROM <the statement's FROM>`, when an expression reads a column.
    pub leaves: Option<String>,
    /// The same probe with each cast operand among the leaves ([`Expr::TypedAs`]) written as
    /// NULL, for where one of them is no expression the probe can select, as an aggregate beside
    /// the columns: such a cast then has no type for its operand, as before the probe asked
    /// (the NULL's own, `text`, is not read).
    pub plain_leaves: Option<String>,
    /// The places of those cast operands among the leaves.
    pub operands: Vec<usize>,
    /// Per branch of a CASE, the leaves it reads and a probe of them in the rows that take it.
    pub given: Vec<Given>,
    /// Each leaf as the statement writes it, in order, before a RETURNING's old or new row is
    /// read as the target relation's.
    pub sources: Vec<Node>,
    /// A set operation at the top of the statement; nothing else in the plan is set then.
    pub set_op: Option<SetOp>,
}

/// What the leaves a branch of a CASE reads are in the rows that take it.
#[derive(Debug, Clone, PartialEq)]
pub struct Given {
    /// `SELECT <the leaves> FROM <the statement's FROM> WHERE <its WHERE, and what holds in the branch>`.
    pub probe: String,
    /// The place of each among [`Plan::leaves`].
    pub leaves: Vec<usize>,
}

/// One column's answer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fact {
    pub non_null: bool,
    pub type_oid: Option<u32>,
}

/// The names a rule reads that the database could resolve to something the build has not read.
/// On Postgres that is any operator, function, cast or type a user or an extension created: it
/// can shadow a built-in for its own argument types and answer NULL where the built-in never
/// does. A rule whose name is shadowed proves nothing, but where its operands' types resolve the
/// call to the built-in ([`Trust::overloads`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Trust {
    /// Operator and function names with a definition outside the built-ins.
    pub shadowed: HashSet<String>,
    /// The operator and function names the host asked the catalog about, which are all that
    /// `shadowed` speaks for: a name outside them may be a user's for all the build knows, and
    /// reads as no built-in. `None` for a host whose database defines no names of its own, which
    /// trusts every one.
    pub asked: Option<std::sync::Arc<HashSet<String>>>,
    /// What the catalog says of the overloads of the shadowed names ([`crate::resolution`]): a
    /// call of such a name still reads as the built-in where its operands' types resolve it to
    /// one. `None` leaves every shadowed name proving nothing.
    pub overloads: Option<Shared>,
    /// The statement's parameter types in `$n` order, from its describe, which a parameter has
    /// at every read of it but the first; empty where the build has no describe of the statement.
    pub param_types: Vec<u32>,
    /// The type names a cast may target and keep its argument's nullability, a type of a user's
    /// among them. `None` trusts every name, which is what SQLite gets: nothing there can define
    /// a cast.
    pub cast_targets: Option<std::sync::Arc<HashSet<String>>>,
    /// The oid of each type [`Trust::cast_targets`] names that the catalog gave one for, which a
    /// cast names as the type of its value where [`POSTGRES_CASTS`] does not.
    pub cast_oids: std::sync::Arc<HashMap<String, u32>>,
    /// Each domain the catalog resolved, as the coercion a cast to it runs: one value of the
    /// ultimate base type, or each element of an array, domains over domains resolved. A cast to
    /// a domain runs that coercion, and is decided as the coercion is.
    pub coercions: std::sync::Arc<HashMap<String, Coercion>>,
    /// Where the build drafted the statement, what its drafter says of the groups its own SELECT's
    /// aggregates stand for: whether every group of the queries they belong to holds a row. Such a
    /// SELECT reads values of another statement's expressions over that statement's FROM, with
    /// the FROM items of the queries around them beside it and, in places, without a WHERE their
    /// rows passed, so it may hold a row where the query it reads for holds none
    /// ([`statement_nonempty_input`]).
    pub drafted: Option<bool>,
    /// Functions the host registers on its own connection, by name, with the type oid each
    /// returns: NULL only when an argument is NULL.
    pub total: HashMap<String, u32>,
    /// Whether a parameter is a non-null value. A host whose callers cannot pass null (Reylo
    /// types a parameter without it) sets this; by default a placeholder proves nothing.
    pub non_null_params: bool,
    /// The parameter numbers that may be null all the same.
    pub nullable_params: HashSet<i32>,
    /// Whether the server's cast of a JSON null to a number or a boolean raises an error, which
    /// is every PostgreSQL before 18 ([`POSTGRES_JSONB_NULL_CASTS`]). A host that did not ask
    /// leaves it unset, and a cast of a `jsonb` value then proves nothing.
    pub jsonb_casts_raise: bool,
    /// Whether the database holds no nondeterministic collation, so no value can bring one to a
    /// comparison. A host that did not ask leaves it unset.
    pub deterministic_only: bool,
    /// The types a user's implicit cast converts to `path`, of any method, so that a `+` of a path
    /// and a value of one of them may be `path + path`, which is NULL where either path is closed
    /// ([`Expr::CastsToPath`]). A host that did not ask leaves it empty, as it trusts every cast
    /// target.
    pub paths_cast_from: Vec<u32>,
    /// Whether the statement compares a value with a bare NULL by `=` ([`compares_with_null`]),
    /// which `transform_null_equals` turns into `IS NULL`: no such comparison is then a strict
    /// test, which a probe's NULL in place of a parameter stands for otherwise.
    pub null_equals: bool,
    /// What the catalog says of the functions the statement calls and of every operator: which
    /// give one row one value however often they run ([`Immutable`]). `None` where the host did
    /// not ask, and then a test narrows a column alone, never another expression.
    pub immutable: Option<std::sync::Arc<Immutable>>,
}

/// The calls an expression may make and still be one value for one row, wherever the statement
/// computes it: functions whose every overload is immutable (`provolatile = 'i'`), an aggregate's
/// functions all so, and operators no function that is not immutable implements, as the catalog
/// says. A stable function is not enough: `current_setting('x')` reads one value in the WHERE and
/// another in the select list after a `set_config('x', …)` there.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Immutable {
    pub functions: HashSet<String>,
    /// The function names of the statement's whose every overload is an aggregate.
    pub aggregates: HashSet<String>,
    /// The function names of the statement's the catalog lists, and those of them with an
    /// overload that is an aggregate ([`Reader::may_aggregate`]).
    pub listed: HashSet<String>,
    pub some_aggregate: HashSet<String>,
    pub mutable_operators: std::sync::Arc<HashSet<String>>,
    /// Whether a conversion Postgres runs on its own, of an operand or to the common type of a CASE's
    /// or a COALESCE's values, may be a function of a user's that is not immutable.
    pub mutable_conversions: bool,
    /// Field selections that may call a volatile function or a user's or extension's function.
    /// The same catalog covers probes of views whose calls the statement itself never names.
    pub field_calls: Option<std::sync::Arc<HashSet<String>>>,
    /// The same one-argument set-returning functions the row count checks for `(x).f` and `t.f`.
    pub set_returning_fields: Option<std::sync::Arc<HashSet<String>>>,
    /// Names of one-argument aggregates that field notation can call, unless the query
    /// that lists them was refused.
    pub aggregate_fields: Option<HashSet<String>>,
}

impl Immutable {
    /// Whether `node` is one value wherever a row computes it ([`Immutable`]): it reads columns,
    /// parameters and constants, through such calls and the constructs that call nothing (CASE,
    /// COALESCE, NULLIF, GREATEST, a subscript), and holds no cast, whose function may be any,
    /// no subquery and no window call. With `group`, it is also a value of the group: every
    /// column it reads stands inside an aggregate call.
    pub fn holds(&self, node: &Node, group: bool) -> bool {
        self.holds_in(node, group, None)
    }

    fn holds_in(&self, node: &Node, group: bool, level: Option<&Level>) -> bool {
        fn walk(v: &serde_json::Value, me: &Immutable, aggregated: bool, group: bool, level: Option<&Level>) -> bool {
            match v {
                serde_json::Value::Object(map) => map.iter().all(|(key, child)| {
                    if !key.starts_with(|c: char| c.is_ascii_uppercase()) {
                        return walk(child, me, aggregated, group, level);
                    }
                    // A constant or a parameter is one value for the whole statement.
                    if matches!(key.as_str(), "AConst" | "ParamRef") {
                        return true;
                    }
                    let mut inside = aggregated;
                    let allowed = match key.as_str() {
                        "ColumnRef" | "AIndirection" => (key != "ColumnRef" || !group || aggregated) && !field_call(key, child, me.field_calls.as_deref(), level),
                        "String" | "List" | "CoalesceExpr" | "CaseExpr" | "CaseWhen" | "NullTest" | "BooleanTest" | "BoolExpr" | "MinMaxExpr" | "AIndices" | "RowExpr" | "CollateClause" => true,
                        "AExpr" => crate::cardinality::operator_names(child).iter().all(|n| !me.mutable_operators.contains(n)),
                        "FuncCall" => {
                            let name = child.get("funcname").and_then(serde_json::Value::as_array).and_then(|n| n.last()).and_then(|n| n.pointer("/node/String/sval")).and_then(serde_json::Value::as_str);
                            let windowed = child.get("over").is_some_and(|o| !o.is_null());
                            inside |= name.is_some_and(|n| me.aggregates.contains(n));
                            name.is_some_and(|n| me.functions.contains(n)) && !windowed
                        }
                        _ => false,
                    };
                    allowed && walk(child, me, inside, group, level)
                }),
                serde_json::Value::Array(items) => items.iter().all(|i| walk(i, me, aggregated, group, level)),
                _ => true,
            }
        }
        !self.mutable_conversions && serde_json::to_value(node).is_ok_and(|tree| walk(&tree, self, false, group, level))
    }
}

/// A qualified reference can call the function named by its last field. Each selection
/// after a parenthesized expression can itself be a call, as in `(p).f.g`.
pub(crate) fn field_call(key: &str, node: &serde_json::Value, calls: Option<&HashSet<String>>, level: Option<&Level>) -> bool {
    let names = |key: &str| node.get(key).and_then(serde_json::Value::as_array).into_iter().flatten().filter_map(|n| n.pointer("/node/String/sval").and_then(serde_json::Value::as_str));
    if key == "AIndirection" {
        return names("indirection").any(|f| calls.is_none_or(|c| c.contains(f)));
    }
    column_call(&names("fields").collect::<Vec<_>>(), calls, level)
}

fn column_call(fields: &[impl AsRef<str>], calls: Option<&HashSet<String>>, level: Option<&Level>) -> bool {
    let [.., q, f] = fields else { return false };
    calls.is_none_or(|c| c.contains(f.as_ref())) && !(fields.len() == 2 && level.is_some_and(|l| l.has_column(q.as_ref(), f.as_ref())))
}

impl Trust {
    /// Whether `name`, an operator or a function a rule reads, can only resolve to a built-in,
    /// whatever its operands.
    pub fn builtin(&self, name: &str) -> bool {
        self.asked(name) && !self.shadowed.contains(name) && self.available(name)
    }

    /// Postgres 16 added the SQL/JSON aggregates and the strict aggregates they call. Before
    /// then the same spelling may be a function of a user's or a field of a row.
    pub(crate) fn sql_json_aggregates(&self) -> bool {
        self.asked.is_none() || self.overloads.as_ref().and_then(|o| o.0.server_version).is_some_and(|v| v >= 160000)
    }

    fn available(&self, name: &str) -> bool {
        !name.contains("_agg_") || !POSTGRES_GROUPED_JSON.contains(&name) || self.sql_json_aggregates()
    }

    /// Since Postgres 19, `JSON_ARRAY(query)` coalesces an empty input to `[]`.
    pub(crate) fn empty_json_array(&self) -> bool {
        self.overloads.as_ref().and_then(|o| o.0.server_version).is_some_and(|v| v >= 190000)
    }

    /// Whether the host asked the catalog about `name` ([`Trust::asked`]).
    fn asked(&self, name: &str) -> bool {
        self.asked.as_ref().is_none_or(|asked| asked.contains(name))
    }

    /// Whether a call of `name` over operands of these types resolves to the built-in, and the
    /// type it returns where the catalog says ([`crate::resolution::Overloads::resolve`]).
    pub fn resolves(&self, kind: Kind, name: &str, operands: &[Operand]) -> Option<Option<u32>> {
        // A cast is named by its target type, which no operator or function shadows: whether a
        // user's cast function may be the one is the cast targets' word.
        let checked = match kind {
            Kind::Cast => !self.cast(name),
            _ => self.checked(name),
        };
        if !checked {
            return Some(None);
        }
        // The catalog was read for the names asked about alone.
        if kind != Kind::Cast && !self.asked(name) {
            return None;
        }
        self.overloads.as_ref()?.0.resolve(kind, name, operands)
    }

    /// Whether a call of `name` is the built-in only for some operands' types: a user or an
    /// extension defined the name, or an implicit cast by a function of theirs into a built-in
    /// type, from a built-in type or from one of theirs, which a built-in's candidate may run on
    /// its operand, unless every built-in of the name takes its arguments as they are.
    pub(crate) fn checked(&self, name: &str) -> bool {
        !self.builtin(name) || self.overloads.as_ref().is_some_and(|o| o.0.casts_implicitly() && !o.0.passes_through(name))
    }

    /// Whether a call a strict claim rests on is the built-in only for some operands' types: a
    /// cast to a type a user's cast function may target, or an operator or a function [`Trust::checked`].
    pub(crate) fn call_checked(&self, call: &StrictCall) -> bool {
        match call.kind {
            Kind::Cast => !self.cast(&call.name),
            _ => self.checked(&call.name),
        }
    }

    /// A parameter as an operand: untyped where the statement first reads it, of its type after.
    pub fn param(&self, number: i32) -> Operand {
        Operand::Param(usize::try_from(number).ok().and_then(|n| self.param_types.get(n.checked_sub(1)?)).copied().filter(|t| *t != 0))
    }

    /// Whether a call of the function `name` with `arity` arguments aggregates, as the built-in
    /// does, whichever overload of it the server picks: none of a user's, or every one an aggregate.
    pub(crate) fn aggregates(&self, name: &str, arity: usize) -> bool {
        self.asked(name) && self.available(name) && json_aggregate_arity(name).is_none_or(|expected| arity == expected)
            && (!self.shadowed.contains(name) || self.overloads.as_ref().and_then(|o| o.0.every_aggregate(name, arity)) == Some(true))
    }

    /// Whether an aggregate `depth` subqueries deep, placed at the query at `owner`, the statement's
    /// own SELECT being 0, is that query's as the author wrote it. A drafted SELECT holds the FROM
    /// items of the queries around the one it reads for, and an aggregate of theirs in a subquery
    /// is then placed at it, over groups that are not that aggregate's.
    pub(crate) fn keeps_owner(&self, owner: usize, depth: usize) -> bool {
        self.drafted.is_none() || owner > 0 || depth == 0
    }

    /// Whether some row type of the catalog may have an attribute named `name`: as the trust
    /// query says, and any where it did not.
    pub(crate) fn row_attribute(&self, name: &str) -> bool {
        self.overloads.as_ref().is_none_or(|o| o.0.row_attribute(name))
    }

    /// Whether no overload of a user's of `name`, of this kind, returns a set.
    fn returns_no_set(&self, kind: Kind, name: &str) -> bool {
        self.asked(name) && (self.builtin(name) || self.overloads.as_ref().and_then(|o| o.0.returns_set(kind, name)) == Some(false))
    }

    /// Whether no operator of a user's named `name`, infix or prefix, returns a set.
    fn operator_returns_no_set(&self, name: &str) -> bool {
        self.asked(name) && (self.builtin(name) || self.overloads.as_ref().and_then(|o| o.0.operator_returns_set(name)) == Some(false))
    }

    /// The check a call of the shadowed `name` needs, where the catalog says what its overloads
    /// are: `None` where it does not, and the call proves nothing.
    fn check(&self, kind: Kind, name: &str, args: Vec<Arg>) -> Option<Check> {
        self.overloads.as_ref().map(|o| Check { kind, name: name.to_string(), args, overloads: Some(o.clone()) })
    }

    fn cast(&self, name: &str) -> bool {
        self.cast_targets.as_ref().is_none_or(|t| t.contains(name))
    }

    /// The coercion a cast to `name` runs. A written array type, or a domain whose base is an
    /// array, converts each element; any other type converts one value. `None` where the catalog
    /// did not establish the conversion, whose cast proves nothing.
    fn coercion(&self, name: &str, bounds: bool) -> Option<Coercion> {
        let resolved = match self.coercions.get(name) {
            Some(coercion) => coercion.clone(),
            None if self.cast_oids.contains_key(name) && self.cast_targets.as_ref().is_some_and(|t| !t.contains(name)) => return None,
            None => Coercion::Value { to: name.to_string() },
        };
        if !bounds {
            return Some(resolved);
        }
        Some(Coercion::Elements { to: resolved.to().to_string(), array: format!("_{name}") })
    }

    /// Whether a cast that runs `coercion` keeps its argument's nullability. An element coercion
    /// needs the element type, and the array type a cast of the array may run.
    fn trusts_coercion(&self, coercion: &Coercion, bounds: bool) -> bool {
        match coercion {
            Coercion::Value { to } => self.cast(to),
            Coercion::Elements { to, array } => self.cast(to) && self.cast(array) && (!bounds || self.cast(&format!("_{to}"))),
        }
    }
}

/// The coercion PostgreSQL runs for a cast: one value, or each element of an array.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Coercion {
    /// One value, converted to this type.
    Value { to: String },
    /// Each element, converted to `to`. A cast of the array may also run the cast to `array`.
    Elements { to: String, array: String },
}

impl Coercion {
    /// The type whose cast decides nullability: the base type, or the element type.
    fn to(&self) -> &str {
        match self {
            Coercion::Value { to } | Coercion::Elements { to, .. } => to,
        }
    }
}

/// Read one rewritten statement's expression columns. SQLite's `?n` placeholders are read as
/// `$n`, which is how Postgres spells one; nothing runs against the database here.
pub fn plan(sql: &str, dialect: Dialect, trust: &Trust, columns: &Columns) -> Plan {
    kept_beside("infer::plan", sql, &(dialect, trust.clone(), columns.clone()), || crate::stack::run(|| plan_here(sql, dialect, trust, columns))).as_ref().clone()
}

fn plan_here(sql: &str, dialect: Dialect, trust: &Trust, columns: &Columns) -> Plan {
    let text = match dialect {
        Dialect::Postgres => sql.to_string(),
        Dialect::Sqlite | Dialect::Mysql | Dialect::Clickhouse | Dialect::Sqlserver => dollar_placeholders(sql),
    };
    let Ok(parsed) = crate::stack::view(&text) else { return Plan::default() };
    let version = parsed.protobuf.version;
    let Some(top) = parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|n| n.node.as_ref()) else {
        return Plan::default();
    };
    if let NodeEnum::SelectStmt(s) = top {
        if let Some(kind) = set_kind(s) {
            let arm = |a: &Option<Box<SelectStmt>>| a.as_deref().and_then(|a| arm_text(version, a, s.with_clause.as_ref()));
            return match (arm(&s.larg), arm(&s.rarg)) {
                (Some(left), Some(right)) => Plan { set_op: Some(SetOp { kind, left, right }), ..Plan::default() },
                _ => Plan::default(),
            };
        }
        if !s.values_lists.is_empty() {
            return values_plan(s, dialect, trust, columns);
        }
    }
    let Some((targets, from, with)) = top_context(top) else { return Plan::default() };
    // A write whose WITH clause has a query named like its target writes the table, where its leaf
    // probe, carrying the clause, would read the query by that name: the describe answers alone.
    if target_named_by_with(top, with) {
        return Plan::default();
    }
    // A grouping set nulls a grouping key in the rows of a set that leaves it out, which a probe
    // over the `FROM` alone never shows: every target that is or holds a key outside an aggregate
    // is nulled after it is read ([`GroupingKeys::null`]), and a leaf proves the rest, which the
    // sets leave as they are: an aggregate's arguments, and a column no set nulls.
    let grouped = matches!(top, NodeEnum::SelectStmt(s) if s.group_clause.iter().any(|g| matches!(g.node, Some(NodeEnum::GroupingSet(_)))));
    // Whether every group the statement's aggregates read holds a row.
    let nonempty = matches!(top, NodeEnum::SelectStmt(s) if dialect == Dialect::Postgres && statement_nonempty_input(s, trust));
    let windows: &[Node] = match top {
        NodeEnum::SelectStmt(s) => &s.window_clause,
        _ => &[],
    };
    let withs = Withs::default().with(with, columns);
    // The old and the new row of a RETURNING, with the relations a bare name is a column of first.
    let rows = Rows::of(top).map(|rows| (rows, Level::of(&from, &withs, columns)));
    let froms = (dialect == Dialect::Postgres).then(|| vec![Level::of(&from, &withs, columns)]);
    let fields = parsed.json().map(row_fields).unwrap_or_default();
    // The statement as the tree's JSON holds it, which the rules that read it as JSON read there.
    let statement = parsed.statement_json();
    let mut reader = Reader { dialect, trust, columns, withs, rows: rows.as_ref(), leaves: Some(Vec::new()), sources: Vec::new(), nonempty: vec![nonempty], narrowed: Vec::new(), scope: froms, windows, fields: Some(&fields), lockstep: targets_lockstep(top, targets, statement, dialect, trust), operands: Vec::new(), untested: false, aggregating: 0, branch: None };
    let scope = match top {
        NodeEnum::SelectStmt(s) if dialect == Dialect::Postgres => {
            reader.untested = reader.untested(s, statement);
            Some(if reader.untested { Scope::over(&s.from_clause, None, false, &mut reader) } else { Scope::of(s, &mut reader) })
        }
        _ => None,
    };
    // A column the WHERE narrows only by a call of a name a user also defined is narrowed in the
    // expressions that read it too: the leaf probe writes the statement's parameters as NULLs,
    // of no type, which check nothing there.
    if let Some(scope) = &scope {
        reader.narrowed.extend(scope.strict.iter().filter(|n| !n.checks.is_empty() || n.expr.is_some()).cloned());
    }
    // Where an outer join may null a table's row or a CHECK hold one of its columns to a value, a branch
    // of a CASE says more of the row than of the columns it tests. A grouping set nulls one column and
    // not another, and the row is then none of the table's; and a probe reads a RETURNING's old and new
    // rows as one, of which a test of the other says nothing.
    let two_rows = rows.as_ref().is_some_and(|(rows, _)| rows.names_one(targets));
    reader.branch = (dialect == Dialect::Postgres && !grouped && !two_rows && (columns.checked() || joins_outer(&from))).then(ReadBranch::default);
    // A HAVING narrows the aggregates it tests in the select list, which reads the same group.
    if let (Some(_), NodeEnum::SelectStmt(s)) = (&scope, top) {
        if let Some(having) = s.having_clause.as_deref() {
            let tested = reader.narrowings(having, true);
            reader.narrowed.extend(tested);
        }
    }
    // A `*` whose columns the FROM shows for certain is those columns, each read as the qualified
    // reference to it, which is what the WHERE's tests narrow.
    let level = scope.as_ref().map(|_| Level::of(&from, &reader.withs, columns));
    let keys = match top {
        NodeEnum::SelectStmt(s) if grouped => Some(GroupingKeys::of(s)),
        _ => None,
    };
    let starred = targets.iter().any(|t| matches!(t.node.as_ref(), Some(NodeEnum::ResTarget(rt)) if rt.val.as_deref().is_some_and(spreads)));
    let mut plan = Plan::default();
    for (position, target) in targets.iter().enumerate() {
        let Some(NodeEnum::ResTarget(rt)) = target.node.as_ref() else { continue };
        let Some(val) = rt.val.as_deref() else { continue };
        // `(row).*` is as many columns as the row's type has, none at all included, which the
        // rules do not count: a `*` whose columns the plan leaves to the describe.
        if spreads(val) {
            // Under grouping sets a `*` is the describe's, which the sets' keys degrade.
            let expanded = match (scope.as_ref().filter(|_| keys.is_none()), level.as_ref(), val.node.as_ref()) {
                (Some(scope), Some(level), Some(NodeEnum::ColumnRef(c))) => star_columns(c, level).map(|columns| {
                    columns.iter().map(|column| {
                        let node = Node { node: Some(NodeEnum::ColumnRef(column.clone())) };
                        scope.column(column, &node, &mut reader)
                    }).collect::<Vec<_>>()
                }),
                _ => None,
            };
            match expanded {
                Some(claims) if plan.star => plan.tail.extend(claims),
                Some(claims) => plan.head.extend(claims),
                None => {
                    plan.star = true;
                    plan.tail.clear();
                }
            }
            continue;
        }
        // A plain column reference is the describe tier's to answer, but for what the SELECT
        // around it proves: a strict WHERE on it, or that it is a table's whole row.
        let claim = match val.node.as_ref() {
            Some(NodeEnum::ColumnRef(c)) => scope.as_ref().and_then(|scope| scope.column(c, val, &mut reader)),
            // [`quantified_subqueries`] settles it whole.
            Some(NodeEnum::SubLink(s)) if dialect == Dialect::Postgres && quantified(s) => Some(Expr::Unknown),
            _ => Some(reader.read(val)),
        };
        // A grouping key is NULL in the rows a grouping set leaves it out of, whatever it is.
        let claim = match &keys {
            Some(keys) => claim.map(|c| keys.null(c, Some((position, crate::jsonshape::certain_name(rt).as_deref(), starred)), val, trust)),
            None => claim,
        };
        if plan.star {
            plan.tail.push(claim);
        } else {
            plan.head.push(claim);
        }
    }
    let leaves = reader.leaves.unwrap_or_default();
    plan.sources = reader.sources;
    if !leaves.is_empty() {
        // Every row the select list reads passed the WHERE, so the probe filters by it too: its
        // strict tests narrow the leaves and reduce outer joins there as they do here.
        let filter = match top {
            NodeEnum::SelectStmt(s) => s.where_clause.as_deref(),
            _ => None,
        };
        plan.leaves = select_text(version, &leaves, &from, filter, with);
        if !reader.operands.is_empty() {
            let null = Node { node: Some(NodeEnum::AConst(protobuf::AConst { isnull: true, location: -1, val: None })) };
            let plain: Vec<Node> = leaves.iter().enumerate().map(|(i, leaf)| if reader.operands.contains(&i) { null.clone() } else { leaf.clone() }).collect();
            plan.plain_leaves = select_text(version, &plain, &from, filter, with);
            plan.operands = reader.operands.clone();
        }
        plan.given = reader.branch.into_iter().flat_map(|branch| branch.read).filter_map(|(tests, places)| {
            let read: Vec<Node> = places.iter().map(|&at| leaves[at].clone()).collect();
            let filter = crate::branches::all(filter.into_iter().cloned().chain(tests).collect());
            Some(Given { probe: select_text(version, &read, &from, filter.as_ref(), with)?, leaves: places })
        }).collect();
    }
    plan
}

/// Per output column of a statement whose top SELECT groups by grouping sets, whether those sets
/// may null it: it is or holds a key outside an aggregate ([`GroupingKeys::null`]). A column read
/// as written that no set nulls keeps what its provenance says. Per target, which [`places`] puts
/// in its column: a `*` may expand to a key, so it is nulled.
pub fn grouping_nulled(sql: &str, trust: &Trust) -> Option<Vec<bool>> {
    let parsed = crate::stack::view(sql).ok()?;
    let Some(NodeEnum::SelectStmt(s)) = parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|n| n.node.as_ref()) else { return None };
    let keys = GroupingKeys::of(s);
    // A GROUP BY position counts the columns a `*` expands to, which the targets' places do not.
    let starred = s.target_list.iter().any(|t| matches!(t.node.as_ref(), Some(NodeEnum::ResTarget(rt)) if rt.val.as_deref().is_some_and(spreads)));
    s.target_list
        .iter()
        .enumerate()
        .map(|(position, target)| {
            let Some(NodeEnum::ResTarget(rt)) = target.node.as_ref() else { return None };
            let val = rt.val.as_deref()?;
            if spreads(val) {
                return Some(true);
            }
            let tree = key_tree(&serde_json::to_value(val).unwrap_or_default());
            let name = crate::jsonshape::certain_name(rt);
            Some(keys.holds(&tree, trust, true) || (keys.constant && !aggregated(&tree, trust)) || keys.is_key(Some((position, name.as_deref(), starred)), &tree))
        })
        .collect()
}

/// Whether an item of a GROUP BY may expand to the empty set: `()`, a ROLLUP or a CUBE, GROUPING SETS
/// that hold one, a parenthesized list of such; never an expression.
fn may_be_empty_set(node: &Node) -> bool {
    use protobuf::GroupingSetKind as K;
    let Some(NodeEnum::GroupingSet(set)) = node.node.as_ref() else { return false };
    match set.kind {
        k if k == K::GroupingSetEmpty as i32 || k == K::GroupingSetRollup as i32 || k == K::GroupingSetCube as i32 => true,
        k if k == K::GroupingSetSets as i32 => set.content.iter().any(may_be_empty_set),
        _ => set.content.iter().all(may_be_empty_set),
    }
}

/// Whether every group a SELECT's own aggregates read holds a row, in each row the SELECT returns:
/// a GROUP BY that never expands to the empty set forms each group from rows; a FROM that always
/// holds a row, with nothing before the grouping to drop it ([`RowProof`]), gives every group one,
/// the empty set's included; and a HAVING that lets only counts of one or more through ([`least_count`]) drops the
/// groups that hold none. It speaks of the aggregates' input, never of the SELECT's rows, which a
/// HAVING may still leave none of. `level` is the SELECT's FROM where it stands inside another
/// statement, as for [`aggregates`].
pub(crate) fn nonempty_input(s: &SelectStmt, trust: &Trust, level: Option<&Level>) -> bool {
    if set_kind(s).is_some() || !s.values_lists.is_empty() {
        return false;
    }
    groups_formed_from_rows(s) || RowProof::new(trust).keeps_a_row(s, &[]) || s.having_clause.as_deref().is_some_and(|having| least_count(having, trust, level) >= 1)
}

/// [`nonempty_input`] of a statement's own SELECT. A drafted one ([`Trust::drafted`]) has its
/// drafter's word for the groups of the queries its aggregates belong to, and the GROUP BY it
/// carries, which forms each group from rows as that query's does; nothing else of it says what
/// those groups hold.
pub(crate) fn statement_nonempty_input(s: &SelectStmt, trust: &Trust) -> bool {
    match trust.drafted {
        Some(held) => held || groups_formed_from_rows(s),
        None => nonempty_input(s, trust, None),
    }
}

/// Whether a GROUP BY forms every group from rows: it never expands to the empty set, whose one
/// group is there over no rows too. Its items are crossed, so the empty set is among the sets only
/// where every item may expand to it (`a, rollup (b)` never does).
fn groups_formed_from_rows(s: &SelectStmt) -> bool {
    !s.group_clause.is_empty() && !s.group_clause.iter().all(may_be_empty_set)
}

/// The entries of a select list a GROUP BY may name, anywhere in its grouping sets: the one at a
/// position (`GROUP BY 2`), and for a bare name each one that goes by it, or whose name the build
/// can't tell for certain ([`crate::jsonshape::certain_name`]), which may be it
/// (`(regexp_matches(…))[1]::int` goes by `regexp_matches`).
fn named_entries<'t>(items: &[Node], targets: &'t [Node]) -> Vec<&'t Node> {
    let mut named = Vec::new();
    for item in items {
        match item.node.as_ref() {
            Some(NodeEnum::GroupingSet(set)) => named.extend(named_entries(&set.content, targets)),
            Some(NodeEnum::RowExpr(row)) => named.extend(named_entries(&row.args, targets)),
            Some(NodeEnum::AConst(_)) => named.extend(integer_literal(item).and_then(|at| usize::try_from(at).ok()?.checked_sub(1)).and_then(|at| targets.get(at))),
            Some(NodeEnum::ColumnRef(c)) if c.fields.len() == 1 => {
                let Some(NodeEnum::String(name)) = c.fields[0].node.as_ref() else { continue };
                named.extend(targets.iter().filter(|t| matches!(t.node.as_ref(), Some(NodeEnum::ResTarget(rt)) if crate::jsonshape::certain_name(rt).is_none_or(|n| n == name.sval))));
            }
            _ => {}
        }
    }
    named
}

/// A WITH query a bare name in a FROM may read, and its body where that alone decides its rows: a
/// SELECT of a WITH that is not RECURSIVE.
#[derive(Clone, Copy)]
struct Cte<'a> {
    name: &'a str,
    body: Option<&'a SelectStmt>,
}

/// The proof that a SELECT's rows before grouping include one on every database state. It reads
/// each WITH query's body once, by where the body stands in the statement, however many names in
/// a chain of them read it: a body read twice by each next one would double the work at each link.
struct RowProof<'a> {
    trust: &'a Trust,
    bodies: RefCell<HashMap<*const SelectStmt, bool>>,
}

impl<'a> RowProof<'a> {
    fn new(trust: &'a Trust) -> RowProof<'a> {
        RowProof { trust, bodies: RefCell::new(HashMap::new()) }
    }

    fn one_value(&self, nodes: &[Node]) -> bool {
        nodes.iter().all(|n| one_value(n, Dialect::Postgres, self.trust))
    }

    /// Whether a SELECT's FROM holds a row and nothing drops it before the grouping: no WHERE, and
    /// no set-returning call in its GROUP BY or in an entry of its select list the GROUP BY may name
    /// by position or by name, which runs before the rows are grouped and may give none
    /// (`GROUP BY ROLLUP (generate_series(1, 0))`); every other entry runs after. No FROM is one
    /// row, and its items are crossed. `around` holds the WITH queries of the SELECTs around it, the
    /// innermost last.
    fn keeps_a_row(&self, s: &'a SelectStmt, around: &[Cte<'a>]) -> bool {
        if s.where_clause.is_some() || !self.one_value(&s.group_clause) || !named_entries(&s.group_clause, &s.target_list).into_iter().all(|t| one_value(t, Dialect::Postgres, self.trust)) {
            return false;
        }
        let mut scope = around.to_vec();
        if let Some(with) = &s.with_clause {
            scope.extend(with.ctes.iter().filter_map(|c| match c.node.as_ref() {
                Some(NodeEnum::CommonTableExpr(c)) => Some(Cte { name: &c.ctename, body: c.ctequery.as_deref().and_then(as_select).filter(|_| !with.recursive) }),
                _ => None,
            }));
        }
        s.from_clause.iter().all(|item| self.item_has_a_row(item, &scope))
    }

    /// Whether a FROM item holds a row on every database state: a subquery or a WITH query that
    /// returns one ([`RowProof::returns_a_row`]), an inner join of two such items on no condition
    /// or on `true`, an outer join whose preserved side does, whatever its condition, and a full
    /// join either of whose sides does. A table may be empty, and a name `scope` does not hold is
    /// read as one.
    fn item_has_a_row(&self, node: &'a Node, scope: &[Cte<'a>]) -> bool {
        use protobuf::JoinType as J;
        match node.node.as_ref() {
            // A schema-qualified name is a table, never the WITH query of that name. A WITH query
            // reads the ones before it.
            Some(NodeEnum::RangeVar(rv)) if rv.schemaname.is_empty() => {
                let Some(at) = scope.iter().rposition(|c| c.name == rv.relname) else { return false };
                let Some(body) = scope[at].body else { return false };
                if let Some(&known) = self.bodies.borrow().get(&std::ptr::from_ref(body)) {
                    return known;
                }
                let found = self.returns_a_row(body, &scope[..at]);
                self.bodies.borrow_mut().insert(std::ptr::from_ref(body), found);
                found
            }
            Some(NodeEnum::RangeSubselect(r)) => r.subquery.as_deref().and_then(as_select).is_some_and(|sub| self.returns_a_row(sub, scope)),
            Some(NodeEnum::JoinExpr(j)) => {
                let side = |n: Option<&'a Node>| n.is_some_and(|n| self.item_has_a_row(n, scope));
                let (left, right) = (j.larg.as_deref(), j.rarg.as_deref());
                match J::try_from(j.jointype) {
                    Ok(J::JoinInner) => !j.is_natural && j.using_clause.is_empty() && j.quals.as_deref().is_none_or(is_true) && side(left) && side(right),
                    Ok(J::JoinLeft) => side(left),
                    Ok(J::JoinRight) => side(right),
                    Ok(J::JoinFull) => side(left) || side(right),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Whether a SELECT returns a row on every database state, `around` as for
    /// [`RowProof::keeps_a_row`]: a VALUES list, a SELECT whose rows before grouping include one,
    /// and one that gives a row over no rows, whose GROUP BY may expand to the empty set or that
    /// aggregates without one. A HAVING, a set-returning call ([`one_value`]), a LIMIT, an OFFSET
    /// or a lock on a row may leave any of them none.
    fn returns_a_row(&self, s: &'a SelectStmt, around: &[Cte<'a>]) -> bool {
        if set_kind(s).is_some() || s.having_clause.is_some() || !s.locking_clause.is_empty() || !crate::cardinality::limit_keeps_a_row(s) || !self.one_value(&s.values_lists) || !self.one_value(&s.target_list) || !clauses_one_value(s, Dialect::Postgres, self.trust) {
            return false;
        }
        if !s.values_lists.is_empty() || self.keeps_a_row(s, around) {
            return true;
        }
        if !s.group_clause.is_empty() {
            return !groups_formed_from_rows(s);
        }
        // An aggregate here may be that of a query around the subquery this SELECT is a FROM item
        // of (`(SELECT max(o.v) AS x FROM t) s`), a value per row of `t`.
        let level = Level::of(&s.from_clause, &Withs::default(), &Columns::default());
        s.target_list.iter().any(|t| matches!(t.node.as_ref(), Some(NodeEnum::ResTarget(rt)) if rt.val.as_deref().is_some_and(|v| aggregates(v, Dialect::Postgres, self.trust, Some(&level), None, &|_| None))))
    }
}

/// The least number of rows a `count` of the SELECT's own finds in a group its HAVING keeps: what
/// a comparison of one with an integer literal lets through (`count(*) > 0`, `1 <= count(id)`,
/// `count(*) <> 0`), the most any term of an AND asks for, the least every term of an OR does, and
/// 0 for anything else. The `count` and the comparison are the built-ins whatever their operands,
/// and `level` is as for [`nonempty_input`]: a `count` of a query around the SELECT finds that
/// query's rows.
fn least_count(having: &Node, trust: &Trust, level: Option<&Level>) -> i64 {
    use protobuf::{AExprKind as K, BoolExprType as B};
    let counts = |n: &Node| {
        matches!(n.node.as_ref(), Some(NodeEnum::FuncCall(f)) if builtin_name(&f.funcname).as_deref() == Some("count") && trust.builtin("count")
            && (f.agg_star || f.args.len() == 1) && !f.func_variadic && level.is_none_or(|l| l.owns(f)))
    };
    let trusted = |op: &str| !trust.checked(op);
    match having.node.as_ref() {
        Some(NodeEnum::BoolExpr(b)) => {
            let terms = b.args.iter().map(|a| least_count(a, trust, level));
            match B::try_from(b.boolop) {
                Ok(B::AndExpr) => terms.max().unwrap_or(0),
                Ok(B::OrExpr) => terms.min().unwrap_or(0),
                _ => 0,
            }
        }
        Some(NodeEnum::AExpr(a)) => {
            let (Some(left), Some(right)) = (a.lexpr.as_deref(), a.rexpr.as_deref()) else { return 0 };
            match (K::try_from(a.kind), right.node.as_ref()) {
                // `x BETWEEN a AND b` is `x >= a AND x <= b`, and SYMMETRIC takes the two in order.
                (Ok(kind @ (K::AexprBetween | K::AexprBetweenSym)), Some(NodeEnum::List(bounds))) if counts(left) && trusted(">=") && trusted("<=") => {
                    let bounds: Option<Vec<i64>> = bounds.items.iter().take(if kind == K::AexprBetween { 1 } else { 2 }).map(integer_literal).collect();
                    bounds.and_then(|b| b.into_iter().min()).unwrap_or(0)
                }
                (Ok(K::AexprOp), _) => {
                    let Some(op) = builtin_name(&a.name).filter(|op| trusted(op)) else { return 0 };
                    // A literal on the left mirrors the comparison.
                    let (mirrored, literal) = match (counts(left), counts(right)) {
                        (true, _) => (false, integer_literal(right)),
                        (_, true) => (true, integer_literal(left)),
                        _ => return 0,
                    };
                    match (op.as_str(), mirrored, literal) {
                        (">", false, Some(n)) | ("<", true, Some(n)) => n + 1,
                        (">=", false, Some(n)) | ("<=", true, Some(n)) | ("=", _, Some(n)) => n,
                        ("<>", _, Some(0)) => 1,
                        _ => 0,
                    }
                }
                _ => 0,
            }
        }
        _ => 0,
    }
}

/// The value of an integer literal.
pub(crate) fn integer_literal(node: &Node) -> Option<i64> {
    match node.node.as_ref()? {
        NodeEnum::AConst(c) if !c.isnull => match c.val.as_ref()? {
            protobuf::a_const::Val::Ival(i) => Some(i.ival.into()),
            _ => None,
        },
        _ => None,
    }
}

/// Whether a node is the constant `true`.
pub(crate) fn is_true(node: &Node) -> bool {
    matches!(node.node.as_ref(), Some(NodeEnum::AConst(c)) if !c.isnull && matches!(&c.val, Some(protobuf::a_const::Val::Boolval(b)) if b.boolval))
}

/// The expressions a statement's grouping sets group by, which each is NULL in the rows of a set
/// that leaves it out: each written, as a canonical tree, and those that name an output column by
/// its name or its position. One that every set the GROUP BY expands to holds, as written, is
/// NULL in none of them, and is left out.
struct GroupingKeys {
    trees: Vec<String>,
    names: Vec<String>,
    positions: Vec<usize>,
    /// The names of the columns the keys read, and of the fields they select from rows: a target
    /// that reads a column or a field of one of these names outside an aggregate may be or hold
    /// the key, however the two are spelled, which Postgres matches by meaning (`a::bigint` and
    /// `a::int8`).
    columns: Vec<String>,
    /// Whether a key reads no column: any target may then be it.
    constant: bool,
}

impl GroupingKeys {
    fn of(s: &protobuf::SelectStmt) -> GroupingKeys {
        /// The expressions, as written, that every set an item of the GROUP BY expands to holds:
        /// a plain expression itself, those every set of `GROUPING SETS` holds, a parenthesized
        /// list's every member, and none of `ROLLUP`, `CUBE` or `()`, which expand to the empty set
        /// among others.
        fn always(v: &serde_json::Value) -> Vec<String> {
            use protobuf::GroupingSetKind as K;
            if let Some(set) = v.pointer("/node/GroupingSet") {
                let content: Vec<&serde_json::Value> = set.get("content").and_then(|c| c.as_array()).into_iter().flatten().collect();
                let kind = set.get("kind").and_then(|k| k.as_i64()).unwrap_or_default();
                return if kind == K::GroupingSetSimple as i64 {
                    content.into_iter().flat_map(always).collect()
                } else if kind == K::GroupingSetSets as i64 {
                    let mut each = content.into_iter().map(always);
                    let first = each.next().unwrap_or_default();
                    each.fold(first, |kept, set| kept.into_iter().filter(|k| set.contains(k)).collect())
                } else {
                    Vec::new()
                };
            }
            // A parenthesized list groups by each member; `ROW(a, b)` is one value, the row.
            let explicit = v.pointer("/node/RowExpr/row_format").and_then(|f| f.as_i64()) == Some(protobuf::CoercionForm::CoerceExplicitCall as i64);
            if let Some(args) = v.pointer("/node/RowExpr/args").and_then(|a| a.as_array()).filter(|_| !explicit) {
                return args.iter().flat_map(always).collect();
            }
            vec![v.to_string()]
        }
        fn collect(v: &serde_json::Value, inside: bool, always: &[String], keys: &mut GroupingKeys) {
            if let Some(set) = v.pointer("/node/GroupingSet") {
                for item in set.get("content").and_then(|c| c.as_array()).into_iter().flatten() {
                    collect(item, true, always, keys);
                }
                return;
            }
            if !inside || always.contains(&v.to_string()) {
                return;
            }
            // `ROLLUP ((a, b))` groups by each of the row's members together; `ROLLUP (ROW(a, b))` by
            // the row, one value, which is the key.
            let explicit = v.pointer("/node/RowExpr/row_format").and_then(|f| f.as_i64()) == Some(protobuf::CoercionForm::CoerceExplicitCall as i64);
            if let Some(args) = v.pointer("/node/RowExpr/args").and_then(|a| a.as_array()).filter(|_| !explicit) {
                for arg in args {
                    collect(arg, true, always, keys);
                }
                return;
            }
            // A bare integer in a grouping set is a position in the select list, never a constant
            // the other columns could hold.
            if let Some(k) = v.pointer("/node/AConst/val/Ival/ival").and_then(|k| k.as_u64()) {
                keys.positions.push(k as usize);
                return;
            }
            if let Some(fields) = v.pointer("/node/ColumnRef/fields").and_then(|f| f.as_array()) {
                if let [only] = fields.as_slice() {
                    if let Some(name) = only.pointer("/node/String/sval").and_then(|n| n.as_str()) {
                        keys.names.push(name.to_string());
                    }
                }
            }
            keys.trees.push(key_tree(v).to_string());
            let read = column_names(v);
            keys.constant |= read.is_empty();
            keys.columns.extend(read);
        }
        let mut keys = GroupingKeys { trees: Vec::new(), names: Vec::new(), positions: Vec::new(), columns: Vec::new(), constant: false };
        let items: Vec<serde_json::Value> = s.group_clause.iter().map(|item| canonical(&serde_json::to_value(item).unwrap_or_default())).collect();
        let always: Vec<String> = items.iter().flat_map(always).collect();
        for item in &items {
            collect(item, false, &always, &mut keys);
        }
        // A key that names an output column, by its name or its position, is that column's
        // expression, which another column may hold too (`ARRAY[concat(x)]` beside `concat(x) AS
        // k` under `ROLLUP (k)`). An input column of the name would come first, so this may add an
        // expression the grouping sets leave alone, which costs precision only.
        // A position past a `*` is one of the columns it expands to, which no target here names: a
        // key that may be any of them.
        let starred = s.target_list.iter().any(|t| matches!(t.node.as_ref(), Some(NodeEnum::ResTarget(rt)) if rt.val.as_deref().is_some_and(spreads)));
        keys.constant |= starred && !keys.positions.is_empty();
        for (position, target) in s.target_list.iter().enumerate() {
            let Some(NodeEnum::ResTarget(rt)) = target.node.as_ref() else { continue };
            let Some(val) = rt.val.as_deref() else { continue };
            // A bare name in the GROUP BY may be an output column's, its alias or else the name
            // Postgres gives it (`rollup (coalesce)`), which a name the port does not figure may
            // be any of.
            let named = match crate::jsonshape::certain_name(rt) {
                Some(name) => keys.names.contains(&name),
                None => !keys.names.is_empty(),
            };
            if named || keys.positions.contains(&(position + 1)) {
                let val = serde_json::to_value(val).unwrap_or_default();
                keys.trees.push(key_tree(&val).to_string());
                let read = column_names(&val);
                keys.constant |= read.is_empty();
                keys.columns.extend(read);
            }
        }
        // A function in FROM that gives one value a row goes by its item's name as it does by its
        // column's (`unnest(…) AS u (x)`), so a key that reads either is the other's too.
        for [item, column] in s.from_clause.iter().flat_map(names_of_one_value) {
            if keys.columns.contains(&item) || keys.columns.contains(&column) {
                keys.columns.extend([item, column]);
            }
        }
        keys
    }

    /// What the expression `val`, read as `claim`, is where grouping sets null their keys: NULL
    /// where it is a key or holds one outside an aggregate: by its output column's name (which an
    /// input column's of the same name would take first, so this may say yes for nothing), by its
    /// position (which a `*` before it moves), or by an expression it holds. Where the key is the whole
    /// value it is the value's nullable self; where it sits inside, an array of it may hold the
    /// NULL as an element (`ARRAY[a]` under `ROLLUP (a)`), and nothing is known. `column` is the
    /// output column's position, name and whether a `*` stands before it, where `val` is one.
    fn null(&self, claim: Expr, column: Option<(usize, Option<&str>, bool)>, val: &Node, trust: &Trust) -> Expr {
        let tree = key_tree(&serde_json::to_value(val).unwrap_or_default());
        // A key below the value's root may be NULL inside it, whether or not the value is a key too.
        // A key that reads no column may be any value no aggregate gives.
        if self.holds(&tree, trust, true) || (self.constant && !aggregated(&tree, trust)) {
            Expr::Nullable(Box::new(unsure_elements(claim)))
        } else if self.is_key(column, &tree) {
            Expr::Nullable(Box::new(claim))
        } else {
            claim
        }
    }

    /// Whether the value of canonical tree `tree`, of output column `column`, is a key whole.
    fn is_key(&self, column: Option<(usize, Option<&str>, bool)>, tree: &serde_json::Value) -> bool {
        // A GROUP BY cannot name GROUPING's column.
        if tree.pointer("/node/GroupingFunc").is_some() {
            return false;
        }
        // A name the port of `FigureColname` does not figure may be any bare name of a key.
        let by_name = |name: Option<&str>| match name {
            Some(name) => self.names.iter().any(|n| n == name),
            None => !self.names.is_empty(),
        };
        let named = column.is_some_and(|(position, name, starred)| by_name(name) || (!self.positions.is_empty() && (starred || self.positions.contains(&(position + 1)))));
        named || self.trees.contains(&tree.to_string()) || self.reads_key_column(tree)
    }

    /// Whether `v` is a column reference or a field of a row that reads a name a key reads.
    fn reads_key_column(&self, v: &serde_json::Value) -> bool {
        read_names(v).iter().any(|n| self.columns.contains(n))
    }

    /// Whether `v` is or holds a key outside an aggregate, `v` itself left out with `below`.
    fn holds(&self, v: &serde_json::Value, trust: &Trust, below: bool) -> bool {
        // An aggregate's arguments and GROUPING's are read before the grouping sets null anything.
        if aggregated(v, trust) {
            return false;
        }
        if !below && v.get("node").is_some() && (self.trees.contains(&v.to_string()) || self.reads_key_column(v)) {
            return true;
        }
        match v {
            serde_json::Value::Object(map) => map.values().any(|v| self.holds(v, trust, false)),
            serde_json::Value::Array(items) => items.iter().any(|v| self.holds(v, trust, false)),
            _ => false,
        }
    }
}

/// The item's name and the column's of each function of a FROM item, through its joins, that shows one
/// column under a name of its own: its alias's (`unnest(…) AS u (x)`), or a built-in's
/// (`jsonb_array_elements`'s `value`). Postgres reads the whole row of one that gives a scalar as that
/// column (`makeWholeRowVar`).
fn names_of_one_value(item: &Node) -> Vec<[String; 2]> {
    match item.node.as_ref() {
        Some(NodeEnum::JoinExpr(j)) => j.larg.iter().chain(&j.rarg).flat_map(|side| names_of_one_value(side)).collect(),
        Some(NodeEnum::RangeFunction(f)) if !f.ordinality && f.functions.len() == 1 => {
            let item = f.alias.as_ref().map(|a| a.aliasname.clone()).or_else(|| function_item_name(f));
            let column = match f.alias.as_ref().map_or(&[][..], |a| &a.colnames) {
                [] => match f.functions[0].node.as_ref() {
                    // However its arguments are written, which says nothing of its column.
                    Some(NodeEnum::List(l)) => match l.items.first().and_then(|call| call.node.as_ref()) {
                        Some(NodeEnum::FuncCall(call)) => builtin_name(&call.funcname).and_then(|name| FROM_FUNCTIONS.iter().find(|(n, ..)| *n == name)).and_then(|(.., shown)| match shown {
                            [(own, _)] => own.map(str::to_string),
                            _ => None,
                        }),
                        _ => None,
                    },
                    _ => None,
                },
                [column] => last_string(std::slice::from_ref(column)),
                _ => None,
            };
            item.zip(column).map(|(item, column)| [item, column]).into_iter().collect()
        }
        _ => Vec::new(),
    }
}

/// Whether `v` is an aggregate the rules read, or GROUPING, whose arguments are read before the
/// grouping sets null anything; any other call of a key may be NULL with it.
fn aggregated(v: &serde_json::Value, trust: &Trust) -> bool {
    if v.pointer("/node/GroupingFunc").is_some() {
        return true;
    }
    let Some(call) = v.pointer("/node/FuncCall") else { return false };
    let name = call.get("funcname").and_then(|f| f.as_array()).and_then(|f| f.last()).and_then(|n| n.pointer("/node/String/sval")).and_then(|n| n.as_str()).unwrap_or_default();
    let arity = call.get("args").and_then(|a| a.as_array()).map_or(0, Vec::len);
    // The aggregates the rules read ([`Reader::aggregates`]).
    const READ: &[&str] = &["count", "sum", "avg", "min", "max", "array_agg", "bit_and", "bit_or", "bool_and", "bool_or", "every", "string_agg"];
    let window = call.get("over").is_some_and(|o| !o.is_null());
    !window && (call.get("agg_star").and_then(|a| a.as_bool()) == Some(true) || ((READ.contains(&name) || POSTGRES_GROUPED_JSON.contains(&name)) && trust.aggregates(name, arity)))
}

/// The names one node reads: a column reference's column (a whole row's, for its alias alone),
/// the fields a selection from a row picks, and the name of a call of one argument, which may be
/// a column of the row it is given (`a(t)` is `t.a`); `*` is none.
fn read_names(v: &serde_json::Value) -> Vec<String> {
    let names = |list: Option<&serde_json::Value>| -> Vec<String> { list.and_then(|l| l.as_array()).into_iter().flatten().filter_map(|n| n.pointer("/node/String/sval").and_then(|s| s.as_str()).map(String::from)).collect() };
    let mut out: Vec<String> = names(v.pointer("/node/ColumnRef/fields")).into_iter().last().into_iter().collect();
    out.extend(names(v.pointer("/node/AIndirection/indirection")));
    if v.pointer("/node/FuncCall/args").and_then(|a| a.as_array()).is_some_and(|a| a.len() == 1) {
        out.extend(names(v.pointer("/node/FuncCall/funcname")).into_iter().last());
    }
    out
}

/// Every name a parse tree reads ([`read_names`]), at any depth.
fn column_names(v: &serde_json::Value) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(v: &serde_json::Value, out: &mut Vec<String>) {
        out.extend(read_names(v));
        match v {
            serde_json::Value::Object(map) => map.values().for_each(|v| walk(v, out)),
            serde_json::Value::Array(items) => items.iter().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    walk(v, &mut out);
    out
}

/// A parse tree as a grouping key is compared: [`canonical`], with each column reference by its
/// last name alone, so that `t.x` and `x` compare equal. Two columns of one name in different
/// tables compare equal too, which only reads more as a key.
fn key_tree(v: &serde_json::Value) -> serde_json::Value {
    fn unqualified(v: serde_json::Value) -> serde_json::Value {
        match v {
            serde_json::Value::Object(mut map) => {
                if let Some(fields) = map.get_mut("ColumnRef").and_then(|c| c.get_mut("fields")).and_then(|f| f.as_array_mut()) {
                    if fields.len() > 1 {
                        fields.drain(..fields.len() - 1);
                    }
                }
                // `ROW(a, b)` and `(a, b)` are one value spelled two ways.
                map.into_iter().filter(|(k, _)| k != "row_format").map(|(k, v)| (k, unqualified(v))).collect()
            }
            serde_json::Value::Array(items) => items.into_iter().map(unqualified).collect(),
            other => other,
        }
    }
    unqualified(canonical(v))
}

/// An expression a grouping set may null a value inside: each array it builds may hold that NULL
/// as an element, so each element is read as nullable, which keeps its type and so how the array
/// nests ([`items_nesting`]); a nested `ARRAY[…]` keeps its rows. A call that builds an array of
/// its arguments, and a call a user's overload may stand for, say nothing.
fn unsure_elements(expr: Expr) -> Expr {
    let each = |operands: Vec<Expr>| operands.into_iter().map(unsure_elements).collect::<Vec<_>>();
    match expr {
        Expr::Array { non_null, items, converted } => Expr::Array {
            non_null,
            items: items.into_iter().map(|item| match item {
                Expr::Array { .. } => unsure_elements(item),
                item => Expr::Nullable(Box::new(item)),
            }).collect(),
            converted,
        },
        Expr::Nullable(inner) => Expr::Nullable(Box::new(unsure_elements(*inner))),
        Expr::NullWith(inner, beside) => Expr::NullWith(Box::new(unsure_elements(*inner)), beside),
        Expr::Narrowed(inner) => Expr::Narrowed(Box::new(unsure_elements(*inner))),
        Expr::TypedAs(inner, at) => Expr::TypedAs(Box::new(unsure_elements(*inner)), at),
        Expr::Guarded(inner, types) => Expr::Guarded(Box::new(unsure_elements(*inner)), types),
        Expr::NotJsonb(inner) => Expr::NotJsonb(Box::new(unsure_elements(*inner))),
        Expr::NotJsonbItems(inner) => Expr::NotJsonbItems(Box::new(unsure_elements(*inner))),
        Expr::NotRow(inner, shared) => Expr::NotRow(Box::new(unsure_elements(*inner)), shared),
        Expr::CastsToPath(inner, types) => Expr::CastsToPath(Box::new(unsure_elements(*inner)), types),
        Expr::Every(operands, ty) => Expr::Every(each(operands), ty),
        Expr::Any(operands, ty) => Expr::Any(each(operands), ty),
        Expr::Call(_) | Expr::Trusted(_) | Expr::Unnested(_) => Expr::Unknown,
        Expr::Converted(c) => {
            let Converted { values, conversion } = *c;
            Expr::Converted(Box::new(Converted { values: unsure_elements(values), conversion }))
        }
        other => other,
    }
}

/// A parse tree's JSON without the source locations, so that two writings of one expression compare
/// equal.
fn canonical(v: &serde_json::Value) -> serde_json::Value {
    match v {
        serde_json::Value::Object(map) => map.iter().filter(|(k, _)| k.as_str() != "location").map(|(k, v)| (k.clone(), canonical(v))).collect(),
        serde_json::Value::Array(items) => items.iter().map(canonical).collect(),
        other => other.clone(),
    }
}

impl Plan {
    /// The claim for each of `count` result columns, in order, or nothing when the target list
    /// and the describe disagree about how many there are.
    pub fn claims(&self, count: usize) -> Vec<Option<&Expr>> {
        let known = self.head.len() + self.tail.len();
        if (!self.star && known != count) || known > count {
            return vec![None; count];
        }
        let mut out: Vec<Option<&Expr>> = self.head.iter().map(Option::as_ref).collect();
        out.resize(count - self.tail.len(), None);
        out.extend(self.tail.iter().map(Option::as_ref));
        out
    }

    /// Whether any claim reads a leaf, so the leaf probe is worth its describe.
    pub fn reads_leaves(&self) -> bool {
        self.head.iter().chain(&self.tail).flatten().any(reads_leaf)
    }
}

/// One expression's answer, given the leaf probe's described columns.
pub fn resolve(expr: &Expr, leaves: Option<&[DescribedColumn]>) -> Fact {
    resolve_may(expr, leaves).0
}

/// What a value may be where the rules name no type for it, which one walk over an expression
/// answers beside its [`Fact`] ([`resolve_may`]).
#[derive(Debug, Clone, Copy, PartialEq)]
struct May {
    /// Whether it may hold a `jsonb` value, which [`Expr::NotJsonb`] asks of its operand: its type
    /// is `jsonb`, or one a database defined, which may be a domain over it; or the rules name no
    /// type for it and one of the values it is made of may hold one. A parameter under a cast takes
    /// the cast's type, and a function the rules read without a type returns none that is `jsonb`
    /// ([`POSTGRES_JSONB`] names the ones that do).
    jsonb: bool,
    /// Whether it may be a path, which [`Ty::Add`] asks of its operands: its type is `path`, or one
    /// a database defined; or the rules name no type for it and it may be of any type, as a value
    /// the rules do not read and a cast to a type they do not name ([`Ty::Opaque`]) may; or it is
    /// made of values that may be ([`may_be_path`]). No function the rules read returns a path but
    /// of an argument that is one, and every built-in operator that returns a path takes one.
    path: bool,
}

impl May {
    const ANYTHING: May = May { jsonb: true, path: true };

    fn any(mays: &[May]) -> May {
        May { jsonb: mays.iter().any(|m| m.jsonb), path: mays.iter().any(|m| m.path) }
    }
}

/// Whether a `+` of operands that may be these is `path + path`, NULL where either path is closed.
fn adds_paths(ty: Ty, mays: &[May]) -> bool {
    ty == Ty::Add && mays.iter().all(|m| m.path)
}

/// Whether a value the rules name no type for, made of operands with these facts, may be a path
/// ([`May::path`]). Operands Postgres resolves to one type (`coalesce`, a `CASE`'s results) are no
/// path where one of them is of another type for certain, but for a string literal, which the rules
/// read as `text` and which takes the others' type; anything else may be a path where an operand
/// may.
fn may_be_path(ty: Ty, facts: &[Fact], mays: &[May]) -> bool {
    match ty {
        Ty::Opaque => true,
        Ty::Shared | Ty::Common => mays.iter().zip(facts).all(|(m, f)| m.path || f.type_oid == Some(oid::TEXT)),
        _ => mays.iter().any(|m| m.path),
    }
}

/// One expression's answer, and what it may be ([`May`]). Both come of one walk: asked apart, each
/// cast in a chain of casts, and each `+` in a chain of sums, would walk the chain below it again.
fn resolve_may(expr: &Expr, leaves: Option<&[DescribedColumn]>) -> (Fact, May) {
    const NOTHING: Fact = Fact { non_null: false, type_oid: None };
    // The fact, and what the value may be where the rules name no type for it.
    let (fact, untyped) = match expr {
        Expr::NonNull(type_oid) => (Fact { non_null: true, type_oid: *type_oid }, May { jsonb: false, path: true }),
        Expr::Unknown => (NOTHING, May::ANYTHING),
        // A column no probe answers for proves nothing non-null, but its type is the catalog's,
        // which says what it may be.
        Expr::Unread(type_oid) => (Fact { non_null: false, type_oid: *type_oid }, May::ANYTHING),
        Expr::Nullable(inner) => {
            let (fact, may) = resolve_may(inner, leaves);
            (Fact { non_null: false, ..fact }, may)
        }
        Expr::NullWith(inner, beside) => {
            let (fact, may) = resolve_may(inner, leaves);
            (Fact { non_null: fact.non_null && resolve_may(beside, leaves).0.non_null, ..fact }, may)
        }
        Expr::Leaf(i) => match leaves.and_then(|l| l.get(*i)) {
            Some(col) => (Fact { non_null: !col.nullable, type_oid: (col.type_oid != oid::UNKNOWN).then_some(col.type_oid) }, May::ANYTHING),
            None => (NOTHING, May::ANYTHING),
        },
        Expr::Row(i, _) => match leaves.and_then(|l| l.get(*i)) {
            Some(col) => (Fact { non_null: !col.nullable || col.own_row, type_oid: (col.type_oid != oid::UNKNOWN).then_some(col.type_oid) }, May::ANYTHING),
            None => (NOTHING, May::ANYTHING),
        },
        Expr::Every(operands, ty) => combined(operands, *ty, false, None, leaves),
        Expr::Any(operands, ty) => combined(operands, *ty, true, None, leaves),
        Expr::Guarded(inner, types) => {
            let (fact, may) = resolve_may(inner, leaves);
            (Fact { non_null: fact.non_null && fact.type_oid.is_some_and(|t| types.contains(&t)), ..fact }, may)
        }
        Expr::Array { non_null, .. } => (Fact { non_null: *non_null, type_oid: None }, May { jsonb: false, path: false }),
        Expr::Unnested(inner) => (Fact { non_null: column_items(inner, leaves) == Some(false), type_oid: None }, May::ANYTHING),
        Expr::NotJsonb(inner) => {
            let (fact, may) = resolve_may(inner, leaves);
            (Fact { non_null: fact.non_null && !may.jsonb, ..fact }, may)
        }
        Expr::Narrowed(inner) => {
            let (fact, may) = resolve_may(inner, leaves);
            (Fact { non_null: true, ..fact }, may)
        }
        Expr::TypedAs(inner, at) => {
            let (fact, may) = resolve_may(inner, leaves);
            let described = leaves.and_then(|l| l.get(*at)).map(|col| col.type_oid).filter(|t| *t != oid::UNKNOWN);
            (Fact { type_oid: fact.type_oid.or(described), ..fact }, may)
        }
        Expr::NotJsonbItems(inner) => resolve_may(inner, leaves),
        Expr::CastsToPath(inner, types) => {
            let (fact, may) = resolve_may(inner, leaves);
            // A value the rules name no type for may be of one of them.
            return (fact, May { path: may.path || fact.type_oid.is_none_or(|t| types.contains(&t)), ..may });
        }
        // `->` and `#>` give the column's own JSON; `->>` and `#>>` text.
        Expr::JsonPath { text, .. } => match json_read(expr, leaves) {
            Some(read) => (Fact { non_null: read.non_null, type_oid: Some(read.type_oid) }, May { jsonb: !text, path: false }),
            None => (NOTHING, May { jsonb: !text, path: false }),
        },
        Expr::Call(call) => called(call, None, leaves),
        Expr::Converted(c) => match &c.values {
            Expr::Every(operands, ty) => combined(operands, *ty, false, Some(&c.conversion), leaves),
            Expr::Any(operands, ty) => combined(operands, *ty, true, Some(&c.conversion), leaves),
            Expr::Call(call) => called(call, Some(&c.conversion), leaves),
            other => resolve_may(other, leaves),
        },
        Expr::Trusted(t) => resolve_may(if t.holds(leaves) { &t.then } else { &t.otherwise }, leaves),
        Expr::NotRow(inner, overloads) => {
            let (fact, may) = resolve_may(inner, leaves);
            (Fact { non_null: fact.non_null && fact.type_oid.is_some_and(|t| is_scalar(t, overloads.as_ref())), ..fact }, may)
        }
    };
    let may = match fact.type_oid {
        Some(ty) => May { jsonb: ty == oid::JSONB || ty >= FIRST_USER_OID, path: ty == PATH || ty >= FIRST_USER_OID },
        None => untyped,
    };
    (fact, may)
}

/// The casts a [`Conversion`] reads, where an implicit cast of a user's by a function may take part
/// in one: the catalog's, or `None` from a server that would not answer the catalog query, which
/// may have any. `None` outright where none can, as in a database that has none.
fn conversion_casts(trust: &Trust) -> Option<Option<Shared>> {
    match &trust.overloads {
        Some(overloads) if overloads.0.converts_by_function() => Some(Some(overloads.clone())),
        Some(_) => None,
        None if trust.asked.is_some() => Some(None),
        None => None,
    }
}

/// A set operation's arms' columns once Postgres has converted each pair to their common type,
/// which may pass one through an implicit cast of a user's by a function ([`Conversion`]): such a
/// column is nullable, and an array converted element by element through one may hold NULL.
pub fn convert_arms(left: &mut [DescribedColumn], right: &mut [DescribedColumn], trust: &Trust) {
    let Some(casts) = conversion_casts(trust) else { return };
    let conversion = Conversion { roles: vec![Role::Converted; 2], fixed: Vec::new(), casts };
    for (l, r) in left.iter_mut().zip(right.iter_mut()) {
        let types = [l.type_oid, r.type_oid].map(|t| (t != oid::UNKNOWN).then_some(t));
        for (at, column) in [l, r].into_iter().enumerate() {
            // A value converted whole through a function, an array's included, is whatever the
            // function returns.
            if conversion.may_convert(at, &types, false) {
                column.nullable = true;
                column.nullable_items = Some(true);
            }
            if conversion.may_convert(at, &types, true) {
                column.nullable_items = Some(true);
            }
        }
    }
}

/// Whether `ARRAY[…]`'s conversion of its elements to their common type ([`Conversion`]) may pass
/// one through a user's cast function. The rows of a multidimensional one take one type for all
/// their elements, and an element that is an array is converted element by element.
fn converted_items(items: &[Expr], conversion: &Conversion, leaves: Option<&[DescribedColumn]>, is_array: &dyn Fn(u32) -> bool) -> bool {
    let mut elements = Vec::new();
    array_elements_of(items, Some(conversion), false, &mut 0, &mut elements);
    converted_elements(&elements, &conversion.casts, leaves, is_array)
}

/// One value an array conversion reads: the expression, its role, the type the SQL fixes for it,
/// and the group it is converted in first: an `ARRAY[…]`'s own elements are one, converted to
/// their common type before the array is converted to another's element type.
struct Element<'a> {
    expr: &'a Expr,
    role: Role,
    fixed: Option<u32>,
    group: usize,
}

/// The elements of an array built from `items`, across the rows of a multidimensional one, each in
/// the role its conversion gives it and in the group of the constructor that lists it, numbered
/// from `next`. A nested `ARRAY[…]` of untyped literals alone is `text[]` before the outer one
/// converts it, as is one that stands alone beside other arrays (`nested`), so its literals are
/// `text` values there. An array whose elements the rules do not list (`enum_range(…)`) is one
/// element of a type the build does not name, in a group of its own.
fn array_elements_of<'a>(items: &'a [Expr], conversion: Option<&Conversion>, nested: bool, next: &mut usize, out: &mut Vec<Element<'a>>) {
    let group = *next;
    *next += 1;
    let all_untyped = nested && conversion.is_some_and(|c| !c.roles.is_empty() && c.roles.iter().all(|r| *r == Role::Apart));
    for (at, item) in items.iter().enumerate() {
        match item {
            Expr::Array { items, converted, .. } if !items.is_empty() || converted.is_some() => array_elements_of(items, converted.as_deref(), true, next, out),
            Expr::Array { .. } => {
                out.push(Element { expr: item, role: Role::Converted, fixed: None, group: *next });
                *next += 1;
            }
            item => {
                let role = conversion.and_then(|c| c.roles.get(at).copied()).unwrap_or(Role::Converted);
                let role = if all_untyped { Role::Converted } else { role };
                out.push(Element { expr: item, role, fixed: conversion.and_then(|c| c.fixed.get(at).copied().flatten()), group });
            }
        }
    }
}

/// Whether converting these elements to their common type may pass one through a user's cast
/// function ([`converted_items`]): within a group only by a cast between types of one category,
/// as `select_common_type` converts values, and across groups by any, as Postgres converts an
/// array element by element. An element that is an array converts its own elements so.
fn converted_elements(elements: &[Element], casts: &Option<Shared>, leaves: Option<&[DescribedColumn]>, is_array: &dyn Fn(u32) -> bool) -> bool {
    use std::collections::BTreeMap;
    // Per group, how many of its elements that decide the common type are of each type: each
    // distinct type and group is asked about once, however many elements share it.
    let mut groups: BTreeMap<usize, BTreeMap<Option<u32>, usize>> = BTreeMap::new();
    let mut asked: Vec<(Option<u32>, usize)> = Vec::new();
    for e in elements {
        let ty = resolve(e.expr, leaves).type_oid.or(e.fixed);
        if e.role != Role::Apart {
            *groups.entry(e.group).or_default().entry(ty).or_default() += 1;
        }
        if e.role == Role::Converted && !asked.contains(&(ty, e.group)) {
            asked.push((ty, e.group));
        }
    }
    asked.into_iter().any(|(from, group)| {
        // The others in its group, one element of its own type left out, and those of the rest.
        let same: Vec<Option<u32>> = groups.get(&group).into_iter().flatten().filter(|(t, n)| **t != from || **n > 1).map(|(t, _)| *t).collect();
        let mut across: Vec<Option<u32>> = groups.iter().filter(|(g, _)| **g != group).flat_map(|(_, types)| types.keys().copied()).collect();
        across.sort_unstable();
        across.dedup();
        let all: Vec<Option<u32>> = same.iter().chain(&across).copied().collect();
        let Some(casts) = casts else { return all.into_iter().any(|to| to.is_none() || to != from) };
        let scalar = || casts.0.may_convert(from, same.clone()) || casts.0.may_convert_elements(from, across.clone());
        match from {
            Some(t) if is_array(t) => casts.0.may_convert_items(from, all.clone()),
            Some(_) => scalar(),
            None => scalar() || casts.0.may_convert_items(from, all.clone()),
        }
    })
}

/// Whether these values are arrays the statement builds whose elements are all of one type the
/// build names, and so all of one array type, which no cast converts.
fn one_array_type(values: &[Expr], leaves: Option<&[DescribedColumn]>) -> bool {
    let mut elements = Vec::new();
    for value in values {
        if !matches!(value, Expr::Array { .. }) {
            return false;
        }
        array_elements_of(std::slice::from_ref(value), None, true, &mut 0, &mut elements);
    }
    let mut types = elements.iter().filter(|e| e.role != Role::Apart).map(|e| resolve(e.expr, leaves).type_oid.or(e.fixed));
    let Some(Some(first)) = types.next() else { return false };
    types.all(|t| t == Some(first))
}

/// Whether converting the operands of an [`Expr::Converted`] to their common type may make an
/// element of an array among them NULL. The elements of the arrays the statement builds and the
/// operands that are no arrays (`array_remove`'s value) are converted to one element type, each
/// array's in a group of its own ([`converted_elements`]), and an array the build names the type
/// of converts element by element. Beside both, an array of a type some such cast converts the
/// elements of, or an element of a type some cast takes part in, may be the one converted.
fn converted_operand_items(operands: &[Expr], conversion: &Conversion, leaves: Option<&[DescribedColumn]>, is_array: &dyn Fn(u32) -> bool) -> bool {
    let types: Vec<Option<u32>> = operands.iter().enumerate().map(|(at, o)| resolve(o, leaves).type_oid.or_else(|| conversion.fixed.get(at).copied().flatten())).collect();
    // Values of types the build names, none an array, make no element NULL.
    if operands.iter().zip(&types).all(|(o, t)| !matches!(o, Expr::Array { .. }) && t.is_some_and(|t| !is_array(t))) {
        return false;
    }
    let mut elements: Vec<Element> = Vec::new();
    let mut arrays: Vec<(usize, Option<u32>)> = Vec::new();
    let mut next = 0;
    for (at, operand) in operands.iter().enumerate() {
        let role = conversion.roles.get(at).copied().unwrap_or(Role::Converted);
        match operand {
            Expr::Array { .. } => array_elements_of(std::slice::from_ref(operand), None, true, &mut next, &mut elements),
            _ => match types[at] {
                Some(t) if is_array(t) => arrays.push((at, Some(t))),
                fixed => {
                    elements.push(Element { expr: operand, role, fixed, group: next });
                    next += 1;
                }
            },
        }
    }
    if converted_elements(&elements, &conversion.casts, leaves, is_array) {
        return true;
    }
    let array_conversion = Conversion { roles: arrays.iter().map(|(at, _)| conversion.roles.get(*at).copied().unwrap_or(Role::Converted)).collect(), fixed: Vec::new(), casts: conversion.casts.clone() };
    let array_types: Vec<Option<u32>> = arrays.iter().map(|(_, t)| *t).collect();
    if (0..arrays.len()).any(|at| array_conversion.may_convert(at, &array_types, true) || array_conversion.may_convert(at, &array_types, false)) {
        return true;
    }
    // A cast of a user's from an array type converts an array whole, into whatever its function
    // returns; one the statement builds is of a type the build does not name.
    let arrays_convert = conversion.casts.as_ref().is_none_or(|casts| casts.0.converts_arrays());
    if arrays_convert && !one_array_type(operands, leaves) && operands.iter().filter(|o| matches!(o, Expr::Array { .. })).count() + arrays.len() > 1 {
        return true;
    }
    let converted: Vec<Option<u32>> = elements.iter().filter(|e| e.role == Role::Converted).map(|e| resolve(e.expr, leaves).type_oid.or(e.fixed)).collect();
    if arrays.is_empty() || converted.is_empty() {
        return false;
    }
    let Some(casts) = &conversion.casts else { return true };
    arrays.iter().any(|(_, t)| casts.0.may_convert_items(*t, [None]) || casts.0.may_convert_items(None, [*t]))
        || converted.iter().any(|t| casts.0.may_convert_elements(*t, [None]) || casts.0.may_convert_elements(None, [*t]))
}

/// An [`Expr::Every`] (non-null when every operand is) or an [`Expr::Any`] (when any is), its
/// operands converted as `conversion` says first, as [`resolve_may`] answers it.
fn combined(operands: &[Expr], ty: Ty, any: bool, conversion: Option<&Conversion>, leaves: Option<&[DescribedColumn]>) -> (Fact, May) {
    let (mut facts, mays): (Vec<Fact>, Vec<May>) = operands.iter().map(|o| resolve_may(o, leaves)).unzip();
    let type_oid = ty.of(&facts);
    let path = may_be_path(ty, &facts, &mays);
    if let Some(conversion) = conversion {
        conversion.settle(&mut facts, operands, leaves);
    }
    let non_null = if any { facts.iter().any(|f| f.non_null) } else { !facts.is_empty() && facts.iter().all(|f| f.non_null) && !adds_paths(ty, &mays) };
    (Fact { non_null, type_oid }, May { path, ..May::any(&mays) })
}

/// An [`Expr::Call`], its arguments converted as `conversion` says first, as [`resolve_may`]
/// answers it.
fn called(call: &Call, conversion: Option<&Conversion>, leaves: Option<&[DescribedColumn]>) -> (Fact, May) {
    let (mut facts, mays): (Vec<Fact>, Vec<May>) = call.args.iter().map(|a| resolve_may(a, leaves)).unzip();
    if let Some(conversion) = conversion {
        conversion.settle(&mut facts, &call.args, leaves);
    }
    match call.over(&facts, leaves) {
        Some(fact) => {
            let may = May::any(&mays);
            let (non_null, path) = match call.claim {
                Claim::Every(_, ty) => (fact.non_null && !adds_paths(ty, &mays), may_be_path(ty, &facts, &mays)),
                _ => (fact.non_null, true),
            };
            (Fact { non_null, ..fact }, May { jsonb: matches!(call.claim, Claim::Every(..) | Claim::Nullable(_)) && may.jsonb, path })
        }
        // A user's overload may return anything.
        None => (Fact { non_null: false, type_oid: None }, May::ANYTHING),
    }
}

/// The row types below `FirstGenbkiObjectId`, the same on PostgreSQL 14 to 18: `pg_type`,
/// `pg_attribute`, `pg_proc`, `pg_class`, `pg_database`, `pg_authid`, `pg_auth_members`,
/// `pg_shseclabel`, `pg_subscription`, and `record`. Every other catalog's row type has an oid of
/// 10000 or more, which `initdb` assigns.
const ROWS_BELOW_GENBKI: &[u32] = &[71, 75, 81, 83, 1248, 2249, 2842, 2843, 4066, 6101];
/// `FirstGenbkiObjectId`: every built-in type below it is one of the server's own source.
const FIRST_GENBKI_OID: u32 = 10000;

/// Whether a value of type `ty` is no row, which a call of one argument could read a column of
/// (`ParseFuncOrColumn`): as the trust query lists the row types and the types of a user's that are
/// none ([`crate::resolution::Overloads::is_scalar`]), or where it did not, a built-in type below
/// 10000 but those [`ROWS_BELOW_GENBKI`] names.
fn is_scalar(ty: u32, overloads: Option<&Shared>) -> bool {
    overloads.and_then(|o| o.0.is_scalar(ty)).unwrap_or(ty < FIRST_GENBKI_OID && !ROWS_BELOW_GENBKI.contains(&ty))
}

/// Whether an argument is no row whatever the build knows of its type, so that a call of one
/// argument over it is never a column of it: a constant, a parameter, a test, and a call of a
/// function or an operator the rules read, none of whose built-ins returns a row. The rules prove
/// such a call non-null only where it is the built-in, a projection of its own argument included
/// ([`Expr::NotRow`]); one they do not prove non-null leaves the call over it unproven too.
fn no_row(node: &Node) -> bool {
    use protobuf::AExprKind as K;
    match node.node.as_ref() {
        Some(NodeEnum::AConst(_) | NodeEnum::ParamRef(_) | NodeEnum::BoolExpr(_) | NodeEnum::NullTest(_) | NodeEnum::BooleanTest(_) | NodeEnum::SqlvalueFunction(_)) => true,
        // A scalar subquery is the value of its one column, which may be a row; `ARRAY(…)` is an
        // array, and the others are tests.
        Some(NodeEnum::SubLink(s)) => s.sub_link_type != protobuf::SubLinkType::ExprSublink as i32,
        Some(NodeEnum::FuncCall(f)) => builtin_name(&f.funcname).is_some_and(|n| !POSTGRES_ROW_RESULTS.contains(&n.as_str()) && postgres_function_names().contains(&n.as_str())),
        // An operator returns what its function does, a user's a row if they wrote it so, and
        // `LIKE` and `SIMILAR TO` are the operators `~~` and `~`; the rest test, and the server
        // refuses an `=` beside `ANY`, `IN` or `IS DISTINCT FROM` that returns no boolean.
        Some(NodeEnum::AExpr(a)) => match K::try_from(a.kind) {
            Ok(K::AexprOp | K::AexprLike | K::AexprIlike | K::AexprSimilar) => {
                builtin_name(&a.name).is_some_and(|o| POSTGRES_OPERATORS.contains(&o.as_str()) || POSTGRES_STRICT_OPERATORS.contains(&o.as_str()))
            }
            Ok(K::AexprNullif) | Err(_) => false,
            Ok(_) => true,
        },
        _ => false,
    }
}

/// What a JSON read at literal keys finds ([`Expr::JsonPath`]), given the leaf probe.
#[derive(Debug, Clone, PartialEq)]
pub struct JsonRead {
    /// The canonical schema of the values found there ([`crate::schema_type`]).
    pub schema: serde_json::Value,
    /// Whether the read is never NULL: the column is not, each step finds a value for certain, and
    /// the text read finds no JSON null, which it answers with SQL NULL.
    pub non_null: bool,
    /// What the read gives: the column's own JSON type, or `text`.
    pub type_oid: u32,
    /// Whether the read gives text.
    pub text: bool,
    /// Whether every server reads each key on the way as it is written, which a read of an array
    /// inside the values needs ([`DescribedColumn::document_unsure`]).
    pub as_written: bool,
}

impl JsonRead {
    /// The strings a text read gives, where the schema keeps the value to a list of strings (and
    /// a JSON null, which the read answers with SQL NULL), in an `enum` or a union of them: a
    /// JSON string reads as the string.
    pub fn strings(&self) -> Option<Vec<String>> {
        crate::schema_type::listed_strings(&self.schema).map(|(strings, _)| strings)
    }
}

/// What an [`Expr::JsonPath`] finds: only a `json` or `jsonb` column a CHECK holds to a JSON
/// Schema says anything, each step reading that schema's values as the server reads the value's
/// ([`crate::schema_type::at_steps`]). `None` for any other read.
pub fn json_read(expr: &Expr, leaves: Option<&[DescribedColumn]>) -> Option<JsonRead> {
    // What a test of the statement finds of the read is that it is not NULL.
    let (expr, tested) = match expr {
        Expr::Narrowed(inner) => (inner.as_ref(), true),
        _ => (expr, false),
    };
    let Expr::JsonPath { base, path, text, as_written, tested: inside } = expr else { return None };
    let (column, narrowed) = match base.as_ref() {
        Expr::Leaf(i) => (*i, false),
        Expr::Narrowed(inner) => match inner.as_ref() {
            Expr::Leaf(i) => (*i, true),
            _ => return None,
        },
        _ => return None,
    };
    let col = leaves?.get(column)?;
    if col.type_oid != oid::JSONB && col.type_oid != oid::JSON {
        return None;
    }
    let as_written = *as_written && !col.document_unsure;
    // A read the statement tests is typed only by keys every server reads as they are written.
    if !as_written && (tested || *inside) {
        return None;
    }
    let (schema, found) = crate::schema_type::at_steps(col.document.as_ref()?, path, col.type_oid == oid::JSONB, as_written)?;
    let non_null = tested || ((narrowed || !col.nullable) && found && !(*text && crate::schema_type::admits(&schema, &serde_json::Value::Null)));
    Some(JsonRead { schema, non_null, type_oid: if *text { oid::TEXT } else { col.type_oid }, text: *text, as_written })
}

/// What the statement says about an array expression's elements, given the leaf probe and which
/// type oids are arrays ([`DescribedColumn::nullable_items`]). Only an array the statement builds
/// says anything: `Some(true)` when an element may be NULL (`ARRAY[nickname]`, `array_agg(u.email)`
/// over a LEFT JOIN, a literal that spells NULL), `Some(false)` when every element is proven
/// non-null. A column's array says what the leaf probe says of its elements, which a CHECK
/// settles. A function's array, `ARRAY(SELECT …)`, an element that is itself an array
/// (`array_agg(tags)` is two-dimensional, its elements the tags', which [`collected_items`] reads)
/// and one that reads a column the leaf probe does not ([`Expr::Unread`]) say nothing: `None`. A
/// `CASE`, a `coalesce` or an operator over arrays may return any operand's elements.
pub fn items_nullable(expr: &Expr, leaves: Option<&[DescribedColumn]>, is_array: &dyn Fn(u32) -> bool) -> Option<bool> {
    match expr {
        Expr::Array { items, converted, .. } => match converted {
            Some(conversion) if converted_items(items, conversion, leaves, is_array) => Some(true),
            _ => array_items(items, leaves, is_array),
        },
        Expr::Nullable(inner) | Expr::NullWith(inner, _) | Expr::Guarded(inner, _) | Expr::NotJsonb(inner) | Expr::Narrowed(inner) | Expr::TypedAs(inner, _) | Expr::NotRow(inner, _) | Expr::CastsToPath(inner, _) => items_nullable(inner, leaves, is_array),
        // An array converted element by element through a user's cast function may hold a NULL
        // where it held a value.
        Expr::Converted(c) => {
            let operands = match &c.values {
                Expr::Every(operands, _) | Expr::Any(operands, _) => operands.as_slice(),
                Expr::Call(call) => call.args.as_slice(),
                _ => &[],
            };
            // `array_remove(a, NULL)` removes every NULL the conversion makes, where its NULL
            // stays NULL: an untyped one, which no cast converts, or one of a type no cast of a
            // user's converts from, since a function that is not strict may make it a value.
            let stays_null = c.conversion.roles.get(1) == Some(&Role::Apart)
                || operands.get(1).and_then(|o| resolve(o, leaves).type_oid).is_some_and(|t| c.conversion.casts.as_ref().is_some_and(|casts| !casts.0.may_convert_elements(Some(t), [None])));
            let removes_null = matches!(&c.values, Expr::Call(call) if call.claim == Claim::Removed(true)) && stays_null;
            if !removes_null && converted_operand_items(operands, &c.conversion, leaves, is_array) {
                return Some(true);
            }
            items_nullable(&c.values, leaves, is_array)
        }
        // A JSON null among the elements becomes NULL in the cast, which a CHECK that keeps out
        // SQL NULL lets through.
        Expr::NotJsonbItems(inner) => match items_nullable(inner, leaves, is_array) {
            Some(false) if may_hold_jsonb(inner, leaves) => Some(true),
            items => items,
        },
        Expr::Every(operands, ty) | Expr::Any(operands, ty) => operands_items(operands, *ty, leaves, is_array),
        // A column's array holds what the leaf probe says of its elements, which a CHECK settles
        // (`array_position(tags, NULL) IS NULL`), so `coalesce(tags, '{}')` keeps it.
        Expr::Leaf(i) => leaves.and_then(|l| l.get(*i)).and_then(|c| c.nullable_items),
        Expr::NonNull(_) | Expr::Unknown | Expr::Unread(_) | Expr::Row(..) | Expr::JsonPath { .. } | Expr::Unnested(_) => None,
        // A user's overload may return any elements.
        Expr::Call(call) => match (call.fact(leaves), &call.claim) {
            (None, _) | (Some(_), Claim::NonNull(_) | Claim::Nullable(_)) => None,
            (Some(_), Claim::Array(_)) => array_items(&call.args, leaves, is_array),
            (Some(_), Claim::Every(_, ty)) => operands_items(&call.args, *ty, leaves, is_array),
            (Some(_), Claim::Removed(true)) => Some(false),
            (Some(_), Claim::Removed(false)) => call.args.first().and_then(|a| items_nullable(a, leaves, is_array)),
        },
        Expr::Trusted(t) => items_nullable(if t.holds(leaves) { &t.then } else { &t.otherwise }, leaves, is_array),
    }
}

/// What the leaf probe says of the elements of a column's array (`tags`, or `tags` in a `CASE` arm
/// that runs only where it is not NULL): `None` for any other expression.
fn column_items(expr: &Expr, leaves: Option<&[DescribedColumn]>) -> Option<bool> {
    match expr {
        Expr::Leaf(i) => leaves?.get(*i)?.nullable_items,
        Expr::Narrowed(inner) => column_items(inner, leaves),
        _ => None,
    }
}

/// What an array of arrays the statement builds says of its innermost elements, where it collects
/// arrays ([`Nesting::element`]): `array_agg(tags)`, `ARRAY[tags, tags]` and their nested rows hold
/// the elements of every array they collect, so each says what [`items_nullable`] says of its own,
/// and a NULL array adds none, since `ARRAY[…]` skips it and `array_agg` refuses it. Any other
/// array says nothing: `None`.
pub fn collected_items(expr: &Expr, leaves: Option<&[DescribedColumn]>, is_array: &dyn Fn(u32) -> bool) -> Option<bool> {
    let each = |items: &[Expr]| join_items(items.iter().map(|item| match item {
        Expr::Array { .. } => collected_items(item, leaves, is_array),
        _ => items_nullable(item, leaves, is_array),
    }));
    match expr {
        Expr::Array { items, converted: None, .. } => each(items),
        Expr::Nullable(inner) | Expr::NullWith(inner, _) | Expr::Narrowed(inner) | Expr::TypedAs(inner, _) => collected_items(inner, leaves, is_array),
        Expr::Call(call) => match (call.fact(leaves), &call.claim) {
            (Some(_), Claim::Array(_)) => each(&call.args),
            _ => None,
        },
        Expr::Trusted(t) => collected_items(if t.holds(leaves) { &t.then } else { &t.otherwise }, leaves, is_array),
        _ => None,
    }
}

/// How an array the statement builds nests where its elements are arrays themselves
/// ([`DescribedColumn::nested`]), which adds dimensions the describe cannot show, since it reports
/// the elements' own array type. `rows` counts the levels of rows over the innermost arrays: an
/// array literal's rows (`ARRAY[ARRAY[1, 2]]` has one), an aggregate's or a subquery's of arrays it
/// builds (`array_agg(ARRAY[a, b])`, `ARRAY(SELECT ARRAY[a, b] …)`). `element` is the type of the
/// arrays the innermost ones collect (`array_agg(tags)`, `ARRAY[tags, tags]`,
/// `ARRAY(SELECT tags …)`), each of any depth as a column's array is; without one, the innermost
/// arrays' elements are no arrays for certain. Postgres's arrays are rectangular and hold no NULL in
/// place of a row or an element array (`array_agg` refuses a NULL array), so each level is a
/// non-null position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Nesting {
    pub rows: u32,
    pub element: Option<u32>,
}

impl Nesting {
    /// An array whose elements are no arrays, for certain.
    const FLAT: Nesting = Nesting { rows: 0, element: None };
}

/// How an array expression nests ([`Nesting`]), given the leaf probe and whether a type oid is an
/// array (`None` for a type not read); `None` where its elements are no arrays, or where nothing
/// certain is known of them.
pub fn nesting(expr: &Expr, leaves: Option<&[DescribedColumn]>, is_array: &dyn Fn(u32) -> Option<bool>) -> Option<Nesting> {
    let nested = match expr {
        Expr::Array { items, .. } => items_nesting(items, leaves, is_array),
        Expr::Nullable(inner) | Expr::NullWith(inner, _) | Expr::Guarded(inner, _) | Expr::NotJsonb(inner) | Expr::NotJsonbItems(inner) | Expr::Narrowed(inner) | Expr::TypedAs(inner, _) | Expr::NotRow(inner, _) | Expr::CastsToPath(inner, _) => nesting(inner, leaves, is_array),
        // Converting an array element by element keeps its dimensions.
        Expr::Converted(c) => return nesting(&c.values, leaves, is_array),
        // So does a cast to an array type, and a cast written on an element keeps it an array.
        // Without the leaf probe an element is an array only where the statement writes it as one:
        // the describe gives a column of a domain over an array as that array, and each value of
        // one is a single element of the cast's.
        Expr::Every(operands, Ty::Is(ty)) if is_array(*ty) == Some(true) => operands.first().and_then(|array| {
            let read = nesting(array, leaves, is_array)?;
            let written = if leaves.is_some() { nesting(array, None, is_array) } else { Some(read) };
            Some(Nesting { element: written.and_then(|n| n.element).map(|_| *ty), ..read })
        }),
        Expr::Call(call) => match (call.fact(leaves), &call.claim) {
            (Some(_), Claim::Array(_)) => items_nesting(&call.args, leaves, is_array),
            _ => None,
        },
        Expr::Trusted(t) => nesting(if t.holds(leaves) { &t.then } else { &t.otherwise }, leaves, is_array),
        _ => None,
    };
    nested.filter(|n| *n != Nesting::FLAT)
}

/// How an array built from `items` nests: one item that is an array decides it, since Postgres's
/// arrays are rectangular, and it is [`Nesting::FLAT`] only where every item is of a type that is
/// no array, for certain.
fn items_nesting(items: &[Expr], leaves: Option<&[DescribedColumn]>, is_array: &dyn Fn(u32) -> Option<bool>) -> Option<Nesting> {
    let mut flat = true;
    for item in items {
        match item {
            // A nested constructor is a row of the result, one level over its own nesting. A literal
            // beside one says nothing of its depth, which another item may.
            Expr::Array { items, .. } => match items_nesting(items, leaves, is_array) {
                Some(n) => return Some(Nesting { rows: n.rows + 1, ..n }),
                None => flat = false,
            },
            _ => {
                // Whether an element may be NULL says nothing of its type.
                let typed = match item {
                    Expr::Nullable(inner) | Expr::NullWith(inner, _) => inner.as_ref(),
                    item => item,
                };
                let typed = match typed {
                    Expr::Converted(c) => &c.values,
                    typed => typed,
                };
                let type_oid = match typed {
                    Expr::Unread(type_oid) => *type_oid,
                    // `||`, `array_append` and `array_prepend` of an array are of its type.
                    Expr::Every(operands, Ty::Concat | Ty::Appends) => operands.iter().find_map(|o| resolve(o, leaves).type_oid.filter(|t| is_array(*t) == Some(true))),
                    _ => resolve(typed, leaves).type_oid,
                };
                match type_oid.map(|t| (t, is_array(t))) {
                    Some((t, Some(true))) => return Some(Nesting { rows: 0, element: Some(t) }),
                    Some((_, Some(false))) => {}
                    _ => flat = false,
                }
            }
        }
    }
    flat.then_some(Nesting::FLAT)
}

/// What an array built from `items` says of its elements ([`items_nullable`]).
fn array_items(items: &[Expr], leaves: Option<&[DescribedColumn]>, is_array: &dyn Fn(u32) -> bool) -> Option<bool> {
    join_items(items.iter().map(|e| match e {
        // A nested `ARRAY[…]` is a row of a multidimensional array, its elements the result's.
        Expr::Array { .. } => items_nullable(e, leaves, is_array),
        _ if reads_unread(e) => None,
        _ => {
            let fact = resolve(e, leaves);
            match fact.type_oid {
                _ if !fact.non_null => Some(true),
                Some(t) if !is_array(t) => Some(false),
                _ => None,
            }
        }
    }))
}

/// Whether an expression reads a column the reader had no leaf probe for ([`Expr::Unread`]).
fn reads_unread(expr: &Expr) -> bool {
    match expr {
        Expr::Unread(_) => true,
        Expr::Nullable(inner) | Expr::NullWith(inner, _) | Expr::Guarded(inner, _) | Expr::NotJsonb(inner) | Expr::NotJsonbItems(inner) | Expr::Narrowed(inner) | Expr::TypedAs(inner, _) | Expr::NotRow(inner, _) | Expr::CastsToPath(inner, _) | Expr::Unnested(inner) => reads_unread(inner),
        Expr::JsonPath { base, .. } => reads_unread(base),
        Expr::Every(operands, _) | Expr::Any(operands, _) => operands.iter().any(reads_unread),
        Expr::Array { items, .. } => items.iter().any(reads_unread),
        Expr::NonNull(_) | Expr::Unknown | Expr::Leaf(_) | Expr::Row(..) => false,
        Expr::Call(call) => call.args.iter().any(reads_unread),
        Expr::Trusted(t) => reads_unread(&t.then) || reads_unread(&t.otherwise),
        Expr::Converted(c) => reads_unread(&c.values),
    }
}

/// Every type the rules name for `expr` or a value it is made of, given the leaf probe: what
/// [`items_nullable`] and [`nesting`] ask [`resolve`] and `is_array` about.
pub fn named_types(expr: &Expr, leaves: Option<&[DescribedColumn]>, out: &mut Vec<u32>) {
    out.extend(resolve(expr, leaves).type_oid);
    match expr {
        Expr::Nullable(inner) | Expr::NullWith(inner, _) | Expr::Guarded(inner, _) | Expr::NotJsonb(inner) | Expr::NotJsonbItems(inner) | Expr::Narrowed(inner) | Expr::TypedAs(inner, _) | Expr::NotRow(inner, _) | Expr::CastsToPath(inner, _) | Expr::Unnested(inner) => named_types(inner, leaves, out),
        Expr::Every(operands, _) | Expr::Any(operands, _) => operands.iter().for_each(|o| named_types(o, leaves, out)),
        Expr::Array { items, .. } => items.iter().for_each(|i| named_types(i, leaves, out)),
        Expr::Call(call) => call.args.iter().for_each(|a| named_types(a, leaves, out)),
        Expr::Trusted(t) => {
            named_types(&t.then, leaves, out);
            named_types(&t.otherwise, leaves, out);
        }
        Expr::Converted(c) => named_types(&c.values, leaves, out),
        Expr::NonNull(_) | Expr::Unknown | Expr::Unread(_) | Expr::Leaf(_) | Expr::Row(..) | Expr::JsonPath { .. } => {}
    }
}

/// What the operands of an [`Expr::Every`] or an [`Expr::Any`] of type `ty` say of the elements
/// of the array it is: each operand's own elements, as a `CASE`'s or a `coalesce`'s arrays. `||`,
/// `array_append` and `array_prepend` also take a value that is no array, which is one element of
/// the result: where an operand of one is of a type that is no array for certain it is such an
/// element, which may be NULL where the operand may, and where its type is not known it may be
/// either, and says nothing, unless it builds an array. A string literal there is an array beside
/// an array (`tags || '{a}'`), whatever type it reads as alone, and holds what it spells.
fn operands_items(operands: &[Expr], ty: Ty, leaves: Option<&[DescribedColumn]>, is_array: &dyn Fn(u32) -> bool) -> Option<bool> {
    if !matches!(ty, Ty::Concat | Ty::Appends) {
        return join_items(operands.iter().map(|o| items_nullable(o, leaves, is_array)));
    }
    join_items(operands.iter().map(|o| {
        if spelled_array(o) || builds_array(o) {
            return items_nullable(o, leaves, is_array);
        }
        let fact = resolve(o, leaves);
        match fact.type_oid {
            // A non-null element adds no NULL, but says nothing more of the others either.
            Some(t) if !is_array(t) => (!fact.non_null).then_some(true),
            Some(_) => items_nullable(o, leaves, is_array),
            None => None,
        }
    }))
}

/// Whether an expression is a string literal that spells an array (`'{a,b}'`), as
/// [`Reader::read`] reads one.
fn spelled_array(expr: &Expr) -> bool {
    matches!(expr, Expr::Every(operands, Ty::Is(oid::TEXT)) if matches!(operands.as_slice(), [Expr::Array { .. }]))
}

/// Whether an expression is an array the statement builds: `ARRAY[…]` or `array_agg(…)`, as it
/// is or narrowed.
fn builds_array(expr: &Expr) -> bool {
    match expr {
        Expr::Array { .. } => true,
        Expr::Nullable(inner) | Expr::NullWith(inner, _) | Expr::Guarded(inner, _) | Expr::NotJsonb(inner) | Expr::NotJsonbItems(inner) | Expr::Narrowed(inner) | Expr::TypedAs(inner, _) | Expr::NotRow(inner, _) | Expr::CastsToPath(inner, _) => builds_array(inner),
        Expr::Call(call) => matches!(call.claim, Claim::Array(_)),
        _ => false,
    }
}

/// Elements drawn from several sources: nullable when any source's may be NULL, non-null when
/// every source's are proven so, and otherwise unknown.
fn join_items(sources: impl Iterator<Item = Option<bool>>) -> Option<bool> {
    let mut out = Some(false);
    for source in sources {
        match source {
            Some(true) => return Some(true),
            None => out = None,
            Some(false) => {}
        }
    }
    out
}

/// A set operation's columns from its arms' describes: non-null in every arm of a `UNION`, in
/// either arm of an `INTERSECT` (a row it returns is not distinct from a row of each arm, and
/// NULL is not distinct only from NULL), in the left arm of an `EXCEPT` (every row it returns is
/// one of the left arm's). A type is claimed only where both arms describe the same one.
pub fn combine(kind: SetKind, left: &[DescribedColumn], right: &[DescribedColumn]) -> Option<Vec<Fact>> {
    if left.len() != right.len() {
        return None;
    }
    Some(
        left.iter()
            .zip(right)
            .map(|(l, r)| Fact {
                non_null: match kind {
                    SetKind::Union => !l.nullable && !r.nullable,
                    SetKind::Intersect => !l.nullable || !r.nullable,
                    SetKind::Except => !l.nullable,
                },
                type_oid: (l.type_oid == r.type_oid && l.type_oid != oid::UNKNOWN).then_some(l.type_oid),
            })
            .collect(),
    )
}

/// A bare () is the identity in the product of grouping sets. Keep GROUPING SETS ((), ())
/// intact: it produces two groups. Keep the original clause to distinguish GROUP BY () from
/// no grouping at all, including in nested queries.
pub(crate) fn group_keys(s: &SelectStmt, dialect: Dialect) -> impl Iterator<Item = &Node> {
    s.group_clause.iter().filter(move |g| dialect != Dialect::Postgres || !matches!(g.node.as_ref(), Some(NodeEnum::GroupingSet(set)) if set.kind == protobuf::GroupingSetKind::GroupingSetEmpty as i32))
}

pub(crate) fn empty_group(s: &SelectStmt, dialect: Dialect) -> bool {
    !s.group_clause.is_empty() && group_keys(s, dialect).next().is_none()
}

/// Whether a subquery returns exactly one row once it aggregates: no grouping, no `HAVING` to
/// drop the one group, no `LIMIT` or `OFFSET` to skip it, and no set operation or `VALUES` to be
/// something other than one `SELECT`. Postgres: "If a query contains aggregate function calls,
/// but no GROUP BY clause, grouping still occurs: the result is a single group row". Whether it
/// does aggregate is the caller's to show.
pub fn single_row(select: &SelectStmt) -> bool {
    single_row_unlimited(select) && select.limit_count.is_none() && select.limit_offset.is_none()
}

/// [`single_row`] of the subquery read without its `LIMIT` and `OFFSET`.
pub fn single_row_unlimited(select: &SelectStmt) -> bool {
    set_kind(select).is_none() && select.values_lists.is_empty() && select.group_clause.is_empty() && select.having_clause.is_none()
}

/// Whether a SELECT that gives one row keeps it, as a scalar subquery reads it: [`single_row`],
/// with a `LIMIT` of a positive constant allowed, which keeps the one row an aggregate query
/// gives, and a target that is one value for that row ([`one_value`]).
pub fn keeps_one_row(select: &SelectStmt, target: &Node, dialect: Dialect, trust: &Trust) -> bool {
    let limit_keeps = match select.limit_count.as_deref().map(|n| n.node.as_ref()) {
        None => true,
        Some(Some(NodeEnum::AConst(c))) => matches!(c.val.as_ref(), Some(protobuf::a_const::Val::Ival(i)) if i.ival >= 1),
        Some(_) => false,
    };
    set_kind(select).is_none() && select.values_lists.is_empty() && group_keys(select, dialect).next().is_none() && select.having_clause.is_none() && select.limit_offset.is_none() && limit_keeps && one_value(target, dialect, trust) && clauses_one_value(select, dialect, trust)
}

/// Whether a SELECT's ORDER BY, DISTINCT ON and window definitions call nothing that may return a
/// set: they are entries of its target list, and a set of none leaves it no row
/// (`SELECT now() ORDER BY generate_series(1, 0)`).
fn clauses_one_value(select: &SelectStmt, dialect: Dialect, trust: &Trust) -> bool {
    [&select.sort_clause, &select.distinct_clause, &select.window_clause].iter().flat_map(|c| c.iter()).all(|n| one_value(n, dialect, trust))
}

/// A single empty group needs no aggregate to produce its row. Otherwise only a SELECT
/// without a FROM or WHERE is one row on its face.
pub fn one_row(select: &SelectStmt, target: &Node, dialect: Dialect, trust: &Trust) -> bool {
    if empty_group(select, dialect) {
        return keeps_one_row(select, target, dialect, trust);
    }
    select.from_clause.is_empty() && select.where_clause.is_none() && single_row(select) && one_value(target, dialect, trust) && clauses_one_value(select, dialect, trust)
}

/// Whether a target is one value for the row it is computed over, never a set of them. A
/// set-returning call anywhere in it makes as many rows as the call returns, none included:
/// `(select generate_series(1, count(*)::int) from t)` is no row over an empty `t`, and so NULL,
/// whatever the rules say of its value, and so is `(select count(*)::text || (f() is null)::text
/// from t)` where `f` returns no row. So every function the target calls is one the rules read
/// for a built-in that returns no set (an unknown function may return one), and every operator
/// is one of the built-in operators the rules read: no built-in operator returns a set, but a
/// user's may. An aggregate's arguments, `ORDER BY` and `FILTER` are not read, since Postgres
/// refuses a set-returning call there, and a subquery is a value of its own, one row or none.
/// SQLite and MySQL take no set-returning call in a select list.
pub fn one_value(target: &Node, dialect: Dialect, trust: &Trust) -> bool {
    dialect != Dialect::Postgres || set_calls(target, trust) == 0
}

/// Whether the field `extract` or `date_part` reads is a literal one that grows with time
/// ([`MONOTONIC_FIELDS`]), as the server reads its name, in any case.
fn monotonic_field(node: &Node) -> bool {
    string_literal(node).is_some_and(|field| MONOTONIC_FIELDS.contains(&field.to_ascii_lowercase().as_str()))
}

/// Whether a statement may call more than one set-returning function outside its subqueries
/// where its select list's are run ([`set_calls`]): Postgres runs them in step, as `ROWS FROM (…)`
/// does, and a shorter one is NULL in the rows a longer one goes on for (`SELECT
/// generate_series(1, 3), generate_series(1, 2)`). A call in a SELECT's ORDER BY, DISTINCT ON or
/// GROUP BY is an entry of the same target list, so it counts too (`SELECT generate_series(1, 2)
/// ORDER BY generate_series(1, 4)` is `NULL, NULL, 2, 1`), and so does one in a window's
/// definition, which only costs precision. HAVING takes none. A call an ORDER BY repeats from the
/// select list counts twice, which only costs precision too. `targets` are the statement's, its
/// select list or a write's RETURNING list ([`crate::jsonshape::top_context`]). `json` is the
/// statement as its tree's JSON holds it where the caller has that
/// ([`crate::stack::Tree::statement_json`]), where the lists are read; else each is written out here.
pub(crate) fn targets_lockstep(top: &NodeEnum, targets: &[Node], json: Option<&serde_json::Value>, dialect: Dialect, trust: &Trust) -> bool {
    match top {
        NodeEnum::SelectStmt(s) => lockstep(&in_step(s), json, dialect, trust),
        _ => lockstep(&[(RETURNING_AT, targets)], json, dialect, trust),
    }
}

/// Where a write's JSON holds its RETURNING list ([`crate::jsonshape::returning`]).
const RETURNING_AT: &str = "/returning_clause/exprs";

/// [`targets_lockstep`] of a subquery's SELECT, whose select list is its own.
pub(crate) fn select_lockstep(s: &SelectStmt, dialect: Dialect, trust: &Trust) -> bool {
    lockstep(&in_step(s), None, dialect, trust)
}

/// The lists of a SELECT whose set-returning calls run in step ([`targets_lockstep`]), each by
/// where the SELECT's JSON holds it.
fn in_step(s: &SelectStmt) -> [(&'static str, &[Node]); 5] {
    [("/target_list", &s.target_list), ("/sort_clause", &s.sort_clause), ("/distinct_clause", &s.distinct_clause), ("/group_clause", &s.group_clause), ("/window_clause", &s.window_clause)]
}

/// Whether `lists`, of a statement whose JSON `json` is where the caller has it, call more than
/// one function that may return a set ([`set_calls`]).
fn lockstep(lists: &[(&str, &[Node])], json: Option<&serde_json::Value>, dialect: Dialect, trust: &Trust) -> bool {
    let calls = lists
        .iter()
        .map(|(at, list)| match json.and_then(|json| json.pointer(at)) {
            Some(list) => set_calls_in(list, trust),
            None => list.iter().map(|t| set_calls(t, trust)).sum(),
        })
        .sum::<usize>();
    dialect == Dialect::Postgres && calls > 1
}

/// How many calls in a target may return a set, as [`one_value`] reads them: every call of a
/// function the rules do not read for a built-in that returns no set, and every operator but the
/// built-in ones the rules read. A field selection can be a function call too. A subquery is a
/// value of its own, and an aggregate's arguments hold no set-returning call.
pub(crate) fn set_calls(target: &Node, trust: &Trust) -> usize {
    serde_json::to_value(target).map_or(2, |v| set_calls_in(&v, trust))
}

/// [`set_calls`] of targets as JSON: one, or a list of them.
fn set_calls_in(targets: &serde_json::Value, trust: &Trust) -> usize {
    use serde_json::Value;
    fn name(names: Option<&Value>) -> Option<&str> {
        let parts: Vec<&str> = names?.as_array()?.iter().map(|n| n.pointer("/node/String/sval").and_then(Value::as_str)).collect::<Option<_>>()?;
        match parts.as_slice() {
            [name] | ["pg_catalog", name] => Some(name),
            _ => None,
        }
    }
    fn walk(v: &Value, trust: &Trust) -> usize {
        match v {
            Value::Object(map) => {
                if map.contains_key("JsonArrayQueryConstructor") {
                    return 0;
                }
                if let Some(link) = map.get("SubLink") {
                    return link.get("testexpr").map_or(0, |test| walk(test, trust));
                }
                let mut own = 0;
                if let Some(f) = map.get("FuncCall") {
                    let arity = f.get("args").and_then(Value::as_array).map_or(0, Vec::len);
                    match name(f.get("funcname")) {
                        // Its inline window's PARTITION BY and ORDER BY are the target list's.
                        Some(n) if [FUNCTIONS, POSTGRES_GROUPED, POSTGRES_GROUPED_NEVER_NULL, POSTGRES_GROUPED_JSON].iter().any(|list| list.contains(&n)) && trust.aggregates(n, arity) => return f.get("over").map_or(0, |o| walk(o, trust)),
                        Some(n) if trust.returns_no_set(Kind::Function, n) && !set_returning(n) && postgres_function_names().contains(&n) => {}
                        _ => own = 1,
                    }
                }
                if let Some(a) = map.get("AExpr") {
                    let between = [protobuf::AExprKind::AexprBetween, protobuf::AExprKind::AexprNotBetween, protobuf::AExprKind::AexprBetweenSym, protobuf::AExprKind::AexprNotBetweenSym];
                    let built_in = if a.get("kind").and_then(Value::as_i64).is_some_and(|k| between.iter().any(|b| *b as i64 == k)) {
                        ["<", ">", "<=", ">="].iter().all(|o| trust.operator_returns_no_set(o))
                    } else {
                        name(a.get("name")).is_some_and(|o| (POSTGRES_OPERATORS.contains(&o) || POSTGRES_STRICT_OPERATORS.contains(&o)) && trust.operator_returns_no_set(o))
                    };
                    if !built_in {
                        own = 1;
                    }
                }
                for (key, child) in map {
                    if matches!(key.as_str(), "ColumnRef" | "AIndirection") && trust.immutable.as_ref().is_some_and(|i| field_call(key, child, i.set_returning_fields.as_deref(), None)) {
                        own += 1;
                    }
                    own += walk(child, trust);
                }
                own
            }
            Value::Array(items) => items.iter().map(|v| walk(v, trust)).sum(),
            _ => 0,
        }
    }
    walk(targets, trust)
}

/// Whether an array may hold `jsonb` values, or a value may be one: its type is `jsonb[]` or
/// `jsonb`, or one a database defined, which may be a domain over either; or the rules name no type
/// for it and something it is made of may hold one.
fn may_hold_jsonb(expr: &Expr, leaves: Option<&[DescribedColumn]>) -> bool {
    let of_type = |ty: u32| ty == oid::JSONB_ARRAY || ty == oid::JSONB || ty >= FIRST_USER_OID;
    let any = |parts: &[Expr]| parts.iter().any(|part| may_hold_jsonb(part, leaves));
    match expr {
        Expr::Every(_, Ty::Is(ty)) | Expr::Any(_, Ty::Is(ty)) => of_type(*ty),
        Expr::Every(_, Ty::Opaque) | Expr::Any(_, Ty::Opaque) => true,
        Expr::Every(parts, _) | Expr::Any(parts, _) | Expr::Array { items: parts, .. } => any(parts),
        Expr::Nullable(inner) | Expr::NullWith(inner, _) | Expr::Guarded(inner, _) | Expr::NotJsonb(inner) | Expr::NotJsonbItems(inner) | Expr::Narrowed(inner) | Expr::NotRow(inner, _) | Expr::CastsToPath(inner, _) => may_hold_jsonb(inner, leaves),
        Expr::Converted(c) => may_hold_jsonb(&c.values, leaves),
        Expr::Trusted(t) => may_hold_jsonb(if t.holds(leaves) { &t.then } else { &t.otherwise }, leaves),
        Expr::Call(call) => match (call.fact(leaves).map(|(fact, _)| fact), &call.claim) {
            (None, _) => true,
            (Some(Fact { type_oid: Some(ty), .. }), _) => of_type(ty),
            // `array_remove(a, x)` holds what `a` does, a literal `a` being an array of `x`'s type.
            (_, Claim::Removed(_)) => match call.args.as_slice() {
                [array, value] if spelled_array(array) => may_hold_jsonb(value, leaves),
                [array, ..] => may_hold_jsonb(array, leaves),
                [] => true,
            },
            (_, Claim::NonNull(_) | Claim::Every(_, Ty::Opaque) | Claim::Nullable(Ty::Opaque)) => true,
            (_, Claim::Array(_) | Claim::Every(..) | Claim::Nullable(_)) => any(&call.args),
        },
        Expr::NonNull(_) | Expr::Unknown | Expr::Unread(_) | Expr::Leaf(_) | Expr::Row(..) | Expr::JsonPath { .. } | Expr::Unnested(_) | Expr::TypedAs(..) => resolve(expr, leaves).type_oid.is_none_or(of_type),
    }
}

/// The elements an `ARRAY[…]` constructor writes, the elements of nested ones flattened; `None`
/// where it holds an array written otherwise beside a nested one (`ARRAY[ARRAY['a'], '{NULL}']`).
fn array_elements(node: &Node) -> Option<Vec<&Node>> {
    let Some(NodeEnum::AArrayExpr(a)) = node.node.as_ref() else { return None };
    let nested = a.elements.iter().filter(|e| matches!(e.node, Some(NodeEnum::AArrayExpr(_)))).count();
    if nested != 0 && nested != a.elements.len() {
        return None;
    }
    let mut out = Vec::new();
    for e in &a.elements {
        match e.node.as_ref() {
            Some(NodeEnum::AArrayExpr(_)) => out.extend(array_elements(e)?),
            _ => out.push(e),
        }
    }
    Some(out)
}

/// Whether an aggregate call sits anywhere in this target expression outside a subquery, which makes
/// the `SELECT` holding it an aggregate query: the reading `single_row` leans on, for a caller that
/// proves a row count (`cardinality`) rather than a nullability. `level` is the SELECT's FROM
/// where the SELECT stands inside another statement: an aggregate counts there only when it is
/// that SELECT's own ([`Level::owns`]).
///
/// A call of one argument that Postgres may read as a column of a row counts only where it is an
/// aggregate for certain ([`aggregate_for_certain`]): `fields` are the columns the statement's own
/// rows may have ([`row_fields`]), `None` where the caller does not see the whole statement, and
/// `arg_type` gives the type of a column an argument reads where the caller knows it.
pub fn aggregates(expr: &Node, dialect: Dialect, trust: &Trust, level: Option<&Level>, fields: Option<&HashSet<String>>, arg_type: &dyn Fn(&Node) -> Option<u32>) -> bool {
    Reader { dialect, trust, columns: &Columns::default(), withs: Withs::default(), rows: None, leaves: None, sources: Vec::new(), nonempty: Vec::new(), narrowed: Vec::new(), scope: None, windows: &[], fields, lockstep: false, operands: Vec::new(), untested: false, aggregating: 0, branch: None }.aggregates(expr, true, level, arg_type)
}

/// The aggregates the rules read that no built-in of takes a row on every server Reylo supports
/// (`min` and `max` of a `record` are PostgreSQL 16's): a call of one over a row that has a column
/// of its name is that column (`ParseFuncOrColumn`), a value per row and no aggregate.
const POSTGRES_PROJECTED_AGGREGATES: &[&str] = &["sum", "avg", "min", "max", "bit_and", "bit_or", "bool_and", "bool_or", "every"];

/// Whether Postgres may read a call as a column of its one argument, where the argument is a row
/// and no function of the name takes it (`ParseFuncOrColumn`'s projection): one argument, an
/// unqualified name, and nothing of an aggregate's or a window's around it.
fn projection_shaped(f: &protobuf::FuncCall) -> bool {
    f.args.len() == 1
        && f.funcname.len() == 1
        && f.agg_order.is_empty()
        && f.agg_filter.is_none()
        && !f.agg_star
        && !f.agg_distinct
        && f.over.is_none()
        && !f.func_variadic
        && !matches!(f.args[0].node, Some(NodeEnum::NamedArgExpr(_)))
}

/// Whether a call of the aggregate `name` is one for certain, rather than a column of its
/// argument: a call Postgres cannot read as a projection, or one whose argument is no row for
/// certain ([`no_row_for_certain`]), or is of a type that is none, or is a row of no type that has
/// a column of that name: no row type of the catalog has an attribute of it
/// ([`Trust::row_attribute`]) and no row the statement builds has a column of it (`fields`).
pub(crate) fn aggregate_for_certain(f: &protobuf::FuncCall, name: &str, dialect: Dialect, trust: &Trust, fields: Option<&HashSet<String>>, arg_type: &dyn Fn(&Node) -> Option<u32>) -> bool {
    if dialect != Dialect::Postgres || !POSTGRES_PROJECTED_AGGREGATES.contains(&name) || !projection_shaped(f) {
        return true;
    }
    let arg = &f.args[0];
    no_row_for_certain(arg, trust)
        || arg_type(arg).is_some_and(|t| is_scalar(t, trust.overloads.as_ref()))
        || (!trust.row_attribute(name) && fields.is_some_and(|fields| !fields.contains(name)))
}

/// Whether a value is no row whatever the statement's tables hold: a constant, a parameter, a test,
/// an array subquery, a built-in operator of a name no user also defined, and a call of a function
/// the rules read that no user also defined and that returns no row over an argument that is none
/// for certain. Unlike [`no_row`], nothing proves such a value non-null first.
fn no_row_for_certain(node: &Node, trust: &Trust) -> bool {
    use protobuf::AExprKind as K;
    match node.node.as_ref() {
        Some(NodeEnum::AConst(_) | NodeEnum::ParamRef(_) | NodeEnum::BoolExpr(_) | NodeEnum::NullTest(_) | NodeEnum::BooleanTest(_) | NodeEnum::SqlvalueFunction(_)) => true,
        Some(NodeEnum::SubLink(s)) => s.sub_link_type != protobuf::SubLinkType::ExprSublink as i32,
        Some(NodeEnum::AExpr(a)) => match K::try_from(a.kind) {
            Ok(K::AexprOp | K::AexprLike | K::AexprIlike | K::AexprSimilar) => builtin_name(&a.name)
                .is_some_and(|o| (POSTGRES_OPERATORS.contains(&o.as_str()) || POSTGRES_STRICT_OPERATORS.contains(&o.as_str())) && trust.builtin(&o)),
            Ok(K::AexprNullif) | Err(_) => false,
            Ok(_) => true,
        },
        // `lower` and `upper` of a range are its element, which may be a row.
        Some(NodeEnum::FuncCall(f)) => builtin_name(&f.funcname).is_some_and(|n| {
            !POSTGRES_ROW_RESULTS.contains(&n.as_str())
                && !["lower", "upper", "unnest"].contains(&n.as_str())
                && postgres_function_names().contains(&n.as_str())
                && trust.builtin(&n)
                && (!projection_shaped(f) || POSTGRES_ROW_TAKERS.contains(&n.as_str()) || no_row_for_certain(&f.args[0], trust))
        }),
        _ => false,
    }
}

/// The names of the columns a row the statement itself builds may have, which a call of one
/// argument over such a row may read: every column a subquery or a function in a FROM, a WITH
/// query or a RETURNING list shows, an alias's column list, and the columns `XMLTABLE` and
/// `JSON_TABLE` define. A target with no alias counts every name written in it, which is where the
/// server takes its column's name from (`FigureColname`), and a function in a FROM every name in
/// it. A table's and a composite type's columns are the catalog's ([`Trust::row_attribute`]).
pub fn row_fields(tree: &serde_json::Value) -> HashSet<String> {
    use serde_json::Value;
    fn strings(v: &Value, out: &mut HashSet<String>) {
        match v {
            Value::String(s) => {
                out.insert(s.clone());
            }
            Value::Object(map) => map.values().for_each(|c| strings(c, out)),
            Value::Array(items) => items.iter().for_each(|c| strings(c, out)),
            _ => {}
        }
    }
    /// The columns a query a FROM or a WITH reads shows: its targets', each arm's of a set
    /// operation, and a write's RETURNING list's.
    fn shown(v: &Value, out: &mut HashSet<String>) {
        if let Some(statement) = v.get("node").and_then(Value::as_object).and_then(|n| n.values().next()) {
            shown_by(statement, out);
        }
    }
    /// [`shown`] of the statement itself, which a set operation's arm is, with no node around it.
    fn shown_by(map: &Value, out: &mut HashSet<String>) {
        for arm in ["larg", "rarg"] {
            if let Some(arm) = map.get(arm).filter(|a| !a.is_null()) {
                shown_by(arm, out);
            }
        }
        let returning = map.get("returning_clause").and_then(|c| c.get("exprs"));
        for list in [map.get("target_list"), returning] {
            for target in list.and_then(Value::as_array).into_iter().flatten() {
                let Some(rt) = target.pointer("/node/ResTarget") else { continue };
                match rt.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()) {
                    Some(name) => {
                        out.insert(name.to_string());
                    }
                    None => strings(rt.get("val").unwrap_or(&Value::Null), out),
                }
            }
        }
    }
    fn walk(v: &Value, out: &mut HashSet<String>) {
        match v {
            Value::Object(map) => {
                for (key, child) in map {
                    match key.as_str() {
                        "RangeSubselect" => shown(child.get("subquery").unwrap_or(&Value::Null), out),
                        "CommonTableExpr" => {
                            strings(child.get("aliascolnames").unwrap_or(&Value::Null), out);
                            shown(child.get("ctequery").unwrap_or(&Value::Null), out);
                        }
                        "RangeFunction" | "RangeTableFunc" | "JsonTable" => strings(child, out),
                        // A FROM item's alias is a field, `alias`, of the item; a join's too.
                        "alias" | "Alias" => strings(child.get("colnames").unwrap_or(&Value::Null), out),
                        _ => {}
                    }
                    walk(child, out);
                }
            }
            Value::Array(items) => items.iter().for_each(|c| walk(c, out)),
            _ => {}
        }
    }
    let mut out = HashSet::new();
    walk(tree, &mut out);
    out
}

impl Ty {
    fn of(self, facts: &[Fact]) -> Option<u32> {
        match self {
            Ty::Is(o) => Some(o),
            Ty::Unknown | Ty::Opaque | Ty::Appends => None,
            Ty::Shared => {
                let first = facts.first()?.type_oid?;
                facts.iter().all(|f| f.type_oid == Some(first)).then_some(first)
            }
            Ty::Common => {
                let first = facts.first()?.type_oid?;
                if facts.iter().all(|f| f.type_oid == Some(first)) {
                    return Some(first);
                }
                let at = |f: &Fact| f.type_oid.and_then(|t| NUMBER_ORDER.iter().position(|n| *n == t));
                facts.iter().map(at).collect::<Option<Vec<_>>>()?.into_iter().max().map(|i| NUMBER_ORDER[i])
            }
            Ty::Sum => match facts.first()?.type_oid? {
                oid::INT2 | oid::INT4 => Some(oid::INT8),
                oid::INT8 | oid::NUMERIC => Some(oid::NUMERIC),
                t @ (oid::FLOAT4 | oid::FLOAT8 | MONEY | oid::INTERVAL) => Some(t),
                _ => None,
            },
            Ty::Exact(types) => facts.first()?.type_oid.filter(|t| types.contains(t)),
            Ty::Avg => match facts.first()?.type_oid? {
                oid::INT2 | oid::INT4 | oid::INT8 | oid::NUMERIC => Some(oid::NUMERIC),
                oid::FLOAT4 | oid::FLOAT8 => Some(oid::FLOAT8),
                oid::INTERVAL => Some(oid::INTERVAL),
                _ => None,
            },
            Ty::Concat => (!facts.is_empty() && facts.iter().all(|f| f.type_oid.is_some_and(|t| TEXT_TYPES.contains(&t)))).then_some(oid::TEXT),
            Ty::Add => Ty::Arith { modulo: false }.of(facts),
            Ty::Arith { modulo } => {
                let first = facts.first()?.type_oid?;
                let numbers: &[u32] = if modulo { &[oid::INT2, oid::INT4, oid::INT8, oid::NUMERIC] } else { NUMBER_TYPES };
                (numbers.contains(&first) && facts.iter().all(|f| f.type_oid == Some(first))).then_some(first)
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Recognition
// ---------------------------------------------------------------------------------------------

struct Reader<'a> {
    dialect: Dialect,
    trust: &'a Trust,
    /// The columns of the statement's relations, and the WITH queries in scope where the reader
    /// stands: what says whose an aggregate in a scalar subquery is ([`crate::levels`]).
    columns: &'a Columns,
    withs: Withs,
    /// The old and the new row a RETURNING list can name ([`crate::returning`]), and the FROM its
    /// leaf probe selects over; none in a SELECT, and none inside a subquery, which has no leaves.
    rows: Option<&'a (Rows, Level)>,
    /// The column references read so far, in leaf order; `None` where a reference proves nothing.
    leaves: Option<Vec<Node>>,
    /// Each of `leaves` as the statement writes it, before a RETURNING's old or new row is read as
    /// the target relation's.
    sources: Vec<Node>,
    /// Per query in `scope`, outermost first, whether every group its own aggregates read holds a
    /// row ([`nonempty_input`]); empty where the reader knows none.
    nonempty: Vec<bool>,
    /// The columns, as written, that cannot be NULL where the reader stands: inside a CASE arm
    /// whose WHEN is strict in them, or after a WHEN that tested them `IS NULL` and failed, and
    /// in a SELECT whose WHERE is strict in them by calls of names a user also defined.
    narrowed: Vec<Narrowing>,
    /// Every FROM in scope where the reader stands, the innermost last, where the reader knows
    /// them all: what says a bare name in a subquery's aggregate is an item's whole row
    /// ([`Level::within`]).
    scope: Option<Vec<Level>>,
    /// The `WINDOW` clause of the SELECT the reader stands in, which `OVER w` names a window of.
    windows: &'a [Node],
    /// The columns the statement's own rows may have ([`row_fields`]); `None` where the reader
    /// does not see the whole statement.
    fields: Option<&'a HashSet<String>>,
    /// Whether the select list may call more than one set-returning function outside its
    /// subqueries ([`set_calls`]): the server runs them in step, and a shorter one's value is NULL
    /// in the rows a longer one goes on for.
    lockstep: bool,
    /// The places among `leaves` of the cast operands the probe selects whole
    /// ([`Reader::typed_operand`]).
    operands: Vec<usize>,
    /// Whether the SELECT read may return a row its WHERE never passed ([`Reader::untested`]),
    /// where the leaf probe's WHERE narrows a leaf only inside one of its aggregates, which
    /// `aggregating` counts the reader into.
    untested: bool,
    aggregating: u32,
    /// The branch of a CASE the reader stands in, and those it read; `None` where no probe reads one
    /// apart ([`Plan::given`]).
    branch: Option<ReadBranch>,
}

#[derive(Default)]
struct ReadBranch {
    /// What holds of the row in the branch the reader stands in, and the places of the leaves read there.
    given: Vec<Node>,
    leaves: Vec<usize>,
    /// The same of each branch read.
    read: Vec<(Vec<Node>, Vec<usize>)>,
}

/// A column, as written, that a test is strict in, where every check holds: one per call of a
/// name a user also defined that the test rests on, none where it rests on built-ins alone. Or,
/// with `column` empty, another expression it is strict in, as written ([`written`]), which is
/// one value wherever the row computes it ([`Immutable::holds`]).
#[derive(Debug, Clone)]
struct Narrowing {
    column: Vec<String>,
    expr: Option<serde_json::Value>,
    checks: Vec<Check>,
}

impl Reader<'_> {
    /// An expression is not NULL where a test it passed was strict in that same expression, as
    /// written, which is one value wherever the row computes it: `j->>'name'` after `WHERE
    /// j->>'name' IS NOT NULL`, `max(a)` after `HAVING max(a) > 0`.
    fn read(&mut self, expr: &Node) -> Expr {
        let tested = self.tested(expr);
        let read = self.read_node(expr);
        if tested { Expr::Narrowed(Box::new(read)) } else { read }
    }

    /// Narrows what the reader reads next by a test every row it reads passed.
    fn narrow(&mut self, test: Option<&Node>) {
        let strict = test.map(|test| self.narrowings(test, false));
        self.narrowed.extend(strict.into_iter().flatten());
    }

    /// The value a branch of a CASE gives, whose leaves are read again where each of `given` is TRUE of the
    /// row ([`Plan::given`]).
    fn read_branch(&mut self, value: &Node, given: Vec<Node>) -> Expr {
        let Some(branch) = self.branch.as_mut().filter(|branch| branch.read.len() < crate::branches::MAX) else { return self.read(value) };
        let (around, leaves) = (branch.given.len(), std::mem::take(&mut branch.leaves));
        branch.given.extend(given);
        let read = self.read(value);
        if let Some(branch) = self.branch.as_mut() {
            let read_here = std::mem::replace(&mut branch.leaves, leaves);
            if !read_here.is_empty() {
                branch.read.push((branch.given.clone(), read_here));
            }
            branch.given.truncate(around);
        }
        read
    }

    /// Whether a test the row passed was strict in this same expression ([`Reader::read`]); a column's
    /// tests narrow it where it is read.
    fn tested(&self, expr: &Node) -> bool {
        !matches!(expr.node.as_ref(), Some(NodeEnum::ColumnRef(_) | NodeEnum::AConst(_) | NodeEnum::ParamRef(_)) | None) && self.narrowed.iter().any(|n| n.expr.is_some()) && {
            let key = written(expr);
            self.narrowed.iter().any(|n| n.expr.as_ref() == Some(&key))
        }
    }

    fn read_node(&mut self, expr: &Node) -> Expr {
        let bool_ty = Ty::Is(oid::BOOL);
        match expr.node.as_ref() {
            Some(NodeEnum::AConst(c)) => {
                if c.isnull {
                    return Expr::Unknown;
                }
                // An array literal that spells no NULL holds no NULL element, as the `'{}'` of
                // `coalesce(array_agg(x), '{}')`; one that spells it anywhere, even quoted, may.
                // It is still the text literal every other string is, and the same text read as
                // another type (`'{}'::jsonb`) is not an array: what this says of its elements is
                // then never asked.
                if let (Dialect::Postgres, Some(protobuf::a_const::Val::Sval(s))) = (self.dialect, c.val.as_ref()) {
                    let text = s.sval.trim();
                    if text.starts_with('{') && text.ends_with('}') {
                        let items = if text.to_ascii_lowercase().contains("null") { vec![Expr::Unknown] } else { Vec::new() };
                        return Expr::Every(vec![Expr::Array { non_null: true, items, converted: None }], Ty::Is(oid::TEXT));
                    }
                }
                Expr::NonNull(match c.val.as_ref() {
                    Some(protobuf::a_const::Val::Ival(_)) => Some(oid::INT4),
                    // A literal past int4, or one with a fraction or an exponent: Postgres's
                    // `numeric` where it is no integer, SQLite's REAL.
                    Some(protobuf::a_const::Val::Fval(f)) if self.dialect == Dialect::Postgres => postgres_number(&f.fval),
                    Some(protobuf::a_const::Val::Fval(f)) => Some(if f.fval.parse::<i64>().is_ok() { oid::INT8 } else { oid::FLOAT8 }),
                    Some(protobuf::a_const::Val::Boolval(_)) => Some(oid::BOOL),
                    Some(protobuf::a_const::Val::Sval(_)) => Some(oid::TEXT),
                    _ => None,
                })
            }
            Some(NodeEnum::ColumnRef(c)) => {
                // A RETURNING's old or new row is the target relation's as far as the leaf probe
                // can tell, and NULL in every column where the statement has no such row.
                let (leaf, missing) = match self.rows.and_then(|(rows, from)| rows.read(c, &|name| from.lacks(name))) {
                    Some((read, missing)) => (Node { node: Some(NodeEnum::ColumnRef(read)) }, missing),
                    None => (expr.clone(), false),
                };
                let read = match self.leaves.as_mut() {
                    Some(leaves) if !is_star(expr) => {
                        leaves.push(leaf);
                        self.sources.push(expr.clone());
                        Expr::Leaf(leaves.len() - 1)
                    }
                    Some(_) => Expr::Unknown,
                    None => Expr::Unread(self.scope.as_ref().and_then(|scope| scope.last()).and_then(|level| level.column_type(expr, self.columns))),
                };
                let read = if missing { Expr::Nullable(Box::new(read)) } else { read };
                // In a SELECT that may return a row its WHERE never passed, a column read outside
                // its aggregates is a query's around it, in a row the leaf probe's WHERE says
                // nothing of ([`Reader::untested`]).
                let read = if self.untested && self.aggregating == 0 && matches!(read, Expr::Leaf(_)) { Expr::Nullable(Box::new(read)) } else { read };
                let fields: Option<Vec<String>> = c.fields.iter().map(|f| match f.node.as_ref() {
                    Some(NodeEnum::String(s)) => Some(s.sval.clone()),
                    _ => None,
                }).collect();
                let Some(fields) = fields else { return read };
                let when: Vec<Vec<Check>> = self.narrowed.iter().filter(|n| n.column == fields).map(|n| n.checks.clone()).collect();
                if when.is_empty() {
                    if let (Some(branch), Expr::Leaf(at)) = (self.branch.as_mut().filter(|branch| !branch.given.is_empty()), &read) {
                        branch.leaves.push(*at);
                    }
                    read
                } else if when.iter().any(Vec::is_empty) {
                    Expr::Narrowed(Box::new(read))
                } else {
                    Expr::Trusted(Box::new(Trusted { when, then: Expr::Narrowed(Box::new(read.clone())), otherwise: read }))
                }
            }
            // `ROW(a, b)` and `(a, b)` build a row whatever their fields hold, and a cast of one
            // to a composite type only relabels it: no cast can be defined from `record`.
            Some(NodeEnum::RowExpr(_)) if self.dialect == Dialect::Postgres => Expr::NonNull(None),
            Some(NodeEnum::TypeCast(t)) if self.dialect == Dialect::Postgres && matches!(t.arg.as_deref().and_then(|a| a.node.as_ref()), Some(NodeEnum::RowExpr(_))) => {
                let target = t.type_name.as_ref().and_then(|n| builtin_name(&n.names)).filter(|name| self.trust.coercion(name, false).is_some_and(|coercion| self.trust.trusts_coercion(&coercion, false)));
                Expr::NonNull(target.and_then(|name| self.trust.cast_oids.get(&name).copied()))
            }
            Some(NodeEnum::TypeCast(t)) => {
                let (Some(arg), Some(target)) = (t.arg.as_deref(), t.type_name.as_ref()) else { return Expr::Unknown };
                if target.setof || target.pct_type {
                    return Expr::Unknown;
                }
                let Some(name) = builtin_name(&target.names) else { return Expr::Unknown };
                let operand = self.read(arg);
                // A cast runs one coercion. The written target resolves through domains to its
                // ultimate base. An array base, or array bounds on the cast, converts each
                // element, and the type whose guards decide element nullability is that element
                // type, domains on it resolved. Otherwise the cast converts one value of the base
                // type. The result still names the written type. A conversion the catalog did not
                // establish proves nothing.
                let bounds = !target.array_bounds.is_empty();
                let Some(coercion) = self.trust.coercion(&name, bounds) else { return Expr::Unknown };
                let to = coercion.to();
                let infinite = self.dialect == Dialect::Postgres && ["time", "timetz"].contains(&to) && !finite_time(arg, self.trust);
                match &coercion {
                    Coercion::Elements { .. } => match self.dialect {
                        // An untyped literal is read by the type's input function, which no cast
                        // of a user's stands in for.
                        Dialect::Postgres if self.trust.trusts_coercion(&coercion, bounds) || fixed_operand(arg, self.trust) == Some(Operand::Unknown) => {
                            // Each element is cast as one value is, keeping its nullability but
                            // where a JSON null cast to a number or a boolean is NULL
                            // (`ARRAY['null'::jsonb]::int[]` is `{NULL}`).
                            let operand = if POSTGRES_JSONB_NULL_CASTS.contains(&to) && !self.trust.jsonb_casts_raise { Expr::NotJsonbItems(Box::new(operand)) } else { operand };
                            // An array of a type the rules do not name may be of `jsonb` values unless
                            // the catalog says its elements convert to another built-in type.
                            let unnamed = if self.trust.cast_oids.get(to).is_some_and(|o| *o < FIRST_USER_OID && *o != oid::JSONB) { Ty::Unknown } else { Ty::Opaque };
                            // The written type: the domain's own where the cast has no bounds, and
                            // the built-in array type where it does.
                            let ty = if bounds {
                                POSTGRES_CASTS.iter().find(|(n, _)| *n == name).and_then(|(_, o)| crate::pgtypes::builtin_array_of(*o)).map_or(unnamed, Ty::Is)
                            } else {
                                self.cast_type(&name)
                            };
                            // An element that is an infinite timestamp casts to NULL: an array of a
                            // NULL element beside the operand says its elements may be.
                            // An `ARRAY[…]` is cast element by element, each read as one value's cast is.
                            let operands = match if infinite { finite_elements(arg, operand, self.trust) } else { Ok(operand) } {
                                Ok(operand) => vec![operand],
                                Err(operand) => vec![operand, Expr::Array { non_null: true, items: vec![Expr::Unknown], converted: None }],
                            };
                            Expr::Every(operands, ty)
                        }
                        // `ARRAY[…]::t[]` builds an array of `t[]` itself, never NULL, casting each
                        // element to `t` on its own (`transformArrayExpr`): no cast of the array runs.
                        Dialect::Postgres => match (arg.node.as_ref(), operand) {
                            (Some(NodeEnum::AArrayExpr(a)), Expr::Array { items, .. }) => self.cast_elements(a, items, to),
                            _ => Expr::Unknown,
                        },
                        Dialect::Sqlite | Dialect::Mysql | Dialect::Sqlserver | Dialect::Clickhouse => Expr::Unknown,
                    },
                    Coercion::Value { .. } => match self.dialect {
                        Dialect::Postgres => self.value_cast(&name, to, arg, operand),
                        Dialect::Sqlite | Dialect::Mysql if SQLITE_TOTAL_CASTS.contains(&name.as_str()) => {
                            let ty = SQLITE_CASTS.iter().find(|(n, _)| *n == name).map_or(Ty::Unknown, |(_, o)| Ty::Is(*o));
                            Expr::Every(vec![operand], ty)
                        }
                        Dialect::Sqlite | Dialect::Mysql | Dialect::Sqlserver | Dialect::Clickhouse => Expr::Unknown,
                    },
                }
            }
            Some(NodeEnum::AExpr(a)) => {
                let distinct = [protobuf::AExprKind::AexprDistinct as i32, protobuf::AExprKind::AexprNotDistinct as i32];
                if distinct.contains(&a.kind) {
                    // `a IS [NOT] DISTINCT FROM b` compares two non-null values with `=`, and is
                    // NULL where that `=` answers NULL: a user's of the name may. With a NULL on
                    // either side no `=` runs.
                    let null = |n: Option<&Node>| matches!(n.and_then(|n| n.node.as_ref()), Some(NodeEnum::AConst(c)) if c.isnull);
                    let (Some(left), Some(right)) = (a.lexpr.as_deref(), a.rexpr.as_deref()) else { return Expr::Unknown };
                    if self.dialect != Dialect::Postgres || !self.trust.checked("=") || null(Some(left)) || null(Some(right)) {
                        return Expr::NonNull(Some(oid::BOOL));
                    }
                    let operands = vec![self.read(left), self.read(right)];
                    return self.shadowed_call(Kind::Infix, "=", &[left, right], operands, Claim::NonNull(Some(oid::BOOL)));
                }
                if self.dialect == Dialect::Postgres {
                    use protobuf::AExprKind as K;
                    match K::try_from(a.kind) {
                        Ok(K::AexprIn) => return self.in_list(a),
                        Ok(K::AexprBetween | K::AexprNotBetween | K::AexprBetweenSym | K::AexprNotBetweenSym) => return self.between(a),
                        Ok(K::AexprOpAny | K::AexprOpAll) => return self.any_array(a),
                        _ => {}
                    }
                }
                // `LIKE`, `ILIKE` and `SIMILAR TO` are operators the parse marks apart, under the
                // operator's own name.
                let matching = [protobuf::AExprKind::AexprLike as i32, protobuf::AExprKind::AexprIlike as i32, protobuf::AExprKind::AexprSimilar as i32];
                if a.kind != protobuf::AExprKind::AexprOp as i32 && !(self.dialect == Dialect::Postgres && matching.contains(&a.kind)) {
                    return Expr::Unknown;
                }
                let Some(op) = builtin_name(&a.name) else { return Expr::Unknown };
                if self.dialect == Dialect::Postgres && matches!(op.as_str(), "->" | "->>" | "#>" | "#>>") {
                    return self.json_path(&op, a);
                }
                let accepted = match self.dialect {
                    Dialect::Postgres => POSTGRES_OPERATORS.contains(&op.as_str()),
                    Dialect::Sqlite | Dialect::Mysql | Dialect::Clickhouse | Dialect::Sqlserver => SQLITE_OPERATORS.contains(&op.as_str()),
                };
                let Some(right) = a.rexpr.as_deref() else { return Expr::Unknown };
                // A prefix operator: a sign, and on Postgres a root, absolute value or bitwise not.
                let left = match a.lexpr.as_deref() {
                    Some(l) => Some(l),
                    None if op == "-" || op == "+" => None,
                    None if self.dialect == Dialect::Postgres && POSTGRES_PREFIX_OPERATORS.contains(&op.as_str()) => None,
                    None => return Expr::Unknown,
                };
                if !accepted {
                    return Expr::Unknown;
                }
                // Two row constructors compare field by field (`make_row_comparison_op`), NULL where
                // a pair of fields compares NULL and none decides it: `ROW(NULL, 1) = ROW(2, 1)` is
                // NULL. A row compared with any other row value is one value, compared whole.
                if let (Dialect::Postgres, Some(l)) = (self.dialect, left) {
                    let row = |n: &Node| matches!(n.node, Some(NodeEnum::RowExpr(_)));
                    if row(l) && row(right) {
                        if self.trust.checked(&op) {
                            return Expr::Unknown;
                        }
                        let mut operands = self.compared(l);
                        operands.extend(self.compared(right));
                        return Expr::Every(operands, bool_ty);
                    }
                }
                let ty = match op.as_str() {
                    "||" if self.dialect != Dialect::Postgres => Ty::Is(oid::TEXT),
                    "||" => Ty::Concat,
                    "=" | "==" | "<>" | "!=" | "<" | ">" | "<=" | ">=" => bool_ty,
                    m if self.dialect == Dialect::Postgres && left.is_some() && POSTGRES_MATCH_OPERATORS.contains(&m) => Ty::Is(oid::BOOL),
                    "+" if self.dialect == Dialect::Postgres && left.is_some() => Ty::Add,
                    "+" | "-" | "*" | "/" if self.dialect == Dialect::Postgres => Ty::Arith { modulo: false },
                    "%" if self.dialect == Dialect::Postgres && left.is_some() => Ty::Arith { modulo: true },
                    _ => Ty::Unknown,
                };
                // A string literal beside `+` takes the other operand's type, a path's among them
                // (`'((0,0))' + p`), so it names none of its own here.
                let mut operands: Vec<Expr> = left.into_iter().map(|l| self.read(l)).collect();
                operands.push(self.read(right));
                let nodes: Vec<&Node> = left.into_iter().chain([right]).collect();
                if ty == Ty::Add {
                    for (operand, node) in operands.iter_mut().zip(nodes.iter()) {
                        if fixed_operand(node, self.trust) == Some(Operand::Unknown) {
                            *operand = Expr::NonNull(None);
                        } else if !self.trust.paths_cast_from.is_empty() {
                            *operand = Expr::CastsToPath(Box::new(std::mem::replace(operand, Expr::Unknown)), self.trust.paths_cast_from.clone());
                        }
                    }
                }
                // A user's operator of the name proves nothing, unless the operands' types
                // resolve the call to the built-in.
                let read = if self.dialect == Dialect::Postgres && self.trust.checked(&op) {
                    let kind = if left.is_some() { Kind::Infix } else { Kind::Prefix };
                    self.shadowed_call(kind, &op, &nodes, operands, Claim::Every(None, ty))
                } else {
                    Expr::Every(operands, ty)
                };
                // `||` of two arrays converts them to their common type, an `anycompatiblearray`.
                if ty == Ty::Concat {
                    return self.converted(read, &nodes, |_| Role::Converted);
                }
                read
            }
            Some(NodeEnum::BoolExpr(b)) if !b.args.is_empty() => Expr::Every(b.args.iter().map(|a| self.truth(a)).collect(), bool_ty),
            Some(NodeEnum::NullTest(_)) | Some(NodeEnum::BooleanTest(_)) => Expr::NonNull(Some(oid::BOOL)),
            // `x IS JSON` is NULL for a NULL `x` alone: any other value is JSON or is not.
            Some(NodeEnum::JsonIsPredicate(p)) if self.dialect == Dialect::Postgres => match p.expr.as_deref() {
                Some(e) => Expr::Every(vec![self.read(e)], bool_ty),
                None => Expr::Unknown,
            },
            // `GROUPING(…)` is a bit mask of the grouping columns a row's grouping set leaves out.
            Some(NodeEnum::GroupingFunc(_)) if self.dialect == Dialect::Postgres => Expr::NonNull(Some(oid::INT4)),
            // `JSON_OBJECT(…)` and `JSON_ARRAY(…)` build a value whatever their arguments hold.
            Some(NodeEnum::JsonObjectConstructor(_) | NodeEnum::JsonArrayConstructor(_)) if self.dialect == Dialect::Postgres => Expr::NonNull(None),
            // A named argument, `make_interval(secs => 5)`, is its value.
            Some(NodeEnum::NamedArgExpr(n)) if self.dialect == Dialect::Postgres => match n.arg.as_deref() {
                Some(arg) => self.read(arg),
                None => Expr::Unknown,
            },
            // `ARRAY[...]` always builds an array, whatever its elements hold; the describe already
            // names the element type, and its elements are the expressions listed.
            // Postgres converts the elements to their common type ([`Conversion`]).
            Some(NodeEnum::AArrayExpr(a)) => {
                let converted = self.conversion(&a.elements.iter().collect::<Vec<_>>(), |_| Role::Converted);
                let mut items: Vec<Expr> = a.elements.iter().map(|e| self.read(e)).collect();
                // Beside an array a literal or a parameter is an array too, which may hold a NULL:
                // `ARRAY[ARRAY['a'], '{NULL}']`, `ARRAY[array_agg(x), '{NULL}']`.
                if items.iter().any(|item| matches!(item, Expr::Array { .. })) {
                    for (item, _) in items.iter_mut().zip(&a.elements).filter(|(_, e)| fixed_operand(e, self.trust).is_some()) {
                        *item = Expr::Array { non_null: false, items: vec![Expr::Unknown], converted: None };
                    }
                }
                Expr::Array { non_null: true, items, converted }
            }
            Some(NodeEnum::CoalesceExpr(c)) if !c.args.is_empty() => {
                let values = Expr::Any(c.args.iter().map(|a| self.read(a)).collect(), self.common());
                self.converted(values, &c.args.iter().collect::<Vec<_>>(), |_| Role::Converted)
            }
            // Postgres parses `greatest(…)` and `least(…)` as syntax, which no function of the name
            // shadows: NULL only where every argument is. MySQL's are NULL where any is.
            Some(NodeEnum::MinMaxExpr(m)) if self.dialect == Dialect::Postgres && !m.args.is_empty() => {
                let values = Expr::Any(m.args.iter().map(|a| self.read(a)).collect(), self.common());
                self.converted(values, &m.args.iter().collect::<Vec<_>>(), |_| Role::Converted)
            }
            Some(NodeEnum::CaseExpr(c)) => {
                // A branch runs only where its WHEN is TRUE and each before it was not, so a column one of
                // those is strict in is not NULL there: `WHEN x > 0 THEN x`, and after `WHEN x IS NULL`.
                let Some(branches) = crate::branches::branches(c) else { return Expr::Unknown };
                // A test that aggregates, or reads a window, is none a probe's WHERE takes.
                let mut given = self.branch.as_ref().map(|_| crate::branches::given(&branches, |test| reads_one_row(test, self.trust))).unwrap_or_default().into_iter();
                let outer = self.narrowed.len();
                let mut results = Vec::with_capacity(branches.len());
                let mut nodes: Vec<&Node> = Vec::with_capacity(branches.len());
                for branch in &branches {
                    let given = given.next().unwrap_or_default();
                    if let Some(value) = branch.value {
                        let before = self.narrowed.len();
                        self.narrow(branch.holds.as_ref());
                        results.push(self.read_branch(value, given));
                        nodes.push(value);
                        self.narrowed.truncate(before);
                    }
                    self.narrow(branch.failed.as_ref());
                }
                // Postgres converts the results to their common type ([`Conversion`]).
                let values = self.converted(Expr::Every(results, Ty::Shared), &nodes, |_| Role::Converted);
                // No `ELSE` is `ELSE NULL`, which a row takes only where no `WHEN` holds.
                let level = self.scope.as_ref().and_then(|scope| scope.last()).filter(|_| c.defresult.is_none() && self.columns.lists());
                let failed: Vec<&Node> = branches.iter().filter_map(|branch| branch.failed.as_ref()).collect();
                let exhausted = level.and_then(|level| crate::implied::exhausted(level, self.columns, self.trust, &failed));
                let read = match exhausted {
                    _ if c.defresult.is_some() => values,
                    Some(column) => Expr::NullWith(Box::new(values), Box::new(self.read(column))),
                    None => Expr::Nullable(Box::new(values)),
                };
                self.narrowed.truncate(outer);
                read
            }
            Some(NodeEnum::FuncCall(f)) => {
                let read = self.call(f);
                // Beside another set-returning call a set-returning one may run out first, and is
                // NULL in the rows the other goes on for.
                if self.lockstep && builtin_name(&f.funcname).is_some_and(|n| set_returning(&n)) {
                    Expr::Nullable(Box::new(read))
                } else {
                    read
                }
            }
            // A slice of an array (`tags[1:2]`) is of the array's type, NULL for a NULL array or
            // bound: one subscript a slice makes them all slices.
            Some(NodeEnum::AIndirection(i))
                if self.dialect == Dialect::Postgres
                    && !i.indirection.is_empty()
                    && i.indirection.iter().all(|n| matches!(n.node, Some(NodeEnum::AIndices(_))))
                    && i.indirection.iter().any(|n| matches!(&n.node, Some(NodeEnum::AIndices(x)) if x.is_slice)) =>
            {
                match i.arg.as_deref() {
                    Some(arg) => Expr::Nullable(Box::new(Expr::Every(vec![self.read(arg)], Ty::Shared))),
                    None => Expr::Unknown,
                }
            }
            Some(NodeEnum::AIndirection(i)) if self.dialect == Dialect::Postgres => self.json_subscript(i),
            Some(NodeEnum::SubLink(s)) => self.sublink(s),
            // `CURRENT_SCHEMA` is NULL where no schema of the search path exists.
            Some(NodeEnum::SqlvalueFunction(v)) if v.op == protobuf::SqlValueFunctionOp::SvfopCurrentSchema as i32 => Expr::Unknown,
            // `current_timestamp`, `current_user` and the rest of the SQL value functions.
            Some(NodeEnum::SqlvalueFunction(v)) => Expr::NonNull(sql_value_type(v.op)),
            // `merge_action()` names the action that produced the row a MERGE returns.
            Some(NodeEnum::MergeSupportFunc(_)) if self.dialect == Dialect::Postgres => Expr::NonNull(Some(oid::TEXT)),
            // Where the host types its parameters without null, a parameter is a non-null value.
            Some(NodeEnum::ParamRef(p)) if self.trust.non_null_params && !self.trust.nullable_params.contains(&p.number) => Expr::NonNull(None),
            _ => Expr::Unknown,
        }
    }

    /// The type a trusted cast to `name` gives its value: the one [`POSTGRES_CASTS`] names, else
    /// the one the catalog gave the name ([`Trust::cast_oids`]). A cast to a type neither names is
    /// no path where no catalog was read, and of no type the rules name where one was.
    fn cast_type(&self, name: &str) -> Ty {
        if let Some((_, oid)) = POSTGRES_CASTS.iter().find(|(n, _)| *n == name) {
            return Ty::Is(*oid);
        }
        match self.trust.cast_oids.get(name) {
            Some(&oid) => Ty::Is(oid),
            None if self.trust.cast_targets.is_none() => Ty::Opaque,
            None => Ty::Unknown,
        }
    }

    /// A call, its arguments read where an aggregate's FILTER holds: only rows the FILTER passes
    /// reach an aggregate, so a column it is strict in is not NULL in what it aggregates
    /// (`array_agg(x) FILTER (WHERE x IS NOT NULL)`).
    fn call(&mut self, f: &protobuf::FuncCall) -> Expr {
        // The arguments of an aggregate of the SELECT read rows its WHERE passed, even where it
        // returns a row over none ([`Reader::untested`]).
        let own = self.untested && self.own_aggregate(f);
        if own {
            self.aggregating += 1;
        }
        let read = self.call_read(f);
        if own {
            self.aggregating -= 1;
        }
        read
    }

    fn call_read(&mut self, f: &protobuf::FuncCall) -> Expr {
        // A window function reads its arguments from other rows of its frame, of which the WHEN
        // of a CASE arm it stands in proves nothing (`lag(x) OVER …` under `WHEN x IS NOT NULL`
        // reads the previous row's `x`): only its own FILTER narrows them.
        let outer = f.over.is_some().then(|| (std::mem::take(&mut self.narrowed), self.branch.take()));
        let before = self.narrowed.len();
        if let Some(filter) = f.agg_filter.as_deref() {
            let strict = self.narrowings(filter, false);
            self.narrowed.extend(strict);
        }
        let read = self.call_unfiltered(f);
        self.narrowed.truncate(before);
        if let Some(outer) = outer {
            (self.narrowed, self.branch) = outer;
        }
        read
    }

    fn call_unfiltered(&mut self, f: &protobuf::FuncCall) -> Expr {
        let Some(name) = builtin_name(&f.funcname) else { return Expr::Unknown };
        if self.dialect == Dialect::Postgres && POSTGRES_JSON_PATHS.contains(&name.as_str()) {
            return self.extract_path(f, &name);
        }
        if f.func_variadic {
            return Expr::Unknown;
        }
        if f.agg_within_group {
            return self.ordered_set(f, &name);
        }
        // A call of one argument no function matches is a column of it where the argument is a
        // row: a function of none (`now(t)`) is then that column alone.
        let projection = self.projection(f, &name);
        if projection && POSTGRES_NO_ARGUMENT.contains(&name.as_str()) {
            return Expr::Unknown;
        }
        // A function a user also defined proves what the built-in does where the arguments'
        // types resolve the call to it. `unnest` reads its argument's elements, of no type the
        // build can name, and so proves nothing then.
        if self.dialect == Dialect::Postgres && self.trust.checked(&name) {
            // A named argument picks the overload by its name, which the resolution of a user's
            // overloads does not model.
            if f.args.iter().any(|a| matches!(a.node, Some(NodeEnum::NamedArgExpr(_)))) {
                return Expr::Unknown;
            }
            let Some((claim, guard)) = self.builtin_claim(f, &name) else { return Expr::Unknown };
            let nodes: Vec<&Node> = f.args.iter().collect();
            let mut args: Vec<Expr> = self.args(f, projection);
            if let Some((at, types)) = guard {
                if let Some(arg) = args.get_mut(at) {
                    *arg = Expr::Guarded(Box::new(arg.clone()), types);
                }
            }
            let call = self.shadowed_call(Kind::Function, &name, &nodes, args, claim);
            // The `anycompatible` arguments of the built-in, converted to their common type.
            return match (name.as_str(), nodes.len()) {
                ("lag" | "lead", 3) if f.over.is_some() => self.converted(call, &nodes, |at| if at == 1 { Role::Apart } else { Role::Converted }),
                ("array_cat" | "array_remove", 2) => self.converted(call, &nodes, |_| Role::Converted),
                _ => call,
            };
        }
        if let (Dialect::Postgres, Some(aggregate)) = (self.dialect, aggregate(&name, f.args.len()).filter(|_| self.trust.builtin(&name))) {
            let rows = self.has_its_rows(f);
            match aggregate {
                Aggregate::Json if rows => return Expr::NonNull(None),
                Aggregate::Json => {}
                Aggregate::Array => return Expr::Array { non_null: rows, items: f.args.iter().take(1).map(|a| self.read(a)).collect(), converted: None },
                Aggregate::Value(ty) => {
                    let value = Expr::Every(self.args(f, projection).into_iter().take(1).collect(), ty);
                    return if rows { value } else { Expr::Nullable(Box::new(value)) };
                }
            }
        }
        match (self.dialect, name.as_str(), f.args.len()) {
            // `count(*)`, `count(x)`, `count(DISTINCT x)`, filtered or windowed: a count of
            // nothing is 0.
            (_, "count", 0 | 1) if self.trust.builtin("count") => Expr::NonNull(Some(oid::INT8)),
            // A ranking window function numbers every row of its partition.
            (Dialect::Postgres, "row_number" | "rank" | "dense_rank", 0) if f.over.is_some() && self.trust.builtin(&name) => Expr::NonNull(Some(oid::INT8)),
            (Dialect::Postgres, "percent_rank" | "cume_dist", 0) if f.over.is_some() && self.trust.builtin(&name) => Expr::NonNull(Some(oid::FLOAT8)),
            // `ntile` is NULL for a NULL bucket count (windowfuncs.c), and `lag` and `lead` return
            // their default where the offset leaves the partition: non-null when the value, the
            // offset and the default all are. With no default they are NULL there.
            (Dialect::Postgres, "ntile", 1) if f.over.is_some() && self.trust.builtin("ntile") => Expr::Every(f.args.iter().map(|a| self.read(a)).collect(), Ty::Is(oid::INT4)),
            // The value and the default are of `anycompatible`, converted to their common type.
            (Dialect::Postgres, "lag" | "lead", 3) if f.over.is_some() && self.trust.builtin(&name) => {
                let values = Expr::Every(f.args.iter().map(|a| self.read(a)).collect(), Ty::Unknown);
                self.converted(values, &f.args.iter().collect::<Vec<_>>(), |at| if at == 1 { Role::Apart } else { Role::Converted })
            }
            // "total() returns 0.0" over no rows, but a sum of `1e999` and `-1e999` is NaN, which
            // SQLite stores as NULL: a float, and nullable.
            (Dialect::Sqlite, "total", 1) => Expr::Nullable(Box::new(Expr::NonNull(Some(oid::FLOAT8)))),
            // "The ifnull() function is equivalent to coalesce() with two arguments."
            (Dialect::Sqlite, "ifnull", 2) => Expr::Any(f.args.iter().map(|a| self.read(a)).collect(), Ty::Shared),
            // `random(min, max)` is strict, and raises rather than answering NULL where `min > max`.
            (Dialect::Postgres, "random", 2) if self.trust.builtin("random") => Expr::Every(self.args(f, projection), Ty::Unknown),
            (Dialect::Postgres, n, args) if POSTGRES_NEVER_NULL.contains(&n) && (args == 0 || !POSTGRES_NO_ARGUMENT.contains(&n)) && self.trust.builtin(n) => Expr::NonNull(never_null_type(n)),
            // `unnest(ARRAY[…])` gives the elements written, a nested array's flattened: none NULL
            // where none of them is and each is a value of a scalar type. An element that is an
            // array itself (`array[tags]`, `array['{NULL}'::int[]]`) makes the array one of more
            // dimensions, whose elements unnest gives, NULL ones among them; a string literal,
            // read as text, takes the type of the elements beside it, an array only where one of
            // them is. A column's array gives the elements the column holds ([`Expr::Unnested`]).
            (Dialect::Postgres, "unnest", 1) if self.trust.builtin("unnest") => match array_elements(&f.args[0]) {
                Some(elements) => Expr::Every(elements.into_iter().map(|e| Expr::Guarded(Box::new(self.read(e)), POSTGRES_SCALARS)).collect(), Ty::Unknown),
                // An enum's labels, each a value.
                None if self.enum_range(&f.args[0]) => Expr::NonNull(None),
                None => Expr::Unnested(Box::new(self.read(&f.args[0]))),
            },
            (Dialect::Postgres, POSTGRES_ENUM_RANGE, 1 | 2) if self.trust.builtin(POSTGRES_ENUM_RANGE) => Expr::Array { non_null: true, items: Vec::new(), converted: None },
            // A range's constructor answers a range whatever its arguments; a multirange's, of
            // ranges, is NULL for a NULL one.
            (Dialect::Postgres, n, arity) if constructed(n, arity).is_some() && self.trust.builtin(n) => match constructed(n, arity) {
                Some((oid, true)) => Expr::NonNull(Some(oid)),
                Some((oid, false)) => Expr::Every(self.args(f, projection), Ty::Is(oid)),
                None => Expr::Unknown,
            },
            (Dialect::Postgres, n, 0) if no_argument_never_null(n).is_some() && self.trust.builtin(n) => Expr::NonNull(no_argument_never_null(n)),
            (Dialect::Postgres, n, 1) if POSTGRES_TOTAL_ONE_ARGUMENT.contains(&n) && self.trust.builtin(n) => Expr::Every(self.args(f, projection), Ty::Is(oid::TEXT)),
            (Dialect::Postgres, n, arity) if never_null_series(n, arity) && self.trust.builtin(n) => Expr::NonNull(None),
            (Dialect::Postgres, n, 2) if POSTGRES_DATE_PARTS.contains(&n) && self.trust.builtin(n) => {
                let monotonic = monotonic_field(&f.args[0]);
                let mut operands: Vec<Expr> = f.args.iter().map(|a| self.read(a)).collect();
                if !monotonic {
                    operands[1] = Expr::Guarded(Box::new(operands[1].clone()), TIMES_OF_DAY);
                }
                Expr::Every(operands, Ty::Unknown)
            }
            (Dialect::Postgres, "substring", 2 | 3) if self.trust.builtin("substring") => {
                let mut operands: Vec<Expr> = f.args.iter().map(|a| self.read(a)).collect();
                operands[1] = Expr::Guarded(Box::new(operands[1].clone()), INTEGER_TYPES);
                Expr::Every(operands, Ty::Unknown)
            }
            // The value at the first or the last row of a frame that always holds the current one.
            (Dialect::Postgres, n, 1) if POSTGRES_FRAME_VALUES.contains(&n) && f.over.is_some() && self.has_a_row(f) && self.trust.builtin(n) => Expr::Every(f.args.iter().map(|a| self.read(a)).collect(), Ty::Unknown),
            (Dialect::Postgres, "uuidv7", 0) if self.trust.builtin("uuidv7") => Expr::NonNull(Some(oid::UUID)),
            (Dialect::Postgres, n, 1..) if POSTGRES_FIRST_ARG.contains(&n) && self.trust.builtin(n) => Expr::Every(self.args(f, projection).into_iter().take(1).collect(), Ty::Is(oid::TEXT)),
            (Dialect::Postgres, n, 1..) if self.trust.builtin(n) && POSTGRES_TOTAL_FOR.iter().any(|(name, _)| *name == n) => {
                let types = POSTGRES_TOTAL_FOR.iter().find(|(name, _)| *name == n).map(|(_, t)| *t).unwrap_or(&[]);
                let mut operands: Vec<Expr> = f.args.iter().map(|a| self.read(a)).collect();
                operands[0] = Expr::Guarded(Box::new(operands[0].clone()), types);
                Expr::Every(operands, Ty::Unknown)
            }
            // NULL only for a NULL array, whatever it removes, which makes it no strict function.
            // Its array and its value are of `anycompatible`, converted to their common type.
            (Dialect::Postgres, "array_remove", 2) if self.trust.builtin("array_remove") => {
                let args = self.args(f, projection);
                let claim = Claim::Removed(null_through_casts(&f.args[1], self.trust));
                self.converted(Expr::Call(Box::new(Call { checks: vec![Check::builtin()], args, claim })), &f.args.iter().collect::<Vec<_>>(), |_| Role::Converted)
            }
            (Dialect::Postgres, "array_append" | "array_prepend", 2) if self.trust.builtin(&name) => Expr::Every(self.args(f, projection), Ty::Appends),
            (Dialect::Postgres, n, _) if POSTGRES_TOTAL.contains(&n) && self.trust.builtin(n) => {
                let ty = if POSTGRES_JSONB.contains(&n) { Ty::Is(oid::JSONB) } else { Ty::Unknown };
                let values = Expr::Every(self.args(f, projection), ty);
                // `array_cat`'s arrays are of `anycompatiblearray`, converted to their common type.
                if n == "array_cat" {
                    return self.converted(values, &f.args.iter().collect::<Vec<_>>(), |_| Role::Converted);
                }
                values
            }
            _ => match self.trust.total.get(name.as_str()) {
                Some(&ty) => Expr::Every(self.args(f, projection), Ty::Is(ty)),
                None => Expr::Unknown,
            },
        }
    }

    /// Whether an aggregate call sees its rows and no others: no FILTER, which can leave it none,
    /// and a row to aggregate ([`Reader::has_a_row`]).
    fn has_its_rows(&self, f: &protobuf::FuncCall) -> bool {
        f.agg_filter.is_none() && self.has_a_row(f)
    }

    /// Whether an aggregate call always has a row to aggregate: a plain one of a query every group
    /// of which holds one ([`nonempty_input`]), the query that owns it ([`crate::levels::owner`]),
    /// and a window call whose frame always holds the current row ([`frame_holds_current_row`]).
    fn has_a_row(&self, f: &protobuf::FuncCall) -> bool {
        match f.over.as_deref() {
            Some(over) => frame_holds_current_row(over, self.windows),
            None => self.owner_has_rows(f),
        }
    }

    /// Whether the query that owns a plain aggregate call holds a row in every group
    /// ([`Reader::nonempty`]): outside a subquery the statement itself, and in one the query whose
    /// columns the call reads. A call placed nowhere for certain proves nothing.
    fn owner_has_rows(&self, f: &protobuf::FuncCall) -> bool {
        let depth = self.nonempty.len().saturating_sub(1);
        let owner = match &self.scope {
            _ if depth == 0 => Some(0),
            Some(levels) => serde_json::to_value(f).ok().and_then(|call| crate::levels::owner(&call, levels)),
            None => None,
        };
        owner.is_some_and(|at| self.nonempty.get(at) == Some(&true) && self.trust.keeps_owner(at, depth))
    }

    /// A read of JSON at a literal key or index with the built-in `->`, `->>`, `#>` or `#>>`
    /// ([`Reader::json_step`]). A key that is not a literal (a parameter, an expression) claims
    /// nothing.
    fn json_path(&mut self, op: &str, a: &protobuf::AExpr) -> Expr {
        let (Some(left), Some(right)) = (a.lexpr.as_deref(), a.rexpr.as_deref()) else { return Expr::Unknown };
        if !self.trust.builtin(op) {
            return Expr::Unknown;
        }
        let (step, as_written) = if op.starts_with('#') {
            (text_array(right).map(JsonStep::Path), keys_as_written(right, self.trust))
        } else if let Some(key) = string_literal(right) {
            (Some(JsonStep::Key(key)), keys_as_written(right, self.trust))
        } else {
            (integer_literal(right).and_then(|n| i32::try_from(n).ok()).map(JsonStep::Element), true)
        };
        match step {
            Some(step) => self.json_step(left, step, op.ends_with(">>"), as_written),
            None => Expr::Unknown,
        }
    }

    /// `left`'s JSON read by one more step: an [`Expr::JsonPath`] over a column, a read of a read
    /// extending it. A read of anything but a column or a read of one ([`json_source`]), and of a
    /// read's text, claims nothing, and leaves no column inside it for the leaf probe to answer for.
    fn json_step(&mut self, left: &Node, step: JsonStep, text: bool, as_written: bool) -> Expr {
        if !json_source(left) {
            return Expr::Unknown;
        }
        // A read of a read is one path from the column, whatever a test finds of the read inside it.
        let tested = self.tested(left);
        match self.read_node(left) {
            Expr::JsonPath { base, mut path, text: false, as_written: before, tested: inside } => {
                path.push(step);
                Expr::JsonPath { base, path, text, as_written: before && as_written, tested: inside || tested }
            }
            base @ Expr::Leaf(_) => Expr::JsonPath { base: Box::new(base), path: vec![step], text, as_written, tested: false },
            Expr::Narrowed(inner) if matches!(*inner, Expr::Leaf(_)) => Expr::JsonPath { base: Box::new(Expr::Narrowed(inner)), path: vec![step], text, as_written, tested: false },
            _ => Expr::Unknown,
        }
    }

    /// A subscript of `jsonb` (`doc['a'][0]`), which reads its value at each key in one call, as
    /// `#>` does, an integer read as its text ([`JsonStep::Extract`]). Only a column the catalog says
    /// is `jsonb`, and a read of one, takes it: any other subscript (`tags[1]`, an array's) claims
    /// nothing.
    fn json_subscript(&mut self, i: &protobuf::AIndirection) -> Expr {
        let Some(arg) = i.arg.as_deref() else { return Expr::Unknown };
        let key = |key: &Node| string_literal(key).filter(|_| keys_as_written(key, self.trust)).or_else(|| integer_literal(key).and_then(|n| i32::try_from(n).ok()).map(|n| n.to_string()));
        let keys = i
            .indirection
            .iter()
            .map(|n| match n.node.as_ref() {
                Some(NodeEnum::AIndices(x)) if !x.is_slice && x.lidx.is_none() => key(x.uidx.as_deref()?),
                _ => None,
            })
            .collect::<Option<Vec<String>>>();
        let jsonb = match arg.node.as_ref() {
            Some(NodeEnum::ColumnRef(_)) => self.scope.as_ref().and_then(|scope| scope.last()).and_then(|level| level.column_type(arg, self.columns)) == Some(oid::JSONB),
            _ => true,
        };
        match keys {
            Some(keys) if jsonb => self.json_step(arg, JsonStep::Extract(keys), false, true),
            _ => Expr::Unknown,
        }
    }

    /// A call of `json[b]_extract_path[_text]` at literal keys, which reads its first argument at
    /// each in one call, as `#>` does: given one by one, or as an array after `VARIADIC`. Anything
    /// else, a call of a name a user also defined among them, claims nothing.
    fn extract_path(&mut self, f: &protobuf::FuncCall, name: &str) -> Expr {
        let keys = match f.args.as_slice() {
            _ if !self.trust.builtin(name) => None,
            [_, keys @ ..] if !keys.iter().all(|key| keys_as_written(key, self.trust)) => None,
            [_, path] if f.func_variadic => text_array(path),
            [_, keys @ ..] if !f.func_variadic && !keys.is_empty() => keys.iter().map(string_literal).collect(),
            _ => None,
        };
        match (keys, f.args.first()) {
            (Some(keys), Some(doc)) => self.json_step(doc, JsonStep::Extract(keys), name.ends_with("_text"), true),
            _ => Expr::Unknown,
        }
    }

    /// Whether Postgres may read this call of `name` as a column of its one argument, where that
    /// argument is a row and no function matches (`ParseFuncOrColumn`'s projection): one argument,
    /// an unqualified name, nothing of an aggregate's or a window's around it, and a name whose
    /// built-ins take no row, which would match one.
    fn projection(&self, f: &protobuf::FuncCall, name: &str) -> bool {
        self.dialect == Dialect::Postgres && projection_shaped(f) && !POSTGRES_ROW_TAKERS.contains(&name)
    }

    /// A call's arguments, the one of a call that may be a column of it read as [`Expr::NotRow`]
    /// unless it is no row whatever its type ([`no_row`]).
    fn args(&mut self, f: &protobuf::FuncCall, projection: bool) -> Vec<Expr> {
        let mut args: Vec<Expr> = f.args.iter().map(|a| self.read(a)).collect();
        if let (true, Some(first)) = (projection && !no_row(&f.args[0]), args.first_mut()) {
            *first = Expr::NotRow(Box::new(first.clone()), self.trust.overloads.clone());
        }
        args
    }

    /// What the rule of a Postgres built-in says of a call of `name`, as [`Reader::call_unfiltered`]
    /// reads it, in terms of its arguments, with the types of its first argument for which it
    /// holds; `None` where no rule reads the call.
    fn builtin_claim(&self, f: &protobuf::FuncCall, name: &str) -> Option<(Claim, Option<(usize, &'static [u32])>)> {
        if let Some(aggregate) = aggregate(name, f.args.len()) {
            let rows = self.has_its_rows(f);
            return match aggregate {
                Aggregate::Json if rows => Some((Claim::NonNull(None), None)),
                Aggregate::Json => None,
                Aggregate::Array => Some((Claim::Array(rows), None)),
                Aggregate::Value(ty) => Some((if rows { Claim::Every(Some(1), ty) } else { Claim::Nullable(ty) }, None)),
            };
        }
        let window = f.over.is_some();
        Some(match (name, f.args.len()) {
            ("count", 0 | 1) => (Claim::NonNull(Some(oid::INT8)), None),
            ("row_number" | "rank" | "dense_rank", 0) if window => (Claim::NonNull(Some(oid::INT8)), None),
            ("percent_rank" | "cume_dist", 0) if window => (Claim::NonNull(Some(oid::FLOAT8)), None),
            ("ntile", 1) if window => (Claim::Every(None, Ty::Is(oid::INT4)), None),
            ("lag" | "lead", 3) if window => (Claim::Every(None, Ty::Unknown), None),
            ("array_remove", 2) => (Claim::Removed(null_through_casts(&f.args[1], self.trust)), None),
            ("random", 2) => (Claim::Every(None, Ty::Unknown), None),
            (n, args) if POSTGRES_NEVER_NULL.contains(&n) && (args == 0 || !POSTGRES_NO_ARGUMENT.contains(&n)) => (Claim::NonNull(never_null_type(n)), None),
            ("uuidv7", 0) => (Claim::NonNull(Some(oid::UUID)), None),
            (n, 0) if no_argument_never_null(n).is_some() => (Claim::NonNull(no_argument_never_null(n)), None),
            (n, 1) if POSTGRES_TOTAL_ONE_ARGUMENT.contains(&n) => (Claim::Every(None, Ty::Is(oid::TEXT)), None),
            (n, arity) if never_null_series(n, arity) => (Claim::NonNull(None), None),
            (n, 2) if POSTGRES_DATE_PARTS.contains(&n) => (Claim::Every(None, Ty::Unknown), (!monotonic_field(&f.args[0])).then_some((1, TIMES_OF_DAY))),
            ("substring", 2 | 3) => (Claim::Every(None, Ty::Unknown), Some((1, INTEGER_TYPES))),
            (n, 1) if POSTGRES_FRAME_VALUES.contains(&n) && f.over.as_deref().is_some_and(|over| frame_holds_current_row(over, self.windows)) => (Claim::Every(None, Ty::Unknown), None),
            (n, 1..) if POSTGRES_FIRST_ARG.contains(&n) => (Claim::Every(Some(1), Ty::Is(oid::TEXT)), None),
            (n, 1..) if POSTGRES_TOTAL_FOR.iter().any(|(name, _)| *name == n) => (Claim::Every(None, Ty::Unknown), POSTGRES_TOTAL_FOR.iter().find(|(name, _)| *name == n).map(|(_, t)| (0, *t))),
            ("array_append" | "array_prepend", 2) => (Claim::Every(None, Ty::Appends), None),
            (n, _) if POSTGRES_TOTAL.contains(&n) => (Claim::Every(None, if POSTGRES_JSONB.contains(&n) { Ty::Is(oid::JSONB) } else { Ty::Unknown }), None),
            (n, arity) if constructed(n, arity).is_some() => match constructed(n, arity) {
                Some((oid, true)) => (Claim::NonNull(Some(oid)), None),
                Some((oid, false)) => (Claim::Every(None, Ty::Is(oid)), None),
                None => return None,
            },
            _ => return None,
        })
    }

    /// An ordered-set aggregate of a query every group of which holds a row ([`Reader::has_a_row`]):
    /// non-null where its direct arguments and the value it orders by are ([`POSTGRES_ORDERED_SET`]).
    fn ordered_set(&mut self, f: &protobuf::FuncCall, name: &str) -> Expr {
        let direct = match name {
            "percentile_cont" | "percentile_disc" => 1,
            "mode" => 0,
            _ => return Expr::Unknown,
        };
        if self.dialect != Dialect::Postgres || f.over.is_some() || !self.owner_has_rows(f) || f.agg_filter.is_some() || f.args.len() != direct || f.agg_order.len() != 1 || self.trust.checked(name) {
            return Expr::Unknown;
        }
        let mut operands: Vec<Expr> = f.args.iter().map(|a| self.read(a)).collect();
        for sort in &f.agg_order {
            let Some(NodeEnum::SortBy(by)) = sort.node.as_ref() else { return Expr::Unknown };
            let Some(value) = by.node.as_deref() else { return Expr::Unknown };
            operands.push(self.read(value));
        }
        Expr::Every(operands, Ty::Unknown)
    }

    /// Whether a value is a call of the built-in `enum_range`, an array of an enum's labels.
    fn enum_range(&self, node: &Node) -> bool {
        matches!(node.node.as_ref(), Some(NodeEnum::FuncCall(f)) if builtin_name(&f.funcname).as_deref() == Some(POSTGRES_ENUM_RANGE)
            && matches!(f.args.len(), 1 | 2) && !f.func_variadic && !f.agg_star && !f.agg_distinct && !f.agg_within_group && f.over.is_none() && f.agg_filter.is_none() && f.agg_order.is_empty()
            && !self.trust.checked(POSTGRES_ENUM_RANGE))
    }

    /// One side of a comparison, as the operands the comparison's NULL turns on: a row
    /// constructor's fields, each in turn, and any other value whole.
    fn compared(&mut self, node: &Node) -> Vec<Expr> {
        match node.node.as_ref() {
            Some(NodeEnum::RowExpr(r)) => r.args.iter().flat_map(|field| self.compared(field)).collect(),
            _ => vec![self.read(node)],
        }
    }

    /// `x IN (a, b)` is `x = a OR x = b`, and `x NOT IN (a, b)` is `x <> a AND x <> b`: NULL only
    /// where a comparison is and none decides it, so non-null where `x` and every item are.
    fn in_list(&mut self, a: &protobuf::AExpr) -> Expr {
        let (Some(op), Some(left), Some(NodeEnum::List(list))) = (builtin_name(&a.name), a.lexpr.as_deref(), a.rexpr.as_deref().and_then(|r| r.node.as_ref())) else { return Expr::Unknown };
        let row = |n: &Node| matches!(n.node, Some(NodeEnum::RowExpr(_)));
        let rows = row(left) || list.items.iter().any(row);
        let shadowed = self.trust.checked(&op);
        if list.items.is_empty() || !matches!(op.as_str(), "=" | "<>") || (shadowed && (rows || self.dialect != Dialect::Postgres)) {
            return Expr::Unknown;
        }
        let mut operands = self.compared(left);
        for item in &list.items {
            operands.extend(self.compared(item));
        }
        // Postgres converts the items to the common type of `x` and them, compared with `x` as it
        // is ([`Conversion`]); a row compares field by field.
        if rows {
            return Expr::Every(operands, Ty::Is(oid::BOOL));
        }
        let nodes: Vec<&Node> = [left].into_iter().chain(&list.items).collect();
        let read = match shadowed {
            // That type is `x`'s or one of the items', so `x` is compared with a value of it.
            true => self.shadowed_comparisons((0..nodes.len()).map(|at| (if op == "=" { "=" } else { "<>" }, 0, at)), &nodes, operands),
            false => Expr::Every(operands, Ty::Is(oid::BOOL)),
        };
        self.converted(read, &nodes, |at| if at == 0 { Role::Beside } else { Role::Converted })
    }

    /// `x BETWEEN a AND b` is `x >= a AND x <= b`, its `NOT` form `x < a OR x > b`, and the
    /// `SYMMETRIC` forms the same both ways round: non-null where all three are.
    fn between(&mut self, a: &protobuf::AExpr) -> Expr {
        let (Some(left), Some(NodeEnum::List(list))) = (a.lexpr.as_deref(), a.rexpr.as_deref().and_then(|r| r.node.as_ref())) else { return Expr::Unknown };
        if list.items.len() != 2 {
            return Expr::Unknown;
        }
        if ["<", ">", "<=", ">="].iter().any(|o| self.trust.checked(o)) {
            let row = |n: &Node| matches!(n.node, Some(NodeEnum::RowExpr(_)));
            if row(left) || list.items.iter().any(row) || self.dialect != Dialect::Postgres {
                return Expr::Unknown;
            }
            let inside = [protobuf::AExprKind::AexprBetween as i32, protobuf::AExprKind::AexprBetweenSym as i32].contains(&a.kind);
            let ops = if inside { [">=", "<="] } else { ["<", ">"] };
            let nodes = [left, &list.items[0], &list.items[1]];
            let args = nodes.iter().map(|n| self.read(n)).collect();
            return self.shadowed_comparisons(ops.into_iter().flat_map(|op| [(op, 0, 1), (op, 0, 2)]), &nodes, args);
        }
        let mut operands = self.compared(left);
        for item in &list.items {
            operands.extend(self.compared(item));
        }
        Expr::Every(operands, Ty::Is(oid::BOOL))
    }

    /// `x op ANY (array)` and `x op ALL (array)`: NULL where `x` or the array is, or where an
    /// element compares NULL and none decides it. Non-null where `x` is and the array is `ARRAY[…]`
    /// of elements that are, each a value of a scalar type (a nested `ARRAY[…]` is a row of
    /// elements of its own), compared by a built-in operator that answers for every pair.
    fn any_array(&mut self, a: &protobuf::AExpr) -> Expr {
        let (Some(op), Some(left), Some(right)) = (builtin_name(&a.name), a.lexpr.as_deref(), a.rexpr.as_deref()) else { return Expr::Unknown };
        if !POSTGRES_OPERATORS.contains(&op.as_str()) || self.trust.checked(&op) {
            return Expr::Unknown;
        }
        let Some(elements) = array_elements(right) else { return Expr::Unknown };
        let mut operands = vec![self.read(left)];
        operands.extend(elements.iter().map(|e| Expr::Guarded(Box::new(self.read(e)), POSTGRES_SCALARS)));
        // `ARRAY[…]` converts its elements to their common type ([`Conversion`]), apart from `x`.
        let nodes: Vec<&Node> = [left].into_iter().chain(elements).collect();
        self.converted(Expr::Every(operands, Ty::Is(oid::BOOL)), &nodes, |at| if at == 0 { Role::Apart } else { Role::Converted })
    }

    fn sublink(&mut self, s: &protobuf::SubLink) -> Expr {
        if s.sub_link_type == protobuf::SubLinkType::ExistsSublink as i32 {
            return Expr::NonNull(Some(oid::BOOL));
        }
        // `ARRAY(SELECT …)` is an array whatever the subquery returns: empty for no rows.
        let array = s.sub_link_type == protobuf::SubLinkType::ArraySublink as i32;
        // `x IN (SELECT …)` is a value the leaf probe reads as a target of its own, which its subquery
        // and `x` settle ([`quantified_subqueries`]).
        if quantified(s) && !(self.untested && self.aggregating == 0) {
            if let Some(leaves) = self.leaves.as_mut().filter(|_| self.dialect == Dialect::Postgres) {
                let node = Node { node: Some(NodeEnum::SubLink(Box::new(s.clone()))) };
                leaves.push(node.clone());
                self.sources.push(node);
                return Expr::Leaf(leaves.len() - 1);
            }
        }
        if !array && s.sub_link_type != protobuf::SubLinkType::ExprSublink as i32 {
            return Expr::Unknown;
        }
        let unknown = || if array { Expr::NonNull(None) } else { Expr::Unknown };
        let Some(select) = s.subselect.as_deref().and_then(as_select) else { return unknown() };
        let Some(inner) = single_target(select).and_then(|rt| rt.val.as_deref()) else { return unknown() };
        // The leaf probe selects over the outer `FROM`, which a reference inside a subquery does
        // not read, so the inner expression is read without leaves.
        let withs = self.withs.with(select.with_clause.as_ref(), self.columns);
        let level = Level::of(&select.from_clause, &withs, self.columns);
        let scope = self.scope.as_ref().map(|outside| outside.iter().cloned().chain([level.clone()]).collect());
        let level = match &self.scope {
            Some(outside) => level.within(outside.clone()),
            None => level,
        };
        let lockstep = select_lockstep(select, self.dialect, self.trust);
        let mut nonempty = self.nonempty.clone();
        if !nonempty.is_empty() {
            nonempty.push(self.dialect == Dialect::Postgres && nonempty_input(select, self.trust, Some(&level)));
        }
        let mut inner_reader = Reader { dialect: self.dialect, trust: self.trust, columns: self.columns, withs, rows: None, leaves: None, sources: Vec::new(), nonempty, narrowed: Vec::new(), scope, windows: &select.window_clause, fields: self.fields, lockstep, operands: Vec::new(), untested: false, aggregating: 0, branch: None };
        let value = inner_reader.read(inner);
        // The subquery's own grouping sets null their keys in its rows, as the statement's do.
        // Its one target is output column 1, by the name it carries.
        let name = single_target(select).and_then(crate::jsonshape::certain_name);
        let value = if select.group_clause.iter().any(|g| matches!(g.node, Some(NodeEnum::GroupingSet(_)))) { GroupingKeys::of(select).null(value, Some((0, name.as_deref(), false)), inner, self.trust) } else { value };
        if array {
            // Its elements are the subquery's values: arrays of arrays where they are arrays
            // ([`Nesting`]), and as the subquery's target says otherwise. A column it collects is
            // typed by the subquery's FROM, where the reader around it knows no scope.
            let value = match value {
                Expr::Unread(None) => Expr::Unread(level.column_type(inner, self.columns)),
                value => value,
            };
            return Expr::Array { non_null: true, items: vec![value], converted: None };
        }
        if one_row(select, inner, self.dialect, self.trust) || (keeps_one_row(select, inner, self.dialect, self.trust) && self.aggregates(inner, false, Some(&level), &|n| level.column_type(n, self.columns))) {
            value
        } else {
            Expr::Nullable(Box::new(value))
        }
    }

    /// Whether an aggregate call sits anywhere in this target expression outside a subquery,
    /// which makes the `SELECT` holding it an aggregate query. Only a name that is an aggregate
    /// at this arity counts: SQLite's two-argument `max(a, b)` is a scalar function. With
    /// `ordered_sets`, which the row count of a statement asks for, a Postgres call with `WITHIN
    /// GROUP` is an aggregate whatever its name: the server takes the clause for an ordered-set or
    /// a hypothetical-set aggregate only (`percentile_disc`, `mode`, `rank(1)`), a user's
    /// included, and refuses it on any other function and beside `OVER`. With `from`, the FROM
    /// of a subquery the expression is a target of, an aggregate that is not that subquery's for
    /// certain is left out: one over columns of a query around it belongs to that query, and
    /// leaves the subquery a row per row of its FROM ([`Level::owns`]).
    fn aggregates(&self, expr: &Node, ordered_sets: bool, from: Option<&Level>, arg_type: &dyn Fn(&Node) -> Option<u32>) -> bool {
        let children: Vec<&Node> = match expr.node.as_ref() {
            Some(NodeEnum::FuncCall(f)) => {
                let aggregate = f.over.is_none()
                    && ((ordered_sets && self.dialect == Dialect::Postgres && f.agg_within_group)
                        || builtin_name(&f.funcname).is_some_and(|name| {
                            let arity = match name.as_str() {
                                "count" => f.args.len() <= 1,
                                "sum" | "avg" | "min" | "max" | "json_agg" | "jsonb_agg" => f.args.len() == 1,
                                // Postgres's other aggregates the rules read, each at its one arity.
                                "array_agg" | "bit_and" | "bit_or" | "bool_and" | "bool_or" | "every" => self.dialect == Dialect::Postgres && f.args.len() == 1,
                                "string_agg" => self.dialect == Dialect::Postgres && f.args.len() == 2,
                                name if self.dialect == Dialect::Postgres => json_aggregate_arity(name) == Some(f.args.len()),
                                "total" | "json_group_array" => self.dialect == Dialect::Sqlite && f.args.len() == 1,
                                _ => false,
                            };
                            arity && self.trust.aggregates(&name, f.args.len()) && aggregate_for_certain(f, &name, self.dialect, self.trust, self.fields, arg_type)
                        }));
                if aggregate && from.is_none_or(|level| level.owns(f)) {
                    return true;
                }
                f.args.iter().collect()
            }
            // A window call doesn't group rows, but its input can, as in json_arrayagg(count(*)) over ().
            Some(NodeEnum::JsonObjectAgg(_) | NodeEnum::JsonArrayAgg(_)) if self.dialect == Dialect::Postgres && self.trust.sql_json_aggregates() => {
                let Some(a) = crate::jsonshape::sql_json_aggregate(expr) else { return false };
                if a.constructor.over.is_none() && from.is_none_or(|level| a.call().is_some_and(|call| level.owns_call(&call))) {
                    return true;
                }
                a.key.into_iter().chain(a.value.raw_expr.as_deref()).chain(a.constructor.agg_filter.as_deref()).collect()
            }
            // The arguments of SQL/JSON constructors are expressions of this SELECT.
            // JSON_ARRAY(query) is a different node: its target belongs to the inner SELECT.
            Some(NodeEnum::JsonObjectConstructor(c)) => c.exprs.iter().collect(),
            Some(NodeEnum::JsonArrayConstructor(c)) => c.exprs.iter().collect(),
            Some(NodeEnum::JsonKeyValue(kv)) => kv.key.as_deref().into_iter().chain(kv.value.as_deref().and_then(|v| v.raw_expr.as_deref())).collect(),
            Some(NodeEnum::JsonValueExpr(v)) => v.raw_expr.as_deref().into_iter().collect(),
            Some(NodeEnum::AExpr(a)) => a.lexpr.iter().chain(a.rexpr.iter()).map(|b| b.as_ref()).collect(),
            Some(NodeEnum::TypeCast(t)) => t.arg.iter().map(|b| b.as_ref()).collect(),
            Some(NodeEnum::CoalesceExpr(c)) => c.args.iter().collect(),
            Some(NodeEnum::MinMaxExpr(m)) => m.args.iter().collect(),
            Some(NodeEnum::BoolExpr(b)) => b.args.iter().collect(),
            Some(NodeEnum::CaseExpr(c)) => {
                let mut out: Vec<&Node> = c.defresult.iter().map(|b| b.as_ref()).collect();
                for when in &c.args {
                    if let Some(NodeEnum::CaseWhen(w)) = when.node.as_ref() {
                        out.extend(w.expr.iter().chain(w.result.iter()).map(|b| b.as_ref()));
                    }
                }
                out
            }
            _ => Vec::new(),
        };
        children.into_iter().any(|c| self.aggregates(c, ordered_sets, from, arg_type))
    }
}

/// What one target of a select list reads of the statement's FROM items that are statements of
/// their own ([`ItemQuery`]). Such a column's provenance names the table behind the item at best,
/// and the catalog's word on that column is not the last one: the item may filter it (`WHERE x IS
/// NOT NULL`), compute it (`count(*) AS n`), or null it with a join, so its nullability is the
/// item's own result's.
#[derive(Debug, Clone, PartialEq)]
pub enum ItemRead {
    /// One result column the items say nothing of: an expression, or a column of an item the
    /// reader cannot name.
    Other,
    /// One result column: a bare reference to a column of a table in the statement's own FROM,
    /// whose provenance is that column whatever set operations its WITH queries and subqueries
    /// hold.
    Table,
    /// One result column: a bare reference to the column of this name of item `item`.
    Column { item: usize, column: String },
    /// One result column: `coalesce(c, '[]')` or `coalesce(c, '{}')` of such a reference `c`, which
    /// is that column's array or object, or an empty one of the kind `to` says, and never NULL.
    Defaulted { item: usize, column: String, to: Empty },
    /// `*`, `item.*` or `(row).*`: every column of each of `items` in turn, by the name it goes by,
    /// as `item.*` shows its item's and a bare `*` every FROM item's, in the FROM's order. `None`
    /// where that is not known: `(row).*`, or a join that merges its sides' columns with USING or
    /// NATURAL. An item of no name (a subquery without an alias) is `None` by name. A table's
    /// columns have the provenance of a bare reference to them, as [`ItemRead::Table`]'s.
    Star { items: Option<Vec<(Option<String>, Item)>> },
    /// One result column: a bare name of a column of one of the items `items` among several items,
    /// which is the one item whose columns, as its probe describes them, hold the name, where none
    /// of the tables `tables` (by the names the catalog gives them) has a column of the name, and
    /// no user's function of the names `builtins` is the one called: the item's columns and those
    /// of the other functions beside it are those built-ins' own.
    Bare { items: Vec<usize>, column: String, tables: Vec<String>, builtins: Vec<&'static str> },
}

impl ItemRead {
    /// Whether this target is a `*`, as many columns as it expands to.
    pub fn is_star(&self) -> bool {
        matches!(self, ItemRead::Star { .. })
    }

    /// Whether this target reads item `i`'s columns, or may: a bare name reads each item that may
    /// hold it.
    pub fn reads(&self, i: usize) -> bool {
        match self {
            ItemRead::Column { item, .. } | ItemRead::Defaulted { item, .. } => *item == i,
            ItemRead::Star { items: Some(items) } => items.iter().any(|(_, item)| matches!(item, Item::Query(q) if *q == i)),
            ItemRead::Bare { items, .. } => items.contains(&i),
            _ => false,
        }
    }
}

/// A FROM item as a statement of its own: a WITH query read by name or a derived table, the
/// statement's WITH clause still in front of it, so that an earlier WITH query, or for a
/// recursive one its own name, resolves as it did in place; or a function in FROM, as `SELECT
/// f(…)`, whose one column is as nullable as the same call in a select list. A LATERAL item reads
/// columns no statement of its own has, and is none.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemQuery {
    pub sql: String,
    /// The column names the WITH clause or the item's alias gives it, `t(a, b)`; the rest keep the
    /// statement's own. A function's one column goes by the item's name.
    pub columns: Vec<String>,
    /// The WITH query's name, for one: whether an outer join nulls it is the caller's reading, by
    /// that name, which a strict WHERE can reduce.
    pub with: Option<String>,
    /// For any other item, whether it sits on the nullable side of an outer join; for a WITH
    /// query, whether this reading of it does.
    pub nulled: bool,
    /// How many columns the item shows after the statement's: those a WITH query's SEARCH and
    /// CYCLE clauses add.
    pub extra: usize,
    /// Every column of the item, in order, as the SQL alone settles them: a built-in
    /// set-returning function's ([`FROM_FUNCTIONS`]), where no user's function of the name
    /// (`builtin`) is the one called, and `JSON_TABLE`'s. The item needs no probe then.
    pub known: Option<Known>,
    /// The ordinal `WITH ORDINALITY` adds after the columns the probe settles, by its name: a
    /// count of the function's rows, never NULL. Where the alias's list names it second, it is
    /// the ordinal only where the function's one value is no row, which the probe says (`true`):
    /// a function that returns a row has a column per field.
    pub ordinality: Option<(String, bool)>,
    /// Whether the item is a LATERAL subquery, which may read the items before it: where its
    /// statement cannot be described alone, its select list is read by the rules alone
    /// ([`lateral_columns`]).
    pub lateral: bool,
    /// For a LATERAL subquery, what reads an arm of a set operation over the items before it, where
    /// the arms can be described: the rules alone read no set operation.
    pub around: Option<Around>,
    /// For an item other than a WITH query that an outer join nulls, the tests of the top-level
    /// WHERE strict in one of its columns: a NULL-extended row has NULL in every one, so where one
    /// such test holds of NULL nowhere, no row of the result is (the planner's outer-join
    /// reduction, which a table and a WITH query get by name).
    pub reduced: Vec<crate::analyze::Witness>,
    /// Whether the one outer join that nulls this subquery is a LEFT JOIN on `true`, which pairs
    /// every row of its left side with every row of the subquery: the subquery's columns are NULL
    /// only where it returns no row, never where it returns exactly one.
    pub paired: bool,
}

/// The columns of a FROM item the SQL settles ([`ItemQuery::known`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Known {
    pub builtin: Option<&'static str>,
    pub columns: Vec<KnownColumn>,
}

/// One column of a FROM item the SQL settles, by name, and whether it may be NULL in a row the
/// item has.
#[derive(Debug, Clone, PartialEq)]
pub struct KnownColumn {
    pub name: String,
    pub nullable: bool,
}

/// The built-in set-returning functions whose columns a FROM item of one call of them has, by the
/// counts of arguments they take: each column's name where the function names it (an `OUT`
/// parameter's, which the item's alias does not replace) or `None` for the item's own name, and
/// whether it may be NULL. Each is strict, so a NULL argument leaves it no row rather than a NULL
/// one; a JSON value of `json_each` and `json_array_elements` is a JSON `null` where the document
/// holds one, and NULL only as the text of their `_text` forms.
pub const FROM_FUNCTIONS: &[(&str, usize, usize, &[(Option<&str>, bool)])] = &[
    ("generate_series", 2, 4, &[(None, false)]),
    ("generate_subscripts", 2, 3, &[(None, false)]),
    ("json_each", 1, 1, &[(Some("key"), false), (Some("value"), false)]),
    ("jsonb_each", 1, 1, &[(Some("key"), false), (Some("value"), false)]),
    ("json_each_text", 1, 1, &[(Some("key"), false), (Some("value"), true)]),
    ("jsonb_each_text", 1, 1, &[(Some("key"), false), (Some("value"), true)]),
    ("json_object_keys", 1, 1, &[(None, false)]),
    ("jsonb_object_keys", 1, 1, &[(None, false)]),
    ("json_array_elements", 1, 1, &[(Some("value"), false)]),
    ("jsonb_array_elements", 1, 1, &[(Some("value"), false)]),
    ("json_array_elements_text", 1, 1, &[(Some("value"), true)]),
    ("jsonb_array_elements_text", 1, 1, &[(Some("value"), true)]),
    ("regexp_split_to_table", 2, 3, &[(None, false)]),
];

/// Per target of the select list, or of a write's RETURNING list, what it reads of the FROM items
/// that are statements of their own, and those items. `None` when the statement is a set
/// operation or a `VALUES`, or reads no such item.
pub fn item_reads(sql: &str) -> Option<(Vec<ItemRead>, Vec<ItemQuery>)> {
    let kept = reads(sql);
    let (reads, queries) = kept.as_ref().as_ref()?;
    let read = |i: usize| reads.iter().any(|r| r.reads(i));
    (0..queries.len()).any(read).then(|| (reads.clone(), queries.clone()))
}

/// Per target of the select list, what it reads of the statement's FROM items, whether or not
/// any of them is a statement of its own. `None` where [`item_reads`] cannot tell.
pub fn target_reads(sql: &str) -> Option<Vec<ItemRead>> {
    reads(sql).as_ref().as_ref().map(|(reads, _)| reads.clone())
}

#[allow(clippy::type_complexity)]
fn reads(sql: &str) -> std::sync::Arc<Option<(Vec<ItemRead>, Vec<ItemQuery>)>> {
    kept("infer::reads", sql, || crate::stack::run(|| reads_here(sql)))
}

/// How many result columns each target of `sql`'s select list, or of a write's RETURNING list, is:
/// one, or `None` for a target that [`spreads`], as many as it expands to. `None` for a statement
/// no list of its own gives the columns of: a set operation or a `VALUES`.
pub fn target_widths(sql: &str) -> Option<Vec<Option<usize>>> {
    kept("infer::target_widths", sql, || crate::stack::run(|| {
        let parsed = crate::stack::view(sql).ok()?;
        let top = parsed.protobuf.stmts.first()?.stmt.as_deref()?.node.as_ref()?;
        if matches!(top, NodeEnum::SelectStmt(select) if !select.values_lists.is_empty()) {
            return None;
        }
        let (targets, _, _) = top_context(top)?;
        targets
            .iter()
            .map(|target| match target.node.as_ref() {
                Some(NodeEnum::ResTarget(rt)) => Some((!rt.val.as_deref().is_some_and(spreads)).then_some(1)),
                _ => None,
            })
            .collect()
    })).as_ref().clone()
}

/// Each target's place among `sql`'s `count` result columns ([`crate::analysis::places`]), where only a target that
/// is no `*` has a width the SQL alone says. Empty where [`target_widths`] has none.
pub fn target_places(sql: &str, count: usize) -> Vec<Option<std::ops::Range<usize>>> {
    target_widths(sql).map(|widths| crate::analysis::places(&widths, count)).unwrap_or_default()
}

fn reads_here(sql: &str) -> Option<(Vec<ItemRead>, Vec<ItemQuery>)> {
    let parsed = crate::stack::view(sql).ok()?;
    let version = parsed.protobuf.version;
    let top = parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|n| n.node.as_ref())?;
    if matches!(top, NodeEnum::SelectStmt(select) if !select.values_lists.is_empty()) {
        return None;
    }
    // A write's RETURNING list reads its target and what it joined in as a select list reads its
    // FROM, and its old and new rows by the target's name.
    let (targets, from, with) = crate::jsonshape::top_context(top)?;
    // A write's target is the table even where a WITH query goes by its name, which the items
    // would read in its place.
    if target_named_by_with(top, with) {
        return None;
    }
    let rows = Rows::of(top);
    let mut items = Items { version, with, names: Vec::new(), shows: Vec::new(), merged: false, before: None, beside: Vec::new(), queries: Vec::new() };
    for (at, item) in from.iter().enumerate() {
        items.before = Some(from[..at].to_vec());
        items.beside = from[..at].to_vec();
        items.read(item, false)?;
    }
    if let (NodeEnum::SelectStmt(select), false) = (top, items.merged) {
        let strict = select.where_clause.as_deref().map(strict_in).unwrap_or_default();
        for (name, item) in &items.names {
            let (Some(name), Item::Query(q)) = (name, item) else { continue };
            let query = &mut items.queries[*q];
            if query.nulled && query.with.is_none() {
                query.reduced = strict.iter().filter(|s| matches!(s.column.as_slice(), [q, _] if q == name)).cloned().map(crate::analyze::Witness::from).collect();
            }
        }
    }
    let strings = |fields: &[Node]| -> Option<Vec<String>> {
        fields.iter().map(|f| match f.node.as_ref() {
            Some(NodeEnum::String(s)) => Some(s.sval.clone()),
            _ => None,
        }).collect()
    };
    let mut reads = Vec::with_capacity(targets.len());
    for target in targets {
        let Some(NodeEnum::ResTarget(rt)) = target.node.as_ref() else { return None };
        let mut rt = rt.clone();
        if let (Some(rows), Some(val)) = (&rows, rt.val.as_deref()) {
            let (val, missing) = rows.returned(val);
            // A row the statement may not have is no read of the target's own.
            if missing {
                reads.push(ItemRead::Other);
                continue;
            }
            rt.val = Some(Box::new(val));
        }
        // A bare reference to a column of an item with a statement of its own.
        let column_of = |c: &protobuf::ColumnRef| match strings(&c.fields).as_deref() {
            Some([name, column]) => items.named(name).map(|item| (item, column.clone())),
            // A bare name says which item it reads only when there is one.
            Some([column]) => items.only().map(|item| (item, column.clone())),
            _ => None,
        };
        let read = match rt.val.as_deref()?.node.as_ref() {
            Some(NodeEnum::CoalesceExpr(c)) => match c.args.as_slice() {
                [first, default] => match (first.node.as_ref(), Empty::of(default)) {
                    (Some(NodeEnum::ColumnRef(c)), Some(to)) => column_of(c).map_or(ItemRead::Other, |(item, column)| ItemRead::Defaulted { item, column, to }),
                    _ => ItemRead::Other,
                },
                _ => ItemRead::Other,
            },
            // `(row).*` is as many columns as the row's type has, of no item the reader names.
            Some(NodeEnum::AIndirection(i)) if i.indirection.iter().any(|n| matches!(n.node, Some(NodeEnum::AStar(_)))) => ItemRead::Star { items: None },
            Some(NodeEnum::ColumnRef(c)) => match c.fields.split_last() {
                Some((last, qualifier)) if matches!(last.node, Some(NodeEnum::AStar(_))) => match strings(qualifier)?.as_slice() {
                    // A MERGE's RETURNING shows its source's columns before its target's, an order of its own.
                    [] if matches!(top, NodeEnum::MergeStmt(_)) => ItemRead::Star { items: None },
                    [] => ItemRead::Star { items: items.all() },
                    [name] => ItemRead::Star { items: items.find(|n| n == Some(name.as_str())).map(|item| vec![(Some(name.clone()), item)]) },
                    _ => ItemRead::Star { items: None },
                },
                _ => {
                    // A bare name says which item it reads only when there is one.
                    let item = match strings(&c.fields).as_deref() {
                        Some([name, column]) => items.find(|n| n == Some(name.as_str())).map(|item| (item, column.clone())),
                        Some([column]) => items.find(|_| true).map(|item| (item, column.clone())),
                        _ => None,
                    };
                    match item {
                        Some((Item::Query(item), column)) => ItemRead::Column { item, column },
                        Some((Item::Table, _)) => ItemRead::Table,
                        None => match strings(&c.fields).as_deref() {
                            Some([column]) => items.bare(column).unwrap_or(ItemRead::Other),
                            _ => ItemRead::Other,
                        },
                        _ => ItemRead::Other,
                    }
                }
            },
            _ => ItemRead::Other,
        };
        reads.push(read);
    }
    Some((reads, items.queries))
}

/// An empty JSON value, `'[]'` or `'{}'`, as JSON text or cast to `json` or `jsonb`: the default
/// that keeps an array an array, or an object of any keys one, here and in [`crate::jsonshape`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Empty {
    Array,
    Object,
}

impl Empty {
    pub(crate) fn of(node: &Node) -> Option<Empty> {
        match node.node.as_ref() {
            Some(NodeEnum::AConst(c)) => match &c.val {
                Some(protobuf::a_const::Val::Sval(s)) if s.sval == "[]" => Some(Empty::Array),
                Some(protobuf::a_const::Val::Sval(s)) if s.sval == "{}" => Some(Empty::Object),
                _ => None,
            },
            Some(NodeEnum::TypeCast(t)) if t.type_name.as_ref().and_then(scalar_name).is_some_and(|n| n == "json" || n == "jsonb") => t.arg.as_deref().and_then(Empty::of),
            _ => None,
        }
    }
}

/// The FROM items of one SELECT, through its joins.
struct Items<'a> {
    version: i32,
    with: Option<&'a protobuf::WithClause>,
    /// The name each item goes by, and what it is.
    names: Vec<(Option<String>, Item)>,
    /// The columns each item shows, in the order of `names`.
    shows: Vec<Shows>,
    /// Whether a join merges columns, with USING or NATURAL: a bare name of a merged column is
    /// both sides' at once.
    merged: bool,
    /// The items of the FROM before the one being read, where it is one of the FROM's own and not
    /// inside a join: what a function there may read.
    before: Option<Vec<Node>>,
    /// The items a LATERAL subquery here may read: those of the FROM before it, and the left side
    /// of each join it is on the right of.
    beside: Vec<Node>,
    queries: Vec<ItemQuery>,
}

/// The columns one FROM item shows, as far as a bare name goes.
#[derive(Debug, Clone)]
enum Shows {
    /// A table, view or other relation read by an unqualified name, without an alias's column
    /// list: the catalog's columns of that relation.
    Table(String),
    /// Every column of item `query`'s statement, for certain where no user's function of the name
    /// `builtin` is the one called.
    Names { query: usize, names: Vec<String>, builtin: Option<&'static str> },
    /// The columns of item `query`'s statement, as its probe describes them: a WITH query's or a
    /// subquery's.
    Described { query: usize },
    /// Columns the reader does not know.
    Unknown,
}

/// What one FROM item is to the reader.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Item {
    /// A statement of its own, by its place in [`Items::queries`].
    Query(usize),
    /// A table, a view or anything else the catalog names, read by name and not a WITH query.
    Table,
    /// Anything else: a WITH query or a function with no statement of its own, a LATERAL item.
    Other,
}

impl Items<'_> {
    /// The items a bare name `column` may read among several: those that show a column of the name
    /// for certain, and those whose columns their probes describe, where every other item is a
    /// table whose columns the caller checks ([`ItemRead::Bare`]) or shows its columns for certain
    /// and none of the name. The server accepted the statement, so the name is a column of one item
    /// alone. A system column is every table's.
    fn bare(&self, column: &str) -> Option<ItemRead> {
        const SYSTEM_COLUMNS: &[&str] = &["ctid", "xmin", "xmax", "cmin", "cmax", "tableoid", "oid"];
        if self.merged || SYSTEM_COLUMNS.contains(&column) {
            return None;
        }
        let (mut items, mut tables, mut builtins) = (Vec::new(), Vec::new(), Vec::new());
        for shows in &self.shows {
            match shows {
                Shows::Table(relation) => tables.push(relation.clone()),
                Shows::Names { query, names, builtin } => {
                    builtins.extend(*builtin);
                    if names.iter().any(|n| n == column) {
                        items.push(*query);
                    }
                }
                Shows::Described { query } => items.push(*query),
                Shows::Unknown => return None,
            }
        }
        (!items.is_empty()).then(|| ItemRead::Bare { items, column: column.to_string(), tables, builtins })
    }


    /// `None` for a FROM whose names the reader does not follow: a join with an alias of its own.
    fn read(&mut self, node: &Node, nulled: bool) -> Option<()> {
        let alias = |a: Option<&protobuf::Alias>| a.map(|a| a.aliasname.clone());
        let columns = |a: Option<&protobuf::Alias>| -> Vec<String> {
            a.iter().flat_map(|a| &a.colnames).filter_map(|n| match n.node.as_ref() {
                Some(NodeEnum::String(s)) => Some(s.sval.clone()),
                _ => None,
            }).collect()
        };
        let (name, query) = match node.node.as_ref() {
            Some(NodeEnum::JoinExpr(j)) => {
                if j.alias.is_some() {
                    return None;
                }
                self.merged |= j.is_natural || !j.using_clause.is_empty();
                self.before = None;
                let beside = self.beside.clone();
                use protobuf::JoinType;
                let (left, right) = match j.jointype {
                    t if t == JoinType::JoinInner as i32 => (nulled, nulled),
                    t if t == JoinType::JoinLeft as i32 => (nulled, true),
                    t if t == JoinType::JoinRight as i32 => (true, nulled),
                    _ => (true, true),
                };
                // A subquery joined LEFT on `true`, which no other outer join nulls: paired with every
                // row of the left side ([`ItemQuery::paired`]).
                let paired = j.jointype == JoinType::JoinLeft as i32
                    && !nulled
                    && matches!(j.rarg.as_deref().and_then(|r| r.node.as_ref()), Some(NodeEnum::RangeSubselect(_)))
                    && j.quals.as_deref().is_some_and(is_true);
                self.read(j.larg.as_deref()?, left)?;
                self.beside.extend(j.larg.as_deref().cloned());
                let before = self.queries.len();
                self.read(j.rarg.as_deref()?, right)?;
                if paired && self.queries.len() == before + 1 {
                    self.queries[before].paired = true;
                }
                self.beside = beside;
                return Some(());
            }
            Some(NodeEnum::RangeVar(rv)) => {
                // `public.pub` is the table, whatever the WITH clause calls `pub`.
                let cte = self.with.filter(|_| rv.schemaname.is_empty()).and_then(|w| {
                    w.ctes.iter().find_map(|c| match c.node.as_ref() {
                        Some(NodeEnum::CommonTableExpr(c)) if c.ctename == rv.relname => Some(c),
                        _ => None,
                    })
                });
                let query = cte.and_then(|cte| {
                    let body = cte.ctequery.as_deref()?;
                    // A WITH query's body sees the queries before it, and in a recursive WITH
                    // every one: a later query's name, or its own, is a table's there.
                    let scope = self.with.map(|w| {
                        let mut w = w.clone();
                        if !w.recursive {
                            let at = w.ctes.iter().position(|c| matches!(c.node.as_ref(), Some(NodeEnum::CommonTableExpr(c)) if c.ctename == cte.ctename)).unwrap_or(0);
                            w.ctes.truncate(at);
                        }
                        w
                    }).filter(|w| !w.ctes.is_empty());
                    let mut names = columns(rv.alias.as_ref());
                    let own: Vec<String> = cte.aliascolnames.iter().filter_map(|n| match n.node.as_ref() {
                        Some(NodeEnum::String(s)) => Some(s.sval.clone()),
                        _ => None,
                    }).collect();
                    names.extend(own.into_iter().skip(names.len()));
                    // SEARCH adds its sequence column, CYCLE its mark and its path.
                    let extra = usize::from(cte.search_clause.is_some()) + 2 * usize::from(cte.cycle_clause.is_some());
                    // An INSERT, an UPDATE or a MERGE is settled as the statement it is: its
                    // RETURNING list reads what it wrote ([`written_returning`]).
                    let sql = match body.node.as_ref()? {
                        NodeEnum::SelectStmt(body) => arm_text(self.version, body, scope.as_ref())?,
                        NodeEnum::InsertStmt(_) | NodeEnum::UpdateStmt(_) | NodeEnum::MergeStmt(_) => write_text(self.version, body, scope.as_ref())?,
                        _ => return None,
                    };
                    Some(ItemQuery { sql, columns: names, with: Some(cte.ctename.clone()), nulled, known: None, ordinality: None, lateral: false, around: None, extra, reduced: Vec::new(), paired: false })
                });
                let name = Some(alias(rv.alias.as_ref()).unwrap_or_else(|| rv.relname.clone()));
                if cte.is_none() {
                    let plain = rv.schemaname.is_empty() && rv.alias.as_ref().is_none_or(|a| a.colnames.is_empty());
                    self.shows.push(if plain { Shows::Table(crate::analyze::relation_name("", &rv.relname)) } else { Shows::Unknown });
                    self.names.push((name, Item::Table));
                    return Some(());
                }
                (name, query)
            }
            Some(NodeEnum::RangeSubselect(r)) => {
                let query = r.subquery.as_deref().and_then(as_select).and_then(|body| {
                    let around = r.lateral.then(|| Around::of(self.version, &self.beside, self.with)).flatten();
                    Some(ItemQuery { sql: arm_text(self.version, body, self.with)?, columns: columns(r.alias.as_ref()), with: None, nulled, known: None, ordinality: None, lateral: r.lateral, around, extra: 0, reduced: Vec::new(), paired: false })
                });
                (alias(r.alias.as_ref()), query)
            }
            Some(NodeEnum::RangeFunction(f)) => {
                // One function, as a value: `ROWS FROM (…)` has a column per function at least,
                // and a column definition list more than the one. WITH ORDINALITY adds one after
                // the function's own.
                let call = match f.functions.as_slice() {
                    [only] if !f.is_rowsfrom && f.coldeflist.is_empty() => match only.node.as_ref() {
                        Some(NodeEnum::List(l)) if l.items.get(1).is_none_or(|defs| defs.node.is_none()) => l.items.first(),
                        _ => None,
                    },
                    _ => None,
                };
                let name = alias(f.alias.as_ref()).or_else(|| function_item_name(f));
                let given = columns(f.alias.as_ref());
                let query = call.zip(name.clone()).and_then(|(call, name)| {
                    // A built-in whose columns the SQL names: their names, the alias's list first,
                    // then the ordinal's, which the list may name too.
                    let known = from_function(call).map(|(builtin, shown)| {
                        let mut columns: Vec<KnownColumn> = shown
                            .iter()
                            .enumerate()
                            .map(|(i, (own, nullable))| KnownColumn { name: given.get(i).cloned().unwrap_or_else(|| own.map_or_else(|| name.clone(), str::to_string)), nullable: *nullable })
                            .collect();
                        if f.ordinality {
                            columns.push(KnownColumn { name: given.get(shown.len()).cloned().unwrap_or_else(|| "ordinality".to_string()), nullable: false });
                        }
                        Known { builtin: Some(builtin), columns }
                    });
                    // Any other function: its one value as the probe settles it, and the ordinal.
                    let ordinality = match given.len() {
                        _ if !f.ordinality => None,
                        0 | 1 => Some(("ordinality".to_string(), false)),
                        2 => Some((given[1].clone(), true)),
                        _ => None,
                    };
                    let column = given.first().cloned().unwrap_or(name);
                    // A call that reads a column reads one of the items before it: the probe reads
                    // it over them, as the statement does.
                    let before = if reads_a_column(call) { self.before.as_deref().unwrap_or(&[]) } else { &[] };
                    Some(ItemQuery { sql: value_text(self.version, call, before, self.with)?, columns: vec![column], with: None, nulled, known, ordinality, lateral: false, around: None, extra: 0, reduced: Vec::new(), paired: false })
                });
                self.shows.push(match &query {
                    Some(ItemQuery { known: Some(known), .. }) => Shows::Names { query: self.queries.len(), names: known.columns.iter().map(|c| c.name.clone()).collect(), builtin: known.builtin },
                    _ => Shows::Unknown,
                });
                self.names.push((name, query.map_or(Item::Other, |q| {
                    self.queries.push(q);
                    Item::Query(self.queries.len() - 1)
                })));
                return Some(());
            }
            Some(NodeEnum::RangeTableSample(t)) => match t.relation.as_deref().and_then(|r| r.node.as_ref()) {
                Some(NodeEnum::RangeVar(rv)) => (Some(alias(rv.alias.as_ref()).unwrap_or_else(|| rv.relname.clone())), None),
                _ => (None, None),
            },
            Some(NodeEnum::RangeTableFunc(f)) => (alias(f.alias.as_ref()), None),
            // `JSON_TABLE`'s columns are the ones it defines, in order, a NESTED PATH's in its
            // place: an ordinal of its own rows is never NULL, and every other column may be
            // (a path that finds nothing, a nested path's columns in its sibling's rows).
            Some(NodeEnum::JsonTable(t)) => {
                let columns = json_table_columns(&t.columns, true);
                let query = columns.map(|columns| ItemQuery { sql: String::new(), columns: Vec::new(), with: None, nulled, known: Some(Known { builtin: None, columns }), ordinality: None, lateral: false, around: None, extra: 0, reduced: Vec::new(), paired: false });
                (alias(t.alias.as_ref()), query)
            }
            _ => (None, None),
        };
        self.shows.push(match &query {
            Some(ItemQuery { known: Some(known), .. }) => Shows::Names { query: self.queries.len(), names: known.columns.iter().map(|c| c.name.clone()).collect(), builtin: known.builtin },
            Some(q) if !q.sql.is_empty() => Shows::Described { query: self.queries.len() },
            _ => Shows::Unknown,
        });
        let item = match query {
            Some(q) => {
                self.queries.push(q);
                Item::Query(self.queries.len() - 1)
            }
            None => Item::Other,
        };
        self.names.push((name, item));
        Some(())
    }

    /// The one item whose name `matches`, when exactly one does.
    fn find(&self, matches: impl Fn(Option<&str>) -> bool) -> Option<Item> {
        let mut found = self.names.iter().filter(|(n, _)| matches(n.as_deref()));
        match (found.next(), found.next()) {
            (Some((_, item)), None) => Some(*item),
            _ => None,
        }
    }

    /// Every item of the FROM in order, by the name it goes by where it has one, as a bare `*`
    /// shows their columns: `None` where a join merges its sides' columns, which a `*` shows first.
    fn all(&self) -> Option<Vec<(Option<String>, Item)>> {
        (!self.merged && !self.names.is_empty()).then(|| self.names.clone())
    }

    /// The statement of the one item of the FROM, when it has one item and that one has one.
    fn only(&self) -> Option<usize> {
        match self.find(|_| true) {
            Some(Item::Query(query)) => Some(query),
            _ => None,
        }
    }

    /// The statement of the item that goes by `name`, when one item does and it has one.
    fn named(&self, name: &str) -> Option<usize> {
        match self.find(|n| n == Some(name)) {
            Some(Item::Query(query)) => Some(query),
            _ => None,
        }
    }
}

/// The built-in of [`FROM_FUNCTIONS`] a call in FROM is, with the columns it shows: a plain call
/// of an unqualified name or one in `pg_catalog`, by a count of arguments it takes, none named.
fn from_function(call: &Node) -> Option<(&'static str, &'static [(Option<&'static str>, bool)])> {
    let Some(NodeEnum::FuncCall(f)) = call.node.as_ref() else { return None };
    if f.func_variadic || f.agg_star || f.agg_distinct || f.agg_within_group || f.over.is_some() || f.agg_filter.is_some() || !f.agg_order.is_empty() {
        return None;
    }
    if f.args.iter().any(|a| matches!(a.node, Some(NodeEnum::NamedArgExpr(_)))) {
        return None;
    }
    let name = builtin_name(&f.funcname)?;
    FROM_FUNCTIONS.iter().find(|(n, min, max, _)| *n == name && (*min..=*max).contains(&f.args.len())).map(|(n, _, _, shown)| (*n, *shown))
}

/// The columns `JSON_TABLE` defines, in order: its own ordinals never NULL where `top`, and every
/// other column nullable. `None` for a column the reader does not know.
fn json_table_columns(columns: &[Node], top: bool) -> Option<Vec<KnownColumn>> {
    let mut out = Vec::new();
    for column in columns {
        let Some(NodeEnum::JsonTableColumn(c)) = column.node.as_ref() else { return None };
        match protobuf::JsonTableColumnType::try_from(c.coltype).ok()? {
            protobuf::JsonTableColumnType::JtcForOrdinality => out.push(KnownColumn { name: c.name.clone(), nullable: !top }),
            protobuf::JsonTableColumnType::JtcNested => out.extend(json_table_columns(&c.columns, false)?),
            protobuf::JsonTableColumnType::JtcRegular | protobuf::JsonTableColumnType::JtcExists | protobuf::JsonTableColumnType::JtcFormatted => out.push(KnownColumn { name: c.name.clone(), nullable: true }),
            _ => return None,
        }
    }
    Some(out)
}

fn builtin_cast(t: &protobuf::TypeCast) -> Option<(&'static str, u32)> {
    let name = t.type_name.as_ref().and_then(scalar_name)?;
    POSTGRES_CASTS.iter().copied().find(|(n, _)| *n == name)
}

/// The first cast types a NULL literal. Each further conversion must resolve to a
/// built-in: a user's cast can turn NULL into a value, even for a built-in target.
fn null_through_casts(node: &Node, trust: &Trust) -> bool {
    let Some(NodeEnum::TypeCast(cast)) = node.node.as_ref() else { return is_null_constant(node) };
    let Some(arg) = cast.arg.as_deref() else { return false };
    let Some(NodeEnum::TypeCast(inner)) = arg.node.as_ref() else { return is_null_constant(arg) };
    let (Some((name, source)), Some((target, _))) = (builtin_cast(inner), builtin_cast(cast)) else { return false };
    // A domain with the source type's name can put a different cast in play.
    trust.resolves(Kind::Cast, name, &[Operand::Unknown]).is_some()
        && trust.resolves(Kind::Cast, target, &[Operand::Is(source)]).is_some()
        && null_through_casts(arg, trust)
}

/// The statement that reads a subquery's columns over the FROM items beside it, the query around it
/// and its WITH queries in scope, so that one reading those items can be described: [`Around::with`]
/// makes it, for a LATERAL set operation's arm or an `ARRAY(SELECT …)`.
#[derive(Debug, Clone, PartialEq)]
pub struct Around {
    /// `SELECT reylo_arm.* FROM …`, the items beside the subquery after the `FROM`.
    statement: String,
    /// Whether the statement has any FROM item yet.
    has_items: bool,
}

impl Around {
    fn of(version: i32, items: &[Node], with: Option<&protobuf::WithClause>) -> Option<Around> {
        let target = crate::stack::view("SELECT reylo_arm.*").ok()?;
        let Some(NodeEnum::SelectStmt(select)) = target.protobuf.stmts.first()?.stmt.as_deref()?.node.as_ref() else { return None };
        let select = SelectStmt { from_clause: items.to_vec(), ..(**select).clone() };
        Some(Around { statement: arm_text(version, &select, with)?, has_items: !items.is_empty() })
    }

    /// `SELECT * FROM …`, every column of the items beside the subquery.
    pub fn beside(&self) -> String {
        self.statement.replacen("SELECT reylo_arm.*", "SELECT *", 1)
    }

    /// Whether a FROM item stands beside the subquery, which a name in it may read.
    pub fn reads_beside(&self) -> bool {
        self.has_items
    }

    /// The statement over this subquery's text.
    pub fn with(&self, subquery: &str) -> String {
        format!("{} {} LATERAL ({subquery}) AS reylo_arm", self.statement, if self.has_items { "," } else { "FROM" })
    }
}

/// Per target of a SELECT that is a scalar subquery, `(SELECT …)` whole, that subquery as a
/// statement of its own, the statement's WITH clause in front of it, and what reads it over the
/// statement's FROM; [`places`] puts each in its column. `None` as for [`array_subqueries`].
pub fn scalar_subqueries(sql: &str) -> Option<Vec<Option<(String, String)>>> {
    kept("infer::scalar_subqueries", sql, || crate::stack::run(|| {
        let parsed = crate::stack::view(sql).ok()?;
        let version = parsed.protobuf.version;
        let Some(NodeEnum::SelectStmt(select)) = parsed.protobuf.stmts.first()?.stmt.as_deref()?.node.as_ref() else { return None };
        if set_kind(select).is_some() || !select.values_lists.is_empty() || select.group_clause.iter().any(|g| matches!(g.node, Some(NodeEnum::GroupingSet(_)))) {
            return None;
        }
        let around = std::cell::OnceCell::new();
        select
            .target_list
            .iter()
            .map(|target| {
                let Some(NodeEnum::ResTarget(target)) = target.node.as_ref() else { return None };
                match target.val.as_deref()?.node.as_ref()? {
                    _ if spreads(target.val.as_deref()?) => Some(None),
                    NodeEnum::SubLink(s) if s.sub_link_type == protobuf::SubLinkType::ExprSublink as i32 => {
                        let sub = s.subselect.as_deref().and_then(as_select);
                        let alone = sub.and_then(|sub| arm_text(version, sub, select.with_clause.as_ref()));
                        let text = sub.and_then(|sub| arm_text(version, sub, None));
                        let around = around.get_or_init(|| Around::of(version, &select.from_clause, select.with_clause.as_ref()));
                        Some(alone.zip(text).zip(around.as_ref()).map(|((alone, text), around)| (alone, around.with(&text))))
                    }
                    _ => Some(None),
                }
            })
            .collect()
    })).as_ref().clone()
}

/// Whether a subquery is compared with a value, `x IN (SELECT …)` or `x op ANY` or `ALL (SELECT …)`.
pub(crate) fn quantified(s: &protobuf::SubLink) -> bool {
    [protobuf::SubLinkType::AnySublink as i32, protobuf::SubLinkType::AllSublink as i32].contains(&s.sub_link_type)
}

/// Per target of a SELECT that is `x op ANY (SELECT …)` or `ALL (SELECT …)` whole, IN among them, the
/// comparison of `x` with each value of the subquery, as a statement over the statement's own FROM and
/// WHERE. The target ORs or ANDs those comparisons, and is true or false over none (`ExecScanSubPlan`),
/// so it is NULL in no row where not one of them is. [`places`] puts each in its column. `None` as for
/// [`array_subqueries`].
pub fn quantified_subqueries(sql: &str) -> Option<Vec<Option<String>>> {
    kept("infer::quantified_subqueries", sql, || crate::stack::run(|| {
        let parsed = crate::stack::view(sql).ok()?;
        let Some(NodeEnum::SelectStmt(select)) = parsed.protobuf.stmts.first()?.stmt.as_deref()?.node.as_ref() else { return None };
        if set_kind(select).is_some() || !select.values_lists.is_empty() || select.group_clause.iter().any(|g| matches!(g.node, Some(NodeEnum::GroupingSet(_)))) {
            return None;
        }
        let compared = |s: &protobuf::SubLink| -> Option<String> {
            const ARM: &str = "reylo_arm";
            let node = |node: NodeEnum| Node { node: Some(node) };
            let name = |name: String| node(NodeEnum::String(protobuf::String { sval: name }));
            let test = s.testexpr.as_deref()?;
            let fields = match test.node.as_ref()? {
                NodeEnum::RowExpr(row) => row.args.len(),
                _ => 1,
            };
            let names: Vec<String> = (0..fields).map(|i| format!("{ARM}_{i}")).collect();
            let mut read: Vec<Node> = names.iter().map(|column| node(NodeEnum::ColumnRef(protobuf::ColumnRef { fields: vec![name(ARM.into()), name(column.clone())], location: -1 }))).collect();
            let value = match test.node.as_ref()? {
                NodeEnum::RowExpr(row) => node(NodeEnum::RowExpr(Box::new(protobuf::RowExpr { args: read, ..(**row).clone() }))),
                _ => read.pop()?,
            };
            let comparison = protobuf::AExpr {
                kind: protobuf::AExprKind::AexprOp as i32,
                name: if s.oper_name.is_empty() { vec![name("=".into())] } else { s.oper_name.clone() },
                lexpr: Some(Box::new(test.clone())),
                rexpr: Some(Box::new(value)),
                location: -1,
                ..Default::default()
            };
            let arm = protobuf::RangeSubselect { lateral: true, subquery: s.subselect.clone(), alias: Some(protobuf::Alias { aliasname: ARM.into(), colnames: names.into_iter().map(name).collect() }) };
            let probe = SelectStmt {
                target_list: vec![node(NodeEnum::ResTarget(Box::new(protobuf::ResTarget { val: Some(Box::new(node(NodeEnum::AExpr(Box::new(comparison))))), ..Default::default() })))],
                from_clause: select.from_clause.iter().cloned().chain([node(NodeEnum::RangeSubselect(Box::new(arm)))]).collect(),
                where_clause: select.where_clause.clone(),
                ..Default::default()
            };
            arm_text(parsed.protobuf.version, &probe, select.with_clause.as_ref())
        };
        select
            .target_list
            .iter()
            .map(|target| {
                let Some(NodeEnum::ResTarget(target)) = target.node.as_ref() else { return None };
                match target.val.as_deref()?.node.as_ref()? {
                    _ if spreads(target.val.as_deref()?) => Some(None),
                    NodeEnum::SubLink(s) if quantified(s) => Some(compared(s)),
                    _ => Some(None),
                }
            })
            .collect()
    })).as_ref().clone()
}

/// Per target of a SELECT, what reads the subquery of one that is `ARRAY(SELECT …)` over the
/// statement's FROM, whose elements are that subquery's one column; [`places`] puts each in its
/// column. `None` for a set operation or a `VALUES`, and for a statement that groups by grouping
/// sets, which null the keys such a subquery may read, where a probe over the FROM never sees it.
pub fn array_subqueries(sql: &str) -> Option<Vec<Option<String>>> {
    kept("infer::array_subqueries", sql, || crate::stack::run(|| {
        let parsed = crate::stack::view(sql).ok()?;
        let version = parsed.protobuf.version;
        let Some(NodeEnum::SelectStmt(select)) = parsed.protobuf.stmts.first()?.stmt.as_deref()?.node.as_ref() else { return None };
        if set_kind(select).is_some() || !select.values_lists.is_empty() || select.group_clause.iter().any(|g| matches!(g.node, Some(NodeEnum::GroupingSet(_)))) {
            return None;
        }
        let around = std::cell::OnceCell::new();
        select
            .target_list
            .iter()
            .map(|target| {
                let Some(NodeEnum::ResTarget(target)) = target.node.as_ref() else { return None };
                match target.val.as_deref()?.node.as_ref()? {
                    _ if spreads(target.val.as_deref()?) => Some(None),
                    NodeEnum::SubLink(s) if s.sub_link_type == protobuf::SubLinkType::ArraySublink as i32 => {
                        let text = s.subselect.as_deref().and_then(as_select).and_then(|sub| arm_text(version, sub, None));
                        let around = around.get_or_init(|| Around::of(version, &select.from_clause, select.with_clause.as_ref()));
                        Some(text.zip(around.as_ref()).map(|(text, around)| around.with(&text)))
                    }
                    _ => Some(None),
                }
            })
            .collect()
    })).as_ref().clone()
}

/// Per target of the statement's select list, whether it is an array of distinct elements:
/// `array_agg(DISTINCT x)` of the built-in, which keeps one of each set of values `x`'s equality
/// finds equal, one NULL among them, bare or under `coalesce(…, '{}')` with no cast on the `'{}'`. A FILTER or an ORDER BY
/// keeps the elements distinct; [`places`] puts each in its column. `None` where the list is not one
/// the rules read: a set operation or a `VALUES` list.
pub fn distinct_arrays(sql: &str, trust: &Trust) -> Option<Vec<bool>> {
    fn distinct(node: &Node, trust: &Trust) -> bool {
        match node.node.as_ref() {
            Some(NodeEnum::FuncCall(f)) => {
                f.agg_distinct && f.args.len() == 1 && f.over.is_none() && !f.agg_star && !f.func_variadic && !f.agg_within_group && builtin_name(&f.funcname).as_deref() == Some("array_agg") && trust.builtin("array_agg")
            }
            // A bare `'{}'` takes the aggregate's type; a typed one is the type both take, and a cast
            // to it may make two elements one (`int8` to `float8`).
            Some(NodeEnum::CoalesceExpr(c)) => matches!(c.args.as_slice(), [first, rest @ ..] if !rest.is_empty() && distinct(first, trust) && rest.iter().all(|r| matches!(r.node.as_ref(), Some(NodeEnum::AConst(_))) && crate::jsonshape::is_empty_sql_array(r))),
            _ => false,
        }
    }
    let parsed = crate::stack::view(sql).ok()?;
    let NodeEnum::SelectStmt(select) = parsed.protobuf.stmts.first()?.stmt.as_deref()?.node.as_ref()? else { return None };
    if set_kind(select).is_some() || !select.values_lists.is_empty() {
        return None;
    }
    select
        .target_list
        .iter()
        .map(|target| {
            let Some(NodeEnum::ResTarget(target)) = target.node.as_ref() else { return None };
            let val = target.val.as_deref()?;
            Some(!spreads(val) && distinct(val, trust))
        })
        .collect()
}

/// Per target of the statement's select list or RETURNING list, the RFC 9562 version of each UUID
/// a target makes whole: 4 for `gen_random_uuid()` and `uuidv4()`, and 7 for `uuidv7()`, with or
/// without its shift, each where only the built-in can answer the call. A UUID a statement reads, or
/// one a default wrote, may be any; [`places`] puts each in its column. `None` where the list is not
/// one the rules read.
pub fn uuid_versions(sql: &str, trust: &Trust) -> Option<Vec<Option<u8>>> {
    let parsed = crate::stack::view(sql).ok()?;
    let targets = match parsed.protobuf.stmts.first()?.stmt.as_deref()?.node.as_ref()? {
        NodeEnum::SelectStmt(s) if set_kind(s).is_none() && s.values_lists.is_empty() => s.target_list.as_slice(),
        NodeEnum::InsertStmt(s) => crate::jsonshape::returning(&s.returning_clause),
        NodeEnum::UpdateStmt(s) => crate::jsonshape::returning(&s.returning_clause),
        NodeEnum::DeleteStmt(s) => crate::jsonshape::returning(&s.returning_clause),
        NodeEnum::MergeStmt(s) => crate::jsonshape::returning(&s.returning_clause),
        _ => return None,
    };
    targets
        .iter()
        .map(|target| {
            let Some(NodeEnum::ResTarget(target)) = target.node.as_ref() else { return None };
            Some(match target.val.as_deref()?.node.as_ref()? {
                // A `*` is any number of columns, none of them a UUID it makes.
                _ if spreads(target.val.as_deref()?) => None,
                NodeEnum::FuncCall(f) if !f.agg_star && !f.func_variadic && f.over.is_none() && f.agg_order.is_empty() && f.agg_filter.is_none() => {
                    let name = builtin_name(&f.funcname);
                    // A call of one argument over a row is that row's column of the name
                    // ([`Expr::NotRow`]), so `uuidv7(x)` is the function only where `x` is its
                    // `interval` shift for certain: a constant, a cast to `interval`, or a parameter
                    // the describe types so (`$1` of a row type is that row's column).
                    let shift = |arg: &Node| match arg.node.as_ref() {
                        Some(NodeEnum::AConst(_)) => true,
                        Some(NodeEnum::TypeCast(c)) => c.type_name.as_ref().and_then(scalar_name).as_deref() == Some("interval"),
                        Some(NodeEnum::ParamRef(p)) => trust.param(p.number) == Operand::Param(Some(oid::INTERVAL)),
                        _ => false,
                    };
                    let version = match (name.as_deref(), f.args.as_slice()) {
                        (Some("gen_random_uuid" | "uuidv4"), []) => Some(4),
                        (Some("uuidv7"), []) => Some(7),
                        (Some("uuidv7"), [arg]) if shift(arg) => Some(7),
                        _ => None,
                    };
                    version.filter(|_| name.as_deref().is_some_and(|n| trust.builtin(n)))
                }
                _ => None,
            })
        })
        .collect()
}

/// The columns of a LATERAL subquery's select list as the rules read them without a probe, which a
/// subquery that reads the items before it cannot have: each target's name, as the server gives
/// it, and whether it is non-null whatever the columns it reads hold (`count(*)`, a literal, a
/// column its WHERE tests). `None` where the select list is not one the rules read.
pub fn lateral_columns(sql: &str, trust: &Trust) -> Option<Vec<(String, bool)>> {
    let parsed = crate::stack::view(sql).ok()?;
    let Some(NodeEnum::SelectStmt(select)) = parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|n| n.node.as_ref()) else { return None };
    let names: Vec<String> = select
        .target_list
        .iter()
        .map(|t| match t.node.as_ref() {
            Some(NodeEnum::ResTarget(rt)) => crate::jsonshape::certain_name(rt),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let plan = plan(sql, Dialect::Postgres, trust, &Columns::default());
    if plan.star || plan.set_op.is_some() || plan.head.len() != names.len() {
        return None;
    }
    Some(names.into_iter().zip(&plan.head).map(|(name, claim)| (name, claim.as_ref().is_some_and(|c| resolve(c, None).non_null))).collect())
}

/// The name a function item with no alias goes by, as the server picks it: the name of the first
/// function it calls, or the keyword of `CURRENT_DATE` and its kin. Any other expression has none
/// the proof reads.
pub(crate) fn function_item_name(f: &protobuf::RangeFunction) -> Option<String> {
    let Some(NodeEnum::List(first)) = f.functions.first()?.node.as_ref() else { return None };
    match first.items.first()?.node.as_ref()? {
        NodeEnum::FuncCall(c) => last_string(&c.funcname),
        NodeEnum::SqlvalueFunction(v) => sql_value_function_name(v).map(String::from),
        _ => None,
    }
}

/// The name of `current_date`, `current_user` and the other functions SQL spells as keywords, as
/// a FROM item and a result column take it.
pub(crate) fn sql_value_function_name(v: &protobuf::SqlValueFunction) -> Option<&'static str> {
    use protobuf::SqlValueFunctionOp as Op;
    Some(match Op::try_from(v.op).ok()? {
        Op::SvfopCurrentDate => "current_date",
        Op::SvfopCurrentTime | Op::SvfopCurrentTimeN => "current_time",
        Op::SvfopCurrentTimestamp | Op::SvfopCurrentTimestampN => "current_timestamp",
        Op::SvfopLocaltime | Op::SvfopLocaltimeN => "localtime",
        Op::SvfopLocaltimestamp | Op::SvfopLocaltimestampN => "localtimestamp",
        Op::SvfopCurrentRole => "current_role",
        Op::SvfopCurrentUser => "current_user",
        Op::SvfopUser => "user",
        Op::SvfopSessionUser => "session_user",
        Op::SvfopCurrentCatalog => "current_catalog",
        Op::SvfopCurrentSchema => "current_schema",
        Op::SqlvalueFunctionOpUndefined => return None,
    })
}

/// Whether an expression reads a column anywhere in it.
fn reads_a_column(node: &Node) -> bool {
    fn walk(v: &serde_json::Value) -> bool {
        match v {
            serde_json::Value::Object(map) => map.contains_key("ColumnRef") || map.values().any(walk),
            serde_json::Value::Array(items) => items.iter().any(walk),
            _ => false,
        }
    }
    serde_json::to_value(node).is_ok_and(|v| walk(&v))
}

/// `SELECT <value> FROM <from>` as a statement of its own, the statement's `WITH` in front of it.
fn value_text(version: i32, value: &Node, from: &[Node], with: Option<&protobuf::WithClause>) -> Option<String> {
    let target = Node { node: Some(NodeEnum::ResTarget(Box::new(protobuf::ResTarget { name: "value".into(), indirection: Vec::new(), val: Some(Box::new(value.clone())), location: -1 }))) };
    let select = SelectStmt {
        target_list: vec![target],
        from_clause: from.to_vec(),
        with_clause: with.cloned(),
        op: protobuf::SetOperation::SetopNone as i32,
        limit_option: protobuf::LimitOption::Default as i32,
        ..Default::default()
    };
    let result = ParseResult {
        version,
        stmts: vec![RawStmt {
            stmt: Some(Box::new(Node { node: Some(NodeEnum::SelectStmt(Box::new(select))) })),
            stmt_location: 0,
            stmt_len: 0,
        }],
    };
    crate::stack::deparse(&result).ok()
}

/// What a SELECT says about a plain column reference in its own target list.
struct Scope {
    /// The plain tables of the FROM by the name each goes by; empty when an outer join sits
    /// anywhere in it, since a nulled table's whole row is NULL.
    tables: HashMap<String, String>,
    /// The FROM, with the columns each item shows for certain ([`Level::has_column`]).
    level: Level,
    /// The column names a USING join merges, and whether a NATURAL join merges any.
    using: Vec<String>,
    natural: bool,
    /// Whether a merged column may be a side's converted through an implicit cast of a user's by
    /// a function ([`Conversion`]): the two sides' types may differ, and the merged column is
    /// then of their common type.
    converts: bool,
    /// The columns the WHERE tests strictly at its top level, as written.
    strict: Vec<Narrowing>,
}

impl Scope {
    fn of(s: &SelectStmt, reader: &mut Reader) -> Scope {
        Scope::over(&s.from_clause, s.where_clause.as_deref(), true, reader)
    }

    /// The scope of a FROM and the WHERE that filters it: a SELECT's, or the relations a write
    /// reads, its target first, and its WHERE.
    fn over(from: &[Node], filter: Option<&Node>, quals_narrow: bool, reader: &mut Reader) -> Scope {
        let mut tables = HashMap::new();
        let mut outer_join = false;
        let (mut using, mut natural) = (Vec::new(), false);
        for item in from {
            from_names(item, &mut tables, &mut outer_join, &mut using, &mut natural);
        }
        let level = Level::of(from, &reader.withs, reader.columns);
        if outer_join {
            tables.clear();
        }
        let mut strict = filter.map(|w| reader.narrowings(w, false)).unwrap_or_default();
        // The top-level tests every row the result keeps passed, for the CHECKs they settle.
        let mut tests: Vec<&Node> = filter.map(crate::cardinality::conjuncts_of).unwrap_or_default();
        // A row the result keeps passed the ON of every inner join no outer join can null, so what
        // that ON is strict in holds of it as a WHERE's would.
        let mut quals = Vec::new();
        for item in from {
            inner_quals(item, &mut quals);
        }
        for (join, qual) in quals.into_iter().filter(|_| quals_narrow) {
            // An ON sees only its two sides. A bare name there may be a whole row, yet
            // refer to a sibling's column in the SELECT. Carry only tests bound locally.
            if from.len() != 1 || !std::ptr::eq(join, &from[0]) {
                let joined = Level::of(std::slice::from_ref(join), &reader.withs, reader.columns);
                for test in crate::cardinality::conjuncts_of(qual).into_iter().filter(|test| joined.local_reads(test)) {
                    strict.extend(reader.narrowings(test, false));
                    tests.push(test);
                }
            } else {
                strict.extend(reader.narrowings(qual, false));
                tests.extend(crate::cardinality::conjuncts_of(qual));
            }
        }
        // What a table's CHECKs hold to a value in the rows those tests keep ([`crate::implied`]), where
        // the WHERE is the one every row passed.
        if quals_narrow {
            let holds: Vec<&[String]> = strict.iter().filter(|n| n.expr.is_none() && n.checks.is_empty()).map(|n| n.column.as_slice()).collect();
            let found = crate::implied::columns(&level, reader.columns, reader.trust, &tests, &holds, outer_join);
            strict.extend(found.into_iter().map(|column| Narrowing { column: column.to_vec(), expr: None, checks: Vec::new() }));
        }
        let converts = conversion_casts(reader.trust).is_some();
        Scope { tables, level, using, natural, converts, strict }
    }

    /// The claim for a target that is a bare column reference, if the SELECT proves one.
    fn column(&self, c: &protobuf::ColumnRef, node: &Node, reader: &mut Reader) -> Option<Expr> {
        let fields: Vec<String> = c.fields.iter().map(|f| match f.node.as_ref() {
            Some(NodeEnum::String(s)) => Some(s.sval.clone()),
            _ => None,
        }).collect::<Option<_>>()?;
        let when: Vec<Vec<Check>> = self.strict.iter().filter(|tested| self.same_column(&tested.column, &fields)).map(|tested| tested.checks.clone()).collect();
        if when.iter().any(Vec::is_empty) {
            return Some(Expr::NonNull(None));
        }
        let row = (|| {
            let [name] = fields.as_slice() else { return None };
            let relation = self.tables.get(name)?;
            let leaves = reader.leaves.as_mut()?;
            leaves.push(node.clone());
            Some(Expr::Row(leaves.len() - 1, relation.clone()))
        })();
        if when.is_empty() {
            return row;
        }
        // Narrowed by calls a user's overload may be the one of: where they resolve otherwise.
        Some(Expr::Trusted(Box::new(Trusted { when, then: Expr::NonNull(None), otherwise: row.unwrap_or(Expr::Unknown) })))
    }

    /// Whether a column the WHERE tests, `tested`, is the column `read`: the same text, or one of
    /// them bare and the other qualified by a FROM item of this SELECT that has a column of the
    /// name for certain, since where it has none the qualified one is the call of a function of its
    /// row ([`Level::has_column`]). A bare name that resolves at all resolves to exactly one FROM
    /// item's column, so that is the one, except a name a USING or NATURAL join merges: the merged
    /// column is the left side's under a LEFT JOIN and `coalesce` of both under a FULL one, so a
    /// test of it proves nothing of a side's own. A test of a side's column does prove the merged
    /// one, which is NULL only where both sides are, unless the merged column may be that side's
    /// converted through a user's cast function.
    fn same_column(&self, tested: &[String], read: &[String]) -> bool {
        if tested == read {
            return true;
        }
        let (bare, qualified) = match (tested.len(), read.len()) {
            (1, 2) if self.natural || self.using.contains(&tested[0]) => return false,
            (2, 1) if self.converts && (self.natural || self.using.contains(&read[0])) => return false,
            (1, 2) => (tested, read),
            (2, 1) => (read, tested),
            _ => return false,
        };
        bare[0] == qualified[1] && self.level.has_column(&qualified[0], &qualified[1])
    }
}

/// The ON clauses of the inner joins of a FROM item that no outer join nulls a side of: those of
/// the item itself and of the preserved side of each outer join in it. A row of an inner join
/// passed its ON; a nulled side's row did not have to, since an outer join adds one of NULLs.
/// None under an alias on a join, which hides the names those ON clauses read: outside it, the
/// same spelling names the alias's own column, or another item.
fn inner_quals<'n>(item: &'n Node, out: &mut Vec<(&'n Node, &'n Node)>) {
    let Some(NodeEnum::JoinExpr(j)) = item.node.as_ref() else { return };
    if j.alias.is_some() {
        return;
    }
    let (left, right) = (j.larg.as_deref(), j.rarg.as_deref());
    let sides = match protobuf::JoinType::try_from(j.jointype) {
        Ok(protobuf::JoinType::JoinInner) => {
            out.extend(j.quals.as_deref().map(|qual| (item, qual)));
            [left, right]
        }
        Ok(protobuf::JoinType::JoinLeft) => [left, None],
        Ok(protobuf::JoinType::JoinRight) => [None, right],
        _ => [None, None],
    };
    for side in sides.into_iter().flatten() {
        inner_quals(side, out);
    }
}

/// The names a FROM item's relations go by, through its joins, and the columns its joins merge.
/// An alias on a join hides the names under it.
fn from_names(item: &Node, tables: &mut HashMap<String, String>, outer_join: &mut bool, using: &mut Vec<String>, natural: &mut bool) {
    match item.node.as_ref() {
        Some(NodeEnum::RangeVar(rv)) => {
            let name = rv.alias.as_ref().map(|a| a.aliasname.clone()).unwrap_or_else(|| rv.relname.clone());
            tables.insert(name, rv.relname.clone());
        }
        Some(NodeEnum::JoinExpr(j)) if j.alias.is_none() => {
            if j.jointype != protobuf::JoinType::JoinInner as i32 {
                *outer_join = true;
            }
            *natural |= j.is_natural;
            using.extend(j.using_clause.iter().filter_map(|n| match n.node.as_ref() {
                Some(NodeEnum::String(s)) => Some(s.sval.clone()),
                _ => None,
            }));
            for side in [j.larg.as_deref(), j.rarg.as_deref()].into_iter().flatten() {
                from_names(side, tables, outer_join, using, natural);
            }
        }
        _ => {}
    }
}

/// Whether a FROM joins with an outer join anywhere outside its subqueries.
fn joins_outer(from: &[Node]) -> bool {
    from.iter().any(|item| matches!(item.node.as_ref(), Some(NodeEnum::JoinExpr(j)) if j.jointype != protobuf::JoinType::JoinInner as i32 || [&j.larg, &j.rarg].into_iter().flatten().any(|side| joins_outer(std::slice::from_ref(side)))))
}

impl Reader<'_> {
    fn repeatable_column(&self, fields: &[String]) -> bool {
        let level = self.scope.as_ref().and_then(|s| s.last());
        self.trust.immutable.as_ref().is_none_or(|i| !column_call(fields, i.field_calls.as_deref(), level))
    }

    /// The column references a test is strict in at its top level ([`strict_in`]), where every
    /// cast it rests on keeps its argument's nullability, and every operator and function it rests
    /// on is the built-in one, or else resolves to it for its operands' types: each such call is
    /// a check of the [`Narrowing`]. A row the test passes has that column not NULL. And the
    /// other expressions it is strict in ([`strict_all`]) that are one value wherever the row
    /// computes them. With `group`, the test is a HAVING's: a column there is the group's key,
    /// which a row of the group may hold another writing of, so only an expression whose columns
    /// all stand inside aggregates narrows ([`Immutable::holds`]).
    fn narrowings(&mut self, node: &Node, group: bool) -> Vec<Narrowing> {
        let mut out: Vec<Narrowing> = Vec::new();
        for strict in strict_all(node) {
            if self.trust.null_equals && strict.calls.iter().any(StrictCall::null_equality) {
                continue;
            }
            // Another expression than a column, where it is one value wherever the row computes
            // it and the claim rests on built-ins alone.
            if let Some(expr) = &strict.expr {
                let one_value = self.trust.immutable.as_ref().is_some_and(|immutable| immutable.holds_in(expr, group, self.scope.as_ref().and_then(|s| s.last())));
                if one_value && !strict.calls.iter().any(|c| self.trust.call_checked(c)) {
                    out.push(Narrowing { column: Vec::new(), expr: Some(written(expr)), checks: Vec::new() });
                }
                continue;
            }
            if group || out.iter().any(|n| n.column == strict.column && n.checks.is_empty()) {
                continue;
            }
            if !self.repeatable_column(&strict.column) {
                continue;
            }
            let mut checks = Vec::new();
            if strict.calls.iter().any(|c| self.trust.call_checked(c)) && (self.dialect != Dialect::Postgres || self.trust.overloads.is_none()) {
                continue;
            }
            for call in &strict.calls {
                if !self.trust.call_checked(call) {
                    continue;
                }
                let args = call.args.iter().map(|a| self.operand(a)).collect();
                checks.extend(self.trust.check(call.kind, &call.name, args));
            }
            if checks.is_empty() {
                out.retain(|n| n.column != strict.column);
            }
            out.push(Narrowing { column: strict.column, expr: None, checks });
        }
        out
    }

    /// [`untested`] of a SELECT where the reader stands, as JSON `json` where the caller has that.
    fn untested(&self, s: &SelectStmt, json: Option<&serde_json::Value>) -> bool {
        untested(s, json, self.trust, self.scope.as_ref().and_then(|scope| scope.last()))
    }

    /// Whether a call is an aggregate of the SELECT the reader stands in: its syntax or the
    /// catalog says it aggregates, and it may read this SELECT's FROM ([`Level::may_read`]). One
    /// that reads only columns of a query around it is that query's.
    fn own_aggregate(&self, f: &protobuf::FuncCall) -> bool {
        if f.over.is_some() {
            return false;
        }
        self.scope.as_ref().and_then(|scope| scope.last()).is_some_and(|level| serde_json::to_value(f).is_ok_and(|call| surely_aggregate(&call, self.trust) && level.may_read(&call)))
    }

    /// A cast's operand the rules name no type for, read as of the type the leaf probe describes
    /// for it, which the probe then selects whole ([`Expr::TypedAs`]): the server's own type of
    /// that expression over the statement's FROM. A cast of a value to a number or a boolean asks
    /// it, since a JSON null cast so is NULL and any other value of a type the rules know is not
    /// (`coalesce(current_setting('x.y', true), 'off')::boolean`). Where the reader keeps no
    /// leaves, as inside a subquery, or the operand is a column, which is a leaf already, it stays
    /// as it is; and where it reads a parameter, which the probe writes as a NULL of no type, so
    /// that the operand may take another type there (`coalesce($1, 'null')` is text, where the
    /// statement reads `$1` as jsonb).
    fn typed_operand(&mut self, arg: &Node, operand: Expr) -> Expr {
        let reads_parameter = || serde_json::to_string(arg).map_or(true, |text| text.contains("\"ParamRef\""));
        if matches!(operand, Expr::Leaf(_)) || resolve(&operand, None).type_oid.is_some() || reads_parameter() {
            return operand;
        }
        let Some(leaves) = self.leaves.as_mut() else { return operand };
        leaves.push(windows_inline(arg, self.windows).unwrap_or_else(|| arg.clone()));
        self.sources.push(arg.clone());
        let at = leaves.len() - 1;
        self.operands.push(at);
        Expr::TypedAs(Box::new(operand), at)
    }

    /// An operand of a check that stands apart from any call the reader builds: what the SQL says
    /// of its type, or the expression read.
    fn operand(&mut self, node: &Node) -> Arg {
        match self.fixed(node) {
            Some(fixed) => Arg::Fixed(fixed),
            None => Arg::Of(self.read(node)),
        }
    }

    /// An operand's type as the server reads it, where the SQL alone says it: a string literal is
    /// untyped, a NULL is anything a probe wrote in place of a parameter, a parameter is untyped on
    /// its first read and typed after, and a number or a boolean is typed as `make_const` types it.
    fn fixed(&self, node: &Node) -> Option<Operand> {
        fixed_operand(node, self.trust)
    }

    /// A call of the shadowed `name` over `nodes` read as `args`: the claim, where the arguments'
    /// types resolve it to the built-in.
    /// The type of `coalesce`, `greatest` and `least`: Postgres's common type of their operands
    /// ([`Ty::Common`]), unless a user's implicit cast between built-in types may change which
    /// one the server picks, where only operands that agree name one ([`Ty::Shared`]).
    fn common(&self) -> Ty {
        let user_casts = self.trust.overloads.as_ref().is_some_and(|o| o.0.casts_built_in_implicitly());
        if self.dialect == Dialect::Postgres && !user_casts { Ty::Common } else { Ty::Shared }
    }

    /// How Postgres converts the values `nodes` give to their common type ([`Conversion`]), each in
    /// the role `role` gives it but an untyped literal: `None` where no implicit cast of a user's
    /// by a function can take part, as in a database that has none.
    fn conversion(&self, nodes: &[&Node], role: impl Fn(usize) -> Role) -> Option<Box<Conversion>> {
        if self.dialect != Dialect::Postgres {
            return None;
        }
        let casts = conversion_casts(self.trust)?;
        let untyped = |node: &Node| is_untyped_null(node) || self.fixed(node) == Some(Operand::Unknown);
        let roles = nodes.iter().enumerate().map(|(at, node)| if untyped(node) { Role::Apart } else { role(at) }).collect();
        let fixed = nodes.iter().map(|node| match self.fixed(node) {
            Some(Operand::Param(ty)) => ty,
            _ => None,
        }).collect();
        Some(Box::new(Conversion { roles, fixed, casts }))
    }

    /// `values`, an [`Expr::Any`], an [`Expr::Every`] or an [`Expr::Call`] over what `nodes` give,
    /// which Postgres converts to their common type first ([`Expr::Converted`]).
    fn converted(&self, values: Expr, nodes: &[&Node], role: impl Fn(usize) -> Role) -> Expr {
        match self.conversion(nodes, role) {
            Some(conversion) if matches!(values, Expr::Any(..) | Expr::Every(..) | Expr::Call(_)) => Expr::Converted(Box::new(Converted { values, conversion: *conversion })),
            _ => values,
        }
    }

    /// A cast of one value on Postgres to the type written `name`, which converts it to `to`: `name`
    /// itself, or the ultimate base type where it is a domain.
    fn value_cast(&mut self, name: &str, to: &str, arg: &Node, operand: Expr) -> Expr {
        let operand = if POSTGRES_JSONB_NULL_CASTS.contains(&to) && !self.trust.jsonb_casts_raise { Expr::NotJsonb(Box::new(self.typed_operand(arg, operand))) } else { operand };
        let operand = if ["time", "timetz"].contains(&to) && !finite_time(arg, self.trust) { Expr::Guarded(Box::new(operand), TIME_CAST_SOURCES) } else { operand };
        if self.trust.cast(to) {
            return Expr::Every(vec![operand], self.cast_type(name));
        }
        // A domain the catalog resolved is decided by the type its cast converts to. Where that type
        // is not one a cast may target, the cast proves nothing.
        if self.trust.coercions.contains_key(name) {
            return Expr::Unknown;
        }
        // A type a user's cast function targets: the cast is a built-in one where the operand's type
        // is none of that function's sources.
        self.shadowed_call(Kind::Cast, to, &[arg], vec![operand], Claim::Every(None, Ty::Opaque))
    }

    /// A value taken as a boolean, by a NOT, an AND or an OR: a value of another type is cast to one, by
    /// a function of a user's, which may answer NULL for it (`coerce_to_boolean`).
    fn truth(&mut self, node: &Node) -> Expr {
        let read = self.read(node);
        if self.dialect != Dialect::Postgres || self.trust.cast("bool") {
            return read;
        }
        self.value_cast("bool", "bool", node, read)
    }

    /// An `ARRAY[…]` cast to an array of `to`, each of its `items` as a cast of its own is. One that
    /// may be an array itself, which the server casts whole, proves nothing of its elements.
    fn cast_elements(&mut self, array: &protobuf::AArrayExpr, items: Vec<Expr>, to: &str) -> Expr {
        let items = array.elements.iter().zip(items).map(|(e, item)| match (e.node.as_ref(), item) {
            (Some(NodeEnum::AArrayExpr(a)), Expr::Array { items, .. }) => self.cast_elements(a, items, to),
            (_, item) => {
                let scalar = match fixed_operand(e, self.trust) {
                    Some(Operand::Param(ty)) => ty.is_some_and(|t| POSTGRES_SCALARS.contains(&t)),
                    fixed => fixed.is_some(),
                };
                let item = if scalar { item } else { Expr::Guarded(Box::new(item), POSTGRES_SCALARS) };
                self.value_cast(to, to, e, item)
            }
        });
        Expr::Array { non_null: true, items: items.collect(), converted: None }
    }

    fn shadowed_call(&self, kind: Kind, name: &str, nodes: &[&Node], args: Vec<Expr>, claim: Claim) -> Expr {
        let operands = nodes.iter().enumerate().map(|(i, n)| self.fixed(n).map_or(Arg::At(i), Arg::Fixed)).collect();
        match self.trust.check(kind, name, operands) {
            Some(check) => Expr::Call(Box::new(Call { checks: vec![check], args, claim })),
            None => Expr::Unknown,
        }
    }

    /// What is a boolean of the comparisons `pairs` names, each of two of `nodes` by their places, of an
    /// operator a user also defined: non-null where every one of `args`, what the nodes give, is.
    fn shadowed_comparisons(&self, pairs: impl Iterator<Item = (&'static str, usize, usize)>, nodes: &[&Node], args: Vec<Expr>) -> Expr {
        let operand = |at: usize| self.fixed(nodes[at]).map_or(Arg::At(at), Arg::Fixed);
        match pairs.map(|(op, l, r)| self.trust.check(Kind::Infix, op, vec![operand(l), operand(r)])).collect() {
            Some(checks) => Expr::Call(Box::new(Call { checks, args, claim: Claim::Every(None, Ty::Is(oid::BOOL)) })),
            None => Expr::Unknown,
        }
    }
}

/// An operand's type as the server reads it, where the SQL alone says it ([`Reader::fixed`]).
pub(crate) fn fixed_operand(node: &Node, trust: &Trust) -> Option<Operand> {
    match node.node.as_ref()? {
        _ if is_untyped_null(node) => Some(Operand::Opaque),
        NodeEnum::AConst(c) => Some(match c.val.as_ref() {
            Some(protobuf::a_const::Val::Sval(_)) => Operand::Unknown,
            Some(protobuf::a_const::Val::Ival(_)) => Operand::Is(oid::INT4),
            Some(protobuf::a_const::Val::Fval(f)) => postgres_number(&f.fval).map_or(Operand::Opaque, Operand::Is),
            Some(protobuf::a_const::Val::Boolval(_)) => Operand::Is(oid::BOOL),
            Some(protobuf::a_const::Val::Bsval(_)) => Operand::Is(BIT),
            None => Operand::Opaque,
        }),
        NodeEnum::ParamRef(p) => Some(trust.param(p.number)),
        _ => None,
    }
}

/// Whether the operand of a cast to `time` or `timetz` is no infinite timestamp for certain: a
/// literal, which is read as the time itself; a parameter of a type [`TIME_CAST_SOURCES`] names; and
/// the clock, which is never infinite (`now()::time`, `current_timestamp::time`).
fn finite_time(node: &Node, trust: &Trust) -> bool {
    match fixed_operand(node, trust) {
        Some(Operand::Unknown | Operand::Opaque) => return true,
        Some(Operand::Param(ty)) => return ty.is_some_and(|t| TIME_CAST_SOURCES.contains(&t)),
        Some(Operand::Is(t)) => return TIME_CAST_SOURCES.contains(&t),
        None => {}
    }
    finite_clock(node, trust)
}

/// The operand of a cast to an array of `time` or `timetz` with each element of an `ARRAY[…]` read
/// as the operand of a cast of its own is, since the server casts each one to the target itself;
/// the operand as it was where it is no such constructor.
fn finite_elements(node: &Node, operand: Expr, trust: &Trust) -> Result<Expr, Expr> {
    match (node.node.as_ref(), operand) {
        // Beside a nested `ARRAY[…]` any other element is an array too, a string literal spelling one
        // that may hold a NULL (`ARRAY[ARRAY[time '12:00'], '{NULL}']`).
        (Some(NodeEnum::AArrayExpr(a)), operand @ Expr::Array { .. })
            if a.elements.iter().any(|e| matches!(e.node, Some(NodeEnum::AArrayExpr(_)))) && !a.elements.iter().all(|e| matches!(e.node, Some(NodeEnum::AArrayExpr(_)))) => Err(operand),
        (Some(NodeEnum::AArrayExpr(a)), Expr::Array { non_null, items, converted }) if a.elements.len() == items.len() => {
            let items = a.elements.iter().zip(items).map(|(element, item)| match finite_elements(element, item, trust) {
                Ok(nested) => nested,
                Err(item) if finite_time(element, trust) => item,
                Err(item) => Expr::Guarded(Box::new(item), TIME_CAST_SOURCES),
            });
            Ok(Expr::Array { non_null, items: items.collect(), converted })
        }
        (_, operand) => Err(operand),
    }
}

/// Whether an expression is the clock, or the clock moved to a zone or truncated, none of which is
/// infinite: `now()`, `now() AT TIME ZONE z`, `date_trunc('hour', now())`. A literal inside one is
/// no clock, since it may spell an infinity.
fn finite_clock(node: &Node, trust: &Trust) -> bool {
    match node.node.as_ref() {
        Some(NodeEnum::SqlvalueFunction(_)) => true,
        Some(NodeEnum::FuncCall(f)) => builtin_name(&f.funcname).is_some_and(|n| match n.as_str() {
            "now" | "clock_timestamp" | "statement_timestamp" | "transaction_timestamp" => f.args.is_empty() && trust.builtin(&n),
            "timezone" | "date_trunc" => trust.builtin(&n) && f.args.get(1).is_some_and(|a| finite_clock(a, trust)),
            _ => false,
        }),
        _ => false,
    }
}

/// `bit`, the type of a bit-string literal.
pub(crate) const BIT: u32 = 1560;

/// The type Postgres gives a numeric literal the parse keeps as text (`make_const`): `int4` where
/// it fits, `int8`, and `numeric` for a fraction, an exponent or an integer past `int8`. A
/// literal written otherwise (hexadecimal, with underscores) the build does not type.
pub(crate) fn postgres_number(text: &str) -> Option<u32> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        return Some(match text.parse::<i64>() {
            Ok(n) if i32::try_from(n).is_ok() => oid::INT4,
            Ok(_) => oid::INT8,
            Err(_) => oid::NUMERIC,
        });
    }
    let (mantissa, exponent) = match digits.split_once(['e', 'E']) {
        Some((m, e)) => (m, Some(e.strip_prefix(['+', '-']).unwrap_or(e))),
        None => (digits, None),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits_only = |t: &str| t.bytes().all(|b| b.is_ascii_digit());
    let valid = !(whole.is_empty() && fraction.is_empty()) && digits_only(whole) && digits_only(fraction) && exponent.is_none_or(|e| !e.is_empty() && digits_only(e));
    valid.then_some(oid::NUMERIC)
}

/// A column a predicate cannot pass with NULL in it, or another expression where `expr` holds it
/// (`column` then empty), and the built-in operators, functions and casts that claim rests on,
/// each with its operands: a user's of one of those names may hold for NULL, so a caller drops the
/// claim where a call may resolve to one ([`Trust::call_checked`]).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Strict {
    pub column: Vec<String>,
    pub expr: Option<Node>,
    pub calls: Vec<StrictCall>,
}

/// One call a [`Strict`] claim rests on: a cast by its target type's name.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StrictCall {
    pub kind: Kind,
    pub name: String,
    pub args: Vec<Node>,
}

impl Strict {
    fn calling(mut self, kind: Kind, name: &str, args: Vec<Node>) -> Strict {
        self.calls.push(StrictCall { kind, name: name.to_string(), args });
        self
    }

    /// Whether two claims are of one column, or of one expression as written.
    fn same(&self, other: &Strict) -> bool {
        self.column == other.column
            && match (&self.expr, &other.expr) {
                (None, None) => true,
                (Some(a), Some(b)) => written(a) == written(b),
                _ => false,
            }
    }
}

/// An expression as written, without where it is written: two writings of it compare equal.
fn written(node: &Node) -> serde_json::Value {
    canonical(&serde_json::to_value(node).unwrap_or_default())
}

impl StrictCall {
    /// Whether the call is `=` with a bare NULL on a side ([`compares_with_null`]).
    pub(crate) fn null_equality(&self) -> bool {
        self.kind == Kind::Infix && self.name == "=" && self.args.iter().any(is_null_constant)
    }
}

/// Whether a node is a NULL constant as written, with no cast: what `transform_null_equals` reads
/// beside `=`.
pub(crate) fn is_null_constant(node: &Node) -> bool {
    matches!(node.node.as_ref(), Some(NodeEnum::AConst(c)) if c.isnull)
}

/// Whether a node is a NULL of no type: one as written, or what a probe writes for a placeholder
/// ([`crate::jsonshape::without_placeholders`]).
pub(crate) fn is_untyped_null(node: &Node) -> bool {
    is_null_constant(node) || matches!(node.node.as_ref(), Some(NodeEnum::TypeCast(t)) if t.arg.as_deref().is_some_and(is_null_constant) && t.type_name.as_ref().and_then(scalar_name).as_deref() == Some("unknown"))
}

/// Whether a statement compares a value with a bare NULL by `=` anywhere (`x = NULL`, `NULL = x`).
/// Under the setting `transform_null_equals`, which a database or a role may set, Postgres reads
/// such a comparison as `x IS NULL`, true of the rows where `x` is NULL; without it the comparison
/// is never true. Either way it pins no key and narrows no column, though a probe writes `x = NULL`
/// for `x = $1`, which does: in a statement that holds one, no `= NULL` is read as either.
pub fn compares_with_null(sql: &str) -> bool {
    *kept("infer::compares_with_null", sql, || compares_with_null_here(sql))
}

fn compares_with_null_here(sql: &str) -> bool {
    fn walk(v: &serde_json::Value) -> bool {
        match v {
            serde_json::Value::Object(map) => {
                let found = map.get("AExpr").is_some_and(|e| {
                    let op = e.get("kind").and_then(serde_json::Value::as_i64) == Some(protobuf::AExprKind::AexprOp as i64);
                    let equals = e.get("name").and_then(serde_json::Value::as_array).is_some_and(|n| n.len() == 1 && n[0].pointer("/node/String/sval").and_then(serde_json::Value::as_str) == Some("="));
                    let null = |side: &str| e.get(side).and_then(|s| s.pointer("/node/AConst/isnull")).and_then(serde_json::Value::as_bool) == Some(true);
                    op && equals && (null("lexpr") || null("rexpr"))
                });
                found || map.values().any(walk)
            }
            serde_json::Value::Array(items) => items.iter().any(walk),
            _ => false,
        }
    }
    let Ok(parsed) = crate::stack::view(sql) else { return true };
    parsed.json().is_ok_and(walk)
}

/// The columns a predicate at the top level of a WHERE, or of an inner join's ON clause, is strict
/// in: a row with NULL in one of them does not pass. Under AND, either side's; under OR, the ones
/// every arm is strict in (`nickname like 'a%' or nickname like 'b%'`); `IS NOT NULL`; NOT over a
/// test strict in it, or over `IS NULL`; a comparison, `IN`, `BETWEEN`, `LIKE`, `ILIKE` or
/// `SIMILAR TO`, in the columns its operands answer NULL for ([`nulls_with`]), which reach
/// through strict functions and operators (`lower(nickname) = $1`); `x op ANY (array)` and
/// `x op ANY (subquery)` (`x IN (subquery)`) of a strict operator, in the columns `x` answers NULL for, each field's
/// for a row, since a NULL compared with each element is NULL and with none is false, where
/// `ALL` and `NOT IN` are true over no element; a bare boolean expression.
/// The planner's `find_nonnullable_vars` reads the same shapes.
pub(crate) fn strict_in(node: &Node) -> Vec<Strict> {
    strict_all(node).into_iter().filter(|s| s.expr.is_none()).collect()
}

/// What a predicate is strict in, as [`strict_in`] reads it: its columns, and the expressions on
/// the way to them ([`answering`]), each of which is NULL where the predicate rejects the row.
pub(crate) fn strict_all(node: &Node) -> Vec<Strict> {
    // Each claim rests on these calls of the infix operator `name` too.
    let called = |found: Vec<Strict>, name: &str, pairs: &[(&Node, &Node)]| -> Vec<Strict> {
        found
            .into_iter()
            .map(|mut f| {
                f.calls.extend(pairs.iter().map(|(l, r)| StrictCall { kind: Kind::Infix, name: name.to_string(), args: vec![(*l).clone(), (*r).clone()] }));
                f
            })
            .collect()
    };
    let list = |n: Option<&Node>| -> Vec<Node> {
        match n.and_then(|n| n.node.as_ref()) {
            Some(NodeEnum::List(l)) => l.items.clone(),
            Some(_) => n.into_iter().cloned().collect(),
            None => Vec::new(),
        }
    };
    match node.node.as_ref() {
        // A searched CASE whose only non-NULL result is an explicit TRUE can
        // pass only under its WHEN. A typed NULL could be converted by a cast.
        Some(NodeEnum::CaseExpr(c)) if c.arg.is_none() && c.defresult.as_deref().is_none_or(is_null_constant) => {
            let mut passing = None;
            for arm in &c.args {
                let Some(NodeEnum::CaseWhen(w)) = arm.node.as_ref() else { return test_nulls_with(node) };
                if w.result.as_deref().is_some_and(is_null_constant) {
                    continue;
                }
                if passing.is_some() || !w.result.as_deref().is_some_and(is_true) {
                    return test_nulls_with(node);
                }
                passing = w.expr.as_deref();
            }
            let mut found = test_nulls_with(node);
            if let Some(when) = passing {
                found.extend(strict_all(when));
            }
            found
        }
        Some(NodeEnum::BoolExpr(b)) if b.boolop == protobuf::BoolExprType::AndExpr as i32 => b.args.iter().flat_map(strict_all).collect(),
        Some(NodeEnum::BoolExpr(b)) if b.boolop == protobuf::BoolExprType::OrExpr as i32 => {
            let mut arms = b.args.iter().map(strict_all);
            let Some(first) = arms.next() else { return Vec::new() };
            arms.fold(first, |kept, arm| {
                kept.into_iter()
                    .filter_map(|mut k| {
                        let other = arm.iter().find(|a| a.same(&k))?;
                        k.calls.extend(other.calls.iter().cloned());
                        Some(k)
                    })
                    .collect()
            })
        }
        Some(NodeEnum::BoolExpr(b)) if b.boolop == protobuf::BoolExprType::NotExpr as i32 => match b.args.first().and_then(|a| a.node.as_ref()) {
            Some(NodeEnum::NullTest(t)) if t.nulltesttype == protobuf::NullTestType::IsNull as i32 => t.arg.as_deref().map(answering).unwrap_or_default(),
            Some(_) => b.args.first().map(test_nulls_with).unwrap_or_default(),
            None => Vec::new(),
        },
        Some(NodeEnum::NullTest(t)) if t.nulltesttype == protobuf::NullTestType::IsNotNull as i32 => match t.arg.as_deref() {
            // Only columns tested directly, not fields of a nested row or inputs to a conversion.
            Some(Node { node: Some(NodeEnum::RowExpr(row)) }) => {
                row.args.iter().filter(|f| matches!(f.node, Some(NodeEnum::ColumnRef(_)))).flat_map(answering).collect()
            }
            arg => arg.map(answering).unwrap_or_default(),
        },
        // `x op ANY (subquery)`, `x IN (subquery)` with `=`: each field of `x` against the
        // subquery's column at its place, whose type no check of a shadowed operator reads here.
        Some(NodeEnum::SubLink(l)) if l.sub_link_type == protobuf::SubLinkType::AnySublink as i32 => {
            let op = if l.oper_name.is_empty() { Some("=".to_string()) } else { builtin_name(&l.oper_name) }.filter(|o| POSTGRES_STRICT_OPERATORS.contains(&o.as_str()));
            let (Some(op), Some(test)) = (op, l.testexpr.as_deref()) else { return Vec::new() };
            // A row compared by `=` is each field compared so; by another operator, the first
            // field that differs decides (`(1, NULL) < (2, 0)`), and none is null-rejecting.
            let fields: Vec<&Node> = match test.node.as_ref() {
                Some(NodeEnum::RowExpr(r)) if op == "=" => r.args.iter().collect(),
                Some(NodeEnum::RowExpr(_)) => Vec::new(),
                _ => vec![test],
            };
            fields.into_iter().flat_map(|field| called(answering(field), &op, &[(field, field), (field, node)])).collect()
        }
        Some(NodeEnum::AExpr(e)) => {
            let kind = e.kind;
            let op = builtin_name(&e.name).unwrap_or_default();
            let Some(l) = e.lexpr.as_deref() else { return test_nulls_with(node) };
            if kind == protobuf::AExprKind::AexprIn as i32 {
                // `x IN (…)` and `x NOT IN (…)` are NULL for a NULL x. The server compares `x`
                // with each value, or with all of them as an array of a type common to them and
                // to `x`, which is one of theirs: either way a comparison of `x` with a value of
                // its own type or with each value.
                let items = list(e.rexpr.as_deref());
                let mut pairs: Vec<(&Node, &Node)> = vec![(l, l)];
                pairs.extend(items.iter().map(|i| (l, i)));
                called(answering(l), &op, &pairs)
            } else if kind == protobuf::AExprKind::AexprOpAny as i32 {
                // A strict operator, compared with each element: those `ARRAY[…]` writes, else one of the type a cast
                // to an array names, else the array itself, which no check of a shadowed operator
                // takes for an element.
                let Some(r) = e.rexpr.as_deref().filter(|_| POSTGRES_STRICT_OPERATORS.contains(&op.as_str())) else { return Vec::new() };
                let elements: Vec<Node> = match (array_elements(r), r.node.as_ref()) {
                    (Some(elements), _) => elements.into_iter().cloned().collect(),
                    (None, Some(NodeEnum::TypeCast(t))) if t.type_name.as_ref().is_some_and(|n| !n.array_bounds.is_empty()) => {
                        let mut element = t.type_name.clone().map(|mut n| {
                            n.array_bounds.clear();
                            n
                        });
                        vec![Node { node: Some(NodeEnum::TypeCast(Box::new(protobuf::TypeCast { arg: Some(Box::new(Node { node: Some(NodeEnum::AConst(protobuf::AConst { isnull: true, location: -1, val: None })) })), type_name: element.take(), location: -1 }))) }]
                    }
                    _ => vec![r.clone()],
                };
                let mut pairs: Vec<(&Node, &Node)> = vec![(l, l)];
                pairs.extend(elements.iter().map(|i| (l, i)));
                called(answering(l), &op, &pairs)
            } else if [protobuf::AExprKind::AexprBetween as i32, protobuf::AExprKind::AexprNotBetween as i32].contains(&kind) {
                // `x BETWEEN a AND b` is `x >= a AND x <= b`, and NOT BETWEEN `x < a OR x > b`.
                let bounds = list(e.rexpr.as_deref());
                let [low, high] = bounds.as_slice() else { return Vec::new() };
                let (below, above) = if kind == protobuf::AExprKind::AexprBetween as i32 { (">=", "<=") } else { ("<", ">") };
                called(called(answering(l), below, &[(l, low)]), above, &[(l, high)])
            } else if [protobuf::AExprKind::AexprLike as i32, protobuf::AExprKind::AexprIlike as i32, protobuf::AExprKind::AexprSimilar as i32].contains(&kind) {
                let mut found: Vec<Strict> = answering(l);
                if kind != protobuf::AExprKind::AexprSimilar as i32 {
                    found.extend(e.rexpr.as_deref().map(answering).unwrap_or_default());
                }
                match e.rexpr.as_deref() {
                    Some(r) => called(found, &op, &[(l, r)]),
                    None => Vec::new(),
                }
            } else {
                test_nulls_with(node)
            }
        }
        _ => test_nulls_with(node),
    }
}

/// A test that is NULL wherever its operands answer NULL: a strict comparison, or any expression
/// [`nulls_with`] reads, taken as a boolean (`WHERE active`), which rests on the cast to one: a value of
/// another type is converted by a function of a user's, which may answer true for a NULL.
fn test_nulls_with(node: &Node) -> Vec<Strict> {
    let compares = matches!(node.node.as_ref(), Some(NodeEnum::AExpr(e)) if e.lexpr.is_some() && builtin_name(&e.name).is_some_and(|op| POSTGRES_COMPARISONS.contains(&op.as_str())));
    let found = answering(node);
    if compares {
        return found;
    }
    found.into_iter().map(|claim| claim.calling(Kind::Cast, "bool", vec![node.clone()])).collect()
}

/// The columns a stored expression answers NULL for, where the server says every function it runs is
/// strict: the column itself, and through any operator, function or cast, every column an operand
/// answers NULL for, and through a CASE, every column each of its results answers NULL for.
pub(crate) fn nulls_with(node: &Node) -> Vec<Vec<String>> {
    answering_with(node, true).into_iter().filter(|s| s.expr.is_none()).map(|s| s.column).collect()
}

/// The columns an expression answers NULL for: the column itself, and through a built-in strict
/// operator ([`POSTGRES_STRICT_OPERATORS`]), a strict function ([`POSTGRES_STRICT`]) or a cast to
/// a built-in type, every column an operand answers NULL for, and through a CASE, every column
/// each of its results answers NULL for. And the expressions on the way to them, itself among
/// them: each is NULL wherever the expression is not.
pub(crate) fn answering(node: &Node) -> Vec<Strict> {
    answering_with(node, false)
}

/// [`answering`], or with `strict`, where every operator, function and cast of the expression is
/// strict for certain, so that no claim rests on which one a name reaches ([`nulls_with`]).
fn answering_with(node: &Node, strict: bool) -> Vec<Strict> {
    let mut out: Vec<Strict> = match node.node.as_ref() {
        Some(NodeEnum::ColumnRef(_) | NodeEnum::AConst(_) | NodeEnum::ParamRef(_)) | None => Vec::new(),
        Some(_) => vec![Strict { column: Vec::new(), expr: Some(node.clone()), calls: Vec::new() }],
    };
    out.extend(reaching(node, strict));
    out
}

/// What an expression casts, or the expression itself where it is no cast.
fn under_casts(node: &Node) -> &Node {
    match node.node.as_ref() {
        Some(NodeEnum::TypeCast(cast)) => cast.arg.as_deref().map_or(node, under_casts),
        _ => node,
    }
}

/// What [`answering`] reads beneath an expression.
fn reaching(node: &Node, strict: bool) -> Vec<Strict> {
    let answering = |arg: &Node| answering_with(arg, strict);
    if strict {
        // Each argument as the call takes it: a variadic call's, which the server prints as one
        // `ARRAY[…]`, is an array no NULL in it makes NULL, and the walk ends at it.
        let given: Vec<&Node> = match node.node.as_ref() {
            Some(NodeEnum::AExpr(e)) if e.kind == protobuf::AExprKind::AexprOp as i32 => e.lexpr.iter().chain(&e.rexpr).map(|o| &**o).collect(),
            Some(NodeEnum::FuncCall(f)) => f.args.iter().collect(),
            Some(NodeEnum::NamedArgExpr(n)) => n.arg.as_deref().into_iter().collect(),
            Some(NodeEnum::TypeCast(t)) => t.arg.as_deref().into_iter().collect(),
            _ => Vec::new(),
        };
        if !given.is_empty() {
            return given.into_iter().flat_map(answering).collect();
        }
    }
    match node.node.as_ref() {
        Some(NodeEnum::ColumnRef(c)) => {
            let fields: Option<Vec<String>> = c.fields.iter().map(|f| match f.node.as_ref() {
                Some(NodeEnum::String(s)) => Some(s.sval.clone()),
                _ => None,
            }).collect();
            fields.map(|column| vec![Strict { column, expr: None, calls: Vec::new() }]).unwrap_or_default()
        }
        Some(NodeEnum::AExpr(e)) if e.kind == protobuf::AExprKind::AexprOp as i32 => {
            let Some(op) = builtin_name(&e.name).filter(|o| POSTGRES_STRICT_OPERATORS.contains(&o.as_str())) else { return Vec::new() };
            let operands: Vec<Node> = e.lexpr.iter().chain(e.rexpr.iter()).map(|o| (**o).clone()).collect();
            let kind = if e.lexpr.is_some() { Kind::Infix } else { Kind::Prefix };
            operands.iter().flat_map(answering).map(|f| f.calling(kind, &op, operands.clone())).collect()
        }
        Some(NodeEnum::FuncCall(f)) if f.over.is_none() && f.agg_filter.is_none() && !f.agg_star && !f.agg_distinct && !f.func_variadic && f.agg_order.is_empty() => {
            let Some(name) = builtin_name(&f.funcname).filter(|n| POSTGRES_STRICT.contains(&n.as_str())) else { return Vec::new() };
            f.args.iter().flat_map(answering).map(|s| s.calling(Kind::Function, &name, f.args.clone())).collect()
        }
        // A CASE is NULL for a column where each result it can give is, a NULL or NULL for that
        // column, a CASE with no ELSE giving NULL where no WHEN holds: whichever WHEN holds, it
        // is NULL. Its claim rests on the calls of every result's.
        Some(NodeEnum::CaseExpr(c)) => {
            let mut results: Vec<&Node> = Vec::new();
            for when in &c.args {
                match when.node.as_ref() {
                    Some(NodeEnum::CaseWhen(w)) if w.result.is_some() => results.extend(w.result.as_deref()),
                    _ => return Vec::new(),
                }
            }
            results.extend(c.defresult.as_deref());
            // In a query, even a typed NULL can become a value on conversion to the CASE's common type.
            let null_result = |r: &Node| is_null_constant(if strict { under_casts(r) } else { r });
            let each: Vec<Vec<Strict>> = results.into_iter().filter(|r| !null_result(r)).map(answering).collect();
            let Some((first, rest)) = each.split_first() else { return Vec::new() };
            first
                .iter()
                .filter(|s| rest.iter().all(|r| r.iter().any(|t| t.same(s))))
                .map(|s| Strict { column: s.column.clone(), expr: s.expr.clone(), calls: s.calls.iter().chain(rest.iter().flatten().filter(|t| t.same(s)).flat_map(|t| t.calls.iter())).cloned().collect() })
                .collect()
        }
        Some(NodeEnum::TypeCast(t)) => {
            match (builtin_cast(t), t.arg.as_deref()) {
                (Some((target, _)), Some(arg)) => answering(arg)
                    .into_iter()
                    .map(|mut f| {
                        f.calls.push(StrictCall { kind: Kind::Cast, name: target.to_string(), args: vec![arg.clone()] });
                        f
                    })
                    .collect(),
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

/// Whether the frame of an `OVER` clause always holds the current row ([`holds_current_row`]),
/// given the `WINDOW` clause of the SELECT it stands in. `OVER w` takes the frame of the window
/// `w` that clause defines, and nothing where it defines none; `OVER (w …)` copies `w`'s
/// partitioning and ordering but "always uses its own frame clause" (the server refuses to copy a
/// window that has one), as a window defined `AS (w …)` does.
pub(crate) fn frame_holds_current_row(over: &protobuf::WindowDef, windows: &[Node]) -> bool {
    let frame = if over.name.is_empty() {
        Some(over)
    } else {
        windows.iter().find_map(|w| match w.node.as_ref() {
            Some(NodeEnum::WindowDef(w)) if w.name == over.name => Some(&**w),
            _ => None,
        })
    };
    frame.is_some_and(|w| holds_current_row(w.frame_options) && range_offsets_hold_it(w))
}

/// `expr` with each window it names, of the `WINDOW` clause of the SELECT it stands in, written where it
/// is called, so that a statement holding the expression alone reads it as that SELECT does: `OVER w`
/// as `w` is defined, and `OVER (w …)` with the partitioning of the window it copies, and its ordering
/// where it has none, under a frame of its own (`transformWindowDefinitions`). None where it names none.
pub(crate) fn windows_inline(expr: &Node, windows: &[Node]) -> Option<Node> {
    /// A window with what it copies of those defined before it: each names one further back, so one
    /// walk back reads the whole chain.
    fn whole(window: &protobuf::WindowDef, before: &[Node]) -> Option<protobuf::WindowDef> {
        let (mut copies, mut partition, mut order) = (&window.refname, &window.partition_clause, &window.order_clause);
        for earlier in before.iter().rev() {
            let Some(NodeEnum::WindowDef(earlier)) = earlier.node.as_ref() else { continue };
            if copies.is_empty() {
                break;
            }
            if earlier.name == *copies {
                (copies, partition) = (&earlier.refname, &earlier.partition_clause);
                if order.is_empty() {
                    order = &earlier.order_clause;
                }
            }
        }
        copies.is_empty().then(|| protobuf::WindowDef {
            partition_clause: partition.clone(),
            order_clause: order.clone(),
            frame_options: window.frame_options,
            start_offset: window.start_offset.clone(),
            end_offset: window.end_offset.clone(),
            ..Default::default()
        })
    }
    if windows.is_empty() {
        return None;
    }
    let mut out = expr.clone();
    let mut found = false;
    crate::returning::visit(&mut out, &mut |node| {
        let over = match node {
            NodeEnum::FuncCall(call) => call.over.as_deref_mut(),
            NodeEnum::JsonObjectAgg(agg) => agg.constructor.as_deref_mut().and_then(|c| c.over.as_deref_mut()),
            NodeEnum::JsonArrayAgg(agg) => agg.constructor.as_deref_mut().and_then(|c| c.over.as_deref_mut()),
            _ => None,
        };
        let Some(over) = over else { return };
        let inline = if over.name.is_empty() {
            (!over.refname.is_empty()).then(|| whole(over, windows)).flatten()
        } else {
            windows.iter().enumerate().find_map(|(at, w)| match w.node.as_ref() {
                Some(NodeEnum::WindowDef(w)) if w.name == over.name => whole(w, &windows[..at]),
                _ => None,
            })
        };
        if let Some(inline) = inline {
            *over = inline;
            found = true;
        }
    });
    found.then_some(out)
}

/// Whether a RANGE frame's offsets keep the current row in it. Postgres checks an interval
/// offset's sign with a month as 30 days, then moves the bound field by field on the calendar, so
/// a positive `'1 month -29 days'` can put the bound past the row. An offset written as a number,
/// or as text with no minus sign, moves every field one way; anything else, a parameter among
/// them, may not.
fn range_offsets_hold_it(w: &protobuf::WindowDef) -> bool {
    const RANGE: i32 = 0x00002;
    const START_OFFSET_PRECEDING: i32 = 0x00800;
    const END_OFFSET_FOLLOWING: i32 = 0x04000;
    fn one_way(node: Option<&Node>) -> bool {
        match node.and_then(|n| n.node.as_ref()) {
            Some(NodeEnum::AConst(c)) => match c.val.as_ref() {
                Some(protobuf::a_const::Val::Ival(_) | protobuf::a_const::Val::Fval(_)) => true,
                Some(protobuf::a_const::Val::Sval(t)) => !t.sval.contains('-'),
                _ => false,
            },
            Some(NodeEnum::TypeCast(cast)) => one_way(cast.arg.as_deref()),
            _ => false,
        }
    }
    let options = w.frame_options;
    options & RANGE == 0
        || ((options & START_OFFSET_PRECEDING == 0 || one_way(w.start_offset.as_deref())) && (options & END_OFFSET_FOLLOWING == 0 || one_way(w.end_offset.as_deref())))
}

/// Whether a window frame, as the parser's `frameOptions` bits spell it (`FRAMEOPTION_*` in
/// `parsenodes.h`), holds the current row of every row it is computed for. The default frame,
/// `RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW`, runs through the current row's last peer,
/// and the whole partition without `ORDER BY`. A frame that starts `UNBOUNDED PRECEDING`, `n
/// PRECEDING` or at `CURRENT ROW` and ends at `CURRENT ROW`, `n FOLLOWING` or `UNBOUNDED
/// FOLLOWING` holds it in every mode: an offset "must be non-null and non-negative" (or the
/// statement fails), and in RANGE mode the current row's value is no distance from itself: a
/// NULL is a peer of the NULLs, and a NaN or an infinity, an infinite offset from it included,
/// reaches its own peers (measured on PostgreSQL 18 over float8, numeric and timestamptz). A start
/// `n FOLLOWING` or an end `n PRECEDING` can leave the row out, and `EXCLUDE CURRENT ROW` and
/// `EXCLUDE GROUP` do; `EXCLUDE TIES` keeps it. The two bounds the parser refuses (a start
/// `UNBOUNDED FOLLOWING`, an end `UNBOUNDED PRECEDING`) are refused here too.
fn holds_current_row(options: i32) -> bool {
    const START_OFFSET_FOLLOWING: i32 = 0x02000;
    const END_OFFSET_PRECEDING: i32 = 0x01000;
    const START_UNBOUNDED_FOLLOWING: i32 = 0x00080;
    const END_UNBOUNDED_PRECEDING: i32 = 0x00040;
    const EXCLUDE_CURRENT_ROW: i32 = 0x08000;
    const EXCLUDE_GROUP: i32 = 0x10000;
    options & (START_OFFSET_FOLLOWING | END_OFFSET_PRECEDING | START_UNBOUNDED_FOLLOWING | END_UNBOUNDED_PRECEDING | EXCLUDE_CURRENT_ROW | EXCLUDE_GROUP) == 0
}

/// A bare `VALUES (…), (…)` arm: a column is non-null when it is in every row.
fn values_plan(s: &SelectStmt, dialect: Dialect, trust: &Trust, columns: &Columns) -> Plan {
    let withs = Withs::default().with(s.with_clause.as_ref(), columns);
    let mut reader = Reader { dialect, trust, columns, withs, rows: None, leaves: None, sources: Vec::new(), nonempty: Vec::new(), narrowed: Vec::new(), scope: None, windows: &[], fields: None, lockstep: false, operands: Vec::new(), untested: false, aggregating: 0, branch: None };
    let mut rows: Vec<Vec<Expr>> = Vec::new();
    let mut lists: Vec<&[Node]> = Vec::new();
    for row in &s.values_lists {
        let Some(NodeEnum::List(list)) = row.node.as_ref() else { return Plan::default() };
        // `(row).*` is as many values as the row has fields, none at all included, which leaves
        // the items and the columns out of line.
        if list.items.iter().any(spreads) {
            return Plan::default();
        }
        rows.push(list.items.iter().map(|v| reader.read(v)).collect());
        lists.push(&list.items);
    }
    let width = rows.first().map_or(0, Vec::len);
    if rows.iter().any(|r| r.len() != width) {
        return Plan::default();
    }
    // Postgres converts each column's values to their common type ([`Conversion`]).
    let head = (0..width)
        .map(|i| {
            let nodes: Vec<&Node> = lists.iter().map(|l| &l[i]).collect();
            Some(reader.converted(Expr::Every(rows.iter().map(|r| r[i].clone()).collect(), Ty::Shared), &nodes, |_| Role::Converted))
        })
        .collect();
    Plan { head, ..Plan::default() }
}

fn set_kind(s: &SelectStmt) -> Option<SetKind> {
    match s.op {
        op if op == protobuf::SetOperation::SetopUnion as i32 => Some(SetKind::Union),
        op if op == protobuf::SetOperation::SetopIntersect as i32 => Some(SetKind::Intersect),
        op if op == protobuf::SetOperation::SetopExcept as i32 => Some(SetKind::Except),
        _ => None,
    }
}

/// One arm of a set operation as a statement of its own, carrying the statement's `WITH` so an
/// arm reading a CTE still resolves.
fn arm_text(version: i32, arm: &SelectStmt, with: Option<&protobuf::WithClause>) -> Option<String> {
    let mut arm = arm.clone();
    match (&arm.with_clause, with) {
        (None, _) => arm.with_clause = with.cloned(),
        // The arm's own WITH would take the place of the one around it, whose queries the arm may
        // read: a name of one would be a table's.
        (Some(_), Some(_)) => return None,
        (Some(_), None) => {}
    }
    let result = ParseResult {
        version,
        stmts: vec![RawStmt {
            stmt: Some(Box::new(Node { node: Some(NodeEnum::SelectStmt(Box::new(arm))) })),
            stmt_location: 0,
            stmt_len: 0,
        }],
    };
    crate::stack::deparse(&result).ok()
}

/// An INSERT, an UPDATE or a MERGE as a statement of its own, with the WITH clause around it,
/// whose queries it may read; `None` for one with a WITH clause of its own as well.
fn write_text(version: i32, statement: &Node, with: Option<&protobuf::WithClause>) -> Option<String> {
    let mut statement = statement.clone();
    let own = match statement.node.as_mut()? {
        NodeEnum::InsertStmt(s) => &mut s.with_clause,
        NodeEnum::UpdateStmt(s) => &mut s.with_clause,
        NodeEnum::MergeStmt(s) => &mut s.with_clause,
        _ => return None,
    };
    match (&own, with) {
        (None, _) => *own = with.cloned(),
        (Some(_), Some(_)) => return None,
        (Some(_), None) => {}
    }
    let result = ParseResult { version, stmts: vec![RawStmt { stmt: Some(Box::new(statement)), stmt_location: 0, stmt_len: 0 }] };
    crate::stack::deparse(&result).ok()
}

/// The unqualified name of an operator, function, or type the rules read, or `None` when it is
/// schema-qualified with anything but Postgres's own catalog: a qualified name is somebody else's.
/// `CAST(x AS INTEGER)` parses as `pg_catalog.int4` on SQLite too, which is the parser's
/// spelling of a keyword, not a schema SQLite has.
pub(crate) fn builtin_name(names: &[Node]) -> Option<String> {
    let name = last_string(names)?;
    match names.len() {
        1 => Some(name),
        2 if last_string(&names[..1]).as_deref() == Some("pg_catalog") => Some(name),
        _ => None,
    }
}

/// The [`builtin_name`] of the type a cast converts one value to. A cast to an array writes its
/// element's name and the bounds beside it (`x::text[]`), and one to a column's type that column's
/// name (`x::t.c%TYPE`), so neither is of the type the name alone says.
pub(crate) fn scalar_name(ty: &protobuf::TypeName) -> Option<String> {
    (ty.array_bounds.is_empty() && !ty.setof && !ty.pct_type).then(|| builtin_name(&ty.names)).flatten()
}

/// A column of an UPDATE's or a DELETE's RETURNING list that its WHERE, or the ON of an inner join
/// it reads, is strict in ([`write_narrowing`]).
#[derive(Debug, Clone, PartialEq)]
pub enum WriteRead {
    /// The target relation's column of this name, as the row the statement returns holds it: an
    /// UPDATE's new row, or the row a DELETE removed.
    Target(String),
    /// A column of a relation the statement joins in (`FROM`, `USING`), as the join read it.
    Joined,
}

/// What the WHERE of an UPDATE or a DELETE says of the columns its RETURNING list reads.
#[derive(Debug, Clone, PartialEq)]
pub struct WriteNarrowing {
    /// The target relation, as the statement names it (`users`, `app.users`).
    pub target: String,
    /// Whether the statement is an UPDATE, whose new row holds what its SET writes.
    pub update: bool,
    /// The target's columns an UPDATE's SET writes, whole or in part.
    pub assigned: HashSet<String>,
    /// Per result column, the name the result gives it and what holds it non-null, where the
    /// WHERE is strict in it; `None` for every other.
    pub columns: Vec<Option<(String, WriteRead)>>,
}

/// Per result column of an UPDATE's or a DELETE's RETURNING list that is a column reference (or
/// a column a `*` shows), whether the statement's WHERE, or the ON of an inner join of its FROM
/// or USING, is strict in it. A returned row is one the WHERE held for, so a column of a joined
/// relation is not NULL in it, and neither is the target's column in the row a DELETE removed. An
/// UPDATE's new row holds what its SET writes, and a row trigger or a generation expression may
/// change any column: the caller keeps the target's columns only where none of that happens.
/// A reference to the old row (PostgreSQL 18) is read as one to the target, and one to a row the
/// statement may not have (a DELETE's new row) is none. `None` for any other statement.
pub fn write_narrowing(sql: &str, trust: &Trust, columns: &Columns) -> Option<WriteNarrowing> {
    crate::stack::run(|| write_narrowing_here(sql, trust, columns))
}

fn write_narrowing_here(sql: &str, trust: &Trust, columns: &Columns) -> Option<WriteNarrowing> {
    let parsed = crate::stack::view(sql).ok()?;
    let top = parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|n| n.node.as_ref())?;
    let (relation, filter, update, assigned) = match top {
        NodeEnum::UpdateStmt(u) => {
            let assigned = u.target_list.iter().filter_map(|t| match t.node.as_ref() {
                Some(NodeEnum::ResTarget(rt)) => Some(rt.name.clone()),
                _ => None,
            }).collect();
            (u.relation.as_ref()?, u.where_clause.as_deref(), true, assigned)
        }
        NodeEnum::DeleteStmt(d) => (d.relation.as_ref()?, d.where_clause.as_deref(), false, HashSet::new()),
        _ => return None,
    };
    let (targets, from, with) = top_context(top)?;
    if targets.is_empty() || target_named_by_with(top, with) {
        return None;
    }
    let rows = Rows::of(top)?;
    let withs = Withs::default().with(with, columns);
    let level = Level::of(&from, &withs, columns);
    let target = relation.alias.as_ref().map_or_else(|| relation.relname.clone(), |a| a.aliasname.clone());
    let mut reader = Reader { dialect: Dialect::Postgres, trust, columns, withs, rows: None, leaves: None, sources: Vec::new(), nonempty: vec![false], narrowed: Vec::new(), scope: Some(vec![level]), windows: &[], fields: None, lockstep: false, operands: Vec::new(), untested: false, aggregating: 0, branch: None };
    let scope = Scope::over(&from, filter, true, &mut reader);
    // The reference's claim, and whose column it reads.
    let mut narrowed = |c: &protobuf::ColumnRef| -> Option<WriteRead> {
        let node = Node { node: Some(NodeEnum::ColumnRef(c.clone())) };
        let claim = scope.column(c, &node, &mut reader)?;
        if !resolve(&claim, None).non_null {
            return None;
        }
        let fields: Vec<String> = c.fields.iter().map(|f| last_string(std::slice::from_ref(f))).collect::<Option<_>>()?;
        let item = match fields.as_slice() {
            [item, _] => item.clone(),
            [column] => scope.level.reader_of(column)?,
            _ => return None,
        };
        Some(if item == target { WriteRead::Target(fields.last()?.clone()) } else { WriteRead::Joined })
    };
    let mut out = Vec::new();
    for t in targets {
        let Some(NodeEnum::ResTarget(rt)) = t.node.as_ref() else { return None };
        let val = rt.val.as_deref()?;
        let Some(NodeEnum::ColumnRef(c)) = val.node.as_ref() else {
            // `(row).*` is as many columns as the row's type has.
            if matches!(val.node.as_ref(), Some(NodeEnum::AIndirection(i)) if i.indirection.iter().any(|n| matches!(n.node, Some(NodeEnum::AStar(_))))) {
                return None;
            }
            out.push(None);
            continue;
        };
        // `old.x` and `new.x` read the target's row before or after the change.
        let (c, missing) = rows.read(c, &|_| false).unwrap_or((c.clone(), false));
        if is_star(val) {
            let columns = star_columns(&c, &scope.level)?;
            for column in columns {
                let name = column.fields.last().and_then(|f| last_string(std::slice::from_ref(f)))?;
                out.push(narrowed(&column).filter(|_| !missing).map(|read| (name, read)));
            }
            continue;
        }
        let name = if rt.name.is_empty() { c.fields.last().and_then(|f| last_string(std::slice::from_ref(f)))? } else { rt.name.clone() };
        out.push(narrowed(&c).filter(|_| !missing).map(|read| (name, read)));
    }
    let target = crate::analyze::relation_name(&relation.schemaname, &relation.relname);
    Some(WriteNarrowing { target, update, assigned, columns: out })
}

/// What a column a value a write gives a column reads is, as far as the value's nullability goes
/// ([`written_returning`]).
#[derive(Debug, Clone, PartialEq)]
pub enum WrittenLeaf {
    /// The target's column of this name in the row the write changes, as the row held it before:
    /// an UPDATE's or a MERGE's target row, or the row an upsert's DO UPDATE finds in its way.
    Target(String),
    /// `excluded.<column>`: the row an upsert proposed to insert.
    Excluded(String),
    /// Column `n` of the SELECT an INSERT reads its rows from ([`WrittenReturning::select`]).
    Selected(usize),
    /// Anything else, which proves nothing: a column of a relation the write joins in or of a
    /// MERGE's source, a whole row.
    Other,
}

/// One value a write gives a column: what the rules read it as, with what each of its leaves reads.
#[derive(Debug, Clone, PartialEq)]
pub struct WrittenValue {
    pub claim: Expr,
    pub leaves: Vec<WrittenLeaf>,
    /// Whether the value has a type of its own, which an assignment cast turns into the column's:
    /// anything but a string literal or a bare parameter, which the server reads as the column's
    /// type, and the same column of `excluded`.
    pub cast: bool,
}

/// What an INSERT, an UPDATE or a MERGE writes to the columns its RETURNING list reads of the row
/// it wrote ([`written_returning`]).
#[derive(Debug, Clone, PartialEq)]
pub struct WrittenReturning {
    /// The target relation, as the statement names it (`users`, `app.users`).
    pub target: String,
    /// The row events (`TRIGGER_ROW_INSERT`, `_UPDATE`, `_DELETE` as bits) on which a trigger or a
    /// rule may act on the statement's rows: a row an UPDATE moves to another partition is deleted
    /// from one and inserted into the other.
    pub events: i32,
    /// Per result column, the target's column whose new value it reads, for certain; `None` for
    /// every other.
    pub columns: Vec<Option<String>>,
    /// Per way the statement inserts a row it returns (its own rows, a MERGE's INSERT action), the
    /// values it may write to each column it writes. A column a way leaves out takes its default.
    pub inserts: Vec<HashMap<String, Vec<WrittenValue>>>,
    /// The same per way it updates one (an UPDATE's SET, an upsert's DO UPDATE, a MERGE's UPDATE
    /// action). A column a way leaves out keeps what the row held.
    pub updates: Vec<HashMap<String, Vec<WrittenValue>>>,
    /// The SELECT an INSERT reads its rows from, as a statement of its own: with the INSERT's
    /// WITH clause, which it may read.
    pub select: Option<String>,
    /// What the RETURNING list's expressions need ([`plan`]), and per leaf of it, the target's
    /// column whose new value it reads, for certain: an expression reads a column the statement
    /// wrote a value to as that value.
    pub plan: Plan,
    pub leaf_columns: Vec<Option<String>>,
}

impl WrittenReturning {
    /// The target's columns the statement writes a non-null value to in every row it returns.
    /// `not_null` says which of the target's columns hold a value in every row of it, `selected`
    /// which columns of the INSERT's SELECT do, `ty` the type of what a leaf reads, where it is known,
    /// and `uncast` whether a value of a type, or of any where it is not known, reaches a column
    /// through no cast function of a user's or an extension's, which may give NULL.
    pub fn non_null(&self, not_null: &dyn Fn(&str) -> bool, selected: &dyn Fn(usize) -> bool, ty: &dyn Fn(&WrittenLeaf) -> Option<u32>, uncast: &dyn Fn(&str, Option<u32>) -> bool) -> HashSet<String> {
        let holds = |value: &WrittenValue, column: &str, excluded: &dyn Fn(&str) -> bool| {
            let leaves: Vec<DescribedColumn> = value
                .leaves
                .iter()
                .map(|leaf| {
                    let non_null = match leaf {
                        WrittenLeaf::Target(column) => not_null(column),
                        WrittenLeaf::Excluded(column) => excluded(column),
                        WrittenLeaf::Selected(i) => selected(*i),
                        WrittenLeaf::Other => false,
                    };
                    DescribedColumn { name: String::new(), type_oid: ty(leaf).unwrap_or(oid::UNKNOWN), typmod: -1, type_name: String::new(), nullable: !non_null, nullable_items: None, distinct_items: false, nested: None, values: None, document: None, document_unsure: false, non_finite: Default::default(), facts: Default::default(), whole_row: false, own_row: false }
                })
                .collect();
            let written = resolve(&value.claim, Some(&leaves));
            written.non_null && (!value.cast || uncast(column, written.type_oid.filter(|t| *t != oid::UNKNOWN)))
        };
        // The columns every way writes a non-null value to.
        let every = |ways: &[HashMap<String, Vec<WrittenValue>>], excluded: &dyn Fn(&str) -> bool| -> Option<HashSet<String>> {
            let mut ways = ways.iter().map(|way| -> HashSet<String> {
                way.iter().filter(|(column, values)| !values.is_empty() && values.iter().all(|v| holds(v, column, excluded))).map(|(column, _)| column.clone()).collect()
            });
            let first = ways.next()?;
            Some(ways.fold(first, |known, way| known.intersection(&way).cloned().collect()))
        };
        let inserted = every(&self.inserts, &|_| false);
        // `excluded` is the row an upsert's one insert proposed, as it reached the row: a column it
        // wrote a non-null value to, through no cast that may give NULL.
        let proposed = inserted.clone().unwrap_or_default();
        let updated = every(&self.updates, &|column| proposed.contains(column));
        match (inserted, updated) {
            (Some(inserted), Some(updated)) => inserted.intersection(&updated).cloned().collect(),
            (Some(only), None) | (None, Some(only)) => only,
            (None, None) => HashSet::new(),
        }
    }
}

/// What an INSERT, an UPDATE or a MERGE writes to the columns its RETURNING list reads of the row
/// it wrote: per result column that is the target's column in the new row (bare, by the target's
/// name, or by the new row's, and each column a `*` shows), and per way the statement writes a row
/// it returns, each value it writes to each column ([`WrittenReturning`]). A MERGE that may delete
/// returns the deleted row's values as they were, so it reads nothing here; an upsert's DO NOTHING,
/// and a MERGE's, return no row. A column written in part (`tags[1]`, `point.x`), `DEFAULT`, and a
/// column of a row a subquery assigns (`SET (a, b) = (SELECT …)`) are written nothing the rules
/// read. Whether a trigger, a rule, a cast or anything else changes the value on its way to the
/// row is the caller's to rule out. `None` for any other statement.
pub fn written_returning(sql: &str, trust: &Trust, columns: &Columns) -> Option<WrittenReturning> {
    crate::stack::run(|| written_returning_here(sql, trust, columns))
}

fn written_returning_here(sql: &str, trust: &Trust, columns: &Columns) -> Option<WrittenReturning> {
    use crate::cardinality::{TRIGGER_ROW_DELETE, TRIGGER_ROW_INSERT, TRIGGER_ROW_UPDATE};
    let parsed = crate::stack::view(sql).ok()?;
    let version = parsed.protobuf.version;
    let top = parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|n| n.node.as_ref())?;
    let relation = match top {
        NodeEnum::InsertStmt(s) => s.relation.as_ref()?,
        NodeEnum::UpdateStmt(s) => s.relation.as_ref()?,
        NodeEnum::MergeStmt(s) => s.relation.as_ref()?,
        _ => return None,
    };
    let (targets, from, with) = top_context(top)?;
    if targets.is_empty() || target_named_by_with(top, with) {
        return None;
    }
    let rows = Rows::of(top)?;
    let withs = Withs::default().with(with, columns);
    let level = Level::of(&from, &withs, columns);
    let name = relation.alias.as_ref().map_or_else(|| relation.relname.clone(), |a| a.aliasname.clone());
    let target = crate::analyze::relation_name(&relation.schemaname, &relation.relname);
    let string = |node: &Node| last_string(std::slice::from_ref(node));
    // The target's column a reference reads, where it reads the target relation.
    let target_column = |c: &protobuf::ColumnRef| -> Option<String> {
        let fields: Vec<String> = c.fields.iter().map(string).collect::<Option<_>>()?;
        match fields.as_slice() {
            [item, column] if *item == name => Some(column.clone()),
            [column] if level.reader_of(column).as_deref() == Some(name.as_str()) => Some(column.clone()),
            _ => None,
        }
    };
    // A reference as one to the target relation, and whether it reads the new row: `old.x` reads
    // the row before the write, which no value written says anything of, and `new.x` the
    // target's row after it. A bare name is a column before it is a row.
    let as_target = |c: &protobuf::ColumnRef| -> (Option<protobuf::ColumnRef>, bool) {
        let row = if c.fields.len() > 1 { c.fields.first().and_then(string).and_then(|first| rows.row(&first)) } else { None };
        let read = match row {
            Some(_) => rows.read(c, &|_| false).map(|(read, _)| read),
            None => Some(c.clone()),
        };
        (read, row != Some(false))
    };
    // The result columns that read the new row's column of the target.
    let mut out = Vec::new();
    for t in targets {
        let Some(NodeEnum::ResTarget(rt)) = t.node.as_ref() else { return None };
        let val = rt.val.as_deref()?;
        let Some(NodeEnum::ColumnRef(c)) = val.node.as_ref() else {
            // `(row).*` is as many columns as the row's type has.
            if expands(val) {
                return None;
            }
            out.push(None);
            continue;
        };
        let (c, new) = as_target(c);
        if is_star(val) {
            // A MERGE's `*` shows the source's columns before the target's, which the FROM's
            // order does not.
            if c.as_ref().is_none_or(|c| c.fields.len() == 1) && matches!(top, NodeEnum::MergeStmt(_)) {
                return None;
            }
            for column in star_columns(&c?, &level)? {
                out.push(target_column(&column).filter(|_| new));
            }
            continue;
        }
        out.push(c.as_ref().filter(|_| new).and_then(target_column));
    }
    // A CASE in an assignment sees the write's FROM. An INSERT's VALUES cannot see
    // the target, and ON CONFLICT also sees a separate excluded row.
    let scope = (!matches!(top, NodeEnum::InsertStmt(_))).then(|| vec![level.clone()]);
    let mut reader = Reader { dialect: Dialect::Postgres, trust, columns, withs: withs.clone(), rows: None, leaves: Some(Vec::new()), sources: Vec::new(), nonempty: vec![false], narrowed: Vec::new(), scope, windows: &[], fields: None, lockstep: false, operands: Vec::new(), untested: false, aggregating: 0, branch: None };
    // One value as the rules read it. `excluded` says whether `excluded.<column>` is the row an
    // upsert proposed, and `own` names the column the value is written to.
    let mut value = |node: &Node, excluded: bool, own: &str| -> Option<WrittenValue> {
        if matches!(node.node.as_ref(), Some(NodeEnum::SetToDefault(_))) {
            return None;
        }
        reader.leaves = Some(Vec::new());
        let claim = reader.read(node);
        let leaves = reader.leaves.take().unwrap_or_default();
        let leaves: Vec<WrittenLeaf> = leaves
            .iter()
            .map(|leaf| {
                let Some(NodeEnum::ColumnRef(c)) = leaf.node.as_ref() else { return WrittenLeaf::Other };
                let fields: Option<Vec<String>> = c.fields.iter().map(string).collect();
                match fields.as_deref() {
                    Some([item, column]) if excluded && item == "excluded" && name != "excluded" => WrittenLeaf::Excluded(column.clone()),
                    _ => target_column(c).map_or(WrittenLeaf::Other, WrittenLeaf::Target),
                }
            })
            .collect();
        let cast = match node.node.as_ref() {
            Some(NodeEnum::AConst(c)) => !matches!(c.val, Some(protobuf::a_const::Val::Sval(_))),
            Some(NodeEnum::ParamRef(_)) => false,
            Some(NodeEnum::ColumnRef(c)) if excluded => c.fields.iter().map(string).collect::<Option<Vec<String>>>().is_none_or(|f| f.len() != 2 || f[0] != "excluded" || f[1] != own),
            _ => true,
        };
        Some(WrittenValue { claim, leaves, cast })
    };
    // A way's values by column, each column with the value written to it whole, `excluded` read as
    // the proposed row where `excluded` says. A column written once with no value the rules read
    // (`DEFAULT`, or nothing at all) is one the way says nothing of.
    let mut way = |written: Vec<(String, Option<&Node>)>, excluded: bool| -> HashMap<String, Vec<WrittenValue>> {
        let mut way: HashMap<String, Vec<WrittenValue>> = HashMap::new();
        let mut unread: HashSet<String> = HashSet::new();
        for (column, node) in written {
            match node.and_then(|node| value(node, excluded, &column)) {
                Some(written) => way.entry(column).or_default().push(written),
                None => {
                    unread.insert(column);
                }
            }
        }
        way.retain(|column, _| !unread.contains(column));
        way
    };
    let table: Option<Vec<String>> = columns.of(&target).cloned();
    // The columns rows are inserted into, those a list names or the table's in order, each with
    // whether it is written whole, not in part (`tags[1]`, `point.x`).
    let insert_names = |names: &[Node]| -> Option<Vec<(String, bool)>> {
        if names.is_empty() {
            return Some(table.clone()?.into_iter().map(|c| (c, true)).collect());
        }
        names.iter().map(|n| match n.node.as_ref() {
            Some(NodeEnum::ResTarget(rt)) => Some((rt.name.clone(), rt.indirection.is_empty())),
            _ => None,
        }).collect()
    };
    let mut inserts = Vec::new();
    let mut updates = Vec::new();
    let mut select = None;
    let events = match top {
        NodeEnum::InsertStmt(s) => {
            let source = s.select_stmt.as_deref().and_then(|n| n.node.as_ref());
            match source {
                // `DEFAULT VALUES` writes no column.
                None => inserts.push(HashMap::new()),
                Some(NodeEnum::SelectStmt(v)) if !v.values_lists.is_empty() => {
                    let lists: Vec<&[Node]> = v.values_lists.iter().filter_map(|l| match l.node.as_ref() {
                        Some(NodeEnum::List(l)) => Some(l.items.as_slice()),
                        _ => None,
                    }).collect();
                    if lists.len() != v.values_lists.len() {
                        return None;
                    }
                    // A `*` in a row is as many values as it shows, none included, which moves
                    // every value after it to another column: such rows write nothing read here.
                    if lists.iter().any(|row| row.iter().any(spreads)) {
                        inserts.push(HashMap::new());
                    } else {
                        inserts.push(way(rows_written(&insert_names(&s.cols)?, &lists), false));
                    }
                }
                // Any other SELECT: column `n` of its rows is written to the `n`th column.
                Some(NodeEnum::SelectStmt(v)) => {
                    let names = insert_names(&s.cols)?;
                    let selected: HashMap<String, Vec<WrittenValue>> = names
                        .iter()
                        .enumerate()
                        .filter(|(_, (_, whole))| *whole)
                        .map(|(i, (column, _))| (column.clone(), vec![WrittenValue { claim: Expr::Leaf(0), leaves: vec![WrittenLeaf::Selected(i)], cast: true }]))
                        .collect();
                    inserts.push(selected);
                    // The SELECT reads the INSERT's WITH queries; one with a WITH clause of its own
                    // and the INSERT's too is left unread rather than merged.
                    let mut statement = (**v).clone();
                    if statement.with_clause.is_none() {
                        statement.with_clause = s.with_clause.clone();
                    } else if s.with_clause.is_some() {
                        return None;
                    }
                    let result = ParseResult { version, stmts: vec![RawStmt { stmt: Some(Box::new(Node { node: Some(NodeEnum::SelectStmt(Box::new(statement))) })), stmt_location: 0, stmt_len: 0 }] };
                    select = crate::stack::deparse(&result).ok();
                }
                _ => return None,
            }
            match s.on_conflict_clause.as_deref() {
                Some(c) if c.action == protobuf::OnConflictAction::OnconflictUpdate as i32 => {
                    updates.push(way(assignments(&c.target_list), true));
                    TRIGGER_ROW_INSERT | TRIGGER_ROW_UPDATE
                }
                // `DO SELECT` returns the conflicting row unchanged, as an update that assigns nothing would.
                Some(c) if c.action == protobuf::OnConflictAction::OnconflictSelect as i32 => {
                    updates.push(way(assignments(&c.target_list), true));
                    TRIGGER_ROW_INSERT
                }
                _ => TRIGGER_ROW_INSERT,
            }
        }
        NodeEnum::UpdateStmt(s) => {
            updates.push(way(assignments(&s.target_list), false));
            TRIGGER_ROW_INSERT | TRIGGER_ROW_UPDATE | TRIGGER_ROW_DELETE
        }
        NodeEnum::MergeStmt(s) => {
            for clause in &s.merge_when_clauses {
                let Some(NodeEnum::MergeWhenClause(c)) = clause.node.as_ref() else { return None };
                match protobuf::CmdType::try_from(c.command_type).ok()? {
                    protobuf::CmdType::CmdUpdate => updates.push(way(assignments(&c.target_list), false)),
                    // `INSERT DEFAULT VALUES` has no values and writes no column.
                    protobuf::CmdType::CmdInsert if c.values.is_empty() || c.values.iter().any(spreads) => inserts.push(HashMap::new()),
                    protobuf::CmdType::CmdInsert => inserts.push(way(rows_written(&insert_names(&c.target_list)?, &[c.values.as_slice()]), false)),
                    protobuf::CmdType::CmdNothing => {}
                    _ => return None,
                }
            }
            TRIGGER_ROW_INSERT | TRIGGER_ROW_UPDATE | TRIGGER_ROW_DELETE
        }
        _ => return None,
    };
    let plan = plan_here(sql, Dialect::Postgres, trust, columns);
    let leaf_columns = plan
        .sources
        .iter()
        .map(|leaf| match leaf.node.as_ref() {
            Some(NodeEnum::ColumnRef(c)) => match as_target(c) {
                (Some(c), true) => target_column(&c),
                _ => None,
            },
            _ => None,
        })
        .collect();
    Some(WrittenReturning { target, events, columns: out, inserts, updates, select, plan, leaf_columns })
}

/// Whether a value is `*`, `x.*` or `(row).*`, which Postgres expands into as many values as it
/// shows, none at all included: a target of a select list, an entry of a VALUES row or a field of
/// a row constructor.
pub(crate) fn spreads(node: &Node) -> bool {
    is_star(node) || expands(node)
}

/// Each row's value per column of `names`, `None` for a column written in part, and for one the
/// row leaves out, which takes its default.
fn rows_written<'a>(names: &[(String, bool)], rows: &[&'a [Node]]) -> Vec<(String, Option<&'a Node>)> {
    rows.iter().flat_map(|row| names.iter().enumerate().map(move |(i, (column, whole))| (column.clone(), row.get(i).filter(|_| *whole)))).collect()
}

/// The assignments of a SET list, each column with the value written to it whole: `None` for a
/// column written in part (`tags[1]`, `point.x`), and for one a subquery's row assigns (`SET (a, b)
/// = (SELECT …)`), which may find no row.
fn assignments(list: &[Node]) -> Vec<(String, Option<&Node>)> {
    list.iter()
        .filter_map(|item| match item.node.as_ref() {
            Some(NodeEnum::ResTarget(rt)) => Some(rt),
            _ => None,
        })
        .map(|rt| {
            let val = rt.val.as_deref().filter(|_| rt.indirection.is_empty()).and_then(|val| match val.node.as_ref() {
                // A `*` among the row's fields moves every field after it to another column.
                Some(NodeEnum::MultiAssignRef(m)) => match m.source.as_deref().and_then(|s| s.node.as_ref()) {
                    Some(NodeEnum::RowExpr(r)) if !r.args.iter().any(spreads) => usize::try_from(m.colno - 1).ok().and_then(|i| r.args.get(i)),
                    _ => None,
                },
                _ => Some(val),
            });
            (rt.name.clone(), val)
        })
        .collect()
}

/// Whether every server reads the literal keys of a JSON read ([`string_literal`],
/// [`text_array`]) as they are written: strings with no backslash
/// ([`crate::literals::as_written`]) and no space outside ASCII, which an array's input keeps,
/// each bare or under one cast to the built-in `text` or `varchar`, with no length to cut a key to
/// and no type of a user's of the name to read it as ([`Trust::resolves`]).
fn keys_as_written(node: &Node, trust: &Trust) -> bool {
    match node.node.as_ref() {
        Some(NodeEnum::AConst(c)) => matches!(c.val.as_ref(), Some(protobuf::a_const::Val::Sval(s)) if crate::literals::as_written(&s.sval) && s.sval.chars().all(|c| c.is_ascii() || !c.is_whitespace())),
        Some(NodeEnum::AArrayExpr(a)) => a.elements.iter().all(|key| keys_as_written(key, trust)),
        Some(NodeEnum::TypeCast(t)) => {
            let built_in = |n: &protobuf::TypeName| n.typmods.is_empty() && builtin_name(&n.names).is_some_and(|name| n.names.len() == 2 || trust.resolves(Kind::Cast, &name, &[Operand::Unknown]).is_some());
            t.type_name.as_ref().is_some_and(built_in) && t.arg.as_deref().is_some_and(|arg| !matches!(arg.node, Some(NodeEnum::TypeCast(_))) && keys_as_written(arg, trust))
        }
        _ => false,
    }
}

/// Whether a node is what a read of JSON takes a step on ([`Reader::json_step`]): a column, or a
/// read of one that gives JSON, by an operator, a function or a subscript.
fn json_source(node: &Node) -> bool {
    match node.node.as_ref() {
        Some(NodeEnum::ColumnRef(_)) => true,
        Some(NodeEnum::AExpr(a)) => a.kind == protobuf::AExprKind::AexprOp as i32 && builtin_name(&a.name).is_some_and(|op| op == "->" || op == "#>"),
        Some(NodeEnum::FuncCall(f)) => builtin_name(&f.funcname).is_some_and(|name| POSTGRES_JSON_PATHS.contains(&name.as_str()) && !name.ends_with("_text")),
        Some(NodeEnum::AIndirection(i)) => i.indirection.iter().all(|n| matches!(&n.node, Some(NodeEnum::AIndices(x)) if !x.is_slice)),
        _ => false,
    }
}

/// Whether a statement subscripts a column (`doc['a']`, `tags[1]`), which reads JSON only where
/// the catalog's columns say it is `jsonb` ([`Reader::json_subscript`]).
pub fn subscripts(sql: &str) -> bool {
    use serde_json::Value;
    fn column(indirection: &Value) -> bool {
        let indices = |list: &Vec<Value>| list.iter().all(|n| n.pointer("/node/AIndices").is_some_and(|x| x.get("is_slice").and_then(Value::as_bool) != Some(true)));
        indirection.pointer("/arg/node/ColumnRef").is_some() && indirection.get("indirection").and_then(Value::as_array).is_some_and(indices)
    }
    fn walk(v: &Value) -> bool {
        match v {
            Value::Object(map) => map.iter().any(|(key, child)| (key == "AIndirection" && column(child)) || walk(child)),
            Value::Array(items) => items.iter().any(walk),
            _ => false,
        }
    }
    sql.contains('[') && *kept("infer::subscripts", sql, || crate::stack::run(|| crate::stack::view(sql).is_ok_and(|parsed| parsed.json().is_ok_and(walk))))
}

/// Whether narrowing needs the FROM's columns: a qualified read may be a field call,
/// even inside a CASE or an aggregate filter. A nested ON sees only part of the FROM,
/// so even bare names must be resolved there. A star needs the columns to expand it.
pub fn narrows_by_name(sql: &str) -> bool {
    *kept("infer::narrows_by_name", sql, || narrows_by_name_here(sql))
}

fn narrows_by_name_here(sql: &str) -> bool {
    fn qualified(v: &serde_json::Value) -> bool {
        match v {
            serde_json::Value::Object(map) => {
                map.get("ColumnRef").and_then(|c| c.get("fields")).and_then(serde_json::Value::as_array).is_some_and(|f| f.len() == 2)
                    || map.values().any(qualified)
            }
            serde_json::Value::Array(items) => items.iter().any(qualified),
            _ => false,
        }
    }
    let Ok(parsed) = crate::stack::view(sql) else { return false };
    if parsed.statement_json().is_some_and(qualified) {
        return true;
    }
    let Some(NodeEnum::SelectStmt(s)) = parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|n| n.node.as_ref()) else { return false };
    let mut quals = Vec::new();
    for item in &s.from_clause {
        inner_quals(item, &mut quals);
    }
    if quals.iter().any(|(join, _)| s.from_clause.len() != 1 || !std::ptr::eq(*join, &s.from_clause[0])) {
        return true;
    }
    (s.where_clause.is_some() || !quals.is_empty()) && s.target_list.iter().any(|t| matches!(t.node.as_ref(), Some(NodeEnum::ResTarget(rt)) if rt.val.as_deref().is_some_and(is_star)))
}

/// The columns a `*` or `name.*` of a SELECT's target list reads, as qualified references, where
/// its FROM shows them for certain ([`Level::star`]).
fn star_columns(c: &protobuf::ColumnRef, level: &Level) -> Option<Vec<protobuf::ColumnRef>> {
    let qualifier = match c.fields.as_slice() {
        [_] => None,
        [name, _] => Some(last_string(std::slice::from_ref(name))?),
        _ => return None,
    };
    let string = |s: &str| Node { node: Some(NodeEnum::String(protobuf::String { sval: s.to_string() })) };
    let columns = level.star(qualifier.as_deref())?;
    Some(columns.into_iter().map(|(item, column)| protobuf::ColumnRef { fields: vec![string(&item), string(&column)], location: -1 }).collect())
}

fn is_star(node: &Node) -> bool {
    match node.node.as_ref() {
        Some(NodeEnum::ColumnRef(c)) => c.fields.last().is_some_and(|f| matches!(f.node.as_ref(), Some(NodeEnum::AStar(_)))),
        _ => false,
    }
}

/// Whether a target is `(row).*`, which expands to the columns of the row's type.
fn expands(node: &Node) -> bool {
    matches!(node.node.as_ref(), Some(NodeEnum::AIndirection(i)) if i.indirection.iter().any(|n| matches!(n.node, Some(NodeEnum::AStar(_)))))
}

/// A string literal, bare or cast to `text` or `varchar`: one key of `->`. A cast to anything
/// else is not one (`'0'::int` indexes an array).
fn string_literal(node: &Node) -> Option<String> {
    match node.node.as_ref() {
        Some(NodeEnum::AConst(c)) => match c.val.as_ref() {
            Some(protobuf::a_const::Val::Sval(s)) => Some(s.sval.clone()),
            _ => None,
        },
        Some(NodeEnum::TypeCast(t)) => {
            let name = t.type_name.as_ref()?;
            let target = scalar_name(name)?;
            if target != "text" && target != "varchar" {
                return None;
            }
            string_literal(t.arg.as_deref()?).filter(|key| !cuts(name, std::slice::from_ref(key)))
        }
        _ => None,
    }
}

/// The keys of `#>`: a text array literal (`'{a,b}'`, cast to `text[]` or not), or `ARRAY[…]` of
/// string literals.
fn text_array(node: &Node) -> Option<Vec<String>> {
    match node.node.as_ref() {
        Some(NodeEnum::AConst(c)) => match c.val.as_ref() {
            Some(protobuf::a_const::Val::Sval(s)) => array_literal(&s.sval),
            _ => None,
        },
        Some(NodeEnum::AArrayExpr(a)) => a.elements.iter().map(string_literal).collect(),
        Some(NodeEnum::TypeCast(t)) => {
            let name = t.type_name.as_ref().filter(|n| n.array_bounds.len() == 1)?;
            let target = builtin_name(&name.names)?;
            if target != "text" && target != "varchar" {
                return None;
            }
            text_array(t.arg.as_deref()?).filter(|keys| !cuts(name, keys))
        }
        _ => None,
    }
}

/// Whether a cast to a string type cuts one of `keys` to its length: `'ab'::varchar(1)` is `a`.
fn cuts(ty: &protobuf::TypeName, keys: &[String]) -> bool {
    let length = match ty.typmods.as_slice() {
        [] => return false,
        [Node { node: Some(NodeEnum::AConst(protobuf::AConst { val: Some(protobuf::a_const::Val::Ival(length)), .. })) }] => length.ival,
        _ => return true,
    };
    keys.iter().any(|key| usize::try_from(length).is_ok_and(|length| key.chars().count() > length))
}

/// The elements of a one-dimensional array literal, as Postgres reads its input: `{a, "b c"}`,
/// a quoted element taking a backslash's next character as it is and an unquoted one trimmed.
/// `None` for a NULL element, an empty unquoted one, nesting, explicit bounds or anything else
/// the reading would doubt.
fn array_literal(text: &str) -> Option<Vec<String>> {
    let inner = text.trim().strip_prefix('{')?.strip_suffix('}')?;
    let mut out = Vec::new();
    if inner.trim().is_empty() {
        return Some(out);
    }
    let mut chars = inner.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        let mut element = String::new();
        if chars.next_if_eq(&'"').is_some() {
            loop {
                match chars.next()? {
                    '\\' => element.push(chars.next()?),
                    '"' => break,
                    c => element.push(c),
                }
            }
            while chars.next_if(|c| c.is_whitespace()).is_some() {}
        } else {
            while let Some(c) = chars.next_if(|c| *c != ',') {
                match c {
                    '{' | '}' | '"' | '\\' => return None,
                    c => element.push(c),
                }
            }
            element.truncate(element.trim_end().len());
            if element.is_empty() || element.eq_ignore_ascii_case("null") {
                return None;
            }
        }
        out.push(element);
        match chars.next() {
            None => return Some(out),
            Some(',') => {}
            Some(_) => return None,
        }
    }
}

fn reads_leaf(expr: &Expr) -> bool {
    match expr {
        Expr::Leaf(_) | Expr::Row(..) | Expr::TypedAs(..) => true,
        Expr::Nullable(inner) => reads_leaf(inner),
        Expr::NullWith(inner, beside) => reads_leaf(inner) || reads_leaf(beside),
        Expr::Every(operands, _) | Expr::Any(operands, _) => operands.iter().any(reads_leaf),
        Expr::Guarded(inner, _) | Expr::NotJsonb(inner) | Expr::NotJsonbItems(inner) | Expr::Narrowed(inner) | Expr::NotRow(inner, _) | Expr::CastsToPath(inner, _) | Expr::Unnested(inner) => reads_leaf(inner),
        Expr::JsonPath { base, .. } => reads_leaf(base),
        Expr::Array { items, .. } => items.iter().any(reads_leaf),
        Expr::NonNull(_) | Expr::Unknown | Expr::Unread(_) => false,
        Expr::Call(call) => call.args.iter().any(reads_leaf),
        Expr::Trusted(t) => t.reads_leaf(),
        Expr::Converted(c) => reads_leaf(&c.values),
    }
}

/// SQLite's `?n` as `$n`, outside strings, quoted identifiers, and comments. The build's rewrite
/// only ever writes the numbered form.
pub fn dollar_placeholders(sql: &str) -> String {
    let b = sql.as_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0;
    let mut copied = 0;
    while i < b.len() {
        match b[i] {
            b'\'' | b'"' | b'`' | b'[' => {
                let close = if b[i] == b'[' { b']' } else { b[i] };
                i += 1;
                while i < b.len() && b[i] != close {
                    i += 1;
                }
                i += 1;
            }
            b'-' if b.get(i + 1) == Some(&b'-') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i < b.len() && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) {
                    i += 1;
                }
                i += 2;
            }
            b'?' if b.get(i + 1).is_some_and(u8::is_ascii_digit) => {
                out.push_str(&sql[copied..i]);
                out.push('$');
                i += 1;
                copied = i;
            }
            _ => i += 1,
        }
    }
    out.push_str(&sql[copied.min(sql.len())..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each built-in of [`POSTGRES_NO_ARGUMENT_NEVER_NULL`] that the server `REYLO_TEST_PG` names
    /// has returns the type the engine gives it, held to `pg_proc` (skipped where it is not set): a
    /// release's own function, such as `pg_numa_available()`, is absent from an older server.
    #[test]
    fn each_no_argument_built_in_returns_its_type_in_the_catalog() {
        let names: &[&str] = POSTGRES_NO_ARGUMENT_NEVER_NULL;
        assert_eq!(names.len(), NO_ARGUMENT_TYPES.len());
        let Ok(url) = std::env::var("REYLO_TEST_PG") else {
            eprintln!("skipped: REYLO_TEST_PG is not set");
            return;
        };
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
        runtime.block_on(async {
            let (client, connection) = tokio_postgres::connect(&url, tokio_postgres::NoTls).await.expect("the test server");
            let _connection = tokio::spawn(connection);
            let listed: Vec<String> = names.iter().map(|n| n.to_string()).collect();
            let rows = client
                .query(
                    "select p.proname::pg_catalog.text, p.prorettype::pg_catalog.int8 from pg_catalog.pg_proc p where p.pronamespace = 'pg_catalog'::pg_catalog.regnamespace and p.pronargs = 0 and p.prokind = 'f' and not p.proretset and p.proname = any($1)",
                    &[&listed],
                )
                .await
                .expect("pg_proc");
            assert!(rows.iter().any(|row| row.get::<_, String>(0) == "pg_current_snapshot"), "the server has no pg_current_snapshot()");
            for row in rows {
                let (name, returns) = (row.get::<_, String>(0), row.get::<_, i64>(1));
                assert_eq!(no_argument_never_null(&name).map(i64::from), Some(returns), "the type {name}() returns");
            }
        });
    }

    #[test]
    fn a_target_that_makes_a_uuid_has_its_version() {
        let trust = Trust::default();
        assert_eq!(uuid_versions("select gen_random_uuid() as a, uuidv4(), uuidv7(), pg_catalog.uuidv7('1 day'::interval), id from t", &trust), Some(vec![Some(4), Some(4), Some(7), Some(7), None]));
        // A RETURNING list, where the column a default wrote may hold any UUID.
        assert_eq!(uuid_versions("insert into t (name) values ('a') returning id, uuidv7() as made", &trust), Some(vec![None, Some(7)]));
        // A `*` makes no UUID, and an aggregate or a cast of one makes none whole.
        assert_eq!(uuid_versions("select * from t", &trust), Some(vec![None]));
        // A call of one argument over a row is that row's column of the name.
        assert_eq!(uuid_versions("select uuidv7(t), uuidv7(t.created), uuidv7(now(1)), uuidv7(x + 1), uuidv7(interval '1 day'), uuidv7('1 day') from t", &trust), Some(vec![None, None, None, None, Some(7), Some(7)]));
        // A parameter is a shift only where the describe types it `interval`.
        assert_eq!(uuid_versions("select uuidv7($1)", &Trust { param_types: vec![oid::INTERVAL], ..Trust::default() }), Some(vec![Some(7)]));
        assert_eq!(uuid_versions("select uuidv7($1)", &Trust { param_types: vec![16500], ..Trust::default() }), Some(vec![None]));
        assert_eq!(uuid_versions("select uuidv7($1)", &trust), Some(vec![None]));
        // A composite's `*` may expand to no column at all.
        assert_eq!(uuid_versions("select (null::empty).*, uuidv7(), (w).* from w", &trust), Some(vec![None, Some(7), None]));
        assert_eq!(uuid_versions("select uuidv7() union all select uuidv7()", &trust), None);
        assert_eq!(uuid_versions("select min(uuidv7()), uuidv7()::text, coalesce(id, uuidv7()) from t", &trust), Some(vec![None, None, None]));
        // A name a user also defined proves nothing: pgcrypto's own `gen_random_uuid()` among them.
        let shadowed = Trust { shadowed: HashSet::from(["gen_random_uuid".to_string()]), ..Trust::default() };
        assert_eq!(uuid_versions("select gen_random_uuid(), uuidv7()", &shadowed), Some(vec![None, Some(7)]));
    }

    /// The plan over a catalog of the tables the tests name in a scalar subquery.
    fn plan(sql: &str, dialect: Dialect, trust: &Trust) -> Plan {
        let columns: Columns = [("todos", vec!["id", "owner_id", "title", "n"]), ("owners", vec!["id", "name"])].into_iter().collect();
        super::plan(sql, dialect, trust, &columns)
    }

    fn pg(sql: &str) -> Plan {
        plan(sql, Dialect::Postgres, &Trust::default())
    }

    /// [`pg`] over a catalog of these tables' columns.
    fn pg_over(sql: &str, tables: &[(&str, &[&str])]) -> Plan {
        let columns: Columns = tables.iter().map(|(table, names)| (*table, names.to_vec())).collect();
        super::plan(sql, Dialect::Postgres, &Trust::default(), &columns)
    }

    fn lite(sql: &str) -> Plan {
        plan(sql, Dialect::Sqlite, &Trust::default())
    }

    /// The trust check of a catalog with no object of a user's, whose row types have the attributes
    /// named here among the names the rules read.
    fn answered(attributes: &[&str]) -> Trust {
        use crate::resolution::{Overloads, Shared};
        use serde_json::{json, Value};
        let rows: Vec<Vec<Value>> = attributes.iter().map(|a| vec![json!("column"), json!(a), Value::Null, Value::Null, Value::Null]).collect();
        let mut trust = Trust::default();
        trust.overloads = Some(Shared(std::sync::Arc::new(Overloads::read(&rows, &mut trust.shadowed))));
        trust
    }

    #[test]
    fn a_statement_s_own_rows_have_the_columns_its_from_items_show() {
        let fields = |sql: &str| row_fields(&serde_json::to_value(&crate::stack::parse(sql).unwrap().protobuf).unwrap());
        let f = fields("WITH w (every) AS (SELECT 1) SELECT sum(x) AS total, max(y) FROM (SELECT a AS sum, b FROM t) s, generate_series(1, 2) g (bit_or), LATERAL (SELECT avg(c) FROM u) v, (SELECT n FROM t) q (bool_and), t AS x (bool_or), (t JOIN u USING (id)) AS j (min)");
        for name in ["every", "sum", "b", "bit_or", "generate_series", "g", "avg", "c", "bool_and", "bool_or", "min"] {
            assert!(f.contains(name), "{name}");
        }
        // The top statement's own targets name no row the statement reads.
        assert!(!f.contains("total") && !f.contains("max") && !f.contains("x"));
        assert!(fields("WITH d AS (DELETE FROM t RETURNING min(1) OVER () , id AS bool_and) SELECT 1").contains("bool_and"));
        assert!(fields("SELECT sum(n) FROM t").is_empty());
    }

    #[test]
    fn a_set_operation_s_rows_have_the_columns_of_each_of_its_arms() {
        let fields = |sql: &str| row_fields(&serde_json::to_value(&crate::stack::parse(sql).unwrap().protobuf).unwrap());
        // Every arm a FROM or a WITH reads names its columns: one in parentheses, one of another
        // operation, and an unnamed target by every name in it.
        let f = fields("WITH w AS (SELECT 1 AS a UNION (SELECT b FROM t INTERSECT SELECT 2 AS c) EXCEPT SELECT t.d FROM t) SELECT * FROM (SELECT 1 AS e UNION ALL SELECT 2 AS f) s, w");
        for name in ["a", "b", "c", "t", "d", "e", "f"] {
            assert!(f.contains(name), "{name}");
        }
        // However many arms a chain of them has.
        let arms: Vec<String> = (0..300).map(|i| format!("SELECT {i} AS c{i}")).collect();
        let f = fields(&format!("SELECT * FROM ({}) u", arms.join(" UNION ALL ")));
        assert!((0..300).all(|i| f.contains(&format!("c{i}"))));
    }

    /// The first column's answer with no leaf probe.
    fn first(p: &Plan) -> Fact {
        resolve(p.head[0].as_ref().expect("a claim"), None)
    }

    fn col(nullable: bool, type_oid: u32) -> DescribedColumn {
        DescribedColumn { name: "a".into(), type_oid, typmod: -1, type_name: String::new(), nullable, nullable_items: None, distinct_items: false, nested: None, values: None, document: None, document_unsure: false, non_finite: Default::default(), facts: Default::default(), whole_row: false, own_row: false }
    }

    #[test]
    fn a_count_is_never_null_and_other_aggregates_are() {
        assert_eq!(first(&pg("SELECT count(*) AS n FROM todos")), Fact { non_null: true, type_oid: Some(oid::INT8) });
        assert!(first(&pg("SELECT count(t.id) FROM todos t GROUP BY t.owner_id")).non_null);
        assert!(first(&pg("SELECT count(DISTINCT t.id) FILTER (WHERE t.done) FROM todos t")).non_null);
        assert!(first(&pg("SELECT count(*) OVER (ORDER BY id ROWS BETWEEN 5 FOLLOWING AND 6 FOLLOWING) FROM todos")).non_null);
        // Every other aggregate is NULL over no rows.
        for sql in ["SELECT sum(n) FROM t", "SELECT max(n) FROM t", "SELECT min(n) FROM t", "SELECT avg(n) FROM t", "SELECT json_agg(n) FROM t"] {
            assert!(!first(&pg(sql)).non_null, "{sql}");
        }
        // A count cast keeps the count's answer.
        assert!(first(&pg("SELECT CAST(count(*) AS integer) AS total FROM todos")).non_null);
        assert!(first(&pg("SELECT count(*)::int FROM todos")).non_null);
    }

    #[test]
    fn an_aggregate_of_groups_that_hold_a_row_is_null_only_as_its_argument_is() {
        let non_null = |sql: &str| first(&pg(sql)).non_null;
        for sql in [
            // No FROM is one row, and so are a VALUES list, an aggregate with no GROUP BY, and an
            // outer join's preserved side.
            "SELECT json_agg(1)",
            "SELECT sum(1) GROUP BY ()",
            // A set-returning call the GROUP BY does not name runs after the grouping.
            "SELECT json_agg(x), generate_series(1, 2) FROM (VALUES (1)) v (x) GROUP BY ()",
            "SELECT json_agg(x), generate_series(1, 2) AS g, x AS k FROM (VALUES (1)) v (x) GROUP BY ROLLUP (k, 3)",
            "SELECT json_agg(x), generate_series(1, 2), x FROM (VALUES (1)) v (x) GROUP BY ROLLUP (x)",
            "SELECT json_agg(x) FROM (VALUES (1), (2)) v (x)",
            "SELECT json_agg(x) FROM (VALUES (1), (2)) v (x) GROUP BY ROLLUP (x)",
            "SELECT json_agg(x) FROM (SELECT count(*) AS x FROM todos) c",
            "SELECT json_agg(x) FROM (SELECT count(*) AS x FROM todos WHERE n > 1) c",
            "SELECT json_agg(x) FROM (VALUES (1)) v (x) LEFT JOIN todos t ON t.id = v.x",
            "SELECT json_agg(x) FROM todos t RIGHT JOIN (VALUES (1)) v (x) ON t.id = v.x",
            "SELECT json_agg(x) FROM (VALUES (1)) v (x) CROSS JOIN (SELECT 2 AS y LIMIT 1) w",
            "SELECT json_agg(x) FROM (VALUES (1)) v (x), LATERAL (SELECT v.x + 1 AS y) l",
            "WITH v (x) AS (VALUES (1)), w AS (SELECT x FROM v) SELECT json_agg(x) FROM w",
            "WITH todos (n) AS (VALUES (1)) SELECT json_agg(n) FROM todos",
            // A HAVING that keeps only groups that count a row.
            "SELECT json_agg(n) FROM todos HAVING count(*) > 0",
            "SELECT json_agg(n) FROM todos HAVING 0 < count(n) AND max(n) > 1",
            "SELECT json_agg(n) FROM todos HAVING count(*) > 5 OR count(DISTINCT n) >= 1",
            "SELECT json_agg(n) FROM todos HAVING count(*) FILTER (WHERE n > 1) <> 0",
            "SELECT json_agg(n) FROM todos HAVING count(*) BETWEEN SYMMETRIC 5 AND 1",
            "SELECT json_agg(n) FROM todos HAVING pg_catalog.count(*) OPERATOR(pg_catalog.=) 2",
            "SELECT json_agg(n) FROM todos GROUP BY ROLLUP (n) HAVING count(*) > 0",
            // An aggregate of the query around a subquery has that query's rows.
            "SELECT (SELECT json_agg(t.n)) FROM todos t GROUP BY t.owner_id",
            "SELECT (SELECT json_agg(t.n)) FROM todos t HAVING count(*) > 0",
        ] {
            assert!(non_null(sql), "{sql}");
        }
        for sql in [
            "SELECT json_agg(n) FROM todos",
            "SELECT json_agg(1) WHERE $1",
            "SELECT json_agg(n) FROM todos GROUP BY ROLLUP (n)",
            "SELECT json_agg(x) FROM (VALUES (1)) v (x) WHERE x > 0",
            "SELECT json_agg(x) FROM (SELECT 1 AS x OFFSET 1) s",
            "SELECT json_agg(x) FROM (SELECT 1 AS x LIMIT $1) s",
            "SELECT json_agg(x) FROM (SELECT generate_series(1, 0) AS x) s",
            "SELECT json_agg(x) FROM (SELECT 1 AS x FROM todos) s",
            "SELECT json_agg(x) FROM (SELECT 1 AS x HAVING count(*) > 1) s",
            "SELECT json_agg(x) FROM (VALUES (1)) v (x) JOIN (VALUES (2)) w (y) ON x = y",
            "SELECT json_agg(x) FROM (VALUES (1)) v (x) RIGHT JOIN todos t ON true",
            "SELECT json_agg(x) FROM (SELECT 1 AS x UNION ALL SELECT 2) s",
            // A set-returning call a GROUP BY reads runs before the grouping, and may leave no row.
            "SELECT json_agg(x) FROM (VALUES (1)) v (x) GROUP BY ROLLUP (generate_series(1, 0))",
            "SELECT json_agg(x), generate_series(1, 0) AS g FROM (VALUES (1)) v (x) GROUP BY GROUPING SETS ((), (2))",
            "SELECT json_agg(y) FROM (SELECT 1 AS y FROM (VALUES (1)) v (x) GROUP BY generate_series(1, 0)) s",
            "SELECT json_agg(x), generate_series(1, 0) AS g FROM (VALUES (1)) v (x) GROUP BY ROLLUP (g)",
            "SELECT json_agg(x), (regexp_matches('abc', '([0-9]+)'))[1] FROM (VALUES (1)) v (x) GROUP BY ROLLUP (regexp_matches)",
            "SELECT json_agg(x), (regexp_matches('abc', '([0-9]+)'))[1]::int FROM (VALUES (1)) v (x) GROUP BY ROLLUP (regexp_matches)",
            "WITH todos (n) AS (VALUES (1)) SELECT json_agg(n) FROM public.todos",
            "WITH RECURSIVE v (x) AS (VALUES (1)) SELECT json_agg(x) FROM v",
            "SELECT json_agg(n) FROM todos HAVING count(*) >= 0",
            "SELECT json_agg(n) FROM todos HAVING count(*) > -1",
            "SELECT json_agg(n) FROM todos HAVING count(*) <> 1",
            "SELECT json_agg(n) FROM todos HAVING count(*) = 0",
            "SELECT json_agg(n) FROM todos HAVING count(*) > $1",
            "SELECT json_agg(n) FROM todos HAVING NOT count(*) > 0",
            "SELECT json_agg(n) FROM todos HAVING count(*) > 0 OR max(n) IS NULL",
            "SELECT json_agg(n) FROM todos HAVING count(*) BETWEEN 0 AND 10",
            "SELECT json_agg(n) FROM todos HAVING sum(n) > 0",
            "SELECT json_agg(n) FILTER (WHERE n > 0) FROM todos GROUP BY n",
            // An aggregate of the query around a subquery has that query's rows, whatever the
            // subquery's own groups hold, and a count of that query's counts its rows.
            "SELECT (SELECT json_agg(t.n)) FROM todos t",
            "SELECT (SELECT json_agg(t.n) FROM (VALUES (1)) v (x) LIMIT 1) FROM todos t",
            // `max(o.id)` is the statement's aggregate, one value per row of `todos`, which may
            // have none.
            "SELECT (SELECT json_agg(s.x) FROM (SELECT max(o.id) AS x FROM todos) s) FROM owners o",
        ] {
            assert!(!non_null(sql), "{sql}");
        }
        // An array subquery's elements are its own groups' aggregates.
        let elements = |sql: &str| match pg(sql).head[0].as_ref() {
            Some(Expr::Array { items, .. }) => resolve(&items[0], None).non_null,
            other => panic!("{sql}: {other:?}"),
        };
        assert!(elements("SELECT ARRAY(SELECT json_agg(t.n) FROM todos t GROUP BY t.owner_id)"));
        assert!(elements("SELECT ARRAY(SELECT json_agg(t.n) FROM todos t HAVING count(*) > 0)"));
        assert!(!elements("SELECT ARRAY(SELECT json_agg(t.n) FROM todos t)"));
        assert!(!elements("SELECT ARRAY(SELECT json_agg(t.n) FROM todos t HAVING count(o.id) > 0) FROM owners o GROUP BY o.id"));
        // A drafted SELECT may leave out the WHERE of the query it reads for, so only its GROUP BY
        // counts. A subquery in it is as the author wrote it, but for an aggregate of a query
        // around, which the drafted FROM may hold.
        let drafted = Trust { drafted: Some(false), ..Trust::default() };
        let drafted = |sql: &str| first(&plan(sql, Dialect::Postgres, &drafted)).non_null;
        assert!(drafted("SELECT json_agg(n) FROM todos GROUP BY owner_id"));
        assert!(drafted("SELECT (SELECT json_agg(x) FROM (VALUES (1), (2)) v (x))"));
        assert!(!drafted("SELECT json_agg(x) FROM (VALUES (1), (2)) v (x)"));
        assert!(!drafted("SELECT (SELECT json_agg(t.n)) FROM todos t GROUP BY t.owner_id"));
        // Its drafter's word stands for its own aggregates' groups.
        let held = Trust { drafted: Some(true), ..Trust::default() };
        assert!(first(&plan("SELECT json_agg(x) FROM (VALUES (1)) v (x) WHERE x > 5", Dialect::Postgres, &held)).non_null);
        // A chain of WITH queries each read twice by the next is proven once per query.
        let chain: Vec<String> = (1..64).map(|i| format!("w{i} AS (SELECT 1 AS x FROM w{} a, w{} b)", i - 1, i - 1)).collect();
        assert!(non_null(&format!("WITH w0 AS (VALUES (1)), {} SELECT json_agg(1) FROM w63", chain.join(", "))));
        // A `count` or a comparison a user also defined proves nothing.
        for name in ["count", ">"] {
            let shadowed = Trust { shadowed: HashSet::from([name.to_string()]), ..Trust::default() };
            assert!(!first(&plan("SELECT json_agg(n) FROM todos HAVING count(*) > 0", Dialect::Postgres, &shadowed)).non_null, "{name}");
        }
    }

    #[test]
    fn literals_are_non_null_and_null_is_not() {
        assert!(first(&pg("SELECT 'ok'")).non_null);
        assert!(first(&pg("SELECT 1")).non_null);
        assert!(first(&pg("SELECT true")).non_null);
        assert!(!first(&pg("SELECT NULL")).non_null);
        assert!(!first(&pg("SELECT NULL::int")).non_null);
        assert_eq!(first(&lite("SELECT 'ok'")).type_oid, Some(oid::TEXT));
        assert_eq!(first(&lite("SELECT 1")).type_oid, Some(oid::INT4));
        assert_eq!(first(&lite("SELECT 9999999999")).type_oid, Some(oid::INT8));
        assert_eq!(first(&lite("SELECT 1.5")).type_oid, Some(oid::FLOAT8));
        assert_eq!(first(&lite("SELECT true")).type_oid, Some(oid::BOOL));
    }

    #[test]
    fn coalesce_needs_one_non_null_argument_and_case_needs_every_branch() {
        assert!(first(&pg("SELECT coalesce(NULL, 0)")).non_null);
        assert!(!first(&pg("SELECT coalesce(NULL, NULL::int)")).non_null);
        assert!(first(&pg("SELECT CASE WHEN true THEN 1 ELSE 2 END")).non_null);
        assert!(!first(&pg("SELECT CASE WHEN true THEN 1 ELSE NULL END")).non_null);
        // No `ELSE` is `ELSE NULL`.
        assert!(!first(&pg("SELECT CASE WHEN true THEN 1 END")).non_null);
        assert!(!first(&pg("SELECT CASE 1 WHEN 1 THEN 'a' END")).non_null);
    }

    #[test]
    fn greatest_and_least_need_one_non_null_argument_on_postgres_alone() {
        assert!(first(&pg("SELECT greatest(NULL, 0)")).non_null);
        assert!(first(&pg("SELECT least(1, NULL, 2)")).non_null);
        assert!(!first(&pg("SELECT greatest(NULL::int, NULL)")).non_null);
        // Quoted, the name can only be a user's function, which proves nothing.
        assert!(!first(&pg("SELECT \"greatest\"(NULL, 0)")).non_null);
        // MySQL's are NULL where any argument is.
        let mysql = plan("SELECT greatest(NULL, 0)", Dialect::Mysql, &Trust::default());
        assert!(mysql.head[0].as_ref().is_none_or(|e| !resolve(e, None).non_null));
    }

    #[test]
    fn tests_and_exists_are_never_null_and_nullif_is_not_an_operator() {
        assert!(first(&pg("SELECT EXISTS (SELECT 1 FROM todos)")).non_null);
        assert!(first(&pg("SELECT NULL IS NULL")).non_null);
        assert!(first(&pg("SELECT NULL::bool IS NOT TRUE")).non_null);
        assert!(first(&pg("SELECT NULL IS DISTINCT FROM 1")).non_null);
        assert!(!first(&pg("SELECT nullif(1, 1)")).non_null);
        assert!(!first(&pg("SELECT 1 IN (1, NULL)")).non_null);
        // LIKE, ILIKE, SIMILAR TO and the regular expressions are operators the parse marks apart.
        assert!(first(&pg("SELECT 'a' LIKE 'b'")).non_null);
        assert!(first(&pg("SELECT 'a' NOT ILIKE 'b'")).non_null);
        assert!(first(&pg("SELECT 'a' SIMILAR TO 'b'")).non_null);
        assert!(first(&pg("SELECT 'a' LIKE 'b!%' ESCAPE '!'")).non_null);
        assert!(!first(&pg("SELECT NULL::text LIKE 'b'")).non_null);
        // The prefix operators of the set, and `#`, whose geometric overloads are NULL where
        // nothing intersects, left out.
        assert!(first(&pg("SELECT |/ 4.0::float8")).non_null);
        assert!(first(&pg("SELECT ~ 5")).non_null);
        assert!(!first(&pg("SELECT 5 # 3")).non_null);
        assert!(!first(&pg("SELECT '{\"a\": 1}'::jsonb ->> 'b'")).non_null);
    }

    #[test]
    fn operators_are_non_null_on_non_null_operands() {
        assert!(first(&pg("SELECT 1 + 2 * 3")).non_null);
        assert!(first(&pg("SELECT 'a' || 'b'")).non_null);
        assert!(first(&pg("SELECT 1 <> 2 AND NOT false")).non_null);
        assert!(first(&pg("SELECT -1")).non_null);
        assert!(!first(&pg("SELECT 1 + NULL")).non_null);
        // Only built-in names: a qualified operator is somebody else's.
        assert!(!first(&pg("SELECT 1 OPERATOR(myschema.+) 2")).non_null);
        assert!(first(&pg("SELECT 1 OPERATOR(pg_catalog.+) 2")).non_null);
        // `!=` parses as `<>`.
        assert!(first(&pg("SELECT 1 != 2")).non_null);
    }

    #[test]
    fn a_function_total_for_some_overloads_needs_its_first_arguments_type() {
        const INT4RANGE: u32 = 3904;
        let one = |sql: &str, leaves: &[DescribedColumn]| resolve(pg(sql).head[0].as_ref().expect("a claim"), Some(leaves)).non_null;
        // `lower` and `upper` of an empty or unbounded range are NULL; of a string they never are.
        assert!(one("SELECT lower(a) FROM t", &[col(false, oid::TEXT)]));
        assert!(one("SELECT upper(a) FROM t", &[col(false, oid::VARCHAR)]));
        assert!(!one("SELECT lower(a) FROM t", &[col(false, INT4RANGE)]));
        assert!(!one("SELECT upper(a) FROM t", &[col(false, oid::UNKNOWN)]), "a type the build cannot name proves nothing");
        assert!(!one("SELECT lower(a) FROM t", &[col(true, oid::TEXT)]));
        // A cast and a concatenation of strings name their type.
        assert!(one("SELECT lower(a::text) FROM t", &[col(false, INT4RANGE)]));
        assert!(one("SELECT lower(a || '!') FROM t", &[col(false, oid::TEXT)]));
        assert!(!one("SELECT lower(a || b) FROM t", &[col(false, oid::TEXT), col(false, oid::JSONB)]));
        // `to_char` of a number never answers NULL, of a timestamp or an interval it can.
        assert!(one("SELECT to_char(a, '999') FROM t", &[col(false, oid::NUMERIC)]));
        assert!(!one("SELECT to_char(a, 'YYYY') FROM t", &[col(false, oid::TIMESTAMP)]));
        // `date_part` and `extract` of 'infinity' are NULL for every field.
        assert!(!one("SELECT date_part('day', a) FROM t", &[col(false, oid::TIMESTAMP)]));
        assert!(!one("SELECT extract(month FROM a) FROM t", &[col(false, oid::DATE)]));
        // `concat_ws` skips a NULL value and answers NULL for a NULL separator.
        assert!(one("SELECT concat_ws(',', a, 'x') FROM t", &[col(true, oid::TEXT)]));
        assert!(!one("SELECT concat_ws(a, 'x') FROM t", &[col(true, oid::TEXT)]));
        assert!(one("SELECT concat_ws(a, 'x') FROM t", &[col(false, oid::TEXT)]));
        // `concat(VARIADIC NULL::text[])` is NULL.
        assert!(!one("SELECT concat(VARIADIC a) FROM t", &[col(false, oid::TEXT)]));
    }

    #[test]
    fn an_arrays_elements_are_nullable_only_where_the_statement_builds_it_from_a_nullable_value() {
        let claim = |sql: &str| pg(sql).head[0].clone().expect("a claim");
        let is_array = |t: u32| t == 1009;
        let items = |sql: &str, leaves: &[DescribedColumn]| items_nullable(&claim(sql), Some(leaves), &is_array);
        assert_eq!(items("SELECT ARRAY[a, 'x'] FROM t", &[col(false, oid::TEXT)]), Some(false));
        assert_eq!(items("SELECT ARRAY[a, 'x'] FROM t", &[col(true, oid::TEXT)]), Some(true));
        assert_eq!(items("SELECT array_agg(a) FROM t GROUP BY b", &[col(false, oid::TEXT)]), Some(false));
        assert_eq!(items("SELECT array_agg(a) FROM t GROUP BY b", &[col(true, oid::TEXT)]), Some(true));
        // With no group the array may be NULL, and its elements are still the argument's values.
        assert_eq!(items("SELECT array_agg(a) FROM t", &[col(false, oid::TEXT)]), Some(false));
        assert!(!resolve(&claim("SELECT array_agg(a) FROM t"), Some(&[col(false, oid::TEXT)])).non_null);
        assert_eq!(items("SELECT coalesce(array_agg(a), '{}') FROM t", &[col(false, oid::TEXT)]), Some(false));
        assert_eq!(items("SELECT coalesce(array_agg(a), '{NULL}') FROM t", &[col(false, oid::TEXT)]), Some(true));
        // A nested constructor's elements are the result's; an array element's are not known.
        assert_eq!(items("SELECT ARRAY[ARRAY[a], ARRAY['x']] FROM t", &[col(true, oid::TEXT)]), Some(true));
        assert_eq!(items("SELECT array_agg(a) FROM t", &[col(false, 1009)]), None);
        // A column's array, an operator over one and ARRAY(SELECT …) are not built here, and are T[].
        assert_eq!(items("SELECT tags || ARRAY['x'] FROM t", &[col(false, 1009)]), None);
        assert_eq!(items("SELECT ARRAY(SELECT a FROM t) AS x", &[]), None);
        // Nor is an array built inside a scalar subquery, whose columns the leaf probe over the
        // outer FROM cannot read: `p.id` is a key, and its elements are T[] as a column's are.
        assert_eq!(items("SELECT (SELECT array_agg(p.id) FROM posts p WHERE p.user_id = u.id) AS x FROM users u", &[]), None);
        assert_eq!(items("SELECT (SELECT ARRAY[p.id, NULL] FROM posts p LIMIT 1) AS x FROM users u", &[]), Some(true));
        // The literal is still text where it stands for text.
        assert_eq!(resolve(&claim("SELECT '{x}' AS a"), None), Fact { non_null: true, type_oid: Some(oid::TEXT) });
        // `||`, `array_append` and `array_prepend` add a value that is no array as one element,
        // NULL where it is; a literal beside an array is an array, and one in a CASE is text.
        assert_eq!(items("SELECT ARRAY['a'] || '{x}'", &[]), Some(false));
        assert_eq!(items("SELECT ARRAY['a'] || '{NULL}'", &[]), Some(true));
        assert_eq!(items("SELECT ARRAY['a', 'b'] || CASE WHEN id > 1 THEN '{x}' END FROM t", &[]), Some(true));
        assert_eq!(items("SELECT array_append(ARRAY[a], a) FROM t", &[col(false, oid::INT4), col(true, oid::INT4)]), Some(true));
        assert_eq!(items("SELECT array_append(ARRAY[a], a) FROM t", &[col(false, oid::INT4), col(false, oid::INT4)]), None);
        assert_eq!(items("SELECT array_prepend(a, ARRAY[1]) FROM t", &[col(true, oid::INT4)]), Some(true));
        // An element of no type the build names may be NULL, though it is made of arrays.
        assert_eq!(items("SELECT array_append(ARRAY[a], CASE WHEN a > 0 THEN cardinality(ARRAY[a]) END) FROM t", &[col(false, oid::INT4), col(false, oid::INT4), col(false, oid::INT4)]), None);
        // A cast keeps its operand's elements, but where it takes a JSON null to NULL: on
        // PostgreSQL 18 `ARRAY['null'::jsonb]::int[]` is `{NULL}`.
        assert_eq!(items("SELECT ARRAY[1]::text[]", &[]), Some(false));
        assert_eq!(items("SELECT ARRAY[1, 2]::int8[]", &[]), Some(false));
        assert_eq!(items("SELECT ARRAY[]::int8[]", &[]), Some(false));
        assert_eq!(items("SELECT ARRAY[NULL::int]::int8[]", &[]), Some(true));
        assert_eq!(items("SELECT ARRAY['null'::jsonb]::int[]", &[]), Some(true));
        assert_eq!(items("SELECT ARRAY[ARRAY['1'::jsonb]]::int[]", &[]), Some(true));
        assert_eq!(items("SELECT ARRAY['null'::jsonb]::text[]", &[]), Some(false));
        // The cast before it decides what the elements are, not what that cast was given.
        assert_ne!(items("SELECT ARRAY[a]::jsonb[]::int[] FROM t", &[col(false, oid::TEXT)]), Some(false));
        assert_ne!(items("SELECT ARRAY[a]::jdom[]::int[] FROM t", &[col(false, oid::TEXT)]), Some(false));
        assert_eq!(items("SELECT ARRAY[a]::varchar[]::int[] FROM t", &[col(false, oid::TEXT)]), Some(false));
        assert_eq!(items("SELECT ARRAY[a]::jsonb[]::text[]::int[] FROM t", &[col(false, oid::TEXT)]), Some(false));
        assert_eq!(items("SELECT array_agg(a)::int[] FROM t GROUP BY b", &[col(false, oid::JSONB)]), Some(true));
        assert_eq!(items("SELECT array_agg(a)::int[] FROM t GROUP BY b", &[col(false, oid::INT4)]), Some(false));
        assert!(resolve(&claim("SELECT ARRAY['null'::jsonb]::int[]"), None).non_null);
        // Before PostgreSQL 18 that cast raises an error instead.
        let raises = Trust { jsonb_casts_raise: true, ..Trust::default() };
        let before_18 = items_nullable(&plan("SELECT ARRAY['1'::jsonb]::int[]", Dialect::Postgres, &raises).head[0].clone().expect("a claim"), Some(&[]), &is_array);
        assert_eq!(before_18, Some(false));
        let chained = items_nullable(&plan("SELECT ARRAY['1']::jsonb[]::int[]", Dialect::Postgres, &raises).head[0].clone().expect("a claim"), Some(&[]), &is_array);
        assert_eq!(chained, Some(false));
        // A never-null built-in of one fixed type that is no array is a non-null element, its
        // arguments' nullability aside; a parameter is of whatever type the server gives it, so
        // an array of one may be of arrays.
        for sql in [
            "SELECT array_agg(jsonb_build_object('a', a)) FROM t GROUP BY b",
            "SELECT array_agg(json_build_array(a)) FROM t",
            "SELECT array_agg(concat(a, 'x')) FROM t",
            "SELECT array_agg(now()) FROM t",
            "SELECT array_agg(gen_random_uuid()) FROM t",
            "SELECT array_agg(current_timestamp) FROM t",
            "SELECT ARRAY[jsonb_build_object('a', 1), jsonb_build_object('b', a)] FROM t",
        ] {
            assert_eq!(items(sql, &[col(true, oid::TEXT)]), Some(false), "{sql}");
        }
        assert_eq!(items("SELECT array_agg(current_schema) FROM t", &[]), Some(true));
        let params = Trust { non_null_params: true, ..Trust::default() };
        let param = items_nullable(&plan("SELECT array_agg($1) FROM t", Dialect::Postgres, &params).head[0].clone().expect("a claim"), Some(&[]), &is_array);
        assert_eq!(param, None);
        let shadowed = Trust { shadowed: ["concat".to_string()].into_iter().collect(), ..Trust::default() };
        let user_concat = items_nullable(&plan("SELECT array_agg(concat(a)) FROM t", Dialect::Postgres, &shadowed).head[0].clone().expect("a claim"), Some(&[col(false, oid::TEXT)]), &is_array);
        assert_ne!(user_concat, Some(false));
        // A grouping set nulls a key inside the array, a window over it reads it nulled, and a
        // subquery's own grouping sets, its ORDER BY's set of no rows and the NULLs a longer set
        // pads a shorter one with reach its value too.
        for sql in [
            "SELECT ARRAY[concat(a)] FROM t GROUP BY ROLLUP (concat(a))",
            "SELECT array_agg(concat(a)) OVER () FROM t GROUP BY ROLLUP (concat(a))",
            "SELECT ARRAY(SELECT concat(a) FROM t GROUP BY ROLLUP (concat(a)))",
            "SELECT (SELECT ARRAY[concat(a)] FROM t GROUP BY ROLLUP (concat(a)) LIMIT 1)",
            "SELECT ARRAY[(SELECT now() ORDER BY generate_series(1, 0))]",
            "SELECT ARRAY[(SELECT DISTINCT ON (generate_series(1, 0)) concat('x'))]",
            "SELECT ARRAY(SELECT unnest(ARRAY[now()])::text ORDER BY generate_series(1, 3))",
        ] {
            assert_ne!(items(sql, &[col(true, oid::TEXT)]), Some(false), "{sql}");
        }
        // A key named by its alias or position, or written with a qualifier the select list
        // leaves off, and an inline window's set of no rows.
        for sql in [
            "SELECT ARRAY(SELECT concat('x') AS k GROUP BY ROLLUP (k))",
            "SELECT ARRAY(SELECT concat('x') GROUP BY ROLLUP (1))",
            "SELECT ARRAY[concat(t.a)] FROM t GROUP BY ROLLUP (concat(a))",
            "SELECT ARRAY[(SELECT concat(count(*) OVER (PARTITION BY generate_series(1, 0))))]",
        ] {
            assert_ne!(items(sql, &[col(true, oid::TEXT)]), Some(false), "{sql}");
        }
        // A qualified name is the input column's, never an output alias; and a column that is a
        // key may hold another.
        assert_ne!(items("SELECT ARRAY[concat(t.x)] AS k FROM t GROUP BY ROLLUP (concat(t.x), t.k)", &[]), Some(false));
        assert_ne!(items("SELECT ARRAY[concat(x)] AS k FROM t GROUP BY ROLLUP (concat(x), k)", &[]), Some(false));
        let beside = pg("SELECT concat(a) AS k, ARRAY[concat(a)] FROM t GROUP BY ROLLUP (k)").head[1].clone().expect("a claim");
        assert_ne!(items_nullable(&beside, Some(&[]), &is_array), Some(false));
        // The array keeps its rows where a key inside it may be NULL.
        let nested = claim("SELECT ARRAY[[length(a)::int]] FROM t GROUP BY ROLLUP (length(a)::int)");
        assert_ne!(items_nullable(&nested, Some(&[]), &is_array), Some(false));
        assert_eq!(nesting(&nested, Some(&[]), &|t| Some(t == 1009)), Some(Nesting { rows: 1, element: None }));
        assert_eq!(items("SELECT ARRAY[concat(a)] FROM t GROUP BY ROLLUP (b)", &[]), Some(false));
        assert_eq!(items("SELECT array_agg(concat(a)) FROM t GROUP BY ROLLUP (concat(a))", &[]), Some(false));
        assert_eq!(items("SELECT ARRAY(SELECT concat(a) FROM t GROUP BY b)", &[]), Some(false));
        assert_eq!(items("SELECT ARRAY[(SELECT now() ORDER BY 1)]", &[]), Some(false));
        assert!(!first(&pg("SELECT (SELECT count(*) FROM t ORDER BY generate_series(1, 0)) AS n")).non_null);
    }

    #[test]
    fn a_where_narrows_through_strict_functions_or_arms_in_between_and_like() {
        let narrowed = |sql: &str| pg(sql).head[0].as_ref().is_some_and(|e| resolve(e, None).non_null);
        // A name USING merges is the left side's column under a LEFT JOIN, the right side's under
        // a RIGHT one: a test of it proves nothing of the other side's. A side's test proves it.
        assert!(!narrowed("SELECT b.x FROM a LEFT JOIN b USING (x) WHERE x > 0"));
        assert!(!narrowed("SELECT a.x FROM a RIGHT JOIN b USING (x) WHERE x > 0"));
        assert!(!narrowed("SELECT b.x FROM a NATURAL LEFT JOIN b WHERE x > 0"));
        let ab: &[(&str, &[&str])] = &[("a", &["x"]), ("b", &["x"])];
        assert!(pg_over("SELECT x FROM a LEFT JOIN b USING (x) WHERE b.x > 0", ab).head[0].as_ref().is_some_and(|e| resolve(e, None).non_null));
        assert!(narrowed("SELECT x FROM a FULL JOIN b USING (x) WHERE x > 0"));
        for sql in [
            "SELECT nickname FROM users WHERE lower(nickname) = $1",
            "SELECT nickname FROM users WHERE nickname LIKE 'a%' OR nickname LIKE 'b%'",
            "SELECT nickname FROM users WHERE nickname IN ('a', 'b')",
            "SELECT nickname FROM users WHERE nickname NOT IN ('a', 'b')",
            "SELECT age FROM users WHERE age BETWEEN 1 AND 9",
            "SELECT nickname FROM users WHERE nickname ILIKE 'a%'",
            "SELECT nickname FROM users WHERE NOT nickname IS NULL",
            "SELECT nickname FROM users WHERE length(nickname)::int8 > 3",
            "SELECT active FROM users WHERE active",
        ] {
            assert!(narrowed(sql), "{sql}");
        }
        for sql in [
            "SELECT nickname FROM users WHERE nickname = 'a' OR id = 1",
            "SELECT nickname FROM users WHERE coalesce(nickname, '') = ''",
            "SELECT nickname FROM users WHERE nickname IS NULL OR nickname = 'a'",
            "SELECT nickname FROM users WHERE concat(nickname, 'x') = 'x'",
            "SELECT nickname FROM users WHERE (nickname || 'x') = 'x'",
        ] {
            assert!(!narrowed(sql), "{sql}");
        }
        // A user's `lower` may hold for NULL.
        let shadowed = Trust { shadowed: ["lower".to_string()].into_iter().collect(), ..Trust::default() };
        let p = plan("SELECT nickname FROM users WHERE lower(nickname) = $1", Dialect::Postgres, &shadowed);
        assert!(!p.head[0].as_ref().is_some_and(|e| resolve(e, None).non_null));
    }

    #[test]
    fn an_inner_joins_own_on_narrows_what_it_tests_and_an_outer_joins_does_not() {
        let narrowed = |sql: &str| pg(sql).head.iter().map(|e| e.as_ref().is_some_and(|e| resolve(e, None).non_null)).collect::<Vec<_>>();
        assert_eq!(narrowed("SELECT t.owner_id, o.name FROM todos t JOIN owners o ON o.id = t.owner_id"), [true, false]);
        assert_eq!(narrowed("SELECT t.owner_id FROM todos t JOIN owners o ON t.owner_id > o.id"), [true]);
        // A side an outer join nulls passed no ON of its own joins where it is NULL, and the
        // preserved side need not pass the outer join's.
        assert_eq!(narrowed("SELECT t.owner_id FROM todos t LEFT JOIN owners o ON o.id = t.owner_id"), [false]);
        assert_eq!(narrowed("SELECT o.id FROM todos t LEFT JOIN owners o ON o.id = t.owner_id"), [false]);
        assert_eq!(narrowed("SELECT t.owner_id FROM owners o RIGHT JOIN todos t ON o.id = t.owner_id"), [false]);
        assert_eq!(narrowed("SELECT t.owner_id FROM owners o FULL JOIN todos t ON o.id = t.owner_id"), [false]);
        assert_eq!(narrowed("SELECT t.owner_id FROM owners x LEFT JOIN (todos t JOIN owners o ON o.id = t.owner_id) ON true"), [false]);
        // An inner join on the preserved side of an outer join, or above one, holds of every row.
        assert_eq!(narrowed("SELECT t.owner_id FROM (todos t JOIN owners o ON o.id = t.owner_id) LEFT JOIN owners x ON true"), [true]);
        assert_eq!(narrowed("SELECT x.name FROM todos t LEFT JOIN owners x ON x.id = t.owner_id JOIN owners o ON o.name = x.name"), [true]);
    }

    #[test]
    fn a_star_is_the_columns_its_from_shows_each_narrowed_as_its_reference_is() {
        let narrowed = |sql: &str| {
            let p = pg(sql);
            assert!(!p.star, "{sql}");
            p.head.iter().map(|e| e.as_ref().is_some_and(|e| resolve(e, None).non_null)).collect::<Vec<_>>()
        };
        assert_eq!(narrowed("SELECT * FROM todos WHERE title = $1"), [false, false, true, false]);
        assert_eq!(narrowed("SELECT t.*, 1 FROM todos t WHERE t.n > 0"), [false, false, false, true, true]);
        assert_eq!(narrowed("SELECT * FROM todos t JOIN owners o ON o.id = t.owner_id WHERE name LIKE 'a%'"), [false, true, false, false, true, true]);
        assert_eq!(narrowed("SELECT o.* FROM todos t JOIN owners o ON o.id = t.owner_id"), [true, false]);
        // A star whose columns the FROM does not show for certain stays a `*`: a table the catalog
        // did not answer for, and a join that merges columns with USING.
        assert!(pg("SELECT * FROM tags WHERE name = $1").star);
        assert!(pg("SELECT * FROM todos JOIN owners USING (id) WHERE title = $1").star);
        // `(row).*` may expand to no column at all, so what follows it lines up with no column.
        let expanded = pg("SELECT (NULL::empty).*, now() AS at, (t).* FROM todos t");
        assert!(expanded.star);
        assert_eq!(expanded.claims(3), [None, None, None]);
        assert!(narrows_by_name("SELECT * FROM todos WHERE title = $1"));
        assert!(narrows_by_name("SELECT t.* FROM todos t JOIN owners o ON o.id = t.owner_id"));
        assert!(narrows_by_name("SELECT title FROM todos t WHERE t.title = $1"));
        assert!(narrows_by_name("SELECT t.title FROM todos t JOIN owners o ON o.id = owner_id"));
        assert!(!narrows_by_name("SELECT * FROM todos"));
        assert!(!narrows_by_name("SELECT title FROM todos WHERE title = $1"));
    }

    #[test]
    fn a_writes_where_narrows_what_its_returning_reads() {
        let columns: Columns = [("todos", vec!["id", "owner_id", "title", "n"]), ("owners", vec!["id", "name"])].into_iter().collect();
        let found = |sql: &str| write_narrowing(sql, &Trust::default(), &columns).unwrap();
        let target = |c: &str| Some((c.to_string(), WriteRead::Target(c.to_string())));
        let joined = |c: &str| Some((c.to_string(), WriteRead::Joined));
        let w = found("DELETE FROM todos t USING owners o WHERE t.owner_id = o.id AND o.name LIKE 'a%' RETURNING t.owner_id, o.name, t.title, title AS heading");
        assert_eq!(w.columns, [target("owner_id"), joined("name"), None, None]);
        assert!(!w.update);
        assert_eq!(w.target, "todos");
        // A `*` is the target's columns, then those of what the statement joins in.
        let w = found("UPDATE todos SET n = 1 FROM owners o WHERE todos.title IS NOT NULL AND o.id = todos.owner_id RETURNING *");
        assert_eq!(w.columns, [None, target("owner_id"), target("title"), None, joined("id"), None]);
        assert_eq!(w.assigned, ["n".to_string()].into_iter().collect());
        // The old row is the target's; a DELETE has no new one.
        let w = found("DELETE FROM todos WHERE title = $1 RETURNING old.title AS before, new.title AS after");
        assert_eq!(w.columns, [Some(("before".to_string(), WriteRead::Target("title".to_string()))), None]);
        // A bare name is the one item's that shows it, and nothing where another may.
        assert_eq!(found("DELETE FROM todos USING owners WHERE name = 'a' RETURNING name").columns, [joined("name")]);
        assert_eq!(found("DELETE FROM todos USING tags WHERE name = 'a' RETURNING name").columns, [None]);
        assert!(write_narrowing("SELECT 1", &Trust::default(), &columns).is_none());
        assert!(write_narrowing("INSERT INTO todos (title) VALUES ('a') RETURNING title", &Trust::default(), &columns).is_none());
    }

    #[test]
    fn a_writes_values_say_what_its_returning_reads_of_the_row_it_wrote() {
        let columns: Columns = [("todos", vec!["id", "owner_id", "title", "n"]), ("owners", vec!["id", "name"])].into_iter().collect();
        // `$2` is bare and written to a column that may hold NULL; every other parameter is a value.
        let trust = Trust { non_null_params: true, nullable_params: [2].into_iter().collect(), ..Default::default() };
        let found = |sql: &str| written_returning(sql, &trust, &columns).unwrap();
        let some = |c: &str| Some(c.to_string());
        // The target's columns written a non-null value. `id` is the one column that holds a value
        // in every row of the table, `n` is of a type a user's cast targets, and the SELECT that
        // feeds an INSERT has its second column non-null.
        let written = |sql: &str| {
            let mut out: Vec<String> = found(sql).non_null(&|c| c == "id", &|i| i == 1, &|_| None, &|c, _| c != "n").into_iter().collect();
            out.sort();
            out
        };
        let w = |columns: &[&str]| columns.iter().map(|c| c.to_string()).collect::<Vec<_>>();
        // The new row's columns, by any name, and none of the old row's.
        let i = found("INSERT INTO todos (id, title, n) VALUES (1, 'a', now()) RETURNING title, n AS at, owner_id, new.title AS t, old.title AS o, *");
        assert_eq!(i.columns, [some("title"), some("n"), some("owner_id"), some("title"), None, some("id"), some("owner_id"), some("title"), some("n")]);
        assert_eq!(found("INSERT INTO todos AS x (id) VALUES (1) RETURNING WITH (NEW AS a, OLD AS b) a.title, b.title, x.n, a.*, b.*").columns, [some("title"), None, some("n"), some("id"), some("owner_id"), some("title"), some("n"), None, None, None, None]);
        // An expression's leaves, each by the column it reads of the new row.
        let e = found("UPDATE todos t SET title = 'a' RETURNING upper(title) AS up, old.title || new.title AS both, t.title || owner_id::text AS joined, title");
        assert_eq!(e.leaf_columns, [some("title"), None, some("title"), some("title"), some("owner_id")]);
        // A string literal and a bare parameter are read as the column's type; any other value
        // reaches a column of a type a user's cast targets through that cast, which may give NULL.
        assert_eq!(written("INSERT INTO todos (id, title, n) VALUES (1, 'a', now()) RETURNING title"), w(&["id", "title"]));
        assert_eq!(written("INSERT INTO todos (title, n) VALUES ($1, $3::int8) RETURNING title"), w(&["title"]));
        // A parameter the caller may pass NULL for, `DEFAULT`, NULL, and a column a row leaves out
        // write nothing; every row of a VALUES list must write a value.
        assert_eq!(written("INSERT INTO todos (title, n, owner_id) VALUES ($2, DEFAULT, NULL) RETURNING title"), w(&[]));
        assert_eq!(written("INSERT INTO todos (title, owner_id) VALUES ('a', 1), ('b', $2) RETURNING title"), w(&["title"]));
        assert_eq!(written("INSERT INTO todos VALUES (1, 2, 'a') RETURNING title"), w(&["id", "owner_id", "title"]));
        assert_eq!(written("INSERT INTO todos DEFAULT VALUES RETURNING title"), w(&[]));
        assert_eq!(written("INSERT INTO todos (title[1], id) VALUES ('a', 1) RETURNING title"), w(&["id"]));
        // A `*` among a row's values moves the values after it to other columns.
        assert_eq!(written("INSERT INTO todos (id, owner_id, title) VALUES ((ROW(1, 2)::pair).*, 'a') RETURNING title"), w(&[]));
        assert_eq!(written("UPDATE todos SET (id, owner_id, title) = ROW(o.*, 'a') FROM owners o RETURNING title"), w(&[]));
        // An upsert writes its row and, where it conflicts, what its DO UPDATE sets: `excluded` is
        // the row it proposed, and the row in its way holds what the table's constraints say.
        assert_eq!(written("INSERT INTO todos (id, title) VALUES (1, 'a') ON CONFLICT (id) DO UPDATE SET title = excluded.title RETURNING title"), w(&["title"]));
        assert_eq!(written("INSERT INTO todos (id, title) VALUES (1, 'a') ON CONFLICT (id) DO UPDATE SET title = excluded.n RETURNING title"), w(&[]));
        assert_eq!(written("INSERT INTO todos (id, title, n) VALUES (1, 'a', 2) ON CONFLICT (id) DO UPDATE SET title = excluded.n RETURNING title"), w(&[]));
        assert_eq!(written("INSERT INTO todos (id, title) VALUES (1, 'a') ON CONFLICT (id) DO UPDATE SET n = 1 RETURNING title"), w(&[]));
        assert_eq!(written("INSERT INTO todos (id, title) VALUES (1, 'a') ON CONFLICT (id) DO UPDATE SET title = todos.title RETURNING title"), w(&[]));
        assert_eq!(written("INSERT INTO todos (id, title) VALUES (1, 'a') ON CONFLICT (id) DO UPDATE SET title = todos.id::text, id = excluded.id RETURNING title"), w(&["id", "title"]));
        assert_eq!(written("INSERT INTO todos (id, title) VALUES (1, 'a') ON CONFLICT (id) DO NOTHING RETURNING title"), w(&["id", "title"]));
        // An UPDATE writes what its SET does, from the row it changes and what it joins in.
        assert_eq!(written("UPDATE todos SET title = coalesce(title, ''), owner_id = owners.id FROM owners WHERE owners.id = todos.owner_id RETURNING title"), w(&["title"]));
        assert_eq!(written("UPDATE todos SET (title, owner_id) = ('a', 1) RETURNING title"), w(&["owner_id", "title"]));
        assert_eq!(written("UPDATE todos SET (title, n) = (SELECT 'a', 1) RETURNING title"), w(&[]));
        assert_eq!(written("UPDATE todos SET title = 'a', title[1] = 'b' RETURNING title"), w(&[]));
        assert_eq!(found("UPDATE todos SET n = 1 FROM owners RETURNING name, title, id").columns, [None, some("title"), None]);
        // A MERGE writes what each action that returns a row does; one that may delete returns the
        // deleted row as it was, and its `*` shows the source's columns first.
        let merge = "MERGE INTO todos t USING owners o ON t.owner_id = o.id WHEN MATCHED AND o.name = 'x' THEN DO NOTHING WHEN MATCHED THEN UPDATE SET title = 'a' WHEN NOT MATCHED THEN INSERT (id, title) VALUES (o.id, 'b')";
        assert_eq!(found(&format!("{merge} RETURNING t.title, new.title, title, o.name")).columns, [some("title"), some("title"), some("title"), None]);
        assert_eq!(written(&format!("{merge} RETURNING t.title")), w(&["title"]));
        assert_eq!(written("MERGE INTO todos t USING owners o ON t.owner_id = o.id WHEN NOT MATCHED BY SOURCE THEN UPDATE SET title = o.name RETURNING t.title"), w(&[]));
        assert_eq!(written("MERGE INTO todos t USING owners o ON t.owner_id = o.id WHEN NOT MATCHED THEN INSERT (id, title) VALUES (o.*, 'b') RETURNING t.title"), w(&[]));
        assert!(written_returning("MERGE INTO todos t USING owners o ON t.owner_id = o.id WHEN MATCHED THEN DELETE WHEN NOT MATCHED THEN INSERT (id, title) VALUES (o.id, 'b') RETURNING t.title", &trust, &columns).is_none());
        assert!(written_returning(&format!("{merge} RETURNING *"), &trust, &columns).is_none());
        // An INSERT's SELECT writes its columns in order, and is read as a statement of its own.
        let s = found("WITH x AS (SELECT 1 AS id, 'a' AS name) INSERT INTO todos (id, title) SELECT id, name FROM x RETURNING title");
        assert_eq!(s.select.as_deref(), Some("WITH x AS (SELECT 1 AS id, 'a' AS name) SELECT id, name FROM x"));
        assert_eq!(written("INSERT INTO todos (id, title) SELECT id, name FROM owners RETURNING title"), w(&["title"]));
        // Nothing for a DELETE, a SELECT, or a write to a WITH query's name.
        assert!(written_returning("DELETE FROM todos RETURNING title", &trust, &columns).is_none());
        assert!(written_returning("SELECT 1", &trust, &columns).is_none());
        assert!(written_returning("WITH todos AS (SELECT 1) INSERT INTO todos (title) VALUES ('a') RETURNING title", &trust, &columns).is_none());
    }

    #[test]
    fn a_case_arm_reads_what_its_when_proves() {
        let leaves = [col(true, oid::TEXT)];
        let one = |sql: &str| resolve(&pg(sql).head[0].clone().expect("a claim"), Some(&leaves)).non_null;
        assert!(one("SELECT CASE WHEN nickname IS NULL THEN 'none' ELSE nickname END FROM users"));
        assert!(one("SELECT CASE WHEN nickname IS NULL THEN 'none' WHEN nickname = '' THEN 'empty' ELSE nickname END FROM users"));
        assert!(one("SELECT CASE WHEN nickname LIKE 'a%' THEN nickname ELSE 'other' END FROM users"));
        assert!(one("SELECT CASE WHEN lower(nickname) = 'x' THEN upper(nickname) ELSE 'other' END FROM users"));
        // A simple CASE compares as `=` does, and each test of an OR failed.
        assert!(one("SELECT CASE nickname WHEN 'a' THEN nickname ELSE 'b' END FROM users"));
        assert!(!one("SELECT CASE nickname WHEN 'a' THEN 'b' ELSE nickname END FROM users"));
        assert!(one("SELECT CASE WHEN id = 1 OR nickname IS NULL THEN 'x' WHEN id = 2 THEN 'y' ELSE nickname END FROM users"));
        // The arm before the test, and a test that is not IS NULL, prove nothing.
        assert!(!one("SELECT CASE WHEN nickname IS NOT NULL THEN 'some' ELSE nickname END FROM users"));
        assert!(!one("SELECT CASE WHEN nickname = 'a' THEN 'a' ELSE nickname END FROM users"));
        assert!(!one("SELECT CASE WHEN nickname IS NULL AND id = 1 THEN 'x' ELSE nickname END FROM users"));
        // A window function reads other rows than the one the WHEN tests: `lag` the previous one.
        assert!(!one("SELECT CASE WHEN nickname IS NOT NULL THEN lag(nickname, 1, '') OVER (ORDER BY id) ELSE '' END FROM users"));
        let is_array = |_: u32| false;
        let items = |sql: &str| items_nullable(&pg(sql).head[0].clone().expect("a claim"), Some(&leaves), &is_array);
        assert_eq!(items("SELECT CASE WHEN nickname IS NOT NULL THEN array_agg(nickname) OVER (ORDER BY id) END FROM users"), Some(true));
        assert_eq!(items("SELECT CASE WHEN nickname IS NOT NULL THEN ARRAY[nickname] END FROM users"), Some(false));
    }

    #[test]
    fn an_aggregates_filter_narrows_what_it_aggregates() {
        let is_array = |_: u32| false;
        let items = |sql: &str| items_nullable(&pg(sql).head[0].clone().expect("a claim"), Some(&[col(true, oid::TEXT)]), &is_array);
        assert_eq!(items("SELECT array_agg(nickname) FILTER (WHERE nickname IS NOT NULL) FROM users"), Some(false));
        assert_eq!(items("SELECT array_agg(nickname) FILTER (WHERE id > 1) FROM users"), Some(true));
        assert_eq!(items("SELECT array_agg(nickname) FROM users"), Some(true));
    }

    #[test]
    fn a_where_narrows_a_leaf_through_its_probe() {
        let p = pg("SELECT lower(nickname) FROM users WHERE nickname IS NOT NULL AND id = $1");
        assert_eq!(p.leaves.as_deref(), Some("SELECT nickname AS a0 FROM users WHERE nickname IS NOT NULL AND id = NULL::unknown"));
    }

    #[test]
    fn sqlite_has_no_total_arithmetic() {
        // `1/0` and `1e999 - 1e999` are both NULL on SQLite.
        assert!(!first(&lite("SELECT 1 / 0")).non_null);
        assert!(!first(&lite("SELECT 1 + 2")).non_null);
        assert_eq!(first(&lite("SELECT 'a' || 1")), Fact { non_null: true, type_oid: Some(oid::TEXT) });
        assert_eq!(first(&lite("SELECT 1 < 2")), Fact { non_null: true, type_oid: Some(oid::BOOL) });
        // `total()` is a float that a NaN makes NULL; `sum` has no type, since a column declared
        // INTEGER may still hold a real.
        assert_eq!(first(&lite("SELECT total(n) FROM t")), Fact { non_null: false, type_oid: Some(oid::FLOAT8) });
        assert_eq!(first(&lite("SELECT sum(n) FROM t")), Fact { non_null: false, type_oid: None });
        assert_eq!(first(&lite("SELECT count(*) AS total FROM todos WHERE owner_id = ?1")), Fact { non_null: true, type_oid: Some(oid::INT8) });
        assert_eq!(first(&lite("SELECT ifnull(NULL, 'x')")), Fact { non_null: true, type_oid: None });
    }

    #[test]
    fn a_text_hash_is_non_null_when_its_arguments_are() {
        assert!(first(&pg("SELECT hashtext('key')")).non_null);
        assert!(first(&pg("SELECT hashtextextended('key', 0)")).non_null);
        assert!(first(&pg("SELECT pg_try_advisory_xact_lock(hashtextextended('key', 0))")).non_null);
        assert!(!first(&pg("SELECT hashtext(NULL)")).non_null);
        assert!(!first(&pg("SELECT hashtextextended('key', NULL)")).non_null);
    }

    #[test]
    fn a_cast_array_constructor_or_literal_runs_no_cast_of_the_array() {
        let trust = Trust { cast_targets: Some(Default::default()), ..Trust::default() };
        let non_null = |sql| first(&plan(sql, Dialect::Postgres, &trust)).non_null;
        assert!(non_null("SELECT ARRAY[]::text[]"));
        assert!(non_null("SELECT coalesce(NULL::text[], ARRAY[]::text[])"));
        assert!(non_null("SELECT ARRAY['a', NULL]::text[]"));
        assert!(non_null("SELECT ARRAY[ARRAY['a'], ARRAY['b']]::text[]"));
        assert!(non_null("SELECT '{}'::text[]"));
        assert!(!non_null("SELECT NULL::text[]"));
        assert!(non_null("SELECT ARRAY[title]::text[] FROM todos"));
        assert!(non_null("SELECT ARRAY[ARRAY['a'], '{NULL}']::text[]"));
    }

    #[test]
    fn a_cast_carries_its_argument_and_on_sqlite_its_target() {
        assert_eq!(first(&lite("SELECT CAST(count(*) AS INTEGER) AS n FROM t")), Fact { non_null: true, type_oid: Some(oid::INT4) });
        assert_eq!(first(&lite("SELECT CAST(1 AS REAL)")), Fact { non_null: true, type_oid: Some(oid::FLOAT8) });
        assert_eq!(first(&lite("SELECT CAST(1 AS TEXT)")), Fact { non_null: true, type_oid: Some(oid::TEXT) });
        assert_eq!(first(&lite("SELECT CAST(1 AS BIGINT)")), Fact { non_null: true, type_oid: Some(oid::INT8) });
        // A class SQLite may answer either way is neither typed nor proven.
        assert_eq!(first(&lite("SELECT CAST(1 AS NUMERIC)")), Fact { non_null: false, type_oid: None });
        assert!(!first(&lite("SELECT CAST(NULL AS INTEGER)")).non_null);
        // On Postgres a cast needs a target the catalog says only the built-ins reach.
        let shadowed = Trust { shadowed: HashSet::new(), cast_targets: Some(std::sync::Arc::new(["text".to_string()].into_iter().collect())), ..Default::default() };
        assert!(first(&plan("SELECT 1::text", Dialect::Postgres, &shadowed)).non_null);
        assert!(!first(&plan("SELECT 1::int4", Dialect::Postgres, &shadowed)).non_null);
        // A cast to an array of a built-in type keeps an array an array.
        assert!(first(&pg("SELECT '{}'::uuid[]")).non_null);
        assert!(first(&pg("SELECT ARRAY[]::int[]")).non_null);
        assert!(!first(&pg("SELECT NULL::int[]")).non_null);
        // A user's cast to the array type is listed under the array type's own name.
        let element_only = Trust { cast_targets: Some(std::sync::Arc::new(["int4".to_string()].into_iter().collect())), ..Default::default() };
        assert!(!first(&plan("SELECT (ARRAY[1]::int8[])::int[]", Dialect::Postgres, &element_only)).non_null);
        // A literal is read by the input function, and `ARRAY[…]` casts each element itself.
        assert!(first(&plan("SELECT '{}'::int[]", Dialect::Postgres, &element_only)).non_null);
        assert!(first(&plan("SELECT ARRAY[1]::int[]", Dialect::Postgres, &element_only)).non_null);
        let both = Trust { cast_targets: Some(std::sync::Arc::new(["int4".to_string(), "_int4".to_string()].into_iter().collect())), ..Default::default() };
        assert!(first(&plan("SELECT '{}'::int[]", Dialect::Postgres, &both)).non_null);
    }

    #[test]
    fn unnest_of_an_array_constructor_gives_its_elements_where_none_is_an_array() {
        assert!(first(&pg("SELECT unnest(ARRAY[1, 2])")).non_null);
        assert!(first(&pg("SELECT unnest(ARRAY[[1, 2], [3, 4]])")).non_null);
        assert!(!first(&pg("SELECT unnest(ARRAY[ARRAY['a'], '{NULL}'])")).non_null);
        assert!(!first(&pg("SELECT 'x' = ANY (ARRAY[ARRAY['a'], '{NULL}'])")).non_null);
        assert!(first(&pg("SELECT unnest(ARRAY['a', '{NULL}'])")).non_null);
        assert!(!first(&pg("SELECT unnest(ARRAY[1, NULL])")).non_null);
        // An element that is an array makes the array one of more dimensions, whose elements
        // unnest gives, and a literal beside it is an array too.
        assert!(!first(&pg("SELECT unnest(ARRAY['{NULL}'::int[]])")).non_null);
        assert!(!first(&pg("SELECT unnest(ARRAY['{NULL}', '{1}'::int[]])")).non_null);
        const INT4_ARRAY: u32 = 1007;
        let one = |sql: &str, leaves: &[DescribedColumn]| resolve(pg(sql).head[0].as_ref().expect("a claim"), Some(leaves)).non_null;
        assert!(one("SELECT unnest(ARRAY[a]) FROM t", &[col(false, oid::INT4)]));
        assert!(!one("SELECT unnest(ARRAY[a]) FROM t", &[col(false, INT4_ARRAY)]));
        assert!(!one("SELECT unnest(ARRAY[a]) FROM t", &[col(false, oid::UNKNOWN)]));
        // The catalog is asked whether a user defined an `unnest`, which then proves nothing.
        assert!(postgres_function_names().contains(&"unnest"));
        let shadowed = Trust { shadowed: ["unnest".to_string()].into_iter().collect(), ..Trust::default() };
        assert!(!first(&plan("SELECT unnest(ARRAY[1])", Dialect::Postgres, &shadowed)).non_null);
    }

    #[test]
    fn a_cast_of_a_jsonb_value_to_a_number_may_be_null() {
        // PostgreSQL 18 casts a JSON null to an SQL NULL where 17 raised an error, so a cast that
        // `jsonb` has a function for proves nothing over a value that may be `jsonb`.
        let over = |sql: &str, leaf: u32| {
            let p = pg(sql);
            resolve(p.head[0].as_ref().unwrap(), Some(&[col(false, leaf)])).non_null
        };
        for target in ["int4", "int8", "int2", "numeric", "float4", "float8", "bool"] {
            assert!(!over(&format!("SELECT j::{target} FROM docs"), oid::JSONB), "{target}");
            assert!(over(&format!("SELECT j::{target} FROM docs"), oid::TEXT), "{target}");
        }
        assert!(over("SELECT j::text FROM docs", oid::JSONB), "a cast to text prints the JSON");
        assert!(over("SELECT j::text::int4 FROM docs", oid::JSONB), "text 'null' is no integer, and raises");
        // A value built from a jsonb one, and one of a type a database defined, which may be a
        // domain over jsonb, or of a type the leaf probe did not name.
        assert!(!over("SELECT coalesce(j, '1')::int4 FROM docs", oid::JSONB));
        assert!(!over("SELECT to_jsonb(j)::int4 FROM docs", oid::JSON));
        assert!(!over("SELECT jsonb_strip_nulls(j)::int4 FROM docs", oid::JSONB));
        assert!(!over("SELECT CASE WHEN j IS NOT NULL THEN j::int4 ELSE 0 END FROM docs", oid::JSONB), "not NULL is not a JSON null");
        assert!(over("SELECT CASE WHEN j IS NOT NULL THEN j::int4 ELSE 0 END FROM docs", oid::NUMERIC));
        assert!(!over("SELECT j::int4 FROM docs", 16385));
        assert!(!over("SELECT j::int4 FROM docs", oid::UNKNOWN));
        // Everything else keeps what it proved: a number, an arithmetic over numbers, a parameter
        // and a literal, which take the cast's own type, and a constructor, which raises.
        assert!(over("SELECT (j * 2)::numeric FROM docs", oid::INT4));
        assert!(over("SELECT length(j)::int8 FROM docs", oid::TEXT));
        assert!(first(&pg("SELECT '5'::int4")).non_null);
        assert!(first(&pg("SELECT now()::date::text::int4")).non_null);
        let params = Trust { non_null_params: true, ..Default::default() };
        assert!(first(&plan("SELECT $1::int4", Dialect::Postgres, &params)).non_null);
        assert!(!first(&plan("SELECT $1::jsonb::int4", Dialect::Postgres, &params)).non_null);
        // A server before 18 raises an error for a JSON null, so the cast keeps what it proved.
        let before = Trust { jsonb_casts_raise: true, ..Default::default() };
        let p = plan("SELECT j::int4 FROM docs", Dialect::Postgres, &before);
        assert!(resolve(p.head[0].as_ref().unwrap(), Some(&[col(false, oid::JSONB)])).non_null);
    }

    /// A trust that knows pgvector's `=`, `+` and `sum`, which no built-in type converts to, and
    /// PostGIS's `=`, which `text` converts to, beside the built-ins over `int4` and `text`.
    fn extended(param_types: Vec<u32>) -> Trust {
        use crate::resolution::{Overloads, Shared};
        use serde_json::{json, Value};
        let opaque = |kind: &str, name: &str, arity: u32| vec![json!(format!("opaque {kind}")), json!(name), Value::Null, json!(arity), json!(0)];
        let builtin = |kind: &str, name: &str, args: &[u32], result: u32| vec![json!(format!("builtin {kind}")), json!(name), json!(args), json!(result), Value::Null];
        let rows = vec![
            opaque("b", "=", 2),
            opaque("b", "+", 2),
            opaque("f", "sum", 1),
            vec![json!("user b"), json!("="), json!([GEOMETRY, GEOMETRY]), json!(0), json!(0)],
            vec![json!("reach"), Value::Null, json!([oid::TEXT, oid::BYTEA]), json!(GEOMETRY), Value::Null],
            builtin("b", "=", &[oid::INT4, oid::INT4], oid::BOOL),
            builtin("b", "=", &[oid::TEXT, oid::TEXT], oid::BOOL),
            builtin("b", "+", &[oid::INT4, oid::INT4], oid::INT4),
            builtin("f", "sum", &[oid::INT4], oid::INT8),
        ];
        let mut trust = Trust { param_types, non_null_params: true, ..Trust::default() };
        trust.overloads = Some(Shared(std::sync::Arc::new(Overloads::read(&rows, &mut trust.shadowed))));
        trust
    }

    const VECTOR: u32 = 20000;
    const GEOMETRY: u32 = 20200;

    #[test]
    fn a_shadowed_name_proves_what_the_built_in_does_where_the_operands_resolve_to_it() {
        let trust = extended(vec![oid::TEXT]);
        let facts = |sql: &str, leaves: &[DescribedColumn]| -> Vec<Fact> {
            plan(sql, Dialect::Postgres, &trust).head.iter().map(|e| resolve(e.as_ref().expect("a claim"), Some(leaves))).collect()
        };
        let int = facts("SELECT a + 1 AS x, a = 2 AS y, a = 'x' AS z, (a + 1) = 2 AS n FROM t", &vec![col(false, oid::INT4); 4]);
        assert!(int.iter().all(|f| f.non_null), "{int:?}");
        assert_eq!(int[0].type_oid, Some(oid::INT4));
        // A vector's own `=` and `+`, whatever they answer.
        let vector = facts("SELECT a + a AS x, a = a AS y FROM t", &vec![col(false, VECTOR); 4]);
        assert!(vector.iter().all(|f| !f.non_null), "{vector:?}");
        // `text` converts to `geometry`, but `text = text` is an exact match; `text = bytea` is not.
        assert!(facts("SELECT a = 'x' AS y FROM t", &[col(false, oid::TEXT)])[0].non_null);
        assert!(!facts("SELECT a = b AS y FROM t", &[col(false, oid::TEXT), col(false, oid::BYTEA)])[0].non_null);
        // Two untyped operands may resolve to any overload.
        assert!(!facts("SELECT 'a' = 'b' AS y", &[])[0].non_null);
        // A grouped `sum` of an `int4` is the built-in's, an `int8`.
        let grouped = facts("SELECT sum(a) AS s FROM t GROUP BY b", &[col(false, oid::INT4)]);
        assert_eq!(grouped[0], Fact { non_null: true, type_oid: Some(oid::INT8) });
        // A trust that says nothing of the overloads proves nothing, as before.
        let bare = Trust { shadowed: trust.shadowed.clone(), ..Trust::default() };
        assert_eq!(plan("SELECT a + 1 FROM t", Dialect::Postgres, &bare).head[0], Some(Expr::Unknown));
    }

    #[test]
    fn a_cast_of_a_timestamp_to_time_is_nullable() {
        let non_null = |sql: &str, leaves: &[DescribedColumn]| -> Vec<bool> {
            pg(sql).head.iter().map(|e| resolve(e.as_ref().expect("a claim"), Some(leaves)).non_null).collect()
        };
        // An infinite timestamp has no time of day, and casts to NULL.
        let (ts, tz, interval) = (col(false, oid::TIMESTAMP), col(false, oid::TIMESTAMPTZ), col(false, oid::INTERVAL));
        assert_eq!(non_null("SELECT a::time, CAST(b AS time), c::time, '12:00'::time, b::timetz FROM t", &[ts.clone(), tz.clone(), interval, tz]), [false, false, true, true, false]);
        // The clock is never infinite.
        assert_eq!(non_null("SELECT now()::time, current_timestamp::timetz, localtimestamp::time", &[]), [true, true, true]);
        assert_eq!(non_null("SELECT (now() AT TIME ZONE 'UTC')::time, date_trunc('hour', now())::time", &[]), [true, true]);
        // A column or a literal moved to a zone may be an infinity.
        assert_eq!(non_null("SELECT (a AT TIME ZONE 'UTC')::time, (timestamptz 'infinity' AT TIME ZONE 'UTC')::time FROM t", &[ts.clone()]), [false, false]);
        // A parameter the describe types as a timestamp may be an infinite one.
        let typed = |types: Vec<u32>| Trust { param_types: types, non_null_params: true, ..Trust::default() };
        let params = |trust: &Trust| -> Vec<bool> { plan("SELECT $1::time", Dialect::Postgres, trust).head.iter().map(|e| resolve(e.as_ref().expect("a claim"), Some(&[])).non_null).collect() };
        assert_eq!(params(&typed(vec![oid::TIME])), [true]);
        assert_eq!(params(&typed(vec![oid::TIMESTAMP])), [false]);
        // An `ARRAY[…]` keeps the elements no infinity can be, and no others.
        let each = |sql: &str, leaves: &[DescribedColumn]| items_nullable(pg(sql).head[0].as_ref().expect("a claim"), Some(leaves), &|t| t >= 1000 && t < 1200 && t != oid::TIMESTAMP && t != oid::TIMESTAMPTZ && t != oid::TIME && t != oid::DATE && t != oid::INTERVAL);
        assert_ne!(each("SELECT ARRAY[time '12:00']::time[]", &[]), Some(true));
        assert_ne!(each("SELECT ARRAY['12:00']::time[]", &[]), Some(true));
        assert_ne!(each("SELECT ARRAY[now()]::time[]", &[]), Some(true));
        assert_eq!(each("SELECT ARRAY[timestamp 'infinity']::time[]", &[]), Some(true));
        assert_eq!(each("SELECT ARRAY[ARRAY[time '12:00'], '{NULL}']::time[]", &[]), Some(true));
        assert_eq!(each("SELECT ARRAY['{NULL}', ARRAY[time '12:00']]::timetz[]", &[]), Some(true));
        assert_ne!(each("SELECT ARRAY[ARRAY[time '12:00'], ARRAY[time '13:00']]::time[]", &[]), Some(true));
        assert_eq!(each("SELECT ARRAY[time '12:00', a]::time[] FROM t", &[ts.clone()]), Some(true));
        // An array of them may hold a NULL element, though it is never NULL itself.
        let items = pg("SELECT a::time[] FROM t").head[0].clone().expect("a claim");
        assert!(resolve(&items, Some(&[col(false, oid::TIMESTAMP)])).non_null);
        assert_eq!(items_nullable(&items, Some(&[DescribedColumn { nullable_items: Some(false), ..ts }]), &|_| true), Some(true));
    }

    #[test]
    fn a_sum_that_may_add_two_paths_is_nullable() {
        const POINT: u32 = 600;
        let non_null = |sql: &str, leaves: &[DescribedColumn]| -> Vec<bool> {
            pg(sql).head.iter().map(|e| resolve(e.as_ref().expect("a claim"), Some(leaves)).non_null).collect()
        };
        let (path, point, int8) = (col(false, PATH), col(false, POINT), col(false, oid::INT8));
        // `path + path` is NULL where either path is closed, and a string literal or a typed path
        // literal beside a path may be one.
        assert_eq!(non_null("SELECT a + b FROM t", &[path.clone(), path.clone()]), [false]);
        assert_eq!(non_null("SELECT a + '((0,0))' FROM t", &[path.clone()]), [false]);
        assert_eq!(non_null("SELECT path '((0,0))' + path '[(1,1)]'", &[]), [false]);
        // A path plus a point is a path, so adding a path to that sum may be `path + path`.
        assert_eq!(non_null("SELECT (a + b) + c FROM t", &[path.clone(), point.clone(), path.clone()]), [false]);
        // Any other built-in `+` answers for every pair of non-null operands.
        assert_eq!(non_null("SELECT a + b FROM t", &[path, point.clone()]), [true]);
        assert_eq!(non_null("SELECT a + b FROM t", &[point.clone(), point]), [true]);
        assert_eq!(non_null("SELECT '5' + a, a + 1 FROM t", &[int8.clone(), int8.clone()]), [true, true]);
        // Arithmetic over numbers is no path, whatever type the rules name for it.
        assert_eq!(non_null("SELECT (a * 2) + (b * 3), (a + 1) + (b + 2) FROM t", &[int8.clone(), int8.clone(), int8.clone(), int8.clone()]), [true, true]);
        // Nor is a function the rules read of values that are none, nor a `coalesce` with a number.
        let text = col(false, oid::TEXT);
        assert_eq!(non_null("SELECT length(a) + length(b) FROM t", &[text.clone(), text]), [true]);
        assert_eq!(non_null("SELECT coalesce(sum(a), 0) + coalesce(sum(b), 0) FROM t", &[int8.clone(), int8]), [true]);
        // A `coalesce` or a `CASE` of paths may be one, a string literal among them taking their
        // type, and so may a cast to a type the rules do not name.
        let path = col(false, PATH);
        assert_eq!(non_null("SELECT coalesce(a, '((0,0))') + b FROM t", &[path.clone(), path.clone()]), [false]);
        assert_eq!(non_null("SELECT CASE WHEN true THEN a ELSE b END + c FROM t", &[path.clone(), path.clone(), path.clone()]), [false]);
        assert_eq!(non_null("SELECT a::path + b FROM t", &[col(false, 604), path.clone()]), [false]);
        // Where the catalog names the built-in cast targets, a cast to one other than `path` is no
        // path; and where a user's implicit cast converts some type to `path`, no `+` is non-null.
        let named = Trust { cast_targets: Some(std::sync::Arc::new(["point".to_string(), "path".to_string()].into_iter().collect())), ..Trust::default() };
        let under = |sql: &str, trust: &Trust, leaves: &[DescribedColumn]| -> Vec<bool> {
            plan(sql, Dialect::Postgres, trust).head.iter().map(|e| resolve(e.as_ref().expect("a claim"), Some(leaves)).non_null).collect()
        };
        assert_eq!(under("SELECT a + point '(1,2)', a + b::path FROM t", &named, &[path.clone(), path.clone(), col(false, 604)]), [true, false]);
        let casts = Trust { paths_cast_from: vec![oid::TEXT], ..Trust::default() };
        assert_eq!(under("SELECT a + b FROM t", &Trust::default(), &[path.clone(), col(false, oid::TEXT)]), [true]);
        assert_eq!(under("SELECT a + b, c + 1, a + d, a + lower(b) FROM t", &casts, &[path.clone(), col(false, oid::TEXT), col(false, oid::INT4), path.clone(), col(false, POINT), path, col(false, oid::TEXT)]), [false, true, true, false]);
    }

    #[test]
    fn a_cast_to_a_type_a_user_casts_to_keeps_nullability_from_any_other_source() {
        use crate::resolution::{Overloads, Shared};
        use serde_json::{json, Value};
        // PostGIS's cast of a `geometry` to `text`, which takes `text` off the trusted targets.
        let rows = vec![vec![json!("cast from"), json!("text"), json!([]), json!(oid::TEXT), Value::Null]];
        let mut trust = Trust { cast_targets: Some(Default::default()), non_null_params: true, param_types: vec![oid::INT4], ..Trust::default() };
        trust.overloads = Some(Shared(std::sync::Arc::new(Overloads::read(&rows, &mut trust.shadowed))));
        let fact = |sql: &str, leaves: &[DescribedColumn]| resolve(plan(sql, Dialect::Postgres, &trust).head[0].as_ref().expect("a claim"), Some(leaves));
        assert_eq!(fact("SELECT a::text FROM t", &[col(false, oid::INT4)]), Fact { non_null: true, type_oid: Some(oid::TEXT) });
        assert!(fact("SELECT 'x'::text", &[]).non_null);
        assert!(fact("SELECT $1::text", &[]).non_null);
        assert!(!fact("SELECT a::text FROM t", &[col(false, GEOMETRY)]).non_null);
        // A target no row names stays distrusted.
        assert!(!fact("SELECT a::int8 FROM t", &[col(false, oid::INT4)]).non_null);
    }

    #[test]
    fn a_value_converted_to_a_common_type_through_a_user_cast_function_proves_nothing() {
        use crate::resolution::{Overloads, Shared};
        use serde_json::{json, Value};
        // Two enums, the first converted to the second implicitly by a function that may answer
        // NULL, and their array types, converted element by element through it.
        const SOURCE: u32 = 70001;
        const TARGET: u32 = 70002;
        const SOURCES: u32 = 70003;
        const TARGETS: u32 = 70004;
        let rows = vec![
            vec![json!("converts"), Value::Null, Value::Null, json!(SOURCE), json!(TARGET)],
            vec![json!("converts items"), Value::Null, Value::Null, json!(SOURCES), json!(TARGETS)],
        ];
        let mut trust = Trust::default();
        trust.overloads = Some(Shared(std::sync::Arc::new(Overloads::read(&rows, &mut trust.shadowed))));
        let claim = |sql: &str, trust: &Trust| plan(sql, Dialect::Postgres, trust).head[0].clone().expect("a claim");
        let non_null = |sql: &str, leaves: &[DescribedColumn]| resolve(&claim(sql, &trust), Some(leaves)).non_null;
        let (source, target, maybe_target) = (col(false, SOURCE), col(false, TARGET), col(true, TARGET));
        // The source converted to the target's type passes through the function.
        assert!(!non_null("SELECT coalesce(a, b) FROM t", &[source.clone(), maybe_target.clone()]));
        assert!(!non_null("SELECT greatest(a, b) FROM t", &[source.clone(), maybe_target.clone()]));
        assert!(!non_null("SELECT CASE WHEN true THEN a ELSE b END FROM t", &[source.clone(), target.clone()]));
        assert!(!non_null("SELECT lag(a, 1, b) OVER () FROM t", &[source.clone(), target.clone()]));
        assert!(!non_null("SELECT b IN (a) FROM t", &[target.clone(), source.clone()]));
        // A value of the target's own type is converted by nothing, nor are values of one type,
        // nor an untyped literal, which takes the common type through its input function.
        assert!(non_null("SELECT coalesce(b, a) FROM t", &[target.clone(), source.clone()]));
        assert!(non_null("SELECT least(a, b) FROM t", &[source.clone(), target.clone()]));
        assert!(non_null("SELECT coalesce(a, a) FROM t", &[source.clone(), source.clone()]));
        assert!(non_null("SELECT coalesce(a, 'x') FROM t", &[source.clone()]));
        assert!(non_null("SELECT a IN (b) FROM t", &[source.clone(), target.clone()]));
        assert!(non_null("SELECT lag(b, 1, b) OVER () FROM t", &[target.clone(), target.clone()]));
        assert!(non_null("SELECT coalesce(a, NULL) FROM t", &[source.clone()]));
        // A parameter is of the type its describe gives it.
        let typed = |param: u32| Trust { param_types: vec![param], ..trust.clone() };
        assert!(!resolve(&claim("SELECT coalesce(a, $1) FROM t", &typed(TARGET)), Some(&[source.clone()])).non_null);
        assert!(resolve(&claim("SELECT coalesce(a, $1) FROM t", &typed(SOURCE)), Some(&[source.clone()])).non_null);
        // `ARRAY[…]` converts its elements, and `||` and `array_cat` their arrays element by
        // element, which leaves each array whole.
        let is_array = |t: u32| t == SOURCES || t == TARGETS;
        let items = |sql: &str, leaves: &[DescribedColumn]| items_nullable(&claim(sql, &trust), Some(leaves), &is_array);
        assert_eq!(items("SELECT ARRAY[a, b] FROM t", &[source.clone(), target.clone()]), Some(true));
        assert_eq!(items("SELECT ARRAY[ARRAY[a], ARRAY[b]] FROM t", &[source.clone(), target.clone()]), Some(true));
        assert_eq!(items("SELECT ARRAY[b, b] FROM t", &[target.clone(), target.clone()]), Some(false));
        assert_eq!(items("SELECT ARRAY[b] || ARRAY[a] FROM t", &[target.clone(), source.clone()]), Some(true));
        assert_eq!(items("SELECT array_cat(ARRAY[b], ARRAY[a]) FROM t", &[target.clone(), source.clone()]), Some(true));
        assert_eq!(items("SELECT ARRAY[b] || ARRAY[b] FROM t", &[target.clone(), target.clone()]), Some(false));
        assert!(non_null("SELECT ARRAY[b] || ARRAY[a] FROM t", &[target.clone(), source.clone()]));
        // `array_remove` converts its array to an array of its value's type; an array whose
        // elements the rules do not list may be of any type; a nested array of untyped literals
        // is `text[]` before the outer one converts it.
        assert_eq!(items("SELECT array_remove(ARRAY[a], b) FROM t", &[source.clone(), target.clone()]), Some(true));
        assert_eq!(items("SELECT array_remove(ARRAY[b], b) FROM t", &[target.clone(), target.clone()]), Some(false));
        assert_eq!(items("SELECT array_remove(ARRAY[a], NULL) FROM t", &[source.clone()]), Some(false));
        // A typed NULL converted through a function may be a value, which removes no NULL.
        assert_eq!(items("SELECT array_remove(ARRAY[b], NULL::e) FROM t", &[target.clone()]), Some(true));
        assert_eq!(items("SELECT ARRAY[b] || enum_range(NULL::e) FROM t", &[target.clone()]), Some(true));
        assert_eq!(items("SELECT ARRAY['x', 'y'] FROM t", &[]), Some(false));
        // Arrays of a type the build does not name may be converted element by element.
        assert_eq!(items("SELECT coalesce(ARRAY[a] || ARRAY[a], ARRAY[b] || ARRAY[b]) FROM t", &[source.clone(), source.clone(), target.clone(), target.clone()]), Some(true));
        // Arrays unify across their elements' categories, since every array type is of one.
        let across_rows = vec![vec![json!("converts across"), Value::Null, Value::Null, json!(oid::TEXT), json!(TARGET)]];
        let mut across = Trust::default();
        across.overloads = Some(Shared(std::sync::Arc::new(Overloads::read(&across_rows, &mut across.shadowed))));
        let text = col(false, oid::TEXT);
        assert_eq!(items_nullable(&claim("SELECT coalesce(ARRAY[a], ARRAY[b]) FROM t", &across), Some(&[text.clone(), target.clone()]), &is_array), Some(true));
        assert_eq!(items_nullable(&claim("SELECT ARRAY[ARRAY['x'], ARRAY[b]] FROM t", &across), Some(&[target.clone()]), &is_array), Some(true));
        assert_eq!(items_nullable(&claim("SELECT ARRAY[ARRAY[b], ARRAY[b]] FROM t", &across), Some(&[target.clone(), target.clone()]), &is_array), Some(false));
        assert!(resolve(&claim("SELECT coalesce(a, b) FROM t", &across), Some(&[text.clone(), target.clone()])).non_null);
        // A set operation's arms, converted to their common type.
        let (mut left, mut right) = (vec![source.clone(), col(false, SOURCES)], vec![target.clone(), col(false, TARGETS)]);
        convert_arms(&mut left, &mut right, &trust);
        assert!(left[0].nullable && !right[0].nullable);
        assert!(!left[1].nullable && left[1].nullable_items == Some(true) && right[1].nullable_items.is_none());
        // With no such cast nothing is converted through one; a catalog that did not answer may
        // have any.
        assert!(resolve(&claim("SELECT coalesce(a, b) FROM t", &Trust::default()), Some(&[source.clone(), maybe_target.clone()])).non_null);
        let unanswered = Trust { asked: Some(std::sync::Arc::new(HashSet::new())), ..Trust::default() };
        assert!(!resolve(&claim("SELECT coalesce(a, b) FROM t", &unanswered), Some(&[source.clone(), maybe_target.clone()])).non_null);
        assert!(resolve(&claim("SELECT coalesce(a, b) FROM t", &unanswered), Some(&[source.clone(), source.clone()])).non_null);
    }

    #[test]
    fn a_cast_resolves_by_the_cast_targets_not_by_the_shadowed_names() {
        use crate::resolution::{Overloads, Shared};
        use serde_json::{json, Value};
        // A user's cast function from `bool` to `int8`: `int8` is no trusted target, and no name
        // is shadowed.
        let rows = vec![vec![json!("cast from"), json!("int8"), json!([oid::BOOL]), json!(oid::INT8), Value::Null]];
        let mut trust = Trust { cast_targets: Some(std::sync::Arc::new(["text".to_string()].into_iter().collect())), ..Trust::default() };
        trust.overloads = Some(Shared(std::sync::Arc::new(Overloads::read(&rows, &mut trust.shadowed))));
        assert!(trust.shadowed.is_empty());
        assert_eq!(trust.resolves(Kind::Cast, "int8", &[Operand::Is(oid::BOOL)]), None);
        assert_eq!(trust.resolves(Kind::Cast, "int8", &[Operand::Is(oid::INT4)]), Some(Some(oid::INT8)));
        assert_eq!(trust.resolves(Kind::Cast, "text", &[Operand::Is(oid::BOOL)]), Some(None));
    }

    #[test]
    fn is_distinct_from_rests_on_the_equality_it_runs() {
        let trust = extended(Vec::new());
        let fact = |sql: &str, leaves: &[DescribedColumn]| resolve(plan(sql, Dialect::Postgres, &trust).head[0].as_ref().expect("a claim"), Some(leaves));
        // `=` of two `int4`s is the built-in's; of two of a type a user defined, theirs, which may
        // answer NULL and make the test NULL.
        assert_eq!(fact("SELECT a IS DISTINCT FROM b FROM t", &[col(true, oid::INT4), col(true, oid::INT4)]), Fact { non_null: true, type_oid: Some(oid::BOOL) });
        assert!(!fact("SELECT a IS NOT DISTINCT FROM b FROM t", &[col(false, VECTOR), col(false, VECTOR)]).non_null);
        // Beside a NULL no `=` runs.
        assert!(fact("SELECT a IS DISTINCT FROM NULL FROM t", &[col(false, VECTOR)]).non_null);
        // With `=` the built-in's alone, nothing to check.
        assert_eq!(pg("SELECT a IS DISTINCT FROM b FROM t").head[0], Some(Expr::NonNull(Some(oid::BOOL))));
        // NULLIF claims nothing whatever its `=` is.
        assert_eq!(pg("SELECT nullif(1, 2)").head[0], Some(Expr::Unknown));
    }

    #[test]
    fn a_call_that_may_be_a_column_of_its_row_argument_proves_nothing() {
        const PAIR: u32 = 20400;
        const CITEXT: u32 = 20500;
        let fact = |sql: &str, leaves: &[DescribedColumn], trust: &Trust| resolve(plan(sql, Dialect::Postgres, trust).head[0].as_ref().expect("a claim"), Some(leaves)).non_null;
        let plain = Trust::default();
        // `length(t)` over a row no `length` takes is the row's column `length`, which may be
        // NULL: a table's or a composite type's row, `record`, a shared catalog's row.
        assert!(fact("SELECT length(name) FROM t", &[col(false, oid::TEXT)], &plain));
        for row in [PAIR, 2249, 1248, 12001] {
            assert!(!fact("SELECT length(p) FROM t", &[col(false, row)], &plain), "{row}");
            assert!(!fact("SELECT abs(p) FROM t", &[col(false, row)], &plain), "{row}");
        }
        assert!(!fact("SELECT md5(t) FROM t", &[col(false, PAIR)], &plain));
        // Qualified or decorated, it is the function.
        assert!(fact("SELECT pg_catalog.length(p) FROM t", &[col(false, PAIR)], &plain));
        // A call or a constant the rules read is no row whatever its type, and a call over it is the
        // function where it is non-null.
        assert!(fact("SELECT length(upper(name)) FROM t", &[col(false, oid::TEXT)], &plain));
        assert!(fact("SELECT length(name || 'x') FROM t", &[col(false, oid::TEXT)], &plain));
        assert!(fact("SELECT abs(length(name)) FROM t", &[col(false, oid::TEXT)], &plain));
        assert!(fact("SELECT md5('x')", &[], &plain));
        // `max` of a row may be a row, and a column of its own over a `record` before 16; `max` of
        // text is text.
        assert!(!fact("SELECT length(max(p)) FROM t GROUP BY id", &[col(false, PAIR)], &plain));
        assert!(fact("SELECT length(max(p)) FROM t GROUP BY id", &[col(false, oid::TEXT)], &plain));
        // A function of no argument over one is that column alone; `concat_ws` of one too.
        assert_eq!(pg("SELECT now(t) FROM t").head[0], Some(Expr::Unknown));
        assert!(!fact("SELECT concat_ws(p) FROM t", &[col(false, PAIR)], &plain));
        // Under a GROUP BY an aggregate of a row may be its column too.
        assert!(!fact("SELECT sum(p) FROM t GROUP BY id", &[col(false, PAIR)], &plain));
        assert!(fact("SELECT sum(n) FROM t GROUP BY id", &[col(false, oid::INT4)], &plain));
        // A function that takes any row is one over it.
        assert!(fact("SELECT to_jsonb(p) FROM t", &[col(false, PAIR)], &plain));
        // A type of a user's is no row where the trust query lists it a scalar, and the built-in
        // rows are the ones it lists.
        use crate::resolution::{Overloads, Shared};
        use serde_json::{json, Value};
        let rows = vec![vec![json!("rows"), Value::Null, json!([71, 1248, 2249]), Value::Null, Value::Null], vec![json!("scalars"), Value::Null, json!([CITEXT]), Value::Null, Value::Null]];
        let mut listed = Trust::default();
        listed.overloads = Some(Shared(std::sync::Arc::new(Overloads::read(&rows, &mut listed.shadowed))));
        assert!(fact("SELECT length(h) FROM t", &[col(false, CITEXT)], &listed));
        assert!(!fact("SELECT length(h) FROM t", &[col(false, CITEXT)], &plain));
        assert!(!fact("SELECT length(p) FROM t", &[col(false, PAIR)], &listed));
        assert!(!fact("SELECT length(p) FROM t", &[col(false, 1248)], &listed));
        assert!(fact("SELECT length(p) FROM t", &[col(false, 12001)], &listed));
    }

    #[test]
    fn a_strict_where_on_a_shadowed_name_narrows_where_its_operands_resolve_to_the_built_in() {
        let trust = extended(vec![oid::TEXT]);
        let fact = |sql: &str, leaves: &[DescribedColumn], at: usize| resolve(plan(sql, Dialect::Postgres, &trust).head[at].as_ref().expect("a claim"), Some(leaves)).non_null;
        // The probe reads the WHERE's column: a `text` beside a parameter typed `text`.
        assert!(fact("SELECT name FROM t WHERE name = $1", &[col(true, oid::TEXT)], 0));
        assert!(!fact("SELECT name FROM t WHERE name = $1", &[col(true, VECTOR)], 0));
        // The expressions that read the column are narrowed too.
        let p = plan("SELECT name || 'x' AS shout FROM t WHERE name = $1", Dialect::Postgres, &trust);
        assert!(p.reads_leaves());
        let leaves = [col(true, oid::TEXT), col(true, oid::TEXT)];
        assert!(resolve(p.head[0].as_ref().unwrap(), Some(&leaves)).non_null);
        // No describe of the parameter: it may be of any type.
        let untyped = extended(Vec::new());
        assert!(!resolve(plan("SELECT name FROM t WHERE name = $1", Dialect::Postgres, &untyped).head[0].as_ref().unwrap(), Some(&[col(true, oid::TEXT)])).non_null);
        // A NULL a probe wrote for a parameter is of any type too.
        assert!(!fact("SELECT name FROM t WHERE name = NULL", &[col(true, oid::TEXT)], 0));
    }

    #[test]
    fn a_statement_s_json_in_its_tree_is_the_statement_written_out_with_each_list_read_in_step() {
        let statements = [
            "SELECT DISTINCT ON (generate_series(1, 2)) generate_series(1, a) AS g, count(*) OVER w AS n FROM t GROUP BY unnest(ARRAY[a]), a WINDOW w AS (ORDER BY generate_series(1, 3)) ORDER BY generate_series(1, 4) FOR UPDATE",
            "WITH w AS (SELECT 1 AS x) SELECT (SELECT count(*) FROM u WHERE u.a = t.a) AS c FROM t, w HAVING count(*) > 0",
            "INSERT INTO t (a) VALUES (1) RETURNING generate_series(1, a) AS g, unnest(ARRAY[a]) AS u",
            "UPDATE t SET a = 1 FROM u WHERE u.a = t.a RETURNING old.a, new.a, generate_series(1, 2)",
            "DELETE FROM t USING u RETURNING lower(t.b)",
            "MERGE INTO t USING u ON t.a = u.a WHEN MATCHED THEN DELETE RETURNING generate_series(1, 2) AS g",
            "INSERT INTO t (a) VALUES (1)",
        ];
        for sql in statements {
            let tree = crate::stack::view(sql).unwrap();
            let top = tree.protobuf.stmts[0].stmt.as_deref().and_then(|n| n.node.as_ref()).unwrap();
            let written = match top {
                NodeEnum::SelectStmt(s) => serde_json::to_value(s),
                NodeEnum::InsertStmt(s) => serde_json::to_value(s),
                NodeEnum::UpdateStmt(s) => serde_json::to_value(s),
                NodeEnum::DeleteStmt(s) => serde_json::to_value(s),
                NodeEnum::MergeStmt(s) => serde_json::to_value(s),
                _ => unreachable!(),
            };
            let json = tree.statement_json().unwrap();
            assert_eq!(json, &written.unwrap(), "{sql}");
            let (targets, ..) = crate::jsonshape::top_context(top).unwrap();
            let lists = match top {
                NodeEnum::SelectStmt(s) => in_step(s).to_vec(),
                _ => vec![(RETURNING_AT, targets)],
            };
            // A list the JSON holds is there as it is written out; one it does not is empty.
            for (at, list) in lists {
                match json.pointer(at) {
                    Some(found) => assert_eq!(found, &serde_json::to_value(list).unwrap(), "{sql}: {at}"),
                    None => assert!(list.is_empty(), "{sql}: {at}"),
                }
            }
            // Read from the tree's JSON or written out, the rules read the same.
            let trust = Trust::default();
            assert_eq!(targets_lockstep(top, targets, Some(json), Dialect::Postgres, &trust), targets_lockstep(top, targets, None, Dialect::Postgres, &trust), "{sql}");
            if let NodeEnum::SelectStmt(s) = top {
                assert_eq!(untested(s, Some(json), &trust, None), untested(s, None, &trust, None), "{sql}");
            }
        }
        // Each list counts: two calls that may return a set, one in the select list and one in
        // each other list in turn, run in step, and one alone does not.
        let lockstep = |sql: &str| {
            let tree = crate::stack::view(sql).unwrap();
            let top = tree.protobuf.stmts[0].stmt.as_deref().and_then(|n| n.node.as_ref()).unwrap();
            let (targets, ..) = crate::jsonshape::top_context(top).unwrap();
            targets_lockstep(top, targets, tree.statement_json(), Dialect::Postgres, &Trust::default())
        };
        for other in ["ORDER BY generate_series(1, 2)", "GROUP BY generate_series(1, 2)", "WINDOW w AS (PARTITION BY generate_series(1, 2))"] {
            assert!(lockstep(&format!("SELECT generate_series(1, 3) AS a FROM t {other}")), "{other}");
            assert!(!lockstep(&format!("SELECT 1 AS a FROM t {other}")), "{other}");
        }
        assert!(lockstep("SELECT DISTINCT ON (generate_series(1, 2)) generate_series(1, 3) AS a FROM t"));
        assert!(!lockstep("SELECT unnest(array[1]), json_array(select unnest(array[2]))"));
        assert!(lockstep("SELECT unnest(array[1]), json_array(unnest(array[2]))"));
    }

    #[test]
    fn a_name_the_host_never_asked_about_is_no_built_in() {
        // Every name a rule reads is asked about, the set-returning functions of FROM included.
        let names = postgres_function_names();
        assert!(FROM_FUNCTIONS.iter().all(|(name, ..)| names.contains(name)));
        // And each a rule names by itself.
        for name in ["count", "row_number", "rank", "dense_rank", "percent_rank", "cume_dist", "ntile", "lag", "lead", "array_agg", "random", "unnest", "uuidv4", "uuidv7", "gen_random_uuid", "uuid_extract_version", "array_remove", "array_append", "array_prepend", "substring", POSTGRES_ENUM_RANGE] {
            assert!(names.contains(&name), "{name}");
        }
        let asked = |names: &[&str]| Trust { asked: Some(std::sync::Arc::new(names.iter().map(|n| n.to_string()).collect())), cast_targets: None, ..Trust::default() };
        let trust = asked(&["lower"]);
        assert!(trust.builtin("lower") && !trust.builtin("jsonb_each_text") && !trust.aggregates("count", 1));
        assert_eq!(trust.resolves(Kind::Function, "jsonb_each_text", &[Operand::Unknown]), None);
        assert!(!first(&plan("SELECT count(*) FROM t", Dialect::Postgres, &trust)).non_null);
        assert!(first(&plan("SELECT count(*) FROM t", Dialect::Postgres, &asked(&["count"]))).non_null);
    }

    #[test]
    fn a_shadowed_name_proves_nothing() {
        let trust = Trust { shadowed: ["count".to_string(), "=".to_string()].into_iter().collect(), cast_targets: None, ..Default::default() };
        assert!(!first(&plan("SELECT count(*) FROM t", Dialect::Postgres, &trust)).non_null);
        assert!(!first(&plan("SELECT 1 = 1", Dialect::Postgres, &trust)).non_null);
        assert!(first(&plan("SELECT 1 + 1", Dialect::Postgres, &trust)).non_null);
    }

    #[test]
    fn a_scalar_subquery_is_non_null_only_as_an_ungrouped_aggregate() {
        let answered = answered(&[]);
        assert!(first(&pg("SELECT (SELECT count(*) FROM todos t WHERE t.owner_id = o.id) AS n FROM owners o")).non_null);
        assert!(first(&plan("SELECT (SELECT coalesce(max(t.n), 0) FROM todos t) AS n", Dialect::Postgres, &answered)).non_null);
        // `max(t.n)` may be a column of `t.n` where a row type has a column `max`, or a catalog
        // that did not answer may, and a row the statement builds may.
        assert!(!first(&pg("SELECT (SELECT coalesce(max(t.n), 0) FROM todos t) AS n")).non_null);
        assert!(!first(&plan("SELECT (SELECT coalesce(max(t.n), 0) FROM todos t) AS n", Dialect::Postgres, &self::answered(&["max"]))).non_null);
        assert!(!first(&plan("SELECT (SELECT coalesce(max(q), 0) FROM (SELECT n AS max FROM todos) q) AS n", Dialect::Postgres, &answered)).non_null);
        // An argument that is no row for certain makes it the aggregate, and so does a column of a
        // type that is none, which the catalog gives.
        assert!(first(&plan("SELECT (SELECT coalesce(max(t.n + 1), 0) FROM todos t) AS n", Dialect::Postgres, &self::answered(&["max"]))).non_null);
        let typed = Columns::from_rows(&[
            vec![serde_json::json!("todos"), serde_json::json!(["id", "owner_id", "title", "n"]), serde_json::json!([oid::INT4, oid::INT4, oid::TEXT, oid::INT4])],
            vec![serde_json::json!("pairs"), serde_json::json!(["id", "p"]), serde_json::json!([oid::INT4, 20400])],
        ]);
        let listed = self::answered(&["max"]);
        let typed_plan = |sql: &str| first(&super::plan(sql, Dialect::Postgres, &listed, &typed)).non_null;
        assert!(typed_plan("SELECT (SELECT coalesce(max(t.n), 0) FROM todos t) AS n"));
        assert!(typed_plan("SELECT (SELECT coalesce(max(n), 0) FROM todos) AS n"));
        assert!(!typed_plan("SELECT (SELECT coalesce(max(x.p), 0) FROM pairs x) AS n"));
        assert!(!typed_plan("SELECT (SELECT coalesce(max(t), 0) FROM todos t) AS n"));
        // A bare name two items show is no column of either for certain.
        assert!(!typed_plan("SELECT (SELECT coalesce(max(id), 0) FROM todos, pairs) AS n"));
        // Not an aggregate: it may match no row.
        assert!(!first(&pg("SELECT (SELECT 1 FROM todos LIMIT 1) AS n")).non_null);
        // An aggregate whose one row a clause can take away.
        for sql in [
            "SELECT (SELECT count(*) FROM todos GROUP BY owner_id) AS n",
            "SELECT (SELECT count(*) FROM todos HAVING false) AS n",
            "SELECT (SELECT count(*) FROM todos LIMIT 0) AS n",
            "SELECT (SELECT count(*) FROM todos OFFSET 1) AS n",
        ] {
            assert!(!first(&pg(sql)).non_null, "{sql}");
        }
        // A window call is not an aggregate, and neither is SQLite's two-argument `max`.
        assert!(!first(&pg("SELECT (SELECT coalesce(count(*) OVER (), 0) FROM todos) AS n")).non_null);
        assert!(!first(&lite("SELECT (SELECT coalesce(max(a, b), 0) FROM t) AS n")).non_null);
        // A non-null aggregate still needs a non-null value.
        assert!(!first(&pg("SELECT (SELECT max(n) FROM todos) AS n")).non_null);
        // A set-returning call in the target, a user's function or operator among them, makes
        // the one row as many as it returns, none included, whatever the value would be.
        for sql in [
            "SELECT (SELECT generate_series(1, count(*)::int) FROM todos) AS n",
            "SELECT (SELECT count(*) + generate_series(1, 0) FROM todos) AS n",
            "SELECT (SELECT count(*)::text || (generate_series(1, 0) IS NULL)::text FROM todos) AS n",
            "SELECT (SELECT count(*)::text || (f() IS NULL)::text FROM todos) AS n",
            "SELECT (SELECT count(*)::text || (public.abs(1) IS NULL)::text FROM todos) AS n",
            "SELECT (SELECT count(*)::text || ((1 <<->> 2) IS NULL)::text FROM todos) AS n",
            "SELECT (SELECT generate_series(1, 0)) AS n",
            "SELECT (SELECT unnest('{}'::int[]) IS NULL) AS n",
            "SELECT (SELECT (1 <<->> 2) IS NULL) AS n",
        ] {
            assert!(!first(&pg(sql)).non_null, "{sql}");
        }
        // Postgres refuses one in an aggregate's arguments, so they are not read; and a built-in
        // function or operator the rules read returns no set.
        for sql in [
            "SELECT (SELECT count(f(t.n)) FROM todos t) AS n",
            "SELECT (SELECT count(*)::text || (abs(1) IS NULL)::text FROM todos) AS n",
            "SELECT (SELECT count(*)::text || ((1 BETWEEN 0 AND 2) IS NULL)::text FROM todos) AS n",
            "SELECT (SELECT pg_catalog.count(*) FROM todos) AS n",
            "SELECT (SELECT ((1 BETWEEN 0 AND 2) IS NULL)::int + 1) AS n",
            "SELECT (SELECT abs(-1)) AS n",
        ] {
            assert!(first(&pg(sql)).non_null, "{sql}");
        }
        // An aggregate over columns of the query around the subquery only is that query's, and
        // the subquery a row per row of its own FROM; with `WITHIN GROUP` it is never read here.
        for sql in [
            "SELECT (SELECT count(o.id) FROM todos t WHERE false) AS n FROM owners o",
            "SELECT (SELECT count(o.id) FILTER (WHERE o.id > 0) FROM todos t) AS n FROM owners o",
            "SELECT (SELECT coalesce(max(o.id), 0) FROM todos) AS n FROM owners o",
            "SELECT (SELECT count((SELECT t.id FROM owners t LIMIT 1) + o.id) FROM todos t WHERE false) AS n FROM owners o",
            "SELECT (SELECT coalesce(mode() WITHIN GROUP (ORDER BY o.id), 0) FROM todos t WHERE false) AS n FROM owners o",
        ] {
            assert!(!first(&pg(sql)).non_null, "{sql}");
        }
        for sql in [
            "SELECT (SELECT count(t.id) FROM todos t WHERE t.owner_id = o.id) AS n FROM owners o",
            "SELECT (SELECT count(todos.id) FROM todos WHERE todos.owner_id = o.id) AS n FROM owners o",
            "SELECT (SELECT count(id) FROM todos WHERE owner_id = o.id) AS n FROM owners o",
            "SELECT (SELECT count(o.id + t.id) FROM todos t) AS n FROM owners o",
            "SELECT (SELECT count(t.*) FROM todos t) AS n FROM owners o",
            "SELECT (SELECT count(1) FROM todos t WHERE t.owner_id = o.id) AS n FROM owners o",
            "SELECT (SELECT count(title) FROM (SELECT id, title FROM todos) t WHERE false) AS n FROM owners",
            "WITH t AS (SELECT * FROM todos) SELECT (SELECT coalesce(sum(n), 0) FROM t) AS n FROM owners",
        ] {
            assert!(first(&plan(sql, Dialect::Postgres, &answered)).non_null, "{sql}");
        }
        // A bare column is the innermost FROM's that has it: `name` is a column of `owners` alone,
        // so these aggregates are the outer query's too.
        for sql in [
            "SELECT (SELECT count(name) FROM todos WHERE false) AS n FROM owners",
            "SELECT (SELECT coalesce(max(length(name)), 0) FROM todos) AS n FROM owners",
            "SELECT (SELECT count(*) FILTER (WHERE name <> '') FROM todos) AS n FROM owners",
            "SELECT (SELECT count(t.id) + (SELECT count(name) FROM todos WHERE false) FROM todos t) AS n FROM owners",
            "SELECT (SELECT count(name) FROM (SELECT id, title FROM todos) t) AS n FROM owners",
            "WITH todos AS (SELECT id FROM owners) SELECT (SELECT count(title) FROM todos) AS n FROM owners",
        ] {
            assert!(!first(&pg(sql)).non_null, "{sql}");
        }
        // Without the columns of the subquery's FROM nothing says whose a bare column is.
        let bare = "SELECT (SELECT count(id) FROM todos WHERE owner_id = o.id) AS n FROM owners o";
        assert!(!first(&super::plan(bare, Dialect::Postgres, &Trust::default(), &Columns::default())).non_null);
        assert!(!first(&pg("SELECT (SELECT count(id) FROM unlisted) AS n FROM owners")).non_null);
    }

    #[test]
    fn a_column_reference_in_an_expression_is_a_leaf_over_the_same_from() {
        let p = pg("SELECT t.title || ' by ' || u.name AS label, t.id FROM todos t LEFT JOIN users u ON u.id = t.owner_id");
        assert_eq!(p.leaves.as_deref(), Some("SELECT t.title AS a0, u.name AS a1 FROM todos t LEFT JOIN users u ON u.id = t.owner_id"));
        assert!(p.reads_leaves());
        assert_eq!(p.head[1], None, "a plain column reference is the describe tier's");
        let label = p.head[0].as_ref().unwrap();
        assert!(resolve(label, Some(&[col(false, oid::TEXT), col(false, oid::TEXT)])).non_null);
        assert!(!resolve(label, Some(&[col(false, oid::TEXT), col(true, oid::TEXT)])).non_null);
        assert!(!resolve(label, None).non_null, "no probe, no proof");
        // On SQLite a leaf carries its described type through a function the host registered.
        let host = Trust { total: [("reylo_html".to_string(), oid::TEXT)].into_iter().collect(), ..Default::default() };
        let h = plan("SELECT id, reylo_html(title) AS title_html FROM todos WHERE owner_id = ?1 ORDER BY title", Dialect::Sqlite, &host);
        // The probe filters by the WHERE, a placeholder there written as a NULL of no type.
        assert_eq!(h.leaves.as_deref(), Some("SELECT title AS a0 FROM todos WHERE owner_id = NULL::unknown"));
        assert_eq!(resolve(h.head[1].as_ref().unwrap(), Some(&[col(false, oid::TEXT)])), Fact { non_null: true, type_oid: Some(oid::TEXT) });
        // RETURNING reads the written relation.
        let r = pg("UPDATE todos SET done = true WHERE id = $1 RETURNING title || '!' AS shout");
        assert_eq!(r.leaves.as_deref(), Some("SELECT title AS a0 FROM todos"));
    }

    #[test]
    fn returning_reads_the_old_and_the_new_row_as_the_written_relations() {
        let text = |nullable: bool| col(nullable, oid::TEXT);
        let fact = |p: &Plan, i: usize, leaves: &[DescribedColumn]| resolve(p.head[i].as_ref().unwrap(), Some(leaves)).non_null;
        // PostgreSQL 18: an UPDATE has both rows, by the names the clause gives them or by `old`
        // and `new`, and the leaf probe reads each as the written relation's.
        let u = pg("UPDATE todos t SET done = true WHERE id = $1 RETURNING WITH (OLD AS o) o.title || ' -> ' || new.title AS change, upper(new.title) AS up, o.title");
        assert_eq!(u.leaves.as_deref(), Some("SELECT t.title AS a0, t.title AS a1, t.title AS a2 FROM todos t"));
        assert!(fact(&u, 0, &[text(false), text(false), text(false)]) && fact(&u, 1, &[text(false), text(false), text(false)]));
        assert_eq!(u.head[2], None, "a plain reference is the describe tier's");
        // An INSERT has no old row, so what reads one is NULL unless the expression says otherwise.
        let i = pg("INSERT INTO todos (title) VALUES ($1) ON CONFLICT (id) DO UPDATE SET title = excluded.title RETURNING old.title || '!' AS was, new.title || '!' AS now, old.id IS NULL AS inserted, coalesce(old.title, '') AS before, CASE WHEN old.title IS NOT NULL THEN old.title ELSE '' END AS tested");
        assert_eq!(i.leaves.as_deref(), Some("SELECT todos.title AS a0, todos.title AS a1, todos.title AS a2, todos.title AS a3 FROM todos"));
        let leaves = [text(false), text(false), text(false), text(false)];
        assert_eq!((0..5).map(|n| fact(&i, n, &leaves)).collect::<Vec<_>>(), [false, true, true, true, true]);
        // A DELETE has no new row.
        let d = pg("DELETE FROM todos WHERE id = $1 RETURNING WITH (NEW AS n) n.title || '' AS now, coalesce(n.title, old.title) AS either");
        assert_eq!((0..2).map(|n| fact(&d, n, &[text(false), text(false), text(false)])).collect::<Vec<_>>(), [false, true]);
        // A relation of the name is the one read: the leaf stays as written.
        let named = pg("DELETE FROM todos AS new WHERE id = $1 RETURNING new.title || '' AS title");
        assert_eq!(named.leaves.as_deref(), Some("SELECT new.title AS a0 FROM todos new"));
        assert!(fact(&named, 0, &[text(false)]));
        // A MERGE names its action for every row, and reads its source through an outer join
        // where it acts on target rows the source does not match.
        let m = pg("MERGE INTO todos t USING drafts s ON t.id = s.id WHEN MATCHED THEN UPDATE SET title = s.title WHEN NOT MATCHED BY SOURCE THEN DELETE RETURNING merge_action() AS action, s.title || '' AS source, old.title || '' AS was, new.title || '' AS now");
        assert_eq!(m.leaves.as_deref(), Some("SELECT s.title AS a0, t.title AS a1, t.title AS a2 FROM todos t LEFT JOIN drafts s ON false"));
        assert_eq!(resolve(m.head[0].as_ref().unwrap(), None), Fact { non_null: true, type_oid: Some(oid::TEXT) });
        // The source's leaf is nullable in the probe's own describe, by the join.
        assert_eq!((1..4).map(|n| fact(&m, n, &[text(true), text(false), text(false)])).collect::<Vec<_>>(), [false, true, false]);
        let matched = pg("MERGE INTO todos t USING drafts s ON t.id = s.id WHEN MATCHED THEN UPDATE SET title = s.title RETURNING s.title || '' AS source");
        assert_eq!(matched.leaves.as_deref(), Some("SELECT s.title AS a0 FROM todos t, drafts s"));
    }

    #[test]
    fn a_grouping_key_is_null_in_a_grouping_set_that_leaves_it_out() {
        let nullable = |sql: &str| pg(sql).head.iter().map(|c| !resolve(c.as_ref().unwrap(), None).non_null).collect::<Vec<_>>();
        // By its name, its position and its expression; an aggregate of it, GROUPING of it and a
        // column outside every grouping set are what they are.
        assert_eq!(nullable("SELECT 1 AS one, count(*) AS n FROM todos GROUP BY ROLLUP (one)"), [true, false]);
        // A key that reads no column may be any value no aggregate gives, however it is spelled.
        assert_eq!(nullable("SELECT 1 AS one, 'x' AS x FROM todos GROUP BY CUBE (1)"), [true, true]);
        assert_eq!(nullable("SELECT generate_series(1, n) + 1 AS g, count(n) AS c, GROUPING(generate_series(1, n)) AS k FROM todos GROUP BY ROLLUP (generate_series(1, n))"), [true, false, false]);
        assert_eq!(nullable("SELECT lower('A') AS l FROM todos GROUP BY GROUPING SETS ((lower('A')), ())"), [true]);
        // A function's alias and its one column's name are one value, whichever the key is written by.
        assert_eq!(nullable("SELECT coalesce(u, 0) AS n FROM unnest(ARRAY[1, 2]) AS u (x) GROUP BY ROLLUP (coalesce(x, 0))"), [true]);
        assert_eq!(nullable("SELECT concat(tag, '') AS k, count(*) AS n FROM jsonb_array_elements_text('[]') AS tag GROUP BY ROLLUP (concat(value, ''))"), [true, false]);
        assert_eq!(nullable("SELECT concat(tag, '') AS k FROM jsonb_array_elements_text(from_json => '[]') AS tag GROUP BY ROLLUP (concat(value, ''))"), [true]);
        assert_eq!(nullable("SELECT coalesce(x, 0) AS n FROM todos t JOIN unnest(ARRAY[1, 2]) AS u (x) ON true GROUP BY ROLLUP (coalesce(u, 0))"), [true]);
    }

    #[test]
    fn a_grouping_set_nulls_its_keys_over_the_leaves() {
        // The leaves prove what the sets leave alone; a target that holds a key is nulled after.
        let p = pg("SELECT owner_id || '' AS o, count(*) AS n FROM todos GROUP BY ROLLUP (owner_id)");
        assert!(p.leaves.is_some());
        assert!(!resolve(p.head[0].as_ref().unwrap(), Some(&[col(false, oid::TEXT)])).non_null);
        assert!(resolve(p.head[1].as_ref().unwrap(), None).non_null, "a count is still a count");
    }

    #[test]
    fn a_star_splits_the_claims_around_it() {
        let p = pg("SELECT 'a' AS x, t.*, count(*) OVER () AS total FROM tags t");
        assert!(p.star);
        let claims = p.claims(5);
        assert!(claims[0].is_some() && claims[1].is_none() && claims[3].is_none() && claims[4].is_some());
        // A describe with fewer columns than the plan names claims nothing.
        assert!(pg("SELECT 'a', 'b'").claims(3).iter().all(Option::is_none));
    }

    #[test]
    fn a_set_operation_plans_its_arms() {
        let p = pg("WITH d AS (SELECT id FROM todos) SELECT id, title FROM todos WHERE done UNION ALL SELECT id, title FROM todos WHERE id IN (SELECT id FROM d)");
        let set = p.set_op.expect("a set operation");
        assert_eq!(set.kind, SetKind::Union);
        assert_eq!(set.left, "WITH d AS (SELECT id FROM todos) SELECT id, title FROM todos WHERE done");
        assert_eq!(set.right, "WITH d AS (SELECT id FROM todos) SELECT id, title FROM todos WHERE id IN (SELECT id FROM d)");
        assert!(p.head.is_empty());
        // Nested operations nest: the left arm is itself a set operation.
        let n = pg("SELECT 1 UNION SELECT 2 EXCEPT SELECT 3");
        assert_eq!(n.set_op.map(|s| (s.kind, s.left)), Some((SetKind::Except, "SELECT 1 UNION SELECT 2".to_string())));
        assert_eq!(lite("SELECT ?1 AS a INTERSECT SELECT 'x'").set_op.map(|s| s.left), Some("SELECT $1 AS a".to_string()));
    }

    #[test]
    fn set_operation_columns_combine_per_arm() {
        let (nn, nul) = (col(false, oid::UUID), col(true, oid::UUID));
        let facts = |kind, l: &DescribedColumn, r: &DescribedColumn| combine(kind, &[l.clone()], &[r.clone()]).unwrap()[0].non_null;
        assert!(facts(SetKind::Union, &nn, &nn));
        assert!(!facts(SetKind::Union, &nn, &nul), "one nullable arm makes a UNION column nullable");
        assert!(!facts(SetKind::Union, &nul, &nn));
        assert!(facts(SetKind::Intersect, &nul, &nn));
        assert!(!facts(SetKind::Intersect, &nul, &nul));
        assert!(facts(SetKind::Except, &nn, &nul));
        assert!(!facts(SetKind::Except, &nul, &nn));
        assert!(combine(SetKind::Union, &[nn.clone()], &[]).is_none());
    }

    #[test]
    fn a_values_arm_is_non_null_where_every_row_is() {
        let p = pg("VALUES (1, 'a'), (2, NULL)");
        assert!(resolve(p.head[0].as_ref().unwrap(), None).non_null);
        assert!(!resolve(p.head[1].as_ref().unwrap(), None).non_null);
    }

    #[test]
    fn a_group_is_never_empty_so_its_aggregate_follows_the_argument() {
        let p = pg("SELECT user_id, sum(views) AS total, max(views) AS top, array_agg(title) AS titles, sum(views) FILTER (WHERE views > 0) AS some, sum(views) OVER (ROWS BETWEEN 1 FOLLOWING AND 1 FOLLOWING) AS next FROM posts GROUP BY user_id");
        // One leaf per column reference read: five of `views` here.
        let views = [col(false, oid::INT4), col(false, oid::INT4), col(false, oid::INT4), col(false, oid::INT4), col(false, oid::INT4)];
        assert_eq!(p.head[0], None);
        assert!(resolve(p.head[1].as_ref().unwrap(), Some(&views)).non_null);
        assert!(resolve(p.head[2].as_ref().unwrap(), Some(&views)).non_null);
        assert!(resolve(p.head[3].as_ref().unwrap(), Some(&views)).non_null);
        // A FILTER can leave the group no rows, and a frame that leaves out the current row can be
        // empty.
        assert!(!resolve(p.head[4].as_ref().unwrap(), Some(&views)).non_null);
        assert!(!resolve(p.head[5].as_ref().unwrap(), Some(&views)).non_null);
        // A nullable argument, no GROUP BY, a grouping set, or SQLite (a sum can be NaN, which it stores as NULL).
        assert!(!resolve(p.head[1].as_ref().unwrap(), Some(&[col(true, oid::INT4)])).non_null);
        assert!(!first(&pg("SELECT sum(views) AS total FROM posts")).non_null);
        assert!(!resolve(pg("SELECT sum(views) AS total FROM posts GROUP BY ROLLUP (user_id)").head[0].as_ref().unwrap(), Some(&views)).non_null);
        assert!(!resolve(lite("SELECT sum(views) AS total FROM posts GROUP BY user_id").head[0].as_ref().unwrap(), Some(&views)).non_null);
    }

    #[test]
    fn a_json_aggregate_under_a_group_by_is_never_null() {
        // A group has a row, and a JSON aggregate writes a NULL input as a JSON null: the value is
        // there whatever its argument holds, so no leaf is asked about.
        for sql in [
            "SELECT kind, jsonb_agg(payload ORDER BY id) AS payloads FROM events GROUP BY kind",
            "SELECT kind, json_agg(note) AS notes FROM events GROUP BY kind",
            "SELECT kind, jsonb_object_agg(id, note) AS notes FROM events GROUP BY kind",
            "SELECT kind, json_object_agg(id, payload) AS by_id FROM events GROUP BY kind",
        ] {
            assert_eq!(pg(sql).head[1], Some(Expr::NonNull(None)), "{sql}");
        }
        // A FILTER can leave a group no rows, a window frame can be empty, and without a GROUP BY,
        // or with a grouping set (`GROUP BY ()` over no rows is one row), there may be no rows.
        for sql in [
            "SELECT kind, jsonb_agg(payload) FILTER (WHERE id > 1) AS payloads FROM events GROUP BY kind",
            "SELECT kind, jsonb_agg(payload) OVER (ROWS BETWEEN 1 FOLLOWING AND 1 FOLLOWING) AS next FROM events GROUP BY kind, payload",
            "SELECT 1, jsonb_agg(payload) AS payloads FROM events",
            "SELECT kind, jsonb_agg(payload) AS payloads FROM events GROUP BY ROLLUP (kind)",
            "SELECT kind, jsonb_agg(payload) AS payloads FROM events GROUP BY GROUPING SETS ((kind), ())",
        ] {
            let p = pg(sql);
            assert!(p.head[1].as_ref().is_none_or(|e| !resolve(e, Some(&[col(false, oid::JSONB), col(false, oid::JSONB)])).non_null), "{sql}");
        }
        // A user's function of the name may return NULL.
        let shadowed = Trust { shadowed: ["jsonb_agg".to_string()].into_iter().collect(), ..Default::default() };
        assert_ne!(plan("SELECT kind, jsonb_agg(payload) FROM events GROUP BY kind", Dialect::Postgres, &shadowed).head[1], Some(Expr::NonNull(None)));
        // `string_agg` and `max` skip NULLs, so a group of NULLs is NULL: they follow the argument.
        let p = pg("SELECT kind, string_agg(note, ', ') AS notes, max(note) AS top FROM events GROUP BY kind");
        assert!(!resolve(p.head[1].as_ref().unwrap(), Some(&[col(true, oid::TEXT)])).non_null);
        assert!(resolve(p.head[1].as_ref().unwrap(), Some(&[col(false, oid::TEXT)])).non_null);
        assert!(!resolve(p.head[2].as_ref().unwrap(), Some(&[col(true, oid::TEXT), col(true, oid::TEXT)])).non_null);
        // Inside a scalar subquery the aggregate may be the outer query's.
        assert!(!first(&pg("SELECT (SELECT jsonb_agg(e.id) FROM events e GROUP BY e.kind LIMIT 1) AS ids")).non_null);
    }

    #[test]
    fn row_not_null_requires_its_immediate_fields_only() {
        let p = pg("SELECT a, b, c FROM t WHERE ROW(a, b, ROW(c)) IS NOT NULL");
        assert_eq!(p.head, [Some(Expr::NonNull(None)), Some(Expr::NonNull(None)), None]);
        assert_eq!(pg("SELECT a FROM t WHERE NOT (ROW(a, b) IS NULL)").head[0], None);
        assert_eq!(pg("SELECT a FROM t WHERE ROW(a) IS NOT NULL OR b").head[0], None);
        assert_eq!(pg("SELECT a FROM t WHERE ROW(CASE WHEN b THEN a ELSE NULL::bool::int8 END) IS NOT NULL").head[0], None);
    }

    #[test]
    fn a_strict_where_proves_the_column_it_tests() {
        let sql = "SELECT id, email, p.title, body FROM users u JOIN posts p ON p.user_id = u.uid WHERE email IS NOT NULL AND title > $1 AND (body IS NOT NULL OR id = 1)";
        let p = pg_over(sql, &[("users", &["id", "uid", "email"]), ("posts", &["user_id", "title", "body"])]);
        assert_eq!(p.head[0], None);
        assert_eq!(p.head[1], Some(Expr::NonNull(None)));
        // `title` in the WHERE and `p.title` in the list are one column: `p` is a FROM item here
        // with a column `title`.
        assert_eq!(p.head[2], Some(Expr::NonNull(None)));
        // Where `p` has no column `title`, `p.title` is the call `title(p)`, and `title` is `u`'s.
        let p = pg_over(sql, &[("users", &["id", "uid", "email", "title"]), ("posts", &["user_id", "body"])]);
        assert_eq!(p.head[2], None);
        // And where the catalog does not say, neither is known to be the other.
        assert_eq!(pg(sql).head[2], None);
        // Under an OR the test may not have run.
        assert_eq!(p.head[3], None);
        // A qualifier that is no FROM item of this SELECT is some other column.
        assert_eq!(pg("SELECT email FROM users WHERE outer_row.email IS NOT NULL").head[0], None);
        // A user's own `=` may be true of NULL, and a grouping set nulls the column again.
        let shadowed = Trust { shadowed: ["=".to_string()].into_iter().collect(), ..Default::default() };
        assert_eq!(plan("SELECT email FROM users WHERE email = $1", Dialect::Postgres, &shadowed).head[0], None);
        assert!(pg("SELECT email FROM users WHERE email IS NOT NULL GROUP BY ROLLUP (email)").head[0].as_ref().is_none_or(|e| !resolve(e, Some(&[col(false, oid::TEXT)])).non_null));
    }

    #[test]
    fn a_tables_whole_row_is_never_null_unless_a_join_can_null_it() {
        let p = pg("SELECT u AS whole, u.name FROM users u WHERE u.id = $1");
        assert_eq!(p.head[0], Some(Expr::Row(0, "users".to_string())));
        assert_eq!(p.head[1], None);
        assert_eq!(p.leaves.as_deref(), Some("SELECT u AS a0 FROM users u WHERE u.id = NULL::unknown"));
        // The probe says whether it was the row after all: a column named like the alias is not,
        // whatever its type is named.
        let row = DescribedColumn { name: "whole".into(), type_oid: 16500, typmod: -1, type_name: "users".into(), nullable: true, nullable_items: None, distinct_items: false, nested: None, values: None, document: None, document_unsure: false, non_finite: Default::default(), facts: Default::default(), whole_row: false, own_row: true };
        let column = DescribedColumn { name: "whole".into(), type_oid: oid::TEXT, typmod: -1, type_name: "text".into(), nullable: true, nullable_items: None, distinct_items: false, nested: None, values: None, document: None, document_unsure: false, non_finite: Default::default(), facts: Default::default(), whole_row: false, own_row: false };
        let named_alike = DescribedColumn { type_oid: 16600, type_name: "users".into(), ..column.clone() };
        assert!(resolve(p.head[0].as_ref().unwrap(), Some(&[row])).non_null);
        assert!(!resolve(p.head[0].as_ref().unwrap(), Some(&[column])).non_null);
        assert!(!resolve(p.head[0].as_ref().unwrap(), Some(&[named_alike])).non_null);
        assert_eq!(pg("SELECT p FROM users u LEFT JOIN posts p ON p.user_id = u.id").head[0], None);
        assert_eq!(pg("SELECT s FROM (SELECT 1 AS a) s").head[0], None);
    }

    #[test]
    fn a_column_read_from_a_with_query_names_that_query_as_a_statement() {
        let column = |item: usize, column: &str| ItemRead::Column { item, column: column.into() };
        let (reads, queries) = item_reads("WITH pub AS (SELECT id, at FROM posts WHERE at IS NOT NULL), other AS (SELECT 1 AS one) SELECT id, pub.at, id + 1 AS next FROM pub").unwrap();
        assert_eq!(reads, vec![column(0, "id"), column(0, "at"), ItemRead::Other]);
        // Only the query that is read, with the queries before it in front of it: none here.
        assert_eq!(queries.len(), 1);
        assert_eq!(queries[0].with.as_deref(), Some("pub"));
        assert_eq!(queries[0].sql, "SELECT id, at FROM posts WHERE at IS NOT NULL");
        // A query's body sees the queries before it, not the ones after it nor itself, whose
        // names are tables' there.
        let (_, queries) = item_reads("WITH a AS (SELECT 1 AS x), b AS (SELECT x FROM a), c AS (SELECT x FROM c) SELECT b.x, c.x FROM b, c").unwrap();
        assert_eq!(queries[0].sql, "WITH a AS (SELECT 1 AS x) SELECT x FROM a");
        assert_eq!(queries[1].sql, "WITH a AS (SELECT 1 AS x), b AS (SELECT x FROM a) SELECT x FROM c");
        // A subquery's own WITH would hide the statement's, so it is no statement of its own.
        assert_eq!(item_reads("WITH a AS (SELECT 1 AS x) SELECT s.x FROM (WITH b AS (SELECT 2 AS y) SELECT a.x FROM a, b) s"), None);
        // A recursive one keeps its own name in scope, and its column list renames its columns.
        let (reads, queries) = item_reads("WITH RECURSIVE t(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t WHERE n < 5) SELECT n FROM t").unwrap();
        assert_eq!(reads, vec![column(0, "n")]);
        assert_eq!(queries[0].columns, vec!["n"]);
        assert!(queries[0].sql.starts_with("WITH RECURSIVE t(n) AS ("));
        // SEARCH adds a column after the query's own, and CYCLE two.
        let extra = |sql: &str| item_reads(sql).unwrap().1[0].extra;
        assert_eq!(extra("WITH RECURSIVE t(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t WHERE n < 5) SEARCH DEPTH FIRST BY n SET o SELECT * FROM t"), 1);
        assert_eq!(extra("WITH RECURSIVE t(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM t WHERE n < 5) CYCLE n SET c USING p SELECT * FROM t"), 2);
        // A reading of a WITH query is nulled by its own place, whatever another reading's is.
        let (_, queries) = item_reads("WITH c AS (SELECT 1 AS n) SELECT a.n FROM c a LEFT JOIN c b ON b.n = a.n").unwrap();
        assert_eq!(queries.iter().map(|q| q.nulled).collect::<Vec<_>>(), [false, true]);
        // A bare name among several FROM items is the WITH query's where the table lacks the
        // column, as its probe and the catalog say; a table is not a WITH query.
        let (reads, _) = item_reads("WITH a AS (SELECT 1 AS x) SELECT x FROM a, users").unwrap();
        assert_eq!(reads, vec![ItemRead::Bare { items: vec![0], column: "x".into(), tables: vec!["users".into()], builtins: vec![] }]);
        assert_eq!(item_reads("WITH a AS (SELECT 1 AS x) SELECT id FROM users"), None);
        assert_eq!(item_reads("WITH a AS (SELECT 1 AS x) SELECT x FROM public.a"), None);
        assert_eq!(item_reads("SELECT id FROM users"), None);
        // A `*` is every column of each FROM item in turn, or of the item it names.
        let star = |items: &[(&str, Item)]| ItemRead::Star { items: Some(items.iter().map(|(n, i)| (Some(n.to_string()), *i)).collect()) };
        let (reads, _) = item_reads("WITH a AS (SELECT 1 AS x) SELECT *, x FROM a").unwrap();
        assert_eq!(reads, vec![star(&[("a", Item::Query(0))]), column(0, "x")]);
        let (reads, _) = item_reads("WITH a AS (SELECT 1 AS x) SELECT u.*, a.*, a.x FROM users u, a").unwrap();
        assert_eq!(reads, vec![star(&[("u", Item::Table)]), star(&[("a", Item::Query(0))]), column(0, "x")]);
        let (reads, _) = item_reads("WITH a AS (SELECT 1 AS x) SELECT * FROM a, users").unwrap();
        assert_eq!(reads, vec![star(&[("a", Item::Query(0)), ("users", Item::Table)])]);
        // A subquery of no alias is an item of no name, whose columns a `*` still shows.
        assert_eq!(item_reads("SELECT * FROM (SELECT jsonb_build_object('id', 1) AS j)").unwrap().0, vec![ItemRead::Star { items: Some(vec![(None, Item::Query(0))]) }]);
        // A join that merges its sides' columns shows them first, and `(row).*` is of no item.
        assert_eq!(target_reads("WITH a AS (SELECT 1 AS x) SELECT * FROM a JOIN a b USING (x)"), Some(vec![ItemRead::Star { items: None }]));
        assert_eq!(item_reads("WITH a AS (SELECT ROW(1, 2)::pair AS p) SELECT (p).*, p FROM a").unwrap().0, vec![ItemRead::Star { items: None }, column(0, "p")]);
    }

    #[test]
    fn a_bare_column_of_a_table_is_read_from_that_table() {
        let reads = |sql: &str| target_reads(sql).unwrap();
        // By its name or its alias, or bare where the table is the one item, and through joins.
        assert_eq!(reads("SELECT id, name FROM users"), vec![ItemRead::Table, ItemRead::Table]);
        assert_eq!(reads("SELECT u.name, public.users.id FROM users u"), vec![ItemRead::Table, ItemRead::Other]);
        assert_eq!(reads("SELECT u.name, p.title, name FROM users u JOIN posts p ON p.user_id = u.id"), vec![ItemRead::Table, ItemRead::Table, ItemRead::Other]);
        assert_eq!(reads("SELECT public.users.id FROM public.users"), vec![ItemRead::Table]);
        assert_eq!(reads("SELECT x.id FROM public.users x"), vec![ItemRead::Table]);
        // A WITH query of that name is no table, whatever its statement reads, and a write's is
        // the rows it returns; an expression and a `*` read no one column.
        assert_eq!(reads("WITH users AS (SELECT 1 AS id UNION SELECT 2) SELECT users.id FROM users"), vec![ItemRead::Column { item: 0, column: "id".into() }]);
        assert_eq!(reads("WITH w AS (INSERT INTO t DEFAULT VALUES RETURNING id) SELECT w.id FROM w"), vec![ItemRead::Column { item: 0, column: "id".into() }]);
        assert_eq!(item_reads("WITH v AS (SELECT 1 AS id), w AS (UPDATE t SET n = v.id FROM v RETURNING t.id) SELECT w.id FROM w").unwrap().1[0].sql, "WITH v AS (SELECT 1 AS id) UPDATE t SET n = v.id FROM v RETURNING t.id");
        assert_eq!(reads("WITH w AS (DELETE FROM t RETURNING id) SELECT w.id FROM w"), vec![ItemRead::Other]);
        let star = |items: &[(&str, Item)]| ItemRead::Star { items: Some(items.iter().map(|(n, i)| (Some(n.to_string()), *i)).collect()) };
        assert_eq!(reads("SELECT u.id + 1, u.* FROM users u"), vec![ItemRead::Other, star(&[("u", Item::Table)])]);
        assert_eq!(reads("SELECT * FROM users u JOIN posts p ON p.user_id = u.id"), vec![star(&[("u", Item::Table), ("p", Item::Table)])]);
        assert_eq!(reads("WITH a AS (SELECT 1 AS x) SELECT * FROM a, users"), vec![star(&[("a", Item::Query(0)), ("users", Item::Table)])]);
        assert_eq!(reads("SELECT s.id FROM users u, LATERAL (SELECT u.id) s"), vec![ItemRead::Column { item: 0, column: "id".into() }]);
        // A set operation at the top hides which arm a column is.
        assert_eq!(target_reads("SELECT id FROM users UNION SELECT id FROM posts"), None);
    }

    #[test]
    fn an_empty_default_of_a_column_read_from_a_with_query_reads_it() {
        let defaulted = |item: usize, column: &str, to: Empty| ItemRead::Defaulted { item, column: column.into(), to };
        let (reads, _) = item_reads("WITH a AS (SELECT jsonb_agg(1) AS xs) SELECT coalesce(a.xs, '[]'), coalesce(xs, '[]'::jsonb), coalesce(xs, '{}'), coalesce(xs, '{}'::json::jsonb) FROM a").unwrap();
        assert_eq!(reads, vec![defaulted(0, "xs", Empty::Array), defaulted(0, "xs", Empty::Array), defaulted(0, "xs", Empty::Object), defaulted(0, "xs", Empty::Object)]);
        // Any other default, a third argument or an expression is no read of the column.
        let (reads, _) = item_reads("WITH a AS (SELECT jsonb_agg(1) AS xs) SELECT xs, coalesce(xs, '{}'::text::jsonb), coalesce(xs, '[]', '[]'), coalesce(xs || '[]', '[]') FROM a").unwrap();
        assert_eq!(reads, vec![ItemRead::Column { item: 0, column: "xs".into() }, ItemRead::Other, ItemRead::Other, ItemRead::Other]);
        // A defaulted read is a read of the item.
        assert!(item_reads("WITH a AS (SELECT jsonb_agg(1) AS xs) SELECT coalesce(a.xs, '[]') FROM a").is_some());
    }

    #[test]
    fn a_derived_table_and_a_function_in_from_are_statements_of_their_own() {
        let column = |item: usize, column: &str| ItemRead::Column { item, column: column.into() };
        let (reads, queries) = item_reads("WITH c AS (SELECT 1 AS one) SELECT s.n, u.id FROM users u LEFT JOIN (SELECT count(*) AS n FROM c) s (total) ON true").unwrap();
        assert_eq!(reads, vec![column(0, "n"), ItemRead::Table]);
        assert_eq!(queries, vec![ItemQuery { sql: "WITH c AS (SELECT 1 AS one) SELECT count(*) AS n FROM c".into(), columns: vec!["total".into()], with: None, nulled: true, known: None, ordinality: None, lateral: false, around: None, extra: 0, reduced: Vec::new(), paired: true }]);
        // The preserved side of an outer join is not nulled; a FULL JOIN nulls both.
        let nulled = |sql: &str| item_reads(sql).unwrap().1.iter().map(|q| q.nulled).collect::<Vec<_>>();
        assert_eq!(nulled("SELECT a.x, b.y FROM (SELECT 1 AS x) a LEFT JOIN (SELECT 2 AS y) b ON true"), vec![false, true]);
        assert_eq!(nulled("SELECT a.x, b.y FROM (SELECT 1 AS x) a RIGHT JOIN (SELECT 2 AS y) b ON true"), vec![true, false]);
        assert_eq!(nulled("SELECT a.x, b.y FROM (SELECT 1 AS x) a FULL JOIN (SELECT 2 AS y) b ON true"), vec![true, true]);
        assert_eq!(nulled("SELECT a.x, b.y FROM users u LEFT JOIN ((SELECT 1 AS x) a JOIN (SELECT 2 AS y) b ON true) ON true"), vec![true, true]);
        // A function is the same call in a select list, its parameters kept, under the name the
        // item's one column goes by.
        let (reads, queries) = item_reads("SELECT * FROM lower($1)").unwrap();
        assert_eq!(reads, vec![ItemRead::Star { items: Some(vec![(Some("lower".to_string()), Item::Query(0))]) }]);
        assert_eq!(queries, vec![ItemQuery { sql: "SELECT lower($1) AS value".into(), columns: vec!["lower".into()], with: None, nulled: false, known: None, ordinality: None, lateral: false, around: None, extra: 0, reduced: Vec::new(), paired: false }]);
        assert_eq!(item_reads("SELECT t FROM now() AS t").unwrap().1[0].columns, vec!["t"]);
        assert_eq!(item_reads("SELECT v FROM now() AS t (v)").unwrap().1[0].columns, vec!["v"]);
        assert_eq!(item_reads("SELECT * FROM CURRENT_DATE AS d").unwrap().1[0].sql, "SELECT current_date AS value");
        // A LATERAL subquery is one, read by the rules alone where it reads the items before it.
        let (_, queries) = item_reads("SELECT s.n FROM users u, LATERAL (SELECT count(*) AS n FROM posts p WHERE p.author_id = u.id) s").unwrap();
        assert!(queries[0].lateral);
        assert_eq!(lateral_columns(&queries[0].sql, &Trust::default()), Some(vec![("n".to_string(), true)]));
        // WITH ORDINALITY adds an ordinal after the value; a call that reads the items before it
        // is probed over them.
        let (_, queries) = item_reads("SELECT * FROM lower('A') WITH ORDINALITY").unwrap();
        assert_eq!(queries[0].ordinality, Some(("ordinality".to_string(), false)));
        let (_, queries) = item_reads("SELECT t.n FROM users u, f(u.id) WITH ORDINALITY AS t (v, n)").unwrap();
        assert_eq!(queries[0].ordinality, Some(("n".to_string(), true)));
        assert_eq!(queries[0].sql, "SELECT f(u.id) AS value FROM users u");
        // No statement of its own: several functions, more columns than the value, a join that
        // renames what it joins.
        for sql in [
            "SELECT * FROM ROWS FROM (now(), lower('A'))",
            "SELECT * FROM json_to_record('{}') AS r (a int)",
            "SELECT j.n FROM ((SELECT 1 AS n) a CROSS JOIN users u) AS j",
        ] {
            assert_eq!(item_reads(sql), None, "{sql}");
        }
    }

    #[test]
    fn a_built_in_set_returning_function_in_from_shows_its_own_columns() {
        let known = |sql: &str| item_reads(sql).unwrap().1[0].known.clone().map(|k| (k.builtin, k.columns.iter().map(|c| (c.name.clone(), c.nullable)).collect::<Vec<_>>()));
        let col = |name: &str, nullable: bool| (name.to_string(), nullable);
        assert_eq!(known("SELECT g FROM generate_series(1, $1) g"), Some((Some("generate_series"), vec![col("g", false)])));
        assert_eq!(known("SELECT * FROM generate_series(1, 3)"), Some((Some("generate_series"), vec![col("generate_series", false)])));
        // An OUT parameter's name is the column's, which only the alias's list replaces.
        assert_eq!(known("SELECT * FROM jsonb_each('{}') WITH ORDINALITY AS e"), Some((Some("jsonb_each"), vec![col("key", false), col("value", false), col("ordinality", false)])));
        assert_eq!(known("SELECT * FROM jsonb_each_text('{}') AS e (k)"), Some((Some("jsonb_each_text"), vec![col("k", false), col("value", true)])));
        assert_eq!(known("SELECT * FROM jsonb_array_elements('[]') AS e"), Some((Some("jsonb_array_elements"), vec![col("value", false)])));
        // A form the table does not list proves nothing.
        assert_eq!(known("SELECT * FROM generate_series(1)"), None);
        assert_eq!(known("SELECT * FROM generate_series(VARIADIC ARRAY[1, 2])"), None);
        assert_eq!(known("SELECT * FROM public.generate_series(1, 2)"), None);
        // JSON_TABLE's ordinals of its own rows, not a nested path's.
        assert_eq!(
            item_reads("SELECT jt.* FROM JSON_TABLE('[]', '$[*]' COLUMNS (n FOR ORDINALITY, v int PATH '$', NESTED PATH '$[*]' COLUMNS (m FOR ORDINALITY))) jt").unwrap().1[0].known.as_ref().map(|k| k.columns.iter().map(|c| (c.name.clone(), c.nullable)).collect::<Vec<_>>()),
            Some(vec![col("n", false), col("v", true), col("m", true)])
        );
        // A bare name among several items is the function's where the tables lack it.
        let (reads, _) = item_reads("SELECT d FROM generate_series(1, 2) d LEFT JOIN orders o ON o.id = d").unwrap();
        assert_eq!(reads, vec![ItemRead::Bare { items: vec![0], column: "d".into(), tables: vec!["orders".into()], builtins: vec!["generate_series"] }]);
        // Beside a WITH query or a subquery, each is a candidate its probe settles.
        let (reads, _) = item_reads("WITH a AS (SELECT 1 AS x) SELECT x FROM a, (SELECT 2 AS y) b").unwrap();
        assert_eq!(reads, vec![ItemRead::Bare { items: vec![0, 1], column: "x".into(), tables: vec![], builtins: vec![] }]);
        assert_eq!(item_reads("SELECT d FROM generate_series(1, 2) d JOIN orders o USING (d)"), None);
        assert_eq!(item_reads("SELECT d FROM generate_series(1, 2) d, public.orders o"), None);
        assert_eq!(item_reads("SELECT xmin FROM generate_series(1, 2) xmin, orders o"), None);
    }

    #[test]
    fn a_row_constructor_is_never_null() {
        let p = pg("SELECT ROW(a, b) AS r, (a, b)::pair AS typed, (a, b) AS bare FROM t");
        for claim in &p.head {
            assert!(resolve(claim.as_ref().unwrap(), None).non_null);
        }
    }

    #[test]
    fn built_ins_follow_their_arguments_where_no_valid_input_is_null() {
        // Each column the statement reads is a leaf, in order: non-null `int4` unless named here.
        let one = |sql: &str, leaves: &[DescribedColumn]| resolve(&pg(sql).head[0].clone().expect("a claim"), Some(leaves)).non_null;
        let int = col(false, oid::INT4);
        let stamp = col(false, oid::TIMESTAMPTZ);
        let clock = col(false, oid::TIME);
        // An infinite timestamp has an infinite year and no month.
        assert!(one("SELECT extract(year FROM at) FROM t", &[stamp.clone()]));
        assert!(one("SELECT date_part('EPOCH', at) FROM t", &[stamp.clone()]));
        assert!(!one("SELECT extract(month FROM at) FROM t", &[stamp.clone()]));
        assert!(one("SELECT extract(month FROM at) FROM t", &[clock.clone()]));
        assert!(!one("SELECT date_part(field, at) FROM t", &[col(false, oid::TEXT), stamp.clone()]));
        // `substring` by bounds, never by a pattern, which may not match.
        assert!(one("SELECT substring(a FROM 1 FOR 3) FROM t", &[col(false, oid::TEXT)]));
        assert!(!one("SELECT substring(a FROM 'x+') FROM t", &[col(false, oid::TEXT)]));
        assert!(one("SELECT make_interval(days => a) FROM t", &[int.clone()]));
        assert!(one("SELECT format('%s', a) FROM t", &[col(true, oid::TEXT)]));
        assert!(!one("SELECT format(a, 1) FROM t", &[col(true, oid::TEXT)]));
        assert!(one("SELECT version()", &[]));
        assert!(!one("SELECT version(a) FROM t", &[int.clone()]));
        assert!(one("SELECT current_setting('TimeZone')", &[]));
        assert!(!one("SELECT current_setting('x', true)", &[]));
        assert!(!one("SELECT current_schema", &[]));
        assert!(one("SELECT GROUPING(a) FROM t GROUP BY ROLLUP (a)", &[]));
        assert!(one("SELECT generate_series(1, NULL::int)", &[]));
        assert!(one("SELECT unnest(enum_range(NULL::mood))", &[]));
    }

    #[test]
    fn placeholders_are_parameters_and_prove_nothing() {
        assert!(!first(&pg("SELECT $1::uuid AS id")).non_null);
        assert!(!first(&lite("SELECT ?1 || 'x' AS id")).non_null);
        // A host that types its parameters without null says so, and names the exceptions.
        let typed = Trust { non_null_params: true, nullable_params: [2].into_iter().collect(), ..Default::default() };
        let p = plan("SELECT $1::uuid AS id, $2::uuid AS other", Dialect::Postgres, &typed);
        assert!(resolve(p.head[0].as_ref().unwrap(), None).non_null);
        assert!(!resolve(p.head[1].as_ref().unwrap(), None).non_null);
        assert_eq!(dollar_placeholders("SELECT ?1, '?2', \"?3\" -- ?4\n, ?10 /* ?5 */"), "SELECT $1, '?2', \"?3\" -- ?4\n, $10 /* ?5 */");
    }

    #[test]
    fn a_json_read_at_literal_keys_is_typed_by_the_columns_schema() {
        // A read's keys in order, whether it gives text, and whether a step reads a key as `#>`
        // does, which may read an array's element at it.
        let path = |sql: &str| match pg(sql).head.into_iter().next().flatten() {
            Some(Expr::JsonPath { path, text, .. }) => {
                let keys = path.iter().flat_map(|step| match step {
                    JsonStep::Key(key) => vec![key.clone()],
                    JsonStep::Element(n) | JsonStep::Cell(n) => vec![n.to_string()],
                    JsonStep::Path(keys) | JsonStep::Extract(keys) => keys.clone(),
                });
                Some((keys.collect::<Vec<_>>(), text, path.iter().any(|step| matches!(step, JsonStep::Path(_)))))
            }
            _ => None,
        };
        let keys = |list: &[&str]| list.iter().map(|k| k.to_string()).collect::<Vec<_>>();
        assert_eq!(path("SELECT doc -> 'a' FROM t"), Some((keys(&["a"]), false, false)));
        assert_eq!(path("SELECT doc -> 'a' ->> 'b' FROM t"), Some((keys(&["a", "b"]), true, false)));
        assert_eq!(path("SELECT doc -> 'a'::text FROM t"), Some((keys(&["a"]), false, false)));
        assert_eq!(path(r#"SELECT doc #> '{a, "b c", "d\"e"}' FROM t"#), Some((keys(&["a", "b c", "d\"e"]), false, true)));
        assert_eq!(path("SELECT doc #>> ARRAY['a', 'b'] FROM t"), Some((keys(&["a", "b"]), true, true)));
        assert_eq!(path("SELECT doc #> '{}'::text[] FROM t"), Some((vec![], false, true)));
        // A key that is no literal, a read of a read's text and of anything but a column claim
        // nothing.
        for sql in [
            "SELECT doc -> $1 FROM t",
            "SELECT doc -> '0'::int FROM t",
            "SELECT doc #> '{a,NULL}' FROM t",
            "SELECT doc #> '{{a}}' FROM t",
            "SELECT (doc ->> 'a') -> 'b' FROM t",
            "SELECT (doc || '{}') -> 'a' FROM t",
        ] {
            assert_eq!(path(sql), None, "{sql}");
        }
        let shadowed = Trust { shadowed: ["->".to_string()].into_iter().collect(), ..Trust::default() };
        assert_eq!(plan("SELECT doc -> 'a' FROM t", Dialect::Postgres, &shadowed).head, vec![Some(Expr::Unknown)]);
        // The read resolves against the column's schema: there for certain under a required key of
        // a column that is not NULL, and a text read of a value that may be a JSON null is NULL.
        let schema = serde_json::json!({"type": "object", "properties": {"a": {"type": ["string", "null"]}}, "required": ["a"], "additionalProperties": true});
        let doc = |nullable: bool, type_oid: u32| DescribedColumn { document: Some(schema.clone()), ..col(nullable, type_oid) };
        let read = |sql: &str, leaf: DescribedColumn| resolve(pg(sql).head[0].as_ref().expect("a claim"), Some(&[leaf]));
        assert_eq!(read("SELECT doc -> 'a' FROM t", doc(false, oid::JSONB)), Fact { non_null: true, type_oid: Some(oid::JSONB) });
        assert_eq!(read("SELECT doc -> 'a' FROM t", doc(false, oid::JSON)), Fact { non_null: true, type_oid: Some(oid::JSON) });
        assert_eq!(read("SELECT doc ->> 'a' FROM t", doc(false, oid::JSONB)), Fact { non_null: false, type_oid: Some(oid::TEXT) });
        assert_eq!(read("SELECT doc -> 'a' FROM t", doc(true, oid::JSONB)), Fact { non_null: false, type_oid: Some(oid::JSONB) });
        assert_eq!(read("SELECT doc -> 'b' FROM t", doc(false, oid::JSONB)), Fact { non_null: false, type_oid: Some(oid::JSONB) });
        assert_eq!(read("SELECT doc -> 'a' FROM t", col(false, oid::JSONB)).non_null, false);
        assert_eq!(read("SELECT doc -> 'a' FROM t", doc(false, oid::TEXT)).non_null, false);
    }

    #[test]
    fn a_json_read_takes_one_step_per_operator_call_and_subscript() {
        let typed = Columns::from_rows(&[vec![
            serde_json::json!("t"),
            serde_json::json!(["doc", "raw", "tags", "h"]),
            serde_json::json!([oid::JSONB, oid::JSON, oid::TEXT_ARRAY, 16_500]),
        ]]);
        let steps_in = |sql: &str, trust: &Trust| match super::plan(sql, Dialect::Postgres, trust, &typed).head.into_iter().next().flatten() {
            Some(Expr::JsonPath { path, text, .. }) => Some((path, text)),
            _ => None,
        };
        let steps = |sql: &str| steps_in(sql, &Trust::default());
        let key = |k: &str| JsonStep::Key(k.to_string());
        let at = |keys: &[&str]| JsonStep::Path(keys.iter().map(|k| k.to_string()).collect());
        let extract = |keys: &[&str]| JsonStep::Extract(keys.iter().map(|k| k.to_string()).collect());
        // An integer arrow reads an array's element, a string one an object's member, each one
        // step; `#>` one step of its keys.
        assert_eq!(steps("SELECT doc -> 'a' -> 0 ->> -1 FROM t"), Some((vec![key("a"), JsonStep::Element(0), JsonStep::Element(-1)], true)));
        assert_eq!(steps("SELECT doc -> '0' FROM t"), Some((vec![key("0")], false)));
        assert_eq!(steps("SELECT doc #> '{a,0}' -> 'b' FROM t"), Some((vec![at(&["a", "0"]), key("b")], false)));
        // A subscript of a `jsonb` column is one call at its keys, an integer read as its text;
        // of a read, it extends the read.
        assert_eq!(steps("SELECT doc['data'][0]['kind'] FROM t"), Some((vec![extract(&["data", "0", "kind"])], false)));
        assert_eq!(steps("SELECT t.doc['a'][-1] FROM t"), Some((vec![extract(&["a", "-1"])], false)));
        assert_eq!(steps("SELECT (doc -> 'states')[1] FROM t"), Some((vec![key("states"), extract(&["1"])], false)));
        assert_eq!(steps("SELECT (jsonb_extract_path(doc, 'a'))['b'] FROM t"), Some((vec![extract(&["a"]), extract(&["b"])], false)));
        // The extraction functions, keys given one by one or after VARIADIC, qualified by
        // `pg_catalog` or not.
        assert_eq!(steps("SELECT jsonb_extract_path_text(doc, 'data', '0', 'kind') FROM t"), Some((vec![extract(&["data", "0", "kind"])], true)));
        assert_eq!(steps("SELECT pg_catalog.json_extract_path(raw, VARIADIC ARRAY['a', 'b']) FROM t"), Some((vec![extract(&["a", "b"])], false)));
        assert_eq!(steps("SELECT jsonb_extract_path(doc, VARIADIC '{}') FROM t"), Some((vec![extract(&[])], false)));
        assert_eq!(steps("SELECT jsonb_extract_path(doc -> 'a', 'b') ->> 0 FROM t"), Some((vec![key("a"), extract(&["b"]), JsonStep::Element(0)], true)));
        // Nothing else: an array's subscript and slice, an `hstore`'s, a subscript of a column no
        // catalog types or of anything but a read, a key that is no literal, a call qualified by
        // another schema, and one of a name a user also defined.
        for sql in [
            "SELECT tags[1] FROM t",
            "SELECT tags[1:2] FROM t",
            "SELECT h['k'] FROM t",
            "SELECT doc['a':'b'] FROM t",
            "SELECT doc[$1] FROM t",
            "SELECT x['a'] FROM u",
            "SELECT (doc || '{}')['a'] FROM t",
            "SELECT (ARRAY[doc])[1] FROM t",
            "SELECT (doc ->> 'a')[1] FROM t",
            "SELECT jsonb_extract_path(doc, $1) FROM t",
            "SELECT jsonb_extract_path(doc) FROM t",
            "SELECT jsonb_extract_path(doc, VARIADIC $1) FROM t",
            "SELECT public.jsonb_extract_path(doc, 'a') FROM t",
        ] {
            assert_eq!(steps(sql), None, "{sql}");
        }
        let shadowed = Trust { shadowed: ["jsonb_extract_path".to_string()].into_iter().collect(), ..Trust::default() };
        assert_eq!(steps_in("SELECT jsonb_extract_path(doc, 'a') FROM t", &shadowed), None);
        assert_eq!(steps_in("SELECT pg_catalog.jsonb_extract_path(doc, 'a') FROM t", &shadowed), None);
        assert_eq!(steps_in("SELECT doc['a'] FROM t", &shadowed), Some((vec![extract(&["a"])], false)));
        // The catalog's columns are asked for a subscript of a column, and for no other.
        for (sql, asks) in [
            ("SELECT tags[1] FROM t", true),
            ("SELECT t.doc['a'][0] FROM t", true),
            ("SELECT tags[1:2] FROM t", false),
            ("SELECT (array_agg(tags))[1] FROM t", false),
            ("SELECT '[1]'::jsonb -> 0", false),
            ("UPDATE t SET tags[1] = 'a'", false),
        ] {
            assert_eq!(subscripts(sql), asks, "{sql}");
        }
        // What reads no JSON reads no column the leaf probe must answer for.
        for sql in [
            "SELECT tags[1] FROM t",
            "SELECT (tags[1:2])[1] FROM t",
            "SELECT (ARRAY[doc])[1] FROM t",
            "SELECT jsonb_extract_path(jsonb_build_object('a', tags), 'a') FROM t",
            "SELECT jsonb_build_object('a', tags) -> 'a' FROM t",
        ] {
            assert!(super::plan(sql, Dialect::Postgres, &Trust::default(), &typed).sources.is_empty(), "{sql}");
        }

        // The read resolves against the column's schema, as `jsonb`'s or `json`'s steps read it.
        let schema = serde_json::json!({"type": "object", "properties": {"a": {"type": "array", "items": {"enum": ["x", "y"]}, "minItems": 1}}, "required": ["a"], "additionalProperties": false});
        let doc = |type_oid: u32| DescribedColumn { document: Some(schema.clone()), ..col(false, type_oid) };
        let expr = |sql: &str| super::plan(sql, Dialect::Postgres, &Trust::default(), &typed).head.into_iter().next().flatten().expect("a claim");
        let read = |sql: &str, leaf: DescribedColumn| resolve(&expr(sql), Some(&[leaf]));
        assert_eq!(read("SELECT doc['a'][0] FROM t", doc(oid::JSONB)), Fact { non_null: true, type_oid: Some(oid::JSONB) });
        assert_eq!(read("SELECT doc -> 'a' ->> -1 FROM t", doc(oid::JSONB)), Fact { non_null: true, type_oid: Some(oid::TEXT) });
        assert_eq!(read("SELECT doc -> 'a' ->> 1 FROM t", doc(oid::JSONB)), Fact { non_null: false, type_oid: Some(oid::TEXT) });
        assert_eq!(read("SELECT json_extract_path_text(raw, 'a', '0') FROM t", doc(oid::JSON)), Fact { non_null: true, type_oid: Some(oid::TEXT) });
        assert_eq!(read("SELECT json_extract_path_text(raw, 'a', '-1') FROM t", doc(oid::JSON)), Fact { non_null: false, type_oid: None });
        assert_eq!(json_read(&expr("SELECT doc #>> '{a,0}' FROM t"), Some(&[doc(oid::JSONB)])).and_then(|r| r.strings()), Some(vec!["x".to_string(), "y".to_string()]));
    }

    #[test]
    fn a_json_read_past_an_objects_keys_is_typed_only_where_every_server_reads_them_alike() {
        let typed = Columns::from_rows(&[vec![serde_json::json!("t"), serde_json::json!(["doc", "raw"]), serde_json::json!([oid::JSONB, oid::JSON])]]);
        // `a` and `aaaa` hold arrays of different values, and `o` an object keyed as an array is.
        let list = |value: &str| serde_json::json!({"type": "array", "items": {"enum": [value]}, "minItems": 1});
        let object = serde_json::json!({"type": "object", "properties": {"0": {"enum": ["z"]}, "b": {"enum": ["b"]}}, "required": ["0"], "additionalProperties": false});
        let schema = serde_json::json!({"type": "object", "properties": {"a": list("x"), "aaaa": list("y"), "o": object}, "required": ["a", "aaaa", "o"], "additionalProperties": false});
        // What the read finds: the strings of a text read, or that it finds JSON at all.
        let read = |sql: &str, trust: &Trust, document_unsure: bool| {
            let expr = super::plan(sql, Dialect::Postgres, trust, &typed).head.into_iter().next().flatten().expect("a claim");
            let type_oid = if sql.contains("raw") { oid::JSON } else { oid::JSONB };
            json_read(&expr, Some(&[DescribedColumn { document: Some(schema.clone()), document_unsure, ..col(false, type_oid) }]))
        };
        let found_in = |sql: &str, trust: &Trust| read(sql, trust, false).map(|r| r.strings().unwrap_or_default());
        let found = |sql: &str| found_in(sql, &Trust::default());
        let is = |value: &str| Some(vec![value.to_string()]);
        for (sql, value) in [
            ("SELECT doc -> 'aaaa' ->> 0 FROM t", "y"),
            ("SELECT doc -> 'aaaa'::text ->> 0 FROM t", "y"),
            ("SELECT doc -> 'aaaa'::varchar ->> 0 FROM t", "y"),
            ("SELECT doc #>> '{aaaa,0}' FROM t", "y"),
            ("SELECT doc #>> '{aaaa,0}'::text[] FROM t", "y"),
            ("SELECT doc #>> ARRAY['aaaa'::text, '0'] FROM t", "y"),
            ("SELECT jsonb_extract_path_text(doc, 'aaaa'::text, '0') FROM t", "y"),
            ("SELECT jsonb_extract_path_text(doc, VARIADIC '{aaaa,0}'::text[]) FROM t", "y"),
            ("SELECT doc['aaaa'] ->> 0 FROM t", "y"),
            (r"SELECT doc -> E'aa\x61a' ->> 0 FROM t", "y"),
        ] {
            assert_eq!(found(sql), is(value), "{sql}");
        }
        // A cast's length cuts a key, `standard_conforming_strings = off` reads a backslash as an
        // escape, and an array's input keeps a space outside ASCII.
        for sql in [
            "SELECT doc -> 'aaaa'::varchar(1) ->> 0 FROM t",
            "SELECT doc -> 'aaaa'::varchar(1)::text ->> 0 FROM t",
            "SELECT doc #>> '{aaaa,0}'::varchar(1)[] FROM t",
            "SELECT doc #>> ARRAY['aaaa'::varchar(1), '0'] FROM t",
            "SELECT jsonb_extract_path_text(doc, 'aaaa'::varchar(1), '0') FROM t",
            "SELECT doc['aaaa'::varchar(1)] FROM t",
            "SELECT doc['aaaa'::varchar(1)][0] FROM t",
            r"SELECT doc -> 'a\b' ->> 0 FROM t",
            r"SELECT doc #>> '{a\b,0}' FROM t",
            "SELECT doc #>> '{aaaa\u{a0},0}' FROM t",
        ] {
            assert_eq!(found(sql), None, "{sql:?}");
        }
        // Nor of a value a read at such a key gave a query inside this one, whose objects are read all
        // the same.
        let unsure = |sql: &str| read(sql, &Trust::default(), true).map(|r| (r.strings().unwrap_or_default(), r.as_written));
        assert_eq!(unsure("SELECT doc -> 'aaaa' ->> 0 FROM t"), None);
        assert_eq!(unsure("SELECT doc['aaaa'] FROM t"), None);
        assert_eq!(unsure("SELECT doc -> 'o' ->> 'b' FROM t"), Some((vec!["b".to_string()], false)));
        // Nor where a type of a user's named `text` may come first on the search path, unless the
        // cast names the built-in's schema, as the grammar does for `varchar`.
        let catalog = Trust { cast_targets: Some(Default::default()), ..Trust::default() };
        assert_eq!(found_in("SELECT doc -> 'aaaa'::text ->> 0 FROM t", &catalog), None);
        assert_eq!(found_in("SELECT jsonb_extract_path_text(doc, VARIADIC '{aaaa,0}'::text[]) FROM t", &catalog), None);
        assert_eq!(found_in("SELECT doc -> 'aaaa'::pg_catalog.text ->> 0 FROM t", &catalog), is("y"));
        assert_eq!(found_in("SELECT doc -> 'aaaa'::varchar ->> 0 FROM t", &catalog), is("y"));
        // An operator's read at objects' keys alone follows them as they are written, a digit's
        // among them, whatever is after it in the path of another read.
        assert_eq!(found("SELECT doc -> 'o' ->> '0' FROM t"), is("z"));
        assert_eq!(found("SELECT doc #>> '{o,0}' FROM t"), is("z"));
        assert_eq!(found("SELECT doc #>> '{o,0}'::varchar(1)[] FROM t"), is("z"));
        // A length that cuts a key reads another.
        assert_eq!(found("SELECT doc -> 'o' ->> '0a'::varchar(1) FROM t"), None);
        assert_eq!(found("SELECT doc #>> '{oa,0}'::varchar(1)[] FROM t"), None);
        assert_eq!(found("SELECT doc -> 'aaaa'::varchar(4) FROM t"), Some(vec![]));
        // `json` may give a key twice, which one call reads the last match of: a path is typed only
        // where its later keys are held for certain, and one key after another wherever.
        for (sql, value) in [("SELECT raw #>> '{o,b}' FROM t", None), ("SELECT json_extract_path_text(raw, 'o', 'b') FROM t", None), ("SELECT raw -> 'o' ->> 'b' FROM t", is("b")), ("SELECT raw #>> '{o,0}' FROM t", is("z")), ("SELECT doc #>> '{o,b}' FROM t", is("b"))] {
            assert_eq!(found(sql), value.or(Some(vec![])), "{sql}");
        }
    }

    #[test]
    fn what_does_not_parse_claims_nothing() {
        assert_eq!(pg("SELEKT 1"), Plan::default());
        assert_eq!(lite("SELECT json_extract('not json', '$') AS boom").head, vec![Some(Expr::Unknown)]);
    }
}

/// The bare names a statement reads, anywhere in it, that are also the names of FROM items in it, at any depth: each a whole row only where no query in scope has a column of the name, which Postgres reads first.
pub fn whole_row_names(sql: &str) -> Option<HashSet<String>> {
    use serde_json::Value;
    fn walk(v: &Value, bare: &mut HashSet<String>, items: &mut HashSet<String>) {
        match v {
            Value::Object(map) => {
                if let Some(Value::Object(c)) = map.get("ColumnRef") {
                    if let Some(Value::Array(fields)) = c.get("fields") {
                        if let [only] = fields.as_slice() {
                            if let Some(name) = only.pointer("/node/String/sval").and_then(Value::as_str) {
                                bare.insert(name.to_string());
                            }
                        }
                    }
                }
                for (kind, name) in [("RangeVar", "/alias/aliasname"), ("RangeSubselect", "/alias/aliasname"), ("RangeFunction", "/alias/aliasname"), ("JoinExpr", "/alias/aliasname")] {
                    if let Some(item) = map.get(kind) {
                        if let Some(n) = item.pointer(name).and_then(Value::as_str) {
                            items.insert(n.to_string());
                        } else if kind == "RangeVar" {
                            if let Some(n) = item.get("relname").and_then(Value::as_str) {
                                items.insert(n.to_string());
                            }
                        }
                    }
                }
                map.values().for_each(|v| walk(v, bare, items));
            }
            Value::Array(list) => list.iter().for_each(|v| walk(v, bare, items)),
            _ => {}
        }
    }
    kept("infer::whole_row_names", sql, || crate::stack::run(|| {
        let parsed = crate::stack::view(sql).ok()?;
        let tree = parsed.json().ok()?;
        let (mut bare, mut items) = (HashSet::new(), HashSet::new());
        walk(&tree, &mut bare, &mut items);
        Some(bare.intersection(&items).cloned().collect())
    })).as_ref().clone()
}

#[cfg(test)]
mod whole_row_names_tests {
    use super::*;

    #[test]
    fn a_bare_name_that_is_also_an_items_name_is_read_at_any_depth() {
        let names = |sql: &str| { let mut v: Vec<String> = whole_row_names(sql).unwrap().into_iter().collect(); v.sort(); v };
        assert_eq!(names("SELECT array(SELECT c FROM replies c) AS arr"), ["c"]);
        assert_eq!(names("SELECT (SELECT to_jsonb(c) FROM replies c LIMIT 1) AS j"), ["c"]);
        assert_eq!(names("SELECT to_jsonb(replies) FROM replies UNION ALL SELECT '{}'::jsonb"), ["replies"]);
        assert!(names("SELECT id, body FROM replies r WHERE r.comment_id = 1").is_empty());
        assert!(names("SELECT array[g.id, g.id] FROM grids g ORDER BY g.id").is_empty());
    }
}

