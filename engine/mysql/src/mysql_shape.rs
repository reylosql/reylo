//! MySQL's JSON constructors as nested shapes, the way the Postgres engine's `jsonshape` reads Postgres's:
//! the constructor's value expressions are selected as real columns of a synthesized statement
//! over the constructor's own `FROM`, and the server's prepare types them, with the join's own
//! nullability. Recognised: `json_object(k, v, …)`, `json_array(v, …)`, `json_arrayagg(x)`, `json_objectagg(k, x)`,
//! `coalesce` / `ifnull` guarding a `json_arrayagg` with an empty array (`json_array()`, `cast('[]' as json)`)
//! or a `json_objectagg` with an empty object (`json_object()`, `cast('{}' as json)`),
//! `cast(… as json)`, a scalar subquery around any of them, and a `CASE`, an `IF`, a `coalesce` or an
//! `ifnull` whose every value that is not NULL is one of them ([`Shape::Choice`]). A probe keeps the statement's `?`
//! where they are: a prepare binds nothing, and the server types a `?` from its context there too.
//!
//! The server types a truth value (`a = b`, `x is null`) as an integer, and writes it into a JSON
//! document as `true` or `false` where the document's function reads the comparison itself, and as 1 or 0
//! where it reads a copy: a column of the temporary table an aggregate, a window function
//! or SQL_BUFFER_RESULT is computed through, a subquery's result, or what passes one through
//! (`coalesce(a = b, false)`); measured on 8.4, `json_object('t', id = 1, 'm', max(n))` holds `"t": 1`.
//! Either way it is the boolean a result column of it is, and a client reads both.
//!
//! The same probes repair one pessimism of the server's own flags (measured on 8.4): a correlated
//! ungrouped aggregate subquery in the select list marks every outer column and the subquery
//! itself nullable, while a GROUP BY, an EXISTS or a `limit 1` subquery leave them alone. So a
//! scalar subquery item is planned like a constructor (its item prepared over its own `FROM`,
//! kept only when the subquery is exactly one row), and [`outer_probe`] prepares the statement
//! without its subquery items; a column is NOT NULL when either prepare says so.

use crate::schema_type::JsonStep;
use crate::shape::{Probe, Shape};
use syntax::mysql::ast::{self, DataType, Expr, FunctionArg, FunctionArgExpr, FunctionArguments, Query, SelectItem, SetExpr, TableFactor, TableWithJoins, Value};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

/// The columns of the tables a statement names, by the table's name as the statement writes it,
/// each column in lower case, which is how MySQL compares a column name. What says whose an
/// aggregate in a scalar subquery is ([`Builder::owns`]).
pub type Columns = HashMap<String, HashSet<String>>;

#[derive(Debug, Default)]
pub struct Plan {
    /// Each projection item's place in the select list → its shape, in that order. The item's
    /// place, not its alias, says which result column it is ([`crate::analysis::places`]): two
    /// columns may share a name, and a `*` before it moves it.
    pub columns: Vec<(usize, Shape)>,
    pub probes: Vec<Probe>,
    /// The probes that ask for values of several select items.
    pub shared: Vec<usize>,
    /// The leaves (probe, index) whose expression is a truth value ([`truths`]): MySQL types a comparison as
    /// an integer.
    pub truths: Vec<(usize, usize)>,
    /// The leaves that are an aggregate of the statement's own, as NULL as its argument where every
    /// group holds a row ([`crate::mysql_nulls::grouped_aggregate`]), each with the aggregate: the
    /// server flags it nullable all the same ([`Plan::asking`]).
    pub aggregates: Vec<((usize, usize), Expr)>,
    /// The probes whose values stand in a branch of a CASE or an IF, by place, whose WHERE is what holds of a
    /// row that takes it ([`crate::mysql_branches`]), each with the same one without it, for where the server
    /// takes it in neither form: a test may read a query around it, by a name the wider form reads as two
    /// columns.
    pub plain: Vec<(usize, Probe)>,
    /// Per probe of values, the WHERE of the query they stand in, which no probe asks for: it leaves out some
    /// of the values an expression is one of. A probe's wider form, whose FROM is that of the queries around it
    /// too, reads only what is certain to name its own tables there ([`qualified`]).
    pub tested: Vec<Option<Expr>>,
    /// The leaves found never NULL, whatever the server flags them.
    pub never_null: HashSet<(usize, usize)>,
    /// The leaves that are a call as NULL as its argument ([`crate::mysql_nulls::followed`], and an
    /// aggregate over a window that holds the row, [`crate::mysql_nulls::windowed`]), each with the leaf
    /// of that argument, a column.
    pub follows: Vec<((usize, usize), (usize, usize))>,
    /// The tables whose columns the plan needed and `columns` did not have: with them it may
    /// read a subquery's aggregate over a bare column as the subquery's own. The probes do not
    /// depend on the answer.
    pub wanted: Vec<String>,
    /// The leaves that read a member of a JSON column ([`member`]), each with the read: what the
    /// column's CHECK holds at the member types the leaf.
    pub members: Vec<((usize, usize), Member)>,
    /// The select items that are such a read themselves, by place, each with whether the statement
    /// may hand back NULL for it whatever the read finds: in a ROLLUP's super-aggregate row, or over
    /// no rows beside an aggregate.
    pub member_items: Vec<(usize, Member, bool)>,
    /// The tables each probe of the columns those reads read ([`Builder::read`]) may read them from
    /// ([`tables_read`]): the last probes, one list each, in order.
    pub sources: Vec<Vec<String>>,
}

/// A read of a JSON column's member at a path ([`member`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    /// The column, as a probe of the plan's and its place there ([`Plan::sources`]).
    pub column: (usize, usize),
    pub steps: Vec<JsonStep>,
    /// Whether the read unquotes what it finds (`->>`, `json_unquote`), which gives text.
    pub text: bool,
}

impl Plan {
    /// The statement with the aggregates of the JSON it builds selected beside its own columns, so
    /// that what is asked of those says the same of them, and how many columns come before them:
    /// none where a wildcard hides their places, which nothing is asked of then. The statement
    /// itself where its JSON has no such aggregate.
    pub fn asking<'q>(&self, q: &'q Query) -> (Cow<'q, Query>, usize) {
        let own = q.body.as_select().map_or(0, |s| s.projection.len());
        if self.aggregates.is_empty() {
            return (Cow::Borrowed(q), own);
        }
        let mut asking = q.clone();
        let SetExpr::Select(select) = asking.body.as_mut() else { return (Cow::Borrowed(q), own) };
        if select.projection.iter().any(|i| matches!(i, SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..))) {
            select.projection.clear();
        }
        let own = select.projection.len();
        select.projection.extend(self.aggregates.iter().map(|(_, e)| SelectItem::UnnamedExpr(e.clone())));
        (Cow::Owned(asking), own)
    }

    /// The plan without its member reads and the probes of their columns, which come last.
    pub fn without_members(&mut self) {
        self.probes.truncate(self.probes.len() - self.sources.len());
        self.members.clear();
        self.member_items.clear();
        self.sources.clear();
    }
}

/// Read one statement's JSON constructors; the probes come back as text for the build to prepare.
pub fn plan(q: &Query, columns: &Columns) -> Plan {
    planned(q, columns, false).unwrap_or_default()
}

/// [`plan`] with no probe shared by two select items, for a statement the server refused such a
/// probe of: a value it doesn't prepare outside the statement then costs no other column its type.
pub fn plan_apart(q: &Query, columns: &Columns) -> Plan {
    planned(q, columns, true).unwrap_or_default()
}

/// Whether a query may aggregate with no GROUP BY, and so return its one row over no rows
/// ([`Builder::over_no_rows`]), by the columns of the tables it reads, which `ask` gives where its text does not
/// say whose each aggregate in it is.
pub(crate) fn may_total(q: &Query, ask: impl FnOnce(&[String]) -> Option<Columns>) -> Option<bool> {
    let SetExpr::Select(select) = q.body.as_ref() else { return Some(false) };
    let may = |columns: &Columns| {
        let mut b = Builder::over(q, select, columns, false);
        b.over_no_rows(0, q);
        (b.rowless.contains(&0), b.wanted)
    };
    Some(match may(&Columns::new()) {
        (true, wanted) if !wanted.is_empty() => may(&ask(&wanted)?).0,
        (may, _) => may,
    })
}

/// Whether one of the tables a query reads has a column of a name, by the columns `ask` gives of those its text does
/// not list.
pub(crate) fn reads_column(q: &Query, name: &str, ask: impl FnOnce(&[String]) -> Option<Columns>) -> Option<bool> {
    let SetExpr::Select(select) = q.body.as_ref() else { return Some(false) };
    let has = |columns: &Columns| {
        let mut b = Builder::over(q, select, columns, false);
        let tables = b.tables(&select.from);
        (matches!(b.holds(&[name.to_string()], &tables), Holds::Yes { .. }), b.wanted)
    };
    Some(match has(&Columns::new()) {
        (false, wanted) if !wanted.is_empty() => has(&ask(&wanted)?).0,
        (has, _) => has,
    })
}

/// A statement's plan, its select items `apart` or not.
fn planned(q: &Query, columns: &Columns, apart: bool) -> Option<Plan> {
    let SetExpr::Select(select) = q.body.as_ref() else { return None };
    // A probe of a statement read materialized is read so too ([`crate::mysql_derived`]).
    let hint = if crate::mysql_derived::is_materialized(q) { crate::mysql_derived::hint() } else { String::new() };
    let mut b = Builder::over(q, select, columns, apart);
    b.over_no_rows(0, q);
    let mut columns = Vec::new();
    for (place, item) in select.projection.iter().enumerate() {
        // The server names an unaliased expression by its text, which no build reproduces
        // reliably, and the result refuses a name that is no identifier: only an aliased
        // constructor has a shape.
        let SelectItem::ExprWithAlias { expr, .. } = item else { continue };
        b.place = place;
        // An item that reads a member of a JSON column is a column of the statement's own, which
        // its prepare types: only the JSON column it reads is asked for.
        if let Some(read) = member(expr) {
            let nulled = b.rolled_up() || (b.nulled_over_no_rows(0) && crate::mysql::reads_row(expr, b.columns));
            if let Some(read) = b.read(read) {
                b.member_items.push((place, read, nulled));
            }
            continue;
        }
        let kind = core(expr);
        let guard = guards_column(expr);
        let subquery = matches!(expr, Expr::Subquery(_));
        if kind.is_none() && !subquery && !guard {
            continue;
        }
        // An item read as a constructor only for the choices in it, whose values do not all build,
        // is one value, which nothing plans.
        let Some(shape) = b.attempt(|b| Some(b.walk(expr)).filter(|shape| if guard { chooses(shape) } else { kind != Some(Core::Choice) || subquery || builds(shape) })) else { continue };
        if shape != Shape::Unknown {
            columns.push((place, shape));
        }
    }
    let sources = b.sources_kept(&columns);
    let after = |d: &Draft, given: bool| {
        let group = b.groups.get(&d.ctx).filter(|_| d.grouped).map_or(&[][..], Vec::as_slice);
        let given = crate::mysql_branches::all(d.given.iter().cloned()).filter(|_| given && !d.from.is_empty());
        format!("{}{}{}", given.map(|given| format!(" WHERE {given}")).unwrap_or_default(), group_text(group), window_text(&d.windows, &d.items))
    };
    let wider = |d: &Draft, from: &[TableWithJoins], given: bool| match &d.wrap {
        Some(w) => wrapped_text(w, &hint, &d.items, from, &after(d, given)),
        None => text(&d.with, &hint, &d.items, from, &after(d, given)),
    };
    let probe = |d: &Draft, given: bool| Probe { sql: text(&d.with, &hint, &d.items, &d.from, &after(d, given)), wider: d.wider.as_ref().map(|f| wider(d, f, given)) };
    let mut probes: Vec<Probe> = b.drafts.iter().map(|d| probe(d, true)).collect();
    probes.extend(sources.iter().map(|(d, _)| Probe { sql: text("", &hint, &d.items, &d.from, ""), wider: d.wider.as_ref().map(|f| text("", &hint, &d.items, f, "")) }));
    let shared = b.drafts.iter().enumerate().filter(|(_, d)| d.shared).map(|(i, _)| i).collect();
    let plain = b.drafts.iter().enumerate().filter(|(_, d)| !d.given.is_empty()).map(|(i, d)| (i, probe(d, false))).collect();
    let tested = b.drafts.iter().map(|d| d.tested.clone()).collect();
    b.wanted.sort_unstable();
    b.wanted.dedup();
    let sources = sources.into_iter().map(|(_, tables)| tables).collect();
    Some(Plan { columns, probes, shared, truths: b.truths, aggregates: b.aggregates, plain, tested, never_null: HashSet::new(), follows: b.follows, wanted: b.wanted, members: b.members, member_items: b.member_items, sources })
}

/// The GROUP BY the probe of a query's own expressions outside an aggregate's arguments carries:
/// a plain one's, or none for a query that aggregates without one. A GROUP BY that may name a
/// column of the select list ([`names_output`]) would name one of the probe's own, so it is none a
/// probe can carry, and neither is one WITH ROLLUP, which nulls what it groups by.
fn group_of(select: &ast::Select) -> Option<Vec<Expr>> {
    let ast::GroupByExpr::Expressions(exprs, _) = &select.group_by else { return None };
    if !exprs.is_empty() {
        return (crate::mysql_nulls::grouped(&select.group_by) && !exprs.iter().any(|g| names_output(g, &select.projection))).then(|| exprs.clone());
    }
    select.projection.iter().any(|i| matches!(i, SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } if crate::mysql::has_aggregate(e))).then(Vec::new)
}

/// Whether a GROUP BY item may name a column of the select list rather than an expression over
/// the FROM: a position ([`crate::mysql::output_position`]), or a bare name that is an alias of
/// the select list. MySQL takes a bare name for a column of the FROM first, which the planning
/// cannot see, so a name that is both counts too: it only leaves the probe without the GROUP BY.
fn names_output(item: &Expr, projection: &[SelectItem]) -> bool {
    if crate::mysql::output_position(item).is_some() {
        return true;
    }
    match crate::mysql::as_parsed(item) {
        Expr::Identifier(name) => projection.iter().any(|i| matches!(i, SelectItem::ExprWithAlias { alias, .. } if alias.value.eq_ignore_ascii_case(&name.value))),
        _ => false,
    }
}

/// A WITH query in scope: its name as written, and the names of its columns.
struct Cte {
    name: String,
    columns: HashSet<String>,
}

/// A query's own WITH queries.
fn with_names(q: &Query) -> Vec<Cte> {
    q.with.iter().flat_map(|w| w.cte_tables.iter().map(|c| Cte { name: c.alias.name.value.clone(), columns: output_columns(&c.query, &c.alias.columns) })).collect()
}

/// The names, in lower case, of the columns of a derived table or a WITH query that are certain:
/// its column list, or else each item of its (first) select list that is a column or has an
/// alias. An item named by its expression's text, and a wildcard, are left out, which only
/// leaves a read of them unproven.
pub(crate) fn output_columns(q: &Query, list: &[ast::TableAliasColumnDef]) -> HashSet<String> {
    if !list.is_empty() {
        return list.iter().map(|c| c.name.value.to_ascii_lowercase()).collect();
    }
    let mut body = q.body.as_ref();
    let select = loop {
        match body {
            SetExpr::Select(select) => break select,
            SetExpr::Query(q) => body = q.body.as_ref(),
            SetExpr::SetOperation { left, .. } => body = left.as_ref(),
            _ => return HashSet::new(),
        }
    };
    select
        .projection
        .iter()
        .filter_map(|item| match item {
            SelectItem::ExprWithAlias { alias, .. } => Some(&alias.value),
            SelectItem::UnnamedExpr(Expr::Identifier(i)) => Some(&i.value),
            SelectItem::UnnamedExpr(Expr::CompoundIdentifier(parts)) => parts.last().map(|p| &p.value),
            _ => None,
        })
        .map(|name| name.to_ascii_lowercase())
        .collect()
}

/// Where the columns of a table in a FROM are known.
enum Source {
    /// The catalog's table of this name.
    Catalog(String),
    /// A derived table's or a WITH query's, in lower case.
    Columns(HashSet<String>),
    Unknown,
}

/// A table of a FROM ([`Builder::tables`]).
struct FromTable {
    /// The name that qualifies its columns.
    qualifier: String,
    source: Source,
    /// Whether its rows may hold a value read of a query around the FROM's, as a derived table's or a
    /// subquery's WITH query's may.
    computed: bool,
}

/// Whether a FROM has a column ([`Builder::holds`]).
enum Holds {
    /// One of its tables does, whose rows may be computed ([`FromTable::computed`]) or not.
    Yes { computed: bool },
    Maybe,
    No,
}

/// The statement without its subquery items, and the projection indexes it keeps: prepared, it
/// reports the outer columns' flags free of the subquery's pessimism. A GROUP BY position names
/// the item it named, at its place among those kept, since under a ROLLUP the column it names is
/// the one its summary rows null. `None` when nothing would change, a wildcard makes the positions
/// unreadable, or a GROUP BY position names a subquery item.
pub fn outer_probe(q: &Query) -> Option<(String, Vec<usize>)> {
    let SetExpr::Select(select) = q.body.as_ref() else { return None };
    if select.projection.iter().any(|i| matches!(i, SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..))) {
        return None;
    }
    let kept: Vec<usize> = select
        .projection
        .iter()
        .enumerate()
        .filter(|(_, item)| match item {
            SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => !contains_subquery(e),
            _ => true,
        })
        .map(|(i, _)| i)
        .collect();
    if kept.is_empty() || kept.len() == select.projection.len() {
        return None;
    }
    let mut probe = (**select).clone();
    probe.projection = kept.iter().map(|&i| select.projection[i].clone()).collect();
    if let ast::GroupByExpr::Expressions(exprs, _) = &mut probe.group_by {
        for g in exprs {
            if let Some(n) = crate::mysql::output_position(g) {
                let at = kept.iter().position(|&i| i + 1 == n)?;
                *g = Expr::value(Value::Number((at + 1).to_string(), false));
            }
        }
    }
    let with = q.with.as_ref().map(|w| format!("{w} ")).unwrap_or_default();
    Some((format!("{with}{probe}"), kept))
}

/// The conditions a WHERE joins by AND that name every column they read with its table, and no other: a bare name
/// is the innermost query's that has it, which a FROM that holds two queries' tables does not say.
pub(crate) fn qualified(tested: &Expr) -> Option<Expr> {
    crate::mysql_branches::all(crate::mysql_keys::conjuncts(tested).into_iter().filter(|e| crate::mysql::reads_only(e, &mut |column| column.len() > 1)).cloned())
}

/// The columns an expression reads, each as its parts; false where the expression has a part this
/// does not read, a subquery among them, whose columns have a scope of their own.
fn references(e: &Expr, out: &mut Vec<Vec<String>>) -> bool {
    match e {
        Expr::Identifier(i) => {
            out.push(vec![i.value.clone()]);
            true
        }
        Expr::CompoundIdentifier(parts) => {
            out.push(parts.iter().map(|p| p.value.clone()).collect());
            true
        }
        Expr::Function(f) if f.over.is_none() && f.filter.is_none() && f.within_group.is_empty() => match &f.args {
            FunctionArguments::None => true,
            FunctionArguments::List(list) => {
                let mut whole = list.clauses.is_empty();
                for arg in &list.args {
                    whole &= match arg {
                        FunctionArg::Unnamed(FunctionArgExpr::Expr(x)) => references(x, out),
                        _ => false,
                    };
                }
                whole
            }
            FunctionArguments::Subquery(_) => false,
        },
        Expr::Function(_) | Expr::Subquery(_) | Expr::Exists { .. } | Expr::InSubquery { .. } => false,
        _ => crate::mysql::operands(e).is_some_and(|operands| operands.into_iter().fold(true, |whole, x| references(x, out) && whole)),
    }
}

/// Whether an expression holds a subquery anywhere the walk can see; what it cannot see counts as none, which only leaves that item in the probe.
fn contains_subquery(e: &Expr) -> bool {
    match e {
        Expr::Subquery(_) | Expr::Exists { .. } | Expr::InSubquery { .. } => true,
        Expr::Function(f) => args(f).is_some_and(|a| a.iter().any(|x| contains_subquery(x))),
        _ => crate::mysql::operands(e).is_some_and(|operands| operands.into_iter().any(contains_subquery)),
    }
}

/// The WITH queries of every level from the statement down to the innermost, as the one WITH a
/// probe of the innermost level starts with; empty where no level has one. The levels cannot be
/// nested as the statement nests them: MySQL hides an outer WITH inside a parenthesized query
/// that has a WITH of its own (measured on 8.4). One list reads each name as the levels do, the
/// outermost first: the server refuses a name listed twice, and a WITH query never reads one
/// listed after it, with RECURSIVE or without. RECURSIVE alone, which one list takes for every
/// query if any level has it, could change a reading: a query of a level without it that names
/// itself reads a table or an outer level's query, and with it would read itself. `None` then.
fn carried(levels: &[Level]) -> Option<String> {
    let withs: Vec<&ast::With> = levels.iter().filter_map(|l| l.with.as_ref()).collect();
    let Some(first) = withs.first() else { return Some(String::new()) };
    let recursive = withs.iter().any(|w| w.recursive);
    if recursive && withs.iter().filter(|w| !w.recursive).flat_map(|w| &w.cte_tables).any(|c| mentions(&c.query.to_string(), std::slice::from_ref(&c.alias.name.value))) {
        return None;
    }
    let cte_tables = withs.iter().flat_map(|w| w.cte_tables.iter().cloned()).collect();
    Some(format!("{} ", ast::With { with_token: first.with_token.clone(), recursive, cte_tables }))
}

/// Whether a text has a word that is one of `names`, in any case, quoted or not; true where a
/// comment in it is left open.
fn mentions(text: &str, names: &[String]) -> bool {
    let (lexemes, _, stop) = syntax::mysql::scan::lexemes(text, syntax::mysql::Options::default());
    if stop.is_some() {
        return true;
    }
    lexemes.iter().any(|l| {
        let token = &text[l.start as usize..l.end as usize];
        let word = match token.strip_prefix('`').and_then(|t| t.strip_suffix('`')) {
            Some(quoted) => quoted.replace("``", "`"),
            None if token.starts_with(|c: char| c.is_alphabetic() || c == '_' || c == '$') => token.to_string(),
            None => return false,
        };
        names.iter().any(|n| n.eq_ignore_ascii_case(&word))
    })
}

/// The alias of the derived table [`wrapped_text`] reads its columns from.
pub(crate) const WRAPPED: &str = "reylo_probe";

/// `SELECT reylo_probe.* FROM <around>, LATERAL (SELECT <items> FROM <from>) AS reylo_probe`: a
/// probe whose FROM reads the tables of `around` as a subquery reads a query around it. Each item
/// is named by its position, since a derived table's columns need names of their own.
fn wrapped_text(wrap: &Wrap, hint: &str, items: &[Expr], wider: &[TableWithJoins], after: &str) -> String {
    let (around, from) = wider.split_at(wrap.at);
    let items: Vec<String> = items.iter().enumerate().map(|(i, e)| format!("{e} AS a{i}")).collect();
    let from: Vec<String> = from.iter().map(|f| f.to_string()).collect();
    let mut tables: Vec<String> = around.iter().map(|f| f.to_string()).collect();
    tables.push(format!("LATERAL ({}SELECT {} FROM {}{after}) AS {WRAPPED}", wrap.inner_with, items.join(", "), from.join(", ")));
    format!("{}SELECT {hint}{WRAPPED}.* FROM {}", wrap.with, tables.join(", "))
}

/// A FROM entry with every derived table in it, joins followed, made LATERAL: it then reads the
/// tables left of it as it read the queries around it, where a name it means is found the same
/// way. A name the probe would find twice, a table of the same alias or a column two of them
/// have, fails it rather than reading another.
fn lateral(mut t: TableWithJoins) -> TableWithJoins {
    fn factor(f: &mut TableFactor) {
        match f {
            TableFactor::Derived { lateral, .. } => *lateral = true,
            TableFactor::NestedJoin { table_with_joins, .. } => **table_with_joins = lateral((**table_with_joins).clone()),
            _ => {}
        }
    }
    factor(&mut t.relation);
    t.joins.iter_mut().for_each(|j| factor(&mut j.relation));
    t
}

