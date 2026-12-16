//! A condition as Postgres writes it in a plan (`(i.org_id = $1)`, `(deleted_at IS NULL)`), read
//! with Postgres's own parser as the comparison it is: a column, an operator, and what the column
//! is compared with. A plan writes each condition as SQL, so reading it back with the parser that
//! reads every statement gives its parts exactly, wherever a literal, a cast or a quoted name sits.

use syntax::postgres::protobuf::{self, node::Node as NodeEnum};

/// One side of a comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Side {
    /// A column, with the name it is qualified by (`i` of `i.org_id`), if any.
    Column { qualifier: Option<String>, name: String },
    /// A parameter, by its number: `$1`.
    Param(i32),
    /// Anything else, as the condition writes it: `now()`, `'paid'::text`, `ANY ('{1,2}'::integer[])`.
    Sql(String),
}

/// A comparison: `left op right`, or a test of `left` alone (`IS NULL`) with no right side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparison {
    pub left: Side,
    /// The operator as Postgres names it (`=`, `<`, `~~` for LIKE), with `ANY` or `ALL` after it
    /// where it compares with an array's elements, or `IS NULL` and `IS NOT NULL`.
    pub op: String,
    pub right: Option<Side>,
}

/// The comparison `condition` is, or none where it is anything else: an `OR`, a function call, a
/// `BETWEEN`, an expression of several columns. A side cast to another type is its own expression,
/// since a cast can lose some of the value (`created_at::date = $1` fixes no `created_at`), but for
/// a cast to text under an equality, which two values share only where they are written alike: a
/// plan writes one around every `varchar` (`(status)::text = 'paid'::text`).
pub fn comparison(condition: &str) -> Option<Comparison> {
    const SELECT: &str = "SELECT ";
    // Parentheses around the whole condition are read past, so that each side's text is its own.
    let mut condition = condition.trim();
    while unwrap(condition) != condition {
        condition = unwrap(condition);
    }
    let sql = format!("{SELECT}{condition}");
    let tree = crate::stack::parse(&sql).ok()?;
    let [raw] = tree.protobuf.stmts.as_slice() else { return None };
    let Some(NodeEnum::SelectStmt(select)) = raw.stmt.as_ref().and_then(|s| s.node.as_ref()) else { return None };
    let [target] = select.target_list.as_slice() else { return None };
    let Some(NodeEnum::ResTarget(target)) = target.node.as_ref() else { return None };
    let expr = target.val.as_deref()?.node.as_ref()?;
    match expr {
        NodeEnum::NullTest(t) => {
            let left = side(t.arg.as_deref()?, "", false)?;
            matches!(left, Side::Column { .. }).then_some(())?;
            let op = if t.nulltesttype == protobuf::NullTestType::IsNull as i32 { "IS NULL" } else { "IS NOT NULL" };
            Some(Comparison { left, op: op.into(), right: None })
        }
        NodeEnum::AExpr(e) => {
            let quantified = if e.kind == protobuf::AExprKind::AexprOpAny as i32 {
                Some("ANY")
            } else if e.kind == protobuf::AExprKind::AexprOpAll as i32 {
                Some("ALL")
            } else if e.kind == protobuf::AExprKind::AexprOp as i32 {
                None
            } else {
                return None;
            };
            let [name] = e.name.as_slice() else { return None };
            let Some(NodeEnum::String(name)) = name.node.as_ref() else { return None };
            let op = name.sval.as_str();
            // The operator's place in `condition`: an expression's location is its operator's.
            let at = usize::try_from(e.location).ok()?.checked_sub(SELECT.len())?;
            let (before, after) = (condition.get(..at)?.trim(), condition.get(at + op.len()..)?.trim());
            let after = match quantified {
                Some(word) => unwrap(after.strip_prefix(word)?.trim()),
                None => after,
            };
            let left = side(e.lexpr.as_deref()?, before, op == "=")?;
            let right = side(e.rexpr.as_deref()?, after, op == "=")?;
            let op = quantified.map_or_else(|| op.to_string(), |word| format!("{op} {word}"));
            Some(Comparison { left, op, right: Some(right) })
        }
        _ => None,
    }
}

