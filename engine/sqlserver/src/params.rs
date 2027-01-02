//! Which parameters may be bound wider than SQL Server deduced, and which the caller may pass
//! null for. As on the other databases, NULL is allowed for one cast to `nullable(…)` and one
//! written whole to a column that takes NULL, in an INSERT, an UPDATE or a MERGE, unless the statement
//! also writes it to one that refuses it. A test for NULL (`:p is null`) or a fallback (`coalesce(:p, …)`)
//! takes none on its own.

use crate::api::Scope;
use crate::host::{as_str, Host, Lazy};
use reylo_engine_core::host::as_bool;
use serde_json::{json, Value};
use sqlparser::ast::{Assignment, AssignmentTarget, DataType, DeclareAssignment, Expr, MergeAction, MergeInsertExpr, MergeInsertKind, MergeUpdateExpr, MergeUpdateKind, ObjectName, ObjectNamePart, Query, Select, SelectItem, Set, SetExpr, SetOperator, Statement, TableAlias, TableAliasColumnDef, TableFactor, TableObject, UpdateTableFromKind, Visit, Visitor};
use sqlparser::tokenizer::Location;
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;

/// Each column of the table `@P1` names, whether it takes NULL, and whether an INSERT with no column
/// list gives it a value, in the table's order, for a user table of this database alone. A view's
/// columns are left out: whether one takes NULL is the base table's, which a column of an outer
/// join's side reports as nullable all the same. A name with a database part has an object id of
/// that database's.
pub const TABLE_COLUMNS: &str = "select c.name, c.is_nullable, case when c.is_identity = 1 or c.is_computed = 1 or c.is_hidden = 1 then 0 else 1 end from sys.columns c where c.object_id = object_id(@P1) and parsename(@P1, 3) is null and parsename(@P1, 4) is null and objectproperty(c.object_id, 'IsUserTable') = 1 order by c.column_id";

/// A column of the table a statement writes.
#[derive(Debug, Clone)]
pub struct Column {
    pub name: String,
    pub nullable: bool,
    /// Whether an INSERT with no column list gives it a value.
    pub listed: bool,
}

/// A table factor's name, where it is a table's or a view's.
fn table(factor: &TableFactor) -> Option<&ObjectName> {
    match factor {
        TableFactor::Table { name, args: None, .. } => Some(name),
        _ => None,
    }
}

/// The table a write sets columns of. An UPDATE's FROM may call it by an alias, which hides a table
/// of that name; a name the FROM holds in another case, or twice, may be either's, and is none's here.
fn written_table(statement: &Statement) -> Option<&ObjectName> {
    let name = match crate::sqlserver::write(statement)? {
        Statement::Insert(i) => match &i.table {
            TableObject::TableName(name) => name,
            _ => return None,
        },
        Statement::Update(u) if u.table.joins.is_empty() => {
            let name = table(&u.table.relation)?;
            let from = match &u.from {
                None => &[][..],
                Some(UpdateTableFromKind::AfterSet(from)) => from,
                Some(UpdateTableFromKind::BeforeSet(_)) => return None,
            };
            match one_part(name) {
                None => name,
                Some(called) => {
                    let factors = crate::reads::factors_of(from);
                    let mut so_called = factors.into_iter().filter_map(|f| Some((f, crate::reads::exposed(f)?))).filter(|(_, e)| e.value.eq_ignore_ascii_case(called));
                    match (so_called.next(), so_called.next()) {
                        (None, _) => name,
                        (Some((factor, exposed)), None) if exposed.value == called => table(factor).filter(|t| matches!(factor, TableFactor::Table { alias: Some(_), .. }) || one_part(t).is_some())?,
                        _ => return None,
                    }
                }
            }
        }
        Statement::Merge(m) => table(&m.table)?,
        _ => return None,
    };
    // A WITH query's name hides a table's.
    let with = match statement {
        Statement::Query(q) => q.with.as_ref(),
        _ => None,
    };
    let hidden = one_part(name).is_some_and(|n| with.is_some_and(|w| w.cte_tables.iter().any(|cte| cte.alias.name.value.eq_ignore_ascii_case(n))));
    (!hidden).then_some(name)
}

/// A name with no schema.
fn one_part(name: &ObjectName) -> Option<&str> {
    match name.0.as_slice() {
        [part] => Some(part.as_ident()?.value.as_str()),
        _ => None,
    }
}

/// The columns of the table an INSERT, an UPDATE or a MERGE writes, asked where the statement is one.
pub fn columns(statement: &Statement, host: &Host) -> Lazy<Vec<Column>> {
    let Some(table) = written_table(statement) else { return Some(Vec::new()) };
    let rows = match host.query(TABLE_COLUMNS, vec![json!(table.to_string())], Scope::Statement)? {
        Ok(rows) => rows,
        Err(_) => return Some(Vec::new()),
    };
    let flag = |v: Option<&Value>| v.and_then(as_bool).or_else(|| v.and_then(Value::as_i64).map(|n| n != 0));
    Some(rows.iter().filter_map(|r| Some(Column { name: r.first().and_then(as_str)?.to_string(), nullable: flag(r.get(1))?, listed: flag(r.get(2))? })).collect())
}

/// The parameter a rewritten placeholder names (`@p_2` is the second parameter).
pub(crate) fn param<'a>(e: &Expr, order: &'a [String]) -> Option<&'a String> {
    match e {
        Expr::Nested(inner) => param(inner, order),
        Expr::Identifier(i) if i.quote_style.is_none() => {
            let n = i.value.strip_prefix("@p_")?;
            if !matches!(n.as_bytes().first(), Some(b'1'..=b'9')) {
                return None;
            }
            order.get(n.parse::<usize>().ok()?.checked_sub(1)?)
        }
        _ => None,
    }
}

/// Match OPENJSON's direct first argument, not its path, even if the batch does not parse.
pub fn openjson(sql: &str, index: usize) -> bool {
    use sqlparser::dialect::MsSqlDialect;
    use sqlparser::keywords::Keyword;
    use sqlparser::tokenizer::{Token, Tokenizer};

    let Ok(mut tokens) = Tokenizer::new(&MsSqlDialect {}, &crate::batch::text(sql)).tokenize() else { return false };
    tokens.retain(|t| !matches!(t, Token::Whitespace(_)));
    let name = format!("@p_{}", index + 1);
    tokens.iter().enumerate().any(|(i, token)| {
        if !matches!(token, Token::Word(w) if w.keyword == Keyword::OPENJSON) || (i > 0 && tokens[i - 1] == Token::Period) {
            return false;
        }
        let mut rest = tokens[i + 1..].iter().peekable();
        if rest.next() != Some(&Token::LParen) {
            return false;
        }
        let mut depth = 0;
        while rest.next_if(|t| **t == Token::LParen).is_some() {
            depth += 1;
        }
        matches!(rest.next(), Some(Token::Word(w)) if w.quote_style.is_none() && w.value == name)
            && (0..depth).all(|_| rest.next() == Some(&Token::RParen))
            && matches!(rest.next(), Some(Token::Comma | Token::RParen))
    })
}

/// The parameters the caller may pass null for, by name: each one a statement writes whole to a column
/// that takes NULL, unless the same statement writes it to a column that refuses it too. Another
/// statement of the batch that does may be one an `if` leaves out for a null.
pub fn nullable(statements: &[&Statement], order: &[String], columns: &[Vec<Column>]) -> HashSet<String> {
    let mut out = HashSet::new();
    for (statement, columns) in statements.iter().zip(columns) {
        let (mut takes, mut refuses) = (HashSet::new(), HashSet::new());
        for (column, value) in filled(statement, columns) {
            if let Some(p) = param(value, order) {
                if column.nullable { &mut takes } else { &mut refuses }.insert(p.clone());
            }
        }
        out.extend(takes.into_iter().filter(|p| !refuses.contains(p)));
    }
    out
}

