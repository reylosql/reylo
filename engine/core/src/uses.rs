//! A parameter written more than once. Each use is typed as a parameter written once is: by its
//! cast where it has one, and otherwise by the database. The parameter takes the narrowest of its
//! uses' types, the one whose values every other use takes (a `varchar(10)` beside `varchar(50)`),
//! and null only where every use takes null, so the value it is given fits every use. It is bound
//! once, as the type the database reads the statement with, so the narrowest type is that type
//! with tighter limits, never another. Where two uses' types each hold values the other doesn't,
//! no type fits both, and the statement is refused at the later one, with the cast that makes them
//! agree; so it is where the narrowest is another type than the one bound. No union is made of the
//! types, and the statement is not rewritten. A repeated `:name`
//! expands only in its own text, to the database's form at each use: `$1` twice on Postgres and
//! `@p_1` twice on SQL Server, which bind it once, and `?` at each use on MySQL and SQLite, which
//! bind the value at each ([`crate::lex::Rewritten::order`]).
//!
//! The uses' types come from the statement analyzed with each use as a parameter of its own
//! ([`Apart`]), beside the statement as written, which is the analysis. What differs by database
//! is how it types a use ([`Typing`]): MySQL's and SQLite's `?`, and SQL Server's describe, type
//! each use on its own, and Postgres types every use of `$1` as one parameter, so there a use takes
//! that one type unless a cast or a column it is written to converts it. ClickHouse's parameters
//! declare their type at each use, and its engine holds them to one.
//!
//! A parameter compared by `=`, `<>` or `in` with a column whose CHECKs list its values takes those
//! values, as one compared with an enum's column takes its labels, where each of its uses is such a
//! comparison ([`Param::compared`]): any other use, `<` among them, may be given another value.
//!
//! A parameter written whole to columns whose CHECKs hold them to JSON Schemas, or to lists of strings,
//! takes the values every one of those admits, where each of its uses is such a write
//! ([`Param::stored`]). A use that reads the value may keep one a CHECK refuses from ever being written
//! (`select :doc::jsonb where :doc::jsonb ->> 'status' = 'open'`), so beside one it takes any JSON, and so
//! does a row's member beside one that reads it any string. A SELECT that feeds an INSERT may give no row, so the
//! list of a column it feeds limits a parameter used once, and no other use of one. A read that Postgres types with
//! the write as one parameter (`set doc = :doc where doc is distinct from :doc`) leaves it the column's type.

use crate::analysis::{bare, diag};
use crate::api::{Analysis, Describe, Diagnostic, Param};
use crate::declared;
use crate::dialect::Dialect;
use crate::host::{Host, Lazy};
use crate::lex::{Lexed, Style};
use crate::literal::{narrow, same_values, Literal};
use crate::types::{ArrayType, IntegerType, Kind, Size, Slot, StringType, Type};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// The diagnostic code of a use of a parameter whose type no other use's fits inside, nor it in theirs.
pub const CODE: u32 = 3;

/// How the database types the uses of one parameter.
pub enum Typing<'a> {
    /// Each use on its own: MySQL's and SQLite's `?`, and SQL Server's describe.
    Apart,
    /// Every use as one parameter, as Postgres types each `$n`: a use whose place converts the value
    /// (a cast, a column it is written to) has the type it converts to, and any other use the one
    /// type the database gives the parameter, and no null. The function names each use whose place
    /// converts the value, by the byte offset of its `$n` in the statement as the database runs it,
    /// or `None` where it cannot say, and then every use is compared apart.
    Shared(&'a dyn Fn(&str) -> Option<Vec<usize>>),
}

/// The analysis of `sql`, whose parameters may repeat: what `analyze` answers for it where none
/// does, and otherwise, where each repeated parameter has a narrowest type, with each parameter as
/// its uses type it.
pub fn analyze<D: Describe>(sql: &str, dialect: Dialect, host: &Host<'_, D>, typing: Typing, analyze: &dyn Fn(&str) -> Lazy<Analysis>) -> Lazy<Analysis> {
    let mut analysis = each_use(sql, dialect, host, typing, analyze)?;
    for param in &mut analysis.params {
        if let Some(ty) = param.compared.take().and_then(|values| limited(&param.ty, &values)) {
            param.ty = ty;
        }
    }
    Some(analysis)
}

/// A parameter's type, or an array's of its elements, limited to the values of the column it is
/// compared with.
fn limited(ty: &Type, values: &[Literal]) -> Option<Type> {
    let Kind::Array(array) = &ty.kind else { return narrow(ty, values) };
    let element = Slot { ty: limited(&array.element.ty, values)?, ..(*array.element).clone() };
    Some(Type { kind: Kind::Array(ArrayType { element: Box::new(element), ..array.clone() }), ..ty.clone() })
}

fn each_use<D: Describe>(sql: &str, dialect: Dialect, host: &Host<'_, D>, typing: Typing, analyze: &dyn Fn(&str) -> Lazy<Analysis>) -> Lazy<Analysis> {
    let Some(text) = crate::structured::reading(sql, dialect, host)? else { return analyze(sql) };
    let Ok(lexed) = crate::structured::read_as(sql, dialect, text) else { return analyze(sql) };
    // A statement that writes each parameter once has no uses to compare.
    if lexed.params.len() == lexed.placeholders.len() {
        return analyze(sql);
    }
    // The uses typed on their own, in text order: every use where the database types each apart,
    // and where it types them as one, those whose place converts the value. The others stay one
    // parameter in the statement apart too, which keeps it the statement the database prepares.
    let converting: Vec<bool> = match &typing {
        Typing::Apart => vec![true; lexed.placeholders.len()],
        Typing::Shared(at) => {
            let rewritten = crate::lex::rewrite(sql, &lexed, dialect.binds());
            match at(&rewritten.sql) {
                Some(at) => {
                    let at: HashSet<usize> = at.into_iter().collect();
                    rewritten.spans.iter().map(|&(_, _, start, _)| at.contains(&start)).collect()
                }
                None => vec![true; lexed.placeholders.len()],
            }
        }
    };
    let Some(apart) = Apart::of(sql, &lexed, &converting) else { return analyze(sql) };
    // Both in one round.
    let (each, whole) = (analyze(&apart.sql), analyze(sql));
    let (each, whole) = (each?, whole?);
    Some(merged(sql, &lexed, dialect, &apart, &converting, each, whole, &typing))
}

/// The statement with each use of a parameter after its first written as a parameter of its own,
/// so that each is typed as a parameter written once is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Apart {
    pub sql: String,
    /// The name each placeholder of the author's text has in `sql`, in text order.
    pub names: Vec<String>,
    /// Per placeholder in text order: `(original start, original end, start in sql, end in sql)`.
    spans: Vec<(usize, usize, usize, usize)>,
}

impl Apart {
    /// The statement with each use `apart` names (by its index in [`Lexed::placeholders`]) a
    /// parameter of its own but for one use of each name, which keeps the name: its first use
    /// `apart` does not name, else its first. `None` where that leaves every name as it is. A
    /// renamed use takes the name with `_2`, `_3`… after it, one no other parameter has; a
    /// positional statement writes every placeholder with its number, so that a bare `?` keeps its
    /// number, and a renamed use takes the next number past the largest.
    pub fn of(sql: &str, lexed: &Lexed, apart: &[bool]) -> Option<Apart> {
        let mut renamed = vec![false; lexed.placeholders.len()];
        for (_, uses) in grouped(lexed) {
            let keeper = uses.iter().copied().find(|&k| !apart[k]).unwrap_or(uses[0]);
            for k in uses {
                renamed[k] = apart[k] && k != keeper;
            }
        }
        if !renamed.contains(&true) {
            return None;
        }
        let positional = lexed.style == Style::Positional;
        // The suffix each name took last. A renamed use takes the next one that no name the
        // author wrote has: the digits after the last `_` end the name they follow, so one name's
        // suffixes are never another's, and the next is the least that is free.
        let authored: HashSet<&str> = lexed.params.iter().map(String::as_str).collect();
        let mut suffixes: HashMap<&str, usize> = HashMap::new();
        let mut next = lexed.params.iter().filter_map(|n| n.parse::<usize>().ok()).max().unwrap_or(0) + 1;
        let (mut out, mut names, mut spans, mut last) = (String::with_capacity(sql.len() + 16), Vec::new(), Vec::new(), 0);
        for (k, p) in lexed.placeholders.iter().enumerate() {
            let written = &sql[p.start..p.end];
            let name = match (renamed[k], positional) {
                (false, _) => p.name.clone(),
                (true, true) => {
                    let n = next;
                    next += 1;
                    n.to_string()
                }
                (true, false) => {
                    let suffix = suffixes.entry(p.name.as_str()).or_insert(1);
                    loop {
                        *suffix += 1;
                        let name = format!("{}_{suffix}", p.name);
                        if !authored.contains(name.as_str()) {
                            break name;
                        }
                    }
                }
            };
            let text = if positional {
                format!("{}{name}", &written[..1])
            } else {
                format!("{}{name}", &written[..written.len() - p.name.len()])
            };
            out.push_str(&sql[last..p.start]);
            spans.push((p.start, p.end, out.len(), out.len() + text.len()));
            out.push_str(&text);
            names.push(name);
            last = p.end;
        }
        out.push_str(&sql[last..]);
        Some(Apart { sql: out, names, spans })
    }

