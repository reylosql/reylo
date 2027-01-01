//! Structured parameters: a named parameter cast to `rows(…)` or `row(…)`, whose column list
//! names each key the caller passes, its database type, and whether it may be null or left out
//! (wiki/structured-params.md). The caller passes one
//! JSON value, an array of objects for `rows` and one object for `row`, and the statement reads it
//! as a table:
//!
//! ```sql
//! insert into events :events::rows(id int8 not null, status? text not null, meta jsonb('{…}'))
//! returning id
//! ```
//!
//! The pass runs before the analysis. It finds each such parameter in the author's text, reads
//! its column list, and writes in its place what the database reads instead, keeping the author's
//! placeholder, so the rest of the analysis sees an ordinary statement with one JSON parameter.
//! What it writes depends on where the parameter stands:
//! - right after `INTO <table>`, the insert's column list and a query over the rows, in the
//!   array's order (`wiki/bulk-insert.md`, Order);
//! - anywhere else, a table, named by the alias written after it or else by the parameter.
//!
//! Each dialect reads the JSON with its own reader: `json_to_record` and `json_to_recordset` on
//! Postgres (an insert that copies a default tests for a key on each element),
//! `json_each` on SQLite, `JSON_TABLE` with `ERROR ON ERROR` on every column on MySQL (which
//! otherwise turns a value it cannot read into NULL without a warning;
//! `wiki/structured-params/verify.md`).
//!
//! A key a row leaves out takes its column's default. On Postgres and SQLite the insert reads,
//! for each member whose key may be left out, the row's value where it has the key and else the
//! column's default copied from the catalog ([`copies`]), so one statement takes rows with any mix
//! of keys. On MySQL the run time writes the insert's lists again per call
//! without the keys it leaves out ([`Info`]), and refuses a call whose rows give different keys.
//!
//! The column list is written bare in the cast's parentheses. A member is `name[?] type [not null]`: `?` lets the caller leave a `not null` key out so that the column's default
//! applies, a member without `not null` may be null or left out, and `json('…')` or `jsonb('…')`
//! types a JSON column by the JSON Schema in its string. Strings in the column list are read the
//! standard way on every dialect, `''` for a quote and no backslash escapes, since the database
//! never reads them.
//!
//! The same pass writes a parameter's `::type` cast on MySQL and SQLite, which have no `::`, as the
//! dialect's own cast (`::` everywhere, beside each dialect's own cast syntax, converted by the
//! compiler). The types are written as on Postgres, and each dialect
//! takes its own spelling of one: MySQL's `CAST` takes `SIGNED` for an integer, and SQLite's
//! reads a type by its affinity, which for a date or a boolean is NUMERIC and turns `'2026-10-12'`
//! into 2026, so a date is cast to TEXT, as SQLite keeps one. MySQL refuses an expression in
//! `LIMIT` and `OFFSET`, a window frame's bound, NTILE's argument and the offset of LAG and LEAD,
//! which take only a literal or a bare `?`, so a cast there is the bare placeholder. A text cast
//! on MySQL (`::text`, `::varchar(n)`, `::char(n)`, `::uuid`) is the bare placeholder too, since
//! 2026-10-20: a CAST to CHAR takes the connection's collation, which a column of another
//! collation refuses to compare with ("Illegal mix of collations"), while a bare placeholder takes
//! the column's; the parameter is typed as text all the same, which MySQL does for a bare
//! placeholder and MariaDB does not. Both databases' casts turn a value they cannot read into 0 or
//! NULL instead of failing, so the run time checks such a parameter against its type before the
//! statement runs, a text cast's included.
//!
//! A parameter cast to `nullable(…)`, as in `:q::nullable(text)` or `:doc::nullable(jsonb('…'))`,
//! takes null, and the caller may leave it out: the pass writes the cast inside alone, which lets
//! a NULL through in every dialect, and hands the dialect's analysis the names of such parameters,
//! which it takes as the ones that may be null in place of any rule of its own.

use crate::api::{Analysis, Describe, Diagnostic, Scope, UpdateRead};
use crate::dialect::Dialect;
use crate::host::{as_bool, as_str, as_u32, Host, Lazy};
use crate::lex;
use crate::types::{ArrayType, BytesType, Field, FloatType, IntegerType, Kind, Size, Slot, StringType, Type};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One key of a column list.
#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub name: String,
    /// The type as written, with its spacing made regular: `int8`, `numeric(12,2)`,
    /// `timestamp with time zone`; `jsonb` or `json` for a member that carries a schema.
    pub ty: String,
    /// The JSON Schema of a `json('…')` or `jsonb('…')` member.
    pub schema: Option<Value>,
    pub not_null: bool,
    /// `?`: a `not null` key the caller may leave out, so that the column's default applies.
    pub optional: bool,
    /// In insert position on MySQL, the character set and collation of the column an ENUM or a SET
    /// is stored in, which tell its labels apart, read from the catalog ([`stored_in`]).
    pub collation: Option<(String, String)>,
    /// Byte offsets in the author's text: the whole member, its name and its type.
    pub span: (usize, usize),
    pub name_span: (usize, usize),
    pub type_span: (usize, usize),
}

impl Member {
    /// Whether the caller may leave the key out: a `?` member, or one that may be null.
    pub fn omittable(&self) -> bool {
        self.optional || !self.not_null
    }
}

/// One structured parameter as the author wrote it.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// The parameter's name, prefix dropped, as the lexer names it.
    pub name: String,
    pub placeholder: (usize, usize),
    /// `row` rather than `rows`.
    pub one: bool,
    pub members: Vec<Member>,
    /// From the placeholder to the descriptor's closing parenthesis, and past an alias the author
    /// wrote after it.
    pub region: (usize, usize),
    /// `:events::rows`, where a diagnostic about the parameter as a whole points.
    pub head: (usize, usize),
    /// The alias the author wrote after the parameter, as written (`e`, `"Events"`).
    pub alias: Option<String>,
    /// Right after `INTO <table>`.
    pub insert: bool,
    /// That table's name as written, in insert position.
    pub table: Option<(usize, usize)>,
    /// A typed JSON parameter (`:p::jsonb('…')`) instead of a column list.
    pub json: Option<JsonCast>,
    /// A `::type` cast on MySQL or SQLite instead of a column list, or on any dialect the type
    /// inside `::nullable(…)`.
    pub plain: Option<PlainCast>,
    /// Cast to `nullable(…)`: the caller may pass null, or leave the parameter out, and the
    /// parameter is its inner cast otherwise.
    pub nullable: bool,
    /// In insert position on Postgres and SQLite, per member, the default copied from the catalog
    /// that a row which leaves the member's key out takes, `None` for a member that needs none
    /// (required, or where the reader's NULL is the column's own); `None`
    /// as a whole where the run time writes the lists again per call instead (MySQL)
    /// ([`copies`]).
    pub copied: Option<Vec<Option<Copied>>>,
    /// On Postgres, each field of the row values its members hold, as SQL that names it ([`row_fields`]).
    pub fields: Vec<String>,
}

/// A `::type` cast on a dialect that has no `::`: the type as written, and the text the expansion
/// writes before and after the placeholder, or none where it writes the bare placeholder (MySQL's
/// `LIMIT` and `OFFSET`).
#[derive(Debug, Clone, PartialEq)]
pub struct PlainCast {
    pub written: String,
    pub around: Option<(String, String)>,
}

/// A typed JSON parameter, `:p::jsonb('…')` or `:p::json('…')` (wiki/typed-json-params.md): its
/// JSON Schema, and where the schema's string is written.
#[derive(Debug, Clone, PartialEq)]
pub struct JsonCast {
    /// `jsonb` rather than `json`.
    pub jsonb: bool,
    pub schema: Value,
    pub schema_span: (usize, usize),
}

#[derive(Debug, Clone, PartialEq)]
pub struct DescriptorError {
    pub message: String,
    pub start: usize,
    pub end: usize,
}

fn error<T>(message: impl Into<String>, start: usize, end: usize) -> Result<T, DescriptorError> {
    Err(DescriptorError { message: message.into(), start, end: end.max(start + 1) })
}

/// What the expansion writes differently for the MySQL-family server it is written for, read by
/// [`MYSQL_SERVER_QUERY`] in a round of its own, before the statement is expanded, since what is
/// described depends on it (docs/structured-params.md, Positions, 2026-10-20). Postgres and SQLite
/// need nothing, and a server that does not answer is taken as MySQL with no collation known.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Server {
    /// MariaDB, whose JSON is LONGTEXT: it has no `CAST(… AS JSON)`, keeps a JSON null as the
    /// text `null` in a JSON_TABLE column, takes no placeholder as a window frame's bound, and
    /// reports a JSON column as `longtext` with a `json_valid` CHECK.
    pub mariadb: bool,
    /// The database's default character set and collation, which a MySQL JSON_TABLE's text
    /// columns are given explicitly: such a column otherwise takes the connection's collation
    /// (`utf8mb4_unicode_ci` under mysql2), and a comparison with a table's column of another
    /// one fails with "Illegal mix of collations".
    pub collation: Option<(String, String)>,
}

/// A type SQLite gives no meaning of its own, by its name alone: in lowercase, with one space between
/// its words and no precision (`TIMESTAMP(3) WITH TIME ZONE`), as each database writes the same type.
pub fn sqlite_name(written: &str) -> String {
    let written = written.to_ascii_lowercase();
    let name = match (written.find('('), written.find(')')) {
        // A quoted name may hold a parenthesis of its own.
        (Some(open), Some(close)) if open < close && written[open + 1..close].trim().parse::<u32>().is_ok() => format!("{}{}", &written[..open], &written[close + 1..]),
        _ => written,
    };
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether a type as written names a date, a time or a UUID, which SQLite keeps as text: its CAST to
/// `date` reads `'2026-10-12'` as 2026.
fn sqlite_text(written: &str) -> bool {
    matches!(sqlite_name(written).as_str(), "date" | "datetime" | "uuid" | "timestamptz" | "timetz" | "time" | "timestamp" | "time with time zone" | "timestamp with time zone" | "time without time zone" | "timestamp without time zone")
}

/// The type SQLite's CAST reads a value written as `written` with, for a parameter and for a member
/// of a structured one. `None` for a name SQLite has no type for, whose CAST would read any value
/// as a number.
fn sqlite_cast(written: &str) -> Option<&'static str> {
    if sqlite_text(written) {
        return Some("TEXT");
    }
    let base = written.split('(').next().unwrap_or(written).trim().to_ascii_lowercase();
    match (affinity(written), base.as_str()) {
        ("NUMERIC", "numeric" | "decimal" | "dec") => Some("NUMERIC"),
        ("NUMERIC", _) => None,
        ("BLOB", base) if base != "blob" => None,
        (t, _) => Some(t),
    }
}

/// What SQLite's `CAST(… AS NUMERIC)` keeps of the value it is given: an integer or a float. Text and
/// bytes it reads as the number they begin with, `'abc'` as 0.
pub fn sqlite_number() -> Type {
    let real = FloatType { exponent_bits: 11, mantissa_bits: 52, infinity: true, ..FloatType::default() };
    Type::union(vec![Type::integer(64), Type::new(Kind::Float(real))])
}

/// The server's version, which names MariaDB, and the database's character set and collation.
pub const MYSQL_SERVER_QUERY: &str = "select version(), @@character_set_database, @@collation_database";

impl Server {
    /// The facts in the rows [`MYSQL_SERVER_QUERY`] answered with.
    pub fn of(rows: &[Vec<Value>]) -> Server {
        let Some(row) = rows.first() else { return Server::default() };
        let text = |k: usize| row.get(k).and_then(as_str).map(str::to_string);
        Server { mariadb: text(0).is_some_and(|v| v.to_ascii_lowercase().contains("mariadb")), collation: collation_of(text(1), text(2)) }
    }
}

/// A character set and its collation as the catalog names them, which the expansion writes bare, so
/// each must be a plain name.
fn collation_of(charset: Option<String>, collation: Option<String>) -> Option<(String, String)> {
    let plain = |s: &String| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    charset.filter(plain).zip(collation.filter(plain))
}

/// Whether this pass rewrites the statement at all, without reading what it finds: a cheap test
/// for a caller that treats such statements apart. A structured parameter (`::rows(…)`,
/// `::row(…)`), a typed JSON parameter (`::jsonb('…')`), a cast to `nullable(…)` and, on MySQL
/// and SQLite, which have no `::`, any other `::type` are each written into the statement
/// differently than the lexer alone writes them.
pub fn present(sql: &str, dialect: Dialect) -> bool {
    let Ok(lexed) = lex::lex(sql, dialect) else { return false };
    lexed.placeholders.iter().any(|p| cast_at(sql, p.end).is_some() || json_cast_at(sql, p.end).is_some() || nullable_cast_at(sql, p.end).is_some() || (!reads_casts(dialect) && plain_cast_at(sql, p.end).is_some()))
}

/// Whether a structured parameter's cast follows a placeholder ending at `end`: `::rows(…)` or
/// `::row(…)`. Postgres has no type `row`, and no column is cast to a list of columns, so the
/// lexer reads the name before it as a placeholder wherever it stands.
pub(crate) fn structured_cast_at(sql: &str, end: usize) -> bool {
    cast_at(sql, end).is_some()
}

/// After a placeholder ending at `end`, Reylo's own cast: whether it is a structured parameter's
/// (`::rows(`, `::row(`) or another (`::jsonb(`, `::json(`, `::nullable(`), and the offset of its
/// parenthesis.
#[cfg(feature = "postgres")]
pub(crate) fn reylo_cast_paren(sql: &str, end: usize) -> Option<(bool, usize)> {
    if let Some((_, paren, _)) = cast_at(sql, end) {
        return Some((true, paren));
    }
    json_cast_at(sql, end).map(|(_, paren, _)| paren).or_else(|| nullable_cast_at(sql, end).map(|(paren, _)| paren)).map(|paren| (false, paren))
}

/// Whether the database reads a `::type` cast itself: Postgres does, MySQL and SQLite do not.
fn reads_casts(dialect: Dialect) -> bool {
    dialect == Dialect::Postgres
}

/// After a placeholder ending at `end`: `::rows(` or `::row(`, with any spacing, as `(one, the
/// offset of the parenthesis, the end of the keyword)`.
fn cast_at(sql: &str, end: usize) -> Option<(bool, usize, usize)> {
    let b = sql.as_bytes();
    let mut i = skip_space(b, end);
    if !(b.get(i) == Some(&b':') && b.get(i + 1) == Some(&b':')) {
        return None;
    }
    i = skip_space(b, i + 2);
    let word_end = i + b[i..].iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'_').count();
    let word = sql[i..word_end].to_ascii_lowercase();
    let one = match word.as_str() {
        "rows" => false,
        "row" => true,
        _ => return None,
    };
    let paren = skip_space(b, word_end);
    (b.get(paren) == Some(&b'(')).then_some((one, paren, word_end))
}

/// After a placeholder ending at `end`: `::jsonb(` or `::json(`, as `(jsonb, the offset of the
/// parenthesis, the end of the keyword)`. Without the parenthesis it is an ordinary cast.
fn json_cast_at(sql: &str, end: usize) -> Option<(bool, usize, usize)> {
    json_type_at(sql, after_colons(sql, end)?)
}

/// After a placeholder ending at `end`: `::nullable(`, as `(the offset of the parenthesis, the end
/// of the keyword)`.
fn nullable_cast_at(sql: &str, end: usize) -> Option<(usize, usize)> {
    let b = sql.as_bytes();
    let i = after_colons(sql, end)?;
    let word_end = i + b[i..].iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'_').count();
    if !sql[i..word_end].eq_ignore_ascii_case("nullable") {
        return None;
    }
    let paren = skip_space(b, word_end);
    (b.get(paren) == Some(&b'(')).then_some((paren, word_end))
}

/// Where the type of a `::` cast after a placeholder ending at `end` starts.
fn after_colons(sql: &str, end: usize) -> Option<usize> {
    let b = sql.as_bytes();
    let i = skip_space(b, end);
    (b.get(i) == Some(&b':') && b.get(i + 1) == Some(&b':')).then(|| skip_space(b, i + 2))
}

/// At `i`: `jsonb(` or `json(`, as `(jsonb, the offset of the parenthesis, the end of the keyword)`.
fn json_type_at(sql: &str, i: usize) -> Option<(bool, usize, usize)> {
    let b = sql.as_bytes();
    let word_end = i + b[i..].iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'_').count();
    let jsonb = match sql[i..word_end].to_ascii_lowercase().as_str() {
        "jsonb" => true,
        "json" => false,
        _ => return None,
    };
    let paren = skip_space(b, word_end);
    (b.get(paren) == Some(&b'(')).then_some((jsonb, paren, word_end))
}

/// After a placeholder ending at `end`: `::type`, as `(the type as written, lowercased and spaced
/// once, the end of the cast)` ([`plain_type_at`]).
fn plain_cast_at(sql: &str, end: usize) -> Option<(String, usize)> {
    plain_type_at(sql, after_colons(sql, end)?)
}

/// At `i`: a type, as `(the type as written, lowercased and spaced once, its end)`. A type is a
/// name, a second word where SQL spells one type in two (`double precision`, `character varying`,
/// `unsigned`), a parenthesized modifier list, and `[]`.
fn plain_type_at(sql: &str, i: usize) -> Option<(String, usize)> {
    let b = sql.as_bytes();
    let word = |i: usize| i + b[i..].iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'_').count();
    let first = word(i);
    if first == i {
        return None;
    }
    let mut written = sql[i..first].to_ascii_lowercase();
    let mut j = first;
    let after = skip_space(b, j);
    let second = word(after);
    if second > after && matches!((written.as_str(), sql[after..second].to_ascii_lowercase().as_str()), ("double", "precision") | ("character", "varying") | (_, "unsigned")) {
        written = format!("{written} {}", sql[after..second].to_ascii_lowercase());
        j = second;
    }
    let paren = skip_space(b, j);
    if b.get(paren) == Some(&b'(') {
        let close = paren + b[paren..].iter().position(|&c| c == b')')?;
        // SQL Server's `nvarchar(max)` has no bound.
        let inside = sql[paren + 1..close].trim().to_ascii_lowercase();
        if inside == "max" || inside.chars().all(|c| c.is_ascii_digit() || c == ',' || c.is_whitespace()) {
            // Spaces around each modifier go, and spaces inside one stay, so `float(2 5)` is no `float(25)`.
            written.push_str(&format!("({})", inside.split(',').map(str::trim).collect::<Vec<_>>().join(",")));
            j = close + 1;
        }
    }
    if sql[j..].starts_with("[]") {
        written.push_str("[]");
        j += 2;
    }
    Some((written, j))
}

/// Where a cast parameter stands, for the places MySQL takes only a literal or a bare `?`.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Spot {
    /// Anywhere an expression is taken.
    Expression,
    /// A `LIMIT` or `OFFSET` value.
    Limit,
    /// A window frame's bound, `ROWS BETWEEN ? PRECEDING`.
    Frame,
    /// `NTILE(?)`, or the offset of `LAG(x, ?)` and `LEAD(x, ?)`.
    WindowArgument,
}

/// Where the placeholder from `start` to `end`, followed by its cast ending at `cast_end`, stands.
fn spot(sql: &str, start: usize, cast_end: usize, opaque: &[(usize, usize)]) -> Spot {
    if in_limit(sql, start, opaque) {
        return Spot::Limit;
    }
    let b = sql.as_bytes();
    let after = lex::past_blank(sql, cast_end, opaque);
    let word = &sql[after..after + b[after..].iter().take_while(|c| c.is_ascii_alphabetic()).count()];
    if word.eq_ignore_ascii_case("preceding") || word.eq_ignore_ascii_case("following") {
        return Spot::Frame;
    }
    // Back past spaces and comments to `(` (NTILE's one argument) or to `,` after LAG's or LEAD's first one.
    let i = lex::before_blank(sql, start, opaque);
    let function_before = |open: usize| {
        let e = lex::before_blank(sql, open, opaque);
        let mut s = e;
        while s > 0 && (b[s - 1].is_ascii_alphanumeric() || b[s - 1] == b'_') {
            s -= 1;
        }
        sql[s..e].to_ascii_lowercase()
    };
    if i > 0 && b[i - 1] == b'(' {
        return if function_before(i - 1) == "ntile" { Spot::WindowArgument } else { Spot::Expression };
    }
    if i > 0 && b[i - 1] == b',' {
        // The first argument: back to the parenthesis that opens the call, past nested ones and
        // strings, with no other comma at its depth.
        let mut depth = 0usize;
        let mut k = i - 1;
        while k > 0 {
            let c = b[k - 1];
            if let Some(&(s, _)) = opaque.iter().find(|&&(_, e)| e == k) {
                k = s;
                continue;
            }
            match c {
                b')' => depth += 1,
                b'(' if depth == 0 => {
                    let f = function_before(k - 1);
                    return if f == "lag" || f == "lead" { Spot::WindowArgument } else { Spot::Expression };
                }
                b'(' => depth -= 1,
                b',' if depth == 0 => return Spot::Expression,
                _ => {}
            }
            k -= 1;
        }
    }
    Spot::Expression
}

/// Whether the placeholder at `start` is a MySQL `LIMIT` or `OFFSET` value, `LIMIT a, b`'s
/// first included.
fn in_limit(sql: &str, start: usize, opaque: &[(usize, usize)]) -> bool {
    let b = sql.as_bytes();
    let back = |i: usize| lex::before_blank(sql, i, opaque);
    let word_before = |end: usize| {
        let mut s = end;
        while s > 0 && (b[s - 1].is_ascii_alphanumeric() || b[s - 1] == b'_') {
            s -= 1;
        }
        sql[s..end].to_ascii_lowercase()
    };
    let mut i = back(start);
    if i > 0 && b[i - 1] == b',' {
        // `LIMIT a, b`: past the comma, the first value and the keyword before it.
        i = back(i - 1);
        while i > 0 && !b[i - 1].is_ascii_whitespace() && b[i - 1] != b',' && !opaque.iter().any(|&(s, e)| e == i && lex::is_comment(&sql[s..])) {
            i -= 1;
        }
        return word_before(back(i)) == "limit";
    }
    matches!(word_before(i).as_str(), "limit" | "offset")
}

/// Whether a type as written is an integer: `int`, `bigint unsigned`, `signed`.
fn integer_type(written: &str) -> bool {
    let base = written.split('(').next().unwrap_or(written).trim_end_matches(" unsigned");
    matches!(base, "int" | "int2" | "int4" | "int8" | "integer" | "bigint" | "smallint" | "tinyint" | "mediumint" | "signed" | "unsigned")
}

/// The integer a type as written names, by MySQL's name for it, `int4` and its like included.
fn written_integer(written: &str) -> Option<Type> {
    let base = written.split('(').next().unwrap_or(written).trim_end();
    let unsigned = base == "unsigned" || base.ends_with(" unsigned");
    let (bits, name) = match base.trim_end_matches(" unsigned") {
        "tinyint" => (8, "tinyint"),
        "smallint" | "int2" => (16, "smallint"),
        "mediumint" => (24, "mediumint"),
        "int" | "int4" | "integer" => (32, "int"),
        "bigint" | "int8" | "signed" | "unsigned" => (64, "bigint"),
        _ => return None,
    };
    Some(Type::new(Kind::Integer(IntegerType { bits: Some(bits), unsigned, ..IntegerType::default() })).named(name))
}

/// Whether a type as written, without its modifiers, is one MySQL keeps as text: a string type,
/// or a UUID, which MySQL keeps as CHAR(36).
fn mysql_text(base: &str) -> bool {
    matches!(base, "text" | "varchar" | "char" | "character" | "character varying" | "bpchar" | "uuid")
}

/// Whether `:p::name` casts a parameter to the type `name` names: any where the database reads the
/// cast itself, and elsewhere one [`cast_around`] writes.
pub(crate) fn castable(name: &str, dialect: Dialect) -> bool {
    reads_casts(dialect) || dialect == Dialect::Clickhouse || plain_type_at(name, 0).is_some_and(|(written, end)| end == name.len() && cast_around(&written, dialect, Spot::Expression, &Server::default()).is_ok())
}

/// What a `::type` cast after a parameter is written as on MySQL, SQLite or SQL Server: the text
/// before and after the placeholder, none for the bare placeholder, or why the dialect cannot cast to it.
fn cast_around(written: &str, dialect: Dialect, spot: Spot, server: &Server) -> Result<Option<(String, String)>, String> {
    if dialect == Dialect::Sqlserver {
        return sqlserver_cast(written);
    }
    let db = if dialect == Dialect::Sqlite { "SQLite" } else if server.mariadb { "MariaDB" } else { "MySQL" };
    if written.ends_with("[]") {
        return Err(format!("{db} has no arrays: `::{written}` cannot be written as its cast."));
    }
    if let Some(base) = written.strip_suffix("(max)") {
        return Err(format!("{db} has no `max` length: write `::{}`, not `::{written}`.", if base.ends_with("binary") { "blob" } else { "text" }));
    }
    // A float's precision is 1 to 53 bits wherever the cast stands, a bare placeholder's included.
    if let Some(k) = written.find('(').filter(|&k| &written[..k] == "float") {
        single_float(written, &written[k..])?;
    }
    // Where MySQL takes only a literal or a bare `?`, the cast is the bare placeholder, and the
    // run time checks the value against the type written.
    if dialect == Dialect::Mysql {
        let numeric = |t: &str| integer_type(t) || matches!(t.split('(').next().unwrap_or(t), "numeric" | "decimal" | "dec" | "real" | "float" | "float4" | "float8" | "double" | "double precision");
        match spot {
            Spot::Limit => return if integer_type(written) { Ok(None) } else { Err(format!("`LIMIT` and `OFFSET` take an integer, as in `::int`, not `::{written}`.")) },
            Spot::WindowArgument => return if integer_type(written) { Ok(None) } else { Err(format!("NTILE's argument and the offset of LAG and LEAD take an integer, as in `::int`, not `::{written}`.")) },
            Spot::Frame if server.mariadb => return Err("MariaDB takes only a literal as a window frame's bound, never a parameter: write the number in the frame.".to_string()),
            Spot::Frame => return if numeric(written) { Ok(None) } else { Err(format!("A window frame's bound takes a number, as in `::int`, not `::{written}`.")) },
            Spot::Expression => {}
        }
    }
    let cast = |t: &str| Ok(Some(("CAST(".to_string(), format!(" AS {t})"))));
    let (base, modifiers) = match written.find('(') {
        Some(k) => (&written[..k], &written[k..]),
        None => (written, ""),
    };
    if dialect == Dialect::Sqlite {
        return match base {
            // SQLite's own conversions of JSON text, which fail on text that is not JSON; a value
            // passed as text alone reads as a string inside SQLite's JSON functions.
            "json" | "jsonb" => Ok(Some((format!("{base}("), ")".to_string()))),
            "bool" | "boolean" => Err(format!("SQLite has no boolean type, and its CAST to `{base}` reads a value as the number it starts with: pass 1 or 0 and write `::integer`.")),
            _ => match sqlite_cast(written) {
                Some(t) => cast(t),
                None => Err(format!("SQLite has no type `{written}`, and its CAST would read the value as a number: write `::integer`, `::real`, `::numeric`, `::text` or `::blob`.")),
            },
        };
    }
    // MySQL's CAST takes neither `int` nor `text`.
    match base {
        // MySQL takes the parameter of a cast to UNSIGNED for a signed integer, and stops the text of one past
        // 2^63 - 1 there. A DECIMAL's holds each digit, where a CHAR's writes a DOUBLE's 9007199254740991 as
        // `9.007199254740991e15`, which reads as 9.
        b if integer_type(b) && b.ends_with("unsigned") => Ok(Some(("CAST(CAST(".to_string(), " AS DECIMAL(20,0)) AS UNSIGNED)".to_string()))),
        b if integer_type(b) => cast("SIGNED"),
        "real" | "float4" | "float8" | "double" | "double precision" | "date" if !modifiers.is_empty() => Err(format!("{db}'s CAST to `{base}` takes no digits: write `::{base}`, not `::{written}`.")),
        "numeric" | "decimal" | "dec" | "fixed" => cast(&format!("DECIMAL{modifiers}")),
        "float" if !modifiers.is_empty() => cast(if single_float(written, modifiers)? { "FLOAT" } else { "DOUBLE" }),
        // A bare `float` is Postgres's double precision, MySQL's DOUBLE.
        "float4" | "real" => cast("FLOAT"),
        "float" | "float8" | "double" | "double precision" => cast("DOUBLE"),
        // A CAST to CHAR takes the connection's collation with IMPLICIT coercibility
        // (`utf8mb4_unicode_ci` under mysql2), which a column of another one refuses to compare
        // with ("Illegal mix of collations"), while a bare placeholder is COERCIBLE and takes the
        // column's. So the cast is the bare placeholder, typed as text (`analyze` below),
        // and the run time still checks the value is a string that fits.
        b if mysql_text(b) => Ok(None),
        "date" => cast("DATE"),
        // MySQL takes the parameter of a cast to TIME for a DATETIME, and reads the text `10:05:20` as a date.
        "time" => Ok(Some(("CAST(CAST(".to_string(), format!(" AS CHAR) AS TIME{modifiers})")))),
        "timestamp" | "datetime" => cast(&if modifiers.is_empty() { "DATETIME(6)".to_string() } else { format!("DATETIME{modifiers}") }),
        // MariaDB has no `CAST(… AS JSON)`; JSON_COMPACT() reads the text as JSON.
        "json" | "jsonb" if server.mariadb => Ok(Some(("JSON_COMPACT(".to_string(), ")".to_string()))),
        "json" | "jsonb" => cast("JSON"),
        // A CAST to BINARY(n) adds zero bytes to n, as a `binary(n)` has and a `varbinary(n)` hasn't.
        "varbinary" if modifiers.is_empty() || modifiers.trim_matches(['(', ')']).trim().parse::<u32>().is_ok() => cast("BINARY"),
        "varbinary" => Err(format!("A varbinary takes one length, as in `::varbinary(16)`, not `::{written}`.")),
        "bytea" | "blob" if !modifiers.is_empty() => Err(format!("{db}'s CAST to `{base}` takes no length: write `::varbinary{modifiers}`, not `::{written}`.")),
        "bytea" | "binary" | "blob" => cast(&format!("BINARY{modifiers}")),
        "timestamptz" => Err("MySQL has no type for an instant with its zone: DATETIME keeps the wall-clock time and drops the zone. Write `::datetime` for a wall-clock time.".to_string()),
        "bool" | "boolean" => Err(format!("MySQL has no boolean type to cast to: `::{written}` would make the value a number. Compare the parameter instead, or pass 1 or 0 and write `::int`.")),
        _ => Err(format!("MySQL's CAST has no type for `::{written}`: write MySQL's own `CAST(… AS …)`, whose types are SIGNED, UNSIGNED, DECIMAL, FLOAT, DOUBLE, CHAR, DATE, TIME, DATETIME, YEAR, JSON and BINARY.")),
    }
}

