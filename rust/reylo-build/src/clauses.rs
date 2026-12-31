//! The clauses a query that returns a list takes at run time (`posts::filter!("title ilike :term", term = term)`):
//! the statement that has the database check one, around the query it filters or sorts, and what the module of
//! such a query holds for them (`reylo::List`).

use crate::types::enum_hash;
use crate::{Dialect, Driver};
use proc_macro2::{Literal, TokenStream};
use quote::quote;
use reylo_engine_core::api::Column;
use reylo_engine_core::lex::{body_end, lex, with_end, Lexed, Style};
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};
use syn::{Ident, LitStr};

/// What a clause does with the rows of its query.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Filter,
    OrderBy,
}

impl Kind {
    /// What stands before the clause in the query around the statement, and after it in the one that checks it:
    /// a constant sort, which ends no `limit` the clause has, as `limit 5, 1` would.
    fn around(self, dialect: Dialect) -> (&'static str, &'static str) {
        match self {
            Kind::Filter => ("\n) reylo_query where (", ")"),
            Kind::OrderBy if dialect == Dialect::Clickhouse => ("\n) reylo_query order by ", ", tuple() asc"),
            Kind::OrderBy => ("\n) reylo_query order by ", ", (select null) asc"),
        }
    }
}

/// A query's own `query!`, `filter!` and `order_by!`: what each needs of its module.
pub struct Queryable {
    /// The module's name, which is the name of the variable a clause goes on.
    pub name: String,
    /// The statement as the crate writes it, for one in its own code.
    pub statement: Option<LitStr>,
    /// The `.sql` file it is in, from the file the module is written to, for a generated one.
    pub file: String,
    /// What no other query in the build shares.
    pub id: u64,
}

impl Queryable {
    /// `at` says where in the build the module is: its crate, and its place in it.
    pub fn new(name: String, statement: Option<LitStr>, file: String, at: &[String]) -> Self {
        let id = enum_hash(&name, at);
        Queryable { name, statement, file, id }
    }