/// Whether a FROM entry has a join whose ON reads a table no join of the entry holds: one of a
/// query around it, as MySQL reads a name the join does not have. A name in a subquery of the ON
/// is that subquery's own to find.
fn correlated_on(t: &TableWithJoins) -> bool {
    fn tables(t: &TableWithJoins, names: &mut Vec<String>, ons: &mut Vec<Expr>) {
        for f in std::iter::once(&t.relation).chain(t.joins.iter().map(|j| &j.relation)) {
            match f {
                TableFactor::Table { name, alias, .. } => names.extend(alias.as_ref().map(|a| a.name.value.clone()).or_else(|| match name.0.last() {
                    Some(ast::ObjectNamePart::Identifier(i)) => Some(i.value.clone()),
                    _ => None,
                })),
                TableFactor::NestedJoin { table_with_joins, alias } => {
                    names.extend(alias.as_ref().map(|a| a.name.value.clone()));
                    tables(table_with_joins, names, ons);
                }
                TableFactor::Derived { alias, .. } | TableFactor::JsonTable { alias, .. } => names.extend(alias.as_ref().map(|a| a.name.value.clone())),
                _ => {}
            }
        }
        for j in &t.joins {
            use ast::{JoinConstraint, JoinOperator as J};
            let constraint = match &j.join_operator {
                J::Join(c) | J::Inner(c) | J::Left(c) | J::LeftOuter(c) | J::Right(c) | J::RightOuter(c) | J::StraightJoin(c) => Some(c),
                _ => None,
            };
            if let Some(JoinConstraint::On(on)) = constraint {
                ons.push(on.clone());
            }
        }
    }
    fn qualifiers(e: &Expr, out: &mut Vec<String>) {
        match e {
            Expr::CompoundIdentifier(parts) if parts.len() >= 2 => out.push(parts[parts.len() - 2].value.clone()),
            Expr::Function(f) => args(f).into_iter().flatten().for_each(|x| qualifiers(x, out)),
            _ => crate::mysql::operands(e).into_iter().flatten().for_each(|x| qualifiers(x, out)),
        }
    }
    let (mut names, mut ons) = (Vec::new(), Vec::new());
    tables(t, &mut names, &mut ons);
    let mut read = Vec::new();
    ons.iter().for_each(|on| qualifiers(on, &mut read));
    read.iter().any(|q| !names.iter().any(|n| n.eq_ignore_ascii_case(q)))
}

/// `SELECT <items> FROM <from>`, with the clauses that come `after`.
fn text(with: &str, hint: &str, items: &[Expr], from: &[TableWithJoins], after: &str) -> String {
    let items: Vec<String> = items.iter().map(|e| e.to_string()).collect();
    if from.is_empty() {
        format!("{with}SELECT {hint}{}{after}", items.join(", "))
    } else {
        let from: Vec<String> = from.iter().map(|f| f.to_string()).collect();
        format!("{with}SELECT {hint}{} FROM {}{after}", items.join(", "), from.join(", "))
    }
}

/// ` GROUP BY <group>`, or nothing for no GROUP BY.
fn group_text(group: &[Expr]) -> String {
    if group.is_empty() {
        return String::new();
    }
    format!(" GROUP BY {}", group.iter().map(|e| e.to_string()).collect::<Vec<_>>().join(", "))
}

/// ` WINDOW <windows>`: the definitions of a query's clause that the items' calls name, and those that
/// these copy. Nothing where they name none. Another definition may aggregate, or bind a parameter.
fn window_text(windows: &[ast::NamedWindowDefinition], items: &[Expr]) -> String {
    if windows.is_empty() {
        return String::new();
    }
    let mut names = Vec::new();
    items.iter().for_each(|e| windows_named(e, &mut names));
    let mut kept: Vec<&ast::NamedWindowDefinition> = Vec::new();
    while let Some(name) = names.pop() {
        let Some(found) = windows.iter().find(|w| w.0.value.eq_ignore_ascii_case(&name.value)) else { continue };
        if !kept.contains(&found) {
            kept.push(found);
            names.extend(match &found.1 {
                ast::NamedWindowExpr::NamedWindow(name) => Some(name),
                ast::NamedWindowExpr::WindowSpec(spec) => spec.window_name.as_ref(),
            });
        }
    }
    if kept.is_empty() {
        return String::new();
    }
    format!(" WINDOW {}", windows.iter().filter(|w| kept.contains(w)).map(|w| w.to_string()).collect::<Vec<_>>().join(", "))
}

/// The windows an expression's calls name of its query's WINDOW clause: `OVER w`, or a copy of one,
/// `OVER (w …)`. A subquery in it names its own.
fn windows_named<'e>(e: &'e Expr, out: &mut Vec<&'e ast::Ident>) {
    let Expr::Function(f) = e else {
        return crate::mysql::operands(e).into_iter().flatten().for_each(|part| windows_named(part, out));
    };
    out.extend(match &f.over {
        Some(ast::WindowType::NamedWindow(name)) => Some(name),
        Some(ast::WindowType::WindowSpec(spec)) => spec.window_name.as_ref(),
        None => None,
    });
    crate::mysql::call_args(f).0.into_iter().for_each(|arg| windows_named(arg, out));
}

/// One query the builder stands in: the statement, or a scalar subquery inside it.
#[derive(Clone)]
struct Level {
    /// An id of its own, so two sibling subqueries at one depth do not pool their columns into
    /// one probe.
    ctx: usize,
    from: Vec<TableWithJoins>,
    /// The query's own WITH, which its FROM and its items may read.
    with: Option<ast::With>,
    /// The query's WINDOW clause, which an OVER clause of its own SELECT names windows of.
    windows: Vec<ast::NamedWindowDefinition>,
    /// The query's WHERE, which every row its values are read from passed.
    tested: Option<Expr>,
    /// What holds of its row in each branch of a CASE or an IF the walk stands in.
    given: Vec<Expr>,
}

struct Builder<'a> {
    /// The queries in scope, outermost first.
    stack: Vec<Level>,
    columns: &'a Columns,
    /// The WITH queries in scope where the builder stands, whose names are no tables'.
    ctes: Vec<Cte>,
    /// The WITH queries of the statement MySQL may read otherwise where they are read
    /// ([`crate::mysql_derived::rebound`]), whose columns are not followed.
    rebound: crate::mysql_derived::Rebound,
    wanted: Vec<String>,
    next_ctx: usize,
    drafts: Vec<Draft>,
    truths: Vec<(usize, usize)>,
    aggregates: Vec<((usize, usize), Expr)>,
    follows: Vec<((usize, usize), (usize, usize))>,
    /// The leaves that read a member of a JSON column, and the select items that are such a read
    /// ([`Plan::members`], [`Plan::member_items`]), each column a place in `sources`.
    members: Vec<((usize, usize), Member)>,
    member_items: Vec<(usize, Member, bool)>,
    /// Per query, the probe of the columns its member reads read: bare columns over tables alone,
    /// whose prepare names each column's own table and name, which the column's CHECK is found by
    /// ([`crate::mysql`]'s `documents`). These are planned apart from the probes of values, whose
    /// items they change nothing of, and asked after them ([`Builder::sources_kept`]).
    sources: Vec<Draft>,
    /// Whether the function that writes the value now walked has an aggregate or a window function among
    /// its arguments, so that the server copies each argument that holds neither before it writes any.
    split: bool,
    /// Whether every group the statement's own aggregates read holds a row
    /// ([`crate::mysql_nulls::input`]).
    has_rows: bool,
    /// For each query that groups or aggregates, by its context id, its GROUP BY (empty for one
    /// that only aggregates): what the probe of its own expressions outside an aggregate carries.
    /// The statement's is context 0's, and a scalar subquery's its own ([`Builder::subquery_group`]).
    groups: HashMap<usize, Vec<Expr>>,
    /// How many aggregates of the query the walk stands in it is inside the arguments of.
    in_aggregate: usize,
    /// How many of those are window calls, whose arguments read the query's grouped rows, as the
    /// select list does ([`Builder::reads_grouped_rows`]).
    in_window: usize,
    /// How many of the queries in scope group WITH ROLLUP, whose super-aggregate rows hold NULL
    /// in every column they group by, which a subquery reading the row reads too: a value read
    /// outside an aggregate's arguments may be NULL there, whatever its probe says.
    rolled: usize,
    /// The context ids of the queries that group WITH ROLLUP. An aggregate of such a query reads
    /// its rows before they are grouped, which its super-aggregate rows null nothing of; a column
    /// of a query around it that rolls up is NULL in that query's super-aggregate row all the same.
    rollups: HashSet<usize>,
    /// The context ids of the queries that may aggregate with no GROUP BY ([`Builder::over_no_rows`]),
    /// which return their one row over no rows too: a value that reads the row outside every
    /// aggregate's call ([`crate::mysql::reads_row`]) is NULL there, which its probe, with no
    /// aggregate of its own, never shows.
    rowless: HashSet<usize>,
    /// Of those, the ones that surely aggregate: a call outside every window's, which a window
    /// call's arguments read the one row of too ([`Builder::nulled_over_no_rows`]).
    aggregated: HashSet<usize>,
    /// The context ids of the queries inside the statement whose row a subquery the walk stands in
    /// reads where it is NULL over no rows ([`Builder::nulled_over_no_rows`]): a value that may read a
    /// column of one ([`Builder::reads_rows_there`]) may be NULL there, whatever its probe says, even
    /// where the subquery itself returns a row.
    nulled_rows: Vec<usize>,
    /// How many more branches of a CASE or an IF are read by a probe of their own.
    branches: usize,
    /// What reads the value now walked.
    position: Position,
    /// Whether each select item has probes of its own ([`plan_apart`]), and the place of the one now
    /// walked.
    apart: bool,
    place: usize,
    /// Whether the walk stands in a `json_array`, a tuple of its values. Its values have probes of their
    /// own, so that what they are, or the server's refusal of one, changes nothing it says of the others.
    in_tuple: bool,
    /// Whether it stands in a value of a choice ([`Builder::choice`]), whose values have probes of their
    /// own for the same reason.
    in_choice: bool,
}

/// What reads a value the walk reaches, which decides how a guard around a constructor is read.
#[derive(Clone, Copy, PartialEq)]
enum Position {
    /// The statement's result, whose column type says whether the guard is still JSON.
    Column,
    /// A document a constructor writes, which holds the value by the type MySQL gives it.
    Document,
    /// A cast to JSON, which keeps a JSON value and parses a text.
    Cast,
}

struct Draft {
    ctx: usize,
    /// The WITH the probe starts with ([`carried`]).
    with: String,
    from: Vec<TableWithJoins>,
    /// The WINDOW clause of the query its values stand in, for those that name a window of it
    /// ([`window_text`]).
    windows: Vec<ast::NamedWindowDefinition>,
    /// Every enclosing `FROM`, outermost first, then this one, for a constructor whose `FROM`
    /// reads a correlated column; tried only when the narrow form fails to prepare.
    wider: Option<Vec<TableWithJoins>>,
    /// Where the wider form reads this `FROM` in a LATERAL derived table of its own
    /// ([`wrapped_text`]), so that what is around it is a query around it again.
    wrap: Option<Wrap>,
    /// The WHERE its values' rows passed ([`Level::tested`]): none where the probe reads its query in a derived
    /// table, outside which that WHERE names other columns.
    tested: Option<Expr>,
    /// What holds of the row its values are read from ([`Level::given`]).
    given: Vec<Expr>,
    /// Whether the probe carries its query's GROUP BY ([`Builder::groups`]).
    grouped: bool,
    /// Whether its values are aggregates a window call reads of the grouped rows ([`Builder::item`]).
    windowed: bool,
    /// Whether its values are of the query around a total ([`Builder::leaf`]), which the row a total returns
    /// over none holds too: that row passed no WHERE.
    around: bool,
    /// Whether it asks for the values of tuples ([`Builder::in_tuple`]) or of choices ([`Builder::in_choice`]).
    in_tuple: bool,
    in_choice: bool,
    /// The place of the select item it was begun for, and whether another's values joined it.
    place: usize,
    shared: bool,
    items: Vec<Expr>,
}

/// How [`wrapped_text`] reads a `FROM` in a derived table of its own: where in the wider form it
/// begins, the WITH the probe starts with, and the one the derived table does.
struct Wrap {
    at: usize,
    with: String,
    inner_with: String,
}

/// Where the plan stood at one point of the walk ([`Builder::mark`]): each draft's number of values
/// and whether another select item's had joined it, and how long each list of leaves was, whose
/// entries name a draft's values.
struct Mark {
    items: Vec<(usize, bool)>,
    leaves: [usize; 4],
}