/// A query without the parentheses around it.
fn unwrapped(body: &SetExpr) -> &SetExpr {
    match body {
        SetExpr::Query(q) => unwrapped(&q.body),
        _ => body,
    }
}

/// Each value a write gives a column whole, by the column: an INSERT's VALUES and the SELECT that
/// feeds one, an UPDATE's SET, and what a MERGE inserts and sets. An INSERT with no column list
/// fills the columns it gives a value in their order. A column of another name than the catalog's
/// is found in any case, where one column alone is so named: the server took the statement.
fn filled<'a>(statement: &'a Statement, columns: &'a [Column]) -> Vec<(&'a Column, &'a Expr)> {
    let find = |name: &ObjectName| {
        let name = name.0.last()?.as_ident()?.value.as_str();
        columns.iter().find(|c| c.name == name).or_else(|| {
            let mut folded = columns.iter().filter(|c| c.name.eq_ignore_ascii_case(name));
            folded.next().filter(|_| folded.next().is_none())
        })
    };
    let out = std::cell::RefCell::new(Vec::new());
    let row = |names: &[ObjectName], values: Vec<&'a Expr>| {
        let targets: Vec<Option<&'a Column>> = if names.is_empty() { columns.iter().filter(|c| c.listed).map(Some).collect() } else { names.iter().map(find).collect() };
        if targets.len() == values.len() {
            out.borrow_mut().extend(targets.into_iter().zip(values).filter_map(|(column, value)| Some((column?, value))));
        }
    };
    let set = |assignments: &'a [Assignment]| {
        for a in assignments {
            if let AssignmentTarget::ColumnName(column) = &a.target {
                row(std::slice::from_ref(column), vec![&a.value]);
            }
        }
    };
    match crate::sqlserver::write(statement) {
        Some(Statement::Update(u)) => set(&u.assignments),
        Some(Statement::Insert(i)) => match i.source.as_deref().map(|s| unwrapped(&s.body)) {
            Some(SetExpr::Values(v)) => v.rows.iter().for_each(|r| row(&i.columns, r.content.iter().collect())),
            Some(SetExpr::Select(s)) => {
                // A star is any number of values.
                let values = s.projection.iter().map(|item| match item {
                    SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => Some(e),
                    _ => None,
                });
                if let Some(values) = values.collect() {
                    row(&i.columns, values);
                }
            }
            _ => {}
        },
        Some(Statement::Merge(m)) => {
            for clause in &m.clauses {
                match &clause.action {
                    MergeAction::Update(MergeUpdateExpr { kind: MergeUpdateKind::Set(assignments), .. }) => set(assignments),
                    MergeAction::Insert(MergeInsertExpr { columns, kind: MergeInsertKind::Values(v), .. }) => v.rows.iter().for_each(|r| row(columns, r.content.iter().collect())),
                    _ => {}
                }
            }
        }
        _ => {}
    }
    out.into_inner()
}

/// A wider declaration can change a result's type, as DATALENGTH of a MAX value returns bigint,
/// not int. A predicate can change which rows match but never the types of the projected columns.
/// Other uses must go straight into a cast, column, variable or procedure parameter.
pub fn widenable(statements: &[Statement], rewritten: &crate::lex::Rewritten) -> HashSet<String> {
    use sqlparser::ast::BinaryOperator::{Eq, Gt, GtEq, Lt, LtEq, NotEq};

    #[derive(Default)]
    struct Fixed {
        locations: HashSet<Location>,
        aliases: HashSet<Location>,
        predicate_depth: usize,
    }
    impl Fixed {
        fn mark(&mut self, mut e: &Expr) {
            while let Expr::Nested(inner) = e {
                e = inner;
            }
            if let Expr::Identifier(i) = e {
                self.locations.insert(i.span.start);
            }
        }
    }
    impl Visitor for Fixed {
        type Break = ();

        fn pre_visit_statement(&mut self, s: &Statement) -> ControlFlow<()> {
            match s {
                Statement::Declare { stmts } => {
                    for d in stmts {
                        if let Some(DeclareAssignment::MsSqlAssignment(value)) = &d.assignment {
                            self.mark(value);
                        }
                    }
                }
                Statement::Execute { name: Some(_), parameters, .. } => {
                    for value in parameters {
                        self.mark(value);
                    }
                }
                _ => writes(s, |_, value| self.mark(value)),
            }
            ControlFlow::Continue(())
        }

        fn pre_visit_table_factor(&mut self, table: &TableFactor) -> ControlFlow<()> {
            // The path selects rows, not the types of OPENJSON's columns.
            if let TableFactor::OpenJsonTable { json_path: Some(path), .. } = table {
                self.locations.insert(path.span.start);
            }
            ControlFlow::Continue(())
        }

        fn pre_visit_select(&mut self, select: &Select) -> ControlFlow<()> {
            // sqlparser reads SELECT 'name' = expr as equality, not an alias assignment.
            for item in &select.projection {
                if let SelectItem::UnnamedExpr(Expr::BinaryOp { op: Eq, left, .. }) = item {
                    if let Expr::Value(v) = left.as_ref() {
                        self.aliases.insert(v.span.start);
                    }
                }
            }
            ControlFlow::Continue(())
        }

        fn pre_visit_expr(&mut self, e: &Expr) -> ControlFlow<()> {
            if let Expr::BinaryOp { op: Eq, left, .. } = e {
                if matches!(left.as_ref(), Expr::Value(v) if self.aliases.contains(&v.span.start)) && self.predicate_depth == 0 {
                    return ControlFlow::Continue(());
                }
            }
            // Include the whole predicate, for example the concatenation in LIKE '%' + :term + '%'.
            if self.predicate_depth > 0 || matches!(e,
                Expr::BinaryOp { op: Eq | NotEq | Gt | GtEq | Lt | LtEq, .. }
                | Expr::Like { .. } | Expr::InList { .. } | Expr::InSubquery { .. } | Expr::Between { .. }
                | Expr::IsNull(_) | Expr::IsNotNull(_) | Expr::IsDistinctFrom(..) | Expr::IsNotDistinctFrom(..)
                | Expr::Exists { .. } | Expr::AnyOp { .. } | Expr::AllOp { .. }
            ) {
                self.predicate_depth += 1;
                if let Expr::Identifier(i) = e {
                    self.locations.insert(i.span.start);
                }
            } else if let Expr::Cast { expr, .. } | Expr::Convert { expr, data_type: Some(_), .. } = e {
                self.mark(expr);
            }
            ControlFlow::Continue(())
        }

        fn post_visit_expr(&mut self, _: &Expr) -> ControlFlow<()> {
            self.predicate_depth = self.predicate_depth.saturating_sub(1);
            ControlFlow::Continue(())
        }
    }

    let mut fixed = Fixed::default();
    for statement in statements {
        let _ = statement.visit(&mut fixed);
    }
    used_only_at(&fixed.locations, rewritten)
}

/// The parameters of a date and time that may be declared wider, as a `datetime` is as a `datetime2`:
/// each use is a side of a comparison, a value a column or a variable takes, or a cast's operand. In a
/// result's own expression the wider type would be the result's (`coalesce(at, @p)`), and in an
/// arithmetic one, inside a predicate too, the server refuses it (`@p - 1`), so neither is one.
pub fn standing_alone(statements: &[Statement], rewritten: &crate::lex::Rewritten) -> HashSet<String> {
    used_only_at(&alone_at(statements), rewritten)
}