/// Whether a float of `bits` bits of precision is single precision (1 to 24) rather than double
/// (25 to 53), as SQL and every database that writes `float(n)` read it; `None` past them.
pub fn single_precision(bits: u64) -> Option<bool> {
    match bits {
        1..=24 => Some(true),
        25..=53 => Some(false),
        _ => None,
    }
}

/// Whether a written `float(n)` is single precision rather than double ([`single_precision`]), so
/// that each dialect writes the type the author wrote; any other precision is refused.
fn single_float(written: &str, modifiers: &str) -> Result<bool, String> {
    modifiers.trim_matches(['(', ')']).trim().parse().ok().and_then(single_precision).ok_or_else(|| format!("A float's precision is 1 to 53 bits, as in `::float(24)` or `::float(53)`, not `::{written}`."))
}

/// A `::type` cast on SQL Server: its own `CAST(… AS …)`, to the type written where SQL Server has
/// one of that name, and to its type of the same values for the others (`::text` is
/// `nvarchar(max)`, `::boolean` is `bit`, `::timestamptz` is `datetimeoffset(7)`). A type whose
/// SQL Server default would cut a value is refused: `decimal` alone is `decimal(18, 0)`, which drops
/// a fraction, and `varchar` alone is `varchar(30)`. A JSON parameter is its text, an
/// `nvarchar(max)`, which SQL Server's JSON functions read and a JSON column takes.
fn sqlserver_cast(written: &str) -> Result<Option<(String, String)>, String> {
    let cast = |t: &str| Ok(Some(("CAST(".to_string(), format!(" AS {t})"))));
    if written.ends_with("[]") {
        return Err(format!("SQL Server has no arrays: `::{written}` cannot be written as its cast."));
    }
    let (base, modifiers) = match written.find('(') {
        Some(k) => (written[..k].trim_end(), &written[k..]),
        None => (written, ""),
    };
    let sized = |name: &str, default: &str| cast(&format!("{name}{}", if modifiers.is_empty() { default } else { modifiers }));
    match base {
        "datetime" | "smalldatetime" if !modifiers.is_empty() => Err(format!("SQL Server's `{base}` takes no precision: write `::datetime2{modifiers}`, or `::{base}`.")),
        "tinyint" | "smallint" | "int2" | "int" | "int4" | "integer" | "bigint" | "int8" | "money" | "smallmoney" | "date" | "uniqueidentifier" | "uuid" | "real" | "float4" | "float8" | "double" | "double precision" | "bit" | "bool" | "boolean" | "text" | "ntext" if !modifiers.is_empty() => {
            Err(format!("SQL Server's cast to `{base}` takes no length or precision: write `::{base}`, not `::{written}`."))
        }
        "tinyint" => cast("tinyint"),
        "smallint" | "int2" => cast("smallint"),
        "int" | "int4" | "integer" => cast("int"),
        "bigint" | "int8" => cast("bigint"),
        "numeric" | "decimal" | "dec" if modifiers.is_empty() => Err(format!("SQL Server's `{base}` with no precision and scale is `decimal(18, 0)`, which drops a value's fraction: write its precision and scale, as in `::{base}(10, 2)`.")),
        "numeric" | "decimal" | "dec" => cast(&format!("decimal{modifiers}")),
        "money" | "smallmoney" | "date" | "datetime" | "smalldatetime" | "uniqueidentifier" | "xml" | "sql_variant" => cast(base),
        "uuid" => cast("uniqueidentifier"),
        "real" | "float4" => cast("real"),
        "float" if !modifiers.is_empty() => cast(if single_float(written, modifiers)? { "real" } else { "float" }),
        "float" | "float8" | "double" | "double precision" => cast("float"),
        "bit" | "bool" | "boolean" => cast("bit"),
        "text" | "ntext" => cast("nvarchar(max)"),
        "nvarchar" => sized("nvarchar", "(max)"),
        "varchar" | "character varying" => sized("varchar", "(max)"),
        "char" | "character" | "nchar" if modifiers.is_empty() => Err(format!("SQL Server's `{base}` with no length is one character: write its length, as in `::{base}(8)`, or `::nvarchar` for text of any length.")),
        "char" | "character" => cast(&format!("char{modifiers}")),
        "nchar" => cast(&format!("nchar{modifiers}")),
        "time" => sized("time", "(7)"),
        "timestamp" | "datetime2" => sized("datetime2", "(7)"),
        "timestamptz" | "datetimeoffset" => sized("datetimeoffset", "(7)"),
        "binary" if !modifiers.is_empty() => cast(&format!("binary{modifiers}")),
        "bytea" | "blob" | "binary" | "varbinary" => sized("varbinary", "(max)"),
        "json" | "jsonb" => cast("nvarchar(max)"),
        _ => Err(format!("SQL Server has no type `{written}` to cast to: write one of its types, as in `::int`, `::decimal(10, 2)`, `::nvarchar(100)`, `::datetime2` or `::uniqueidentifier`.")),
    }
}

fn skip_space(b: &[u8], mut i: usize) -> usize {
    while b.get(i).is_some_and(|c| c.is_ascii_whitespace()) {
        i += 1;
    }
    i
}

/// Every structured parameter of the statement, in text order, or the first error in one's
/// column list. A statement the lexer cannot read has none: the analysis reports why. `server`
/// matters on MySQL alone ([`Server`]).
pub fn find(sql: &str, dialect: Dialect, server: &Server) -> Result<Vec<Found>, DescriptorError> {
    find_as(sql, dialect, server, lex::MysqlText::default())
}

/// [`find`], of a MySQL statement as a session of this reading reads it: a cast inside what the
/// session takes for a string is the string's text, whatever another `sql_mode` takes it for.
fn find_as(sql: &str, dialect: Dialect, server: &Server, text: lex::MysqlText) -> Result<Vec<Found>, DescriptorError> {
    let Ok(lexed) = read_as(sql, dialect, text) else { return Ok(Vec::new()) };
    let mut found: Vec<Found> = Vec::new();
    for p in &lexed.placeholders {
        // A placeholder the lexer found inside an earlier column list (`status?` reads as a `?`
        // on MySQL and SQLite) is part of it.
        if found.last().is_some_and(|f| p.start < f.region.1) {
            continue;
        }
        if let Some((paren, _)) = nullable_cast_at(sql, p.end) {
            found.push(nullable_found(sql, p, paren, dialect, &lexed.opaque, server)?);
            continue;
        }
        if let Some((jsonb, paren, _)) = json_cast_at(sql, p.end) {
            let (cast, close) = json_cast(sql, &sql[p.start..p.end], jsonb, paren)?;
            found.push(Found { name: p.name.clone(), placeholder: (p.start, p.end), one: false, members: Vec::new(), region: (p.start, close + 1), head: (p.start, p.end), alias: None, insert: false, table: None, json: Some(cast), plain: None, nullable: false, copied: None, fields: Vec::new() });
            continue;
        }
        let Some((one, paren, word_end)) = cast_at(sql, p.end) else {
            // Any other `::type` on a dialect that has no `::`.
            if !reads_casts(dialect) {
                if let Some((written, end)) = plain_cast_at(sql, p.end) {
                    let around = cast_around(&written, dialect, spot(sql, p.start, end, &lexed.opaque), server).map_err(|message| DescriptorError { message, start: p.end, end })?;
                    found.push(Found { name: p.name.clone(), placeholder: (p.start, p.end), one: false, members: Vec::new(), region: (p.start, end), head: (p.start, end), alias: None, insert: false, table: None, json: None, plain: Some(PlainCast { written, around }), nullable: false, copied: None, fields: Vec::new() });
                }
            }
            continue;
        };
        if lex::is_positional(&p.name) {
            return error("A rows or row parameter is named: write :name::rows(…), not a positional placeholder.", p.start, word_end);
        }
        let (content, close) = descriptor_text(sql, paren)?;
        let members = members(&content, (paren, close + 1))?;
        // A member is read at the JSON path its name makes. MySQL writes the path as a string, where
        // a backslash or a double quote reads by the session's sql_mode, as an escape or as the end
        // of the key, and SQLite before 3.47 (libSQL's 3.45) ends the key at a double quote however
        // it is escaped: the member would then be read, and stored, from another key, as null. One
        // rule holds for both: a name on either holds neither character.
        if let Some(m) = members.iter().find(|m| matches!(dialect, Dialect::Mysql | Dialect::Sqlite) && m.name.contains(['\\', '"'])) {
            let why = if dialect == Dialect::Mysql {
                "since MySQL can read either in the JSON path the member is read at as part of another key, by the session's sql_mode, and its value would then be read as null"
            } else {
                "since SQLite before 3.47, as libSQL's is, ends the JSON path the member is read at at a double quote, and its value would then be read as null"
            };
            return error(format!("`{}`: a member's name holds no backslash and no double quote, {why}. Rename the member, and for an insert its column.", m.name), m.name_span.0, m.name_span.1);
        }
        // Postgres cuts a name to 63 bytes and then reads the JSON key the cut name spells.
        if let Some(m) = members.iter().find(|m| dialect == Dialect::Postgres && m.name.len() > 63) {
            return error(format!("This member's name is {} bytes long, and Postgres cuts a name to 63, so the member would be read at the key its cut name spells, as null. Rename the member, and for an insert its column.", m.name.len()), m.name_span.0, m.name_span.1);
        }
        let mut region = (p.start, close + 1);
        // `INTO <table>`, or on Postgres and SQLite `INTO <table> AS <alias>`.
        let table = after_into(sql, p.start, &lexed.opaque).or_else(|| if dialect == Dialect::Mysql { None } else { after_into_aliased(sql, p.start, &lexed.opaque) });
        let insert = table.is_some();
        if !insert {
            if let Some(list) = own_column_list(sql, p.start, &lexed.opaque) {
                let (s, e) = list;
                return error(
                    format!("A {} cast right after INSERT INTO <table> writes the insert's column list itself, one column per member: drop `{}` and write the parameter right after the table.", if one { "row" } else { "rows" }, &sql[s..e]),
                    s,
                    e,
                );
            }
        }
        let mut alias = None;
        if !insert {
            if let Some((name, end)) = alias_after(sql, close + 1) {
                alias = Some(name);
                region.1 = end;
            }
        } else if dialect == Dialect::Mysql {
            // MySQL's row alias, `… AS new ON DUPLICATE KEY UPDATE x = new.x`, which MySQL takes
            // only after VALUES: here it names the JSON_TABLE the rows are read from.
            let b = sql.as_bytes();
            let i = skip_space(b, close + 1);
            let w = i + b[i..].iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'_').count();
            if w > i && sql[i..w].eq_ignore_ascii_case("as") {
                if let Some((name, end)) = alias_after(sql, close + 1) {
                    alias = Some(name);
                    region.1 = end;
                }
            }
        }
        // Read outside an insert, a member is cast to its type; a BOOLEAN is the number JSON's truth
        // value reads as.
        if !insert && dialect == Dialect::Sqlite {
            let unread = |m: &&Member| m.schema.is_none() && !binary(m, dialect) && !matches!(m.ty.to_ascii_lowercase().as_str(), "bool" | "boolean") && sqlite_cast(&m.ty).is_none();
            if let Some(m) = members.iter().find(unread) {
                let types = if matches!(m.ty.to_ascii_lowercase().as_str(), "json" | "jsonb") { "`json('{}')` for any JSON, or `text`" } else { "`integer`, `real`, `numeric`, `text` or `blob`" };
                return error(format!("SQLite has no type `{}`, and its CAST would read the value as a number: write {types}.", m.ty), m.type_span.0, m.type_span.1);
            }
        }
        if !insert {
            if let Some(m) = members.iter().find(|m| m.optional) {
                return error(
                    format!("`{}?` lets the caller leave a key out so that the column's default applies, which happens only where the rows are inserted, right after INSERT INTO <table>; here a missing key reads as NULL, so write the member without `?` and without `not null`.", m.name),
                    m.name_span.0,
                    m.name_span.1 + 1,
                );
            }
        }
        found.push(Found { name: p.name.clone(), placeholder: (p.start, p.end), one, members, region, head: (p.start, word_end), alias, insert, table, json: None, plain: None, nullable: false, copied: None, fields: Vec::new() });
    }
    Ok(found)
}

/// A typed JSON parameter's cast after `placeholder`, `json(` or `jsonb(` opening at `paren`, and
/// the offset of its closing parenthesis.
fn json_cast(sql: &str, placeholder: &str, jsonb: bool, paren: usize) -> Result<(JsonCast, usize), DescriptorError> {
    let word = if jsonb { "jsonb" } else { "json" };
    let start = skip_space(sql.as_bytes(), paren + 1);
    if sql.as_bytes().get(start) != Some(&b'\'') {
        let close = descriptor_text(sql, paren).map(|(_, close)| close).unwrap_or(sql.len() - 1);
        return error(format!("`{word}(…)` takes one string, the JSON Schema of the values, as in `{placeholder}::{word}('{{\"type\": \"object\"}}')`."), paren, close + 1);
    }
    let (text, close) = schema_string(sql, start)?;
    let span = (start, close);
    let schema = match serde_json::from_str::<Value>(&text) {
        Ok(schema) => schema,
        Err(e) => return error(format!("The schema in the cast of {placeholder} is not JSON: {e}."), span.0, span.1),
    };
    if let Some(message) = profile(&schema, "") {
        return error(message, span.0, span.1);
    }
    Ok((JsonCast { jsonb, schema, schema_span: span }, close))
}

/// A parameter cast to `nullable(…)`, whose parenthesis opens at `paren`: the caller may pass null
/// or leave it out, and it is the cast inside otherwise, a typed JSON one or a type, which the
/// expansion writes alone. Postgres reads that type as written (a schema's, a quoted name,
/// `timestamp with time zone`); MySQL and SQLite take it as their own cast, as they take `::type`.
fn nullable_found(sql: &str, p: &lex::Placeholder, paren: usize, dialect: Dialect, opaque: &[(usize, usize)], server: &Server) -> Result<Found, DescriptorError> {
    let b = sql.as_bytes();
    let placeholder = &sql[p.start..p.end];
    let takes = format!("`nullable(…)` takes the parameter's type, as in `{placeholder}::nullable(text)`");
    let start = skip_space(b, paren + 1);
    if b.get(start) == Some(&b'\'') {
        return error(format!("{takes}, not a string."), start, start + 1);
    }
    let (_, close) = descriptor_text(sql, paren)?;
    let end = sql[..close].trim_end().len().max(start);
    let mut f = Found { name: p.name.clone(), placeholder: (p.start, p.end), one: false, members: Vec::new(), region: (p.start, close + 1), head: (p.start, close + 1), alias: None, insert: false, table: None, json: None, plain: None, nullable: true, copied: None, fields: Vec::new() };
    if start == end {
        return error(format!("{takes}."), paren, close + 1);
    }
    if let Some((jsonb, json_paren, _)) = json_type_at(sql, start) {
        let (cast, json_close) = json_cast(sql, placeholder, jsonb, json_paren)?;
        if skip_space(b, json_close + 1) != close {
            return error(format!("{takes}, one type alone."), json_close + 1, close);
        }
        f.json = Some(cast);
        return Ok(f);
    }
    let word_end = start + b[start..].iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'_').count();
    match sql[start..word_end].to_ascii_lowercase().as_str() {
        "rows" | "row" if b.get(skip_space(b, word_end)) == Some(&b'(') => {
            return error(format!("A row(…) or rows(…) parameter is never null: {takes}."), start, end);
        }
        "nullable" => return error(format!("{takes} once."), start, end),
        _ => {}
    }
    if reads_casts(dialect) {
        let written = &sql[start..end];
        if !one_postgres_type(written) {
            return error(format!("{takes}, one type alone."), start, end);
        }
        f.plain = Some(PlainCast { written: written.to_string(), around: Some((String::new(), format!("::{written}"))) });
        return Ok(f);
    }
    let Some((written, type_end)) = plain_type_at(sql, start).filter(|&(_, type_end)| skip_space(b, type_end) == close) else {
        return error(format!("{takes}, one type alone."), start, end);
    };
    let around = cast_around(&written, dialect, spot(sql, p.start, close + 1, opaque), server).map_err(|message| DescriptorError { message, start, end: type_end })?;
    f.plain = Some(PlainCast { written, around });
    Ok(f)
}

/// Whether `written`, the text inside a Postgres `nullable(…)`, reads as one type name, which the
/// expansion writes after `::` as it stands: a name, qualified or quoted, its modifiers in
/// parentheses, array bounds, and the words of Postgres's own types of several words (`double
/// precision`, `timestamp with time zone`, `interval day to second`). Anything else, a comma, an
/// operator, a string or another word, would turn the cast into an expression the server takes,
/// and change what the statement means. A modifier's text is the server's to check, which takes
/// only constants there.
fn one_postgres_type(written: &str) -> bool {
    const WORDS: &[&str] = &["precision", "varying", "with", "without", "time", "zone", "character", "char", "national", "year", "month", "day", "hour", "minute", "second", "to", "array"];
    #[derive(PartialEq)]
    enum Last {
        Start,
        Part,
        Dot,
        Space,
        Group,
    }
    let b = written.as_bytes();
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut last = Last::Start;
    let mut i = 0;
    while i < b.len() {
        let c = written[i..].chars().next().expect("inside the text");
        if c.is_whitespace() {
            if last != Last::Dot {
                last = if last == Last::Start { Last::Start } else { Last::Space };
            }
            i += c.len_utf8();
        } else if c == '"' || word(c) {
            let begin = i;
            if c == '"' {
                i += 1;
                loop {
                    match b.get(i) {
                        None => return false,
                        Some(b'"') if b.get(i + 1) == Some(&b'"') => i += 2,
                        Some(b'"') => break,
                        Some(_) => i += 1,
                    }
                }
                i += 1;
            } else {
                i += written[i..].chars().take_while(|c| word(*c)).map(char::len_utf8).sum::<usize>();
            }
            // A part after the first name is one of the words of Postgres's own types.
            match last {
                Last::Start | Last::Dot => {}
                Last::Space | Last::Group if c != '"' && WORDS.contains(&written[begin..i].to_ascii_lowercase().as_str()) => {}
                _ => return false,
            }
            last = Last::Part;
        } else if c == '.' {
            if last != Last::Part {
                return false;
            }
            last = Last::Dot;
            i += 1;
        } else if c == '(' || c == '[' {
            if matches!(last, Last::Start | Last::Dot) {
                return false;
            }
            let close = if c == '(' { ')' } else { ']' };
            let mut depth = 0usize;
            let mut quote: Option<u8> = None;
            loop {
                let Some(&d) = b.get(i) else { return false };
                match quote {
                    Some(q) if d == q => quote = None,
                    Some(_) => {}
                    None if d == b'\'' || d == b'"' => quote = Some(d),
                    None if d == c as u8 => depth += 1,
                    None if d == close as u8 => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    // Array bounds are digits.
                    None if c == '[' && !(d.is_ascii_digit() || d.is_ascii_whitespace()) => return false,
                    None => {}
                }
                i += 1;
            }
            i += 1;
            last = Last::Group;
        } else {
            return false;
        }
    }
    matches!(last, Last::Part | Last::Group | Last::Space)
}

/// One character of a column list's text and the bytes of the author's text it stands for.
type Text = Vec<(char, usize, usize)>;

/// A typed JSON parameter's schema: the string opening at `start`, read the standard way (`''`
/// for a quote), and the offset of the parenthesis that must follow it.
fn schema_string(sql: &str, start: usize) -> Result<(String, usize), DescriptorError> {
    let b = sql.as_bytes();
    let mut text = String::new();
    let mut i = start + 1;
    loop {
        let Some(c) = sql[i..].chars().next() else { return error("The schema's string has no closing quote.", start, sql.len()) };
        if c == '\'' {
            if b.get(i + 1) == Some(&b'\'') {
                text.push('\'');
                i += 2;
                continue;
            }
            break;
        }
        text.push(c);
        i += c.len_utf8();
    }
    let close = skip_space(b, i + 1);
    if b.get(close) != Some(&b')') {
        return error("The schema's string is the only thing in the parentheses, as in `::jsonb('{\"type\": \"object\"}')`.", i + 1, close + 1);
    }
    Ok((text, close))
}

/// The column list from the parenthesis at `paren`: its characters with their offsets, and the
/// offset of the closing parenthesis.
fn descriptor_text(sql: &str, paren: usize) -> Result<(Text, usize), DescriptorError> {
    let b = sql.as_bytes();
    let start = skip_space(b, paren + 1);
    // The column list is written bare in the parentheses; a string there is the form the syntax
    // does not take.
    if b.get(start) == Some(&b'\'') {
        return error("A column list is written bare in the parentheses, as in `::rows(id int8 not null, name text)`, not as a string.", start, start + 1);
    }
    // The parentheses' content, up to the one that closes them, past strings and quoted names.
    let mut depth = 0usize;
    let mut i = paren;
    let mut text = Text::new();
    while i < sql.len() {
        let c = sql[i..].chars().next().expect("inside the text");
        match c {
            '(' => {
                depth += 1;
                if depth > 1 {
                    text.push((c, i, i + 1));
                }
            }
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Ok((text, i));
                }
                text.push((c, i, i + 1));
            }
            '\'' | '"' | '`' => {
                let mut j = i + 1;
                text.push((c, i, j));
                loop {
                    let Some(d) = sql[j..].chars().next() else { return error("A string or quoted name in the column list has no closing quote.", i, sql.len()) };
                    text.push((d, j, j + d.len_utf8()));
                    j += d.len_utf8();
                    if d == c {
                        if sql[j..].starts_with(c) {
                            text.push((c, j, j + 1));
                            j += 1;
                            continue;
                        }
                        break;
                    }
                }
                i = j;
                continue;
            }
            _ => text.push((c, i, i + c.len_utf8())),
        }
        i += c.len_utf8();
    }
    error("The column list has no closing parenthesis.", paren, sql.len())
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    /// A bare word, as written.
    Word(String),
    /// A quoted name, unquoted.
    Name(String),
    /// A string literal, unquoted.
    Str(String),
    Punct(char),
}

#[derive(Debug, Clone)]
struct Token {
    tok: Tok,
    start: usize,
    end: usize,
}

fn tokens(text: &Text, whole: (usize, usize)) -> Result<Vec<Token>, DescriptorError> {
    let at = |k: usize| text.get(k).map(|&(_, s, _)| s).unwrap_or(whole.1);
    let end_of = |k: usize| text.get(k).map(|&(_, _, e)| e).unwrap_or(whole.1);
    let mut out = Vec::new();
    let mut k = 0;
    while k < text.len() {
        let (c, _, _) = text[k];
        if c.is_whitespace() {
            k += 1;
            continue;
        }
        let start = at(k);
        if c.is_alphanumeric() || c == '_' || c == '$' {
            let mut word = String::new();
            while k < text.len() && (text[k].0.is_alphanumeric() || text[k].0 == '_' || text[k].0 == '$') {
                word.push(text[k].0);
                k += 1;
            }
            out.push(Token { tok: Tok::Word(word), start, end: end_of(k - 1) });
            continue;
        }
        if c == '\'' || c == '"' || c == '`' {
            let mut value = String::new();
            k += 1;
            loop {
                let Some(&(d, _, _)) = text.get(k) else { return error("A string or quoted name in the column list has no closing quote.", start, whole.1) };
                k += 1;
                if d == c {
                    if text.get(k).is_some_and(|&(e, _, _)| e == c) {
                        value.push(c);
                        k += 1;
                        continue;
                    }
                    break;
                }
                value.push(d);
            }
            let tok = if c == '\'' { Tok::Str(value) } else { Tok::Name(value) };
            out.push(Token { tok, start, end: end_of(k - 1) });
            continue;
        }
        out.push(Token { tok: Tok::Punct(c), start, end: end_of(k) });
        k += 1;
    }
    Ok(out)
}

/// The words a column definition may hold that a column list does not: a descriptor says what
/// each key holds, and what the table does with it stays in the table.
const TABLE_WORDS: &[&str] = &["default", "primary", "unique", "check", "references", "generated", "constraint", "collate", "identity", "auto_increment", "autoincrement", "key"];

