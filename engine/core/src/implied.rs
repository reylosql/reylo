//! The columns a table's CHECKs hold to a value in the rows a statement reads: the rule every
//! database shares. And the lists a CHECK keeps a column to ([`Condition::lists`]), and whether a
//! statement's rows are all ones a partial unique index holds ([`implied`]), and which values of a
//! column's list they may hold ([`passing`]).
//!
//! A row passes a CHECK that is TRUE or NULL. So a column holds a value in every row for which the
//! CHECK would be FALSE were it NULL: `name`, by `check (kind <> 'service' or name is not null)`,
//! where the WHERE keeps `kind = 'service'` alone. An engine reads a CHECK, as its server prints
//! it, and the tests every row it returns passed into the same [`Condition`], of two tests of one
//! column each, and [`held`] supposes each column NULL in turn. Nothing here evaluates an
//! expression: whatever else a CHECK holds is [`Condition::Other`], which is never known.

use crate::literal::{canonical_number, Literal};

/// A CHECK, a partial index's WHERE, or a test a statement makes of a row, as far as it tests one
/// column at a time.
#[derive(Debug, Clone, PartialEq)]
pub enum Condition {
    All(Vec<Condition>),
    Any(Vec<Condition>),
    Not(Box<Condition>),
    /// Two conditions compared with `=`: `(kind = 'service') = (name is not null)`.
    Same(Box<Condition>, Box<Condition>),
    /// The column, a number, is 1 where the condition is TRUE and 0 where it is FALSE: `active =
    /// (note is not null)`, where a database has no booleans of its own.
    Flag(String, Box<Condition>),
    /// The column is NULL.
    Null(String),
    /// The column equals one of these literals, under its own collation. An engine reads one only
    /// where the column's type compares with each literal as it is written: a string with a string,
    /// a whole number with an integer. `true` or `false` of a number is each value the database takes
    /// for it.
    OneOf(String, Vec<Literal>),
    Other,
}

use Condition::*;

impl Condition {
    /// A NOT, which of a boolean column is the column's other value.
    pub fn not(of: Condition) -> Condition {
        match of {
            Not(of) => *of,
            OneOf(column, values) if matches!(values[..], [Literal::Boolean(_)]) => OneOf(column, values.into_iter().map(|v| if v == Literal::Boolean(true) { Literal::Boolean(false) } else { Literal::Boolean(true) }).collect()),
            of => Not(Box::new(of)),
        }
    }

    /// The condition is FALSE or NULL, as each WHEN before the branch a CASE takes was: it is not TRUE,
    /// which a NOT, NULL where the condition is, does not say.
    pub fn untrue(of: Condition) -> Condition {
        match of {
            All(of) => Condition::any(of.into_iter().map(Condition::untrue).collect()),
            Any(of) => All(of.into_iter().map(Condition::untrue).collect()),
            Null(_) => Condition::not(of),
            Not(of) if matches!(*of, Null(_)) => *of,
            Other => Other,
            // An AND of one is TRUE or not, and never a test of its column for NULL.
            of => Not(Box::new(All(vec![of]))),
        }
    }

    /// The column holds a value, as a test that keeps no row where it is NULL says.
    pub fn holds(column: impl Into<String>) -> Condition {
        Condition::not(Null(column.into()))
    }

    /// An OR, with the arms of each OR in it. Equalities of one column are one test of it, wherever
    /// they stand among the arms, as a server that has no IN prints a list.
    pub fn any(of: Vec<Condition>) -> Condition {
        let mut of = of.into_iter();
        // A parser nests `a or b or c` in its first arm, which is read already.
        let mut arms = match of.next() {
            Some(Any(arms)) => arms,
            first => first.into_iter().collect(),
        };
        let each = of.flat_map(|arm| match arm {
            Any(arms) => arms,
            arm => vec![arm],
        });
        for arm in each {
            let list = match &arm {
                OneOf(column, _) => arms.iter().position(|known| matches!(known, OneOf(of, _) if of == column)),
                _ => None,
            };
            match (list, arm) {
                (Some(at), OneOf(_, values)) => {
                    if let OneOf(_, found) = &mut arms[at] {
                        found.extend(values);
                    }
                }
                (_, arm) => arms.push(arm),
            }
        }
        if arms.len() == 1 { arms.remove(0) } else { Any(arms) }
    }

