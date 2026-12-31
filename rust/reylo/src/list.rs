//! [`List`], a query whose rows a call filters, sorts and pages at run time: the statement as it is written,
//! inside one of Reylo's (`select * from (…) reylo_query where … order by … limit …`). Each clause is SQL the
//! database checked as the crate compiled, around this statement, and its values are bound. How each driver
//! binds and runs one is a module of its own.

use crate::BoxError;
use std::marker::PhantomData;
use std::sync::Arc;

#[cfg(feature = "clickhouse_0_15")]
pub(crate) mod on_clickhouse;
#[cfg(feature = "_sqlx")]
mod on_sqlx;
#[cfg(feature = "tiberius_0_13")]
pub(crate) mod on_tiberius;
#[cfg(feature = "tokio_postgres_0_7")]
pub(crate) mod on_tokio;

/// Whose placeholders and paging the query around a statement is written in.
#[doc(hidden)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dialect {
    Postgres,
    MySql,
    Sqlite,
    SqlServer,
    ClickHouse,
}

impl Dialect {
    /// Writes the placeholder of the statement's `n`th value, a number of rows.
    fn rows(self, sql: &mut String, n: usize) {
        let (before, after) = match self {
            Dialect::Postgres => ("$", ""),
            Dialect::MySql | Dialect::Sqlite => ("?", ""),
            Dialect::SqlServer => ("@p_", ""),
            Dialect::ClickHouse => ("{reylo_", ":UInt64}"),
        };
        sql.push_str(before);
        self.number(sql, n);
        sql.push_str(after);
    }

    /// Writes which value a placeholder is, where the dialect numbers them.
    fn number(self, sql: &mut String, n: usize) {
        if self != Dialect::MySql {
            sql.push_str(&n.to_string());
        }
    }
}

/// A driver a list runs on.
#[doc(hidden)]
pub trait Lists: Sized {
    const DIALECT: Dialect;
    /// What a statement's values are bound to.
    type Arguments<'q>: Default;
    /// What reads a row as a `Row`.
    type Read<Row>: Copy;
}

/// What binds its values, in the order a statement numbers them.
#[doc(hidden)]
pub trait Binds<D: Lists> {
    fn bind<'q>(&'q self, to: &mut D::Arguments<'q>) -> Result<(), BoxError>;
}

/// A query's statement, as its module writes it.
#[doc(hidden)]
pub struct Statement {
    /// Its `with`, on SQL Server alone, which takes one only before the query around it.
    pub with: &'static str,
    /// The rest of it, up to its last token.
    pub body: &'static str,
    /// The whole of it, as the query alone sends it.
    pub sent: &'static str,
    /// The comment that names its file, or nothing.
    pub source: &'static str,
    /// How many values it takes.
    pub values: usize,
}

/// The parameters of a query that returns a list.
#[doc(hidden)]
pub trait Listed<D: Lists>: Binds<D> {
    /// The query, as its clauses name it.
    type Id;
    const STATEMENT: Statement;
}

/// The query of an id, one to a module.
#[doc(hidden)]
pub struct Of<const ID: u64>;

/// What the module of the query `Self` makes its parameters of: the module's `query!` has no path of its own to it.
#[doc(hidden)]
pub trait Starts<Params, Values> {
    fn start(values: Values) -> Params;
}

/// Whether a clause is one of the query `Id`'s.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "this clause was checked against another query",
    label = "write it with the macros of the query it goes on, as `posts::filter!(…)` for a `posts::query!(…)`"
)]
pub trait ClauseOf<Id> {}
impl<const ID: u64> ClauseOf<Of<ID>> for Of<ID> {}

/// A value a clause binds as text.
#[doc(hidden)]
#[diagnostic::on_unimplemented(message = "the clause compares this value with text, and it is `{Self}`", label = "pass a `&str` or a `String`")]
pub trait ClauseText {
    fn text(self) -> String;
}

#[diagnostic::do_not_recommend]
impl<T: AsRef<str>> ClauseText for T {
    fn text(self) -> String {
        self.as_ref().into()
    }
}

/// The text of a clause up to each placeholder's number, with which of its values stands there.
type Pieces = &'static [(&'static str, usize)];