impl<'a> Builder<'a> {
    /// Where a statement's plan starts, its select items `apart` or not ([`plan_apart`]).
    fn over(q: &Query, select: &ast::Select, columns: &'a Columns, apart: bool) -> Builder<'a> {
        let has_rows = crate::mysql_nulls::input(select).rows;
        let top = Level { ctx: 0, from: select.from.clone(), with: q.with.clone(), windows: select.named_window.clone(), tested: select.selection.clone(), given: Vec::new() };
        // A statement that groups or aggregates keeps every expression of its select list outside an
        // aggregate's arguments valid under its GROUP BY, which a probe of them carries ([`group_of`]).
        let groups = group_of(select).into_iter().map(|g| (0, g)).collect();
        let rolled = usize::from(crate::mysql_nulls::rolls_up(&select.group_by));
        Builder { stack: vec![top], columns, ctes: with_names(q), rebound: crate::mysql_derived::rebound(q), wanted: Vec::new(), next_ctx: 0, drafts: Vec::new(), truths: Vec::new(), aggregates: Vec::new(), follows: Vec::new(), members: Vec::new(), member_items: Vec::new(), sources: Vec::new(), split: false, has_rows, groups, in_aggregate: 0, in_window: 0, rolled, rollups: (rolled > 0).then_some(0).into_iter().collect(), rowless: HashSet::new(), aggregated: HashSet::new(), nulled_rows: Vec::new(), branches: crate::mysql_branches::MAX, position: Position::Column, apart, in_tuple: false, in_choice: false, place: 0 }
    }

    /// Whether an aggregate call in the select list of a subquery over `from` is that subquery's
    /// own, for certain. An aggregate belongs to the innermost query one of the columns it reads
    /// comes from, so one over columns of an outer query alone is that query's, and the subquery
    /// is then a row per row of its FROM: NULL as a scalar where that is empty. The call is the
    /// subquery's when it reads no column, a column qualified with the name of one of the FROM's
    /// tables (a derived table's alias too), or a bare column one of those tables has: a table's
    /// by the catalog (`columns`), a derived table's or a WITH query's by the names its select
    /// list or its column list gives. Everything else proves nothing: a table of another schema,
    /// an alias with a column list on a table, a qualifier in another case than the alias, a
    /// column a derived table selects by an expression's text or a wildcard, and a call with a
    /// part this does not read, unless it reads a column of the FROM beside it.
    fn owns(&mut self, f: &ast::Function, from: &[TableWithJoins]) -> bool {
        let mut reads: Vec<Vec<String>> = Vec::new();
        let mut whole = f.filter.is_none() && f.within_group.is_empty();
        match &f.args {
            FunctionArguments::None => {}
            FunctionArguments::List(list) => {
                whole &= list.clauses.is_empty();
                for arg in &list.args {
                    match arg {
                        FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => whole &= references(e, &mut reads),
                        // `count(*)` reads no column.
                        FunctionArg::Unnamed(FunctionArgExpr::Wildcard) => {}
                        _ => whole = false,
                    }
                }
            }
            FunctionArguments::Subquery(_) => whole = false,
        }
        let tables = self.tables(from);
        reads.iter().fold(false, |own, read| matches!(self.holds(read, &tables), Holds::Yes { .. }) || own) || (whole && reads.is_empty())
    }

    /// Whether each column an expression reads where the walk stands is certainly one of a row that is
    /// there: of the innermost query around it that has the column, no row of which is one over no
    /// rows ([`Builder::nulled_rows`]), nor computed of what such a query reads ([`FromTable::computed`]).
    fn reads_rows_there(&mut self, e: &Expr) -> bool {
        let levels: Vec<(bool, Vec<FromTable>)> = self.stack.iter().rev().map(|level| (self.nulled_rows.contains(&level.ctx), self.tables(&level.from))).collect();
        let there = crate::mysql::reads_only(e, &mut |column| {
            let column: Vec<String> = column.iter().map(|part| part.value.clone()).collect();
            for (nulled, tables) in &levels {
                match self.holds(&column, tables) {
                    Holds::Yes { computed } => return !computed && !nulled,
                    Holds::Maybe if *nulled || tables.iter().any(|t| t.computed) => return false,
                    Holds::Maybe | Holds::No => {}
                }
            }
            false
        });
        if !there {
            // What a derived table reads is certain once the catalog gives its tables' columns.
            let factors = self.stack.iter().flat_map(|level| &level.from).flat_map(|t| std::iter::once(&t.relation).chain(t.joins.iter().map(|j| &j.relation)));
            let derived = factors.filter_map(|factor| match factor {
                TableFactor::Derived { subquery, .. } => crate::mysql::table_names(&subquery.body.as_select()?.from),
                _ => None,
            });
            let unknown: Vec<String> = derived.flatten().filter(|t| !self.columns.contains_key(t)).collect();
            self.wanted.extend(unknown);
        }
        there
    }

    /// Whether one of the tables of a FROM has a column, given as its parts. A bare name a join may
    /// take from either side (`USING`), so any of the tables may compute it.
    fn holds(&mut self, column: &[String], tables: &[FromTable]) -> Holds {
        match column {
            [name] => {
                let name = name.to_ascii_lowercase();
                let (mut own, mut known) = (false, true);
                for table in tables {
                    match &table.source {
                        Source::Catalog(table) => match self.columns.get(table) {
                            Some(columns) => {
                                own |= columns.contains(&name);
                                known &= !columns.is_empty();
                            }
                            None => {
                                self.wanted.push(table.clone());
                                known = false;
                            }
                        },
                        Source::Columns(columns) => {
                            own |= columns.contains(&name);
                            known = false;
                        }
                        Source::Unknown => known = false,
                    }
                }
                match (own, known) {
                    (true, _) => Holds::Yes { computed: tables.iter().any(|t| t.computed) },
                    (false, true) => Holds::No,
                    (false, false) => Holds::Maybe,
                }
            }
            [qualifier, _] => match tables.iter().find(|t| t.qualifier == *qualifier) {
                Some(table) => Holds::Yes { computed: table.computed },
                // A server that folds names reads one spelled in another case.
                None if tables.iter().any(|t| t.qualifier.eq_ignore_ascii_case(qualifier)) => Holds::Maybe,
                None => Holds::No,
            },
            _ => Holds::Maybe,
        }
    }

    /// The tables of a FROM where the walk stands, those of its joins too.
    fn tables(&self, from: &[TableWithJoins]) -> Vec<FromTable> {
        let mut items: Vec<FromTable> = Vec::new();
        let mut factors: Vec<&TableFactor> = from.iter().flat_map(|t| std::iter::once(&t.relation).chain(t.joins.iter().map(|j| &j.relation))).collect();
        while let Some(factor) = factors.pop() {
            match factor {
                TableFactor::Table { name, alias, args: None, .. } => {
                    let (table, database) = match name.0.as_slice() {
                        [ast::ObjectNamePart::Identifier(i)] => (Some(i.value.clone()), None),
                        [ast::ObjectNamePart::Identifier(d), ast::ObjectNamePart::Identifier(i)] => (Some(i.value.clone()), Some(d.value.clone())),
                        _ => (None, None),
                    };
                    let listed = alias.as_ref().is_some_and(|a| !a.columns.is_empty());
                    // The statement's own WITH queries have no query around them.
                    let outermost = self.stack[0].with.as_ref().map_or(0, |w| w.cte_tables.len());
                    let mut computed = listed;
                    let source = match (&table, &database) {
                        (Some(_), _) if listed => Source::Unknown,
                        // A table of a database the statement names, which no WITH query hides.
                        (Some(t), Some(d)) => Source::Catalog(crate::mysql_names::of_database(d, t)),
                        // A WITH query hides a table of its name. Only the one named exactly as
                        // the reference names it is surely the one read: a name in another case
                        // may be a table where table names are compared as written.
                        (Some(t), None) => match crate::mysql_names::with_query(self.ctes.iter().map(|c| c.name.as_str()), t) {
                            crate::mysql_names::Reads::With(at) if !self.rebound.has(t) => {
                                computed = at >= outermost;
                                Source::Columns(self.ctes[at].columns.clone())
                            }
                            crate::mysql_names::Reads::With(_) | crate::mysql_names::Reads::Unknown => {
                                computed = true;
                                Source::Unknown
                            }
                            crate::mysql_names::Reads::Table => Source::Catalog(t.clone()),
                        },
                        (None, _) => Source::Unknown,
                    };
                    if let Some(qualifier) = alias.as_ref().map(|a| a.name.value.clone()).or(table) {
                        items.push(FromTable { qualifier, source, computed });
                    }
                }
                // A derived table's columns are the ones its select list names.
                TableFactor::Derived { subquery, alias: Some(alias), .. } => {
                    let source = Source::Columns(output_columns(subquery, &alias.columns));
                    items.push(FromTable { qualifier: alias.name.value.clone(), source, computed: !crate::mysql::uncorrelated(subquery, self.columns) });
                }
                // Over a NULL document `json_table` has no rows, so each it has is of one that is there.
                TableFactor::JsonTable { alias: Some(alias), .. } => items.push(FromTable { qualifier: alias.name.value.clone(), source: Source::Unknown, computed: false }),
                TableFactor::NestedJoin { table_with_joins, alias: None } => {
                    factors.push(&table_with_joins.relation);
                    factors.extend(table_with_joins.joins.iter().map(|j| &j.relation));
                }
                _ => {}
            }
        }
        items
    }

    /// Whether a value where the walk stands may be NULL in a super-aggregate row: a query in scope
    /// groups WITH ROLLUP, and the walk reads that query's grouped rows, or stands in a query inside
    /// it.
    fn rolled_up(&self) -> bool {
        let ctx = self.stack[self.stack.len() - 1].ctx;
        self.stack.iter().any(|l| self.rollups.contains(&l.ctx) && (l.ctx != ctx || self.reads_grouped_rows()))
    }

    /// Whether a value the walk reads in the query `ctx` is NULL in the one row that query returns over
    /// no rows ([`Builder::rowless`]): a window call's argument reads that row too, where it surely
    /// aggregates ([`Builder::aggregated`]); any other aggregate's reads rows that are there.
    fn nulled_over_no_rows(&self, ctx: usize) -> bool {
        match self.in_aggregate {
            0 => self.rowless.contains(&ctx),
            _ => self.reads_grouped_rows() && self.aggregated.contains(&ctx),
        }
    }

    /// Whether the walk reads its query's grouped rows, a ROLLUP's super-aggregate rows among them:
    /// outside the arguments of every aggregate but a window call's, which read the rows before they
    /// are grouped.
    fn reads_grouped_rows(&self) -> bool {
        self.in_aggregate == self.in_window
    }

    fn walk(&mut self, e: &Expr) -> Shape {
        let shape = self.build(e);
        // A query that groups WITH ROLLUP nulls each of its keys in its super-aggregate rows, and
        // any value the statement builds may be one: an object, a subquery, a fallback that is never
        // NULL itself (`ifnull(…, json_array())`). The server flags every such column nullable for
        // that reason. One that calls an aggregate or a window function of its own query can be no
        // key.
        let own = !crate::mysql::has_aggregate(e) && !calls_window(e);
        if own && (self.rolled_up() || self.copied_over_no_rows(e)) { force_nullable(shape) } else { shape }
    }

    /// Whether `e` is a copy ([`Builder::split`]) of a value that is not one for the whole statement,
    /// which the server takes from a row, and so is NULL where it returns its one row over no rows
    /// (measured on 8.0 and 8.4, through SQL_BUFFER_RESULT).
    fn copied_over_no_rows(&mut self, e: &Expr) -> bool {
        let ctx = self.stack[self.stack.len() - 1].ctx;
        self.split && self.nulled_over_no_rows(ctx) && (crate::mysql_keys::calls_unvouched(e) || (crate::mysql::reads_row(e, self.columns) && !self.reads_rows_around(e)))
    }

    /// Whether each column an expression reads where the walk stands is certainly one of a query around that
    /// one, whose row is there ([`Builder::reads_rows_there`]) though this query's own may not be.
    fn reads_rows_around(&mut self, e: &Expr) -> bool {
        self.nulled_rows.push(self.stack[self.stack.len() - 1].ctx);
        let there = self.stack.len() > 1 && self.reads_rows_there(e);
        self.nulled_rows.pop();
        there
    }

    /// Whether a `CASE`, an `IF` or a `coalesce` copies its values, which a copy where it splits
    /// ([`Builder::splits`]) may make NULL ([`Builder::walk`]): asked only where a copy may be.
    fn branches_split(&mut self, e: &Expr) -> bool {
        let ctx = self.stack[self.stack.len() - 1].ctx;
        self.nulled_over_no_rows(ctx) && self.splits(e) || self.split
    }

    fn build(&mut self, e: &Expr) -> Shape {
        match e {
            Expr::Nested(inner) => self.walk(inner),
            Expr::Function(f) => {
                let Some(args) = args(f) else { return self.leaf(e) };
                match name(f).as_str() {
                    "json_object" => {
                        if args.len() % 2 != 0 {
                            return Shape::Unknown;
                        }
                        // A key given twice stays twice, which the result's naming rules refuse
                        // ([`crate::analysis::repeated_field`]).
                        let Some(keys) = args.iter().step_by(2).map(|k| string_const(k)).collect::<Option<Vec<String>>>() else { return Shape::Unknown };
                        let values = self.values(e, args.iter().skip(1).step_by(2).copied());
                        Shape::Object { fields: keys.into_iter().zip(values).collect(), non_null: true, skips_nulls: false }
                    }
                    // The value it takes, where both are JSON the statement builds ([`Builder::choice`]).
                    "if" => self.choice(e).unwrap_or_else(|| self.leaf(e)),
                    // Exactly its arguments, in order, a NULL one written as JSON's null: MySQL's
                    // JSON_ARRAY leaves none out.
                    "json_array" => {
                        let around = std::mem::replace(&mut self.in_tuple, true);
                        let items = self.values(e, args.iter().copied());
                        self.in_tuple = around;
                        Shape::Tuple { items, non_null: true, skips_nulls: false }
                    }
                    // An aggregate over no rows is NULL, so the array is non-null only under a
                    // guard, where every group holds a row, or over a window frame that always
                    // holds the current row, for an aggregate of the statement's own SELECT, or of
                    // a scalar subquery that groups ([`Builder::plain_group`]).
                    // One inside any other subquery may be the outer query's, which says nothing of
                    // its rows, and the windows are the statement's. `json_objectagg(k, x)` is the
                    // same of an object, each of its values `x`'s under a key that is the text of
                    // `k`, which a NULL one makes an error; whose aggregate it is reads both.
                    "json_arrayagg" | "json_objectagg" => {
                        let keyed = name(f) == "json_objectagg";
                        if args.len() != 1 + usize::from(keyed) {
                            return Shape::Unknown;
                        }
                        let has_a_row = match &f.over {
                            None => self.plain_group(),
                            Some(_) => self.stack.len() == 1 && crate::mysql_nulls::windowed(e, &self.stack[0].windows) == Some(crate::mysql_nulls::Windowed::Always),
                        };
                        // A window's argument reads the grouped rows, super-aggregate rows and all.
                        let window = usize::from(f.over.is_some());
                        // Nor does an aggregate read the one row a CASE around it tested.
                        let top = self.stack.len() - 1;
                        let given = std::mem::take(&mut self.stack[top].given);
                        self.in_aggregate += 1;
                        self.in_window += window;
                        let position = std::mem::replace(&mut self.position, Position::Document);
                        let items = self.walk_split(args[args.len() - 1], false);
                        self.position = position;
                        self.in_aggregate -= 1;
                        self.in_window -= window;
                        self.stack[top].given = given;
                        if keyed {
                            Shape::Record { values: Box::new(items), non_null: has_a_row, skips_nulls: false }
                        } else {
                            Shape::Array { items: Box::new(items), non_null: has_a_row, distinct: false, skips_nulls: false }
                        }
                    }
                    // The value is the first argument that is not NULL, of the type MySQL gives all
                    // of them together. A constructor that is never NULL is the value whatever
                    // follows it, where the guard is still JSON ([`Builder::guard`]), which the
                    // statement's column type says at the top; one that may be NULL keeps its shape
                    // only where every other argument has it too, which the engine knows of an empty
                    // value alone ([`is_empty`]): `json_array(null)` has an item that is null, a `?`
                    // is whatever is bound, and `cast('x' as date)` is NULL. Where every other argument
                    // builds JSON too, it is the first of them that is not NULL ([`Builder::coalesced`]).
                    "coalesce" | "ifnull" => {
                        // A NULL before the first value is no value.
                        let nulls = args.iter().take_while(|a| is_null(a)).count();
                        let Some((first, rest)) = args[nulls..].split_first() else { return self.leaf(e) };
                        let Some(kind) = core(first) else { return self.guarded_column(e).unwrap_or_else(|| self.leaf(e)) };
                        // A first value that is a constructor only for the choices in it, or after a
                        // NULL, leaves the whole one value, as any other first value does, unless it
                        // builds, and where it may be NULL, unless what follows it builds too.
                        let by_choice = kind == Core::Choice || nulls > 0;
                        let split = self.branches_split(e);
                        let found = self.attempt(|b| {
                            let shape = b.walk_split(first, split);
                            if by_choice && !builds(&shape) {
                                return None;
                            }
                            if rest.is_empty() {
                                return Some(Ok(shape));
                            }
                            if rest.iter().all(|a| is_empty(&shape, a)) {
                                return Some(Ok(filled(shape)));
                            }
                            // Never NULL, it is the value whatever follows it, still JSON where that is too.
                            if builds(&shape) {
                                let lone = never_null(&shape) || !by_choice;
                                return b.coalesced(&shape, rest, split).map(Ok).or_else(|| lone.then_some(Err(shape)));
                            }
                            Some(Err(shape))
                        });
                        match found {
                            None => self.leaf(e),
                            Some(Ok(shape)) => shape,
                            // Where the tuple may be NULL, the guard is one value of the type the server
                            // gives it, as a guard around any other value is.
                            Some(Err(shape)) if !never_null(&shape) && self.position == Position::Document && kind == Core::Tuple => self.leaf(e),
                            Some(Err(shape)) if !never_null(&shape) => Shape::Unknown,
                            Some(Err(shape)) if self.position == Position::Column => shape,
                            Some(Err(shape)) => {
                                let around = self.in_tuple;
                                self.in_tuple |= kind == Core::Tuple;
                                let shape = self.guard(f, rest, shape);
                                self.in_tuple = around;
                                shape
                            }
                        }
                    }
                    _ => self.leaf(e),
                }
            }
            // A cast to JSON leaves a constructor's document as it is, writes a truth value it
            // reads itself as `true` or `false`, and parses a string: that one is whatever the
            // server types the cast as.
            Expr::Cast { expr, data_type: DataType::JSON, .. } => match core(expr) {
                // A value that is a constructor only for the choices in it, whose values do not all
                // build, is parsed as any other value is.
                Some(kind) => self
                    .attempt(|b| {
                        let position = std::mem::replace(&mut b.position, Position::Cast);
                        let shape = b.walk(expr);
                        b.position = position;
                        (kind != Core::Choice || builds(&shape)).then_some(shape)
                    })
                    .unwrap_or_else(|| self.leaf(e)),
                None if tests(expr) => self.walk_split(expr, false),
                None => self.leaf(e),
            },
            // The branch it takes, where each is JSON the statement builds ([`Builder::choice`]).
            Expr::Case { .. } => self.choice(e).unwrap_or_else(|| self.leaf(e)),
            Expr::Subquery(q) => {
                let SetExpr::Select(select) = q.body.as_ref() else { return self.whole(e) };
                let Some(inner) = single_projection(q) else { return self.whole(e) };
                let mark = self.mark();
                let around = self.stack[self.stack.len() - 1].ctx;
                // The statement's own row is read whole, with the catalog's columns (`rowless` in
                // `crate::mysql`).
                let nulled = around != 0 && self.nulled_over_no_rows(around) && crate::mysql::reads_row(e, self.columns);
                let group = self.subquery_group(q, select);
                let outer_ctes = self.ctes.len();
                self.ctes.extend(with_names(q));
                self.next_ctx += 1;
                if let Some(group) = group {
                    self.groups.insert(self.next_ctx, group);
                }
                self.over_no_rows(self.next_ctx, q);
                let rolls_up = usize::from(crate::mysql_nulls::rolls_up(&select.group_by));
                self.rolled += rolls_up;
                if rolls_up > 0 {
                    self.rollups.insert(self.next_ctx);
                }
                self.stack.push(Level { ctx: self.next_ctx, from: select.from.clone(), with: q.with.clone(), windows: select.named_window.clone(), tested: select.selection.clone(), given: Vec::new() });
                // The subquery's select list is outside its own aggregates, wherever it stands.
                let in_aggregate = std::mem::take(&mut self.in_aggregate);
                let in_window = std::mem::take(&mut self.in_window);
                self.nulled_rows.extend(nulled.then_some(around));
                let shape = self.walk_split(inner, false);
                if nulled {
                    self.nulled_rows.pop();
                }
                self.in_aggregate = in_aggregate;
                self.in_window = in_window;
                self.rolled -= rolls_up;
                self.stack.pop();
                // A scalar subquery is one row only when it is an ungrouped aggregate of its own
                // (`owns`); anything else can match nothing and hand back NULL, and a plain value of it
                // is what the server says of the whole ([`Builder::whole`]). A LIMIT is left out here, as
                // it was before the row count learned that a constant one of a row or more keeps
                // the row.
                let one_row = q.limit_clause.is_none() && crate::mysql::exactly_one(q).is_ok() && crate::mysql::aggregate_where(inner, &mut |f| self.owns(f, &select.from));
                self.ctes.truncate(outer_ctes);
                let shape = if one_row {
                    shape
                } else {
                    let plain = match &shape {
                        Shape::Column { .. } => true,
                        Shape::Nullable(inner) => !builds(inner),
                        _ => false,
                    };
                    if plain {
                        self.rewind(mark);
                        return self.whole(e);
                    }
                    force_nullable(shape)
                };
                // Over no rows, a query that aggregates with no GROUP BY hands back a row of NULLs, which
                // a subquery that reads that row may answer with NULL, and in which a value it reads of
                // that row is NULL ([`Builder::nulled_rows`]).
                if nulled {
                    match shape {
                        Shape::Column { .. } => Shape::Nullable(Box::new(shape)),
                        other => force_nullable(other),
                    }
                } else {
                    shape
                }
            }
            _ => self.leaf(e),
        }
    }

    /// Whether a call may have an aggregate or a window function of its own query among its
    /// arguments, at any depth. Every aggregate its text names counts, but for those of a scalar
    /// subquery that are all that subquery's own.
    fn splits(&mut self, e: &Expr) -> bool {
        aggregates_in(&e.to_string()).1 || self.own_aggregates(e) > 0
    }

    /// How many aggregate calls an expression's text names, but for those over a window, which give
    /// each row a value, and those of a scalar subquery that are all that subquery's own
    /// ([`Builder::keeps_its_aggregates`]).
    fn own_aggregates(&mut self, e: &Expr) -> usize {
        let mut calls = aggregates_in(&e.to_string()).0.saturating_sub(window_aggregates(e));
        let mut inner = Vec::new();
        subqueries(e, &mut inner);
        for q in inner {
            if self.keeps_its_aggregates(q) {
                calls = calls.saturating_sub(aggregates_in(&q.to_string()).0);
            }
        }
        calls
    }

    /// Whether a subquery of an expression names an aggregate that may be of the query around it, one
    /// [`crate::mysql::calls_aggregate`] does not count.
    fn hides_aggregate(&mut self, e: &Expr) -> bool {
        let mut inner = Vec::new();
        subqueries(e, &mut inner);
        !inner.is_empty() && !crate::mysql::calls_aggregate(e) && self.own_aggregates(e) > 0
    }

    /// Whether every aggregate a scalar subquery's text names is its own for certain
    /// ([`Builder::owns`]) or, likewise, a subquery's inside its one select item.
    fn keeps_its_aggregates(&mut self, q: &Query) -> bool {
        self.keeps_aggregates_in(q, &q.to_string())
    }

    /// Whether every aggregate `text`, a scalar subquery's or a part of it, names is the
    /// subquery's own for certain ([`Builder::keeps_its_aggregates`]).
    fn keeps_aggregates_in(&mut self, q: &Query, text: &str) -> bool {
        let (mut calls, window) = aggregates_in(text);
        let SetExpr::Select(select) = q.body.as_ref() else { return calls == 0 && !window };
        let Some(item) = single_projection(q) else { return calls == 0 && !window };
        let outer_ctes = self.ctes.len();
        self.ctes.extend(with_names(q));
        let mut own = 0;
        crate::mysql::aggregate_where(item, &mut |f| {
            own += usize::from(self.owns(f, &select.from));
            false
        });
        let mut inner = Vec::new();
        subqueries(item, &mut inner);
        for q in inner {
            if self.keeps_its_aggregates(q) {
                calls = calls.saturating_sub(aggregates_in(&q.to_string()).0);
            }
        }
        self.ctes.truncate(outer_ctes);
        !window && calls == own
    }

    /// The GROUP BY the probe of a scalar subquery's own expressions carries, as the statement's
    /// does ([`group_of`]), where every aggregate its select item names is its own
    /// ([`Builder::keeps_aggregates_in`]): an aggregate of a query around it is one value for all
    /// of the subquery's rows, which the probe would read over the subquery's groups instead. Its
    /// WHERE, HAVING and ORDER BY are no part of a probe.
    fn subquery_group(&mut self, q: &Query, select: &ast::Select) -> Option<Vec<Expr>> {
        let item = single_projection(q)?;
        if !self.keeps_aggregates_in(q, &item.to_string()) {
            return None;
        }
        group_of(select)
    }

    /// Whether the query `ctx` may aggregate with no GROUP BY, and so return one row over no rows, into
    /// [`Builder::rowless`]: its select list or HAVING calls an aggregate ([`crate::mysql::lone_aggregate`]),
    /// or an expression of its own ([`crate::mysql::aggregating`]) names one that is no scalar subquery's own ([`Builder::own_aggregates`]),
    /// as an aggregate of the query's own inside a subquery is. Whether it surely does, into
    /// [`Builder::aggregated`]: by a call outside every window's, at its level or in a query inside
    /// it that the call belongs to ([`crate::mysql::hides_aggregate`]).
    fn over_no_rows(&mut self, ctx: usize, q: &Query) {
        let SetExpr::Select(select) = q.body.as_ref() else { return };
        let ast::GroupByExpr::Expressions(keys, modifiers) = &select.group_by else { return };
        if !keys.is_empty() || !modifiers.is_empty() {
            return;
        }
        let parts = || crate::mysql::aggregating(select);
        // What a query hides in a query inside it matters only to a window call's arguments, so only a
        // query that calls one asks, and the columns it may need are asked for no other.
        let columns = self.columns;
        let surely = crate::mysql::lone_aggregate(select) || (parts().any(crate::mysql::calls_window_anywhere) && crate::mysql::hides_aggregate(q, columns, &mut self.wanted));
        if surely || parts().any(|e| self.own_aggregates(e) > 0) {
            self.rowless.insert(ctx);
        }
        if surely {
            self.aggregated.insert(ctx);
        }
    }

    /// Whether an aggregate where the walk stands is one of a query whose every group holds a row:
    /// the statement's ([`crate::mysql_nulls::input`]), or a scalar subquery's with a plain GROUP BY
    /// whose every aggregate is its own ([`Builder::subquery_group`]).
    fn plain_group(&self) -> bool {
        match self.stack.len() {
            1 => self.has_rows,
            depth => self.groups.get(&self.stack[depth - 1].ctx).is_some_and(|g| !g.is_empty()),
        }
    }

    /// The shapes of the values a constructor's call `e` writes into its document, each read as the
    /// call reads it: itself, or a copy where an aggregate or a window function of the query is
    /// among the call's arguments ([`Builder::split`]).
    fn values<'e>(&mut self, e: &Expr, values: impl IntoIterator<Item = &'e Expr>) -> Vec<Shape> {
        let split = self.splits(e);
        let position = std::mem::replace(&mut self.position, Position::Document);
        let shapes = values.into_iter().map(|v| self.walk_split(v, split)).collect();
        self.position = position;
        shapes
    }

    /// What the guard `f` around a constructor that is never NULL returns, where a document or a cast
    /// to JSON reads it. MySQL types a guard by its arguments' types alone, and gives every constructor
    /// the same one, so the probe asks for the guard over an empty `json_object()`, which reads no row.
    fn guard(&mut self, f: &ast::Function, fallbacks: &[&Expr], shape: Shape) -> Shape {
        let call = |args: Vec<FunctionArg>| FunctionArguments::List(ast::FunctionArgumentList { duplicate_treatment: None, args, clauses: Vec::new() });
        let name = ast::ObjectName(vec![ast::ObjectNamePart::Identifier(ast::Ident::new("json_object"))]);
        let empty = Expr::Function(ast::Function { name, args: call(Vec::new()), ..f.clone() });
        let args = std::iter::once(&empty).chain(fallbacks.iter().copied()).map(|a| FunctionArg::Unnamed(FunctionArgExpr::Expr(a.clone()))).collect();
        self.asked(Expr::Function(ast::Function { args: call(args), ..f.clone() }), shape)
    }

    /// `shape` where the server types `guard` as JSON, which a probe of it says.
    fn asked(&mut self, guard: Expr, shape: Shape) -> Shape {
        let grouped = self.in_aggregate == 0
            && match self.groups.contains_key(&self.stack[self.stack.len() - 1].ctx) {
                true => crate::mysql::has_aggregate(&guard),
                false => crate::mysql::calls_aggregate(&guard),
            };
        match self.item(guard, grouped, false) {
            Some((probe, index)) => Shape::Guarded { shape: Box::new(shape), probe, index, parsed: self.position == Position::Cast },
            None => Shape::Unknown,
        }
    }

    /// Where the plan stands, to go back to with [`Builder::rewind`].
    fn mark(&self) -> Mark {
        Mark {
            items: self.drafts.iter().map(|d| (d.items.len(), d.shared)).collect(),
            leaves: [self.truths.len(), self.aggregates.len(), self.follows.len(), self.members.len()],
        }
    }

    /// Back to where the plan stood at `mark`, so that what the walk drafted since goes unread and
    /// spends no probe, and no mark of a leaf names a value another takes the place of.
    fn rewind(&mut self, mark: Mark) {
        self.drafts.truncate(mark.items.len());
        for (draft, (items, shared)) in self.drafts.iter_mut().zip(mark.items) {
            draft.items.truncate(items);
            draft.shared = shared;
        }
        let [truths, aggregates, follows, members] = mark.leaves;
        self.truths.truncate(truths);
        self.aggregates.truncate(aggregates);
        self.follows.truncate(follows);
        self.members.truncate(members);
    }

    /// What `walk` finds, or `None` with nothing it drafted left in the plan.
    fn attempt<T>(&mut self, walk: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        let mark = self.mark();
        let found = walk(self);
        if found.is_none() {
            self.rewind(mark);
        }
        found
    }

    /// The branch a `CASE` or an `IF` takes, where each that is not NULL builds JSON ([`builds`]),
    /// each walked once in a probe of the choice's own ([`Builder::in_choice`]): MySQL types the whole
    /// as JSON then, which a document holds as it is. NULL where a branch is NULL or no `ELSE` is.
    /// `None` where a branch builds none, with nothing drafted: one of another type makes the whole
    /// that type (a text makes it a string inside a document), and one of JSON the build cannot
    /// explain may be any. Which branch it takes is never read off its condition, but what holds of a row
    /// that takes one is.
    fn choice(&mut self, e: &Expr) -> Option<Shape> {
        let branches = crate::mysql_branches::branches(e).filter(|_| may_choose(e))?;
        let (null, built): (Vec<_>, Vec<_>) = branches.into_iter().partition(|branch| branch.value.is_none_or(is_null));
        let or_null = !null.is_empty();
        let split = self.branches_split(e);
        let around = std::mem::replace(&mut self.in_choice, true);
        let arms = self.attempt(|b| built.into_iter().map(|branch| branch.value.map(|value| b.within(branch.given, |b| b.walk_split(value, split))).filter(builds)).collect::<Option<Vec<_>>>());
        self.in_choice = around;
        let mut arms = arms?;
        let shape = if arms.len() == 1 { arms.remove(0) } else { Shape::Choice { arms, first: false } };
        Some(if or_null { force_nullable(shape) } else { shape })
    }

    /// `coalesce(x, …)` where `x`, `first`, builds JSON: the first of its values that is not NULL,
    /// where every other value builds JSON too, each walked once in a probe of the choice's own. A NULL value is none of them. One never NULL is the last it may take, and an
    /// empty value of an aggregate's own kind after it is that aggregate where it is NULL
    /// ([`is_empty`]); MySQL types the whole by those after them all the same, so each must build
    /// too, and is walked for that alone. `None` where a value builds none, with nothing drafted.
    fn coalesced(&mut self, first: &Shape, values: &[&Expr], split: bool) -> Option<Shape> {
        let around = std::mem::replace(&mut self.in_choice, true);
        let shape = self.attempt(|b| {
            let mut arms = vec![first.clone()];
            let mut values = values.iter().copied().filter(|v| !is_null(v));
            let mut reached = never_null(first);
            while !reached {
                let Some(value) = values.next() else { break };
                let last = arms.last_mut().expect("the first value");
                if is_empty(last, value) {
                    *last = filled(std::mem::replace(last, Shape::Unknown));
                    // A key of a query that groups WITH ROLLUP may be NULL itself ([`Builder::walk`]).
                    reached = !b.rolled_up();
                    continue;
                }
                let shape = match empty_value(value) {
                    Some(empty) if b.rolled_up() => force_nullable(empty),
                    Some(empty) => empty,
                    None => b.walk_split(value, split),
                };
                if !builds(&shape) {
                    return None;
                }
                reached = never_null(&shape);
                arms.push(shape);
            }
            let mark = b.mark();
            let typed = values.all(|v| empty_value(v).is_some() || builds(&b.walk_split(v, split)));
            b.rewind(mark);
            typed.then(|| if arms.len() == 1 { arms.remove(0) } else { Shape::Choice { arms, first: true } })
        });
        self.in_choice = around;
        shape
    }

    /// `coalesce(d.x, …)` of a column, as one a left join leaves NULL is, and values after it that each build JSON:
    /// the document the column holds, which the query that writes it types ([`crate::mysql_labels`]), or the first
    /// of those that is not NULL. MySQL types the guard as text where the column is no JSON, which the guard's own
    /// probe says inside a document, and the statement's column at the top.
    fn guarded_column(&mut self, e: &Expr) -> Option<Shape> {
        let Expr::Function(f) = e else { return None };
        // A cast parses the text, which may then be any JSON.
        let values = args(f).filter(|_| guards_column(e) && self.position != Position::Cast)?;
        let (first, rest) = values.split_first()?;
        let split = self.branches_split(e);
        self.attempt(|b| {
            let first = b.walk_split(first, split);
            let shape = b.coalesced(&first, rest, split)?;
            Some(if b.position == Position::Column { shape } else { b.asked(e.clone(), shape) })
        })
    }

    /// `walk` where each of `given` is TRUE of the row the walk reads.
    fn within<T>(&mut self, given: Vec<Expr>, walk: impl FnOnce(&mut Self) -> T) -> T {
        let top = self.stack.len() - 1;
        let around = self.stack[top].given.len();
        self.stack[top].given.extend(given.into_iter().filter(|_| self.branches > 0));
        self.branches = self.branches.saturating_sub(1);
        let found = walk(self);
        self.stack[top].given.truncate(around);
        found
    }

    /// Walk a value of a function that copies its arguments or not ([`Builder::split`]).
    fn walk_split(&mut self, e: &Expr, split: bool) -> Shape {
        let outer = std::mem::replace(&mut self.split, split);
        let shape = self.walk(e);
        self.split = outer;
        shape
    }

    /// A scalar subquery that hands back one value: inside a document a leaf of the query around it, so
    /// that the server types it as it does a result column of it, NULL where no row matches. As a result
    /// column the server has said so already.
    fn whole(&mut self, e: &Expr) -> Shape {
        if self.position == Position::Column { Shape::Unknown } else { self.leaf(e) }
    }

