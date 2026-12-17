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
//!
//! A name of one part binds as SQL Server binds it, compared under the catalog's collation
//! ([`crate::identifiers`]): a write's target to an alias of the statement's own first, then to a
//! WITH query in scope, then to the catalog's object. A WITH query sees the ones before it, and a
//! name of a later one is the catalog's. Its own name in it is itself only in a set operation, as a
//! recursive one is: anywhere else SQL Server refuses it (error 252), so the walk never compares it.
//! The table an `output … into` or a `select … into` fills is always the catalog's. The walk records
//! what each table factor binds to ([`Binding`]), which every other rule reads rather than deciding
//! again; a name it cannot bind, where the server did not compare it, leaves the tables unknown.

use std::ops::ControlFlow;

use crate::host::{Host, Lazy};
use crate::identifiers::{Identifiers, Same};
use reylo_engine_core::fresh::Tables;
use reylo_engine_core::types::Access;
use sqlparser::ast::{DeclareType, Expr, FromTable, FunctionArg, FunctionArgExpr, Ident, ObjectName, Query, RaisErrorOption, Select, Set, SetExpr, Statement, TableFactor, TableObject, TableWithJoins, TransactionIsolationLevel, TransactionMode, Value, Visit, Visitor};

/// The table hints that hold the locks they take until the transaction ends. The others choose a
/// lock's grain (`rowlock`), skip locked rows (`readpast`) or take no lock (`nolock`).
pub(crate) const HELD: &[&str] = &["holdlock", "serializable", "repeatableread", "updlock", "xlock", "tablockx"];

/// The table functions that read another server's data or a file.
pub(crate) const OUTSIDE: &[&str] = &["openquery", "openrowset", "opendatasource"];

/// What a batch does, as its tree says, for the tree it read: its bindings are that tree's factors.
#[derive(Debug, Default)]
pub struct Reading<'a> {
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
    /// Whether it may touch tables no name of its says: another server's, which a linked server may
    /// loop back to this database, another database's after a `use`, or one behind a name the walk
    /// could not bind.
    pub unknown: bool,
    /// Whether it deletes or updates rows, which a foreign key's action carries to the rows that
    /// refer to them.
    pub cascades: bool,
    /// Whether it writes rows of any table but its own variables', named or not: one a WITH query
    /// or a derived table reads from another server, which no name of its says, too.
    pub writes: bool,
    /// What each table factor that names something binds to.
    bindings: Vec<(*const TableFactor, Binding)>,
    tree: std::marker::PhantomData<&'a [Statement]>,
}

/// What a table factor's name binds to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Binding {
    /// An object of the catalog's, which the name names: a table, a view, a synonym, a function.
    Object,
    /// A WITH query, an alias or a table variable of the batch's own, which is no object.
    Statement,
    /// One or the other, as a comparison the server did not answer would tell.
    Unknown,
}

impl Reading<'_> {
    /// Whether, as far as its tree says, it only reads.
    pub fn only_reads(&self) -> bool {
        !self.writes && self.named.iter().chain(&self.temporary).chain(&self.called).all(|(_, a)| *a == Access::Read) && !(self.ddl || self.transaction || self.session || self.external || self.unread || self.unknown)
    }

    /// What the table factor `factor`, of the statements this reading walked, binds to; unknown for
    /// one the walk did not bind.
    pub fn binding(&self, factor: &TableFactor) -> Binding {
        self.bindings.iter().find(|(f, _)| std::ptr::eq(*f, factor)).map_or(Binding::Unknown, |(_, b)| *b)
    }

    /// The tables it reads and writes, each as it writes it, for the passes after the analysis
    /// ([`reylo_engine_core::fresh`]); none where it may touch a table no name of its says.
    pub fn tables(&self) -> Option<Tables> {
        if self.unknown {
            return None;
        }
        let mut t = Tables::default();
        for (name, access) in self.named.iter().chain(&self.temporary) {
            let list = if *access == Access::Write { &mut t.write } else { &mut t.read };
            list.push(name.clone());
        }
        t.write.extend(self.made.iter().cloned());
        t.read.sort();
        t.write.sort();
        t.write.dedup();
        Some(t)
    }
}

/// What the batch does, its names compared as the catalog compares them: read once by spelling,
/// and read again once the server has ranked the spellings that reading could not tell apart.
pub fn of<'a>(statements: &'a [Statement], host: &Host) -> Lazy<Reading<'a>> {
    let spelled = Identifiers::default();
    let reading = read(statements, &spelled);
    let asked = spelled.asked();
    if asked.is_empty() {
        return Some(reading);
    }
    Some(read(statements, &Identifiers::ranked_by(&asked, host)?))
}