    /// The column equals one of `values`, which none is where there are none: `not in ()` is TRUE of
    /// NULL.
    pub fn one_of(column: impl Into<String>, values: Vec<Literal>) -> Condition {
        if values.is_empty() { Other } else { OneOf(column.into(), values) }
    }

    /// Two conditions compared with `=`, each with the column it is where it is a number taken as a
    /// truth value, as a database with no booleans reads one. Such a column equals a condition where
    /// it is 1 or 0 as the condition is TRUE or FALSE (`active = (note is not null)`), and another
    /// such column as a number, which says nothing of either's truth.
    pub fn same(left: (Condition, Option<String>), right: (Condition, Option<String>)) -> Condition {
        match (left, right) {
            ((Other, _), _) | (_, (Other, _)) | ((_, Some(_)), (_, Some(_))) => Other,
            ((_, Some(column)), (of, None)) | ((of, None), (_, Some(column))) => Flag(column, Box::new(of)),
            ((left, None), (right, None)) => Same(Box::new(left), Box::new(right)),
        }
    }

    /// Whether the condition is TRUE or FALSE in a row of which every one of `facts` is TRUE and
    /// the column `null`, if one is given, is NULL; `None` where it may be either, or NULL.
    fn known(&self, facts: &[&Condition], null: Option<&str>) -> Option<bool> {
        #[cfg(test)]
        tests::VISITED.with(|n| n.set(n.get() + 1));
        let known = |c: &Condition| c.known(facts, null);
        match self {
            All(of) | Any(of) => {
                // What one of the conditions settles the whole as, and otherwise what all of them do.
                let settles = matches!(self, Any(_));
                let mut decided = Some(!settles);
                for c in of {
                    match known(c) {
                        Some(v) if v == settles => return Some(settles),
                        Some(_) => {}
                        None => decided = None,
                    }
                }
                decided
            }
            Not(of) => known(of).map(|v| !v),
            Same(a, b) => Some(known(a)? == known(b)?),
            Flag(column, of) => {
                let one = known(of)?;
                known(&OneOf(column.clone(), vec![Literal::Number(if one { "1" } else { "0" }.into())]))
            }
            Null(column) if null == Some(column.as_str()) => Some(true),
            Null(column) => facts.iter().find_map(|fact| match fact {
                Not(of) if **of == *self => Some(false),
                // No comparison of a NULL is TRUE.
                OneOf(of, _) if of == column => Some(false),
                Not(of) if matches!(&**of, OneOf(of, _) if of == column) => Some(false),
                fact => (*fact == self).then_some(true),
            }),
            OneOf(column, values) => facts.iter().find_map(|fact| match fact {
                OneOf(of, kept) if of == column && kept.iter().all(|k| values.iter().any(|v| within(k, v))) => Some(true),
                OneOf(of, kept) if of == column && kept.iter().all(|k| values.iter().all(|v| differ(k, v))) => Some(false),
                Not(out) => matches!(&**out, OneOf(of, out) if of == column && values.iter().all(|v| out.iter().any(|o| within(v, o)))).then_some(false),
                _ => None,
            }),
            Other => None,
        }
    }