    /// One value expression, as a column of the probe for the constructor's own `FROM` context.
    fn leaf(&mut self, e: &Expr) -> Shape {
        // An expression of the query's own outside an aggregate's arguments may aggregate, so it
        // goes in the probe that carries the GROUP BY. Under a GROUP BY, where every group has a
        // row, a bare column is valid without it, and stays beside the arguments; beside an
        // aggregate with no GROUP BY it is NULL over no rows, which only a probe with the
        // aggregate shows. Where no probe can carry the GROUP BY ([`group_of`]), the server takes no
        // column beside an aggregate, so the aggregates go in that probe alone.
        let ctx = self.stack[self.stack.len() - 1].ctx;
        let bare = matches!(e, Expr::Identifier(_) | Expr::CompoundIdentifier(_));
        // Beside a subquery's lone aggregate the server takes a column of the query around it, but not where a
        // probe reads both in one FROM, so what reads one is asked of the rows, whose NULL over none is told below.
        let around = self.reads_grouped_rows() && self.stack.len() > 1 && self.rowless.contains(&ctx) && crate::mysql::reads_row(e, self.columns) && !self.splits(e);
        // A window call's argument reads the grouped rows too, so an aggregate there goes apart as well.
        let grouped = match self.groups.get(&ctx) {
            Some(group) => self.in_aggregate == 0 && if group.is_empty() { !around } else { !bare },
            None => self.reads_grouped_rows() && crate::mysql::calls_aggregate(e),
        };
        // MySQL writes `true` there for STRCMP's -1 and 1 alike.
        let mut call = e;
        while let Expr::Nested(inner) = call {
            call = inner;
        }
        if matches!(call, Expr::Function(f) if name(f) == "strcmp") {
            return Shape::Unknown;
        }
        let Some((probe, index)) = self.item(e.clone(), grouped, around) else { return Shape::Unknown };
        if let Some(read) = member(e).and_then(|read| self.read(read)) {
            self.members.push(((probe, index), read));
        }
        if bit(e) == Bit::Truth {
            self.truths.push((probe, index));
        }
        // An aggregate's argument is read from its query's rows before they are grouped, which its
        // super-aggregate rows null nothing of and which exist wherever it is read. A query around
        // it that rolls up nulls its columns all the same.
        let own = self.rollups.contains(&ctx);
        let rolled = self.rolled > usize::from(own) || (own && self.reads_grouped_rows());
        let nulled = rolled || (crate::mysql::reads_row(e, self.columns) && ((self.nulled_over_no_rows(ctx) && !self.reads_rows_around(e)) || (!self.nulled_rows.is_empty() && !self.reads_rows_there(e)))) || self.copied_over_no_rows(e);
        if nulled {
            return Shape::Nullable(Box::new(Shape::Column { probe, index }));
        }
        if self.stack.len() == 1 && self.has_rows && self.reads_grouped_rows() && matches!(crate::mysql_nulls::grouped_aggregate(e), Some(crate::mysql_nulls::Windowed::Follows(_))) {
            self.aggregates.push(((probe, index), e.clone()));
        }
        // Only a column is asked for beside the call: the server may refuse another argument outside
        // the call a GROUP BY names, and with it the types of the values the probe asks for.
        let windowed = match crate::mysql_nulls::windowed(e, &self.stack[self.stack.len() - 1].windows) {
            Some(crate::mysql_nulls::Windowed::Follows(argument)) => Some(argument),
            _ => None,
        };
        let argument = crate::mysql_nulls::followed(e).or(windowed).map(crate::mysql_nulls::strip).filter(|argument| crate::mysql_nulls::column(argument).is_some());
        if let Some(Shape::Column { probe: from, index: at }) = argument.map(|argument| self.leaf(argument)) {
            self.follows.push(((probe, index), (from, at)));
        }
        Shape::Column { probe, index }
    }

    /// `e` as an item of the probe for where the walk stands, the one that carries its query's GROUP BY
    /// where `grouped`, and its WHERE but where `around` ([`Draft::around`]): its probe and its place there.
    fn item(&mut self, e: Expr, grouped: bool, around: bool) -> Option<(usize, usize)> {
        let (mut ctx, mut grouped) = (self.stack[self.stack.len() - 1].ctx, grouped);
        // What a window call reads of the grouped rows may aggregate, which the server refuses beside
        // a bare column, so it goes in a probe apart from theirs. One that reads a column beside its
        // aggregate is valid only under the GROUP BY, and has a probe of its own there: no other value
        // loses its type where no probe can carry it, or where the column is one of a query around.
        // So does a value whose subquery may aggregate this query's rows (`(select max(u.id))`), which the
        // server refuses beside a bare column too.
        let windowed = self.in_window > 0 && self.reads_grouped_rows() && crate::mysql::calls_aggregate_surely(&e);
        if (windowed && crate::mysql::reads_row(&e, &Columns::new())) || self.hides_aggregate(&e) {
            self.next_ctx += 1;
            if let Some(group) = self.groups.get(&ctx).cloned() {
                self.groups.insert(self.next_ctx, group);
                grouped = true;
            }
            ctx = self.next_ctx;
        }
        let given = Some(&self.stack[self.stack.len() - 1].given).filter(|_| crate::mysql_branches::reads_one_row(&e)).cloned().unwrap_or_default();
        let probe = match self.drafts.iter().position(|d| d.given == given && d.ctx == ctx && d.grouped == grouped && d.windowed == windowed && d.around == around && d.in_tuple == self.in_tuple && d.in_choice == self.in_choice && (!self.apart || d.place == self.place)) {
            Some(i) => i,
            None => {
                let i = self.draft()?;
                let draft = &mut self.drafts[i];
                (draft.ctx, draft.grouped, draft.windowed, draft.around, draft.given) = (ctx, grouped, windowed, around, given);
                draft.tested = draft.tested.take().filter(|_| !around);
                i
            }
        };
        let draft = &mut self.drafts[probe];
        draft.shared |= draft.place != self.place;
        draft.items.push(e);
        Some((probe, draft.items.len() - 1))
    }

    fn draft(&mut self) -> Option<usize> {
        let draft = self.drafted()?;
        self.drafts.push(draft);
        Some(self.drafts.len() - 1)
    }

    /// A member read ([`member`]) where the walk stands, its column an item of the probe of its
    /// query's member reads' columns ([`Builder::sources`]). `None` where no such probe reads the
    /// column's origin: a WITH it starts with may stand in for a table, and so may a derived table.
    fn read(&mut self, (column, steps, text): (&Expr, Vec<JsonStep>, bool)) -> Option<Member> {
        let ctx = self.stack[self.stack.len() - 1].ctx;
        let at = match self.sources.iter().position(|d| d.ctx == ctx) {
            Some(at) => at,
            None => {
                let draft = self.drafted().filter(|d| d.with.is_empty() && crate::mysql::table_names(&d.from).is_some())?;
                // The wider form names the tables of every query around it, read as they are.
                let wider = draft.wider.filter(|w| draft.wrap.is_none() && crate::mysql::table_names(w).is_some());
                self.sources.push(Draft { wider, wrap: None, items: Vec::new(), ..draft });
                self.sources.len() - 1
            }
        };
        let items = &mut self.sources[at].items;
        let index = match items.iter().position(|i| i == column) {
            Some(index) => index,
            None => {
                items.push(column.clone());
                items.len() - 1
            }
        };
        Some(Member { column: (at, index), steps, text })
    }

    /// The probes of member reads' columns ([`Builder::sources`]) that a read the statement keeps
    /// names, after the probes of values, with only the columns such a read names: a read whose leaf
    /// no shape of `columns` reaches is dropped (a subquery that may find no row drops what it holds).
    /// The probes of values are as they would be with no member read at all.
    fn sources_kept(&mut self, columns: &[(usize, Shape)]) -> Vec<(Draft, Vec<String>)> {
        let mut reached = HashSet::new();
        columns.iter().for_each(|(_, shape)| leaves(shape, &mut reached));
        self.members.retain(|(leaf, _)| reached.contains(leaf));
        // Each probe a kept read names, with the columns it names there, in order.
        let mut named: Vec<(usize, Vec<usize>)> = Vec::new();
        for (probe, index) in self.members.iter().map(|(_, m)| m.column).chain(self.member_items.iter().map(|(_, m, _)| m.column)) {
            match named.iter_mut().find(|(p, _)| *p == probe) {
                Some((_, indexes)) if !indexes.contains(&index) => indexes.push(index),
                Some(_) => {}
                None => named.push((probe, vec![index])),
            }
        }
        named.sort_unstable();
        named.iter_mut().for_each(|(_, indexes)| indexes.sort_unstable());
        let first = self.drafts.len();
        let renumbered = |(probe, index): (usize, usize)| {
            let at = named.iter().position(|(p, _)| *p == probe)?;
            Some((first + at, named[at].1.iter().position(|i| *i == index)?))
        };
        self.members.retain_mut(|(_, m)| renumbered(m.column).map(|column| m.column = column).is_some());
        self.member_items.retain_mut(|(_, m, _)| renumbered(m.column).map(|column| m.column = column).is_some());
        let mut sources: Vec<Option<Draft>> = std::mem::take(&mut self.sources).into_iter().map(Some).collect();
        named
            .iter()
            .filter_map(|(probe, indexes)| {
                let draft = sources[*probe].take()?;
                let items: Vec<Expr> = indexes.iter().map(|&i| draft.items[i].clone()).collect();
                let from: Vec<TableWithJoins> = draft.from.iter().chain(draft.wider.iter().flatten()).cloned().collect();
                let mut tables: Vec<String> = items.iter().flat_map(|column| tables_read(column, &from)).collect();
                tables.sort();
                tables.dedup();
                Some((Draft { items, ..draft }, tables))
            })
            .collect()
    }

    /// A probe for where the walk stands, with no items yet; `None` where none reads it as the
    /// statement does.
    fn drafted(&self) -> Option<Draft> {
        let depth = self.stack.len() - 1;
        let Level { ctx, from, windows, tested, .. } = self.stack[depth].clone();
        // Without a WITH a query reads, the probe would fail to prepare, or read a table where
        // the query reads a WITH query of the table's name.
        let with = carried(&self.stack)?;
        // An enclosing `FROM` moved into the probe reads the WITH queries of the levels inside
        // it too, which the statement does not let it see: where it names one of them, it may
        // read that query in place of its own table, so the wider form is left out.
        let mut inner: Vec<String> = Vec::new();
        let mut sound = true;
        for d in (0..depth).rev() {
            inner.extend(self.stack[d + 1].with.iter().flat_map(|w| w.cte_tables.iter().map(|c| c.alias.name.value.clone())));
            sound &= inner.is_empty() || !self.stack[d].from.iter().any(|t| mentions(&t.to_string(), &inner));
        }
        // The enclosing FROMs come first, outermost first, and each derived table of one inside
        // the statement's is LATERAL: one may read a query around it (`(select … from (select …
        // where c.post_id = p.id) c)`), which in the probe is a table left of it.
        let mut wider: Vec<TableWithJoins> = Vec::new();
        for (d, level) in self.stack[..depth].iter().enumerate() {
            wider.extend(level.from.iter().cloned().map(|t| if d == 0 { t } else { lateral(t) }));
        }
        // A join whose ON reads a query around it, which no table beside the join can stand in
        // for, and a WITH query of the subquery's own that does, which a WITH at the front of the
        // probe cannot, are read in a derived table of their own. The subquery's WITH goes inside
        // it, where no enclosing FROM reads it, and so neither reason wraps a subquery with a WITH
        // of its own under a level with one: MySQL hides an outer WITH inside a query that has
        // its own, and the probe would have no place for the outer one an enclosing FROM reads.
        let own = depth > 0 && self.stack[depth].with.is_some();
        let outer = self.stack[..depth].iter().any(|l| l.with.is_some());
        let wrap = (depth > 0 && !wider.is_empty() && !from.is_empty() && !(own && outer) && (own || from.iter().any(correlated_on))).then(|| Wrap {
            at: wider.len(),
            with: if own { String::new() } else { with.clone() },
            inner_with: if own { self.stack[depth].with.as_ref().map(|w| format!("{w} ")).unwrap_or_default() } else { String::new() },
        });
        let sound = sound || wrap.as_ref().is_some_and(|w| !w.inner_with.is_empty());
        wider.extend(from.iter().cloned().map(|t| if depth == 0 || wrap.is_some() { t } else { lateral(t) }));
        // Beside the tables of a query around it, a bare name of its WHERE may read as one of theirs.
        let tested = tested.filter(|_| wrap.is_none()).and_then(|tested| if from.is_empty() { qualified(&tested) } else { Some(tested) });
        // A subquery with no `FROM` of its own only ever resolves against the enclosing one.
        let (from, wider) = match (from.is_empty() && !wider.is_empty(), sound) {
            (true, true) => (wider, None),
            (true, false) => return None,
            (false, true) => (from, Some(wider)),
            (false, false) => (from, None),
        };
        let wider = wider.filter(|w| w.len() != from.len());
        let wrap = wrap.filter(|_| wider.is_some());
        Some(Draft { ctx, with, from, windows, wider, tested, wrap, given: Vec::new(), grouped: false, windowed: false, around: false, in_tuple: self.in_tuple, in_choice: self.in_choice, place: self.place, shared: false, items: Vec::new() })
    }
}

/// The tables of a FROM of tables alone a column may be read from, whose CHECKs say whether to ask
/// for it ([`Plan::sources`]): the one its qualifier names, by its alias or else its name, or every
/// one where the qualifier names none of them or there is none. Which it is, the column's prepare
/// says.
fn tables_read(column: &Expr, from: &[TableWithJoins]) -> Vec<String> {
    let tables: Vec<(String, String)> = from
        .iter()
        .flat_map(|t| std::iter::once(&t.relation).chain(t.joins.iter().map(|j| &j.relation)))
        .filter_map(|factor| match factor {
            TableFactor::Table { name, alias, .. } => {
                let table = name.0.last()?.as_ident()?.value.clone();
                Some((alias.as_ref().map_or_else(|| table.clone(), |a| a.name.value.clone()), table))
            }
            _ => None,
        })
        .collect();
    let qualifier = match column {
        Expr::CompoundIdentifier(parts) if parts.len() >= 2 => Some(&parts[parts.len() - 2].value),
        _ => None,
    };
    let named: Vec<String> = tables.iter().filter(|(by, _)| qualifier.is_some_and(|q| q.eq_ignore_ascii_case(by))).map(|(_, table)| table.clone()).collect();
    if named.is_empty() { tables.into_iter().map(|(_, table)| table).collect() } else { named }
}

/// The leaves a shape reads its values from, into `out`.
fn leaves(shape: &Shape, out: &mut HashSet<(usize, usize)>) {
    match shape {
        Shape::Object { fields, .. } => fields.iter().for_each(|(_, s)| leaves(s, out)),
        Shape::Array { items, .. } => leaves(items, out),
        Shape::Tuple { items, .. } | Shape::Choice { arms: items, .. } => items.iter().for_each(|s| leaves(s, out)),
        Shape::Column { probe, index } => {
            out.insert((*probe, *index));
        }
        Shape::Record { values, .. } => leaves(values, out),
        Shape::RowOrValue { value, .. } => leaves(value, out),
        Shape::Merge { left, right } | Shape::NullWith { shape: left, column: right } => {
            leaves(left, out);
            leaves(right, out);
        }
        Shape::Without { object, .. } => leaves(object, out),
        Shape::Nullable(inner) | Shape::Stripped(inner) => leaves(inner, out),
        Shape::Guarded { shape, .. } => leaves(shape, out),
        Shape::Row { .. } | Shape::Param(_) | Shape::Unknown => {}
    }
}

fn force_nullable(shape: Shape) -> Shape {
    match shape {
        Shape::Object { fields, skips_nulls, .. } => Shape::Object { fields, non_null: false, skips_nulls },
        Shape::Array { items, distinct, skips_nulls, .. } => Shape::Array { items, non_null: false, distinct, skips_nulls },
        Shape::Record { values, skips_nulls, .. } => Shape::Record { values, non_null: false, skips_nulls },
        Shape::Tuple { items, skips_nulls, .. } => Shape::Tuple { items, non_null: false, skips_nulls },
        Shape::Guarded { shape, probe, index, parsed } => Shape::Guarded { shape: Box::new(force_nullable(*shape)), probe, index, parsed },
        choice @ Shape::Choice { .. } => Shape::Nullable(Box::new(choice)),
        other => other,
    }
}

/// An array or an object of any keys an empty one stands in for where it is NULL ([`is_empty`]),
/// through a guard around it too.
fn filled(shape: Shape) -> Shape {
    match shape {
        Shape::Array { items, distinct, skips_nulls, .. } => Shape::Array { items, non_null: true, distinct, skips_nulls },
        Shape::Record { values, skips_nulls, .. } => Shape::Record { values, non_null: true, skips_nulls },
        Shape::Guarded { shape, probe, index, parsed } => Shape::Guarded { shape: Box::new(filled(*shape)), probe, index, parsed },
        other => other,
    }
}

/// Whether a shape is a constructor's that is never NULL, through a guard around it too, or a
/// choice of them that never is: a `CASE`'s every branch, or one value of a `coalesce`.
fn never_null(shape: &Shape) -> bool {
    match shape {
        Shape::Object { non_null, .. } | Shape::Array { non_null, .. } | Shape::Record { non_null, .. } | Shape::Tuple { non_null, .. } => *non_null,
        Shape::Guarded { shape, .. } => never_null(shape),
        Shape::Choice { arms, first: false } => arms.iter().all(never_null),
        Shape::Choice { arms, first: true } => arms.iter().any(never_null),
        _ => false,
    }
}

/// Whether a shape is JSON the statement builds, alone or where it may be NULL, which MySQL types
/// as JSON: a constructor's, or a choice of them. A guard around one is of the type its other
/// arguments give it, and a value read as it is may be any JSON or none.
fn builds(shape: &Shape) -> bool {
    match shape {
        Shape::Object { .. } | Shape::Array { .. } | Shape::Record { .. } | Shape::Tuple { .. } => true,
        // One of a column is JSON only where that column is ([`Builder::guarded_column`]).
        Shape::Choice { arms, .. } => arms.iter().all(builds),
        Shape::Nullable(inner) => builds(inner),
        _ => false,
    }
}

/// Whether a shape is a choice, alone or where it may be NULL.
fn chooses(shape: &Shape) -> bool {
    match shape {
        Shape::Nullable(inner) => chooses(inner),
        _ => matches!(shape, Shape::Choice { .. }),
    }
}

/// Whether an expression is a `coalesce` or an `ifnull` of a column and values after it that may each build JSON, but
/// for the NULL ones ([`Builder::guarded_column`]).
fn guards_column(e: &Expr) -> bool {
    match e {
        Expr::Nested(inner) => guards_column(inner),
        Expr::Function(f) if matches!(name(f).as_str(), "coalesce" | "ifnull") => {
            args(f).is_some_and(|values| matches!(values.as_slice(), [first, rest @ ..] if names_column(first) && !rest.iter().all(|value| is_null(value)) && rest.iter().all(|value| is_null(value) || may_build(value))))
        }
        _ => false,
    }
}

/// Whether an expression is a column, and no variable.
fn names_column(e: &Expr) -> bool {
    match e {
        Expr::Nested(inner) => names_column(inner),
        _ => !crate::mysql::is_variable(e) && crate::mysql_names::column_reference(e).is_some(),
    }
}

/// Whether each value of a `CASE` or an `IF` that is not NULL may build JSON by what it is ([`may_build`]),
/// and there is one. Whether each does is the walk's to find.
fn may_choose(e: &Expr) -> bool {
    let values: Vec<&Expr> = crate::mysql_branches::gives(e).into_iter().flatten().flatten().filter(|value| !is_null(value)).collect();
    !values.is_empty() && values.into_iter().all(may_build)
}

/// Whether the walk may find that an expression builds JSON, by its outermost call alone, or the one
/// a scalar subquery selects: what it holds is the walk's to read, once.
fn may_build(e: &Expr) -> bool {
    match e {
        Expr::Nested(inner) => may_build(inner),
        Expr::Function(f) => matches!(name(f).as_str(), "json_object" | "json_array" | "json_arrayagg" | "json_objectagg" | "coalesce" | "ifnull" | "if"),
        Expr::Case { .. } | Expr::Cast { data_type: DataType::JSON, .. } => true,
        Expr::Subquery(q) => single_projection(q).is_some_and(may_build),
        _ => false,
    }
}

/// A NULL written as a value.
fn is_null(e: &Expr) -> bool {
    match e {
        Expr::Nested(inner) => is_null(inner),
        Expr::Value(v) => matches!(v.value, Value::Null),
        _ => false,
    }
}

/// What an expression the shapes speak for builds at its core, through a parenthesis, the first
/// value of a `coalesce`, a cast to JSON and a scalar subquery around it.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Core {
    /// A constructor other than a `json_array`.
    Constructor,
    /// A `json_array`.
    Tuple,
    /// A `CASE` or an `IF` whose values may each build JSON ([`branches`]).
    Choice,
}

fn core(e: &Expr) -> Option<Core> {
    match e {
        Expr::Nested(inner) => core(inner),
        Expr::Function(f) => match name(f).as_str() {
            "json_object" | "json_arrayagg" | "json_objectagg" => Some(Core::Constructor),
            "json_array" => Some(Core::Tuple),
            "coalesce" | "ifnull" => args(f).and_then(|a| a.into_iter().find(|a| !is_null(a))).and_then(core),
            "if" => may_choose(e).then_some(Core::Choice),
            _ => None,
        },
        Expr::Case { .. } => may_choose(e).then_some(Core::Choice),
        Expr::Cast { expr, data_type: DataType::JSON, .. } => core(expr),
        Expr::Subquery(q) => single_projection(q).and_then(core),
        _ => None,
    }
}

fn name(f: &ast::Function) -> String {
    crate::mysql::builtin(f)
}

/// The plain expression arguments of a call; `None` for a wildcard, a named argument or a subquery form.
fn args(f: &ast::Function) -> Option<Vec<&Expr>> {
    match &f.args {
        FunctionArguments::None => Some(Vec::new()),
        FunctionArguments::List(list) => list
            .args
            .iter()
            .map(|a| match a {
                FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => Some(e),
                _ => None,
            })
            .collect(),
        FunctionArguments::Subquery(_) => None,
    }
}

fn single_projection(q: &Query) -> Option<&Expr> {
    let SetExpr::Select(select) = q.body.as_ref() else { return None };
    match select.projection.as_slice() {
        [SelectItem::UnnamedExpr(e)] | [SelectItem::ExprWithAlias { expr: e, .. }] => Some(e),
        _ => None,
    }
}

/// A read of a member of a JSON column at a path: `doc->'$.a.b'` and `json_extract(doc, '$.a[0].b')`,
/// which find the value there, and `doc->>'$.a'`, `json_unquote(json_extract(doc, '$.a'))` and
/// `json_unquote(doc->'$.a')`, which unquote it. The column, as written; the path's steps; and whether
/// the read unquotes. Only a path of names written as identifiers and of indexes (`[0]`, `[last]`,
/// `[last-1]`) is read: a wildcard, a range or a second path gathers values into an array, and a quoted
/// name may hold an escape.
pub(crate) fn member(e: &Expr) -> Option<(&Expr, Vec<JsonStep>, bool)> {
    fn bare(mut e: &Expr) -> &Expr {
        while let Expr::Nested(inner) = e {
            e = inner;
        }
        e
    }
    fn found(e: &Expr) -> Option<(&Expr, &Expr)> {
        match bare(e) {
            Expr::BinaryOp { left, op: ast::BinaryOperator::Arrow, right } => Some((left, right)),
            Expr::Function(f) if f.over.is_none() && name(f) == "json_extract" => match args(f)?.as_slice() {
                [column, path] => Some((*column, *path)),
                _ => None,
            },
            _ => None,
        }
    }
    let (column, path, text) = match bare(e) {
        Expr::BinaryOp { left, op: ast::BinaryOperator::LongArrow, right } => (left.as_ref(), right.as_ref(), true),
        Expr::Function(f) if f.over.is_none() && name(f) == "json_unquote" => match args(f)?.as_slice() {
            [inner] => found(*inner).map(|(column, path)| (column, path, true))?,
            _ => return None,
        },
        e => found(e).map(|(column, path)| (column, path, false))?,
    };
    let column = bare(column);
    if !matches!(column, Expr::Identifier(_) | Expr::CompoundIdentifier(_)) {
        return None;
    }
    let path = string_const(path)?;
    let plain = |key: &&str| key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '$') && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    let digits = |n: &str| n.bytes().all(|b| b.is_ascii_digit()).then(|| n.parse::<i32>().ok()).flatten();
    let (mut steps, mut rest) = (Vec::new(), path.strip_prefix('$')?);
    while !rest.is_empty() {
        let step;
        (step, rest) = match rest.strip_prefix('.') {
            Some(named) => {
                let (key, rest) = named.split_at(named.find(['.', '[']).unwrap_or(named.len()));
                (JsonStep::Key(Some(key).filter(plain)?.to_string()), rest)
            }
            None => {
                let (index, rest) = rest.strip_prefix('[')?.split_once(']')?;
                let index = match index.strip_prefix("last") {
                    Some("") => -1,
                    Some(back) => -1 - digits(back.strip_prefix('-')?)?,
                    None => digits(index)?,
                };
                (JsonStep::Cell(index), rest)
            }
        };
        steps.push(step);
    }
    (!steps.is_empty()).then_some((column, steps, text))
}

