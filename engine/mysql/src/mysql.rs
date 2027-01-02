//! The MySQL analysis. The server's prepare metadata is the type source: every result column's
//! type and NOT NULL flag (the server's own analysis, expressions included) and, since 8.0.22, a
//! type per `?` from its context. The engine takes those as they are (see
//! wiki/mysql-sources.md). MySQL has no RETURNING and no server surface for the row count, so a
//! data-modifying statement returns no rows, and a SELECT's row count is the unique-key proof
//! over the statement's syntax tree with the keys read from `information_schema.statistics`.
//!
//! Two things stand between that tree and the statement the server runs. MySQL reads some text by
//! the session's `sql_mode` (`||`, a double-quoted word, a backslash in a string, a space before a
//! call's parenthesis), so where the statement has such text the engine asks for the mode. The
//! placeholders and the tree are read as the session reads its strings, its double quotes and
//! `||` ([`analyze_text`], [`SessionDialect`]), and where the rest reads otherwise than the parser, the
//! engine reads nothing off its own tree ([`misread`]). And an execution
//! answers with column types of its own, which are the prepare's except where a bound value or
//! the plan decides them: such a column is typed as either ([`settle`]).

use crate::analysis::ResultTarget;
use crate::api::{Analysis, Column, Diagnostic, MysqlDescribe, Param, Scope, UpdateRead};
use crate::shape::Shape;
use crate::dialect::Dialect;
use crate::host::{as_str, Host, Lazy};
use crate::lex::{self, Lexed, MysqlText, Style, Target};
use crate::types::{Cardinality, Field, Kind as TyKind, Slot, StatementKind, TupleType, Type};
use reylo_engine_core::literal::Held;
use serde_json::Value;
use syntax::mysql::ast::{self, Expr, FunctionArg, FunctionArgExpr, GroupByExpr, LimitClause, Query, Select, SelectItem, SetExpr, Statement, TableFactor, TableWithJoins};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The session's `sql_mode`, asked only for a statement whose reading turns on it.
pub(crate) const SQL_MODE_QUERY: &str = "select @@session.sql_mode";

/// Every view the session sees, in any schema but Reylo Migrate's shadows (`reylo_shadow_…`), each
/// named at random and dropped by the one check that made it, so no statement names one, and which
/// the schema's fingerprint leaves out; the session's own counts, as a dry run's is. Asked once for
/// a session, by a statement that may read a view ([`Views::asked`]): a SELECT, which reads each one
/// materialized ([`crate::mysql_derived`]), and one that returns an integer column of a table or a
/// view ([`settle`]). Each row is a view's schema and name, then the session's database and how the
/// server compares names ([`Views`]).
pub(crate) const VIEWS_QUERY: &str = "select table_schema, table_name, database(), @@lower_case_table_names from information_schema.views where table_schema = database() or left(table_schema, 13) <> 'reylo_shadow_'";

/// The views [`VIEWS_QUERY`] answered with, each by its schema and name as `information_schema`
/// writes them, and the tables the statement reads. A name is a view's only in its own schema, so a
/// table the statement reads is no view for a view of its name in another database, as `sys` has
/// `metrics` and `session` on every server.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Views {
    of: Arc<Vec<(String, String)>>,
    /// The session's database and how the server compares names: none where no view answered, or
    /// no database is in use.
    own: Option<crate::mysql_names::Current>,
    /// The tables the statement reads, each with the schema it names, `None` for the session's
    /// database ([`crate::mysql_params::sources`]).
    read: Vec<(Option<String>, String)>,
}

impl Views {
    /// The views of [`VIEWS_QUERY`]'s rows, for a statement that reads `read`.
    pub(crate) fn from_rows(rows: &[Vec<Value>], read: Vec<(Option<String>, String)>) -> Views {
        Views {
            of: Arc::new(rows.iter().filter_map(|row| Some((row.first().and_then(as_str)?.to_string(), row.get(1).and_then(as_str)?.to_string()))).collect()),
            own: rows.first().and_then(|row| crate::mysql_names::Current::of(&[row.get(2..).unwrap_or_default().to_vec()])),
            read,
        }
    }

    /// The session's views, asked once for a session, for a statement that reads `read`; `None`
    /// where the server refused the query. A statement that names only tables of the session's
    /// database, none of them a view, reads no view, and none is asked for.
    fn asked(host: &Host, read: Option<&Statement>) -> Lazy<Option<Views>> {
        if let Some(statement) = read.filter(|statement| !crate::mysql_params::reads_by_schema(statement)) {
            if crate::mysql_tables::of(host, &crate::mysql_params::tables(statement).read)?.all_stored() {
                return Some(Some(Views::default()));
            }
        }
        let read = read.map(crate::mysql_params::sources).unwrap_or_default();
        Some(host.rows(VIEWS_QUERY, Vec::new(), Scope::Session)?.ok().map(|rows| Views::from_rows(&rows, read)))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.of.is_empty()
    }

    /// Whether two names of databases or tables are one object's as the server is sure to compare
    /// them ([`crate::mysql_names::Current::same`]): spelled the same where its rules are not known.
    pub(crate) fn same(&self, a: &str, b: &str) -> bool {
        self.own.as_ref().map_or(a == b, |own| own.same(a, b))
    }

    /// Whether two names may be one object's: spelled the same, or the same in lower case on a
    /// server that folds names or one whose folding is not known.
    fn one(&self, a: &str, b: &str) -> bool {
        a == b || self.own.as_ref().is_none_or(crate::mysql_names::Current::folds) && a.to_lowercase() == b.to_lowercase()
    }

    /// Whether a view of `table`'s name is in `schema`, or in any schema where it is `None`.
    fn viewed(&self, schema: Option<&str>, table: &str) -> bool {
        self.of.iter().any(|(s, t)| self.one(t, table) && schema.is_none_or(|schema| self.one(s, schema)))
    }

    /// Whether `table` is a view in `schema`, or in the session's database where it is `None`.
    pub(crate) fn table(&self, schema: Option<&str>, table: &str) -> bool {
        self.viewed(schema.or(self.own.as_ref().map(crate::mysql_names::Current::name)), table)
    }

    /// Whether a table a statement names is a view: one of its name in the schema the name gives,
    /// or the session's database where it gives none.
    pub(crate) fn names(&self, name: &ast::ObjectName) -> bool {
        let parts: Option<Vec<&str>> = name.0.iter().map(|part| part.as_ident().map(|ident| ident.value.as_str())).collect();
        match parts.as_deref() {
            Some([table]) => self.table(None, table),
            Some([.., schema, table]) => self.table(Some(*schema), table),
            _ => false,
        }
    }

    /// Whether a result column may be a view's: a view has the name of the table the prepare
    /// names, unless the statement reads a table of that schema and name, which has no view of it.
    /// Through a derived table or a WITH query the prepare may name a view another view reads beside
    /// the outer view's schema, so a table is trusted only where the statement itself reads it,
    /// matched only as the server is sure to compare names ([`crate::mysql_names::Current::same`]).
    pub(crate) fn holds(&self, c: &crate::api::MysqlColumn) -> bool {
        let Some(table) = c.org_table.as_deref().filter(|table| !table.is_empty()) else { return false };
        let schema = c.schema.as_deref().filter(|schema| !schema.is_empty());
        let same = |a: &str, b: &str| self.own.as_ref().map_or(a == b, |own| own.same(a, b));
        let read = schema.is_some_and(|schema| {
            self.read.iter().any(|(s, t)| same(t, table) && s.as_deref().map_or_else(|| self.own.as_ref().is_some_and(|own| own.is(schema)), |s| same(s, schema)))
        });
        self.viewed(if read { schema } else { None }, table)
    }
}

/// The built-ins MySQL moved out of the server from the version given: 9.6 moved `md5`, `sha` and
/// `sha1` into the classic_hashing component, which is not installed by default. There a call of
/// one is a loadable function's or a stored function's, whatever either does with NULL. Every
/// other name a rule reads is a built-in on 8.0.46, 8.4.11, 9.7.2 and 26.7.0, where a stored
/// function of its name answers no call written without a schema.
const MOVED_OUT: &[((u32, u32), &[&str])] = &[((9, 6), &["md5", "sha", "sha1"])];

thread_local! {
    /// The names a call written without a schema reaches no built-in of in the session of the
    /// analysis running on this thread ([`not_builtin`]), which [`builtin`] reads.
    static NOT_BUILTIN: std::cell::RefCell<HashSet<String>> = std::cell::RefCell::new(HashSet::new());
}

/// The names, in lower case, that a call written without a schema reaches no built-in of on the
/// server whose version [`crate::structured::MYSQL_SERVER_QUERY`] answered (`None` where it has
/// not): each built-in the version moved out ([`MOVED_OUT`]). Those are read only by rules that
/// narrow a type, so reading one as no built-in where the component answers only claims less.
/// MariaDB has all three, and a version not read takes every move.
fn not_builtin(server: Option<&[Vec<Value>]>) -> HashSet<String> {
    let version = server.and_then(|rows| rows.first()).and_then(|row| row.first()).and_then(as_str).unwrap_or_default();
    if version.to_ascii_lowercase().contains("mariadb") {
        return HashSet::new();
    }
    let mut parts = version.split(|c: char| !c.is_ascii_digit());
    let at = match (parts.next().and_then(|p| p.parse().ok()), parts.next().and_then(|p| p.parse().ok())) {
        (Some(major), Some(minor)) => (major, minor),
        _ => (u32::MAX, u32::MAX),
    };
    MOVED_OUT.iter().filter(|(from, _)| at >= *from).flat_map(|(_, moved)| moved.iter().map(|n| n.to_string())).collect()
}

/// The statements the MySQL analysis reads; any other is a command ([`lex::Statement`]).
const KINDS: &[&str] = &["select", "with", "table", "values", "insert", "replace", "update", "delete"];

/// The commands that may return rows. Where the prepare describes no columns for one, it still
/// returns them when it runs: an EXPLAIN prepares with none and returns twelve.
const MAY_RETURN_ROWS: &[&str] = &["analyze", "cache", "check", "checksum", "desc", "describe", "execute", "explain", "handler", "help", "load", "optimize", "repair", "show"];

/// The analysis of a statement as the session reads its text. A backslash in a string escapes the
/// character after it unless the session's `sql_mode` has NO_BACKSLASH_ESCAPES, and `"` quotes a
/// string unless it has ANSI_QUOTES. Where the statement has either (`'C:\' and id = :id` has no
/// placeholder by default and one without escapes; `"email"` is a string or a column), the mode
/// decides, asked of the session, and both the placeholders and the parser's tree are read by it.
pub fn analyze_text(sql: &str, host: &Host) -> Lazy<Analysis> {
    // MySQL types each `?` on its own.
    crate::uses::analyze(sql, Dialect::Mysql, host, crate::uses::Typing::Apart, &|sql| {
        crate::structured::analyze(sql, Dialect::Mysql, host, &|sql, marked, written| analyze_text_plain(sql, host, marked, written), &|written, _| crate::mysql_types::member_type(written), &|diagnostics| crate::analysis::bare_of(sql, Dialect::Mysql, diagnostics))
    })
}

/// The analysis of a statement without structured parameters; `marked` names the parameters cast
/// to `nullable(…)`, and `written` is the text the expansion of a structured parameter wrote.
fn analyze_text_plain(sql: &str, host: &Host, marked: &[String], written: &[(usize, usize)]) -> Lazy<Analysis> {
    let read = |text| lex::lex_mysql(sql, lex::Named::Dialect, text);
    let first = read(MysqlText::default());
    let alike = !MysqlText::may_differ(sql) || MysqlText::ALL.iter().all(|&text| text == MysqlText::default() || read(text) == first);
    let quoted = first.as_ref().is_ok_and(|l| {
        l.opaque.iter().any(|&(start, end)| {
            let span = &sql[start..end];
            span.starts_with('"') || (span.starts_with('\'') && span.contains('\\'))
        })
    });
    let text = if alike && !quoted {
        Some(MysqlText::default())
    } else {
        let rows = host.query(SQL_MODE_QUERY, Vec::new(), Scope::Session)?;
        rows.ok().and_then(|rows| rows.first().and_then(|row| row.first()).and_then(as_str).map(MysqlText::of_mode))
    };
    let lexed = match text {
        Some(text) if text == MysqlText::default() => first,
        Some(text) => read(text),
        None if alike => first,
        None => {
            let message = "the server did not say its sql_mode, which decides where this statement's strings end and so which of its placeholders are text".to_string();
            return Some(crate::analysis::bare(sql, &Lexed { params: vec![], placeholders: vec![], style: Style::None, opaque: vec![] }, Dialect::Mysql, vec![Diagnostic { message, start: 0, length: sql.trim_end().len().max(1), code: 1, server_code: None }]));
        }
    };
    let lexed = match lexed {
        Ok(lexed) => lexed,
        Err(e) => return Some(crate::analysis::bare(sql, &Lexed { params: vec![], placeholders: vec![], style: Style::None, opaque: vec![] }, Dialect::Mysql, vec![Diagnostic { message: e.message, start: e.offset, length: 1, code: 1, server_code: None }])),
    };
    if lexed.style == Style::Mixed {
        let first = lexed.placeholders.iter().find(|p| lex::is_positional(&p.name)).expect("a mixed statement has a positional placeholder");
        let d = Diagnostic { message: "Named and positional parameters cannot be mixed in one statement.".into(), start: first.start, length: (first.end - first.start).max(1), code: 2, server_code: None };
        return Some(crate::analysis::bare(sql, &lexed, Dialect::Mysql, vec![d]));
    }
    analyze(sql, &lexed, text, host, marked, written).map(|analysis| Analysis { sql_mode: text.filter(|_| !alike), ..analysis })
}

/// How a session of this reading reads a statement: a backslash escapes only where it does there,
/// and `"` quotes a name under ANSI_QUOTES. Beside the reading, whether `||` is OR, as it is unless
/// the session's `sql_mode` has PIPES_AS_CONCAT, where it joins strings ([`pipes_are_or`]), and
/// whether a built-in's name before a spaced parenthesis is the built-in, as under IGNORE_SPACE
/// ([`misread`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SessionDialect(MysqlText, bool, bool);

impl Default for SessionDialect {
    fn default() -> Self {
        SessionDialect(MysqlText::default(), true, false)
    }
}

impl SessionDialect {
    /// The grammar's options for the session.
    fn options(&self) -> syntax::mysql::Options {
        syntax::mysql::Options { backslash_escapes: self.0.backslash_escapes, ansi_quotes: self.0.ansi_quotes, pipes_as_concat: !self.1, ignore_space: self.2, ..syntax::mysql::Options::default() }
    }
}

/// `text` is how the session reads its strings, `None` where it would not say and the statement
/// turns on it; `marked` names the parameters cast to `nullable(…)`, and `written` is the text the
/// expansion of a structured parameter wrote.
pub fn analyze(sql: &str, lexed: &Lexed, text: Option<MysqlText>, host: &Host, marked: &[String], written: &[(usize, usize)]) -> Lazy<Analysis> {
    let dialect = SessionDialect(text.unwrap_or_default(), true, false);
    // What the engine prints of the statement, for the probes it describes, writes its strings
    // as the session reads them back.
    syntax::mysql::ast::set_backslash_escapes(dialect.0.backslash_escapes);
    // Which names a call reaches no built-in of, by the server's version, asked once a session:
    // until it is answered, in the first round, the analysis only gathers what it needs.
    let server = host.query(crate::structured::MYSQL_SERVER_QUERY, Vec::new(), Scope::Session);
    let moved = not_builtin(server.as_ref().map(|r| r.as_deref().unwrap_or_default()));
    NOT_BUILTIN.with(|names| *names.borrow_mut() = moved);
    let statement = match lex::one_statement(sql, lexed, Dialect::Mysql, KINDS) {
        Ok(statement) => statement,
        Err(message) => return Some(crate::analysis::bare(sql, lexed, Dialect::Mysql, vec![Diagnostic { message, start: 0, length: sql.trim_end().len().max(1), code: 10, server_code: None }])),
    };
    // A CALL prepares with no columns and returns whatever result sets the procedure makes when
    // it runs, which a command typed from its prepare would drop.
    if statement == lex::Statement::Command("call".into()) {
        let message = "A CALL returns the result sets its procedure makes, which MySQL does not describe before the procedure runs, so its rows cannot be typed: select from a function or a view instead".to_string();
        return Some(crate::analysis::bare(sql, lexed, Dialect::Mysql, vec![Diagnostic { message, start: 0, length: sql.trim_end().len().max(1), code: 10, server_code: None }]));
    }
    // The server runs the text of a `/*! … */` comment where its version allows, and the lexer
    // took it for a comment: what the statement is, and whether it is one of the typed kinds, is
    // then not what was checked above.
    if let Some(&(start, end)) = lexed.opaque.iter().find(|&&(start, end)| sql[start..end].starts_with("/*!")) {
        let message = "MySQL runs the text of a /*! … */ comment as SQL where the server's version allows it, so the statement is not the one written outside it: write it as plain SQL".to_string();
        return Some(crate::analysis::bare(sql, lexed, Dialect::Mysql, vec![Diagnostic { message, start, length: end - start, code: 10, server_code: None }]));
    }
    let rewritten = lex::rewrite(sql, lexed, Target::Question);
    // Each name's first `?`, which carries the server's type for it. Each placeholder is a `?` of
    // its own, in text order, so it is also the name's first placeholder.
    let places = lex::first_places(rewritten.order.iter().map(String::as_str));
    let first_use = |name: &str| places.get(name).map(|&k| &lexed.placeholders[k]);
    // A parameter alone as a sort key inside an aggregate or a parenthesized query refuses the
    // statement before the prepare, which may send no definition for it ([`unprepared_keys`]). It is
    // the error any parameter as a whole sort key is ([`constant_keys`]), with nothing typed.
    // Read as the session reads it, and again with IGNORE_SPACE, where `group_concat (…)` is the
    // built-in, as the statement's tree is below.
    let tree = match syntax::mysql::parse_tree_with(&rewritten.sql, dialect.options()) {
        tree if tree.errors.is_empty() => tree,
        _ => syntax::mysql::parse_tree_with(&rewritten.sql, SessionDialect(dialect.0, dialect.1, true).options()),
    };
    let unprepared = unprepared_keys(&tree);
    if !unprepared.is_empty() {
        let refused = |(start, alone): (usize, bool)| {
            let at = rewritten.to_original(start);
            let end = lexed.placeholders.iter().find(|p| p.start == at).map_or(at + 1, |p| p.end);
            let d = crate::analysis::constant_key(sql, at, end, crate::analysis::KeyClause::OrderBy, alone);
            Diagnostic { message: format!("MySQL's prepare may send no definition for a parameter alone in the ORDER BY of an aggregate or a subquery, so the statement is not typed: {}", d.message), code: 6, ..d }
        };
        return Some(crate::analysis::bare(sql, lexed, Dialect::Mysql, unprepared.into_iter().map(refused).collect()));
    }
    // Asked in one round: the prepare, the mode where it decides the reading, and what the catalog
    // says of the tables ([`crate::mysql_params::prefetch`]).
    let raw = host.describe(&rewritten.sql);
    // The text the engine reads the statement by: a table it names with the session's own
    // database reads as its bare name ([`crate::mysql_names::within_own_database`]). The session's
    // database is asked once a session, and only where the statement names a database; until it is
    // answered, the first round reads the text as written.
    let prefixes = crate::mysql_names::database_prefixes(&rewritten.sql, dialect.options());
    let current = match prefixes.is_empty() {
        true => Some(None),
        false => host.query(crate::mysql_names::CURRENT_DATABASE_QUERY, Vec::new(), Scope::Session).map(|rows| rows.ok().and_then(|rows| crate::mysql_names::Current::of(&rows))),
    };
    let reading = match &current {
        Some(Some(current)) => crate::mysql_names::within_own_database(&rewritten.sql, &prefixes, current, dialect.options()),
        _ => rewritten.sql.clone(),
    };
    let misread = match text {
        Some(_) => misread(sql, lexed, host),
        None => Some((Some("the server did not say its sql_mode, which decides how it reads this statement's strings and double quotes, so nothing bounds its rows".into()), false)),
    };
    let pipes = match text {
        Some(_) => pipes_are_or(sql, lexed, host),
        None => Some(Ok(true)),
    };
    // The tree as the session reads `||`, as MySQL's default mode reads it (OR) until the session
    // says, which what the statement reads and writes does not turn on. A tree the server would
    // read otherwise still says what kind of statement it is, and nothing more.
    // A tree only IGNORE_SPACE reads still names the statement and its tables, where [`misread`]
    // keeps its types and rows from being inferred.
    // Beside the tree, whether one that does not read nests deeper than the parse reads.
    let read_as = |dialect: &SessionDialect| {
        let one = |d: &SessionDialect| parse(d, &reading).map(|mut v| if v.len() == 1 { v.pop() } else { None });
        match one(dialect) {
            Ok(Some(statement)) => (Some(statement), false),
            first => match one(&SessionDialect(dialect.0, dialect.1, true)) {
                Ok(Some(statement)) => (Some(statement), false),
                _ => (None, first.is_err_and(|e| e.past_bounds())),
            },
        }
    };
    let (read, past_bounds) = read_as(&dialect);
    let names = crate::mysql_params::names(&rewritten);
    if let Some(statement) = &read {
        crate::mysql_params::prefetch(statement, &names, host);
    }
    let (raw, (misread, ignore_space), pipes, server, _) = (raw?, misread?, pipes?, server?, current?);
    let misread = misread.or_else(|| pipes.clone().err());
    // The tree again where the session reads `||` or a spaced built-in otherwise than the default.
    let session = SessionDialect(dialect.0, !matches!(pipes, Ok(false)), ignore_space);
    let (dialect, read, past_bounds) = if (session.1, session.2) != (dialect.1, dialect.2) {
        let (read, past_bounds) = read_as(&session);
        (session, read, past_bounds)
    } else {
        (dialect, read, past_bounds)
    };
    // What the statement does beside its rows, off the tree as the session reads it, where the engine
    // reads the statement as the server does, and through the views it reads, whatever schema each is
    // of: nothing where it can't be read, as a command's isn't here. Every read after the analysis (its
    // errors, whether it writes nothing, its capabilities) and the host take it from here, the host
    // for a statement refused below too: MySQL folds a comparison before it resolves the names after
    // it, so a prepare it refuses may have run some of the statement.
    let read_does = read.as_ref().filter(|_| misread.is_none() && !matches!(statement, lex::Statement::Command(_))).and_then(|_| crate::does::read(&reading, dialect.options()));
    // From the tree as the session reads the statement, also where it reads some part of it
    // otherwise than the parser (a spaced `count (`): which tables a FROM names does not turn on that.
    let tables = read.as_ref().map(crate::mysql_params::tables);
    let does = match (&read_does, &read, &tables) {
        (Some(read_does), Some(statement), Some(tables)) => match crate::mysql_params::by_their_schema(statement) {
            Some(others) => crate::errors::through_views(read_does.does(kind(Some(statement))), tables, &others, host)?,
            None => None,
        },
        _ => None,
    };
    let refusal = |diagnostic: Diagnostic| Some(Analysis { does: does.clone(), ..crate::analysis::bare(sql, lexed, Dialect::Mysql, vec![diagnostic]) });
    // A statement that nests deeper than the engine reads is the server's to describe alone, which
    // fails nothing, since its types are still sound, but is said on the hover.
    let mut notes = if past_bounds { vec![too_deep_note()] } else { Vec::new() };
    // A JSON_TABLE column that names no collation, where the connection's collation would decide
    // the result (`mysql_json_collation`): refused before the prepare's own error, which can only
    // say that two collations met, and only on some connections.
    // Read as the session reads it, and again with IGNORE_SPACE, as the statement's tree is above.
    let tree = match syntax::mysql::parse_tree_with(&rewritten.sql, dialect.options()) {
        tree if tree.errors.is_empty() => tree,
        _ => syntax::mysql::parse_tree_with(&rewritten.sql, SessionDialect(dialect.0, dialect.1, true).options()),
    };
    let update_reads = crate::mysql_names::update_reads(&tree)
        .into_iter()
        .map(|r| UpdateRead { start: rewritten.to_original(r.start), end: rewritten.to_original(r.end), ..r })
        .collect();
    let expanded = |at: usize| written.iter().any(|&(start, end)| (start..end).contains(&rewritten.to_original(at)));
    let refused = crate::mysql_json_collation::refusals(&tree, &expanded);
    // A statement the engine's grammar does not read is the server's to judge: its own error, or
    // its types from the prepare with a note that its json_table went unchecked.
    if refused.iter().any(|r| r.unread) {
        notes.push("The engine can't read this statement, so it couldn't check its json_table's columns: one of a character type that names no collation takes the connection's, which decides the result wherever its value is compared, sorted, grouped or deduplicated".to_string());
    } else if let Some(r) = refused.into_iter().next() {
        let database = match crate::structured::Server::of(server.as_deref().unwrap_or_default()).collation {
            Some((charset, collation)) if charset.eq_ignore_ascii_case("utf8mb4") => format!(", as `collate {collation}` for the database's"),
            _ => String::new(),
        };
        let message = if r.labels {
            format!("The json_table column `{}` names no collation, so the connection's collation would decide which of its labels a value matches: write a collation after its type{database}", r.column)
        } else {
            format!("The json_table column `{}` names no collation, so the connection's collation would decide the result here: write the collation of what it meets after its type{database}", r.column)
        };
        let (start, end) = (rewritten.to_original(r.start), rewritten.to_original(r.end));
        // Refused as the database refuses a statement: it fails the build, and nothing is typed.
        return refusal(Diagnostic { message, start, length: end.saturating_sub(start).max(1), code: 6, server_code: None });
    }
    let raw = match raw {
        Ok(r) => r,
        Err(e) => {
            // The host reports the server's error number: the message names it as mysql2 does,
            // and the descriptor carries the number.
            let message = match e.code.as_deref().and_then(|code| code.parse().ok()).and_then(error_name) {
                Some(name) => format!("{} ({name})", e.message),
                None => e.message.clone(),
            };
            let message = if matches!(statement, lex::Statement::Command(_)) { lex::refused_command(&message) } else { message };
            let whole = (0, sql.trim_end().len().max(1));
            let (start, length) = placed(sql, &rewritten, &e.message).unwrap_or(whole);
            return refusal(Diagnostic { message, start, length, code: 6, server_code: e.code.clone() });
        }
    };
    // Where the engine's lexer and the server part text from code differently, a placeholder of
    // the one is text to the other: the statement would be typed with a parameter the server
    // does not take, and fail when it runs.
    if raw.params.len() != rewritten.order.len() {
        let message = format!(
            "the server finds {} placeholder(s) in this statement and the engine {}, so the engine does not read its strings and comments as the server does",
            raw.params.len(),
            rewritten.order.len()
        );
        return refusal(Diagnostic { message, start: 0, length: sql.trim_end().len().max(1), code: 1, server_code: None });
    }
    // A command (DDL, a session setting, SHOW, EXPLAIN) has no tree to read: the prepare says what
    // it takes and returns, and nothing says where a column comes from, so each may be NULL. One
    // that returns no rows runs as a write does.
    if let lex::Statement::Command(kind) = statement {
        if raw.columns.is_empty() && MAY_RETURN_ROWS.contains(&kind.as_str()) {
            let message = format!("MySQL does not describe the rows of {} before it runs, so they cannot be typed", kind.to_ascii_uppercase());
            return refusal(Diagnostic { message, start: 0, length: sql.trim_end().len().max(1), code: 10, server_code: None });
        }
        let columns: Vec<Column> = raw
            .columns
            .iter()
            .map(|c| {
                Column::new(c.name.clone(), column_type(c), true)
            })
            .collect();
        let params = lexed
            .params
            .iter()
            .map(|name| {
                let ty = match places.get(name.as_str()).and_then(|&i| raw.params.get(i)) {
                    Some(p) => param_type(p.r#type, p.flags, p.charset),
                    None => Type::unknown(),
                };
                Param::new(name.clone(), ty)
            })
            .collect();
        let cardinality = if columns.is_empty() { Cardinality::None } else { Cardinality::Many };
        // What it does, by its first keywords and its tree.
        let capabilities = crate::capabilities::command(&rewritten.sql, dialect.options());
        return Some(Analysis {
            foreign_key_writes: false,
            kind: Some(StatementKind::of(&kind)),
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
            rewritten: vectors_as_text(rewritten, &raw),
            sql_mode: None,
            style: lexed.style,
            diagnostics: Vec::new(),
            unresolved: Vec::new(),
            structured: Vec::new(),
            errors: None,
            capabilities: Some(capabilities),
            read_only: false,
            notes: Vec::new(),
            tables: None,
            does: None,
            places: Default::default(),
            update_reads: Vec::new(),
        });
    }
    let parsed = if misread.is_some() { None } else { read.clone() };
    // A query with no tree the engine reads, set aside or never parsed: nothing that only the tree
    // shows is known of its columns (below).
    let unread = parsed.is_none() && !matches!(&read, Some(statement) if !matches!(statement, Statement::Query(_)));
    // A parameter as a whole sort or group key is an error; the rest is typed all the same.
    let mut diagnostics = parsed.as_ref().map(|statement| constant_keys(sql, statement, &rewritten)).unwrap_or_default();
    // The parameters the caller may pass null for, which the prepare does not say: each one cast
    // to `nullable(…)`, and the rest by the rules of Postgres and SQLite, read off the tree
    // (`mysql_params`).
    let nullable = match &parsed {
        Some(statement) => crate::mysql_params::nullable(statement, &names, host, marked)?,
        None => crate::mysql_params::Nullable { params: marked.iter().cloned().collect(), refused: Vec::new() },
    };
    // A parameter cast to `nullable(…)` and written whole to a column that refuses null would be
    // refused at run time for the null its type allows: an error at the parameter.
    for (name, table, column) in &nullable.refused {
        let Some(at) = first_use(name) else { continue };
        let written = &sql[at.start..at.end];
        let message = format!("The parameter {written} is cast to nullable(…), but it is written to {table}.{column}, which refuses null: cast it to its type alone.");
        diagnostics.push(Diagnostic { message, start: at.start, length: at.end - at.start, code: crate::structured::CODE, server_code: None });
    }
    let nullable = nullable.params;
    // A placeholder the server types as JSON is bound as its JSON text, which the server reads as
    // a document where it is written whole to a column, cast to JSON, or the document a JSON
    // function reads ([`document_argument`]). Anywhere else (`json_set(doc, '$.name', ?)`,
    // `? member of (…)`, `doc = ?`) the server takes the text for a string, and stores or compares
    // it with its quotes: an error at the parameter, which asks for the cast.
    if let Some(statement) = &parsed {
        const JSON: u32 = 245;
        let whole = crate::mysql_params::written_whole(statement, &names);
        // The statement as it is sent, whose comments the lexer reads as it reads the author's.
        let sent = lex::lex(&rewritten.sql, Dialect::Mysql).map(|l| l.opaque).unwrap_or_default();
        for (i, name) in rewritten.order.iter().enumerate() {
            let Some(&(_, _, start, end)) = rewritten.spans.get(i) else { continue };
            if raw.params.get(i).is_none_or(|p| p.r#type != JSON) || whole.contains(name) || cast_to_json(&rewritten.sql, &sent, start, end) {
                continue;
            }
            let Some(at) = first_use(name) else { continue };
            if document_argument(sql, &lexed.opaque, at.start, at.end) {
                continue;
            }
            let written = &sql[at.start..at.end];
            let cast = if written.starts_with(':') { format!("{written}::json") } else { format!("cast({written} as json)") };
            let message = format!("MySQL takes the parameter {written} as a value here, not as a JSON document, so the JSON text bound for it would be stored or compared as a string: cast it, as in {cast}.");
            diagnostics.push(Diagnostic { message, start: at.start, length: at.end - at.start, code: crate::structured::CODE, server_code: None });
        }
    }
    // A parameter's type from the column it is written to or compared with, where the prepare's
    // says less, and the comments of those columns and of the ones the result columns read
    // (`mysql_params::typed`).
    let typed = match &parsed {
        Some(statement) => crate::mysql_params::typed(statement, &names, host)?,
        None => Default::default(),
    };
    // The table column a result column reads itself, where the prepare's origin is it, with its table.
    let traced = parsed.as_ref().and_then(crate::mysql_params::traced);
    let listed = traced.as_ref().map(|traced| crate::mysql_names::items_at(traced.select, raw.columns.len()));
    let origin_of = |position: usize, c: &crate::api::MysqlColumn| traced.as_ref()?.origin(&typed.tables, listed.as_ref()?.at(position), c);
    // One that reads a key's column bare holds that key's values ([`crate::mysql_ids`]), where its
    // type holds them too.
    let bare = parsed.as_ref().map(|statement| crate::mysql_ids::bare_columns(statement, &raw.columns.iter().map(|c| c.org_name.as_deref().unwrap_or_default()).collect::<Vec<_>>())).unwrap_or_default();
    // The labels of the ENUM and SET columns, the shape of the spatial ones and the documents of the JSON ones, a
    // column reads through derived tables, WITH queries and UNIONs, which the prepare does not give
    // (`mysql_labels`): asked for beside the proof below, not after it, which would add their rounds up.
    let traced_labels = match &parsed {
        // A set operation's own columns have no origin, but a side of it may still read a view.
        Some(Statement::Query(q)) => crate::mysql_labels::columns(q, &raw, Views::asked(host, read.as_ref())?.as_ref(), host, &dialect, 0),
        _ => Some(Vec::new()),
    };
    // What the engine knows of each column being NULL: the server's flags, read where merging
    // could make them wrong with every derived table materialized, and what the engine proves
    // beyond them.
    let proven = match &parsed {
        Some(Statement::Query(q)) => {
            // The views of every schema, which the copy reads through derived tables of their
            // own; asked once for a session.
            let views = Views::asked(host, read.as_ref())?.unwrap_or_default();
            prove(q, Some(&raw), &views, host, &dialect, 0)?
        }
        // An unread query claims no column non-null: the server flags a column of a derived table,
        // a WITH query or a view merged into the null-extended side of an outer join NOT NULL
        // ([`crate::mysql_derived`]), and only the tree says where one stands.
        _ if unread => Arc::new(Proven { flags: vec![false; raw.columns.len()], ..Proven::default() }),
        _ => Arc::new(Proven { flags: raw.columns.iter().map(|c| c.flags & 1 != 0).collect(), ..Proven::default() }),
    };
    // The tables the query reads and the views among them, which its cardinality reads, and whose
    // own calls the flags below may miss.
    let keys = match &parsed {
        Some(statement @ Statement::Query(q)) if !assigns(q) && write(statement).is_none() => catalog(host, q).map(|keys| Keys { rebound: crate::mysql_derived::rebound(q), ..keys }),
        _ => None,
    };
    let mut never_null = proven.never_null(&raw.columns);
    let misflagged = flagged_wrongly(parsed.as_ref(), never_null.len(), keys.as_ref());
    for &position in &misflagged {
        never_null[position] = (false, None);
    }
    // A column of a view may be an expression, which the prepare does not tell from a table's:
    // the views are asked for wherever a column names its table.
    let views: Option<Views> = match raw.columns.iter().any(|c| c.org_table.as_ref().is_some_and(|t| !t.is_empty())) {
        true => Views::asked(host, read.as_ref())?,
        false => Some(Views::default()),
    };
    let typed_as = MysqlDescribe { columns: raw.columns.iter().enumerate().map(|(position, c)| typed_as(c, proven.columns.get(position), views.as_ref()).clone()).collect(), ..raw.clone() };
    let settled = settle(sql, lexed, &rewritten, parsed.as_ref(), &typed_as, views.as_ref());
    // An IF or a CASE that returns a BIT's bytes under another type ([`bit_results`]).
    let bits = match &parsed {
        Some(Statement::Query(q)) => bit_results(q, &raw, views.as_ref(), host)?,
        // In an unread query, any column it computes as a BIT may hold a BIT's digits
        // ([`computed_bit`]), and where it calls IF or CASE, any column of a type such a call over a
        // BIT prepares as may hold the BIT's bytes.
        _ if unread => {
            let branched = branches(sql, lexed);
            raw.columns.iter().enumerate().filter(|(_, c)| !table_column(c, views.as_ref()) && (c.r#type == 16 || branched && matches!(c.r#type, 0 | 4 | 5 | 246))).map(|(i, _)| i).collect()
        }
        _ => Vec::new(),
    };
    // A JSON column a CHECK holds to a JSON Schema: the values the schema lets in.
    let documents = documents(parsed.as_ref(), &raw, host)?;
    // The truth values: what the statement computes as 1 or 0, by the engine's reading of it, and
    // a table's TINYINT(1) or BIT(1) column, by the prepare's.
    let truths = match &parsed {
        Some(Statement::Query(q)) => crate::mysql_shape::truths(q, raw.columns.len()),
        _ => Vec::new(),
    };
    let traced_labels = traced_labels?;
    // The values each column holds, where they are all known.
    let held = match &parsed {
        Some(Statement::Query(q)) => Held::read(raw.columns.len(), |tested| crate::mysql_literals::columns(q, keys.as_ref().unwrap_or(&Keys::default()), tested)),
        _ => Held::default(),
    };
    let columns = raw
        .columns
        .iter()
        .enumerate()
        .map(|(position, c)| {
            let typed_as = &typed_as.columns[position];
            let origin = origin_of(position, c);
            let declared = origin.and_then(|(table, column)| crate::mysql_params::declared(table, column));
            // A table's own column is of its type whatever is bound, narrowed by its definition.
            let ty = settled.get(position).cloned().flatten().unwrap_or_else(|| defined_type(typed_as, views.as_ref(), origin.and_then(|(_, column)| column.charset.as_deref())));
            // What the statement computes as 1 or 0 is a truth value, which MySQL delivers as an
            // integer; a table's TINYINT(1) or BIT(1) column keeps its type, since it holds
            // whatever was stored in it, and a client reads it as a truth value by its name. Any
            // other column one digit or one bit wide is a TINYINT, or bits of no known number.
            let computed = truths.get(position).copied().unwrap_or(false);
            let ty = if computed && !ty.is_json() {
                Type::boolean()
            } else {
                unflagged(typed_as, ty, views.as_ref())
            };
            let (not_null, shape) = never_null[position];
            let ty = match shape.and_then(|i| proven.shaped[i].as_ref()) {
                // A JSON column takes the shape's type; any other keeps the server's.
                Some((shaped_ty, _)) if c.r#type == 245 => Type { label: Some("json".into()), ..crate::mysql_types::document(shaped_ty.clone()) },
                Some(_) => ty,
                None => match (documents.get(position).cloned().flatten(), proven.members.get(position).and_then(Option::as_ref)) {
                    (Some(schema), _) if ty.is_json() && ty.schema().is_none() => ty.with_document(Some(&schema)),
                    // A member of such a column: what the schema holds there.
                    (_, Some(found)) => member_type(ty, found),
                    _ => ty,
                },
            };
            // The prepare names an ENUM or a SET column without its labels, and a spatial one as any
            // geometry. A column of another kind than the catalog's is a TEMPORARY table's.
            let told = declared.filter(|declared| matches!((&ty.kind, &declared.kind), (TyKind::Geometry(_), TyKind::Geometry(_))) || ty.label == declared.label && matches!(ty.label.as_deref(), Some("enum" | "set")));
            // A document whose values the server may flag wrongly is any JSON, as the shape of one is.
            let traced = traced_labels.get(position).cloned().flatten().filter(|ty| !matches!(ty.kind, TyKind::JsonEncoded(_)) || !misflagged.contains(&position));
            let ty = traced.or(told).unwrap_or(ty);
            let ty = if bits.contains(&position) { Type::unknown() } else { ty };
            let (ty, whole) = held.narrow(position, &ty).unwrap_or((ty, None));
            let identity = origin.filter(|_| bare.get(position) == Some(&true)).and_then(|(table, column)| crate::mysql_ids::key(table, column)).filter(|(_, family)| family.holds(ty.base())).map(|(key, _)| key);
            Column { identity, whole, comment: origin.and_then(|(_, column)| column.comment()), ..Column::new(c.name.clone(), ty, !not_null) }
        })
        .collect();
    // A parameter MySQL types from a NULL beside it has NULL's type, a binary string, which says
    // nothing of the value: each driver then returns what it reaches as text or as bytes by how it
    // sends the value. Nothing types it, so it is an error at the parameter ([`typed_by_null`]).
    let by_null = typed_by_null(&rewritten.sql, &raw, &dialect, host);
    let written = written_types(&typed, host)?;
    let by_null = by_null?;
    // Nothing types one that is all a MIN or a MAX has to take its type from either.
    let extremes = parsed.as_ref().map(|statement| crate::mysql_params::untyped_extremes(statement, &names)).unwrap_or_default();
    for name in &lexed.params {
        let Some(&i) = places.get(name.as_str()) else { continue };
        let Some(at) = first_use(name) else { continue };
        // The author's placeholder may take in the `::type` written on it.
        let written = sql[at.start..at.end].split("::").next().unwrap_or_default().trim_end();
        let message = if by_null.contains(&i) {
            format!("MySQL types {written} from the NULL beside it, or the one a CASE with no ELSE gives, as a binary string, so whether what it reaches comes back as text or as bytes depends on how the driver sends the value: cast it, as in CAST({written} AS CHAR) or CAST({written} AS BINARY).")
        } else if extremes.contains(name) {
            format!("MySQL takes the type of the MIN or MAX around {written} from parameters alone, so it has none, and text may come back as 0: cast it, as in CAST({written} AS CHAR) or CAST({written} AS SIGNED).")
        } else {
            continue;
        };
        diagnostics.push(Diagnostic { message, start: at.start, length: written.len().max(1), code: 6, server_code: None });
    }
    // The first `?` a name binds carries the server's type for it.
    let params = lexed
        .params
        .iter()
        .map(|name| {
            let index = places.get(name.as_str()).copied();
            let described = index.and_then(|i| raw.params.get(i));
            let ty = described.map_or_else(Type::unknown, |p| param_type(p.r#type, p.flags, p.charset));
            // Only an integer or a BIT context is narrowed: those are the ones the prepare describes alike for every column. So are
            // an ENUM's and a SET's, which the prepare describes as a string, the text a label and members are bound as.
            let labelled = |t: &Type| matches!(&t.kind, TyKind::Array(a) if a.distinct) || matches!(&t.kind, TyKind::Enum(_) | TyKind::Literal(_));
            let ty = match (described, typed.types.get(name)) {
                (Some(p), Some(column)) if matches!(p.r#type, 1 | 2 | 3 | 8 | 9 | 13 | 16) && !matches!(column.kind, TyKind::Instant(_)) => column.clone(),
                (Some(p), Some(column)) if labelled(column) && matches!(p.r#type, 15 | 253 | 254) => column.clone(),
                // So is a spatial column's shape and SRID, which the prepare describes as any geometry.
                (Some(_), Some(column)) if matches!(column.kind, TyKind::Geometry(_)) && matches!(ty.kind, TyKind::Geometry(_)) => column.clone(),
                // And so is a TIMESTAMP, which it describes as a DATETIME, but for one cast to another type.
                (Some(_), Some(column)) if matches!(column.kind, TyKind::Instant(_)) && matches!(ty.kind, TyKind::DateTime(_)) => column.clone(),
                _ => ty,
            };
            // Written bare and whole to a column, it takes the column's definition, which the prepare
            // leaves out: `decimal(10,2)`'s precision and scale, `varchar(20)`'s size. The server
            // rounds what `decimal(10,2)` can't hold and refuses or cuts a longer string, so the
            // column's type is the stricter one, never the looser.
            let ty = match written.get(name) {
                Some(column) if !typed.types.contains_key(name) && column.kind.name() == ty.kind.name() => column.clone(),
                _ => ty,
            };
            let ty = if index.is_some_and(|i| by_null.contains(&i)) || extremes.contains(name) { Type::unknown() } else { ty };
            // One written whole to a JSON column a CHECK holds to a JSON Schema takes the values it lets in.
            let (stored, document) = typed.documents.get(name).filter(|_| ty.is_json()).cloned().unzip();
            let ty = ty.with_document(document.flatten().as_ref());
            let identity = typed.identities.get(name).filter(|(_, family)| family.holds(ty.base())).map(|(key, _)| key.clone());
            Param { identity, nullable: nullable.contains(name), comment: typed.comments.get(name).cloned(), stored, ..Param::new(name.clone(), ty) }
        })
        .collect();
    let kind = kind(read.as_ref());
    let (cardinality, reason) = match &parsed {
        // Its rows go into variables or a file: it returns none.
        // MySQL has no RETURNING: a write returns no rows, a WITH-led one too ([`write`]).
        Some(statement) if write(statement).is_some() => (Cardinality::None, None),
        Some(Statement::Query(q)) if assigns(q) => (Cardinality::None, None),
        Some(Statement::Query(q)) => cardinality(q, keys.as_ref()?),
        Some(_) => (Cardinality::Many, Some("only a SELECT is proven".into())),
        // MySQL has no RETURNING: a write returns no rows however the server reads it.
        None if read.as_ref().and_then(write).is_some() => (Cardinality::None, None),
        // A prepare with no columns is a statement with no result set: a write the engine's
        // parser does not read (`delete t1, t2 from …`, `update t1, t2 set …`) or a SELECT whose
        // rows go into variables or a file (`select … into @n`), and it returns no rows. Not a
        // `CALL`, which prepares with no columns and returns whatever result sets the procedure
        // makes: only a statement that opens with a write or a SELECT.
        None if raw.columns.is_empty() && opens_without_result_sets(&rewritten.sql) => (Cardinality::None, None),
        None => (Cardinality::Many, Some(misread.unwrap_or_else(|| "the engine could not parse the statement, so nothing bounds its rows".into()))),
    };
    let targets = read.as_ref().and_then(result_targets);
    // A lock anywhere in the statement, a subquery's too, locks rows before a query around it filters
    // them; a statement whose locks the reading could not give takes no clauses.
    let locks = read_does.as_ref().map(|read| read.locks);
    let rewritten = vectors_as_text(rewritten, &raw);
    let mut analysis = Analysis {
        foreign_key_writes: false,
        kind,
        comment: None,
        params,
        columns,
        cardinality,
        cardinality_reason: reason,
        key: None,
        unique: Vec::new(),
        order: Vec::new(),
        ordered: false,
        outer: match (&parsed, locks) {
            (Some(statement @ Statement::Query(q)), Some(locks)) if write(statement).is_none() => Some(reylo_engine_core::api::Outer { lock: locks || outer(q).lock, ..outer(q) }),
            _ => None,
        },
        value: false,
        rewritten,
        sql_mode: None,
        style: lexed.style,
        diagnostics,
        unresolved: Vec::new(),
        structured: Vec::new(),
        errors: None,
        // A table named by its schema is one the walk of the catalog does not reach.
        capabilities: read.as_ref().filter(|r| crate::mysql_params::reads_by_schema(r)).map(|_| crate::capabilities::by_schema()),
        read_only: false,
        notes,
        tables,
        does,
        places: Default::default(),
        update_reads,
    };
    crate::analysis::names(sql, Dialect::Mysql, &mut analysis, targets.as_deref(), &|_| None);
    Some(analysis)
}

/// The JSON functions whose first argument is the document they read, and those whose every
/// argument is one: a string given there is parsed as JSON, so a parameter's JSON text is the
/// document it writes. Measured on MySQL 8.4, each against the same call with the parameter cast
/// to JSON; the value arguments of `json_set`, `json_insert`, `json_replace`, `json_array_append`
/// and `json_array_insert` are none, and neither is either side of a comparison.
const DOCUMENT_FIRST: &[&str] = &[
    "json_set", "json_insert", "json_replace", "json_array_append", "json_array_insert", "json_remove", "json_search", "json_extract", "json_contains", "json_contains_path", "json_keys", "json_length", "json_depth",
    "json_type", "json_valid", "json_pretty", "json_storage_size", "json_schema_valid",
];
const DOCUMENT_EVERY: &[&str] = &["json_merge_patch", "json_merge_preserve", "json_overlaps"];

/// Whether the placeholder at `start..end` of the statement as written is, under any parentheses
/// of its own, an argument a JSON function reads as a document ([`DOCUMENT_FIRST`],
/// [`DOCUMENT_EVERY`]), or the array of a `MEMBER OF`. By the lexer's reading, with the blanks and
/// comments between words left out, and what it skipped as strings and names (`opaque`) read as
/// no part of the call: the call is the one whose `(` encloses the placeholder, named with no
/// schema, as a built-in is (MySQL reads a blank before a JSON function's parenthesis as none).
/// Anything this does not read is no document.
fn document_argument(sql: &str, opaque: &[(usize, usize)], start: usize, end: usize) -> bool {
    let bytes = sql.as_bytes();
    let (mut start, mut end) = (start, end);
    // Out of parentheses that hold the placeholder alone: `json_extract((?), …)`.
    loop {
        let (before, after) = (lex::before_blank(sql, start, opaque), lex::past_blank(sql, end, opaque));
        let own = before > 0 && bytes[before - 1] == b'(' && bytes.get(after) == Some(&b')') && {
            let outer = lex::before_blank(sql, before - 1, opaque);
            outer == 0 || matches!(bytes[outer - 1], b'(' | b',')
        };
        if !own {
            break;
        }
        (start, end) = (before - 1, after + 1);
    }
    let (before, after) = (lex::before_blank(sql, start, opaque), lex::past_blank(sql, end, opaque));
    if before == 0 || !matches!(bytes[before - 1], b'(' | b',') || !matches!(bytes.get(after), Some(b',' | b')')) {
        return false;
    }
    // Back to the `(` that opens the call, over the arguments before this one.
    let (mut i, mut depth, mut index) = (before, 0usize, 0usize);
    let open = loop {
        if i == 0 {
            return false;
        }
        i -= 1;
        if let Some(&(from, _)) = opaque.iter().find(|&&(from, to)| from <= i && i < to) {
            i = from;
            continue;
        }
        match bytes[i] {
            b')' => depth += 1,
            b'(' if depth == 0 => break i,
            b'(' => depth -= 1,
            b',' if depth == 0 => index += 1,
            _ => {}
        }
    };
    // The word that ends where the text before `at` does, and where it starts.
    let word_before = |at: usize| {
        let e = lex::before_blank(sql, at, opaque);
        let s = sql[..e].trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '_').len();
        (s, sql[s..e].to_ascii_lowercase())
    };
    // `value member of (array)`: the array is a document.
    let (of_start, of) = word_before(open);
    if of == "of" && word_before(of_start).1 == "member" {
        return index == 0;
    }
    let (name_start, name) = word_before(open);
    if bytes.get(lex::before_blank(sql, name_start, opaque).wrapping_sub(1)) == Some(&b'.') {
        return false;
    }
    (index == 0 && DOCUMENT_FIRST.contains(&name.as_str())) || DOCUMENT_EVERY.contains(&name.as_str())
}

/// Whether the placeholder at `start..end` of the statement is, whole, the operand of a cast to
/// JSON, under any parentheses: `CAST(? AS JSON)` or `CONVERT(?, JSON)` around it, or the span
/// itself where it is the whole of what a `::json` cast compiled to, which a cast parameter's is:
/// `CAST(? AS JSON)`, and `JSON_COMPACT(?)` on MariaDB. Blanks and comments between its words are
/// none (`opaque` is the lexer's reading of `sql`).
fn cast_to_json(sql: &str, opaque: &[(usize, usize)], start: usize, end: usize) -> bool {
    let name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let own = sql[start..end].to_ascii_uppercase();
    if (own.starts_with("CAST(") && own.ends_with(" AS JSON)")) || own.starts_with("JSON_COMPACT(") {
        return true;
    }
    let bytes = sql.as_bytes();
    let (mut before, mut after) = (lex::before_blank(sql, start, opaque), lex::past_blank(sql, end, opaque));
    while before > 0 && bytes[before - 1] == b'(' {
        before = lex::before_blank(sql, before - 1, opaque);
    }
    while bytes.get(after) == Some(&b')') {
        after = lex::past_blank(sql, after + 1, opaque);
    }
    // The word that ends at `e`, and the one that starts at `s`.
    let ends = |e: usize, word: &str| e >= word.len() && sql.is_char_boundary(e - word.len()) && sql[e - word.len()..e].eq_ignore_ascii_case(word) && !sql[..e - word.len()].ends_with(name);
    let starts = |s: usize, word: &str| sql.get(s..s + word.len()).is_some_and(|w| w.eq_ignore_ascii_case(word)) && !sql[s + word.len()..].starts_with(name);
    let json_after = |s: usize| starts(lex::past_blank(sql, s, opaque), "json");
    (ends(before, "cast") && starts(after, "as") && json_after(after + 2)) || (ends(before, "convert") && bytes.get(after) == Some(&b',') && json_after(after + 1))
}

/// How a query writes its result columns: its select list, the first arm's of a set operation, whose
/// names are the result's. `None` for any statement but a query, which has none on MySQL.
fn result_targets(statement: &Statement) -> Option<Vec<ResultTarget>> {
    fn body(set: &SetExpr) -> Option<Vec<ResultTarget>> {
        match set {
            SetExpr::Select(s) => Some(s.projection.iter().map(item).collect()),
            SetExpr::Query(q) => body(&q.body),
            SetExpr::SetOperation { left, .. } => body(left),
            // `values row(1, 2)`: named column_0 and column_1 by the server.
            SetExpr::Values(values) => Some(vec![ResultTarget::Unnamed(None); values.rows.first()?.len()]),
            SetExpr::Table(_) => Some(vec![ResultTarget::Star]),
            _ => None,
        }
    }
    fn item(item: &SelectItem) -> ResultTarget {
        match item {
            SelectItem::UnnamedExpr(e) if read_as_it_is(e) => ResultTarget::Named,
            SelectItem::UnnamedExpr(_) => ResultTarget::Unnamed(None),
            SelectItem::ExprWithAlias { .. } | SelectItem::ExprWithAliases { .. } => ResultTarget::Named,
            SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..) => ResultTarget::Star,
        }
    }
    // Whether the words read as a column.
    fn read_as_it_is(e: &Expr) -> bool {
        match e {
            Expr::Identifier(i) => names_column(i),
            Expr::CompoundIdentifier(parts) => parts.first().is_none_or(|p| p.quote_style.is_some() || !p.value.starts_with('@')),
            Expr::Nested(e) => read_as_it_is(e),
            _ => false,
        }
    }
    match statement {
        Statement::Query(q) => body(&q.body),
        _ => None,
    }
}

/// How deep in derived tables the engine reads a derived table's columns: each level is a round
/// of prepares after the one inside it.
const MAX_DERIVED_DEPTH: usize = 3;

/// How many derived tables and WITH queries of one query the engine reads the columns of; past
/// it, none.
const MAX_DERIVED: usize = 8;

/// What the engine knows of a query's result columns being NULL ([`prove`]).
#[derive(Debug, Default)]
struct Proven {
    /// The prepare the flags are read from.
    columns: Vec<crate::api::MysqlColumn>,
    /// Each column's NOT NULL flag, by position.
    flags: Vec<bool>,
    /// The columns the engine proves never NULL beyond the flags, by position.
    not_null: Vec<usize>,
    /// Per result column, the JSON shape its projection item builds: the type, and whether never
    /// NULL.
    shaped: Vec<Option<(Type, bool)>>,
    /// Per result column, what its projection item finds where it reads a member of a JSON column a
    /// CHECK holds to a JSON Schema ([`member_found`]).
    members: Vec<Option<Found>>,
    /// The columns that read a row where the query may have none to read ([`rowless`]), by
    /// position: NULL there, whatever the WHERE, the shapes and the probes say.
    rowless: Vec<usize>,
    /// Whether the server's flags hold for those columns: it knows the query for an aggregate
    /// before it flags them.
    rowless_flagged: bool,
}

impl Proven {
    /// Per column: whether it is never NULL, and the column whose shape it takes, its own where it
    /// has one. A constructor never returns SQL NULL, whatever the server's flag says; an aggregate
    /// over no rows does, unless guarded.
    fn never_null(&self, columns: &[crate::api::MysqlColumn]) -> Vec<(bool, Option<usize>)> {
        columns
            .iter()
            .enumerate()
            .map(|(position, _)| {
                let flag = self.flags.get(position).copied().unwrap_or(false);
                let found = self.members.get(position).and_then(Option::as_ref).is_some_and(|found| found.certain);
                let not_null = flag || self.not_null.contains(&position) || found;
                // A column that reads a row the query may not have keeps the server's flag, where
                // that holds, and nothing proven without the statement's aggregate.
                let rowless = self.rowless.contains(&position);
                let kept = flag && self.rowless_flagged;
                match self.shaped.get(position).and_then(Option::as_ref) {
                    Some(_) if rowless => (kept, None),
                    Some((_, non_null)) => (not_null || *non_null, Some(position)),
                    None => (if rowless { kept } else { not_null }, None),
                }
            })
            .collect()
    }
}

/// What the server says of a plan's probes: each one's prepare, `None` where it refuses it, with the
/// JSON Schema a CHECK holds each JSON column it reads to, and the text it prepared.
#[derive(Default)]
struct Probed {
    outcomes: Vec<Option<MysqlDescribe>>,
    documents: Vec<Vec<Option<Value>>>,
    texts: Vec<String>,
}

/// What the server says of a value that says its type: `c`, of the query as written, but for a view's column that
/// is a table's own, as `copy`, of the one that reads each view through a derived table, says. That one is of the
/// table's type, as one a derived table hands on is.
fn typed_as<'c>(c: &'c crate::api::MysqlColumn, copy: Option<&'c crate::api::MysqlColumn>, views: Option<&Views>) -> &'c crate::api::MysqlColumn {
    copy.filter(|copy| views.is_some_and(|views| views.holds(c)) && copy.r#type == c.r#type && table_column(copy, views)).unwrap_or(c)
}

/// The copies of a probe that say which of its values may be NULL where the server may merge what an outer join of
/// it, at any depth, nulls ([`crate::mysql_derived::null_extends_merged`]): the one that materializes it all, and the
/// one that leaves each view as it is named, for a probe that names a column through its view's schema. None where
/// the probe is one.
fn unmerged(sql: &str, views: &Views, dialect: &SessionDialect) -> Vec<String> {
    if !sql.contains(" JOIN ") {
        return Vec::new();
    }
    let Some(Statement::Query(q)) = parse(dialect, sql).ok().and_then(|mut read| read.pop()) else { return Vec::new() };
    if !crate::mysql_derived::null_extends_merged(&q, views) {
        return Vec::new();
    }
    let read = q.to_string();
    let mut copies: Vec<String> = [views, &Views::default()].into_iter().filter_map(|views| crate::mysql_derived::materialized(&q, views)).map(|copy| copy.to_string()).collect();
    copies.dedup();
    match copies.iter().position(|copy| *copy == read) {
        Some(at) => copies.truncate(at),
        None => {}
    }
    copies
}

/// Prepare a plan's probes, and whether an answer is still to come. A probe of the copy that materializes what the
/// server would merge says which of its values may be NULL, and the same one with nothing materialized what each is,
/// as a result column's prepare does: a derived table's own column of a BIT the query computes is an integer. The
/// copy is of the probe itself where the statement's own leaves something in it merged, as in a scalar subquery.
fn probe(plan: &crate::mysql_shape::Plan, views: &Views, host: &Host, dialect: &SessionDialect) -> (Probed, bool) {
    let mut probed = Probed::default();
    let mut pending = false;
    for (at, probe) in plan.probes.iter().enumerate() {
        let plain = plan.plain.iter().find(|(given, _)| *given == at).map(|(_, plain)| plain);
        let (mut described, mut outcome) = (&probe.sql, None);
        for form in std::iter::once(probe).chain(plain).flat_map(|probe| std::iter::once(&probe.sql).chain(&probe.wider)) {
            described = form;
            outcome = host.describe(described);
            if !matches!(outcome, Some(Err(_))) {
                break;
            }
        }
        pending |= outcome.is_none();
        let outcome = outcome.and_then(Result::ok);
        let documents = outcome.as_ref().map_or(Some(Vec::new()), |d| {
            let read = parse(dialect, described).ok().and_then(|mut v| if v.len() == 1 { v.pop() } else { None });
            self::documents(read.as_ref(), d, host)
        });
        pending |= documents.is_none();
        probed.documents.push(documents.unwrap_or_default());
        // What the copy of the probe says of NULL, where the probe as it is may say wrong.
        let mut copied = None;
        for copy in unmerged(described, views, dialect) {
            match host.describe(&copy) {
                Some(Ok(d)) if outcome.as_ref().is_some_and(|o| o.columns.len() == d.columns.len()) => copied = Some(d),
                Some(_) => continue,
                None => pending = true,
            }
            break;
        }
        let merged = described.replacen(&crate::mysql_derived::hint(), "", 1);
        let written = match &outcome {
            Some(copy) if merged != *described => match host.describe(&merged) {
                Some(Ok(d)) if d.columns.len() == copy.columns.len() => Some(d),
                Some(_) => None,
                None => {
                    pending = true;
                    None
                }
            },
            _ => None,
        };
        let outcome = match (outcome, written, copied) {
            (Some(outcome), None, None) => Some(outcome),
            (Some(outcome), written, copied) => {
                let (written, copy) = (written.as_ref().unwrap_or(&outcome), copied.as_ref().unwrap_or(&outcome));
                let columns = written.columns.iter().zip(&copy.columns).map(|(c, copy)| crate::api::MysqlColumn { flags: typed_as(c, Some(copy), Some(views)).flags & !1 | copy.flags & 1, ..typed_as(c, Some(copy), Some(views)).clone() }).collect();
                Some(MysqlDescribe { columns, ..outcome })
            }
            (None, ..) => None,
        };
        probed.outcomes.push(outcome);
        probed.texts.push(described.clone());
    }
    (probed, pending)
}

/// What the engine knows of a query's result columns being NULL: the server's flags, from `raw`
/// (or its own prepare where there is none) or, where merging could make them wrong, from the
/// copy that materializes what the server would merge ([`crate::mysql_derived`]); and what it
/// proves beyond them: what the WHERE proves (`mysql_nulls`), the JSON shapes and the scalar
/// subqueries (`mysql_shape`), and its derived tables' and WITH queries' own columns
/// ([`through_derived`]). `depth` is how many derived tables the query is inside.
///
/// Each query is proven with the WITH queries it reads, and each of those with the ones it reads in
/// turn, so a proof once settled is every later one's of the query ([`Host::settled`]). The proof
/// reads the tree, and two trees may print alike (`0x1` and `0x01`), so it is kept beside the tree.
fn prove(q: &Query, raw: Option<&MysqlDescribe>, views: &Views, host: &Host, dialect: &SessionDialect, depth: usize) -> Lazy<Arc<Proven>> {
    host.settled("mysql::prove", &q.to_string(), &(q.clone(), raw.cloned(), views.clone(), *dialect, depth), || prove_here(q, raw, views, host, dialect, depth))
}

/// What the document the column at `position` of a query holds was written from, where its item writes one, by
/// the query's own analysis, which reads one with a name: `None` past the depth a derived table's columns are
/// read at.
pub(crate) fn written(q: &Query, position: usize, views: &Views, host: &Host, dialect: &SessionDialect, depth: usize) -> Lazy<Option<Type>> {
    if depth > MAX_DERIVED_DEPTH {
        return Some(None);
    }
    let mut named = Cow::Borrowed(q);
    if let SetExpr::Select(select) = q.body.as_ref() {
        // Behind no wildcard, the item at the column's place is the column's.
        if let Some(SelectItem::UnnamedExpr(e)) = select.projection.get(position).filter(|_| widths(q).iter().all(|width| *width == Some(1))) {
            let item = SelectItem::ExprWithAlias { expr: e.clone(), alias: ast::Ident::new(format!("reylo_{position}")) };
            if let SetExpr::Select(select) = named.to_mut().body.as_mut() {
                select.projection[position] = item;
            }
        }
    }
    let proven = prove(&named, None, views, host, dialect, depth)?;
    // Not one that reads a row the query may not have, whose values are then NULL.
    let shaped = proven.never_null(&proven.columns).get(position).and_then(|(_, shaped)| *shaped);
    Some(shaped.and_then(|at| proven.shaped[at].clone()).map(|(ty, _)| ty))
}

fn prove_here(q: &Query, raw: Option<&MysqlDescribe>, views: &Views, host: &Host, dialect: &SessionDialect, depth: usize) -> Lazy<Proven> {
    let written = q;
    let mut pending = false;
    let mut materialized = crate::mysql_derived::materialized(q, views);
    let mut outcome = materialized.as_ref().map(|m| host.describe(&m.to_string()));
    // Reading a view through a derived table can break the copy, as where a column is named
    // through the view's schema (`app.v.x`): the copy without that still materializes the derived
    // tables and WITH queries.
    if matches!(outcome, Some(Some(Err(_)))) && !views.is_empty() {
        let without = crate::mysql_derived::materialized(q, &Views::default());
        if without.as_ref().map(Query::to_string) != materialized.as_ref().map(Query::to_string) {
            outcome = without.as_ref().map(|m| host.describe(&m.to_string()));
            materialized = without;
        }
    }
    // A copy the server does not prepare, as a server before SET_VAR would not, leaves the
    // statement's own flags.
    let described: Option<Option<MysqlDescribe>> = match outcome {
        Some(None) => None,
        Some(Some(Ok(d))) if raw.is_none_or(|raw| raw.columns.len() == d.columns.len()) => Some(Some(d)),
        _ => match raw {
            Some(raw) => Some(Some(raw.clone())),
            None => host.describe(&q.to_string()).map(Result::ok),
        },
    };
    let described = match described {
        Some(Some(d)) => Some(d),
        // A query the server does not prepare alone proves nothing.
        Some(None) => return Some(Proven::default()),
        None => {
            pending = true;
            None
        }
    };
    let count = described.as_ref().map(|d| d.columns.len());
    let q_read = materialized.as_ref().unwrap_or(q);
    // The views' own queries, which say whether a test of a view's column proves its row
    // (`mysql_nulls::tracks`): asked where the query reads a view, before anything turns on them.
    let mut definitions = crate::mysql_nulls::Views::over(views);
    if crate::mysql_keys::tables_anywhere(q, None).into_iter().any(|t| views.names(&ast::ObjectName(vec![ast::ObjectNamePart::Identifier(ast::Ident::new(t))]))) {
        let keys = catalog(host, q)?;
        definitions.columns = keys.views.keys().filter_map(|view| Some((view.clone(), keys.columns(view)?))).collect();
        definitions.schema = keys.schema.clone();
        definitions.definitions = keys.views;
    }
    // What the WHERE proves (`mysql_nulls`): the columns it tests, and the statement with the outer
    // joins inner whose null-extended rows it rejects, which every probe below reads in its place.
    // The CHECKs of the query's tables count beside it (`implied`).
    let checked = crate::implied::columns(q, host);
    pending |= checked.is_none();
    definitions.checked = checked.unwrap_or_default();
    let mut not_null: Vec<usize> = crate::mysql_nulls::tested(q, &definitions);
    let reduced: Option<Query> = crate::mysql_nulls::reduce(q_read, &definitions);
    let q: &Query = reduced.as_ref().unwrap_or(q_read);
    // JSON shapes: the constructors' value expressions, prepared as columns of their own statements.
    // Whose an aggregate in a scalar subquery is can turn on the columns of the subquery's
    // tables, which the plan asks for by naming them; the probes are the same either way.
    let mut columns = Default::default();
    let mut plan = crate::mysql_shape::plan(q, &columns);
    if !plan.wanted.is_empty() {
        match table_columns(host, &plan.wanted) {
            Some(found) => {
                columns = found;
                plan = crate::mysql_shape::plan(q, &columns);
            }
            None => pending = true,
        }
    }
    // A member read's column is asked for only where a table it may be read from has a CHECK that
    // holds a column to a JSON Schema, the one thing its probe is for.
    let checked = schema_checked(host, &plan.sources);
    pending |= checked.is_none();
    if checked != Some(true) {
        plan.without_members();
    }
    pending |= read_tests(&mut plan, &definitions, host, dialect).is_none();
    let (mut probed, mut waits) = probe(&plan, views, host, dialect);
    // A probe the server refuses for one column's value is asked again for each column alone.
    if !waits && plan.shared.iter().any(|&i| probed.outcomes[i].is_none()) {
        plan = crate::mysql_shape::plan_apart(q, &columns);
        if checked != Some(true) {
            plan.without_members();
        }
        pending |= read_tests(&mut plan, &definitions, host, dialect).is_none();
        (probed, waits) = probe(&plan, views, host, dialect);
    }
    pending |= waits;
    let Probed { outcomes, documents, texts } = probed;
    // The flags of the statement with its outer joins reduced, by position.
    if let Some(reduced) = &reduced {
        match host.describe(&reduced.to_string()) {
            Some(Ok(d)) if Some(d.columns.len()) == count => not_null.extend(d.columns.iter().enumerate().filter(|(_, c)| c.flags & 1 != 0).map(|(i, _)| i)),
            Some(_) => {}
            None => pending = true,
        }
    }
    // An aggregate whose every group holds a row, a column or a value in the JSON the statement
    // builds: the argument's flag over the rows it aggregates.
    let (asking, own) = plan.asking(q);
    match grouped_flags(&asking, &definitions, host) {
        Some(found) => {
            for i in found {
                if i < own {
                    not_null.push(i);
                } else {
                    plan.never_null.insert(plan.aggregates[i - own].0);
                }
            }
        }
        None => pending = true,
    }
    // A window aggregate over a frame that holds the current row, or a `bin_to_uuid`: the argument's
    // flag there.
    for calls in [crate::mysql_nulls::Calls::Windows, crate::mysql_nulls::Calls::Followed] {
        match following_flags(q, calls, count, &definitions, host) {
            Some(found) => not_null.extend(found),
            None => pending = true,
        }
    }
    // A CASE or an IF whose every branch gives a value that is never NULL in the rows that take it.
    match branch_flags(q, &definitions, host) {
        Some(found) => not_null.extend(found),
        None => pending = true,
    }
    // An `x IN (SELECT …)` whose `x` and whose subquery's values are never NULL.
    match compared_flags(q, count, views, host, dialect, depth) {
        Some(found) => not_null.extend(found),
        None => pending = true,
    }
    // The outer columns' flags without the subquery items' pessimism, by projection position.
    match outer_flags(q, host) {
        Some(found) => not_null.extend(found),
        None => pending = true,
    }
    match through_derived(q, count, views, host, dialect, depth) {
        Some(found) => not_null.extend(found),
        None => pending = true,
    }
    match through_recursive(q, count, views, host, dialect, depth) {
        Some(found) => not_null.extend(found),
        None => pending = true,
    }
    // The columns of the tables the subquery items of an aggregate with no GROUP BY read, which
    // say whether such a subquery reads the row it stands in ([`rowless`]), and of those the
    // queries nested in the select list and the HAVING read, which say whose aggregate a call
    // there is ([`hides_aggregate`]), read as written: the copy reads each view through a derived
    // table, whose columns a wildcard hides.
    let mut tables = rowless_tables(q);
    hides_aggregate(written, &Default::default(), &mut tables);
    tables.sort_unstable();
    tables.dedup();
    let read = match tables {
        tables if tables.is_empty() => Some(Default::default()),
        tables => table_columns(host, &tables),
    };
    if read.is_none() {
        pending = true;
    }
    // The labels of each leaf that is an ENUM or a SET, and the shape of a spatial one, as a result column's.
    let mut labels: Vec<Vec<Option<Type>>> = Vec::with_capacity(texts.len());
    for (at, (sql, outcome)) in texts.iter().zip(&outcomes).enumerate() {
        let probe = outcome.as_ref().zip(parse(dialect, sql).ok().and_then(|mut statements| statements.pop()));
        labels.push(match probe {
            Some((described, Statement::Query(probe))) => match crate::mysql_labels::columns(&probe, described, Some(views), host, dialect, depth) {
                Some(found) => {
                    // A document a derived table hands on is never NULL where its query writes one for every row.
                    if found.iter().flatten().any(|ty| matches!(ty.kind, TyKind::JsonEncoded(_))) {
                        match crate::mysql_derived::materialized(&probe, views).map_or(Some(Vec::new()), |copy| through_derived(&copy, Some(described.columns.len()), views, host, dialect, depth)) {
                            Some(never) => plan.never_null.extend(never.into_iter().map(|column| (at, column))),
                            None => pending = true,
                        }
                    }
                    found
                }
                None => {
                    pending = true;
                    Vec::new()
                }
            },
            _ => Vec::new(),
        });
    }
    if pending {
        return None;
    }
    let described = described.expect("a query described when nothing is pending");
    // What may reach each leaf: a placeholder in a document is the value it is given too. It is read
    // off the text the server prepared, whose tables a placeholder may reach a leaf through.
    let flows: Vec<Vec<u8>> = texts.iter().zip(&outcomes).map(|(sql, outcome)| outcome.as_ref().map(|d| probe_flow(sql, d, dialect)).unwrap_or_default()).collect();
    // The values each leaf holds, where they are all known, by its place in its probe's text, read as a result
    // column's are, under the WHERE of the query it stands in.
    let values: Vec<Vec<crate::mysql_literals::Values>> = if plan.columns.is_empty() {
        Vec::new()
    } else {
        let keys = Keys { rebound: crate::mysql_derived::rebound(q), ..catalog(host, q)? };
        let of = |at: usize, sql: &str| Some(crate::mysql_literals::columns(&read_under(&plan, at, sql, dialect)?, &keys, true)?.0);
        texts.iter().enumerate().map(|(at, sql)| of(at, sql).unwrap_or_default()).collect()
    };
    // Each projection item's shape, in the column the item is.
    let widths = widths(q);
    let mut targets: Vec<Option<(Type, bool)>> = vec![None; widths.len()];
    for (target, shape) in &plan.columns {
        if let Some(slot) = targets.get_mut(*target) {
            *slot = Some(resolve(shape, &Leaves { outcomes: &outcomes, plan: &plan, values: &values, flows: &flows, labels: &labels, documents: &documents, views }, false));
        }
    }
    // Each select item that reads a member of a JSON column: what the column's CHECK holds there.
    let mut members: Vec<Option<Found>> = vec![None; widths.len()];
    for (place, read, nulled) in &plan.member_items {
        if let Some(slot) = members.get_mut(*place) {
            *slot = member_found(read, &outcomes, &documents).map(|found| Found { certain: found.certain && !nulled, ..found });
        }
    }
    let count = described.columns.len();
    let places = crate::analysis::places(&widths, count);
    let shaped = crate::analysis::by_column(targets, &places, count, None);
    let members = crate::analysis::by_column(members, &places, count, None);
    let read = read.unwrap_or_default();
    let hidden = hides_aggregate(written, &read, &mut Vec::new());
    let (rowless, rowless_flagged) = rowless(q, described.columns.len(), &read, hidden);
    Some(Proven { flags: described.columns.iter().map(|c| c.flags & 1 != 0).collect(), columns: described.columns, not_null, shaped, members, rowless, rowless_flagged })
}

/// A probe's text as the engine reads it: under the WHERE of the query its values stand in too
/// ([`crate::mysql_shape::Plan::tested`]), which the server is never asked with, and so never refuses for a name it
/// takes for two columns.
fn read_under(plan: &crate::mysql_shape::Plan, at: usize, sql: &str, dialect: &SessionDialect) -> Option<Query> {
    let Statement::Query(mut probe) = parse(dialect, sql).ok()?.pop()? else { return None };
    let wide = plan.probes.get(at).into_iter().chain(plan.plain.iter().filter(|(given, _)| *given == at).map(|(_, plain)| plain)).any(|probe| probe.wider.as_deref() == Some(sql));
    let tested = plan.tested.get(at).cloned().flatten().and_then(|tested| if wide { crate::mysql_shape::qualified(&tested) } else { Some(tested) });
    if let SetExpr::Select(select) = probe.body.as_mut() {
        select.selection = crate::mysql_branches::all(select.selection.take().into_iter().chain(tested));
    }
    Some(*probe)
}

/// Reads each probe of values as the statement is read under its WHERE, the query's and, in a branch of a CASE or
/// an IF ([`crate::mysql_shape::Plan::plain`]), what holds of a row that takes it: which of its columns that proves
/// never NULL, and in a branch its FROM with the outer joins inner whose null-extended rows take no such branch.
fn read_tests(plan: &mut crate::mysql_shape::Plan, definitions: &crate::mysql_nulls::Views, host: &Host, dialect: &SessionDialect) -> Lazy<()> {
    let mut pending = false;
    for at in 0..plan.tested.len() {
        let branch = plan.plain.iter().any(|(given, _)| *given == at);
        if !branch && plan.tested[at].is_none() {
            continue;
        }
        if let Some(q) = read_under(plan, at, &plan.probes[at].sql, dialect) {
            match crate::implied::columns(&q, host) {
                Some(checked) => plan.never_null.extend(crate::mysql_nulls::tested_by(&q, definitions, &checked).into_iter().map(|column| (at, column))),
                None => pending = true,
            }
        }
        let probe = &mut plan.probes[at];
        for sql in std::iter::once(&mut probe.sql).chain(probe.wider.as_mut()).filter(|_| branch) {
            let Some(Statement::Query(q)) = parse(dialect, sql).ok().and_then(|mut read| read.pop()) else { continue };
            if let Some(reduced) = crate::mysql_nulls::reduce(&q, definitions) {
                *sql = reduced.to_string();
            }
        }
    }
    (!pending).then_some(())
}

/// The positions of the columns that are a CASE with an ELSE or an IF ([`crate::mysql_branches`]) whose
/// every value is never NULL in the rows that take its branch: by the server's flag for it over the
/// statement's own rows, or by what holds in the branch, as the statement's WHERE proves what it selects.
/// The server flags the whole by the values alone. None under a ROLLUP, whose summary rows hold NULL in
/// one column and not another.
fn branch_flags(q: &Query, definitions: &crate::mysql_nulls::Views, host: &Host) -> Lazy<Vec<usize>> {
    let SetExpr::Select(select) = q.body.as_ref() else { return Some(Vec::new()) };
    let widths = widths(q);
    if crate::mysql_nulls::rolls_up(&select.group_by) || widths.contains(&None) {
        return Some(Vec::new());
    }
    let values = |item| crate::mysql_branches::values(item_expr(item)?).filter(|values| values.iter().all(|(value, _)| crate::mysql_branches::reads_one_row(value)));
    let mut left = crate::mysql_branches::MAX;
    let items: Vec<(usize, Vec<(&Expr, Vec<Expr>)>)> = select.projection.iter().enumerate().filter_map(|(i, item)| {
        let values = values(item)?;
        left = left.checked_sub(values.len())?;
        Some((i, values))
    }).collect();
    if items.is_empty() {
        return Some(Vec::new());
    }
    let values = crate::mysql_branches::reading(q, items.iter().flat_map(|(_, branches)| branches.iter().map(|(value, _)| *value)), &[]);
    let described = host.describe(&values.to_string());
    let mut pending = described.is_none();
    let described = described.and_then(Result::ok);
    let (mut at, mut found) = (0, Vec::new());
    for (i, branches) in &items {
        let mut never_null = true;
        for (value, given) in branches {
            let flagged = |columns: &[crate::api::MysqlColumn], at: usize| columns.get(at).is_some_and(|c| c.flags & 1 != 0);
            if !described.as_ref().is_some_and(|d| flagged(&d.columns, at)) && never_null {
                let branch = crate::mysql_branches::reading(q, [*value], given);
                never_null = match crate::implied::columns(&branch, host) {
                    None => {
                        pending = true;
                        true
                    }
                    Some(checked) => crate::mysql_nulls::tested_by(&branch, definitions, &checked).contains(&0) || match crate::mysql_nulls::reduce(&branch, definitions).map(|reduced| host.describe(&reduced.to_string())) {
                        Some(None) => {
                            pending = true;
                            true
                        }
                        Some(Some(Ok(d))) => flagged(&d.columns, 0),
                        _ => false,
                    },
                };
            }
            at += 1;
        }
        found.extend(never_null.then_some(*i));
    }
    (!pending).then_some(found)
}

/// The columns of `q` that are `x IN (SELECT …)`, or `x op ANY` or `ALL (SELECT …)`, under a NOT or not, and
/// never NULL, by position. MySQL flags every one as nullable. It is true or false over no rows, and NULL only
/// where a comparison of `x` with a value of the subquery is: what a query of that comparison over `q`'s rows
/// and the subquery's says. Over an INTERSECT or an EXCEPT, it is NULL beside a NULL of any of its
/// SELECTs, which the values they leave don't show.
fn compared_flags(q: &Query, count: Option<usize>, views: &Views, host: &Host, dialect: &SessionDialect, depth: usize) -> Lazy<Vec<usize>> {
    const ARM: &str = "reylo_arm";
    // The subquery's column beside the statement's own, whose bare names still read theirs.
    const VALUE: &str = "reylo_value";
    fn compared(e: &Expr) -> Option<(&Expr, ast::BinaryOperator, &Query)> {
        match e {
            Expr::Nested(e) | Expr::UnaryOp { op: ast::UnaryOperator::Not, expr: e } => compared(e),
            Expr::InSubquery { expr, subquery, .. } => Some((expr, ast::BinaryOperator::Eq, subquery)),
            Expr::AnyOp { left, compare_op, right, .. } | Expr::AllOp { left, compare_op, right } => match right.as_ref() {
                Expr::Subquery(subquery) => Some((left, compare_op.clone(), subquery)),
                _ => None,
            },
            _ => None,
        }
    }
    fn united(body: &SetExpr) -> bool {
        match body {
            SetExpr::SetOperation { left, op, right, .. } => *op == ast::SetOperator::Union && united(left) && united(right),
            SetExpr::Query(q) => united(&q.body),
            _ => true,
        }
    }
    let SetExpr::Select(select) = q.body.as_ref() else { return Some(Vec::new()) };
    let widths = widths(q);
    if depth >= MAX_DERIVED_DEPTH || crate::mysql_nulls::rolls_up(&select.group_by) || widths.len() != select.projection.len() {
        return Some(Vec::new());
    }
    let places = crate::analysis::places(&widths, count?);
    let mut pending = false;
    let mut found = Vec::new();
    for (item, place) in select.projection.iter().zip(places) {
        let Some((x, op, subquery)) = item_expr(item).and_then(compared).filter(|(x, _, subquery)| crate::mysql_branches::reads_one_row(x) && united(&subquery.body)) else { continue };
        let value = Expr::CompoundIdentifier(vec![ast::Ident::new(ARM), ast::Ident::new(VALUE)]);
        let comparison = Expr::BinaryOp { left: Box::new(Expr::Nested(Box::new(x.clone()))), op, right: Box::new(value) };
        let mut probe = crate::mysql_branches::reading(q, [&comparison], &[]);
        let SetExpr::Select(select) = probe.body.as_mut() else { continue };
        let alias = ast::TableAlias { explicit: true, name: ast::Ident::new(ARM), columns: vec![ast::TableAliasColumnDef::from_name(VALUE)], at: None };
        let relation = TableFactor::Derived { lateral: true, subquery: Box::new(subquery.clone()), alias: Some(alias), sample: None };
        select.from.push(TableWithJoins { relation, joins: Vec::new() });
        match prove(&probe, None, views, host, dialect, depth + 1) {
            Some(proven) => found.extend(place.map(|place| place.start).filter(|_| proven.never_null(&proven.columns).first().is_some_and(|(never, _)| *never))),
            None => pending = true,
        }
    }
    (!pending).then_some(found)
}

/// Whether a CHECK of one of the tables the probes of member reads' columns read
/// ([`crate::mysql_shape::Plan::sources`]) holds a column to a JSON Schema: elsewhere a column's
/// schema is none, and its probe is left unasked.
fn schema_checked(host: &Host, sources: &[Vec<String>]) -> Lazy<bool> {
    let tables = crate::mysql_tables::of(host, sources.iter().flatten())?;
    let checked = tables.iter().flat_map(|table| &table.checks).any(|clause| !check_documents(clause).is_empty());
    Some(checked)
}

/// The result columns, by position, that read a row in a query that returns one where there is
/// none: an aggregate with no GROUP BY returns its one row over no rows too, with NULL in every
/// column outside an aggregate's call and in every subquery that reads the row it stands in. What
/// the engine proves beyond the server's flags reads statements of its own, without the aggregate
/// (the WHERE's tests, a constructor's values, a subquery over its own FROM), and holds for rows
/// that are there. An item that calls the aggregate itself, with no subquery, is prepared with it
/// wherever it is prepared, and is none of these. Every column where a wildcard hides which is
/// which.
///
/// Beside the positions, whether the server's own flags hold for them: it flags such a column
/// nullable where the select list or the HAVING calls the aggregate itself, which it knows before
/// it reads any column. An outer query's aggregate in a subquery's WHERE it finds only on reading
/// that subquery, and the columns before it keep the flags of a query that is no aggregate; so
/// does one in a subquery's select list (`hidden`, [`hides_aggregate`]).
fn rowless(q: &Query, width: usize, columns: &crate::mysql_shape::Columns, hidden: bool) -> (Vec<usize>, bool) {
    let SetExpr::Select(s) = q.body.as_ref() else { return (Vec::new(), false) };
    if !lone_aggregate(s) && !hidden {
        return (Vec::new(), false);
    }
    let flagged = s.having.as_ref().is_some_and(has_aggregate) || s.projection.iter().filter_map(item_expr).any(has_aggregate) || windows_aggregate(s, has_aggregate);
    if s.projection.len() != width || s.projection.iter().any(|i| item_expr(i).is_none()) {
        return ((0..width).collect(), flagged);
    }
    let reads = |e: &Expr| reads_row(e, columns) && !(has_aggregate(e) && !holds_subquery(e));
    (s.projection.iter().enumerate().filter(|(_, i)| item_expr(i).is_some_and(reads)).map(|(i, _)| i).collect(), flagged)
}

pub(crate) fn item_expr(item: &SelectItem) -> Option<&Expr> {
    match item {
        SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => Some(e),
        _ => None,
    }
}

/// Whether a SELECT is an aggregate with no GROUP BY: its select list, its HAVING or a window it
/// names calls one, or a subquery's WHERE there does, where an aggregate is an outer query's
/// ([`calls_aggregate`]).
/// An aggregate in an ORDER BY alone is an error.
pub(crate) fn lone_aggregate(s: &Select) -> bool {
    matches!(&s.group_by, GroupByExpr::Expressions(keys, modifiers) if keys.is_empty() && modifiers.is_empty())
        && (windows_aggregate(s, calls_aggregate) || s.having.as_ref().is_some_and(calls_aggregate) || s.projection.iter().filter_map(item_expr).any(calls_aggregate))
}

/// Whether the PARTITION BY or ORDER BY of a window a SELECT's select list or WINDOW clause
/// writes calls an aggregate, as `aggregates` reads one, which is the query's own: a window is
/// computed over the query's groups (`row_number() over (order by count(*))`).
fn windows_aggregate(s: &Select, aggregates: fn(&Expr) -> bool) -> bool {
    let spec_aggregates = |spec: &ast::WindowSpec| spec.partition_by.iter().chain(spec.order_by.iter().map(|o| &o.expr)).any(aggregates);
    fn specs<'e>(e: &'e Expr, out: &mut Vec<&'e ast::WindowSpec>) {
        if let Expr::Function(f) = e {
            if let Some(ast::WindowType::WindowSpec(spec)) = &f.over {
                out.push(spec);
            }
            for arg in call_args(f).0 {
                specs(arg, out);
            }
        }
        operands(e).into_iter().flatten().for_each(|x| specs(x, out));
    }
    let mut inline = Vec::new();
    for e in s.projection.iter().filter_map(item_expr) {
        specs(e, &mut inline);
    }
    inline.into_iter().any(spec_aggregates) || s.named_window.iter().any(|w| matches!(&w.1, ast::NamedWindowExpr::WindowSpec(spec) if spec_aggregates(spec)))
}

/// The subqueries an expression holds, outside any subquery of them: scalar ones, EXISTS, IN and a
/// call's.
pub(crate) fn subqueries<'e>(e: &'e Expr, out: &mut Vec<&'e Query>) {
    match e {
        Expr::Subquery(q) | Expr::Exists { subquery: q, .. } => out.push(&**q),
        Expr::InSubquery { expr, subquery, .. } => {
            out.push(&**subquery);
            subqueries(expr, out);
        }
        Expr::Function(f) => match &f.args {
            ast::FunctionArguments::Subquery(q) => out.push(&**q),
            _ => call_args(f).0.into_iter().for_each(|a| subqueries(a, out)),
        },
        _ => operands(e).into_iter().flatten().for_each(|x| subqueries(x, out)),
    }
}

/// The tables, each read alone and by its bare name, of the subqueries among the select items of
/// an aggregate with no GROUP BY.
fn rowless_tables(q: &Query) -> Vec<String> {
    let SetExpr::Select(s) = q.body.as_ref() else { return Vec::new() };
    if !lone_aggregate(s) {
        return Vec::new();
    }
    let mut found = Vec::new();
    for e in s.projection.iter().filter_map(item_expr) {
        subqueries(e, &mut found);
    }
    let mut tables: Vec<String> = Vec::new();
    for sub in found {
        let SetExpr::Select(inner) = sub.body.as_ref() else { continue };
        for t in &inner.from {
            if let TableFactor::Table { name, args: None, .. } = &t.relation {
                if let [ast::ObjectNamePart::Identifier(table)] = name.0.as_slice() {
                    if !tables.contains(&table.value) {
                        tables.push(table.value.clone());
                    }
                }
            }
        }
    }
    tables
}

/// A call's arguments that are expressions, and whether every argument is one.
pub(crate) fn call_args(f: &ast::Function) -> (Vec<&Expr>, bool) {
    match &f.args {
        ast::FunctionArguments::None => (Vec::new(), true),
        ast::FunctionArguments::List(list) => {
            let read: Vec<&Expr> = list
                .args
                .iter()
                .filter_map(|a| match a {
                    FunctionArg::Unnamed(FunctionArgExpr::Expr(x)) | FunctionArg::Named { arg: FunctionArgExpr::Expr(x), .. } | FunctionArg::ExprNamed { arg: FunctionArgExpr::Expr(x), .. } => Some(x),
                    _ => None,
                })
                .collect();
            let whole = read.len() == list.args.len();
            (read, whole)
        }
        ast::FunctionArguments::Subquery(_) => (Vec::new(), false),
    }
}

/// The expressions a call's clauses compute (`group_concat(x order by y separator ',')`); `None`
/// where it has one MySQL does not write.
pub(crate) fn clause_exprs(f: &ast::Function) -> Option<Vec<&Expr>> {
    let ast::FunctionArguments::List(list) = &f.args else { return Some(Vec::new()) };
    let mut out = Vec::new();
    for clause in &list.clauses {
        match clause {
            ast::FunctionArgumentClause::OrderBy(keys) => out.extend(keys.iter().map(|key| &key.expr)),
            ast::FunctionArgumentClause::Separator(_) | ast::FunctionArgumentClause::Using(_) | ast::FunctionArgumentClause::JsonReturningClause(_) => {}
            _ => return None,
        }
    }
    Some(out)
}

/// Whether an expression calls an aggregate that is its query's: one at this level, not under
/// OVER, or one in the WHERE of a subquery, which can only be an outer query's. An aggregate in a
/// subquery's own select list is taken for the subquery's. Every form MySQL writes is walked; a
/// part the walk does not read counts by its text, an aggregate's name anywhere in it.
pub(crate) fn calls_aggregate(e: &Expr) -> bool {
    let hidden = |q: &Query| match q.body.as_ref() {
        SetExpr::Select(s) => s.selection.as_ref().is_some_and(calls_aggregate),
        _ => false,
    };
    match e {
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) | Expr::Value(_) | Expr::TypedString { .. } => false,
        Expr::Function(f) => {
            (f.over.is_none() && AGGREGATES.contains(&builtin(f).as_str()))
                || call_args(f).0.into_iter().any(calls_aggregate)
                || matches!(&f.args, ast::FunctionArguments::Subquery(q) if hidden(q))
                || matches!(&f.over, Some(ast::WindowType::WindowSpec(spec)) if spec.partition_by.iter().chain(spec.order_by.iter().map(|o| &o.expr)).any(calls_aggregate))
        }
        Expr::MatchAgainst { .. } => false,
        Expr::Subquery(q) | Expr::Exists { subquery: q, .. } => hidden(q),
        Expr::InSubquery { expr, subquery, .. } => calls_aggregate(expr) || hidden(subquery),
        _ => match operands(e) {
            Some(operands) => operands.into_iter().any(calls_aggregate),
            None => crate::mysql_shape::aggregates_in(&e.to_string()).0 > 0,
        },
    }
}

/// Whether an expression surely calls an aggregate that is its own query block's: one in a form
/// [`operands`] reads, outside a subquery. A form it does not read counts as none, where
/// [`calls_aggregate`] counts its text.
pub(crate) fn calls_aggregate_surely(e: &Expr) -> bool {
    match e {
        Expr::Function(f) => (f.over.is_none() && AGGREGATES.contains(&builtin(f).as_str())) || call_args(f).0.into_iter().any(calls_aggregate_surely),
        _ => operands(e).is_some_and(|operands| operands.into_iter().any(calls_aggregate_surely)),
    }
}

/// Whether an expression calls a window function anywhere in its own query block.
pub(crate) fn calls_window_anywhere(e: &Expr) -> bool {
    match e {
        Expr::Function(f) => f.over.is_some() || call_args(f).0.into_iter().any(calls_window_anywhere),
        _ => operands(e).is_some_and(|operands| operands.into_iter().any(calls_window_anywhere)),
    }
}

/// The expressions an expression computes its value from in its own query block, a subquery's
/// own select list aside, for every form that has some but a call, a subquery and CASE's
/// arms: `None` for a form this does not read. Every walk of a query block's expressions reads
/// them here, so that none misses a form another reads.
pub(crate) fn operands(e: &Expr) -> Option<Vec<&Expr>> {
    Some(match e {
        Expr::Nested(x)
        | Expr::UnaryOp { expr: x, .. }
        | Expr::Cast { expr: x, .. }
        | Expr::Collate { expr: x, .. }
        | Expr::Convert { expr: x, .. }
        | Expr::Extract { expr: x, .. }
        | Expr::Ceil { expr: x, .. }
        | Expr::Floor { expr: x, .. }
        | Expr::IsNull(x)
        | Expr::IsNotNull(x)
        | Expr::IsTrue(x)
        | Expr::IsNotTrue(x)
        | Expr::IsFalse(x)
        | Expr::IsNotFalse(x)
        | Expr::IsUnknown(x)
        | Expr::IsNotUnknown(x)
        | Expr::Prefixed { value: x, .. } => vec![x],
        Expr::Interval(i) => vec![&i.value],
        Expr::BinaryOp { left, right, .. } | Expr::AnyOp { left, right, .. } | Expr::AllOp { left, right, .. } | Expr::IsDistinctFrom(left, right) | Expr::IsNotDistinctFrom(left, right) => vec![left, right],
        Expr::Position { expr, r#in } => vec![expr, r#in],
        Expr::AtTimeZone { timestamp, time_zone } => vec![timestamp, time_zone],
        Expr::Like { expr, pattern, escape_char, .. } => [&**expr, &**pattern].into_iter().chain(escape_char.as_deref()).collect(),
        Expr::RLike { expr, pattern, .. } => vec![expr, pattern],
        Expr::InList { expr, list, .. } => std::iter::once(&**expr).chain(list).collect(),
        Expr::Between { expr, low, high, .. } => vec![expr, low, high],
        Expr::Substring { expr, substring_from, substring_for, .. } => std::iter::once(&**expr).chain(substring_from.as_deref()).chain(substring_for.as_deref()).collect(),
        Expr::Trim { expr, trim_what, trim_characters, .. } => std::iter::once(&**expr).chain(trim_what.as_deref()).chain(trim_characters.iter().flatten()).collect(),
        Expr::MemberOf(m) => vec![&m.value, &m.array],
        Expr::Tuple(items) => items.iter().collect(),
        // A subquery's own block is its own: the value tested against one is this block's.
        Expr::InSubquery { expr, .. } => vec![expr],
        Expr::Subquery(_) | Expr::Exists { .. } | Expr::Identifier(_) | Expr::CompoundIdentifier(_) | Expr::Value(_) | Expr::TypedString { .. } => Vec::new(),
        Expr::Case { operand, conditions, else_result, .. } => operand.as_deref().into_iter().chain(conditions.iter().flat_map(|c| [&c.condition, &c.result])).chain(else_result.as_deref()).collect(),
        _ => return None,
    })
}

/// The expressions a call that aggregates a SELECT may stand in: its select list, its HAVING, and what its
/// WINDOW clause partitions and orders by.
pub(crate) fn aggregating(s: &Select) -> impl Iterator<Item = &Expr> {
    let specs = s.named_window.iter().filter_map(|w| if let ast::NamedWindowExpr::WindowSpec(spec) = &w.1 { Some(spec) } else { None });
    s.projection.iter().filter_map(item_expr).chain(&s.having).chain(specs.flat_map(|spec| spec.partition_by.iter().chain(spec.order_by.iter().map(|o| &o.expr))))
}

/// Whether a SELECT with no GROUP BY is an aggregate by a call written in a query nested in one of
/// the expressions that may hold one ([`aggregating`]): MySQL aggregates a call in the query block it is written in unless
/// every column its arguments read (inside a subquery among them, every one that subquery's own
/// FROM does not bind) is bound outside that block, and one is; it then belongs to the innermost
/// block that binds one. A LATERAL derived table's own block takes the FROM it stands in as its
/// own, as a reference to a table beside it is aggregated in it (measured on 8.4.11); a plain one
/// sees no table beside it, and a name its FROM does not bind is the blocks' around. A column binds
/// where the engine knows it does: a name qualified with a FROM item's own name as written, or a
/// bare name a table has by the catalog (`columns`) or a derived table's select list names; else
/// it is taken to bind further out, which only makes the call more likely the outer query's, and
/// a column bound nowhere the walk sees, or a part it does not read, binds at this query. The
/// tables whose columns the walk needed and `columns` did not hold go into `wanted`.
pub(crate) fn hides_aggregate(q: &Query, columns: &crate::mysql_shape::Columns, wanted: &mut Vec<String>) -> bool {
    let SetExpr::Select(s) = q.body.as_ref() else { return false };
    if !matches!(&s.group_by, GroupByExpr::Expressions(keys, modifiers) if keys.is_empty() && modifiers.is_empty()) {
        return false;
    }
    // Expressions whose text names no aggregate hide none.
    if !aggregating(s).any(|e| crate::mysql_shape::aggregates_in(&e.to_string()).0 > 0) {
        return false;
    }
    let ctes = q.with.iter().flat_map(|w| w.cte_tables.iter().map(cte_columns)).collect();
    let mut owners = Owners { columns, levels: vec![Vec::new()], ctes, wanted: Vec::new(), reading: None, found: false };
    for e in aggregating(s) {
        owners.expr(e);
    }
    wanted.extend(owners.wanted);
    owners.found
}

/// A FROM item as a column reference resolves against it: the name its columns are qualified
/// with, and the names (in lower case) of the columns it certainly has, where those are known.
type FromItem = (String, Option<HashSet<String>>);

/// The walk of [`hides_aggregate`].
struct Owners<'c> {
    columns: &'c crate::mysql_shape::Columns,
    /// The FROM items of each query block the walk stands in, the statement's own (index 0,
    /// left empty: a column bound there or nowhere is the statement's alike) first.
    levels: Vec<Vec<FromItem>>,
    /// The WITH queries in scope, outermost first, each by its name as written and its columns
    /// ([`cte_columns`]): a table of such a name is no catalog table.
    ctes: Vec<(String, HashSet<String>)>,
    wanted: Vec<String>,
    /// While reading an aggregate's arguments: the level it is written at, and the level each
    /// column they read binds at, those its own subqueries bind left out.
    reading: Option<(usize, Vec<usize>)>,
    /// Whether an aggregate nested in the statement's select list or HAVING is, or may be, the
    /// statement's.
    found: bool,
}

impl Owners<'_> {
    fn expr(&mut self, e: &Expr) {
        match e {
            Expr::Identifier(i) => self.reference(std::slice::from_ref(&i.value)),
            Expr::CompoundIdentifier(parts) => self.reference(&parts.iter().map(|p| p.value.clone()).collect::<Vec<_>>()),
            Expr::Value(_) | Expr::TypedString { .. } => {}
            Expr::Function(f) => self.function(f),
            Expr::Subquery(q) | Expr::Exists { subquery: q, .. } => self.query(q, None),
            Expr::InSubquery { expr, subquery, .. } => {
                self.expr(expr);
                self.query(subquery, None);
            }
            _ => match operands(e) {
                Some(operands) => operands.into_iter().for_each(|x| self.expr(x)),
                // A part the walk does not read: a column it reads may bind anywhere, and an aggregate
                // it names may be the statement's.
                None => match &mut self.reading {
                    Some((_, levels)) => levels.push(0),
                    None => self.found |= crate::mysql_shape::aggregates_in(&e.to_string()).0 > 0,
                },
            },
        }
    }

    /// A column an aggregate's arguments read, at the level it binds at.
    fn reference(&mut self, parts: &[String]) {
        let Some((top, _)) = self.reading else { return };
        let at = (0..self.levels.len())
            .rev()
            .find(|&i| {
                let items = &self.levels[i];
                match parts {
                    [qualifier, _] => items.iter().any(|(name, _)| name == qualifier),
                    [column] => {
                        let column = column.to_ascii_lowercase();
                        items.iter().any(|(_, columns)| columns.as_ref().is_some_and(|c| c.contains(&column)))
                    }
                    _ => false,
                }
            })
            .unwrap_or(0);
        if at <= top {
            if let Some((_, levels)) = &mut self.reading {
                levels.push(at);
            }
        }
    }

    fn function(&mut self, f: &ast::Function) {
        let top = self.levels.len() - 1;
        if f.over.is_none() && AGGREGATES.contains(&builtin(f).as_str()) && self.reading.is_none() && top > 0 {
            self.reading = Some((top, Vec::new()));
            self.arguments(f);
            let (_, levels) = self.reading.take().expect("reading an aggregate's arguments");
            // The innermost block a column binds at, where none binds at the call's own.
            self.found |= levels.iter().max() == Some(&0);
        }
        self.arguments(f);
        if let Some(ast::WindowType::WindowSpec(spec)) = &f.over {
            for e in spec.partition_by.iter().chain(spec.order_by.iter().map(|o| &o.expr)) {
                self.expr(e);
            }
        }
    }

    fn arguments(&mut self, f: &ast::Function) {
        match &f.args {
            ast::FunctionArguments::None => {}
            ast::FunctionArguments::Subquery(q) => self.query(q, None),
            ast::FunctionArguments::List(list) => {
                for arg in &list.args {
                    match arg {
                        FunctionArg::Unnamed(FunctionArgExpr::Expr(x)) | FunctionArg::Named { arg: FunctionArgExpr::Expr(x), .. } | FunctionArg::ExprNamed { arg: FunctionArgExpr::Expr(x), .. } => self.expr(x),
                        // `count(*)` reads no column.
                        FunctionArg::Unnamed(FunctionArgExpr::Wildcard) => {}
                        other => self.unread(&other.to_string()),
                    }
                }
                for clause in &list.clauses {
                    match clause {
                        ast::FunctionArgumentClause::OrderBy(order) => order.iter().for_each(|o| self.expr(&o.expr)),
                        ast::FunctionArgumentClause::Limit(x) | ast::FunctionArgumentClause::Where(x) => self.expr(x),
                        ast::FunctionArgumentClause::Separator(_) => {}
                        other => self.unread(&other.to_string()),
                    }
                }
            }
        }
        if let Some(filter) = &f.filter {
            self.expr(filter);
        }
        for o in &f.within_group {
            self.expr(&o.expr);
        }
    }

    /// A part of a call the walk does not read ([`Owners::expr`]).
    fn unread(&mut self, text: &str) {
        match &mut self.reading {
            Some((_, levels)) => levels.push(0),
            None => self.found |= crate::mysql_shape::aggregates_in(text).0 > 0,
        }
    }

    /// A query nested where the walk stands; `lateral`, for a derived table, the FROM it stands
    /// in, whose items it reads as its own.
    fn query(&mut self, q: &Query, lateral: Option<Vec<FromItem>>) {
        let depth = self.ctes.len();
        if let Some(with) = &q.with {
            self.ctes.extend(with.cte_tables.iter().map(cte_columns));
            for cte in &with.cte_tables {
                self.query(&cte.query, None);
            }
        }
        let order: Vec<&Expr> = match q.order_by.as_ref().map(|o| &o.kind) {
            Some(ast::OrderByKind::Expressions(exprs)) => exprs.iter().map(|o| &o.expr).collect(),
            _ => Vec::new(),
        };
        self.body(&q.body, &order, lateral);
        self.ctes.truncate(depth);
    }

    fn body(&mut self, body: &SetExpr, order: &[&Expr], lateral: Option<Vec<FromItem>>) {
        match body {
            SetExpr::Select(s) => self.select(s, order, lateral),
            SetExpr::Query(q) => self.query(q, lateral),
            SetExpr::SetOperation { left, right, .. } => {
                self.body(left, &[], lateral.clone());
                self.body(right, &[], lateral.clone());
                // A set operation's ORDER BY names its output columns.
                self.levels.push(lateral.unwrap_or_default());
                order.iter().for_each(|e| self.expr(e));
                self.levels.pop();
            }
            SetExpr::Values(values) => values.rows.iter().flat_map(|row| &row.content).for_each(|e| self.expr(e)),
            other => self.unread(&other.to_string()),
        }
    }

    fn select(&mut self, s: &Select, order: &[&Expr], lateral: Option<Vec<FromItem>>) {
        let mut items = lateral.unwrap_or_default();
        let mut factors: Vec<&TableFactor> = Vec::new();
        let mut ons: Vec<&Expr> = Vec::new();
        for t in &s.from {
            factors.push(&t.relation);
            for j in &t.joins {
                factors.push(&j.relation);
                ons.extend(join_on(&j.join_operator));
            }
        }
        let mut derived: Vec<(&Query, bool)> = Vec::new();
        while let Some(factor) = factors.pop() {
            match factor {
                TableFactor::Table { name, alias, args: None, .. } => {
                    let table = name.0.last().and_then(|p| p.as_ident()).map(|i| i.value.clone());
                    // A WITH query hides a table of its name; only one named exactly as the
                    // reference names it is surely the one read.
                    let known = match name.0.as_slice() {
                        [ast::ObjectNamePart::Identifier(t)] if alias.as_ref().is_none_or(|a| a.columns.is_empty()) => match crate::mysql_names::with_query(self.ctes.iter().map(|(cte, _)| cte.as_str()), &t.value) {
                            crate::mysql_names::Reads::With(at) => Some(self.ctes[at].1.clone()),
                            crate::mysql_names::Reads::Unknown => None,
                            crate::mysql_names::Reads::Table => match self.columns.get(&t.value) {
                                Some(columns) => Some(columns.clone()),
                                None => {
                                    self.wanted.push(t.value.clone());
                                    None
                                }
                            },
                        },
                        // A table of a database the statement names, which no WITH query hides.
                        [ast::ObjectNamePart::Identifier(d), ast::ObjectNamePart::Identifier(t)] if alias.as_ref().is_none_or(|a| a.columns.is_empty()) => {
                            let key = crate::mysql_names::of_database(&d.value, &t.value);
                            match self.columns.get(&key) {
                                Some(columns) => Some(columns.clone()),
                                None => {
                                    self.wanted.push(key);
                                    None
                                }
                            }
                        }
                        _ => None,
                    };
                    if let Some(qualifier) = alias.as_ref().map(|a| a.name.value.clone()).or(table) {
                        items.push((qualifier, known));
                    }
                }
                TableFactor::Derived { lateral, subquery, alias, .. } => {
                    if let Some(alias) = alias {
                        items.push((alias.name.value.clone(), Some(crate::mysql_shape::output_columns(subquery, &alias.columns))));
                    }
                    derived.push((subquery, *lateral));
                }
                TableFactor::NestedJoin { table_with_joins, alias } => {
                    if let Some(alias) = alias {
                        items.push((alias.name.value.clone(), None));
                    }
                    factors.push(&table_with_joins.relation);
                    for j in &table_with_joins.joins {
                        factors.push(&j.relation);
                        ons.extend(join_on(&j.join_operator));
                    }
                }
                TableFactor::Table { alias: Some(alias), .. } | TableFactor::JsonTable { alias: Some(alias), .. } | TableFactor::Function { alias: Some(alias), .. } | TableFactor::UNNEST { alias: Some(alias), .. } => items.push((alias.name.value.clone(), None)),
                _ => {}
            }
        }
        self.levels.push(items);
        let group_by: Vec<&Expr> = match &s.group_by {
            GroupByExpr::Expressions(keys, _) => keys.iter().collect(),
            GroupByExpr::All(_) => Vec::new(),
        };
        let exprs = s.projection.iter().filter_map(item_expr).chain(s.selection.iter()).chain(s.having.iter()).chain(s.qualify.iter()).chain(group_by).chain(ons).chain(order.iter().copied());
        for e in exprs {
            self.expr(e);
        }
        let here = self.levels.pop().unwrap_or_default();
        // A derived table reads the blocks around this query as outer ones, and a LATERAL one this
        // query's FROM as its own block.
        for (q, lateral) in derived {
            self.query(q, lateral.then(|| here.clone()));
        }
    }
}

/// A WITH query's name as written, and the names of its columns that are certain
/// ([`crate::mysql_shape::output_columns`]).
fn cte_columns(cte: &ast::Cte) -> (String, HashSet<String>) {
    (cte.alias.name.value.clone(), crate::mysql_shape::output_columns(&cte.query, &cte.alias.columns))
}

/// The ON condition of a join, where it has one.
pub(crate) fn join_on(op: &ast::JoinOperator) -> Option<&Expr> {
    use ast::JoinOperator::*;
    match op {
        Join(ast::JoinConstraint::On(e)) | Inner(ast::JoinConstraint::On(e)) | Left(ast::JoinConstraint::On(e)) | LeftOuter(ast::JoinConstraint::On(e)) | Right(ast::JoinConstraint::On(e)) | RightOuter(ast::JoinConstraint::On(e)) | FullOuter(ast::JoinConstraint::On(e)) | CrossJoin(ast::JoinConstraint::On(e)) | StraightJoin(ast::JoinConstraint::On(e)) => Some(e),
        _ => None,
    }
}

/// Whether an expression holds a subquery; a part the walk does not read counts as one.
fn holds_subquery(e: &Expr) -> bool {
    match e {
        Expr::Function(f) => matches!(&f.args, ast::FunctionArguments::Subquery(_)) || call_args(f).0.into_iter().any(holds_subquery),
        Expr::Subquery(_) | Expr::Exists { .. } | Expr::InSubquery { .. } => true,
        _ => operands(e).is_none_or(|operands| operands.into_iter().any(holds_subquery)),
    }
}

/// Whether an expression reads a row of its query outside every aggregate's call: a column, or a
/// subquery that may read the row it stands in ([`uncorrelated`]). A part the walk does not read
/// counts as reading one.
pub(crate) fn reads_row(e: &Expr, columns: &crate::mysql_shape::Columns) -> bool {
    let reads = |e: &Expr| reads_row(e, columns);
    match e {
        Expr::Value(_) | Expr::TypedString { .. } => false,
        Expr::Function(f) if f.over.is_none() && AGGREGATES.contains(&builtin(f).as_str()) => false,
        Expr::Function(f) => match &f.args {
            ast::FunctionArguments::Subquery(q) => !uncorrelated(q, columns),
            _ => {
                let (args, whole) = call_args(f);
                !whole || args.into_iter().any(reads)
            }
        },
        Expr::Subquery(q) | Expr::Exists { subquery: q, .. } => !uncorrelated(q, columns),
        Expr::InSubquery { expr, subquery, .. } => reads(expr) || !uncorrelated(subquery, columns),
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) => true,
        _ => operands(e).is_none_or(|operands| operands.into_iter().any(reads)),
    }
}

/// Whether a subquery certainly reads no column of a query around it, so that it is the same
/// value whatever row it stands in, and where there is none: a plain SELECT over tables it reads
/// alone, each by its bare name, whose select list, WHERE and ORDER BY name only columns qualified with one
/// of those tables as the subquery names it, or bare ones a table of them has by the catalog
/// (`columns`), which is the table the server resolves such a name to first, or, in the ORDER BY, an
/// alias of the select list. Anything else may read the outer row.
pub(crate) fn uncorrelated(q: &Query, columns: &crate::mysql_shape::Columns) -> bool {
    let SetExpr::Select(s) = q.body.as_ref() else { return false };
    let grouped = !matches!(&s.group_by, GroupByExpr::Expressions(keys, modifiers) if keys.is_empty() && modifiers.is_empty());
    if q.with.is_some() || s.having.is_some() || grouped {
        return false;
    }
    let mut own: Vec<(String, Option<&HashSet<String>>)> = Vec::new();
    for t in &s.from {
        let TableFactor::Table { name, alias, args: None, .. } = &t.relation else { return false };
        let [ast::ObjectNamePart::Identifier(table)] = name.0.as_slice() else { return false };
        if !t.joins.is_empty() || alias.as_ref().is_some_and(|a| !a.columns.is_empty()) {
            return false;
        }
        own.push((alias.as_ref().map_or(&table.value, |a| &a.name.value).clone(), columns.get(&table.value)));
    }
    let mut own_only = |e: &Expr| {
        reads_only(e, &mut |column| match column {
            [name] => own.iter().all(|(_, columns)| columns.is_some()) && own.iter().any(|(_, columns)| columns.is_some_and(|c| c.contains(&name.value.to_ascii_lowercase()))),
            [qualifier, _] => own.iter().any(|(name, _)| *name == qualifier.value),
            _ => false,
        })
    };
    let aliased = |e: &Expr| matches!(e, Expr::Identifier(name) if s.projection.iter().any(|i| matches!(i, SelectItem::ExprWithAlias { alias, .. } if alias.value.eq_ignore_ascii_case(&name.value))));
    let ordered = match q.order_by.as_ref().map(|order| &order.kind) {
        None => true,
        Some(ast::OrderByKind::Expressions(keys)) => keys.iter().all(|key| aliased(&key.expr) || (!calls_aggregate(&key.expr) && own_only(&key.expr))),
        Some(_) => false,
    };
    ordered
        && s.selection.as_ref().is_none_or(&mut own_only)
        && s.projection.iter().all(|i| match i {
            SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => own_only(e),
            SelectItem::Wildcard(_) => true,
            _ => false,
        })
}

/// Whether an expression reads no column but those `own` takes, each as its parts, and no subquery.
pub(crate) fn reads_only(e: &Expr, own: &mut dyn FnMut(&[ast::Ident]) -> bool) -> bool {
    let mut all = |e: &Expr| reads_only(e, own);
    match e {
        Expr::Value(_) | Expr::TypedString { .. } => true,
        Expr::Identifier(i) => own(std::slice::from_ref(i)),
        Expr::CompoundIdentifier(parts) => own(parts),
        // A window, a FILTER, an ordered set and a call's clauses (`group_concat`'s ORDER BY and
        // SEPARATOR) are parts the walk does not read, which may name a column of a query around.
        Expr::Function(f) if f.over.is_some() || f.filter.is_some() || !f.within_group.is_empty() => false,
        Expr::Function(f) => match &f.args {
            ast::FunctionArguments::None => true,
            ast::FunctionArguments::Subquery(_) => false,
            ast::FunctionArguments::List(list) => list.clauses.is_empty() && list.args.iter().all(|a| match a {
                FunctionArg::Unnamed(FunctionArgExpr::Expr(x)) | FunctionArg::Named { arg: FunctionArgExpr::Expr(x), .. } | FunctionArg::ExprNamed { arg: FunctionArgExpr::Expr(x), .. } => all(x),
                // `count(*)` reads no column.
                FunctionArg::Unnamed(FunctionArgExpr::Wildcard) => true,
                _ => false,
            }),
        },
        Expr::Subquery(_) | Expr::Exists { .. } | Expr::InSubquery { .. } => false,
        _ => operands(e).is_some_and(|operands| operands.into_iter().all(all)),
    }
}

/// The positions of the columns that are an IF or a CASE with a BIT among its results. The server
/// types such a column by its other results, DECIMAL beside a number, and returns the BIT's own
/// bytes in it; where every result is a BIT it prepares a BIT and may send a number. Either way
/// the prepare's type is not the value's, and the column is of no known type.
/// Each result is prepared as a column of a statement over the same rows, which names its type:
/// the results that call an aggregate in one statement, grouped as the query is or not at all,
/// the others in another, not grouped. Where the server does not prepare one, none of its results
/// is known not to be a BIT.
///
/// So is any other BIT the statement computes, here or in a view, a derived table or a WITH query
/// ([`computed_bit`]).
fn bit_results(q: &Query, raw: &MysqlDescribe, views: Option<&Views>, host: &Host) -> Lazy<Vec<usize>> {
    const BIT: u32 = 16;
    let computed = |i: usize| computed_bit(&raw.columns[i], views);
    /// The results of an IF or a CASE, through the ones that are an IF or a CASE themselves;
    /// false where `e` is neither.
    fn results<'e>(e: &'e Expr, out: &mut Vec<&'e Expr>) -> bool {
        let branch = |e: &'e Expr, out: &mut Vec<&'e Expr>| {
            if !results(e, out) {
                out.push(e);
            }
        };
        match e {
            Expr::Nested(inner) => results(inner, out),
            Expr::Function(f) if builtin(f) == "if" => match call_args(f) {
                (args, true) if args.len() == 3 => {
                    branch(args[1], out);
                    branch(args[2], out);
                    true
                }
                _ => false,
            },
            Expr::Case { conditions, else_result, .. } => {
                for c in conditions {
                    branch(&c.result, out);
                }
                if let Some(e) = else_result.as_deref() {
                    branch(e, out);
                }
                true
            }
            _ => false,
        }
    }
    // A query in parentheses is the query inside them: its columns and their values are the same.
    let mut q = q;
    while let SetExpr::Query(inner) = q.body.as_ref() {
        q = &**inner;
    }
    let SetExpr::Select(select) = q.body.as_ref() else { return Some(Vec::new()) };
    if select.projection.len() != raw.columns.len() {
        // A wildcard's columns, which the select list's own expressions are not told from.
        return Some((0..raw.columns.len()).filter(|&i| computed(i)).collect());
    }
    let mut found: Vec<(usize, &Expr)> = Vec::new();
    let mut bits: Vec<usize> = Vec::new();
    for (i, item) in select.projection.iter().enumerate() {
        let (SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. }) = item else {
            // A wildcard of one column.
            if computed(i) {
                bits.push(i);
            }
            continue;
        };
        if computed(i) {
            bits.push(i);
            continue;
        }
        let mut of = Vec::new();
        if results(e, &mut of) {
            // A literal and a placeholder are no BIT.
            found.extend(of.into_iter().filter(|e| !matches!(e, Expr::Value(_))).map(|e| (i, e)));
        }
    }
    for aggregated in [false, true] {
        let part: Vec<&(usize, &Expr)> = found.iter().filter(|(_, e)| calls_aggregate(e) == aggregated).collect();
        if part.is_empty() {
            continue;
        }
        let mut probe = (**select).clone();
        probe.projection = part.iter().map(|(_, e)| SelectItem::UnnamedExpr((*e).clone())).collect();
        probe.having = None;
        probe.distinct = None;
        let with = q.with.as_ref().map(|w| format!("{w} ")).unwrap_or_default();
        // A result that reads a key beside an aggregate (`sum(v) * k`) prepares only under the
        // query's own GROUP BY, and one whose key is an alias or a position of the select list
        // only without it: under it first, for the results that aggregate.
        let grouped = format!("{with}{probe}");
        probe.group_by = GroupByExpr::Expressions(Vec::new(), Vec::new());
        let ungrouped = format!("{with}{probe}");
        let mut outcome = host.describe(if aggregated { &grouped } else { &ungrouped })?;
        if aggregated && outcome.is_err() && ungrouped != grouped {
            outcome = host.describe(&ungrouped)?;
        }
        match outcome {
            Ok(d) if d.columns.len() == part.len() => bits.extend(part.iter().zip(&d.columns).filter(|(_, c)| c.r#type == BIT).map(|((i, _), _)| *i)),
            // Another statement's columns, as a host that answers every prepare alike gives, say nothing.
            Ok(_) => {}
            Err(_) => bits.extend(part.iter().map(|(i, _)| *i)),
        }
    }
    Some(bits)
}

/// Whether a result column is a BIT the statement computes, which MySQL gives as the BIT's bytes or as
/// its number in decimal digits, `65` for `b'01000001'`: the digits where `coalesce` or a window
/// function makes it, where the query keeps what any other expression makes (`nullif`, a scalar
/// subquery) in a temporary table, to sort or group its rows or to compute a window, and where it groups
/// the `max` or the `min` of a column it reads through a view, a derived table or a WITH query (measured on
/// 8.4.11). The prepare names no schema for one, where it names the table's for a table's own column,
/// read through a view, a derived table or a WITH query too. A host that reports no schema says only
/// whether the column names a table that is no view.
fn computed_bit(c: &crate::api::MysqlColumn, views: Option<&Views>) -> bool {
    c.r#type == 16 && !c.schema.as_deref().map_or_else(|| table_column(c, views), |schema| !schema.is_empty())
}

/// Whether the statement's code, outside its strings, names and comments, calls IF or writes a
/// CASE, either of which may return a BIT's bytes under another type ([`bit_results`]).
fn branches(sql: &str, lexed: &Lexed) -> bool {
    let mut code = String::with_capacity(sql.len());
    let mut at = 0;
    for &(start, end) in &lexed.opaque {
        code.push_str(&sql[at..start]);
        code.push(' ');
        at = end;
    }
    code.push_str(&sql[at..]);
    let lower = code.to_ascii_lowercase();
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$';
    let mut rest = lower.as_str();
    while let Some(start) = rest.find(word) {
        let tail = &rest[start..];
        let end = tail.find(|c: char| !word(c)).unwrap_or(tail.len());
        let after = tail[end..].trim_start();
        match &tail[..end] {
            "case" => return true,
            "if" if after.starts_with('(') => return true,
            _ => {}
        }
        rest = &tail[end..];
    }
    false
}

/// How many columns each item of a SELECT's list is, a `*` as many as the others leave
/// ([`crate::analysis::places`]).
fn widths(q: &Query) -> Vec<Option<usize>> {
    match q.body.as_ref() {
        SetExpr::Select(select) => select.projection.iter().map(|item| (!matches!(item, SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..))).then_some(1)).collect(),
        _ => Vec::new(),
    }
}

/// The positions of the columns that are one of `calls` as NULL as its argument, an aggregate called
/// as a window function over a frame that always holds the current row
/// ([`crate::mysql_nulls::windowed`]) or a `bin_to_uuid` ([`crate::mysql_nulls::followed`]), and are
/// never NULL: a JSON aggregate, and one that follows its argument where the copy of the statement
/// that selects the argument in its place flags it NOT NULL or the WHERE proves it. The server flags
/// every such call nullable but the bit functions. `count` is how many columns the query has.
fn following_flags(q: &Query, calls: crate::mysql_nulls::Calls, count: Option<usize>, views: &crate::mysql_nulls::Views, host: &Host) -> Lazy<Vec<usize>> {
    let Some((probe, follows, mut found)) = crate::mysql_nulls::following_probe(q, calls) else { return Some(Vec::new()) };
    if !follows.is_empty() {
        if let Ok(d) = host.describe(&probe.to_string())? {
            if Some(d.columns.len()) == count {
                let tested = crate::mysql_nulls::tested(&probe, views);
                // An argument that is an aggregate whose every group holds a row (`sum(max(x)) over ()`)
                // is as NULL as that aggregate's own argument.
                let grouped = grouped_flags(&probe, views, host)?;
                let places = crate::analysis::places(&widths(&probe), d.columns.len());
                found.extend(follows.into_iter().filter_map(|i| {
                    let at = places.get(i)?.as_ref()?.start;
                    (d.columns[at].flags & 1 != 0 || tested.contains(&i) || grouped.contains(&i)).then_some(at)
                }));
            }
        }
    }
    Some(found)
}

/// The positions of the columns that are an aggregate ([`crate::mysql_nulls::grouped_aggregate`])
/// whose every group holds a row ([`crate::mysql_nulls::input`]) and are never NULL: a JSON
/// aggregate, one that follows an argument the HAVING holds a value of, and one that follows its
/// argument where the statement that selects the arguments from the same FROM and WHERE flags that
/// argument NOT NULL or the WHERE proves it. The server flags every such call nullable but the bit
/// functions and `count`.
fn grouped_flags(q: &Query, views: &crate::mysql_nulls::Views, host: &Host) -> Lazy<Vec<usize>> {
    let Some((probe, follows, mut found)) = crate::mysql_nulls::grouped_probe(q, views) else { return Some(Vec::new()) };
    if !follows.is_empty() {
        if let Ok(d) = host.describe(&probe.to_string())? {
            if d.columns.len() == follows.len() {
                let tested = crate::mysql_nulls::tested(&probe, views);
                found.extend(follows.into_iter().enumerate().filter(|&(j, _)| d.columns[j].flags & 1 != 0 || tested.contains(&j)).map(|(_, i)| i));
            }
        }
    }
    Some(found)
}

/// The positions of the outer columns the statement without its subquery items flags NOT NULL
/// ([`crate::mysql_shape::outer_probe`]).
fn outer_flags(q: &Query, host: &Host) -> Lazy<Vec<usize>> {
    let Some((sql, kept)) = crate::mysql_shape::outer_probe(q) else { return Some(Vec::new()) };
    Some(match host.describe(&sql)? {
        Ok(d) => kept.iter().enumerate().filter(|(k, _)| d.columns.get(*k).is_some_and(|c| c.flags & 1 != 0)).map(|(_, &i)| i).collect(),
        Err(_) => Vec::new(),
    })
}

/// The positions of the columns of a materialized query ([`crate::mysql_derived::materialized`])
/// that the server flags NOT NULL once each column of its derived tables and WITH queries that
/// the engine proves never NULL, by analyzing the table's query alone, is written so the server
/// sees it too ([`crate::mysql_derived::wrapper`]). The server then carries the proof through
/// whatever reads the table, which an outer join, a ROLLUP or an aggregate over no rows may still
/// make NULL. `count` is how many columns the query has.
fn through_derived(q: &Query, count: Option<usize>, views: &Views, host: &Host, dialect: &SessionDialect, depth: usize) -> Lazy<Vec<usize>> {
    use crate::mysql_derived::{each_target, filler, standalone, wrapper};
    if depth >= MAX_DERIVED_DEPTH || !crate::mysql_derived::is_materialized(q) || crate::mysql_derived::with_outlives_operand(q) || crate::mysql_derived::with_rebound(q) {
        return Some(Vec::new());
    }
    // A table read whole, as the copy reads each view, proves nothing of its own: it is no target
    // and takes no share of the bound.
    let (mut alone, mut whole): (Vec<Option<Query>>, usize) = (Vec::new(), 0);
    each_target(&mut q.clone(), &mut |t| {
        if crate::mysql_derived::reads_one_table(t.query) {
            whole += 1;
            alone.push(None);
        } else {
            alone.push(standalone(t.query, t.scope.as_ref()));
        }
    });
    if alone.len() == whole || alone.len() - whole > MAX_DERIVED {
        return Some(Vec::new());
    }
    let mut pending = false;
    let proofs: Vec<Arc<Proven>> = alone
        .iter()
        .map(|q| match q {
            Some(q) => prove(q, None, views, host, dialect, depth + 1).unwrap_or_else(|| {
                pending = true;
                Default::default()
            }),
            None => Default::default(),
        })
        .collect();
    if pending {
        return None;
    }
    let mut copy = q.clone();
    let (mut next, mut changed) = (0, false);
    each_target(&mut copy, &mut |t| {
        let proven = &proofs[next];
        next += 1;
        let columns: Vec<(String, Option<&str>)> = proven
            .never_null(&proven.columns)
            .iter()
            .zip(&proven.columns)
            .zip(&proven.flags)
            .map(|(((never, _), c), flag)| (c.name.clone(), if *never && !flag { filler(c) } else { None }))
            .collect();
        if columns.iter().all(|(_, filler)| filler.is_none()) {
            return;
        }
        if let Ok(mut parsed) = parse(dialect, &wrapper(t.query, &columns, t.listed)) {
            if let (Some(Statement::Query(wrapped)), None) = (parsed.pop(), parsed.pop()) {
                *t.query = *wrapped;
                changed = true;
            }
        }
    });
    if !changed {
        return Some(Vec::new());
    }
    let mut not_null = Vec::new();
    match host.describe(&copy.to_string()) {
        Some(Ok(d)) if Some(d.columns.len()) == count => not_null.extend(d.columns.iter().enumerate().filter(|(_, c)| c.flags & 1 != 0).map(|(i, _)| i)),
        Some(_) => {}
        None => pending = true,
    }
    match outer_flags(&copy, host) {
        Some(found) => not_null.extend(found),
        None => pending = true,
    }
    if pending {
        None
    } else {
        Some(not_null)
    }
}

/// The positions of the columns of a materialized query ([`crate::mysql_derived::materialized`])
/// that the server flags NOT NULL once each reference to a recursive WITH query reads the columns
/// the engine proves never NULL written so the server sees it
/// ([`crate::mysql_derived::read_through`]): the server flags every column of such a query
/// nullable, whatever its members are. A column is proven by induction over the query's rows:
/// never NULL in its anchors, and never NULL in each recursive member where the rows the member
/// reads hold no NULL in the columns proven, which the member's own statement says by reading the
/// anchors' rows through [`crate::mysql_derived::hypothesis`]. A column some member fails for is
/// dropped and the members are proven again, until every one holds. `count` is how many columns
/// the query has.
fn through_recursive(q: &Query, count: Option<usize>, views: &Views, host: &Host, dialect: &SessionDialect, depth: usize) -> Lazy<Vec<usize>> {
    use crate::mysql_derived::{filler, hypothesis, members, read_through, reads_through};
    let Some(with) = q.with.as_ref().filter(|w| w.recursive) else { return Some(Vec::new()) };
    // Each WITH query is proven by statements of its own, which may prove those it reads again.
    if with.cte_tables.len() > MAX_DERIVED || depth >= MAX_DERIVED_DEPTH || !crate::mysql_derived::is_materialized(q) || crate::mysql_derived::with_outlives_operand(q) || crate::mysql_derived::with_rebound(q) {
        return Some(Vec::new());
    }
    let query_of = |text: &str| match parse(dialect, text).ok().map(|mut v| (v.pop(), v.is_empty())) {
        Some((Some(Statement::Query(q)), true)) => Some(*q),
        _ => None,
    };
    let mut pending = false;
    let (mut copy, mut changed) = (q.clone(), false);
    for (k, cte) in with.cte_tables.iter().enumerate() {
        let Some((anchors, recursive)) = members(cte) else { continue };
        // The WITH queries before it that its members read.
        let written = anchors.iter().chain(&recursive).map(|side| side.to_string()).collect::<Vec<_>>().join(" ");
        let read = crate::mysql_derived::read_by(&with.cte_tables[..k], &written);
        let earlier = (!read.is_empty()).then(|| ast::With { cte_tables: read, ..with.clone() });
        let anchored = anchors.iter().map(|a| a.to_string()).collect::<Vec<_>>().join(" UNION ALL ");
        let Some(anchor) = query_of(&earlier.as_ref().map_or_else(|| anchored.clone(), |w| format!("{w} {anchored}"))) else { continue };
        let Some(proven) = prove(&anchor, None, views, host, dialect, depth + 1) else {
            pending = true;
            continue;
        };
        // The query's column names: its column list, or its first anchor's.
        let names: Vec<String> = match cte.alias.columns.as_slice() {
            [] => proven.columns.iter().map(|c| c.name.clone()).collect(),
            listed => listed.iter().map(|c| c.name.value.clone()).collect(),
        };
        let distinct: HashSet<String> = names.iter().map(|n| n.to_ascii_lowercase()).collect();
        if names.is_empty() || names.len() != proven.columns.len() || distinct.len() != names.len() {
            continue;
        }
        let fillers: Vec<Option<&str>> = proven.columns.iter().map(filler).collect();
        let mut held: Vec<bool> = proven.never_null(&proven.columns).iter().zip(&fillers).map(|((never, _), filler)| *never && filler.is_some()).collect();
        let columns = |held: &[bool]| -> Vec<(String, Option<&str>)> { names.iter().zip(&fillers).zip(held).map(|((n, f), h)| (n.clone(), if *h { *f } else { None })).collect() };
        let head = earlier.as_ref().map_or_else(|| "WITH ".to_string(), |w| format!("{w}, "));
        let mut stable = false;
        // Each round that does not hold drops a column, so as many rounds as columns settle it.
        for _ in 0..=names.len() {
            if !held.contains(&true) {
                stable = true;
                break;
            }
            let assumed = hypothesis(&cte.alias.name.value, &columns(&held), &anchored);
            let mut next = held.clone();
            let mut failed = false;
            for member in &recursive {
                let Some(statement) = query_of(&format!("{head}{assumed} {member}")) else {
                    failed = true;
                    break;
                };
                match prove(&statement, None, views, host, dialect, depth + 1) {
                    Some(p) if p.columns.len() == names.len() => {
                        for (i, (never, _)) in p.never_null(&p.columns).into_iter().enumerate() {
                            next[i] &= never;
                        }
                    }
                    Some(_) => failed = true,
                    None => {
                        pending = true;
                        failed = true;
                    }
                }
                if failed {
                    break;
                }
            }
            if failed {
                break;
            }
            if next == held {
                stable = true;
                break;
            }
            held = next;
        }
        if !stable || !held.contains(&true) {
            continue;
        }
        let Some(through) = query_of(&read_through(&cte.alias.name.value, &columns(&held))) else { continue };
        changed |= reads_through(&mut copy, k, &cte.alias.name.value, &through);
    }
    if pending {
        return None;
    }
    if !changed {
        return Some(Vec::new());
    }
    let mut not_null = Vec::new();
    match host.describe(&copy.to_string()) {
        Some(Ok(d)) if Some(d.columns.len()) == count => not_null.extend(d.columns.iter().enumerate().filter(|(_, c)| c.flags & 1 != 0).map(|(i, _)| i)),
        Some(_) => {}
        None => pending = true,
    }
    match outer_flags(&copy, host) {
        Some(found) => not_null.extend(found),
        None => pending = true,
    }
    if pending {
        None
    } else {
        Some(not_null)
    }
}

/// The functions MySQL reads as built-ins only where the parenthesis follows the name at once
/// (unless `sql_mode` has IGNORE_SPACE): after a space the name is a stored function's. MySQL 8.4's
/// `SYM_FN` names (`sql/lex.h`).
pub(crate) const SPACE_SENSITIVE: &[&str] = &[
    "adddate", "bit_and", "bit_or", "bit_xor", "cast", "count", "curdate", "curtime", "date_add", "date_sub", "extract", "group_concat", "json_arrayagg", "json_objectagg",
    "max", "mid", "min", "now", "position", "session_user", "st_collect", "std", "stddev", "stddev_pop", "stddev_samp", "subdate", "substr", "substring", "sum", "sysdate",
    "system_user", "trim", "variance", "var_pop", "var_samp",
];

/// Why the engine's parser does not read the statement as this server does, if it does not, and
/// whether the session has IGNORE_SPACE, under which the parser reads a spaced built-in as one.
/// Without it the server reads `count (x)` as a call of a stored function `count`, which the tree
/// can't tell from the built-in; HIGH_NOT_PRECEDENCE moves NOT, which the parser ranks as the
/// default mode does. (Strings, double quotes and `||` the parser reads by the mode itself:
/// [`SessionDialect`], [`pipes_are_or`].) The mode is asked for only when the text has one of
/// these; an optimizer hint that sets a variable for the statement leaves no mode to ask for.
fn misread(sql: &str, lexed: &Lexed, host: &Host) -> Lazy<(Option<String>, bool)> {
    let text = |&(start, end): &(usize, usize)| &sql[start..end];
    let is_comment = lex::is_comment;
    if lexed.opaque.iter().map(text).any(|span| span.starts_with("/*+") && span.to_ascii_lowercase().contains("set_var")) {
        return Some((Some("an optimizer hint sets a variable for this statement (SET_VAR), which may change how the server reads it, so nothing bounds its rows".into()), false));
    }
    // The text outside strings, quoted names and comments, a comment as `\u{2}` and any other
    // of those as `\u{1}`.
    let mut code = String::with_capacity(sql.len());
    let mut at = 0;
    for &(start, end) in &lexed.opaque {
        code.push_str(&sql[at..start]);
        code.push_str(if is_comment(&sql[start..end]) { "\u{2}" } else { "\u{1}" });
        at = end;
    }
    code.push_str(&sql[at..]);
    let lower = code.to_ascii_lowercase();
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$';
    // Each word of the code with what stands before and after it.
    let mut words: Vec<(&str, Option<char>, &str)> = Vec::new();
    let mut i = 0;
    while let Some(c) = lower[i..].chars().next() {
        if !word(c) {
            i += c.len_utf8();
            continue;
        }
        let end = lower[i..].find(|c: char| !word(c)).map_or(lower.len(), |n| i + n);
        words.push((&lower[i..end], lower[..i].chars().next_back(), &lower[end..]));
        i = end;
    }
    let mut readings: Vec<(&str, bool, &str)> = Vec::new();
    // A built-in's name, then a space or a comment, then its parenthesis.
    let parted = |commented: bool| {
        words.iter().any(|(name, before, after)| {
            let gap: String = after.chars().take_while(|c| c.is_whitespace() || *c == '\u{2}').collect();
            SPACE_SENSITIVE.contains(name) && *before != Some('.') && !gap.is_empty() && gap.contains('\u{2}') == commented && after[gap.len()..].starts_with('(')
        })
    };
    // Under IGNORE_SPACE too (measured on 8.4): the mode skips spaces, and a comment is none.
    if parted(true) {
        return Some((Some("a comment between a built-in's name and its parenthesis makes the name a stored function's, which is not how the engine's parser reads the statement, so nothing bounds its rows".into()), false));
    }
    if parted(false) {
        readings.push(("IGNORE_SPACE", false, "a name with a space before its parenthesis is a stored function's, not the built-in's"));
    }
    // `is not` and `not in`, `not like`, `not between`, `not regexp` are operators of their own.
    let negates = |i: usize| {
        let follows = words.get(i + 1).map(|w| w.0);
        words[i].0 == "not" && !(i > 0 && words[i - 1].0 == "is") && !matches!(follows, Some("in" | "like" | "between" | "regexp" | "rlike"))
    };
    if (0..words.len()).any(negates) || code.replace("!=", "").contains('!') {
        readings.push(("HIGH_NOT_PRECEDENCE", true, "NOT binds tighter than a comparison"));
    }
    if readings.is_empty() {
        return Some((None, false));
    }
    let rows = host.query(SQL_MODE_QUERY, Vec::new(), Scope::Session)?;
    let mode = rows.ok().and_then(|rows| rows.first().and_then(|row| row.first()).and_then(as_str).map(str::to_ascii_uppercase));
    let Some(mode) = mode else {
        return Some((Some("the server did not say its sql_mode, which decides how it reads this statement, so nothing bounds its rows".into()), false));
    };
    let set = |name: &str| mode.split(',').any(|m| m.trim() == name);
    let reason = readings.iter().find(|(name, when_set, _)| set(name) == *when_set).map(|(name, when_set, what)| {
        format!("under this server's sql_mode ({} {name}) {what}, which is not how the engine's parser reads the statement, so nothing bounds its rows", if *when_set { "with" } else { "without" })
    });
    Some((reason, set("IGNORE_SPACE")))
}

/// Whether the session reads `||` as OR, which it does unless its `sql_mode` has PIPES_AS_CONCAT,
/// where it joins strings; asked only where the statement's code, outside its strings, names and
/// comments, has one. `Err` with why where the server would not say its mode.
fn pipes_are_or(sql: &str, lexed: &Lexed, host: &Host) -> Lazy<Result<bool, String>> {
    let mut code = String::with_capacity(sql.len());
    let mut at = 0;
    for &(start, end) in &lexed.opaque {
        code.push_str(&sql[at..start]);
        code.push(' ');
        at = end;
    }
    code.push_str(&sql[at..]);
    if !code.contains("||") {
        return Some(Ok(true));
    }
    let rows = host.query(SQL_MODE_QUERY, Vec::new(), Scope::Session)?;
    let mode = rows.ok().and_then(|rows| rows.first().and_then(|row| row.first()).and_then(as_str).map(str::to_ascii_uppercase));
    Some(match mode {
        Some(mode) => Ok(!mode.split(',').any(|m| m.trim() == "PIPES_AS_CONCAT")),
        None => Err("the server did not say its sql_mode, which decides whether `||` is OR or joins strings, so nothing bounds its rows".into()),
    })
}

// ---- the types an execution may answer with ---------------------------------------------------

/// What a placeholder's value may change in a column's type, by the kind of placeholder. The
/// server types a `?` at the prepare (an integer beside an integer column), and the statement
/// that runs has the type of the value in its place, which each driver gives it its own way.
///
/// A driver that binds (mysql2's `execute()`) sends a number that is no integer as a DOUBLE, which
/// makes `? + 1` a DOUBLE, and a `Date` as a DATETIME, which makes `? + interval 1 day` one where
/// the prepare said DATE. A driver that binds nothing (mariadb's `query()`, PlanetScale's
/// `execute()`) writes the value into the text, and the server types the statement by the
/// literal: `1.5 + 1` is a DECIMAL, `-5` a BIGINT where the prepare typed `-?` a DOUBLE,
/// `price * '2'` a DOUBLE where the prepare said DECIMAL, `'2026-01-01' + interval 1 day` a
/// string, and `coalesce('2', price)` a string.
///
/// A placeholder the server typed as an integer or as a float takes a number.
const INTEGER: u8 = 1;
const FLOAT: u8 = 2;
/// One typed as a DECIMAL takes a string of digits.
const DECIMAL: u8 = 4;
/// One typed as a date or a time takes a `Date` or a string.
const TEMPORAL: u8 = 8;
/// A string, bytes or JSON: `coalesce(doc, ?)` is JSON at the prepare and a string of bytes at
/// the execution.
const OTHER: u8 = 16;
/// Anything: a user variable (`@x`) holds whatever the session gave it, a bit operation is a
/// number or a string of bytes by what it is given, and an expression the walk does not read
/// may be either of those.
const ANY: u8 = 32;
/// The value may be the column's value as it is (a bare placeholder, an argument of COALESCE or
/// IF, a CASE result), where arithmetic and any other function compute a value from it.
const PASSED: u8 = 64;
/// Every kind of placeholder.
const PLACEHOLDERS: u8 = INTEGER | FLOAT | DECIMAL | TEMPORAL | OTHER;

/// Each parameter alone, in parentheses, under a unary plus or inside an ODBC escape (`{d ?}`),
/// all of which MySQL's grammar drops, as a key
/// of an ORDER BY inside an aggregate or a parenthesized query: where its `?` starts in the text the
/// tree was read from, and whether it is its ORDER BY's only key. MySQL's prepare counts such a
/// parameter and, where the aggregate resolves its keys first (`group_concat(x order by ?)`, on
/// every release from 8.0 to 26.7) or the query is merged into the one around it (a derived
/// table's or a WITH query's, as 8.4 does), sends no definition for it, so a client that reads the
/// reply by the count, as the engine's does, waits for one more definition without end. A nested
/// query's is refused whether the server would merge it or not. Read off the parser's tree, which
/// every form of the statement is in.
fn unprepared_keys(tree: &syntax::Tree) -> Vec<(usize, bool)> {
    let kind = |id: syntax::NodeId| syntax::mysql::kind_name(tree.node(id).kind);
    let mut parents = vec![None; tree.nodes.len()];
    for id in 0..tree.nodes.len() as syntax::NodeId {
        for &c in tree.children(id) {
            parents[c as usize] = Some(id);
        }
    }
    let ancestors = |id: syntax::NodeId| std::iter::successors(parents[id as usize], |&n| parents[n as usize]);
    // The clause a key's list belongs to.
    let clause = |item: syntax::NodeId| ancestors(item).find(|&n| kind(n) != "ByList");
    let leaves = |id: syntax::NodeId| {
        let (mut stack, mut out) = (vec![id], Vec::new());
        while let Some(n) = stack.pop() {
            match tree.node(n).leaf {
                true => out.push(n),
                false => stack.extend(tree.children(n).iter().rev()),
            }
        }
        out
    };
    let items: Vec<syntax::NodeId> = (0..tree.nodes.len() as syntax::NodeId).filter(|&id| kind(id) == "ByItem").collect();
    let mut out = Vec::new();
    for &item in &items {
        let Some(order) = clause(item).filter(|&c| kind(c) == "OrderBy" && ancestors(c).any(|n| matches!(kind(n), "SumExpr" | "SubSelect"))) else { continue };
        let Some(&key) = tree.children(item).first() else { continue };
        let leaves = leaves(key);
        let mut marks = leaves.iter().filter(|&&l| kind(l) == "\"?\"");
        let (Some(&mark), None) = (marks.next(), marks.next()) else { continue };
        // An escape's name is the leaf after its `{`.
        let dropped = |at: usize| matches!(kind(leaves[at]), "'('" | "')'" | "'+'" | "'{'" | "'}'") || at > 0 && kind(leaves[at - 1]) == "'{'";
        if (0..leaves.len()).all(|at| leaves[at] == mark || dropped(at)) {
            let alone = items.iter().filter(|&&other| clause(other) == Some(order)).count() == 1;
            out.push((tree.node(mark).start as usize, alone));
        }
    }
    out
}

/// The error of each parameter that is, bare or under casts and collations, a whole key of an
/// ORDER BY (a statement's, a window's, an aggregate's, an UPDATE's or a DELETE's), a GROUP BY or a
/// window's PARTITION BY, in the statement, its WITH queries, its derived tables and the subqueries
/// of its expressions, at the placeholder as the author wrote it. A key that only holds a parameter
/// (`case :sort when 'name' then name end`) is none.
fn constant_keys(sql: &str, statement: &Statement, rewritten: &lex::Rewritten) -> Vec<Diagnostic> {
    use crate::analysis::KeyClause;
    type Found = Vec<((u64, u64), KeyClause, bool)>;
    fn param(e: &Expr) -> Option<(u64, u64)> {
        match e {
            Expr::Value(v) if matches!(&v.value, ast::Value::Placeholder(p) if p == "?") => Some((v.span.start.line, v.span.start.column)),
            Expr::Nested(inner) | Expr::Cast { expr: inner, .. } | Expr::Convert { expr: inner, .. } | Expr::Collate { expr: inner, .. } => param(inner),
            _ => None,
        }
    }
    fn keys<'e>(list: impl ExactSizeIterator<Item = &'e Expr>, clause: KeyClause, out: &mut Found) {
        let alone = list.len() == 1;
        out.extend(list.filter_map(param).map(|p| (p, clause, alone)));
    }
    fn order(list: &[ast::OrderByExpr], out: &mut Found) {
        keys(list.iter().map(|k| &k.expr), KeyClause::OrderBy, out);
        list.iter().for_each(|k| expr(&k.expr, out));
    }
    fn window(spec: &ast::WindowSpec, out: &mut Found) {
        keys(spec.partition_by.iter(), KeyClause::PartitionBy, out);
        spec.partition_by.iter().for_each(|e| expr(e, out));
        order(&spec.order_by, out);
    }
    fn query(q: &Query, out: &mut Found) {
        for cte in q.with.iter().flat_map(|w| &w.cte_tables) {
            query(&cte.query, out);
        }
        set(&q.body, out);
        if let Some(ast::OrderBy { kind: ast::OrderByKind::Expressions(list), .. }) = &q.order_by {
            order(list, out);
        }
    }
    fn set(body: &SetExpr, out: &mut Found) {
        match body {
            SetExpr::Select(s) => select(s, out),
            SetExpr::Query(q) => query(q, out),
            SetExpr::SetOperation { left, right, .. } => {
                set(left, out);
                set(right, out);
            }
            // The UPDATE or DELETE a WITH clause leads ([`write`]).
            SetExpr::Update(write) | SetExpr::Delete(write) => statement_keys(write, out),
            _ => {}
        }
    }
    fn select(s: &Select, out: &mut Found) {
        for item in &s.projection {
            if let SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } = item {
                expr(e, out);
            }
        }
        s.from.iter().for_each(|t| from(t, out));
        s.selection.iter().chain(&s.having).for_each(|e| expr(e, out));
        if let GroupByExpr::Expressions(list, _) = &s.group_by {
            keys(list.iter(), KeyClause::GroupBy, out);
            list.iter().for_each(|e| expr(e, out));
        }
        for ast::NamedWindowDefinition(_, w) in &s.named_window {
            if let ast::NamedWindowExpr::WindowSpec(spec) = w {
                window(spec, out);
            }
        }
    }
    fn from(t: &ast::TableWithJoins, out: &mut Found) {
        factor(&t.relation, out);
        for join in &t.joins {
            factor(&join.relation, out);
            use ast::JoinOperator::*;
            if let Join(c) | Inner(c) | Left(c) | LeftOuter(c) | Right(c) | RightOuter(c) | CrossJoin(c) | StraightJoin(c) = &join.join_operator {
                if let ast::JoinConstraint::On(e) = c {
                    expr(e, out);
                }
            }
        }
    }
    fn factor(f: &TableFactor, out: &mut Found) {
        match f {
            TableFactor::Derived { subquery, .. } => query(subquery, out),
            TableFactor::NestedJoin { table_with_joins, .. } => from(table_with_joins, out),
            _ => {}
        }
    }
    fn expr(e: &Expr, out: &mut Found) {
        match e {
            Expr::Subquery(q) => query(q, out),
            Expr::Exists { subquery, .. } => query(subquery, out),
            Expr::InSubquery { expr: left, subquery, .. } => {
                expr(left, out);
                query(subquery, out);
            }
            Expr::Function(f) => {
                if let ast::FunctionArguments::List(list) = &f.args {
                    for arg in &list.args {
                        if let Some(e) = crate::mysql_params::arg_expr(arg) {
                            expr(e, out);
                        }
                    }
                    for clause in &list.clauses {
                        if let ast::FunctionArgumentClause::OrderBy(keys) = clause {
                            order(keys, out);
                        }
                    }
                }
                if let ast::FunctionArguments::Subquery(q) = &f.args {
                    query(q, out);
                }
                order(&f.within_group, out);
                if let Some(ast::WindowType::WindowSpec(spec)) = &f.over {
                    window(spec, out);
                }
            }
            Expr::Case { operand, conditions, else_result, .. } => {
                for e in operand.iter().chain(else_result).map(|b| b.as_ref()).chain(conditions.iter().flat_map(|w| [&w.condition, &w.result])) {
                    expr(e, out);
                }
            }
            Expr::BinaryOp { left, right, .. } => {
                expr(left, out);
                expr(right, out);
            }
            Expr::InList { expr: left, list, .. } => std::iter::once(left.as_ref()).chain(list).for_each(|e| expr(e, out)),
            Expr::Between { expr: e, low, high, .. } => [e, low, high].into_iter().for_each(|e| expr(e, out)),
            Expr::Like { expr: e, pattern, .. } | Expr::RLike { expr: e, pattern, .. } => [e, pattern].into_iter().for_each(|e| expr(e, out)),
            Expr::Tuple(items) => items.iter().for_each(|e| expr(e, out)),
            Expr::Nested(inner) | Expr::UnaryOp { expr: inner, .. } | Expr::Cast { expr: inner, .. } | Expr::Convert { expr: inner, .. } | Expr::Collate { expr: inner, .. } | Expr::IsNull(inner) | Expr::IsNotNull(inner) => expr(inner, out),
            _ => {}
        }
    }
    fn statement_keys(statement: &Statement, out: &mut Found) {
        match statement {
            Statement::Query(q) => query(q, out),
            Statement::Insert(insert) => insert.source.iter().for_each(|q| query(q, out)),
            Statement::Update(update) => {
                from(&update.table, out);
                update.assignments.iter().map(|a| &a.value).chain(&update.selection).for_each(|e| expr(e, out));
                order(&update.order_by, out);
            }
            Statement::Delete(delete) => {
                delete.selection.iter().for_each(|e| expr(e, out));
                order(&delete.order_by, out);
            }
            _ => {}
        }
    }
    let mut found = Found::new();
    statement_keys(statement, &mut found);
    // Each `?` of the rewritten text by where the parser finds it (lines and characters from 1),
    // with its place in the author's text.
    let mut at: HashMap<(u64, u64), (usize, usize)> = HashMap::new();
    for (&(start, end, _, _), place) in rewritten.spans.iter().zip(crate::mysql_params::line_columns(rewritten)) {
        at.insert(place, (start, end));
    }
    let mut out: Vec<Diagnostic> = found.into_iter().filter_map(|(p, clause, alone)| at.get(&p).map(|&(start, end)| crate::analysis::constant_key(sql, start, end, clause, alone))).collect();
    out.sort_by_key(|d| d.start);
    out.dedup_by_key(|d| d.start);
    out
}

/// Whether a name with no table names a column. The parser reads a variable (`@n`, `@@version`,
/// `@@session.sql_mode`) as an identifier; quoted, it is a column's name.
pub(crate) fn names_column(name: &ast::Ident) -> bool {
    name.quote_style.is_some() || !name.value.starts_with('@')
}

/// Whether an expression is a user variable, which the parser reads as a name, `@x` and `` @`x` ``
/// alike; `@@x` is a system variable, of one type.
pub(crate) fn is_variable(e: &Expr) -> bool {
    matches!(e, Expr::Identifier(i) if i.quote_style.is_none() && i.value.starts_with('@') && !i.value.starts_with("@@"))
}

/// The select-list items of a query, in order: what may reach each one's type, and for a
/// wildcard what may reach any of its columns.
enum Item {
    One(u8),
    Star(u8),
}

struct Flow<'a> {
    /// The kind of each placeholder by where its `?` stands: line and column, as the parser counts.
    kinds: &'a HashMap<(u64, u64), u8>,
    /// Every kind the statement has, for a placeholder or an expression the walk cannot place.
    all: u8,
}

impl Flow<'_> {
    /// What may reach each item of a query's select list. A column of a derived table or of a
    /// WITH query carries what reached that query's own items, so every column a query reads
    /// carries `inherited`, plus whatever its own WITH queries and derived tables carry.
    fn query(&self, q: &Query, inherited: u8) -> Vec<Item> {
        let any = |items: Vec<Item>| items.iter().fold(0, |all, item| all | match item { Item::One(k) | Item::Star(k) => *k });
        let mut carried = inherited;
        for cte in q.with.iter().flat_map(|w| &w.cte_tables) {
            carried |= any(self.query(&cte.query, carried));
        }
        self.body(&q.body, carried)
    }

    /// What the WITH queries of `q` and the tables of `from` carry.
    fn tables(&self, q: &Query, from: &[TableWithJoins]) -> u8 {
        let any = |items: Vec<Item>| items.iter().fold(0, |all, item| all | match item { Item::One(k) | Item::Star(k) => *k });
        let with = q.with.iter().flat_map(|w| &w.cte_tables).fold(0, |all, cte| all | any(self.query(&cte.query, all)));
        from.iter().flat_map(|t| std::iter::once(&t.relation).chain(t.joins.iter().map(|j| &j.relation))).fold(with, |all, factor| all | self.factor(factor, all))
    }

    fn body(&self, body: &SetExpr, mut carried: u8) -> Vec<Item> {
        let any = |items: &[Item]| items.iter().fold(0, |all, item| all | match item { Item::One(k) | Item::Star(k) => *k });
        match body {
            SetExpr::Select(select) => {
                for factor in select.from.iter().flat_map(|t| std::iter::once(&t.relation).chain(t.joins.iter().map(|j| &j.relation))) {
                    carried |= self.factor(factor, carried);
                }
                select
                    .projection
                    .iter()
                    .map(|item| match item {
                        SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => Item::One(self.expr(e, carried)),
                        _ => Item::Star(carried),
                    })
                    .collect()
            }
            SetExpr::Query(q) => self.query(q, carried),
            // A column of a set operation has the type its arms agree on.
            SetExpr::SetOperation { left, right, .. } => {
                let (left, right) = (self.body(left, carried), self.body(right, carried));
                let star = left.iter().chain(&right).any(|item| matches!(item, Item::Star(_)));
                if star || left.len() != right.len() {
                    let all = any(&left) | any(&right);
                    return left.iter().map(|_| Item::Star(all)).collect();
                }
                left.iter().zip(&right).map(|(l, r)| Item::One(any(std::slice::from_ref(l)) | any(std::slice::from_ref(r)))).collect()
            }
            SetExpr::Values(values) => {
                let width = values.rows.iter().map(|row| row.content.len()).max().unwrap_or(0);
                (0..width).map(|i| Item::One(values.rows.iter().filter_map(|row| row.content.get(i)).fold(0, |all, e| all | self.expr(e, carried)))).collect()
            }
            // TABLE reads a table's own columns; anything else is not walked.
            SetExpr::Table(_) => vec![Item::Star(0)],
            _ => vec![Item::Star(self.all)],
        }
    }

    /// What the columns of one FROM item carry.
    fn factor(&self, factor: &TableFactor, carried: u8) -> u8 {
        let any = |items: Vec<Item>| items.iter().fold(0, |all, item| all | match item { Item::One(k) | Item::Star(k) => *k });
        match factor {
            TableFactor::Table { .. } => 0,
            TableFactor::Derived { subquery, .. } => any(self.query(subquery, carried)),
            TableFactor::NestedJoin { table_with_joins, .. } => {
                std::iter::once(&table_with_joins.relation).chain(table_with_joins.joins.iter().map(|j| &j.relation)).fold(0, |all, f| all | self.factor(f, carried))
            }
            // A table function's columns are typed by its own declaration (JSON_TABLE's COLUMNS).
            TableFactor::JsonTable { .. } => 0,
            _ => self.all,
        }
    }

    /// What may reach an expression's type: a placeholder it computes with, a column that carries
    /// one. A comparison is a truth value whatever it compares, and a CAST is the type it names.
    fn expr(&self, e: &Expr, carried: u8) -> u8 {
        use ast::BinaryOperator as B;
        let arg = |a: &FunctionArg| match a {
            FunctionArg::Unnamed(FunctionArgExpr::Expr(x)) | FunctionArg::Named { arg: FunctionArgExpr::Expr(x), .. } | FunctionArg::ExprNamed { arg: FunctionArgExpr::Expr(x), .. } => self.expr(x, carried),
            _ => 0,
        };
        match e {
            _ if is_variable(e) => ANY,
            Expr::Value(v) => match &v.value {
                ast::Value::Placeholder(_) => self.kinds.get(&(v.span.start.line, v.span.start.column)).copied().unwrap_or(self.all) | PASSED,
                _ => 0,
            },
            Expr::Identifier(i) if i.value.starts_with("@@") => 0,
            Expr::Identifier(_) | Expr::CompoundIdentifier(_) => carried,
            Expr::Nested(inner) => self.expr(inner, carried),
            Expr::UnaryOp { op: ast::UnaryOperator::Minus, expr } => self.expr(expr, carried) & !PASSED,
            Expr::UnaryOp { op: ast::UnaryOperator::Not, .. } => 0,
            Expr::BinaryOp { left, op, right } => match op {
                B::Eq | B::NotEq | B::Lt | B::LtEq | B::Gt | B::GtEq | B::Spaceship | B::And | B::Or | B::Xor => 0,
                B::Plus | B::Minus | B::Multiply | B::Divide | B::Modulo | B::MyIntegerDivide => (self.expr(left, carried) | self.expr(right, carried)) & !PASSED,
                // A bit operation, and any operator the walk does not know.
                _ => match self.expr(left, carried) | self.expr(right, carried) {
                    0 => 0,
                    reached => reached | ANY,
                },
            },
            Expr::Cast { .. } | Expr::Convert { .. } | Expr::TypedString { .. } | Expr::Interval(_) => 0,
            // An integer and a string whatever they are given.
            Expr::Position { .. } | Expr::Extract { .. } | Expr::Substring { .. } | Expr::Trim { .. } | Expr::Overlay { .. } | Expr::MatchAgainst { .. } => 0,
            Expr::Ceil { expr, .. } | Expr::Floor { expr, .. } => self.expr(expr, carried) & !PASSED,
            Expr::Collate { expr, .. } => self.expr(expr, carried),
            Expr::IsNull(_) | Expr::IsNotNull(_) | Expr::IsTrue(_) | Expr::IsNotTrue(_) | Expr::IsFalse(_) | Expr::IsNotFalse(_) | Expr::IsUnknown(_) | Expr::IsNotUnknown(_) => 0,
            Expr::InList { .. } | Expr::InSubquery { .. } | Expr::Between { .. } | Expr::Like { .. } | Expr::RLike { .. } | Expr::Exists { .. } => 0,
            // A JSON function's type is its own, whatever it is given.
            Expr::Function(f) if builtin(f).starts_with("json_") => 0,
            Expr::Function(f) => {
                let reached = match &f.args {
                    ast::FunctionArguments::None => 0,
                    ast::FunctionArguments::List(list) => list.args.iter().fold(0, |all, a| all | arg(a)),
                    ast::FunctionArguments::Subquery(q) => self.query(q, carried).iter().fold(0, |all, item| all | match item { Item::One(k) | Item::Star(k) => *k }),
                };
                // These hand one of their arguments back as it is; any other built-in computes a
                // value from them.
                const PASSING: &[&str] = &["coalesce", "ifnull", "if", "nullif", "greatest", "least", "any_value", "min", "max", "lag", "lead", "first_value", "last_value", "nth_value", "name_const"];
                // These are an integer whatever they are given (`unix_timestamp` is not: a
                // BIGINT for a date and a DECIMAL for a time with a fraction).
                const INTEGERS: &[&str] = &[
                    "length", "char_length", "character_length", "octet_length", "bit_length", "ascii", "ord", "locate", "instr", "find_in_set", "field", "strcmp", "year",
                    "month", "day", "dayofmonth", "dayofweek", "dayofyear", "quarter", "week", "weekday", "yearweek", "hour", "minute", "second", "microsecond", "datediff",
                    "to_days", "to_seconds", "crc32", "count", "sign", "isnull", "period_diff", "timestampdiff",
                ];
                // A bit function is a number or a string of bytes by what it is given.
                const BITS: &[&str] = &["bit_and", "bit_or", "bit_xor", "bit_count"];
                match builtin(f).as_str() {
                    // A stored function, by its schema: it returns the type it declares.
                    "" => 0,
                    name if INTEGERS.contains(&name) => 0,
                    name if PASSING.contains(&name) => reached,
                    name if BITS.contains(&name) && reached != 0 => reached | ANY,
                    _ => reached & !PASSED,
                }
            }
            Expr::Case { conditions, else_result, .. } => conditions.iter().fold(else_result.as_deref().map_or(0, |e| self.expr(e, carried)), |all, when| all | self.expr(&when.result, carried)),
            Expr::Subquery(q) => self.query(q, carried).iter().fold(0, |all, item| all | match item { Item::One(k) | Item::Star(k) => *k }),
            // An operator or a form the walk does not read: any placeholder may be in it.
            _ => match self.all | carried {
                0 => 0,
                reached => reached | ANY,
            },
        }
    }
}

/// The type of each result column an execution may answer with another type than the prepare's,
/// by position; `None` where the prepare's stands. Such a column is typed as either: a scalar
/// whose name lists both (`int8|float8`), which the renderer writes as a union.
///
/// A column a placeholder may reach ([`Flow`]): a number may come back a BIGINT, a DOUBLE or a
/// DECIMAL, a date as a DATE, a DATETIME, a TIME or a string, and a TIME or a JSON value is
/// unknown, as is any column a user variable or a bit operation over a placeholder may reach.
///
/// And an integer the statement computes, where the plan passes it through a temporary table (a
/// GROUP BY or an ORDER BY the server has no index for, DISTINCT, a window, SQL_BUFFER_RESULT):
/// the table's column is an INT where the expression's display length is under ten digits and a
/// BIGINT from there on, whatever the prepare typed it as. Measured on 8.4, `quarter(day)` and
/// `n > 1` prepare as BIGINT and answer INT, and `coalesce(n, 0)` and `lag(n) over (…)` prepare
/// as INT and answer BIGINT. Only a table's own column keeps its type: the prepare names the
/// table, and `views` says which names are no table's (none known: every one may be). A column
/// under WITH ROLLUP names no table.
///
/// Except beside a GROUP BY that rolls up inside parentheses ([`rolls_up_within`]), where a table's
/// own integer column may also be of the other width, though still of its type whatever is bound. Measured on 8.4.13, through SQL_BUFFER_RESULT, `u.id`
/// (an INT) answers as a BIGINT in `select u.id, (select json_object('t', p.title, 'k', u.id, 'c',
/// count(*)) from posts p where p.user_id = u.id group by p.title with rollup limit 1) from users u
/// group by u.id`, and so does the subquery `(select u.id from posts p where p.user_id = u.id group
/// by p.title with rollup limit 1)`, though the prepare names `users` for both; 8.4.11 answers the
/// first as an INT.
fn settle(sql: &str, lexed: &Lexed, rewritten: &lex::Rewritten, parsed: Option<&Statement>, raw: &MysqlDescribe, views: Option<&Views>) -> Vec<Option<Type>> {
    let kind = placeholder_kind;
    // The text outside strings, names and comments.
    let mut code = String::with_capacity(sql.len());
    let mut at = 0;
    for &(start, end) in &lexed.opaque {
        code.push_str(&sql[at..start]);
        code.push(' ');
        at = end;
    }
    code.push_str(&sql[at..]);
    let variables = code.replace("@@", "").contains('@');
    let all = raw.params.iter().fold(if variables { ANY } else { 0 }, |all, p| all | kind(p.r#type));
    // Where each `?` of the rewritten text stands, as the parser counts: lines and characters from 1.
    let mut kinds: HashMap<(u64, u64), u8> = HashMap::new();
    for (i, place) in crate::mysql_params::line_columns(rewritten).into_iter().enumerate() {
        kinds.insert(place, raw.params.get(i).map_or(all, |p| kind(p.r#type)));
    }
    let flow = Flow { kinds: &kinds, all };
    // What may reach each column, by position: the items before a wildcard count from the
    // start, those after the last one from the end, and the rest share what is between.
    let width = raw.columns.len();
    let reached: Vec<u8> = match (all, parsed) {
        (0, _) => vec![0; width],
        (_, Some(Statement::Query(q))) => {
            let items = flow.query(q, 0);
            let one = |item: &Item| match item {
                Item::One(k) | Item::Star(k) => *k,
            };
            let head: Vec<u8> = items.iter().take_while(|i| matches!(i, Item::One(_))).map(one).collect();
            let tail: Vec<u8> = if head.len() == items.len() { Vec::new() } else { items.iter().rev().take_while(|i| matches!(i, Item::One(_))).map(one).collect::<Vec<_>>().into_iter().rev().collect() };
            let middle = items[head.len()..items.len() - tail.len()].iter().fold(0, |all, i| all | one(i));
            if head.len() + tail.len() > width || (head.len() == items.len() && head.len() != width) {
                vec![all; width]
            } else {
                (0..width).map(|i| if i < head.len() { head[i] } else if i >= width - tail.len() { tail[i - (width - tail.len())] } else { middle }).collect()
            }
        }
        // A statement the engine does not read: any placeholder may reach any column.
        _ => vec![all; width],
    };
    let rolled = rolls_up_within(&code);
    raw.columns.iter().zip(&reached).map(|(c, reached)| settled(c, *reached, rolled, views)).collect()
}

/// [`settle`] of one value, a result column or a leaf of a document, that `reached` may reach.
fn settled(c: &crate::api::MysqlColumn, reached: u8, rolled: bool, views: Option<&Views>) -> Option<Type> {
    // A table's own column is of its type whatever is bound and whatever the plan, but
    // for the other integer width beside a nested rollup.
    let ty = column_type(c);
    if c.org_table.as_ref().is_some_and(|table| !table.is_empty() && views.is_some_and(|views| !views.holds(c))) {
        return other_width(c).filter(|other| rolled && *other != ty).map(|other| Type::union(vec![ty, other]));
    }
    match (widened(&ty, reached), other_width(c)) {
        (Some(either), Some(other)) if !either.members().contains(&other) && !either.is_unknown() => Some(Type::union(vec![either, other])),
        (None, Some(other)) if ty != other => Some(Type::union(vec![ty, other])),
        (widened, _) => widened,
    }
}

/// `ty`, a value's by [`settled`] or its definition, with what its width says where it is a table's own
/// column alone: any other value one digit or one bit wide is a TINYINT, or bits of no known number.
fn unflagged(c: &crate::api::MysqlColumn, ty: Type, views: Option<&Views>) -> Type {
    if flag_width(c) && !flag_column(c, views) { crate::mysql_types::unflagged(ty) } else { ty }
}

/// Whether a GROUP BY inside parentheses rolls up: a subquery's, a derived table's or a WITH
/// query's, as `code`, the text outside strings, names and comments, says. The word ROLLUP is
/// read wherever it stands, so a bare name `rollup` counts too.
fn rolls_up_within(code: &str) -> bool {
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'$';
    let bytes = code.as_bytes();
    let mut depth = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b'r' | b'R' if depth > 0 && bytes.get(i..i + 6).is_some_and(|w| w.eq_ignore_ascii_case(b"rollup")) && (i == 0 || !word(bytes[i - 1])) && !bytes.get(i + 6).is_some_and(|&b| word(b)) => return true,
            _ => {}
        }
    }
    false
}

/// The type a value of type `ty` may have where `reached` may reach it ([`Flow`]), if another.
/// A value the statement computes from a placeholder is of its family, and which member is the
/// value's to say: a number is a BIGINT, a DOUBLE or a DECIMAL, and a date a DATE, a DATETIME, a
/// TIME or, from a string written into the text, a string. Where a placeholder that takes a
/// string may be handed back as it is, so is a number.
fn widened(ty: &Type, reached: u8) -> Option<Type> {
    if reached & ANY != 0 {
        return Some(Type::unknown());
    }
    if reached & PLACEHOLDERS == 0 {
        return None;
    }
    match &ty.kind {
        TyKind::Json(_) | TyKind::JsonEncoded(_) | TyKind::Duration(_) => return Some(Type::unknown()),
        TyKind::Unknown => return None,
        _ => {}
    }
    let string = reached & PASSED != 0 && reached & (DECIMAL | TEMPORAL | OTHER) != 0;
    crate::mysql_types::widened(ty, string)
}

/// Whether a statement's first word makes it a write or a SELECT, which return no result set when
/// the prepare gives them no columns (a `CALL` does not say what its procedure returns).
fn opens_without_result_sets(sql: &str) -> bool {
    let (lexemes, _, _) = syntax::mysql::scan::lexemes(sql, syntax::mysql::Options::default());
    let first = lexemes.iter().map(|l| &sql[l.start as usize..l.end as usize]).find(|t| *t != "(");
    first.is_some_and(|w| ["DELETE", "UPDATE", "INSERT", "REPLACE", "SELECT", "WITH"].iter().any(|k| w.eq_ignore_ascii_case(k)))
}

/// Whether a query's rows go into variables or a file (`select … into @n`), so it returns none.
fn assigns(q: &ast::Query) -> bool {
    fn body(set: &SetExpr) -> bool {
        match set {
            SetExpr::Select(s) => s.into.is_some(),
            SetExpr::Query(q) => body(&q.body),
            // A set operation's INTO is its last SELECT's, which takes the rows of the whole.
            SetExpr::SetOperation { left, right, .. } => body(left) || body(right),
            _ => false,
        }
    }
    body(&q.body)
}

/// What about a query a query written around it would undo or could not take
/// ([`reylo_engine_core::api::Outer`]): its outermost ORDER BY, its LIMIT or FETCH, and its locking clause,
/// its parentheses' own included.
fn outer(q: &ast::Query) -> reylo_engine_core::api::Outer {
    let own = reylo_engine_core::api::Outer { order: q.order_by.is_some(), limit: q.limit_clause.is_some() || q.fetch.is_some(), lock: !q.locks.is_empty(), ..Default::default() };
    match q.body.as_ref() {
        SetExpr::Query(inner) => {
            let inner = outer(inner);
            reylo_engine_core::api::Outer { order: own.order || inner.order, limit: own.limit || inner.limit, lock: own.lock || inner.lock, ..Default::default() }
        }
        _ => own,
    }
}

/// The kind of statement the analysis says it is: a write's, WITH-led or not ([`write`]).
fn kind(read: Option<&Statement>) -> Option<StatementKind> {
    let read = read?;
    Some(match write(read).unwrap_or(read) {
        Statement::Query(_) => StatementKind::Select,
        Statement::Insert(_) => StatementKind::Insert,
        Statement::Update(_) => StatementKind::Update,
        Statement::Delete(_) => StatementKind::Delete,
        _ => StatementKind::Other,
    })
}

/// The write a statement is: an INSERT, an UPDATE or a DELETE, or the UPDATE or DELETE a WITH
/// clause leads, which the tree holds as a query whose body is the write. Everything that turns on
/// whether a statement writes reads it here, never off the tree's top.
pub(crate) fn write(statement: &Statement) -> Option<&Statement> {
    match statement {
        Statement::Insert(_) | Statement::Update(_) | Statement::Delete(_) => Some(statement),
        Statement::Query(q) => match q.body.as_ref() {
            SetExpr::Update(s) | SetExpr::Delete(s) => Some(s),
            _ => None,
        },
        _ => None,
    }
}

/// How far a statement's tree may go: 200 levels of nesting, which a call's arguments, a
/// parenthesized operand and a CASE each spend one of and a subquery two, and chains of 2,000
/// operators (`a or b or …`, `a + b + …`, `… union all …`), each a level of the tree the chain
/// makes, which every walk of the engine and the tree's drop then recurse through. A statement past
/// either is an error to parse, left to the server's describe, never an overflow of the stack.
///
/// The engine runs natively alone, on [`reylo_engine_core::stack::STACK_BYTES`], and in a Rust project's
/// macro unoptimized: there, on 64 MiB of stack, a chain of 4,000 operators, or 500 nested calls, is
/// read, and twice either overflows it, so each bound is half of what that build reads or less. MySQL
/// itself refuses most statements deeper than these: 500 nested CASEs, 64 nested subqueries and a
/// sum of 4,000 terms each overrun its thread's stack or its nesting limit (8.4, 2026-11-24).
const BOUNDS: syntax::mysql::Bounds = syntax::mysql::Bounds { depth: 200, chain: 2_000 };

/// The note on a statement past [`BOUNDS`], which is typed from the server's prepare alone.
pub(crate) fn too_deep_note() -> String {
    format!(
        "This statement nests deeper than the analysis reads, so it is typed from the server's prepare alone: each column it returns may be null, in any number of rows. The analysis reads {} levels of nesting, which a call's arguments, a parenthesized operand and a CASE each spend one of and a subquery two, and chains of up to {} operators, as `a or b or …`, `a + b + …` or a UNION's queries.",
        BOUNDS.depth, BOUNDS.chain
    )
}

/// The statements of `sql` as the session reads them, within [`BOUNDS`].
fn parse(dialect: &SessionDialect, sql: &str) -> Result<Vec<Statement>, syntax::mysql::ParseError> {
    syntax::mysql::parse(sql, dialect.options(), BOUNDS)
}

/// The statements of `sql` as a session with the default `sql_mode` reads them, as the server prints a view's
/// definition.
pub(crate) fn parse_default(sql: &str) -> Result<Vec<Statement>, syntax::mysql::ParseError> {
    parse(&SessionDialect::default(), sql)
}

/// An expression alone, such as a table's CHECK clause, as a session with the default `sql_mode` reads it.
pub(crate) fn parse_expr(text: &str) -> Option<Expr> {
    syntax::mysql::parse_expr(text, syntax::mysql::Options::default(), BOUNDS).ok()
}

/// What may reach each item of a probe's select list. A probe is the engine's own text, where a
/// `?` is not where the statement's was, so any of the probe's placeholders may stand anywhere.
fn probe_flow(sql: &str, described: &MysqlDescribe, dialect: &SessionDialect) -> Vec<u8> {
    let all = described.params.iter().fold(0, |all, p| all | placeholder_kind(p.r#type));
    let unread = vec![if all == 0 { 0 } else { all | ANY }; described.columns.len()];
    let Ok(mut statements) = parse(dialect, sql) else { return unread };
    let (Some(Statement::Query(q)), None) = (statements.pop(), statements.pop()) else { return unread };
    let kinds = HashMap::new();
    let flow = Flow { kinds: &kinds, all };
    let items = match probed_items(&q) {
        Some((before, inner)) => flow.query(inner, flow.tables(&q, before)),
        None => flow.query(&q, 0),
    };
    items.iter().map(|item| match item { Item::One(k) | Item::Star(k) => *k }).collect()
}

/// The derived table a probe reads its items through where it needs one ([`crate::mysql_shape`]), whose
/// select list is the items, with the tables before it.
fn probed_items(q: &Query) -> Option<(&[TableWithJoins], &Query)> {
    let SetExpr::Select(select) = q.body.as_ref() else { return None };
    let (last, before) = select.from.split_last()?;
    match &last.relation {
        TableFactor::Derived { subquery, alias: Some(alias), .. } if alias.name.value == crate::mysql_shape::WRAPPED => Some((before, subquery)),
        _ => None,
    }
}

/// The kind of a placeholder the server typed with this protocol type.
fn placeholder_kind(code: u32) -> u8 {
    match code {
        1 | 2 | 3 | 8 | 9 | 13 => INTEGER,
        4 | 5 => FLOAT,
        0 | 246 => DECIMAL,
        7 | 10 | 11 | 12 | 14 => TEMPORAL,
        _ => OTHER,
    }
}

/// The integer type a temporary table gives an expression the prepare typed as the other one:
/// an INT under ten digits of display length, a BIGINT from ten on. A length the host did not
/// send may be either.
fn other_width(c: &crate::api::MysqlColumn) -> Option<Type> {
    match c.r#type {
        1 | 2 | 3 | 9 | 13 if c.length.is_none_or(|l| l > 9) => Some(crate::mysql_types::bigint()),
        8 if c.length.is_none_or(|l| l <= 9) => Some(crate::mysql_types::of(3, c.flags, c.charset, None)),
        _ => None,
    }
}

/// Whether a column's prepare says it is one digit or one bit wide: a TINYINT(1), which MySQL's
/// BOOLEAN is, or a BIT(1). MySQL 8 reports a TINYINT's display width only where it is 1 (every
/// other TINYINT reports 4), and a BIT's width is its own (measured on 8.4.11 and 9.7.2,
/// wiki/driver-decoding.md).
fn flag_width(c: &crate::api::MysqlColumn) -> bool {
    matches!((c.r#type, c.length), (1 | 16, Some(1)))
}

/// Whether a result column is a table's own column, read straight from it (through a derived
/// table or a WITH query too, which the prepare traces to the table), so that its values are the
/// table's, of the type its definition says. An expression names no table, and a view's column
/// may be an expression whose width says nothing, so neither is one; nor is any column where the
/// views are not known.
fn table_column(c: &crate::api::MysqlColumn, views: Option<&Views>) -> bool {
    let named = |s: &Option<String>| s.as_ref().is_some_and(|s| !s.is_empty());
    named(&c.org_name) && c.org_table.as_ref().is_some_and(|table| !table.is_empty() && views.is_some_and(|views| !views.holds(c)))
}

/// Whether a result column is a table's own TINYINT(1) or BIT(1) column ([`table_column`]): what
/// an application stores a truth value in.
fn flag_column(c: &crate::api::MysqlColumn, views: Option<&Views>) -> bool {
    flag_width(c) && table_column(c, views)
}

/// The type of the column each parameter is written to ([`crate::mysql_params::Typed::written`]),
/// by the parameter's name, as a read of that column gives it. A view's column that takes a write
/// is its table's. A table the server won't prepare a read of leaves its parameters as they are.
fn written_types(typed: &crate::mysql_params::Typed, host: &Host) -> Lazy<HashMap<String, Type>> {
    let mut tables: Vec<(&str, Vec<&str>)> = Vec::new();
    for (table, column) in typed.written.values() {
        match tables.iter_mut().find(|(name, _)| name == table) {
            Some((_, columns)) if columns.contains(&column.as_str()) => {}
            Some((_, columns)) => columns.push(column),
            None => tables.push((table, vec![column])),
        }
    }
    tables.sort_unstable();
    for (_, columns) in &mut tables {
        columns.sort_unstable();
    }
    let ident = |name: &str| format!("`{}`", name.replace('`', "``"));
    let no_views = Views::default();
    let mut read: HashMap<(&str, &str), Type> = HashMap::new();
    let mut pending = false;
    for (table, columns) in &tables {
        let list: Vec<String> = columns.iter().map(|c| ident(c)).collect();
        match host.describe(&format!("SELECT {} FROM {}", list.join(", "), ident(table))) {
            None => pending = true,
            Some(Ok(described)) => {
                for (c, column) in described.columns.iter().zip(columns) {
                    let charset = typed.tables.column(table, column).and_then(|(_, column)| column.charset.as_deref());
                    read.insert((*table, *column), defined_type(c, Some(&no_views), charset));
                }
            }
            Some(Err(_)) => {}
        }
    }
    if pending {
        return None;
    }
    Some(typed.written.iter().filter_map(|(param, (table, column))| Some((param.clone(), read.get(&(table.as_str(), column.as_str()))?.clone()))).collect())
}

/// A result column's type, as its prepare describes it ([`crate::mysql_types::of`]).
fn column_type(c: &crate::api::MysqlColumn) -> Type {
    crate::mysql_types::of(c.r#type, c.flags, c.charset, c.length)
}

/// Whether a result column's values are stored under the definition the prepare reports: a table's
/// own column ([`table_column`]) of a schema the prepare names, other than `information_schema`.
/// An expression names no schema, even where it names a table, as a column of `information_schema`'s
/// own views does (`TABLES.TABLE_COMMENT`) and JSON_TABLE's do. [`VIEWS_QUERY`] does not list those
/// views, and the columns of them that do name the schema are read from the data dictionary, so the
/// reported length of neither is known to bound its values.
fn stored_column(c: &crate::api::MysqlColumn, views: Option<&Views>) -> bool {
    table_column(c, views) && c.schema.as_deref().is_some_and(|schema| !schema.is_empty() && !schema.eq_ignore_ascii_case("information_schema"))
}

/// A result column's type, narrowed by its definition where its values are stored under it
/// ([`stored_column`], [`crate::mysql_types::declared`]), in the character set its column stores, and a time's
/// by the digits the server writes it with wherever it comes from.
fn defined_type(c: &crate::api::MysqlColumn, views: Option<&Views>, charset: Option<&str>) -> Type {
    let ty = column_type(c);
    if stored_column(c, views) { crate::mysql_types::declared(ty, c, charset) } else { crate::mysql_types::timed(ty, c) }
}

/// Each `?` the prepare typed as a VECTOR wrapped in `to_vector(…)`, so that it binds the text of
/// its floats (`[1,2.5]`), which the server reads as a VECTOR wherever it stands. A VECTOR's bytes
/// would not do on every driver: mariadb and PlanetScale write every value into the statement's
/// text, where bytes are a binary string, which MySQL takes for a VECTOR column or a function's
/// argument but refuses beside `=` ("Incorrect arguments to =", 9.7.2). `to_vector` is
/// `string_to_vector`'s other name.
fn vectors_as_text(rewritten: lex::Rewritten, raw: &MysqlDescribe) -> lex::Rewritten {
    if !raw.params.iter().any(|p| p.r#type == 242) {
        return rewritten;
    }
    let mut sql = String::with_capacity(rewritten.sql.len() + 11 * raw.params.len());
    let mut spans = Vec::with_capacity(rewritten.spans.len());
    let mut tokens = Vec::with_capacity(rewritten.tokens.len());
    let mut from = 0;
    for (i, &(os, oe, rs, re)) in rewritten.spans.iter().enumerate() {
        sql.push_str(&rewritten.sql[from..rs]);
        let start = sql.len();
        let vector = raw.params.get(i).is_some_and(|p| p.r#type == 242);
        if vector {
            sql.push_str("to_vector(");
        }
        let inner_start = sql.len();
        sql.push_str(&rewritten.sql[rs..re]);
        if let Some(tok) = rewritten.tokens.get(i) {
            tokens.push(lex::Token { start: inner_start + (tok.start - rs), end: inner_start + (tok.end - rs), name: tok.name.clone() });
        }
        if vector {
            sql.push(')');
        }
        spans.push((os, oe, start, sql.len()));
        from = re;
    }
    sql.push_str(&rewritten.sql[from..]);
    // Each text the rewrite added moved with the wraps before it.
    let moved = |p: usize| rewritten.spans.iter().zip(&spans).filter(|((_, _, _, re), _)| *re <= p).last().map_or(p, |((_, _, _, re), (_, _, _, new_re))| p - re + new_re);
    let inserted = rewritten.inserted.iter().map(|&(at, rs, re)| (at, moved(rs), moved(re))).collect();
    lex::Rewritten { sql, order: rewritten.order, spans, tokens, inserted }
}

/// How many bytes of a statement's text MySQL quotes in a syntax error.
const QUOTED: usize = 80;

/// Where in the author's text a syntax error points ([`near`]), as its start and its length: at
/// least the first character whole, which may take several bytes (a no-break space, a curly quote).
/// Both ends are on a character's boundary, or the error is left on the whole statement.
fn placed(sql: &str, rewritten: &lex::Rewritten, message: &str) -> Option<(usize, usize)> {
    let (start, end) = near(&rewritten.sql, message)?;
    let start = rewritten.to_original(start);
    let first = sql.get(start..)?.chars().next()?.len_utf8();
    let end = rewritten.to_original(end).max(start + first);
    sql.is_char_boundary(end).then_some((start, end - start))
}

/// The bytes of `sql` a syntax error points at, the one error MySQL places: `near` the text from
/// there to the statement's end, which the server reads without the semicolons and spaces after it,
/// or to [`QUOTED`] bytes. A text that long may be cut, so it is found by itself, where the statement
/// holds it once, though the statement ends with it too. An error at the statement's end, one in
/// another language, and text the message can't hold (it is in utf8mb3) are left on the whole
/// statement.
fn near(sql: &str, message: &str) -> Option<(usize, usize)> {
    let (rest, _) = message.split_once(" near '")?.1.rsplit_once("' at line ")?;
    if rest.is_empty() {
        return None;
    }
    let start = match sql.trim_end_matches(|c: char| c == ';' || c.is_ascii_whitespace()).strip_suffix(rest).filter(|_| rest.len() < QUOTED) {
        Some(before) => before.len(),
        None => sql.find(rest).filter(|at| sql.rfind(rest) == Some(*at))?,
    };
    let word = rest.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | ':'))).unwrap_or(rest.len());
    Some((start, start + word))
}

/// The name mysql2 gives a server error (`err.code`), which a message prints after the server's
/// text: the errors a prepare of a statement answers with. An error not listed here goes without a
/// name, where mysql2 would have one; the descriptor's code is the number either way.
fn error_name(code: u16) -> Option<&'static str> {
    Some(match code {
        1046 => "ER_NO_DB_ERROR",
        1048 => "ER_BAD_NULL_ERROR",
        1051 => "ER_BAD_TABLE_ERROR",
        1052 => "ER_NON_UNIQ_ERROR",
        1054 => "ER_BAD_FIELD_ERROR",
        1055 => "ER_WRONG_FIELD_WITH_GROUP",
        1056 => "ER_WRONG_GROUP_FIELD",
        1060 => "ER_DUP_FIELDNAME",
        1064 => "ER_PARSE_ERROR",
        1066 => "ER_NONUNIQ_TABLE",
        1093 => "ER_UPDATE_TABLE_USED",
        1109 => "ER_UNKNOWN_TABLE",
        1111 => "ER_INVALID_GROUP_FUNC_USE",
        1136 => "ER_WRONG_VALUE_COUNT_ON_ROW",
        1140 => "ER_MIX_OF_GROUP_FUNC_AND_FIELDS",
        1146 => "ER_NO_SUCH_TABLE",
        1210 => "ER_WRONG_ARGUMENTS",
        1222 => "ER_WRONG_NUMBER_OF_COLUMNS_IN_SELECT",
        1235 => "ER_NOT_SUPPORTED_YET",
        1241 => "ER_OPERAND_COLUMNS",
        1242 => "ER_SUBQUERY_NO_1_ROW",
        1247 => "ER_ILLEGAL_REFERENCE",
        1248 => "ER_DERIVED_MUST_HAVE_ALIAS",
        1250 => "ER_TABLENAME_NOT_ALLOWED_HERE",
        1267 => "ER_CANT_AGGREGATE_2COLLATIONS",
        1295 => "ER_UNSUPPORTED_PS",
        1305 => "ER_SP_DOES_NOT_EXIST",
        1318 => "ER_SP_WRONG_NO_OF_ARGS",
        1327 => "ER_SP_UNDECLARED_VAR",
        1353 => "ER_VIEW_WRONG_LIST",
        1356 => "ER_VIEW_INVALID",
        1364 => "ER_NO_DEFAULT_FOR_FIELD",
        1390 => "ER_PS_MANY_PARAM",
        1582 => "ER_WRONG_PARAMCOUNT_TO_NATIVE_FCT",
        1583 => "ER_WRONG_PARAMETERS_TO_NATIVE_FCT",
        1630 => "ER_FUNC_INEXISTENT_NAME_COLLISION",
        3140 => "ER_INVALID_JSON_TEXT",
        3143 => "ER_INVALID_JSON_PATH",
        3554 => "ER_NO_SYSTEM_TABLE_ACCESS",
        3579 => "ER_WINDOW_NO_SUCH_WINDOW",
        3593 => "ER_WINDOW_INVALID_WINDOW_FUNC_USE",
        _ => return None,
    })
}

/// The places, among the statement's `?`s, of the parameters MySQL types from a NULL beside them
/// (`greatest(null, ?)`, `coalesce(?, null, 1)`, `if(c, ?, null)`): the server gives such a
/// parameter NULL's own type, a binary string, as it gives one compared with a binary column, and
/// no field of the prepare tells the two apart. The server does: prepared again with each NULL a
/// `NULLIF('', '')` ([`nulls_written`]), a NULL of text that takes the collation beside it as a
/// string literal does (`CAST(NULL AS CHAR)` brings one of its own, which a comparison with a
/// column of another refuses), such a parameter turns to text, where one a binary column, a cast or
/// a binary literal types stays binary. A statement with no binary string parameter or column, or
/// no NULL, asks nothing more, and one whose second prepare fails keeps its types.
///
/// The NULL a CASE with no ELSE gives where no WHEN holds types what holds it too, though not the
/// parameter beside it: `min(case when c then ? end)` prepares its parameter as text and its column
/// as a binary string, which the binary protocol returns and the text protocol does not. Each such
/// CASE is asked alone ([`implied_elses`]): where its NULL, written as `ELSE NULLIF('', '')`, turns a
/// binary column to text, the parameters that NULL written as `ELSE NULL` types as a binary string,
/// and the text one as text, are the ones it types. A CASE whose NULL types no column, as one the
/// server types as text, leaves its parameters as they are.
fn typed_by_null(sql: &str, raw: &MysqlDescribe, dialect: &SessionDialect, host: &Host) -> Lazy<HashSet<usize>> {
    let binary = |code: u32, charset: u32| charset == crate::mysql_types::BINARY && crate::mysql_types::string(code);
    if raw.params.is_empty() {
        return Some(HashSet::new());
    }
    let options = dialect.options();
    // The parameters a NULL types as a binary string in `typed` and as text in `text`.
    let typed_by = |typed: &MysqlDescribe, text: &MysqlDescribe| -> HashSet<usize> {
        if typed.params.len() != raw.params.len() || text.params.len() != raw.params.len() {
            return HashSet::new();
        }
        typed.params.iter().zip(&text.params).enumerate().filter(|(_, (was, now))| binary(was.r#type, was.charset) && !binary(now.r#type, now.charset)).map(|(i, _)| i).collect()
    };
    // A NULL the statement writes, every one at once; and each CASE's implied NULL as text, every
    // such CASE in the same round.
    let written = raw.params.iter().any(|p| binary(p.r#type, p.charset)).then(|| nulls_written(sql, options, TEXT_NULL)).flatten().map(|probe| host.describe(&probe));
    let ends = if raw.columns.iter().any(|c| binary(c.r#type, c.charset)) { implied_elses(sql, options) } else { Vec::new() };
    let texts: Vec<_> = ends.iter().map(|&at| host.describe(&with_else(sql, at, TEXT_NULL))).collect();
    let mut out = match written {
        Some(answer) => answer?.map(|text| typed_by(raw, &text)).unwrap_or_default(),
        None => HashSet::new(),
    };
    let texts: Vec<_> = texts.into_iter().collect::<Option<Vec<_>>>()?;
    // The CASEs whose NULL as text turns a binary column to text, each with that prepare.
    let typing: Vec<(usize, MysqlDescribe)> = ends
        .iter()
        .zip(texts)
        .filter_map(|(&at, text)| text.ok().filter(|t| t.columns.len() == raw.columns.len() && raw.columns.iter().zip(&t.columns).any(|(was, now)| binary(was.r#type, was.charset) && !binary(now.r#type, now.charset))).map(|t| (at, t)))
        .collect();
    let nulls: Vec<_> = typing.iter().map(|(at, _)| host.describe(&with_else(sql, *at, "NULL"))).collect();
    for ((_, text), null) in typing.iter().zip(nulls.into_iter().collect::<Option<Vec<_>>>()?) {
        if let Ok(null) = null {
            out.extend(typed_by(&null, text));
        }
    }
    Some(out)
}

/// A NULL of text with no collation of its own ([`typed_by_null`]).
const TEXT_NULL: &str = "NULLIF('', '')";

/// `sql` with `ELSE value` written before the END at `at`.
fn with_else(sql: &str, at: usize, value: &str) -> String {
    format!("{}ELSE {value} {}", &sql[..at], &sql[at..])
}

/// The spans of `sql`'s lexemes.
fn spans(sql: &str, options: syntax::mysql::Options) -> Vec<(usize, usize)> {
    syntax::mysql::scan::lexemes(sql, options).0.iter().map(|l| (l.start as usize, l.end as usize)).collect()
}

/// Whether the lexeme at `i` is the keyword `w`, which a `.` before it makes a name instead
/// (`e.end`, `t.null`).
fn keyword(sql: &str, spans: &[(usize, usize)], i: Option<usize>, w: &str) -> bool {
    let text = |i: usize| spans.get(i).map(|&(start, end)| &sql[start..end]);
    i.is_some_and(|i| text(i).is_some_and(|t| t.eq_ignore_ascii_case(w)) && (i == 0 || text(i - 1) != Some(".")))
}

/// Where the END of each CASE of `sql` that has no ELSE stands, as an offset into it.
fn implied_elses(sql: &str, options: syntax::mysql::Options) -> Vec<usize> {
    let spans = spans(sql, options);
    let word = |i: usize, w: &str| keyword(sql, &spans, Some(i), w);
    // Per CASE open around the lexeme, whether it has its ELSE.
    let (mut cases, mut out): (Vec<bool>, Vec<usize>) = (Vec::new(), Vec::new());
    for (i, &(start, _)) in spans.iter().enumerate() {
        if word(i, "case") {
            cases.push(false);
        } else if word(i, "else") {
            if let Some(has) = cases.last_mut() {
                *has = true;
            }
        } else if word(i, "end") && cases.pop() == Some(false) {
            out.push(start);
        }
    }
    out
}

/// `sql` with each NULL that is a value written `null`, or `None` where it has none: not the NULL
/// of `IS NULL` or `IS NOT NULL`, nor of `NULL ON EMPTY` and `NULL ON ERROR`.
fn nulls_written(sql: &str, options: syntax::mysql::Options, null: &str) -> Option<String> {
    let spans = spans(sql, options);
    let word = |i: Option<usize>, w: &str| keyword(sql, &spans, i, w);
    let (mut out, mut from) = (String::with_capacity(sql.len() + 64), None);
    for (i, &(start, end)) in spans.iter().enumerate() {
        let (before, after) = (|k: usize| i.checked_sub(k), Some(i + 1));
        if !word(Some(i), "null") || word(before(1), "is") || (word(before(1), "not") && word(before(2), "is")) || word(after, "on") {
            continue;
        }
        out.push_str(&sql[from.unwrap_or(0)..start]);
        out.push_str(null);
        from = Some(end);
    }
    let from = from?;
    out.push_str(&sql[from..]);
    Some(out)
}

/// A parameter's type from the server's context guess. Every integer context comes back as
/// LONGLONG, whatever the column's width, so an integer parameter is a BIGINT, UNSIGNED where
/// the server says so, as beside an unsigned expression or in a LIMIT, where no column
/// the statement names says less ([`crate::mysql_params::declared`]). A YEAR
/// context stays a YEAR, which reads the number 0 as 0000 and its text as 2000, so the run time
/// binds it as a number. A BIT context comes back as BIT with the length 64, whatever the
/// column's, and a BIT(1) column is a truth value where a row holds it, so the parameter is either.
fn param_type(code: u32, flags: u32, charset: u32) -> Type {
    match code {
        13 => crate::mysql_types::of(13, 0, charset, None),
        1 | 2 | 3 | 8 | 9 => crate::mysql_types::of(8, flags, 0, None),
        16 => Type::union(vec![Type::boolean(), crate::mysql_types::bits(None)]),
        _ => crate::mysql_types::of(code, 0, charset, None),
    }
}

/// What the prepares of a plan's probes, and the engine's reading of them, say of each leaf, by its probe
/// and its place there.
struct Leaves<'a> {
    outcomes: &'a [Option<MysqlDescribe>],
    plan: &'a crate::mysql_shape::Plan,
    /// What each holds, where every value is known.
    values: &'a [Vec<crate::mysql_literals::Values>],
    /// What may reach each ([`probe_flow`]).
    flows: &'a [Vec<u8>],
    /// The type of each that is an ENUM or a SET, with its labels ([`crate::mysql_labels`]).
    labels: &'a [Vec<Option<Type>>],
    /// The JSON Schema a CHECK holds each to.
    documents: &'a [Vec<Option<Value>>],
    views: &'a Views,
}

/// One shape plus its probes' prepares as the column's type and whether it is never NULL. A leaf is
/// typed as a result column of its value is ([`settled`], [`unflagged`]), and one
/// stored under its definition ([`stored_column`]) takes its narrowing, its `TEXT`'s capacity
/// counted in code points, since the probe's origin may be a derived column's own name; text
/// MySQL writes into a document as its bytes is marked so ([`crate::mysql_types::in_encoding`]).
/// `inside` says the shape stands inside a document, where a JSON value that is JSON's null is a null.
fn resolve(shape: &Shape, leaves: &Leaves, inside: bool) -> (Type, bool) {
    let &Leaves { outcomes, plan, values, flows, labels, documents, views } = leaves;
    // A value inside the document, in its slot: nullable where it may be NULL.
    let child = |s: &Shape| {
        let (ty, non_null) = resolve(s, leaves, true);
        Slot::new(ty, !non_null)
    };
    // The server's flag, or what the statement's groups and tests say of a value, or either of the
    // argument a call is as NULL as.
    let proven = |leaf: (usize, usize)| plan.never_null.contains(&leaf) || outcomes.get(leaf.0).and_then(|o| o.as_ref()?.columns.get(leaf.1)).is_some_and(|c| c.flags & 1 != 0);
    let flagged = |c: &crate::api::MysqlColumn| c.flags & 1 != 0 || matches!(shape, Shape::Column { probe, index } if proven((*probe, *index)) || plan.follows.iter().any(|(call, argument)| *call == (*probe, *index) && proven(*argument)));
    // A value inside the document, narrowed to the ones its expression holds.
    let narrowed = |ty: Type, probe: usize, index: usize| match values.get(probe).and_then(|items| items.get(index)?.as_deref()) {
        Some(held) if inside => reylo_engine_core::literal::narrow_inside(&ty, held).unwrap_or(ty),
        _ => ty,
    };
    match shape {
        Shape::Object { fields, non_null, skips_nulls: false } => {
            let fields = fields
                .iter()
                .map(|(k, s)| {
                    let Slot { ty, nullable } = child(s);
                    Field::new(k.clone(), ty, nullable)
                })
                .collect();
            (Type::structure(fields), *non_null)
        }
        Shape::Array { items, non_null, .. } => (Type::array(child(items)), *non_null),
        Shape::Tuple { items, non_null, skips_nulls: false } => (Type::new(TyKind::Tuple(TupleType { elements: items.iter().map(child).collect(), ..TupleType::default() })), *non_null),
        // An object of any keys: a map from them, each value in one slot.
        Shape::Record { values, non_null, .. } => (crate::shape::record(child(values)), *non_null),
        Shape::Column { probe, index } => match outcomes.get(*probe).and_then(|o| o.as_ref()).and_then(|o| o.columns.get(*index)) {
            Some(c) if plan.truths.contains(&(*probe, *index)) => (narrowed(Type::boolean(), *probe, *index), flagged(c)),
            // A BIT's bytes or its digits, written as a BIT's bytes ([`computed_bit`]).
            Some(c) if computed_bit(c, Some(views)) => (Type::unknown(), flagged(c)),
            Some(c) => {
                let at = |of: &[Vec<Option<Type>>]| of.get(*probe).and_then(|l| l.get(*index)).cloned().flatten();
                let ty = at(labels).unwrap_or_else(|| unflagged(c, defined_type(c, Some(views), None), Some(views)));
                // Text MySQL writes as its bytes, which core's table of JSON writers refuses: the
                // engine's session sets no `character_set_results`, so the prepare names each
                // value's own character set, an expression's and a view's column's alike.
                let ty = match crate::mysql_types::unconverted_in_json(c.charset) {
                    Some(encoding) => crate::mysql_types::in_encoding(ty, encoding),
                    None => ty,
                };
                // A TINYINT the server computes may merge a YEAR, which MySQL before 9.2 prepares as
                // a TINYINT and a document holds whole (2026): inside one it is the SMALLINT MySQL 9.2
                // merges them into.
                let ty = if inside && c.r#type == 1 && !table_column(c, Some(views)) { crate::mysql_types::of(2, c.flags, c.charset, c.length) } else { ty };
                let ty = flows.get(*probe).and_then(|f| f.get(*index)).and_then(|reached| settled(c, *reached, false, Some(views))).unwrap_or(ty);
                // A JSON column a CHECK holds to a JSON Schema: the values it admits.
                let ty = match documents.get(*probe).and_then(|d| d.get(*index)).cloned().flatten() {
                    Some(schema) if ty.is_json() && ty.schema().is_none() => Type { kind: Type::json_schema_of(schema).kind, ..ty },
                    _ => ty,
                };
                // A member of such a column: what the schema holds there.
                let found = plan.members.iter().find(|(leaf, _)| *leaf == (*probe, *index)).and_then(|(_, read)| member_found(read, outcomes, documents));
                let ty = match &found {
                    Some(found) => member_type(ty, found),
                    None => ty,
                };
                // A JSON document a column holds is, inside another, what it holds.
                let ty = crate::mysql_types::content(ty);
                // JSON the statement did not build may be JSON's null (`'null'` in a NOT NULL JSON
                // column), which a document holds as a null, unless the JSON Schema a CHECK holds
                // it to refuses null; at the top it is the column's value.
                let non_null = flagged(c) || found.is_some_and(|f| f.certain);
                // Last, over all the value may be.
                (narrowed(ty, *probe, *index), non_null)
            }
            None => (Type::unknown(), false),
        },
        // The constructor's document where MySQL keeps the guard JSON, or a cast to JSON parses its
        // text; a text a document holds is a string. A `?` that reaches the guard may be sent as one,
        // and bytes are written as a string whose form turns on the server's version.
        Shape::Guarded { shape, probe, index, parsed } => {
            let column = outcomes.get(*probe).and_then(|o| o.as_ref()).and_then(|o| o.columns.get(*index));
            let placed = flows.get(*probe).and_then(|f| f.get(*index)).is_none_or(|reached| reached & (ANY | PLACEHOLDERS) != 0);
            let (ty, non_null) = resolve(shape, leaves, inside);
            match column {
                Some(_) if placed => (Type::unknown(), false),
                Some(c) if c.r#type == 245 => (ty, non_null),
                Some(c) if matches!(crate::mysql_types::of(c.r#type, c.flags, c.charset, c.length).kind, TyKind::String(_)) => match crate::mysql_types::unconverted_in_json(c.charset) {
                    _ if *parsed => (ty, non_null),
                    Some(encoding) => (crate::mysql_types::in_encoding(Type::string(), encoding), non_null),
                    None => (Type::string(), non_null),
                },
                _ => (Type::unknown(), false),
            }
        }
        // A value the query may hand back NULL whatever its probe says ([`crate::mysql_shape`]).
        Shape::Nullable(inner) => (resolve(inner, leaves, inside).0, false),
        // One of several values the statement builds: a `CASE`'s is NULL where the branch it takes
        // is, and a `coalesce`'s only where every value it may take is.
        Shape::Choice { arms, first } => {
            let mut members = Vec::with_capacity(arms.len());
            let mut non_null = !*first;
            for arm in arms {
                let (ty, arm_non_null) = resolve(arm, leaves, inside);
                members.push(ty);
                if *first {
                    non_null |= arm_non_null;
                } else {
                    non_null &= arm_non_null;
                }
            }
            // One that is a column whose document was not read may be any JSON, and so may the whole.
            match members.iter().any(|ty| matches!(ty.kind, TyKind::Json(_))) {
                true => (Type::json(), non_null),
                false => (crate::shape::one_of(members), non_null),
            }
        }
        _ => (Type::unknown(), false),
    }
}

/// What a member read ([`crate::mysql_shape::member`]) finds where a CHECK holds its column to a
/// JSON Schema ([`member_found`]).
#[derive(Debug, Clone)]
struct Found {
    /// The canonical schema of the values at its path ([`crate::schema_type::at_steps`]).
    schema: Value,
    /// Whether it finds one for certain: the column is never NULL, each key's object holds the key,
    /// and each index's array is that long. MySQL answers a member that is not there with SQL NULL, and a JSON null that is with JSON's
    /// null, or with the text `null` where the read unquotes.
    certain: bool,
    /// Whether the read unquotes what it finds.
    text: bool,
}

/// What a member read finds ([`Found`]), from its column's probe: `None` where no CHECK holds the
/// column to a JSON Schema ([`documents`]). A key reads a member of an object alone, never an
/// array's element, and an index an element only where the schema says an array is there.
fn member_found(read: &crate::mysql_shape::Member, outcomes: &[Option<MysqlDescribe>], documents: &[Vec<Option<Value>>]) -> Option<Found> {
    let (probe, index) = read.column;
    let column = outcomes.get(probe)?.as_ref()?.columns.get(index)?;
    let schema = documents.get(probe)?.get(index)?.as_ref()?;
    let (schema, found) = crate::schema_type::at_steps(schema, &read.steps, true, true)?;
    Some(Found { schema, certain: found && column.flags & 1 != 0, text: read.text })
}

/// The type of a member read whose value is `ty` where what it finds is `found`: JSON of the
/// schema there, or, where it unquotes, text that is one of the strings the schema lists, where it
/// lists nothing but strings. MySQL unquotes a JSON string to its text, and any other value to its
/// JSON text: a number to its digits, and JSON's null to `null`.
fn member_type(ty: Type, found: &Found) -> Type {
    if !found.text {
        // `true` admits any value there, and `false` none, which the read answers with NULL.
        return if ty.is_json() && ty.schema().is_none() && !found.schema.is_boolean() { Type { kind: Type::json_schema_of(found.schema.clone()).kind, ..ty } } else { ty };
    }
    match (&ty.kind, crate::schema_type::listed_strings(&found.schema)) {
        (TyKind::String(_), Some((listed, false))) => Type::one_of(ty, listed),
        _ => ty,
    }
}

// ---- the row count ------------------------------------------------------------------------------

/// What the row count reads of the tables a statement reads.
#[derive(Debug, Default)]
pub(crate) struct Keys {
    /// Those tables and views, and those its views read in turn.
    tables: crate::mysql_tables::Tables,
    /// Per view, by its name as the catalog writes it, its defining SELECT, which names its tables
    /// with the view's schema.
    views: HashMap<String, Query>,
    /// The text of each view's definition the engine's parser does not read.
    unparsed: Vec<String>,
    /// The schema the views are in, which their statements qualify each name with.
    pub(crate) schema: Option<String>,
    /// The WITH queries of the statement MySQL may read otherwise where they are read
    /// ([`crate::mysql_derived::rebound`]), whose rows are not followed.
    pub(crate) rebound: crate::mysql_derived::Rebound,
}

/// What a value compares as. MySQL compares a string with a number as two doubles, so `'01'`,
/// `'1'` and `'1x'` all equal `1`, and a key holds only where both sides are of one class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Class {
    Text,
    /// An integer or a decimal, which compare exactly: as a column, a TINYINT to an INT, a YEAR, a
    /// DECIMAL of 15 digits or fewer or a BIT of 53 bits or fewer, each of whose values a double
    /// holds as well.
    Number,
    /// A BIGINT or a DECIMAL of more than 15 digits: exact, but two of its values may be one
    /// double, past 2^53 or past a double's 15 digits (`1` and `1.00000000000000000001`).
    Wide,
    /// A BIT of more than 53 bits: exact beside an exact number, but the run time binds a
    /// placeholder beside it as bytes, which a driver that writes values into the statement sends
    /// as a string, and the server compares a BIT with a string or a double as a double, where two
    /// of its values past 2^53 are one.
    Bits,
    /// A number that may be a DOUBLE, exact by no form ([`exact`]): computed from a placeholder
    /// (`? + 0`, `-?`, `abs(?)`), which the driver may bind as one, as mysql2's `execute()` binds
    /// every number that is no integer of the placeholder's type, or computed as one (`cast(1 as
    /// double)`, `'1' + 0`, `abs('1')`, `1e0`). A key compares with it as a double, which tells a
    /// narrow number's values apart and not a wide one's. A date or time converts a constant one to
    /// its own type first, where it is a valid one.
    Computed,
    /// A FLOAT or a DOUBLE column, or a value read from a placeholder through one. An exact
    /// number compared with one compares as a double, where two integers past 2^53 are one value,
    /// so it pins no exact key.
    Real,
    /// A date or time, which a constant is converted to, or a value of another class, as a constant
    /// is. A double holds each of its values apart, to a tenth of a second.
    Other,
    /// A DATETIME to a hundredth of a second or finer: a date and time, which a constant is
    /// converted to where it is a valid one, but whose values a double holds apart only to about
    /// 0.004 seconds, or 0.016 past the year 7036, so that `.000001` and `.000002` are one double.
    /// A number the server cannot convert (`20240229235960`, a second past the minute, or a double
    /// that rounds there) or reads from a placeholder (`cast(? as decimal(20, 6))`) is compared with
    /// it as a double.
    Fine,
    /// A JSON, spatial or other column a value is compared with as it is, a string or a double,
    /// unconverted: `g = 0` compares a GEOMETRY's bytes as a double, every one of them 0. No
    /// comparison is known to bound the rows.
    Opaque,
    /// A TIMESTAMP, which a session shows as its own zone's wall-clock time. Where the clocks go
    /// back an hour two instants show as one time, and the server compares a constant with the
    /// column by that time unless it looks the constant up in the index (it does not under
    /// IGNORE INDEX, or for an invisible index): no comparison is known to bound the rows.
    Instant,
}

impl Class {
    /// Whether a column of this class is an exact number, which another compares with exactly.
    pub(crate) fn exact(self) -> bool {
        matches!(self, Class::Number | Class::Wide | Class::Bits)
    }
}

/// The columns of `tables`, each table by its name as given: a table the server has under
/// another case answers to none of them.
pub(crate) fn table_columns(host: &Host, tables: &[String]) -> Lazy<crate::mysql_shape::Columns> {
    let (named, own): (Vec<String>, Vec<String>) = tables.iter().cloned().partition(|t| t.contains('\0'));
    let tables = crate::mysql_tables::of(host, &own);
    let others: Vec<(String, Lazy<Option<Vec<String>>>)> = named.into_iter().filter_map(|key| key.split_once('\0').map(|(database, table)| (database.to_string(), table.to_string()))).map(|(database, table)| (crate::mysql_names::of_database(&database, &table), other_columns(&database, &table, host))).collect();
    let mut columns: crate::mysql_shape::Columns = tables?.iter().map(|table| (table.name.clone(), table.columns.iter().map(|column| column.name.clone()).collect())).collect();
    let mut pending = false;
    for (key, found) in others {
        match found {
            Some(Some(names)) => {
                columns.entry(key).or_default().extend(names.into_iter().map(|c| c.to_ascii_lowercase()));
            }
            Some(None) => {}
            None => pending = true,
        }
    }
    (!pending).then_some(columns)
}

/// The columns of a table of a database the statement names (`other.t`), as the session reads
/// the name: `SHOW COLUMNS` finds a TEMPORARY table that hides the catalog's, and a name in another
/// case where the server folds names. `None` inside where the server will not show it, which
/// leaves its columns unknown.
fn other_columns(database: &str, table: &str, host: &Host) -> Lazy<Option<Vec<String>>> {
    // A host writes a value at each `?` of a catalog query, so a name holding one cannot be asked about.
    if database.contains('?') || table.contains('?') {
        return Some(None);
    }
    let quoted = |name: &str| format!("`{}`", name.replace('`', "``"));
    let sql = format!("SHOW COLUMNS FROM {} FROM {}", quoted(table), quoted(database));
    // A host stops the analysis on a catalog query the server refuses, and answers a prepare with
    // the error.
    if host.describe(&sql)?.is_err() {
        return Some(None);
    }
    let Ok(rows) = host.query(&sql, Vec::new(), Scope::Statement)? else { return Some(None) };
    Some((!rows.is_empty()).then(|| rows.iter().filter_map(|row| row.first().and_then(as_str)).map(str::to_string).collect()))
}

/// Per result column, the canonical schema of the values a CHECK lets into the JSON column it reads
/// ([`document`]), where it reads a table's column bare, whatever the select list holds beside it.
fn documents(statement: Option<&Statement>, raw: &MysqlDescribe, host: &Host) -> Lazy<Vec<Option<Value>>> {
    let json = |c: &crate::api::MysqlColumn| c.r#type == 245 && c.org_table.as_ref().is_some_and(|table| !table.is_empty());
    let Some(traced) = statement.and_then(crate::mysql_params::traced).filter(|_| raw.columns.iter().any(json)) else { return Some(vec![None; raw.columns.len()]) };
    let names: Vec<String> = traced.from.iter().map(|(_, table)| table.to_string()).collect();
    let tables = crate::mysql_tables::of(host, &names)?;
    let listed = crate::mysql_names::items_at(traced.select, raw.columns.len());
    let read = |(position, c): (usize, &crate::api::MysqlColumn)| {
        let items = listed.at(position);
        let bare = json(c) && items.iter().all(|item| crate::mysql_names::read(item).is_some());
        let (table, column) = traced.origin(&tables, items, c).filter(|_| bare)?;
        document(table, column)
    };
    Some(raw.columns.iter().enumerate().map(read).collect())
}

/// The canonical schema of the values the CHECKs of `table` that call `json_schema_valid` on `column`,
/// a JSON column, let into it ([`crate::schema_type`]).
pub(crate) fn document(table: &crate::mysql_tables::Table, column: &crate::mysql_tables::Column) -> Option<Value> {
    let checked = table.checks.iter().flat_map(|clause| check_documents(clause)).filter(|(name, _)| name.eq_ignore_ascii_case(&column.name));
    // A schema that names a key twice in one object narrows nothing: MySQL's validator reads the
    // first, and the engine's reading the last.
    let schemas: Vec<(String, &[&crate::schema_type::Validator])> = checked.filter(|(_, schema)| !repeats_key(schema)).map(|(_, schema)| (schema, &[&crate::schema_type::MYSQL][..])).collect();
    crate::schema_type::checked_type(&schemas)
}

/// The tables of a FROM that names nothing but tables, each without a schema; `None` for any other
/// FROM.
pub(crate) fn table_names(from: &[TableWithJoins]) -> Option<Vec<String>> {
    let mut tables = Vec::new();
    for from in from {
        for factor in std::iter::once(&from.relation).chain(from.joins.iter().map(|j| &j.relation)) {
            match factor {
                TableFactor::Table { name, args: None, .. } if name.0.len() == 1 => tables.push(name.0[0].as_ident()?.value.clone()),
                _ => return None,
            }
        }
    }
    Some(tables)
}

/// The expression of a CHECK or a generated column, from the text `information_schema` prints of it: the
/// one way to read either ([`catalog_text`]).
pub(crate) fn catalog_expr(text: &str) -> Option<Expr> {
    parse_expr(&catalog_text(text)?)
}

/// An expression as the server's own reprint writes it, from the text `information_schema` prints of
/// it: a CHECK's (`CHECK_CLAUSE`), a generated column's (`GENERATION_EXPRESSION`), an index part's
/// (`EXPRESSION`) or a default's (`COLUMN_DEFAULT` where `EXTRA` says `DEFAULT_GENERATED`; a plain
/// value is printed as it is). It hands their text back double encoded, each byte of its UTF-8 as the
/// character of that number, and with one more level of backslash escapes. `None` where that does not
/// read back.
pub fn catalog_text(text: &str) -> Option<String> {
    let text = if text.chars().all(|c| (c as u32) <= 0xFF) { String::from_utf8(text.chars().map(|c| c as u8).collect()).ok()? } else { text.to_string() };
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        out.push(if c == '\\' { chars.next()? } else { c });
    }
    Some(out)
}

/// Whether JSON text names a key twice in one of its objects, or nests deeper than a plain read of
/// it goes. MySQL's JSON Schema validator looks a keyword up by its first member of the name, where
/// a `serde_json` value keeps the last.
fn repeats_key(text: &str) -> bool {
    use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
    /// Whether a value repeats a key, read as it is deserialized.
    struct Repeats(bool);
    struct Walk;
    impl<'de> Deserialize<'de> for Repeats {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            deserializer.deserialize_any(Walk).map(Repeats)
        }
    }
    impl<'de> Visitor<'de> for Walk {
        type Value = bool;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a JSON value")
        }
        fn visit_bool<E>(self, _: bool) -> Result<bool, E> {
            Ok(false)
        }
        fn visit_i64<E>(self, _: i64) -> Result<bool, E> {
            Ok(false)
        }
        fn visit_u64<E>(self, _: u64) -> Result<bool, E> {
            Ok(false)
        }
        fn visit_f64<E>(self, _: f64) -> Result<bool, E> {
            Ok(false)
        }
        fn visit_str<E>(self, _: &str) -> Result<bool, E> {
            Ok(false)
        }
        fn visit_unit<E>(self) -> Result<bool, E> {
            Ok(false)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<bool, A::Error> {
            let mut repeats = false;
            while let Some(Repeats(inner)) = seq.next_element()? {
                repeats |= inner;
            }
            Ok(repeats)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<bool, A::Error> {
            let (mut seen, mut repeats) = (HashSet::new(), false);
            while let Some(key) = map.next_key::<String>()? {
                repeats |= !seen.insert(key);
                let Repeats(inner) = map.next_value()?;
                repeats |= inner;
            }
            Ok(repeats)
        }
    }
    serde_json::from_str::<Repeats>(text).map_or(true, |Repeats(repeats)| repeats)
}

/// The JSON Schema text each `json_schema_valid('…', column)` of a CHECK holds its column to, as
/// `(column, schema)`: the call alone, a conjunct of an AND (each one holds), or beside `column
/// is null` under an OR, which only lets NULL through as well. The function is NULL for a NULL
/// document and true or false for any other, so a row the CHECK lets in holds a value the schema
/// admits. `clause` is `CHECK_CLAUSE` ([`catalog_expr`]).
fn check_documents(clause: &str) -> Vec<(String, String)> {
    fn column(e: &Expr) -> Option<String> {
        match e {
            Expr::Identifier(i) => Some(i.value.clone()),
            Expr::Nested(inner) => column(inner),
            _ => None,
        }
    }
    fn string(e: &Expr) -> Option<String> {
        match e {
            Expr::Value(v) => match &v.value {
                ast::Value::SingleQuotedString(s) => Some(s.clone()),
                _ => None,
            },
            Expr::Prefixed { value, .. } => string(value),
            Expr::Nested(inner) => string(inner),
            Expr::Cast { expr, data_type: ast::DataType::JSON, .. } => string(expr),
            _ => None,
        }
    }
    fn validates(e: &Expr) -> Option<(String, String)> {
        let Expr::Function(f) = e else { return None };
        let name = f.name.0.last()?.as_ident()?;
        if !name.value.eq_ignore_ascii_case("json_schema_valid") {
            return None;
        }
        let ast::FunctionArguments::List(list) = &f.args else { return None };
        let [FunctionArg::Unnamed(FunctionArgExpr::Expr(schema)), FunctionArg::Unnamed(FunctionArgExpr::Expr(document))] = list.args.as_slice() else { return None };
        Some((column(document)?, string(schema)?))
    }
    fn conjuncts(e: &Expr, only: Option<&str>, out: &mut Vec<(String, String)>) {
        let mine = |column: &str| only.is_none_or(|o| o.eq_ignore_ascii_case(column));
        match e {
            Expr::Nested(inner) => conjuncts(inner, only, out),
            Expr::BinaryOp { left, op: ast::BinaryOperator::And, right } => {
                conjuncts(left, only, out);
                conjuncts(right, only, out);
            }
            Expr::BinaryOp { left, op: ast::BinaryOperator::Or, right } => {
                fn bare(e: &Expr) -> &Expr {
                    match e {
                        Expr::Nested(inner) => bare(inner),
                        other => other,
                    }
                }
                for (null, other) in [(left, right), (right, left)] {
                    if let Expr::IsNull(tested) = bare(null) {
                        if let Some(c) = column(tested).filter(|c| mine(c)) {
                            conjuncts(other, Some(&c), out);
                        }
                    }
                }
            }
            _ => {
                if let Some((c, schema)) = validates(e).filter(|(c, _)| mine(c)) {
                    out.push((c, schema));
                }
            }
        }
    }
    let Some(expr) = catalog_expr(clause) else { return Vec::new() };
    let mut out = Vec::new();
    conjuncts(&expr, None, &mut out);
    out
}

/// Every table a query reads, and every one the views among them read in turn: a round for each
/// level of views.
fn catalog(host: &Host, q: &Query) -> Lazy<Keys> {
    let mut keys = Keys::default();
    let mut names = crate::mysql_keys::tables_anywhere(q, None);
    // Each name as written: where the server keeps case, `K` and `k` are two tables, each fetched.
    let mut seen: HashSet<String> = names.iter().cloned().collect();
    while !names.is_empty() {
        let found = crate::mysql_tables::of(host, &names)?;
        names = Vec::new();
        for view in found.iter() {
            let Some(definition) = &view.definition else { continue };
            // A definition the session may not read is empty, and reads as nothing. One the parser
            // does not read keeps its text, which may still name a call.
            let Ok(mut parsed) = parse_default(definition) else {
                keys.unparsed.push(definition.clone());
                continue;
            };
            let Some(Statement::Query(read)) = parsed.pop() else { continue };
            keys.schema = Some(view.schema.clone());
            names.extend(crate::mysql_keys::tables_anywhere(&read, Some(&view.schema)).into_iter().filter(|table| seen.insert(table.clone())));
            keys.views.insert(view.name.clone(), *read);
        }
        keys.tables.extend(found);
    }
    Some(keys)
}

impl Keys {
    /// What the catalog says of a table, by its name as the statement writes it.
    pub(crate) fn table(&self, table: &str) -> Option<&crate::mysql_tables::Table> {
        self.tables.get(table)
    }

    /// The columns of each unique key of a table.
    pub(crate) fn keys(&self, table: &str) -> &[Vec<String>] {
        self.tables.get(table).map(|table| table.unique.as_slice()).unwrap_or_default()
    }

    /// The columns of a table or a view: none where the session may read none of them.
    fn listed(&self, table: &str) -> Option<&[crate::mysql_tables::Column]> {
        Some(self.tables.get(table)?.columns.as_slice()).filter(|columns| !columns.is_empty())
    }

    /// The names of the columns of a table or a view, in lower case.
    pub(crate) fn columns(&self, table: &str) -> Option<Vec<String>> {
        Some(self.listed(table)?.iter().map(|column| column.name.clone()).collect())
    }

    /// What a column of a table compares as.
    pub(crate) fn class_of(&self, table: &str, column: &str) -> Option<Class> {
        self.tables.get(table)?.column(column).map(|column| class_of(&column.column_type))
    }

    /// The collation the strings of a column of a table compare under: its own, or
    /// [`crate::mysql_keys::BINARY`] where it holds binary strings. None for a column of another
    /// type, an ENUM or a SET among them, whose index holds the numbers of its labels.
    pub(crate) fn collation_of(&self, table: &str, column: &str) -> Option<String> {
        let column = self.tables.get(table)?.column(column)?;
        match crate::mysql_tables::data_type(&column.column_type).as_str() {
            "char" | "varchar" | "tinytext" | "text" | "mediumtext" | "longtext" => column.collation.clone(),
            "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob" => Some(crate::mysql_keys::BINARY.into()),
            _ => None,
        }
    }

    /// The collation a unique key's column tells its strings apart by ([`Keys::collation_of`]). None
    /// for one an index holds only a prefix of: two texts a collation finds equal may have prefixes it
    /// does not, as `'ß'` and `'ss'` to one character. Equal binary strings have equal prefixes.
    pub(crate) fn key_collation(&self, table: &str, column: &str) -> Option<String> {
        self.collation_of(table, column).filter(|collation| collation == crate::mysql_keys::BINARY || !self.tables.get(table).is_some_and(|table| table.prefixed(column)))
    }

    /// The columns of a table or a view a `*` reads: all but its INVISIBLE ones.
    pub(crate) fn star(&self, table: &str) -> Option<Vec<String>> {
        Some(self.listed(table)?.iter().filter(|column| !column.invisible()).map(|column| column.name.clone()).collect())
    }

    /// A column's full type with its collation where it has one (`bigint unsigned`, `varchar(10)
    /// latin1_bin`): two columns of one hold their values alike.
    pub(crate) fn type_of(&self, table: &str, column: &str) -> Option<String> {
        let column = self.tables.get(table)?.column(column)?;
        let written = match &column.collation {
            Some(collation) => format!("{} {collation}", column.column_type),
            None => column.column_type.clone(),
        };
        Some(written.to_ascii_lowercase())
    }

    /// A view's defining SELECT.
    pub(crate) fn view(&self, name: &str) -> Option<&Query> {
        self.views.get(&self.tables.get(name)?.name)
    }
}

/// What a column of this `information_schema` type compares as: its column type (`datetime(6)`,
/// `bigint unsigned`), or its data type alone.
fn class_of(column_type: &str) -> Class {
    let lower = column_type.to_ascii_lowercase();
    let data_type = crate::mysql_tables::data_type(&lower);
    // The first number in parentheses: a DATETIME's fractional digits, a DECIMAL's precision, a BIT's width.
    let digits = lower.split_once('(').and_then(|(_, rest)| rest.split([',', ')']).next()).and_then(|n| n.trim().parse::<u32>().ok());
    if data_type == "datetime" && digits.is_some_and(|fsp| fsp >= 2) {
        return Class::Fine;
    }
    match data_type.as_str() {
        "char" | "varchar" | "tinytext" | "text" | "mediumtext" | "longtext" | "enum" | "set" | "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob" => Class::Text,
        "tinyint" | "smallint" | "mediumint" | "int" | "integer" | "year" => Class::Number,
        "decimal" | "numeric" if digits.is_some_and(|precision| precision <= 15) => Class::Number,
        "bit" if digits.is_some_and(|bits| bits <= 53) => Class::Number,
        "bit" => Class::Bits,
        "bigint" | "decimal" | "numeric" => Class::Wide,
        "float" | "double" | "real" => Class::Real,
        "timestamp" => Class::Instant,
        "date" | "datetime" | "time" => Class::Other,
        _ => Class::Opaque,
    }
}

fn cardinality(q: &Query, keys: &Keys) -> (Cardinality, Option<String>) {
    match exactly_one(q) {
        Ok(()) => (Cardinality::One, None),
        Err(one_why) => match crate::mysql_keys::at_most_one(q, keys) {
            Ok(()) => (Cardinality::AtMostOne, Some(one_why)),
            Err(why) => (Cardinality::Many, Some(why)),
        },
    }
}

/// The functions the server flags NOT NULL over NOT NULL arguments that return NULL all the same:
/// `FROM_DAYS` of a day past 9999-12-31 (warning 1441, "from_days field overflow").
const FLAGGED_WRONGLY: &[&str] = &["from_days"];

/// Whether `text` calls one of [`FLAGGED_WRONGLY`].
fn calls_flagged_wrongly(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    FLAGGED_WRONGLY.iter().any(|name| {
        lower.match_indices(name).any(|(at, _)| {
            let before = lower[..at].chars().next_back().is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_' || c == '$' || c == '`'));
            before && lower[at + name.len()..].trim_start().starts_with('(')
        })
    })
}

/// The positions of the result columns whose NOT NULL the server's flags, and every proof read
/// from them, cannot show, since a call of [`FLAGGED_WRONGLY`] may make them: a select list item
/// that makes one, or every column where one stands where it can reach a column through the FROM
/// (a derived table, a view's own query, which `keys` holds, or its text where the parser does not
/// read it) or a WITH query, or the statement is a set operation or the list has a wildcard. A call
/// in the WHERE, GROUP BY, HAVING or ORDER BY only filters or orders, and makes no column.
fn flagged_wrongly(parsed: Option<&Statement>, columns: usize, keys: Option<&Keys>) -> Vec<usize> {
    let Some(Statement::Query(q)) = parsed else { return Vec::new() };
    let in_views = keys.is_some_and(|keys| keys.views.values().any(|view| calls_flagged_wrongly(&view.to_string())) || keys.unparsed.iter().any(|text| calls_flagged_wrongly(text)));
    if !in_views && !calls_flagged_wrongly(&q.to_string()) {
        return Vec::new();
    }
    let select = match select_of(q) {
        Ok(s) if s.projection.len() == columns && s.projection.iter().all(|i| matches!(i, SelectItem::UnnamedExpr(_) | SelectItem::ExprWithAlias { .. })) => s,
        _ => return (0..columns).collect(),
    };
    let in_with = q.with.as_ref().is_some_and(|with| calls_flagged_wrongly(&with.to_string()));
    let in_from = select.from.iter().any(|item| calls_flagged_wrongly(&item.to_string()));
    if in_views || in_with || in_from {
        return (0..columns).collect();
    }
    select.projection.iter().enumerate().filter(|(_, item)| calls_flagged_wrongly(&item.to_string())).map(|(i, _)| i).collect()
}

pub(crate) fn select_of(q: &Query) -> Result<&Select, String> {
    match q.body.as_ref() {
        SetExpr::Select(s) => Ok(s),
        SetExpr::SetOperation { .. } => Err("a set operation (UNION, INTERSECT, EXCEPT) returns any number of rows".into()),
        SetExpr::Values(_) => Err("a VALUES list returns a row per row it lists".into()),
        _ => Err("only a plain SELECT is proven".into()),
    }
}

pub(crate) fn const_limit(q: &Query) -> Option<Option<i64>> {
    let limit = match &q.limit_clause {
        Some(LimitClause::LimitOffset { limit: Some(l), .. }) => l,
        Some(LimitClause::OffsetCommaLimit { limit, .. }) => limit,
        Some(LimitClause::LimitOffset { limit: None, .. }) | None => return None,
    };
    Some(match limit {
        Expr::Value(v) => match &v.value {
            ast::Value::Number(n, _) => n.parse::<i64>().ok(),
            _ => None,
        },
        _ => None,
    })
}

/// A GROUP BY or ORDER BY item as MySQL's parser leaves it: without the parentheses around it,
/// which the parser drops, as it drops a unary `+` (the AST has none).
pub(crate) fn as_parsed(e: &Expr) -> &Expr {
    match e {
        Expr::Nested(inner) => as_parsed(inner),
        e => e,
    }
}

/// The select list's position, counting from one, that MySQL reads a GROUP BY or ORDER BY item as:
/// a whole number written in digits ([`as_parsed`]), never the constant. `GROUP BY (2)` and
/// `GROUP BY +2` group by the second column, as `GROUP BY 2` does, while `-2`, `2.0`, `0x02` and
/// `'2'` are constants. MySQL reads the number's low 32 bits (`4294967298` is the second column),
/// and a number past 64 bits as a constant.
pub(crate) fn output_position(e: &Expr) -> Option<usize> {
    match as_parsed(e) {
        Expr::Value(v) => match &v.value {
            ast::Value::Number(n, _) if n.bytes().all(|b| b.is_ascii_digit()) => n.parse::<u64>().ok().map(|n| n as u32 as usize),
            _ => None,
        },
        _ => None,
    }
}

pub(crate) fn exactly_one(q: &Query) -> Result<(), String> {
    // A constant LIMIT of a row or more with no OFFSET keeps the one row.
    let keeps = match &q.limit_clause {
        None => true,
        Some(LimitClause::LimitOffset { offset: None, limit_by, .. }) if limit_by.is_empty() => const_limit(q).is_none_or(|n| n.is_some_and(|n| n >= 1)),
        Some(_) => false,
    };
    if !keeps {
        return Err("a LIMIT or an OFFSET can remove the row (LIMIT 0, OFFSET 1)".into());
    }
    one_before_limit(q)
}

/// Exactly one row before the statement's LIMIT and OFFSET apply.
pub(crate) fn one_before_limit(q: &Query) -> Result<(), String> {
    if let SetExpr::Values(v) = q.body.as_ref() {
        return if v.rows.len() == 1 { Ok(()) } else { Err("a VALUES list returns a row per row it lists".into()) };
    }
    let s = select_of(q)?;
    if !matches!(s.group_by, GroupByExpr::Expressions(ref e, ref modifiers) if e.is_empty() && modifiers.is_empty()) {
        return Err("GROUP BY returns one row per group, and none when nothing matches".into());
    }
    if s.having.is_some() {
        return Err("HAVING can remove the row".into());
    }
    if lists_aggregate(s) {
        return Ok(());
    }
    if (s.from.is_empty() || is_dual(s)) && s.selection.is_none() {
        return Ok(());
    }
    Err("a FROM returns a row per row it matches, and only an aggregate with no GROUP BY collapses them to one".into())
}

/// Whether a SELECT's list calls an aggregate of its own, which with no GROUP BY makes it one row
/// whatever its FROM matches.
pub(crate) fn lists_aggregate(s: &Select) -> bool {
    s.projection.iter().any(|item| match item {
        SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => has_aggregate(e),
        _ => false,
    })
}

/// Whether a SELECT reads `FROM DUAL`, which is no table: the parser writes it as one named `DUAL`,
/// with no quotes, which no table can be named, since the word is reserved.
pub(crate) fn is_dual(s: &Select) -> bool {
    matches!(s.from.as_slice(), [TableWithJoins { relation: TableFactor::Table { name, alias: None, .. }, joins }] if joins.is_empty() && matches!(name.0.as_slice(), [ast::ObjectNamePart::Identifier(i)] if i.quote_style.is_none() && i.value.eq_ignore_ascii_case("dual")))
}

/// Whether a key column of this class compared with a value of this one compares the column as
/// it is: a placeholder the caller binds with the column's own type, or a value of the column's
/// class, or a placeholder, which [`crate::mysql_keys`] takes beside a BIGINT or a wide DECIMAL only
/// where the server folds the comparison. A date or time column converts a constant to its own
/// type where it is a valid one; a
/// DATETIME to a hundredth of a second compares any other number as a double, which
/// [`crate::mysql_keys`] refuses where it reads the value. A BIT of more than 53 bits compares
/// exactly with an exact number alone. A FLOAT or DOUBLE key
/// compared with an exact number converts the number, and its own values stay apart, and so do a
/// narrow number's beside a number that may be a double. A key column whose class the engine cannot
/// tell, as a derived table's computed one (`coalesce(parent_id, id)`), compares as it is with
/// nothing: the server converts a value to a column's own type, and not to an expression's, so a
/// placeholder a driver writes into the statement as a string, or binds as a double, compares with
/// a BIGINT expression as a double.
pub(crate) fn compares_as_is(key: Option<Class>, value: Option<Class>) -> bool {
    match (key, value) {
        (None | Some(Class::Instant | Class::Opaque), _) => false,
        (Some(Class::Bits), value) => value == Some(Class::Number),
        (_, None) => true,
        (Some(Class::Other | Class::Fine), _) => true,
        (Some(Class::Real), Some(Class::Number | Class::Computed)) | (Some(Class::Number), Some(Class::Computed)) | (Some(Class::Wide), Some(Class::Number)) => true,
        (Some(k), Some(v)) => k == v,
    }
}

/// The numeric built-ins a compared value is read through, and of them the ones that answer the
/// kind of number their first argument is, a double for a double; a length is an integer. The
/// parser makes `FLOOR(x)` and `CEIL(x)` nodes of their own, which no rule reads.
const NUMBER: &[&str] = &["abs", "round", "ceiling", "length", "char_length", "character_length"];
const FOLLOWS: &[&str] = &["abs", "round", "ceiling"];

/// The built-ins that return a binary string whatever their arguments are.
const BYTES: &[&str] = &["unhex", "uuid_to_bin", "inet6_aton", "from_base64", "aes_encrypt", "aes_decrypt", "compress", "uncompress"];

/// The casts to an exact number, which make any value one.
const EXACT_CASTS: &[&str] = &["signed", "unsigned", "decimal"];

/// Whether a cast's target type is one of `types`, by its name.
fn casts_to(data_type: &ast::DataType, types: &[&str]) -> bool {
    let target = data_type.to_string().to_ascii_lowercase();
    types.iter().any(|t| target.starts_with(t))
}

/// What a compared value compares as, where the build can tell; `None` for a placeholder. A value
/// that reads a placeholder through a FLOAT or DOUBLE (`cast(? as double)`, `? + 0e0`) is a double
/// the server compares an exact key with as a double. Any other number is exact where its form
/// says so ([`exact`]), and may be a double otherwise.
pub(crate) fn value_class(e: &Expr) -> Option<Class> {
    if approximate(e) && has_placeholder(e) {
        return Some(Class::Real);
    }
    // A binary string over fixed values yields to a string key's own collation, which the key's index
    // tells its values apart by. It never brings the connection's, whatever its arguments are cast to.
    if matches!(as_parsed(e), Expr::Function(f) if BYTES.contains(&builtin(f).as_str())) {
        return Some(Class::Text);
    }
    // A cast to a character type takes the connection's collation, as IMPLICIT as a column's, and
    // between the two the server compares under the wider character set's: a utf8mb3 or latin1 key
    // beside one compares under the connection's collation, not its own.
    if casts_to_text(e) {
        return Some(Class::Other);
    }
    const TEXT: &[&str] = &[
        "lower", "upper", "lcase", "ucase", "trim", "ltrim", "rtrim", "concat", "concat_ws", "substring", "substr", "replace", "left", "right", "lpad", "rpad",
        "md5", "sha", "sha1", "sha2", "hex", "to_base64", "date_format", "bin_to_uuid",
    ];
    use ast::BinaryOperator::{Divide, Minus, Modulo, Multiply, MyIntegerDivide, Plus, StringConcat};
    let number = || if exact(e) { Class::Number } else { Class::Computed };
    Some(match e {
        Expr::Value(v) => match &v.value {
            ast::Value::Placeholder(_) => return None,
            ast::Value::Number(..) | ast::Value::Boolean(_) => number(),
            ast::Value::SingleQuotedString(_) | ast::Value::DoubleQuotedString(_) | ast::Value::NationalStringLiteral(_) | ast::Value::HexStringLiteral(_) => Class::Text,
            _ => Class::Other,
        },
        Expr::Nested(inner) => return value_class(inner),
        Expr::UnaryOp { .. } | Expr::BinaryOp { op: Plus | Minus | Multiply | Divide | Modulo | MyIntegerDivide, .. } => number(),
        // `a || b` where it joins strings (PIPES_AS_CONCAT; elsewhere it is OR).
        Expr::BinaryOp { op: StringConcat, .. } => Class::Text,
        Expr::Function(f) => {
            let name = builtin(f);
            if TEXT.contains(&name.as_str()) {
                Class::Text
            } else if NUMBER.contains(&name.as_str()) {
                number()
            } else {
                Class::Other
            }
        }
        Expr::Cast { data_type, .. } if casts_to(data_type, &["char", "nchar", "varchar", "binary", "text"]) => Class::Text,
        Expr::Cast { data_type, .. } if casts_to(data_type, EXACT_CASTS) || casts_to(data_type, &["double", "float", "real"]) => number(),
        _ => Class::Other,
    })
}

/// Whether a number is exact by its form, an integer or a DECIMAL, which the server compares an
/// exact key with exactly: a literal with no exponent, `TRUE` and `FALSE`, `NOT x`, a cast to an
/// integer or a DECIMAL, `DIV`, arithmetic over exact numbers, the negation or a rounding built-in
/// of one, and a length. Anything else may be a DOUBLE: a literal with an exponent, a string in
/// arithmetic (`'1' + 0`), a cast to a FLOAT or DOUBLE, a placeholder a driver binds as one, a
/// built-in not listed. The server converts such a value to a key's type only in part: a literal
/// (`1e0`) or a placeholder to a BIGINT's or a DECIMAL's where it folds the comparison, in a WHERE
/// and not in an outer join's ON, which [`crate::mysql_keys`] reads, any constant to a BIGINT's
/// within its range, and nothing to a BIT's.
fn exact(e: &Expr) -> bool {
    use ast::BinaryOperator::{Divide, Minus, Modulo, Multiply, MyIntegerDivide, Plus};
    use ast::UnaryOperator as Unary;
    match e {
        Expr::Value(v) => match &v.value {
            ast::Value::Number(n, _) => !n.contains(['e', 'E']),
            value => matches!(value, ast::Value::Boolean(_)),
        },
        // `~x` is a binary string where `x` is one (`~unhex('ce')`), so it is exact where `x` is.
        Expr::Nested(inner) | Expr::UnaryOp { op: Unary::Minus | Unary::Plus | Unary::BitwiseNot, expr: inner } => exact(inner),
        // `NOT x` is an INT and `x DIV y` a BIGINT, whatever `x` is.
        Expr::UnaryOp { op: Unary::Not | Unary::BangNot, .. } | Expr::BinaryOp { op: MyIntegerDivide, .. } => true,
        Expr::BinaryOp { left, op: Plus | Minus | Multiply | Divide | Modulo, right } => exact(left) && exact(right),
        Expr::Cast { data_type, .. } => casts_to(data_type, EXACT_CASTS),
        Expr::Function(f) => {
            let name = builtin(f);
            if FOLLOWS.contains(&name.as_str()) {
                matches!(&f.args, ast::FunctionArguments::List(list) if matches!(list.args.first(), Some(ast::FunctionArg::Unnamed(ast::FunctionArgExpr::Expr(x))) if exact(x)))
            } else {
                NUMBER.contains(&name.as_str())
            }
        }
        _ => false,
    }
}

/// Whether an expression is, or reads through the functions and operators that keep its
/// collation, a cast or a CONVERT to a character type, a string in a collation of its own.
pub(crate) fn casts_to_text(e: &Expr) -> bool {
    let character = |data_type: &ast::DataType| {
        let target = data_type.to_string().to_ascii_lowercase();
        ["char", "nchar", "varchar", "nvarchar", "text", "national"].iter().any(|p| target.starts_with(p))
    };
    match e {
        Expr::Cast { data_type, .. } => character(data_type),
        Expr::Convert { data_type, charset, .. } => charset.is_some() || data_type.as_ref().is_some_and(character),
        Expr::Nested(inner) | Expr::UnaryOp { expr: inner, .. } => casts_to_text(inner),
        Expr::BinaryOp { left, right, .. } => casts_to_text(left) || casts_to_text(right),
        Expr::Function(f) => match &f.args {
            ast::FunctionArguments::List(list) => list.args.iter().any(|a| matches!(a, ast::FunctionArg::Unnamed(ast::FunctionArgExpr::Expr(x)) if casts_to_text(x))),
            _ => false,
        },
        _ => false,
    }
}

/// Whether an expression is a FLOAT or DOUBLE by its form: a cast to one, a literal in scientific
/// notation, or arithmetic or a numeric built-in over one.
fn approximate(e: &Expr) -> bool {
    match e {
        Expr::Value(v) => matches!(&v.value, ast::Value::Number(n, _) if n.contains(['e', 'E'])),
        Expr::Nested(inner) | Expr::UnaryOp { expr: inner, .. } => approximate(inner),
        Expr::Cast { data_type, .. } => {
            let target = data_type.to_string().to_ascii_lowercase();
            ["double", "float", "real"].iter().any(|t| target.starts_with(t))
        }
        Expr::BinaryOp { left, right, .. } => approximate(left) || approximate(right),
        // A numeric built-in returns a double for a double argument.
        Expr::Function(f) if ["abs", "round", "floor", "ceil", "ceiling", "truncate", "sign", "mod", "greatest", "least"].contains(&builtin(f).as_str()) => match &f.args {
            ast::FunctionArguments::List(list) => list.args.iter().any(|a| matches!(a, ast::FunctionArg::Unnamed(ast::FunctionArgExpr::Expr(x)) if approximate(x))),
            _ => false,
        },
        _ => false,
    }
}

/// Whether an expression reads a placeholder anywhere the walk reaches.
pub(crate) fn has_placeholder(e: &Expr) -> bool {
    match e {
        Expr::Value(v) => matches!(v.value, ast::Value::Placeholder(_)),
        Expr::Nested(inner) | Expr::UnaryOp { expr: inner, .. } | Expr::Cast { expr: inner, .. } => has_placeholder(inner),
        Expr::BinaryOp { left, right, .. } => has_placeholder(left) || has_placeholder(right),
        Expr::Function(f) => match &f.args {
            ast::FunctionArguments::List(list) => list.args.iter().any(|a| matches!(a, ast::FunctionArg::Unnamed(ast::FunctionArgExpr::Expr(x)) if has_placeholder(x))),
            _ => false,
        },
        _ => false,
    }
}

/// Whether an expression gives every row the same value: a literal, or built-ins known to answer
/// the same for the same arguments. A stored function may be NOT DETERMINISTIC, and so may any
/// name not listed, which counts as changing.
pub(crate) fn deterministic(e: &Expr) -> bool {
    const KNOWN: &[&str] = &[
        "lower", "upper", "lcase", "ucase", "trim", "ltrim", "rtrim", "concat", "concat_ws", "abs", "round", "floor", "ceil", "ceiling", "length",
        "char_length", "character_length", "substring", "substr", "replace", "left", "right", "lpad", "rpad", "coalesce", "ifnull", "nullif", "if",
        "md5", "sha", "sha1", "sha2", "hex", "to_base64", "date_format", "str_to_date", "from_unixtime", "bin_to_uuid",
    ];
    match e {
        Expr::Value(_) | Expr::TypedString { .. } => true,
        Expr::Nested(inner) | Expr::UnaryOp { expr: inner, .. } | Expr::Cast { expr: inner, .. } => deterministic(inner),
        Expr::BinaryOp { left, right, .. } => deterministic(left) && deterministic(right),
        Expr::Function(f) => {
            let name = builtin(f);
            (KNOWN.contains(&name.as_str()) || BYTES.contains(&name.as_str()))
                && match &f.args {
                    ast::FunctionArguments::None => true,
                    ast::FunctionArguments::List(list) => list.args.iter().all(|a| match a {
                        ast::FunctionArg::Unnamed(ast::FunctionArgExpr::Expr(x)) | ast::FunctionArg::Named { arg: ast::FunctionArgExpr::Expr(x), .. } | ast::FunctionArg::ExprNamed { arg: ast::FunctionArgExpr::Expr(x), .. } => deterministic(x),
                        _ => false,
                    }),
                    ast::FunctionArguments::Subquery(_) => false,
                }
        }
        _ => false,
    }
}

/// Whether an expression reads a column anywhere; anything the walk does not know counts as reading one.
pub(crate) fn reads_column(e: &Expr) -> bool {
    match e {
        // A user variable is no value the build knows the type of, and may change from row to row.
        _ if is_variable(e) => true,
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) => true,
        Expr::Value(_) | Expr::TypedString { .. } => false,
        Expr::Function(f) => match &f.args {
            ast::FunctionArguments::None => false,
            ast::FunctionArguments::List(list) => list.args.iter().any(|a| match a {
                ast::FunctionArg::Unnamed(ast::FunctionArgExpr::Expr(x)) | ast::FunctionArg::Named { arg: ast::FunctionArgExpr::Expr(x), .. } | ast::FunctionArg::ExprNamed { arg: ast::FunctionArgExpr::Expr(x), .. } => reads_column(x),
                _ => true,
            }),
            ast::FunctionArguments::Subquery(_) => true,
        },
        Expr::Subquery(_) | Expr::Exists { .. } | Expr::InSubquery { .. } => true,
        _ => operands(e).is_none_or(|operands| operands.into_iter().any(reads_column)),
    }
}

pub(crate) const AGGREGATES: &[&str] = &["count", "sum", "avg", "min", "max", "group_concat", "json_arrayagg", "json_objectagg", "bit_and", "bit_or", "bit_xor", "std", "stddev", "stddev_pop", "stddev_samp", "var_pop", "var_samp", "variance"];

/// The name of the built-in function a call names, in lower case, or nothing for a name qualified
/// with a schema or written in backticks: the first is a stored function, whatever built-in shares
/// its name, and so is the second where the built-in is one the grammar names (`` `count`(x) ``,
/// `` `coalesce`(x) ``). A plain unqualified name is the built-in's, but where the session's
/// server has none of it ([`not_builtin`]): then, as for the others, a function that returns the
/// type it declares.
/// Every rule the engine keeps of a built-in reads the name here, so none claims what one does of
/// a function that is not it.
pub(crate) fn builtin(f: &ast::Function) -> String {
    match f.name.0.as_slice() {
        [ast::ObjectNamePart::Identifier(only)] if only.quote_style.is_none() => {
            let name = only.value.to_ascii_lowercase();
            if moved_out(&name) { String::new() } else { name }
        }
        _ => String::new(),
    }
}

/// Whether a call of `name`, in lower case, written without a schema reaches no built-in in the
/// session of the analysis running on this thread ([`not_builtin`]).
pub(crate) fn moved_out(name: &str) -> bool {
    NOT_BUILTIN.with(|names| names.borrow().contains(name))
}

/// Run `f` as an analysis whose session reaches no built-in of `names` ([`not_builtin`]).
#[cfg(test)]
pub(crate) fn with_not_builtin<T>(names: &[&str], f: impl FnOnce() -> T) -> T {
    NOT_BUILTIN.with(|n| *n.borrow_mut() = names.iter().map(|n| n.to_string()).collect());
    let out = f();
    NOT_BUILTIN.with(|n| n.borrow_mut().clear());
    out
}

/// Whether an expression calls an aggregate at this level: not under OVER, not inside a subquery.
pub(crate) fn has_aggregate(e: &Expr) -> bool {
    aggregate_where(e, &mut |_| true)
}

/// Whether an expression calls, at this level, an aggregate that `counts`.
pub(crate) fn aggregate_where(e: &Expr, counts: &mut dyn FnMut(&ast::Function) -> bool) -> bool {
    match e {
        Expr::Function(f) => {
            let name = builtin(f);
            if f.over.is_none() && AGGREGATES.contains(&name.as_str()) && counts(f) {
                return true;
            }
            match &f.args {
                ast::FunctionArguments::List(list) => list.args.iter().any(|a| match a {
                    ast::FunctionArg::Unnamed(ast::FunctionArgExpr::Expr(x)) | ast::FunctionArg::Named { arg: ast::FunctionArgExpr::Expr(x), .. } | ast::FunctionArg::ExprNamed { arg: ast::FunctionArgExpr::Expr(x), .. } => aggregate_where(x, counts),
                    _ => false,
                }),
                _ => false,
            }
        }
        _ => operands(e).into_iter().flatten().any(|x| aggregate_where(x, counts)),
    }
}

#[cfg(test)]
pub(crate) mod tests {

    #[test]
    fn a_null_value_is_written_as_text_for_the_second_prepare() {
        let o = syntax::mysql::Options::default();
        let nulls_as_text = |sql: &str, o| nulls_written(sql, o, TEXT_NULL);
        assert_eq!(
            nulls_as_text("select greatest(null, ?), coalesce(?, NULL, 1) from t where a is null and b is not null and c <=> null", o).as_deref(),
            Some("select greatest(NULLIF('', ''), ?), coalesce(?, NULLIF('', ''), 1) from t where a is null and b is not null and c <=> NULLIF('', '')")
        );
        // Not a NULL in a string, a name or a comment, nor a function named for it, nor NULL ON EMPTY.
        assert_eq!(nulls_as_text("select 'null', `null`, isnull(?), ifnull(?, 1), x from json_table(?, '$[*]' columns (x int path '$' null on empty)) j -- null", o), None);
        let quoted = syntax::mysql::Options { ansi_quotes: true, ..o };
        assert_eq!(nulls_as_text("select \"null\" from t", quoted), None);
        // A name a `.` qualifies is no keyword.
        assert_eq!(nulls_as_text("select greatest(null, ?), t.null from t", o).as_deref(), Some("select greatest(NULLIF('', ''), ?), t.null from t"));
    }

    #[test]
    fn a_case_with_no_else_has_its_null_written_before_its_end() {
        let o = syntax::mysql::Options::default();
        // A CASE with no ELSE gives NULL where no WHEN holds, a nested one too; one with an ELSE,
        // or whose ELSE or END is a name a `.` qualifies, gives none of its own.
        let sql = "select min(case when a then ? end), case b when 1 then case when c then 2 end else 3 end, case when e.end < 1 then e.else end, `end` from t e";
        let written: Vec<String> = implied_elses(sql, o).into_iter().map(|at| with_else(sql, at, "NULL")).collect();
        assert_eq!(
            written,
            [
                "select min(case when a then ? ELSE NULL end), case b when 1 then case when c then 2 end else 3 end, case when e.end < 1 then e.else end, `end` from t e",
                "select min(case when a then ? end), case b when 1 then case when c then 2 ELSE NULL end else 3 end, case when e.end < 1 then e.else end, `end` from t e",
                "select min(case when a then ? end), case b when 1 then case when c then 2 end else 3 end, case when e.end < 1 then e.else ELSE NULL end, `end` from t e",
            ]
        );
        assert!(implied_elses("select case when a then ? else null end from t", o).is_empty());
    }

    #[test]
    fn a_json_schema_check_as_information_schema_prints_it() {
        // `CHECK_CLAUSE` as MySQL 8.4.11 printed the CHECKs of wiki/json-schema-checks/mysql/catalog.ts.
        let schema = r#"{"type":"object","properties":{"a":{"type":"string"}},"required":["a"]}"#;
        let at = |clause: &str| check_documents(clause).into_iter().map(|(c, s)| (c, serde_json::from_str::<Value>(&s).unwrap())).collect::<Vec<_>>();
        let doc = vec![("doc".to_string(), serde_json::from_str::<Value>(schema).unwrap())];
        assert_eq!(at(&format!(r"json_schema_valid(_utf8mb4\'{schema}\',`doc`)")), doc);
        assert_eq!(at(&format!(r"((`doc` is null) or json_schema_valid(_utf8mb4\'{schema}\',`doc`))")), doc);
        assert_eq!(at(&format!(r"(json_schema_valid(_utf8mb4\'{schema}\',`doc`) and (json_length(`doc`) < 5))")), doc);
        assert_eq!(at(&format!(r"json_schema_valid(cast(_utf8mb4\'{schema}\' as json),`doc`)")), doc);
        // A schema the CHECK builds, a call compared with a value, and an OR beside another
        // column's null test say nothing.
        assert_eq!(at(r"json_schema_valid(json_object(_utf8mb4\'type\',_utf8mb4\'object\'),`doc`)"), vec![]);
        assert_eq!(at(&format!(r"((`other` is null) or json_schema_valid(_utf8mb4\'{schema}\',`doc`))")), vec![]);
        assert_eq!(at(&format!(r"((`doc` = 1) or json_schema_valid(_utf8mb4\'{schema}\',`doc`))")), vec![]);
    }

    #[test]
    fn a_check_clause_reads_back_through_its_escapes_and_its_double_encoding() {
        // Quotes, backslashes, a JSON escape, non-ASCII and four-byte text, as 8.4.11 printed them.
        let catalog = include_str!("../../../wiki/json-schema-checks/mysql/out/catalog-mysql-8.4.txt");
        let line = catalog.lines().find_map(|l| l.strip_prefix("c_esc_default ")).unwrap();
        let clause: String = serde_json::from_str(line).unwrap();
        let found = check_documents(&clause);
        assert_eq!(found.len(), 1);
        let schema: Value = serde_json::from_str(&found[0].1).unwrap();
        assert_eq!(schema, json!({"enum": ["it's", "a\\b", "\u{e9}", "\u{e9}", "\"q\"", "\u{1f600}", "\u{20ac}", "t\tx", "%_"]}));
        // A backslash before any other letter is that letter, as MySQL reads it.
        assert_eq!(catalog_text(r"json_schema_valid(_utf8mb4\'\\f\',`doc`)").as_deref(), Some(r"json_schema_valid(_utf8mb4'\f',`doc`)"));
    }

    #[test]
    fn a_schema_that_names_a_key_twice_narrows_nothing() {
        assert!(repeats_key(r#"{"type":"string","type":"integer"}"#));
        assert!(repeats_key(r#"{"properties":{"a":{"type":"string","typ\u0065":"integer"}}}"#));
        assert!(repeats_key(r#"[{"a":1,"a":2}]"#));
        assert!(!repeats_key(r#"{"type":"object","properties":{"type":{"type":"string"}},"required":["type"]}"#));
        assert!(!repeats_key(r#"{"enum":[{"a":1},{"a":2}],"x":null,"y":[true,1.5,-2]}"#));
    }

    use super::*;
    use crate::mysql_tables::fixture::{self, table, Document};
    use crate::mysql_tables::TABLE_QUERY;
    use serde_json::json;

    /// The keys of tables, each asked by its own name.
    pub(crate) fn keys_over(tables: &[Document]) -> Keys {
        Keys { tables: fixture::tables(&tables.iter().map(Document::name).collect::<Vec<_>>(), tables, false), ..Keys::default() }
    }

    fn keys() -> Keys {
        keys_over(&[
            table("users", &[("id", "int"), ("email", "varchar(80)"), ("name", "varchar(80)")]).key("PRIMARY", "id").key("email", "email"),
            table("posts", &[("id", "bigint"), ("user_id", "bigint"), ("title", "text")]).key("PRIMARY", "id"),
            table("events", &[("at", "datetime")]).key("at", "at"),
            table("stamps", &[("at", "timestamp")]).key("at", "at"),
        ])
    }

    fn card(sql: &str) -> String {
        let mut v = parse(&SessionDialect::default(), sql).unwrap();
        let Statement::Query(q) = v.pop().unwrap() else { panic!("not a query") };
        cardinality(&q, &keys()).0.as_str().to_string()
    }

    #[test]
    fn a_set_operation_keeps_a_key_only_where_its_columns_keep_their_type() {
        let collated = |table: Document, column: &str, collation: &str| table.column(column, json!({ "collation": collation }));
        let hiding = |table: Document, column: &str| table.column(column, json!({ "extra": "INVISIBLE" }));
        let codes = table("codes", &[("code", "varchar(20)"), ("other", "varchar(20)"), ("label", "varchar(20)")]).key("code", "code");
        let codes = [("code", "latin1_bin"), ("other", "latin1_bin"), ("label", "utf8mb4_0900_ai_ci")].iter().fold(codes, |table, (column, collation)| collated(table, column, collation));
        let k = keys_over(&[
            table("posts", &[("id", "bigint"), ("small", "int"), ("score", "double")]).key("PRIMARY", "id").key("small", "small"),
            codes,
            hiding(table("hidden", &[("k", "bigint"), ("h", "int")]).key("PRIMARY", "k"), "h"),
            hiding(table("shown", &[("x", "bigint"), ("y", "double")]), "x"),
            table("shapes", &[("id", "int"), ("g", "geometry")]),
            table("events", &[("id", "int"), ("at", "datetime(6)")]).key("at", "at"),
            table("days", &[("id", "int"), ("at", "datetime")]).key("at", "at"),
            hiding(table("veiled", &[("k", "int"), ("a", "int")]).key("PRIMARY", "k"), "k"),
        ]);
        let rows = |sql: &str| {
            let mut v = parse(&SessionDialect::default(), sql).unwrap();
            let Statement::Query(q) = v.pop().unwrap() else { panic!("not a query") };
            cardinality(&q, &k).0.as_str()
        };
        for sql in [
            "select * from (select small from posts union select id from posts) s where s.small = ?",
            "select * from (select small from posts union select small from posts) s where s.small = ? + 1",
            "select * from (select code from codes union select other from codes) s where s.code = ?",
            "select * from (select distinct x from (select small as x from posts union select small from posts) d) u where u.x = ? + 1",
            "select id from events where at = ?",
            "select id from days where at = ? + 0",
            "select id from events where at = '2020-01-01 00:00:00.000001'",
            "select * from (select veiled.k, a from veiled) d where d.k = ?",
            "select id from events where at = cast(? as char)",
            "select id from events where at = cast(? as datetime(6))",
            "select id from events where at = cast(? as date)",
        ] {
            assert_eq!(rows(sql), "at_most_one", "{sql}");
        }
        for sql in [
            // EXCEPT ALL and INTERSECT ALL carry no key of either side.
            "select * from (select id from posts except all select id from posts where id < 0) s where s.id = ?",
            "select * from (select code from codes intersect all select other from codes) s where s.code = ?",
            "select * from (select * from hidden except all select * from hidden where k < 0) s where s.k = 1",
            "select * from (select posts.* from posts except all select posts.* from posts where id < 0) s where s.id = ?",
            "select * from (select id, score from posts except all select id, abs(score) from posts where id < 0) s where s.id = ?",
            // EXCEPT ALL and INTERSECT ALL keep both rows of two left keys a conversion makes one.
            "select * from (select id from posts except all select score from posts) s where s.id = 9007199254740992",
            "select * from (select id from posts except all select 0e0) s where s.id = 1",
            "select * from (select id from posts intersect all select cast(id as double) from posts) s where s.id = 1",
            "select * from (select code from codes except all select label from codes) s where s.code = ?",
            // A distinct row of an INT and a BIGINT is a BIGINT, which a double does not pin.
            "select * from (select small from posts union select id from posts) s where s.small = ? + 1",
            "select * from (select distinct x from (select small as x from posts union select id from posts) d) u where u.x = ? + 1",
            // A key whose type the engine cannot tell is an expression, which the server converts
            // no value to, so nothing pins it: a placeholder bound as a string or a double beside a
            // BIGINT expression compares as a double.
            "select * from (select distinct x from (select id + 0 as x from posts) d) u where u.x = ? + 1",
            "select * from (select distinct x from (select id + 0 as x from posts) d) u where u.x = ?",
            "select * from (select distinct x from (select concat(code, '') as x from codes) d) u where u.x = 5",
            "select * from (select code from codes union select label from codes) s where s.code = 'a'",
            // A `*` reads no INVISIBLE column, so the key `k` meets the DOUBLE `y`.
            "select * from (select * from hidden except all select * from shown) s where s.k = 1",
            // A GEOMETRY compares with a value as a double, and a DATETIME(6)'s fractions are lost in one.
            "select * from (select g from shapes union select g from shapes) s where s.g = 0",
            "select * from (select distinct g from shapes) s where s.g = ?",
            "select id from events where at = ? + 0",
            "select id from events where at = cast(? as decimal(20, 6))",
            "select id from events where at = coalesce(cast(? as decimal(20, 6)), 0)",
            "select id from events where at = length(cast(? as char))",
            // `veiled.*` reads no INVISIBLE `k`, so `d.k` is `a`.
            "select * from (select veiled.*, a as k from veiled) d where d.k = 0",
            "select * from (select * from veiled) d where d.k = 0",
        ] {
            assert_eq!(rows(sql), "many", "{sql}");
        }
    }

    #[test]
    fn a_derived_column_that_may_differ_from_call_to_call_is_no_one_value() {
        let k = keys();
        let rows = |sql: &str| {
            let mut v = parse(&SessionDialect::default(), sql).unwrap();
            let Statement::Query(q) = v.pop().unwrap() else { panic!("not a query") };
            cardinality(&q, &k).0.as_str()
        };
        // The server merges the derived table and calls a function it cannot vouch for, a stored
        // function's, or `RAND()`, again for each row: in any form, at any depth.
        for sql in [
            "select distinct x.id from users u, (select pick() as id from posts where posts.id = 1) x",
            "select x.id from users u, (select pick() as id from posts where posts.id = 1) x group by x.id",
            "select distinct x.id from users u, (select floor(rand() * 3) + 1 as id from posts where posts.id = 1) x",
            "select distinct x.v from users u, (select floor(pick()) as v from posts where posts.id = 1) x",
            "select distinct x.v from users u, (select convert(pick(), signed) as v from posts where posts.id = 1) x",
            "select distinct x.id from users u, (select y.id from (select pick() as id from posts where posts.id = 1) y) x",
            "select distinct x.id from users u, (with c as (select pick() as id from posts where posts.id = 1) select id from c) x",
            "select distinct x.id from users u, (select pick() as id from posts where posts.id = 1) x where x.id = 1",
            "select distinct x.v from users u, ((select id, pick() as v from posts)) x where x.id = 1",
            "select distinct x.v from users u, (select (select pick()) as v from posts where id = 1) x",
            "select distinct x.v from users u, (select pick() in (select 1) as v from posts where id = 1) x",
            "select distinct x.v from users u, (with c as (select id, pick() as v from posts) (select id, v from c)) x where x.id = 1",
            "select distinct x.v from users u, (select exists(select pick() as r from posts having r = 1) as v from posts p where p.id = 1) x",
            "select distinct x.v from users u, (select exists(select 1 from posts where id = 1 having pick() = p.id) as v from posts p where p.id = 1) x",
            "select distinct x.v from users u, (select exists(select 1 from posts where id = 1 and pick() = p.id having 1 = 1) as v from posts p where p.id = 1) x",
            "select distinct x.v from users u, (select exists(select 1 from posts a join posts b on b.id = a.id and pick() = p.id where a.id = 1) as v from posts p where p.id = 1) x",
        ] {
            assert_eq!(rows(sql), "many", "{sql}");
        }
        // The server computes a derived table with a LIMIT, DISTINCT, GROUP BY or an aggregate once.
        for sql in [
            "select distinct x.v from users u, (select pick() as v from posts limit 1) x",
            "select distinct x.v from users u, (select max(pick()) as v from posts) x",
            // EXISTS reads no value of its select list.
            "select distinct x.v from users u, (select exists(select pick() from posts) as v from posts where id = 1) x",
        ] {
            assert_eq!(rows(sql), "at_most_one", "{sql}");
        }
        // A built-in, a column and an aggregate give one value.
        for sql in [
            "select distinct x.id from users u, (select abs(user_id) as id from posts where posts.id = 1) x",
            "select distinct x.id from users u, (select user_id as id from posts where posts.id = 1) x",
            "select u.id from users u join (select id, user_id, json_object('k', id) as card from posts) p on u.id = p.user_id where p.id = ?",
        ] {
            assert_eq!(rows(sql), "at_most_one", "{sql}");
        }
    }

    #[test]
    fn joins_derived_tables_and_with_queries_are_pinned_by_keys() {
        let k = keys();
        let rows = |sql: &str| {
            let mut v = parse(&SessionDialect::default(), sql).unwrap();
            let Statement::Query(q) = v.pop().unwrap() else { panic!("not a query") };
            cardinality(&q, &k).0.as_str()
        };
        for sql in [
            "select p.title, u.name from posts p join users u on u.id = p.user_id where p.id = ?",
            "select p.title, u.name from posts p left join users u on u.id = p.user_id where p.id = ?",
            "select p.title, u.name from posts p, users u where u.id = p.user_id and p.id = ?",
            "select * from (select id, title from posts where id = ?) s",
            "select * from (select id, title from posts) s where s.id = ?",
            "with s as (select id, title from posts) select * from s where s.id = ?",
            "select * from (select id as post_id from posts) s where s.post_id = ?",
            "select * from (select p.id, u.name from posts p join users u on u.id = p.user_id) s where s.id = ?",
            "select * from (select user_id, count(*) as n from posts group by user_id) s where s.user_id = ?",
            "select * from (select distinct user_id from posts) s where s.user_id = ?",
        ] {
            assert_eq!(rows(sql), "at_most_one", "{sql}");
        }
        for sql in [
            "select p.title, u.name from posts p join users u on u.id = p.user_id where u.id = ?",
            "select p.title from posts p join users u on u.email = p.title where p.id = ?",
            "select * from (select title from posts) s where s.title = ?",
            "select * from (select id + 0 as id from posts) s where s.id = ?",
            "select * from (select id from posts union all select id from posts) s where s.id = ?",
            "select * from (select p.id from posts p cross join users u) s where s.id = ?",
            "select * from (select user_id, count(*) as n from posts group by user_id with rollup) s where s.user_id = ?",
            "select * from (select user_id, count(*) as n from posts group by rollup(user_id)) s where s.user_id = ?",
            "select p.id from posts p full outer join users u on u.id = p.user_id where p.id = ?",
        ] {
            assert_eq!(rows(sql), "many", "{sql}");
        }
    }

    #[test]
    fn a_column_list_names_columns_by_place_where_every_one_is_known() {
        // `known` of each table's columns, as from a catalog answer that is cut short.
        let rows = |sql: &str, known: usize| {
            let k = keys_over(&[
                table("src", &[("id", "int"), ("x", "int"), ("approx", "double")][..known]).key("PRIMARY", "id"),
                table("large", &[("id", "int"), ("v", "bigint")]).key("v", "v"),
            ]);
            let mut v = parse(&SessionDialect::default(), sql).unwrap();
            let Statement::Query(q) = v.pop().unwrap() else { panic!("not a query") };
            cardinality(&q, &k).0.as_str()
        };
        for (list, known, last) in [("i.*, i.id as again", 3, "at_most_one"), ("i.*, i.id as again", 2, "many"), ("i.id, i.x, i.approx, i.id", 3, "at_most_one"), ("i.id, i.x, i.approx, i.id", 2, "at_most_one")] {
            for (column, expected) in [("rough", "many"), ("last", last)] {
                let (source, join) = (format!("select {list} from src i where i.id = 1"), format!("join large l on l.v = d.{column}"));
                for sql in [format!("select l.id from ({source}) as d(a, b, rough, last) {join}"), format!("with d(a, b, rough, last) as ({source}) select l.id from d {join}")] {
                    assert_eq!(rows(&sql, known), expected, "{sql}, {known} columns known");
                }
            }
        }
    }

    #[test]
    fn a_query_nested_in_another_is_proved_once_at_each_level() {
        // Each level reads the one below it as a FROM item, and asks about it from several places:
        // its keys and then its rows, again for each item a closure starts from, and again for
        // DISTINCT or GROUP BY. Proved anew at each asking, the work doubled with each level.
        // Each shape with the row count it has over a pinned row, at every depth; over every row
        // of `posts`, each is many.
        let shapes: [(fn(&str) -> String, &str); 6] = [
            (|q| format!("select id from (with c as ({q}) select id from c) s"), "at_most_one"),
            (|q| format!("select t.id from posts t left join ({q}) s on s.id = t.id"), "many"),
            (|q| format!("select t.id from posts t join ({q}) s on s.id = t.id"), "at_most_one"),
            (|q| format!("select distinct id from ({q}) s"), "at_most_one"),
            (|q| format!("select id from ({q}) s group by id"), "at_most_one"),
            (|q| format!("select s.id from posts t, lateral ({q}) s"), "many"),
        ];
        for (shape, pinned) in shapes {
            for (base, rows) in [("select id from posts", "many"), ("select id from posts where id = ?", pinned)] {
                let finds = |depth: usize| {
                    let sql = (0..depth).fold(base.to_string(), |q, _| shape(&q));
                    crate::mysql_keys::FINDS.set(0);
                    assert_eq!(card(&sql), rows, "{sql}");
                    (crate::mysql_keys::FINDS.get(), sql)
                };
                let ((shallow, _), (deep, sql)) = (finds(15), finds(30));
                assert!(deep <= 2 * shallow, "{deep} proofs at 30 levels, {shallow} at 15: {sql}");
            }
        }
    }

    #[test]
    fn a_set_operation_read_twice_at_each_level_is_read_once() {
        // Each WITH query's UNION reads the one before it twice, and what a column holds is read
        // through both: read anew each time, the work doubled with each level.
        let chain = |depth: usize| {
            let withs: Vec<String> = (1..=depth).map(|i| format!("c{i} as (select id from c{p} union select id from c{p})", p = i - 1)).collect();
            format!("with c0 as (select id from posts), {} select id from c{depth} where id = ?", withs.join(", "))
        };
        let finds = |depth: usize| {
            crate::mysql_keys::FINDS.set(0);
            assert_eq!(card(&chain(depth)), "at_most_one");
            crate::mysql_keys::FINDS.get()
        };
        let (shallow, deep) = (finds(15), finds(30));
        assert!(deep <= 2 * shallow + 10, "{deep} reads at 30 levels, {shallow} at 15");
    }

    #[test]
    fn a_join_that_merges_columns_is_read_once_at_each_level() {
        // What the merged column holds is read through the WITH query before, whose own join merges.
        let chain = |depth: usize| {
            let withs: Vec<String> = (1..=depth).map(|i| format!("c{i} as (select id from c{} join posts using (id))", i - 1)).collect();
            format!("with c0 as (select id from posts where id = ?), {} select id from c{depth}", withs.join(", "))
        };
        assert_eq!(card(&chain(3)), "at_most_one");
        let finds = |depth: usize| {
            crate::mysql_keys::FINDS.set(0);
            card(&chain(depth));
            crate::mysql_keys::FINDS.get()
        };
        let (shallow, deep) = (finds(15), finds(30));
        assert!(deep <= 2 * shallow + 10, "{deep} reads at 30 levels, {shallow} at 15");
    }

    #[test]
    fn placeholders_parse_and_keys_prove() {
        // A name qualified with a schema is that schema's: a stored function is no aggregate,
        // and a table there has keys of its own.
        assert_eq!(card("select app.count(id) as n from users"), "many");
        assert_eq!(card("select id from app.users where id = ?"), "many");
        assert_eq!(card("select id from users where id = app.lower(?)"), "many");
        assert_eq!(card("select id, name from users where id = ? and name <> ?"), "at_most_one");
        assert_eq!(card("select id from users where email = ?"), "at_most_one");
        assert_eq!(card("select id from users where name = ?"), "many");
        assert_eq!(card("select count(*) as n, max(at) as latest from users where name like ?"), "one");
        assert_eq!(card("select u.id, count(p.id) as n from users u left join posts p on p.user_id = u.id where u.id = ? group by u.id"), "at_most_one");
        assert_eq!(card("select id from users limit 1"), "at_most_one");
        assert_eq!(card("select id from users limit 5, 1"), "at_most_one");
        // A LIMIT above one, one from a parameter and an OFFSET remove rows and add none.
        assert_eq!(card("select id from users where id = ? limit 5"), "at_most_one");
        assert_eq!(card("select id from users where id = ? limit ? offset ?"), "at_most_one");
        assert_eq!(card("select id from users where name = ? limit 5"), "many");
        assert_eq!(card("select count(*) as n from users limit 5"), "one");
        assert_eq!(card("select count(*) as n from users limit 0"), "at_most_one");
        assert_eq!(card("select count(*) as n from users limit ?"), "at_most_one");
        assert_eq!(card("select count(*) as n from users limit 5 offset 1"), "at_most_one");
        assert_eq!(card("select count(*) as n from users limit 1, 5"), "at_most_one");
        assert_eq!(card("select id from users union all select user_id from posts"), "many");
        assert_eq!(card("select id from users where id = ? + 1"), "at_most_one");
        // A number computed from a placeholder may be a double, which tells an INT's values apart
        // and not a BIGINT's; an exact one pins either.
        assert_eq!(card("select id from users where id = abs(-?)"), "at_most_one");
        assert_eq!(card("select id from posts where id = ? + 0"), "many");
        assert_eq!(card("select id from posts where id = -?"), "many");
        assert_eq!(card("select id from posts where id = round(?)"), "many");
        assert_eq!(card("select id from posts where id = ? div 1"), "at_most_one");
        assert_eq!(card("select id from posts where id = cast(? as signed) + 1"), "at_most_one");
        assert_eq!(card("select id from posts where id = ?"), "at_most_one");
        assert_eq!(card("select id from users u join posts p on p.user_id = u.id where u.id = p.user_id"), "many");
        // `RAND()` and `UUID()` are evaluated for each row, and a stored function may be too.
        assert_eq!(card("select id from users where id = floor(rand() * 3)"), "many");
        assert_eq!(card("select id from users where email = uuid()"), "many");
        assert_eq!(card("select id from users where email = my_function(?)"), "many");
        // A date or time key converts a constant to its own type, so only the determinism check
        // stops `SYSDATE()`, another value in each row.
        assert_eq!(card("select id from events where at = '2026-10-04 00:00:00'"), "at_most_one");
        assert_eq!(card("select id from events where at = sysdate()"), "many");
        assert_eq!(card("select id from users where email = lower(?)"), "at_most_one");
        // A cast to a character type takes the connection's collation, which a key of a narrower
        // character set is then compared under; bytes compare as they are.
        assert_eq!(card("select id from users where email = cast(? as char)"), "many");
        assert_eq!(card("select id from users where email = lower(cast(? as char(10)))"), "many");
        assert_eq!(card("select id from users where email = concat(convert(? using utf8mb4), '')"), "many");
        assert_eq!(card("select id from users where email = cast(? as binary)"), "at_most_one");
        // A binary string has no collation, whatever its argument is cast to, and is no number.
        for value in ["unhex(?)", "uuid_to_bin(?, 1)", "inet6_aton(cast(? as char))", "(unhex(cast(? as char)))", "from_base64(cast(? as char))", "aes_encrypt(?, 'k')", "unhex(sha2(?, 256))"] {
            assert_eq!(card(&format!("select id from users where email = {value}")), "at_most_one", "{value}");
            assert_eq!(card(&format!("select email from users where id = {value}")), "many", "{value}");
        }
        assert_eq!(card("select id from users where email = random_bytes(16)"), "many");
        assert_eq!(card("select id from users where email = aes_encrypt(?, 'k', random_bytes(16))"), "many");
        assert_eq!(card("select id from users where email = unhex(name)"), "many");
    }

    #[test]
    fn a_key_bounds_nothing_where_the_server_may_not_use_it() {
        // A TIMESTAMP shows two instants as one wall-clock time where the clocks go back, and a
        // scan compares by that time.
        assert_eq!(card("select id from stamps where at = ?"), "many");
        assert_eq!(card("select id from stamps where at = '2026-11-01 01:30:00'"), "many");
        // WITH ROLLUP adds a row to the one group, and to the one row of an aggregate.
        assert_eq!(card("select id, count(*) as n from users where id = ? group by id with rollup"), "many");
        assert_eq!(card("select count(*) as n from users group by id with rollup limit 1"), "at_most_one");
        // A GROUP BY position counts each column a `*` before it spreads, which the statement does
        // not say: it names no item of the list as written, so it pins nothing. MySQL reads
        // `(2)` and `+2` as the position too.
        for sql in [
            "select u.*, 1 as fixed from users u group by 2",
            "select *, 1 as fixed from users group by 2",
            "select users.*, 1 as fixed from users group by 2",
            "select u.*, 1 as fixed, p.* from users u join posts p on p.id = u.id group by 2",
            "select * from (select u.*, 1 as fixed from users u group by 2) d",
            "select email, id from users group by (2)",
            "select email, id from users group by +2",
        ] {
            assert_eq!(card(sql), "many", "{sql}");
        }
        // Before a `*` a position names its item, and `-2` and `2.0` are constants.
        for sql in ["select 1 as fixed, u.* from users u group by 1", "select * from (select u.id as k, u.* from users u group by 1) d where d.k = ?", "select count(*) as n from users group by -2", "select count(*) as n from users group by 2.0"] {
            assert_eq!(card(sql), "at_most_one", "{sql}");
        }
        assert_eq!(output_position(&parse_expr("((+02))").unwrap()), Some(2));
        assert_eq!(output_position(&parse_expr("4294967298").unwrap()), Some(2));
        for text in ["-2", "2.0", "2e0", "0x02", "'2'", "+'2'", "2 + 0", "18446744073709551618"] {
            assert_eq!(output_position(&parse_expr(text).unwrap()), None, "{text}");
        }
        // A WITH query hides the table of its name, and has no key.
        assert_eq!(card("with users as (select 1 as id union all select 1) select id from users where id = 1"), "many");
        // A name in backticks is a stored function's where the grammar names the built-in.
        assert_eq!(card("select `count`(id) as n from users"), "many");
        assert_eq!(card("select id from users where email = `lower`(?)"), "many");
        // A user variable holds a value of any type: a number beside a string key compares as two doubles.
        assert_eq!(card("select id from users where email = @n"), "many");
        assert_eq!(card("select id from users where email = @`n`"), "many");
        assert_eq!(card("select id from users where email = concat(@`n`, '')"), "many");
    }

    #[test]
    fn a_string_key_is_pinned_by_a_column_compared_under_its_own_collation_or_byte_for_byte() {
        let types = [("id", "int", None), ("raw", "varbinary(8)", None), ("uuid", "binary(16)", None), ("ci", "varchar(20)", Some("utf8mb4_0900_ai_ci")), ("fixed", "char(9)", Some("utf8mb4_0900_ai_ci")), ("bin", "varchar(20)", Some("utf8mb4_bin")), ("kind", "enum('a','b')", Some("utf8mb4_0900_ai_ci"))];
        let of = |name: &str| types.iter().filter_map(|(column, _, collation)| Some((column, (*collation)?))).fold(table(name, &types.map(|(column, ty, _)| (column, ty))), |t, (column, collation)| t.column(column, json!({ "collation": collation })));
        let keyed = types.iter().fold(of("k"), |t, (column, ..)| t.key(column, column));
        let k = keys_over(&[keyed, of("v").key("PRIMARY", "id"), of("p").prefix("ci_10", "ci").prefix("raw_4", "raw")]);
        let rows = |sql: &str| {
            let Statement::Query(q) = parse(&SessionDialect::default(), sql).unwrap().pop().unwrap() else { panic!("not a query") };
            cardinality(&q, &k).0.as_str()
        };
        for (key, column, count) in [
            ("k.raw", "raw", "at_most_one"),
            ("k.raw", "uuid", "at_most_one"),
            ("k.uuid", "raw", "at_most_one"),
            ("k.ci", "ci", "at_most_one"),
            ("k.ci", "fixed", "at_most_one"),
            ("k.fixed", "ci", "at_most_one"),
            // Two columns, one a binary string, compare byte for byte.
            ("k.ci", "raw", "at_most_one"),
            ("k.raw", "ci", "at_most_one"),
            // Under a collation that is not the key's, or as a number, two keys may be equal, and an
            // ENUM's index holds numbers.
            ("k.ci", "bin", "many"),
            ("k.bin", "ci", "many"),
            ("k.ci", "id", "many"),
            ("k.kind", "kind", "many"),
            // An index on a prefix tells no two texts apart that its collation finds equal, and tells
            // equal bytes apart by none.
            ("p.ci", "ci", "many"),
            ("p.raw", "raw", "at_most_one"),
        ] {
            let of = key.split('.').next().unwrap();
            for sql in [
                format!("select v.id from v join {of} on {key} = v.{column} where v.id = ?"),
                format!("select v.id from v left join {of} on v.{column} = {key} where v.id = ?"),
                format!("select {key} from {of} where {key} = (select max(v.{column}) from v where v.id = ?)"),
                format!("select v.id from v join (select {key} as x from {of}) d on d.x = v.{column} where v.id = ?"),
            ] {
                assert_eq!(rows(&sql), count, "{sql}");
            }
        }
        // A constant the server looks up in the index, which holds one row of its prefix.
        assert_eq!(rows("select ci from p where ci = ?"), "at_most_one");
    }

    #[test]
    fn a_wide_key_compares_exactly_only_with_a_number_exact_by_its_form() {
        let unique = |name: &str, column: &str, ty: &str| table(name, &[(column, ty)]).key(column, column);
        let k = keys_over(&[
            unique("money", "amount", "decimal(30,20)"),
            table("posts", &[("id", "bigint"), ("user_id", "int")]).key("PRIMARY", "id"),
            unique("flags", "bits", "bit(64)"),
            table("users", &[("id", "int"), ("name", "varchar(80)")]).key("PRIMARY", "id"),
            unique("events", "at", "datetime(6)"),
            unique("scores", "rate", "double"),
        ]);
        let rows = |sql: &str| {
            let mut v = parse(&SessionDialect::default(), sql).unwrap();
            let Statement::Query(q) = v.pop().unwrap() else { panic!("not a query") };
            cardinality(&q, &k).0.as_str()
        };
        // A DECIMAL or a BIT compares a value that may be a DOUBLE as a double, and so does a
        // BIGINT one past its range, where two of their values are one: `1` and
        // `1.00000000000000000001`. The server converts only a bare literal, and only where it folds
        // the comparison, so a literal with an exponent may be a double too.
        let doubles = [
            "cast(1 as double)", "cast('1' as float)", "1 + 0e0", "'1' + 0", "-'1'", "abs('1')", "round(1e0)", "abs(cast(1 as real))", "abs(concat('1', ''))",
            "cast(1 as decimal(30, 20)) * '1'", "1.0 * '1'", "-(-1e0)", "~unhex('ce') + 0",
        ];
        for value in doubles {
            for sql in [
                format!("select amount from money where amount = {value}"),
                format!("select amount from (select distinct amount from money) q where amount = {value}"),
                format!("select amount from (select amount from money group by amount) q where amount = ({value})"),
                format!("select amount from (select amount from money union select amount from money) q where ({value}) = amount"),
                format!("select amount from money where amount in ({value})"),
                format!("select amount from money where (amount, 1) = (({value}), 1)"),
                format!("select m.amount from users u join money m on m.amount = {value} where u.id = 1"),
                format!("select m.amount from users u left join money m on m.amount = {value} where u.id = 1"),
                format!("select amount, count(*) as n from money where amount = {value} group by amount"),
                format!("select id from posts where id = {value}"),
                format!("select bits from flags where bits = {value}"),
            ] {
                assert_eq!(rows(&sql), "many", "{sql}");
            }
            // An INT's values are each a double of their own, and so are a DOUBLE's.
            for sql in [format!("select id from users where id = {value}"), format!("select rate from scores where rate = {value}")] {
                assert_eq!(rows(&sql), "at_most_one", "{sql}");
            }
        }
        // An integer or a DECIMAL compares exactly with any exact key, through casts to one,
        // `DIV`, `NOT`, a length and arithmetic or rounding over exact numbers.
        for value in ["1", "-1", "1.5", "true", "cast('1' as decimal(30, 20))", "cast(1e0 as signed)", "1 div 1", "1e0 div 1", "1 / 3", "abs(-1)", "round(1, 1e0)", "round(1.5) + 1", "length('a')", "(not '1')", "(-(1))"] {
            for sql in [
                format!("select amount from money where amount = {value}"),
                format!("select amount from (select distinct amount from money) q where amount = {value}"),
                format!("select m.amount from users u left join money m on m.amount = {value} where u.id = 1"),
                format!("select id from posts where id = {value}"),
            ] {
                assert_eq!(rows(&sql), "at_most_one", "{sql}");
            }
        }
        // Where it folds the comparison, in a WHERE or an inner join's ON, the server converts a
        // placeholder or a literal to a BIGINT's or a DECIMAL's type; in an outer join's ON, or in a
        // join inside one, it compares one bound or written as a double as a double.
        for value in ["?", "1e0", "-1e0", "(+1e0)"] {
            for sql in [
                format!("select amount from money where amount = {value}"),
                format!("select amount from (select distinct amount from money) q where amount = {value}"),
                format!("select amount, count(*) as n from money where amount = {value} group by amount"),
                format!("select m.amount from users u join money m on m.amount = {value} where u.id = 1"),
                format!("select id from posts where id in ({value})"),
            ] {
                assert_eq!(rows(&sql), "at_most_one", "{sql}");
            }
            for sql in [
                format!("select m.amount from users u left join money m on m.amount = {value} where u.id = 1"),
                format!("select m.amount from money m right join users u on m.amount = {value} where u.id = 1"),
                format!("select m.amount from users u left join (users v join money m on m.amount = {value}) on v.id = u.id where u.id = 1"),
                format!("select bits from flags where bits = {value}"),
            ] {
                assert_eq!(rows(&sql), "many", "{sql}");
            }
        }
        // A derived table or a WITH query merged onto an outer join's nullable side has its WHERE
        // moved into that join's ON, where the server folds nothing; one it computes on its own, or
        // merges anywhere else, keeps its WHERE where it folds it.
        for value in ["?", "1e0"] {
            for sql in [
                format!("select r.amount from users u left join (select amount from money where amount = {value}) r on true where u.id = 1"),
                format!("select r.amount from users u left join (select all amount from money where amount = {value}) r on true where u.id = 1"),
                format!("with c as (select amount from money where amount = {value}) select c.amount from users u left join c on true where u.id = 1"),
                format!("select r.amount from users u left join (users v join (select amount from money where amount = {value}) r on true) on true where u.id = 1"),
            ] {
                assert_eq!(rows(&sql), "many", "{sql}");
            }
            for sql in [
                format!("select r.amount from users u left join (select distinct amount from money where amount = {value}) r on true where u.id = 1"),
                format!("with c as (select amount from money where amount = {value}) select c.amount from c"),
                format!("select r.amount from users u join (select amount from money where amount = {value}) r on true where u.id = 1"),
            ] {
                assert_eq!(rows(&sql), "at_most_one", "{sql}");
            }
        }
        // A BIT of 64 bits compares the bytes the run time binds as a string, so as a double.
        assert_eq!(rows("select bits from flags where bits = ?"), "many");
        assert_eq!(rows("select bits from flags where bits = 9007199254740993"), "at_most_one");
        // A DECIMAL of 15 digits or fewer and a BIT of 53 bits or fewer hold each value as a double of
        // its own, so a double pins them.
        let narrow = keys_over(&[unique("prices", "amount", "decimal(15,2) unsigned"), unique("masks", "bits", "bit(53)"), unique("costs", "amount", "decimal(16,2)")]);
        let narrow_rows = |sql: &str| {
            let mut v = parse(&SessionDialect::default(), sql).unwrap();
            let Statement::Query(q) = v.pop().unwrap() else { panic!("not a query") };
            cardinality(&q, &narrow).0.as_str()
        };
        assert_eq!(narrow_rows("select amount from prices where amount = cast(1.5 as double)"), "at_most_one");
        assert_eq!(narrow_rows("select bits from masks where bits = '5' + 0"), "at_most_one");
        assert_eq!(narrow_rows("select amount from costs where amount = cast(1.5 as double)"), "many");
        // A DATETIME(6) converts a string or a date, and compares a number it cannot convert, or
        // reads from a placeholder, as a double.
        for value in ["?", "'2024-02-29 23:59:59.999'", "cast('2024-02-29 23:59:59.999' as datetime(6))", "timestamp '2024-02-29 23:59:59.999'", "cast(? as char)"] {
            assert_eq!(rows(&format!("select at from events where at = {value}")), "at_most_one", "{value}");
        }
        for value in ["20240229235960", "20240229235959.9999e0", "cast(20240229235959 as double)", "coalesce(20240229235960, 0)", "? + 0e0", "abs(?)"] {
            assert_eq!(rows(&format!("select at from events where at = {value}")), "many", "{value}");
        }
    }

    #[test]
    fn a_table_takes_the_keys_the_server_holds_under_its_name() {
        // The catalog answers each name asked with the table the server holds under it.
        let keyed = |name: &str, key: &str| table(name, &[("id", "int"), ("other", "int")]).key("PRIMARY", key);
        let catalog = |tables: &[Document], asked: &[&str], folds: bool| Keys { tables: fixture::tables(asked, tables, folds), ..Keys::default() };
        // The server holds `Users` and `users` for two tables (lower_case_table_names 0) and
        // answers with the one named; where it holds them for one it answers with its own name.
        let folded = catalog(&[keyed("Users", "id")], &["users"], true);
        assert_eq!(folded.keys("Users"), [["id"]]);
        assert_eq!(folded.keys("users"), [["id"]]);
        let both = catalog(&[keyed("Users", "id"), keyed("users", "other")], &["Users", "users"], false);
        assert_eq!(both.keys("users"), [["other"]]);
        assert_eq!(both.keys("Users"), [["id"]]);
        assert!(both.keys("USERS").is_empty());
        // A table with no key beside one that differs from it in case alone takes none of its keys,
        // and a table beside a view whose name differs from its in case alone is no view.
        let plain = |name: &str| table(name, &[("id", "int"), ("other", "int")]);
        let mut keyless = catalog(&[keyed("Users", "id"), plain("users"), plain("V"), plain("v")], &["Users", "users", "V", "v"], false);
        assert!(keyless.keys("users").is_empty());
        let Some(Statement::Query(view)) = parse(&SessionDialect::default(), "select id, other from Users where id = 1").unwrap().pop() else { panic!("not a query") };
        keyless.views.insert("V".to_string(), *view.clone());
        assert!(keyless.view("V").is_some());
        assert!(keyless.view("v").is_none());
        // A view asked under another case than the server's own is that view.
        let mut folded_view = catalog(&[plain("V")], &["v"], true);
        folded_view.views.insert("V".to_string(), *view);
        assert!(folded_view.view("v").is_some());
        // A name the catalog was never asked for, as a table a view's schema qualifies, takes no
        // keys of a table it was asked for under another case: the server that keeps case holds
        // two. Where the server folds names, a name asked in each case takes the one table's.
        let unasked = catalog(&[keyed("K", "id")], &["K"], false);
        assert!(unasked.keys("k").is_empty());
        let asked_twice = catalog(&[keyed("users", "id")], &["Users", "users"], true);
        assert_eq!(asked_twice.keys("Users"), [["id"]]);
    }

    #[test]
    fn a_qualifier_in_another_case_reaches_its_item_where_no_enclosing_query_may_hold_one_spelled_so() {
        // With no enclosing query, `u` is `U` where the server folds names, and the server that
        // keeps case refuses the statement; a qualifier spelled as its item is that item anywhere.
        for sql in [
            "select u.email from users U where u.id = ?",
            "select d.email from (select X.email from users x where X.id = ?) d",
            "with w as (select X.email from users x where X.id = ?) select email from w",
            "select l.email from posts A, lateral (select a.email from users a where a.id = ?) l where A.id = ?",
        ] {
            assert_eq!(card(sql), "at_most_one", "{sql}");
        }
        // Inside a LATERAL derived table, `A` is the enclosing query's `A` where the server keeps
        // case, and pins no row of `users a`.
        for sql in [
            "select l.email from posts A, lateral (select a.email from users a where A.id = ?) l where A.id = ?",
            "select l.email from posts A, lateral (select d.email from (select a.email from users a where A.id = ?) d) l where A.id = ?",
        ] {
            assert_eq!(card(sql), "many", "{sql}");
        }
    }

    /// Analyzes with a host that answers every prepare with `described`, the mode query with
    /// `mode` and any other query with no rows; says whether the mode was asked for.
    fn analyzed(sql: &str, described: Value, mode: &str) -> (Analysis, bool) {
        let users = table("users", &[("id", "int"), ("email", "varchar(80)"), ("name", "varchar(80)")]).key("PRIMARY", "id").key("email", "email");
        let mut answers: HashMap<String, crate::api::Answer> = HashMap::new();
        let mut asked = false;
        for _ in 0..8 {
            let host = Host::new(&answers);
            if let Some(analysis) = analyze_text(sql, &host) {
                return (analysis, asked);
            }
            for need in host.needs() {
                let (id, answer) = match need {
                    crate::api::Need::Describe { id, .. } => (id, json!({ "mysql": described })),
                    crate::api::Need::Query { id, sql, .. } if sql == SQL_MODE_QUERY => {
                        asked = true;
                        (id, json!({ "rows": [[mode]] }))
                    }
                    crate::api::Need::Query { id, sql, params, .. } if sql == TABLE_QUERY => (id, json!({ "rows": fixture::answer(&[users.clone()], &params, false) })),
                    crate::api::Need::Query { id, .. } => (id, json!({ "rows": [] })),
                };
                answers.insert(id, serde_json::from_value(answer).unwrap());
            }
        }
        panic!("the analysis never settled")
    }

    /// Core asks the mode by the text this engine does, so one answer serves both: these settle
    /// only where it does, since the harness answers that text alone with the mode.
    #[test]
    fn a_cast_is_reylo_s_only_where_the_session_reads_no_string() {
        let described = |params: usize| json!({ "columns": [{ "name": "s", "type": 253, "flags": 1 }, { "name": "t", "type": 253, "flags": 1 }], "params": vec![json!({ "type": 253 }); params] });
        let sent = |sql: &str, params: usize, mode: &str| analyzed(sql, described(params), mode).0.rewritten.sql;
        let literal = r"select 'a\' as s, ':p::text' as t -- '";
        assert_eq!(sent(literal, 0, "NO_BACKSLASH_ESCAPES"), literal);
        assert_eq!(sent(r"select 'a\' as s, ':p::rows(n int)' as t -- '", 0, "NO_BACKSLASH_ESCAPES"), r"select 'a\' as s, ':p::rows(n int)' as t -- '");
        assert_eq!(sent(r"select 'C:\' as s, :id::int as t", 1, "NO_BACKSLASH_ESCAPES"), r"select 'C:\' as s, CAST(? AS SIGNED) as t");
        // Where a backslash escapes, the string goes on to the next quote, and `:p` stands outside it.
        assert_eq!(sent(literal, 1, "ANSI_QUOTES"), r"select 'a\' as s, '?' as t -- '");
        // Under ANSI_QUOTES a backslash escapes nothing in a double-quoted name, so the name ends at its quote.
        assert_eq!(sent(r#"select "a\" as s, :p::int as t -- ""#, 1, "ANSI_QUOTES"), r#"select "a\" as s, CAST(? AS SIGNED) as t -- ""#);
        assert_eq!(sent(r#"select "a\" as s, :p::int as t -- ""#, 0, ""), r#"select "a\" as s, :p::int as t -- ""#);
        // A statement every mode reads alike asks no mode.
        let (alike, asked) = analyzed("select :p::int as s, ':q::text' as t", described(1), "");
        assert_eq!((alike.rewritten.sql.as_str(), asked), ("select CAST(? AS SIGNED) as s, ':q::text' as t", false));
    }

    #[test]
    fn a_statement_the_server_reads_by_its_mode_is_read_by_it() {
        let one = json!({ "columns": [{ "name": "id", "type": 3, "flags": 1 }], "params": [] });
        let rows = |sql: &str, mode: &str| analyzed(sql, one.clone(), mode).0.cardinality.as_str();
        let default = "ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION";
        // `||` is OR unless PIPES_AS_CONCAT: `id = 1 || 1` is every row.
        assert_eq!(rows("select id from users where id = 1 || 1", default), "many");
        assert_eq!(rows("select id from users where id = 1 and name = 'a' || 'b'", default), "many");
        assert_eq!(rows("select id from users where id = 1 and name = 'a' || 'b'", "PIPES_AS_CONCAT"), "at_most_one");
        // A space before the parenthesis calls a stored function unless IGNORE_SPACE.
        assert_eq!(rows("select count (id) as id from users", default), "many");
        assert_eq!(rows("select count/* all */(id) as id from users", default), "many");
        assert_eq!(rows("select count /* all */ (id) as id from users", "IGNORE_SPACE"), "many");
        assert_eq!(rows("select count\n(id) as id from users", "IGNORE_SPACE"), "one");
        assert_eq!(rows("select count (id) as id from users", "ignore_space"), "one");
        assert_eq!(rows("select app.count (id) as id from users", default), "many");
        // A table or a stored function of a built-in's name reads as one, spaced or not.
        let none = json!({ "columns": [], "params": [{ "type": 3, "flags": 0 }] });
        assert_eq!(analyzed("insert into count (id) values (?)", none, default).0.kind, Some(StatementKind::Insert));
        for mode in [default, "IGNORE_SPACE"] {
            assert_eq!(rows("select id from users where id = 1 and translate (id) = 1", mode), "at_most_one", "{mode}");
        }
        // A statement read only under IGNORE_SPACE still says what it is.
        let none = json!({ "columns": [], "params": [{ "type": 3, "flags": 0 }] });
        let hinted = analyzed("insert /*+ SET_VAR(sort_buffer_size=65536) */ into users select cast (? as signed)", none, "IGNORE_SPACE").0;
        assert_eq!(hinted.kind, Some(StatementKind::Insert));
        assert_eq!(hinted.tables.map(|t| t.write), Some(vec!["users".to_string()]));
        let counted = analyzed("select /*+ SET_VAR(sort_buffer_size = 4194304) */ count (*) as n from users", one.clone(), "IGNORE_SPACE").0;
        assert_eq!(counted.kind, Some(StatementKind::Select));
        // A double-quoted word is a column under ANSI_QUOTES, a backslash a character under
        // NO_BACKSLASH_ESCAPES, and the parser reads both as the session does.
        assert_eq!(rows("select id from users where email = \"email\"", default), "at_most_one");
        assert_eq!(rows("select id from users where email = \"email\"", "ANSI_QUOTES"), "many");
        assert_eq!(rows("select \"id\" from \"users\" where \"id\" = 1", "ANSI_QUOTES"), "at_most_one");
        assert_eq!(rows("select id from users where email = 'a\\'' or 1 = 1 -- '", default), "many");
        // There the whole tail is one string: `'a\'' or 1 = 1 -- '`.
        assert_eq!(rows("select id from users where email = 'a\\'' or 1 = 1 -- '", "NO_BACKSLASH_ESCAPES"), "at_most_one");
        assert_eq!(rows("select id from users where email = 'a\\\\'", default), "at_most_one");
        assert_eq!(rows("select id from users where email = 'a\\\\'", "NO_BACKSLASH_ESCAPES"), "at_most_one");
        assert_eq!(rows("select id from users where email = 'C:\\' and id = 1", "NO_BACKSLASH_ESCAPES"), "at_most_one");
        // NOT binds tighter than a comparison under HIGH_NOT_PRECEDENCE.
        assert_eq!(rows("select id from users where id = 1 and not name = 'x'", default), "at_most_one");
        assert_eq!(rows("select id from users where id = 1 and not name = 'x'", "HIGH_NOT_PRECEDENCE"), "many");
        // A write returns no rows however it is read.
        let (write, _) = analyzed("update users set name = 'a' || 'b' where id = 1", json!({ "columns": [], "params": [] }), default);
        assert_eq!((write.kind, write.cardinality), (Some(StatementKind::Update), Cardinality::None));
        // A WITH clause leads an UPDATE or a DELETE, and the statement is the write all the same:
        // its kind, its rows and the tables it writes, a WITH query it joins written by none.
        let nothing = json!({ "columns": [], "params": [] });
        for (sql, kind, written) in [
            ("update users set name = 'a' where id in (select id from x)", StatementKind::Update, "users"),
            ("update users join x on users.id = x.id set users.name = 'a'", StatementKind::Update, "users"),
            ("delete from users where id in (select id from x)", StatementKind::Delete, "users"),
            ("delete users from users join x on users.id = x.id", StatementKind::Delete, "users"),
        ] {
            let sql = format!("with x as (select 1 as id) {sql}");
            let (write, _) = analyzed(&sql, nothing.clone(), default);
            assert_eq!((write.kind, write.cardinality, write.outer), (Some(kind), Cardinality::None, None), "{sql}");
            assert_eq!(write.tables.map(|t| t.write), Some(vec![written.to_string()]), "{sql}");
        }
        // A parameter as its whole sort key is an error there too.
        let keyed = json!({ "columns": [], "params": [{ "type": 253, "flags": 0 }] });
        for sql in ["update users set name = 'a' order by :p limit 1", "with x as (select 1 as id) update users set name = 'a' order by :p limit 1"] {
            assert_eq!(analyzed(sql, keyed.clone(), default).0.diagnostics.len(), 1, "{sql}");
        }
        assert_eq!(analyzed("select id from users where id = 1 || 1", one.clone(), default).0.kind, Some(StatementKind::Select));
        // A hint may set the mode for the statement alone.
        assert_eq!(rows("select /*+ SET_VAR(sql_mode = 'PIPES_AS_CONCAT') */ id from users where id = 1", default), "many");
        // The mode is asked for only where the text turns on it.
        for sql in ["select id from users where id = 1 and name is not null", "select id from users where id = 1 and id not in (2) and name not like '||' and id != 3", "select count(id) as id from users"] {
            let (analysis, asked) = analyzed(sql, one.clone(), "HIGH_NOT_PRECEDENCE,ANSI_QUOTES");
            assert!(!asked, "{sql}");
            assert_ne!(analysis.cardinality, Cardinality::Many, "{sql}");
        }
        // A placeholder count the server does not share: the engine read the text otherwise.
        let miscounted = analyzed("select id from users where id = :id", json!({ "columns": [{ "name": "id", "type": 3, "flags": 1 }], "params": [{ "type": 8 }, { "type": 8 }] }), default).0;
        assert_eq!(miscounted.diagnostics.iter().map(|d| d.code).collect::<Vec<_>>(), vec![1]);
        // The server runs what a version comment holds.
        let (analysis, _) = analyzed("select id from users /*!80000 where id = 1 */", one.clone(), default);
        assert_eq!(analysis.diagnostics.iter().map(|d| (d.code, d.start, d.length)).collect::<Vec<_>>(), vec![(10, 21, 24)]);
    }

    #[test]
    fn an_aggregate_in_a_subquery_over_columns_of_the_query_around_alone_is_that_querys() {
        let columns: crate::mysql_shape::Columns = [("users", &["id", "name"][..]), ("posts", &["id", "user_id", "title"][..]), ("comments", &["id", "post_id", "body", "created_at"][..])]
            .into_iter()
            .map(|(table, names)| (table.to_string(), names.iter().map(|n| n.to_string()).collect()))
            .collect();
        let hides = |sql: &str| {
            let mut v = parse(&SessionDialect::default(), sql).unwrap();
            let Statement::Query(q) = v.pop().unwrap() else { panic!("not a query") };
            let mut wanted = Vec::new();
            (hides_aggregate(&q, &columns, &mut wanted), wanted)
        };
        for sql in [
            "select u.id, (select count(u.name) from posts p limit 1) as n from users u",
            "select u.id, (select json_object('n', count(*), 'a', json_arrayagg((select json_object('c', count(*), 'k', u.name) from posts p))) from users x where false) as o from users u",
            "select u.id from users u having (select count(u.id) from posts limit 1) >= 0",
            "select u.id, exists (select max(u.id) from posts limit 1) as e from users u",
            "select u.id, (select count(u.id) + count(p.id) from posts p limit 1) as n from users u",
            // A derived table nested in a subquery reads the statement's columns as outer ones.
            "select u.id, (select d.c from (select count(u.id) as c from posts p) d limit 1) as x from users u",
            // `name` is no column of `posts`, and the columns of `d` are not known.
            "select u.id, (select count(name) from posts limit 1) as n from users u",
            "select p.id, (select count(body) from (select * from comments) d) as n from posts p",
            // A plain derived table sees no table beside it: `title` of `posts p` binds none of it.
            "select u.id, (select d.c from posts p, (select count(title) as c from comments) d limit 1) as x from users u",
            "select u.id, (select d.c from posts p join (select count(title) as c from comments) d on true limit 1) as x from users u",
        ] {
            assert!(hides(sql).0, "{sql}");
        }
        for sql in [
            "select p.id, (select count(*) from comments c where c.post_id = p.id) as n from posts p",
            "select p.id, (select max(created_at) from comments where post_id = p.id) as last from posts p",
            "select p.id, (select count(c.id) from comments c where c.post_id = p.id) as n from posts p",
            "select u.id, (select count(x.id) from (select id from posts) x) as n from users u",
            // The middle query's, which binds `p`.
            "select u.id, (select (select count(p.title) from comments c limit 1) from posts p where p.user_id = u.id limit 1) as n from users u",
            "select u.id, count(*) as n from users u group by u.id",
            "select id, (select title from posts limit 1) as t from users",
            // A WITH query's columns are its select list's or its column list's.
            "with p as (select id, title from posts) select u.id, (select count(title) from p where false) as n from users u",
            "select u.id, (with r (k) as (select id from posts) select count(k) from r) as n from users u",
            // A LATERAL one does, and aggregates over it.
            "select u.id, (select d.c from posts p, lateral (select count(p.title) as c from comments) d limit 1) as x from users u",
        ] {
            assert!(!hides(sql).0, "{sql}");
        }
        // The tables whose columns say where a bare name binds.
        let mut v = parse(&SessionDialect::default(), "select p.id, (select max(created_at) from comments where post_id = p.id) as last from posts p").unwrap();
        let Statement::Query(q) = v.pop().unwrap() else { panic!("not a query") };
        let mut wanted = Vec::new();
        assert!(hides_aggregate(&q, &Default::default(), &mut wanted));
        assert_eq!(wanted, ["comments"]);
    }

    #[test]
    fn a_query_the_engine_does_not_read_claims_no_column_non_null() {
        let default = "ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION";
        let one = json!({ "columns": [{ "name": "id", "type": 3, "flags": 1 }], "params": [] });
        let nullable = |sql: &str| analyzed(sql, one.clone(), default).0.columns[0].nullable;
        assert!(!nullable("select id from users where id = 1"));
        // `||` is read as the session reads it.
        assert!(!nullable("select id from users where id = 1 || 1"));
        // Set aside, by the mode or by a hint that sets a variable, or not parsed at all.
        assert!(nullable("select count (id) as id from users"));
        assert!(nullable("select /*+ SET_VAR(sort_buffer_size = 1048576) */ id from users"));
        assert!(nullable("select id from users where name sounds like 'a'"));
        // A computed number or BIT beside an IF or a CASE may be one over a BIT; a table's own column is its own.
        let computed = json!({ "columns": [{ "name": "v", "type": 246, "flags": 1 }, { "name": "b", "type": 16, "flags": 1, "length": 8, "schema": "app", "org_table": "users", "org_name": "b" }], "params": [] });
        let types = |sql: &str| analyzed(sql, computed.clone(), default).0.columns.iter().map(|c| c.ty.short()).collect::<Vec<_>>();
        assert_eq!(types("select /*+ SET_VAR(sort_buffer_size = 1048576) */ if(id > 1, b, 0) as v, b from users"), ["unknown", "bit(boolean[8])"]);
        assert_eq!(types("select /*+ SET_VAR(sort_buffer_size = 1048576) */ id + 0 as v, b from users"), ["decimal", "bit(boolean[8])"]);
    }

    #[test]
    fn a_parameter_as_a_whole_sort_or_group_key_is_an_error_at_its_place() {
        let default = "ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION";
        let full = |sql: &str| {
            let n = lex::lex(sql, Dialect::Mysql).unwrap().placeholders.len();
            analyzed(sql, json!({ "columns": [{ "name": "id", "type": 3, "flags": 1 }], "params": vec![json!({ "type": 253 }); n] }), default).0
        };
        let keys = |sql: &str| full(sql).diagnostics.iter().filter(|d| d.code == 17).map(|d| (d.start, d.length, d.message.clone())).collect::<Vec<_>>();
        let at = |sql: &str, written: &str| sql.find(written).unwrap();
        // A `::type` cast is part of the parameter's place, as on every diagnostic at a cast one.
        for (sql, length) in [
            ("select id from users order by :sort", 5),
            ("select id from users order by :sort::text desc", 11),
            ("select id from users order by :sort::int", 10),
            ("select id from users order by cast(:sort as char)", 5),
            ("select id from users order by convert(:sort, char)", 5),
            ("select id from users order by :sort collate utf8mb4_bin", 5),
        ] {
            let found = keys(sql);
            assert_eq!(found.iter().map(|(s, l, _)| (*s, *l)).collect::<Vec<_>>(), [(at(sql, ":sort"), length)], "{sql}");
            assert_eq!(found[0].2, "order by :sort sorts every row by the same value, since a parameter is a value and not a column's name; choose the column with case :sort when 'name' then name end");
        }
        let sql = "select id from users order by name, ?";
        assert_eq!(keys(sql).iter().map(|(s, l, _)| (*s, *l)).collect::<Vec<_>>(), [(at(sql, "?"), 1)]);
        assert!(keys(sql)[0].2.starts_with("order by ? sorts every row"));
        // GROUP BY, alone and beside another key.
        assert_eq!(keys("select count(*) as n from users group by :g")[0].2, "group by :g puts every row in one group, since a parameter is a value and not a column's name; choose the column with case :g when 'name' then name end");
        assert!(keys("select count(*) as n from users group by name, :g")[0].2.starts_with("group by :g groups every row by the same value"));
        // MySQL reads a parameter behind a unary plus or inside an ODBC escape as the parameter.
        for sql in ["select count(*) as n from users group by +:g", "select count(*) as n from users group by {d :g}"] {
            assert!(keys(sql).first().is_some_and(|(_, _, m)| m.starts_with("group by :g puts every row in one group")), "{sql}");
        }
        // A window's keys, a named window's, and a write's.
        let sql = "select row_number() over (partition by :p order by :o) as n from users";
        let found = keys(sql);
        assert_eq!(found.iter().map(|(s, _, m)| (*s, m.split(',').next().unwrap().to_string())).collect::<Vec<_>>(), [(at(sql, ":p"), "partition by :p puts every row in one partition".to_string()), (at(sql, ":o"), "order by :o sorts every row by the same value".to_string())]);
        assert_eq!(keys("select row_number() over w as n from users window w as (partition by :p)").len(), 1);
        // An aggregate's ORDER BY refuses the statement before the prepare, which may lose the parameter.
        assert_eq!(full("select group_concat(name order by :o separator ',') as names from users").diagnostics.iter().map(|d| d.code).collect::<Vec<_>>(), [6]);
        assert_eq!(keys("delete from users order by :o limit 10").len(), 1);
        // A WITH query's GROUP BY and a set operation's ORDER BY; a subquery's ORDER BY refuses the
        // statement before the prepare, which may lose the parameter.
        assert_eq!(keys("with t as (select name from users group by :g, name) select name from t").len(), 1);
        assert_eq!(keys("select id from users union select id from users order by :s").len(), 1);
        for sql in ["select id from (select id from users order by :s limit 3) t", "select id from users where id in (select id from (select id from users order by :s limit 3) x)"] {
            assert_eq!(full(sql).diagnostics.iter().map(|d| d.code).collect::<Vec<_>>(), [6], "{sql}");
        }
        // A key that holds a parameter chooses a column with it; a position and a LIMIT are none.
        for sql in [
            "select id, name from users order by case :sort when 'name' then name end",
            "select id from users order by case when :desc then id end desc, id",
            "select id from users order by 1 limit :n",
            "select id, :tag as tag from users order by 2",
            "select id, :tag as tag from users order by tag",
            "select id from users order by concat(lower(:x), name)",
        ] {
            assert_eq!(keys(sql), [], "{sql}");
        }
        // The rest of the statement is typed all the same.
        assert_eq!(full("select id from users order by :sort").columns.len(), 1);
    }

    #[test]
    fn statements_nest_to_the_engines_bound() {
        // 200 levels of nesting, which a parenthesized operand (`id = 0 or (…)`) and a subquery
        // each spend two of, and chains of 2,000 operators ([`BOUNDS`]). A statement past either is
        // an error to parse, left to the server's describe, never an overflow of the stack.
        let deepest = |shape: &str| crate::stack::run(|| (1..1_000).take_while(|&n| parse(&SessionDialect::default(), &crate::stack::nested(shape, n)).is_ok()).last().unwrap_or(0));
        let mut found: Vec<(&str, usize)> = ["and_or", "case", "coalesce", "subquery"].into_iter().map(|shape| (shape, deepest(shape))).collect();
        assert_eq!(found, vec![("and_or", 99), ("case", 198), ("coalesce", 198), ("subquery", 98)]);
        // The chains, at the bound and one past it.
        let reads = |shape: &str, n: usize| crate::stack::run(|| parse(&SessionDialect::default(), &crate::stack::nested(shape, n)).is_ok());
        for (shape, n) in [("sum", 2_001), ("or", 2_000)] {
            assert!(reads(shape, n) && !reads(shape, n + 1), "{shape} at {n}");
            found.push((shape, n));
        }
        for shape in ["sum", "case", "or", "and_or"] {
            assert!(crate::stack::run(|| parse(&SessionDialect::default(), &crate::stack::nested(shape, 100_000)).is_err()), "{shape}");
        }
        // A whole analysis at the bound and far past it, which used to overflow the stack.
        let described = json!({ "columns": [{ "name": "x", "type": 8, "flags": 1 }], "params": [] });
        for n in [2_001, 100_000] {
            let (analysis, _) = crate::stack::run(|| analyzed(&crate::stack::nested("sum", n), described.clone(), "STRICT_TRANS_TABLES"));
            assert_eq!(analysis.columns.len(), 1, "{n}");
        }
        // Every shape at its deepest is analyzed whole on the engine's stack, and one level past
        // it is typed from the prepare alone, which a note says.
        for (shape, n) in found {
            let (analysis, _) = crate::stack::run(|| analyzed(&crate::stack::nested(shape, n), described.clone(), "STRICT_TRANS_TABLES"));
            assert_eq!(analysis.columns.len(), 1, "{shape}");
            assert!(analysis.notes.is_empty(), "{shape} at {n}: {:?}", analysis.notes);
            let (past, _) = crate::stack::run(|| analyzed(&crate::stack::nested(shape, n + 1), described.clone(), "STRICT_TRANS_TABLES"));
            assert_eq!((past.cardinality, past.notes), (Cardinality::Many, vec![too_deep_note()]), "{shape} at {}", n + 1);
        }
        // A statement the parser does not read for any other reason carries no such note.
        let (unread, _) = analyzed("select x from t where", described.clone(), "STRICT_TRANS_TABLES");
        assert!(unread.notes.is_empty(), "{:?}", unread.notes);
    }

    #[test]
    fn a_table_may_be_named_local_or_directory() {
        // Neither word is a keyword of MySQL's that a table's name would need quotes for.
        for sql in ["insert into local values (1)", "insert into directory (id) values (1)"] {
            assert!(parse(&SessionDialect::default(), sql).is_ok(), "{sql}");
        }
    }

    #[test]
    fn a_chain_of_joins_is_read_in_one_pass() {
        // A join with no ON or USING of its own is the left operand of the joins after it, and
        // nests them only where an ON or USING is left over for it.
        let printed = |sql: &str| parse(&SessionDialect::default(), sql).unwrap_or_else(|e| panic!("{sql}: {e}")).pop().unwrap().to_string();
        assert_eq!(printed("SELECT * FROM a JOIN b RIGHT JOIN c ON x"), "SELECT * FROM a JOIN b RIGHT JOIN c ON x");
        assert_eq!(printed("SELECT * FROM a JOIN b JOIN c ON x ON y"), "SELECT * FROM a JOIN (b JOIN c ON x) ON y");
        // The joins read after a bare one are kept, never read again, which made a chain of bare
        // joins exponential to parse: 20 of them took a second. 61 tables are MySQL's limit.
        let bare = |n: usize| format!("SELECT * FROM t0{}", (1..n).map(|i| format!(" JOIN t{i}")).collect::<String>());
        let started = std::time::Instant::now();
        assert_eq!(printed(&bare(21)), bare(21));
        assert!(started.elapsed() < std::time::Duration::from_secs(1), "{:?}", started.elapsed());
        for sql in [bare(61), format!("{} ON t0.id = t60.id", bare(61))] {
            assert_eq!(crate::stack::run(|| printed(&sql)), sql);
        }
        // Every ON at the end: each join nests the rest.
        let ons = (1..61).rev().map(|i| format!(" ON t{}.id = t{i}.id", i - 1)).collect::<String>();
        let nested = (1..60).rev().fold("t60".to_string(), |inner, i| format!("(t{i} JOIN {inner} ON t{i}.id = t{}.id)", i + 1));
        assert_eq!(crate::stack::run(|| printed(&format!("{}{ons}", bare(61)))), format!("SELECT * FROM t0 JOIN {nested} ON t0.id = t1.id"));
    }

    #[test]
    fn bang_binds_tighter_than_any_binary_operator_but_the_arrows() {
        // `->` and `->>` are part of `!`'s operand, as in MySQL, and every other binary operator
        // takes `!x` as its operand.
        let item = |sql: &str| match parse(&SessionDialect::default(), sql).unwrap_or_else(|e| panic!("{sql}: {e}")).pop() {
            Some(Statement::Query(q)) => match *q.body {
                SetExpr::Select(s) => match s.projection.into_iter().next() {
                    Some(SelectItem::UnnamedExpr(e)) => e,
                    other => panic!("{sql}: {other:?}"),
                },
                other => panic!("{sql}: {other:?}"),
            },
            other => panic!("{sql}: {other:?}"),
        };
        for sql in ["select !j->'$.a' from t", "select !j->>'$.a' from t"] {
            assert!(matches!(item(sql), Expr::UnaryOp { op: ast::UnaryOperator::BangNot, expr } if matches!(*expr, Expr::BinaryOp { .. })), "{sql}");
        }
        for sql in ["select !0 = 1", "select !a + 1 from t", "select !a ^ 1 from t"] {
            assert!(matches!(item(sql), Expr::BinaryOp { left, .. } if matches!(*left, Expr::UnaryOp { op: ast::UnaryOperator::BangNot, .. })), "{sql}");
        }
    }

    #[test]
    fn a_name_that_holds_quotes_prints_as_it_was_written() {
        for sql in ["SELECT `a``b`, `a````b`, `a\"b` FROM `t``````x` AS `'`", r"SELECT 1 AS 'it''s', 2 AS 'it''''s', 3 AS 'a\\''b'"] {
            assert_eq!(parse_default(sql).unwrap().pop().unwrap().to_string(), sql);
        }
        // A string by its other quotes is the same string.
        assert_eq!(parse_default(r#"select 1 as "it's \"it\"""#).unwrap().pop().unwrap().to_string(), r#"SELECT 1 AS 'it''s "it"'"#);
    }

    #[test]
    fn the_session_dialect_is_mysqls_but_for_strings_and_double_quotes() {
        // The default reading reads each of these.
        for sql in [
            "select a.id, count(*) div 2, x << 1 from t a straight_join u b on a.id = b.id where a.n && 1 group by a.id with rollup limit 1, 2",
            "select 'it\\'s', \"say \\\"hi\\\"\", `n`, binary name, _utf8mb4'x', 0x1f, x'1f', b'1', date '2026-01-01' + interval 1 day from t use index (k) for update",
            "insert into t set a = 1, b = 'x' on duplicate key update b = values(b)",
            "update t set a = a + 1 where id = ? order by id limit 1",
            "select /*+ max_execution_time(10) */ id from t where match (name) against ('x' in boolean mode) -- c",
            "select json_object('k', json_arrayagg(id)) from t # c",
        ] {
            assert!(parse(&SessionDialect::default(), sql).is_ok(), "{sql}");
        }
        let one = |sql: &str, text: MysqlText| {
            syntax::mysql::ast::set_backslash_escapes(text.backslash_escapes);
            parse(&SessionDialect(text, true, false), sql).unwrap().pop().unwrap().to_string()
        };
        let plain = MysqlText { backslash_escapes: false, ansi_quotes: false };
        let ansi = MysqlText { backslash_escapes: true, ansi_quotes: true };
        assert_eq!(one(r"select 'C:\' as p, id from t where id = ?", plain), r"SELECT 'C:\' AS p, id FROM t WHERE id = ?");
        assert!(parse(&SessionDialect(MysqlText::default(), true, false), r"select 'C:\' as p, id from t where id = ?").is_err());
        assert_eq!(one(r#"select "id" from "t" where "id" = 1"#, ansi), r#"SELECT "id" FROM "t" WHERE "id" = 1"#);
        // A TABLE statement's name in double quotes is the table's.
        let quoted = parse(&SessionDialect(ansi, true, false), r#"select d.id from (table "t") d"#).unwrap().pop().unwrap();
        assert_eq!(crate::mysql_params::tables(&quoted).read, ["t"]);
        // `||` is OR, bound as OR binds, unless the session joins strings with it.
        let pipes = |sql: &str, or: bool| parse(&SessionDialect(MysqlText::default(), or, false), sql).unwrap().pop().unwrap().to_string();
        assert_eq!(pipes("select id from t where id = 1 || name = 'a' && n = 2", true), "SELECT id FROM t WHERE id = 1 OR name = 'a' AND n = 2");
        assert_eq!(pipes("select a = b || c as x from t", true), "SELECT a = b OR c AS x FROM t");
        assert_eq!(pipes("select a = b || c as x from t", false), "SELECT a = b || c AS x FROM t");
        let top = |or: bool| {
            let Some(Statement::Query(q)) = parse(&SessionDialect(MysqlText::default(), or, false), "select a = b || c as x from t").unwrap().pop() else { panic!("not a query") };
            let SetExpr::Select(s) = *q.body else { panic!("not a select") };
            let Some(SelectItem::ExprWithAlias { expr: Expr::BinaryOp { left, op, .. }, .. }) = s.projection.into_iter().next() else { panic!("no operator") };
            (op, matches!(*left, Expr::BinaryOp { .. }))
        };
        assert_eq!(top(true), (ast::BinaryOperator::Or, true));
        assert_eq!(top(false), (ast::BinaryOperator::Eq, false));
    }

    #[test]
    fn an_integer_parameter_no_column_places_keeps_the_servers_sign() {
        // MySQL 8.4 describes a LIMIT's with the flags 160, UNSIGNED (32) among them, and a comparison's with 128.
        let described = json!({ "columns": [{ "name": "id", "type": 3, "flags": 1 }], "params": [{ "type": 8, "flags": 128 }, { "type": 8, "flags": 160 }] });
        let (analysis, _) = analyzed("select id from users where big + 1 = :next limit :n", described, "STRICT_TRANS_TABLES");
        let unsigned: Vec<bool> = analysis.params.iter().map(|p| matches!(&p.ty.kind, TyKind::Integer(i) if i.unsigned && i.bits == Some(64))).collect();
        assert_eq!(unsigned, [false, true]);
    }

    #[test]
    fn a_bit_context_parameter_is_a_truth_value_or_bytes() {
        // MySQL 8.4 describes `bit1 = ?` as BIT (16) of length 64, a BIT(1) column's and a BIT(8)'s alike.
        let described = json!({ "columns": [{ "name": "id", "type": 3, "flags": 1 }], "params": [{ "type": 16 }, { "type": 253, "charset": 63 }, { "type": 8 }] });
        let (analysis, _) = analyzed("select id from users where bit1 = :b and raw = :r and big = :n", described, "STRICT_TRANS_TABLES");
        let types: Vec<String> = analysis.params.iter().map(|p| format!("{}={}", p.name, p.ty.short())).collect();
        assert_eq!(types, ["b=boolean | bit(boolean[])", "r=varbinary", "n=bigint"]);
    }

    #[test]
    fn a_vector_is_an_array_of_floats() {
        // MySQL 9.7.2 describes a VECTOR(3) column, a NULL one, and a `?` compared with one, as type 242.
        let described = json!({ "columns": [{ "name": "v", "type": 242, "flags": 4241, "charset": 63, "length": 12 }, { "name": "vn", "type": 242, "flags": 144, "charset": 63, "length": 8 }], "params": [{ "type": 242, "flags": 128, "charset": 63 }] });
        let (analysis, _) = analyzed("select v, vn from items where v = :v", described, "STRICT_TRANS_TABLES");
        let floats = Type::array(Slot::non_null(Type::single())).named("vector");
        let columns: Vec<_> = analysis.columns.iter().map(|c| (c.ty.clone(), c.nullable)).collect();
        assert_eq!(columns, [(floats.clone(), false), (floats.clone(), true)]);
        assert_eq!(analysis.params[0].ty, floats);
        // The parameter binds its floats' text, wrapped where the server reads it as a VECTOR; the
        // map back to the author's text keeps the placeholder's own place.
        assert_eq!(analysis.rewritten.sql, "select v, vn from items where v = to_vector(?)");
        assert_eq!(analysis.rewritten.spans, [(34, 36, 34, 46)]);
        let described = json!({ "columns": [], "params": [{ "type": 242 }, { "type": 242 }, { "type": 3 }, { "type": 3 }] });
        let (analysis, _) = analyzed("update items set v = :v, vn = :w where id = :id and n = :n", described, "STRICT_TRANS_TABLES");
        assert_eq!(analysis.rewritten.sql, "update items set v = to_vector(?), vn = to_vector(?) where id = ? and n = ?");
        assert_eq!(analysis.rewritten.to_original(analysis.rewritten.sql.find("id = ?").unwrap() + 5), "update items set v = :v, vn = :w where id = :id and n = :n".find(":id").unwrap());
    }

    #[test]
    fn placeholders_are_read_as_the_session_reads_strings() {
        let by_id = json!({ "columns": [{ "name": "id", "type": 3, "flags": 1 }], "params": [{ "type": 3 }] });
        let default = "ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION";
        let read = |sql: &str, mode: &str| {
            let (analysis, asked) = analyzed(sql, by_id.clone(), mode);
            (analysis.params.iter().map(|p| p.name.clone()).collect::<Vec<_>>(), analysis.diagnostics.iter().map(|d| (d.code, d.message.clone())).collect::<Vec<_>>(), asked)
        };
        // An escaped quote leaves the placeholder after it in the string; `'\\'` ends where it seems to.
        assert_eq!(read(r"select id from users where name = 'it\'s :not' and id = :id", default), (vec!["id".to_string()], vec![], true));
        assert_eq!(read(r"select id from users where name = '\\' and id = :id", default), (vec!["id".to_string()], vec![], true));
        // Without escapes `'C:\'` ends at its second quote; with them it runs on to the end.
        assert_eq!(read(r"select id from users where name = 'C:\' and id = :id", "STRICT_TRANS_TABLES,NO_BACKSLASH_ESCAPES"), (vec!["id".to_string()], vec![], true));
        assert_eq!(read(r"select id from users where name = 'C:\' and id = :id", default), (vec![], vec![(1, "unterminated string literal".to_string())], true));
        // Text every mode reads alike asks for no mode: a `#` comment, `--` before a non-space.
        assert_eq!(read("select id from users where id = :id # and :no", default), (vec!["id".to_string()], vec![], false));
        assert_eq!(read("select id from users where id = 1 --:id", default), (vec!["id".to_string()], vec![], false));
        // A mode the server does not say leaves the placeholders unread.
        let mut answers: HashMap<String, crate::api::Answer> = HashMap::new();
        let sql = r"select id from users where name = 'C:\' and id = :id";
        let host = Host::new(&answers);
        assert!(analyze_text(sql, &host).is_none());
        for need in host.needs() {
            if let crate::api::Need::Query { id, .. } = need {
                answers.insert(id, serde_json::from_value(json!({ "rows": [] })).unwrap());
            }
        }
        let analysis = analyze_text(sql, &Host::new(&answers)).expect("the mode was answered");
        assert_eq!(analysis.diagnostics.iter().map(|d| d.code).collect::<Vec<_>>(), vec![1]);
    }

    #[test]
    fn a_subquery_ordered_by_its_own_columns_reads_nothing_of_the_row_it_stands_in() {
        let columns = crate::mysql_shape::Columns::from([("posts".to_string(), HashSet::from(["id".to_string(), "title".to_string()]))]);
        let own = |sql: &str| {
            let Some(Statement::Query(q)) = parse_default(sql).unwrap().pop() else { panic!("{sql}") };
            uncorrelated(&q, &columns)
        };
        for sql in ["select p.title from posts p order by p.id desc limit 1", "select title from posts order by id", "select p.title as t from posts p order by t", "select title from posts order by 1"] {
            assert!(own(sql), "{sql}");
        }
        for sql in ["select p.title from posts p order by u.id", "select title from posts order by name", "select title from posts order by max(id)"] {
            assert!(!own(sql), "{sql}");
        }
    }

    #[test]
    fn a_column_an_execution_may_type_otherwise_is_typed_as_either() {
        // A BIGINT expression of twelve digits, and an INT column of the table `users`.
        let column = |ty: u32| json!({ "name": "c", "type": ty, "flags": 0, "length": 12, "org_table": if ty == 3 { "users" } else { "" } });
        let types = |sql: &str, columns: &[u32], params: &[u32]| {
            let described = json!({ "columns": columns.iter().map(|&c| column(c)).collect::<Vec<_>>(), "params": params.iter().map(|&p| json!({ "type": p })).collect::<Vec<_>>() });
            analyzed(sql, described, "").0.columns.iter().map(|c| c.ty.short()).collect::<Vec<_>>().join(" ")
        };
        // A number for a `?` the server typed as an integer may be no integer: a DOUBLE where it
        // is bound, a DECIMAL where it is written into the text.
        assert_eq!(types("select :n + 1 as c, id, name from users where id = :id", &[8, 3, 253], &[8, 8]), "bigint | double | decimal int varchar");
        assert_eq!(types("select id,\n  coalesce(:n, id) as c from users", &[3, 8], &[8]), "int bigint | double | decimal");
        assert_eq!(types("select u.*, :n * 2 as c from users u", &[3, 253, 8], &[8]), "int varchar bigint | double | decimal");
        assert_eq!(types("select :n * 2 as c, u.* from users u", &[8, 3, 253], &[8]), "bigint | double | decimal int varchar");
        // `-5` is a BIGINT where the prepare typed `-?` a DOUBLE.
        assert_eq!(types("select -:x as c, abs(:y) as d", &[5, 5], &[5, 5]), "bigint | double | decimal bigint | double | decimal");
        // A string for a DECIMAL makes the product a DOUBLE where it is written into the text,
        // and is the value itself where nothing computes with it.
        assert_eq!(types("select id * :rate as c, coalesce(:fallback, price) as d, +:plus as e, round(:rounded) as f from users", &[246, 246, 246, 246], &[246, 246, 246, 246]), "bigint | double | decimal bigint | double | decimal | string bigint | double | decimal | string bigint | double | decimal");
        assert_eq!(types("select length(:s) as c, year(:d) as d, app.pick(:t) as e", &[8, 8, 8], &[253, 10, 253]), "bigint bigint bigint");
        // A comparison and a cast are their own types whatever the value is, and so is a column
        // beside the placeholder: a comparison is a truth value.
        assert_eq!(types("select id = :n as c, cast(:m as signed) as d, id from users", &[8, 8, 3], &[8, 8]), "boolean bigint int");
        // A column of a derived table or a WITH query carries what reached it.
        assert_eq!(types("select d.c from (select :n + 1 as c from users) d", &[8], &[8]), "bigint | double | decimal");
        assert_eq!(types("with d as (select :n + 1 as c) select sum(c) as c from d", &[246], &[8]), "bigint | double | decimal");
        assert_eq!(types("select (select max(:n + p.id) from posts p) as c from users", &[8], &[8]), "bigint | double | decimal");
        assert_eq!(types("select id from users where id = :n union all select :m + 1", &[8], &[8, 8]), "bigint | double | decimal");
        // A `Date` bound for a DATE makes the sum a DATETIME, and a string written into the text a string.
        assert_eq!(types("select :day + interval 1 day as c, addtime(:t, '1') as d", &[10, 11], &[10, 11]), "string | date | datetime | time unknown");
        assert_eq!(types("select created + interval :n day as c from users", &[10], &[8]), "date");
        assert_eq!(types("select adddate(created, :n) as c, addtime(:t, '1') as d from users", &[10, 11], &[8, 11]), "string | date | datetime | time unknown");
        // A bit operation is a number or a string of bytes by what it is given, and a test is a truth
        // value whatever that is.
        assert_eq!(types("select ~:a as c, :b | 1 as d, bit_count(:c) as e, id | 1 as f from users", &[253, 8, 8, 8], &[253, 8, 253]), "unknown unknown unknown bigint");
        assert_eq!(types("select :a member of ('[1]') as c, substring(name, 1, :n) as d, ceil(:x) as e from users", &[8, 253, 8], &[8, 8, 5]), "boolean varchar bigint | double | decimal");
        // A user variable holds a value of any type.
        assert_eq!(types("select @n := coalesce(@n, 0) + 1 as c, id, @@max_join_size as d, @`q` as e from users", &[8, 3, 8, 251], &[]), "unknown int bigint unknown");
        assert_eq!(types("select d.c, 'a@b' as e from (select @n as c) d", &[8, 253], &[]), "unknown varchar('a@b')");
        // A string bound beside a JSON value makes the result a string of bytes.
        assert_eq!(types("select coalesce(doc, :fallback) as c, json_extract(doc, :path) as d from users", &[245, 245], &[245, 253]), "unknown json");
    }

    #[test]
    fn a_json_parameter_the_server_takes_as_a_value_is_an_error_that_asks_for_the_cast() {
        let at = |sql: &str, written: &str| (sql.find(written).unwrap(), written.len());
        let refused = |sql: &str, params: &[u32]| {
            // A query's one column, an INT, and a write's none.
            let columns = if sql.starts_with("select") { json!([{ "name": "c", "type": 3, "flags": 0 }]) } else { json!([]) };
            let described = json!({ "columns": columns, "params": params.iter().map(|ty| json!({ "type": ty })).collect::<Vec<_>>() });
            analyzed(sql, described, "").0.diagnostics.iter().filter(|d| d.code == crate::structured::CODE).map(|d| (d.start, d.length, d.message.clone())).collect::<Vec<_>>()
        };
        // A value argument, the left of MEMBER OF and a comparison with a document: the text bound would be a string there.
        for (sql, written, params) in [
            ("update users set doc = json_set(doc, '$.name', :name) where id = :id", ":name", &[245, 8][..]),
            ("select id from users where :tag member of (doc->'$.tags')", ":tag", &[245]),
            ("select id from users where doc->'$.n' = :v", ":v", &[245]),
            ("select coalesce(doc, :fallback) as c from users", ":fallback", &[245]),
        ] {
            let found = refused(sql, params);
            assert_eq!(found.iter().map(|(start, length, _)| (*start, *length)).collect::<Vec<_>>(), [at(sql, written)], "{sql}");
            assert_eq!(found[0].2, format!("MySQL takes the parameter {written} as a value here, not as a JSON document, so the JSON text bound for it would be stored or compared as a string: cast it, as in {written}::json."));
        }
        assert!(refused("select id from users where doc->'$.n' = ?", &[245])[0].2.ends_with("cast it, as in cast(? as json)."));
        // Written whole to a column, cast, or given as the document a JSON function reads, the server reads the text as the document it is. A parameter of another type is none of this.
        for (sql, params) in [
            ("select json_extract(:doc, '$.a') as a from users", &[245][..]),
            ("select json_length( :doc ) as n from users where json_overlaps(doc, :other)", &[245, 245]),
            ("update users set doc = json_merge_patch(doc, :patch) where id = :id", &[245, 8]),
            ("update users set doc = json_set(:base, '$.name', 'Ada') where id = :id", &[245, 8]),
            ("select id from users where name member of (:names)", &[245]),
            ("select id from users where name MEMBER OF(:names) and json_contains(:target, '1')", &[245, 245]),
            ("select JSON_KEYS(:doc, '$.a') as k from users where name <> 'json_set(doc, x, '", &[245]),
            ("update users set doc = :doc where id = :id", &[245, 8][..]),
            ("insert into users (id, doc) values (:id, :doc)", &[8, 245]),
            ("insert into users (id, doc) values (:id, :doc) on duplicate key update doc = :again", &[8, 245, 245]),
            ("update users set doc = json_set(doc, '$.name', cast(:name as json)) where id = :id", &[245, 8]),
            ("update users set doc = json_set(doc, '$.name', CAST( (:name) AS JSON )) where id = :id", &[245, 8]),
            ("select id from users where convert(:tag, json) member of (doc->'$.tags')", &[245]),
            ("select json_extract(doc, :path) as d from users", &[253]),
            // MySQL reads a blank or a comment before a JSON function's parenthesis as none, and a
            // parameter in parentheses of its own as the parameter.
            ("select json_extract (:doc, '$.a') as a from users", &[245]),
            ("select json_extract /* c */ ( /* doc */ :doc, '$.a') as a from users", &[245]),
            ("select json_extract(((:doc)), '$.a') as a from users", &[245]),
            ("select id from users where name member /* c */ of (:names)", &[245]),
            ("update users set doc = json_set(doc, '$.name', cast(/* json */ :name as json)) where id = :id", &[245, 8]),
        ] {
            assert!(refused(sql, params).is_empty(), "{sql}");
        }
        // A value argument beside a document one, a call the placeholder is only part of and a function of a schema's are no document.
        for (sql, written) in [
            ("update users set doc = json_array_append(:base, '$.tags', :tag) where id = 1", ":tag"),
            ("select json_extract(coalesce(:doc, doc), '$.a') as a from users", ":doc"),
            ("select app.json_extract(:doc, '$.a') as a from users", ":doc"),
            ("select json_set(doc, '$.a', 1, '$.b', :v) as a from users", ":v"),
            ("select id from users where :names member of (doc)", ":names"),
        ] {
            let params: Vec<u32> = sql.matches(':').map(|_| 245).collect();
            let found = refused(sql, &params);
            assert_eq!(found.iter().map(|(start, length, _)| (*start, *length)).collect::<Vec<_>>(), [at(sql, written)], "{sql}");
        }
        // The cast is the placeholder's own, whole.
        let opaque = |sql: &str| lex::lex(sql, Dialect::Mysql).unwrap().opaque;
        let cast = |sql: &str| cast_to_json(sql, &opaque(sql), sql.find('?').unwrap(), sql.find('?').unwrap() + 1);
        assert!(cast("select CAST(? AS JSON)") && cast("select cast( ( ? ) as json )") && cast("select convert(?, JSON)"));
        assert!(cast("select cast(/* doc */ ? as json)") && cast("select cast(? /* x */ as -- y\n json)") && cast("select convert( ? , /* to */ JSON)"));
        // A cast parameter's span is the whole of what its `::json` compiled to.
        let whole = |sql: &str, written: &str| cast_to_json(sql, &opaque(sql), sql.find(written).unwrap(), sql.find(written).unwrap() + written.len());
        assert!(whole("select json_set(doc, '$.a', CAST(? AS JSON))", "CAST(? AS JSON)") && whole("select json_set(doc, '$.a', JSON_COMPACT(?))", "JSON_COMPACT(?)"));
        assert!(!whole("select json_set(doc, '$.a', CAST(? AS CHAR))", "CAST(? AS CHAR)"));
        assert!(!cast("select cast(? as char)") && !cast("select cast(x as json), ?") && !cast("select json_set(doc, '$.a', ?) as json") && !cast("select broadcast(? as json)") && !cast("select convert(? using utf8mb4)") && !cast("select cast(? as jsonb)"));
    }

    #[test]
    fn a_truth_value_is_a_boolean_by_the_statement_and_a_flag_column_by_the_prepare() {
        // Each column as the prepare on 8.4.11 and 9.7.2 reports it (wiki/driver-decoding.md).
        let column = |ty: u32, length: u32, table: &str, name: &str| json!({ "name": "c", "type": ty, "flags": 0, "length": length, "org_table": table, "org_name": name });
        let types = |sql: &str, columns: Vec<Value>| {
            let described = json!({ "columns": columns, "params": [] });
            analyzed(sql, described, "").0.columns.iter().map(|c| c.ty.short()).collect::<Vec<_>>().join(" ")
        };
        let truth = || column(8, 1, "", "");
        // Comparisons, tests and logical operators, and what passes one through.
        let sql = "select a = b as c, a is null as c, exists (select 1) as c, a in (1, 2) as c, not a as c, a and b as c, a <=> b as c, a between 1 and 2 as c, 'x' like 'y' as c, true as c, (a = b) as c, if(a, a = b, null) as c, coalesce(a = b, false) as c, case when a then a < b end as c, nullif(a = b, 1) as c, (select a = b from users limit 1) as c, json_contains(tags, '1') as c, a > all (select 1) as c from users";
        // `true` is a truth value too, and a constant, the one value it holds.
        let mut truths = ["boolean"; 18];
        truths[9] = "boolean(true)";
        assert_eq!(types(sql, (0..18).map(|_| truth()).collect()), truths.join(" "));
        // A literal number is no truth value, whatever its width, nor is what computes with one.
        let sql = "select 1 as c, 5 as c, case when a then 1 else 0 end as c, if(a, 1, a = b) as c, (a = b) + 0 as c, max(a = b) as c from users";
        assert_eq!(types(sql, vec![column(8, 2, "", ""), column(8, 2, "", ""), column(8, 2, "", ""), column(8, 2, "", ""), column(8, 3, "", ""), column(8, 1, "", "")]), "bigint(1) bigint(5) bigint(1 | 0) bigint | int bigint | int bigint | int");
        // Every arm of a union, a NULL among them; a wildcard leaves every position unknown.
        assert_eq!(types("select a = b as c from users union select null", vec![truth()]), "boolean");
        assert_eq!(types("select a = b as c from users union select 5", vec![column(8, 2, "", "")]), "bigint | int");
        assert_eq!(types("select users.*, a = b as c from users", vec![column(3, 11, "users", "id"), truth()]), "int boolean");
        assert_eq!(types("select a = b as c, users.*, a < b as d from users", vec![truth(), column(3, 11, "users", "id"), column(8, 1, "", "e"), truth()]), "boolean int bigint | int boolean");
        assert_eq!(types("select users.* from users union select a = b from users", vec![column(8, 1, "", "")]), "bigint | int");
        // A table's TINYINT(1) or BIT(1), through a derived table too, keeps its type, an integer
        // or a bit string, which a client reads as a truth value by its name; an expression or a
        // view's column one digit or one bit wide is a TINYINT, or bits of no known number.
        let flags = vec![column(1, 1, "users", "active"), column(16, 1, "users", "b1"), column(1, 4, "users", "small"), column(16, 8, "users", "b8"), column(1, 1, "users", "x"), column(1, 4, "", ""), column(1, 1, "", "")];
        assert_eq!(types("select active, b1, small, b8, d.x, max(active) as m, coalesce(active, active) as k from users, (select active as x from users) d", flags), "tinyint(1) bit(boolean[1]) tinyint bit(boolean[8]) tinyint(1) tinyint tinyint");
        let mut answers: HashMap<String, crate::api::Answer> = HashMap::new();
        let sql = "select active from recent";
        let described = json!({ "columns": [column(1, 1, "recent", "active")], "params": [] });
        for _ in 0..8 {
            let host = Host::new(&answers);
            if let Some(analysis) = analyze_text(sql, &host) {
                assert_eq!(analysis.columns[0].ty.short(), "tinyint", "a view's column");
                return;
            }
            for need in host.needs() {
                let (id, answer) = match need {
                    crate::api::Need::Describe { id, .. } => (id, json!({ "mysql": described })),
                    crate::api::Need::Query { id, sql, .. } if sql == VIEWS_QUERY => (id, json!({ "rows": [["app", "recent", "app", 0]] })),
                    crate::api::Need::Query { id, .. } => (id, json!({ "rows": [] })),
                };
                answers.insert(id, serde_json::from_value(answer).unwrap());
            }
        }
        panic!("the analysis never settled")
    }

    #[test]
    fn a_tables_column_is_no_views_for_a_view_of_its_name_in_another_schema() {
        // The session's database is `app`, whose `metrics` is a table; `sys` has a view `metrics` on
        // every server, and `other` a view `scores`. Each column as the prepare on 8.4.11 reports it.
        let column = |name: &str, ty: u32, length: u32, schema: &str, table: &str| json!({ "name": name, "type": ty, "flags": 1, "length": length, "schema": schema, "org_table": table, "org_name": name });
        let types = |sql: &str, columns: Vec<Value>, views: Value| {
            let mut answers: HashMap<String, crate::api::Answer> = HashMap::new();
            for _ in 0..8 {
                let host = Host::new(&answers);
                if let Some(analysis) = analyze_text(sql, &host) {
                    return analysis.columns.iter().map(|c| c.ty.short()).collect::<Vec<_>>().join(", ");
                }
                for need in host.needs() {
                    let (id, answer) = match need {
                        crate::api::Need::Describe { id, .. } => (id, json!({ "mysql": { "columns": columns.clone(), "params": [] } })),
                        crate::api::Need::Query { id, sql, .. } if sql == VIEWS_QUERY => (id, json!({ "rows": views.clone() })),
                        crate::api::Need::Query { id, .. } => (id, json!({ "rows": [] })),
                    };
                    answers.insert(id, serde_json::from_value(answer).unwrap());
                }
            }
            panic!("the analysis never settled")
        };
        let others = json!([["sys", "metrics", "app", 0], ["sys", "session", "app", 0], ["other", "scores", "app", 0], ["other", "客户", "app", 0]]);
        let own = |table: &str| vec![column("id", 3, 11, "app", table), column("ok", 1, 1, "app", table)];
        assert_eq!(types("select id, ok from metrics", own("metrics"), others.clone()), "int, tinyint(1)");
        assert_eq!(types("select id, ok from metrics", own("metrics"), json!([["app", "metrics", "app", 0]])), "int | bigint, tinyint", "the session's own view");
        assert_eq!(types("select id from scores where rate = '1' + 0", vec![column("id", 3, 11, "app", "scores")], others.clone()), "int");
        // A table whose name differs from a view's elsewhere in case alone, or only past ASCII.
        assert_eq!(types("select id, ok from `Session`", own("Session"), others.clone()), "int, tinyint(1)");
        assert_eq!(types("select id, ok from 订单", own("订单"), others.clone()), "int, tinyint(1)");
        // A table read by its schema, beside a view of its name elsewhere, its schema's or the session's.
        assert_eq!(types("select id, ok from warehouse.metrics", vec![column("id", 3, 11, "warehouse", "metrics"), column("ok", 1, 1, "warehouse", "metrics")], others.clone()), "int, tinyint(1)");
        assert_eq!(types("select s.id from app.scores s join other.scores v on v.id = s.id", vec![column("id", 3, 11, "app", "scores")], others.clone()), "int");
        // Read by its schema, the other database's view is one.
        assert_eq!(types("select id, ok from sys.metrics", vec![column("id", 3, 11, "sys", "metrics"), column("ok", 1, 1, "sys", "metrics")], others), "int | bigint, tinyint");
        // Through a derived table, a view `app.report` that reads `other.summary` names `other`'s
        // view beside its own schema; the statement reads no table `summary`, whatever `app` holds.
        let chained = json!([["other", "summary", "app", 0], ["app", "report", "app", 0]]);
        assert_eq!(types("select d.id, d.ok from (select id, ok from report) d", own("summary"), chained), "int | bigint, tinyint");
        // A server that compares names by case keeps a table apart from a view whose name differs in case alone.
        assert_eq!(types("select id from scores, Scores", vec![column("id", 3, 11, "app", "scores")], json!([["app", "Scores", "app", 0]])), "int");
        assert_eq!(types("select id from Scores", vec![column("id", 3, 11, "app", "Scores")], json!([["app", "Scores", "app", 0]])), "int | bigint");
    }

    #[test]
    fn a_tables_column_takes_its_definition_and_an_expression_or_a_views_column_does_not() {
        let in_set = |table: Document, column: &str, charset: &str| table.column(column, json!({ "charset": charset }));
        let users = table("users", &[("name", "varchar(20)"), ("body", "text"), ("legacy", "text"), ("price", "decimal(10,2)"), ("big", "bigint")]);
        let tables = [in_set(in_set(users, "body", "utf8mb4"), "legacy", "latin1"), table("recent", &[("name", "varchar(20)"), ("price", "decimal(10,2)")]).view("", &[])];
        // Each column as MySQL 8.4.11's prepare reports it, sent as utf8mb4 (collation 255).
        let column = |name: &str, ty: u32, charset: u32, length: u32, decimals: u32, table: &str, org: &str| json!({ "name": name, "type": ty, "flags": 0, "charset": charset, "length": length, "decimals": decimals, "schema": if table.is_empty() { "" } else { "app" }, "org_table": table, "org_name": org });
        let types = |sql: &str, columns: Vec<Value>| {
            let mut answers: HashMap<String, crate::api::Answer> = HashMap::new();
            for _ in 0..8 {
                let host = Host::new(&answers);
                if let Some(analysis) = analyze_text(sql, &host) {
                    return analysis.columns.iter().map(|c| c.ty.short()).collect::<Vec<_>>().join(" ");
                }
                for need in host.needs() {
                    let (id, answer) = match need {
                        crate::api::Need::Describe { id, .. } => (id, json!({ "mysql": { "columns": columns.clone(), "params": [] } })),
                        crate::api::Need::Query { id, sql, .. } if sql == VIEWS_QUERY => (id, json!({ "rows": [["app", "recent", "app", 0]] })),
                        crate::api::Need::Query { id, sql, params, .. } if sql == TABLE_QUERY => (id, json!({ "rows": fixture::answer(&tables, &params, false) })),
                        crate::api::Need::Query { id, .. } => (id, json!({ "rows": [] })),
                    };
                    answers.insert(id, serde_json::from_value(answer).unwrap());
                }
            }
            panic!("the analysis never settled")
        };
        let name = column("name", 253, 255, 80, 0, "users", "name");
        let body = column("body", 252, 255, 262_140, 0, "users", "body");
        let legacy = column("legacy", 252, 255, 262_140, 0, "users", "legacy");
        let price = column("price", 246, 63, 12, 2, "users", "price");
        // A TEXT the catalog says stores UTF-8 counts its bytes, and one in latin1 its code points,
        // each a character of latin1's set, windows-1252.
        assert_eq!(types("select name, body, legacy, price from users", vec![name.clone(), body.clone(), legacy, price]), "varchar(≤20) text(≤65535 bytes, UTF-8) text(≤65535, windows-1252) decimal(10,2)");
        // Through a derived table the prepare names the table, and a column's origin there may be
        // its derived name, so a TEXT counts code points.
        assert_eq!(types("select name, body from (select name, body from users) d", vec![name, body]), "varchar(≤20) text(≤65535)");
        // An expression names no table, and a view's column may be an expression.
        assert_eq!(types("select concat(name, '!') as c, price * 2 as p from users", vec![column("c", 253, 255, 84, 31, "", ""), column("p", 246, 63, 13, 2, "", "")]), "varchar decimal");
        assert_eq!(types("select name, price from recent", vec![column("name", 253, 255, 80, 0, "recent", "name"), column("price", 246, 63, 12, 2, "recent", "price")]), "varchar decimal");
        // A column of `information_schema`'s own views, which no list of views holds: an expression
        // names no schema though it names its view, and the rest name `information_schema`.
        let in_schema = |mut c: Value, schema: &str| {
            c["schema"] = json!(schema);
            c
        };
        let comment = in_schema(column("TABLE_COMMENT", 253, 255, 8192, 31, "TABLES", "TABLE_COMMENT"), "");
        let kind = in_schema(column("COLUMN_TYPE", 252, 255, 67_108_860, 0, "COLUMNS", "COLUMN_TYPE"), "information_schema");
        assert_eq!(types("select TABLE_COMMENT, COLUMN_TYPE from information_schema.columns", vec![comment, kind]), "varchar text");
        // A TEMPORARY table hides the catalog's of its name, whose column may be of another kind.
        assert_eq!(types("select big from users", vec![column("big", 255, 63, 4_294_967_295, 0, "users", "big")]), "geometry");
        // A host that sends no schema says nothing of where a column's values come from.
        let mut bare = column("name", 253, 255, 80, 0, "users", "name");
        bare.as_object_mut().unwrap().remove("schema");
        assert_eq!(types("select name from users", vec![bare]), "varchar");
    }

    #[test]
    fn text_a_document_holds_is_marked_by_the_character_set_the_prepare_names() {
        // The engine's session sets no character_set_results, so a prepare names each value's own
        // set: a column's, a view's or an expression's alike.
        let doc = |collation: u32| {
            let json = json!({ "name": "doc", "type": 245, "flags": 0, "charset": 63, "length": 4_294_967_295u32, "decimals": 0, "schema": "", "org_table": "", "org_name": "" });
            let rows = fixture::answer(&[table("t", &[("u", "varchar(4)")]).column("u", json!({ "charset": "utf8mb4" }))], &[json!("t")], false);
            let u = json!({ "name": "u", "type": 253, "flags": 0, "charset": collation, "length": 16, "decimals": 0, "schema": "app", "org_table": "t", "org_name": "u" });
            let mut answers: HashMap<String, crate::api::Answer> = HashMap::new();
            for _ in 0..8 {
                let host = Host::new(&answers);
                if let Some(analysis) = analyze_text("select json_object('k', u) as doc from t", &host) {
                    return analysis.columns[0].ty.short();
                }
                for need in host.needs() {
                    let (id, answer) = match need {
                        crate::api::Need::Describe { id, sql } if sql.to_ascii_lowercase().contains("json_object") => (id, json!({ "mysql": { "columns": [json.clone()], "params": [] } })),
                        crate::api::Need::Describe { id, .. } => (id, json!({ "mysql": { "columns": [u.clone()], "params": [] } })),
                        crate::api::Need::Query { id, sql, .. } if sql == TABLE_QUERY => (id, json!({ "rows": rows.clone() })),
                        crate::api::Need::Query { id, .. } => (id, json!({ "rows": [] })),
                    };
                    answers.insert(id, serde_json::from_value(answer).unwrap());
                }
            }
            panic!("the analysis never settled")
        };
        assert_eq!(doc(255), "json { k: varchar(≤4)? }");
        // utf32, utf16, utf16le and ucs2: written as their bytes, which core's table refuses.
        assert_eq!(doc(60), "json { k: varchar(≤4, UTF-32)? }");
        for collation in [54, 56, 35, 101] {
            assert!(doc(collation).contains("UTF-16"), "{collation}");
        }
    }

    #[test]
    fn an_integer_the_statement_computes_is_as_wide_as_the_plan_makes_it() {
        let types = |columns: Value, views: &[&str]| {
            let lexed = lex::lex("select 1", Dialect::Mysql).unwrap();
            let raw: MysqlDescribe = serde_json::from_value(json!({ "columns": columns, "params": [] })).unwrap();
            let views = Views::from_rows(&views.iter().map(|v| vec![json!("app"), json!(v), json!("app"), json!(2)]).collect::<Vec<_>>(), Vec::new());
            let settled = settle("select 1", &lexed, &lex::rewrite("select 1", &lexed, Target::Question), None, &raw, Some(&views));
            settled.iter().map(|ty| ty.as_ref().map_or("None".to_string(), Type::short)).collect::<Vec<_>>().join(" ")
        };
        let column = |ty: u32, length: u32, table: &str| json!({ "name": "c", "type": ty, "flags": 0, "length": length, "org_table": table });
        // A table's own column keeps its type; a view's may be an expression.
        assert_eq!(types(json!([column(3, 11, "users"), column(8, 20, "users"), column(1, 4, "users")]), &[]), "None None None");
        assert_eq!(types(json!([column(3, 11, "Recent"), column(8, 2, "recent")]), &["recent"]), "int | bigint bigint | int");
        // An expression: under ten digits an INT, from ten on a BIGINT.
        assert_eq!(types(json!([column(8, 1, ""), column(8, 9, ""), column(8, 10, ""), column(8, 21, "")]), &[]), "bigint | int bigint | int None None");
        assert_eq!(types(json!([column(3, 11, ""), column(3, 9, ""), column(1, 4, ""), column(13, 4, ""), column(9, 10, "")]), &[]), "int | bigint None None None mediumint | bigint");
        // A host that sends neither the length nor the table.
        assert_eq!(types(json!([{ "name": "c", "type": 3, "flags": 0 }, { "name": "c", "type": 8, "flags": 0 }, { "name": "c", "type": 253, "flags": 0 }]), &[]), "int | bigint bigint | int None");
        // Without the views, every name may be one.
        let raw: MysqlDescribe = serde_json::from_value(json!({ "columns": [column(3, 11, "users")], "params": [] })).unwrap();
        let lexed = lex::lex("select 1", Dialect::Mysql).unwrap();
        assert_eq!(settle("select 1", &lexed, &lex::rewrite("select 1", &lexed, Target::Question), None, &raw, None).iter().map(|t| t.as_ref().map(Type::short)).collect::<Vec<_>>(), vec![Some("int | bigint".to_string())]);
    }

    #[test]
    fn a_rollup_in_parentheses_widens_a_tables_own_integer() {
        let types = |sql: &str| {
            let lexed = lex::lex(sql, Dialect::Mysql).unwrap();
            let column = |ty: u32, length: u32| json!({ "name": "c", "type": ty, "flags": 0, "length": length, "org_table": "users" });
            let raw: MysqlDescribe = serde_json::from_value(json!({ "columns": [column(3, 11), column(8, 20), column(253, 80)], "params": [] })).unwrap();
            let settled = settle(sql, &lexed, &lex::rewrite(sql, &lexed, Target::Question), None, &raw, Some(&Views::default()));
            settled.iter().map(|ty| ty.as_ref().map_or("None".to_string(), Type::short)).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(types("select u.id, (select json_object('k', u.id, 'c', count(*)) from posts p where p.user_id = u.id group by p.title with rollup limit 1) from users u group by u.id"), "int | bigint None None");
        assert_eq!(types("select u.id from users u join (select user_id from posts group by user_id WITH\nROLLUP) s on s.user_id = u.id"), "int | bigint None None");
        // The query's own ROLLUP, and the word in a string, a quoted name or a comment.
        assert_eq!(types("select id, count(*) from users group by id with rollup"), "None None None");
        assert_eq!(types("select id, (select 'with rollup'), (select `rollup` from t), (select 1 /* rollup */) from users"), "None None None");
        assert_eq!(types("select id, (select rollups from t) from users"), "None None None");
        // A placeholder that may reach every column widens no table's column beyond the width.
        let sql = "select u.id, u.big, u.name from users u join (select user_id, count(*) + ? as n from posts group by user_id with rollup) s on s.user_id = u.id";
        let lexed = lex::lex(sql, Dialect::Mysql).unwrap();
        let column = |ty: u32, length: u32| json!({ "name": "c", "type": ty, "flags": 0, "length": length, "org_table": "users" });
        let raw: MysqlDescribe = serde_json::from_value(json!({ "columns": [column(3, 11), column(8, 20), column(253, 80)], "params": [{ "type": 5 }] })).unwrap();
        let settled = settle(sql, &lexed, &lex::rewrite(sql, &lexed, Target::Question), None, &raw, Some(&Views::default()));
        assert_eq!(settled.iter().map(|ty| ty.as_ref().map_or("None".to_string(), Type::short)).collect::<Vec<_>>().join(" "), "int | bigint None None");
    }

    /// Analyzes with a host that describes each statement as `describe` says, answers the mode
    /// query with the default mode and any other query with no rows.
    fn analyzed_by(sql: &str, describe: &dyn Fn(&str) -> Value) -> Analysis {
        let mut answers: HashMap<String, crate::api::Answer> = HashMap::new();
        for _ in 0..16 {
            let host = Host::new(&answers);
            if let Some(analysis) = analyze_text(sql, &host) {
                return analysis;
            }
            for need in host.needs() {
                let (id, answer) = match need {
                    crate::api::Need::Describe { id, sql } => (id, json!({ "mysql": describe(&sql) })),
                    crate::api::Need::Query { id, sql, .. } if sql == SQL_MODE_QUERY => (id, json!({ "rows": [["ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION"]] })),
                    crate::api::Need::Query { id, .. } => (id, json!({ "rows": [] })),
                };
                answers.insert(id, serde_json::from_value(answer).unwrap());
            }
        }
        panic!("the analysis never settled")
    }

    #[test]
    fn a_parameter_alone_as_a_nested_sort_key_is_refused_before_the_prepare() {
        // MySQL's prepare counts it and may send no definition for it, which leaves a client that
        // reads the reply by the count waiting without end, so nothing is prepared.
        for sql in [
            "select group_concat(title order by :p) as t from posts",
            "select group_concat(title order by ((:p))) as t from posts",
            "select group_concat(title order by +:p) as t from posts",
            "select group_concat(title order by {d :p}) as t from posts",
            "select trim(group_concat(title order by :p)) as t from posts",
            "select group_concat(distinct title order by title, :p desc separator ';') as t from posts",
            "select (select group_concat(title order by :p) from posts) as t",
            "select group_concat (title order by :p) as t from posts",
            "select title from (select title from posts order by :p) d",
            "with c as (select title from posts order by :p) select title from c",
        ] {
            let a = analyzed_by(sql, &|_| panic!("{sql} was prepared"));
            assert_eq!(a.diagnostics.iter().map(|d| (d.code, &sql[d.start..d.start + d.length])).collect::<Vec<_>>(), [(6, ":p")], "{sql}");
            assert!(a.diagnostics[0].message.starts_with("MySQL's prepare may send no definition for a parameter alone in the ORDER BY of an aggregate or a subquery, so the statement is not typed: order by :p sorts every row by the same value"), "{}", a.diagnostics[0].message);
        }
        // A key that only holds a parameter, a cast one, and the statement's own, a window's or a
        // set operation's ORDER BY are prepared, whose description holds the parameter.
        for sql in [
            "select group_concat(title order by :p + 0) as t from posts",
            "select group_concat(title order by -:p) as t from posts",
            "select group_concat(title order by id + :p) as t from posts",
            "select group_concat(title order by cast(:p as char)) as t from posts",
            "select group_concat(:p) as t from posts",
            "select title as t from posts order by :p",
            "select title as t from posts order by +:p",
            "select row_number() over (order by :p) as t from posts",
            "select title as t from posts union select title from posts order by :p",
            "select title as t from (select title from posts) d order by :p",
            "select (select row_number() over (order by :p) from posts limit 1) as t",
            "select group_concat(title order by '?') as t from posts where id = :p",
            "select group_concat(title order by /* ? */ id) as t from posts where id = :p",
        ] {
            let prepared = std::cell::Cell::new(false);
            analyzed_by(sql, &|_| {
                prepared.set(true);
                json!({ "columns": [{ "name": "t", "type": 253, "flags": 0 }], "params": [{ "type": 253 }] })
            });
            assert!(prepared.get(), "{sql}");
        }
        // A unary plus is no part of the key, which MySQL's grammar drops: the statement's own is the
        // error a bare parameter as a sort key is, its rest typed.
        let plus = analyzed_by("select title as t from posts order by +:p", &|_| json!({ "columns": [{ "name": "t", "type": 253, "flags": 0 }], "params": [{ "type": 253 }] }));
        assert_eq!((plus.diagnostics.iter().map(|d| d.code).collect::<Vec<_>>(), plus.columns.len()), (vec![17], 1));
    }

    #[test]
    fn json_arrayagg_under_a_plain_group_by_is_never_null() {
        let describe = |sql: &str| {
            let column = if sql.starts_with("SELECT title") { json!({ "name": "title", "type": 253, "flags": 1 }) } else { json!({ "name": "titles", "type": 245, "flags": 0 }) };
            json!({ "columns": [column], "params": [] })
        };
        let nullable = |sql: &str| analyzed_by(sql, &describe).columns[0].nullable;
        assert!(!nullable("select json_arrayagg(title) as titles from posts group by user_id"));
        assert!(nullable("select json_arrayagg(title) as titles from posts"));
        assert!(nullable("select json_arrayagg(title) as titles from posts group by user_id with rollup"));
        assert!(nullable("select json_arrayagg(title) over (rows between 1 following and 1 following) as titles from posts group by title"));
        // Every group holds a row where the HAVING keeps only such groups, and over no FROM and
        // no WHERE; a HAVING a group with no row passes keeps none.
        for sql in [
            "select json_arrayagg(title) as titles from posts having count(*) > 0",
            "select json_arrayagg(title) as titles from posts having max(id) > 0 and sum(id) < 9",
            "select json_arrayagg(1) as titles",
        ] {
            assert!(!nullable(sql), "{sql}");
        }
        for sql in [
            "select json_arrayagg(title) as titles from posts having count(*) >= 0",
            "select json_arrayagg(title) as titles from posts having count(*) = 0 or max(id) > 0",
            "select json_arrayagg(title) as titles from posts group by user_id with rollup having count(*) > 0",
            "select json_arrayagg(1) as titles where false",
        ] {
            assert!(nullable(sql), "{sql}");
        }
    }

    #[test]
    fn an_aggregate_in_json_is_as_null_as_its_argument_where_every_group_holds_a_row() {
        // As 8.4 flags them: a column by its definition, an aggregate nullable.
        let asked = std::cell::RefCell::new(Vec::new());
        let describe = |sql: &str| {
            asked.borrow_mut().push(sql.to_string());
            let text = sql.to_lowercase();
            let list = text.trim_start_matches("select ").split(" from ").next().unwrap_or_default();
            let column = |name: &str, code: u8, not_null: bool| json!({ "name": name, "type": code, "flags": u8::from(not_null) });
            let columns: Vec<Value> = if list.starts_with("json_object") {
                std::iter::once(column("doc", 245, false)).chain(list.ends_with(" as top").then(|| column("top", 3, false))).collect()
            } else {
                list.split(", ").map(|item| column(item, 3, item == "qty")).collect()
            };
            json!({ "columns": columns, "params": [] })
        };
        let fields = |sql: &str| {
            asked.borrow_mut().clear();
            analyzed_by(sql, &describe).columns[0].ty.short()
        };
        for (sql, qty, amt) in [
            ("select json_object('q', sum(qty), 'a', max(amt)) as doc from sales group by store", true, false),
            ("select json_object('q', sum(qty), 'a', max(amt)) as doc from sales having count(amt) > 0", true, true),
            ("select json_object('q', sum(qty), 'a', max(amt)) as doc from sales", false, false),
            ("select json_object('q', sum(qty), 'a', max(amt)) as doc from sales group by store with rollup", false, false),
            ("select json_object('q', min(qty) + 1, 'a', group_concat(qty)) as doc from sales group by store", false, false),
        ] {
            let read = fields(sql);
            let nullable = |field: &str| read.split(", ").find(|f| f.contains(&format!("{field}: "))).is_some_and(|f| f.contains('?') || f.contains("any"));
            assert_eq!((!nullable("q"), !nullable("a")), (qty, amt), "{sql}: {read}");
        }
        // One prepare answers for the plain columns and the document, and none is made for an
        // argument the HAVING holds a value of.
        fields("select json_object('q', sum(qty)) as doc, max(qty) as top from sales group by store");
        assert_eq!(asked.borrow().iter().filter(|sql| !sql.contains('(')).collect::<HashSet<_>>().len(), 1);
        fields("select json_object('a', sum(amt)) as doc from sales group by store having max(amt) > 0");
        assert!(asked.borrow().iter().all(|sql| sql.contains('(')), "{:?}", asked.borrow());
    }

    #[test]
    fn a_derived_tables_column_is_as_null_as_its_query_alone_finds_it() {
        // As 8.4 describes it: a scalar subquery item is nullable, its count is not, and a
        // derived table's column carries the flag of the item it selects, a coalesce's NOT NULL
        // too, except on the null-extended side of an outer join.
        let describe = |sql: &str| {
            let column = |name: &str, not_null: bool| json!({ "name": name, "type": 8, "flags": if not_null { 1 } else { 0 } });
            let columns = if sql.starts_with("SELECT count(*)") {
                vec![column("count(*)", true)]
            } else if sql == "SELECT id FROM users" {
                vec![column("id", true)]
            } else {
                vec![column("id", true), column("n", sql.contains("coalesce(reylo_derived.reylo_1, 0)") && !sql.contains("LEFT JOIN"))]
            };
            json!({ "columns": columns, "params": [] })
        };
        let nullable = |sql: &str| analyzed_by(sql, &describe).columns.iter().map(|c| c.nullable).collect::<Vec<_>>();
        let derived = "(select id, (select count(*) from posts) as n from users)";
        for sql in [
            format!("select d.id, d.n from {derived} d"),
            format!("select id, n from {derived} d"),
            format!("select * from {derived} d"),
            format!("select d.id, d.n from (select e.id, e.n from {derived} e) d"),
            format!("with d as {derived} select d.id, d.n from d"),
            format!("select d.a, d.b from {derived} d (a, b)"),
        ] {
            assert_eq!(nullable(&sql), [false, false], "{sql}");
        }
        // The null-extended side of an outer join, and a LATERAL derived table, which reads the
        // tables before it and is no query of its own.
        assert_eq!(nullable(&format!("select d.id, d.n from users u left join {derived} d on d.id = u.id")), [false, true]);
        assert_eq!(nullable("select d.id, d.n from users u, lateral (select u.id, (select count(*) from posts) as n) d"), [false, true]);
    }

    #[test]
    fn a_view_read_through_a_derived_table_neither_breaks_the_copy_nor_takes_a_target() {
        // As 8.4 describes it over a view `v`: a column named through the view's schema does not
        // resolve against the derived table the copy reads the view through, and the derived
        // table's expression is nullable on the null-extended side once materialized.
        let described = std::cell::RefCell::new(Vec::<String>::new());
        let describe = |sql: &str| -> Value {
            described.borrow_mut().push(sql.to_string());
            if sql.contains("app.v.x") && sql.contains("(SELECT * FROM app.v) AS v") {
                return json!({ "error": { "message": "Unknown column 'app.v.x' in 'field list'" } });
            }
            let materialized = sql.contains("derived_merge=off");
            json!({ "mysql": { "columns": [{ "name": "x", "type": 3, "flags": 1 }, { "name": "next", "type": 8, "flags": if materialized { 0 } else { 1 } }], "params": [] } })
        };
        let nullable = |sql: &str| {
            let mut answers: HashMap<String, crate::api::Answer> = HashMap::new();
            for _ in 0..16 {
                let host = Host::new(&answers);
                if let Some(analysis) = analyze_text(sql, &host) {
                    return analysis.columns.iter().map(|c| c.nullable).collect::<Vec<_>>();
                }
                for need in host.needs() {
                    let (id, answer) = match need {
                        crate::api::Need::Describe { id, sql } => (id, describe(&sql)),
                        crate::api::Need::Query { id, sql, .. } if sql == SQL_MODE_QUERY => (id, json!({ "rows": [["ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION"]] })),
                        crate::api::Need::Query { id, sql, .. } if sql == VIEWS_QUERY => (id, json!({ "rows": [["app", "v", "app", 0]] })),
                        crate::api::Need::Query { id, .. } => (id, json!({ "rows": [] })),
                    };
                    answers.insert(id, serde_json::from_value(answer).unwrap());
                }
            }
            panic!("the analysis never settled")
        };
        let derived = "left join (select user_id, id + 1 as next from posts) d on d.user_id = u.id";
        assert_eq!(nullable(&format!("select app.v.x, d.next from users u join app.v on app.v.id = u.id {derived}")), [false, true]);
        // The view's derived table is no query of its own to prove.
        described.borrow_mut().clear();
        assert_eq!(nullable(&format!("select v.x, d.next from users u join v on v.id = u.id {derived}")), [false, true]);
        assert!(!described.borrow().iter().any(|sql| sql.starts_with("SELECT * FROM v")), "{:?}", described.borrow());
    }

    #[test]
    fn a_column_read_as_it_is_carries_its_comment() {
        // As 8.4 prepares them over `users (id int primary key comment 'The id', age int comment
        // 'Age (in years)', email varchar(100))` and `o (other int comment 'Other', doc int comment
        // 'Doc')`: an expression has no origin, an alias keeps its column's, and through a derived
        // table the origin is the base table beside the derived column's own name.
        let column = |name: &str, table: &str, org: &str| json!({ "name": name, "type": 3, "flags": 0, "org_table": table, "org_name": org });
        let describe = |sql: &str| {
            let columns = match sql {
                "select id, age as years, lower(email) from users where id = ?" => vec![column("id", "users", "id"), column("years", "users", "age"), column("lower(email)", "", "")],
                "select doc from (select other as doc from o) s" => vec![column("doc", "o", "doc")],
                _ => vec![],
            };
            let params = sql.matches('?').map(|_| json!({ "type": 8 })).collect::<Vec<_>>();
            json!({ "columns": columns, "params": params })
        };
        let said = |table: Document, column: &str, comment: &str| table.column(column, json!({ "comment": comment }));
        let users = table("users", &[("id", "int"), ("age", "int"), ("email", "varchar(100)")]);
        let tables = [said(said(users, "id", "The id"), "age", "Age (in years)"), said(said(table("o", &[("other", "int"), ("doc", "int")]), "other", "Other"), "doc", "Doc")];
        let analyzed = |sql: &str| {
            let mut answers: HashMap<String, crate::api::Answer> = HashMap::new();
            for _ in 0..16 {
                let host = Host::new(&answers);
                if let Some(analysis) = analyze_text(sql, &host) {
                    return analysis;
                }
                for need in host.needs() {
                    let (id, answer) = match need {
                        crate::api::Need::Describe { id, sql } => (id, json!({ "mysql": describe(&sql) })),
                        crate::api::Need::Query { id, sql, .. } if sql == SQL_MODE_QUERY => (id, json!({ "rows": [["ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,NO_ENGINE_SUBSTITUTION"]] })),
                        crate::api::Need::Query { id, sql, params, .. } if sql == TABLE_QUERY => (id, json!({ "rows": fixture::answer(&tables, &params, false) })),
                        crate::api::Need::Query { id, .. } => (id, json!({ "rows": [] })),
                    };
                    answers.insert(id, serde_json::from_value(answer).unwrap());
                }
            }
            panic!("the analysis never settled")
        };
        let some = |c: &str| Some(c.to_string());
        let a = analyzed("select id, age as years, lower(email) from users where id = :id");
        assert_eq!(a.columns.iter().map(|c| c.comment.clone()).collect::<Vec<_>>(), [some("The id"), some("Age (in years)"), None]);
        // A parameter compared with a column carries its comment.
        assert_eq!(a.params.iter().map(|p| p.comment.clone()).collect::<Vec<_>>(), [some("The id")]);
        // `o.doc` is not the column `doc` reads.
        let a = analyzed("select doc from (select other as doc from o) s");
        assert_eq!(a.columns.iter().map(|c| c.comment.clone()).collect::<Vec<_>>(), [None]);
    }

    #[test]
    fn a_name_the_session_answers_with_a_function_of_its_own_is_no_built_in() {
        let moved = |version: &str| {
            let names = not_builtin(Some(&[vec![json!(version)]][..]));
            assert_eq!(names.contains("sha"), names.contains("md5"));
            names.contains("md5") && names.contains("sha1")
        };
        // 9.6 moved md5, sha and sha1 out of the server; MariaDB keeps them, and a version not
        // read takes the move.
        assert!(!moved("8.0.46") && !moved("8.4.11-log") && !moved("9.5.0"));
        assert!(moved("9.6.0") && moved("9.7.2-commercial") && moved("26.7.0"));
        assert!(!moved("11.8.9-MariaDB") && moved("") && moved("x"));
        assert!(not_builtin(None).contains("md5"));
        // Every rule of a built-in reads the name through `builtin`.
        let e = |text: &str| parse_expr(text).unwrap();
        assert!(deterministic(&e("md5('a')")) && value_class(&e("sha1('a')")) == Some(Class::Text));
        with_not_builtin(&["md5", "sha1"], || {
            assert!(!deterministic(&e("md5('a')")) && value_class(&e("sha1('a')")) == Some(Class::Other));
            assert!(deterministic(&e("sha2('a', 256)")));
        });
    }

    #[test]
    fn a_syntax_error_is_placed_where_the_text_it_quotes_starts() {
        fn error(near: &str, line: usize) -> String {
            format!("You have an error in your SQL syntax; check the manual that corresponds to your MySQL server version for the right syntax to use near '{near}' at line {line}")
        }
        fn at<'a>(sql: &'a str, text: &str, line: usize) -> Option<&'a str> {
            near(sql, &error(text, line)).map(|(start, end)| &sql[start..end])
        }
        // The rest of the statement, whose own `''` and `near '` the message doesn't escape.
        assert_eq!(at("insert into c (a)\nvalues ::rows(?);\n", "::rows(?)", 2), Some("::rows"));
        assert_eq!(at("select id frm t u where n = ' near ''x'' at line 9'", "t u where n = ' near ''x'' at line 9'", 1), Some("t"));
        // A text written twice is the one that ends the statement, and one cut short is found where it is alone.
        assert_eq!(near("select a a a, a a a", &error("a a", 1)), Some((16, 17)));
        let long = "x".repeat(100);
        assert_eq!(at(&format!("select id frm t as {long}"), &format!("as {}", &long[..77]), 1), Some("as"));
        assert_eq!(at(&format!("select '{long}', '{long}' frm"), &long[..80], 1), None);
        // A text cut short that the statement ends with too: the first of the two is where the error is.
        let twice = format!("select 1 2, {},\n2, {}", "x".repeat(90), "x".repeat(77));
        assert_eq!(at(&twice, &format!("2, {}", "x".repeat(77)), 1), None);
        assert_eq!(at(&twice[..100], &format!("2, {}", "x".repeat(77)), 1), Some("2"));
        // The statement's end, and text the message changed.
        assert_eq!(at("select", "", 1), None);
        assert_eq!(at("select == '😀'", "== '?'", 1), None);
        assert_eq!(near("select", "Unknown column 'near' in 'field list'"), None);
        // In the author's text, a first character of several bytes is covered whole.
        for (sql, text, marked) in [
            ("insert into t (a) \u{a0}values (1)", "\u{a0}values (1)", "\u{a0}"),
            ("select a from t where a in (1,2) “x”", "“x”", "“"),
            ("select '“', :a a “x”", "“x”", "“"),
            ("select 'é', a :e frm", "? frm", ":"),
        ] {
            let lexed = lex::lex(sql, Dialect::Mysql).unwrap();
            let (start, length) = placed(sql, &lex::rewrite(sql, &lexed, Target::Question), &error(text, 1)).expect(sql);
            assert!(sql.is_char_boundary(start) && sql.is_char_boundary(start + length), "{sql}: {start}, {length}");
            assert_eq!(&sql[start..start + length], marked, "{sql}");
        }
    }

    /// A server whose schema `app` holds the table `users` (`id` its primary key) and the view `v`,
    /// which selects `from_days(n)` from `t`, and writes down the text of every catalog query it is
    /// asked.
    #[derive(Default)]
    struct Recording(std::sync::Mutex<Vec<String>>);

    impl reylo_engine_core::replay::ConcurrentAnswerer<MysqlDescribe> for Recording {
        type Error = String;
        fn describe(&self, sql: &str) -> impl std::future::Future<Output = Result<Result<MysqlDescribe, reylo_engine_core::api::DbError>, String>> + Send {
            let column = match sql.contains(" v") {
                true => json!({ "name": "d", "type": 10, "flags": 1, "schema": "app", "org_table": "v", "org_name": "d" }),
                false => json!({ "name": "id", "type": 3, "flags": 3, "schema": "app", "org_table": "users", "org_name": "id" }),
            };
            let described = serde_json::from_value(json!({ "columns": [column], "params": [] })).unwrap();
            async move { Ok(Ok(described)) }
        }
        fn query(&self, sql: &str, params: &[Value]) -> impl std::future::Future<Output = Result<Result<Vec<Vec<Value>>, reylo_engine_core::api::DbError>, String>> + Send {
            self.0.lock().unwrap().push(sql.to_string());
            let users = table("users", &[("id", "int")]).key("PRIMARY", "id");
            let v = table("v", &[("d", "date")]).view("select from_days(`app`.`t`.`n`) AS `d` from `app`.`t`", &["t"]);
            let rows = match sql {
                VIEWS_QUERY => vec![vec![json!("app"), json!("v"), json!("app"), json!(0)]],
                TABLE_QUERY => fixture::answer(&[users, v], params, false),
                _ => Vec::new(),
            };
            async move { Ok(Ok(rows)) }
        }
    }

    /// A server whose `tokens` has a CHECK the analysis reads (or none, without `checked`), which
    /// writes down each catalog query it is asked with its parameters.
    #[derive(Default)]
    struct Checked {
        checked: bool,
        asked: std::sync::Mutex<Vec<String>>,
    }

    impl reylo_engine_core::replay::ConcurrentAnswerer<MysqlDescribe> for Checked {
        type Error = String;
        fn describe(&self, _sql: &str) -> impl std::future::Future<Output = Result<Result<MysqlDescribe, reylo_engine_core::api::DbError>, String>> + Send {
            let column = json!({ "name": "name", "type": 253, "flags": 0, "schema": "app", "org_table": "tokens", "org_name": "name" });
            let described = serde_json::from_value(json!({ "columns": [column], "params": [] })).unwrap();
            async move { Ok(Ok(described)) }
        }
        fn query(&self, sql: &str, params: &[Value]) -> impl std::future::Future<Output = Result<Result<Vec<Vec<Value>>, reylo_engine_core::api::DbError>, String>> + Send {
            self.asked.lock().unwrap().push(format!("{sql} {params:?}"));
            let text = |table: Document, column: &str| table.column(column, json!({ "charset": "utf8mb4", "collation": "utf8mb4_0900_ai_ci" }));
            let tokens = text(text(table("tokens", &[("kind", "varchar(10)"), ("name", "varchar(10)")]), "kind"), "name");
            let tokens = if self.checked { tokens.check(r"((`kind` <> _utf8mb4\'service\') or (`name` is not null))") } else { tokens };
            let rows = if sql == TABLE_QUERY { fixture::answer(&[tokens], params, false) } else { Vec::new() };
            async move { Ok(Ok(rows)) }
        }
    }

    #[test]
    fn a_tables_checks_cost_no_question_the_analysis_did_not_ask() {
        use reylo_engine_core::replay::{run_concurrent, AnswerCache};
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let run = |checked: bool| {
            let host = Checked { checked, ..Checked::default() };
            let analysis = runtime.block_on(run_concurrent::<crate::api::Mysql, _>("select name from tokens where kind = 'service'", &host, &mut AnswerCache::until_cleared())).unwrap();
            let mut asked = host.asked.into_inner().unwrap();
            asked.sort();
            (asked, analysis.columns[0].nullable)
        };
        let ((with, narrowed), (without, nullable)) = (run(true), run(false));
        assert_eq!(with, without);
        assert!(!narrowed && nullable, "{with:?}");
        assert!(with.windows(2).all(|pair| pair[0] != pair[1]), "{with:?}");
    }

    /// A request for the columns alone types them as the whole analysis does, a view's call that may
    /// make a column the server flags NOT NULL hold NULL included, and asks nothing more.
    #[test]
    fn a_request_for_the_columns_alone_answers_as_the_whole_analysis_does() {
        use reylo_engine_core::replay::{columns_concurrent, run_concurrent, AnswerCache};
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        for sql in ["select id from users", "select d from v"] {
            let (whole, alone) = (Recording::default(), Recording::default());
            let analysis = runtime.block_on(run_concurrent::<crate::api::Mysql, _>(sql, &whole, &mut AnswerCache::until_cleared())).unwrap();
            let columns = runtime.block_on(columns_concurrent::<crate::api::Mysql, _>(sql, &alone, &mut AnswerCache::until_cleared())).unwrap();
            assert_eq!(serde_json::to_value(&columns.columns).unwrap(), serde_json::to_value(&analysis.columns).unwrap(), "{sql}");
            assert_eq!(serde_json::to_value(&columns.diagnostics).unwrap(), serde_json::to_value(&analysis.diagnostics).unwrap(), "{sql}");
            // What the statement does, which tells a host whether its prepare left anything on the session.
            assert_eq!(columns.does, analysis.does, "{sql}");
            let (whole, alone) = (whole.0.into_inner().unwrap(), alone.0.into_inner().unwrap());
            assert!(alone.iter().all(|sql| whole.contains(sql)), "{sql}: {whole:?} {alone:?}");
        }
        // `from_days` may give NULL where the server flags NOT NULL, and the view's own query says so.
        let columns = runtime.block_on(columns_concurrent::<crate::api::Mysql, _>("select d from v", &Recording::default(), &mut AnswerCache::until_cleared())).unwrap();
        assert!(columns.columns[0].nullable, "{:?}", columns.columns);
    }

    /// A statement through a chain of 16 views of one schema over the table `t` settles within the
    /// replay's bound, a whole analysis and a request for the columns alone: the view's own columns
    /// and the row count walk the same views, so the walks take a round per level between them, not
    /// one each.
    #[test]
    fn a_chain_of_views_settles_in_a_round_a_level() {
        const LEVELS: usize = 16;
        let view = |level: usize| format!("v{level}");
        let answer = |sql: &str, params: &[Value]| -> Vec<Vec<Value>> {
            let name = params.first().and_then(Value::as_str).unwrap_or_default();
            let level = name.strip_prefix('v').and_then(|n| n.parse::<usize>().ok());
            match (sql, level) {
                (VIEWS_QUERY, _) => (0..LEVELS).map(|k| vec![json!("app"), json!(view(k)), json!("app"), json!(0)]).collect(),
                (TABLE_QUERY, Some(k)) => {
                    let below = if k + 1 == LEVELS { "t".to_string() } else { view(k + 1) };
                    fixture::answer(&[table(name, &[("d", "int")]).view(&format!("select `app`.`{below}`.`d` AS `d` from `app`.`{below}`"), &[&below])], params, false)
                }
                (TABLE_QUERY, None) => fixture::answer(&[table("t", &[("d", "int")]).key("PRIMARY", "d")], params, false),
                _ => Vec::new(),
            }
        };
        let described = json!({ "columns": [{ "name": "d", "type": 3, "flags": 1, "schema": "app", "org_table": "v0", "org_name": "d" }], "params": [] });
        // The whole analysis, round by round, as the loader replays it with nothing kept.
        let sql = "select d from v0";
        let mut answers: HashMap<String, crate::api::Answer> = HashMap::new();
        let mut rounds = 0;
        let analysis = loop {
            rounds += 1;
            assert!(rounds <= reylo_engine_core::replay::ROUNDS, "unsettled after {} rounds", reylo_engine_core::replay::ROUNDS);
            let host = Host::new(&answers);
            if let Some(analysis) = analyze_text(sql, &host) {
                break analysis;
            }
            for need in host.needs() {
                let (id, answered) = match need {
                    crate::api::Need::Describe { id, .. } => (id, json!({ "mysql": described })),
                    crate::api::Need::Query { id, sql, params, .. } => (id, json!({ "rows": answer(&sql, &params) })),
                };
                answers.insert(id, serde_json::from_value(answered).unwrap());
            }
        };
        assert!(analysis.diagnostics.is_empty(), "{:?}", analysis.diagnostics);
        assert!(rounds <= LEVELS + 8, "{rounds} rounds for {LEVELS} levels of views");
        // The columns alone settle too, and type the column as the whole analysis does.
        struct Chain<F>(F);
        impl<F: Fn(&str, &[Value]) -> Vec<Vec<Value>> + Sync> reylo_engine_core::replay::ConcurrentAnswerer<MysqlDescribe> for Chain<F> {
            type Error = String;
            fn describe(&self, _sql: &str) -> impl std::future::Future<Output = Result<Result<MysqlDescribe, reylo_engine_core::api::DbError>, String>> + Send {
                let described = serde_json::from_value(json!({ "columns": [{ "name": "d", "type": 3, "flags": 1, "schema": "app", "org_table": "v0", "org_name": "d" }], "params": [] })).unwrap();
                async move { Ok(Ok(described)) }
            }
            fn query(&self, sql: &str, params: &[Value]) -> impl std::future::Future<Output = Result<Result<Vec<Vec<Value>>, reylo_engine_core::api::DbError>, String>> + Send {
                let rows = (self.0)(sql, params);
                async move { Ok(Ok(rows)) }
            }
        }
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let columns = runtime.block_on(reylo_engine_core::replay::columns_concurrent::<crate::api::Mysql, _>(sql, &Chain(answer), &mut reylo_engine_core::replay::AnswerCache::until_cleared())).unwrap();
        assert_eq!(serde_json::to_value(&columns.columns).unwrap(), serde_json::to_value(&analysis.columns).unwrap());
    }
}
