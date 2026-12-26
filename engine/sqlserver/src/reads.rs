//! What a batch does, read off its tree: one walk over every node of every statement, so that no
//! rule turns on where in the tree a construct stands (an arm of a UNION, a WITH query, a subquery,
//! a branch of an `if`). It reads:
//!
//! - each name the batch uses in a table's place, with the most it does to the rows: reads them,
//!   locks them until its transaction ends (a table hint that holds its locks, in `with (…)` or in
//!   the parentheses T-SQL still reads hints in after a table or its alias), or writes them (an
//!   INSERT, an UPDATE, a DELETE or a MERGE, WITH-led or not, an `output … into`, a `select … into`);
//! - each function a user may define that it calls: in a table's place, or by a name with a schema;
//! - what it does beyond rows: DDL (a `select … into` makes a table); a transaction begun or ended;
//!   state left on the connection (a `set` of anything but the batch's own variables, a cursor
//!   declared by a name, which is global unless the database says otherwise, a temporary table it
//!   makes, a `use`); and what reaches past the database (a linked server's table, `openquery`,
//!   `openrowset`, `opendatasource`, a RAISERROR the server may log);
//! - and statements it does not follow (a procedure, DDL), which may do anything.
//!
//! A name of one part names a WITH query only where one is in scope. A WITH query sees those before
//! it, so a later one's name in it is a table's. Its own name is itself in the body of a recursive
//! one, a set operation; in any other body it is a table's, since SQL Server refuses it as itself. A
//! write's target names a table of its FROM before either.
//!
//! What the names are, and what reading or writing each sets off (a view's tables, a synonym's
//! object, a trigger, a foreign key's action), the catalog says ([`crate::capabilities`]).

use std::ops::ControlFlow;

use reylo_engine_core::types::Access;
use sqlparser::ast::{DeclareType, Expr, FromTable, FunctionArg, FunctionArgExpr, Ident, ObjectName, Query, RaisErrorOption, Select, Set, SetExpr, Statement, TableFactor, TableObject, TableWithJoins, TransactionIsolationLevel, TransactionMode, Value, Visit, Visitor};

/// The table hints that hold the locks they take until the transaction ends. The others choose a
/// lock's grain (`rowlock`), skip locked rows (`readpast`) or take no lock (`nolock`).
pub(crate) const HELD: &[&str] = &["holdlock", "serializable", "repeatableread", "updlock", "xlock", "tablockx"];

/// Whether a table's hints read rows no transaction has committed: SQL Server writes a row before it
/// tests a CHECK, so one the CHECK refuses is there to read until the write that made it is undone.
pub(crate) fn uncommitted(hints: &[Expr]) -> bool {
    hints.iter().filter_map(named).any(|hint| ["nolock", "readuncommitted"].iter().any(|h| hint.value.eq_ignore_ascii_case(h)))
}

/// Whether a statement sets the isolation level every read after it reads such rows under.
pub(crate) fn sets_uncommitted(statement: &Statement) -> bool {
    matches!(statement, Statement::Set(Set::SetTransaction { modes, .. }) if modes.contains(&TransactionMode::IsolationLevel(TransactionIsolationLevel::ReadUncommitted)))
}

/// The table functions that read another server's data or a file.
pub(crate) const OUTSIDE: &[&str] = &["openquery", "openrowset", "opendatasource"];

/// What a batch does, as its tree says.
#[derive(Debug, Default)]
pub struct Reading {
    /// Each name the batch uses in a table's place, as it writes it, with the most it does to the
    /// rows: a table, a view or a synonym, which the catalog tells apart.
    pub named: Vec<(String, Access)>,
    /// Each name it calls with arguments, with the most it does to the rows: in a table's place a
    /// table function's, or a table's whose hints the parser reads as arguments (`t (nolock)`), and
    /// elsewhere a function's of a schema (`dbo.f(…)`). One the catalog holds no object of is a
    /// built-in function, or a column's method (`c.doc.value(…)`), which the parser reads as a name.
    pub called: Vec<(String, Access)>,
    /// The names of what a write may write instead of one in `named`, where its FROM calls the target
    /// by another case of its name. One the catalog holds no object of is no table.
    pub maybe: Vec<String>,
    /// The tables it makes (`select … into`), which the catalog holds no object of yet.
    pub made: Vec<String>,
    /// The temporary tables it names (`#t`), the session's own, with the most it does to each.
    pub temporary: Vec<(String, Access)>,
    pub ddl: bool,
    pub transaction: bool,
    pub session: bool,
    pub external: bool,
    /// Whether it holds a statement whose effect the engine does not read, which may do anything.
    pub unread: bool,
    /// Whether it may touch tables no name of its says: another server's, which a linked server may
    /// loop back to this database, or another database's after a `use`.
    pub unknown: bool,
    /// Whether it deletes or updates rows, which a foreign key's action carries to the rows that
    /// refer to them.
    pub cascades: bool,
    /// Whether it writes rows of any table but its own variables', named or not: one a WITH query
    /// or a derived table reads from another server, which no name of its says, too.
    pub writes: bool,
}

impl Reading {
    /// Whether it writes rows of a table, or may, as the catalog says of `maybe`.
    pub fn may_write(&self) -> bool {
        self.writes || !self.maybe.is_empty()
    }

    /// Whether, as far as its tree says, it only reads.
    pub fn only_reads(&self) -> bool {
        !self.may_write() && self.named.iter().chain(&self.temporary).chain(&self.called).all(|(_, a)| *a == Access::Read) && !(self.ddl || self.transaction || self.session || self.external || self.unread || self.unknown)
    }
}