fn string_const(e: &Expr) -> Option<String> {
    match e {
        Expr::Value(v) => match &v.value {
            Value::SingleQuotedString(s) | Value::DoubleQuotedString(s) => Some(s.clone()),
            _ => None,
        },
        Expr::Nested(inner) => string_const(inner),
        _ => None,
    }
}

/// The functions MySQL holds for a truth value, each 1 or 0 (or NULL), as its `Item_bool_func`s and what else
/// answers `is_bool_func()` say (8.4.11's source).
const TESTS: &[&str] = &[
    "isnull", "regexp_like", "json_contains", "json_contains_path", "json_overlaps", "json_schema_valid", "json_valid", "is_uuid", "is_ipv4", "is_ipv4_compat", "is_ipv4_mapped", "is_ipv6", "gtid_subset", "st_isclosed",
    "st_isempty", "st_issimple", "st_isvalid", "st_contains", "st_crosses", "st_disjoint", "st_equals", "st_intersects", "st_overlaps", "st_touches", "st_within", "mbrcontains", "mbrcoveredby", "mbrcovers",
    "mbrdisjoint", "mbrequals", "mbrintersects", "mbroverlaps", "mbrtouches", "mbrwithin",
];

/// Whether an expression is a test itself, which MySQL computes as 1 or 0 (or NULL). A function is the
/// built-in only under its plain name ([`name`]).
fn tests(e: &Expr) -> bool {
    use ast::{BinaryOperator as B, UnaryOperator as U};
    match e {
        Expr::Value(v) => matches!(v.value, Value::Boolean(_)),
        Expr::BinaryOp { op, .. } => matches!(op, B::Eq | B::NotEq | B::Lt | B::LtEq | B::Gt | B::GtEq | B::Spaceship | B::And | B::Or | B::Xor),
        Expr::UnaryOp { op, .. } => matches!(op, U::Not | U::BangNot),
        Expr::IsNull(_) | Expr::IsNotNull(_) | Expr::IsTrue(_) | Expr::IsNotTrue(_) | Expr::IsFalse(_) | Expr::IsNotFalse(_) | Expr::IsUnknown(_) | Expr::IsNotUnknown(_) => true,
        Expr::InList { .. } | Expr::InSubquery { .. } | Expr::Between { .. } | Expr::Like { .. } | Expr::RLike { .. } | Expr::Exists { .. } | Expr::AnyOp { .. } | Expr::AllOp { .. } | Expr::MemberOf(_) => true,
        Expr::Function(f) => f.over.is_none() && TESTS.contains(&name(f).as_str()),
        _ => false,
    }
}

/// Per result column of a statement the engine reads as the server does, whether it is a truth
/// value, which MySQL computes as the integer 1 or 0 (or NULL) and nothing else: a comparison,
/// `IS`, `IN`, `BETWEEN`, `LIKE`, `REGEXP`, `EXISTS`, `NOT`, `AND`, `OR`, `XOR`, `TRUE` or `FALSE`,
/// a function that tests (`json_contains`, `is_uuid`), and a `CASE`, `IF`, `COALESCE`, `IFNULL`, `NULLIF` or scalar subquery whose every value is one
/// (a NULL among them). Every arm of a set operation must agree. `width` is the result's columns:
/// the items before a wildcard count from the start and those after the last one from the end,
/// and what a wildcard expands to is no truth value. Empty where a form the walk does not read
/// leaves the positions unknown.
pub fn truths(q: &Query, width: usize) -> Vec<bool> {
    let Some(items) = body_truths(q.body.as_ref()) else { return Vec::new() };
    let head = items.iter().take_while(|i| i.is_some()).count();
    if head == items.len() {
        return if items.len() == width { items.into_iter().map(|b| b == Some(Bit::Truth)).collect() } else { Vec::new() };
    }
    let tail = items.iter().rev().take_while(|i| i.is_some()).count();
    if head + tail > width {
        return Vec::new();
    }
    (0..width)
        .map(|i| {
            let item = if i < head { items[i] } else if i >= width - tail { items[items.len() - (width - i)] } else { None };
            item == Some(Bit::Truth)
        })
        .collect()
}

/// What an expression computes, as far as a truth value goes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Bit {
    Truth,
    Null,
    Other,
}

/// Each select item's [`Bit`], `None` for a wildcard; `None` for a body the walk does not read,
/// and for a set operation with a wildcard, whose arms may line up otherwise.
fn body_truths(body: &SetExpr) -> Option<Vec<Option<Bit>>> {
    match body {
        SetExpr::Select(select) => Some(
            select
                .projection
                .iter()
                .map(|item| match item {
                    SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => Some(bit(e)),
                    _ => None,
                })
                .collect(),
        ),
        SetExpr::Query(q) => body_truths(q.body.as_ref()),
        SetExpr::SetOperation { left, right, .. } => {
            let (left, right) = (body_truths(left)?, body_truths(right)?);
            let whole = |side: &[Option<Bit>]| side.iter().all(Option::is_some);
            (left.len() == right.len() && whole(&left) && whole(&right)).then(|| left.into_iter().zip(right).map(|(l, r)| Some(both(&[l?, r?]))).collect())
        }
        _ => None,
    }
}

/// A value that is one of `bits`: a truth value where each is one or NULL, and one is.
fn both(bits: &[Bit]) -> Bit {
    if bits.iter().any(|b| *b == Bit::Other) {
        Bit::Other
    } else if bits.contains(&Bit::Truth) {
        Bit::Truth
    } else {
        Bit::Null
    }
}

/// Whether the server computes an expression as a truth value: a test ([`tests`]), and what passes one
/// through. A parenthesis is not there for the server.
fn bit(e: &Expr) -> Bit {
    match e {
        _ if tests(e) => Bit::Truth,
        Expr::Nested(inner) => bit(inner),
        Expr::Value(v) if matches!(v.value, Value::Null) => Bit::Null,
        // A scalar subquery is its one item's value, or NULL where it finds no row.
        Expr::Subquery(q) => match body_truths(q.body.as_ref()).as_deref() {
            Some([Some(b)]) => both(&[*b, Bit::Null]),
            _ => Bit::Other,
        },
        Expr::Case { conditions, else_result, .. } => {
            let mut bits: Vec<Bit> = conditions.iter().map(|when| bit(&when.result)).collect();
            bits.push(else_result.as_deref().map_or(Bit::Null, bit));
            both(&bits)
        }
        Expr::Function(f) if f.over.is_none() => {
            let Some(args) = args(f) else { return Bit::Other };
            match (name(f).as_str(), args.as_slice()) {
                ("coalesce", [_, ..]) | ("ifnull", [_, _]) => both(&args.iter().map(|a| bit(a)).collect::<Vec<_>>()),
                ("if", [_, then, otherwise]) => both(&[bit(then), bit(otherwise)]),
                ("nullif", [first, _]) => both(&[bit(first), Bit::Null]),
                _ => Bit::Other,
            }
        }
        _ => Bit::Other,
    }
}

/// How many aggregate calls a text has, a name inside a string among them, and whether it may
/// have a window function.
pub(crate) fn aggregates_in(text: &str) -> (usize, bool) {
    let text = text.to_ascii_lowercase();
    let calls = |name: &&str| text.match_indices(&format!("{name}(")).filter(|(at, _)| !text[..*at].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_')).count();
    (crate::mysql::AGGREGATES.iter().map(calls).sum(), text.contains(" over ") || text.contains(" over("))
}

/// How many calls of an aggregate over a window (`count(*) over ()`) an expression makes, one in the
/// select list of its subqueries among them.
fn window_aggregates(e: &Expr) -> usize {
    let parts = match e {
        Expr::Function(f) => crate::mysql::call_args(f).0,
        Expr::Subquery(q) => q.body.as_select().map(|s| s.projection.iter().filter_map(crate::mysql::item_expr).collect()).unwrap_or_default(),
        _ => crate::mysql::operands(e).unwrap_or_default(),
    };
    let own = matches!(e, Expr::Function(f) if f.over.is_some() && crate::mysql::AGGREGATES.contains(&name(f).as_str()));
    usize::from(own) + parts.into_iter().map(window_aggregates).sum::<usize>()
}

/// The scalar subqueries among an expression's parts, as far as the walk reads; it does not
/// look inside one.
fn subqueries<'e>(e: &'e Expr, out: &mut Vec<&'e Query>) {
    match e {
        Expr::Subquery(q) => out.push(q),
        Expr::Function(f) => args(f).unwrap_or_default().into_iter().for_each(|arg| subqueries(arg, out)),
        _ => crate::mysql::operands(e).unwrap_or_default().into_iter().for_each(|x| subqueries(x, out)),
    }
}

/// Whether an expression calls a window function of its own query: not inside a subquery.
fn calls_window(e: &Expr) -> bool {
    match e {
        Expr::Function(f) => f.over.is_some() || args(f).is_some_and(|a| a.into_iter().any(calls_window)),
        _ => crate::mysql::operands(e).is_some_and(|operands| operands.into_iter().any(calls_window)),
    }
}

/// Whether an expression is an empty value ([`empty_value`]) of a shape's own kind: an array for an
/// array and an object for an object of any keys. A shape under a guard is its own.
fn is_empty(shape: &Shape, e: &Expr) -> bool {
    match shape {
        Shape::Array { .. } => matches!(empty_value(e), Some(Shape::Tuple { .. })),
        Shape::Record { .. } => matches!(empty_value(e), Some(Shape::Object { .. })),
        Shape::Guarded { shape, .. } => is_empty(shape, e),
        _ => false,
    }
}

/// The empty array or object an expression is, never NULL: `json_array()` or `json_object()`, or the
/// text of one cast to JSON.
fn empty_value(e: &Expr) -> Option<Shape> {
    let array = match e {
        Expr::Nested(inner) => return empty_value(inner),
        Expr::Function(f) if args(f).is_some_and(|a| a.is_empty()) && f.over.is_none() => match name(f).as_str() {
            "json_array" => true,
            "json_object" => false,
            _ => return None,
        },
        Expr::Cast { expr, data_type: DataType::JSON, .. } => match expr.as_ref() {
            Expr::Value(v) => match &v.value {
                Value::SingleQuotedString(s) => match s.split_whitespace().collect::<String>().as_str() {
                    "[]" => true,
                    "{}" => false,
                    _ => return None,
                },
                _ => return None,
            },
            _ => return None,
        },
        _ => return None,
    };
    Some(if array { Shape::Tuple { items: Vec::new(), non_null: true, skips_nulls: false } } else { Shape::Object { fields: Vec::new(), non_null: true, skips_nulls: false } })
}

#[cfg(test)]
mod tests {
    use super::*;
    use syntax::mysql::ast::Statement;

    fn query(sql: &str) -> Query {
        let mut v = crate::mysql::parse_default(sql).unwrap();
        let Statement::Query(q) = v.pop().unwrap() else { panic!("not a query") };
        *q
    }

    #[test]
    fn nested_fetch_plans_two_probes() {
        let q = query("select u.id, (select coalesce(json_arrayagg(json_object('id', p.id, 'title', p.title)), json_array()) from posts p where p.user_id = u.id) as posts, json_object('email', u.email, 'n', u.id + ?) as meta from users u where u.id = ?");
        let plan = plan(&q, &Columns::new());
        assert_eq!(plan.probes.len(), 2);
        assert_eq!(plan.probes[0].sql, "SELECT p.id, p.title FROM posts p");
        assert_eq!(plan.probes[0].wider.as_deref(), Some("SELECT p.id, p.title FROM users u, posts p"));
        assert_eq!(plan.probes[1].sql, "SELECT u.email, u.id + ? FROM users u");
        assert_eq!(plan.probes[1].wider, None);
        let posts = Shape::Array { items: Box::new(Shape::Object { fields: vec![("id".into(), Shape::Column { probe: 0, index: 0 }), ("title".into(), Shape::Column { probe: 0, index: 1 })], non_null: true, skips_nulls: false }), non_null: true, distinct: false, skips_nulls: false };
        let meta = Shape::Object { fields: vec![("email".into(), Shape::Column { probe: 1, index: 0 }), ("n".into(), Shape::Column { probe: 1, index: 1 })], non_null: true, skips_nulls: false };
        assert_eq!(plan.columns, vec![(1, posts), (2, meta)]);
    }

    #[test]
    fn an_array_of_values_is_a_tuple_of_them() {
        let column = |probe, index| Shape::Column { probe, index };
        let tuple = |items, non_null| Shape::Tuple { items, non_null, skips_nulls: false };
        let q = query("select json_array(u.id, u.name = 'x', null, json_object('n', u.n)) as a, json_array() as none from users u");
        let plan = plan(&q, &Columns::new());
        assert_eq!(plan.probes.iter().map(|p| p.sql.as_str()).collect::<Vec<_>>(), ["SELECT u.id, u.name = 'x', NULL, u.n FROM users u"]);
        assert_eq!(plan.truths, vec![(0, 1)]);
        let object = Shape::Object { fields: vec![("n".into(), column(0, 3))], non_null: true, skips_nulls: false };
        assert_eq!(plan.columns, vec![(0, tuple(vec![column(0, 0), column(0, 1), column(0, 2), object], true)), (1, tuple(vec![], true))]);
        let list = super::plan(&query("select json_arrayagg(json_array(u.id = 1)) as list from users u"), &Columns::new());
        assert_eq!(list.truths, vec![(0, 0)]);
        assert_eq!(list.columns, vec![(0, Shape::Array { items: Box::new(tuple(vec![column(0, 0)], true)), non_null: false, distinct: false, skips_nulls: false })]);
    }

    #[test]
    fn no_tuple_takes_a_probe_an_object_needs() {
        let shapes = |plan: Plan| plan.columns.into_iter().map(|(place, shape)| (place, matches!(shape, Shape::Tuple { .. }))).collect::<Vec<_>>();
        let nested = |n: usize| (0..n).map(|i| format!("(select json_object('t', p.title) from posts p where p.id = {i}) as c{i}")).collect::<Vec<_>>().join(", ");
        let wide = |n: usize| query(&format!("select json_array((select max(p.id) from posts p)) as t, {}, json_object('n', u.n) as o from users u", nested(n)));
        // However many objects follow it, the tuple and every one of them are typed.
        for n in [6, 7, 40] {
            assert_eq!(shapes(plan(&wide(n), &Columns::new())), std::iter::once((0, true)).chain((1..n + 2).map(|place| (place, false))).collect::<Vec<_>>(), "{n}");
        }
        // Where each select item is planned apart too.
        let objects = |n: usize| query(&format!("select json_array(u.n) as t, {} from users u", (0..n).map(|i| format!("json_object('n', u.n) as c{i}")).collect::<Vec<_>>().join(", ")));
        assert_eq!([7, 8, 9].map(|n| { let p = plan_apart(&objects(n), &Columns::new()); (p.probes.len(), shapes(p)[0]) }), [(8, (0, true)), (9, (0, true)), (10, (0, true))]);
        // Its values are asked for in probes of their own, beside an object and inside one.
        for sql in ["select json_array(count(*)) as t, json_object('p', any_value(u.n)) as o, u.id as k from users u group by k", "select json_object('p', any_value(u.n), 't', json_array(count(*))) as o, u.id as k from users u group by k"] {
            let mut probes: Vec<String> = plan(&query(sql), &Columns::new()).probes.into_iter().map(|p| p.sql).collect();
            probes.sort();
            assert_eq!(probes, ["SELECT any_value(u.n) FROM users u", "SELECT count(*) FROM users u"], "{sql}");
        }
        // The guard around one too.
        let guarded = plan(&query("select json_object('n', u.n, 't', coalesce(json_array(u.id), u.name)) as o from users u"), &Columns::new());
        assert_eq!(guarded.probes.iter().map(|p| p.sql.as_str()).collect::<Vec<_>>(), ["SELECT u.n FROM users u", "SELECT u.id, coalesce(json_object(), u.name) FROM users u"]);
    }

    #[test]
    fn a_tuple_is_nulled_and_guarded_as_an_object_is() {
        let shape = |sql: &str| plan(&query(sql), &Columns::new()).columns.pop().map(|(_, shape)| shape);
        let non_null = |sql: &str| match shape(sql) {
            Some(Shape::Tuple { non_null, .. }) => Some(non_null),
            other => panic!("{sql}: {other:?}"),
        };
        // Never NULL, through a guard and a cast to JSON.
        assert_eq!(non_null("select json_array(u.id) as o from users u"), Some(true));
        assert_eq!(non_null("select coalesce(json_array(u.id), json_array()) as o from users u"), Some(true));
        assert_eq!(non_null("select cast(json_array(u.id) as json) as o from users u"), Some(true));
        // NULL where a scalar subquery finds no row, and in a super-aggregate row.
        assert_eq!(non_null("select (select json_array(p.id) from posts p where p.user_id = u.id) as o from users u"), Some(false));
        assert_eq!(non_null("select json_array(u.id) as o from users u group by u.id with rollup"), Some(false));
        // A fallback to an empty array past a NULL is another array than the tuple: one of the two.
        let rolled = shape("select coalesce(json_array(u.id), json_array()) as o from users u group by u.id with rollup");
        assert!(matches!(&rolled, Some(Shape::Nullable(inner)) if matches!(inner.as_ref(), Shape::Choice { first: true, arms } if matches!(arms[..], [Shape::Tuple { non_null: false, .. }, Shape::Tuple { ref items, .. }] if items.is_empty()))), "{rolled:?}");
    }

    #[test]
    fn an_aggregate_beside_a_column_is_probed_under_the_group_by() {
        let probes = |sql: &str| plan(&query(sql), &Columns::new()).probes.into_iter().map(|p| p.sql).collect::<Vec<_>>();
        // The statement's own expressions under its GROUP BY, its bare columns and the arguments
        // of its aggregates without it.
        assert_eq!(
            probes("select json_object('id', u.id, 'n', count(p.id), 'titles', json_arrayagg(p.title)) as o from users u left join posts p on p.user_id = u.id group by u.id"),
            vec!["SELECT u.id, p.title FROM users u LEFT JOIN posts p ON p.user_id = u.id", "SELECT count(p.id) FROM users u LEFT JOIN posts p ON p.user_id = u.id GROUP BY u.id"]
        );
        // With no GROUP BY, a column beside an aggregate is NULL over no rows: it stays beside it.
        assert_eq!(probes("select json_object('name', name, 'n', count(*)) as o from users where false"), vec!["SELECT name, count(*) FROM users"]);
        // A GROUP BY by position or by an alias names the probe's own columns, so it is not carried.
        assert_eq!(probes("select json_object('n', count(*)) as o, user_id as uid from posts group by uid"), vec!["SELECT count(*) FROM posts"]);
        assert_eq!(probes("select json_object('n', count(*)) as o, user_id from posts group by 2"), vec!["SELECT count(*) FROM posts"]);
        assert_eq!(probes("select json_object('n', count(*)) as o, user_id from posts group by +2"), vec!["SELECT count(*) FROM posts"]);
        // Nor is one WITH ROLLUP, and the server takes no column beside an aggregate without it.
        for group in ["uid", "user_id with rollup"] {
            assert_eq!(probes(&format!("select json_object('user', user_id, 'n', count(*), 'ids', json_arrayagg(id), 'any', case when count(*) > 1 then 1 end) as o, user_id as uid from posts group by {group}")), vec!["SELECT user_id, id FROM posts", "SELECT count(*), CASE WHEN count(*) > 1 THEN 1 END FROM posts"], "{group}");
        }
        // A scalar subquery's own, under its GROUP BY, whatever its ORDER BY aggregates.
        assert_eq!(
            probes("select (select json_object('name', u.name, 'posts', count(*)) from users u join posts p on p.user_id = u.id group by u.id order by count(*) desc limit 1) as j"),
            vec!["SELECT u.name FROM users u JOIN posts p ON p.user_id = u.id", "SELECT count(*) FROM users u JOIN posts p ON p.user_id = u.id GROUP BY u.id"]
        );
        // An aggregate of the query around the subquery is one value for all of its rows, never
        // grouped by its GROUP BY.
        assert_eq!(probes("select (select json_object('title', p.title, 'n', max(u.id)) from posts p group by p.title limit 1) as j from users u"), vec!["SELECT p.title FROM posts p", "SELECT max(u.id) FROM posts p"]);
    }

    #[test]
    fn a_value_beside_an_aggregate_with_no_group_by_or_under_a_rollup_may_be_null() {
        let fields = |sql: &str| match plan(&query(sql), &Columns::new()).columns.pop() {
            Some((_, Shape::Object { fields, .. })) => fields.into_iter().map(|(k, s)| (k, matches!(s, Shape::Nullable(_)))).collect::<Vec<_>>(),
            other => panic!("{other:?}"),
        };
        let pairs = |list: &[(&str, bool)]| list.iter().map(|(k, n)| (k.to_string(), *n)).collect::<Vec<_>>();
        // Over no rows the one row holds NULL in every column outside an aggregate's call, but a
        // constant is itself, and the aggregate says its own.
        assert_eq!(fields("select json_object('name', name, 't', true, 'n', count(*), 'a', json_arrayagg(id)) as o from users"), pairs(&[("name", true), ("t", false), ("n", false), ("a", false)]));
        // Under a GROUP BY every group has a row; a window function is no aggregate.
        assert_eq!(fields("select json_object('name', name, 'n', count(*)) as o from users group by name"), pairs(&[("name", false), ("n", false)]));
        assert_eq!(fields("select json_object('id', id, 'r', row_number() over ()) as o from users"), pairs(&[("id", false), ("r", false)]));
        // An aggregate over a window is none of the query's, but for one its window is ordered by.
        assert_eq!(fields("select json_object('id', id, 'n', count(*) over ()) as o from users"), pairs(&[("id", false), ("n", false)]));
        assert_eq!(fields("select json_object('id', any_value(id), 'n', sum(count(*)) over ()) as o from users"), pairs(&[("id", true), ("n", false)]));
        assert_eq!(fields("select json_object('id', id, 'n', (select max(p.id) over () from posts p limit 1)) as o from users"), pairs(&[("id", false), ("n", false)]));
        assert_eq!(fields("select json_object('id', any_value(u.id), 'n', count(*) over w) as o from users u window w as (order by (select max(u.id) from posts p limit 1))"), pairs(&[("id", true), ("n", true)]));
        // A window reads that row too, where an aggregate's argument reads rows that are there.
        let items = |sql: &str| match plan(&query(sql), &Columns::new()).columns.pop() {
            Some((_, Shape::Object { fields, .. })) => fields.into_iter().filter_map(|(_, s)| if let Shape::Array { items, .. } = s { Some(matches!(*items, Shape::Nullable(_))) } else { None }).collect::<Vec<_>>(),
            other => panic!("{other:?}"),
        };
        assert_eq!(items("select json_object('w', json_arrayagg(any_value(name)) over (), 'a', json_arrayagg(name), 'n', count(*)) as o from users"), [true, false]);
        assert_eq!(items("select json_object('w', json_arrayagg(name) over (), 'a', json_arrayagg(name) over (partition by id)) as o from users"), [false, false]);
        // A super-aggregate row nulls what it groups by, in the row a subquery reads too.
        assert_eq!(fields("select json_object('name', name, 'n', count(*)) as o from users group by name with rollup"), pairs(&[("name", true), ("n", true)]));
        let sub = plan(&query("select (select json_object('k', u.id, 'c', count(*)) from posts p group by p.user_id limit 1) as o from users u group by u.id with rollup"), &Columns::new());
        let Some((_, Shape::Object { fields, .. })) = sub.columns.first() else { panic!("{:?}", sub.columns) };
        assert!(matches!(fields[0].1, Shape::Nullable(_)), "{fields:?}");
        // An aggregate's argument in a subquery reads the rolled-up row of the query around it.
        let sub = plan(&query("select (select json_object('a', json_arrayagg(u.id)) from posts p limit 1) as o from users u group by u.id with rollup"), &Columns::new());
        let Some((_, Shape::Object { fields, .. })) = sub.columns.first() else { panic!("{:?}", sub.columns) };
        assert!(matches!(&fields[0].1, Shape::Array { items, .. } if matches!(items.as_ref(), Shape::Nullable(_))), "{fields:?}");
        // Over no rows, a subquery that reads the row of a query aggregating with no GROUP BY is NULL.
        let sub = plan(&query("select (select json_object('n', count(*), 's', (select json_object('c', count(*), 'k', any_value(x.name)) from posts p)) from users x) as o"), &Columns::new());
        let Some((_, Shape::Object { fields, .. })) = sub.columns.first() else { panic!("{:?}", sub.columns) };
        assert!(matches!(fields[1].1, Shape::Object { non_null: false, .. }), "{fields:?}");
    }