    /// `message`, said of `sql`, as the author wrote the statement: each later use's placeholder
    /// named as it is written there (`:q_2` is `:q`).
    fn authored(&self, message: &str, sql: &str) -> String {
        // A name goes on past its end where a letter, a digit, `_` or `$` follows, or a `.` and a
        // segment of a dotted name.
        let goes_on = |rest: &str| {
            let mut chars = rest.chars();
            match chars.next() {
                Some(c) if c.is_ascii_alphanumeric() || c == '_' || c == '$' => true,
                Some('.') => chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_'),
                _ => false,
            }
        };
        let mut out = message.to_string();
        for &(os, oe, s, e) in &self.spans {
            let (here, written) = (&self.sql[s..e], &sql[os..oe]);
            if here == written {
                continue;
            }
            let mut from = 0;
            while let Some(at) = out[from..].find(here).map(|at| from + at) {
                let end = at + here.len();
                if goes_on(&out[end..]) {
                    from = end;
                    continue;
                }
                out.replace_range(at..end, written);
                from = at + written.len();
            }
        }
        out
    }

    /// The bytes `start..end` of `sql` in the author's text: a placeholder's are its own.
    fn to_author(&self, start: usize, end: usize) -> (usize, usize) {
        let at = |pos: usize, end: bool| {
            let mut delta: isize = 0;
            for &(os, oe, s, e) in &self.spans {
                if pos >= e && !(end && pos == e) {
                    delta = oe as isize - e as isize;
                } else if pos > s || (pos == s && !end) {
                    return if end { oe } else { os };
                } else {
                    break;
                }
            }
            (pos as isize + delta) as usize
        };
        (at(start, false), at(end, true))
    }
}