/// What the batch does where its collation compares names equal when `key` gives them one key:
/// [`of`], the server's ranking answered so.
#[cfg(test)]
pub(crate) fn read_as<'a>(statements: &'a [Statement], key: &dyn Fn(&str) -> String) -> Reading<'a> {
    use crate::api::{Answer, Answers, Need};
    let mut answers = Answers::new();
    for _ in 0..2 {
        let host = Host::new(&answers);
        if let Some(reading) = of(statements, &host) {
            return reading;
        }
        for need in host.needs() {
            if let Need::Query { id, params, .. } = need {
                answers.insert(id, Answer::Rows { rows: crate::identifiers::ranks_by(&params, key).into() });
            }
        }
    }
    panic!("the reading took more than one ranking");
}

/// What the batch does, with its names compared as `identifiers` compares them.
fn read<'a>(statements: &'a [Statement], identifiers: &Identifiers) -> Reading<'a> {
    let mut walk = Walk::new(identifiers);
    for statement in statements {
        let _ = statement.visit(&mut walk);
    }
    walk.into_reading()
}

struct Walk<'a> {
    identifiers: &'a Identifiers,
    /// Each name in a table's place, with the most done to it.
    named: Vec<(String, Access)>,
    called: Vec<(String, Access)>,
    /// The names it calls in a table's place, where a function's expression calls are not.
    placed: Vec<String>,
    made: Vec<String>,
    /// A frame for each query being walked, innermost last, with the WITH queries it holds.
    scopes: Vec<Frame>,
    /// The table factors a write's target stands in, where it names an alias or a WITH query: no
    /// table of their own.
    stand_ins: Vec<*const TableFactor>,
    bindings: Vec<(*const TableFactor, Binding)>,
    /// Each name of one part it touched, as written, with its part inside its quotes.
    ones: Vec<(String, String)>,
    ddl: bool,
    transaction: bool,
    session: bool,
    external: bool,
    unread: bool,
    /// Whether it may touch tables no name of its says: another server's, another database's, or
    /// one behind a name it could not bind.
    unknown: bool,
    cascades: bool,
    writes: bool,
    /// Whether an isolation level that holds its read locks is set: every read locks then.
    holds_reads: bool,
}

/// A query's WITH queries, and which of its parent's it is the body of.
struct Frame {
    ctes: Vec<Cte>,
    inside: Option<usize>,
}

/// A WITH query: its name inside its quotes, its body, whether it may refer to itself (a set
/// operation, which a recursive one is), and the names in a table's place in its body.
struct Cte {
    name: String,
    query: *const Query,
    recursive: bool,
    inner: Vec<Named>,
}

/// A name in a table's place, as the statement writes it, with its one part inside its quotes where
/// it has one: called with arguments or not.
#[derive(Clone, Debug)]
struct Named {
    name: String,
    one: Option<String>,
    called: bool,
}

/// What a name of one part binds to.
enum Bound {
    /// The WITH query `.1` of the frame `.0`.
    Cte(usize, usize),
    Object,
    Unknown,
}

/// What a write's target writes.
enum Target {
    /// The object it names.
    Object,
    /// What the alias or the WITH query it names stands for, through others in turn: each name the
    /// rows are written through, and whether every one is known.
    Through(Vec<Named>, bool),
    Unknown,
}

/// A name's one part inside its quotes, where it has one. A batch's variable (`@t`) is one too: a
/// WITH query of its name, `[@t]`, is what it names.
fn one_part(name: &ObjectName) -> Option<&str> {
    match name.0.as_slice() {
        [part] => part.as_ident().map(|i| i.value.as_str()),
        _ => None,
    }
}

/// What a name that binds to no WITH query or alias binds to: the batch's own table variable where
/// it is one, else the catalog's object.
fn own_or_object(name: &ObjectName) -> Binding {
    match name.0.as_slice() {
        [part] if part.as_ident().is_some_and(variable) => Binding::Statement,
        _ => Binding::Object,
    }
}