/// A clause of the query `Id`, from its module's `filter!` or `order_by!`.
#[doc(hidden)]
pub struct Clause<D: Lists, Id> {
    held: Held<D>,
    of: PhantomData<fn(Id)>,
}

impl<D: Lists, Id> Clause<D, Id> {
    pub fn new(pieces: Pieces, rest: &'static str, count: usize, values: impl Binds<D> + Send + Sync + 'static) -> Self {
        Clause { held: Held { pieces, rest, count, values: Arc::new(values) }, of: PhantomData }
    }
}

struct Held<D: Lists> {
    pieces: Pieces,
    /// The text after the last.
    rest: &'static str,
    count: usize,
    values: Arc<dyn Binds<D> + Send + Sync>,
}

impl<D: Lists> Clone for Held<D> {
    fn clone(&self) -> Self {
        Held { values: self.values.clone(), ..*self }
    }
}

/// A list's query, whatever its rows are read as.
struct Query<D: Lists, Params> {
    params: Arc<Params>,
    filters: Vec<Held<D>>,
    sorts: Vec<Held<D>>,
    limit: Option<u64>,
    offset: Option<u64>,
}

impl<D: Lists, Params> Clone for Query<D, Params> {
    fn clone(&self) -> Self {
        Query { params: self.params.clone(), filters: self.filters.clone(), sorts: self.sorts.clone(), ..*self }
    }
}

/// What a query is run for.
#[derive(Clone, Copy, PartialEq)]
enum For {
    Rows,
    Count,
}

impl<D: Lists, Params: Listed<D>> Query<D, Params> {
    fn sorts(&self, run: For) -> &[Held<D>] {
        if run == For::Rows { &self.sorts } else { &[] }
    }

    /// The numbers of rows the paging binds: the limit, then the offset. SQL Server fetches no 0 rows, so a page
    /// of none skips none there.
    fn page(&self, run: For) -> (Option<u64>, Option<u64>) {
        match run {
            For::Count => (None, None),
            For::Rows if D::DIALECT == Dialect::SqlServer && self.limit == Some(0) => (self.limit, None),
            For::Rows => (self.limit, self.offset),
        }
    }

    fn sql(&self, run: For) -> String {
        let Statement { with, body, sent, source, values } = Params::STATEMENT;
        let dialect = D::DIALECT;
        let (sorts, (limit, offset)) = (self.sorts(run), self.page(run));
        if run == For::Rows && self.filters.is_empty() && sorts.is_empty() && limit.or(offset).is_none() {
            return sent.into();
        }
        // Past the values of the clauses, which come first.
        let paged = values + self.filters.iter().chain(sorts).map(|clause| clause.count).sum::<usize>();
        let top = dialect == Dialect::SqlServer && limit.is_some() && offset.is_none();
        let mut sql = String::from(with);
        match run {
            For::Count => sql.push_str(if dialect == Dialect::SqlServer { "select count_big(*) as reylo_count" } else { "select count(*) as reylo_count" }),
            For::Rows if top => {
                sql.push_str("select top (");
                dialect.rows(&mut sql, paged + 1);
                sql.push_str(") *");
            }
            For::Rows => sql.push_str("select *"),
        }
        sql.push_str(" from (\n");
        sql.push_str(body);
        sql.push_str("\n) reylo_query");
        let mut taken = values;
        let mut write = |sql: &mut String, clause: &Held<D>| {
            for (text, value) in clause.pieces {
                sql.push_str(text);
                dialect.number(sql, taken + value + 1);
            }
            sql.push_str(clause.rest);
            taken += clause.count;
        };
        for (i, filter) in self.filters.iter().enumerate() {
            sql.push_str(if i == 0 { " where (" } else { " and (" });
            write(&mut sql, filter);
            sql.push(')');
        }
        for (i, sort) in sorts.iter().enumerate() {
            sql.push_str(if i == 0 { " order by " } else { ", " });
            write(&mut sql, sort);
        }
        if dialect == Dialect::SqlServer {
            if offset.is_some() {
                sql.push_str(if sorts.is_empty() { " order by (select null) offset " } else { " offset " });
                dialect.rows(&mut sql, paged + 1 + usize::from(limit.is_some()));
                sql.push_str(" rows");
                if limit.is_some() {
                    sql.push_str(" fetch next ");
                    dialect.rows(&mut sql, paged + 1);
                    sql.push_str(" rows only");
                }
            }
        } else {
            if limit.is_some() {
                sql.push_str(" limit ");
                dialect.rows(&mut sql, paged + 1);
            }
            if offset.is_some() {
                sql.push_str(match dialect {
                    // An offset alone, which these two take after a limit only.
                    Dialect::MySql if limit.is_none() => " limit 18446744073709551615 offset ",
                    Dialect::Sqlite if limit.is_none() => " limit -1 offset ",
                    _ => " offset ",
                });
                dialect.rows(&mut sql, paged + 1 + usize::from(limit.is_some()));
            }
        }
        sql.push_str(source);
        sql
    }