/// The statement's analysis once its uses are compared: `whole` where each use agrees with its
/// parameter's first, with the parameter as its uses type it; else the uses that differ, each an
/// error at its place. `converting` says which uses are typed on their own ([`Typing`]).
#[allow(clippy::too_many_arguments)]
fn merged(sql: &str, lexed: &Lexed, dialect: Dialect, apart: &Apart, converting: &[bool], each: Analysis, whole: Analysis, typing: &Typing) -> Analysis {
    if let Typing::Shared(_) = typing {
        // A statement the database refuses as it is written is the statement's error alone. One
        // the database refuses only with its uses apart (a GROUP BY that repeats a select item's
        // expression reads one parameter in both) says nothing of the uses.
        if !whole.diagnostics.is_empty() {
            return whole;
        }
        if !each.diagnostics.is_empty() {
            // Nothing is known of the uses, so nothing is claimed of them: the statement is refused
            // at the first use typed apart, with what makes the uses one.
            let k = (0..lexed.placeholders.len()).find(|&k| apart.names[k] != lexed.placeholders[k].name).unwrap_or(0);
            let p = &lexed.placeholders[k];
            let written = &sql[p.start..p.end];
            let message = format!("The uses of the parameter {written} cannot each be typed on their own here: cast each use to one type, or select it once in a with and read it from there.");
            return bare(sql, lexed, dialect, vec![diag(message, p.start, p.end - p.start, CODE)]);
        }
    }
    let owns = crate::lex::first_places(each.params.iter().map(|p| p.name.as_str()));
    let own = |k: usize| owns.get(apart.names[k].as_str()).map(|&i| &each.params[i]);
    let places = crate::lex::first_places(whole.params.iter().map(|p| p.name.as_str()));
    let mut differ = Vec::new();
    let mut params = whole.params.clone();
    for (name, uses) in grouped(lexed) {
        let Some(&i) = places.get(name.as_str()) else { continue };
        let param = &mut params[i];
        // Each use as a parameter written there once would be: its type, whether it takes null,
        // and a typed JSON parameter's schema and whether it may be left out. A use typed with the
        // others takes their one type, and no null, and may be a test of the value.
        let typed: Vec<Option<Param>> = uses.iter().map(|&k| if converting[k] { own(k).cloned() } else { Some(Param { nullable: false, stored: None, ..param.clone() }) }).collect();
        let mut typed: Vec<(usize, Param)> = uses.iter().zip(typed).filter_map(|(&k, p)| Some((k, p?))).collect();
        if typed.is_empty() {
            continue;
        }
        if let Err((j, columns)) = one_limit(&mut typed, &param.ty) {
            let p = &lexed.placeholders[typed[j].0];
            let written = &sql[p.start..p.end];
            differ.push(diag(format!("The parameter {written} is written to {columns}: write each from a parameter of its own."), p.start, p.end - p.start, CODE));
            continue;
        }
        // MySQL calls a use beside a TIMESTAMP a DATETIME, and the column alone says which it is, so uses of the
        // two agree on what the statement binds: the TIMESTAMP, or the DATETIME where another column is one.
        let moment = |t: &Type| matches!(t.kind, Kind::Instant(_) | Kind::DateTime(_));
        if dialect == Dialect::Mysql && moment(&param.ty) {
            let apart = |t: &Type| moment(t) && std::mem::discriminant(&t.kind) != std::mem::discriminant(&param.ty.kind);
            typed.iter_mut().filter(|(_, p)| p.cast.is_none() && apart(&p.ty)).for_each(|(_, p)| p.ty = param.ty.clone());
        }
        // SQL Server has two names for one type, `decimal` and `numeric`, and calls a parameter it can't tell
        // the digits of a (38, 19) of either, or a money beside one, but for one it multiplies, a decimal of no
        // fixed digits. A use that is cast has the cast's type.
        if let (Dialect::Sqlserver, Kind::Decimal(d)) = (dialect, &param.ty.kind) {
            let money = |t: &Type| matches!(t.label.as_deref(), Some("money" | "smallmoney"));
            let untold = |t: &Type| money(t) || matches!(&t.kind, Kind::Decimal(d) if d.precision.is_none() || (d.precision, d.max_scale) == (Some(38), Some(19)));
            let any = d.precision.is_none();
            typed.iter_mut().filter(|(_, p)| p.cast.is_none() && (p.ty.kind == param.ty.kind || any && untold(&p.ty))).for_each(|(_, p)| p.ty = param.ty.clone());
        }
        // The parameter takes the narrowest of its uses' types, the one whose values every other
        // use takes, and null only where every use does. Two uses where neither type holds the
        // other's values have no such type, and the later of them is an error. SQLite's columns of
        // NUMERIC affinity store any kind of value, so uses beside those alone agree, whatever kind a
        // CHECK keeps each to, on what the statement reads the parameter as.
        let fits = |a: &Param, b: &Param| within(&a.ty, &b.ty) || one_storage(&a.ty, &b.ty, dialect) || dialect == Dialect::Mysql && sized_within(a, b);
        let alike = dialect == Dialect::Sqlite && typed.iter().all(|(_, p)| p.ty.is_unknown() || of_numeric_affinity(&p.ty));
        let narrowest = typed.iter().find(|(_, p)| alike && !p.ty.is_unknown() || typed.iter().all(|(_, other)| fits(p, other)));
        let Some((nk, narrowest)) = narrowest else {
            let (i, j) = (0..typed.len()).flat_map(|j| (0..j).map(move |i| (i, j))).find(|&(i, j)| !fits(&typed[i].1, &typed[j].1) && !fits(&typed[j].1, &typed[i].1)).expect("types that each hold another's values have a narrowest");
            let (there, (k, here)) = (&typed[i].1.ty, &typed[j]);
            let (ty, p) = (&here.ty, &lexed.placeholders[*k]);
            let written = &sql[p.start..p.end];
            let at = if i == 0 { "its first use" } else { "an earlier use" };
            let differs = match (declared::ty(dialect, ty), declared::ty(dialect, there)) {
                // Two types of one name differ in what a CHECK allows, as a pattern.
                (here, there) if here == there => format!("takes other {here} values here than at {at}"),
                (here, there) => format!("is {here} here and {there} at {at}"),
            };
            differ.push(diag(format!("The parameter {written} {differs}: {}.", fix(written, ty, there, dialect)), p.start, p.end - p.start, CODE));
            continue;
        };
        // The parameter is bound once, as the type the database reads the statement with, and a
        // client that binds by type names it (sqlx's argument types, SQL Server's declaration),
        // which can change what the statement does and returns. So it is that type, limited to
        // the narrowest's values. SQLite binds each value as it is, so a type of several kinds of
        // value, where one use takes a single kind, gives way to the narrowest's.
        let wider = dialect == Dialect::Sqlite && matches!(param.ty.kind, Kind::Union(_)) && !typed.iter().all(|(_, p)| fits(param, p));
        let bound = if wider && !alike { Type { label: None, ..narrowest.ty.clone() } } else { param.ty.clone() };
        let ty = if alike { Some(bound.clone()) } else { bound_as(&narrowest.ty, &bound, dialect) };
        let Some(ty) = ty else {
            let p = &lexed.placeholders[*nk];
            let written = &sql[p.start..p.end];
            differ.push(diag(format!("The parameter {written} is {} here, and the statement binds it as {}: {}.", declared::ty(dialect, &narrowest.ty), declared::ty(dialect, &bound), fix(written, &narrowest.ty, &bound, dialect)), p.start, p.end - p.start, CODE));
            continue;
        };
        // A writer checks one schema per parameter or member. Different checks can give
        // the same type, so compare the schemas too. Rows of the same type have the
        // same fields in the same order.
        if let Some((k, _)) = typed.iter().find(|(_, p)| {
            p.schema != narrowest.schema || p.optional != narrowest.optional || p.members.iter().zip(&narrowest.members).any(|(a, b)| a.schema != b.schema)
        }) {
            let p = &lexed.placeholders[*k];
            let written = &sql[p.start..p.end];
            differ.push(diag(format!("The parameter {written} is checked against another JSON Schema here than at another use: write one schema at each use, or select it once in a with and read it from there."), p.start, p.end - p.start, CODE));
            continue;
        }
        // The same holds for limits written on a member, such as varbinary(16).
        if let Some((k, a, b)) = typed.iter().find_map(|(k, p)| {
            let (a, b) = narrowest.members.iter().zip(&p.members).find(|(a, b)| !crate::structured::same_modifiers(a, b, dialect))?;
            Some((*k, &a.written, &b.written))
        }) {
            let p = &lexed.placeholders[k];
            let written = &sql[p.start..p.end];
            differ.push(diag(format!("The parameter {written} has a member declared {b} here and {a} at another use: give it the same limits at each use."), p.start, p.end - p.start, CODE));
            continue;
        }
        // A cast the run time checks the value against is one per parameter: two uses cast to
        // different types are an error.
        let mut casts = typed.iter().filter_map(|(k, p)| Some((*k, p.cast.as_ref()?)));
        if let Some((_, first)) = casts.next() {
            if let Some((k, other)) = casts.find(|(_, c)| c != &first) {
                let p = &lexed.placeholders[k];
                let written = &sql[p.start..p.end];
                differ.push(diag(format!("The parameter {written} is cast to {other} here and to {first} at another use: cast each use to one type, or select it once in a with and read it from there."), p.start, p.end - p.start, CODE));
                continue;
            }
        }
        // The key belongs to the whole statement where the database types every use as one; where
        // it types each apart, it is the one every use takes on its own, and none where any use
        // takes none or another. So do the values of the column it is compared with.
        let (identity, compared) = match typing {
            Typing::Shared(_) => (param.identity.clone(), param.compared.clone()),
            Typing::Apart => {
                let agreed = |same: &dyn Fn(&Param) -> bool| typed.len() == uses.len() && typed.iter().all(|(_, p)| same(p));
                let first = &typed[0].1;
                (first.identity.clone().filter(|_| agreed(&|p| p.identity == first.identity)), first.compared.clone().filter(|_| agreed(&|p| p.compared.as_deref().zip(first.compared.as_deref()).is_some_and(|(a, b)| same_values(a, b)))))
            }
        };
        // The narrowest use's parameter, with what any use adds: the comment of a column it is
        // written to, and the cast. The declaration the server saw belongs to the whole statement,
        // not the narrowest use.
        let mut taken = Param { ty, identity, compared, bind_length: param.bind_length, ..narrowest.clone() };
        taken.nullable = typed.iter().all(|(_, p)| p.nullable);
        for (_, p) in &typed {
            taken.comment = taken.comment.or_else(|| p.comment.clone());
            taken.cast = taken.cast.or_else(|| p.cast.clone());
            // MySQL's BINARY and BINARY(1) agree, but only the latter gives the
            // writer a length to check. Keep an explicit limit in either order.
            for (member, other) in taken.members.iter_mut().zip(&p.members) {
                if !member.written.contains('(') && other.written.contains('(') {
                    member.written.clone_from(&other.written);
                }
            }
        }
        *param = Param { name: param.name.clone(), ..taken };
    }
    // What refuses the statement only with its uses together says more than how they differ.
    let together = each.diagnostics.is_empty() && !whole.diagnostics.is_empty();
    if !differ.is_empty() && !together {
        return bare(sql, lexed, dialect, differ);
    }
    let diagnostics = match typing {
        // The statement the database types is the one apart, whose checks place each error at its
        // use, and what only the statement as it runs reports, which places an error by its name.
        Typing::Apart => {
            let mut out: Vec<Diagnostic> = Vec::new();
            for d in &each.diagnostics {
                let (start, end) = apart.to_author(d.start, d.start + d.length);
                let d = Diagnostic { start, length: end.saturating_sub(start).max(1), message: apart.authored(&d.message, sql), ..d.clone() };
                if !out.contains(&d) {
                    out.push(d);
                }
            }
            let said: Vec<String> = out.iter().map(|d| d.message.clone()).collect();
            out.extend(whole.diagnostics.iter().filter(|d| !said.contains(&d.message)).cloned());
            out
        }
        Typing::Shared(_) => whole.diagnostics.clone(),
    };
    Analysis { params, diagnostics, ..whole }
}