/// What the batch does.
pub fn read(statements: &[Statement]) -> Reading {
    let mut walk = Walk::default();
    for statement in statements {
        let _ = statement.visit(&mut walk);
    }
    walk.into_reading()
}

/// Whether, as far as its tree says, every statement of the batch only reads.
pub fn only_reads(statements: &[Statement]) -> bool {
    read(statements).only_reads()
}

#[derive(Default)]
struct Walk {
    /// Each name in a table's place, with the most done to it.
    named: Vec<(String, Access)>,
    called: Vec<(String, Access)>,
    /// The names it calls in a table's place, where a function's expression calls are not.
    placed: Vec<String>,
    maybe: Vec<String>,
    made: Vec<String>,
    /// The WITH queries of each query being walked, innermost last.
    scopes: Vec<Vec<Cte>>,
    /// The table factors a write's target stands in, where it names an alias or a WITH query: no
    /// table of their own.
    stand_ins: Vec<*const TableFactor>,
    ddl: bool,
    transaction: bool,
    session: bool,
    external: bool,
    unread: bool,
    /// Whether it may touch tables no name of its says: another server's, or another database's.
    unknown: bool,
    cascades: bool,
    writes: bool,
    /// Whether an isolation level that holds its read locks is set: every read locks then.
    holds_reads: bool,
}

/// A WITH query of a query being walked. The walk visits each one's body in turn, before the rest of
/// the query.
struct Cte {
    name: String,
    body: *const Query,
    /// What it reads, through the WITH queries it names in turn, once it is in scope: after its body,
    /// and in it where it may name itself ([`recursive`]).
    reads: Option<Vec<Named>>,
}

/// A name in a table's place: called with arguments or not.
#[derive(Clone, Debug, PartialEq)]
struct Named {
    name: String,
    called: bool,
}

impl Walk {
    fn touch(&mut self, name: String, access: Access) {
        match self.named.iter_mut().find(|(n, _)| *n == name) {
            Some((_, a)) => *a = (*a).max(access),
            None => self.named.push((name, access)),
        }
    }

    fn call(&mut self, name: String, access: Access) {
        match self.called.iter_mut().find(|(n, _)| *n == name) {
            Some((_, a)) => *a = (*a).max(access),
            None => self.called.push((name, access)),
        }
    }

    /// A name called in a table's place: a table function's, or a table's whose hints the parser
    /// reads as arguments.
    fn call_in_place(&mut self, name: String, access: Access) {
        if !self.placed.contains(&name) {
            self.placed.push(name.clone());
        }
        self.call(name, access);
    }

    /// A statement whose effect the engine does not read.
    fn unread(&mut self) {
        self.unread = true;
        (self.ddl, self.transaction, self.session, self.external) = (true, true, true, true);
    }

    /// What the WITH query in scope that a name of one part names reads, innermost first.
    fn cte(&self, name: &str) -> Option<&Vec<Named>> {
        self.scopes.iter().rev().flatten().filter(|c| crate::sqlserver::names_cte(std::slice::from_ref(&c.name), name)).find_map(|c| c.reads.as_ref())
    }

    /// Brings the WITH query `q` is the body of, if it is one's, into scope. A recursive one's own name
    /// in it adds nothing to what it reads.
    fn bring_in(&mut self, q: &Query) {
        let Some(ctes) = self.scopes.last_mut() else { return };
        let Some(i) = ctes.iter().position(|c| std::ptr::eq(c.body, q)) else { return };
        ctes[i].reads = recursive(q).then(Vec::new);
        let reads = self.read_by(q);
        if let Some(ctes) = self.scopes.last_mut() {
            ctes[i].reads = Some(reads);
        }
    }

    /// What writing `name` writes, with `factors` the statement's own: what the factor it calls by
    /// that name stands for, else the table or the WITH query so named. Then what it may write
    /// instead: where the statement calls no factor by the name but in another case, a case-sensitive
    /// database takes the name for that table or WITH query still.
    fn written(&self, name: &str, factors: &[&TableFactor]) -> (Vec<Named>, Vec<Named>) {
        let one = crate::sqlserver::one_part(name).unwrap_or_default();
        let so_called: Vec<&&TableFactor> = factors.iter().filter(|f| exposed(f).is_some_and(|e| e.value.eq_ignore_ascii_case(&one))).collect();
        if so_called.is_empty() {
            return (self.sources(name), Vec::new());
        }
        let spelled = so_called.iter().any(|f| exposed(f).is_some_and(|e| e.value == one));
        (so_called.into_iter().flat_map(|f| self.under(f)).collect(), if spelled { Vec::new() } else { self.sources(name) })
    }

    /// What a name of one part stands for where it names a WITH query in scope: what that reads;
    /// else the name itself.
    fn sources(&self, name: &str) -> Vec<Named> {
        self.cte(name).cloned().unwrap_or_else(|| vec![Named { name: name.to_string(), called: false }])
    }

    /// The names in a table's place inside a query, each WITH query in scope as what it reads. Each
    /// once: two WITH queries that read one before them would else double what it reads.
    fn read_by(&self, q: &Query) -> Vec<Named> {
        let mut out = Vec::new();
        for n in names_in(q).into_iter().flat_map(|n| if n.called { vec![n] } else { self.sources(&n.name) }) {
            if !out.contains(&n) {
                out.push(n);
            }
        }
        out
    }

    /// What a table factor a write writes through stands for.
    fn under(&self, factor: &TableFactor) -> Vec<Named> {
        match factor {
            TableFactor::Table { name, args: Some(_), .. } => vec![Named { name: name.to_string(), called: true }],
            TableFactor::Table { name, .. } => self.sources(&name.to_string()),
            TableFactor::Derived { subquery, .. } => self.read_by(subquery),
            _ => Vec::new(),
        }
    }

