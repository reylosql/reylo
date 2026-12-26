//! The branches of a `CASE` or an `IF`, each with what holds of a row that takes it: its condition is
//! TRUE, and each before it was FALSE or NULL. So a branch is read as the same row is under a WHERE of
//! those conditions, by the rules a WHERE has.

use crate::mysql::{builtin, call_args, calls_aggregate, calls_window_anywhere};
use crate::mysql_nulls::strip;
use syntax::mysql::ast::{BinaryOperator, CaseWhen, Expr, GroupByExpr, Query, SelectItem, SetExpr, UnaryOperator};

/// A branch of a `CASE` or an `IF`.
pub(crate) struct Branch<'e> {
    /// The value it gives; none for the ELSE a `CASE` leaves out, which gives NULL.
    pub value: Option<&'e Expr>,
    /// Conditions each TRUE of a row that takes it, of those a probe's WHERE can hold ([`reads_one_row`]).
    pub given: Vec<Expr>,
}

/// How many conditions a `CASE` has at most whose later branches are read by the ones before them, and how
/// many branches of a statement are read by a probe of their own.
pub(crate) const MAX: usize = 64;

/// What each branch of a `CASE` or an `IF` gives, in the order it tries them, the ELSE last
/// ([`Branch::value`]); `None` for anything else.
pub(crate) fn gives(e: &Expr) -> Option<Vec<Option<&Expr>>> {
    match e {
        Expr::Nested(inner) => gives(inner),
        Expr::Case { conditions, else_result, .. } => Some(conditions.iter().map(|when| Some(&when.result)).chain([else_result.as_deref()]).collect()),
        Expr::Function(f) if builtin(f) == "if" => match call_args(f) {
            (args, true) if args.len() == 3 => Some(vec![Some(args[1]), Some(args[2])]),
            _ => None,
        },
        _ => None,
    }
}

/// The branches of a `CASE` or an `IF`, in the order it tries them, the ELSE last; `None` for anything
/// else.
pub(crate) fn branches(e: &Expr) -> Option<Vec<Branch<'_>>> {
    let (whens, unsaid): (Vec<Expr>, bool) = match strip(e) {
        Expr::Case { operand, conditions, .. } => {
            let recollated = operand.as_deref().is_some_and(|of| recollated(of, conditions));
            // `CASE x WHEN v` compares as `x = v` does, but where it may compare by another collation. By any,
            // neither side is NULL where it holds.
            let test = |condition: &Expr| match operand.as_deref() {
                Some(of) if recollated => binary(Expr::IsNotNull(nested(of.clone())), BinaryOperator::And, Expr::IsNotNull(nested(condition.clone()))),
                Some(of) => binary(of.clone(), BinaryOperator::Eq, condition.clone()),
                None => condition.clone(),
            };
            (conditions.iter().map(|when| test(&when.condition)).collect(), recollated)
        }
        Expr::Function(f) => (call_args(f).0.into_iter().take(1).cloned().collect(), false),
        _ => return None,
    };
    let unsaid = unsaid || whens.len() > MAX;
    let (mut failed, mut whens): (Vec<Expr>, _) = (Vec::new(), whens.into_iter());
    let each = gives(e)?.into_iter().map(|value| {
        let holds = whens.next();
        let not_true = holds.as_ref().filter(|_| !unsaid).and_then(untrue);
        let given = failed.iter().cloned().chain(holds).filter(reads_one_row).collect();
        failed.extend(not_true);
        Branch { value, given }
    });
    Some(each.collect())
}

/// Whether a simple `CASE` may compare by another collation than its operand's, which it takes from its
/// operand and every WHEN together: a constant gives way to a column's.
fn recollated(of: &Expr, conditions: &[CaseWhen]) -> bool {
    matches!(strip(of), Expr::Collate { .. }) || !conditions.iter().all(|when| matches!(strip(&when.condition), Expr::Value(_)))
}

/// The values a `CASE` or an `IF` picks from, those of each one among them in its place, each with what holds
/// of a row that takes it; `None` where one gives NULL for want of an ELSE.
pub(crate) fn values(e: &Expr) -> Option<Vec<(&Expr, Vec<Expr>)>> {
    fn each<'e>(e: &'e Expr, given: &[Expr], out: &mut Vec<(&'e Expr, Vec<Expr>)>) -> Option<()> {
        let Some(branches) = branches(e) else {
            out.push((e, given.to_vec()));
            return Some(());
        };
        branches.into_iter().try_for_each(|branch| each(branch.value?, &[given, &branch.given].concat(), out))
    }
    branches(e)?;
    let mut out = Vec::new();
    each(e, &[], &mut out)?;
    Some(out)
}

/// Whether an expression reads the one row it is computed for: it calls no aggregate and no window function.
pub(crate) fn reads_one_row(e: &Expr) -> bool {
    !calls_aggregate(e) && !calls_window_anywhere(e)
}