    /// The lists the condition keeps a column to, each with the column's name: a test of the column,
    /// each of an AND, or one beside its own `is null` under an OR, which only lets NULL through as well.
    pub fn lists(&self) -> Vec<(&str, &[Literal])> {
        match self {
            OneOf(column, values) => vec![(column, values)],
            All(of) => of.iter().flat_map(Condition::lists).collect(),
            Any(of) => match of.as_slice() {
                [Null(null), list] | [list, Null(null)] => list.lists().into_iter().filter(|(column, _)| column == null).collect(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// The columns the condition tests for NULL.
    fn tested<'c>(&'c self, out: &mut Vec<&'c str>) {
        match self {
            All(of) | Any(of) => of.iter().for_each(|c| c.tested(out)),
            Not(of) | Flag(_, of) => of.tested(out),
            Same(a, b) => [a, b].iter().for_each(|c| c.tested(out)),
            Null(column) if !out.contains(&column.as_str()) => out.push(column),
            _ => {}
        }
    }
}

/// Whether every value a literal stands for is one another does: the same string or number, however the
/// number is written, or a number of a truth value's.
fn within(a: &Literal, b: &Literal) -> bool {
    match (a, b) {
        (Literal::Number(a), Literal::Number(b)) => same(a, b) == Some(true),
        (Literal::Number(n), Literal::Boolean(truth)) => same(n, "0").is_some_and(|zero| zero != *truth),
        _ => a == b,
    }
}

/// Whether two literals are two values of a column that compares with both: numbers that differ, or
/// printable ASCII strings that differ past their case and the spaces they end in, which a `char` and
/// a padding collation ignore. An engine reads a string only beside a column whose collation takes
/// no other two for one, as one of a language's own may (Lithuanian `ch` and `c`, Latin `i` and `j`).
fn differ(a: &Literal, b: &Literal) -> bool {
    let printable = |text: &str| text.bytes().all(|b| (b' '..=b'~').contains(&b));
    match (a, b) {
        (Literal::Text(a), Literal::Text(b)) => !a.trim_end_matches(' ').eq_ignore_ascii_case(b.trim_end_matches(' ')) && printable(a) && printable(b),
        (Literal::Number(a), Literal::Number(b)) => same(a, b) == Some(false),
        (Literal::Boolean(a), Literal::Boolean(b)) => a != b,
        (Literal::Number(n), Literal::Boolean(truth)) | (Literal::Boolean(truth), Literal::Number(n)) => same(n, "0").is_some_and(|zero| zero == *truth),
        _ => false,
    }
}

/// Whether two numbers are one, where their digits say: a fraction or an exponent may be a double's,
/// which past fifteen digits is the number nearest them.
fn same(a: &str, b: &str) -> Option<bool> {
    // A whole number as a server prints it, of which another text is another.
    let whole = |n: &str| {
        let digits = n.strip_prefix('-').unwrap_or(n);
        (digits.bytes().all(|b| b.is_ascii_digit()) && !digits.is_empty() && !digits.starts_with('0')) || n == "0"
    };
    if a == b || whole(a) && whole(b) {
        return Some(a == b);
    }
    let exact = |n: &str| canonical_number(n).filter(|canonical| whole(n) || !n.contains(['.', 'e', 'E']) || canonical.trim_start_matches('-').replace('.', "").trim_matches('0').len() <= 15);
    Some(exact(a)? == exact(b)?)
}

/// The columns a table's CHECKs hold to a value in each of its rows of which every one of `facts`,
/// the tests a statement makes of that row, is TRUE. Where the row may be one of NULLs that an outer
/// join adds (`outer`), which no CHECK tested, some fact must be none of such a row's.
pub fn held(checks: &[Condition], facts: &[Condition], outer: bool) -> Vec<String> {
    let facts = &tests(facts)[..];
    let mut out: Vec<String> = Vec::new();
    if outer && !facts.iter().any(|fact| matches!(fact, OneOf(..)) || matches!(fact, Not(of) if matches!(**of, Null(_) | OneOf(..)))) {
        return out;
    }
    for check in checks {
        let mut columns = Vec::new();
        check.tested(&mut columns);
        out.extend(columns.into_iter().filter(|c| check.known(facts, Some(c)) == Some(false)).map(String::from));
    }
    out.sort();
    out.dedup();
    out
}

/// Whether `condition` is TRUE of each row of which every one of `facts` is. A partial unique index
/// tells apart the rows its condition is TRUE of, so it is a key of the rows a statement reads where
/// the tests they passed imply it.
pub fn implied(condition: &Condition, facts: &[Condition]) -> bool {
    condition.known(&tests(facts), None) == Some(true)
}

/// The values the CHECKs of a table list for each of its columns, each value in every list of its
/// column that `takes`: a list the engine says is one of values the column holds as they are written.
pub fn listed<'c>(checks: &'c [Condition], takes: impl Fn(&str, &[Literal]) -> bool) -> Vec<(&'c str, Vec<Literal>)> {
    let mut out: Vec<(&str, Vec<Literal>)> = Vec::new();
    for (column, values) in checks.iter().flat_map(Condition::lists).filter(|(column, values)| takes(column, values)) {
        match out.iter_mut().find(|(known, _)| *known == column) {
            Some((_, kept)) => kept.retain(|v| values.contains(v)),
            None => out.push((column, values.to_vec())),
        }
    }
    out
}

/// Which of `values`, the ones a column holds, it may hold in a row of which every one of `facts` is
/// TRUE: all but those one of them is FALSE of. Where that leaves none, no row passed the facts, and
/// `values` stay as they are.
pub fn passing(column: &str, values: Vec<Literal>, facts: &[Condition]) -> Vec<Literal> {
    let kept: Vec<Literal> = left(column, &values, facts).cloned().collect();
    if kept.is_empty() { values } else { kept }
}

/// Whether a column that holds one of `values`, or NULL, is NULL in each row of which every one of `facts`
/// is TRUE, since each value is one they are FALSE of: the row a CASE whose WHENs name them all has no
/// branch for.
pub fn excluded(column: &str, values: &[Literal], facts: &[Condition]) -> bool {
    !values.is_empty() && left(column, values, facts).next().is_none()
}

/// The ones of `values` a row of which every one of `facts` is TRUE may hold in the column.
fn left<'v>(column: &'v str, values: &'v [Literal], facts: &'v [Condition]) -> impl Iterator<Item = &'v Literal> {
    let facts = tests(facts);
    values.iter().filter(move |value| {
        let is = OneOf(column.into(), vec![(*value).clone()]);
        !facts.iter().any(|fact| fact.known(&[&is], None) == Some(false))
    })
}

