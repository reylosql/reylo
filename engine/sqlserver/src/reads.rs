//! Whether a batch only reads: one walk over every node of every statement, so that no rule turns on
//! where in the tree a construct stands (an arm of a UNION, a WITH query, a subquery, a branch of an
//! `if`). A statement does more than read where it:
//!
//! - writes rows: an INSERT, an UPDATE, a DELETE or a MERGE, WITH-led or not, or a `select … into`;
//! - locks the rows it reads until its transaction ends: a table hint that holds its locks, in
//!   `with (…)` or in the parentheses T-SQL still reads hints in after a table's name;
//! - leaves state on the connection: a `set` of anything but the batch's own variables, or a cursor
//!   declared by a name, which is global unless the database says otherwise;
//! - reaches past the database: a linked server's table (a name of four parts), `openquery`,
//!   `openrowset` and `opendatasource`, or `raiserror … with log`, which writes the server's log;
//! - or is a statement the engine does not follow: a procedure, a transaction's statements, DDL.
//!
//! What a read sets off writes no row: SQL Server lets no user-defined function or view change the
//! database's data, and runs no trigger on a read. What one may still do past reading is out of the
//! statement's tree, and so of this walk: a function that calls an extended stored procedure or a
//! CLR function with external access, a view that holds locks or reads a linked server, a synonym
//! that names one. Seeing those takes the catalog (what each synonym names, each module's
//! dependencies and definition), which the walk does not read.

use std::ops::ControlFlow;

use sqlparser::ast::{DeclareType, Expr, FunctionArg, FunctionArgExpr, Ident, ObjectName, RaisErrorOption, Select, Set, Statement, TableFactor, Value, Visit, Visitor};

/// Whether every statement of the batch only reads.
pub fn only_reads(statements: &[Statement]) -> bool {
    statements.iter().all(|s| s.visit(&mut Reads).is_continue())
}

/// The table hints that hold the locks they take until the transaction ends. The others choose a
/// lock's grain (`rowlock`), skip locked rows (`readpast`) or take no lock (`nolock`).
const HELD: &[&str] = &["holdlock", "serializable", "repeatableread", "updlock", "xlock", "tablockx"];

/// The table functions that read another server's data or a file.
const OUTSIDE: &[&str] = &["openquery", "openrowset", "opendatasource"];

/// Stops at the first node that does more than read.
struct Reads;

impl Visitor for Reads {
    type Break = ();

    fn pre_visit_statement(&mut self, statement: &Statement) -> ControlFlow<()> {
        let reads = match statement {
            _ if crate::sqlserver::write(statement).is_some() => false,
            Statement::Query(_) | Statement::If(_) | Statement::While(_) | Statement::Print(_) | Statement::Return(_) | Statement::Throw(_) => true,
            // `begin … end` is a block, `begin tran` starts a transaction.
            Statement::StartTransaction { transaction: None, modifier: None, .. } => true,
            Statement::Declare { stmts } => stmts.iter().all(|d| d.declare_type != Some(DeclareType::Cursor) || d.names.iter().all(variable)),
            Statement::Set(set) => sets_variables(set),
            // A message raised by its number may have been added to be logged (`sp_addmessage`).
            Statement::RaisError { message, options, .. } => !options.contains(&RaisErrorOption::Log) && !matches!(message.as_ref(), Expr::Value(v) if matches!(v.value, Value::Number(..))),
            _ => false,
        };
        if reads {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    }

    fn pre_visit_select(&mut self, select: &Select) -> ControlFlow<()> {
        if select.into.is_some() {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, factor: &TableFactor) -> ControlFlow<()> {
        let TableFactor::Table { name, alias, args, with_hints, .. } = factor else { return ControlFlow::Continue(()) };
        let function = name.0.last().and_then(|p| p.as_ident()).filter(|i| i.quote_style.is_none() && args.is_some());
        let outside = function.is_some_and(|f| OUTSIDE.iter().any(|o| f.value.eq_ignore_ascii_case(o)));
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
        if outside || hints.any(held) {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }

    /// A table named by four parts is a linked server's.
    fn pre_visit_relation(&mut self, name: &ObjectName) -> ControlFlow<()> {
        if name.0.len() > 3 {
            return ControlFlow::Break(());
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
}