/// A condition TRUE of each row `test` is FALSE or NULL of, where a rule reads one: a test of a value for
/// NULL answers TRUE or FALSE, and an OR is untrue where each of its arms is.
fn untrue(test: &Expr) -> Option<Expr> {
    match test {
        Expr::Nested(inner) => untrue(inner),
        Expr::BinaryOp { left, op: BinaryOperator::Or, right } => match (untrue(left), untrue(right)) {
            (Some(left), Some(right)) => Some(binary(left, BinaryOperator::And, right)),
            (left, right) => left.or(right),
        },
        Expr::IsNull(of) => Some(Expr::IsNotNull(of.clone())),
        Expr::IsNotNull(of) => Some(Expr::IsNull(of.clone())),
        Expr::BinaryOp { op: BinaryOperator::Eq | BinaryOperator::NotEq, .. } | Expr::InList { .. } | Expr::UnaryOp { op: UnaryOperator::Not, .. } | Expr::Identifier(_) | Expr::CompoundIdentifier(_) | Expr::IsTrue(_) | Expr::IsFalse(_) => Some(Expr::IsNotTrue(nested(test.clone()))),
        _ => None,
    }
}

/// A SELECT of `values` over the rows `q` reads before it groups them, those each of `given` is TRUE of.
pub(crate) fn reading<'e>(q: &Query, values: impl IntoIterator<Item = &'e Expr>, given: &[Expr]) -> Query {
    let mut probe = q.clone();
    probe.order_by = None;
    probe.limit_clause = None;
    probe.locks.clear();
    if let SetExpr::Select(select) = probe.body.as_mut() {
        select.projection = values.into_iter().cloned().map(SelectItem::UnnamedExpr).collect();
        select.selection = all(select.selection.take().into_iter().chain(given.iter().cloned()));
        select.distinct = None;
        select.group_by = GroupByExpr::Expressions(Vec::new(), Vec::new());
        select.having = None;
        select.named_window.clear();
        select.qualify = None;
    }
    probe
}

/// Each of `tests`, as one condition: none where there are none.
pub(crate) fn all(tests: impl IntoIterator<Item = Expr>) -> Option<Expr> {
    tests.into_iter().reduce(|all, test| binary(all, BinaryOperator::And, test))
}

fn binary(left: Expr, op: BinaryOperator, right: Expr) -> Expr {
    Expr::BinaryOp { left: nested(left), op, right: nested(right) }
}

/// An expression as an operand of another, in parentheses unless it is one name or value.
fn nested(e: Expr) -> Box<Expr> {
    Box::new(match e {
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) | Expr::Value(_) | Expr::Nested(_) => e,
        e => Expr::Nested(Box::new(e)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn given(e: &str) -> Vec<String> {
        let e = crate::mysql::parse_expr(e).unwrap();
        branches(&e).unwrap().iter().map(|branch| branch.given.iter().map(Expr::to_string).collect::<Vec<_>>().join(" & ")).collect()
    }

    #[test]
    fn a_branch_holds_its_condition_and_that_each_before_it_was_not_true() {
        assert_eq!(given("case when a is null then 1 when k = 'x' then 2 else 3 end"), ["a IS NULL", "a IS NOT NULL & k = 'x'", "a IS NOT NULL & (k = 'x') IS NOT TRUE"]);
        assert_eq!(given("case k when 1 then 1 when 2 then 2 end"), ["k = 1", "(k = 1) IS NOT TRUE & k = 2", "(k = 1) IS NOT TRUE & (k = 2) IS NOT TRUE"]);
        assert_eq!(given("if(a is null or n > 5, 1, 2)"), ["a IS NULL OR n > 5", "a IS NOT NULL"]);
        // A value that is no constant may give every comparison of the CASE another collation.
        assert_eq!(given("case k when 'x' then 1 when 'y' collate utf8mb4_bin then 2 else 3 end"), ["(k IS NOT NULL) AND ('x' IS NOT NULL)", "(k IS NOT NULL) AND (('y' COLLATE utf8mb4_bin) IS NOT NULL)", ""]);
        // One that aggregates or reads a window is none a WHERE holds.
        assert_eq!(given("case when count(*) > 1 then 1 when lag(a) over () is null then 2 when a is not null then 4 end"), ["", "", "a IS NOT NULL", "a IS NULL"]);
        let e = crate::mysql::parse_expr("if(a is null, 1, case when b is null then 2 else b end)").unwrap();
        assert_eq!(values(&e).unwrap().iter().map(|(value, given)| format!("{value}: {}", given.iter().map(Expr::to_string).collect::<Vec<_>>().join(" & "))).collect::<Vec<_>>(), ["1: a IS NULL", "2: a IS NOT NULL & b IS NULL", "b: a IS NOT NULL & b IS NOT NULL"]);
    }
}