fn members(text: &Text, whole: (usize, usize)) -> Result<Vec<Member>, DescriptorError> {
    let toks = tokens(text, whole)?;
    // Split at the commas outside parentheses and brackets.
    let mut groups: Vec<Vec<Token>> = vec![Vec::new()];
    let mut depth = 0i32;
    for t in toks {
        match t.tok {
            Tok::Punct('(') | Tok::Punct('[') => depth += 1,
            Tok::Punct(')') | Tok::Punct(']') => depth -= 1,
            Tok::Punct(',') if depth == 0 => {
                groups.push(Vec::new());
                continue;
            }
            _ => {}
        }
        groups.last_mut().expect("one group at least").push(t);
    }
    if groups.len() == 1 && groups[0].is_empty() {
        return error("The column list is empty: name each key the caller passes, as in `rows(id int8 not null, name text)`.", whole.0, whole.1);
    }
    let mut out: Vec<Member> = Vec::new();
    for group in groups {
        let Some(first) = group.first() else {
            return error("The column list has an empty member: two commas in a row, or a comma at its end.", whole.0, whole.1);
        };
        let span = (first.start, group.last().expect("not empty").end);
        let (name, name_span) = match &first.tok {
            Tok::Word(w) | Tok::Name(w) => (w.clone(), (first.start, first.end)),
            _ => return error("A member starts with the key's name, as in `id int8 not null`.", first.start, first.end),
        };
        let mut rest = &group[1..];
        let optional = matches!(rest.first(), Some(Token { tok: Tok::Punct('?'), .. }));
        if optional {
            rest = &rest[1..];
        }
        // `not null` or `null` at the end.
        let lower = |t: &Token| match &t.tok {
            Tok::Word(w) => w.to_ascii_lowercase(),
            _ => String::new(),
        };
        let mut not_null = false;
        let n = rest.len();
        if n >= 2 && lower(&rest[n - 2]) == "not" && lower(&rest[n - 1]) == "null" {
            not_null = true;
            rest = &rest[..n - 2];
        } else if n >= 1 && lower(&rest[n - 1]) == "null" {
            rest = &rest[..n - 1];
        }
        let Some(type_first) = rest.first() else {
            return error(format!("`{name}` has no type: write one, as in `{name} text not null`."), span.0, span.1);
        };
        let type_span = (type_first.start, rest.last().expect("not empty").end);
        if let Some(t) = rest.iter().find(|t| TABLE_WORDS.contains(&lower(t).as_str())).or_else(|| rest.iter().find(|t| lower(t) == "not")) {
            let word = lower(t);
            let message = if word == "default" {
                format!("A column list never restates a default: leave `default` to the table, and write `{name}? <type> not null` to let the caller leave the key out so that the default applies.")
            } else if word == "not" {
                format!("`{name}` has `not` where only `not null` at the end of the member may stand.")
            } else {
                format!("A column list says what each key holds: its type and `not null`. `{word}` belongs to the table's definition.")
            };
            return error(message, t.start, t.end);
        }
        let head = lower(type_first);
        let call = matches!(rest.get(1), Some(Token { tok: Tok::Punct('('), .. }));
        if (head == "rows" || head == "row") && call {
            return error("A nested row or rows member is not built yet: nested writes wait until Reylo takes multi-statement or Postgres-only forms.", type_span.0, type_span.1);
        }
        let (ty, schema) = if (head == "json" || head == "jsonb") && call {
            match &rest[2..] {
                [Token { tok: Tok::Str(text), .. }, Token { tok: Tok::Punct(')'), .. }] => match serde_json::from_str::<Value>(text) {
                    Ok(schema) if schema.get("default").is_some() => {
                        return error(format!("A key the row leaves out takes its column's default, by omission: `{name}`'s schema cannot give it one. Write `{name}?` with `not null` for a column that has a default."), rest[2].start, rest[2].end)
                    }
                    Ok(schema) if schema.is_object() || schema.is_boolean() => match profile(&schema, "") {
                        Some(message) => return error(message, rest[2].start, rest[2].end),
                        None => (head.clone(), Some(schema)),
                    },
                    Ok(_) => return error("A JSON member's schema is a JSON Schema: an object, as in `json('{\"type\": \"object\"}')`.", rest[2].start, rest[2].end),
                    Err(e) => return error(format!("The schema in `{name}`'s `{head}(…)` is not JSON: {e}."), rest[2].start, rest[2].end),
                },
                _ => return error(format!("`{head}(…)` takes one string, the JSON Schema of the values, as in `{name} {head}('{{\"type\": \"object\"}}')`."), type_span.0, type_span.1),
            }
        } else {
            (type_text(rest), None)
        };
        if optional && !not_null {
            return error(
                format!("`{name}?` marks a `not null` key the caller may leave out; `{name}` may be null, so it may be left out already. Write `{name}? {ty} not null`, or drop the `?`."),
                name_span.0,
                name_span.1 + 1,
            );
        }
        if out.iter().any(|m| m.name == name) {
            return error(format!("The column list names `{name}` twice."), name_span.0, name_span.1);
        }
        // The expansion's own columns and tables are named under `reylo.`, in any case, beside the
        // members.
        if name.get(..6).is_some_and(|prefix| prefix.eq_ignore_ascii_case("reylo.")) {
            return error(format!("The column list names `{name}`: a name under `reylo.` is the expansion's own. Name the column another way."), name_span.0, name_span.1);
        }
        out.push(Member { name, ty, schema, not_null, optional, collation: None, span, name_span, type_span });
    }
    Ok(out)
}

/// A type's tokens as one string, spaced as SQL writes it: `numeric(12,2)`, `text[]`,
/// `timestamp with time zone`.
fn type_text(toks: &[Token]) -> String {
    let mut out = String::new();
    let mut prev: Option<&Tok> = None;
    for t in toks {
        let piece = match &t.tok {
            Tok::Word(w) => w.clone(),
            Tok::Name(n) => format!("\"{}\"", n.replace('"', "\"\"")),
            Tok::Str(s) => format!("'{}'", s.replace('\'', "''")),
            Tok::Punct(c) => c.to_string(),
        };
        let tight = matches!(t.tok, Tok::Punct('(') | Tok::Punct(')') | Tok::Punct('[') | Tok::Punct(']') | Tok::Punct(',') | Tok::Punct('.'))
            || matches!(prev, Some(Tok::Punct('(')) | Some(Tok::Punct('[')) | Some(Tok::Punct(',')) | Some(Tok::Punct('.')) | None);
        if !tight {
            out.push(' ');
        }
        out.push_str(&piece);
        prev = Some(&t.tok);
    }
    out
}

/// The table's name when the text before `start`, past spaces, is `INTO <table>`, a table name
/// being a name or a quoted name, schema-qualified or not.
fn after_into(sql: &str, start: usize, opaque: &[(usize, usize)]) -> Option<(usize, usize)> {
    let b = sql.as_bytes();
    let mut i = start;
    let back_space = |mut i: usize| {
        while i > 0 && b[i - 1].is_ascii_whitespace() {
            i -= 1;
        }
        i
    };
    // The table name: names joined by dots, each bare or quoted.
    i = back_space(i);
    let name_end = i;
    loop {
        let end = i;
        if i > 0 && (b[i - 1] == b'"' || b[i - 1] == b'`') {
            let &(s, _) = opaque.iter().find(|&&(_, e)| e == end)?;
            i = s;
        } else {
            while i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_' || b[i - 1] == b'$') {
                i -= 1;
            }
            if i == end {
                return None;
            }
        }
        if i > 0 && b[i - 1] == b'.' {
            i -= 1;
            continue;
        }
        break;
    }
    let name_start = i;
    let end = back_space(i);
    let into = end >= 4 && sql[end - 4..end].eq_ignore_ascii_case("into") && (end == 4 || !(b[end - 5].is_ascii_alphanumeric() || b[end - 5] == b'_'));
    into.then_some((name_start, name_end))
}

/// The table's name when the text before `start` is `INTO <table> AS <alias>`, which Postgres and
/// SQLite (since 3.24) take: the rows are inserted after the alias, as after the table.
fn after_into_aliased(sql: &str, start: usize, opaque: &[(usize, usize)]) -> Option<(usize, usize)> {
    let b = sql.as_bytes();
    let mut i = start;
    while i > 0 && b[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    // The alias, bare or quoted.
    if i > 0 && (b[i - 1] == b'"' || b[i - 1] == b'`') {
        i = opaque.iter().find(|&&(_, e)| e == i)?.0;
    } else {
        let end = i;
        while i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_' || b[i - 1] == b'$') {
            i -= 1;
        }
        if i == end || NOT_ALIAS.iter().any(|k| sql[i..end].eq_ignore_ascii_case(k)) {
            return None;
        }
    }
    while i > 0 && b[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    let as_word = i >= 2 && sql[i - 2..i].eq_ignore_ascii_case("as") && (i == 2 || !(b[i - 3].is_ascii_alphanumeric() || b[i - 3] == b'_'));
    if !as_word {
        return None;
    }
    after_into(sql, i - 2, opaque)
}

/// The parenthesized list right before `start` when it follows `INTO <table>`: the author's own
/// column list before a rows cast, as `(start, end)`.
fn own_column_list(sql: &str, start: usize, opaque: &[(usize, usize)]) -> Option<(usize, usize)> {
    let b = sql.as_bytes();
    let mut i = start;
    while i > 0 && b[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    if i == 0 || b[i - 1] != b')' {
        return None;
    }
    let end = i;
    let mut depth = 0usize;
    let mut k = i;
    while k > 0 {
        if let Some(&(s, _)) = opaque.iter().find(|&&(_, e)| e == k) {
            k = s;
            continue;
        }
        match b[k - 1] {
            b')' => depth += 1,
            b'(' => {
                depth -= 1;
                if depth == 0 {
                    let open = k - 1;
                    return (after_into(sql, open, opaque).is_some() || after_into_aliased(sql, open, opaque).is_some()).then_some((open, end));
                }
            }
            _ => {}
        }
        k -= 1;
    }
    None
}

/// The words that may follow a table without being its alias.
const NOT_ALIAS: &[&str] = &[
    "where", "join", "inner", "left", "right", "full", "cross", "natural", "on", "using", "group", "order", "having", "limit", "offset", "fetch", "for", "union", "except", "intersect", "window", "returning", "set", "lateral", "tablesample", "with", "into", "values", "select", "straight_join", "use", "force", "ignore", "partition",
];

/// An alias after a table expression ending at `end`: `AS name`, or a bare name that is not one of
/// the words that follow a table; `(the alias as written, its end)`.
fn alias_after(sql: &str, end: usize) -> Option<(String, usize)> {
    let b = sql.as_bytes();
    let mut i = skip_space(b, end);
    let word = |i: usize| i + b[i..].iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'_' || **c == b'$').count();
    let mut explicit = false;
    let w = word(i);
    if w > i && sql[i..w].eq_ignore_ascii_case("as") {
        explicit = true;
        i = skip_space(b, w);
    }
    match b.get(i) {
        Some(b'"') | Some(b'`') => {
            let q = b[i];
            let close = i + 1 + b[i + 1..].iter().position(|&c| c == q)?;
            Some((sql[i..=close].to_string(), close + 1))
        }
        Some(c) if c.is_ascii_alphabetic() || *c == b'_' => {
            let w = word(i);
            let name = &sql[i..w];
            if !explicit && NOT_ALIAS.iter().any(|k| name.eq_ignore_ascii_case(k)) {
                return None;
            }
            Some((name.to_string(), w))
        }
        _ => None,
    }
}

/// What the expansion writes for one parameter, with the places the rest of the pass needs, as
/// offsets into `text`.
#[derive(Debug, Clone, PartialEq)]
pub struct Lowered {
    pub text: String,
    /// Where the author's placeholder sits in `text`.
    pub placeholder: (usize, usize),
    /// Per member, the places in `text` that stand for it (its column in each list it is in).
    pub members: Vec<Vec<(usize, usize)>>,
    /// In insert position, the insert's column list and the query's select list, which the run
    /// time writes again without the members whose keys a call leaves out.
    pub lists: Vec<List>,
}

/// One comma-separated list of the expansion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct List {
    pub start: usize,
    pub end: usize,
    /// Per member in descriptor order, its entry's text.
    pub entries: Vec<String>,
}

