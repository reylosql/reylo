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
    /// type the database gives the parameter. The function names, by number, the `$n` of a
    /// statement as the database runs it whose place converts the value.
    Shared(&'a dyn Fn(&str) -> Vec<usize>),
}

/// The analysis of `sql`, whose parameters may repeat: what `analyze` answers for it where none
/// does, and otherwise, where every use of each agrees with its first, with each parameter as its
/// uses type it.
pub fn analyze<D: Describe>(sql: &str, dialect: Dialect, host: &Host<'_, D>, typing: Typing, analyze: &dyn Fn(&str) -> Lazy<Analysis>) -> Lazy<Analysis> {
    let Some(text) = crate::structured::reading(sql, dialect, host)? else { return analyze(sql) };
    let Some(apart) = crate::structured::read_as(sql, dialect, text).ok().and_then(|lexed| Apart::of(sql, &lexed).map(|apart| (lexed, apart))) else { return analyze(sql) };
    let (lexed, apart) = apart;
    // Both in one round.
    let (each, whole) = (analyze(&apart.sql), analyze(sql));
    let (each, whole) = (each?, whole?);
    Some(merged(sql, &lexed, dialect, &apart, each, whole, &typing))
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
    /// `None` where no parameter is written more than once. A later use of a name takes the name
    /// with `_2`, `_3`… after it, one no other parameter has; a positional statement writes every
    /// placeholder with its number, so that a bare `?` keeps its number, and a later use takes the
    /// next number past the largest.
    pub fn of(sql: &str, lexed: &Lexed) -> Option<Apart> {
        if lexed.placeholders.len() == lexed.params.len() {
            return None;
        }
        let positional = lexed.style == Style::Positional;
        let mut taken: Vec<String> = lexed.params.clone();
        let mut next = lexed.params.iter().filter_map(|n| n.parse::<usize>().ok()).max().unwrap_or(0) + 1;
        let (mut out, mut names, mut spans, mut last) = (String::with_capacity(sql.len() + 16), Vec::new(), Vec::new(), 0);
        let mut first: Vec<&str> = Vec::new();
        for p in &lexed.placeholders {
            let written = &sql[p.start..p.end];
            let again = first.contains(&p.name.as_str());
            if !again {
                first.push(&p.name);
            }
            let name = match (again, positional) {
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
/// error at its place.
fn merged(sql: &str, lexed: &Lexed, dialect: Dialect, apart: &Apart, each: Analysis, whole: Analysis, typing: &Typing) -> Analysis {
    // The names in `apart.sql` of the uses whose place converts the value, where the database types
    // every use as one.
    let converted: Option<Vec<&String>> = match typing {
        Typing::Apart => None,
        Typing::Shared(under) => Some(under(&each.rewritten.sql).into_iter().filter_map(|n| each.rewritten.order.get(n.wrapping_sub(1))).collect()),
    };
    let own = |k: usize| each.params.iter().find(|p| p.name == apart.names[k]);
    let mut differ = Vec::new();
    let mut params = whole.params.clone();
    for (name, uses) in grouped(lexed) {
        let Some(param) = params.iter_mut().find(|p| &p.name == name) else { continue };
        // Each use's type and nullability, as a parameter written there once would have them.
        let typed: Vec<Option<(Type, bool)>> = uses
            .iter()
            .map(|&k| {
                let p = own(k)?;
                let ty = match &converted {
                    Some(converted) if !converted.contains(&&apart.names[k]) => param.ty.clone(),
                    _ => p.ty.clone(),
                };
                Some((ty, p.nullable))
            })
            .collect();
        let Some((first_ty, first_null)) = typed[0].clone() else { continue };
        for (&k, use_) in uses.iter().zip(&typed).skip(1) {
            let Some((ty, null)) = use_ else { continue };
            let p = &lexed.placeholders[k];
            let written = &sql[p.start..p.end];
            if !same(ty, &first_ty) {
                // A cast to one of the types makes the uses agree where their names tell them apart;
                // two types of one kind and name differ in what the name leaves out, as a size,
                // which a cast may not carry (MySQL's text casts are the bare placeholder). Reading
                // the value once in a `with` makes them one use either way.
                let with = "select it once in a with and read it from there";
                let labels: Vec<&String> = [&ty.label, &first_ty.label].into_iter().flatten().collect();
                let fix = match labels.as_slice() {
                    [a, b] if a != b => format!("cast each use to one type, as in {written}::{a} or {written}::{b}, or {with}"),
                    [a] if std::mem::discriminant(&ty.kind) != std::mem::discriminant(&first_ty.kind) => format!("cast each use to one type, as in {written}::{a}, or {with}"),
                    _ if std::mem::discriminant(&ty.kind) != std::mem::discriminant(&first_ty.kind) => format!("cast each use to one type, or {with}"),
                    _ => with.to_string(),
                };
                differ.push(diag(format!("The parameter {written} is {} here and {} at its first use: {fix}.", ty.short(), first_ty.short()), p.start, p.end - p.start, CODE));
            } else if *null != first_null {
                // Either way makes them agree, unless the use made nullable is written to a column
                // that refuses null, which only the other way avoids.
                let (nullable, alone) = match &first_ty.label {
                    Some(label) => (format!(", as in {written}::nullable({label})"), format!(", as in {written}::{label}")),
                    None => (String::new(), String::new()),
                };
                let message = if first_null {
                    format!("The parameter {written} takes null at its first use and not here: cast it here to nullable(…){nullable}, or its first use to its type alone.")
                } else {
                    format!("The parameter {written} takes null here and not at its first use: cast it here to its type alone{alone}, or its first use to nullable(…).")
                };
                differ.push(diag(message, p.start, p.end - p.start, CODE));
            }
        }
        param.nullable = first_null;
        if matches!(typing, Typing::Apart) {
            // The first use's parameter, with what any use adds: the comment of a column it is
            // written to, and a cast the run time checks the value against.
            let mut first = own(uses[0]).cloned().unwrap_or_else(|| param.clone());
            for &k in &uses[1..] {
                if let Some(p) = own(k) {
                    first.comment = first.comment.or_else(|| p.comment.clone());
                    first.cast = first.cast.or_else(|| p.cast.clone());
                }
            }
            *param = Param { name: param.name.clone(), ..first };
        }
    }
    if !differ.is_empty() {
        return bare(sql, lexed, dialect, differ);
    }
    let diagnostics = match typing {
        // The statement the database types is the one apart, whose checks place each error at its
        // use.
        Typing::Apart => {
            let mut out: Vec<Diagnostic> = Vec::new();
            for d in &each.diagnostics {
                let (start, end) = apart.to_author(d.start, d.start + d.length);
                let d = Diagnostic { start, length: end.saturating_sub(start).max(1), message: apart.authored(&d.message, sql), ..d.clone() };
                if !out.contains(&d) {
                    out.push(d);
                }
            }
            // And what only the statement as it runs reports, which places an error by its name.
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
        Apart::of(sql, &lex::lex(sql, dialect).unwrap())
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