/// Where a value stands alone ([`standing_alone`]).
fn alone_at(statements: &[Statement]) -> HashSet<Location> {
    use sqlparser::ast::BinaryOperator::{Eq, Gt, GtEq, Lt, LtEq, NotEq};

    #[derive(Default)]
    struct Alone {
        locations: HashSet<Location>,
        aliases: HashSet<Location>,
    }
    impl Alone {
        fn mark(&mut self, mut e: &Expr) {
            while let Expr::Nested(inner) = e {
                e = inner;
            }
            if let Expr::Identifier(i) = e {
                self.locations.insert(i.span.start);
            }
        }
    }
    impl Visitor for Alone {
        type Break = ();

        fn pre_visit_statement(&mut self, s: &Statement) -> ControlFlow<()> {
            match s {
                Statement::Declare { stmts } => {
                    for d in stmts {
                        if let Some(DeclareAssignment::MsSqlAssignment(value)) = &d.assignment {
                            self.mark(value);
                        }
                    }
                }
                Statement::Execute { name: Some(_), parameters, .. } => parameters.iter().for_each(|value| self.mark(value)),
                Statement::Set(Set::SingleAssignment { values, .. }) => values.iter().for_each(|value| self.mark(value)),
                Statement::Merge(m) => {
                    for clause in &m.clauses {
                        match &clause.action {
                            MergeAction::Update(MergeUpdateExpr { kind: MergeUpdateKind::Set(assignments), .. }) => assignments.iter().for_each(|a| self.mark(&a.value)),
                            MergeAction::Insert(MergeInsertExpr { kind: MergeInsertKind::Values(v), .. }) => v.rows.iter().flat_map(|r| &r.content).for_each(|value| self.mark(value)),
                            _ => {}
                        }
                    }
                }
                _ => writes(s, |_, value| self.mark(value)),
            }
            // The values an INSERT … SELECT writes.
            if let Statement::Insert(i) = s {
                if let Some(SetExpr::Select(select)) = i.source.as_deref().map(|q| unwrapped(&q.body)) {
                    for item in &select.projection {
                        if let SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } = item {
                            self.mark(e);
                        }
                    }
                }
            }
            ControlFlow::Continue(())
        }

        fn pre_visit_select(&mut self, select: &Select) -> ControlFlow<()> {
            // sqlparser reads SELECT 'name' = expr as equality, not an alias assignment.
            for item in &select.projection {
                if let SelectItem::UnnamedExpr(Expr::BinaryOp { op: Eq, left, .. }) = item {
                    if let Expr::Value(v) = left.as_ref() {
                        self.aliases.insert(v.span.start);
                    }
                }
                // SELECT @d = expr gives the variable its value.
                if let SelectItem::ExprWithAlias { expr, alias } = item {
                    if alias.quote_style.is_none() && alias.value.starts_with('@') {
                        self.mark(expr);
                    }
                }
            }
            ControlFlow::Continue(())
        }

        fn pre_visit_expr(&mut self, e: &Expr) -> ControlFlow<()> {
            match e {
                Expr::BinaryOp { op: Eq, left, .. } if matches!(left.as_ref(), Expr::Value(v) if self.aliases.contains(&v.span.start)) => {}
                Expr::BinaryOp { op: Eq | NotEq | Gt | GtEq | Lt | LtEq, left, right } | Expr::IsDistinctFrom(left, right) | Expr::IsNotDistinctFrom(left, right) => {
                    self.mark(left);
                    self.mark(right);
                }
                Expr::Between { expr, low, high, .. } => [expr, low, high].into_iter().for_each(|e| self.mark(e)),
                Expr::InList { expr, list, .. } => {
                    self.mark(expr);
                    list.iter().for_each(|e| self.mark(e));
                }
                Expr::AnyOp { left: e, .. } | Expr::AllOp { left: e, .. } | Expr::InSubquery { expr: e, .. } | Expr::IsNull(e) | Expr::IsNotNull(e) | Expr::Cast { expr: e, .. } | Expr::Convert { expr: e, data_type: Some(_), .. } => self.mark(e),
                _ => {}
            }
            ControlFlow::Continue(())
        }
    }

    let mut alone = Alone::default();
    for statement in statements {
        let _ = statement.visit(&mut alone);
    }
    alone.locations
}

/// A row a query's text writes, None for one with a wildcard.
type Row<'a> = Option<Vec<&'a Expr>>;

/// The rows of a query's that share their columns' types, in one set, but for the two sides of an INTERSECT
/// or an EXCEPT where a query's are `compared` alone, each a set of its own.
fn sets_of<'a>(body: &'a SetExpr, compared: bool, sets: &mut Vec<Vec<Row<'a>>>) {
    match body {
        SetExpr::Query(q) if compared => sets_of(&q.body, compared, sets),
        SetExpr::SetOperation { op: SetOperator::Intersect | SetOperator::Except, left, right, .. } if compared => {
            sets_of(left, compared, sets);
            sets_of(right, compared, sets);
        }
        _ => {
            let mut rows = Vec::new();
            values_of(body, &mut rows);
            sets.push(rows);
        }
    }
}

/// Each row a query's text writes, a SELECT's columns or one of VALUES'.
fn values_of<'a>(body: &'a SetExpr, rows: &mut Vec<Row<'a>>) {
    match body {
        SetExpr::Query(q) => values_of(&q.body, rows),
        SetExpr::SetOperation { left, right, .. } => {
            values_of(left, rows);
            values_of(right, rows);
        }
        SetExpr::Values(v) => rows.extend(v.rows.iter().map(|row| Some(row.content.iter().collect()))),
        SetExpr::Select(s) => rows.push(
            s.projection
                .iter()
                .map(|item| match item {
                    SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => Some(e),
                    _ => None,
                })
                .collect(),
        ),
        _ => {}
    }
}

/// How a parameter in arithmetic may be declared, whose digits SQL Server can't tell. It describes one as a
/// numeric(38,19), or as a money beside one.
#[derive(Debug, Default, PartialEq)]
pub struct Digits {
    /// Those in a product, or that divide. As described, one leaves the result few digits of its own, so
    /// it is declared with its value's.
    pub multiplied: HashSet<String>,
    /// Those whose type is another value's too, as `isnull` gives its first argument's to its second, or
    /// whose text is taken. Its value's digits may leave the other no room before the point, or make the
    /// text longer than it has room for, so it is declared as described. A product's type has the other
    /// factor's room too (`isnull(price * (1 - @p), price)`), but its text still has its value's digits.
    pub kept: HashSet<String>,
    /// Those in arithmetic whose type another value takes, in a product there or not. Beside an `int`, SQL
    /// Server calls one an `int` too, and the other value loses its decimals.
    pub guessed: HashSet<String>,
    /// Those that share one type with a value computed from more than parameters and constants, as in
    /// `coalesce(@p, at)`, a CASE's results or a UNION's column. A `datetime2` there makes that value's
    /// `datetime` one too: a 300th of a second rounded to seven digits, no longer equal to its column.
    pub shared: HashSet<String>,
}

/// What a statement does with each parameter that decides its [`Digits`], by its own name and by that of
/// each column of a WITH or a derived table it is in, wherever one is read. A cast has digits of its
/// own, so nothing goes through one. Nothing is known of a batch the parser can't read (`total *= @p`),
/// where a product with few digits would be wrong without an error, and so would a time that is no longer
/// its column's, so each is taken for multiplied and for shared.
pub fn digits(statements: Option<&[Statement]>, rewritten: &crate::lex::Rewritten) -> Digits {
    let Some(statements) = statements else {
        let all: HashSet<String> = rewritten.order.iter().cloned().collect();
        return Digits { multiplied: all.clone(), shared: all, ..Digits::default() };
    };
    // The rows an OUTPUT reads are the written table's, and no other's here.
    let tables = ["inserted", "deleted"].map(|rows| (rows.to_string(), HashSet::new())).into();
    let mut flow = Flow { alone: alone_at(statements), tables, ..Flow::default() };
    for statement in statements {
        flow.deciding.extend(deciding(statement));
    }
    for statement in statements {
        let _ = statement.visit(&mut flow);
    }
    let parameters = |reached: HashSet<&Name>| -> HashSet<String> { rewritten.order.iter().enumerate().filter(|(i, _)| reached.contains(&(None, format!("@p_{}", i + 1)))).map(|(_, name)| name.clone()).collect() };
    let mut kept = parameters(flow.reached(&flow.written, true));
    kept.extend(parameters(flow.reached(&flow.lent, false)));
    let guessed = &parameters(flow.reached(&flow.computed, true)) & &parameters(flow.reached(&flow.taken, true));
    Digits { multiplied: parameters(flow.reached(&flow.multiplied, true)), kept, guessed, shared: parameters(flow.reached(&flow.shared, true)) }
}