    /// The write `target` names, with `factors` the statement's own; a factor that stands in for an
    /// alias or a WITH query is no table read.
    fn write(&mut self, target: &str, factor: Option<&TableFactor>, factors: &[&TableFactor]) {
        let (written, instead) = self.written(target, factors);
        // A target that stands for nothing named still writes a table.
        self.writes |= written.is_empty() || written.iter().any(|n| n.called || !n.name.starts_with('@'));
        if let Some(f) = factor {
            if !(written.len() == 1 && written[0].name == target && !written[0].called) {
                self.stand_ins.push(f as *const TableFactor);
            }
        }
        for n in written {
            if n.called {
                self.call_in_place(n.name, Access::Write);
            } else if !n.name.starts_with('@') {
                self.touch(n.name, Access::Write);
            }
        }
        self.maybe.extend(instead.into_iter().map(|n| n.name).filter(|n| !n.starts_with('@')));
    }

    fn into_reading(self) -> Reading {
        let temporary = |name: &str| name.rsplit('.').next().unwrap_or(name).trim_start_matches('[').starts_with('#');
        let hold = |access: Access| if self.holds_reads { access.max(Access::Readlock) } else { access };
        let mut reading = Reading { maybe: self.maybe.clone(), made: self.made.clone(), ddl: self.ddl, transaction: self.transaction, session: self.session, external: self.external, unread: self.unread, unknown: self.unknown, cascades: self.cascades, writes: self.writes, ..Reading::default() };
        for (name, access) in self.named.iter().chain(&self.called).filter(|(n, _)| temporary(n)) {
            match reading.temporary.iter_mut().find(|(n, _)| n == name) {
                Some((_, a)) => *a = (*a).max(hold(*access)),
                None => reading.temporary.push((name.clone(), hold(*access))),
            }
        }
        reading.named = self.named.iter().filter(|(n, _)| !temporary(n) && !n.starts_with('@') && !self.made.contains(n)).map(|(n, a)| (n.clone(), hold(*a))).collect();
        reading.called = self.called.iter().filter(|(n, _)| !temporary(n)).map(|(n, a)| (n.clone(), hold(*a))).collect();
        // A table no name of the batch's says is one whose code the engine does not see: it may
        // reach past the database, and on a write its triggers may do anything.
        if reading.unknown {
            reading.external = true;
            if reading.may_write() {
                (reading.ddl, reading.transaction, reading.session) = (true, true, true);
            }
        }
        reading
    }
}

/// Whether a WITH query of this body may name itself: it is a set operation, in parentheses or not.
fn recursive(body: &Query) -> bool {
    match body.body.as_ref() {
        SetExpr::SetOperation { .. } => true,
        SetExpr::Query(inner) => recursive(inner),
        _ => false,
    }
}

/// The name a statement calls a table factor by: its alias, or a table's own without its schema.
pub(crate) fn exposed(factor: &TableFactor) -> Option<&Ident> {
    match factor {
        TableFactor::Table { name, alias, .. } => alias.as_ref().map(|a| &a.name).or_else(|| name.0.last()?.as_ident()),
        TableFactor::Derived { alias, .. } => alias.as_ref().map(|a| &a.name),
        _ => None,
    }
}

/// The table factors of a FROM: each relation and what it joins, those inside a parenthesized join
/// included, whose names the statement sees too.
pub(crate) fn factors_of(from: &[TableWithJoins]) -> Vec<&TableFactor> {
    from.iter()
        .flat_map(|t| std::iter::once(&t.relation).chain(t.joins.iter().map(|j| &j.relation)))
        .flat_map(|f| match f {
            TableFactor::NestedJoin { table_with_joins, .. } => factors_of(std::slice::from_ref(table_with_joins.as_ref())),
            f => vec![f],
        })
        .collect()
}

/// The names in a table's place inside a query, WITH queries' names included. A function its
/// expressions call is in none: a write through the query writes no rows of it, and a hint on the
/// query locks none.
fn names_in(q: &Query) -> Vec<Named> {
    let mut walk = Walk::default();
    let _ = q.visit(&mut walk);
    let Walk { named, called, placed, .. } = walk;
    named.into_iter().map(|(name, _)| Named { name, called: false }).chain(called.into_iter().filter(|(n, _)| placed.contains(n)).map(|(name, _)| Named { name, called: true })).collect()
}

/// The table functions SQL Server reserves that search a table, which their first argument names.
const SEARCHES: &[&str] = &["containstable", "freetexttable", "semantickeyphrasetable", "semanticsimilaritytable", "semanticsimilaritydetailstable"];

impl Visitor for Walk {
    type Break = ();