impl<'a> Walk<'a> {
    fn new(identifiers: &'a Identifiers) -> Walk<'a> {
        Walk {
            identifiers,
            named: Vec::new(),
            called: Vec::new(),
            placed: Vec::new(),
            made: Vec::new(),
            scopes: Vec::new(),
            stand_ins: Vec::new(),
            bindings: Vec::new(),
            ones: Vec::new(),
            ddl: false,
            transaction: false,
            session: false,
            external: false,
            unread: false,
            unknown: false,
            cascades: false,
            writes: false,
            holds_reads: false,
        }
    }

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

    /// What `factor` binds to, where the walk has not bound it already, as a write's target.
    fn bind(&mut self, factor: &TableFactor, binding: Binding) {
        if !self.bindings.iter().any(|(f, _)| std::ptr::eq(*f, factor)) {
            self.bindings.push((factor as *const TableFactor, binding));
        }
    }

    /// A statement whose effect the engine does not read.
    fn unread(&mut self) {
        self.unread = true;
        (self.ddl, self.transaction, self.session, self.external) = (true, true, true, true);
    }

    /// The WITH queries of frame `k` a name in it sees, where it stands in the body of the one
    /// `inside` names: those before it, and itself where it may be recursive, a set operation (the
    /// server refuses one that names itself anywhere else). Anywhere else in the query, all of them.
    fn visible(&self, k: usize, inside: Option<usize>) -> Vec<usize> {
        let ctes = &self.scopes[k].ctes;
        (0..ctes.len()).filter(|&j| inside.is_none_or(|i| j < i || (j == i && ctes[i].recursive))).collect()
    }

    /// What a name of one part binds to, seen from frame `from`, which sees the WITH queries
    /// `inside` allows ([`Walk::visible`]), and the frames around it as the walk stands in them:
    /// the first WITH query of its name, innermost first, as the catalog compares names, else an
    /// object. A spelling alike binds at once; every other pair is asked, never short of an
    /// unanswered one, so that what the server is asked holds every pair the binding turns on.
    fn lookup(&self, name: &str, from: usize, inside: Option<usize>) -> Bound {
        let mut unknown = false;
        for k in (0..=from).rev() {
            let visible = self.visible(k, if k == from { inside } else { self.scopes[k + 1].inside });
            let ctes = &self.scopes[k].ctes;
            let found = match visible.iter().find(|&&j| ctes[j].name == name) {
                Some(&j) => Some(j),
                None => {
                    let mut found = None;
                    for &j in &visible {
                        match self.identifiers.same(&ctes[j].name, name) {
                            Same::Yes => found = found.or(Some(j)),
                            Same::Unknown => unknown = true,
                            Same::No => {}
                        }
                    }
                    found
                }
            };
            if let Some(j) = found {
                return if unknown { Bound::Unknown } else { Bound::Cte(k, j) };
            }
        }
        if unknown {
            Bound::Unknown
        } else {
            Bound::Object
        }
    }

    /// What the WITH query `j` of frame `k` stands for, into `out`: the names in it, through the
    /// WITH queries those bind to in turn, each as seen from its body. A recursive one's own name
    /// inside it stands for what it reads already. Whether every name bound.
    fn expand(&self, k: usize, j: usize, seen: &mut Vec<(usize, usize)>, out: &mut Vec<Named>) -> bool {
        if seen.contains(&(k, j)) {
            return true;
        }
        seen.push((k, j));
        let mut known = true;
        for n in &self.scopes[k].ctes[j].inner {
            known &= self.resolve(n, k, Some(j), seen, out);
        }
        known
    }

    /// A name in a table's place, seen from frame `from` ([`Walk::lookup`]), into `out`: a
    /// function's, a name with a schema and an object's as it is; a WITH query's, what that stands
    /// for. Whether it bound.
    fn resolve(&self, n: &Named, from: usize, inside: Option<usize>, seen: &mut Vec<(usize, usize)>, out: &mut Vec<Named>) -> bool {
        match n.one.as_deref().filter(|_| !n.called).map(|one| self.lookup(one, from, inside)) {
            Some(Bound::Cte(k, j)) => self.expand(k, j, seen, out),
            Some(Bound::Unknown) => false,
            _ => {
                out.push(n.clone());
                true
            }
        }
    }

    /// The frame the walk stands in, where it stands in a query.
    fn here(&self) -> Option<usize> {
        self.scopes.len().checked_sub(1)
    }

    /// What a table factor a write writes through stands for, into `out`. Whether it bound.
    fn under(&self, factor: &TableFactor, out: &mut Vec<Named>) -> bool {
        let names = match factor {
            TableFactor::Table { name, args: Some(_), .. } => vec![Named { name: name.to_string(), one: None, called: true }],
            TableFactor::Table { name, .. } => vec![Named { name: name.to_string(), one: one_part(name).map(String::from), called: false }],
            TableFactor::Derived { subquery, .. } => names_in(subquery, self.identifiers),
            other => names_in_factor(other, self.identifiers),
        };
        let Some(here) = self.here() else {
            out.extend(names);
            return true;
        };
        let mut known = true;
        for n in &names {
            known &= self.resolve(n, here, None, &mut Vec::new(), out);
        }
        known
    }

    /// What writing `target` writes, with `factors` the statement's own: what an alias of theirs it
    /// names stands for, else what a WITH query in scope it names does, else the object it names.
    fn written(&self, target: &ObjectName, factors: &[&TableFactor]) -> Target {
        let Some(one) = one_part(target) else { return Target::Object };
        let aliased = |f: &&&TableFactor| alias_of(f).is_some_and(|a| a.value == one);
        let mut unknown = false;
        let mut hits: Vec<&TableFactor> = factors.iter().filter(aliased).copied().collect();
        if hits.is_empty() {
            for f in factors {
                match alias_of(f).map(|a| self.identifiers.same(&a.value, one)) {
                    Some(Same::Yes) => hits.push(f),
                    Some(Same::Unknown) => unknown = true,
                    _ => {}
                }
            }
        }
        if !hits.is_empty() && !unknown {
            let mut out = Vec::new();
            let known = hits.into_iter().fold(true, |known, f| self.under(f, &mut out) && known);
            return Target::Through(out, known);
        }
        let bound = match self.here() {
            Some(here) => self.lookup(one, here, None),
            None => Bound::Object,
        };
        match bound {
            _ if unknown => Target::Unknown,
            Bound::Cte(k, j) => {
                let mut out = Vec::new();
                let known = self.expand(k, j, &mut Vec::new(), &mut out);
                Target::Through(out, known)
            }
            Bound::Unknown => Target::Unknown,
            Bound::Object => Target::Object,
        }
    }

    /// The write `target` names, with `factor` the table factor it stands in and `factors` the
    /// statement's own: a target that names an alias or a WITH query stands in for no table read.
    fn write(&mut self, target: &ObjectName, factor: Option<&TableFactor>, factors: &[&TableFactor]) {
        let binding = match self.written(target, factors) {
            Target::Object => {
                // A table variable is the batch's own: `[@t]`, in brackets, is a table's name.
                let name = target.to_string();
                if !name.starts_with('@') {
                    self.writes = true;
                    self.touch(name, Access::Write);
                }
                own_or_object(target)
            }
            Target::Through(written, known) => {
                // A target that stands for nothing named still writes a table.
                self.writes |= written.is_empty() || written.iter().any(|n| n.called || !n.name.starts_with('@'));
                self.unknown |= !known;
                for n in written {
                    if n.called {
                        self.call_in_place(n.name, Access::Write);
                    } else if !n.name.starts_with('@') {
                        self.touch(n.name, Access::Write);
                    }
                }
                Binding::Statement
            }
            Target::Unknown => {
                (self.writes, self.unknown) = (true, true);
                Binding::Unknown
            }
        };
        if let Some(f) = factor {
            self.bind(f, binding);
            if binding != Binding::Object {
                self.stand_ins.push(f as *const TableFactor);
            }
        }
    }

    /// The table an `output … into` fills, which SQL Server never binds to a WITH query (it refuses
    /// one, with error 330): the object it names.
    fn fill(&mut self, target: &ObjectName) {
        self.writes = true;
        self.touch(target.to_string(), Access::Write);
    }

    fn into_reading<'t>(self) -> Reading<'t> {
        let temporary = |name: &str| name.rsplit('.').next().unwrap_or(name).trim_start_matches('[').starts_with('#');
        let hold = |access: Access| if self.holds_reads { access.max(Access::Readlock) } else { access };
        let mut reading = Reading { made: self.made.clone(), ddl: self.ddl, transaction: self.transaction, session: self.session, external: self.external, unread: self.unread, unknown: self.unknown, cascades: self.cascades, writes: self.writes, ..Reading::default() };
        for (name, access) in self.named.iter().chain(&self.called).filter(|(n, _)| temporary(n)) {
            match reading.temporary.iter_mut().find(|(n, _)| n == name) {
                Some((_, a)) => *a = (*a).max(hold(*access)),
                None => reading.temporary.push((name.clone(), hold(*access))),
            }
        }
        reading.named = self.named.iter().filter(|(n, _)| !temporary(n) && !n.starts_with('@') && !self.made.contains(n)).map(|(n, a)| (n.clone(), hold(*a))).collect();
        reading.called = self.called.iter().filter(|(n, _)| !temporary(n)).map(|(n, a)| (n.clone(), hold(*a))).collect();
        reading.bindings = self.bindings;
        // A table no name of the batch's says is one whose code the engine does not see: it may
        // reach past the database, and on a write its triggers may do anything.
        if reading.unknown {
            reading.external = true;
            if reading.writes {
                (reading.ddl, reading.transaction, reading.session) = (true, true, true);
            }
        }
        reading
    }
}

/// An alias a table factor takes.
fn alias_of(factor: &TableFactor) -> Option<&Ident> {
    match factor {
        TableFactor::Table { alias, .. } | TableFactor::Derived { alias, .. } | TableFactor::NestedJoin { alias, .. } => alias.as_ref().map(|a| &a.name),
        _ => None,
    }
}

/// Whether a query's body is a set operation, as a recursive WITH query's is.
fn set_operation(body: &SetExpr) -> bool {
    match body {
        SetExpr::SetOperation { .. } => true,
        SetExpr::Query(q) => set_operation(&q.body),
        _ => false,
    }
}

/// The table an `output … into` fills, as the statement names it; none where that is a table
/// variable. The parser reads `output … into t (a)` as a call of `t`.
fn filled_name(target: &Expr) -> Option<ObjectName> {
    let name = match target {
        Expr::Function(f) => f.name.clone(),
        Expr::Identifier(i) => ObjectName::from(vec![i.clone()]),
        Expr::CompoundIdentifier(parts) => ObjectName::from(parts.clone()),
        _ => return None,
    };
    crate::sqlserver::filled(target).map(|_| name)
}

/// The table factors of a FROM: each relation and what it joins, and those inside a parenthesized
/// join, whose aliases the statement sees as it sees the others.
fn factors_of(from: &[TableWithJoins]) -> Vec<&TableFactor> {
    let mut out = Vec::new();
    for t in from {
        within(t, &mut out);
    }
    out
}

/// The factors of `t`, into `out`, its parenthesized joins' included.
fn within<'a>(t: &'a TableWithJoins, out: &mut Vec<&'a TableFactor>) {
    for f in std::iter::once(&t.relation).chain(t.joins.iter().map(|j| &j.relation)) {
        out.push(f);
        if let TableFactor::NestedJoin { table_with_joins, .. } = f {
            within(table_with_joins, out);
        }
    }
}