/// What `node`, written as `text` in the condition, is; where `equal`, a cast to text is read past.
fn side(node: &protobuf::Node, text: &str, equal: bool) -> Option<Side> {
    let node = match node.node.as_ref()? {
        NodeEnum::TypeCast(cast) if equal && to_text(cast) && matches!(cast.arg.as_deref().and_then(|a| a.node.as_ref()), Some(NodeEnum::ColumnRef(_) | NodeEnum::ParamRef(_))) => cast.arg.as_deref()?.node.as_ref()?,
        other => other,
    };
    Some(match node {
        NodeEnum::ParamRef(p) => Side::Param(p.number),
        NodeEnum::ColumnRef(c) => {
            let names: Option<Vec<&str>> = c.fields.iter().map(|f| match f.node.as_ref() {
                Some(NodeEnum::String(s)) => Some(s.sval.as_str()),
                _ => None,
            }).collect();
            match names?.as_slice() {
                [name] => Side::Column { qualifier: None, name: name.to_string() },
                [qualifier, name] => Side::Column { qualifier: Some(qualifier.to_string()), name: name.to_string() },
                _ => Side::Sql(unwrap(text).to_string()),
            }
        }
        _ => Side::Sql(unwrap(text).to_string()),
    })
}

/// Whether a cast is to `text` itself, not to an array of it.
fn to_text(cast: &protobuf::TypeCast) -> bool {
    cast.type_name.as_ref().is_some_and(|t| t.array_bounds.is_empty() && matches!(t.names.last().and_then(|n| n.node.as_ref()), Some(NodeEnum::String(s)) if s.sval == "text"))
}

/// `text` without one pair of parentheses around the whole of it.
fn unwrap(text: &str) -> &str {
    let Some(inner) = text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) else { return text };
    let mut depth = 0i32;
    let mut quote = None::<char>;
    for c in inner.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') if depth == 0 => return text,
            (None, ')') => depth -= 1,
            _ => {}
        }
    }
    if depth == 0 { inner.trim() } else { text }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(qualifier: Option<&str>, name: &str) -> Side {
        Side::Column { qualifier: qualifier.map(String::from), name: name.into() }
    }

    #[test]
    fn a_plan_condition_reads_as_its_column_operator_and_operand() {
        let read = |c: &str| comparison(c).map(|c| (c.left, c.op, c.right));
        assert_eq!(read("(i.org_id = $1)").unwrap(), (column(Some("i"), "org_id"), "=".into(), Some(Side::Param(1))));
        assert_eq!(read("$2 = org_id").unwrap(), (Side::Param(2), "=".into(), Some(column(None, "org_id"))));
        assert_eq!(read("(invoices.deleted_at IS NULL)").unwrap(), (column(Some("invoices"), "deleted_at"), "IS NULL".into(), None));
        assert_eq!(read("(paid_at IS NOT NULL)").unwrap().1, "IS NOT NULL");
        assert_eq!(read("(expires_at > now())").unwrap(), (column(None, "expires_at"), ">".into(), Some(Side::Sql("now()".into()))));
        // A plan casts a varchar column to text to compare it; a literal keeps its cast.
        assert_eq!(read("((t.status)::text = 'a = (b'::text)").unwrap(), (column(Some("t"), "status"), "=".into(), Some(Side::Sql("'a = (b'::text".into()))));
        assert_eq!(read("(org_id = ANY ($1))").unwrap(), (column(None, "org_id"), "= ANY".into(), Some(Side::Param(1))));
        assert_eq!(read("(id = ANY ('{1,2}'::integer[]))").unwrap().2, Some(Side::Sql("'{1,2}'::integer[]".into())));
        assert_eq!(read("(\"Weird Col\" ~~ 'a%'::text)").unwrap().0, column(None, "Weird Col"));
        assert_eq!(read("(i.org_id = o.id)").unwrap().2, Some(column(Some("o"), "id")));
        // A cast that can lose some of the value leaves the column unsaid, and the parameter.
        assert_eq!(read("((created_at)::date = $1)").unwrap().0, Side::Sql("(created_at)::date".into()));
        assert_eq!(read("((price)::integer = $1)").unwrap().0, Side::Sql("(price)::integer".into()));
        assert_eq!(read("((n)::text > '10'::text)").unwrap().0, Side::Sql("(n)::text".into()));
        assert_eq!(read("(org_id = ($1)::integer)").unwrap().2, Some(Side::Sql("($1)::integer".into())));
        assert_eq!(read("((status)::text = ANY ($1))").unwrap().0, column(None, "status"));
        // Anything but one comparison is none.
        for other in ["((org_id = $1) OR (cents = 0))", "(cents BETWEEN 1 AND 2)", "lower(email) IS NULL", "(NOT done)", "done"] {
            assert_eq!(comparison(other), None, "{other}");
        }
    }
}