fn quote(name: &str, dialect: Dialect) -> String {
    match dialect {
        Dialect::Mysql => format!("`{}`", name.replace('`', "``")),
        Dialect::Postgres | Dialect::Sqlite | Dialect::Sqlserver | Dialect::Clickhouse => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

/// A JSON path to one key, quoted so any key works: `'$."id"'` as an SQL string.
fn path(name: &str) -> String {
    let key = name.replace('\\', "\\\\").replace('"', "\\\"");
    format!("'$.\"{}\"'", key.replace('\'', "''"))
}

/// The alias of the table the expansion writes: the author's, or the parameter's name (its last
/// segment, for a dotted name).
fn alias_of(found: &Found, dialect: Dialect) -> String {
    match &found.alias {
        Some(a) => a.clone(),
        None => quote(found.name.rsplit('.').next().unwrap_or(&found.name), dialect),
    }
}

/// Postgres checks a domain even on a key missing from jsonb_to_record. Read the
/// base type there and apply the member's cast only to a supplied value, so a
/// domain that refuses NULL lets an absent key take its default.
#[derive(Debug, Clone, PartialEq)]
pub struct Copied {
    default: String,
    base: Option<String>,
}

fn copied_at(found: &Found, k: usize) -> Option<&Copied> {
    found.copied.as_ref()?.get(k)?.as_ref()
}

/// A Postgres string literal that reads the same whatever `standard_conforming_strings` says.
fn pg_literal(s: &str) -> String {
    if s.contains('\\') {
        format!("E'{}'", s.replace('\\', "\\\\").replace('\'', "''"))
    } else {
        format!("'{}'", s.replace('\'', "''"))
    }
}

struct Writer {
    text: String,
    members: Vec<Vec<(usize, usize)>>,
    placeholder: (usize, usize),
}

impl Writer {
    fn new(n: usize) -> Writer {
        Writer { text: String::new(), members: vec![Vec::new(); n], placeholder: (0, 0) }
    }
    fn push(&mut self, s: &str) {
        self.text.push_str(s);
    }
    fn member(&mut self, k: usize, s: &str) {
        let start = self.text.len();
        self.text.push_str(s);
        self.members[k].push((start, self.text.len()));
    }
    fn placeholder(&mut self, s: &str) {
        let start = self.text.len();
        self.text.push_str(s);
        self.placeholder = (start, self.text.len());
    }
    /// A comma-separated list of one entry per member, recorded as a list the run time may write
    /// again.
    fn list(&mut self, entries: Vec<String>, lists: &mut Vec<List>) {
        let start = self.text.len();
        for (k, e) in entries.iter().enumerate() {
            if k > 0 {
                self.push(", ");
            }
            self.member(k, e);
        }
        lists.push(List { start, end: self.text.len(), entries });
    }
}

/// Whether a member holds binary data, which the JSON carries as hexadecimal text and the reader
/// decodes with `unhex()`, as a binary value travels in a text form the statement decodes
/// (wiki/typed-json-params.md). Postgres's reader takes `bytea` from its own `\x` text as it is.
fn binary(m: &Member, dialect: Dialect) -> bool {
    match dialect {
        Dialect::Postgres => false,
        Dialect::Sqlite => m.schema.is_none() && affinity(&m.ty) == "BLOB",
        Dialect::Sqlserver => false,
        Dialect::Clickhouse => false,
        Dialect::Mysql => matches!(mysql_type(&m.ty).split('(').next(), Some("binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob")),
    }
}

/// How a MySQL member is read where JSON_TABLE has no column that holds its value: the type of its
/// JSON_TABLE's column, and the SQL that reads the member from `column`. Binary data and a geometry
/// are their bytes in hexadecimal. A vector is the JSON array of its floats, and one longer than the
/// member's type goes to TO_VECTOR as text it refuses in every mode: MySQL stores a vector longer than
/// its column as an empty one where a write is not strict, as under IGNORE.
fn carried(m: &Member, dialect: Dialect, server: &Server, column: &str) -> Option<(&'static str, String)> {
    if dialect == Dialect::Mysql && binary(m, dialect) {
        return Some(("longtext", format!("UNHEX({column})")));
    }
    if dialect != Dialect::Mysql || m.schema.is_some() || server.mariadb {
        return None;
    }
    let ty = mysql_type(&m.ty);
    if matches!(ty.as_str(), "geometry" | "point" | "linestring" | "polygon" | "multipoint" | "multilinestring" | "multipolygon" | "geomcollection") {
        return Some(("longtext", format!("UNHEX({column})")));
    }
    // A VECTOR with no length holds 2048 floats.
    let floats: u32 = if ty == "vector" { 2048 } else { ty.strip_prefix("vector(")?.strip_suffix(')')?.parse().ok()? };
    Some(("json", format!("TO_VECTOR(IF(JSON_LENGTH({column}) > {floats}, 'longer than vector({floats})', CAST({column} AS CHAR)))")))
}

/// A MySQL `BIT` member's width: `bit` is one bit, `bit(n)` is `n` (`mysql_type`).
fn bit_width(m: &Member, dialect: Dialect) -> Option<u64> {
    if dialect != Dialect::Mysql || m.schema.is_some() {
        return None;
    }
    mysql_type(&m.ty).strip_prefix("bit(")?.strip_suffix(')')?.parse().ok()
}

/// The JSON column type of a JSON member in each dialect's reader.
fn json_type(member: &Member, dialect: Dialect) -> String {
    match dialect {
        Dialect::Postgres => member.ty.clone(),
        Dialect::Sqlite | Dialect::Mysql | Dialect::Sqlserver | Dialect::Clickhouse => "json".to_string(),
    }
}

/// An expression that fails when evaluated, but not when the query is planned.
fn null_error(found: &Found, dialect: Dialect) -> String {
    match dialect {
        Dialect::Postgres => {
            // concat keeps the failing cast out of constant folding.
            let message = pg_literal(&format!("null for a not null member of :{}", found.name));
            format!("pg_catalog.concat({message})::boolean")
        }
        // Overflow is an error even under IGNORE on both MySQL and MariaDB. Invalid
        // JSON is only a warning on MariaDB. Use the ordinal, not a member MySQL
        // can replace with a nullable column of the other table before a join.
        Dialect::Mysql => "EXP(1000 + `reylo.j`.`reylo.n`)".into(),
        Dialect::Sqlite => "json('null for a not null member')".into(),
        _ => unreachable!(),
    }
}

/// A Postgres ROW tests only the immediate fields (ExecEvalRowNullInt): a present
/// composite can have NULL attributes.
fn field_present(dialect: Dialect, value: &str) -> String {
    if dialect == Dialect::Postgres { format!("ROW({value}) IS NOT NULL") } else { format!("{value} IS NOT NULL") }
}

/// A plain WHERE would silently discard a row whose required value serialized
/// as JSON null. The passing arm also tells the analysis which fields aren't null.
fn not_null_guard(found: &Found, dialect: Dialect, read: impl Fn(usize, &Member) -> String) -> String {
    let mut tests = Vec::new();
    for (k, m) in found.members.iter().enumerate().filter(|(_, m)| m.not_null) {
        let test = field_present(dialect, &read(k, m));
        // Only a MySQL insert uses this guard with optional keys. The run time
        // leaves those columns out of the insert, but JSON_TABLE reads them all.
        tests.push(if m.optional { format!("({test} OR `reylo.j`.`reylo.has.{k}` = 0)") } else { test });
    }
    if tests.is_empty() {
        return String::new();
    }
    let pass = if dialect == Dialect::Postgres { "TRUE" } else { "1" };
    // A separate conjunct raising the error could be skipped by the planner.
    format!(" WHERE CASE WHEN {} THEN {pass} WHEN {} THEN NULL END", tests.join(" AND "), null_error(found, dialect))
}

/// Postgres and SQLite check each supplied value in the SELECT list. Adding a
/// filter to a one-row insert would make RETURNING appear to return zero or one.
/// An omitted key takes the default without checking or evaluating it twice.
fn insert_value(found: &Found, dialect: Dialect, k: usize, value: String) -> String {
    let m = &found.members[k];
    let value = if !m.not_null {
        value
    } else if dialect == Dialect::Sqlite {
        // SQLite can take any type here, so read the JSON path only once.
        format!("coalesce({value}, {})", null_error(found, dialect))
    } else {
        format!("CASE WHEN {} THEN {value} WHEN {} THEN NULL END", field_present(dialect, &value), null_error(found, dialect))
    };
    // A missing SQLite rowid is generated by inserting NULL.
    let copied = copied_at(found, k);
    let Some(default) = copied.map(|c| c.default.as_str()).or_else(|| (dialect == Dialect::Sqlite && m.optional).then_some("NULL")) else {
        return value;
    };
    let value = if copied.is_some_and(|c| c.base.is_some()) { format!("CAST({value} AS {})", m.ty) } else { value };
    let key = match dialect {
        Dialect::Postgres => format!("(\"reylo.e\".\"reylo.v\" -> {})", pg_literal(&m.name)),
        Dialect::Sqlite => format!("json_type(\"reylo.e\".value, {})", path(&m.name)),
        _ => unreachable!(),
    };
    format!("CASE WHEN {key} IS NOT NULL THEN {value} ELSE {default} END")
}

/// Whether a MySQL member is text, whose JSON_TABLE column takes the connection's collation.
fn text_member(m: &Member) -> bool {
    let t = mysql_type(&m.ty);
    let base = t.split(|c: char| c == '(' || c == ' ').next().unwrap_or("");
    m.schema.is_none() && matches!(base, "char" | "varchar" | "tinytext" | "text" | "mediumtext" | "longtext" | "enum" | "set")
}

/// Whether a MySQL member is a character type and its length alone, `varchar(40)` or `text`: not
/// one that names its character set, and not an ENUM or a SET, whose collation decides which label
/// a value stores.
fn bare_text(m: &Member) -> bool {
    let t = mysql_type(&m.ty);
    text_member(m) && !text_qualified(m) && !t.starts_with("enum") && !t.starts_with("set")
}

/// Whether a MySQL member is an ENUM or a SET that names no character set of its own.
fn bare_labels(m: &Member) -> bool {
    let t = mysql_type(&m.ty);
    text_member(m) && !text_qualified(m) && (t.starts_with("enum") || t.starts_with("set"))
}

/// Whether a MySQL text member's type says more than its name and length or labels: a character
/// set, or a word that stands for one or for its binary collation (`ascii`, `unicode`, `binary`),
/// which the expansion keeps as written.
fn text_qualified(m: &Member) -> bool {
    let t = mysql_type(&m.ty);
    let head = t.find(['(', ' ']).unwrap_or(t.len());
    let mut rest = &t[head..];
    if rest.starts_with('(') {
        // The length or the labels, whose quotes may hold a parenthesis or a space.
        let (mut quoted, mut end) = (false, rest.len());
        for (i, c) in rest.char_indices() {
            match c {
                '\'' => quoted = !quoted,
                ')' if !quoted => {
                    end = i + 1;
                    break;
                }
                _ => {}
            }
        }
        rest = &rest[end..];
    }
    !rest.trim().is_empty()
}

/// Each field of the row values the members hold, at any depth, as SQL that names it. Postgres reads a JSON
/// object into a row value by its keys, and passes over one the type has no field for, as where a migration
/// renamed or dropped it since the statement was built. A statement that names each field is refused instead. A
/// type's fields are named once.
fn row_fields(found: &Found, columns: &[crate::api::Column]) -> Vec<String> {
    fn add(of: String, ty: &Type, seen: &mut std::collections::HashSet<Option<String>>, out: &mut Vec<String>) {
        match &ty.kind {
            Kind::Struct(row) if ty.is_row_value() && seen.insert(ty.label.clone()) => {
                for f in &row.fields {
                    let (field, before) = (format!("({of}.{})", quote(&f.name, Dialect::Postgres)), out.len());
                    add(field.clone(), &f.ty, seen, out);
                    if out.len() == before {
                        out.push(field);
                    }
                }
            }
            Kind::Array(array) => add(format!("({of}[1])"), &array.element.ty, seen, out),
            _ => {}
        }
    }
    let (mut seen, mut out) = (std::collections::HashSet::new(), Vec::new());
    for (m, c) in found.members.iter().zip(columns).filter(|(m, _)| m.schema.is_none()) {
        add(format!("(NULL::{})", m.ty), &c.ty, &mut seen, &mut out);
    }
    out
}

/// What the expansion writes for `found`, standing where the author put it.
pub fn lower(found: &Found, dialect: Dialect, placeholder: &str, server: &Server) -> Lowered {
    // A typed JSON parameter is the dialect's JSON parameter, its schema left out: Postgres
    // receives `$1::jsonb`, MySQL `cast(? as json)`, SQLite `?` and SQL Server its text, as
    // `CAST(@p_1 AS nvarchar(max))` (wiki/typed-json-params.md).
    if let Some(cast) = &found.plain {
        let (before, after) = cast.around.clone().unwrap_or_default();
        return Lowered { placeholder: (before.len(), before.len() + placeholder.len()), text: format!("{before}{placeholder}{after}"), members: Vec::new(), lists: Vec::new() };
    }
    if let Some(cast) = &found.json {
        let (before, after) = match dialect {
            Dialect::Postgres => ("", if cast.jsonb { "::jsonb" } else { "::json" }),
            // MariaDB has no `CAST(… AS JSON)`.
            Dialect::Mysql if server.mariadb => ("JSON_COMPACT(", ")"),
            Dialect::Mysql => ("cast(", " as json)"),
            Dialect::Sqlite => ("", ""),
            // Its text, which SQL Server's JSON functions read and a JSON column takes; bare, SQL
            // Server can't tell its type where nothing else does, as in a `with`'s select list.
            Dialect::Sqlserver => ("CAST(", " AS nvarchar(max))"),
            Dialect::Clickhouse => unreachable!("ClickHouse's parameters carry their types, so its engine never runs this pass"),
        };
        let text = format!("{before}{placeholder}{after}");
        return Lowered { placeholder: (before.len(), before.len() + placeholder.len()), text, members: Vec::new(), lists: Vec::new() };
    }
    let ms = &found.members;
    let alias = alias_of(found, dialect);
    let mut w = Writer::new(ms.len());
    let mut lists = Vec::new();
    let q = |n: &str| quote(n, dialect);
    let column = |_: usize, m: &Member| format!("\"reylo.r\".{}", q(&m.name));
    match dialect {
        Dialect::Postgres => {
            let coldefs = |w: &mut Writer| {
                for (k, m) in ms.iter().enumerate() {
                    if k > 0 {
                        w.push(", ");
                    }
                    let ty = copied_at(found, k).and_then(|c| c.base.as_deref()).unwrap_or(&m.ty);
                    w.member(k, &format!("{} {ty}", q(&m.name)));
                }
            };
            // The parameter, beside the fields it is written with (`row_fields`), in a branch that Postgres
            // checks as it reads the statement and drops as it plans it.
            let document = |w: &mut Writer, ty: &str| {
                if found.fields.is_empty() {
                    w.placeholder(placeholder);
                    w.push(&format!("::{ty}"));
                } else {
                    w.push("CASE WHEN TRUE THEN ");
                    w.placeholder(placeholder);
                    w.push(&format!("::{ty} ELSE to_{ty}(ROW({})) END", found.fields.join(", ")));
                }
            };
            // The rows are read as `json`, which Postgres only validates, rather than `jsonb`, which
            // it parses into a tree with every object's keys sorted: on 10,000 rows of 16 columns
            // that parse alone took 32 ms against 7, and the insert 63 ms against 91 end to end.
            // The values read are the same for every type; a `json` member keeps the text as sent.
            let reader = |w: &mut Writer| {
                w.push(if found.one { "json_to_record(" } else { "json_to_recordset(" });
                document(w, "json");
                w.push(")");
            };
            if found.insert {
                let defaults = found.copied.as_deref().unwrap_or_default();
                let copies = defaults.iter().any(Option::is_some);
                // A domain can require key tests even with no column default. Keep reading
                // json in that case: jsonb would rewrite a sibling json member's text.
                let doc = if defaults.iter().flatten().any(|d| d.base.is_some()) { "json" } else { "jsonb" };
                let select = ms.iter().enumerate().map(|(k, m)| insert_value(found, dialect, k, format!("{alias}.{}", q(&m.name)))).collect();
                w.push("(");
                w.list(ms.iter().map(|m| q(&m.name)).collect(), &mut lists);
                w.push(") SELECT ");
                w.list(select, &mut lists);
                if found.one && copies {
                    // The object itself, which the key tests read.
                    w.push(" FROM (SELECT ");
                    document(&mut w, doc);
                    w.push(&format!(" AS \"reylo.v\") AS \"reylo.e\", {doc}_to_record(\"reylo.e\".\"reylo.v\") AS {alias}("));
                    coldefs(&mut w);
                    w.push(")");
                } else if found.one {
                    w.push(" FROM ");
                    reader(&mut w);
                    w.push(&format!(" AS {alias}("));
                    coldefs(&mut w);
                    w.push(")");
                } else if !copies {
                    // The row's number decides the order the rows are inserted in.
                    w.push(" FROM ROWS FROM (");
                    reader(&mut w);
                    w.push(" AS (");
                    coldefs(&mut w);
                    w.push(&format!(")) WITH ORDINALITY AS {alias}("));
                    for m in ms {
                        w.push(&format!("{}, ", q(&m.name)));
                    }
                    w.push(&format!("\"reylo.n\") ORDER BY {alias}.\"reylo.n\""));
                } else {
                    // The key tests read each element, which `jsonb` gives them without parsing it
                    // again for each key, as `json` would (106 ms against 141 for 10,000 rows).
                    // The element's number decides the order the rows are inserted in.
                    w.push(&format!(" FROM {doc}_array_elements("));
                    document(&mut w, doc);
                    w.push(&format!(") WITH ORDINALITY AS \"reylo.e\"(\"reylo.v\", \"reylo.n\"), {doc}_to_record(\"reylo.e\".\"reylo.v\") AS {alias}("));
                    coldefs(&mut w);
                    w.push(") ORDER BY \"reylo.e\".\"reylo.n\"");
                }
            } else if ms.iter().any(|m| m.not_null) {
                w.push("(SELECT ");
                for (k, m) in ms.iter().enumerate() {
                    if k > 0 {
                        w.push(", ");
                    }
                    w.member(k, &column(k, m));
                }
                w.push(" FROM ");
                reader(&mut w);
                w.push(" AS \"reylo.r\"(");
                coldefs(&mut w);
                let guard = not_null_guard(found, dialect, column);
                w.push(&format!("){guard}) AS {alias}"));
            } else {
                reader(&mut w);
                w.push(&format!(" AS {alias}("));
                coldefs(&mut w);
                w.push(")");
            }
        }
        Dialect::Sqlite => {
            let source = |w: &mut Writer| {
                if found.one {
                    w.push("(SELECT ");
                    w.placeholder(placeholder);
                    w.push(" AS value) AS \"reylo.e\"");
                } else {
                    w.push("json_each(");
                    w.placeholder(placeholder);
                    w.push(") AS \"reylo.e\"");
                }
            };
            // A JSON member keeps its JSON text; an explicit null is SQL NULL, not the text
            // `null` (wiki/structured-params/verify.md).
            let read = |m: &Member| {
                if m.schema.is_some() {
                    format!("nullif(\"reylo.e\".value -> {}, 'null')", path(&m.name))
                } else if binary(m, dialect) {
                    format!("unhex(\"reylo.e\".value ->> {})", path(&m.name))
                } else {
                    format!("\"reylo.e\".value ->> {}", path(&m.name))
                }
            };
            if found.insert {
                w.push("(");
                w.list(ms.iter().map(|m| q(&m.name)).collect(), &mut lists);
                w.push(") SELECT ");
                let select = ms.iter().enumerate().map(|(k, m)| insert_value(found, dialect, k, read(m))).collect();
                w.list(select, &mut lists);
                w.push(" FROM ");
                source(&mut w);
                // `WHERE` keeps a following ON CONFLICT from reading as a join's ON.
                w.push(if found.one { " WHERE true" } else { " WHERE true ORDER BY \"reylo.e\".key" });
            } else {
                // Name the converted values before the guard tests them.
                let guard = not_null_guard(found, dialect, column);
                w.push(if guard.is_empty() { "(SELECT " } else { "(SELECT * FROM (SELECT " });
                for (k, m) in ms.iter().enumerate() {
                    if k > 0 {
                        w.push(", ");
                    }
                    // An insert casts no member: its probe, which keeps its table, types each by
                    // the column of that type it is written to, which takes a number for a date too.
                    let ty = if found.table.is_none() && sqlite_text(&m.ty) { "TEXT" } else { &m.ty };
                    let value = if m.schema.is_some() || binary(m, dialect) { read(m) } else { format!("CAST({} AS {ty})", read(m)) };
                    w.member(k, &format!("{value} AS {}", q(&m.name)));
                }
                w.push(" FROM ");
                source(&mut w);
                if !guard.is_empty() {
                    w.push(&format!(") AS \"reylo.r\"{guard}"));
                }
                w.push(&format!(") AS {alias}"));
            }
        }
        Dialect::Sqlserver => unreachable!("SQL Server refuses rows(…) and row(…) before the pass reads them (analyze)"),
        Dialect::Clickhouse => unreachable!("ClickHouse's parameters carry their types, so its engine never runs this pass"),
        Dialect::Mysql => {
            // A text member a read selects is declared in the database's character set, so that a
            // character the set lacks is an error rather than a `?` (a column with none takes the
            // connection's), and in its collation, which picks an ENUM's or a SET's label; one whose
            // type names its own set is kept as written.
            let own = |m: &Member| match &server.collation {
                Some((charset, collation)) if text_member(m) && !text_qualified(m) && !server.mariadb => Some((charset, collation)),
                _ => None,
            };
            // An insert's plain text member is selected in the database's collation, named on the
            // value; its JSON_TABLE column is declared in utf8mb4, since one declared in none takes
            // the connection's character set, which that collation may not fit.
            let explicit = |m: &Member| match &server.collation {
                Some((charset, collation)) if m.schema.is_none() && !binary(m, dialect) && bare_text(m) && !server.mariadb && charset.eq_ignore_ascii_case("utf8mb4") => Some(collation),
                _ => None,
            };
            // A BIT member whose width a byte doesn't divide is read twice from its JSON: at its own
            // width, which refuses a value past it, and in whole bytes, which the statement takes,
            // since beside other columns JSON_TABLE may give a BIT of any other width bits its value
            // doesn't have (2730 as a bit(12) is 4010, on MySQL 8.4 and 9.7), and MySQL's lookup
            // into a materialized one finds the wrong rows (as a derived table's does). A wider BIT
            // is the same integer.
            let whole_bytes = |m: &Member| bit_width(m, dialect).filter(|width| width % 8 != 0).map(|width| width.div_ceil(8) * 8);
            // Named under `reylo.`, as the expansion's own columns are, by the member's place, so it
            // is short whatever the member's name.
            let in_bytes = |k: usize| format!("reylo.{k}");
            let table = |w: &mut Writer, ordinal: bool| {
                w.push("JSON_TABLE(");
                w.placeholder(placeholder);
                w.push(if found.one { ", '$' COLUMNS (" } else { ", '$[*]' COLUMNS (" });
                if ordinal {
                    w.push("`reylo.n` FOR ORDINALITY, ");
                }
                for (k, m) in ms.iter().enumerate() {
                    if k > 0 {
                        w.push(", ");
                    }
                    let ty = if m.schema.is_some() {
                        json_type(m, dialect)
                    } else if let Some((ty, _)) = carried(m, dialect, server, "") {
                        ty.to_string()
                    } else if let Some((charset, collation)) = own(m).filter(|_| !found.insert) {
                        format!("{} CHARACTER SET {charset} COLLATE {collation}", m.ty)
                    } else if let Some((charset, collation)) = m.collation.as_ref().filter(|_| found.insert) {
                        format!("{} CHARACTER SET {charset} COLLATE {collation}", m.ty)
                    } else if found.insert && explicit(m).is_some() {
                        format!("{} CHARACTER SET utf8mb4", m.ty)
                    } else {
                        m.ty.clone()
                    };
                    w.member(k, &format!("{} {ty} PATH {} ERROR ON ERROR", q(&m.name), path(&m.name)));
                    if m.optional {
                        w.push(&format!(", `reylo.has.{k}` int EXISTS PATH {}", path(&m.name)));
                    }
                    if let Some(bytes) = whole_bytes(m) {
                        w.push(&format!(", {} bit({bytes}) PATH {} ERROR ON ERROR", q(&in_bytes(k)), path(&m.name)));
                    }
                }
                w.push(")) AS `reylo.j`");
            };
            // What the query reads of a member: on MariaDB, whose JSON is text, a JSON null as SQL
            // NULL rather than the text `null` (a JSON string "null" is the text `"null"`, so nothing
            // else reads as it).
            let read = |k: usize, m: &Member| {
                let column = format!("`reylo.j`.{}", q(&m.name));
                let collate = if found.insert { explicit(m) } else { own(m).map(|(_, collation)| collation) };
                if server.mariadb && (m.schema.is_some() || m.ty.eq_ignore_ascii_case("json")) {
                    format!("NULLIF({column}, 'null')")
                } else if let Some(collation) = collate {
                    format!("{column} COLLATE {collation}")
                } else if let Some((_, read)) = carried(m, dialect, server, &column) {
                    read
                } else if whole_bytes(m).is_some() {
                    format!("`reylo.j`.{}", q(&in_bytes(k)))
                } else {
                    column
                }
            };
            if found.insert {
                // The rows are a derived table over the JSON_TABLE, as a read's are, whose plain
                // text members take the database's collation explicitly: a member a JSON_TABLE
                // column names none for would compare in the connection's, as in ON DUPLICATE KEY
                // UPDATE, and one named on that column would clash with a table's column of another
                // collation. A character set other than JSON's own would convert the JSON's text
                // into it. An ENUM's or a SET's column takes the table's column's own character set
                // and collation instead (`stored_in`): JSON_TABLE keeps the first label its column's
                // collation holds equal to the value, `m` for `M` in one that ignores case.
                // Binary data, a vector and a geometry are decoded here, so ON DUPLICATE KEY UPDATE
                // reads each as its column does.
                w.push("(");
                w.list(ms.iter().map(|m| q(&m.name)).collect(), &mut lists);
                w.push(") SELECT ");
                w.list(ms.iter().map(|m| format!("{alias}.{}", q(&m.name))).collect(), &mut lists);
                w.push(" FROM ");
            }
            // A derived table over the JSON_TABLE, never the JSON_TABLE alone: MySQL refuses
            // a locking clause over a query that reads a table function ("Table r appears in
            // multiple locking clauses") and LATERAL before one.
            let ordered = found.insert && !found.one;
            w.push("(SELECT ");
            if ordered {
                w.push("`reylo.j`.`reylo.n`, ");
            }
            for (k, m) in ms.iter().enumerate() {
                if k > 0 {
                    w.push(", ");
                }
                w.member(k, &format!("{} AS {}", read(k, m), q(&m.name)));
            }
            let guard = not_null_guard(found, dialect, read);
            w.push(" FROM ");
            table(&mut w, ordered || !guard.is_empty());
            w.push(&format!("{guard}) AS {alias}"));
            if ordered {
                w.push(&format!(" ORDER BY {alias}.`reylo.n`"));
            }
        }
    }
    Lowered { text: w.text, placeholder: w.placeholder, members: w.members, lists }
}

/// The statement with every structured parameter written as its expansion, and the map back.
#[derive(Debug, Clone, PartialEq)]
pub struct Expanded {
    pub sql: String,
    pub found: Vec<Found>,
    /// Per parameter, its expansion and where it starts in `sql`.
    pub lowered: Vec<(Lowered, usize)>,
}

pub fn expand(sql: &str, found: Vec<Found>, dialect: Dialect, server: &Server) -> Expanded {
    let mut out = String::new();
    let mut last = 0;
    let mut lowered = Vec::new();
    for f in &found {
        out.push_str(&sql[last..f.region.0]);
        let l = lower(f, dialect, &sql[f.placeholder.0..f.placeholder.1], server);
        let at = out.len();
        out.push_str(&l.text);
        lowered.push((l, at));
        last = f.region.1;
    }
    out.push_str(&sql[last..]);
    Expanded { sql: out, found, lowered }
}

impl Expanded {
    /// The offset in the author's text that an offset in the expanded text stands for. Inside an
    /// expansion it is the member whose column it falls on, else the parameter's head.
    pub fn to_author(&self, pos: usize) -> (usize, usize) {
        let mut delta: isize = 0;
        for (f, (l, at)) in self.found.iter().zip(&self.lowered) {
            let end = at + l.text.len();
            if pos >= end {
                delta += (f.region.1 - f.region.0) as isize - l.text.len() as isize;
                continue;
            }
            if pos >= *at {
                let local = pos - at;
                for (k, places) in l.members.iter().enumerate() {
                    if places.iter().any(|&(s, e)| local >= s && local < e) {
                        let m = &f.members[k];
                        return (m.span.0, m.span.1);
                    }
                }
                return f.head;
            }
            break;
        }
        let p = (pos as isize + delta).max(0) as usize;
        (p, p + 1)
    }

    /// The expansion of the parameter whose placeholder sits at `start` in the expanded text.
    pub fn at_placeholder(&self, start: usize) -> Option<usize> {
        self.lowered.iter().position(|(l, at)| at + l.placeholder.0 == start)
    }
}

/// The FROM-position expansion of `found` as a statement of its own, which the analysis
/// describes to learn each member's type as the database names it, and the expansion inside it,
/// which starts after `PROBE`.
pub fn probe(found: &Found, dialect: Dialect, placeholder: &str, server: &Server) -> (String, Lowered) {
    let mut f = found.clone();
    f.insert = false;
    f.plain = None;
    f.alias = Some(quote("reylo.probe", dialect));
    for m in &mut f.members {
        m.optional = false;
    }
    let lowered = lower(&f, dialect, placeholder, server);
    (format!("{PROBE}{}", lowered.text), lowered)
}

const PROBE: &str = "SELECT * FROM ";

/// A member's type held to what the CHECKs of its column let into it, as `written`, the type of a parameter
/// written there alone, says: its JSON Schema, or its list of strings, an array's of its elements.
fn held_to(ty: Type, written: &Type) -> Type {
    match (&ty.kind, &written.kind) {
        (Kind::String(_), Kind::Enum(e) | Kind::Literal(e)) if matches!(e.ty.kind, Kind::String(_)) => {
            let values = e.texts().map(String::from).collect();
            Type::one_of(ty, values)
        }
        (Kind::Array(array), Kind::Array(of)) => {
            let element = held_to(array.element.ty.clone(), &of.element.ty);
            if element == array.element.ty {
                return ty;
            }
            Type { kind: Kind::Array(ArrayType { element: Box::new(Slot::non_null(element)), ..array.clone() }), ..ty }
        }
        _ => ty.with_document(written.schema().as_ref()),
    }
}

/// The insert of `found`'s members alone, each a parameter of its own ([`alone`]), whose types say what the
/// CHECKs of the columns they are written to take. `None` where no member is one a CHECK may limit. On
/// Postgres and SQLite that is any but one with a schema of its own, since a domain's name says nothing of
/// what it holds. On MySQL it is JSON alone: it compares text by a collation, which lets text no list holds
/// by, and MariaDB's JSON is text.
fn stored_alone(found: &Found, sql: &str, dialect: Dialect, server: &Server) -> Option<String> {
    let limited = |m: &Member| match dialect {
        Dialect::Postgres | Dialect::Sqlite => m.schema.is_none(),
        Dialect::Mysql => m.schema.is_none() && !server.mariadb && m.ty.eq_ignore_ascii_case("json"),
        Dialect::Sqlserver | Dialect::Clickhouse => false,
    };
    let (start, end) = found.table.filter(|_| found.insert)?;
    let (names, values): (Vec<String>, Vec<String>) = found.members.iter().enumerate().filter(|(_, m)| limited(m)).map(|(k, m)| (quote(&m.name, dialect), format!(":{}", alone(k)))).unzip();
    if names.is_empty() {
        return None;
    }
    // SQLite's OR IGNORE skips a row a CHECK refuses, so what stands before INTO is kept.
    let into = if dialect == Dialect::Sqlite { sql[insert_verb(sql, start)?..start].to_string() } else { "INSERT INTO ".into() };
    Some(format!("{into}{} ({}) VALUES ({})", &sql[start..end], names.join(", "), values.join(", ")))
}

/// Where the INSERT or the REPLACE that writes the table at `table` starts, a few words before it
/// (`INSERT OR IGNORE INTO t`), with any comment between them.
fn insert_verb(sql: &str, table: usize) -> Option<usize> {
    let lexed = lex::lex(sql, Dialect::Sqlite).ok()?;
    let written = |mut end: usize| loop {
        end = sql[..end].trim_end().len();
        let comment = lexed.opaque.iter().find(|(from, to)| *from < end && end <= *to && ["--", "/*"].iter().any(|open| sql[*from..].starts_with(open)));
        match comment {
            Some((from, _)) => end = *from,
            None => return end,
        }
    };
    let mut end = written(table);
    for _ in 0..4 {
        let start = sql[..end].trim_end_matches(|c: char| c.is_ascii_alphanumeric()).len();
        if ["insert", "replace"].iter().any(|verb| sql[start..end].eq_ignore_ascii_case(verb)) {
            return Some(start);
        }
        let before = written(start);
        if start == end || before == start {
            return None;
        }
        end = before;
    }
    None
}

/// The name of the parameter the member at `k` is in [`stored_alone`].
fn alone(k: usize) -> String {
    format!("m{k}")
}

/// What the analysis keeps of a structured parameter in insert position beside its type: the
/// lists of the rewritten statement that the run time writes again for a call that leaves keys
/// out, as offsets into it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Info {
    pub name: String,
    pub lists: Vec<List>,
}

/// Whether no structured parameter has lists the run time writes again, so that the analysis
/// carries none ([`Analysis::structured`]).
pub fn none_rewritten(infos: &[Info]) -> bool {
    infos.iter().all(|i| i.lists.is_empty())
}

/// The structured parameters whose lists the run time writes again, as the analysis carries them:
/// one whose statement copies its defaults has none.
pub fn rewritten_only<S: serde::Serializer>(infos: &[Info], s: S) -> Result<S::Ok, S::Error> {
    s.collect_seq(infos.iter().filter(|i| !i.lists.is_empty()))
}

/// The diagnostic code of a column list Reylo cannot read, or one whose types the database
/// refuses, and of a cast to `nullable(…)` that the column the parameter is written to refuses.
pub const CODE: u32 = 20;

/// A statement's placeholders, a MySQL one's as a session of this reading reads its text.
pub(crate) fn read_as(sql: &str, dialect: Dialect, text: lex::MysqlText) -> Result<lex::Lexed, lex::LexError> {
    match dialect {
        Dialect::Mysql => lex::lex_mysql(sql, lex::Named::Dialect, text),
        Dialect::Postgres | Dialect::Sqlite | Dialect::Sqlserver | Dialect::Clickhouse => lex::lex(sql, dialect),
    }
}

/// The session's `sql_mode`, as the MySQL engine asks it: the same need, answered once a session.
const MYSQL_MODE_QUERY: &str = "select @@session.sql_mode";

/// How the MySQL session reads its text, or `None` where it would not say.
fn session_text<D: Describe>(host: &Host<'_, D>) -> Lazy<Option<lex::MysqlText>> {
    let rows = host.query(MYSQL_MODE_QUERY, Vec::new(), Scope::Session)?;
    Some(rows.ok().and_then(|rows| rows.first().and_then(|row| row.first()).and_then(as_str).map(lex::MysqlText::of_mode)))
}

/// How a session reads the statement's text: on MySQL, where its modes read the statement's
/// strings apart, the session's own mode, or `None` where it would not say; the default anywhere
/// else.
pub(crate) fn reading<D: Describe>(sql: &str, dialect: Dialect, host: &Host<'_, D>) -> Lazy<Option<lex::MysqlText>> {
    let text = lex::MysqlText::default();
    if dialect == Dialect::Mysql && lex::MysqlText::may_differ(sql) {
        let first = read_as(sql, dialect, text);
        if lex::MysqlText::ALL.iter().any(|&other| other != text && read_as(sql, dialect, other) != first) {
            return session_text(host);
        }
    }
    Some(Some(text))
}

/// The analysis of a statement that may have structured parameters: what `inner` answers for the
/// statement with each one expanded, read back in the author's text, with each parameter typed by
/// its column list. `inner` analyzes a statement that has none, given the names of the parameters
/// cast to `nullable(…)`, which the caller may pass null for; `declared` is the type the database
/// gives a column declared as a member is written, where its describe of the expansion says less
/// (a MySQL BIT, truth value or ENUM, a SQLite BOOLEAN), and None elsewhere; `bare` is the analysis
/// of the author's statement that only reports the diagnostics it is given.
pub fn analyze<D: Describe>(sql: &str, dialect: Dialect, host: &Host<'_, D>, inner: &dyn Fn(&str, &[String], &[(usize, usize)]) -> Lazy<Analysis>, declared: &dyn Fn(&str, bool) -> Option<Type>, bare: &dyn Fn(Vec<Diagnostic>) -> Analysis) -> Lazy<Analysis> {
    let refused = |e: DescriptorError| Some(bare(vec![Diagnostic { message: e.message, start: e.start, length: e.end - e.start, code: CODE, server_code: None }]));
    // Where the modes of a MySQL session read the statement's strings apart, its own decides which
    // casts are Reylo's. Where it would not say, none is, and the analysis reports why.
    let Some(text) = reading(sql, dialect, host)? else { return inner(sql, &[], &[]) };
    let found = match find_as(sql, dialect, &Server::default(), text) {
        Ok(found) => found,
        Err(e) => return refused(e),
    };
    if found.is_empty() {
        return inner(sql, &[], &[]);
    }
    // SQL Server takes a `::type` cast, a typed JSON parameter and `::nullable(…)`; a list of rows
    // or a row would be OPENJSON over its JSON text, which is not built.
    if dialect == Dialect::Sqlserver {
        if let Some(f) = found.iter().find(|f| f.json.is_none() && f.plain.is_none() && !f.members.is_empty()) {
            return refused(DescriptorError { message: "SQL Server takes no rows(…) or row(…) parameter yet: pass each value as a parameter of its own.".into(), start: f.region.0, end: f.region.1 });
        }
    }
    // On MySQL the expansion depends on the server, asked once a session.
    let server = if dialect == Dialect::Mysql {
        match host.query(MYSQL_SERVER_QUERY, Vec::new(), Scope::Session)? {
            Ok(rows) => Server::of(&rows),
            Err(_) => Server::default(),
        }
    } else {
        Server::default()
    };
    let found = if server == Server::default() {
        found
    } else {
        match find_as(sql, dialect, &server, text) {
            Ok(found) => found,
            Err(e) => return refused(e),
        }
    };
    // Each member's type as the database names it, and the columns of each table an insert
    // writes, for the checks below and the defaults it copies, asked in one round.
    let probes: Vec<(Lowered, Lazy<Analysis>)> = found
        .iter()
        .map(|f| {
            if f.json.is_some() || f.plain.is_some() {
                return (Lowered { text: String::new(), placeholder: (0, 0), members: Vec::new(), lists: Vec::new() }, Some(crate::analysis::bare_of("", dialect, Vec::new())));
            }
            let (text, lowered) = probe(f, dialect, &sql[f.placeholder.0..f.placeholder.1], &server);
            (lowered, inner(&text, &[], &[(0, text.len())]))
        })
        .collect();
    // What the column each member is inserted into takes, where a CHECK holds it to a JSON Schema or a list of
    // strings: what a parameter written there on its own does.
    let stored: Vec<Lazy<Analysis>> = found.iter().map(|f| stored_alone(f, sql, dialect, &server).map_or_else(|| Some(bare(Vec::new())), |text| inner(&text, &[], &[]))).collect();
    let tables: Vec<Lazy<Vec<TableColumn>>> = found.iter().map(|f| table_columns(f, sql, dialect, &server, host)).collect();
    // On Postgres and SQLite an insert whose rows may leave keys out copies each such column's
    // default into the statement, which is then one text for every call, whatever keys its rows
    // give; the statement is analyzed with them, a round later. MySQL's run time writes the lists
    // again per call instead (wiki/structured-params.md, question 6).
    let mut found = found;
    let mut columns = Vec::with_capacity(tables.len());
    let copying = dialect != Dialect::Mysql && found.iter().any(|f| f.insert && f.json.is_none() && f.plain.is_none() && f.members.iter().any(Member::omittable));
    if copying {
        for t in &tables {
            columns.push(t.clone()?);
        }
        for (f, c) in found.iter_mut().zip(&columns) {
            f.copied = copies(f, c, dialect);
        }
    }
    // On Postgres a member that holds a row value names its fields, a round later too.
    if dialect == Dialect::Postgres {
        for (f, (_, probe)) in found.iter_mut().zip(&probes) {
            if let Some(probe) = probe {
                f.fields = row_fields(f, &probe.columns);
            }
        }
    }
    // On MySQL an insert's ENUM or SET is declared as the column it is stored in, a round later too.
    if dialect == Dialect::Mysql {
        for (f, t) in found.iter_mut().zip(&tables) {
            if f.insert && f.members.iter().any(bare_labels) {
                stored_in(f, &t.clone()?);
            }
        }
    }
    let marked: Vec<String> = found.iter().filter(|f| f.nullable).map(|f| f.name.clone()).collect();
    let expanded = expand(sql, found, dialect, &server);
    let written: Vec<(usize, usize)> = expanded.lowered.iter().map(|(l, at)| (*at, at + l.text.len())).collect();
    let mut analysis = inner(&expanded.sql, &marked, &written)?;
    let mut probed = Vec::with_capacity(probes.len());
    for (lowered, a) in probes {
        probed.push((lowered, a?));
    }
    let stored = stored.into_iter().collect::<Option<Vec<_>>>()?;
    if !copying {
        for t in tables {
            columns.push(t?);
        }
    }

    // The statement's diagnostics, at the author's text.
    for d in &mut analysis.diagnostics {
        let (start, _) = expanded.to_author(d.start);
        let (_, end) = expanded.to_author(d.start + d.length.max(1) - 1);
        d.start = start;
        d.length = end.saturating_sub(start).max(1);
    }
    for r in &mut analysis.update_reads {
        (r.start, r.end) = (expanded.to_author(r.start).0, expanded.to_author(r.end - 1).1);
    }

    for (((f, (lowered, probe)), table), stored) in expanded.found.iter().zip(&probed).zip(&columns).zip(&stored) {
        if f.nullable {
            if let Some(p) = analysis.params.iter_mut().find(|p| p.name == f.name) {
                p.nullable = true;
            }
        }
        // A `::type` written as the dialect's own cast: the analysis typed it; the run time checks
        // its value, since that cast converts what it cannot read. On Postgres, which reads `::`
        // itself, the one such cast is the type inside `::nullable(…)`, which the server checks.
        if let Some(cast) = &f.plain {
            if reads_casts(dialect) {
                continue;
            }
            if let Some(p) = analysis.params.iter_mut().find(|p| p.name == f.name) {
                p.cast = Some(cast.written.clone());
                // A cast is never a bare key use, even when it lowers to a bare placeholder.
                p.identity = None;
                // A text cast on MySQL is the bare placeholder, which MySQL types as a string
                // and MariaDB does not type at all: the cast says it is text.
                let base = cast.written.split('(').next().unwrap_or(&cast.written);
                if dialect == Dialect::Mysql && cast.around.is_none() && mysql_text(base) && p.ty.is_unknown() {
                    p.ty = Type::string();
                }
                // MySQL's CAST has a signed and an unsigned integer alone, each a BIGINT to its prepare,
                // where the cast says how wide one it takes, whatever column it is compared with.
                if let Some(integer) = written_integer(&cast.written).filter(|_| dialect == Dialect::Mysql) {
                    p.ty = integer;
                }
                // Nor does it say what a decimal or a time is cast to, and MariaDB's says nothing.
                // A window frame's bound is the bare placeholder, of the type written, whose `float` is a DOUBLE.
                let to = match &cast.around {
                    Some((_, after)) => after.rsplit_once(" AS ").and_then(|(_, to)| to.strip_suffix(')')),
                    None => Some(cast.written.as_str()).filter(|written| *written != "float"),
                };
                if let Some(ty) = to.filter(|_| dialect == Dialect::Mysql).and_then(|to| declared(to, false)) {
                    p.ty = ty;
                }
                // One with no length takes any, where a column of it (`binary`) holds a single byte.
                if dialect == Dialect::Mysql && cast.written.contains('(') {
                    p.ty = of_length(std::mem::replace(&mut p.ty, Type::unknown()), &cast.written);
                }
                if dialect == Dialect::Sqlite && sqlite_cast(&cast.written) == Some("NUMERIC") {
                    p.ty = sqlite_number();
                }
                // SQL Server's CAST rounds a time finer than its type, so the parameter is held to it.
                if dialect == Dialect::Sqlserver {
                    p.bind_length = p.bind_length.or_else(|| p.ty.second_digits());
                }
                // SQLite's `json(?)` takes JSON text, and the parameter is a JSON value, written
                // as its text as every MySQL and SQLite JSON parameter is.
                // MariaDB's JSON_COMPACT(?) takes it as text too, and SQL Server's nvarchar(max).
                if (dialect == Dialect::Sqlite || dialect == Dialect::Sqlserver || server.mariadb) && matches!(cast.written.as_str(), "json" | "jsonb") {
                    p.ty = Type::json();
                }
            }
            continue;
        }
        if let Some(cast) = &f.json {
            if let Some(p) = analysis.params.iter_mut().find(|p| p.name == f.name) {
                p.ty = Type::json_schema_of(crate::schema_type::type_schema(&input_view(&cast.schema), &crate::schema_type::REYLO)).named(if cast.jsonb { "jsonb" } else { "json" });
                // A schema with a `default` at its root fills a value the caller leaves out.
                p.optional = cast.schema.get("default").is_some();
                p.schema = Some(cast.schema.clone());
            }
            continue;
        }
        // A type the database does not know, or another refusal of the probe, at the member.
        for d in &probe.diagnostics {
            let local = d.start.saturating_sub(PROBE.len());
            let at = lowered.members.iter().position(|places| places.iter().any(|&(s, e)| local >= s && local < e));
            let (start, end) = match at {
                Some(k) => f.members[k].type_span,
                None => f.head,
            };
            // The statement reports the same refusal at the member: the probe's place, the type,
            // is the more exact, so it is kept alone.
            analysis.diagnostics.retain(|other| !(other.message == d.message && other.start >= f.region.0 && other.start < f.region.1));
            analysis.diagnostics.push(Diagnostic { message: d.message.clone(), start, length: end - start, code: d.code, server_code: None });
        }
        let fields: Vec<Field> = f
            .members
            .iter()
            .enumerate()
            .map(|(k, m)| Field {
                name: m.name.clone(),
                ty: match &m.schema {
                    Some(schema) => Type::json_schema_of(crate::schema_type::type_schema(&input_view(schema), &crate::schema_type::REYLO)),
                    // Binary data, whatever the reader's unhex() is typed: SQLite's analysis types
                    // no such call.
                    None if binary(m, dialect) => {
                        let ty = if dialect == Dialect::Mysql { mysql_type(&m.ty) } else { m.ty.clone() };
                        let bytes = Type::bytes().named(ty.split('(').next().unwrap_or(&ty).trim());
                        if dialect == Dialect::Mysql { of_length(bytes, &m.ty) } else { bytes }
                    }
                    // Written to its column a member is bound as it is, and read anywhere else it is cast.
                    None if dialect == Dialect::Sqlite && f.table.is_none() && sqlite_cast(&m.ty) == Some("NUMERIC") => sqlite_number(),
                    None => {
                        let ty = declared(&m.ty, f.table.is_some()).or_else(|| probe.columns.get(k).map(|c| c.ty.clone())).unwrap_or_else(Type::unknown);
                        let ty = if dialect == Dialect::Mysql { of_length(ty, &m.ty) } else { ty };
                        let ty = match stored.params.iter().find(|p| p.name == alone(k)) {
                            Some(column) => held_to(ty, &column.ty),
                            None => ty,
                        };
                        // A `not null` member takes no JSON null either, whatever its column's schema admits.
                        match ty.schema().filter(|_| m.not_null) {
                            Some(schema) => Type { kind: Type::json_schema_of(crate::schema_type::non_null(&schema)).kind, ..ty },
                            None => ty,
                        }
                    }
                },
                nullable: !m.not_null,
                optional: m.omittable(),
                default: None,
                comment: None,
                title: None,
                read_only: false,
                write_only: false,
                ext: None,
            })
            .collect();
        let members: Vec<_> = f.members.iter().enumerate().map(|(k, m)| crate::api::Member { written: m.ty.clone(), schema: m.schema.clone(), pg_type: probe.columns.get(k).and_then(|c| c.pg_type) }).collect();
        // The column list against the table: only once the database took every type.
        if probe.diagnostics.is_empty() {
            analysis.diagnostics.extend(check_table(f, sql, &members, table, dialect));
            analysis.diagnostics.extend(read_left_out(f, sql, table, &analysis.update_reads));
        }
        if let Some(p) = analysis.params.iter_mut().find(|p| p.name == f.name) {
            p.members = members;
            let row = Type::structure(fields);
            p.ty = if f.one { row } else { Type::array(Slot::non_null(row)) };
            p.nullable = false;
            p.stored = f.table.filter(|_| f.insert).map(|(start, end)| sql[start..end].to_string());
        }
    }

    // Offsets of the expanded statement in the rewritten one: every placeholder before them
    // changed its length, and every text the rewrite added before them moved them.
    let spans = analysis.rewritten.spans.clone();
    let inserted = analysis.rewritten.inserted.clone();
    let rewritten = |p: usize| {
        let delta: isize = spans.iter().filter(|&&(_, oe, _, _)| oe <= p).map(|&(os, oe, rs, re)| (re - rs) as isize - (oe - os) as isize).sum();
        let added: usize = inserted.iter().filter(|&&(at, _, _)| at <= p).map(|&(_, rs, re)| re - rs).sum();
        (p as isize + delta) as usize + added
    };
    for (f, (l, at)) in expanded.found.iter().zip(&expanded.lowered) {
        if !f.insert {
            continue;
        }
        // A statement that copied the defaults (Postgres and SQLite) is one text for every call:
        // no list is written again. The defaults are the ones the database had at the build.
        let lists = if f.copied.is_some() { Vec::new() } else { l.lists.iter().map(|list| List { start: rewritten(at + list.start), end: rewritten(at + list.end), entries: list.entries.clone() }).collect() };
        analysis.structured.push(Info { name: f.name.clone(), lists });
    }
    // Each placeholder at its place in the author's text; a structured parameter's covers its
    // whole expansion, so an error the database reports inside it lands on the parameter.
    analysis.rewritten.spans = spans
        .iter()
        .map(|&(os, oe, rs, re)| match expanded.at_placeholder(os) {
            Some(k) => {
                let (l, at) = &expanded.lowered[k];
                let f = &expanded.found[k];
                (f.region.0, f.region.1, rewritten(*at), rewritten(at + l.text.len()))
            }
            None => {
                let start = expanded.to_author(os).0;
                (start, start + (oe - os), rs, re)
            }
        })
        .collect();
    analysis.rewritten.inserted = inserted.iter().map(|&(at, rs, re)| (expanded.to_author(at).0, rs, re)).collect();
    Some(analysis)
}

/// Where a schema's keyword holds subschemas: one, a list, or a map of them.
enum Sub {
    One,
    List,
    Map,
}

const SUBSCHEMAS: &[(&str, Sub)] = &[
    ("properties", Sub::Map),
    ("patternProperties", Sub::Map),
    ("additionalProperties", Sub::One),
    ("unevaluatedProperties", Sub::One),
    ("propertyNames", Sub::One),
    ("dependentSchemas", Sub::Map),
    ("items", Sub::One),
    ("prefixItems", Sub::List),
    ("contains", Sub::One),
    ("allOf", Sub::List),
    ("anyOf", Sub::List),
    ("oneOf", Sub::List),
    ("not", Sub::One),
    ("if", Sub::One),
    ("then", Sub::One),
    ("else", Sub::One),
];

const JSON_TYPES: &[&str] = &["string", "number", "integer", "boolean", "null", "object", "array"];

/// What the profile of wiki/typed-json-params.md refuses in a schema, as a message naming where:
/// a reference, which breaks the schema's locality; a type that depends on which keyword matched
/// or where validation entered, which no TypeScript type says; another draft's `$schema`;
/// `nullable`, which is not 2020-12; and the traps that make a schema refuse every value.
pub fn profile(schema: &Value, at: &str) -> Option<String> {
    let place = |key: &str| if at.is_empty() { format!("`{key}`") } else { format!("`{key}` at {at}") };
    let s = match schema {
        Value::Bool(_) => return None,
        Value::Object(s) => s,
        other => return Some(format!("A schema is an object, as in {{\"type\": \"string\"}}, or true or false; {} is {other}.", if at.is_empty() { "the schema".to_string() } else { at.to_string() })),
    };
    for key in ["$ref", "$defs", "definitions"] {
        if s.contains_key(key) {
            return Some(format!("{}: a reference breaks the schema's locality, so write the schema where it is used.", place(key)));
        }
    }
    for key in ["$dynamicRef", "$dynamicAnchor", "$recursiveRef", "$recursiveAnchor"] {
        if s.contains_key(key) {
            return Some(format!("{}: the same schema would mean a different type depending on where validation entered.", place(key)));
        }
    }
    if s.contains_key("unevaluatedItems") {
        return Some(format!("{}: an item's type would depend on which keyword checked it, which no TypeScript type says.", place("unevaluatedItems")));
    }
    if matches!(s.get("unevaluatedProperties"), Some(v) if !v.is_boolean()) {
        return Some(format!("{} with a schema types a key by which member matched, which no TypeScript type says; `false` closes the object.", place("unevaluatedProperties")));
    }
    if s.contains_key("$vocabulary") {
        return Some(format!("{} means nothing for a parameter.", place("$vocabulary")));
    }
    if s.contains_key("nullable") {
        return Some(format!("{} is not JSON Schema 2020-12: write \"type\": [T, \"null\"].", place("nullable")));
    }
    if at.is_empty() {
        if let Some(uri) = s.get("$schema") {
            if uri.as_str().map(crate::schema_type::Draft::named) != Some(Some(crate::schema_type::Draft::Twenty)) {
                return Some("`$schema` names another draft, whose keywords mean other things; the schema is JSON Schema 2020-12.".into());
            }
        }
    }
    let types: Vec<&str> = match s.get("type") {
        Some(Value::String(t)) => vec![t.as_str()],
        Some(Value::Array(ts)) => ts.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    if let Some(t) = types.iter().find(|t| !JSON_TYPES.contains(t)) {
        return Some(format!("{}: \"{t}\" is not one of JSON Schema's types (string, number, integer, boolean, null, object, array); a database type goes in the statement's column list or a row descriptor.", place("type")));
    }
    if s.get("additionalProperties") == Some(&Value::Bool(false)) && ["oneOf", "anyOf", "allOf"].iter().any(|k| s.contains_key(*k)) {
        return Some(format!("{} beside `oneOf`, `anyOf` or `allOf` sees only this object's own `properties`, so it refuses every member's keys: write `unevaluatedProperties: false`.", place("additionalProperties: false")));
    }
    if let Some(Value::Array(members)) = s.get("allOf") {
        if let Some(k) = members.iter().position(|m| m.get("additionalProperties") == Some(&Value::Bool(false))) {
            return Some(format!("Member {} of {} is closed, so it refuses every other member's keys: close the whole with `unevaluatedProperties: false`.", k + 1, place("allOf")));
        }
    }
    if let (Some(Value::Array(required)), Some(Value::Object(properties))) = (s.get("required"), s.get("properties")) {
        if let Some(key) = required.iter().filter_map(Value::as_str).find(|k| !properties.contains_key(*k)) {
            return Some(format!("{} lists \"{key}\", which `properties` does not name.", place("required")));
        }
    }
    for (key, kind) in SUBSCHEMAS {
        let Some(v) = s.get(*key) else { continue };
        let found = match kind {
            Sub::One => profile(v, &format!("{at}/{key}")),
            Sub::List => v.as_array().and_then(|l| l.iter().enumerate().find_map(|(i, x)| profile(x, &format!("{at}/{key}/{i}")))),
            Sub::Map => v.as_object().and_then(|m| m.iter().find_map(|(k, x)| profile(x, &format!("{at}/{key}/{k}")))),
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

/// The schema as the caller sees it: a key whose schema has a `default` may be left out, since the
/// run time fills it before the checks, so it leaves `required`. The
/// walk follows where the run time fills defaults, as ajv's `useDefaults` does: not inside
/// `anyOf`, `oneOf`, `not`, `if`, `contains` or `propertyNames`.
pub fn input_view(schema: &Value) -> Value {
    let Value::Object(s) = schema else { return schema.clone() };
    let mut out = s.clone();
    if let (Some(Value::Object(properties)), Some(Value::Array(required))) = (s.get("properties"), s.get("required")) {
        let kept: Vec<Value> = required.iter().filter(|k| k.as_str().is_none_or(|k| properties.get(k).and_then(|p| p.get("default")).is_none())).cloned().collect();
        out.insert("required".into(), Value::Array(kept));
    }
    for (key, kind) in SUBSCHEMAS {
        if matches!(*key, "anyOf" | "oneOf" | "not" | "if" | "contains" | "propertyNames") {
            continue;
        }
        let Some(v) = s.get(*key) else { continue };
        let walked = match kind {
            Sub::One => input_view(v),
            Sub::List => Value::Array(v.as_array().map(|l| l.iter().map(input_view).collect()).unwrap_or_default()),
            Sub::Map => Value::Object(v.as_object().map(|m| m.iter().map(|(k, x)| (k.clone(), input_view(x))).collect()).unwrap_or_default()),
        };
        out.insert((*key).to_string(), walked);
    }
    Value::Object(out)
}

/// The diagnostic code of a column list that disagrees with the table its insert writes.
pub const TABLE_CODE: u32 = 21;

/// One column of the table an insert writes, as its catalog says.
#[derive(Debug, Clone, PartialEq)]
pub struct TableColumn {
    pub name: String,
    /// Postgres's base type oid and modifier, as in the probe's RowDescription.
    pub pg_type: Option<(u32, i32)>,
    /// Postgres: the base type's name (a domain's base); MySQL: `column_type`; SQLite: the
    /// declared type.
    pub base: String,
    /// The type as the table writes it, modifiers included.
    pub written: String,
    pub not_null: bool,
    /// A default of its own or its domain's, an identity, an AUTO_INCREMENT, or SQLite's rowid.
    pub has_default: bool,
    pub generated: bool,
    /// Postgres's `GENERATED ALWAYS AS IDENTITY`, which an insert may not set.
    pub always: bool,
    /// On Postgres and SQLite, the default as the insert writes it for a row that leaves the
    /// column's key out ([`copy_of`]); `None` for a column with none, whose missing key's NULL is
    /// what the database writes.
    pub default: Option<Copied>,
    /// A Postgres view's column with no default of its own, where an insert that leaves it out
    /// takes the default of the view's table, which the catalog does not give with the view.
    pub inherited: bool,
    /// On MySQL, a text column's character set and collation.
    pub collation: Option<(String, String)>,
}

/// A Postgres column's default as SQL text (`pg_attribute a`, `pg_attrdef d`, `pg_type t` of the
/// column's type), or NULL where it has none, by the rules wiki/structured-params/default-extraction.md
/// measured on Postgres 14, 17 and 18: the column's own default, else for an identity
/// `GENERATED BY DEFAULT` its sequence's `nextval`, else its domain's default; a generated
/// column has none. `pg_get_expr` writes a name without its schema only where the session's
/// `search_path` finds the same object by it, so the text is read under the session's own path
/// (wiki/design.md §24).
macro_rules! pg_default {
    () => {
        "CASE WHEN a.attgenerated OPERATOR(pg_catalog.<>) ''::pg_catalog.\"char\" THEN NULL \
        WHEN d.adbin IS NOT NULL THEN pg_catalog.pg_get_expr(d.adbin, d.adrelid) \
        WHEN a.attidentity OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\" THEN ('nextval('::pg_catalog.text OPERATOR(pg_catalog.||) pg_catalog.quote_literal(pg_catalog.pg_get_serial_sequence( \
          pg_catalog.textin(pg_catalog.regclassout(a.attrelid::pg_catalog.regclass)), a.attname::pg_catalog.text))) OPERATOR(pg_catalog.||) '::regclass)'::pg_catalog.text \
        WHEN t.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\" THEN pg_catalog.pg_get_expr(t.typdefaultbin, '0'::pg_catalog.oid) END"
    };
}

/// Every column of a Postgres table: `$1` is its name as the statement writes it, `$2` the
/// omittable members' type names by column, to tell which are domains. Beside the
/// facts the checks read, the default ([`pg_default`]), the type it is cast to, without
/// modifiers, as `format_type` writes a type for a cast, and whether the column is a view's with
/// no default of its own. Follow a domain down to the base type and its modifier just as
/// Postgres does for RowDescription (getBaseTypeAndTypmod in lsyscache.c). For the cast of a
/// default, -1 gives the unbounded spelling: NULL would write character and bit, both length 1.
pub const PG_TABLE_QUERY: &str = concat!(
    "WITH RECURSIVE cols AS (SELECT a.attrelid, a.attnum, a.attname, a.atttypid, a.atttypmod, a.attnotnull, a.atthasdef, a.attidentity, a.attgenerated \
      FROM pg_catalog.pg_attribute a WHERE a.attrelid OPERATOR(pg_catalog.=) pg_catalog.to_regclass($1::pg_catalog.text)::pg_catalog.oid AND a.attnum OPERATOR(pg_catalog.>) 0 AND NOT a.attisdropped), \
    chain(attnum, typ, typmod, required) AS (SELECT attnum, atttypid, atttypmod, attnotnull FROM cols \
      UNION ALL SELECT x.attnum, t.typbasetype, t.typtypmod, x.required OR t.typnotnull FROM chain x JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) x.typ \
        WHERE t.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\") \
    SELECT a.attname::pg_catalog.text, b.typname::pg_catalog.text, pg_catalog.format_type(b.oid, x.typmod), x.required, \
    a.atthasdef OR a.attidentity OPERATOR(pg_catalog.<>) ''::pg_catalog.\"char\" OR (t.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\" AND t.typdefault IS NOT NULL), \
    a.attgenerated OPERATOR(pg_catalog.<>) ''::pg_catalog.\"char\", a.attidentity OPERATOR(pg_catalog.=) 'a'::pg_catalog.\"char\", ",
    pg_default!(),
    ", pg_catalog.format_type(a.atttypid, -1), c.relkind OPERATOR(pg_catalog.=) 'v'::pg_catalog.\"char\" AND d.adbin IS NULL, \
    b.oid::pg_catalog.int8, pg_catalog.textin(pg_catalog.int4out(x.typmod)), m.typtype OPERATOR(pg_catalog.=) 'd'::pg_catalog.\"char\" FROM cols a \
    JOIN chain x ON x.attnum OPERATOR(pg_catalog.=) a.attnum \
    JOIN pg_catalog.pg_type b ON b.oid OPERATOR(pg_catalog.=) x.typ AND b.typtype OPERATOR(pg_catalog.<>) 'd'::pg_catalog.\"char\" \
    JOIN pg_catalog.pg_class c ON c.oid OPERATOR(pg_catalog.=) a.attrelid \
    JOIN pg_catalog.pg_type t ON t.oid OPERATOR(pg_catalog.=) a.atttypid \
    LEFT JOIN pg_catalog.pg_type m ON m.oid OPERATOR(pg_catalog.=) pg_catalog.to_regtype(pg_catalog.jsonb_in(pg_catalog.textout($2::pg_catalog.text)) OPERATOR(pg_catalog.->>) a.attname::pg_catalog.text)::pg_catalog.oid \
    LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid OPERATOR(pg_catalog.=) a.attrelid AND d.adnum OPERATOR(pg_catalog.=) a.attnum \
    ORDER BY a.attnum"
);

/// Every column of a SQLite table: its name and its schema.
pub const SQLITE_TABLE_QUERY: &str = "select name, type, \"notnull\", dflt_value, pk, hidden, (select count(*) from pragma_table_xinfo(?1, ?2) where pk > 0) from pragma_table_xinfo(?1, ?2)";

/// Every column of a MySQL table: its schema (the session's, when null) and its name. An ENUM or a
/// SET always has a character set, and the catalog gives NULL where it is `binary`, so the query
/// names that one. MySQL builds `is_nullable` and `extra` from strings of its own in
/// `utf8mb3_general_ci`, which a bare string can't be compared with where the connection's collation
/// is another of `utf8mb3`'s, so what they are compared with names its character set.
pub const MYSQL_TABLE_QUERY: &str = "select column_name, data_type, column_type, is_nullable = _utf8mb4'NO', \
    column_default is not null or extra like _utf8mb4'%auto_increment%', extra like _utf8mb4'%VIRTUAL GENERATED%' or extra like _utf8mb4'%STORED GENERATED%', \
    if(data_type in ('enum', 'set'), coalesce(character_set_name, 'binary'), character_set_name), if(data_type in ('enum', 'set'), coalesce(collation_name, 'binary'), collation_name) \
    from information_schema.columns where table_schema = coalesce(?, database()) and table_name = ? order by ordinal_position";

/// The same on MariaDB, where a JSON column is LONGTEXT with a `json_valid` CHECK MariaDB adds
/// itself: such a column reads as `json`, the type it was declared with.
pub const MARIADB_TABLE_QUERY: &str = "select column_name, if(is_json, 'json', data_type), if(is_json, 'json', column_type), not_null, has_default, generated \
    from (select c.column_name, c.data_type, c.column_type, c.ordinal_position, c.is_nullable = 'NO' as not_null, \
    c.column_default is not null or c.extra like '%auto_increment%' as has_default, c.extra like '%VIRTUAL GENERATED%' or c.extra like '%STORED GENERATED%' as generated, \
    c.data_type = 'longtext' and exists (select 1 from information_schema.check_constraints k where k.constraint_schema = c.table_schema \
    and k.table_name = c.table_name and lower(k.check_clause) = concat('json_valid(`', lower(c.column_name), '`)')) as is_json \
    from information_schema.columns c where c.table_schema = coalesce(?, database()) and c.table_name = ?) x order by ordinal_position";

/// A table name as written, its quotes taken off: `(schema, name)`.
fn split_name(written: &str) -> (Option<String>, String) {
    let parts: Vec<String> = written
        .split('.')
        .map(|p| {
            let p = p.trim();
            match p.chars().next() {
                Some(q @ ('"' | '`')) if p.len() >= 2 => p[1..p.len() - 1].replace(&format!("{q}{q}"), &q.to_string()),
                _ => p.to_string(),
            }
        })
        .collect();
    match parts.as_slice() {
        [schema, name] => (Some(schema.clone()), name.clone()),
        _ => (None, parts.last().cloned().unwrap_or_default()),
    }
}

/// The columns of the table `f` inserts into, or none for a parameter elsewhere or a table the
/// catalog does not answer for (the statement's own errors say what is wrong then).
fn table_columns<D: Describe>(f: &Found, sql: &str, dialect: Dialect, server: &Server, host: &Host<'_, D>) -> Lazy<Vec<TableColumn>> {
    let Some((start, end)) = f.table else { return Some(Vec::new()) };
    let written = &sql[start..end];
    let rows = match dialect {
        Dialect::Postgres => {
            let names = f.members.iter().filter(|m| m.omittable()).map(|m| (&m.name, &m.ty)).collect::<std::collections::BTreeMap<_, _>>();
            host.query(PG_TABLE_QUERY, vec![serde_json::json!(written), Value::String(serde_json::json!(names).to_string())], Scope::Statement)?
        }
        Dialect::Sqlite => {
            let (schema, name) = split_name(written);
            host.query(SQLITE_TABLE_QUERY, vec![serde_json::json!(name), serde_json::json!(schema.unwrap_or_else(|| "main".into()))], Scope::Statement)?
        }
        Dialect::Sqlserver => return Some(Vec::new()),
        Dialect::Clickhouse => return Some(Vec::new()),
        Dialect::Mysql => {
            let (schema, name) = split_name(written);
            host.query(if server.mariadb { MARIADB_TABLE_QUERY } else { MYSQL_TABLE_QUERY }, vec![schema.map_or(Value::Null, Value::String), serde_json::json!(name)], Scope::Statement)?
        }
    };
    let Ok(rows) = rows else { return Some(Vec::new()) };
    let text = |r: &[Value], k: usize| r.get(k).and_then(as_str).unwrap_or_default().to_string();
    let flag = |r: &[Value], k: usize| r.get(k).and_then(|v| as_bool(v).or_else(|| v.as_i64().map(|n| n != 0))).unwrap_or(false);
    Some(
        rows.iter()
            .map(|r| match dialect {
                Dialect::Postgres => {
                    let expr = r.get(7).and_then(as_str).map(|e| copy_of(e, &text(r, 8), dialect));
                    let default = if flag(r, 12) {
                        Some(Copied { default: expr.unwrap_or_else(|| "NULL".into()), base: Some(text(r, 2)) })
                    } else {
                        expr.map(|default| Copied { default, base: None })
                    };
                    let pg_type = r.get(10).and_then(as_u32).zip(r.get(11).and_then(as_str).and_then(|s| s.parse().ok()));
                    TableColumn { name: text(r, 0), base: text(r, 1), pg_type, written: text(r, 2), not_null: flag(r, 3), has_default: flag(r, 4), generated: flag(r, 5), always: flag(r, 6), default, inherited: flag(r, 9), collation: None }
                }
                Dialect::Clickhouse => unreachable!("ClickHouse's parameters carry their types, so its engine never runs this pass"),
                Dialect::Mysql => TableColumn { pg_type: None, name: text(r, 0), base: text(r, 1), written: text(r, 2), not_null: flag(r, 3), has_default: flag(r, 4), generated: flag(r, 5), always: false, default: None, inherited: false, collation: collation_of(r.get(6).and_then(as_str).map(str::to_string), r.get(7).and_then(as_str).map(str::to_string)) },
                Dialect::Sqlserver => unreachable!("SQL Server refuses rows(…) and row(…) before the pass reads them (analyze)"),
                Dialect::Sqlite => {
                    let declared = text(r, 1);
                    let pk = r.get(4).and_then(Value::as_i64).unwrap_or(0);
                    let hidden = r.get(5).and_then(Value::as_i64).unwrap_or(0);
                    let keys = r.get(6).and_then(Value::as_i64).unwrap_or(0);
                    // An INTEGER PRIMARY KEY is the rowid, which SQLite fills when it is left out.
                    let rowid = pk > 0 && keys == 1 && declared.eq_ignore_ascii_case("integer");
                    let default = match r.get(3) {
                        None | Some(Value::Null) => None,
                        Some(Value::String(e)) => Some(copy_of(e, "", dialect)),
                        Some(other) => Some(copy_of(&other.to_string(), "", dialect)),
                    };
                    let default = default.map(|default| Copied { default, base: None });
                    TableColumn { pg_type: None, name: text(r, 0), base: declared.clone(), written: declared, not_null: flag(r, 2), has_default: default.is_some() || rowid, generated: hidden == 2 || hidden == 3, always: false, default, inherited: false, collation: None }
                }
            })
            .collect(),
    )
}

/// A default from the catalog as the insert writes it, by the rules
/// wiki/structured-params/default-extraction.md measured. On Postgres it is cast to the column's
/// type (`cast`, without modifiers): `pg_get_expr` leaves out the coercion the column applies, and
/// a CASE whose ELSE has another type changes the caller's own value (`DEFAULT CURRENT_USER`, a
/// `name`, cut a 100-character text to 63) or is refused (`text DEFAULT 1`); a cast to the type
/// without its modifiers leaves the length or precision to the column, which refuses a default too
/// long for it as the database does. On SQLite it is the default's source text, in parentheses
/// (which `dflt_value` drops), and a default written as a bare identifier, which SQLite stores as
/// a string, is written as one: as text it would read as a column.
fn copy_of(expr: &str, cast: &str, dialect: Dialect) -> String {
    match dialect {
        Dialect::Postgres => format!("({expr})::{cast}"),
        Dialect::Sqlite | Dialect::Mysql | Dialect::Sqlserver | Dialect::Clickhouse => format!("({})", sqlite_identifier_default(expr).unwrap_or_else(|| expr.to_string())),
    }
}

/// A SQLite default written as one identifier, `member`, `"member"`, `[member]` or `` `member` ``,
/// as the string SQLite stores for it; `None` for any other default. `true` and `false` bare are
/// SQLite's truth values, and `null` and the `current_*` keywords are no identifiers.
fn sqlite_identifier_default(expr: &str) -> Option<String> {
    let e = expr.trim();
    let name = if let Some(inner) = e.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
        if inner.replace("\"\"", "").contains('"') {
            return None;
        }
        inner.replace("\"\"", "\"")
    } else if let Some(inner) = e.strip_prefix('`').and_then(|r| r.strip_suffix('`')) {
        if inner.replace("``", "").contains('`') {
            return None;
        }
        inner.replace("``", "`")
    } else if let Some(inner) = e.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
        if inner.contains(']') {
            return None;
        }
        inner.to_string()
    } else {
        let bare = e.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || !c.is_ascii()) && e.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$' || !c.is_ascii());
        if !bare || ["true", "false", "null", "current_time", "current_date", "current_timestamp"].iter().any(|k| e.eq_ignore_ascii_case(k)) {
            return None;
        }
        e.to_string()
    };
    Some(format!("'{}'", name.replace('\'', "''")))
}

/// Per member of an insert's column list on Postgres and SQLite, the default a row that leaves
/// its key out takes, copied from `columns`, the catalog's columns of the table, on the
/// databases where the catalog gives it with high fidelity. `None` where the catalog gave no column, so that the run time
/// writes the lists again per call, as on MySQL.
pub fn copies(f: &Found, columns: &[TableColumn], dialect: Dialect) -> Option<Vec<Option<Copied>>> {
    if dialect == Dialect::Mysql || !f.insert || f.json.is_some() || f.plain.is_some() || columns.is_empty() {
        return None;
    }
    Some(f.members.iter().map(|m| if m.omittable() { column_of(columns, &m.name, dialect).and_then(|c| c.default.clone()) } else { None }).collect())
}

/// Gives each ENUM and SET of an insert's column list the character set and collation of the column
/// it is stored in, from `columns`, the catalog's columns of the table.
fn stored_in(f: &mut Found, columns: &[TableColumn]) {
    for m in f.members.iter_mut().filter(|m| bare_labels(m)) {
        m.collation = column_of(columns, &m.name, Dialect::Mysql).and_then(|c| c.collation.clone());
    }
}

/// The column named `name`, as the dialect compares names.
fn column_of<'a>(columns: &'a [TableColumn], name: &str, dialect: Dialect) -> Option<&'a TableColumn> {
    columns.iter().find(|c| if dialect == Dialect::Postgres { c.name == name } else { c.name.eq_ignore_ascii_case(name) })
}