    #[test]
    fn a_probe_that_names_a_window_carries_the_clause_that_defines_it() {
        let probes = |sql: &str| plan(&query(sql), &Columns::new()).probes.into_iter().map(|p| p.sql).collect::<Vec<_>>();
        assert_eq!(
            probes("select json_object('n', rank() over w, 'm', sum(u.n) over (v rows ? preceding)) as a, json_object('id', u.id) as b from users u window w as (order by u.id), v as (w)"),
            ["SELECT rank() OVER w, sum(u.n) OVER (v ROWS ? PRECEDING), u.n, u.id FROM users u WINDOW w AS (ORDER BY u.id), v AS (w)"]
        );
        // A subquery's own clause, and of any clause only what the values name: a call in a CASE, a
        // window another copies, and no column of a window's name, nor a window of a query inside.
        assert_eq!(
            probes("select (select json_object('n', rank() over w) from posts p window w as (order by p.id) limit 1) as a, json_object('n', rank() over (order by u.id)) as b from users u window w as (order by u.id)"),
            ["SELECT rank() OVER w FROM posts p WINDOW w AS (ORDER BY p.id)", "SELECT rank() OVER (ORDER BY u.id) FROM users u"]
        );
        assert_eq!(
            probes("select json_object('n', case when u.n > 0 then rank() over (W) end) as a from users u window v as (order by count(*)), w as (x), x as (order by ?)"),
            ["SELECT CASE WHEN u.n > 0 THEN rank() OVER (W) END FROM users u WINDOW w AS (x), x AS (ORDER BY ?)"]
        );
        for value in ["w", "`w`", "u.w", "(select max(p.w) from posts p)", "exists (select rank() over w from posts p window w as (order by p.id))"] {
            let [sql] = &probes(&format!("select json_object('v', {value} = 1) as a from users u window w as (order by u.id)"))[..] else { panic!("{value}") };
            assert!(sql.ends_with(" FROM users u"), "{sql}");
        }
        // In the derived table a subquery's FROM is read in, and beside the GROUP BY.
        let wider = plan(&query("select (select json_object('n', rank() over w) from comments c join users u on u.id = c.user_id and c.post_id = p.id window w as (order by c.id) limit 1) as a from posts p"), &Columns::new()).probes.remove(0).wider;
        assert_eq!(wider.as_deref(), Some("SELECT reylo_probe.* FROM posts p, LATERAL (SELECT rank() OVER w AS a0 FROM comments c JOIN users u ON u.id = c.user_id AND c.post_id = p.id WINDOW w AS (ORDER BY c.id)) AS reylo_probe"));
        assert_eq!(probes("select json_object('n', sum(count(*)) over w) as a from users u group by u.name window w as (order by u.name)"), ["SELECT sum(count(*)) OVER w FROM users u GROUP BY u.name WINDOW w AS (ORDER BY u.name)"]);
    }

    #[test]
    fn columns_planned_apart_share_no_probe() {
        let sql = |plan: Plan| (plan.probes.into_iter().map(|p| p.sql).collect::<Vec<_>>(), plan.shared);
        let q = query("select u.id as k, json_object('n', rank() over w) as a, json_object('id', u.id, 's', u.name) as b, (select json_object('t', p.title) from posts p limit 1) as c from users u group by k window w as (order by count(*))");
        assert_eq!(sql(plan(&q, &Columns::new())), (vec!["SELECT rank() OVER w, u.id, u.name FROM users u WINDOW w AS (ORDER BY count(*))".to_string(), "SELECT p.title FROM posts p".to_string()], vec![0]));
        assert_eq!(sql(plan_apart(&q, &Columns::new())), (vec!["SELECT rank() OVER w FROM users u WINDOW w AS (ORDER BY count(*))".to_string(), "SELECT u.id, u.name FROM users u".to_string(), "SELECT p.title FROM posts p".to_string()], vec![]));
        // A column's values under the GROUP BY and without it are two probes, shared or its own.
        let q = query("select json_object('k', u.n, 'c', count(*)) as a, json_object('id', u.id, 'm', max(u.n)) as b from users u group by u.id, u.n");
        assert_eq!(sql(plan(&q, &Columns::new())), (vec!["SELECT u.n, u.id FROM users u".to_string(), "SELECT count(*), max(u.n) FROM users u GROUP BY u.id, u.n".to_string()], vec![0, 1]));
        assert_eq!(plan_apart(&q, &Columns::new()).probes.len(), 4);
        // However many probes asking for the aggregates apart takes, every column is typed.
        let nested = |n: usize| (0..n).map(|i| format!("(select json_object('t', p.title) from posts p where p.id = {i}) as c{i}")).collect::<Vec<_>>().join(", ");
        let grouped = |n: usize| query(&format!("select u.id as k, json_object('one', 1, 'count', count(*)) as a, {} from users u group by k", nested(n)));
        assert_eq!(plan(&grouped(7), &Columns::new()).columns.len(), 8);
        // A tuple that mixes a value with an aggregate stays a tuple.
        let tuple = |n: usize| query(&format!("select u.id as k, json_array(1, max(u.n)) as t, {} from users u group by k", nested(n)));
        let tuples = |p: Plan| p.columns.iter().filter(|(_, shape)| matches!(shape, Shape::Tuple { .. })).count();
        assert_eq!([6, 7].map(|n| tuples(plan(&tuple(n), &Columns::new()))), [1, 1]);
        // An aggregate in a window call's argument goes apart from the key too.
        let windowed: Vec<String> = plan(&query("select u.name as k, json_object('name', u.name, 'all', json_arrayagg(sum(u.n)) over ()) as d from users u group by k"), &Columns::new()).probes.into_iter().map(|p| p.sql).collect();
        assert_eq!(windowed, ["SELECT u.name FROM users u", "SELECT sum(u.n) FROM users u"]);
    }

    #[test]
    fn a_truth_value_inside_a_constructor_is_marked_boolean() {
        let q = query("select json_object('t', true, 'c', u.id > 0, 'in', u.id in (1, 2), 'not', not (u.id = 1), 'n', u.id, 's', u.name) as o from users u");
        let plan = plan(&q, &Columns::new());
        assert_eq!(plan.probes[0].sql, "SELECT true, u.id > 0, u.id IN (1, 2), NOT (u.id = 1), u.id, u.name FROM users u");
        assert_eq!(plan.truths, vec![(0, 0), (0, 1), (0, 2), (0, 3)]);
    }

    #[test]
    fn a_truth_value_is_marked_wherever_it_stands() {
        let marks = |sql: &str| plan(&query(sql), &Columns::new()).truths;
        // Written as `true` or as 1, beside an aggregate, in one, in a subquery and under a ROLLUP.
        assert_eq!(marks("select json_object('t', u.id = 1, 'm', max(u.n), 'c', max(u.id) = 1, 'l', true, 'n', u.n) as o from users u group by u.id"), vec![(0, 0), (0, 2), (0, 3)]);
        assert_eq!(marks("select json_arrayagg(u.id = 1) as o from users u"), vec![(0, 0)]);
        assert_eq!(marks("select json_object('b', u.id > 1) as o from users u group by u.n with rollup"), vec![(0, 0)]);
        assert_eq!(marks("select json_object('t', (select p.id = 1 from posts p limit 1), 'l', (select true)) as o from users u"), vec![(0, 0), (0, 1)]);
        // What passes one through is one, and what computes with one is not.
        assert_eq!(marks("select json_object('c', coalesce(u.id = 1, false), 'i', if(u.n, u.id = 1, null), 'm', max(u.id = 1), 's', (u.id = 1) + 0) as o from users u"), vec![(0, 0), (0, 1)]);
        // A function that tests is a truth value, and any other a number, but for STRCMP's, whose sign is lost.
        assert_eq!(marks("select json_object('t', isnull(u.n), 'j', json_contains(u.tags, '1'), 'a', u.n > all (select 1), 'b', !u.n, 'n', u.n & 1, 'f', field(u.n, 1), 's', mine(u.n)) as o from users u"), vec![(0, 0), (0, 1), (0, 2), (0, 3)]);
        assert!(matches!(plan(&query("select json_object('s', strcmp(u.name, 'a')) as o from users u"), &Columns::new()).columns.pop(), Some((_, Shape::Object { fields, .. })) if fields[0].1 == Shape::Unknown));
    }

    #[test]
    fn a_guard_keeps_the_shape_it_has_itself() {
        let shape = |item: &str| plan(&query(&format!("select {item} as o from users u")), &Columns::new()).columns.pop().map(|(_, shape)| shape);
        let list = |non_null: bool| Some(Shape::Array { items: Box::new(Shape::Column { probe: 0, index: 0 }), non_null, distinct: false, skips_nulls: false });
        assert_eq!(shape("json_arrayagg(u.id)"), list(false));
        for guard in ["json_array()", "cast('[]' as json)", "cast(' [ ] ' as json)", "json_array(), (json_array())"] {
            assert_eq!(shape(&format!("coalesce(json_arrayagg(u.id), {guard})")), list(true), "{guard}");
        }
        assert_eq!(shape("ifnull(json_arrayagg(u.id), json_array())"), list(true));
        assert_eq!(shape("coalesce(json_arrayagg(u.id), null, json_array())"), list(true));
        // Any other JSON the statement builds is the other value it may take ([`Builder::coalesced`]).
        let either = |item: &str| assert!(matches!(shape(item), Some(Shape::Choice { first: true, arms }) if arms.len() == 2), "{item}: {:?}", shape(item));
        for guard in ["json_array(null)", "json_array(1)", "json_object()"] {
            either(&format!("coalesce(json_arrayagg(u.id), {guard})"));
        }
        either("coalesce((select json_object('id', p.id) from posts p limit 1), json_object())");
        // Anything else may be the value, or NULL.
        for guard in ["'[]'", "?", "cast('null' as json)", "cast('x' as date)", "app.json_array()", "json_object(), '[]'"] {
            assert_eq!(shape(&format!("coalesce(json_arrayagg(u.id), {guard})")), None, "{guard}");
        }
        // An object aggregate under an empty object, as an array aggregate under an empty array.
        let record = |non_null: bool| Some(Shape::Record { values: Box::new(Shape::Column { probe: 0, index: 0 }), non_null, skips_nulls: false });
        assert_eq!(shape("json_objectagg(u.name, u.id)"), record(false));
        for guard in ["json_object()", "cast('{}' as json)", "cast(' { } ' as json)", "json_object(), (json_object())"] {
            assert_eq!(shape(&format!("coalesce(json_objectagg(u.name, u.id), {guard})")), record(true), "{guard}");
        }
        assert_eq!(shape("ifnull(json_objectagg(u.name, u.id), json_object())"), record(true));
        assert_eq!(shape("coalesce(json_objectagg(u.name, u.id), null, json_object())"), record(true));
        for guard in ["json_array()", "json_object('a', 1)"] {
            either(&format!("coalesce(json_objectagg(u.name, u.id), {guard})"));
        }
        for guard in ["'{}'", "?", "cast('null' as json)", "app.json_object()"] {
            assert_eq!(shape(&format!("coalesce(json_objectagg(u.name, u.id), {guard})")), None, "{guard}");
        }
        // Never NULL under a GROUP BY, it needs no guard before an empty object, and before anything
        // else inside a document it is one, as every constructor is.
        let field = |fallback: &str| match super::plan(&query(&format!("select json_object('k', coalesce(json_objectagg(u.name, u.id), {fallback})) as o from users u group by u.n")), &Columns::new()).columns.pop() {
            Some((_, Shape::Object { mut fields, .. })) => fields.remove(0).1,
            other => panic!("{other:?}"),
        };
        assert!(matches!(field("json_object()"), Shape::Record { non_null: true, .. }));
        assert!(matches!(field("'x'"), Shape::Guarded { shape, parsed: false, .. } if matches!(*shape, Shape::Record { non_null: true, .. })));
        // Its values stand in a document, as an array aggregate's do.
        assert!(matches!(shape("json_objectagg(u.name, coalesce(json_object('id', u.id), '{}'))"), Some(Shape::Record { values, .. }) if matches!(*values, Shape::Guarded { .. })));
        // A constructor that is never NULL is the value whatever follows it, where the guard is JSON
        // still: at the top the statement's column type says so, and elsewhere a probe of the guard
        // over an empty constructor, whose type is every constructor's.
        assert!(matches!(shape("coalesce(json_object('id', u.id), ?)"), Some(Shape::Object { non_null: true, .. })));
        assert!(matches!(shape("coalesce(json_object('id', u.id), u.name)"), Some(Shape::Object { non_null: true, .. })));
        let object = |index: usize| Shape::Object { fields: vec![("id".to_string(), Shape::Column { probe: 0, index })], non_null: true, skips_nulls: false };
        let planned = |item: &str| super::plan(&query(&format!("select {item} as o from users u")), &Columns::new());
        for (item, sql, parsed) in [
            ("json_object('k', coalesce(json_object('id', u.id), '{}'))", "SELECT u.id, coalesce(json_object(), '{}') FROM users u", false),
            ("json_object('k', cast(ifnull(json_object('id', u.id), ?) as json))", "SELECT u.id, ifnull(json_object(), ?) FROM users u", true),
        ] {
            let plan = planned(item);
            assert_eq!(plan.probes.iter().map(|p| p.sql.as_str()).collect::<Vec<_>>(), [sql], "{item}");
            let Some((_, Shape::Object { fields, .. })) = plan.columns.first() else { panic!("{:?}", plan.columns) };
            assert_eq!(fields[0].1, Shape::Guarded { shape: Box::new(object(0)), probe: 0, index: 1, parsed }, "{item}");
        }
        // The guard's probe reads no row of the constructor's, so it holds whatever the query groups by.
        let grouped = super::plan(&query("select p.user_id as uid, json_object('user', p.user_id, 'posts', coalesce(json_arrayagg(p.id), p.tag)) as o from posts p group by uid"), &Columns::new());
        assert_eq!(grouped.probes.iter().map(|p| p.sql.as_str()).collect::<Vec<_>>(), ["SELECT p.user_id, p.id, coalesce(json_object(), p.tag) FROM posts p"]);
        // A guard inside a guard keeps its own, and an empty array after an array needs none.
        assert!(matches!(shape("coalesce(cast(coalesce(json_object('id', u.id), '{}') as json), json_array())"), Some(Shape::Guarded { parsed: true, .. })));
        assert!(matches!(shape("json_object('l', coalesce(json_arrayagg(u.id), json_array()))"), Some(Shape::Object { fields, .. }) if matches!(fields[0].1, Shape::Array { non_null: true, .. })));
        // Guarding both levels keeps the array, never NULL.
        assert!(matches!(shape("coalesce((select coalesce(json_arrayagg(p.id), '[]') from posts p where p.user_id = u.id group by p.user_id), json_array())"), Some(Shape::Array { non_null: true, .. })));
        assert!(matches!(shape("json_object('k', coalesce((select coalesce(json_arrayagg(p.id), '[]') from posts p where p.user_id = u.id group by p.user_id), json_array()))"), Some(Shape::Object { fields, .. }) if matches!(&fields[0].1, Shape::Guarded { shape, .. } if matches!(**shape, Shape::Array { non_null: true, .. }))));
        // A subquery that may find no row nulls a guard as it does a constructor.
        assert!(matches!(shape("json_object('k', (select coalesce(json_object('id', p.id), '{}') from posts p where p.user_id = u.id))"), Some(Shape::Object { fields, .. }) if matches!(&fields[0].1, Shape::Guarded { shape, .. } if matches!(**shape, Shape::Object { non_null: false, .. }))));
        // One of a column and values that build JSON is JSON where the column is, which its own probe says.
        assert!(matches!(shape("json_object('k', coalesce(u.doc, json_array()))"), Some(Shape::Object { fields, .. }) if matches!(&fields[0].1, Shape::Guarded { shape, parsed: false, .. } if matches!(**shape, Shape::Choice { first: true, .. }))));
        assert!(matches!(shape("coalesce(u.doc, json_array())"), Some(Shape::Choice { first: true, .. })));
        assert_eq!(shape("coalesce(u.doc, '[]')"), None);
        // A guard over anything else is one value, of the type the server gives the whole call.
        let plan = plan(&query("select json_object('n', coalesce(u.n, 'none'), 'j', cast(u.name as json), 't', cast(u.id = 1 as json)) as o from users u"), &Columns::new());
        assert_eq!(plan.probes[0].sql, "SELECT coalesce(u.n, 'none'), CAST(u.name AS JSON), u.id = 1 FROM users u");
        assert_eq!(plan.truths, vec![(0, 2)]);
    }

    #[test]
    fn a_wide_statement_types_every_column() {
        // No column takes another's probes, as a sibling column or as a sibling field of one object.
        for aggregate in ["json_arrayagg(p.title)", "json_objectagg(p.id, p.title)"] {
            for n in [4, 9, 40] {
                let values: Vec<String> = (0..n).map(|i| format!("(select {aggregate} from posts p where p.id > {i})")).collect();
                let columns: Vec<String> = values.iter().enumerate().map(|(i, v)| format!("{v} as c{i}")).collect();
                let p = plan(&query(&format!("select {}, json_object('n', u.id) as last from users u", columns.join(", "))), &Columns::new());
                assert_eq!(p.columns.len(), n + 1, "{aggregate} {n}");
                let fields: Vec<String> = values.iter().enumerate().map(|(i, v)| format!("'c{i}', {v}")).collect();
                let p = plan(&query(&format!("select json_object('n', u.id, {}) as o from users u", fields.join(", "))), &Columns::new());
                assert!(matches!(&p.columns[..], [(0, Shape::Object { fields, .. })] if fields.len() == n + 1), "{aggregate} {n}");
            }
        }
    }

    #[test]
    fn an_object_aggregate_probes_its_value_alone() {
        let q = query("select json_objectagg(u.name, json_object('id', u.id, 't', u.id = 1)) as o, u.n from users u group by u.n");
        let shaped = plan(&q, &Columns::new());
        // The key is text whatever it reads, so only the value is probed.
        assert_eq!(shaped.probes.iter().map(|p| p.sql.as_str()).collect::<Vec<_>>(), ["SELECT u.id, u.id = 1 FROM users u"]);
        let Some((0, Shape::Record { values, non_null: true, .. })) = shaped.columns.first() else { panic!("{:?}", shaped.columns) };
        assert!(matches!(values.as_ref(), Shape::Object { fields, non_null: true, skips_nulls: false } if fields.len() == 2));
        assert_eq!(shaped.truths, vec![(0, 1)]);
        let plan_of = |sql: &str| plan(&query(sql), &Columns::new());
        // Over a window it has a row where its frame always holds the current one.
        assert!(matches!(plan_of("select json_objectagg(u.name, u.id) over (partition by u.n) as o from users u").columns.first(), Some((0, Shape::Record { non_null: true, .. }))));
        assert!(matches!(plan_of("select json_objectagg(u.name, u.id) over (rows between 1 following and 1 following) as o from users u").columns.first(), Some((0, Shape::Record { non_null: false, .. }))));
        assert!(matches!(plan_of("select json_objectagg(u.name, u.id) as o from users u group by u.n with rollup").columns.first(), Some((0, Shape::Record { non_null: false, .. }))));
    }

    #[test]
    fn a_window_call_reads_the_grouped_rows() {
        let probes = |sql: &str| plan(&query(sql), &Columns::new()).probes.into_iter().map(|p| p.sql).collect::<Vec<_>>();
        for mixed in ["json_arrayagg(count(*) + u.id) over ()", "json_objectagg(u.name, count(*) + u.id) over ()"] {
            // A column beside an aggregate is the GROUP BY's to allow, in a probe no other value shares.
            let aggregate = mixed.replace("count(*) + u.id", "max(u.name)");
            assert_eq!(
                probes(&format!("select json_object('id', u.id, 'n', count(*)) as o, {aggregate} as a, {mixed} as b from users u group by u.id, u.name")),
                ["SELECT u.id FROM users u", "SELECT count(*) FROM users u GROUP BY u.id, u.name", "SELECT max(u.name) FROM users u", "SELECT count(*) + u.id FROM users u GROUP BY u.id, u.name"],
                "{mixed}"
            );
            // Grouped by a name of the select list, which no probe can carry, it costs itself alone.
            assert_eq!(
                probes(&format!("select u.id as g, json_object('name', u.name, 'a', {aggregate}, 'b', {mixed}) as o from users u group by g, u.name")),
                ["SELECT u.name FROM users u", "SELECT max(u.name) FROM users u", "SELECT count(*) + u.id FROM users u"],
                "{mixed}"
            );
        }
        // An aggregate under a CASE is one, as anywhere else in the value.
        assert_eq!(
            probes("select json_object('name', u.name, 'b', json_objectagg(u.name, case when count(*) > 1 then u.id else 0 end) over ()) as o from users u group by u.id, u.name"),
            ["SELECT u.name FROM users u", "SELECT CASE WHEN count(*) > 1 THEN u.id ELSE 0 END FROM users u GROUP BY u.id, u.name"]
        );
    }