    /// The macros of a query a clause can't go around, each an error that says `why`.
    pub(crate) fn refused(&self, why: &str) -> TokenStream {
        let name = &self.name;
        quote!(::reylo::__private::queryable!($ [#name #why]);)
    }
}

/// A clause as the database checks it.
pub struct Clause {
    kind: Kind,
    /// The statement to analyze: the query's own, with the clause around it.
    pub sql: String,
    /// Where the clause starts in it.
    pub start: usize,
    /// The names the query's own parameters have there.
    pub(crate) theirs: HashSet<String>,
    /// The query's [`Queryable::id`].
    pub(crate) id: u64,
}

fn of(dialect: Dialect) -> reylo_engine_core::dialect::Dialect {
    use reylo_engine_core::dialect::Dialect as Engine;
    match dialect {
        Dialect::Postgres => Engine::Postgres,
        Dialect::Sqlite => Engine::Sqlite,
        Dialect::Mysql => Engine::Mysql,
        Dialect::Sqlserver => Engine::Sqlserver,
        Dialect::Clickhouse => Engine::Clickhouse,
    }
}

/// `sql` up to its last token, without the comments and semicolons after it.
fn body(dialect: Dialect, sql: &str) -> &str {
    sql[..body_end(sql, of(dialect), None).unwrap_or(sql.len())].trim_end()
}

/// The `with` a query around `sql` goes after, on SQL Server, and the rest of it.
fn hoisted(dialect: Dialect, sql: &str) -> (&str, &str) {
    sql.split_at(if dialect == Dialect::Sqlserver { with_end(sql, of(dialect)).unwrap_or(0) } else { 0 })
}

/// Where a clause's text would end the parentheses around it, or the statement, if it would.
fn escapes(clause: &str, lexed: &Lexed) -> Option<usize> {
    let quoted = |at: usize| lexed.opaque.iter().any(|&(start, end)| start <= at && at < end);
    let mut open = Vec::new();
    for (at, c) in clause.char_indices().filter(|(at, c)| matches!(c, '(' | ')' | ';') && !quoted(*at)) {
        if c == '(' {
            open.push(at);
        } else if c == ';' || open.pop().is_none() {
            return Some(at);
        }
    }
    open.first().copied()
}

/// The clause `text` of the query of `id` whose statement is `query`, or why it is none, and where in it.
pub fn clause(dialect: Dialect, kind: Kind, id: u64, query: &str, text: &str) -> Result<Clause, (String, usize)> {
    let text = body(dialect, text);
    if text.trim().is_empty() {
        return Err(("write the clause's SQL, as `title = :title`".into(), 0));
    }
    let lexed = lex(text, of(dialect)).map_err(|e| (e.message, e.offset))?;
    if matches!(lexed.style, Style::Positional | Style::Mixed) {
        return Err(("name each value the clause takes, as `:title`".into(), lexed.placeholders.first().map_or(0, |p| p.start)));
    }
    if let Some(at) = escapes(text, &lexed) {
        return Err(("a clause closes each parenthesis it opens, and ends no statement".into(), at));
    }
    let query = body(dialect, query);
    let theirs = lex(query, of(dialect)).map_err(|e| (e.message, 0))?;
    // A value of the clause's is its own, though the query has one of the same name.
    let mine: BTreeSet<&str> = lexed.params.iter().map(String::as_str).collect();
    let mut prefix = String::new();
    while theirs.params.iter().any(|name| mine.contains(format!("{prefix}{name}").as_str())) {
        prefix.push_str("query_");
    }
    let renamed = |name: &str| format!("{prefix}{name}");
    let mut named = String::new();
    let mut at = 0;
    for placeholder in &theirs.placeholders {
        named.push_str(&query[at..placeholder.start]);
        named.push_str(&query[placeholder.start..placeholder.end].replacen(&placeholder.name, &renamed(&placeholder.name), 1));
        at = placeholder.end;
    }
    named.push_str(&query[at..]);
    let (with, rest) = hoisted(dialect, &named);
    let (before, after) = kind.around(dialect);
    let mut sql = format!("{with}select * from (\n{rest}{before}");
    let start = sql.len();
    sql.push_str(text);
    sql.push_str(after);
    Ok(Clause { kind, sql, start, theirs: theirs.params.iter().map(|name| renamed(name)).collect(), id })
}

impl Clause {
    /// The clause's text as the database takes it, in the pieces its values' numbers stand between: the text
    /// before each and which value it is, and the text after the last.
    pub(crate) fn pieces(&self, dialect: Dialect, analysis: &Value) -> Option<(Vec<(String, usize)>, String)> {
        let rewritten = &analysis["rewritten"];
        let sql = rewritten["sql"].as_str()?;
        let (before, after) = self.kind.around(dialect);
        // What the placeholders before the clause, and the spaces written beside some, add to the text.
        let spans: Vec<(usize, usize, usize, usize)> = serde_json::from_value(rewritten["spans"].clone()).ok()?;
        let inserted: Vec<(usize, usize, usize)> = serde_json::from_value(rewritten["inserted"].clone()).unwrap_or_default();
        let grown = |(from, to, start, end): (usize, usize, usize, usize)| if to <= self.start && from < self.start { (end - start) as isize - (to - from) as isize } else { 0 };
        let added: isize = spans.into_iter().map(grown).sum::<isize>() + inserted.into_iter().map(|(at, start, end)| grown((at, at, start, end))).sum::<isize>();
        let start = self.start.checked_add_signed(added)?;
        let end = sql.len().checked_sub(after.len())?;
        if !sql.get(..start)?.ends_with(before) || !sql.get(end..)?.eq(after) {
            return None;
        }
        let order: Vec<&str> = rewritten["order"].as_array()?.iter().filter_map(Value::as_str).filter(|name| !self.theirs.contains(*name)).collect();
        let mut pieces = Vec::new();
        let (mut at, mut text) = (start, String::new());
        for token in rewritten["tokens"].as_array().into_iter().flatten() {
            let (from, to) = (token["start"].as_u64()? as usize, token["end"].as_u64()? as usize);
            if from < start {
                continue;
            }
            text.push_str(sql.get(at..from)?);
            let written = sql.get(from..to)?;
            // What a placeholder has around its number.
            let (before, after) = match dialect {
                Dialect::Postgres => ("$", String::new()),
                Dialect::Mysql | Dialect::Sqlite => ("?", String::new()),
                Dialect::Sqlserver => ("@p_", String::new()),
                Dialect::Clickhouse => ("{reylo_", format!(":{}", written.split_once(':')?.1)),
            };
            text.push_str(before);
            let value = match dialect {
                // Each `?` is a value of its own.
                Dialect::Mysql => pieces.len(),
                _ => order.iter().position(|name| token["name"] == **name)?,
            };
            pieces.push((std::mem::replace(&mut text, after), value));
            at = to;
        }
        text.push_str(sql.get(at..end)?);
        Some((pieces, text))
    }
}

/// Why a statement that returns a list takes no clauses, if it takes none: a query around it would undo what it
/// says of its rows, or couldn't name them.
fn refusal(name: &str, dialect: Dialect, analysis: &Value, columns: &[Column]) -> Option<String> {
    let outer = &analysis["outer"];
    let says = |key: &str| outer[key] == true;
    let why = if outer.is_null() {
        match dialect {
            Dialect::Sqlserver => "Reylo adds to one select alone, with no `option` or `for` at its end".to_string(),
            _ => "Reylo adds to a select, and this statement isn't one".into(),
        }
    } else if says("limit") {
        "its statement ends with a page of its own, so leave that out and page with .limit() and .offset()".into()
    } else if says("order") {
        format!("its statement ends with an order by, which a query around it need not keep, so leave that out and sort with {name}::order_by!")
    } else if says("lock") {
        "its statement locks the rows it reads, which would lock those a filter leaves out too".into()
    } else if says("writes") {
        "its statement writes in its `with`, which a database takes only at the top of a statement".into()
    } else {
        // A database compares a column's name without regard to case, but for Postgres and ClickHouse.
        let mut seen = HashSet::new();
        let exact = matches!(dialect, Dialect::Postgres | Dialect::Clickhouse);
        let twice = columns.iter().find(|c| !seen.insert(if exact { c.name.clone() } else { c.name.to_lowercase() }))?;
        format!("it returns two columns named {:?}: name one with `as`", twice.name)
    };
    Some(why)
}

/// The driver's name in a module's macros, and as a type.
fn on(dialect: Dialect, driver: Driver) -> (&'static str, TokenStream) {
    match (driver, dialect) {
        (Driver::TokioPostgres, _) => ("tokio-postgres", quote!(::reylo::__private::tokio::TokioPostgres)),
        (Driver::Tiberius, _) => ("tiberius", quote!(::reylo::__private::tds::Tiberius)),
        (Driver::Clickhouse, _) => ("clickhouse", quote!(::reylo::__private::ch::ClickHouse)),
        (Driver::Sqlx, Dialect::Mysql) => ("sqlx", quote!(::reylo::sqlx::MySql)),
        (Driver::Sqlx, Dialect::Sqlite) => ("sqlx", quote!(::reylo::sqlx::Sqlite)),
        (Driver::Sqlx, _) => ("sqlx", quote!(::reylo::sqlx::Postgres)),
    }
}

const DIALECTS: [(&str, Dialect); 5] = [("postgres", Dialect::Postgres), ("mysql", Dialect::Mysql), ("sqlite", Dialect::Sqlite), ("sqlserver", Dialect::Sqlserver), ("clickhouse", Dialect::Clickhouse)];
const DRIVERS: [(&str, Driver); 4] = [("sqlx", Driver::Sqlx), ("tokio-postgres", Driver::TokioPostgres), ("tiberius", Driver::Tiberius), ("clickhouse", Driver::Clickhouse)];

/// The dialect and the driver a module's macros name.
pub fn named(dialect: &str, driver: &str) -> Option<(Dialect, Driver)> {
    Some((DIALECTS.iter().find(|(name, _)| *name == dialect)?.1, DRIVERS.iter().find(|(name, _)| *name == driver)?.1))
}

/// What binds the values of a query or of a clause, in the order the statement numbers them.
pub(crate) struct Values<'a> {
    pub dialect: Dialect,
    pub driver: Driver,
    /// A `let` for each, where the driver's arguments borrow it, and each argument.
    pub made: &'a [TokenStream],
    pub args: &'a [TokenStream],
    /// `<'a>` where the parameters borrow text.
    pub lifetime: Option<TokenStream>,
}

impl Values<'_> {
    fn binds(&self) -> TokenStream {
        let Values { made, args, lifetime, .. } = self;
        let on = on(self.dialect, self.driver).1;
        let to = match self.driver {
            Driver::Sqlx => quote!(#(::reylo::sqlx::Arguments::add(to, #args)?;)*),
            Driver::Clickhouse => quote!(#(to.push(#args);)*),
            Driver::TokioPostgres | Driver::Tiberius => quote!(#(#made)* #(to.push(#args.owned());)*),
        };
        quote! {
            impl #lifetime ::reylo::__private::Binds<#on> for Params #lifetime {
                #[allow(unused_variables)]
                fn bind<'q>(&'q self, to: &mut <#on as ::reylo::__private::Lists>::Arguments<'q>) -> ::core::result::Result<(), ::reylo::__private::BoxError> {
                    #to
                    ::core::result::Result::Ok(())
                }
            }
        }
    }

    /// The parameters of `clause` as the clause.
    pub fn clause(&self, clause: &Clause, analysis: &Value) -> Option<TokenStream> {
        let (binds, on) = (self.binds(), on(self.dialect, self.driver).1);
        let (pieces, rest) = clause.pieces(self.dialect, analysis)?;
        let pieces = pieces.iter().map(|(text, value)| {
            let value = Literal::usize_unsuffixed(*value);
            quote!((#text, #value))
        });
        let (id, count) = (Literal::u64_unsuffixed(clause.id), Literal::usize_unsuffixed(self.args.len()));
        Some(quote! {
            #binds
            impl Params {
                pub fn clause(self) -> ::reylo::__private::Clause<#on, ::reylo::__private::Of<#id>> {
                    ::reylo::__private::Clause::new(&[#(#pieces),*], #rest, #count, self)
                }
            }
        })
    }
}

/// What a module holds for clauses, where its statement returns a list.
pub(crate) struct Module<'a> {
    pub query: &'a Queryable,
    pub values: Values<'a>,
    pub analysis: &'a Value,
    pub columns: &'a [Column],
    /// Each parameter's field, and its type.
    pub fields: &'a [(Ident, TokenStream)],
    /// The constant that holds the statement as it is sent.
    pub statement: &'a TokenStream,
    /// The comment that names the statement's file, or nothing.
    pub source: String,
    /// Whether the module has no type named `List` for a column of its own.
    pub names_list: bool,
}

impl Module<'_> {
    pub fn items(&self) -> TokenStream {
        let Module { query, values, analysis, fields, statement, source, .. } = self;
        let (dialect, driver) = (values.dialect, values.driver);
        let written = DIALECTS.iter().find(|(_, d)| *d == dialect).map_or("", |(name, _)| name);
        let (name, file, id) = (&query.name, &query.file, Literal::u64_unsuffixed(query.id));
        let (driver, on) = on(dialect, driver);
        let params = fields.iter().map(|(field, _)| field);
        if let Some(why) = refusal(name, dialect, analysis, self.columns) {
            return query.refused(&why);
        }
        let statement_text = query.statement.as_ref().map(|statement| quote!(#statement));
        let macros = quote!(::reylo::__private::queryable!($ [#name #id #written #driver #file (#statement_text) (#(#params)*)]););
        let text = analysis["rewritten"]["sql"].as_str().unwrap_or_default();
        let text = text[..analysis["outer"]["end"].as_u64().map_or(text.len(), |end| end as usize)].trim_end();
        let (with, body) = hoisted(dialect, text);
        let count = Literal::usize_unsuffixed(values.args.len());
        let read = if driver == "sqlx" { quote!(__reylo_decode) } else { quote!((__REYLO_COLUMNS, __reylo_decode)) };
        let binds = values.binds();
        let lifetime = &values.lifetime;
        let (names, types): (Vec<_>, Vec<_>) = fields.iter().map(|(field, ty)| (field, ty)).unzip();
        let list = self.names_list.then(|| {
            let doc = format!(" What `{name}::query!` makes: this query, to filter, sort and page as it runs.");
            quote!(#[doc = #doc] #[allow(dead_code)] pub type List #lifetime = ::reylo::List<#on, Params #lifetime, Row>;)
        });
        quote! {
            #macros
            #list
            #binds
            impl #lifetime ::reylo::__private::Listed<#on> for Params #lifetime {
                type Id = ::reylo::__private::Of<#id>;
                const STATEMENT: ::reylo::__private::Statement = ::reylo::__private::Statement { with: #with, body: #body, sent: #statement, source: #source, values: #count };
            }
            impl #lifetime ::reylo::__private::Starts<Params #lifetime, (#(#types,)*)> for ::reylo::__private::Of<#id> {
                fn start((#(#names,)*): (#(#types,)*)) -> Params #lifetime {
                    Params { #(#names),* }
                }
            }
            impl #lifetime Params #lifetime {
                #[doc(hidden)]
                #[allow(dead_code, private_interfaces)]
                pub fn __list(self) -> ::reylo::List<#on, Self, Row> {
                    ::reylo::List::__new(self, #read)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clause_is_checked_around_its_query() {
        let query = "select id, title from posts where user_id = :id;\n-- newest\n";
        let checked = |kind, text: &str| clause(Dialect::Postgres, kind, 1, query, text).map(|c| (c.sql, c.start)).map_err(|(why, at)| (why.split([',', ' ']).next().unwrap_or_default().to_string(), at));
        let (sql, start) = checked(Kind::Filter, "title = :title -- as written").unwrap();
        assert_eq!(sql, "select * from (\nselect id, title from posts where user_id = :id\n) reylo_query where (title = :title)");
        assert_eq!(&sql[start..start + 5], "title");
        // A value of the clause's own, where the query has one of its name, and one of the name that would give it.
        let both = clause(Dialect::Postgres, Kind::Filter, 1, "select id from t where a = :id and b = :query_id", "id < :id").unwrap();
        assert!(both.sql.contains("a = :query_id and b = :query_query_id\n") && both.sql.ends_with("(id < :id)"), "{}", both.sql);
        assert_eq!(checked(Kind::OrderBy, "id = :id desc, title").unwrap().0, "select * from (\nselect id, title from posts where user_id = :query_id\n) reylo_query order by id = :id desc, title, (select null) asc");
        for (text, at) in [("true) or (true", 4), ("(title = 'a'", 0), ("true; delete from posts where (true", 4), ("title = $1", 8), ("  ", 0), ("title = 'a", 8)] {
            assert_eq!(checked(Kind::Filter, text).unwrap_err().1, at, "{text}");
        }
        assert!(checked(Kind::Filter, "title = ') ; ('").is_ok());
        // SQL Server takes a `with` before the query around it alone.
        let with = clause(Dialect::Sqlserver, Kind::Filter, 1, "with a as (select 1 as n) select n from a", "n = :n").unwrap();
        assert_eq!(with.sql, "with a as (select 1 as n) select * from (\nselect n from a\n) reylo_query where (n = :n)");
    }

    #[test]
    fn a_clauses_values_are_numbered_as_its_database_binds_them() {
        use reylo_engine_core::lex::{rewrite_with, Target};
        let pieces = |dialect, target, text: &str| {
            let query = if dialect == Dialect::Clickhouse { "select a from t where b = {b_of_the_query:String}" } else { "select a from t where b = :b_of_the_query" };
            let filter = clause(dialect, Kind::Filter, 1, query, text).unwrap();
            // ClickHouse's engine writes each one's type.
            let typed = |name: &str, written: &str| if dialect == Dialect::Clickhouse { format!("{{{name}:Array(String)}}") } else { written.into() };
            let rewritten = rewrite_with(&filter.sql, &lex(&filter.sql, of(dialect)).unwrap(), target, &typed);
            let (pieces, rest) = filter.pieces(dialect, &serde_json::json!({ "rewritten": rewritten })).unwrap();
            (pieces.into_iter().map(|(text, value)| format!("{text}#{value}")).collect::<String>(), rest)
        };
        let clause = "a = :x or a > :y or :x is null";
        assert_eq!(pieces(Dialect::Postgres, Target::Dollar, clause), ("a = $#0 or a > $#1 or $#0".into(), " is null".into()));
        assert_eq!(pieces(Dialect::Mysql, Target::Question, clause), ("a = ?#0 or a > ?#1 or ?#2".into(), " is null".into()));
        assert_eq!(pieces(Dialect::Sqlserver, Target::AtNumbered, clause), ("a = @p_#0 or a > @p_#1 or @p_#0".into(), " is null".into()));
        assert_eq!(pieces(Dialect::Clickhouse, Target::Braced, &clause.replace(":x", "{x:Array(String)}").replace(":y", "{y: Array(String)}")), ("a = {reylo_#0:Array(String)} or a > {reylo_#1:Array(String)} or {reylo_#0".into(), ":Array(String)} is null".into()));
        // A string that holds what stands before a clause is the clause's own.
        assert_eq!(pieces(Dialect::Sqlite, Target::Numbered, "a = '\n) reylo_query where (' or a = :x"), ("a = '\n) reylo_query where (' or a = ?#0".into(), String::new()));
    }
}