    /// The query's values, `rows` binding a number of them.
    fn arguments(&self, run: For, rows: impl Fn(&mut D::Arguments<'_>, i64) -> Result<(), BoxError>) -> Result<D::Arguments<'_>, BoxError> {
        let mut to = D::Arguments::default();
        self.params.bind(&mut to)?;
        self.filters.iter().chain(self.sorts(run)).try_for_each(|clause| clause.values.bind(&mut to))?;
        let (limit, offset) = self.page(run);
        [limit, offset].into_iter().flatten().try_for_each(|count| rows(&mut to, i64::try_from(count).unwrap_or(i64::MAX)))?;
        Ok(to)
    }
}

/// A query that returns a list, with filters, sorts and a page of its own. Its module's `query!` makes one, and
/// its `filter!` and `order_by!` add to it:
///
/// ```ignore
/// let mut posts = posts::query!(user_id = 3);
/// if let Some(term) = term {
///     posts = posts::filter!("title ilike :term", term = term);
/// }
/// posts = posts::order_by!("published_at desc");
///
/// let total = posts.count().run(&pool).await?;
/// let rows = posts.limit(20).offset(40).run(&pool).await?;
/// ```
///
/// Each returns a new query and leaves the one it is given as it was. Which comes first doesn't matter: a page
/// is of the rows every filter keeps. A clone copies no values.
#[must_use = "a query does nothing until it runs, and each call returns a new one: `posts = posts::filter!(…)`"]
pub struct List<D: Lists, Params, Row> {
    query: Query<D, Params>,
    read: D::Read<Row>,
    /// Its text, which a stream on sqlx 0.8 borrows.
    #[cfg(feature = "sqlx_0_8")]
    text: std::sync::OnceLock<String>,
}

impl<D: Lists, Params, Row> List<D, Params, Row> {
    fn of(query: Query<D, Params>, read: D::Read<Row>) -> Self {
        List {
            query,
            read,
            #[cfg(feature = "sqlx_0_8")]
            text: std::sync::OnceLock::new(),
        }
    }
}

impl<D: Lists, Params, Row> Clone for List<D, Params, Row> {
    fn clone(&self) -> Self {
        List::of(self.query.clone(), self.read)
    }
}

impl<D: Lists, Params: Listed<D>, Row> std::fmt::Debug for List<D, Params, Row> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("List").field("sql", &self.sql()).finish_non_exhaustive()
    }
}

impl<D: Lists, Params: Listed<D>, Row> List<D, Params, Row> {
    #[doc(hidden)]
    pub fn __new(params: Params, read: D::Read<Row>) -> Self {
        List::of(Query { params: Arc::new(params), filters: Vec::new(), sorts: Vec::new(), limit: None, offset: None }, read)
    }

    #[doc(hidden)]
    pub fn __filter<Id: ClauseOf<Params::Id>>(&self, clause: Clause<D, Id>) -> Self {
        self.with(|query| query.filters.push(clause.held))
    }

    #[doc(hidden)]
    pub fn __order_by<Id: ClauseOf<Params::Id>>(&self, clause: Clause<D, Id>) -> Self {
        self.with(|query| query.sorts.push(clause.held))
    }

    fn with(&self, change: impl FnOnce(&mut Query<D, Params>)) -> Self {
        let mut list = self.clone();
        change(&mut list.query);
        list
    }