/// The names in a table's place inside a query, WITH queries' names included.
fn names_in(q: &Query, identifiers: &Identifiers) -> Vec<Named> {
    let mut walk = Walk::new(identifiers);
    let _ = q.visit(&mut walk);
    walk.places()
}

/// The names in a table's place inside a table factor.
fn names_in_factor(factor: &TableFactor, identifiers: &Identifiers) -> Vec<Named> {
    let mut walk = Walk::new(identifiers);
    let _ = factor.visit(&mut walk);
    walk.places()
}

impl Walk<'_> {
    /// The names a walk found in a table's place. A function its expressions call is in none: a
    /// write through the query writes no rows of it, and a hint on the query locks none. A name of
    /// one part keeps its part, which binds where the query stands.
    fn places(self) -> Vec<Named> {
        let Walk { named, called, placed, ones, .. } = self;
        let one = |name: &String| ones.iter().find(|(n, _)| n == name).map(|(_, o)| o.clone());
        named.iter().map(|(name, _)| Named { name: name.clone(), one: one(name), called: false }).chain(called.into_iter().filter(|(n, _)| placed.contains(n)).map(|(name, _)| Named { name, one: None, called: true })).collect()
    }
}

/// The table functions SQL Server reserves that search a table, which their first argument names.
const SEARCHES: &[&str] = &["containstable", "freetexttable", "semantickeyphrasetable", "semanticsimilaritytable", "semanticsimilaritydetailstable"];