/// The column list against the table its insert writes: a key that may be null goes to a column
/// that may hold NULL, a key the caller may leave out to a column with a default, every column
/// that needs a value is in the list, and each member's type is its column's, so that the run
/// time's checks are the column's own (the descriptor is explicit and checked against the table).
fn check_table(f: &Found, sql: &str, members: &[crate::api::Member], columns: &[TableColumn], dialect: Dialect) -> Vec<Diagnostic> {
    let Some((ts, te)) = f.table else { return Vec::new() };
    if columns.is_empty() {
        return Vec::new();
    }
    let table = &sql[ts..te];
    let same = |a: &str, b: &str| if dialect == Dialect::Postgres { a == b } else { a.eq_ignore_ascii_case(b) };
    let mut out = Vec::new();
    let mut at = |span: (usize, usize), message: String| out.push(Diagnostic { message, start: span.0, length: span.1 - span.0, code: TABLE_CODE, server_code: None });
    for (m, member) in f.members.iter().zip(members) {
        let Some(c) = columns.iter().find(|c| same(&c.name, &m.name)) else { continue };
        if c.generated {
            at(m.name_span, format!("{table}.{} is a generated column, which an insert cannot set: leave it out of the column list.", c.name));
            continue;
        }
        if c.always {
            at(m.name_span, format!("{table}.{} is GENERATED ALWAYS AS IDENTITY, which an insert cannot set: leave it out of the column list, so the database numbers the rows.", c.name));
            continue;
        }
        if c.inherited && m.omittable() {
            at(
                m.name_span,
                format!("{table}.{} is a column of a view with no default of its own, so a row that leaves `{}` out would take the default of the view's table, which Reylo does not copy into the insert: give the view's column a default (ALTER VIEW {table} ALTER COLUMN {} SET DEFAULT …), or write the member without `?` and with `not null`.", c.name, m.name, c.name),
            );
        } else if !m.not_null && c.not_null {
            let fix = if c.has_default { format!("`{}? {} not null`, which lets a row leave the key out so that the default applies", m.name, m.ty) } else { format!("`{} {} not null`", m.name, m.ty) };
            at(m.span, format!("{table}.{} is not null, and `{}` lets a row give null or leave the key out: write {fix}.", c.name, m.name));
        } else if m.optional && !c.has_default {
            at(m.name_span, format!("`{}?` lets a row leave the key out, but {table}.{} has no default, so such a row would fail: drop the `?`, or give the column a default.", m.name, c.name));
        }
        if let Some(message) = type_differs(member, c, dialect) {
            at(m.type_span, format!("{table}.{} is {}, and the column list says {}: {message}", c.name, c.written, m.ty));
        }
    }
    for c in columns {
        if c.not_null && !c.has_default && !c.generated && !f.members.iter().any(|m| same(&c.name, &m.name)) {
            at(f.head, format!("{table}.{} is not null and has no default, and the column list leaves it out, so every insert would fail: add `{} <type> not null` to the list.", c.name, c.name));
        }
    }
    out
}

