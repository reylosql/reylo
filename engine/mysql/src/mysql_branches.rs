//! The branches of a `CASE` or an `IF`, each with what holds of a row that takes it: its condition is
//! TRUE, and each before it was FALSE or NULL. So a branch is read as the same row is under a WHERE of
//! those conditions, by the rules a WHERE has.

use crate::mysql::{builtin, call_args, calls_aggregate, calls_window_anywhere};
use syntax::mysql::ast::{BinaryOperator, Expr, GroupByExpr, Query, SelectItem, SetExpr, UnaryOperator};

/// A branch of a `CASE` or an `IF`.
pub(crate) struct Branch<'e> {
    /// The value it gives; none for the ELSE a `CASE` leaves out, which gives NULL.
    pub value: Option<&'e Expr>,
    /// Conditions each TRUE of a row that takes it, of those a probe's WHERE can hold ([`tells`]).
    pub given: Vec<Expr>,
}

/// How many conditions a `CASE` has at most whose later branches are read by the ones before them.
const MAX_FAILED: usize = 64;

/// The branches of a `CASE` or an `IF`, in the order it tries them, the ELSE last; `None` for anything
/// else.
pub(crate) fn branches(e: &Expr) -> Option<Vec<Branch<'_>>> {
    let (whens, otherwise): (Vec<(Expr, &Expr)>, Option<&Expr>) = match e {
        Expr::Nested(inner) => return branches(inner),
        Expr::Case { operand, conditions, else_result, .. } => {
            // `CASE x WHEN v` compares as `x = v` does.
            let test = |condition: &Expr| match operand.as_deref() {
                Some(of) => binary(of.clone(), BinaryOperator::Eq, condition.clone()),
                None => condition.clone(),
            };
            (conditions.iter().map(|when| (test(&when.condition), &when.result)).collect(), else_result.as_deref())
        }
        Expr::Function(f) if builtin(f) == "if" => match call_args(f) {
            (args, true) if args.len() == 3 => (vec![(args[0].clone(), args[1])], Some(args[2])),
            _ => return None,
        },
        _ => return None,
    };
    let (many, mut failed, mut out) = (whens.len() > MAX_FAILED, Vec::new(), Vec::with_capacity(whens.len() + 1));
    for (test, value) in whens {
        let not_true = if many { None } else { untrue(&test) };
        out.push(Branch { value: Some(value), given: failed.iter().cloned().chain([test]).filter(tells).collect() });
        failed.extend(not_true);
    }
    failed.retain(tells);
    out.push(Branch { value: otherwise, given: failed });
    Some(out)
}

/// Whether an expression reads the one row it is computed for: it calls no aggregate and no window function.
pub(crate) fn reads_one_row(e: &Expr) -> bool {
    !calls_aggregate(e) && !calls_window_anywhere(e)
}

/// Whether a probe's WHERE can hold a condition: one that reads one row, and no parameter, which in a
/// probe would stand where none of the statement's does.
fn tells(test: &Expr) -> bool {
    reads_one_row(test) && !test.to_string().contains('?')
}

/// A condition TRUE of each row `test` is FALSE or NULL of, where a rule reads one: a test of a value for
/// NULL answers TRUE or FALSE; an OR is untrue where each of its arms is, and an AND where one is.
fn untrue(test: &Expr) -> Option<Expr> {
    match test {
        Expr::Nested(inner) => untrue(inner),
        Expr::BinaryOp { left, op: BinaryOperator::Or, right } => match (untrue(left), untrue(right)) {
            (Some(left), Some(right)) => Some(binary(left, BinaryOperator::And, right)),
            (left, right) => left.or(right),
        },
        Expr::BinaryOp { left, op: BinaryOperator::And, right } => Some(binary(untrue(left)?, BinaryOperator::Or, untrue(right)?)),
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
        assert_eq!(given("case when a is null and b is null then 1 else 2 end")[1], "(a IS NOT NULL) OR (b IS NOT NULL)");
        // One that aggregates, reads a window or takes a parameter is none a WHERE holds.
        assert_eq!(given("case when count(*) > 1 then 1 when lag(a) over () is null then 2 when a = ? then 3 when a is not null then 4 end"), ["", "", "", "a IS NOT NULL", "a IS NULL"]);
    }
}