/// Gives uses one limit on their values where a CHECK of the columns they are written to gives them one, a
/// JSON Schema or a list of strings, since a value is given once and is the same at every use: where each use
/// is a write to a column, the values every column admits; and beside a use that is none, which may keep one a
/// CHECK refuses from being written, none. Two things differ by what is limited. Schemas alike but for their
/// formats, as two columns' CHECKs may declare them, are that schema with the formats of each, whatever the
/// uses. And a parameter `bound` with a list, as one written beside a test of it is, keeps it. A limit a cast
/// writes stays as it is. A structured parameter's members are given theirs in the same way. Where the columns
/// admit no value in common, none where each takes a null, a row without the member or an empty array; else the
/// use whose column leaves none, and what to say of it.
fn one_limit(uses: &mut [(usize, Param)], bound: &Type) -> Result<(), (usize, String)> {
    let count = places(&mut uses[0].1).len();
    if uses.iter_mut().any(|(_, p)| places(p).len() != count) {
        return Ok(());
    }
    let stored = uses.iter().all(|(_, p)| p.stored.is_some());
    // Beside other uses, a list is the column's of a write that is made for certain, as is one of the type the
    // whole statement binds, which a use typed with the others has.
    for (_, p) in uses.iter_mut().filter(|(_, p)| p.stored.is_none() && p.ty != *bound) {
        places(p).into_iter().filter(|d| d.listed()).for_each(|d| *d.ty = unlimited(d.ty));
    }
    for at in 0..count {
        let mut held: Vec<Place> = uses.iter_mut().map(|(_, p)| places(p).swap_remove(at)).collect();
        let limits: Vec<Option<Limit>> = held.iter().map(|d| Limit::of(d.ty)).collect();
        // Lists are compared by their strings, whatever size each column's type has.
        let apart = !held.iter().all(|d| d.listed()) && held.iter().any(|d| unlimited(d.ty) != unlimited(held[0].ty));
        if apart || limits.windows(2).all(|pair| pair[0] == pair[1]) {
            continue;
        }
        let schemas: Option<Vec<&Value>> = limits.iter().map(|limit| if let Some(Limit::Schema(schema)) = limit { Some(schema) } else { None }).collect();
        let alike = schemas.and_then(crate::schema_type::alike).map(Limit::Schema);
        if alike.is_none() && (!stored || held.iter().any(|d| d.cast)) {
            let kept = !held[0].member && matches!(Limit::of(bound), Some(Limit::List(_)));
            let free = held.iter().zip(&limits).find(|(_, limit)| limit.is_none()).map_or_else(|| unlimited(held[0].ty), |(d, _)| d.ty.clone());
            held.iter_mut().filter(|d| !d.cast && !kept).for_each(|d| *d.ty = free.clone());
            continue;
        }
        let Some(one) = alike.or_else(|| Limit::meet(&limits)) else { continue };
        let none = |of: &[Option<Limit>]| Limit::meet(of).is_some_and(|limit| limit.admits_none());
        if one.admits_none() && !limits.chunks(1).any(none) {
            if held.iter().all(|d| d.omitted) {
                held.iter_mut().for_each(|d| *d.ty = unlimited(d.ty));
                continue;
            }
            let j = (1..held.len()).find(|&j| none(&limits[..=j])).unwrap_or(held.len() - 1);
            let mut columns: Vec<String> = Vec::new();
            for (d, _) in held.into_iter().zip(&limits).take(j + 1).filter(|(_, limit)| limit.is_some()) {
                if !columns.contains(&d.column) {
                    columns.push(d.column);
                }
            }
            let last = columns.pop().unwrap_or_default();
            let value = if matches!(one, Limit::List(_)) { "string" } else { "JSON value" };
            return Err((j, format!("{} and {last}, and no {value} passes all their checks", columns.join(", "))));
        }
        let Some(ty) = held.iter().zip(&limits).find(|(_, limit)| limit.is_some()).map(|(d, _)| one.on(d.ty)) else { continue };
        held.iter_mut().for_each(|d| *d.ty = ty.clone());
    }
    Ok(())
}

/// What a column's CHECK holds its values to, as a type says it.
#[derive(Clone, PartialEq)]
enum Limit {
    Schema(Value),
    /// A list of strings, or an array's of its elements. The labels of an enum type are none, nor those of
    /// MySQL's SET: the type is the column's own.
    List(Vec<String>),
}

impl Limit {
    fn of(ty: &Type) -> Option<Limit> {
        match &ty.kind {
            Kind::Json(json) => json.schema.clone().map(Limit::Schema),
            Kind::Array(array) if !array.distinct => Limit::of(&array.element.ty).filter(|limit| matches!(limit, Limit::List(_))),
            Kind::Enum(e) | Kind::Literal(e) if ty.label.is_none() && matches!(e.ty.kind, Kind::String(_)) => Some(Limit::List(e.texts().map(String::from).collect())),
            _ => None,
        }
    }

    /// The values every one of `limits` admits, which are all schemas or all lists.
    fn meet(limits: &[Option<Limit>]) -> Option<Limit> {
        limits.iter().flatten().cloned().reduce(|a, b| match (a, b) {
            (Limit::List(a), Limit::List(b)) => Limit::List(a.into_iter().filter(|value| b.contains(value)).collect()),
            (Limit::Schema(a), Limit::Schema(b)) => Limit::Schema(crate::schema_type::meet([&a, &b])),
            (a, _) => a,
        })
    }

    fn admits_none(&self) -> bool {
        match self {
            Limit::Schema(schema) => crate::schema_type::meet([schema]) == Value::Bool(false),
            Limit::List(values) => values.is_empty(),
        }
    }

    /// `ty`, which has a limit of this kind, with this one.
    fn on(&self, ty: &Type) -> Type {
        match (&ty.kind, self) {
            (Kind::Array(array), _) => Type { kind: Kind::Array(ArrayType { element: Box::new(Slot { ty: self.on(&array.element.ty), ..(*array.element).clone() }), ..array.clone() }), ..ty.clone() },
            (Kind::Json(_), Limit::Schema(schema)) => Type { kind: Type::json_schema_of(schema.clone()).kind, ..ty.clone() },
            (_, Limit::List(values)) => Type::one_of(ty.base().clone(), values.clone()),
            _ => ty.clone(),
        }
    }
}

/// A type as it is with no [`Limit`], and an array's elements never NULL, which a list says of them too.
fn unlimited(ty: &Type) -> Type {
    match &ty.kind {
        Kind::Json(_) => Type { kind: Type::json().kind, ..ty.clone() },
        Kind::Array(array) => Type { kind: Kind::Array(ArrayType { element: Box::new(Slot::non_null(unlimited(&array.element.ty))), ..array.clone() }), ..ty.clone() },
        _ if Limit::of(ty).is_some() => ty.base().clone(),
        _ => ty.clone(),
    }
}

/// A value a use of a parameter gives: the parameter itself, or a member of its rows.
struct Place<'t> {
    ty: &'t mut Type,
    /// The column it is written to, where it is.
    column: String,
    member: bool,
    /// Whether it may be given nothing a CHECK limits: a null, a row without the member, or an empty array.
    omitted: bool,
    /// Whether its schema is one a cast writes, rather than a column's CHECK.
    cast: bool,
}

impl Place<'_> {
    fn listed(&self) -> bool {
        matches!(Limit::of(self.ty), Some(Limit::List(_)))
    }
}

/// The values a use of `param` gives, in the order of its members.
fn places(param: &mut Param) -> Vec<Place<'_>> {
    let stored = param.stored.clone().unwrap_or_default();
    if param.members.is_empty() {
        let omitted = param.nullable || matches!(param.ty.kind, Kind::Array(_));
        return vec![Place { ty: &mut param.ty, column: stored, member: false, omitted, cast: param.schema.is_some() }];
    }
    let row = match &mut param.ty.kind {
        Kind::Array(array) => &mut array.element.ty.kind,
        row => row,
    };
    let Kind::Struct(row) = row else { return Vec::new() };
    row.fields.iter_mut().zip(&param.members).map(|(field, member)| {
        let omitted = field.nullable || field.optional || matches!(field.ty.kind, Kind::Array(_));
        Place { column: format!("{stored}.{}", field.name), ty: &mut field.ty, member: true, omitted, cast: member.schema.is_some() }
    }).collect()
}

/// The type `bound`, which the database binds a parameter as, limited to the values of `narrowest`,
/// a type within it: `narrowest` itself where it is `bound` or the database leaves the parameter
/// untyped, else `bound`'s integer within `narrowest`'s range, or where the dialect binds a type by
/// its name alone, text under `bound`'s name. SQL Server declares a parameter with its type's
/// length, precision and scale, so there nothing but an integer's range narrows; and a type of
/// another kind than `bound`'s, as an enum beside text, has no such form anywhere.
fn bound_as(narrowest: &Type, bound: &Type, dialect: Dialect) -> Option<Type> {
    let declared = match dialect {
        Dialect::Sqlserver => true,
        Dialect::Postgres | Dialect::Mysql | Dialect::Sqlite | Dialect::Clickhouse => false,
    };
    if bound.is_unknown() || narrowest == bound {
        return Some(narrowest.clone());
    }
    match (&narrowest.kind, &bound.kind) {
        (Kind::Integer(n), Kind::Integer(b)) => {
            let (lo, hi) = integer_range(n, true)?;
            let bounds = crate::types::Bounds { min: Some(lo.to_string()), max: Some(hi.to_string()), ..Default::default() };
            let kind = Kind::Integer(IntegerType { bounds, multiple_of: n.multiple_of.clone().or_else(|| b.multiple_of.clone()), ..b.clone() });
            Some(Type { kind, ..bound.clone() })
        }
        _ if declared => None,
        _ if std::mem::discriminant(&narrowest.kind) == std::mem::discriminant(&bound.kind) && narrowest.label == bound.label => Some(narrowest.clone()),
        (Kind::String(_), Kind::String(_)) => Some(Type { label: bound.label.clone(), ..narrowest.clone() }),
        // The statement's own reading of the parameter names it.
        _ if one_storage(narrowest, bound, dialect) => Some(bound.clone()),
        _ => None,
    }
}