    #[test]
    fn a_case_or_an_if_whose_values_build_json_is_the_one_it_takes() {
        let planned = |sql: &str| plan(&query(sql), &Columns::new());
        let first = |sql: &str| planned(sql).columns.into_iter().next().map(|(_, s)| s);
        let probes = |sql: &str| planned(sql).probes.into_iter().map(|p| p.sql).collect::<Vec<_>>();
        let object = |key: &str, probe: usize| Shape::Object { fields: vec![(key.to_string(), Shape::Column { probe, index: 0 })], non_null: true, skips_nulls: false };
        // Each branch's values, in a probe of the rows that take it; never NULL where every branch is a constructor.
        let both = "select case when u.id > 1 then json_object('a', u.id) else json_object('b', u.name) end as o from users u";
        assert_eq!(first(both), Some(Shape::Choice { arms: vec![object("a", 0), object("b", 1)], first: false }));
        assert_eq!(probes(both), ["SELECT u.id FROM users u WHERE u.id > 1", "SELECT u.name FROM users u"]);
        assert!(matches!(first("select if(u.id > 1, json_object('a', u.id), json_array(u.name)) as o from users u"), Some(Shape::Choice { arms, first: false }) if matches!(arms[1], Shape::Tuple { .. })));
        // NULL where a branch is NULL or no ELSE is; with one branch, that branch, nullable.
        assert!(matches!(first("select case when u.id > 1 then json_object('a', u.id) when u.id > 0 then json_array() end as o from users u"), Some(Shape::Nullable(inner)) if matches!(*inner, Shape::Choice { .. })));
        assert!(matches!(first("select case u.id when 1 then json_object('a', u.id) when 2 then (null) else json_object('b', 1) end as o from users u"), Some(Shape::Nullable(_))));
        for sql in ["select if(u.id > 1, json_object('a', u.id), null) as o from users u", "select case when u.id > 1 then json_object('a', u.id) end as o from users u"] {
            assert_eq!(first(sql), Some(Shape::Object { fields: vec![("a".to_string(), Shape::Column { probe: 0, index: 0 })], non_null: false, skips_nulls: false }), "{sql}");
        }
        // A branch that may find no row is NULL where it does, and so is the whole.
        let found = "(select json_object('t', p.title) from posts p where p.user_id = u.id limit 1)";
        assert!(matches!(first(&format!("select if(u.id > 1, {found}, json_object('id', u.id)) as o from users u")), Some(ref s @ Shape::Choice { .. }) if !never_null(s)));
        assert!(matches!(first("select (select case when p.id > 1 then json_object('a', p.id) else json_array() end from posts p limit 1) as o"), Some(Shape::Nullable(inner)) if matches!(*inner, Shape::Choice { .. })));
        // A super-aggregate row may null it.
        assert!(matches!(first("select if(u.id > 1, json_object('a', u.id), json_object('b', 1)) as o from users u group by u.id with rollup"), Some(Shape::Nullable(_))));
        assert!(matches!(first("select if(count(*) > 1, json_objectagg(u.id, u.name), json_object('n', 1)) as o from users u"), Some(Shape::Choice { arms, first: false }) if matches!(arms[0], Shape::Record { .. })));
        // Nested, and inside a document, an aggregate and a cast to JSON.
        assert!(matches!(first("select json_object('d', case when u.id > 1 then json_object('a', u.id) else if(u.id > 0, json_array(), json_object()) end) as o from users u"), Some(Shape::Object { fields, .. }) if matches!(&fields[0].1, Shape::Choice { arms, .. } if matches!(arms[1], Shape::Choice { .. }))));
        assert!(matches!(first("select json_arrayagg(if(u.id > 1, json_object('a', u.id), json_array(u.id))) as o from users u"), Some(Shape::Array { items, .. }) if matches!(*items, Shape::Choice { .. })));
        assert!(matches!(first("select cast(if(u.id > 1, json_object('a', u.id), json_array()) as json) as o from users u"), Some(Shape::Choice { .. })));
        let split = planned("select if(u.id > 1, json_object('t', u.id = 1), json_object('t', u.id = 2, 'm', max(u.n))) as o from users u group by u.id");
        assert_eq!(split.truths, vec![(0, 0), (1, 0)]);
        // A branch of anything else leaves the whole one value: text, which makes it a string inside a
        // document, JSON the build cannot explain (JSON's null among it), a guard of another type, a
        // placeholder, and a function of a schema's. The select list's one is planned no more than
        // before, and a document's is one value of the type the server gives it.
        let inside = |item: &str| {
            let plan = planned(&format!("select json_object('d', {item}) as o from users u"));
            assert!(matches!(&plan.columns[0].1, Shape::Object { fields, .. } if fields[0].1 == Shape::Column { probe: 0, index: 0 }), "{item}: {:?}", plan.columns);
            assert_eq!(plan.probes.iter().map(|p| p.sql.as_str()).collect::<Vec<_>>(), [format!("SELECT {} FROM users u", query(&format!("select {item}")).body.as_select().unwrap().projection[0])], "{item}");
        };
        for other in ["'{}'", "u.doc", "cast(u.doc as json)", "cast('null' as json)", "?", "app.json_object('a', 1)", "`if`(u.n > 0, json_object('a', 1), json_object('b', 2))", "if(u.n > 0, json_object('b', 1), '{}')"] {
            let item = format!("case when u.id > 1 then json_object('a', u.id) else {other} end");
            assert_eq!(first(&format!("select {item} as o from users u")), None, "{other}");
            assert_eq!(probes(&format!("select {item} as o from users u")), Vec::<String>::new(), "{other}");
            inside(&item);
        }
        // A guard of a constructor is of the type its other arguments give it: in a document, one
        // value; at the top, still JSON where the column's type says so.
        let guarded = "if(u.id > 1, coalesce(json_object('c', u.n), u.name), json_object('b', 1))";
        inside(guarded);
        assert!(matches!(first(&format!("select {guarded} as o from users u")), Some(Shape::Choice { .. })));
        // A scalar subquery of no JSON is no such value: nothing is walked, nor any table's columns asked for.
        let scalar = planned("select u.id, case when u.id > 1 then (select sum(quantity) from entries) end as o from users u group by u.id");
        assert!(scalar.columns.is_empty() && scalar.wanted.is_empty(), "{scalar:?}");
        // A branch's values have a probe of their own, which the server's refusal of one costs no
        // other value of the select list.
        assert_eq!(probes("select json_object('a', u.name, 'd', if(u.id > 1, json_object('g', u.id), json_object())) as o from users u"), ["SELECT u.name FROM users u", "SELECT u.id FROM users u WHERE u.id > 1"]);
    }

    #[test]
    fn a_coalesce_of_values_that_build_json_is_the_first_that_is_not_null() {
        let planned = |sql: &str| plan(&query(sql), &Columns::new());
        let first = |sql: &str| planned(sql).columns.into_iter().next().map(|(_, s)| s);
        let found = "(select json_object('title', p.title) from posts p where p.user_id = u.id limit 1)";
        let choice = |sql: &str| match first(sql) {
            Some(Shape::Choice { arms, first: true }) => (arms.len(), never_null(&Shape::Choice { arms, first: true })),
            other => panic!("{sql}: {other:?}"),
        };
        assert_eq!(choice(&format!("select coalesce({found}, json_object('id', u.id)) as o from users u")), (2, true));
        assert_eq!(choice(&format!("select ifnull({found}, json_array(u.id)) as o from users u")), (2, true));
        assert_eq!(choice(&format!("select coalesce({found}, {found}) as o from users u")), (2, false));
        // A NULL value is none of them; one never NULL is the last it may take, whose followers are
        // walked for their type alone, which leaves nothing drafted.
        assert_eq!(choice(&format!("select coalesce({found}, null, json_object('id', u.id)) as o from users u")), (2, true));
        let p = planned(&format!("select coalesce({found}, json_object('id', u.id), json_object('e', u.email), json_array(u.email)) as o from users u"));
        assert!(matches!(&p.columns[0].1, Shape::Choice { arms, .. } if arms.len() == 2));
        assert!(p.probes.iter().all(|q| !q.sql.contains("email")), "{:?}", p.probes);
        // MySQL types the whole by every value, so one past the last it may take must build JSON too.
        assert_eq!(first(&format!("select coalesce({found}, json_object('id', u.id), u.name) as o from users u")), None);
        // An empty array after an array is that array where it is NULL; after anything else, one more value.
        let list = "(select json_arrayagg(p.id) from posts p where p.user_id = u.id)";
        assert!(matches!(first(&format!("select coalesce({list}, null, json_array()) as o from users u")), Some(Shape::Array { non_null: true, .. })));
        assert!(matches!(first(&format!("select coalesce({list}, {list}, cast('[]' as json)) as o from users u")), Some(Shape::Choice { arms, .. }) if matches!(arms[..], [Shape::Array { non_null: false, .. }, Shape::Array { non_null: true, .. }])));
        assert!(matches!(first(&format!("select coalesce({found}, cast('[]' as json)) as o from users u")), Some(Shape::Choice { arms, .. }) if matches!(arms[1], Shape::Tuple { non_null: true, .. })));
        // A first value that is a choice.
        assert!(matches!(first("select coalesce(case when u.id > 1 then json_object('a', u.id) end, json_array(u.id)) as o from users u"), Some(Shape::Choice { first: true, arms }) if matches!(arms[0], Shape::Object { non_null: false, .. })));
        // `json_object()` after an object aggregate is that object where it is NULL.
        let titles = "(select json_objectagg(p.id, p.title) from posts p where p.user_id = u.id)";
        for empty in ["json_object()", "cast('{}' as json)"] {
            assert!(matches!(first(&format!("select coalesce({titles}, null, {empty}) as o from users u")), Some(Shape::Record { non_null: true, .. })), "{empty}");
        }
        assert!(matches!(first(&format!("select coalesce({titles}, json_array()) as o from users u")), Some(Shape::Choice { arms, .. }) if matches!(arms[..], [Shape::Record { .. }, Shape::Tuple { non_null: true, .. }])));
        // A NULL before the first value is no value.
        assert_eq!(choice(&format!("select coalesce(null, {found}, json_object('id', u.id)) as o from users u")), (2, true));
        assert_eq!(first("select ifnull(null, json_object('id', u.id)) as o from users u"), first("select json_object('id', u.id) as o from users u"));
        // One never NULL is the value whatever JSON follows it, inside a document too, which needs no
        // probe of the whole, and so is one of another choice.
        let sure = "ifnull(json_object('cost', u.n), json_object())";
        let p = planned(&format!("select json_object('v', case when u.id > 1 then {sure} else json_object('other', u.id) end, 'w', {sure}) as o from users u"));
        assert!(matches!(&p.columns[0].1, Shape::Object { fields, .. } if matches!((&fields[0].1, &fields[1].1), (Shape::Choice { arms, .. }, Shape::Object { non_null: true, .. }) if arms.len() == 2)), "{:?}", p.columns);
        assert!(p.probes.iter().all(|q| !q.sql.to_lowercase().contains("ifnull")), "{:?}", p.probes);
        // A value that builds none leaves the whole unexplained, with nothing the ones after the first
        // drafted.
        let field = |sql: &str| {
            let p = planned(sql);
            let Some((_, Shape::Object { fields, .. })) = p.columns.into_iter().next() else { panic!("{sql}") };
            (fields.into_iter().next().unwrap().1, p.probes.into_iter().map(|q| q.sql).collect::<Vec<_>>())
        };
        for other in ["u.doc", "?", "'{}'", "cast(u.doc as json)"] {
            let sql = format!("select json_object('d', coalesce({found}, json_object('id', u.id), {other})) as o from users u");
            assert_eq!(field(&sql), (Shape::Unknown, vec!["SELECT p.title FROM posts p".to_string()]), "{other}");
        }
        // So does a first value that builds no JSON, a guard of another type around a constructor
        // among them, in a document and under a cast to JSON, which parses that guard's text.
        let guard = "(select coalesce(json_object('a', p.id), p.title) from posts p where p.user_id = u.id limit 1)";
        assert_eq!(field(&format!("select json_object('d', coalesce({guard}, json_object('b', 1))) as o from users u")).0, Shape::Unknown);
        assert_eq!(first(&format!("select cast(coalesce({guard}, json_object('c', u.id)) as json) as o from users u")), None);
        assert_eq!(field("select json_object('d', coalesce(json_object(u.name, 1), json_object('b', 1))) as o from users u"), (Shape::Unknown, Vec::new()));
        // Where the first is a choice, the whole is one value, as a choice that builds none is.
        let whole = "coalesce(if(u.id > 1, json_object('a', u.id), NULL), u.name)";
        assert_eq!(field(&format!("select json_object('d', {whole}) as o from users u")), (Shape::Column { probe: 0, index: 0 }, vec![format!("SELECT {whole} FROM users u")]));
    }

    #[test]
    fn what_a_choice_undoes_names_no_value() {
        // The first branch's truth value is drafted, then undone when the second builds none: the
        // whole takes its place in the probe, a value no mark names.
        let sql = "select json_object('o', case when u.n > 0 then json_object('t', u.id = 1) else if(u.n < 0, json_object('x', 1), '{}') end, 'p', u.id = 2) as o from users u";
        let p = plan(&query(sql), &Columns::new());
        assert_eq!(p.probes.iter().map(|q| q.sql.as_str()).collect::<Vec<_>>(), ["SELECT CASE WHEN u.n > 0 THEN json_object('t', u.id = 1) ELSE if(u.n < 0, json_object('x', 1), '{}') END, u.id = 2 FROM users u"]);
        assert_eq!(p.truths, vec![(0, 1)]);
        // Nor does a value walked for its type alone.
        let sql = "select coalesce((select json_object('t', p.id = 1) from posts p limit 1), json_object('a', 1), (select json_object('n', count(title)) from posts)) as o from users u";
        let p = plan(&query(sql), &Columns::new());
        assert_eq!((p.truths.len(), p.probes.len()), (1, 2));
        // Nor does a member read ([`member`]), whose column no probe asks for then: the value that takes
        // the undone one's place in the probe is not that member.
        let undone = "select json_object('o', case when u.n > 0 then json_object('t', u.doc->>'$.kind') else if(u.n < 0, json_object('x', 1), '{}') end, 'p', u.name) as o from users u";
        let tail = "select json_object('o', coalesce(json_object('a', 1), json_object('t', u.doc->>'$.kind')), 'p', u.name) as o from users u";
        for sql in [undone, tail] {
            let p = plan(&query(sql), &Columns::new());
            assert_eq!((p.members.len(), p.sources.len(), p.probes.len()), (0, 0, 1), "{sql}: {p:?}");
        }
        // One a kept choice reads is a member like any other.
        let kept = plan(&query("select case when u.n > 0 then json_object('t', u.doc->>'$.kind') else json_object('x', u.doc->'$.plan') end as o from users u"), &Columns::new());
        assert_eq!(kept.members.iter().map(|(leaf, m)| (*leaf, m.steps.clone(), m.text)).collect::<Vec<_>>(), [((0, 0), vec![JsonStep::Key("kind".into())], true), ((1, 0), vec![JsonStep::Key("plan".into())], false)]);
    }

    #[test]
    fn a_copy_that_reads_the_row_is_null_over_no_rows() {
        let shape = |sql: &str| plan(&query(sql), &Columns::new()).columns.pop().map(|(_, shape)| shape).unwrap_or_else(|| panic!("{sql}"));
        // A call with an aggregate among its arguments reads each of the others as a copy, taken from
        // a row: over no rows, where a query with no GROUP BY returns its one row all the same, a
        // copy that reads the row is NULL, a document as well.
        let Shape::Object { fields, .. } = shape("select json_object('d', json_object('t', any_value(name)), 'k', json_object('c', 1), 'n', count(*)) as o from users") else { panic!() };
        assert!(matches!((&fields[0].1, &fields[1].1), (Shape::Object { non_null: false, .. }, Shape::Object { non_null: true, .. })), "{fields:?}");
        assert!(matches!(shape("select json_array(json_array(any_value(id)), count(*)) as o from users"), Shape::Tuple { items, .. } if matches!(items[0], Shape::Tuple { non_null: false, .. })));
        // Under a GROUP BY every group has a row.
        let Shape::Object { fields, .. } = shape("select json_object('d', json_object('t', any_value(name)), 'n', count(*)) as o from users group by id") else { panic!() };
        assert!(matches!(fields[0].1, Shape::Object { non_null: true, .. }), "{fields:?}");
        // So are a branch or a value of a CASE, an IF or a coalesce that splits, and with it the whole.
        for sql in ["select if(count(*) >= 0, json_object('t', any_value(name)), json_array()) as o from users", "select coalesce(json_arrayagg(id), json_object('t', any_value(name))) as o from users"] {
            let found = shape(sql);
            assert!(matches!(&found, Shape::Choice { arms, .. } if arms.iter().any(|arm| matches!(arm, Shape::Object { non_null: false, .. }))) && !never_null(&found), "{sql}: {found:?}");
        }
        assert!(never_null(&shape("select if(count(*) >= 0, json_object('t', now()), json_array()) as o from users")));
        // A copy of a value whose calls may differ is one too, though it reads no column; a constant is no copy.
        assert!(!never_null(&shape("select if(count(*) >= 0, json_object('id', uuid()), json_array()) as o from users")));
        let Shape::Object { fields, .. } = shape("select json_object('r', rand(), 'd', json_object('c', curdate()), 'n', count(*)) as o from users") else { panic!() };
        assert!(matches!((&fields[0].1, &fields[1].1), (Shape::Nullable(_), Shape::Object { non_null: true, .. })), "{fields:?}");
    }

    #[test]
    fn a_chain_of_choices_as_deep_as_the_parser_takes_is_planned() {
        // Each level walks its values once and asks of its branches by what they are alone, so a chain
        // at the depth the parser takes is planned at once, only so many branches in probes of their own.
        let ifnulls = (0..150).fold("(select json_object('a', u.id) from users u limit 1)".to_string(), |s, i| format!("ifnull({s}, if(u.n > {i}, json_object('b', u.n), null))"));
        let cases = (0..150).fold("json_array()".to_string(), |s, i| format!("case when u.id = {i} then json_object('k', u.n) else {s} end"));
        for sql in [format!("select {ifnulls} as o from users u"), format!("select {cases} as o from users u")] {
            let p = crate::stack::run(|| plan(&query(&sql), &Columns::new()));
            assert!(matches!(p.columns[..], [(0, Shape::Choice { .. })]), "{:?}", p.columns.first());
            assert!(p.probes.len() <= crate::mysql_branches::MAX + 2, "{:?}", p.probes.len());
        }
    }

    #[test]
    fn a_key_given_twice_stays_twice() {
        let plan = plan(&query("select json_object('id', u.id, 'name', u.name, 'id', u.email) as o from users u"), &Columns::new());
        let fields = vec![("id".to_string(), Shape::Column { probe: 0, index: 0 }), ("name".to_string(), Shape::Column { probe: 0, index: 1 }), ("id".to_string(), Shape::Column { probe: 0, index: 2 })];
        assert_eq!(plan.columns, vec![(0, Shape::Object { fields, non_null: true, skips_nulls: false })]);
    }

    #[test]
    fn a_where_beside_another_querys_tables_keeps_what_names_its_own() {
        let kept = |tested: &str| qualified(&crate::mysql::parse_expr(tested).unwrap()).map(|e| e.to_string());
        assert_eq!(kept("status = 'open'"), None);
        assert_eq!(kept("l.status = 'open' and (status = 'void' and o.live = 1)").as_deref(), Some("(l.status = 'open') AND (o.live = 1)"));
        assert_eq!(kept("l.status = 'open' or status = 'void'"), None);
        assert_eq!(kept("exists (select 1 from t)"), None);
    }

    #[test]
    fn a_plain_value_of_a_subquery_inside_a_document_is_a_leaf_of_the_query_around_it() {
        let planned = |sql: &str| {
            let plan = plan(&query(sql), &Columns::new());
            (plan.probes.into_iter().map(|p| p.sql).collect::<Vec<_>>(), plan.columns)
        };
        let object = |fields: &[(&str, Shape)]| Shape::Object { fields: fields.iter().map(|(name, shape)| (name.to_string(), shape.clone())).collect(), non_null: true, skips_nulls: false };
        let leaf = |index: usize| Shape::Column { probe: 0, index };
        // One that may match no row, a UNION and an aggregate's `any_value` alike, beside the count that is always a row.
        let (probes, columns) = planned("select json_object('a', (select p.title from posts p where p.id = u.id), 'b', (select 1 union select 2 limit 1), 'n', u.n, 'c', (select count(*) from posts p)) as o from users u");
        assert_eq!(probes, ["SELECT (SELECT p.title FROM posts p WHERE p.id = u.id), (SELECT 1 UNION SELECT 2 LIMIT 1), u.n FROM users u", "SELECT count(*) FROM posts p"]);
        assert_eq!(columns, [(0, object(&[("a", leaf(0)), ("b", leaf(1)), ("n", leaf(2)), ("c", Shape::Column { probe: 1, index: 0 })]))]);
        // One that may aggregate the outer query's rows has a probe of its own, which the server would refuse beside a bare column.
        let (probes, _) = planned("select (select json_object('t', p.title, 'm', (select max(p.id)), 's', (select x.title from posts x where x.id = p.id)) from posts p limit 1) as o from users u");
        assert_eq!(probes, ["SELECT p.title, (SELECT x.title FROM posts x WHERE x.id = p.id) FROM posts p", "SELECT (SELECT max(p.id)) FROM posts p"]);
        // As a result column it is the server's own answer, which takes no probe.
        assert_eq!(planned("select (select p.title from posts p where p.id = u.id) as a from users u"), (vec![], vec![]));
    }

    #[test]
    fn subquery_items_are_planned_and_left_out_of_the_outer_probe() {
        let q = query("select u.id, u.name, (select count(*) from posts p where p.user_id = u.id) as n, (select p.id from posts p where p.user_id = u.id limit 1) as first from users u where u.id = ?");
        let plan = plan(&q, &Columns::new());
        // The exactly-one aggregate keeps its column; the `limit 1` fetch falls back to the server's verdict.
        assert_eq!(plan.columns, vec![(2, Shape::Column { probe: 0, index: 0 })]);
        assert_eq!(plan.probes[0].sql, "SELECT count(*) FROM posts p");
        let (sql, kept) = outer_probe(&q).unwrap();
        assert_eq!(sql, "SELECT u.id, u.name FROM users u WHERE u.id = ?");
        assert_eq!(kept, vec![0, 1]);
        // A GROUP BY position names the item it named, at its place among those kept: under a
        // ROLLUP that column is the one the summary row nulls.
        let (sql, kept) = outer_probe(&query("select (select count(*) from posts) as n, u.id, u.name from users u group by +2, (3) with rollup")).unwrap();
        assert_eq!(sql, "SELECT u.id, u.name FROM users u GROUP BY 1, 2 WITH ROLLUP");
        assert_eq!(kept, vec![1, 2]);
        assert!(outer_probe(&query("select (select count(*) from posts) as n, u.id from users u group by 1 with rollup")).is_none());
        assert!(outer_probe(&query("select u.id, u.name from users u")).is_none());
        assert!(outer_probe(&query("select u.*, (select count(*) from posts) as n from users u")).is_none());
    }

    #[test]
    fn an_aggregate_over_outer_columns_leaves_the_subquery_nullable() {
        let columns: Columns = [("posts", vec!["id", "user_id", "title"]), ("users", vec!["id", "name"])].into_iter().map(|(t, c)| (t.to_string(), c.into_iter().map(String::from).collect())).collect();
        // The first column's shape, and the tables whose columns the plan lacked.
        let first = |sql: &str, columns: &Columns| {
            let plan = plan(&query(sql), columns);
            (plan.columns.first().map(|(_, shape)| shape.clone()), plan.wanted)
        };
        let kept = |sql: &str| matches!(first(sql, &columns).0, Some(Shape::Column { .. } | Shape::Array { non_null: true, .. }));
        // The subquery's own: no column, a column of its FROM by qualifier, a bare one a table of
        // its FROM has, and any of those beside an outer column.
        for sql in [
            "select (select count(*) from posts p where p.user_id = u.id) as n from users u",
            "select (select count(p.id) from posts p where p.user_id = u.id) as n from users u",
            "select (select count(posts.id) from posts) as n from users u",
            "select (select count(title) from posts where user_id = u.id) as n from users u",
            "select (select coalesce(sum(length(title)), 0) from posts) as n from users u",
            "select (select count(distinct title) from posts) as n from users u",
            "select (select count(length(name) + length(title)) from posts) as n from users u",
            "select (select coalesce(json_arrayagg(title), json_array()) from posts) as titles from users u",
            "select (select group_concat(title order by name) from posts) as n from users u",
            "select (select count(case when title is null then 1 end) from posts) as n from users u",
            // A derived table's or a WITH query's columns, by its alias or by the names it gives them.
            "select (select coalesce(json_arrayagg(json_object('id', p.id, 'title', p.title)), json_array()) from (select id, title from posts order by id desc limit 5) p) as recent from users u",
            "select (select ifnull(json_arrayagg(p.id), json_array()) from (select id from posts) p) as ids from users u",
            "select (select count(title) from (select title from posts) p) as n from users u",
            "select (select count(t) from (select p.title as t from posts p) p) as n from users u",
            "select (select count(n) from (select id from posts) p (n)) as n from users u",
            "select (select count(id) from (select id from posts union select id from users) p) as n from users u",
            "select (select count(x.id) from (posts p join (select id from users) x on x.id = p.user_id)) as n from users u",
            "with recent as (select id, title from posts limit 5) select (select count(r.title) from recent r) as n from users u",
            "with recent as (select id, title from posts limit 5) select (select count(title) from recent) as n from users u",
            "with recent (a, b) as (select id, title from posts) select (select count(b) from recent) as n from users u",
            "select (select count(n) from (with recent as (select id as n from posts) select n from recent) p) as n from users u",
            "select (with recent as (select id from posts) select count(id) from recent) as n from users u",
        ] {
            assert!(kept(sql), "{sql}");
        }
        // The outer query's, or not provably the subquery's.
        for sql in [
            "select (select count(u.id) from posts) as n from users u",
            "select (select count(name) from posts) as n from users u",
            "select (select coalesce(max(length(name)), 0) from posts) as n from users u",
            "select (select coalesce(json_arrayagg(name), json_array()) from posts) as names from users u",
            "select (select coalesce(json_arrayagg(u.name), json_array()) from posts) as names from users u",
            // The qualifier is another name than the alias, in case too.
            "select (select count(posts.id) from posts p) as n from users posts",
            "select (select count(P.id) from posts p) as n from users P",
            // A WITH query or a derived table that lacks the column, one that selects it by its
            // text or a wildcard, a WITH query named in another case, and a table of another
            // schema do not say the column is theirs.
            "with posts as (select id from users) select (select count(title) from posts) as n from users u",
            "select (select count(name) from (select title from posts) p) as n from users u",
            "select (select count(title) from (select title from posts) p (t)) as n from users u",
            "select (select count(name) from (select upper(title) from posts) p) as n from users u",
            "select (select count(name) from (select * from posts) p) as n from users u",
            "select (select count(u.name) from (select title from posts) p) as n from users u",
            "with Recent as (select name from posts) select (select count(name) from recent) as n from users u",
            "select (select count(title) from app.posts) as n from users u",
            // A part of the call this does not read.
            "select (select group_concat(name order by title) from posts) as n from users u",
        ] {
            assert!(!kept(sql), "{sql}");
        }
        // A constructor qualified with a schema is a stored function of that name.
        assert!(plan(&query("select app.json_object('id', u.id) as o from users u"), &columns).columns.is_empty());
        assert!(!kept("select (select app.count(p.id) from posts p) as n from users u"));
        // Without the table's columns a bare name proves nothing, and the plan says which table.
        let bare = "select (select count(title) from posts where user_id = u.id) as n from users u";
        assert_eq!(first(bare, &Columns::new()), (None, vec!["posts".to_string()]));
        assert_eq!(first(bare, &columns).1, Vec::<String>::new());
        assert_eq!(first("select (select count(p.id) from posts p) as n from users u", &Columns::new()).1, Vec::<String>::new());
    }