/// A parameter's or a column's name, lowercased, after its table's where it has one.
type Name = (Option<String>, String);

#[derive(Default)]
struct Flow {
    /// Where a value stands alone, whose digits are no result's ([`standing_alone`]).
    alone: HashSet<Location>,
    /// The expressions that decide a value and are no part of it ([`deciding`]).
    deciding: HashSet<*const Expr>,
    /// How many products, and how much arithmetic, are around what is visited, as far out as a cast or an
    /// expression that decides a value, and around each of those.
    products: usize,
    arithmetic: usize,
    around: Vec<(usize, usize)>,
    /// The names in a product, or that divide, and those in any arithmetic.
    multiplied: HashSet<Name>,
    computed: HashSet<Name>,
    /// Those whose type another value takes, those outside any product there, and those whose text is taken.
    taken: HashSet<Name>,
    lent: HashSet<Name>,
    written: HashSet<Name>,
    /// Those in a value that shares its type with one computed from more than parameters and constants.
    shared: HashSet<Name>,
    /// The queries of an EXISTS, outside any UNION, whose values go nowhere: an INTERSECT or an EXCEPT of
    /// them compares two, as `=` does.
    compared: HashSet<*const Query>,
    /// Each column of a WITH, a derived table or a SELECT … INTO by its name, with its table and a name in
    /// it, and those with no name here.
    columns: HashMap<String, Vec<(Option<String>, Part)>>,
    unnamed: Vec<Part>,
    /// Whether a table gives other names to the columns of a `*`, so that any may be under any name.
    renamed: bool,
    /// The tables each name in a FROM stands for, and those that also have another's columns, by a `*`.
    tables: HashMap<String, HashSet<String>>,
    passing: HashSet<String>,
}

/// A name in an expression, and whether a product there takes it with another column, or it divides, so that
/// the result has more room than its own.
#[derive(Clone)]
struct Part {
    name: Name,
    multiplied: bool,
}

impl Flow {
    fn parts(&self, e: &Expr) -> Vec<Part> {
        self.parts_of(e, false)
    }

    /// How many columns a product has, in its casts too, which give it room as they are.
    fn columns_in(&self, e: &Expr) -> usize {
        self.parts_of(e, true).iter().filter(|p| !p.name.1.starts_with('@')).count()
    }

    fn parts_of(&self, e: &Expr, casts: bool) -> Vec<Part> {
        let mut parts = Parts { flow: self, casts, products: 0, columns: 0, closed: 0, divisors: HashSet::new(), found: Vec::new() };
        let _ = e.visit(&mut parts);
        parts.found
    }

    /// Whether what is around an expression has none of its digits: a cast has its own, and one that decides
    /// a value is no part of it.
    fn closes(&self, e: &Expr) -> bool {
        cast(e).is_some() || self.deciding.contains(&std::ptr::from_ref(e))
    }

    fn names(&self, e: &Expr) -> impl Iterator<Item = Name> {
        self.parts(e).into_iter().map(|p| p.name)
    }

    /// Whether a name's digits may be the result's.
    fn counts(&self, (at, (_, name)): &(Location, Name)) -> bool {
        // A column's are read for what it is made of, standing alone or not.
        !(name.starts_with('@') && self.alone.contains(at))
    }

    fn compare(&mut self, q: &Query) {
        self.compared.insert(std::ptr::from_ref(q));
        let mut bodies = vec![q.body.as_ref()];
        while let Some(body) = bodies.pop() {
            match body {
                SetExpr::Query(q) => self.compare(q),
                SetExpr::SetOperation { op: SetOperator::Intersect | SetOperator::Except, left, right, .. } => bodies.extend([left.as_ref(), right.as_ref()]),
                _ => {}
            }
        }
    }

    /// `other` takes the type of `value`. A decimal's own digits always leave room for one before the point,
    /// and an `int` takes any whole number.
    fn take(&mut self, value: &Expr, other: &Expr) {
        let (parts, constant) = (self.parts(value), constant(other));
        if constant.is_none_or(|n| n.abs() >= 10.0) {
            self.lent.extend(parts.iter().filter(|p| !p.multiplied).map(|p| p.name.clone()));
        }
        if constant.is_none_or(|n| n.fract() != 0.0) {
            self.taken.extend(parts.into_iter().map(|p| p.name));
        }
    }

    /// Values of one type, None for one that isn't written there, as a wildcard's.
    fn share(&mut self, values: &[Option<&Expr>]) {
        let computed: Vec<bool> = values.iter().map(|v| v.is_none_or(|v| !computed_from_parameters(v))).collect();
        let count = computed.iter().filter(|computed| **computed).count();
        for (value, computed) in values.iter().zip(computed) {
            if let Some(value) = value.filter(|_| count > usize::from(computed)) {
                self.shared.extend(self.names(value));
            }
        }
    }

    /// The columns of a query read as a table, by the names the table gives them where it gives any.
    fn read(&mut self, table: Option<&str>, body: &SetExpr, given: Option<&[TableAliasColumnDef]>) {
        let place = |i: usize| given.and_then(|names| names.get(i)).map(|c| c.name.value.to_lowercase());
        match body {
            SetExpr::Select(select) => {
                // A `*` puts columns before others that no item counts.
                let counted = !select.projection.iter().any(|i| matches!(i, SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..)));
                self.renamed |= given.is_some() && !counted;
                self.passing.extend(table.filter(|_| !counted).map(str::to_string));
                for (i, item) in select.projection.iter().enumerate() {
                    let (e, own) = match item {
                        SelectItem::ExprWithAlias { expr, alias } => (expr, Some(alias.value.to_lowercase())),
                        SelectItem::UnnamedExpr(e) => (e, named(e).map(|(_, (_, name))| name).filter(|name| !name.starts_with('@'))),
                        _ => continue,
                    };
                    let column = if given.is_some() { place(i).filter(|_| counted) } else { own };
                    self.column(table, column, e);
                }
            }
            SetExpr::Values(values) => values.rows.iter().for_each(|row| row.content.iter().enumerate().for_each(|(i, e)| self.column(table, place(i), e))),
            SetExpr::SetOperation { left, right, .. } => {
                self.read(table, left, given);
                // Its columns have the names of the left's.
                self.read(table, right, Some(given.unwrap_or_default()));
            }
            SetExpr::Query(q) => self.read(table, &q.body, given),
            _ => {}
        }
    }

    fn column(&mut self, table: Option<&str>, name: Option<String>, e: &Expr) {
        let parts = self.parts(e);
        match name {
            Some(name) => self.columns.entry(name).or_default().extend(parts.into_iter().map(|p| (table.map(str::to_string), p))),
            None => self.unnamed.extend(parts),
        }
    }

    /// Each name a value read by one of `names` may be computed from, through the products of the columns it
    /// is read from or not.
    fn reached<'a>(&'a self, names: &'a HashSet<Name>, products: bool) -> HashSet<&'a Name> {
        let mut reached = HashSet::new();
        if names.is_empty() {
            return reached;
        }
        let through = |p: &&Part| products || !p.multiplied;
        let anywhere = self.columns.values().flatten().filter(|_| self.renamed).map(|(_, p)| p).chain(&self.unnamed);
        let mut next: Vec<&Name> = names.iter().chain(anywhere.filter(through).map(|p| &p.name)).collect();
        while let Some(name) = next.pop() {
            if reached.insert(name) {
                let (table, column) = name;
                let of = |t: &Option<String>| match (table.as_ref().and_then(|table| self.tables.get(table)), t) {
                    (Some(tables), Some(t)) => tables.contains(t) || !tables.is_disjoint(&self.passing),
                    _ => true,
                };
                next.extend(self.columns.get(column).into_iter().flatten().filter(|(t, _)| of(t)).map(|(_, p)| p).filter(through).map(|p| &p.name));
            }
        }
        reached
    }
}