impl Visitor for Walk<'_> {
    type Break = ();

    fn pre_visit_query(&mut self, q: &Query) -> ControlFlow<()> {
        let inside = self.scopes.last().and_then(|f| f.ctes.iter().position(|c| std::ptr::eq(c.query, q)));
        let ctes = q
            .with
            .iter()
            .flat_map(|w| &w.cte_tables)
            .map(|cte| Cte { name: cte.alias.name.value.clone(), query: cte.query.as_ref() as *const Query, recursive: set_operation(&cte.query.body), inner: names_in(&cte.query, self.identifiers) })
            .collect();
        self.scopes.push(Frame { ctes, inside });
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, _: &Query) -> ControlFlow<()> {
        self.scopes.pop();
        ControlFlow::Continue(())
    }

    fn pre_visit_statement(&mut self, statement: &Statement) -> ControlFlow<()> {
        let into = |w: &Statement| -> Vec<ObjectName> {
            match crate::sqlserver::output(w) {
                Some(sqlparser::ast::OutputClause::Output { into_table: Some(into), .. }) => into.targets.iter().filter_map(filled_name).collect(),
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
                    self.write(name, None, &[]);
                }
                for t in into(statement) {
                    self.fill(&t);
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
                    self.write(name, Some(&u.table.relation), &others);
                }
                for t in into(statement) {
                    self.fill(&t);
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
                            self.write(name, Some(&from[0].relation), &[]);
                        }
                    }
                    tables => {
                        for t in tables {
                            self.write(t, None, &factors);
                        }
                    }
                }
                for t in into(statement) {
                    self.fill(&t);
                }
                self.cascades = true;
            }
            Statement::Merge(m) => {
                if let TableFactor::Table { name, .. } = &m.table {
                    self.write(name, Some(&m.table), &[]);
                }
                for t in into(statement) {
                    self.fill(&t);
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
        // A WITH query's name is no table: a hint on it holds the locks of what it reads. A name
        // that may be one, where the server did not compare them, may be either.
        let one = one_part(name).filter(|_| args.is_none());
        if let (Some(one), Some(here)) = (one, self.here()) {
            match self.lookup(one, here, None) {
                Bound::Cte(k, j) => {
                    self.bind(factor, Binding::Statement);
                    if access != Access::Read {
                        let mut under = Vec::new();
                        self.unknown |= !self.expand(k, j, &mut Vec::new(), &mut under);
                        for n in under {
                            if n.called {
                                self.call_in_place(n.name, access);
                            } else {
                                self.touch(n.name, access);
                            }
                        }
                    }
                    return ControlFlow::Continue(());
                }
                Bound::Unknown => {
                    self.bind(factor, Binding::Unknown);
                    self.unknown = true;
                    return ControlFlow::Continue(());
                }
                Bound::Object => {}
            }
        }
        self.bind(factor, own_or_object(name));
        if let Some(one) = one {
            self.ones.push((name.to_string(), one.to_string()));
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

    /// What a batch does, its names compared as a case-insensitive collation compares them.
    fn reading(sql: &str) -> Reading<'static> {
        let statements: &'static [Statement] = crate::batch::parse(sql).unwrap_or_else(|| panic!("{sql}: the parser reads it")).leak();
        read_as(statements, &crate::identifiers::insensitive)
    }

    fn reads(sql: &str) -> bool {
        crate::batch::parse(sql).is_some() && reading(sql).only_reads()
    }

    /// That the parser reads the batch, and the walk finds it does more than read.
    fn more(sql: &str) {
        assert!(!reading(sql).only_reads(), "{sql}");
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
            // An alias inside a parenthesized join is one a write's target names, as the catalog
            // compares names.
            ("delete users from (dbo.audit_users as users join dbo.flags f on f.id = users.id) where users.id = 1", &[("dbo.audit_users", Write), ("dbo.flags", Read)]),
            ("update x set n = 1 from (dbo.bill as [X ] join dbo.users u on u.id = [X ].id)", &[("dbo.bill", Write), ("dbo.users", Read)]),
            // A later WITH query is not seen from an earlier one, and a WITH query sees itself only
            // where it may be recursive.
            ("with a as (select id from b), b as (select id from dbo.t) delete from a", &[("b", Write), ("dbo.t", Read)]),
            ("with [r ] (n) as (select id from dbo.t union all select n + 1 from R where n < 3) delete from dbo.u where id in (select n from r)", &[("dbo.t", Read), ("dbo.u", Write)]),
            // A WITH query named like a table variable is what the variable's name names.
            ("declare @q table (id int); with [@q] as (select id from dbo.jobs) delete from @q where id = 1", &[("dbo.jobs", Write)]),
            ("declare @q table (id int); with [@Q] as (select id from dbo.jobs) select id from @q with (updlock)", &[("dbo.jobs", Readlock)]),
        ];
        for (sql, expected) in cases {
            let r = reading(sql);
            assert_eq!(sorted(r.named.clone()), expected.iter().map(|(n, a)| (n.to_string(), *a)).collect::<Vec<_>>(), "{sql}");
        }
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