/// Each of `facts`, and each side of an AND as a test of its own.
fn tests(facts: &[Condition]) -> Vec<&Condition> {
    fn each<'c>(fact: &'c Condition, out: &mut Vec<&'c Condition>) {
        match fact {
            All(of) => of.iter().for_each(|fact| each(fact, out)),
            fact => out.push(fact),
        }
    }
    let mut out = Vec::new();
    facts.iter().for_each(|fact| each(fact, &mut out));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local!(pub(super) static VISITED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

    fn text(values: &[&str]) -> Vec<Literal> {
        values.iter().map(|v| Literal::Text(v.to_string())).collect()
    }

    fn is(column: &str, values: &[&str]) -> Condition {
        OneOf(column.into(), text(values))
    }

    fn null(column: &str) -> Condition {
        Null(column.into())
    }

    #[test]
    fn a_test_leaves_the_values_it_is_not_false_of() {
        let kept = |facts: &[Condition]| passing("kind", text(&["a", "b", "c"]), facts);
        assert_eq!(kept(&[is("kind", &["a"])]), text(&["a"]));
        assert_eq!(kept(&[is("kind", &["b", "a", "z"])]), text(&["a", "b"]));
        assert_eq!(kept(&[Condition::not(is("kind", &["b"]))]), text(&["a", "c"]));
        assert_eq!(kept(&[All(vec![Condition::not(is("kind", &["b"])), Condition::not(is("kind", &["c"]))])]), text(&["a"]));
        // A test that was not TRUE leaves the rest, as a NOT does, and NULL with them.
        assert_eq!(kept(&[Condition::untrue(is("kind", &["b"]))]), text(&["a", "c"]));
        assert_eq!(kept(&[Condition::untrue(Condition::not(is("kind", &["b"])))]), text(&["b"]));
        assert_eq!(kept(&[Condition::untrue(Any(vec![is("kind", &["b"]), is("name", &["x"]), is("kind", &["c"])]))]), text(&["a"]));
        assert_eq!(kept(&[Condition::untrue(All(vec![is("kind", &["b"]), is("name", &["x"])]))]), text(&["a", "b", "c"]));
        let each = |values: &[&str]| excluded("kind", &text(&["a", "b", "c"]), &values.iter().map(|v| Condition::untrue(is("kind", &[v]))).collect::<Vec<_>>());
        assert!(each(&["a", "b", "c"]) && !each(&["a", "b"]));
        assert_eq!([null("kind"), Condition::holds("kind")].map(Condition::untrue), [Condition::holds("kind"), null("kind")]);
        // An OR one side of which another column may pass, and a test of another column.
        assert_eq!(kept(&[Any(vec![is("kind", &["a"]), is("name", &["x"])])]), text(&["a", "b", "c"]));
        assert_eq!(kept(&[is("name", &["a"]), Other]), text(&["a", "b", "c"]));
        // Another case of a listed string may be the string, and a test no value passes says nothing.
        assert_eq!(kept(&[is("kind", &["A"])]), text(&["a"]));
        assert_eq!(kept(&[is("kind", &["z"])]), text(&["a", "b", "c"]));
        let flags = |facts: &[Condition]| passing("on", vec![Literal::Number("0".into()), Literal::Number("1".into())], facts);
        assert_eq!(flags(&[OneOf("on".into(), vec![Literal::Number("1".into())])]), [Literal::Number("1".into())]);
        // One number written two ways, and one whose digits do not say.
        let numbers = |values: &[&str]| values.iter().map(|v| Literal::Number(v.to_string())).collect::<Vec<_>>();
        assert_eq!(passing("n", numbers(&["-0", "007", "0x10", "8"]), &[OneOf("n".into(), numbers(&["0", "7"]))]), numbers(&["-0", "007", "0x10"]));
        assert_eq!(passing("n", numbers(&["1.00000000000000001", "9007199254740993.0", "2.50", "3e0", "4"]), &[OneOf("n".into(), numbers(&["1", "9007199254740992", "2.5", "3"]))]), numbers(&["1.00000000000000001", "9007199254740993.0", "2.50", "3e0"]));
    }

    #[test]
    fn a_check_false_of_a_null_holds_the_column() {
        let service = [is("kind", &["service"])];
        // `kind <> 'service' or name is not null`
        let either = Any(vec![Condition::not(is("kind", &["service"])), Condition::holds("name")]);
        assert_eq!(held(&[either.clone()], &service, false), ["name"]);
        assert_eq!(held(&[either.clone()], &[All(vec![Other, All(service.to_vec())])], false), ["name"]);
        assert!(held(&[either.clone()], &[], false).is_empty());
        assert!(held(&[either.clone()], &[is("kind", &["user"])], false).is_empty());
        assert!(held(&[either.clone()], &[is("kind", &["service", "user"])], false).is_empty());
        // `kind = 'draft' or name is not null`, where the WHERE names another kind, or not that one.
        let draft = Any(vec![is("kind", &["draft"]), Condition::holds("name")]);
        assert_eq!(held(&[draft.clone()], &service, false), ["name"]);
        assert_eq!(held(&[draft.clone()], &[is("kind", &["service", "user"])], false), ["name"]);
        assert_eq!(held(&[draft.clone()], &[Condition::not(is("kind", &["draft", "old"]))], false), ["name"]);
        assert!(held(&[draft], &[Condition::not(is("kind", &["old"]))], false).is_empty());
        // `(kind = 'service') = (name is not null)`
        let same = Condition::same((is("kind", &["service"]), None), (Condition::holds("name"), None));
        assert_eq!(held(&[same.clone()], &service, false), ["name"]);
        assert!(held(&[same], &[is("kind", &["user"])], false).is_empty());
        // `kind = 'service' and name is not null and email is null or kind = 'user' and …`
        let branches = Any(vec![
            All(vec![is("kind", &["service"]), Condition::holds("name"), null("email")]),
            All(vec![is("kind", &["user"]), Condition::holds("email"), null("name")]),
        ]);
        assert_eq!(held(&[branches], &service, false), ["name"]);
        // `active = (note is not null)`, of a number, which `<> (note is null)` is not: 5 passes it.
        let number = |n: &str| OneOf("active".into(), vec![Literal::Number(n.into())]);
        let truth = |column: &str| (Condition::not(OneOf(column.into(), vec![Literal::Number("0".into())])), Some(column.to_string()));
        let flag = Condition::same(truth("active"), (Condition::holds("note"), None));
        assert_eq!(held(&[flag.clone()], &[Condition::not(number("0"))], false), ["note"]);
        assert!(held(&[flag], &[number("0")], false).is_empty());
        assert!(held(&[Condition::not(Condition::same((null("note"), None), truth("active")))], &[Condition::not(number("0"))], false).is_empty());
        assert!(held(&[Condition::not(Condition::same((null("note"), None), truth("active")))], &[number("5")], false).is_empty());
        // `active = (kind = 'a') or note is not null`, where `active` is 5: FALSE beside any kind, and
        // NULL, which passes, beside none.
        let kind = Any(vec![Condition::same(truth("active"), (is("kind", &["a"]), None)), Condition::holds("note")]);
        assert!(held(&[kind.clone()], &[number("5")], false).is_empty());
        assert!(held(&[kind.clone()], &[number("5"), null("kind")], false).is_empty());
        assert_eq!(held(&[kind.clone()], &[number("5"), is("kind", &["a"])], false), ["note"]);
        assert_eq!(held(&[kind.clone()], &[number("5"), is("kind", &["b"])], false), ["note"]);
        assert!(held(&[kind], &[number("1"), is("kind", &["a"])], false).is_empty());
        // `ordered = shipped` compares two numbers, not whether each is 0.
        assert_eq!(Condition::same(truth("ordered"), truth("shipped")), Other);
        // `deleted_at is null or deleted_by is not null`, and `name is not null` alone.
        let pair = Any(vec![null("deleted_at"), Condition::holds("deleted_by")]);
        assert_eq!(held(&[pair.clone()], &[Condition::holds("deleted_at")], false), ["deleted_by"]);
        assert_eq!(held(&[pair, Condition::holds("name")], &[], false), ["name"]);
        // A row of NULLs an outer join adds passed no CHECK, but no test of a column either.
        assert!(held(&[Condition::holds("name")], &[null("kind")], true).is_empty());
        assert_eq!(held(&[Condition::holds("name")], &service, true), ["name"]);
        // A condition no engine reads says nothing, but beside an arm that is FALSE.
        assert!(held(&[Any(vec![Other, Condition::holds("name")])], &service, false).is_empty());
        assert_eq!(held(&[Any(vec![All(vec![Other, is("kind", &["user"])]), Condition::holds("name")])], &service, false), ["name"]);
    }

    #[test]
    fn a_condition_is_implied_where_the_facts_make_each_part_of_it_true() {
        let live = null("deleted_at");
        let open = is("status", &["open", "paid"]);
        assert!(implied(&live, &[Other, live.clone()]) && implied(&live, &[All(vec![is("status", &["x"]), live.clone()])]));
        assert!(implied(&open, &[is("status", &["paid"])]) && implied(&All(vec![open.clone(), live.clone()]), &[live.clone(), is("status", &["open"])]));
        assert!(implied(&Condition::not(is("status", &["gone"])), &[is("status", &["open"])]) && implied(&Condition::holds("code"), &[Condition::holds("code")]));
        // Nothing, half of it, a wider list, one side of an OR, and a column of an empty name.
        for (condition, facts) in [(&live, vec![]), (&live, vec![Condition::holds("deleted_at")]), (&All(vec![open.clone(), live.clone()]), vec![live.clone()]), (&open, vec![is("status", &["paid", "gone"])]), (&live, vec![Any(vec![live.clone(), open.clone()])]), (&Other, vec![Other]), (&null(""), vec![])] {
            assert!(!implied(condition, &facts), "{condition:?} {facts:?}");
        }
    }

    #[test]
    fn a_number_taken_as_a_truth_value_is_not_known_past_its_truth() {
        let number = |n: &str| OneOf("active".into(), vec![Literal::Number(n.into())]);
        let active = OneOf("active".into(), vec![Literal::Boolean(true)]);
        let note = |test: Condition, fact: Condition| !held(&[Any(vec![test, Condition::holds("note")])], &[fact], false).is_empty();
        // `active or note is not null`, where `active` is false or 0, and `not active or …`, where it is
        // true or a number but 0.
        assert!(note(active.clone(), Condition::not(active.clone())) && note(active.clone(), number("0")));
        assert!(note(Condition::not(active.clone()), active.clone()) && note(Condition::not(active.clone()), number("5")));
        // `active = 1 or …` where it is false, and `active = 0 or …` where it is true.
        assert!(note(number("1"), Condition::not(active.clone())) && note(number("0"), active.clone()));
        // SQLite's `'x'` is false and is not 0, and what is true may be any number but 0.
        assert!(!note(Condition::not(number("0")), Condition::not(active.clone())));
        assert!(!note(Condition::not(active.clone()), Condition::not(number("0"))));
        assert!(!note(Condition::not(number("1")), active.clone()) && !note(active, Condition::not(number("1"))));
    }

    #[test]
    fn a_condition_is_read_once_however_deep_its_ors_nest() {
        // One branch per kind, as a parser nests `a or b or c`: the last arm is outermost.
        let branch = |n: usize| All(vec![is("kind", &[&format!("kind{n}")]), Condition::holds("name")]);
        let check = (1..20).fold(branch(0), |left, n| Any(vec![left, branch(n)]));
        VISITED.set(0);
        assert_eq!(held(&[check], &[is("kind", &["kind0"])], false), ["name"]);
        // 19 ORs, and of each of 20 branches the AND, the kind and, of the one the WHERE names, `name`.
        assert_eq!(VISITED.get(), 19 + 20 * 2 + 2);
        // `f0 = (f1 = (… = (name is not null)))`: each flag, and its number's one test.
        let flags = (0..20).fold(Condition::holds("name"), |of, n| Condition::same((Condition::not(OneOf(format!("f{n}"), vec![Literal::Number("0".into())])), Some(format!("f{n}"))), (of, None)));
        let facts: Vec<Condition> = (0..20).map(|n| OneOf(format!("f{n}"), vec![Literal::Number("1".into())])).collect();
        VISITED.set(0);
        assert_eq!(held(&[flags], &facts, false), ["name"]);
        assert_eq!(VISITED.get(), 20 * 2 + 2);
    }

    #[test]
    fn an_unknown_beside_a_condition_that_settles_an_or_or_an_and_hides_nothing() {
        let facts = is("kind", &["a"]);
        let (yes, no) = (is("kind", &["a"]), is("kind", &["b"]));
        let known = |c: Condition| c.known(&[&facts], None);
        assert_eq!(known(Any(vec![Other, yes.clone()])), Some(true));
        assert_eq!(known(Any(vec![yes.clone(), Other])), Some(true));
        assert_eq!(known(All(vec![Other, no.clone()])), Some(false));
        assert_eq!(known(Any(vec![Other, no.clone()])), None);
        assert_eq!(known(Any(vec![no.clone(), Other])), None);
        assert_eq!(known(All(vec![Other, yes.clone()])), None);
        assert_eq!((known(Any(vec![no.clone(), no])), known(All(vec![yes.clone(), yes]))), (Some(false), Some(true)));
    }

    #[test]
    fn literals_differ_past_their_case_and_the_spaces_they_end_in() {
        let differs = |a: &str, b: &str| differ(&Literal::Text(a.into()), &Literal::Text(b.into()));
        assert!(differs("service", "user") && differs("a_b", "ab"));
        for (a, b) in [("open", "OPEN"), ("open", "open  "), ("strasse", "stra\u{df}e"), ("a", "a\u{0}")] {
            assert!(!differs(a, b), "{a:?} {b:?}");
        }
        assert!(differ(&Literal::Number("1".into()), &Literal::Number("2".into())));
        assert!(!differ(&Literal::Number("1".into()), &Literal::Text("2".into())));
    }

    #[test]
    fn a_check_keeps_a_column_to_each_list_it_tests() {
        let status = is("status", &["open", "paid"]);
        let lists = |of: &Condition| of.lists().into_iter().map(|(column, values)| (column.to_string(), values.to_vec())).collect::<Vec<_>>();
        let status_of = |values: &[&str]| ("status".to_string(), text(values));
        assert_eq!(lists(&status), [status_of(&["open", "paid"])]);
        assert_eq!(lists(&Any(vec![null("status"), status.clone()])), [status_of(&["open", "paid"])]);
        assert_eq!(lists(&All(vec![status.clone(), Other, is("status", &["paid"])])), [status_of(&["open", "paid"]), status_of(&["paid"])]);
        // Each value a column's every list holds, and none of a list beside another column's NULL.
        assert_eq!(listed(&[All(vec![status.clone(), is("kind", &["a"])]), is("status", &["paid", "gone"])], |_, _| true), [("status", text(&["paid"])), ("kind", text(&["a"]))]);
        assert!(Any(vec![null("kind"), status.clone()]).lists().is_empty());
        for loose in [Any(vec![status.clone(), Other]), Condition::not(status.clone()), Condition::same((status, None), (Condition::holds("name"), None))] {
            assert!(loose.lists().is_empty(), "{loose:?}");
        }
    }

    #[test]
    fn equalities_of_one_column_are_one_list() {
        assert_eq!(Condition::any(vec![is("kind", &["a"]), is("kind", &["b"])]), is("kind", &["a", "b"]));
        assert!(matches!(Condition::any(vec![is("kind", &["a"]), is("tier", &["b"])]), Any(_)));
        // `kind is null or kind = 'a' or tier = 'x' or kind = 'b'`, as a parser nests it either way.
        let list = Any(vec![null("kind"), is("kind", &["a", "b"]), is("tier", &["x"])]);
        let arms = [null("kind"), is("kind", &["a"]), is("tier", &["x"]), is("kind", &["b"])];
        assert_eq!(arms.clone().into_iter().reduce(|left, arm| Condition::any(vec![left, arm])), Some(list.clone()));
        assert_eq!(arms.into_iter().rev().reduce(|right, arm| Condition::any(vec![arm, right])), Some(list));
        assert_eq!(Condition::any(vec![null("kind"), Condition::any(vec![is("kind", &["a"]), is("kind", &["b"])])]).lists(), [("kind", &text(&["a", "b"])[..])]);
    }
}
