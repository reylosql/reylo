//! The branches of a CASE, each with what holds of a row that takes it: its WHEN is TRUE, and each
//! WHEN before it was FALSE or NULL. So a branch is read as the same row is under a WHERE of those
//! conditions, by the rules a WHERE has.

use syntax::postgres::protobuf::{self, node::Node as N, AExprKind, BoolExprType, BoolTestType, Node};

/// A branch of a CASE.
pub(crate) struct Branch<'n> {
    /// The value it gives; none for the ELSE a CASE leaves out, which gives NULL.
    pub value: Option<&'n Node>,
    /// Its WHEN, which is TRUE of a row that takes it; none for an ELSE, and where no WHERE reads it as the
    /// CASE does.
    pub holds: Option<Node>,
    /// What the WHEN says of a row that goes on to a later branch, which it was FALSE or NULL of.
    pub failed: Option<Node>,
}

/// How many WHENs a CASE has at most whose later branches a probe reads by the ones before them, and how
/// many branches of a statement are read by a probe of their own.
pub(crate) const MAX: usize = 64;

/// Per branch, the conditions each TRUE of a row that takes it, of those that `tell` a probe something:
/// what each WHEN before it says by failing, and its own.
pub(crate) fn given(branches: &[Branch], tell: impl Fn(&Node) -> bool) -> Vec<Vec<Node>> {
    let few = branches.len() <= MAX + 1;
    let mut failed: Vec<Node> = Vec::new();
    branches.iter().map(|branch| {
        let given = failed.iter().chain(branch.holds.iter().filter(|test| tell(test))).cloned().collect();
        failed.extend(branch.failed.iter().filter(|test| few && tell(test)).cloned());
        given
    }).collect()
}

/// What each branch of a CASE gives, in the order it tries them, its ELSE last ([`Branch::value`]).
pub(crate) fn values(c: &protobuf::CaseExpr) -> impl Iterator<Item = Option<&Node>> {
    c.args.iter().map(|when| match when.node.as_ref() {
        Some(N::CaseWhen(when)) => when.result.as_deref(),
        _ => None,
    }).chain([c.defresult.as_deref()])
}

pub(crate) fn branches(c: &protobuf::CaseExpr) -> Option<Vec<Branch<'_>>> {
    // `CASE (a, b) WHEN (c, d)` compares two values of type `record`, whose NULL fields are equal, where a
    // WHERE's `(a, b) = (c, d)` compares field by field.
    let rows = matches!(c.arg.as_deref().and_then(|of| of.node.as_ref()), Some(N::RowExpr(_)));
    let whens = c.args.iter().map(|when| {
        let N::CaseWhen(when) = when.node.as_ref()? else { return None };
        let test = when.expr.as_deref()?;
        // `CASE x WHEN v` compares by the operator `=` names, as `x = v` does.
        let holds = match c.arg.as_deref() {
            Some(_) if rows => None,
            Some(of) => Some(compare(of, test)),
            None => Some(test.clone()),
        };
        Some(Branch { value: Some(when.result.as_deref()?), failed: holds.as_ref().and_then(untrue), holds })
    });
    whens.chain([Some(Branch { value: c.defresult.as_deref(), holds: None, failed: None })]).collect()
}

/// A condition TRUE of each row `test` is FALSE or NULL of, where a rule reads one: a test of a value
/// for NULL answers TRUE or FALSE, so its NOT says it, and an OR is untrue where each of its arms is.
fn untrue(test: &Node) -> Option<Node> {
    match test.node.as_ref()? {
        N::BoolExpr(b) => match BoolExprType::try_from(b.boolop).ok()? {
            BoolExprType::OrExpr => {
                let arms: Vec<Node> = b.args.iter().filter_map(untrue).collect();
                (!arms.is_empty()).then(|| all(arms)).flatten()
            }
            BoolExprType::NotExpr => Some(is_not_true(test)),
            _ => None,
        },
        N::NullTest(_) => Some(boolean(BoolExprType::NotExpr, vec![test.clone()])),
        N::BooleanTest(_) | N::ColumnRef(_) => Some(is_not_true(test)),
        N::AExpr(e) => {
            let equality = matches!(crate::infer::builtin_name(&e.name)?.as_str(), "=" | "<>");
            let listed = matches!(AExprKind::try_from(e.kind).ok()?, AExprKind::AexprOp | AExprKind::AexprIn | AExprKind::AexprOpAny | AExprKind::AexprOpAll);
            (equality && listed).then(|| is_not_true(test))
        }
        _ => None,
    }
}