    fn pre_visit_query(&mut self, q: &Query) -> ControlFlow<()> {
        if recursive(q) {
            self.bring_in(q);
        }
        self.scopes.push(q.with.iter().flat_map(|w| &w.cte_tables).map(|cte| Cte { name: cte.alias.name.value.clone(), body: cte.query.as_ref(), reads: None }).collect());
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, q: &Query) -> ControlFlow<()> {
        self.scopes.pop();
        if !recursive(q) {
            self.bring_in(q);
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_statement(&mut self, statement: &Statement) -> ControlFlow<()> {
        let into = |w: &Statement| -> Vec<String> {
            match crate::sqlserver::output(w) {
                Some(sqlparser::ast::OutputClause::Output { into_table: Some(into), .. }) => into.targets.iter().filter_map(crate::sqlserver::filled).collect(),
                _ => Vec::new(),
            }
        };
        match statement {
            Statement::Insert(i) => {
                if let TableObject::TableName(name) = &i.table {
                    // `insert openquery(lnk, '…')` writes another server's table, which the parser
                    // reads as a table named `openquery` with a list of columns.
                    if name.0.len() == 1 && name.0[0].as_ident().is_some_and(|i| i.quote_style.is_none() && OUTSIDE.iter().any(|o| i.value.eq_ignore_ascii_case(o))) {
                        (self.external, self.unknown) = (true, true);
                    }
                    self.write(&name.to_string(), None, &[]);
                }
                for t in into(statement) {
                    self.write(&t, None, &[]);
                }
            }
            Statement::Update(u) => {
                let mut factors = factors_of(std::slice::from_ref(&u.table));
                if let Some(sqlparser::ast::UpdateTableFromKind::AfterSet(from) | sqlparser::ast::UpdateTableFromKind::BeforeSet(from)) = &u.from {
                    factors.extend(factors_of(from));
                }
                if let TableFactor::Table { name, .. } = &u.table.relation {
                    // The target is the statement's own name for a table: none of its factors is
                    // its alias but another.
                    let others: Vec<&TableFactor> = factors.iter().copied().filter(|f| !std::ptr::eq(*f, &u.table.relation)).collect();
                    self.write(&name.to_string(), Some(&u.table.relation), &others);
                }
                for t in into(statement) {
                    self.write(&t, None, &[]);
                }
                self.cascades = true;
            }
            Statement::Delete(d) => {
                let from = match &d.from {
                    FromTable::WithFromKeyword(f) | FromTable::WithoutKeyword(f) => f,
                };
                let mut factors = factors_of(from);
                factors.extend(d.using.iter().flat_map(|u| factors_of(u)));
                match d.tables.as_slice() {
                    [] => {
                        if let Some(TableFactor::Table { name, .. }) = from.first().map(|t| &t.relation) {
                            self.write(&name.to_string(), Some(&from[0].relation), &[]);
                        }
                    }
                    tables => {
                        for t in tables {
                            self.write(&t.to_string(), None, &factors);
                        }
                    }
                }
                for t in into(statement) {
                    self.write(&t, None, &[]);
                }
                self.cascades = true;
            }
            Statement::Merge(m) => {
                if let TableFactor::Table { name, .. } = &m.table {
                    self.write(&name.to_string(), Some(&m.table), &[]);
                }
                for t in into(statement) {
                    self.write(&t, None, &[]);
                }
                self.cascades = true;
            }
            Statement::Query(_) | Statement::If(_) | Statement::While(_) | Statement::Print(_) | Statement::Return(_) | Statement::Throw(_) => {}
            // `begin … end` is a block, `begin tran` starts a transaction.
            Statement::StartTransaction { transaction: None, modifier: None, .. } => {}
            Statement::StartTransaction { .. } | Statement::Commit { .. } | Statement::Rollback { .. } | Statement::Savepoint { .. } | Statement::ReleaseSavepoint { .. } => self.transaction = true,
            Statement::Declare { stmts } => self.session |= stmts.iter().any(|d| d.declare_type == Some(DeclareType::Cursor) && !d.names.iter().all(variable)),
            Statement::Set(set) => {
                if !sets_variables(set) {
                    self.session = true;
                }
                if let Set::SetTransaction { modes, .. } = set {
                    self.holds_reads |= modes.iter().any(|m| matches!(m, TransactionMode::IsolationLevel(TransactionIsolationLevel::RepeatableRead | TransactionIsolationLevel::Serializable)));
                }
            }
            // A message raised by its number may have been added to be logged (`sp_addmessage`).
            Statement::RaisError { message, options, .. } => self.external |= options.contains(&RaisErrorOption::Log) || matches!(message.as_ref(), Expr::Value(v) if matches!(v.value, Value::Number(..))),
            // After a `use`, a name is another database's, which the catalog of this one does not hold.
            Statement::Use(_) => {
                self.session = true;
                self.unknown = true;
            }
            Statement::Kill { .. } => self.external = true,
            _ => self.unread(),
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_select(&mut self, select: &Select) -> ControlFlow<()> {
        for name in select.into.iter().flat_map(|i| &i.targets).filter_map(crate::sqlserver::filled) {
            // A temporary table it makes is the session's; any other is a table of the database's.
            if name.rsplit('.').next().unwrap_or(&name).trim_start_matches('[').starts_with('#') {
                self.session = true;
            } else {
                self.ddl = true;
                self.made.push(name.clone());
            }
            self.writes = true;
            self.touch(name, Access::Write);
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, factor: &TableFactor) -> ControlFlow<()> {
        let TableFactor::Table { name, alias, args, with_hints, .. } = factor else { return ControlFlow::Continue(()) };
        if self.stand_ins.contains(&(factor as *const TableFactor)) {
            return ControlFlow::Continue(());
        }
        let function = name.0.last().and_then(|p| p.as_ident()).filter(|i| i.quote_style.is_none() && args.is_some());
        // Another server's data, which may be this database's again through a linked server that
        // loops back: any table.
        if function.is_some_and(|f| OUTSIDE.iter().any(|o| f.value.eq_ignore_ascii_case(o))) {
            (self.external, self.unknown) = (true, true);
            return ControlFlow::Continue(());
        }
        // Hints in `with (…)`, and without it in parentheses after the table, which the parser reads
        // as a call of the table, or after its alias, which it reads as the alias's column names.
        let mut hints = with_hints
            .iter()
            .filter_map(named)
            .chain(args.iter().flat_map(|a| &a.args).filter_map(|a| match a {
                FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => named(e),
                _ => None,
            }))
            .chain(alias.iter().flat_map(|a| &a.columns).map(|c| &c.name));
        let access = if hints.any(held) { Access::Readlock } else { Access::Read };
        // A WITH query's name is no table: a hint on it holds the locks of what it reads.
        if name.0.len() == 1 && args.is_none() && self.cte(&name.to_string()).is_some() {
            if access != Access::Read {
                for n in self.sources(&name.to_string()) {
                    if n.called {
                        self.call_in_place(n.name, access);
                    } else {
                        self.touch(n.name, access);
                    }
                }
            }
            return ControlFlow::Continue(());
        }
        // A full-text or semantic search reads the table its first argument names.
        if function.is_some_and(|f| SEARCHES.iter().any(|s| f.value.eq_ignore_ascii_case(s))) {
            if let Some(FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Identifier(t)))) = args.iter().flat_map(|a| &a.args).next() {
                self.touch(t.to_string(), Access::Read);
            } else if let Some(FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::CompoundIdentifier(parts)))) = args.iter().flat_map(|a| &a.args).next() {
                self.touch(ObjectName::from(parts.clone()).to_string(), Access::Read);
            }
            return ControlFlow::Continue(());
        }
        // A name with arguments is a table function's, or a table's whose hints the parser reads as
        // arguments: the catalog tells which.
        if args.is_some() {
            self.call_in_place(name.to_string(), access);
        } else if name.0.len() < 4 {
            self.touch(name.to_string(), access);
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, e: &Expr) -> ControlFlow<()> {
        if let Expr::Function(f) = e {
            if f.name.0.len() > 1 {
                self.call(f.name.to_string(), Access::Read);
            }
        }
        ControlFlow::Continue(())
    }

    /// A table named by four parts is a linked server's, which may loop back to this database.
    fn pre_visit_relation(&mut self, name: &ObjectName) -> ControlFlow<()> {
        if name.0.len() > 3 {
            (self.external, self.unknown) = (true, true);
        }
        ControlFlow::Continue(())
    }
}

/// A name written alone, as a hint is.
fn named(e: &Expr) -> Option<&Ident> {
    match e {
        Expr::Identifier(i) => Some(i),
        _ => None,
    }
}

/// Whether a hint holds its locks.
fn held(hint: &Ident) -> bool {
    hint.quote_style.is_none() && HELD.iter().any(|h| hint.value.eq_ignore_ascii_case(h))
}

/// Whether a name is one of the batch's own variables (`@n`), which end with it. Bracketed or
/// quoted, `[@n]` is a name like any other.
pub(crate) fn variable(name: &Ident) -> bool {
    name.quote_style.is_none() && name.value.starts_with('@')
}

/// Whether a name in a column's place is a column of that name. Written without brackets or quotes,
/// `user` is the function, `@n` a variable, and `identitycol` and `$identity` whichever column is the
/// identity, though a column may have any of those names.
pub(crate) fn names_column(name: &Ident) -> bool {
    !crate::batch::is_reserved(&name.value, name.quote_style) && !(name.quote_style.is_none() && name.value.starts_with(['@', '$']))
}

/// Whether a `set` assigns only the batch's own variables.
fn sets_variables(set: &Set) -> bool {
    let one = |name: &ObjectName| name.0.len() == 1 && name.0[0].as_ident().is_some_and(variable);
    match set {
        Set::SingleAssignment { variable: name, .. } => one(name),
        Set::MultipleAssignments { assignments } => assignments.iter().all(|a| one(&a.name)),
        Set::ParenthesizedAssignments { variables, .. } => variables.iter().all(one),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reads(sql: &str) -> bool {
        crate::batch::parse(sql).is_some_and(|s| only_reads(&s))
    }

    /// That the parser reads the batch, and the walk finds it does more than read.
    fn more(sql: &str) {
        let statements = crate::batch::parse(sql).unwrap_or_else(|| panic!("{sql}: the parser reads it"));
        assert!(!only_reads(&statements), "{sql}");
    }

    #[test]
    fn a_select_and_its_variables_only_read() {
        for sql in [
            "select id, name from users where id = @p_1",
            "with x as (select id from users) select id from x union all select id from users",
            "select id from users with (nolock) where id in (select id from orders with (readpast, rowlock))",
            "select id from users (nolock)",
            "select id from users u (nolock) join orders o (readpast) on o.user_id = u.id",
            "declare @m nvarchar(100) = N'x'; raiserror(@m, 10, 1); select 1 as a",
            "select top (1) id from users with (index(ix_users_name), forceseek) order by name",
            "declare @n int = (select count(*) from users); set @n = @n + 1; select @n as n",
            "declare @t table (id int); select @n = max(id) from users; print 'x'; select id from @t",
            "if exists (select 1 from users) select 1 as a else select 2 as a",
            "declare @c cursor; select 1 as a",
            "raiserror('x', 10, 1) with nowait; select 1 as a",
            "select id from otherdb.dbo.users",
            "select j.[value] from openjson(@p_1) j",
        ] {
            assert!(reads(sql), "{sql}");
        }
    }

    #[test]
    fn a_select_into_writes_in_any_arm() {
        for sql in [
            "select a into t2 from t",
            "select a into t2 from t union all select a from u",
            "select a into t2 from t union all select a from u union all select a from v",
            "select a into #t2 from t union select a from u except select a from v",
            "with x as (select 1 as a) select a into t2 from x union all select 2 union all select 3",
            "(select a into t2 from t) union all select a from u",
        ] {
            more(sql);
        }
    }

    #[test]
    fn a_hint_that_holds_its_locks_locks() {
        for hint in HELD {
            for sql in [
                format!("select id from users with ({hint}) where id = 1"),
                format!("select top 1 id from users with ({hint}, readpast, rowlock) order by id"),
                format!("select id from users u join orders o with ({hint}) on o.user_id = u.id"),
                format!("select id from users where id in (select user_id from orders with ({hint}))"),
                format!("with x as (select id from users with ({hint})) select id from x"),
                format!("if exists (select 1 from users with ({hint})) select 1 as a"),
                format!("declare @n int; set @n = (select count(*) from users with ({hint})); select @n as n"),
                format!("select id from users ({hint})"),
                format!("select top 1 id from jobs j ({hint}) where status = 'ready' order by id"),
                format!("select o.id from users u join orders as o ({hint}) on o.user_id = u.id"),
                format!("select id from users with ({})", hint.to_uppercase()),
            ] {
                more(&sql);
            }
        }
    }

    #[test]
    fn a_set_of_an_option_stays_on_the_connection() {
        for sql in [
            "set nocount on; select 1 as a",
            "set transaction isolation level serializable; select 1 as a",
            "set identity_insert users on; select 1 as a",
            "set context_info 0x01; select 1 as a",
            "set rowcount 1; select 1 as a",
            "set ansi_warnings off; select 1 as a",
            "set xact_abort on; select 1 as a",
            "set statistics io on; select 1 as a",
            "set language us_english; select 1 as a",
            "declare c cursor for select id from users; select 1 as a",
            "declare [@c] cursor for select id from users; select 1 as a",
        ] {
            more(sql);
        }
    }

    #[test]
    fn what_reaches_past_the_database() {
        for sql in [
            "select * from openquery(lnk, 'delete from t')",
            "select * from openrowset('MSOLEDBSQL', 'Server=other;Trusted_Connection=yes;', 'select 1 as a')",
            "select id from lnk.app.dbo.users",
            "raiserror('x', 10, 1) with log; select 1 as a",
            "raiserror(50001, 10, 1); select 1 as a",
        ] {
            more(sql);
        }
    }

    #[test]
    fn every_other_statement_does_more_than_read() {
        for sql in [
            "insert into users (id) values (1)",
            "with x as (select 1 as id) delete from users where id in (select id from x)",
            "if 1 = 1 delete from users; select 1 as a",
            "while 1 = 0 begin update users set name = 'a' end",
            "begin delete from users end",
            "begin tran; select 1 as a; commit",
            "begin try select 1 as a end try begin catch select 2 as a end catch",
            "exec dbo.p",
            "truncate table users",
            "create table #x (id int)",
            "use otherdb; select 1 as a",
            "waitfor delay '00:00:01'",
            "update users set name = 'a' output inserted.id into @log where id = 1",
            // The parser reads no sequence's next value, so the batch is one it does not follow.
            "select next value for dbo.s as id",
        ] {
            assert!(!reads(sql), "{sql}");
        }
        // SQL Server ends the comment at the carriage return, and runs the update.
        more("select id from accounts where id = @p_1 -- one account\rupdate accounts set balance = balance - @p_2 where id = @p_1");
    }
    fn reading(sql: &str) -> Reading {
        read(&crate::batch::parse(sql).unwrap_or_else(|| panic!("{sql}: the parser reads it")))
    }

    fn sorted(mut names: Vec<(String, Access)>) -> Vec<(String, Access)> {
        names.sort();
        names
    }

    #[test]
    fn names_what_a_batch_reads_locks_and_writes() {
        use Access::*;
        let cases: &[(&str, &[(&str, Access)])] = &[
            ("select u.id from users u join orders o with (updlock) on o.user_id = u.id where u.id in (select user_id from bans)", &[("bans", Read), ("orders", Readlock), ("users", Read)]),
            // A write through an alias, a WITH query or a WITH query over another writes the table under it.
            ("update a set name = 'x' from dbo.users a join orders o on o.user_id = a.id", &[("dbo.users", Write), ("orders", Read)]),
            ("delete o from orders o where o.id = 1", &[("orders", Write)]),
            ("with x as (select id from users where id = 1) delete from x", &[("users", Write)]),
            ("with x as (select id from users), y as (select id from x) delete from y", &[("users", Write)]),
            ("merge into dbo.t as tgt using s on tgt.id = s.id when matched then delete;", &[("dbo.t", Write), ("s", Read)]),
            ("delete from t output deleted.id into audit where id = 1", &[("audit", Write), ("t", Write)]),
            // A table variable is the batch's own, and no table.
            ("declare @t table (id int); insert into @t select id from users; select id from @t", &[("users", Read)]),
            // Under an isolation level that holds its read locks, every read locks.
            ("set transaction isolation level serializable; select id from users", &[("users", Readlock)]),
            ("select 1 as a", &[]),
            // A WITH query's name and an alias are the statement's own: another statement's table may share them.
            ("with totals as (select 1 as n) select n from totals; delete from totals where n = 1", &[("totals", Write)]),
            // A write through an alias of a WITH query writes what the WITH query reads.
            ("with d as (select id, row_number() over (partition by email order by id) as rn from users) delete x from d x where x.rn > 1", &[("users", Write)]),
            // A full-text search reads the table it names.
            ("select k.[key] from containstable(dbo.docs, body, @p_1) k", &[("dbo.docs", Read)]),
            // An alias spelled as its table's name is the table.
            ("update jobs set attempts = attempts + 1 from jobs as jobs", &[("jobs", Write)]),
            ("delete jobs from jobs as jobs where id = 1", &[("jobs", Write)]),
            // A write through a WITH query writes the tables in its FROM, not the methods it calls.
            ("with c as (select id from dbo.docs where doc.exist('/a') = 1) delete from c", &[("dbo.docs", Write)]),
            ("delete d from (select id from dbo.docs where doc.exist('/a') = 1) d", &[("dbo.docs", Write)]),
            // An alias in brackets is the same alias.
            ("update [j] set n = n + 1 from dbo.jobs as [j]", &[("dbo.jobs", Write)]),
            ("delete [j] from dbo.jobs as [j]", &[("dbo.jobs", Write)]),
            ("update j set n = n + 1 from dbo.jobs as [j]", &[("dbo.jobs", Write)]),
            // A hint on a WITH query holds the locks of what it reads, through another in turn.
            ("with q as (select id from dbo.jobs) select id from q with (updlock)", &[("dbo.jobs", Readlock)]),
            ("with q as (select id from dbo.jobs) select id from q", &[("dbo.jobs", Read)]),
            ("with p as (select id from dbo.jobs), q as (select id from p) select id from q with (xlock)", &[("dbo.jobs", Readlock)]),
            // A WITH query sees those before it alone: a later one's name in it is the table's, in a
            // write, a read and a hint.
            ("with a as (select id from users), users as (select id from dbo.bill) update a set id = 1", &[("dbo.bill", Read), ("users", Write)]),
            ("with a as (select id from users), users as (select id from dbo.bill) select id from a union all select id from users", &[("dbo.bill", Read), ("users", Read)]),
            ("with a as (select id from users), users as (select id from dbo.bill) select id from a with (updlock)", &[("dbo.bill", Read), ("users", Readlock)]),
            ("with a as (select id from users), users as (select id from a) delete from users", &[("users", Write)]),
            ("with users as (select id from dbo.bill), a as (select id from users) delete from a", &[("dbo.bill", Write)]),
            ("with a as (select id from users), users as (select id from dbo.bill) delete from dbo.users", &[("dbo.bill", Read), ("dbo.users", Write), ("users", Read)]),
            // A WITH query named like the table it reads stands for that table. By another case of its
            // name, only a case-sensitive database takes it.
            ("with users as (select id from dbo.users) update users set id = 1", &[("dbo.users", Write)]),
            ("with Users as (select id from users) delete from Users", &[("users", Write)]),
            // A recursive one's own name is itself, in its body and after it.
            ("with r as (select id, boss from staff union all select s.id, s.boss from staff s join r on s.boss = r.id) select id from r", &[("staff", Read)]),
            ("with r as (select id, boss from staff union all select s.id, s.boss from staff s join r on s.boss = r.id) delete from pay where id in (select id from r)", &[("pay", Write), ("staff", Read)]),
            ("with r as ((select id, boss from staff union all select s.id, s.boss from staff s join r on s.boss = r.id)) select id from r", &[("staff", Read)]),
            // A target is what the FROM calls by its name, a table of another schema before a WITH query
            // or the default schema's.
            ("update users set id = 1 from app.users", &[("app.users", Write)]),
            ("delete users from app.users join bans b on b.id = app.users.id", &[("app.users", Write), ("bans", Read)]),
            ("update users set id = 1 from app.users u", &[("app.users", Read), ("users", Write)]),
            ("update [users] set id = 1 from app.users", &[("app.users", Write)]),
            ("with users as (select id from dbo.bill) delete users from app.users", &[("app.users", Write), ("dbo.bill", Read)]),
            ("with users as (select id from dbo.bill) update users set id = 1 from users", &[("dbo.bill", Write)]),
            // An alias inside a parenthesized join is the statement's own too.
            ("delete users from (dbo.old_users as users join bans b on b.id = users.id) where b.id = 1", &[("bans", Read), ("dbo.old_users", Write)]),
            ("update x set id = 1 from (a join (dbo.b as x join c on c.id = x.id) on a.id = x.id)", &[("a", Read), ("c", Read), ("dbo.b", Write)]),
            ("with x as (select 1 as id) merge into users using x on users.id = x.id when matched then delete;", &[("users", Write)]),
            ("with x as (select 1 as a) insert into users (id) select a from x", &[("users", Write)]),
            ("with c as (select id from a) select x from c join dbo.b on b.id = c.id left join (select id from d) e on e.id = b.id", &[("a", Read), ("d", Read), ("dbo.b", Read)]),
            ("insert into t (a) output inserted.id select a from s", &[("s", Read), ("t", Write)]),
            ("delete from dbo.jobs output deleted.id into dbo.audit_log (job_id) where id = 1", &[("dbo.audit_log", Write), ("dbo.jobs", Write)]),
            ("delete from dbo.jobs output deleted.id into @log (id) where id = 1", &[("dbo.jobs", Write)]),
            ("delete from dbo.jobs output deleted.id into @log where id = 1", &[("dbo.jobs", Write)]),
        ];
        for (sql, expected) in cases {
            let r = reading(sql);
            assert_eq!(sorted(r.named.clone()), expected.iter().map(|(n, a)| (n.to_string(), *a)).collect::<Vec<_>>(), "{sql}");
        }
        // A target its FROM calls by another case of its name may be a table of that name.
        for (sql, written, maybe) in [
            ("update users set id = 1 from app.Users", "app.Users", vec!["users"]),
            ("update U set id = 1 from users u", "users", vec!["U"]),
            ("delete users from (dbo.bill as Users join bans b on b.id = Users.id)", "dbo.bill", vec!["users"]),
            ("with c as (select id from dbo.bill) update c set id = 1 from users C", "users", vec!["dbo.bill"]),
            ("update [u] set id = 1 from users u", "users", vec![]),
            ("update users set id = 1 from app.users", "app.users", vec![]),
        ] {
            let r = reading(sql);
            assert!(r.named.contains(&(written.to_string(), Write)), "{sql}: {:?}", r.named);
            assert_eq!(r.maybe, maybe, "{sql}");
        }
        // It may write then, though what its FROM calls so is a variable of the batch's.
        assert!(reads("declare @t table (id int); update u set id = 1 from (@t as u join bans b on b.id = u.id)"));
        more("declare @t table (id int); update users set id = 1 from (@t as Users join bans b on b.id = Users.id)");
        let r = reading("declare @t table (id int); insert into @t select id from users; select id from @t");
        assert!(r.only_reads());
        // A WITH query that reads a table with its hints as arguments, or a table function, writes them.
        assert_eq!(reading("with next_job as (select top (1) id from jobs (readpast) order by id) delete from next_job output deleted.id").called, [("jobs".to_string(), Access::Write)]);
        assert_eq!(reading("with x as (select id from dbo.tvf(@p_1)) delete from x").called, [("dbo.tvf".to_string(), Access::Write)]);
        assert_eq!(reading("with c as (select id from dbo.docs where doc.exist('/a') = 1) delete from c").called, [("doc.exist".to_string(), Access::Read)]);
        // A table called with its hints keeps its place though a method shares its name.
        assert_eq!(reading("with c as (select id from doc.value (rowlock) where doc.value('(/a)[1]', 'int') = 1) select id from c with (updlock)").called, [("doc.value".to_string(), Access::Readlock)]);
        assert!(reading("update users set name = 'x'").cascades && reading("delete from users").cascades && !reading("insert into users (id) values (1)").cascades);
    }

    /// Each WITH query reads the two before it, one of them by two spellings: a list of what each reads
    /// that kept an entry a path would hold more than 2^40 of them at the last.
    #[test]
    fn a_table_many_with_queries_share_is_named_once() {
        let mut layers = String::from("with l0 as (select id from dbo.jobs), l1 as (select id from l0)");
        for i in 2..=40 {
            layers += &format!(", l{i} as (select a.id from l{} a join [l{0}] b on b.id = a.id join l{} c on c.id = a.id)", i - 1, i - 2);
        }
        assert_eq!(reading(&format!("{layers} delete from l40")).named, [("dbo.jobs".to_string(), Access::Write)]);
        assert_eq!(reading(&format!("{layers} select id from l40 with (updlock)")).named, [("dbo.jobs".to_string(), Access::Readlock)]);
    }

    #[test]
    fn names_the_tables_a_batch_makes_and_its_temporary_tables() {
        let r = reading("select a into t2 from t");
        assert_eq!((r.made.clone(), sorted(r.named.clone()), r.ddl, r.session), (vec!["t2".to_string()], vec![("t".to_string(), Access::Read)], true, false));
        let r = reading("select a into t2 from t union all select a from u union all select a from v");
        assert_eq!((r.made.clone(), sorted(r.named.clone())), (vec!["t2".to_string()], ["t", "u", "v"].map(|t| (t.to_string(), Access::Read)).to_vec()));
        let r = reading("select a into #t2 from t; select a from #t2 (nolock)");
        assert_eq!((sorted(r.temporary.clone()), r.made.is_empty(), r.ddl, r.session), (vec![("#t2".to_string(), Access::Write)], true, false, true));
    }

    #[test]
    fn names_the_functions_a_batch_calls() {
        let r = reading("select dbo.f(c.id) as a, c.doc.value('x', 'int') as b from users c cross apply dbo.tvf(c.id) t cross apply string_split(c.tags, ',') s");
        let called: Vec<String> = r.called.iter().map(|(n, _)| n.clone()).collect();
        assert!(["dbo.f", "c.doc.value", "dbo.tvf", "string_split"].iter().all(|f| called.contains(&f.to_string())), "{called:?}");
        assert_eq!(r.named, [("users".to_string(), Access::Read)]);
        // Hints as arguments make a table's name read as a call, with what the hints do.
        assert_eq!(reading("select id from users (nolock)").called, [("users".to_string(), Access::Read)]);
        assert_eq!(reading("select id from users (updlock)").called, [("users".to_string(), Access::Readlock)]);
    }

    #[test]
    fn says_what_a_batch_does_beyond_rows() {
        let flags = |r: &Reading| (r.ddl, r.transaction, r.session, r.external, r.unread);
        // Another server's data may be this database's again: any table.
        assert_eq!(flags(&reading("select * from openquery(lnk, 'select 1 as a')")), (false, false, false, true, false));
        assert_eq!(flags(&reading("select id from lnk.app.dbo.users")), (false, false, false, true, false));
        assert!(reading("select * from openquery(lnk, 'select 1 as a')").unknown && reading("select id from lnk.app.dbo.users").unknown);
        assert!(reading("select id from lnk.app.dbo.users").named.is_empty());
        assert!(reading("use otherdb; select id from users").unknown);
        assert_eq!(flags(&reading("begin tran; select 1 as a; commit")), (false, true, false, false, false));
        assert_eq!(flags(&reading("use otherdb; select 1 as a")), (false, false, true, true, false));
        // A write to a table no name says may set off its triggers.
        for sql in [
            "use otherdb; update dbo.jobs set n = 1",
            "update lnk.app.dbo.jobs set n = 1",
            "insert into openquery(lnk, 'select n from t') values (1)",
            "update openquery(lnk, 'select n from t') set n = 1",
            "with q as (select n from lnk.app.dbo.jobs) update q set n = 1",
            "update d set n = 1 from (select n from lnk.app.dbo.jobs) d",
        ] {
            assert_eq!(flags(&reading(sql)), (true, true, true, true, false), "{sql}");
        }
        assert_eq!(flags(&reading("exec dbo.p")), (true, true, true, true, true));
        assert_eq!(flags(&reading("raiserror('x', 10, 1) with log")), (false, false, false, true, false));
    }
}
