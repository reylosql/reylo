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
//! What the names are, and what reading or writing each sets off (a view's tables, a synonym's
//! object, a trigger, a foreign key's action), the catalog says ([`crate::capabilities`]).

use std::ops::ControlFlow;

use reylo_engine_core::types::Access;
use sqlparser::ast::{DeclareType, Expr, FromTable, FunctionArg, FunctionArgExpr, Ident, ObjectName, Query, RaisErrorOption, Select, Set, Statement, TableFactor, TableObject, TransactionIsolationLevel, TransactionMode, Value, Visit, Visitor};

/// The table hints that hold the locks they take until the transaction ends. The others choose a
/// lock's grain (`rowlock`), skip locked rows (`readpast`) or take no lock (`nolock`).
pub(crate) const HELD: &[&str] = &["holdlock", "serializable", "repeatableread", "updlock", "xlock", "tablockx"];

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
    /// Whether it deletes or updates rows, which a foreign key's action carries to the rows that
    /// refer to them.
    pub cascades: bool,
}

impl Reading {
    /// Whether, as far as its tree says, it only reads.
    pub fn only_reads(&self) -> bool {
        self.named.iter().chain(&self.temporary).chain(&self.called).all(|(_, a)| *a == Access::Read) && self.made.is_empty() && !(self.ddl || self.transaction || self.session || self.external || self.unread)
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
    /// Each name a write writes, as it writes it: a table, an alias of one or a WITH query.
    targets: Vec<String>,
    made: Vec<String>,
    /// Each alias, with the name of what it stands for.
    aliases: Vec<(String, String)>,
    /// Each WITH query's name, with the names in a table's place inside it.
    ctes: Vec<(String, Vec<String>)>,
    ddl: bool,
    transaction: bool,
    session: bool,
    external: bool,
    unread: bool,
    cascades: bool,
    /// Whether an isolation level that holds its read locks is set: every read locks then.
    holds_reads: bool,
}

impl Walk {
    fn touch(&mut self, name: String, access: Access) {
        match self.named.iter_mut().find(|(n, _)| *n == name) {
            Some((_, a)) => *a = (*a).max(access),
            None => self.named.push((name, access)),
        }
    }

    /// A statement whose effect the engine does not read.
    fn unread(&mut self) {
        self.unread = true;
        (self.ddl, self.transaction, self.session, self.external) = (true, true, true, true);
    }

    fn into_reading(mut self) -> Reading {
        // A name in a table's place that is an alias stands for the table (`update a … from t a`).
        let aliased = |name: &str, aliases: &[(String, String)]| -> Vec<String> { aliases.iter().filter(|(a, n)| crate::sqlserver::names_cte(std::slice::from_ref(a), name) && !crate::sqlserver::names_cte(std::slice::from_ref(a), n)).map(|(_, n)| n.clone()).collect() };
        for (name, access) in std::mem::take(&mut self.named) {
            match aliased(&name, &self.aliases).as_slice() {
                [] => self.touch(name, access),
                tables => {
                    for table in tables.to_vec() {
                        self.touch(table, access);
                    }
                }
            }
        }
        // A write through a WITH query writes the tables it reads, and through an alias the table
        // the alias stands for.
        let mut written = Vec::new();
        let mut pending = std::mem::take(&mut self.targets);
        let mut seen: Vec<String> = Vec::new();
        while let Some(target) = pending.pop() {
            if seen.contains(&target) {
                continue;
            }
            seen.push(target.clone());
            let ctes: Vec<String> = self.ctes.iter().map(|(n, _)| n.clone()).collect();
            if crate::sqlserver::names_cte(&ctes, &target) {
                pending.extend(self.ctes.iter().filter(|(n, _)| crate::sqlserver::names_cte(std::slice::from_ref(n), &target)).flat_map(|(_, inner)| inner.iter().cloned()));
                continue;
            }
            let tables = aliased(&target, &self.aliases);
            if tables.is_empty() {
                written.push(target);
            } else {
                written.extend(tables);
            }
        }
        for name in written {
            self.touch(name, Access::Write);
        }
        let ctes: Vec<String> = self.ctes.iter().map(|(n, _)| n.clone()).collect();
        let held = self.holds_reads;
        let temporary = |name: &str| name.rsplit('.').next().unwrap_or(name).trim_start_matches('[').starts_with('#');
        // A temporary table with its hints as arguments (`#t (nolock)`) is the table.
        let (called_temporary, called): (Vec<_>, Vec<_>) = std::mem::take(&mut self.called).into_iter().partition(|(name, _)| temporary(name));
        for (name, access) in called_temporary {
            self.touch(name, access);
        }
        let mut reading = Reading { called, made: self.made, ddl: self.ddl, transaction: self.transaction, session: self.session, external: self.external, unread: self.unread, cascades: self.cascades, ..Reading::default() };
        for (name, access) in self.named {
            let access = if held { access.max(Access::Readlock) } else { access };
            if name.starts_with('@') || crate::sqlserver::names_cte(&ctes, &name) {
                continue;
            }
            if temporary(&name) {
                reading.temporary.push((name, access));
            } else if !reading.made.contains(&name) {
                reading.named.push((name, access));
            }
        }
        reading
    }
}

/// The names in a table's place inside a query, WITH queries' names included.
fn names_in(q: &Query) -> Vec<String> {
    let mut walk = Walk::default();
    let _ = q.visit(&mut walk);
    walk.named.into_iter().map(|(n, _)| n).collect()
}

impl Visitor for Walk {
    type Break = ();