    #[test]
    fn a_subquery_probe_carries_the_with_of_every_level() {
        let probes = |sql: &str| plan(&query(sql), &Columns::new()).probes.into_iter().map(|p| (p.sql, p.wider)).collect::<Vec<_>>();
        let probe = |sql: &str, narrow: &str, wider: Option<&str>| assert_eq!(probes(sql), vec![(narrow.to_string(), wider.map(String::from))], "{sql}");
        let posts = "WITH r AS (SELECT id FROM posts) ";
        // The subquery's own WITH, the statement's before it, and each nested subquery's after its parent's.
        probe("select (with r as (select id from posts) select count(id) from r) as n", &format!("{posts}SELECT count(id) FROM r"), None);
        probe("select (with r as (select id from posts) select count(id) from r) as n from users u", &format!("{posts}SELECT count(id) FROM r"), Some(&format!("SELECT reylo_probe.* FROM users u, LATERAL ({posts}SELECT count(id) AS a0 FROM r) AS reylo_probe")));
        probe("with o as (select 1 as a) select (with r as (select id from posts) select count(id) from r, o) as n", "WITH o AS (SELECT 1 AS a), r AS (SELECT id FROM posts) SELECT count(id) FROM r, o", None);
        probe("select (with a as (select id from posts) select json_object('n', (with b as (select id from a) select count(id) from b))) as o", "WITH a AS (SELECT id FROM posts), b AS (SELECT id FROM a) SELECT count(id) FROM b", None);
        probe("select (with r as (select id from posts) select count(id) from (select id from r) d) as n", &format!("{posts}SELECT count(id) FROM (SELECT id FROM r) d"), None);
        // Sibling subqueries each carry their own.
        assert_eq!(
            probes("select json_object('a', (with r as (select id from posts) select count(id) from r), 'b', (with s as (select title from posts) select count(title) from s)) as o"),
            vec![(format!("{posts}SELECT count(id) FROM r"), None), ("WITH s AS (SELECT title FROM posts) SELECT count(title) FROM s".to_string(), None)]
        );
        // RECURSIVE, from any level, is the whole list's.
        probe(
            "with o as (select 1 as a) select (with recursive r (n) as (select 1 union all select n + 1 from r where n < 3) select count(n) from r, o) as c",
            "WITH RECURSIVE o AS (SELECT 1 AS a), r (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 3) SELECT count(n) FROM r, o",
            None,
        );
        // A WITH query that shadows a table is read in the table's place.
        probe("select (with posts as (select null as title) select count(title) from posts) as n", "WITH posts AS (SELECT NULL AS title) SELECT count(title) FROM posts", None);
        // A query without RECURSIVE that names itself reads a table, which a RECURSIVE list would
        // read as itself: no probe.
        assert_eq!(probes("with posts as (select id from posts) select (with recursive r (n) as (select 1 union all select n + 1 from r where n < 3) select count(n) from r, posts) as c"), vec![]);
        // An enclosing FROM that names an inner WITH query would read it in a wider form that
        // carried the query at its front, so the query goes inside the derived table it reads.
        probe(
            "select (with posts as (select id from users) select json_object('a', posts.id, 'b', p.title) from posts limit 1) as o from posts p",
            "WITH posts AS (SELECT id FROM users) SELECT posts.id, p.title FROM posts",
            Some("SELECT reylo_probe.* FROM posts p, LATERAL (WITH posts AS (SELECT id FROM users) SELECT posts.id AS a0, p.title AS a1 FROM posts) AS reylo_probe"),
        );
        // Under a level with a WITH of its own, which MySQL hides inside a query with its own,
        // there is no such derived table, and no wider form.
        probe(
            "with o as (select 1 as a) select (select (with posts as (select id from users) select json_object('a', posts.id, 'b', p.title) from posts limit 1) from posts p, o) as j",
            "WITH o AS (SELECT 1 AS a), posts AS (SELECT id FROM users) SELECT posts.id, p.title FROM posts",
            None,
        );
        assert_eq!(probes("select (with posts as (select 1 as id) select json_object('t', p.title)) as o from posts p"), vec![]);
        probe("select (with r as (select 1 as id) select json_object('t', p.title)) as o from posts p", "WITH r AS (SELECT 1 AS id) SELECT p.title FROM posts p", None);
    }

    #[test]
    fn a_correlated_from_is_read_after_the_queries_around_it() {
        let probes = |sql: &str| plan(&query(sql), &Columns::new()).probes.into_iter().map(|p| (p.sql, p.wider)).collect::<Vec<_>>();
        // A derived table that reads a query around it is LATERAL in the wider form, right of
        // the tables it reads.
        assert_eq!(
            probes("select (select json_arrayagg(json_object('id', c.id)) from (select id from comments c where c.post_id = p.id limit 2) c) as j from posts p"),
            vec![(
                "SELECT c.id FROM (SELECT id FROM comments c WHERE c.post_id = p.id LIMIT 2) c".to_string(),
                Some("SELECT c.id FROM posts p, LATERAL (SELECT id FROM comments c WHERE c.post_id = p.id LIMIT 2) c".to_string())
            )]
        );
        // A join whose ON reads a query around it is read in a derived table of its own, where
        // that query is one around it again: no table beside a join is in scope in its ON.
        assert_eq!(
            probes("select (select json_arrayagg(json_object('id', c.id, 'name', u.name)) from comments c join users u on u.id = c.user_id and c.post_id = p.id) as j from posts p")[0].1.as_deref(),
            Some("SELECT reylo_probe.* FROM posts p, LATERAL (SELECT c.id AS a0, u.name AS a1 FROM comments c JOIN users u ON u.id = c.user_id AND c.post_id = p.id) AS reylo_probe")
        );
        // Nor where the subquery has a WITH of its own under a level with one: the derived table
        // would hide the statement's, which an enclosing FROM reads.
        let sql = "with posts as (select id, email as title from users) select (with r as (select 1 as k) select json_arrayagg(json_object('t', p.title, 'n', u.name)) from comments c join users u on u.id = c.user_id and c.post_id = p.id, r) as j from posts p";
        assert!(probes(sql).iter().all(|(_, wider)| wider.as_deref().is_none_or(|w| !w.contains("reylo_probe"))), "{:?}", probes(sql));
        // One whose ON reads its own tables alone is no such join.
        assert_eq!(
            probes("select (select json_arrayagg(json_object('id', c.id, 'name', u.name)) from comments c join users u on u.id = c.user_id where c.post_id = p.id) as j from posts p")[0].1.as_deref(),
            Some("SELECT c.id, u.name FROM posts p, comments c JOIN users u ON u.id = c.user_id")
        );
    }

    #[test]
    fn a_member_read_is_a_column_a_path_of_names_and_whether_it_unquotes() {
        let read = |sql: &str, options: syntax::mysql::Options| {
            let e = syntax::mysql::parse_expr(sql, options, syntax::mysql::Bounds { depth: 200, chain: 2_000 }).unwrap();
            let step = |step: &JsonStep| match step {
                JsonStep::Key(key) => key.clone(),
                JsonStep::Cell(n) => n.to_string(),
                other => panic!("{other:?} is no step of MySQL's"),
            };
            member(&e).map(|(column, steps, text)| (column.to_string(), steps.iter().map(step).collect::<Vec<_>>().join("/"), text))
        };
        let plain = syntax::mysql::Options::default();
        let read_as = |sql: &str| read(sql, plain);
        assert_eq!(read_as("doc->'$.kind'"), Some(("doc".into(), "kind".into(), false)));
        assert_eq!(read_as("a.doc->>'$.customer.plan'"), Some(("a.doc".into(), "customer/plan".into(), true)));
        assert_eq!(read_as("JSON_EXTRACT((a.doc), '$._x$1')"), Some(("a.doc".into(), "_x$1".into(), false)));
        assert_eq!(read_as("json_unquote(json_extract(doc, \"$.kind\"))"), Some(("doc".into(), "kind".into(), true)));
        assert_eq!(read_as("json_unquote((doc->'$.kind'))"), Some(("doc".into(), "kind".into(), true)));
        assert_eq!(read_as("doc->>'$.items[0].sku'"), Some(("doc".into(), "items/0/sku".into(), true)));
        assert_eq!(read_as("doc->'$[12][last]'"), Some(("doc".into(), "12/-1".into(), false)));
        assert_eq!(read_as("doc->'$.tags[last-1]'"), Some(("doc".into(), "tags/-2".into(), false)));
        assert_eq!(read_as("doc->'$.tags[last-2147483647]'"), Some(("doc".into(), "tags/-2147483648".into(), false)));
        for other in [
            // An index past what an array holds, or no index.
            "doc->'$[2147483648]'",
            "doc->'$[last-2147483648]'",
            "doc->'$[last+1]'",
            "doc->'$[]'",
            "doc->'$[-1]'",
            "doc->'$[0'",
            "doc->'$[0]tags'",
            // A wildcard, a range or a second path gathers values into an array.
            "doc->'$.tags[*]'",
            "doc->'$.tags[0 to 1]'",
            "doc->'$.*'",
            "doc->'$**.kind'",
            "json_extract(doc, '$.kind', '$.id')",
            // A quoted name may hold an escape; a name is no number; the document itself is no member.
            "doc->'$.\"kind\"'",
            "doc->'$.1st'",
            "doc->'$'",
            "doc->'$.kind '",
            "doc->'$..kind'",
            // A read unquoted twice, of anything but a column, or at a path the statement computes.
            "json_unquote(doc->>'$.kind')",
            "json_unquote(json_unquote(json_extract(doc, '$.kind')))",
            "json_extract(json_object('kind', 1), '$.kind')",
            "json_extract(cast(doc as json), '$.kind')",
            "json_extract(doc, concat('$.', 'kind'))",
            "json_extract(doc, ?)",
            "json_value(doc, '$.kind')",
        ] {
            assert_eq!(read_as(other), None, "{other}");
        }
        // Under ANSI_QUOTES a double-quoted path is a column's name.
        let ansi = syntax::mysql::Options { ansi_quotes: true, ..plain };
        assert_eq!(read("json_extract(doc, \"$.kind\")", ansi), None);
        assert_eq!(read("json_extract(doc, '$.kind')", ansi), Some(("doc".into(), "kind".into(), false)));
    }

    #[test]
    fn a_member_reads_column_is_asked_for_after_the_probes_of_values() {
        let q = query("select json_object('k', a.doc->'$.kind', 'n', a.id + 1, 'p', json_unquote(json_extract(a.doc, '$.customer.plan'))) as v, a.doc->>'$.kind' as kind, a.doc->'$.kind' as again from aa a");
        let plan = plan(&q, &Columns::new());
        let texts: Vec<&str> = plan.probes.iter().map(|p| p.sql.as_str()).collect();
        assert_eq!(texts, [&*format!("SELECT {}, a.id + 1, {} FROM aa a", q_item(&q, 0, 1), q_item(&q, 0, 5)), "SELECT a.doc FROM aa a"]);
        let read = |keys: &[&str], text| Member { column: (1, 0), steps: keys.iter().map(|k| JsonStep::Key(k.to_string())).collect(), text };
        assert_eq!(plan.members, vec![((0, 0), read(&["kind"], false)), ((0, 2), read(&["customer", "plan"], true))]);
        assert_eq!(plan.member_items, vec![(1, read(&["kind"], true), false), (2, read(&["kind"], false), false)]);
        assert_eq!(plan.sources, vec![vec!["aa".to_string()]]);
        assert!(plan.shared.is_empty());
    }

    /// The `at`th argument of the constructor of select item `item`.
    fn q_item(q: &Query, item: usize, at: usize) -> Expr {
        let SetExpr::Select(select) = q.body.as_ref() else { panic!() };
        let SelectItem::ExprWithAlias { expr: Expr::Function(f), .. } = &select.projection[item] else { panic!() };
        args(f).unwrap()[at].clone()
    }

    #[test]
    fn member_reads_change_nothing_that_is_asked_of_values() {
        // The same statements with each member's path made one no read is: every probe of values,
        // shape and mark is as it was, and the reads' columns come after.
        for sql in [
            "select json_object('k', a.doc->'$.kind', 'b', a.id = 1, 'n', count(*)) as v, json_arrayagg(a.doc->'$.customer') as c from aa a group by a.id",
            "select json_object('k', a.doc->>'$.kind', 'm', b.doc->'$.kind') as v, json_array(a.doc->'$.kind', b.id) as t from aa a left join bb b on b.id = a.id",
            "select (select json_object('k', b.doc->'$.kind', 'o', a.doc->'$.kind') from bb b where b.id = a.id limit 1) as v from aa a group by a.id with rollup",
            "select coalesce(json_arrayagg(json_object('k', a.doc->'$.kind')), json_array()) as v, json_object('w', json_arrayagg(a.doc->'$.kind') over ()) as w from aa a",
        ] {
            let with = plan(&query(sql), &Columns::new());
            let without = plan(&query(&sql.replace("'$.kind'", "'$.kind[*]'").replace("'$.customer'", "'$.customer[*]'")), &Columns::new());
            let values = with.probes.len() - with.sources.len();
            let texts = |p: &[Probe]| p.iter().map(|p| (p.sql.replace("[*]", ""), p.wider.as_ref().map(|w| w.replace("[*]", "")))).collect::<Vec<_>>();
            assert_eq!(texts(&with.probes[..values]), texts(&without.probes), "{sql}");
            assert!(!with.sources.is_empty() && without.sources.is_empty(), "{sql}");
            assert_eq!((&with.columns, &with.shared, &with.truths, &with.aggregates), (&without.columns, &without.shared, &without.truths, &without.aggregates), "{sql}");
        }
    }

    #[test]
    fn a_member_read_whose_value_no_shape_reaches_asks_for_nothing() {
        // A plain value of a subquery that may find no row is no shape, nor is a read under a WITH
        // or over a derived table, whose prepare names no column's own table.
        for sql in [
            "select json_object('k', (select b.doc->'$.kind' from bb b where b.id = a.id)) as v from aa a",
            "with x as (select 1 as k) select json_object('k', a.doc->'$.kind') as v, a.doc->'$.kind' as k from aa a, x",
            "select json_object('k', a.doc->'$.kind') as v from (select * from aa) a",
        ] {
            let plan = plan(&query(sql), &Columns::new());
            assert!(plan.members.is_empty() && plan.member_items.is_empty() && plan.sources.is_empty(), "{sql}: {plan:?}");
        }
    }

    #[test]
    fn a_uuid_read_from_a_columns_bytes_asks_for_the_column_beside_it() {
        let follows = |sql: &str| {
            let plan = plan(&query(sql), &Columns::new());
            (plan.probes.iter().map(|p| p.sql.clone()).collect::<Vec<_>>(), plan.follows)
        };
        assert_eq!(follows("select json_object('id', bin_to_uuid(u.id, 1)) as o from users u"), (vec!["SELECT bin_to_uuid(u.id, 1), u.id FROM users u".to_string()], vec![((0, 0), (0, 1))]));
        // Beside an aggregate over no rows both are NULL, and a computed argument is not asked for.
        assert_eq!(follows("select json_object('id', bin_to_uuid(u.id), 'n', count(*)) as o from users u").1, []);
        assert_eq!(follows("select json_object('id', bin_to_uuid(unhex(u.id))) as o from users u").1, []);
        // Under a GROUP BY the call is asked for under it, and the column of the rows it groups.
        let (probes, found) = follows("select json_object('id', bin_to_uuid(u.id), 'n', count(*)) as o from users u group by u.id");
        assert_eq!((found.len(), probes.len()), (1, 2), "{probes:?}");
        assert!(found[0].0 .0 != found[0].1 .0, "{found:?}");
    }

    #[test]
    fn a_member_item_under_a_rollup_or_beside_an_aggregate_over_no_rows_may_be_null() {
        let nulled = |sql: &str| plan(&query(sql), &Columns::new()).member_items.iter().map(|(_, _, nulled)| *nulled).collect::<Vec<_>>();
        assert_eq!(nulled("select a.doc->'$.kind' as k from aa a group by a.id"), [false]);
        assert_eq!(nulled("select a.doc->'$.kind' as k from aa a group by a.id with rollup"), [true]);
        assert_eq!(nulled("select a.doc->'$.kind' as k, count(*) as n from aa a"), [true]);
    }

    #[test]
    fn a_member_read_of_a_query_around_its_own_is_asked_for_over_that_querys_tables() {
        let q = query("select json_object('k', (select json_object('o', a.doc->'$.kind', 'i', b.id) from bb b where b.id = a.id limit 1)) as v from aa a");
        let plan = plan(&q, &Columns::new());
        let source = &plan.probes[plan.probes.len() - 1];
        assert_eq!((source.sql.as_str(), source.wider.as_deref()), ("SELECT a.doc FROM bb b", Some("SELECT a.doc FROM aa a, bb b")));
        assert_eq!(plan.sources, vec![vec!["aa".to_string()]]);
    }

    #[test]
    fn a_member_reads_column_is_asked_for_by_the_checks_of_the_table_its_qualifier_names() {
        let sources = |sql: &str| plan(&query(sql), &Columns::new()).sources;
        let names = |names: &[&str]| vec![names.iter().map(|n| n.to_string()).collect::<Vec<_>>()];
        assert_eq!(sources("select json_object('k', a.doc->>'$.kind') as v from bb b join aa a on a.id = b.aa_id"), names(&["aa"]));
        assert_eq!(sources("select json_object('k', bb.doc->>'$.kind') as v from bb join aa on aa.id = bb.aa_id"), names(&["bb"]));
        assert_eq!(sources("select json_object('k', doc->>'$.kind') as v from bb b join aa a on a.id = b.aa_id"), names(&["aa", "bb"]));
        assert_eq!(sources("select json_object('k', x.doc->>'$.kind', 'j', b.doc->'$.kind') as v from bb b join aa a on a.id = b.aa_id"), names(&["aa", "bb"]));
    }

    #[test]
    fn a_value_a_subquery_reads_of_a_row_that_is_null_over_no_rows_may_be_null() {
        // The middle query returns its one row over no rows, of NULLs, and the innermost, which has
        // no FROM, a row that reads them: its values may be NULL, a member read's and a column's.
        let fields = |sql: &str| {
            let plan = plan(&query(sql), &Columns::new());
            let Some((_, Shape::Object { fields, .. })) = plan.columns.first() else { panic!("{sql}: {plan:?}") };
            let Some((_, Shape::Object { fields, .. })) = fields.first() else { panic!("{sql}: {fields:?}") };
            let Some((_, Shape::Object { fields, .. })) = fields.first() else { panic!("{sql}: {fields:?}") };
            fields.iter().map(|(_, shape)| matches!(shape, Shape::Nullable(_))).collect::<Vec<_>>()
        };
        let inner = "(select json_object('y', (select json_object('k', t1.doc->'$.kind', 'i', t1.id, 'c', 1)), 'n', count(*)) from t t1{})";
        assert_eq!(fields(&format!("select json_object('o', {}) as v from nodoc", inner.replace("{}", ""))), [true, true, false]);
        // A value of the innermost query's own FROM is read from rows that are there.
        assert_eq!(fields("select json_object('o', (select json_object('y', (select json_object('k', t1.doc->'$.kind', 'p', p.id) from posts p limit 1), 'n', count(*)) from t t1)) as v from nodoc"), [true, false]);
        // So is one of a table its FROM joins, of a derived table that reads no query around it, and of a
        // WITH query of the statement's; what a derived table or a WITH query computes of the row may
        // be NULL, and a name a WITH query hides a table by is not the table's.
        let columns = Columns::from([("posts".to_string(), ["id", "title"].map(String::from).into()), ("labels".to_string(), ["id", "label"].map(String::from).into())]);
        let latest = |with: &str, values: &str, from: &str| {
            let sql = format!("{with} select json_object('o', (select json_object('y', (select json_object({values}) from {from} limit 1), 'n', count(*)) from t t1)) as v from nodoc");
            let plan = plan(&query(&sql), &columns);
            let Some((_, Shape::Object { fields, .. })) = plan.columns.first() else { panic!("{sql}: {plan:?}") };
            let Some((_, Shape::Object { fields, .. })) = fields.first() else { panic!("{sql}: {fields:?}") };
            let Some((_, Shape::Object { fields, .. })) = fields.first() else { panic!("{sql}: {fields:?}") };
            fields.iter().map(|(_, shape)| matches!(shape, Shape::Nullable(_))).collect::<Vec<_>>()
        };
        assert_eq!(latest("", "'a', p.id, 'b', label, 'c', p.title like 't%', 'd', t1.id, 'e', other", "posts p join labels l on l.id = p.id"), [false, false, false, true, true]);
        assert_eq!(latest("", "'a', d.id, 'b', title", "(select id, title from posts) d"), [false, false]);
        assert_eq!(latest("", "'a', d.id, 'b', p.id, 'c', title", "posts p, lateral (select t1.id as id) d"), [true, false, true]);
        // A row further out that is there is no such row, though a name either may hold may be of it.
        assert_eq!(latest("", "'a', nodoc.id, 'b', t1.id, 'c', label", "posts p"), [false, true, true]);
        assert_eq!(latest("with posts as (select 1 as one)", "'a', title, 'b', one, 'c', posts.one", "posts"), [true, false, false]);
        // A subquery of the statement's own such row is read with the statement's columns (`rowless` in `crate::mysql`).
        let top = plan(&query("select (select json_object('k', x.doc->'$.kind') from t t1 limit 1) as o, count(*) as n from nodoc x"), &Columns::new());
        assert!(matches!(&top.columns[0].1, Shape::Object { fields, .. } if !matches!(fields[0].1, Shape::Nullable(_))), "{top:?}");
        // Grouped, it returns no row over no rows.
        assert_eq!(fields(&format!("select json_object('o', {}) as v from nodoc", inner.replace("{}", " group by t1.id"))), [false, false, false]);
    }

    #[test]
    fn a_scalar_subquery_that_can_miss_is_nullable() {
        let q = query("select (select json_object('id', p.id) from posts p where p.user_id = u.id limit 1) as first, json_arrayagg(u.id) as ids, u.name from users u");
        let plan = plan(&q, &Columns::new());
        assert!(matches!(plan.columns[0].1, Shape::Object { non_null: false, .. }));
        assert!(matches!(plan.columns[1].1, Shape::Array { non_null: false, .. }));
        assert_eq!(plan.columns.len(), 2);
    }
}