fn is_not_true(test: &Node) -> Node {
    Node { node: Some(N::BooleanTest(Box::new(protobuf::BooleanTest { xpr: None, arg: Some(Box::new(test.clone())), booltesttype: BoolTestType::IsNotTrue as i32, location: -1 }))) }
}

fn compare(left: &Node, right: &Node) -> Node {
    let equal = Node { node: Some(N::String(protobuf::String { sval: "=".into() })) };
    Node { node: Some(N::AExpr(Box::new(protobuf::AExpr { kind: AExprKind::AexprOp as i32, name: vec![equal], lexpr: Some(Box::new(left.clone())), rexpr: Some(Box::new(right.clone())), location: -1, ..Default::default() }))) }
}

fn boolean(of: BoolExprType, args: Vec<Node>) -> Node {
    Node { node: Some(N::BoolExpr(Box::new(protobuf::BoolExpr { xpr: None, boolop: of as i32, args, location: -1 }))) }
}

/// Each of `tests`, as one condition: none where there are none.
pub(crate) fn all(mut tests: Vec<Node>) -> Option<Node> {
    match tests.len() {
        0 | 1 => tests.pop(),
        _ => Some(boolean(BoolExprType::AndExpr, tests)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What holds in each branch of `case`, as Postgres's parser writes it back.
    fn given(case: &str) -> Vec<String> {
        let parsed = crate::stack::parse(&format!("SELECT {case}")).unwrap();
        let Some(N::SelectStmt(select)) = parsed.protobuf.stmts[0].stmt.as_deref().unwrap().node.as_ref() else { panic!("{case}") };
        let Some(N::ResTarget(target)) = select.target_list[0].node.as_ref() else { panic!("{case}") };
        let Some(N::CaseExpr(c)) = target.val.as_deref().unwrap().node.as_ref() else { panic!("{case}") };
        let written = |given: &Vec<Node>| given.iter().map(|test| crate::jsonshape::select_text(parsed.protobuf.version, std::slice::from_ref(test), &[], None, None).unwrap().replace("SELECT ", "").replace(" AS a0", "")).collect::<Vec<_>>().join(" & ");
        super::given(&branches(c).unwrap(), |_| true).iter().map(written).collect()
    }

    #[test]
    fn a_branch_holds_its_when_and_that_each_before_it_was_not_true() {
        assert_eq!(given("CASE WHEN a IS NULL THEN 1 WHEN k = 'x' THEN 2 ELSE 3 END"), ["a IS NULL", "NOT a IS NULL & k = 'x'", "NOT a IS NULL & k = 'x' IS NOT TRUE"]);
        assert_eq!(given("CASE k WHEN 'x' THEN 1 WHEN 'y' THEN 2 END"), ["k = 'x'", "k = 'x' IS NOT TRUE & k = 'y'", "k = 'x' IS NOT TRUE & k = 'y' IS NOT TRUE"]);
        // A comparison no rule reads says nothing once it was not true, and an OR of one what its other arm does.
        assert_eq!(given("CASE WHEN n > 5 THEN 1 WHEN n > 6 OR a IS NULL THEN 2 ELSE 3 END"), ["n > 5", "n > 6 OR a IS NULL", "NOT a IS NULL"]);
        assert_eq!(given("CASE WHEN a IS NULL AND n > 5 THEN 1 ELSE 3 END")[1], "");
        assert_eq!(given("CASE WHEN NOT a IS NULL THEN 1 ELSE 3 END")[1], "(NOT a IS NULL) IS NOT TRUE");
        assert_eq!(given("CASE (a, b) WHEN (1, 2) THEN 1 ELSE 3 END"), ["", ""]);
    }
}