    /// The query, returning `rows` rows at most.
    pub fn limit(&self, rows: u64) -> Self {
        self.with(|query| query.limit = Some(rows))
    }

    /// The query without its first `rows` rows.
    pub fn offset(&self, rows: u64) -> Self {
        self.with(|query| query.offset = Some(rows))
    }

    /// How many rows the filters keep, which `.run()` asks for without the rows. Count before `.limit()` and
    /// `.offset()`: a page's count is an error.
    pub fn count(&self) -> Count<D, Params> {
        Count { query: self.query.clone() }
    }

    /// The statement as `.run()` sends it.
    pub fn sql(&self) -> String {
        self.query.sql(For::Rows)
    }

    /// Its values, `rows` binding a number of rows.
    pub(crate) fn arguments(&self, rows: impl Fn(&mut D::Arguments<'_>, i64) -> Result<(), BoxError>) -> Result<D::Arguments<'_>, BoxError> {
        self.query.arguments(For::Rows, rows)
    }
}

/// How many rows a [`List`]'s filters keep: `posts.count().run(&pool)` is a `u64`.
#[must_use = "a count does nothing until it runs"]
pub struct Count<D: Lists, Params> {
    query: Query<D, Params>,
}

impl<D: Lists, Params> Clone for Count<D, Params> {
    fn clone(&self) -> Self {
        Count { query: self.query.clone() }
    }
}

impl<D: Lists, Params: Listed<D>> std::fmt::Debug for Count<D, Params> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Count").field("sql", &self.sql()).finish_non_exhaustive()
    }
}

impl<D: Lists, Params: Listed<D>> Count<D, Params> {
    /// The statement as `.run()` sends it.
    pub fn sql(&self) -> String {
        self.query.sql(For::Count)
    }

