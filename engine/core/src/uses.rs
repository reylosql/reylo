//! A parameter written more than once. Each use is typed as a parameter written once is: by its
//! cast where it has one, and otherwise by the database. Every use must come out with the same
//! type and the same nullability, and where one differs from the first, the statement is refused
//! at it, with the cast that makes them agree. Nothing is picked: no use's type is taken over
//! another's, no union is made of them, and the statement is not rewritten. A repeated `:name`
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

use crate::analysis::{bare, diag};
use crate::api::{Analysis, Describe, Diagnostic, Param};
use crate::dialect::Dialect;
use crate::host::{Host, Lazy};
use crate::lex::{Lexed, Style};
use crate::types::Type;

/// The diagnostic code of a use of a parameter that differs from its first use.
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
/// does, and otherwise, where every use of each agrees with its first, with each parameter as its
/// uses type it.
pub fn analyze<D: Describe>(sql: &str, dialect: Dialect, host: &Host<'_, D>, typing: Typing, analyze: &dyn Fn(&str) -> Lazy<Analysis>) -> Lazy<Analysis> {
    let Some(text) = crate::structured::reading(sql, dialect, host)? else { return analyze(sql) };
    let Ok(lexed) = crate::structured::read_as(sql, dialect, text) else { return analyze(sql) };
    // The uses typed on their own, in text order: every use where the database types each apart,
    // and where it types them as one, those whose place converts the value. The others stay one
    // parameter in the statement apart too, which keeps it the statement the database prepares.
    let converting: Vec<bool> = match &typing {
        Typing::Apart => vec![true; lexed.placeholders.len()],
        Typing::Shared(at) => {
            let rewritten = crate::lex::rewrite(sql, &lexed, dialect.binds());
            match at(&rewritten.sql) {
                Some(at) => rewritten.spans.iter().map(|&(_, _, start, _)| at.contains(&start)).collect(),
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
        let mut taken: Vec<String> = lexed.params.clone();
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
                (true, false) => (2..).map(|k| format!("{}_{k}", p.name)).find(|n| !taken.contains(n)).expect("a free name"),
            };
            taken.push(name.clone());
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
    let own = |k: usize| each.params.iter().find(|p| p.name == apart.names[k]);
    let mut differ = Vec::new();
    let mut params = whole.params.clone();
    for (name, uses) in grouped(lexed) {
        let Some(param) = params.iter_mut().find(|p| &p.name == name) else { continue };
        // Each use as a parameter written there once would be: its type, whether it takes null,
        // and a typed JSON parameter's schema and whether it may be left out. A use typed with the
        // others takes their one type, and no null.
        let typed: Vec<Option<Param>> = uses.iter().map(|&k| if converting[k] { own(k).cloned() } else { Some(Param { nullable: false, ..param.clone() }) }).collect();
        let Some(first) = typed[0].clone() else { continue };
        let first_ty = &first.ty;
        for (&k, use_) in uses.iter().zip(&typed).skip(1) {
            let Some(here) = use_ else { continue };
            let (ty, p) = (&here.ty, &lexed.placeholders[k]);
            let written = &sql[p.start..p.end];
            if !same(ty, first_ty) {
                // A cast to one of the types makes the uses agree where their names tell them apart;
                // two types of one kind and name differ in what the name leaves out, as a size,
                // which a cast may not carry (MySQL's text casts are the bare placeholder). Reading
                // the value once in a `with` makes them one use either way.
                let with = "select it once in a with and read it from there";
                let labels: Vec<&String> = [&ty.label, &first_ty.label].into_iter().flatten().collect();
                let fix = match labels.as_slice() {
                    [a, b] if a != b => format!("cast each use to one type, as in {written}::{a} or {written}::{b}, or {with}"),
                    [a] => format!("cast each use to one type, as in {written}::{a}, or {with}"),
                    _ if std::mem::discriminant(&ty.kind) != std::mem::discriminant(&first_ty.kind) => format!("cast each use to one type, or {with}"),
                    _ => with.to_string(),
                };
                differ.push(diag(format!("The parameter {written} is {} here and {} at its first use: {fix}.", ty.short(), first_ty.short()), p.start, p.end - p.start, CODE));
            } else if here.schema != first.schema || here.optional != first.optional {
                differ.push(diag(format!("The parameter {written} is checked against another JSON Schema here than at its first use: write one schema at each use, or {}.", "select it once in a with and read it from there"), p.start, p.end - p.start, CODE));
            } else if here.nullable != first.nullable {
                // Either way makes them agree, unless the use made nullable is written to a column
                // that refuses null, which only the other way avoids.
                let (nullable, alone) = match &first_ty.label {
                    Some(label) => (format!(", as in {written}::nullable({label})"), format!(", as in {written}::{label}")),
                    None => (String::new(), String::new()),
                };
                let message = if first.nullable {
                    format!("The parameter {written} takes null at its first use and not here: cast it here to nullable(…){nullable}, or its first use to its type alone.")
                } else {
                    format!("The parameter {written} takes null here and not at its first use: cast it here to its type alone{alone}, or its first use to nullable(…).")
                };
                differ.push(diag(message, p.start, p.end - p.start, CODE));
            }
        }
        param.nullable = first.nullable;
        if matches!(typing, Typing::Apart) {
            // The first use's parameter, with what any use adds: the comment of a column it is
            // written to, and a cast the run time checks the value against.
            let mut first = first.clone();
            for here in typed[1..].iter().flatten() {
                first.comment = first.comment.or_else(|| here.comment.clone());
                first.cast = first.cast.or_else(|| here.cast.clone());
            }
            *param = Param { name: param.name.clone(), ..first };
        }
    }
    if !differ.is_empty() {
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

/// Each parameter written more than once, with its uses' indexes in [`Lexed::placeholders`].
fn grouped(lexed: &Lexed) -> Vec<(&String, Vec<usize>)> {
    let mut out: Vec<(&String, Vec<usize>)> = Vec::new();
    for (k, p) in lexed.placeholders.iter().enumerate() {
        match out.iter_mut().find(|(name, _)| *name == &p.name) {
            Some((_, uses)) => uses.push(k),
            None => out.push((&p.name, vec![k])),
        }
    }
    out.retain(|(_, uses)| uses.len() > 1);
    out
}

/// Whether two types are one, whatever their documentation says.
fn same(a: &Type, b: &Type) -> bool {
    a.kind == b.kind && a.label == b.label
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lex;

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