/// Each place where a MySQL upsert reads, by its rows' name, a member whose key a row may leave out for its
/// column's default. The insert is written again without the member, and the rows it reads have NULL there, so
/// `on duplicate key update role = n.role` would store that. VALUES(role) is what the insert would store.
fn read_left_out(f: &Found, sql: &str, columns: &[TableColumn], reads: &[UpdateRead]) -> Vec<Diagnostic> {
    let alias = alias_of(f, Dialect::Mysql);
    let rows = alias.trim_matches(['`', '"']).to_lowercase();
    let left_out = |column: &str| {
        let m = f.members.iter().find(|m| m.omittable() && m.name.to_lowercase() == column.to_lowercase())?;
        column_of(columns, &m.name, Dialect::Mysql)?.has_default.then_some(m)
    };
    let of_rows = reads.iter().filter(|r| f.insert && r.table.to_lowercase() == rows);
    of_rows
        .filter_map(|r| {
            let m = left_out(&r.column)?;
            Some(Diagnostic {
                message: format!("A row may leave the key `{}` out, and `{}` is NULL then, not the column's default. Write values({}), which is the value the insert would store.", m.name, &sql[r.start..r.end], quote(&m.name, Dialect::Mysql)),
                start: r.start,
                length: r.end - r.start,
                code: TABLE_CODE,
                server_code: None,
            })
        })
        .collect()
}

/// Why a member's type is not its column's, if it is not.
fn type_differs(m: &crate::api::Member, c: &TableColumn, dialect: Dialect) -> Option<String> {
    let advice = "a column list writes each column's own type, so that the checks the run time makes are the column's.";
    match dialect {
        Dialect::Postgres => (m.pg_type != c.pg_type).then(|| advice.to_string()),
        Dialect::Mysql => {
            if m.schema.is_some() {
                return (!c.base.eq_ignore_ascii_case("json")).then(|| "a `json(…)` member writes a JSON column.".to_string());
            }
            // The catalog writes a character past U+FFFF, as in an ENUM's label, as `?`.
            let written: String = mysql_type(&m.written).chars().map(|c| if c > '\u{ffff}' { '?' } else { c }).collect();
            (written != mysql_type(&c.written)).then(|| advice.to_string())
        }
        Dialect::Sqlserver => None,
        Dialect::Clickhouse => None,
        // SQLite keeps a value by the column's affinity; a JSON member is text to it.
        Dialect::Sqlite => (m.schema.is_none() && affinity(&m.written) != affinity(&c.written)).then(|| format!("their affinities differ ({} and {}), and {advice}", affinity(&m.written), affinity(&c.written))),
    }
}

/// The limits a writer has to enforce can be absent from the inferred type, as
/// for MySQL's VARBINARY after UNHEX. Ignore spelling and integer display widths.
pub(crate) fn same_modifiers(a: &crate::api::Member, b: &crate::api::Member, dialect: Dialect) -> bool {
    let limits = |written: &str| if dialect == Dialect::Mysql { modifiers(&mysql_type(written)) } else { modifiers(written) };
    if dialect == Dialect::Postgres {
        return a.pg_type == b.pg_type;
    }
    a.written == b.written || limits(&a.written) == limits(&b.written)
}

/// A type's modifiers, `(12,2)` of `numeric(12,2)`, spaces dropped.
fn modifiers(written: &str) -> String {
    match (written.find('('), written.find(')')) {
        (Some(s), Some(e)) if e > s => written[s + 1..e].chars().filter(|c| !c.is_whitespace()).collect(),
        _ => String::new(),
    }
}

/// Text or bytes of `ty` with the length `written` gives MySQL's type, as a column declared so has it: the
/// prepare says nothing of it.
fn of_length(ty: Type, written: &str) -> Type {
    let named = mysql_type(written);
    // `nvarchar(40)` and `national varchar(40)` are a `varchar(40)` in a character set of their own.
    let named = named.strip_prefix("national ").or_else(|| named.strip_prefix('n')).map_or_else(|| named.clone(), mysql_type);
    let length = named.split_once('(').and_then(|(base, rest)| Some((base, rest.split(')').next()?.trim().parse().ok()?)));
    let size = match length {
        Some(("char" | "varchar" | "varbinary", length)) => Size::at_most(length),
        Some(("binary", length)) => Size::exact(length),
        _ => return ty,
    };
    let kind = match ty.kind {
        Kind::String(text) => Kind::String(StringType { size: Some(size), ..text }),
        Kind::Bytes(bytes) => Kind::Bytes(BytesType { size: Some(size), ..bytes }),
        other => other,
    };
    Type { kind, ..ty }
}

/// A MySQL type in one spelling: `integer` is `int`, `boolean` is `tinyint(1)`, `numeric` is
/// `decimal(10,0)`, an integer's display width (but `tinyint(1)`'s) and a fraction of `(0)` go.
pub fn mysql_type(written: &str) -> String {
    let mut t: String = written.to_ascii_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
    t = t.replace(" (", "(").replace("( ", "(").replace(" )", ")").replace(", ", ",").replace(" ,", ",");
    for (from, to) in [("character varying", "varchar"), ("char varying", "varchar"), ("double precision", "double"), ("character", "char"), ("integer", "int"), ("numeric", "decimal"), ("fixed", "decimal"), ("geometrycollection", "geomcollection")] {
        if t.starts_with(from) {
            t = format!("{to}{}", &t[from.len()..]);
        }
    }
    if t == "bool" || t == "boolean" {
        return "tinyint(1)".into();
    }
    // Text of the binary character set is bytes: MySQL makes such a column of the binary type.
    if let Some(text) = [" character set binary", " charset binary", " byte"].iter().find_map(|set| t.strip_suffix(set)) {
        let bytes = [("varchar", "varbinary"), ("char", "binary"), ("tinytext", "tinyblob"), ("mediumtext", "mediumblob"), ("longtext", "longblob"), ("text", "blob")];
        if let Some((from, to)) = bytes.iter().find(|(from, _)| text == *from || text.strip_prefix(from).is_some_and(|rest| rest.starts_with('('))) {
            t = format!("{to}{}", &text[from.len()..]);
        }
    }
    if t.starts_with("dec") && !t.starts_with("decimal") {
        t = format!("decimal{}", &t[3..]);
    }
    if t == "decimal" || t.starts_with("decimal ") {
        t = t.replacen("decimal", "decimal(10,0)", 1);
    }
    if let Some(rest) = t.strip_prefix("decimal(") {
        if let Some((p, tail)) = rest.split_once(')') {
            if !p.contains(',') {
                t = format!("decimal({p},0){tail}");
            }
        }
    }
    // A precision of 0 is the default one.
    if let Some(tail) = t.strip_prefix("decimal(0,0)") {
        t = format!("decimal(10,0){tail}");
    }
    for int in ["tinyint", "smallint", "mediumint", "int", "bigint"] {
        if let Some(rest) = t.strip_prefix(&format!("{int}(")) {
            if let Some((width, tail)) = rest.split_once(')') {
                if !(int == "tinyint" && width == "1") {
                    t = format!("{int}{tail}");
                }
            }
        }
    }
    for time in ["datetime", "timestamp", "time"] {
        if t == format!("{time}(0)") {
            t = time.to_string();
        }
    }
    if t == "char" || t == "binary" {
        t.push_str("(1)");
    }
    if t == "bit" {
        t = "bit(1)".into();
    }
    if t == "real" {
        t = "double".into();
    }
    t
}

