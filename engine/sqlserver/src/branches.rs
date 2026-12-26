//! The branches of a `case` or an `iif`, each with what holds of a row that takes it: its condition is
//! true, and each before it was false or unknown. So a branch is read as the same row is under a WHERE of
//! those conditions, by the rules a WHERE has.

use crate::nulls::{args, filtered, name_of, strip};
use sqlparser::ast::{BinaryOperator, Expr, UnaryOperator};

/// A condition of a `case` or an `iif`, in one of its branches.
#[derive(Clone, Copy)]
pub(crate) struct When<'e> {
    /// What a simple `case` compares with it.
    pub base: Option<&'e Expr>,
    pub test: &'e Expr,
    /// Whether it is the branch's own, which is true there, or one before it, which was not.
    pub holds: bool,
}

/// How many conditions a `case` has at most whose later branches are read by the ones before them.
const MAX_FAILED: usize = 64;

/// The values a `case` with an `else` or an `iif` picks from, in order, each with the conditions that say
/// which rows take it; `None` for anything else.
pub(crate) fn branches(e: &Expr) -> Option<Vec<(&Expr, Vec<When<'_>>)>> {
    let (base, whens, otherwise): (_, Vec<(&Expr, &Expr)>, &Expr) = match e {
        Expr::Case { operand, conditions, else_result: Some(otherwise), .. } => (operand.as_deref(), conditions.iter().map(|when| (&when.condition, &when.result)).collect(), otherwise),
        Expr::Function(f) if name_of(f) == "iif" => match args(f).as_slice() {
            [test, value, otherwise] => (None, vec![(*test, *value)], *otherwise),
            _ => return None,
        },
        _ => return None,
    };
    let few = whens.len() <= MAX_FAILED;
    let mut failed = Vec::new();
    let mut out = Vec::with_capacity(whens.len() + 1);
    for (test, value) in whens {
        let when = When { base, test, holds: true };
        out.push((value, failed.iter().copied().chain([when]).collect()));
        failed.extend(few.then_some(When { holds: false, ..when }));
    }
    out.push((otherwise, failed));
    Some(out)
}

impl<'e> When<'e> {
    /// The columns that hold a value in a row the condition is so of.
    pub fn filtered(&self, out: &mut Vec<&'e Expr>) {
        match (self.base, self.holds) {
            (None, true) => filtered(self.test, out),
            (None, false) => untrue(self.test, out),
            (Some(base), true) => out.extend([base, self.test].map(strip).into_iter().filter(|e| names_column(e))),
            (Some(_), false) => {}
        }
    }
}

fn names_column(e: &Expr) -> bool {
    matches!(e, Expr::Identifier(_) | Expr::CompoundIdentifier(_))
}

/// The columns that hold a value in a row a condition is false or unknown of: the one `is null` tests, and
/// under an OR what each arm says.
fn untrue<'e>(test: &'e Expr, out: &mut Vec<&'e Expr>) {
    match strip(test) {
        Expr::BinaryOp { left, op: BinaryOperator::Or, right } => {
            untrue(left, out);
            untrue(right, out);
        }
        Expr::IsNull(x) => out.extend(Some(strip(x)).filter(|e| names_column(e))),
        Expr::UnaryOp { op: UnaryOperator::Not, expr } => match strip(expr) {
            Expr::IsNotNull(x) => out.extend(Some(strip(x)).filter(|e| names_column(e))),
            _ => {}
        },
        _ => {}
    }
}