/// What makes two uses typed `ty` and `there` agree. A cast to one of the types does where their
/// names tell them apart and the database has a cast to it (SQLite has none to a `BOOLEAN`); two
/// types of one kind and name differ in what the name leaves out, as a pattern, which a cast may
/// not carry. Reading the value once in a `with` makes them one use either way.
fn fix(written: &str, ty: &Type, there: &Type, dialect: Dialect) -> String {
    let with = "select it once in a with and read it from there";
    // SQLite casts to a `uuid` as text, which no bytes equal.
    let text = |t: &Type| dialect == Dialect::Sqlite && matches!(t.kind, Kind::Bytes(_)) && of_numeric_affinity(t);
    let labels: Vec<&String> = [ty, there].into_iter().filter(|t| !text(t)).filter_map(|t| t.label.as_ref()).filter(|l| crate::structured::castable(l, dialect)).collect();
    match labels.as_slice() {
        [a, b] if a != b => format!("cast each use to one type, as in {written}::{a} or {written}::{b}, or {with}"),
        [a] => format!("cast each use to one type, as in {written}::{a}, or {with}"),
        _ if std::mem::discriminant(&ty.kind) != std::mem::discriminant(&there.kind) => format!("cast each use to one type, or {with}"),
        _ => with.to_string(),
    }
}

/// Each parameter written more than once, with its uses' indexes in [`Lexed::placeholders`], in
/// the order of their first uses.
fn grouped(lexed: &Lexed) -> Vec<(&String, Vec<usize>)> {
    let mut at: HashMap<&str, usize> = HashMap::with_capacity(lexed.params.len());
    let mut out: Vec<(&String, Vec<usize>)> = Vec::with_capacity(lexed.params.len());
    for (k, p) in lexed.placeholders.iter().enumerate() {
        let i = *at.entry(p.name.as_str()).or_insert_with(|| {
            out.push((&p.name, Vec::new()));
            out.len() - 1
        });
        out[i].1.push(k);
    }
    out.retain(|(_, uses)| uses.len() > 1);
    out
}

/// Whether two types are one, whatever their documentation says.
fn same(a: &Type, b: &Type) -> bool {
    a.kind == b.kind && a.label == b.label
}

/// Whether every value of `a` is a value of `b`, taken as it is: the same type, or one whose limits
/// fall inside the other's, as a `varchar(10)` inside `text`, an `int4` inside an `int8`, an enum's
/// labels inside text or another enum, or anything inside an untyped use. A pair whose values one
/// converts (an integer read as a decimal, which an integer column rounds back) or that it cannot
/// tell apart that way is not.
fn within(a: &Type, b: &Type) -> bool {
    // A use the database leaves untyped takes any value.
    if same(a, b) || b.is_unknown() {
        return true;
    }
    match (&a.kind, &b.kind) {
        (Kind::String(a), Kind::String(b)) => text_within(a, b),
        (Kind::Bytes(a), Kind::Bytes(b)) => {
            let ends = |size: &Option<Size>| size.as_ref().map_or((0, None), |s| (s.exact.or(s.min).unwrap_or(0), s.exact.or(s.max)));
            let ((least, most), (from, to)) = (ends(&a.size), ends(&b.size));
            least >= from && to.is_none_or(|to| most.is_some_and(|most| most <= to))
        }
        (Kind::Integer(a), Kind::Integer(b)) => match (integer_ends(a, false), integer_ends(b, true)) {
            (Some((alo, ahi)), Some((blo, bhi))) => {
                let low = blo.is_none_or(|blo| alo.is_some_and(|alo| alo >= blo));
                let high = bhi.is_none_or(|bhi| ahi.is_some_and(|ahi| ahi <= bhi));
                low && high && (b.multiple_of.is_none() || a.multiple_of == b.multiple_of)
            }
            _ => false,
        },
        // An enum's labels: among another enum's, or text that holds the type they are of, or that
        // only a size or the code points limit, which each label is held to.
        (Kind::Enum(e) | Kind::Literal(e), Kind::Enum(f) | Kind::Literal(f)) => within(&e.ty, &f.ty) && e.values.iter().all(|v| f.values.iter().any(|w| w.value == v.value)),
        (Kind::Enum(e) | Kind::Literal(e), Kind::String(t)) => {
            let plain = t.pattern.is_none() && t.media_type.is_none() && t.encoding.is_none() && t.size.as_ref().is_none_or(|s| s.unit.is_none() && s.exact.is_none());
            matches!(e.ty.kind, Kind::String(_)) && (within(&e.ty, b) || plain && e.values.iter().all(|v| b.holds(&v.value)))
        }
        _ => false,
    }
}

/// Whether every value of a decimal `a` is one of `b`'s, of as many digits on each side of the point or
/// more, or of a time `a` one of `b`'s, of as many after its seconds: MySQL says a plain `decimal` or
/// `datetime(6)` of a use it compares, whatever another is cast to or written to, and a plain `double`
/// beside a cast to single precision. A cast is the parameter's own type, so no use beside it takes that
/// type's place.
fn sized_within(a: &Param, b: &Param) -> bool {
    if a.cast.is_none() && b.cast.is_some() {
        return false;
    }
    match (&a.ty.kind, &b.ty.kind) {
        (Kind::Decimal(d), Kind::Decimal(e)) => d.precision.zip(d.max_scale).is_some_and(|(p, s)| {
            let holds = e.precision.is_none_or(|q| e.max_scale.is_some_and(|t| s <= t && p as i32 - s <= q as i32 - t));
            holds && a.ty.kind == b.ty.clone().with_scale(p, s).kind
        }),
        (Kind::Float(d), Kind::Float(e)) => a.cast.is_some() && d.exponent_bits <= e.exponent_bits && d.mantissa_bits <= e.mantissa_bits && (e.nan || !d.nan) && (e.infinity || !d.infinity),
        _ => a.ty.second_digits().zip(b.ty.second_digits()).is_some_and(|(x, y)| x <= y && a.ty.kind == b.ty.clone().with_digits(x).kind),
    }
}

/// Whether SQLite stores every value of `a` where it stores `b`'s, whatever each is declared: a DATE
/// and a DATETIME both hold any value a NUMERIC column does, and one a CHECK keeps to a single kind of
/// value holds what a column of that kind does. Elsewhere a name decides what a value becomes, as
/// Postgres's `cidr` drops the host bits an `inet` keeps.
///
/// So is a number, where either type is one the statement computes, under no name, and `b` holds each
/// kind of number `a` does: a cast to NUMERIC beside a REAL or a NUMERIC column. Text isn't, since a
/// NUMERIC column makes a number of its digits.
fn one_storage(a: &Type, b: &Type, dialect: Dialect) -> bool {
    let Kind::Union(any) = &b.kind else {
        return dialect == Dialect::Sqlite && a.kind == b.kind && (matches!(a.kind, Kind::Union(_)) || of_numeric_affinity(a));
    };
    let holds = |kind: &Kind| any.members.iter().any(|m| m.kind == *kind);
    let stored = (matches!(a.kind, Kind::Union(_)) || of_numeric_affinity(a)) && (a.kind == b.kind || holds(&a.kind));
    let number = (a.label.is_none() || b.label.is_none()) && a.members().iter().all(|m| matches!(m.kind, Kind::Integer(_) | Kind::Float(_)) && holds(&m.kind));
    dialect == Dialect::Sqlite && (stored || number)
}

/// Whether a SQLite type is a value of a column of NUMERIC affinity, which stores any kind of value:
/// each of them, or the one a CHECK keeps it to, under the name the column declares.
fn of_numeric_affinity(t: &Type) -> bool {
    matches!(t.kind, Kind::Union(_) | Kind::Integer(_) | Kind::Float(_) | Kind::String(_) | Kind::Bytes(_)) && t.label.as_deref().is_some_and(|declared| crate::structured::affinity(declared) == "NUMERIC")
}