    fn pre_visit_query(&mut self, q: &Query) -> ControlFlow<()> {
        for cte in q.with.iter().flat_map(|w| &w.cte_tables) {
            self.ctes.push((cte.alias.name.value.clone(), names_in(&cte.query)));
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_statement(&mut self, statement: &Statement) -> ControlFlow<()> {
        let into = |w: &Statement, walk: &mut Walk| {
            if let Some(sqlparser::ast::OutputClause::Output { into_table: Some(into), .. }) = crate::sqlserver::output(w) {
                walk.targets.extend(into.targets.iter().filter_map(crate::sqlserver::filled));
            }
        };
        match statement {
            Statement::Insert(i) => {
                if let TableObject::TableName(name) = &i.table {
                    self.targets.push(name.to_string());
                }
                into(statement, self);
            }
            Statement::Update(u) => {
                if let TableFactor::Table { name, .. } = &u.table.relation {
                    self.targets.push(name.to_string());
                }
                self.cascades = true;
                into(statement, self);
            }
            Statement::Delete(d) => {
                let from = match &d.from {
                    FromTable::WithFromKeyword(f) | FromTable::WithoutKeyword(f) => f,
                };
                match d.tables.as_slice() {
                    [] => self.targets.extend(from.iter().take(1).filter_map(|t| match &t.relation {
                        TableFactor::Table { name, .. } => Some(name.to_string()),
                        _ => None,
                    })),
                    tables => self.targets.extend(tables.iter().map(ObjectName::to_string)),
                }
                self.cascades = true;
                into(statement, self);
            }
            Statement::Merge(m) => {
                if let TableFactor::Table { name, .. } = &m.table {
                    self.targets.push(name.to_string());
                }
                self.cascades = true;
                into(statement, self);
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
            Statement::Use(_) => self.session = true,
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
            self.targets.push(name);
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, factor: &TableFactor) -> ControlFlow<()> {
        let TableFactor::Table { name, alias, args, with_hints, .. } = factor else { return ControlFlow::Continue(()) };
        let function = name.0.last().and_then(|p| p.as_ident()).filter(|i| i.quote_style.is_none() && args.is_some());
        if function.is_some_and(|f| OUTSIDE.iter().any(|o| f.value.eq_ignore_ascii_case(o))) {
            self.external = true;
            return ControlFlow::Continue(());
        }
        if let Some(alias) = alias {
            self.aliases.push((alias.name.value.clone(), name.to_string()));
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
        // A name with arguments is a table function's, or a table's whose hints the parser reads as
        // arguments: the catalog tells which.
        if args.is_some() {
            self.called.push((name.to_string(), access));
        } else if name.0.len() < 4 {
            self.touch(name.to_string(), access);
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, e: &Expr) -> ControlFlow<()> {
        if let Expr::Function(f) = e {
            if f.name.0.len() > 1 {
                self.called.push((f.name.to_string(), Access::Read));
            }
        }
        ControlFlow::Continue(())
    }

    /// A table named by four parts is a linked server's.
    fn pre_visit_relation(&mut self, name: &ObjectName) -> ControlFlow<()> {
        if name.0.len() > 3 {
            self.external = true;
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
        ];
        for (sql, expected) in cases {
            let r = reading(sql);
            assert_eq!(sorted(r.named.clone()), expected.iter().map(|(n, a)| (n.to_string(), *a)).collect::<Vec<_>>(), "{sql}");
        }
        let r = reading("declare @t table (id int); insert into @t select id from users; select id from @t");
        assert!(r.only_reads());
        assert!(reading("update users set name = 'x'").cascades && reading("delete from users").cascades && !reading("insert into users (id) values (1)").cascades);
    }

    #[test]
    fn names_the_tables_a_batch_makes_and_its_temporary_tables() {
        let r = reading("select a into t2 from t");
        assert_eq!((r.made.clone(), sorted(r.named.clone()), r.ddl, r.session), (vec!["t2".to_string()], vec![("t".to_string(), Access::Read)], true, false));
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
        assert_eq!(flags(&reading("select * from openquery(lnk, 'select 1 as a')")), (false, false, false, true, false));
        assert_eq!(flags(&reading("select id from lnk.app.dbo.users")), (false, false, false, true, false));
        assert!(reading("select id from lnk.app.dbo.users").named.is_empty());
        assert_eq!(flags(&reading("begin tran; select 1 as a; commit")), (false, true, false, false, false));
        assert_eq!(flags(&reading("use otherdb; select 1 as a")), (false, false, true, false, false));
        assert_eq!(flags(&reading("exec dbo.p")), (true, true, true, true, true));
        assert_eq!(flags(&reading("raiserror('x', 10, 1) with log")), (false, false, false, true, false));
    }
}