impl Visitor for Flow {
    type Break = ();

    fn pre_visit_statement(&mut self, s: &Statement) -> ControlFlow<()> {
        if let Statement::Query(q) = s {
            if makes_a_table(&q.body) {
                self.read(None, &q.body, None);
            }
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_query(&mut self, q: &Query) -> ControlFlow<()> {
        for cte in q.with.iter().flat_map(|with| &with.cte_tables) {
            self.read(Some(&cte.alias.name.value.to_lowercase()), &cte.query.body, given(Some(&cte.alias)));
        }
        let mut sets = Vec::new();
        sets_of(&q.body, self.compared.contains(&std::ptr::from_ref(q)), &mut sets);
        for rows in sets.into_iter().filter(|rows| rows.len() > 1) {
            for at in 0..rows.iter().flatten().map(Vec::len).max().unwrap_or(0) {
                self.share(&rows.iter().map(|row| row.as_ref()?.get(at).copied()).collect::<Vec<_>>());
            }
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, t: &TableFactor) -> ControlFlow<()> {
        let (table, alias) = match t {
            TableFactor::Derived { subquery, alias, .. } => {
                let table = alias.as_ref().map(|a| a.name.value.to_lowercase());
                self.read(table.as_deref(), &subquery.body, given(alias.as_ref()));
                (table, alias)
            }
            TableFactor::Table { name, alias, .. } => (name.0.last().and_then(ObjectNamePart::as_ident).map(|name| name.value.to_lowercase()), alias),
            _ => return ControlFlow::Continue(()),
        };
        if let Some(table) = table {
            let name = alias.as_ref().map_or_else(|| table.clone(), |a| a.name.value.to_lowercase());
            self.tables.entry(name).or_default().insert(table);
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, e: &Expr) -> ControlFlow<()> {
        use sqlparser::ast::BinaryOperator::{Divide, Minus, Modulo, Multiply, Plus};
        if let Some((value, ty)) = cast(e) {
            let ty = ty.to_string().to_lowercase();
            if ty.contains("char") || ty.contains("text") {
                self.written.extend(self.names(value));
            }
        }
        if self.closes(e) {
            self.around.push((std::mem::take(&mut self.products), std::mem::take(&mut self.arithmetic)));
        }
        self.arithmetic += usize::from(matches!(e, Expr::BinaryOp { op: Plus | Minus | Multiply | Divide | Modulo, .. }));
        self.share(&one_type(e));
        if let Expr::Exists { subquery, .. } = e {
            self.compare(subquery);
        }
        match e {
            Expr::BinaryOp { op: Multiply, .. } => self.products += 1,
            Expr::BinaryOp { op: Divide, right, .. } => self.multiplied.extend(self.names(right)),
            Expr::Function(f) => match (crate::nulls::name_of(f).as_str(), crate::nulls::args(f).as_slice()) {
                ("isnull", [value, other]) if !computed_from_parameters(value) => self.take(value, other),
                ("lag" | "lead", [value, _, other]) => self.take(value, other),
                ("concat" | "concat_ws" | "string_agg", values) => values.iter().for_each(|value| self.written.extend(self.names(value))),
                _ => {}
            },
            _ => {
                if let Some((_, name)) = named(e).filter(|name| self.arithmetic > 0 && self.counts(name)) {
                    if self.products > 0 {
                        self.multiplied.insert(name.clone());
                    }
                    self.computed.insert(name);
                }
            }
        }
        ControlFlow::Continue(())
    }

    fn post_visit_expr(&mut self, e: &Expr) -> ControlFlow<()> {
        use sqlparser::ast::BinaryOperator::{Divide, Minus, Modulo, Multiply, Plus};
        self.products -= usize::from(matches!(e, Expr::BinaryOp { op: Multiply, .. }));
        self.arithmetic -= usize::from(matches!(e, Expr::BinaryOp { op: Plus | Minus | Multiply | Divide | Modulo, .. }));
        if self.closes(e) {
            (self.products, self.arithmetic) = self.around.pop().unwrap_or_default();
        }
        ControlFlow::Continue(())
    }
}

/// The names in an expression whose digits may be the result's, and those in its casts where `casts` says so.
struct Parts<'a> {
    flow: &'a Flow,
    casts: bool,
    /// How many products are around what is visited, and how many columns the outermost has.
    products: usize,
    columns: usize,
    /// How much that has none of its digits is around it ([`Flow::closes`]).
    closed: usize,
    /// Where each name in a divisor is.
    divisors: HashSet<Location>,
    found: Vec<Part>,
}

impl Parts<'_> {
    fn closes(&self, e: &Expr) -> bool {
        self.flow.closes(e) && !(self.casts && cast(e).is_some())
    }
}

impl Visitor for Parts<'_> {
    type Break = ();

    fn pre_visit_expr(&mut self, e: &Expr) -> ControlFlow<()> {
        use sqlparser::ast::BinaryOperator::{Divide, Multiply};
        self.closed += usize::from(self.closes(e));
        match e {
            Expr::BinaryOp { op: Multiply, .. } => {
                if self.products == 0 && !self.casts {
                    self.columns = self.flow.columns_in(e);
                }
                self.products += 1;
            }
            Expr::BinaryOp { op: Divide, right, .. } => self.divisors.extend(names_in(right).map(|(at, _)| at)),
            _ => {}
        }
        if let Some((at, name)) = named(e).filter(|name| self.closed == 0 && self.flow.counts(name)) {
            let others = self.columns.saturating_sub(usize::from(!name.1.starts_with('@')));
            self.found.push(Part { multiplied: self.products > 0 && others > 0 || self.divisors.contains(&at), name });
        }
        ControlFlow::Continue(())
    }

    fn post_visit_expr(&mut self, e: &Expr) -> ControlFlow<()> {
        self.closed -= usize::from(self.closes(e));
        self.products -= usize::from(matches!(e, Expr::BinaryOp { op: sqlparser::ast::BinaryOperator::Multiply, .. }));
        ControlFlow::Continue(())
    }
}

/// Every name in an expression, and where it is.
fn names_in(e: &Expr) -> impl Iterator<Item = (Location, Name)> {
    let mut names = Vec::new();
    let _ = sqlparser::ast::visit_expressions(e, |e| {
        names.extend(named(e));
        ControlFlow::<()>::Continue(())
    });
    names.into_iter()
}

/// The values an expression gives one type, as a CASE's results.
fn one_type(e: &Expr) -> Vec<Option<&Expr>> {
    match e {
        Expr::Case { conditions, else_result, .. } => conditions.iter().map(|when| &when.result).chain(else_result.as_deref()).map(Some).collect(),
        Expr::Function(f) => {
            // An `iif`'s first argument is its condition, and a `choose`'s its index.
            let first = match crate::nulls::name_of(f).as_str() {
                "coalesce" | "isnull" | "greatest" | "least" | "lag" | "lead" => 0,
                "iif" | "choose" => 1,
                _ => return Vec::new(),
            };
            crate::nulls::args(f).into_iter().skip(first).map(Some).collect()
        }
        _ => Vec::new(),
    }
}

/// The expressions that decide a value and are no part of it: a CASE's and an `iif`'s conditions, what a CASE
/// compares, a `choose`'s index and the length a `round` rounds to.
fn deciding(statement: &Statement) -> HashSet<*const Expr> {
    let mut deciding = HashSet::new();
    let _ = sqlparser::ast::visit_expressions(statement, |e| {
        match e {
            Expr::Case { operand, conditions, .. } => deciding.extend(operand.as_deref().into_iter().chain(conditions.iter().map(|when| &when.condition)).map(std::ptr::from_ref)),
            Expr::Function(f) => {
                let args = crate::nulls::args(f).into_iter().map(std::ptr::from_ref);
                match crate::nulls::name_of(f).as_str() {
                    "iif" | "choose" => deciding.extend(args.take(1)),
                    "round" => deciding.extend(args.skip(1)),
                    _ => {}
                }
            }
            _ => {}
        }
        ControlFlow::<()>::Continue(())
    });
    deciding
}

/// The names a table gives its columns, where it gives any.
fn given(alias: Option<&TableAlias>) -> Option<&[TableAliasColumnDef]> {
    alias.map(|a| a.columns.as_slice()).filter(|columns| !columns.is_empty())
}

/// The name an expression is, and where it is.
fn named(e: &Expr) -> Option<(Location, Name)> {
    let (table, name) = match e {
        Expr::Identifier(name) => (None, name),
        Expr::CompoundIdentifier(parts) => (parts.iter().rev().nth(1).map(|table| table.value.to_lowercase()), parts.last()?),
        _ => return None,
    };
    Some((name.span.start, (table, name.value.to_lowercase())))
}

fn cast(e: &Expr) -> Option<(&Expr, &DataType)> {
    match e {
        Expr::Cast { expr, data_type, .. } | Expr::Convert { expr, data_type: Some(data_type), .. } => Some((expr, data_type)),
        _ => None,
    }
}

/// The number an expression writes, where it writes one.
fn constant(e: &Expr) -> Option<f64> {
    match e {
        Expr::Nested(e) => constant(e),
        _ => e.to_string().parse().ok().filter(|n: &f64| n.is_finite()),
    }
}

/// Whether a value is computed from parameters and constants alone, so that `isnull` never takes its other
/// argument for one.
fn computed_from_parameters(e: &Expr) -> bool {
    match e {
        Expr::Identifier(i) => i.value.starts_with("@p_"),
        Expr::Value(_) => true,
        Expr::Nested(e) | Expr::UnaryOp { expr: e, .. } => computed_from_parameters(e),
        Expr::BinaryOp { left, right, .. } => computed_from_parameters(left) && computed_from_parameters(right),
        _ => false,
    }
}

/// Whether a query makes a table of its columns, as a SELECT … INTO does.
fn makes_a_table(body: &SetExpr) -> bool {
    match unwrapped(body) {
        SetExpr::Select(select) => select.into.is_some(),
        SetExpr::SetOperation { left, .. } => makes_a_table(left),
        _ => false,
    }
}

/// The parameters every use of which is at one of `locations`. Each occurrence is matched by position,
/// not by name: a batch can also declare locals like @p_01.
fn used_only_at(locations: &HashSet<Location>, rewritten: &crate::lex::Rewritten) -> HashSet<String> {
    let mut safe: HashSet<_> = rewritten.order.iter().cloned().collect();
    for (at, name) in uses(rewritten) {
        if !locations.contains(&at) {
            safe.remove(name);
        }
    }
    safe
}

/// Each use of a parameter, by its place in the rewritten text as the parser gives one. The parser
/// counts characters from one; the rewrite records byte offsets.
fn uses(rewritten: &crate::lex::Rewritten) -> Vec<(Location, &str)> {
    let mut at = Location::new(1, 1);
    let mut last = 0;
    let text = crate::batch::text(&rewritten.sql);
    let mut out = Vec::with_capacity(rewritten.tokens.len());
    for token in &rewritten.tokens {
        for c in text[last..token.start].chars() {
            if c == '\n' {
                at.line += 1;
                at.column = 1;
            } else {
                at.column += 1;
            }
        }
        out.push((at, token.name.as_str()));
        last = token.start;
    }
    out
}

/// Each assigned expression and its column name, absent for an INSERT without a column list.
pub(crate) fn writes<'s>(statement: &'s Statement, mut visit: impl FnMut(Option<&'s ObjectNamePart>, &'s Expr)) {
    match statement {
        Statement::Insert(i) => {
            if let Some(SetExpr::Values(v)) = i.source.as_deref().map(|s| s.body.as_ref()) {
                for row in &v.rows {
                    for (index, value) in row.content.iter().enumerate() {
                        visit(i.columns.get(index).and_then(|column| column.0.last()), value);
                    }
                }
            }
        }
        Statement::Update(u) => {
            for a in &u.assignments {
                let AssignmentTarget::ColumnName(column) = &a.target else { continue };
                visit(column.0.last(), &a.value);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlparser::dialect::MsSqlDialect;
    use sqlparser::parser::Parser;

    fn parse(sql: &str) -> Statement {
        Parser::parse_sql(&MsSqlDialect {}, sql).unwrap().pop().unwrap()
    }

    #[test]
    fn every_use_must_admit_a_wider_binding() {
        use crate::lex::{lex, rewrite, Target};
        let sql = "declare @p_02 int = 1;\nif :d = N'é' select datalength(:a + 'x'), cast(:b as varchar(10)) from t where x = :a and y = :b and [@p_1] = :c and @p_02 = 1";
        let lexed = lex(sql, crate::dialect::Dialect::Sqlserver).unwrap();
        let rewritten = rewrite(sql, &lexed, Target::AtNumbered);
        let statements = crate::batch::parse(&rewritten.sql).unwrap();
        assert_eq!(widenable(&statements, &rewritten), ["b".to_string(), "c".to_string(), "d".to_string()].into_iter().collect());
        assert!(widenable(&[], &rewritten).is_empty());
    }

    #[test]
    fn a_predicate_does_not_hide_a_use_in_the_result() {
        use crate::lex::{lex, rewrite, Target};
        let sql = "select bytes = datalength(:x + N'x'), 'other' = datalength(:y + N'y') from t where title like N'%' + :term + N'%' and len(:x) > 1 and lower(:name) = title and N'x' = :r";
        let rewritten = rewrite(sql, &lex(sql, crate::dialect::Dialect::Sqlserver).unwrap(), Target::AtNumbered);
        let statements = crate::batch::parse(&rewritten.sql).unwrap();
        assert_eq!(widenable(&statements, &rewritten), ["term".to_string(), "name".to_string(), "r".to_string()].into_iter().collect());
    }

    #[test]
    fn a_time_stands_alone_where_no_result_or_arithmetic_takes_its_type() {
        use crate::lex::{lex, rewrite, Target};
        let alone = |sql: &str| {
            let rewritten = rewrite(sql, &lex(sql, crate::dialect::Dialect::Sqlserver).unwrap(), Target::AtNumbered);
            let mut names: Vec<String> = standing_alone(&crate::batch::parse(&rewritten.sql).unwrap(), &rewritten).into_iter().collect();
            names.sort();
            names.join(" ")
        };
        assert_eq!(alone("select id from t where at = :a and (:b is null or at >= (:b)) and at between :c and :d and at in (:e, :f) and at <> cast(:g as datetime)"), "a b c d e f g");
        assert_eq!(alone("select case when at < :a then 1 else 0 end from t"), "a");
        assert_eq!(alone("select coalesce(at, :a), case when id = 0 then :b else at end, at + :c, :d, 'x' = :e from t where at > :f - 1 and at > coalesce(:g, at)"), "");
        // One use in a result holds the parameter to its type in every other.
        assert_eq!(alone("select coalesce(at, :a) from t where at = :a and at < :b"), "b");
        assert_eq!(alone("insert into t (at, n) values (:a, coalesce(:b, 1))"), "a");
        assert_eq!(alone("insert into t (at) select :a where not exists (select 1 from t where at = :b)"), "a b");
        assert_eq!(alone("update t set at = :a, n = :b + 1 output inserted.at where at < :c"), "a c");
        assert_eq!(alone("declare @d datetime = :a; set @d = :b; select @d = :c; select @d = :d + 1; insert into t (at) (select :e)"), "a b c e");
        // With no space before it, and under a hint.
        assert_eq!(alone("select id from t where at<:a and at>=:b and at<>:c and at=:d option (recompile, maxdop 1)"), "a b c d");
        assert_eq!(alone("select id from t where :a in (select at from u) and :b > all (select at from u)"), "a b");
        assert_eq!(alone("merge t using u on t.id = u.id and t.at = :a when matched then update set at = :b, n = :c + 1 when not matched then insert (id, at) values (1, :d);"), "a b d");
    }

    #[test]
    fn a_parameter_may_share_its_type_with_another_value() {
        use crate::lex::{lex, rewrite, Target};
        let shared = |sql: &str| {
            let rewritten = rewrite(sql, &lex(sql, crate::dialect::Dialect::Sqlserver).unwrap(), Target::AtNumbered);
            let mut names: Vec<_> = digits(crate::batch::parse(&rewritten.sql).as_deref(), &rewritten).shared.into_iter().collect();
            names.sort();
            names.join(" ")
        };
        assert_eq!(shared("select id from t where at = case when id = 1 then :a else (at) end and at > coalesce(:b, at) and at < iif(:c > at, :d, at)"), "a b d");
        assert_eq!(shared("select id from t where at < dateadd(hour, 1, :a) and nullif(at, :b) is null and case at when :c then 1 end = 1 and at = (:d) and at = coalesce(:e, :f, null)"), "");
        assert_eq!(shared("select id from (select id, at from t union all select :a, (:b)) q(id, at) where at = :c"), "a b");
        assert_eq!(shared("select t.id from t join (values (1, :a, at), (:b, :c, :d)) q(id, x, y) on t.at = q.x"), "d");
        assert_eq!(shared("select t.id from t join (select * from u union all select 1, :a) q on t.at = q.at"), "a");
        // An EXISTS over an INTERSECT compares the two alone, and a UNION in one still gives both one type.
        assert_eq!(shared("select id from t where exists ((select at intersect select :a) intersect select at) and exists (select at union all select :b except select :c)"), "b");
        assert_eq!(shared("select id from t where exists (select at intersect select :a) and not exists ((select at except select :b)) and at in (select at from u intersect select :c)"), "c");
        // However far in, and through a column.
        assert_eq!(shared("select id from t where at = case when id = 0 then dateadd(day, 1, :a) else at end and at = isnull((select :b), at)"), "a b");
        assert_eq!(shared("with q as (select :a as x) select t.id from t join q on t.at = case when t.id = 0 then q.x else t.at end"), "a");
        assert_eq!(shared("select case when id = 1 then dateadd(day, 1, :a) end from t"), "");
        // Nothing is known of a batch the parser can't read.
        assert_eq!(shared("select id from t where 1 !< 0 and at = coalesce(:a, at)"), "a");
    }

    #[test]
    fn a_parameter_s_digits_are_its_value_s_in_a_product_and_kept_where_another_takes_them() {
        use crate::lex::{lex, rewrite, Target};
        let read = |sql: &str| {
            let rewritten = rewrite(sql, &lex(sql, crate::dialect::Dialect::Sqlserver).unwrap(), Target::AtNumbered);
            let Digits { multiplied, kept, .. } = digits(crate::batch::parse(&rewritten.sql).as_deref(), &rewritten);
            let list = |names: HashSet<String>| {
                let mut names: Vec<_> = names.into_iter().collect();
                names.sort();
                names.join(" ")
            };
            (list(multiplied), list(kept))
        };
        let multiplied = |sql: &str| read(sql).0;
        assert_eq!(multiplied("select a / :a, (:b) / a, a * (:c / 100.0), isnull(:d / a, 0), a * :e from t where a > :f and a * 2 between :g and :h and a = :i and a * :i > 1"), "a c e i");
        assert_eq!(multiplied("select a * isnull(:a, 1.0), a * case when b > :b then :c else 1 end, abs(:d), a * (select :e), a - a / (1 + :f) from t"), "a c e f");
        assert_eq!(multiplied("select cast(a * :a as decimal(9, 2)), a * cast(:b / 3.0 as decimal(9, 6)), convert(decimal(9, 2), a * :c) * :d from t"), "a c d");
        assert_eq!(multiplied("update t set a = :a, b = b * :b, c = c + :c where d <= :d"), "b");
        assert_eq!(multiplied("insert into t (a) output round(inserted.a * (1 + :a / 100.0), 2) select :b / 3.0"), "a");
        // Nothing is known of a batch the parser can't read.
        assert_eq!(multiplied("update t set a += b - b / (1 + :a)"), "a");
        // By the columns that hold them, however they are named.
        assert_eq!(multiplied("with p as (select :a as x, :b as y, a * 2 as z from t), q as (select x as w, y from p) select a * q.W, y from t cross join q"), "a");
        assert_eq!(multiplied("with p(x, y) as (select :a, :b) select a * p.x, p.y from t cross join p cross join (values (:c, :d)) v(m, n) where 1 < a * v.n"), "a d");
        assert_eq!(multiplied("with p as (select a as x from t union all select :a) select x * 2 from p"), "a");
        assert_eq!(multiplied("with p as (select :a as x), q(y) as (select * from p) select a * q.y from t cross join q"), "a");
        assert_eq!(multiplied("with p as (select :a as x), q as (select p.* from p) select a * r.x from t cross join q as r"), "a");
        assert_eq!(multiplied("select :a / 100.0 as x into #p; insert into t (a) select :b / 3.0; update t set a = :c / 3.0, b = b * p.x from (select :d / 100.0 as x) p"), "a d");
        assert_eq!(multiplied("select :a as a, a * 2, (select max(b) + :b from t) from t where exists (select :c + 1)"), "");
        // Where the type is another value's too, or the text is taken, by the same names.
        let both = |sql: &str| read(sql);
        assert_eq!(both("select isnull(case when b = 1 then :a end, a) * b, isnull(c + :b, a), isnull(iif(b = 1, :c, null), 100) from t"), ("a".into(), "a b c".into()));
        assert_eq!(both("select isnull(case when b = 1 then :a / 100.0 end, (0)) * a, isnull(:b, c) * a, isnull(a * :c, 1.0) from t"), ("a b c".into(), String::new()));
        assert_eq!(both("select isnull(s.p, a), a * b from t left join (select 7 as id, :a as p) s on s.id = t.id"), (String::new(), "a".into()));
        assert_eq!(both("select isnull(s.p, a) * b, lag(case when b = 1 then :b end, 1, a) over (order by b) from t left join (select 7 as id, :a as p) s on s.id = t.id"), ("a".into(), "a b".into()));
        // A product has the other factor's room, but as much text as the value makes.
        assert_eq!(both("select isnull(a * (1 - :a), a), isnull(b / :b, a), isnull(p.x, a) from t cross join (select a * :c as x from t) p"), ("a b c".into(), String::new()));
        assert_eq!(both("select isnull(s.p * 1.1, a), isnull(case when b = 1 then :b end * 2, a) from t left join (select :a as p) s on 1 = 1"), ("a b".into(), "a b".into()));
        // A condition is no factor.
        assert_eq!(both("select isnull(case when t.b = 1 then :a end * 1.1, a), a * case when t.b > :b + 1 then 2 end, a * iif(t.c = :c + 1, 1, 2) from t"), ("a".into(), "a".into()));
        assert_eq!(both("select case when a * :a > 1 then 1 end, isnull(cast(a as decimal(9, 2)) * (1 - :b), a) from t"), ("a b".into(), String::new()));
        assert_eq!(both("with p as (select a + :a as total, a * :b as net from t) select convert(varchar(12), total), total * 2, concat('$', p.net) from p"), ("a b".into(), "a b".into()));
        // A name with its table is that table's alone.
        assert_eq!(both("select isnull(s.price, t.price), t.price * t.qty from t left join (select :a as price) s on 1 = 1"), (String::new(), "a".into()));
        assert_eq!(both("merge t using (select 1 as id, :a as price) s on s.id = t.id when matched then update set price = s.price output inserted.price * 2;"), (String::new(), String::new()));
        assert_eq!(both("with p as (select :a as x, :b as y) select q.x * t.y from p as q cross join t"), ("a".into(), String::new()));
        assert_eq!(both("select convert(varchar(12), a + :a), concat('$', a * :b), cast(cast(a * :c as decimal(9, 2)) as nvarchar(12)) from t"), ("b c".into(), "a b".into()));
    }

    #[test]
    fn a_parameter_in_arithmetic_may_be_called_what_another_value_is_not() {
        use crate::lex::{lex, rewrite, Target};
        let guessed = |sql: &str| {
            let rewritten = rewrite(sql, &lex(sql, crate::dialect::Dialect::Sqlserver).unwrap(), Target::AtNumbered);
            let mut names: Vec<_> = digits(crate::batch::parse(&rewritten.sql).as_deref(), &rewritten).guessed.into_iter().collect();
            names.sort();
            names.join(" ")
        };
        assert_eq!(guessed("select isnull(case when b = 1 then :a end, a) * b, isnull(b + :b, a), isnull(b * :c, a), lag(b - :d, 1, a) over (order by b) from t"), "a b c d");
        assert_eq!(guessed("with p as (select isnull(case when b = 1 then :a end, a) as unit, b from t) select unit * b from p"), "a");
        // The type is the other value's own, taken by none, or a cast's.
        assert_eq!(guessed("select isnull(case when b = 1 then :a end, a), isnull(b * :b, 100), isnull(:c, a) * b, b * :d, isnull(cast(:e as decimal(9, 2)), a) * b from t"), "");
        assert_eq!(guessed("select isnull(case when b = 1 then :a end, 0.5) * b from t"), "a");
        assert_eq!(guessed("select isnull(case b when :a then a end, a) * b, isnull(round(a, :b), a) * b from t"), "");
        // A condition's own arithmetic is read as any other.
        assert_eq!(guessed("select case when isnull(case when b = 2 then :a end, a) * b > 146 then 1 else 0 end from t"), "a");
    }

    #[test]
    fn an_openjson_path_does_not_hide_another_use() {
        use crate::lex::{lex, rewrite, Target};
        let sql = "select datalength(:x + N'x') from openjson(concat(:doc, :part), :path) j cross apply openjson(j.value, :x) k where j.value = :term and k.value = :label";
        let rewritten = rewrite(sql, &lex(sql, crate::dialect::Dialect::Sqlserver).unwrap(), Target::AtNumbered);
        let statements = crate::batch::parse(&rewritten.sql).unwrap();
        assert_eq!(widenable(&statements, &rewritten), ["path".to_string(), "term".to_string(), "label".to_string()].into_iter().collect());
    }

    #[test]
    fn only_the_direct_openjson_document_gets_the_cast_hint() {
        let sql = "select * from OpEnJsOn(/*json*/ ((@p_1)), @p_2)";
        assert!(openjson(sql, 0));
        assert!(!openjson(sql, 1));
        for sql in ["select * from openjson(@p_01)", "select * from openjson([@p_1])", "select * from openjson((@p_1) + '[]')", "select * from dbo.openjson(@p_1)", "select 'openjson(@p_1)'"] {
            assert!(!openjson(sql, 0), "{sql}");
        }
    }

    #[test]
    fn a_parameter_written_to_a_nullable_column() {
        let order: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
        // A test for NULL or a fallback takes none on its own, as on the other databases.
        let s = parse("select id from t where (@p_1 is null or x = 1) and y = isnull(@p_2, 0) and z = coalesce(@p_3, @p_4)");
        let column = |name: &str, nullable: bool, listed: bool| Column { name: name.into(), nullable, listed };
        let columns = vec![column("id", false, false), column("name", false, true), column("note", true, true)];
        let takes = |statements: &[Statement]| {
            let mut out: Vec<String> = nullable(&statements.iter().collect::<Vec<_>>(), &order, &vec![columns.clone(); statements.len()]).into_iter().collect();
            out.sort();
            out.concat()
        };
        assert_eq!(takes(&[s]), "");
        for (sql, takes_null) in [
            ("insert into t (name, note) values (@p_1, @p_2)", "b"),
            ("insert into t (Name, [NOTE]) values (@p_1, @p_2), ('x', (@p_3))", "bc"),
            // With no column list, the values go to the columns an INSERT may give one, in their order.
            ("insert into t values (@p_1, @p_2)", "b"),
            ("insert into t values (@p_1, @p_2, @p_3)", ""),
            ("insert into t (name, note) select @p_1, @p_2 where not exists (select 1 from t where name = @p_1)", "b"),
            ("insert into t (name, note) ((select @p_1, @p_2 from u))", "b"),
            ("insert into t (name, note) select u.*, @p_1 from u", ""),
            ("update t set note = @p_1, name = @p_2 where id = @p_3", "a"),
            ("update x set x.note = @p_1 from t x join u on u.id = x.id where u.name = @p_2", "a"),
            ("with u as (select 1 as id) update x set note = @p_1 from t x join u on u.id = x.id", "a"),
            ("merge into t using (values (@p_1)) u (id) on u.id = t.id when matched then update set note = @p_2 when not matched then insert (name, note) values (@p_3, @p_4);", "bd"),
            // A value computed from one, and one that a column refusing NULL is given too.
            ("update t set note = concat(@p_1, 'x')", ""),
            ("insert into t (name, note) values (@p_1, @p_1)", ""),
        ] {
            assert_eq!(takes(&[parse(sql)]), takes_null, "{sql}");
        }
        // Over a batch, a statement alone says which of its own columns refuse one.
        assert_eq!(takes(&[parse("insert into t (name) values (@p_1)"), parse("update t set note = @p_1, name = @p_2")]), "a");
    }

    #[test]
    fn the_table_a_write_sets_is_the_one_its_from_calls_by_that_name() {
        let written = |sql: &str| written_table(&parse(sql)).map(ToString::to_string);
        for (sql, table) in [
            ("update t set a = 1", Some("t")),
            ("update x set a = 1 from dbo.t x join u on u.id = x.id", Some("dbo.t")),
            ("update x set a = 1 from u join (t as x join v on v.id = x.id) on u.id = x.id", Some("t")),
            ("update t set a = 1 from t join u on u.id = t.id", Some("t")),
            ("update dbo.t set a = 1 from dbo.t join u on u.id = t.id", Some("dbo.t")),
            // The FROM calls the table something else, or does not list it.
            ("update t set a = 1 from t x join u on u.id = x.id", Some("t")),
            // An alias hides a table of its name; one of no table, or in another case, names none here.
            ("update u set a = 1 from t u", Some("t")),
            ("update x set a = 1 from (select * from t) x", None),
            ("update X set a = 1 from t x", None),
            ("update t set a = 1 from archive.t", None),
            ("with x as (select * from t) update x set a = 1", None),
            ("with x as (select 1 as a) insert into t (a) select a from x", Some("t")),
            ("merge into dbo.t as x using u on u.id = x.id when matched then delete;", Some("dbo.t")),
            ("delete from t", None),
        ] {
            assert_eq!(written(sql).as_deref(), table, "{sql}");
        }
    }
}