/// SQLite's affinity of a declared type, by its rules (https://sqlite.org/datatype3.html, 3.1).
pub(crate) fn affinity(declared: &str) -> &'static str {
    let t = declared.to_ascii_uppercase();
    if t.contains("INT") {
        "INTEGER"
    } else if t.contains("CHAR") || t.contains("CLOB") || t.contains("TEXT") {
        "TEXT"
    } else if t.contains("BLOB") || t.trim().is_empty() {
        "BLOB"
    } else if t.contains("REAL") || t.contains("FLOA") || t.contains("DOUB") {
        "REAL"
    } else {
        "NUMERIC"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn present_is_whether_the_pass_rewrites_the_statement() {
        for dialect in [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite] {
            assert!(present("select * from :r::rows(id int8)", dialect), "{dialect:?}");
            assert!(present("select :doc::jsonb('{\"type\": \"object\"}')", dialect), "{dialect:?}");
            assert!(present("select :q::nullable(text)", dialect), "{dialect:?}");
            assert!(!present("select :q", dialect), "{dialect:?}");
        }
        // A plain `::type` is Postgres's own cast, and the pass writes it on the others alone.
        assert!(!present("select :n::int", Dialect::Postgres));
        assert!(present("select :n::int", Dialect::Mysql));
        assert!(present("select :n::int", Dialect::Sqlite));
    }

    fn one(sql: &str, dialect: Dialect) -> Found {
        let mut found = find(sql, dialect, &Server::default()).expect("reads");
        assert_eq!(found.len(), 1, "{found:?}");
        found.remove(0)
    }

    fn err(sql: &str, dialect: Dialect) -> String {
        find(sql, dialect, &Server::default()).expect_err("refused").message
    }

    #[test]
    fn a_column_list_is_written_bare_and_never_as_a_string() {
        let sql = "insert into events :events::rows(id int8 not null, status? text not null, amount numeric(12, 2), tags text [], meta jsonb('{\"type\": \"object\"}')) returning id";
        let f = one(sql, Dialect::Postgres);
        assert!(f.insert && !f.one);
        let shape: Vec<_> = f.members.iter().map(|m| (m.name.as_str(), m.ty.as_str(), m.not_null, m.optional)).collect();
        assert_eq!(shape, vec![("id", "int8", true, false), ("status", "text", true, true), ("amount", "numeric(12,2)", false, false), ("tags", "text[]", false, false), ("meta", "jsonb", false, false)]);
        assert_eq!(f.members[4].schema, Some(serde_json::json!({"type": "object"})));
        assert_eq!(&sql[f.region.0..f.region.1], &sql[19..sql.len() - " returning id".len()]);
        assert_eq!(&sql[f.head.0..f.head.1], ":events::rows");
        assert!(err("insert into events :events::rows('id int8 not null')", Dialect::Postgres).contains("written bare in the parentheses"));
    }

    #[test]
    fn an_insert_of_members_alone_keeps_what_sqlite_wrote_before_into() {
        let alone = |sql: &str, dialect: Dialect| find(sql, dialect, &Server::default()).unwrap().iter().find_map(|f| stored_alone(f, sql, dialect, &Server::default()));
        assert_eq!(alone("with x as (select 1) INSERT  or Ignore INTO t as u :r::rows(a text, b json('{}'), c int)", Dialect::Sqlite).as_deref(), Some("INSERT  or Ignore INTO t (\"a\", \"c\") VALUES (:m0, :m2)"));
        assert_eq!(alone("replace into \"T\" :r::rows(a text)", Dialect::Sqlite).as_deref(), Some("replace into \"T\" (\"a\") VALUES (:m0)"));
        // A comment says nothing of what is written, and hides none of it.
        assert_eq!(alone("insert /* or ignore */ into t :r::rows(a text)", Dialect::Sqlite).as_deref(), Some("insert /* or ignore */ into t (\"a\") VALUES (:m0)"));
        assert_eq!(alone("insert or ignore -- skip a duplicate insert \ninto t :r::rows(a text)", Dialect::Sqlite).as_deref(), Some("insert or ignore -- skip a duplicate insert \ninto t (\"a\") VALUES (:m0)"));
        assert_eq!(alone("insert /* */ into s.t :r::rows(a text)", Dialect::Postgres).as_deref(), Some("INSERT INTO s.t (\"a\") VALUES (:m0)"));
        // MySQL's collations let text no list holds by, so there JSON alone is asked about.
        assert_eq!(alone("insert into t :r::rows(a text, b json)", Dialect::Mysql).as_deref(), Some("INSERT INTO t (`b`) VALUES (:m1)"));
        assert_eq!(alone("insert into t :r::rows(a text)", Dialect::Mysql), None);
        assert_eq!(alone("select * from :r::rows(a text) as r", Dialect::Postgres), None);
    }

    #[test]
    fn a_json_member_takes_a_schema_only_in_parentheses() {
        let f = one("select * from :r::row(docs jsonb[] not null, a JSON [], b jsonb array, c json('{}'))", Dialect::Postgres);
        let types: Vec<_> = f.members.iter().map(|m| (m.ty.as_str(), m.schema.is_some())).collect();
        assert_eq!(types, [("jsonb[]", false), ("JSON[]", false), ("jsonb array", false), ("json", true)]);
        assert!(err("select * from :r::rows(docs jsonb(x))", Dialect::Postgres).contains("takes one string"));
    }

    #[test]
    fn offsets_in_a_column_list_point_into_the_author_text() {
        let sql = "insert into t :p::rows(a int8 not null, b jsonb('{\"const\": \"it''s\"}'))";
        let f = one(sql, Dialect::Postgres);
        assert_eq!(&sql[f.members[0].name_span.0..f.members[0].name_span.1], "a");
        assert_eq!(&sql[f.members[1].type_span.0..f.members[1].type_span.1], "jsonb('{\"const\": \"it''s\"}')");
        assert_eq!(f.members[1].schema, Some(serde_json::json!({"const": "it's"})));
        let f = one("select :p::jsonb('{\"const\": \"it''s\"}')", Dialect::Postgres);
        assert_eq!(f.json.map(|c| c.schema), Some(serde_json::json!({"const": "it's"})));
        assert!(err("select :p::jsonb('{}' || '')", Dialect::Postgres).contains("only thing in the parentheses"));
        assert!(err("select :p::jsonb(x)", Dialect::Postgres).contains("takes one string"));
    }

    #[test]
    fn a_float_cast_keeps_the_precision_written() {
        // `float(n)` is single precision to 24 bits and double to 53, as Postgres reads it, in each
        // dialect's own spelling; a bare `float` is double precision, as on Postgres.
        let expanded = |sql: &str, dialect: Dialect| expand(sql, find(sql, dialect, &Server::default()).unwrap(), dialect, &Server::default()).sql;
        let sql = "select :a::float(24), :b::float(25), :c::float(53), :d::float, :e::real";
        assert_eq!(expanded(sql, Dialect::Mysql), "select CAST(:a AS FLOAT), CAST(:b AS DOUBLE), CAST(:c AS DOUBLE), CAST(:d AS DOUBLE), CAST(:e AS FLOAT)");
        assert_eq!(expanded(sql, Dialect::Sqlserver), "select CAST(:a AS real), CAST(:b AS float), CAST(:c AS float), CAST(:d AS float), CAST(:e AS real)");
        assert_eq!(expanded("select :a::FLOAT ( 24 ), :b::float(053)", Dialect::Sqlserver), "select CAST(:a AS real), CAST(:b AS float)");
        assert_eq!(expanded("select :a::nvarchar(max), :b::VARBINARY ( MAX )", Dialect::Sqlserver), "select CAST(:a AS nvarchar(max)), CAST(:b AS varbinary(max))");
        // SQLite has one floating-point type, REAL, of 53 bits.
        assert_eq!(expanded("select :a::float(24)", Dialect::Sqlite), "select CAST(:a AS REAL)");
        for dialect in [Dialect::Mysql, Dialect::Sqlserver, Dialect::Sqlite] {
            for written in ["float(0)", "float(54)", "float(24,2)", "float()", "float(2 5)"] {
                assert!(err(&format!("select :p::{written}"), dialect).contains("precision is 1 to 53 bits"), "{written}");
            }
        }
        // As a window frame's bound, where MySQL takes the bare placeholder, too.
        assert!(err("select sum(x) over (order by x rows :n::float(54) preceding) from t", Dialect::Mysql).contains("precision is 1 to 53 bits"));
    }

    #[test]
    fn a_cast_on_mysql_and_sqlite_is_the_dialects_own() {
        let my = |sql: &str| expand(sql, find(sql, Dialect::Mysql, &Server::default()).unwrap(), Dialect::Mysql, &Server::default()).sql;
        assert_eq!(
            my("select id from events where amount > :min::numeric(10, 2) and id = :id :: int8 order by id limit :n::int"),
            "select id from events where amount > CAST(:min AS DECIMAL(10,2)) and id = CAST(:id AS SIGNED) order by id limit :n"
        );
        assert_eq!(my("select 1 from t limit :a::int, :b::int"), "select 1 from t limit :a, :b");
        assert_eq!(my("select 1 from t limit 5 offset :o::bigint"), "select 1 from t limit 5 offset :o");
        // A comment beside the placeholder is no part of where it stands.
        assert_eq!(my("select 1 from t limit /* page */ :n::int"), "select 1 from t limit /* page */ :n");
        assert_eq!(my("select 1 limit /* page */5, :n::int"), "select 1 limit /* page */5, :n");
        assert_eq!(my("select 1 from t limit 5 -- size\n offset :o::int"), "select 1 from t limit 5 -- size\n offset :o");
        assert_eq!(my("select lag(x, /* back */ :n::int) over (order by x), ntile( /* n */ :k::int) over (order by x) from t"), "select lag(x, /* back */ :n) over (order by x), ntile( /* n */ :k) over (order by x) from t");
        assert_eq!(my("select sum(x) over (order by x rows :n::int /* x */ preceding) from t"), "select sum(x) over (order by x rows :n /* x */ preceding) from t");
        assert_eq!(my("select :a::text, :b::varchar(20), :c::datetime, :d::double precision, :e::json, :f::int unsigned, ?::date, :u::uuid"), "select :a, :b, CAST(:c AS DATETIME(6)), CAST(:d AS DOUBLE), CAST(:e AS JSON), CAST(CAST(:f AS DECIMAL(20,0)) AS UNSIGNED), CAST(? AS DATE), :u");
        // A text cast is the bare placeholder, which takes the collation of the column it meets,
        // where a CAST to CHAR would take the connection's and fail the comparison; the
        // parameter keeps its cast, which the run time checks.
        let sql = "select name from users where name like concat(:prefix::text, '%') and code = :c::char(3) and nick = ? :: character varying and id = :u::uuid";
        assert_eq!(my(sql), "select name from users where name like concat(:prefix, '%') and code = :c and nick = ? and id = :u");
        let casts: Vec<_> = find(sql, Dialect::Mysql, &Server::default()).unwrap().into_iter().map(|f| f.plain.map(|c| (c.written, c.around))).collect();
        assert_eq!(casts, [Some(("text".to_string(), None)), Some(("char(3)".to_string(), None)), Some(("character varying".to_string(), None)), Some(("uuid".to_string(), None))]);
        assert!(err("select :p::bool", Dialect::Mysql).contains("no boolean type"));
        assert!(err("select :p::timestamptz", Dialect::Mysql).contains("drops the zone"));
        assert!(err("select :p::nvarchar(max)", Dialect::Mysql).contains("write `::text`") && err("select :p::varbinary(max)", Dialect::Sqlite).contains("write `::blob`"));
        assert!(err("select :p::interval", Dialect::Mysql).contains("has no type for `::interval`"));
        assert!(err("select :p::int[]", Dialect::Mysql).contains("no arrays"));
        assert!(err("select 1 from t limit :n::text", Dialect::Mysql).contains("take an integer"));
        assert_eq!(my("select 1 from t where a = ?::int or b = ? :: smallint"), "select 1 from t where a = CAST(? AS SIGNED) or b = CAST(? AS SIGNED)");
        let lite = |sql: &str| expand(sql, find(sql, Dialect::Sqlite, &Server::default()).unwrap(), Dialect::Sqlite, &Server::default()).sql;
        assert_eq!(lite("select * from t where n > :n::int8 limit :k::int"), "select * from t where n > CAST(:n AS INTEGER) limit CAST(:k AS INTEGER)");
        assert_eq!(lite("select json_extract(:doc::json, '$.a'), :s::varchar(3), :f::double precision, :m::decimal(10, 2), :b::blob"), "select json_extract(json(:doc), '$.a'), CAST(:s AS TEXT), CAST(:f AS REAL), CAST(:m AS NUMERIC), CAST(:b AS BLOB)");
        // SQLite's CAST to `date` would read '2026-10-12' as 2026; it keeps a date as text.
        assert_eq!(lite("select * from t where born > :d::date and at < :t::timestamptz"), "select * from t where born > CAST(:d AS TEXT) and at < CAST(:t AS TEXT)");
        assert!(err("select :p::boolean", Dialect::Sqlite).contains("no boolean type"));
        assert!(err("select :p::money", Dialect::Sqlite).contains("no type `money`"));
        assert!(err("select ?1::text[]", Dialect::Sqlite).contains("no arrays"));
        // Postgres reads `::` itself.
        assert!(find("select :p::int8 limit :n::int", Dialect::Postgres, &Server::default()).unwrap().is_empty());
        // A `::` inside a string or after something other than a parameter is no cast of one.
        assert!(find("select ':p::int', col from t", Dialect::Mysql, &Server::default()).unwrap().is_empty());
    }

    #[test]
    fn a_member_whose_name_holds_a_backslash_or_a_double_quote_is_refused_at_its_name_where_a_json_path_reads_it() {
        for sql in [r"select * from :p::rows(`a\b` text) as r", r"insert into t :p::rows(id int, `a\` text)", r"insert into t :p::row(`\\` text)", r#"select * from t join :q::rows(id int, `a"."b` text) as r"#, r#"select * from :p::rows("a\b" text) as r"#, r#"insert into t :p::rows(id int, `a"b` text)"#] {
            let e = find(sql, Dialect::Mysql, &Server::default()).expect_err(sql);
            assert!(e.message.contains("Rename the member"), "{sql}: {}", e.message);
            let at = &sql[e.start..e.end];
            assert!(at.len() > 2 && at.contains(['\\', '"']) && !at.contains(' '), "{sql}: {at}");
        }
        // Every other name is taken, and a backslash or a quote elsewhere in the list is no name's.
        for sql in ["select * from :p::rows(`it's` text) as r", "select * from :p::rows(`a.b` text) as r", "select * from :p::rows(`a b` text) as r", r#"select * from :p::rows(doc json('{"pattern": "\\d"}')) as r"#] {
            assert!(find(sql, Dialect::Mysql, &Server::default()).is_ok(), "{sql}");
        }
        // SQLite's paths are refused the same; Postgres's column names take both.
        for sql in [r#"select * from :p::rows("a""b" text) as r"#, r#"insert into t :p::rows("a\b" text)"#] {
            assert!(find(sql, Dialect::Sqlite, &Server::default()).expect_err(sql).message.contains("SQLite"), "{sql}");
        }
        assert!(find(r#"select * from :p::rows("a\b" text, "a""b" text) as r"#, Dialect::Postgres, &Server::default()).is_ok());
        // Postgres takes a name of 63 bytes, and refuses a longer one, as it would cut it.
        let named = |name: &str| format!("select * from :p::rows(\"{name}\" text) as r");
        assert!(find(&named(&"k".repeat(63)), Dialect::Postgres, &Server::default()).is_ok());
        for name in ["k".repeat(64), "é".repeat(32)] {
            let sql = named(&name);
            let e = find(&sql, Dialect::Postgres, &Server::default()).expect_err(&sql);
            assert!(e.message.contains("cuts a name to 63") && sql[e.start..e.end].contains(&name), "{}", e.message);
        }
    }

    #[test]
    fn a_cast_to_nullable_is_written_as_the_cast_inside() {
        let expanded = |sql: &str, dialect: Dialect| expand(sql, find(sql, dialect, &Server::default()).unwrap(), dialect, &Server::default()).sql;
        let marked = |sql: &str, dialect: Dialect| find(sql, dialect, &Server::default()).unwrap().into_iter().filter(|f| f.nullable).map(|f| f.name).collect::<Vec<_>>();
        // Postgres keeps the type as written: a schema's, a quoted name, two words, a modifier.
        let sql = "select :a::nullable(text), :b::Nullable( timestamp with time zone ), :c::nullable(public.\"Mood\"), :d::nullable(int[]), :e::nullable(numeric(10, 2)), :f::int";
        assert_eq!(expanded(sql, Dialect::Postgres), "select :a::text, :b::timestamp with time zone, :c::public.\"Mood\", :d::int[], :e::numeric(10, 2), :f::int");
        assert_eq!(marked(sql, Dialect::Postgres), ["a", "b", "c", "d", "e"]);
        // MySQL and SQLite write the type inside as they write `::type`, by where it stands too.
        assert_eq!(expanded("select :n::nullable(int), :s::nullable(text) from t limit :k::nullable(int)", Dialect::Mysql), "select CAST(:n AS SIGNED), :s from t limit :k");
        assert_eq!(expanded("select :n::nullable(int8), :d::nullable(date)", Dialect::Sqlite), "select CAST(:n AS INTEGER), CAST(:d AS TEXT)");
        // A typed JSON parameter inside, with its schema.
        let f = one("select :doc::nullable(jsonb('{\"type\": \"object\"}'))", Dialect::Postgres);
        assert!(f.nullable);
        assert_eq!(f.json.map(|c| c.schema), Some(serde_json::json!({"type": "object"})));
        assert_eq!(expanded("select :doc::nullable(json('{\"type\": \"object\"}'))", Dialect::Mysql), "select cast(:doc as json)");
        // What it does not take.
        assert!(err("select :p::nullable()", Dialect::Postgres).contains("takes the parameter's type"));
        assert!(err("select :p::nullable('text')", Dialect::Postgres).contains("not a string"));
        assert!(err("select :p::nullable(nullable(text))", Dialect::Postgres).contains("once"));
        assert!(err("select * from :p::nullable(rows(id int8))", Dialect::Postgres).contains("never null"));
        assert!(err("select :p::nullable(int int)", Dialect::Mysql).contains("one type alone"));
        // On Postgres, the text is written after `::` as it stands, so it is one type: a name, its
        // modifiers, array bounds and the words of Postgres's own types of several words.
        for written in ["int", "public.mood", "\"My Type\"", "varchar(255)", "numeric(10, 2)", "int[]", "int[3]", "int array", "timestamp with time zone", "timestamp(3) without time zone", "double precision", "character varying(10)", "interval day to second", "bit varying", "public.\"Mood\"[]", "pg_catalog.int4"] {
            let sql = format!("select :p::nullable({written})");
            assert_eq!(expanded(&sql, Dialect::Postgres), format!("select :p::{written}"), "{written}");
        }
        for written in ["int, 2", "int or true", "int and x", "text collate \"C\"", "timestamp at time zone 'utc'", "int + 1", "int[a]", "int.", ".int", "int int", "(int)"] {
            let sql = format!("select :p::nullable({written})");
            assert!(err(&sql, Dialect::Postgres).contains("one type alone"), "{written}");
        }
        assert!(err("select :p::nullable(bool)", Dialect::Mysql).contains("no boolean type"));
    }

    #[test]
    fn position_is_insert_only_right_after_into_a_table() {
        assert!(one("INSERT INTO public.events :e::rows(id int8)", Dialect::Postgres).insert);
        assert!(one("insert into \"Events\" :e::rows(id int8)", Dialect::Postgres).insert);
        assert!(one("insert ignore into `db`.`events` :e::rows(id bigint)", Dialect::Mysql).insert);
        assert!(one("insert or replace into events :e::rows(id integer)", Dialect::Sqlite).insert);
        let f = one("select e.id from :e::rows(id int8) as e where e.id > 1", Dialect::Postgres);
        assert!(!f.insert);
        assert_eq!(f.alias.as_deref(), Some("e"));
        let f = one("select * from :e::rows(id int8) where id > 1", Dialect::Postgres);
        assert_eq!(f.alias, None);
        let f = one("select * from :e::rows(id int8) x join t on t.id = x.id", Dialect::Postgres);
        assert_eq!(f.alias.as_deref(), Some("x"));
    }

    #[test]
    fn a_question_mark_in_a_bare_list_is_not_a_placeholder() {
        for dialect in [Dialect::Mysql, Dialect::Sqlite] {
            let f = one("insert into accounts :accounts::rows(name text not null, role? text not null)", dialect);
            assert_eq!(f.members.len(), 2);
            assert!(f.members[1].optional);
        }
    }

    #[test]
    fn what_a_column_list_refuses() {
        let pg = Dialect::Postgres;
        assert!(err("insert into t :p::rows(a text not null default 'x')", pg).contains("never restates a default"));
        assert!(err("insert into t :p::rows(a int8 primary key)", pg).contains("belongs to the table"));
        assert!(err("insert into t :p::rows(a? text)", pg).contains("may be left out already"));
        assert!(err("insert into t :p::rows(a text, a int8)", pg).contains("twice"));
        for (name, dialect) in [("`reylo.0`", Dialect::Mysql), ("`REYLO.n`", Dialect::Mysql), ("\"reylo.e\"", pg), ("\"reylo.v\"", Dialect::Sqlite)] {
            assert!(err(&format!("select * from :p::rows({name} int) as p"), dialect).contains("is the expansion's own"), "{name}");
        }
        assert!(err("insert into t :p::rows()", pg).contains("empty"));
        assert!(err("insert into t :p::rows(a)", pg).contains("has no type"));
        assert!(err("insert into t :p::rows(a jsonb('{'))", pg).contains("is not JSON"));
        assert!(err("insert into t :p::row(a text, posts rows(title text))", pg).contains("nested"));
        assert!(err("select * from :p::rows(a? text not null)", pg).contains("only where the rows are inserted"));
        assert!(err("insert into t $1::rows(a text)", pg).contains("named"));
    }

    #[test]
    fn postgres_lowers_by_position_in_the_arrays_order() {
        let sql = "insert into events :events::rows(id int8 not null, status? text not null) on conflict (id) do nothing returning id";
        let found = find(sql, Dialect::Postgres, &Server::default()).unwrap();
        let e = expand(sql, found, Dialect::Postgres, &Server::default());
        assert_eq!(
            e.sql,
            "insert into events (\"id\", \"status\") SELECT CASE WHEN ROW(\"events\".\"id\") IS NOT NULL THEN \"events\".\"id\" WHEN pg_catalog.concat('null for a not null member of :events')::boolean THEN NULL END, CASE WHEN ROW(\"events\".\"status\") IS NOT NULL THEN \"events\".\"status\" WHEN pg_catalog.concat('null for a not null member of :events')::boolean THEN NULL END FROM ROWS FROM (json_to_recordset(:events::json) AS (\"id\" int8, \"status\" text)) WITH ORDINALITY AS \"events\"(\"id\", \"status\", \"reylo.n\") ORDER BY \"events\".\"reylo.n\" on conflict (id) do nothing returning id"
        );
        let sql = "select e.id from :events::rows(id int8 not null, note text) e";
        let e = expand(sql, find(sql, Dialect::Postgres, &Server::default()).unwrap(), Dialect::Postgres, &Server::default());
        assert_eq!(e.sql, "select e.id from (SELECT \"reylo.r\".\"id\", \"reylo.r\".\"note\" FROM json_to_recordset(:events::json) AS \"reylo.r\"(\"id\" int8, \"note\" text) WHERE CASE WHEN ROW(\"reylo.r\".\"id\") IS NOT NULL THEN TRUE WHEN pg_catalog.concat('null for a not null member of :events')::boolean THEN NULL END) AS e");
        let sql = "select e.docs from :events::rows(docs jsonb[], raws json[]) e";
        let e = expand(sql, find(sql, Dialect::Postgres, &Server::default()).unwrap(), Dialect::Postgres, &Server::default());
        assert_eq!(e.sql, "select e.docs from json_to_recordset(:events::json) AS e(\"docs\" jsonb[], \"raws\" json[])");
        let sql = "select * from :events::rows(note text)";
        let e = expand(sql, find(sql, Dialect::Postgres, &Server::default()).unwrap(), Dialect::Postgres, &Server::default());
        assert_eq!(e.sql, "select * from json_to_recordset(:events::json) AS \"events\"(\"note\" text)");
        let sql = "insert into users :user::row(email text not null)";
        let e = expand(sql, find(sql, Dialect::Postgres, &Server::default()).unwrap(), Dialect::Postgres, &Server::default());
        assert_eq!(e.sql, "insert into users (\"email\") SELECT CASE WHEN ROW(\"user\".\"email\") IS NOT NULL THEN \"user\".\"email\" WHEN pg_catalog.concat('null for a not null member of :user')::boolean THEN NULL END FROM json_to_record(:user::json) AS \"user\"(\"email\" text)");
    }

    #[test]
    fn a_read_takes_a_mysql_bit_member_at_its_width_and_in_whole_bytes() {
        let f = one("select * from :p::rows(a bit, b BIT (8), c bit(64), d bigint, e varbinary(8)) as p", Dialect::Mysql);
        let widths: Vec<Option<u64>> = f.members.iter().map(|m| bit_width(m, Dialect::Mysql)).collect();
        assert_eq!(widths, [Some(1), Some(8), Some(64), None, None]);
        assert_eq!(bit_width(&one("insert into t :p::rows(a bit(8))", Dialect::Sqlite).members[0], Dialect::Sqlite), None);
        // A read takes a BIT member at its own width, which refuses a value past it, and compares
        // it in whole bytes; an insert takes it as written.
        let sql = "select t.id from t join :p::rows(a bit, b bit(8)) as p on p.a = t.a";
        assert_eq!(
            expand(sql, find(sql, Dialect::Mysql, &Server::default()).unwrap(), Dialect::Mysql, &Server::default()).sql,
            "select t.id from t join (SELECT `reylo.j`.`reylo.0` AS `a`, `reylo.j`.`b` AS `b` FROM JSON_TABLE(:p, '$[*]' COLUMNS (`a` bit PATH '$.\"a\"' ERROR ON ERROR, `reylo.0` bit(8) PATH '$.\"a\"' ERROR ON ERROR, `b` bit(8) PATH '$.\"b\"' ERROR ON ERROR)) AS `reylo.j`) AS p on p.a = t.a"
        );
        let sql = "select t.id from t join :p::rows(c bit(63)) as p on p.c = t.c";
        assert!(expand(sql, find(sql, Dialect::Mysql, &Server::default()).unwrap(), Dialect::Mysql, &Server::default()).sql.contains("`c` bit(63) PATH '$.\"c\"' ERROR ON ERROR, `reylo.0` bit(64) PATH"));
        let sql = "insert into t :p::rows(a bit, c bit(63))";
        let insert = expand(sql, find(sql, Dialect::Mysql, &Server::default()).unwrap(), Dialect::Mysql, &Server::default()).sql;
        assert!(insert.contains("(SELECT `reylo.j`.`reylo.n`, `reylo.j`.`reylo.0` AS `a`, `reylo.j`.`reylo.1` AS `c` FROM"), "{insert}");
        assert!(insert.contains("`a` bit PATH '$.\"a\"' ERROR ON ERROR, `reylo.0` bit(8) PATH") && insert.contains("`c` bit(63) PATH '$.\"c\"' ERROR ON ERROR, `reylo.1` bit(64) PATH"), "{insert}");
    }

    #[test]
    fn sqlite_and_mysql_lower_with_their_readers() {
        let sql = "insert into events :events::rows(id integer not null, meta json('{}'))";
        let e = expand(sql, find(sql, Dialect::Sqlite, &Server::default()).unwrap(), Dialect::Sqlite, &Server::default());
        assert_eq!(
            e.sql,
            "insert into events (\"id\", \"meta\") SELECT coalesce(\"reylo.e\".value ->> '$.\"id\"', json('null for a not null member')), nullif(\"reylo.e\".value -> '$.\"meta\"', 'null') FROM json_each(:events) AS \"reylo.e\" WHERE true ORDER BY \"reylo.e\".key"
        );
        let sql = "insert into events :events::rows(id bigint not null, ts datetime(6))";
        let e = expand(sql, find(sql, Dialect::Mysql, &Server::default()).unwrap(), Dialect::Mysql, &Server::default());
        assert_eq!(
            e.sql,
            "insert into events (`id`, `ts`) SELECT `events`.`id`, `events`.`ts` FROM (SELECT `reylo.j`.`reylo.n`, `reylo.j`.`id` AS `id`, `reylo.j`.`ts` AS `ts` FROM JSON_TABLE(:events, '$[*]' COLUMNS (`reylo.n` FOR ORDINALITY, `id` bigint PATH '$.\"id\"' ERROR ON ERROR, `ts` datetime(6) PATH '$.\"ts\"' ERROR ON ERROR)) AS `reylo.j` WHERE CASE WHEN `reylo.j`.`id` IS NOT NULL THEN 1 WHEN EXP(1000 + `reylo.j`.`reylo.n`) THEN NULL END) AS `events` ORDER BY `events`.`reylo.n`"
        );
        let sql = "select * from :p::rows(n integer) as x";
        let e = expand(sql, find(sql, Dialect::Sqlite, &Server::default()).unwrap(), Dialect::Sqlite, &Server::default());
        assert_eq!(e.sql, "select * from (SELECT CAST(\"reylo.e\".value ->> '$.\"n\"' AS integer) AS \"n\" FROM json_each(:p) AS \"reylo.e\") AS x");
    }

    #[test]
    fn a_sqlite_member_that_is_a_date_or_a_uuid_is_read_as_text() {
        // SQLite's CAST to a date or a UUID keeps the number its text begins with; any other type is
        // written as the author wrote it, for SQLite to refuse what it does not read.
        for (ty, cast) in [("date", "TEXT"), ("timestamp(3)", "TEXT"), ("timestamp(3) with time zone", "TEXT"), ("UUID", "TEXT"), ("dec(10, 2)", "dec(10,2)"), ("bigint", "bigint"), ("numeric(10, 2)[]", "numeric(10,2)[]"), ("boolean", "boolean")] {
            let sql = format!("select * from :p::rows(v {ty}) as x");
            let e = expand(&sql, find(&sql, Dialect::Sqlite, &Server::default()).unwrap(), Dialect::Sqlite, &Server::default());
            assert_eq!(e.sql, format!("select * from (SELECT CAST(\"reylo.e\".value ->> '$.\"v\"' AS {cast}) AS \"v\" FROM json_each(:p) AS \"reylo.e\") AS x"), "{ty}");
        }
        let refused = |sql: &str| find(sql, Dialect::Sqlite, &Server::default()).map(|_| ()).map_err(|e| e.message);
        for ty in ["string", "money", "timestamp(3)[]", "timestamp()", "enum('a', 'b')", "\"a)\"(2)"] {
            assert!(refused(&format!("select * from :p::rows(v {ty}) as x")).unwrap_err().contains("write `integer`, `real`, `numeric`, `text` or `blob`"), "{ty}");
        }
        assert!(refused("select * from :p::rows(v json) as x").unwrap_err().contains("write `json('{}')` for any JSON, or `text`"));
        // An insert casts none, so a member is typed by the column of its type, as its probe reads it.
        assert_eq!(refused("insert into t :p::rows(v string)"), Ok(()));
        assert!(probe(&one("insert into t :p::rows(at date)", Dialect::Sqlite), Dialect::Sqlite, "?", &Server::default()).0.contains("AS date)"));
    }

    fn mysql_8() -> Server {
        Server::of(&[vec![serde_json::json!("8.4.11"), serde_json::json!("utf8mb4"), serde_json::json!("utf8mb4_0900_ai_ci")]])
    }

    fn mariadb() -> Server {
        Server::of(&[vec![serde_json::json!("11.8.9-MariaDB"), serde_json::json!("utf8mb4"), serde_json::json!("utf8mb4_general_ci")]])
    }

    #[test]
    fn the_server_is_read_from_its_version_and_the_databases_collation() {
        assert_eq!(mysql_8(), Server { mariadb: false, collation: Some(("utf8mb4".into(), "utf8mb4_0900_ai_ci".into())) });
        assert!(mariadb().mariadb);
        // A name that is not a plain collation name is never written into the statement.
        assert_eq!(Server::of(&[vec![serde_json::json!("8.4.11"), serde_json::json!("utf8mb4"), serde_json::json!("x) or (1")]]).collation, None);
        assert_eq!(Server::of(&[]), Server::default());
    }

    #[test]
    fn a_mysql_rows_table_is_a_derived_table_whose_text_has_the_databases_collation() {
        let sql = "select t.id from t join :p::rows(id bigint not null, x varchar(32) not null, data varbinary(8)) r on r.x = t.x for update";
        let my = |server: &Server| expand(sql, find(sql, Dialect::Mysql, server).unwrap(), Dialect::Mysql, server).sql;
        assert_eq!(
            my(&mysql_8()),
            "select t.id from t join (SELECT `reylo.j`.`id` AS `id`, `reylo.j`.`x` COLLATE utf8mb4_0900_ai_ci AS `x`, UNHEX(`reylo.j`.`data`) AS `data` FROM JSON_TABLE(:p, '$[*]' COLUMNS (`reylo.n` FOR ORDINALITY, `id` bigint PATH '$.\"id\"' ERROR ON ERROR, `x` varchar(32) CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci PATH '$.\"x\"' ERROR ON ERROR, `data` longtext PATH '$.\"data\"' ERROR ON ERROR)) AS `reylo.j` WHERE CASE WHEN `reylo.j`.`id` IS NOT NULL AND `reylo.j`.`x` COLLATE utf8mb4_0900_ai_ci IS NOT NULL THEN 1 WHEN EXP(1000 + `reylo.j`.`reylo.n`) THEN NULL END) AS r on r.x = t.x for update"
        );
        // In a database of another character set, the member is declared in it, so that a character it lacks is an error, and compares in its collation.
        let latin1 = Server::of(&[vec![serde_json::json!("8.4.11"), serde_json::json!("latin1"), serde_json::json!("latin1_swedish_ci")]]);
        assert!(my(&latin1).contains("`reylo.j`.`x` COLLATE latin1_swedish_ci AS `x`") && my(&latin1).contains("`x` varchar(32) CHARACTER SET latin1 COLLATE latin1_swedish_ci PATH"), "{}", my(&latin1));
        // A member whose type names its character set, or `binary` for its binary collation, is read as written.
        let sql = "select r.y from :p::rows(y varchar(8) character set utf8mb4, z enum('a (b)', 'c d'), w char(2) binary) r";
        let written = expand(sql, find(sql, Dialect::Mysql, &latin1).unwrap(), Dialect::Mysql, &latin1).sql;
        assert!(written.contains("`reylo.j`.`y` AS `y`") && written.contains("`y` varchar(8) character set utf8mb4 PATH"), "{written}");
        assert!(written.contains("`reylo.j`.`z` COLLATE latin1_swedish_ci AS `z`") && written.contains("CHARACTER SET latin1 COLLATE latin1_swedish_ci PATH '$.\"z\"'"), "{written}");
        assert!(written.contains("`reylo.j`.`w` AS `w`"), "{written}");
        // `char varying` is `varchar`, so a read of one names the database's collation too.
        let sql = "select r.a from :p::rows(a char varying(40) not null) r";
        let read = expand(sql, find(sql, Dialect::Mysql, &mysql_8()).unwrap(), Dialect::Mysql, &mysql_8()).sql;
        assert!(read.contains("`a` char varying(40) CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci PATH") && read.contains("`reylo.j`.`a` COLLATE utf8mb4_0900_ai_ci AS `a`"), "{read}");
        // An insert's members take the target columns' character sets when stored, so they are declared as written.
        let sql = "insert into t :p::rows(x varchar(32) not null)";
        assert!(!expand(sql, find(sql, Dialect::Mysql, &latin1).unwrap(), Dialect::Mysql, &latin1).sql.contains("CHARACTER SET"));
        // An insert selects its text members in the collation, named on the value rather than the
        // JSON_TABLE's column: not a label list, and not a type that names its character set.
        let members = "(a varchar(40) not null, b char varying(9), c text, d enum('x','y'), e set('x'), f varchar(9) character set latin1, g int)";
        let of = |sql: &str, server: &Server| expand(sql, find(sql, Dialect::Mysql, server).unwrap(), Dialect::Mysql, server).sql;
        for insert in [of(&format!("insert into t :p::row{members}"), &mysql_8()), of(&format!("insert into t :p::rows{members}"), &mysql_8())] {
            for column in ["`reylo.j`.`a` COLLATE utf8mb4_0900_ai_ci AS `a`", "`reylo.j`.`b` COLLATE utf8mb4_0900_ai_ci AS `b`", "`reylo.j`.`c` COLLATE utf8mb4_0900_ai_ci AS `c`", "`reylo.j`.`d` AS `d`", "`reylo.j`.`e` AS `e`", "`reylo.j`.`f` AS `f`", "`reylo.j`.`g` AS `g`", "`a` varchar(40) CHARACTER SET utf8mb4 PATH", "`d` enum('x','y') PATH", "`f` varchar(9) character set latin1 PATH"] {
                assert!(insert.contains(column), "{column} in {insert}");
            }
        }
        for server in [&latin1, &mariadb(), &Server::default()] {
            assert!(!of(&format!("insert into t :p::row{members}"), server).contains("COLLATE"));
        }
        // Without the collation (a server that did not say), the column as it is.
        assert!(my(&Server::default()).contains("(SELECT `reylo.j`.`id` AS `id`, `reylo.j`.`x` AS `x`, "));
        // MariaDB compares its JSON_TABLE's text with any column already, and reads a JSON null as SQL NULL.
        let sql = "select r.meta from :p::rows(x text, meta json('{}')) r";
        assert_eq!(
            expand(sql, find(sql, Dialect::Mysql, &mariadb()).unwrap(), Dialect::Mysql, &mariadb()).sql,
            "select r.meta from (SELECT `reylo.j`.`x` AS `x`, NULLIF(`reylo.j`.`meta`, 'null') AS `meta` FROM JSON_TABLE(:p, '$[*]' COLUMNS (`x` text PATH '$.\"x\"' ERROR ON ERROR, `meta` json PATH '$.\"meta\"' ERROR ON ERROR)) AS `reylo.j`) AS r"
        );
        // The table is named by the parameter when no alias is written, and LATERAL takes it.
        let sql = "select t.id from t cross join lateral :p::rows(id bigint) where p.id = t.id";
        assert!(expand(sql, find(sql, Dialect::Mysql, &mysql_8()).unwrap(), Dialect::Mysql, &mysql_8()).sql.starts_with("select t.id from t cross join lateral (SELECT `reylo.j`.`id` AS `id` FROM JSON_TABLE(:p, '$[*]' COLUMNS (`id` bigint PATH '$.\"id\"' ERROR ON ERROR)) AS `reylo.j`) AS `p` where"));
    }

    #[test]
    fn a_mariadb_rows_guard_reads_json_null_as_sql_null_with_or_without_a_schema() {
        let sql = "select r.id from :p::rows(id int, a JSON not null, b json('{}') not null) r";
        let server = &mariadb();
        let expanded = expand(sql, find(sql, Dialect::Mysql, server).unwrap(), Dialect::Mysql, server);
        assert!(expanded.sql.contains("WHEN NULLIF(`reylo.j`.`a`, 'null') IS NOT NULL AND NULLIF(`reylo.j`.`b`, 'null') IS NOT NULL THEN 1"));
    }

    #[test]
    fn a_mysql_upsert_reads_no_member_that_a_row_may_leave_out() {
        let column = |name: &str, has_default: bool| TableColumn { pg_type: None, name: name.into(), base: "varchar".into(), written: "varchar(9)".into(), not_null: false, has_default, generated: false, always: false, default: None, inherited: false, collation: None };
        let columns = [column("id", false), column("role", true), column("Bio", true), column("note", false), column("état", true)];
        let read = |sql: &str, reads: &[&str]| {
            let at = |read: &&str| {
                let (table, column) = read.split_once('.').unwrap();
                let start = sql.rfind(read).unwrap();
                UpdateRead { table: table.into(), column: column.into(), start, end: start + read.len() }
            };
            read_left_out(&one(sql, Dialect::Mysql), sql, &columns, &reads.iter().map(at).collect::<Vec<_>>()).iter().map(|d| sql[d.start..d.start + d.length].to_string()).collect::<Vec<_>>()
        };
        let list = "::rows(id int not null, role? varchar(9) not null, bio varchar(9), note varchar(9), état varchar(9))";
        let sql = format!("insert into t :p{list} on duplicate key update role = p.role, bio = P.bio, état = p.ÉTAT, note = p.note, id = p.id");
        assert_eq!(read(&sql, &["p.role", "P.bio", "p.ÉTAT", "p.note", "p.id"]), ["p.role", "P.bio", "p.ÉTAT"]);
        // The rows go by the name the author gives them, and the table by its own.
        let sql = format!("insert into t :p{list} as `n w` on duplicate key update role = n w.role, bio = t.bio, note = p.role");
        assert_eq!(read(&sql, &["n w.role", "t.bio", "p.role"]), ["n w.role"]);
        // A member that every row gives has its value there.
        assert!(read("insert into t :p::rows(id int not null, role varchar(9) not null) on duplicate key update role = p.role", &["p.role"]).is_empty());
    }
    #[test]
    fn a_mysql_insert_takes_the_row_alias_written_after_its_column_list() {
        let sql = "insert into t :p::rows(id bigint not null, x varchar(32) not null) as new on duplicate key update x = new.x";
        let f = one(sql, Dialect::Mysql);
        assert!(f.insert);
        assert_eq!(f.alias.as_deref(), Some("new"));
        assert_eq!(
            expand(sql, vec![f], Dialect::Mysql, &mysql_8()).sql,
            "insert into t (`id`, `x`) SELECT new.`id`, new.`x` FROM (SELECT `reylo.j`.`reylo.n`, `reylo.j`.`id` AS `id`, `reylo.j`.`x` COLLATE utf8mb4_0900_ai_ci AS `x` FROM JSON_TABLE(:p, '$[*]' COLUMNS (`reylo.n` FOR ORDINALITY, `id` bigint PATH '$.\"id\"' ERROR ON ERROR, `x` varchar(32) CHARACTER SET utf8mb4 PATH '$.\"x\"' ERROR ON ERROR)) AS `reylo.j` WHERE CASE WHEN `reylo.j`.`id` IS NOT NULL AND `reylo.j`.`x` COLLATE utf8mb4_0900_ai_ci IS NOT NULL THEN 1 WHEN EXP(1000 + `reylo.j`.`reylo.n`) THEN NULL END) AS new ORDER BY new.`reylo.n` on duplicate key update x = new.x"
        );
        // Without AS the next word is the statement's, and without an alias the parameter names the table.
        let f = one("insert into t :p::rows(id bigint) on duplicate key update id = p.id", Dialect::Mysql);
        assert_eq!(f.alias, None);
        // The insert and the update must both see SQL NULL for a JSON null on MariaDB.
        let sql = "insert into t :p::row(meta json('{}')) on duplicate key update meta = p.meta";
        assert!(expand(sql, find(sql, Dialect::Mysql, &mariadb()).unwrap(), Dialect::Mysql, &mariadb()).sql.contains("SELECT `p`.`meta` FROM (SELECT NULLIF(`reylo.j`.`meta`, 'null') AS `meta` FROM JSON_TABLE"));
        // A vector and a geometry, which JSON_TABLE has no column of, are decoded in the rows, where
        // ON DUPLICATE KEY UPDATE reads each as its column does.
        let sql = "insert into t :p::rows(v vector(3), g point) on duplicate key update v = p.v";
        assert_eq!(
            expand(sql, find(sql, Dialect::Mysql, &mysql_8()).unwrap(), Dialect::Mysql, &mysql_8()).sql,
            "insert into t (`v`, `g`) SELECT `p`.`v`, `p`.`g` FROM (SELECT `reylo.j`.`reylo.n`, TO_VECTOR(IF(JSON_LENGTH(`reylo.j`.`v`) > 3, 'longer than vector(3)', CAST(`reylo.j`.`v` AS CHAR))) AS `v`, UNHEX(`reylo.j`.`g`) AS `g` FROM JSON_TABLE(:p, '$[*]' COLUMNS (`reylo.n` FOR ORDINALITY, `v` json PATH '$.\"v\"' ERROR ON ERROR, `g` longtext PATH '$.\"g\"' ERROR ON ERROR)) AS `reylo.j`) AS `p` ORDER BY `p`.`reylo.n` on duplicate key update v = p.v"
        );
        // Text of the binary character set is binary data.
        let sql = "select r.b from :p::rows(b varchar(20) character set binary) as r";
        assert_eq!(
            expand(sql, find(sql, Dialect::Mysql, &mysql_8()).unwrap(), Dialect::Mysql, &mysql_8()).sql,
            "select r.b from (SELECT UNHEX(`reylo.j`.`b`) AS `b` FROM JSON_TABLE(:p, '$[*]' COLUMNS (`b` longtext PATH '$.\"b\"' ERROR ON ERROR)) AS `reylo.j`) AS r"
        );
        let sql = "select r.v from :p::rows(v vector, g geometry) as r";
        assert_eq!(
            expand(sql, find(sql, Dialect::Mysql, &mysql_8()).unwrap(), Dialect::Mysql, &mysql_8()).sql,
            "select r.v from (SELECT TO_VECTOR(IF(JSON_LENGTH(`reylo.j`.`v`) > 2048, 'longer than vector(2048)', CAST(`reylo.j`.`v` AS CHAR))) AS `v`, UNHEX(`reylo.j`.`g`) AS `g` FROM JSON_TABLE(:p, '$[*]' COLUMNS (`v` json PATH '$.\"v\"' ERROR ON ERROR, `g` longtext PATH '$.\"g\"' ERROR ON ERROR)) AS `reylo.j`) AS r"
        );
        // And so is binary data, on MariaDB too, so ON DUPLICATE KEY UPDATE stores its bytes and not their text.
        let sql = "insert into t :p::rows(id int not null, b varbinary(8)) on duplicate key update b = p.b";
        for server in [mysql_8(), mariadb()] {
            let binary = expand(sql, find(sql, Dialect::Mysql, &server).unwrap(), Dialect::Mysql, &server).sql;
            assert!(binary.contains("SELECT `p`.`id`, `p`.`b` FROM (SELECT `reylo.j`.`reylo.n`, `reylo.j`.`id` AS `id`, UNHEX(`reylo.j`.`b`) AS `b` FROM"), "{binary}");
        }
    }

    #[test]
    fn a_cast_where_mysql_takes_only_a_placeholder_is_the_bare_placeholder() {
        let my = |sql: &str, server: &Server| expand(sql, find(sql, Dialect::Mysql, server).unwrap(), Dialect::Mysql, server).sql;
        let m8 = mysql_8();
        assert_eq!(
            my("select sum(n) over (order by id rows between :a::int preceding and :b :: int following), ntile(:c::int) over w, lag(n, :d::int) over w, lead(coalesce(n, (1)), :e::bigint) over w from t", &m8),
            "select sum(n) over (order by id rows between :a preceding and :b following), ntile(:c) over w, lag(n, :d) over w, lead(coalesce(n, (1)), :e) over w from t"
        );
        assert_eq!(my("select sum(n) over (order by x range between :a::numeric(4,1) preceding and current row) from t", &m8), "select sum(n) over (order by x range between :a preceding and current row) from t");
        // A call that is not a window function keeps its cast, as does LAG's first argument.
        assert_eq!(my("select round(x, :a::int), concat(lag, :b::int), lag(:c::int, 1) over w from t", &m8), "select round(x, CAST(:a AS SIGNED)), concat(lag, CAST(:b AS SIGNED)), lag(CAST(:c AS SIGNED), 1) over w from t");
        let err = |sql: &str, server: &Server| find(sql, Dialect::Mysql, server).expect_err("refused").message;
        assert!(err("select ntile(:k::text) over w from t", &m8).contains("take an integer"));
        assert!(err("select sum(n) over (rows between :k::date preceding and current row) from t", &m8).contains("takes a number"));
        // MariaDB takes NTILE's and LAG's argument bare too, but no parameter as a frame's bound.
        assert_eq!(my("select ntile(:k::int) over w from t", &mariadb()), "select ntile(:k) over w from t");
        assert!(err("select sum(n) over (rows between :k::int preceding and current row) from t", &mariadb()).contains("only a literal"));
        // SQLite takes an expression in each.
        let sql = "select ntile(:k::int) over w from t";
        assert_eq!(expand(sql, find(sql, Dialect::Sqlite, &Server::default()).unwrap(), Dialect::Sqlite, &Server::default()).sql, "select ntile(CAST(:k AS INTEGER)) over w from t");
    }

    #[test]
    fn json_on_mariadb_is_read_by_json_compact() {
        let sql = "select json_extract(:d::json, '$.a'), :t::json('{\"type\": \"object\"}')";
        assert_eq!(expand(sql, find(sql, Dialect::Mysql, &mariadb()).unwrap(), Dialect::Mysql, &mariadb()).sql, "select json_extract(JSON_COMPACT(:d), '$.a'), JSON_COMPACT(:t)");
        assert_eq!(expand(sql, find(sql, Dialect::Mysql, &mysql_8()).unwrap(), Dialect::Mysql, &mysql_8()).sql, "select json_extract(CAST(:d AS JSON), '$.a'), cast(:t as json)");
    }

    #[test]
    fn an_insert_takes_the_tables_alias_and_refuses_a_column_list_of_its_own() {
        for dialect in [Dialect::Postgres, Dialect::Sqlite] {
            let sql = "insert into t as tt :p::rows(id int8 not null, x text not null) on conflict (id) do update set x = excluded.x where tt.x <> excluded.x";
            let f = one(sql, dialect);
            assert!(f.insert);
            assert_eq!(f.table.map(|(s, e)| &sql[s..e]), Some("t"));
            assert!(expand(sql, vec![f], dialect, &Server::default()).sql.starts_with("insert into t as tt (\"id\", \"x\") SELECT "));
        }
        for dialect in [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite] {
            let sql = "insert into t (id, x) :p::rows(id int8 not null, x text not null)";
            let e = find(sql, dialect, &Server::default()).expect_err("refused");
            assert!(e.message.contains("writes the insert's column list itself"), "{}", e.message);
            assert_eq!(&sql[e.start..e.end], "(id, x)");
        }
        // A subquery's parenthesis before a rows table is no column list.
        assert!(!one("select * from (select 1) a join :p::rows(id int8) r on true", Dialect::Postgres).insert);
    }

    #[test]
    fn a_typed_json_cast_is_the_dialects_json_parameter() {
        let sql = "insert into t select * from json_each(:p::json('{\"type\": \"array\"}'))";
        let f = one(sql, Dialect::Sqlite);
        assert_eq!(f.json.as_ref().map(|c| c.schema.clone()), Some(serde_json::json!({"type": "array"})));
        assert_eq!(expand(sql, vec![f], Dialect::Sqlite, &Server::default()).sql, "insert into t select * from json_each(:p)");
        let sql = "select * from jsonb_to_recordset(:p::jsonb('{\"type\": \"array\"}')) as x(a int)";
        assert_eq!(expand(sql, find(sql, Dialect::Postgres, &Server::default()).unwrap(), Dialect::Postgres, &Server::default()).sql, "select * from jsonb_to_recordset(:p::jsonb) as x(a int)");
        let sql = "select * from json_table(:p::json('{}'), '$[*]' columns (a int path '$.a')) as x";
        assert_eq!(expand(sql, find(sql, Dialect::Mysql, &Server::default()).unwrap(), Dialect::Mysql, &Server::default()).sql, "select * from json_table(cast(:p as json), '$[*]' columns (a int path '$.a')) as x");
        // A cast without a schema is an ordinary cast.
        assert!(find("select :p::jsonb", Dialect::Postgres, &Server::default()).unwrap().is_empty());
    }

    #[test]
    fn the_profile_refuses_what_no_typescript_type_says() {
        let refused = |schema: serde_json::Value| profile(&schema, "").unwrap_or_default();
        assert!(refused(serde_json::json!({"$defs": {}, "$ref": "#/$defs/a"})).contains("breaks the schema's locality"));
        assert!(refused(serde_json::json!({"type": "array", "items": {"$dynamicRef": "#a"}})).contains("at /items"));
        assert!(refused(serde_json::json!({"type": "array", "unevaluatedItems": false})).contains("which keyword checked it"));
        assert!(refused(serde_json::json!({"unevaluatedProperties": {"type": "string"}})).contains("by which member matched"));
        assert!(refused(serde_json::json!({"type": "string", "nullable": true})).contains("[T, \"null\"]"));
        assert!(refused(serde_json::json!({"type": "text"})).contains("not one of JSON Schema's types"));
        assert!(refused(serde_json::json!({"$schema": "http://json-schema.org/draft-07/schema#"})).contains("another draft"));
        assert!(refused(serde_json::json!({"oneOf": [{}], "additionalProperties": false})).contains("unevaluatedProperties: false"));
        assert!(refused(serde_json::json!({"type": "object", "properties": {"a": {}}, "required": ["b"]})).contains("lists \"b\""));
        assert_eq!(profile(&serde_json::json!({"type": "object", "properties": {"a": {"type": ["string", "null"]}}, "unevaluatedProperties": false, "prefixItems": [true]}), ""), None);
        // A key with a default may be left out by the caller; one inside a union member may not.
        assert_eq!(
            input_view(&serde_json::json!({"type": "object", "properties": {"a": {"default": 1}, "b": {}}, "required": ["a", "b"], "anyOf": [{"properties": {"c": {"default": 2}}, "required": ["c"]}]})),
            serde_json::json!({"type": "object", "properties": {"a": {"default": 1}, "b": {}}, "required": ["b"], "anyOf": [{"properties": {"c": {"default": 2}}, "required": ["c"]}]})
        );
        assert!(err("insert into t :p::rows(meta jsonb('{\"default\": {}}'))", Dialect::Postgres).contains("by omission"));
        assert!(err("insert into t :p::rows(meta jsonb('{\"$ref\": \"#\"}'))", Dialect::Postgres).contains("locality"));
        assert!(err("select :p::jsonb('{\"$ref\": \"#\"}')", Dialect::Postgres).contains("locality"));
    }

    #[test]
    fn a_cast_keeps_the_digits_it_is_written_with_or_says_the_type_takes_none() {
        let to = |written: &str, dialect: Dialect| cast_around(written, dialect, Spot::Expression, &Server::default()).map(|around| around.map(|(_, after)| after));
        assert_eq!(to("datetime2(3)", Dialect::Sqlserver), Ok(Some(" AS datetime2(3))".into())));
        assert_eq!(to("datetime", Dialect::Sqlserver), Ok(Some(" AS datetime)".into())));
        assert_eq!(to("datetime(3)", Dialect::Sqlserver), Err("SQL Server's `datetime` takes no precision: write `::datetime2(3)`, or `::datetime`.".into()));
        assert_eq!(to("int(11)", Dialect::Sqlserver), Err("SQL Server's cast to `int` takes no length or precision: write `::int`, not `::int(11)`.".into()));
        assert_eq!(to("datetime(3)", Dialect::Mysql), Ok(Some(" AS DATETIME(3))".into())));
        assert_eq!(to("time(3)", Dialect::Mysql), Ok(Some(" AS CHAR) AS TIME(3))".into())));
        assert_eq!(to("double(8,2)", Dialect::Mysql), Err("MySQL's CAST to `double` takes no digits: write `::double`, not `::double(8,2)`.".into()));
        // The zero bytes a CAST to BINARY(n) adds are a `binary(n)`'s alone.
        for (written, after) in [("varbinary(16)", " AS BINARY)"), ("varbinary", " AS BINARY)"), ("binary(16)", " AS BINARY(16))"), ("blob", " AS BINARY)")] {
            assert_eq!(to(written, Dialect::Mysql), Ok(Some(after.to_string())), "{written}");
        }
        for wrong in ["varbinary(2,1)", "varbinary()", "blob(4)", "bytea(4)"] {
            assert!(to(wrong, Dialect::Mysql).unwrap_err().contains("::varbinary("), "{wrong}");
        }
    }

    #[test]
    fn a_mysql_text_or_bytes_has_the_length_it_is_written_with() {
        let size = |ty: Type, written: &str| match of_length(ty, written).kind {
            Kind::String(StringType { size, .. }) | Kind::Bytes(BytesType { size, .. }) => size.map(|size| (size.exact, size.max)),
            _ => None,
        };
        assert_eq!(size(Type::string(), "VARCHAR (4) character set latin1"), Some((None, Some(4))));
        assert_eq!(size(Type::string(), "char(4)"), Some((None, Some(4))));
        for national in ["nvarchar(4)", "NATIONAL VARCHAR(4)", "national character varying(4)", "nchar varying(4)", "nchar(4)"] {
            assert_eq!(size(Type::string(), national), Some((None, Some(4))), "{national}");
        }
        assert_eq!(size(Type::bytes(), "varbinary(16)"), Some((None, Some(16))));
        assert_eq!(size(Type::bytes(), "char(3) byte"), Some((Some(3), None)));
        // A column of either holds one.
        assert_eq!((size(Type::string(), "char"), size(Type::bytes(), "binary")), (Some((None, Some(1))), Some((Some(1), None))));
        assert_eq!((size(Type::string(), "text"), size(Type::boolean(), "tinyint(1)")), (None, None));
    }

    #[test]
    fn types_compare_in_one_spelling() {
        assert_eq!(mysql_type("INTEGER"), "int");
        assert_eq!(mysql_type("int(11)"), "int");
        assert_eq!(mysql_type("bigint(20) unsigned"), "bigint unsigned");
        assert_eq!(mysql_type("boolean"), "tinyint(1)");
        assert_eq!(mysql_type("tinyint(1)"), "tinyint(1)");
        assert_eq!((mysql_type("numeric(0)"), mysql_type("DECIMAL (0, 0) unsigned")), ("decimal(10,0)".into(), "decimal(10,0) unsigned".into()));
        assert_eq!(mysql_type("bit"), "bit(1)");
        assert_eq!(mysql_type("BIT (8)"), "bit(8)");
        assert_eq!(mysql_type("GeometryCollection"), "geomcollection");
        for (written, bytes) in [("varchar(20) CHARACTER SET binary", "varbinary(20)"), ("char(3) charset binary", "binary(3)"), ("char (3) byte", "binary(3)"), ("char character set binary", "binary(1)"), ("BINARY", "binary(1)"), ("text character set binary", "blob"), ("longtext character set binary", "longblob")] {
            assert_eq!(mysql_type(written), bytes, "{written}");
        }
        // An ENUM of it keeps its labels, and a binary collation leaves text text.
        for written in ["enum('a','b') character set binary", "varchar(20) binary", "varchar(20) character set latin1"] {
            assert_eq!(mysql_type(written), written);
        }
        assert_eq!(mysql_type("numeric"), "decimal(10,0)");
        assert_eq!(mysql_type("DECIMAL( 12 , 2 )"), "decimal(12,2)");
        assert_eq!(mysql_type("dec(5)"), "decimal(5,0)");
        assert_eq!(mysql_type("character varying(32)"), "varchar(32)");
        assert_eq!(mysql_type("datetime(0)"), "datetime");
        assert_ne!(mysql_type("datetime(6)"), mysql_type("datetime"));
        assert_eq!(modifiers("numeric(12, 2)"), "12,2");
        assert_eq!(modifiers("timestamp(3) with time zone"), "3");
        assert_eq!(modifiers("text"), "");
        assert_eq!(affinity("VARCHAR(10)"), "TEXT");
        assert_eq!(affinity("bigint"), "INTEGER");
        assert_eq!(affinity("json"), "NUMERIC");
        assert_eq!(affinity(""), "BLOB");
        assert_eq!(split_name("\"app\".\"Events\""), (Some("app".into()), "Events".into()));
        assert_eq!(split_name("`db`.`t`"), (Some("db".into()), "t".into()));
        assert_eq!(split_name("events"), (None, "events".into()));
    }

    #[test]
    fn an_offset_in_the_expansion_maps_to_the_member_it_stands_for() {
        let sql = "insert into events :events::rows(id int8 not null, status? text not null) returning id";
        let e = expand(sql, find(sql, Dialect::Postgres, &Server::default()).unwrap(), Dialect::Postgres, &Server::default());
        let status = e.sql.find("\"status\"").unwrap();
        let (s, t) = e.to_author(status);
        assert_eq!(&sql[s..t], "status? text not null");
        let ret = e.sql.find("returning").unwrap();
        assert_eq!(e.to_author(ret).0, sql.find("returning").unwrap());
        let reader = e.sql.find("json_to_recordset").unwrap();
        let (s, t) = e.to_author(reader);
        assert_eq!(&sql[s..t], ":events::rows");
    }

    /// `columns` as the catalog query answers for a table: Postgres's ten columns, SQLite's seven.
    fn table(dialect: Dialect, columns: &[(&str, &str, bool, Option<&str>)]) -> Vec<Vec<Value>> {
        use serde_json::json;
        columns
            .iter()
            .map(|&(name, ty, not_null, default)| match dialect {
                Dialect::Postgres => vec![json!(name), json!(ty), json!(ty), json!(not_null), json!(default.is_some()), json!(false), json!(false), json!(default), json!(ty), json!(false)],
                Dialect::Sqlite | Dialect::Mysql | Dialect::Sqlserver | Dialect::Clickhouse => vec![json!(name), json!(ty), json!(not_null as i64), json!(default), json!(if name == "id" { 1 } else { 0 }), json!(0), json!(1)],
            })
            .collect()
    }

    /// The analysis of `sql` over a host whose table query answers `rows`, and every statement the
    /// analysis asked to have analyzed, the expanded statement last.
    fn drive(sql: &str, dialect: Dialect, rows: Vec<Vec<Value>>) -> (Analysis, Vec<String>) {
        use crate::api::{Answer, Answers, NoDescribe, Need};
        let mut answers: Answers<NoDescribe> = Answers::new();
        for _ in 0..4 {
            let host = Host::new(&answers);
            let seen = std::cell::RefCell::new(Vec::new());
            let inner = |s: &str, _: &[String], _: &[(usize, usize)]| {
                seen.borrow_mut().push(s.to_string());
                Some(crate::analysis::bare_of(s, dialect, Vec::new()))
            };
            if let Some(a) = analyze(sql, dialect, &host, &inner, &|_, _| None, &|d| crate::analysis::bare_of(sql, dialect, d)) {
                return (a, seen.into_inner());
            }
            for need in host.needs() {
                if let Need::Query { id, sql: q, .. } = need {
                    let answer = if q.contains("pg_attribute") || q.contains("pragma_table_xinfo") || q.contains("information_schema.columns") { rows.clone() } else { Vec::new() };
                    answers.insert(id, Answer::Rows { rows: answer.into() });
                }
            }
        }
        panic!("the analysis of {sql} never settled");
    }

    #[test]
    fn postgres_and_sqlite_copy_each_omittable_columns_default_into_one_statement() {
        // Postgres: the default cast to the column's type, read only where the row leaves the key
        // out; a member with no default reads its value, whose missing key is NULL.
        let sql = "insert into accounts :a::rows(name text not null, role? text not null, email text, n? int8 not null) returning id";
        let rows = table(Dialect::Postgres, &[("id", "int8", true, Some("nextval('accounts_id_seq'::regclass)")), ("name", "text", true, None), ("role", "text", true, Some("'member'::text")), ("email", "text", false, None), ("n", "int8", true, Some("nextval('public.n_seq'::regclass)"))]);
        let (a, seen) = drive(sql, Dialect::Postgres, rows);
        assert_eq!(
            seen.last().unwrap(),
            "insert into accounts (\"name\", \"role\", \"email\", \"n\") SELECT CASE WHEN ROW(\"a\".\"name\") IS NOT NULL THEN \"a\".\"name\" WHEN pg_catalog.concat('null for a not null member of :a')::boolean THEN NULL END, CASE WHEN (\"reylo.e\".\"reylo.v\" -> 'role') IS NOT NULL THEN CASE WHEN ROW(\"a\".\"role\") IS NOT NULL THEN \"a\".\"role\" WHEN pg_catalog.concat('null for a not null member of :a')::boolean THEN NULL END ELSE ('member'::text)::text END, \"a\".\"email\", CASE WHEN (\"reylo.e\".\"reylo.v\" -> 'n') IS NOT NULL THEN CASE WHEN ROW(\"a\".\"n\") IS NOT NULL THEN \"a\".\"n\" WHEN pg_catalog.concat('null for a not null member of :a')::boolean THEN NULL END ELSE (nextval('public.n_seq'::regclass))::int8 END FROM jsonb_array_elements(:a::jsonb) WITH ORDINALITY AS \"reylo.e\"(\"reylo.v\", \"reylo.n\"), jsonb_to_record(\"reylo.e\".\"reylo.v\") AS \"a\"(\"name\" text, \"role\" text, \"email\" text, \"n\" int8) ORDER BY \"reylo.e\".\"reylo.n\" returning id"
        );
        // No list for the run time to write again.
        assert_eq!(a.structured, vec![Info { name: "a".into(), lists: Vec::new() }]);
        assert!(!serde_json::to_value(&a).unwrap().as_object().unwrap().contains_key("structured"));

        // One row reads the object itself for its key tests.
        let sql = "insert into accounts :a::row(name text not null, role? text not null)";
        let rows = table(Dialect::Postgres, &[("name", "text", true, None), ("role", "text", true, Some("'member'::text"))]);
        let (_, seen) = drive(sql, Dialect::Postgres, rows);
        assert_eq!(seen.last().unwrap(), "insert into accounts (\"name\", \"role\") SELECT CASE WHEN ROW(\"a\".\"name\") IS NOT NULL THEN \"a\".\"name\" WHEN pg_catalog.concat('null for a not null member of :a')::boolean THEN NULL END, CASE WHEN (\"reylo.e\".\"reylo.v\" -> 'role') IS NOT NULL THEN CASE WHEN ROW(\"a\".\"role\") IS NOT NULL THEN \"a\".\"role\" WHEN pg_catalog.concat('null for a not null member of :a')::boolean THEN NULL END ELSE ('member'::text)::text END FROM (SELECT :a::jsonb AS \"reylo.v\") AS \"reylo.e\", jsonb_to_record(\"reylo.e\".\"reylo.v\") AS \"a\"(\"name\" text, \"role\" text)");

        // SQLite: the default's source text in parentheses, a bare identifier as the string it is.
        let sql = "insert into accounts :a::rows(id? integer not null, name text not null, role? text not null, nick text, token? text not null)";
        let rows = table(Dialect::Sqlite, &[("id", "INTEGER", false, None), ("name", "TEXT", true, None), ("role", "TEXT", true, Some("'member'")), ("nick", "TEXT", false, Some("member")), ("token", "TEXT", true, Some("lower(hex(randomblob(4)))"))]);
        let (_, seen) = drive(sql, Dialect::Sqlite, rows);
        assert_eq!(
            seen.last().unwrap(),
            "insert into accounts (\"id\", \"name\", \"role\", \"nick\", \"token\") SELECT CASE WHEN json_type(\"reylo.e\".value, '$.\"id\"') IS NOT NULL THEN coalesce(\"reylo.e\".value ->> '$.\"id\"', json('null for a not null member')) ELSE NULL END, coalesce(\"reylo.e\".value ->> '$.\"name\"', json('null for a not null member')), CASE WHEN json_type(\"reylo.e\".value, '$.\"role\"') IS NOT NULL THEN coalesce(\"reylo.e\".value ->> '$.\"role\"', json('null for a not null member')) ELSE ('member') END, CASE WHEN json_type(\"reylo.e\".value, '$.\"nick\"') IS NOT NULL THEN \"reylo.e\".value ->> '$.\"nick\"' ELSE ('member') END, CASE WHEN json_type(\"reylo.e\".value, '$.\"token\"') IS NOT NULL THEN coalesce(\"reylo.e\".value ->> '$.\"token\"', json('null for a not null member')) ELSE (lower(hex(randomblob(4)))) END FROM json_each(:a) AS \"reylo.e\" WHERE true ORDER BY \"reylo.e\".key"
        );

        // MySQL: unchanged, the lists the run time writes again per call.
        let sql = "insert into accounts :a::rows(name varchar(9) not null, role? varchar(9) not null)";
        let (a, seen) = drive(sql, Dialect::Mysql, Vec::new());
        assert!(seen.last().unwrap().starts_with("insert into accounts (`name`, `role`) SELECT `a`.`name`, `a`.`role` FROM (SELECT "), "{}", seen.last().unwrap());
        assert_eq!((a.structured.len(), a.structured[0].lists.len()), (1, 2));
        assert!(serde_json::to_value(&a).unwrap()["structured"].is_array());
    }

    #[test]
    fn text_the_dialects_rewrite_adds_before_a_list_moves_the_list_with_it() {
        // A rewrite may add text the author did not write (a space between a name and the
        // placeholder after it): each list the run time writes again keeps covering its own text.
        use crate::api::{Answer, Answers, NoDescribe, Need};
        let sql = "insert into accounts :a::rows(name varchar(9) not null, role? varchar(9) not null)";
        let added = "/* added */ ";
        let run = |add: bool| {
            let mut answers: Answers<NoDescribe> = Answers::new();
            for _ in 0..4 {
                let host = Host::new(&answers);
                let inner = |s: &str, _: &[String], _: &[(usize, usize)]| {
                    let mut a = crate::analysis::bare_of(s, Dialect::Mysql, Vec::new());
                    if add {
                        a.rewritten.sql = format!("{added}{}", a.rewritten.sql);
                        a.rewritten.spans = a.rewritten.spans.iter().map(|&(os, oe, rs, re)| (os, oe, rs + added.len(), re + added.len())).collect();
                        a.rewritten.tokens = a.rewritten.tokens.iter().map(|t| crate::lex::Token { start: t.start + added.len(), end: t.end + added.len(), name: t.name.clone() }).collect();
                        a.rewritten.inserted = vec![(0, 0, added.len())];
                    }
                    Some(a)
                };
                if let Some(a) = analyze(sql, Dialect::Mysql, &host, &inner, &|_, _| None, &|d| crate::analysis::bare_of(sql, Dialect::Mysql, d)) {
                    return a;
                }
                for need in host.needs() {
                    if let Need::Query { id, .. } = need {
                        answers.insert(id, Answer::Rows { rows: Vec::new().into() });
                    }
                }
            }
            panic!("the analysis never settled");
        };
        let (plain, moved) = (run(false), run(true));
        let text = |a: &Analysis| a.structured[0].lists.iter().map(|l| a.rewritten.sql[l.start..l.end].to_string()).collect::<Vec<_>>();
        assert_eq!(plain.structured[0].lists.len(), 2);
        assert_eq!(text(&moved), text(&plain));
        assert_eq!(moved.rewritten.inserted, [(0, 0, added.len())]);
        assert_eq!(moved.rewritten.to_original(added.len() + 3), 3);
    }

    #[test]
    fn a_mysql_inserts_labels_are_read_in_the_collation_of_the_column_they_are_stored_in() {
        use serde_json::json;
        let column = |name: &str, ty: &str, charset: &str, collation: &str| vec![json!(name), json!(ty.split('(').next()), json!(ty), json!(1), json!(0), json!(0), json!(charset), json!(collation)];
        let rows = vec![column("e", "enum('m','M')", "utf8mb4", "utf8mb4_bin"), column("S", "set('a','b')", "latin1", "latin1_swedish_ci"), column("q", "enum('a\"b','A\"b')", "utf8mb4", "utf8mb4_bin"), column("b", "enum('m','M')", "binary", "binary"), column("v", "varchar(9)", "latin1", "latin1_bin")];
        let of = |sql: &str| drive(sql, Dialect::Mysql, rows.clone()).1.last().unwrap().clone();
        for kind in ["row", "rows"] {
            let insert = of(&format!("insert into t :p::{kind}(e enum('m','M') not null, s set('a','b') not null, q enum('a\"b','A\"b') not null, b enum('m','M') not null, v varchar(9) not null)"));
            for declared in ["`e` enum('m','M') CHARACTER SET utf8mb4 COLLATE utf8mb4_bin PATH", "`s` set('a','b') CHARACTER SET latin1 COLLATE latin1_swedish_ci PATH", "`q` enum('a\"b','A\"b') CHARACTER SET utf8mb4 COLLATE utf8mb4_bin PATH", "`b` enum('m','M') CHARACTER SET binary COLLATE binary PATH", "`v` varchar(9) PATH"] {
                assert!(insert.contains(declared), "{declared} in {insert}");
            }
        }
        // A type that names its character set is kept as written, and so is a read's, which is stored in no one column.
        assert!(of("insert into t :p::rows(e enum('m','M') binary not null)").contains("`e` enum('m','M') binary PATH"));
        assert!(of("insert into t (e) select r.e from :p::rows(e enum('m','M') not null) r").contains("`e` enum('m','M') PATH"));
    }

    #[test]
    fn a_default_is_copied_by_each_databases_rules() {
        // Postgres: cast to the column's type without its modifiers, which the column applies.
        assert_eq!(copy_of("CURRENT_USER", "text", Dialect::Postgres), "(CURRENT_USER)::text");
        assert_eq!(copy_of("'abcdef'::character varying", "character varying", Dialect::Postgres), "('abcdef'::character varying)::character varying");
        // SQLite: a lone identifier is the string SQLite stores; keywords and expressions are not.
        for (written, copied) in [("member", "('member')"), ("\"member\"", "('member')"), ("[a b]", "('a b')"), ("`it``s`", "('it`s')"), ("o'k", "(o'k)"), ("\"it's\"", "('it''s')"), ("true", "(true)"), ("FALSE", "(FALSE)"), ("null", "(null)"), ("current_timestamp", "(current_timestamp)"), ("'member'", "('member')"), ("-7", "(-7)"), ("x'00ff'", "(x'00ff')"), ("datetime('now')", "(datetime('now'))"), ("1 + 1", "(1 + 1)")] {
            assert_eq!(copy_of(written, "", Dialect::Sqlite), copied, "{written}");
        }
        // A view's column with no default of its own is refused where a row may leave its key out.
        let sql = "insert into v :a::rows(name text not null, note text)";
        let mut rows = table(Dialect::Postgres, &[("name", "text", true, None), ("note", "text", false, None)]);
        rows[1][9] = serde_json::json!(true);
        let found = find(sql, Dialect::Postgres, &Server::default()).unwrap();
        let columns: Vec<TableColumn> = rows
            .iter()
            .map(|r| TableColumn { pg_type: None, name: r[0].as_str().unwrap().into(), base: "text".into(), written: "text".into(), not_null: r[3] == true, has_default: false, generated: false, always: false, default: None, inherited: r[9] == true, collation: None })
            .collect();
        let members: Vec<_> = found[0].members.iter().map(|m| crate::api::Member { written: m.ty.clone(), schema: None, pg_type: None }).collect();
        let d = check_table(&found[0], sql, &members, &columns, Dialect::Postgres);
        assert_eq!(d.len(), 1, "{d:?}");
        assert!(d[0].message.starts_with("v.note is a column of a view with no default of its own"), "{}", d[0].message);
    }

    #[test]
    fn a_member_written_as_its_columns_domain_or_quoted_type_is_the_columns_type() {
        let sql = "insert into t :a::rows(d dom_t not null, s \"Status\" not null)";
        let found = find(sql, Dialect::Postgres, &Server::default()).unwrap();
        let column = |name: &str, base: &str, pg_type| TableColumn { name: name.into(), base: base.into(), pg_type, written: base.into(), not_null: true, has_default: false, generated: false, always: false, default: None, inherited: false, collation: None };
        let columns = vec![column("d", "numeric", Some((1700, 655366))), column("s", "Status", Some((16400, -1)))];
        let mut members: Vec<_> = found[0].members.iter().zip(&columns).map(|(m, c)| crate::api::Member { written: m.ty.clone(), schema: None, pg_type: c.pg_type }).collect();
        assert!(check_table(&found[0], sql, &members, &columns, Dialect::Postgres).is_empty());
        // An unbounded numeric and a same-named enum in a different schema.
        members[0].pg_type = Some((1700, -1));
        members[1].pg_type = Some((16401, -1));
        assert_eq!(check_table(&found[0], sql, &members, &columns, Dialect::Postgres).len(), 2);
    }

}