/// Whether every value of the text `a` is one of the text `b`'s.
fn text_within(a: &StringType, b: &StringType) -> bool {
    let encoding = b.encoding.is_none() || a.encoding == b.encoding;
    let ill_formed = !a.ill_formed || b.ill_formed;
    let code_points = match (&a.code_points, &b.code_points) {
        (_, None) => true,
        (Some(a), Some(b)) => a.iter().all(|[lo, hi]| b.iter().any(|[blo, bhi]| lo >= blo && hi <= bhi)),
        (None, Some(_)) => false,
    };
    let size = match (&a.size, &b.size) {
        // A fixed length pads a shorter value, so it holds only the same fixed length's values.
        (Some(a), None) => a.exact.is_none(),
        (None, None) => true,
        (Some(a), Some(b)) if a.exact.is_some() || b.exact.is_some() => a.exact == b.exact && a.unit == b.unit,
        (Some(a), Some(b)) => {
            let (amin, amax) = (a.exact.or(a.min).unwrap_or(0), a.exact.or(a.max));
            let (bmin, bmax) = (b.exact.or(b.min).unwrap_or(0), b.exact.or(b.max));
            a.unit == b.unit && amin >= bmin && bmax.is_none_or(|bmax| amax.is_some_and(|amax| amax <= bmax))
        }
        (None, Some(_)) => false,
    };
    let pattern = b.pattern.is_none() || a.pattern == b.pattern;
    let media_type = b.media_type.is_none() || a.media_type == b.media_type;
    encoding && ill_formed && code_points && size && pattern && media_type
}

/// The least and the greatest value of an integer type, by its width and its bounds; a bound that
/// is no integer narrows nothing, or with `strict` leaves the range unknown, as does an end nothing
/// limits.
fn integer_range(i: &IntegerType, strict: bool) -> Option<(i128, i128)> {
    let (lo, hi) = integer_ends(i, strict)?;
    Some((lo?, hi?))
}