    /// Why it can't run, where it can't.
    pub(crate) fn refused(&self) -> Option<&'static str> {
        self.query.limit.or(self.query.offset).map(|_| "count() counts every row the filters keep: call it before .limit() and .offset()")
    }

    pub(crate) fn arguments(&self) -> Result<D::Arguments<'_>, BoxError> {
        self.query.arguments(For::Count, |_, _| Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A driver of the test's own, whose values are numbers.
    macro_rules! driver {
        ($($name:ident)*) => {$(
            struct $name;
            impl Lists for $name {
                const DIALECT: Dialect = Dialect::$name;
                type Arguments<'q> = Vec<i64>;
                type Read<Row> = ();
            }
            impl Binds<$name> for Vec<i64> {
                fn bind<'q>(&'q self, to: &mut Vec<i64>) -> Result<(), BoxError> {
                    to.extend(self);
                    Ok(())
                }
            }
            impl Listed<$name> for Vec<i64> {
                type Id = Of<1>;
                const STATEMENT: Statement = Statement {
                    with: if matches!(Dialect::$name, Dialect::SqlServer) { "with a as (select 1 as n) " } else { "" },
                    body: "select n from a",
                    sent: "select n from a;",
                    source: " /*file='a.sql'*/",
                    values: 1,
                };
            }
        )*};
    }
    driver!(Postgres MySql Sqlite SqlServer ClickHouse);

    fn clause<D: Lists>(before: &'static [(&'static str, usize)], rest: &'static str, values: Vec<i64>) -> Clause<D, Of<1>>
    where
        Vec<i64>: Binds<D>,
    {
        Clause::new(before, rest, values.len(), values)
    }

    /// The statement and its values.
    fn sent<D: for<'q> Lists<Arguments<'q> = Vec<i64>>>(list: &List<D, Vec<i64>, ()>) -> (String, Vec<i64>)
    where
        Vec<i64>: Listed<D>,
    {
        let rows = |to: &mut Vec<i64>, rows| {
            to.push(rows);
            Ok(())
        };
        (list.sql(), list.arguments(rows).unwrap())
    }

    #[test]
    fn a_clause_goes_around_the_statement_and_its_values_after_the_statements() {
        let posts: List<Postgres, _, ()> = List::__new(vec![3], ());
        let found = posts.__filter(clause(&[("n > $", 1), (" or n < $", 0), (" or n = $", 1)], "", vec![7, 8]));
        let sorted = found.__order_by(clause(&[("n = $", 0)], " desc", vec![9])).__filter(clause(&[], "n is not null", vec![])).__order_by(clause(&[], "n", vec![]));
        assert_eq!(sent(&posts), ("select n from a;".into(), vec![3]));
        assert_eq!(sent(&found), ("select * from (\nselect n from a\n) reylo_query where (n > $3 or n < $2 or n = $3) /*file='a.sql'*/".into(), vec![3, 7, 8]));
        let (sql, values) = sent(&sorted.limit(20).offset(40));
        assert!(sql.ends_with(") reylo_query where (n > $3 or n < $2 or n = $3) and (n is not null) order by n = $4 desc, n limit $5 offset $6 /*file='a.sql'*/"), "{sql}");
        assert_eq!(values, [3, 7, 8, 9, 20, 40]);
        // A count has no use for a sort, and none of a page.
        let count = sorted.count();
        assert_eq!(count.sql(), "select count(*) as reylo_count from (\nselect n from a\n) reylo_query where (n > $3 or n < $2 or n = $3) and (n is not null) /*file='a.sql'*/");
        assert_eq!(count.arguments().unwrap(), [3, 7, 8]);
        assert!(count.refused().is_none() && sorted.limit(1).count().refused().is_some() && sorted.offset(0).count().refused().is_some());
    }

    #[test]
    fn a_page_is_written_as_each_database_takes_one() {
        fn pages<D: for<'q> Lists<Arguments<'q> = Vec<i64>>>(all: List<D, Vec<i64>, ()>) -> Vec<String>
        where
            Vec<i64>: Listed<D, Id = Of<1>>,
        {
            let sorted = all.__order_by(clause(&[], "n", vec![]));
            let pages = [all.limit(5), all.offset(6), all.limit(5).offset(6), sorted.limit(5), sorted.offset(6).limit(5), sorted.offset(6).limit(0)];
            pages.iter().map(sent).map(|(sql, values)| format!("{} {values:?}", sql.replace("\nselect n from a\n", "…").replace(" /*file='a.sql'*/", ""))).collect()
        }
        assert_eq!(pages::<Postgres>(List::__new(vec![3], ()))[..3], ["select * from (…) reylo_query limit $2 [3, 5]", "select * from (…) reylo_query offset $2 [3, 6]", "select * from (…) reylo_query limit $2 offset $3 [3, 5, 6]"]);
        assert_eq!(pages::<MySql>(List::__new(vec![3], ()))[..3], ["select * from (…) reylo_query limit ? [3, 5]", "select * from (…) reylo_query limit 18446744073709551615 offset ? [3, 6]", "select * from (…) reylo_query limit ? offset ? [3, 5, 6]"]);
        assert_eq!(pages::<Sqlite>(List::__new(vec![3], ()))[1..3], ["select * from (…) reylo_query limit -1 offset ?2 [3, 6]", "select * from (…) reylo_query limit ?2 offset ?3 [3, 5, 6]"]);
        assert_eq!(pages::<ClickHouse>(List::__new(vec![3], ()))[1..4], ["select * from (…) reylo_query offset {reylo_2:UInt64} [3, 6]", "select * from (…) reylo_query limit {reylo_2:UInt64} offset {reylo_3:UInt64} [3, 5, 6]", "select * from (…) reylo_query order by n limit {reylo_2:UInt64} [3, 5]"]);
        assert_eq!(pages::<SqlServer>(List::__new(vec![3], ())), [
            "with a as (select 1 as n) select top (@p_2) * from (…) reylo_query [3, 5]",
            "with a as (select 1 as n) select * from (…) reylo_query order by (select null) offset @p_2 rows [3, 6]",
            "with a as (select 1 as n) select * from (…) reylo_query order by (select null) offset @p_3 rows fetch next @p_2 rows only [3, 5, 6]",
            "with a as (select 1 as n) select top (@p_2) * from (…) reylo_query order by n [3, 5]",
            "with a as (select 1 as n) select * from (…) reylo_query order by n offset @p_3 rows fetch next @p_2 rows only [3, 5, 6]",
            "with a as (select 1 as n) select top (@p_2) * from (…) reylo_query order by n [3, 0]",
        ]);
    }
}