/// Each end of an integer type's values, `None` where nothing limits it ([`integer_range`]).
fn integer_ends(i: &IntegerType, strict: bool) -> Option<(Option<i128>, Option<i128>)> {
    // A width past an i128's reaches as far as an i128 does, and a width of none reaches no end
    // but a bound's, from 0 where it is unsigned.
    let (mut lo, mut hi) = match (i.bits, i.unsigned) {
        (None, unsigned) => (unsigned.then_some(0), None),
        (Some(bits), _) if bits >= 127 => (Some(i128::MIN), Some(i128::MAX)),
        (Some(bits), true) => (Some(0), Some((1i128 << bits) - 1)),
        (Some(bits), false) => (Some(-(1i128 << (bits - 1))), Some((1i128 << (bits - 1)) - 1)),
    };
    for (bound, low, exclusive) in [(&i.bounds.min, true, false), (&i.bounds.exclusive_min, true, true), (&i.bounds.max, false, false), (&i.bounds.exclusive_max, false, true)] {
        let Some(text) = bound else { continue };
        let Ok(n) = text.parse::<i128>() else {
            if strict {
                return None;
            }
            continue;
        };
        if low {
            let n = if exclusive { n.saturating_add(1) } else { n };
            lo = Some(lo.map_or(n, |lo| lo.max(n)));
        } else {
            let n = if exclusive { n.saturating_sub(1) } else { n };
            hi = Some(hi.map_or(n, |hi| hi.min(n)));
        }
    }
    Some((lo, hi))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lex;
    use crate::types::Field;

    fn apart(sql: &str, dialect: Dialect) -> Option<Apart> {
        let lexed = lex::lex(sql, dialect).unwrap();
        Apart::of(sql, &lexed, &vec![true; lexed.placeholders.len()])
    }

    #[test]
    fn each_later_use_is_a_parameter_of_its_own() {
        assert_eq!(apart("select :a, :b", Dialect::Postgres), None);
        let a = apart("select :a, :b, :a, :a_2, :a", Dialect::Postgres).unwrap();
        assert_eq!(a.sql, "select :a, :b, :a_3, :a_2, :a_4");
        assert_eq!(a.names, ["a", "b", "a_3", "a_2", "a_4"]);
        assert_eq!(apart("select $2, $1, $2", Dialect::Postgres).unwrap().sql, "select $2, $1, $3");
        // A bare `?` keeps its number when a later one is written past it.
        assert_eq!(apart("select ?, ?1, ?", Dialect::Sqlite).unwrap().sql, "select ?1, ?3, ?2");
        assert_eq!(apart("select @q, @q", Dialect::Sqlite).unwrap().sql, "select @q, @q_2");
        assert_eq!(apart("select @q, @q", Dialect::Sqlserver).unwrap().sql, "select @q, @q_2");
        assert_eq!(apart("select :auth.id, :auth.id::int", Dialect::Postgres).unwrap().sql, "select :auth.id, :auth.id_2::int");
        // Only the uses named apart are renamed, the first of the others keeping the name.
        let sql = "select :a, :a::int, :b, :a";
        let lexed = lex::lex(sql, Dialect::Postgres).unwrap();
        assert_eq!(Apart::of(sql, &lexed, &[false, true, false, false]).unwrap().sql, "select :a, :a_2::int, :b, :a");
        assert_eq!(Apart::of(sql, &lexed, &[true, true, false, false]).unwrap().sql, "select :a_2, :a_3::int, :b, :a");
        assert_eq!(Apart::of(sql, &lexed, &[false, false, true, false]), None);
    }

    #[test]
    fn a_renamed_use_takes_the_least_suffix_no_other_name_has() {
        // The least suffix from 2 that neither the author nor an earlier use took, searched for.
        fn searched(lexed: &Lexed) -> Vec<String> {
            let mut taken = lexed.params.clone();
            let mut seen: Vec<&String> = Vec::new();
            let mut out = Vec::new();
            for p in &lexed.placeholders {
                let name = if seen.contains(&&p.name) { (2..).map(|k| format!("{}_{k}", p.name)).find(|n| !taken.contains(n)).unwrap() } else { p.name.clone() };
                seen.push(&p.name);
                taken.push(name.clone());
                out.push(name);
            }
            out
        }
        let names = ["k", "k_2", "k_3", "k_3_2", "k_2_3", "k_2_2", "k_007", "k_0", "k_45", "k_x_3", "j", "j_2", "k_2_2_2"];
        let mut seed = 7u64;
        for n in [2, 3, 5, 8, 17, 40, 90] {
            for _ in 0..40 {
                let uses: Vec<&str> = (0..n)
                    .map(|_| {
                        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                        names[(seed >> 33) as usize % names.len()]
                    })
                    .collect();
                let sql = format!("select {}", uses.iter().map(|u| format!(":{u}")).collect::<Vec<_>>().join(", "));
                let lexed = lex::lex(&sql, Dialect::Postgres).unwrap();
                let expected = searched(&lexed);
                match apart(&sql, Dialect::Postgres) {
                    Some(a) => assert_eq!(a.names, expected, "{sql}"),
                    None => assert_eq!(expected, lexed.placeholders.iter().map(|p| p.name.clone()).collect::<Vec<_>>(), "{sql}"),
                }
            }
        }
    }

    /// The types two uses of one parameter agree on, or where they can't and the columns that keep them apart.
    fn agreed(uses: Vec<Param>) -> Result<Vec<Type>, (usize, String)> {
        let mut uses: Vec<(usize, Param)> = uses.into_iter().enumerate().collect();
        one_limit(&mut uses, &Type::string()).map(|()| uses.into_iter().map(|(_, p)| p.ty).collect())
    }

    #[test]
    fn a_parameter_written_to_two_columns_takes_the_values_both_admit() {
        let json = |schema: serde_json::Value| Type::json_schema_of(crate::schema_type::type_schema(&schema, &crate::schema_type::REYLO)).named("json");
        let any = || Type::json().named("json");
        let to = |column: &str, ty: Type| Param { stored: Some(column.into()), ..Param::new("doc", ty) };
        let status = json(serde_json::json!({"type": "object", "properties": {"status": {"enum": ["open"]}}, "required": ["status"]}));
        let count = json(serde_json::json!({"type": "object", "properties": {"n": {"type": "integer"}}, "required": ["n"]}));
        let both = json(serde_json::json!({"type": "object", "properties": {"status": {"enum": ["open"]}, "n": {"type": "integer"}}, "required": ["status", "n"]}));
        assert_eq!(agreed(vec![to("a.x", status.clone()), to("a.y", any())]), Ok(vec![status.clone(), status.clone()]));
        assert_eq!(agreed(vec![to("a.y", any()), to("a.x", status.clone()), to("a.z", count)]), Ok(vec![both.clone(), both.clone(), both]));
        assert_eq!(agreed(vec![to("a.x", any()), to("a.y", any())]), Ok(vec![any(), any()]));
        // Beside a use that reads it, any JSON: the read may keep a value the column refuses from being written.
        assert_eq!(agreed(vec![to("a.x", status.clone()), Param::new("doc", any())]), Ok(vec![any(), any()]));
        assert_eq!(agreed(vec![to("a.x", status.clone()), Param::new("doc", any()), to("a.y", any())]), Ok(vec![any(), any(), any()]));
        // A cast's schema is the author's, which no other use drops.
        let cast = Param { schema: Some(serde_json::json!({"type": "object"})), ..to("a.x", status.clone()) };
        assert_eq!(agreed(vec![cast, Param::new("doc", any())]), Ok(vec![status.clone(), any()]));
        // Beside a write a cast gives a schema of its own, the two are left to differ.
        let list = json(serde_json::json!({"type": "array"}));
        let cast = Param { schema: Some(serde_json::json!({"type": "array"})), ..to("a.x", list.clone()) };
        assert_eq!(agreed(vec![cast, to("a.x", status.clone())]), Ok(vec![list.clone(), any()]));
        // No value is an object and an array: the use that leaves none, and the columns up to it, each once.
        assert_eq!(agreed(vec![to("a.x", status.clone()), to("a.y", any()), to("a.x", status.clone()), to("a.z", list.clone())]), Err((3, "a.x and a.z, and no JSON value passes all their checks".into())));
        // A row's members agree one by one.
        let row = |ty: Type, table: Option<&str>| {
            let field = Field { name: "details".into(), ty, nullable: false, optional: false, default: None, comment: None, title: None, read_only: false, write_only: false, ext: None };
            let member = crate::api::Member { written: "json".into(), schema: None, pg_type: None };
            Param { stored: table.map(String::from), members: vec![member], ..Param::new("rows", Type::array(Slot::non_null(Type::structure(vec![field])))) }
        };
        let rows = |ty: Type| row(ty, None).ty;
        assert_eq!(agreed(vec![row(status.clone(), Some("a")), row(any(), Some("b"))]), Ok(vec![rows(status.clone()), rows(status.clone())]));
        assert_eq!(agreed(vec![row(status.clone(), Some("a")), row(any(), None)]), Ok(vec![rows(any()), rows(any())]));
        assert_eq!(agreed(vec![row(status, Some("a")), row(list, Some("b"))]), Err((1, "a.details and b.details, and no JSON value passes all their checks".into())));
    }

    #[test]
    fn a_parameter_written_to_two_listed_columns_takes_the_strings_of_both() {
        let list = |values: &[&str]| Type::one_of(Type::string().named("text"), values.iter().map(|v| v.to_string()).collect());
        let text = || Type::string().named("text");
        let to = |column: &str, ty: Type| Param { stored: Some(column.into()), ..Param::new("s", ty) };
        assert_eq!(agreed(vec![to("a.x", list(&["a", "b", "c"])), to("a.y", list(&["c", "d", "b"])), to("a.z", text())]), Ok(vec![list(&["b", "c"]); 3]));
        assert_eq!(agreed(vec![to("a.x", list(&["a", "b"])), to("a.y", list(&["b", "c"]))]), Ok(vec![list(&["b"]); 2]));
        assert_eq!(agreed(vec![to("a.x", list(&["a"])), to("a.y", list(&["b"]))]), Err((1, "a.x and a.y, and no string passes all their checks".into())));
        // Where each column takes null too, that is what they have in common.
        let nullable = |param: Param| Param { nullable: true, ..param };
        assert_eq!(agreed(vec![nullable(to("a.x", list(&["a"]))), nullable(to("a.y", list(&["b"])))]), Ok(vec![text(), text()]));
        assert_eq!(agreed(vec![nullable(to("a.x", list(&["a"]))), to("a.y", list(&["b"]))]), Err((1, "a.x and a.y, and no string passes all their checks".into())));
        // Lists meet whatever the sizes of their types.
        let sized = |max: u64, values: &[&str]| Type::one_of(Type::from(Kind::String(StringType { size: Some(Size::at_most(max)), ..StringType::default() })).named("varchar"), values.iter().map(|v| v.to_string()).collect());
        assert_eq!(agreed(vec![to("a.x", sized(24, &["a", "b"])), to("a.y", sized(12, &["b", "c"]))]), Ok(vec![sized(24, &["b"]); 2]));
        // Types that differ in more than their lists are left to be compared.
        assert_eq!(agreed(vec![to("a.x", list(&["a"])), to("a.n", Type::boolean())]), Ok(vec![list(&["a"]), Type::boolean()]));
        // Beside a test of it, any string, but where the statement as a whole binds it with a list.
        let tested = |bound: &Type| {
            let mut uses = vec![(0, to("a.x", list(&["a", "b"]))), (1, Param::new("s", text()))];
            one_limit(&mut uses, bound).map(|()| uses.into_iter().map(|(_, p)| p.ty).collect::<Vec<_>>())
        };
        assert_eq!(tested(&text()), Ok(vec![text(), text()]));
        assert_eq!(tested(&list(&["a", "b"])), Ok(vec![list(&["a", "b"]), text()]));
        // The list of a column a SELECT feeds is that parameter's where it is used once, and limits no other use.
        let selected = |bound: &Type, write: Param| {
            let mut uses = vec![(0, write), (1, Param::new("s", list(&["b", "c"])))];
            one_limit(&mut uses, bound).map(|()| uses.into_iter().map(|(_, p)| p.ty).collect::<Vec<_>>())
        };
        assert_eq!(selected(&text(), Param::new("s", list(&["a", "b"]))), Ok(vec![text(), text()]));
        assert_eq!(selected(&text(), to("a.x", text())), Ok(vec![text(), text()]));
        assert_eq!(selected(&list(&["a", "b"]), to("a.x", list(&["a", "b"]))), Ok(vec![list(&["a", "b"]), text()]));
        // An array's elements are listed as a string is, and never NULL.
        let array = |element: Slot| Type::array(element);
        let (tags, any) = (array(Slot::non_null(list(&["a", "b"]))), array(Slot { nullable: true, ..Slot::non_null(text()) }));
        let row = |ty: &Type, table: Option<&str>| {
            let field = Field { name: "tags".into(), ty: ty.clone(), nullable: false, optional: false, default: None, comment: None, title: None, read_only: false, write_only: false, ext: None };
            let member = crate::api::Member { written: "text[]".into(), schema: None, pg_type: None };
            Param { stored: table.map(String::from), members: vec![member], ..Param::new("rows", Type::array(Slot::non_null(Type::structure(vec![field])))) }
        };
        assert_eq!(agreed(vec![row(&tags, Some("a")), row(&any, Some("b"))]), Ok(vec![row(&tags, None).ty; 2]));
        assert_eq!(agreed(vec![row(&tags, Some("a")), row(&any, None)]), Ok(vec![row(&any, None).ty; 2]));
        // A test the database types with the write has its type, and keeps it.
        let mut uses = vec![(0, to("a.t", tags.clone())), (1, Param::new("s", tags.clone()))];
        assert_eq!(one_limit(&mut uses, &tags).map(|()| uses.into_iter().map(|(_, p)| p.ty).collect::<Vec<_>>()), Ok(vec![tags.clone(); 2]));
        // A SET's labels are its type's, whatever uses it has.
        let set = Type::new(Kind::Array(ArrayType { distinct: true, ..ArrayType::of(Slot::non_null(list(&["a", "b"]))) })).named("set");
        assert_eq!(agreed(vec![row(&set, None), row(&set, None)]), Ok(vec![row(&set, None).ty; 2]));
        // An empty one is in every list.
        let (other, strings) = (array(Slot::non_null(list(&["c"]))), array(Slot::non_null(text())));
        assert_eq!(agreed(vec![row(&tags, Some("a")), row(&other, Some("b"))]), Ok(vec![row(&strings, None).ty; 2]));
    }

    #[test]
    fn a_type_is_within_another_whose_values_hold_all_of_its() {
        use crate::types::{EnumType, EnumValue, Size};
        let text = |size: Option<u64>| Type::from(Kind::String(StringType { code_points: Some(vec![[1, 1114111]]), size: size.map(Size::at_most), ..StringType::default() }));
        let int = |bits: u32| Type::from(Kind::Integer(IntegerType { bits: Some(bits), ..IntegerType::default() }));
        assert!(within(&text(Some(10)), &text(None)) && !within(&text(None), &text(Some(10))));
        assert!(within(&text(Some(10)), &text(Some(20))) && !within(&text(Some(20)), &text(Some(10))));
        let bytes = |size: Option<Size>| Type::from(Kind::Bytes(crate::types::BytesType { size, ..Default::default() }));
        let (any, sixteen, four) = (bytes(None), bytes(Some(Size::at_most(16))), bytes(Some(Size::exact(4))));
        assert!(within(&sixteen, &any) && within(&four, &any) && within(&four, &sixteen));
        assert!(!within(&any, &sixteen) && !within(&sixteen, &four) && !within(&four, &bytes(Some(Size::at_most(3)))));
        assert!(within(&int(32), &int(64)) && !within(&int(64), &int(16)));
        // An integer read as a decimal is rounded where it is written to an integer column.
        assert!(!within(&int(32), &Type::from(Kind::Decimal(Default::default()))));
        // A decimal's digits on each side of its point, and any sized one inside one of any size.
        let within_sized = |a: &Type, b: &Type| sized_within(&Param::new("v", a.clone()), &Param::new("v", b.clone()));
        let decimal = |p: u32, s: i32| Type::decimal(Default::default()).with_scale(p, s);
        let plain = Type::decimal(Default::default());
        assert!(within_sized(&decimal(12, 2), &plain) && !within_sized(&plain, &decimal(12, 2)));
        assert!(within_sized(&decimal(12, 2), &decimal(14, 4)) && !within_sized(&decimal(12, 2), &decimal(13, 4)) && !within_sized(&decimal(14, 4), &decimal(12, 2)));
        // On SQLite, a REAL the statement computes beside a cast to NUMERIC and a column of any kind of
        // value, in the one direction that loses nothing.
        let real = Type::from(Kind::Float(crate::types::FloatType { exponent_bits: 11, mantissa_bits: 52, infinity: true, ..Default::default() }));
        let cast = crate::structured::sqlite_number();
        let column = Type::union(vec![int(64), real.clone(), Type::string(), Type::bytes()]).named("NUMERIC");
        let stores = |a: &Type, b: &Type| one_storage(a, b, Dialect::Sqlite);
        assert!(stores(&real, &cast) && stores(&real, &column) && stores(&cast, &column));
        assert!(!stores(&cast, &real) && !stores(&column, &real) && !stores(&column, &cast));
        // A code of digits is no number: read as a NUMERIC column's, it would lose its leading zeros.
        let code = Type::union(vec![Type::string(), Type::bytes()]).named("TEXT");
        assert!(!stores(&code, &column) && !stores(&Type::string(), &column));
        // Never in place of a wider one a use is cast to.
        let cast = Param { cast: Some("decimal(14,4)".into()), ..Param::new("v", decimal(14, 4)) };
        assert!(!sized_within(&Param::new("v", decimal(12, 2)), &cast) && sized_within(&cast, &Param::new("v", plain)));
        // A cast to single precision beside a double, which holds each of its values: the caller asked for one.
        let (single, double) = (Type::single(), Type::double());
        let asked = Param { cast: Some("real".into()), ..Param::new("v", single.clone()) };
        assert!(sized_within(&asked, &Param::new("v", double.clone())) && !sized_within(&Param::new("v", double.clone()), &asked));
        assert!(!within_sized(&single, &double) && !within_sized(&double, &single));
        // A time's after its seconds, its latest moment cut to them, but for a step of no decimal digit.
        let at = |tick: &str| Type::from(Kind::DateTime(crate::types::DateTimeType { tick: Some(tick.into()), bounds: crate::types::Bounds::between("0000-01-01T00:00:00", "9999-12-31T23:59:59.999999"), ..Default::default() }));
        let span = |digits: u32| Type::from(Kind::Duration(crate::types::DurationType { max: Some("PT838H59M59S".into()), tick: None, infinity: false })).with_digits(digits);
        assert!(within_sized(&at("1/1000000").with_digits(3), &at("1/1000000")) && !within_sized(&at("1/1000000"), &at("1/1000000").with_digits(3)));
        assert!(within_sized(&span(0), &span(6)) && !within_sized(&span(6), &span(0)) && !within_sized(&at("1/300"), &at("1/1000000")) && !within_sized(&span(0), &at("1/1000000")));
        // An integer of no stated width holds any whole number: every width's, and none of its
        // own fits one.
        let any = Type::from(Kind::Integer(IntegerType::default()));
        assert!(within(&int(64), &any) && !within(&any, &int(128)) && !within(&any, &int(64)));
        // A fixed length pads a shorter value.
        let fixed = |n: u64| Type::from(Kind::String(StringType { code_points: Some(vec![[1, 1114111]]), size: Some(Size::exact(n)), ..StringType::default() }));
        assert!(within(&fixed(10), &fixed(10)) && !within(&fixed(10), &text(Some(50))) && !within(&fixed(10), &text(None)));
        let mood = Type::from(Kind::Enum(EnumType { ty: Box::new(text(None)), values: vec![EnumValue::from("sad".to_string()), EnumValue::from("happy".to_string())] }));
        assert!(within(&mood, &text(None)) && !within(&mood, &text(Some(3))) && !within(&text(None), &mood));
        // Another enum holds it only with every label; patterned or JSON text never.
        let action = Type::from(Kind::Literal(EnumType { ty: Box::new(text(None)), values: vec![EnumValue::from("sad".to_string())] }));
        assert!(within(&action, &mood) && !within(&mood, &action));
        let slug = Type::from(Kind::String(StringType { pattern: Some("^[a-z]+$".into()), ..StringType::default() }));
        assert!(!within(&mood, &slug) && !within(&mood, &Type::json()));
        // SQLite's text names its encoding, as the strings a CHECK lists of it do.
        let utf8 = Type::from(Kind::String(StringType { encoding: Some("UTF-8".into()), ill_formed: true, ..StringType::default() }));
        let status = Type::one_of(utf8.clone(), vec!["open".into(), "paid".into()]);
        assert!(within(&status, &utf8) && !within(&utf8, &status));
        // Bound as the statement binds it, with the narrowest's values.
        let labeled = |t: Type, l: &str| Type { label: Some(l.into()), ..t };
        assert_eq!(bound_as(&labeled(text(Some(20)), "varchar"), &labeled(text(None), "text"), Dialect::Postgres), Some(labeled(text(Some(20)), "text")));
        let wide = bound_as(&labeled(int(32), "int4"), &labeled(int(64), "int8"), Dialect::Sqlserver).unwrap();
        assert_eq!(wide.label.as_deref(), Some("int8"));
        assert!(matches!(&wide.kind, Kind::Integer(i) if i.bits == Some(64) && i.bounds.min.as_deref() == Some("-2147483648") && i.bounds.max.as_deref() == Some("2147483647")));
        assert_eq!(bound_as(&mood, &labeled(text(None), "text"), Dialect::Postgres), None);
        // SQL Server declares the length it binds.
        assert_eq!(bound_as(&labeled(text(Some(20)), "nvarchar"), &labeled(text(None), "nvarchar"), Dialect::Sqlserver), None);
        assert_eq!(bound_as(&mood, &Type::unknown(), Dialect::Postgres), Some(mood.clone()));
        assert!(!within(&int(32), &text(None)) && !within(&text(None), &int(32)));
        assert!(within(&int(32), &Type::unknown()) && !within(&Type::unknown(), &int(32)));
    }

    #[test]
    fn a_place_apart_is_the_same_place_in_the_authors_text() {
        let sql = "select :a, :b, :a = 1, :a";
        let a = apart(sql, Dialect::Postgres).unwrap();
        // The second `:a`, its `= 1`, and the third.
        let second = a.sql.find(":a_2").unwrap();
        assert_eq!(a.to_author(second, second + 4), (15, 17));
        assert_eq!(a.to_author(second + 5, second + 8), (18, 21));
        let third = a.sql.find(":a_3").unwrap();
        assert_eq!(a.to_author(third, a.sql.len()), (23, 25));
        assert_eq!(a.to_author(0, a.sql.len()), (0, sql.len()));
        // A message names each use as the author wrote it, and leaves a longer name alone.
        assert_eq!(a.authored("group by :a_2 and :a_3, :a_20, :a_2.x", sql), "group by :a and :a, :a_20, :a_2.x");
        assert_eq!(a.authored("it is :a_3.", sql), "it is :a.");
    }
}
