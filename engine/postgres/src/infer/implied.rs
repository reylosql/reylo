//! The columns a table's CHECKs hold to a value in the rows a statement reads, on Postgres
//! ([`reylo_engine_core::implied`] has the rule every database shares).
//!
//! A row a scan of a table reads holds every CHECK that is validated
//! ([`crate::cardinality::COLUMNS_QUERY`] reads which). A conjunct of a CHECK's branch is FALSE
//! where the statement's own facts about the row say so, in these shapes alone:
//!
//! | The CHECK's conjunct, as the server prints it | is FALSE where the statement has |
//! | --- | --- |
//! | `col <> v`, `NOT col = v`, `col <> ALL (ARRAY[v, …])` (`NOT IN`) | `col = v` |
//! | `col = n`, of an integer column and an integer | `col = m`, another integer |
//! | `col IS NULL` | any test strict in `col` (`col IS NOT NULL`, `col > $1`) |
//! | `NOT col`, `col = false`, `col IS FALSE`, `col IS NOT TRUE` | `col`, `col = true`, `col IS TRUE` |
//! | `col`, `col = true`, `col IS TRUE`, `col IS NOT FALSE` | `NOT col`, `col = false`, `col IS FALSE` |
//!
//! The facts are the top-level conjuncts of the WHERE and of the ON of each inner join no outer
//! join nulls a side of, each about one FROM item's row; a value is a literal, never a parameter,
//! whose value the statement does not say. Nothing here evaluates an expression: a conjunct of any
//! other shape is never FALSE, and a fact of any other shape proves nothing. A literal is the same
//! value on both sides only where it is written the same way, as a string the column's type reads
//! or a constant of its own, and each shape reads only a column of the type that gives it its
//! meaning ([`Typed`]): a literal one of a string, an integer, `bool`, `uuid` or an enum, whose
//! literals read the same in every session, a truth value one of `bool`, and `IS NULL` one of no
//! row type, whose `IS NULL` holds of a row of NULL fields too. A call the claim rests on holds
//! only where it resolves to the built-in ([`crate::infer::Trust::checked`]).

use super::{Check, Narrowing, Reader, StrictCall};
use crate::levels::Level;
use crate::resolution::Kind;
use syntax::postgres::protobuf::{self, a_const::Val, node::Node as NodeEnum, Node};

/// One CHECK, or one conjunct of a CHECK's top-level AND: its branches, each the conjuncts of an
/// OR's arm.
#[derive(Debug, Clone, PartialEq)]
pub struct Clause(Vec<Vec<Atom>>);

/// One conjunct of a branch, as far as the shapes in the table above go.
#[derive(Debug, Clone, PartialEq)]
enum Atom {
    /// `col IS NOT NULL`: FALSE wherever the column is NULL.
    Holds(String),
    /// `col <> v`, `NOT col = v`, `col <> ALL (ARRAY[v, …])`: FALSE wherever the column equals one
    /// of the values, by the operator named (`<>`, or `=` under the NOT). `side` is the column as
    /// the CHECK reads it: bare, or cast to `text` from a string.
    Differs { column: String, side: Node, operator: String, values: Vec<Node> },
    /// `col = n` of an integer column and an integer: FALSE wherever the column equals another.
    Is { column: String, value: i32, side: Node, literal: Node },
    /// `col IS NULL`: FALSE wherever the column holds a value.
    Missing(String),
    /// A boolean column's test that is FALSE wherever the column is `when`: `NOT col` and its
    /// kin where `when` is true, `col` and its kin where it is false; `=` over the column and the
    /// literal for `col = false` and `col = true`.
    Unless { column: String, when: bool, call: Option<(Node, Node)> },
    /// Anything else, never FALSE for certain.
    Other,
}

impl Clause {
    /// The clauses of a CHECK as the server prints it; none where it does not parse.
    pub fn read(check: &str) -> Vec<Clause> {
        let Ok(parsed) = crate::stack::view(&format!("SELECT 1 WHERE {check}")) else { return Vec::new() };
        let Some(NodeEnum::SelectStmt(select)) = parsed.protobuf.stmts.first().and_then(|s| s.stmt.as_deref()).and_then(|n| n.node.as_ref()) else { return Vec::new() };
        let Some(condition) = select.where_clause.as_deref() else { return Vec::new() };
        crate::cardinality::conjuncts_of(condition)
            .into_iter()
            .map(|conjunct| Clause(disjuncts(conjunct).into_iter().map(|branch| crate::cardinality::conjuncts_of(branch).into_iter().map(Atom::read).collect()).collect()))
            .filter(|clause: &Clause| clause.0.iter().flatten().any(|atom| matches!(atom, Atom::Holds(_))))
            .collect()
    }
}

/// The arms of an OR, through nested ORs; the node itself where it is none.
fn disjuncts(node: &Node) -> Vec<&Node> {
    match node.node.as_ref() {
        Some(NodeEnum::BoolExpr(b)) if b.boolop == protobuf::BoolExprType::OrExpr as i32 => b.args.iter().flat_map(disjuncts).collect(),
        _ => vec![node],
    }
}

/// A bare column's name.
fn bare(node: &Node) -> Option<&str> {
    match node.node.as_ref() {
        Some(NodeEnum::ColumnRef(c)) => match c.fields.as_slice() {
            [f] => match f.node.as_ref() {
                Some(NodeEnum::String(s)) => Some(&s.sval),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

/// The column a CHECK's comparison reads: bare, or cast to `text`, as the server prints a
/// comparison of a `varchar` column or a domain over a string with a string.
fn side(node: &Node) -> Option<&str> {
    match node.node.as_ref() {
        Some(NodeEnum::TypeCast(t)) if t.type_name.as_ref().is_some_and(|n| type_named(n, &["text"])) => bare(t.arg.as_deref()?),
        _ => bare(node),
    }
}

/// Whether a type name is one of `names`, unqualified or in `pg_catalog`, with no modifier or
/// array bounds.
fn type_named(t: &protobuf::TypeName, names: &[&str]) -> bool {
    let parts: Vec<&str> = t.names.iter().filter_map(|n| match n.node.as_ref() {
        Some(NodeEnum::String(s)) => Some(s.sval.as_str()),
        _ => None,
    }).collect();
    let name = match parts.as_slice() {
        [name] | ["pg_catalog", name] => *name,
        _ => return false,
    };
    t.typmods.is_empty() && t.array_bounds.is_empty() && names.contains(&name)
}

/// The boolean a literal is, written as a constant.
fn boolean(node: &Node) -> Option<bool> {
    match node.node.as_ref() {
        Some(NodeEnum::AConst(c)) => match &c.val {
            Some(Val::Boolval(b)) => Some(b.boolval),
            _ => None,
        },
        _ => None,
    }
}

/// The integer a literal is, written as a constant.
fn integer(node: &Node) -> Option<i32> {
    match node.node.as_ref() {
        Some(NodeEnum::AConst(c)) => match &c.val {
            Some(Val::Ival(i)) => Some(i.ival),
            _ => None,
        },
        _ => None,
    }
}

/// An infix operator's name and its two operands.
fn infix(e: &protobuf::AExpr) -> Option<(String, &Node, &Node)> {
    let name = super::builtin_name(&e.name)?;
    Some((name, e.lexpr.as_deref()?, e.rexpr.as_deref()?))
}

impl Atom {
    fn read(node: &Node) -> Atom {
        Atom::shaped(node).unwrap_or(Atom::Other)
    }

    fn shaped(node: &Node) -> Option<Atom> {
        use protobuf::{AExprKind, BoolExprType, BoolTestType, NullTestType};
        Some(match node.node.as_ref()? {
            NodeEnum::NullTest(t) if !t.argisrow => {
                let column = bare(t.arg.as_deref()?)?.to_string();
                if t.nulltesttype == NullTestType::IsNotNull as i32 { Atom::Holds(column) } else { Atom::Missing(column) }
            }
            NodeEnum::AExpr(e) if e.kind == AExprKind::AexprOp as i32 => {
                let (operator, l, r) = infix(e)?;
                match (operator.as_str(), boolean(r)) {
                    ("=", Some(when)) => Atom::Unless { column: bare(l)?.to_string(), when: !when, call: Some((l.clone(), r.clone())) },
                    ("=", None) => Atom::Is { column: bare(l)?.to_string(), value: integer(r)?, side: l.clone(), literal: r.clone() },
                    ("<>", None) => Atom::Differs { column: side(l)?.to_string(), side: l.clone(), operator, values: vec![r.clone()] },
                    _ => return None,
                }
            }
            NodeEnum::AExpr(e) if e.kind == AExprKind::AexprOpAll as i32 => {
                let (operator, l, r) = infix(e)?;
                let Some(NodeEnum::AArrayExpr(array)) = r.node.as_ref() else { return None };
                // The array's one collation is any element's a COLLATE gives (`ARRAY['a', 'b' COLLATE
                // "C"]`), under which the column is compared with every element: each must be a
                // plain literal.
                if operator != "<>" || !array.elements.iter().all(|v| literal(v).is_some()) {
                    return None;
                }
                Atom::Differs { column: side(l)?.to_string(), side: l.clone(), operator, values: array.elements.clone() }
            }
            NodeEnum::BoolExpr(b) if b.boolop == BoolExprType::NotExpr as i32 => match b.args.as_slice() {
                [arg] => match arg.node.as_ref()? {
                    NodeEnum::ColumnRef(_) => Atom::Unless { column: bare(arg)?.to_string(), when: true, call: None },
                    NodeEnum::AExpr(e) if e.kind == AExprKind::AexprOp as i32 => {
                        let (operator, l, r) = infix(e)?;
                        if operator != "=" || boolean(r).is_some() {
                            return None;
                        }
                        Atom::Differs { column: side(l)?.to_string(), side: l.clone(), operator, values: vec![r.clone()] }
                    }
                    _ => return None,
                },
                _ => return None,
            },
            NodeEnum::BooleanTest(t) => {
                let column = bare(t.arg.as_deref()?)?.to_string();
                let when = match BoolTestType::try_from(t.booltesttype).ok()? {
                    BoolTestType::IsFalse | BoolTestType::IsNotTrue => true,
                    BoolTestType::IsTrue | BoolTestType::IsNotFalse => false,
                    _ => return None,
                };
                Atom::Unless { column, when, call: None }
            }
            NodeEnum::ColumnRef(_) => Atom::Unless { column: bare(node)?.to_string(), when: false, call: None },
            _ => return None,
        })
    }
}

/// What a statement says of one FROM item's row, or of the row a write writes.
#[derive(Default)]
pub(super) struct Facts {
    /// A column equal to a literal, and the call of `=` that says so, where one does.
    equals: Vec<(String, Node, Option<StrictCall>)>,
    /// A boolean column's value, and the call of `=` that says so, where one does.
    truths: Vec<(String, bool, Option<StrictCall>)>,
    /// A column that holds a value, and the checks the claim rests on.
    holds: Vec<(String, Vec<Check>)>,
}

/// A literal as a fact or a CHECK writes it: a constant, or a string cast to a type.
fn literal(node: &Node) -> Option<(&Val, Option<&protobuf::TypeName>)> {
    // A string read otherwise under `standard_conforming_strings = off` is no one value.
    let written = |c: &protobuf::AConst| !matches!(&c.val, Some(Val::Sval(s)) if !crate::literals::as_written(&s.sval));
    let found = match node.node.as_ref()? {
        NodeEnum::AConst(c) if !c.isnull => (c, None),
        NodeEnum::TypeCast(t) => match t.arg.as_deref()?.node.as_ref()? {
            NodeEnum::AConst(c) if !c.isnull && matches!(c.val, Some(Val::Sval(_))) => (c, Some(t.type_name.as_ref()?)),
            _ => return None,
        },
        _ => return None,
    };
    written(found.0).then_some((found.0.val.as_ref()?, found.1))
}

/// Whether two type names are written alike, neither with a modifier or array bounds.
fn same_type(a: &protobuf::TypeName, b: &protobuf::TypeName) -> bool {
    let names = |t: &protobuf::TypeName| -> Option<Vec<String>> {
        let plain = t.typmods.is_empty() && t.array_bounds.is_empty() && !t.setof && !t.pct_type;
        plain.then(|| t.names.iter().map(|n| match n.node.as_ref() {
            Some(NodeEnum::String(s)) => Some(s.sval.clone()),
            _ => None,
        }).collect::<Option<Vec<String>>>()).flatten()
    };
    names(a).is_some_and(|a| names(b).is_some_and(|b| a == b))
}

/// A stored column's type, as far as a CHECK's conjunct goes: its base type, and that type's
/// `typtype` (`b` for a base type, `e` an enum, `c` a row type).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Typed {
    pub oid: u32,
    pub typtype: char,
}

impl Typed {
    /// Whether the type's literals are one value in every session and every write, which a
    /// literal's text says: the strings, the integers, `bool`, `uuid` and an enum. A date reads by
    /// the session's `DateStyle`, a float by `extra_float_digits`, and a type of a user's (a
    /// composite or a range over such a type) by what it holds.
    fn session_free(self) -> bool {
        use crate::pgtypes::oid;
        matches!(self.oid, oid::TEXT | oid::VARCHAR | oid::BPCHAR | oid::INT2 | oid::INT4 | oid::INT8 | oid::BOOL | oid::UUID) || self.typtype == 'e'
    }

    /// Whether `IS NULL` of the column is whether it is NULL: of a base type or an enum, not of a
    /// row type, whose `IS NULL` is true of a value of NULL fields too, nor of a range over one.
    fn scalar(self) -> bool {
        matches!(self.typtype, 'b' | 'e')
    }
}

/// Whether a fact's literal and a CHECK's are the same value of a column of type `type_oid`: the
/// same constant, a string the fact leaves for the column's type to read where the CHECK cast it to
/// one of the types the server reads such a string as there (the column's own, or `text` for a
/// string), or the same string cast to the same type.
fn same_literal(fact: &Node, check: &Node, typed: Typed) -> bool {
    let (Some((fact_value, fact_type)), Some((check_value, check_type))) = (literal(fact), literal(check)) else { return false };
    if fact_value != check_value || !typed.session_free() {
        return false;
    }
    match (fact_type, check_type) {
        (None, None) => true,
        (None, Some(t)) => matches!(fact_value, Val::Sval(_)) && (typed.typtype == 'e' || type_named(t, &["text", "varchar", "bpchar", "uuid"])),
        (Some(a), Some(b)) => same_type(a, b),
        (Some(_), None) => false,
    }
}

/// The column a fact's operand reads, by the FROM item it is a column of, for certain.
fn column_of(node: &Node, level: &Level) -> Option<(String, String)> {
    let Some(NodeEnum::ColumnRef(c)) = node.node.as_ref() else { return None };
    let fields: Vec<&str> = c.fields.iter().map(|f| match f.node.as_ref() {
        Some(NodeEnum::String(s)) => Some(s.sval.as_str()),
        _ => None,
    }).collect::<Option<_>>()?;
    match fields.as_slice() {
        [column] => Some((level.reader_of(column)?, column.to_string())),
        [item, column] if level.has_column(item, column) => Some((item.to_string(), column.to_string())),
        _ => None,
    }
}

/// The facts about the row of the FROM item `item` that the tests, each a top-level conjunct of a
/// WHERE or an inner join's ON, give ([`Facts`]), with the WHERE's strict tests (`narrowed`).
pub(super) fn facts(item: &str, tests: &[&Node], level: &Level, narrowed: &[Narrowing]) -> Facts {
    use protobuf::{AExprKind, BoolExprType, BoolTestType};
    let mut facts = Facts::default();
    let mine = |node: &Node| column_of(node, level).filter(|(of, _)| of == item).map(|(_, column)| column);
    for &test in tests {
        match test.node.as_ref() {
            Some(NodeEnum::AExpr(e)) if e.kind == AExprKind::AexprOp as i32 => {
                let Some((operator, l, r)) = infix(e) else { continue };
                if operator != "=" {
                    continue;
                }
                let call = StrictCall { kind: Kind::Infix, name: operator, args: vec![l.clone(), r.clone()] };
                for (column, value) in [(l, r), (r, l)] {
                    let Some(column) = mine(column).filter(|_| literal(value).is_some()) else { continue };
                    if let Some(when) = boolean(value) {
                        facts.truths.push((column.clone(), when, Some(call.clone())));
                    }
                    facts.equals.push((column, value.clone(), Some(call.clone())));
                }
            }
            Some(NodeEnum::ColumnRef(_)) => facts.truths.extend(mine(test).map(|column| (column, true, None))),
            Some(NodeEnum::BoolExpr(b)) if b.boolop == BoolExprType::NotExpr as i32 => {
                if let [arg] = b.args.as_slice() {
                    facts.truths.extend(mine(arg).map(|column| (column, false, None)));
                }
            }
            Some(NodeEnum::BooleanTest(t)) => {
                let when = match BoolTestType::try_from(t.booltesttype) {
                    Ok(BoolTestType::IsTrue) => true,
                    Ok(BoolTestType::IsFalse) => false,
                    _ => continue,
                };
                facts.truths.extend(t.arg.as_deref().and_then(mine).map(|column| (column, when, None)));
            }
            _ => {}
        }
    }
    // A column a strict test of the WHERE reads, bare or by this item's name.
    for narrowing in narrowed.iter().filter(|n| n.expr.is_none()) {
        let column = match narrowing.column.as_slice() {
            [column] if level.reader_of(column).as_deref() == Some(item) => column,
            [of, column] if of == item && level.has_column(of, column) => column,
            _ => continue,
        };
        facts.holds.push((column.clone(), narrowing.checks.clone()));
    }
    facts
}

/// `node` with each bare column in it read as the column of the FROM item `item`.
fn qualified(node: &Node, item: &str) -> Node {
    let mut node = node.clone();
    fn walk(node: &mut Node, item: &str) {
        match node.node.as_mut() {
            Some(NodeEnum::ColumnRef(c)) if c.fields.len() == 1 => c.fields.insert(0, Node { node: Some(NodeEnum::String(protobuf::String { sval: item.to_string() })) }),
            Some(NodeEnum::TypeCast(t)) => {
                if let Some(arg) = t.arg.as_deref_mut() {
                    walk(arg, item);
                }
            }
            _ => {}
        }
    }
    walk(&mut node, item);
    node
}

/// The calls and checks that prove `atom` FALSE from `facts`, where they do. `item` qualifies the
/// CHECK's columns as the statement reads them, and `type_of` gives each column's base type.
fn falsified(atom: &Atom, facts: &Facts, item: &str, type_of: &dyn Fn(&str) -> Option<Typed>) -> Option<(Vec<StrictCall>, Vec<Check>)> {
    match atom {
        Atom::Differs { column, side, operator, values } => {
            let typed = type_of(column)?;
            // A cast to `text` reads a string column as it is.
            if !matches!(side.node.as_ref(), Some(NodeEnum::ColumnRef(_))) && !matches!(typed.oid, crate::pgtypes::oid::TEXT | crate::pgtypes::oid::VARCHAR) {
                return None;
            }
            facts.equals.iter().filter(|(c, _, _)| c == column).find_map(|(_, value, call)| {
                let matched = values.iter().find(|v| same_literal(value, v, typed))?;
                let own = StrictCall { kind: Kind::Infix, name: operator.clone(), args: vec![qualified(side, item), matched.clone()] };
                Some((call.iter().cloned().chain([own]).collect(), Vec::new()))
            })
        }
        Atom::Is { column, value, side, literal } => {
            if !matches!(type_of(column)?.oid, crate::pgtypes::oid::INT2 | crate::pgtypes::oid::INT4 | crate::pgtypes::oid::INT8) {
                return None;
            }
            facts.equals.iter().find(|(c, v, _)| c == column && integer(v).is_some_and(|n| n != *value)).map(|(_, _, call)| {
                let own = StrictCall { kind: Kind::Infix, name: "=".into(), args: vec![qualified(side, item), literal.clone()] };
                (call.iter().cloned().chain([own]).collect(), Vec::new())
            })
        }
        Atom::Missing(column) => facts.holds.iter().find(|(c, _)| c == column).filter(|_| type_of(column).is_some_and(Typed::scalar)).map(|(_, checks)| (Vec::new(), checks.clone())),
        // A column of another type taken as a truth value is one a user's cast turns into one.
        Atom::Unless { .. } if !matches!(atom_column(atom).and_then(type_of), Some(Typed { oid: crate::pgtypes::oid::BOOL, .. })) => None,
        Atom::Unless { column, when, call } => facts.truths.iter().find(|(c, value, _)| c == column && value == when).map(|(_, _, fact)| {
            let own = call.as_ref().map(|(l, r)| StrictCall { kind: Kind::Infix, name: "=".into(), args: vec![qualified(l, item), r.clone()] });
            (fact.iter().cloned().chain(own).collect(), Vec::new())
        }),
        Atom::Holds(_) | Atom::Other => None,
    }
}

/// The column a boolean test reads.
fn atom_column(atom: &Atom) -> Option<&str> {
    match atom {
        Atom::Unless { column, .. } => Some(column),
        _ => None,
    }
}

impl reylo_engine_core::implied::Conjunct for Atom {
    fn holds(&self) -> Option<&str> {
        match self {
            Atom::Holds(column) => Some(column),
            _ => None,
        }
    }
}

/// The names the relations of a FROM go by, through its joins but not under a join's alias, which
/// hides them, nor under an alias that renames their columns, each with whether it sits on a side of
/// an outer join that may null it.
fn items(from: &[Node]) -> Vec<(String, bool)> {
    fn walk(item: &Node, nullable: bool, out: &mut Vec<(String, bool)>) {
        match item.node.as_ref() {
            // An alias's column list renames the table's columns, which its CHECKs name as they are.
            Some(NodeEnum::RangeVar(rv)) if rv.alias.as_ref().is_some_and(|a| !a.colnames.is_empty()) => {}
            Some(NodeEnum::RangeVar(rv)) => out.push((rv.alias.as_ref().map_or_else(|| rv.relname.clone(), |a| a.aliasname.clone()), nullable)),
            Some(NodeEnum::JoinExpr(j)) if j.alias.is_none() => {
                let (left, right) = match protobuf::JoinType::try_from(j.jointype) {
                    Ok(protobuf::JoinType::JoinInner) => (false, false),
                    Ok(protobuf::JoinType::JoinLeft) => (false, true),
                    Ok(protobuf::JoinType::JoinRight) => (true, false),
                    _ => (true, true),
                };
                if let Some(l) = j.larg.as_deref() {
                    walk(l, nullable || left, out);
                }
                if let Some(r) = j.rarg.as_deref() {
                    walk(r, nullable || right, out);
                }
            }
            Some(NodeEnum::RangeTableSample(t)) => {
                if let Some(relation) = t.relation.as_deref() {
                    walk(relation, nullable, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for item in from {
        walk(item, false, &mut out);
    }
    out
}

impl Reader<'_> {
    /// The columns the CHECKs of each table of a FROM hold to a value in the rows the tests (the
    /// WHERE's top-level conjuncts and those of the ON of each inner join no outer join nulls a side
    /// of) and the WHERE's strict tests (`narrowed`) keep, as narrowings of the table's columns by
    /// the name it goes by. A table on a side an outer join may null takes only a claim a fact about
    /// its own row proves, which a row of NULLs fails.
    pub(super) fn implied(&mut self, from: &[Node], level: &Level, tests: &[&Node], narrowed: &[Narrowing]) -> Vec<Narrowing> {
        if self.dialect != crate::dialect::Dialect::Postgres {
            return Vec::new();
        }
        let mut out = Vec::new();
        let columns = self.columns;
        for (item, nullable) in items(from) {
            let Some(relation) = level.relation_of(&item).map(str::to_string) else { continue };
            let clauses = columns.checks(&relation);
            if clauses.is_empty() {
                continue;
            }
            let facts = facts(&item, tests, level, narrowed);
            // A column a stored row holds a value of: none for a virtual generated one, whose value
            // each read computes again, in its own session, where the CHECK read the writer's.
            let type_of = |column: &str| Some(Typed { oid: columns.type_of(&relation, column)?, typtype: columns.typtype(&relation, column)? });
            for Clause(branches) in clauses {
                for held in reylo_engine_core::implied::held(branches, |atom| falsified(atom, &facts, &item, &type_of)) {
                    if (nullable && !held.factual) || type_of(&held.column).is_none() {
                        continue;
                    }
                    let (calls, mut checks): (Vec<StrictCall>, Vec<Check>) = held.proofs.into_iter().fold((Vec::new(), Vec::new()), |(mut calls, mut checks), (c, k)| {
                        calls.extend(c);
                        checks.extend(k);
                        (calls, checks)
                    });
                    let Some(own) = self.call_checks(&calls) else { continue };
                    checks.extend(own);
                    out.push(Narrowing { column: vec![item.clone(), held.column], expr: None, checks });
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::super::{plan, Expr, Trust};
    use crate::dialect::Dialect;
    use crate::levels::Columns;
    use serde_json::json;

    /// A catalog of `tokens`, whose CHECKs are printed as the server prints them, `orgs` and
    /// `members`, as [`crate::cardinality::COLUMNS_QUERY`] answers.
    fn catalog() -> Columns {
        Columns::from_rows(&[
            vec![
                json!("tokens"),
                json!(["id", "org_id", "kind", "name", "secret", "user_id", "label", "tier"]),
                json!([23, 23, 25, 25, 25, 23, 1043, 1043]),
                json!(vec![true; 8]),
                json!(false),
                json!([23, 23, 25, 25, 25, 23, 1043, 1043]),
                json!([
                    "kind <> 'service'::text OR name IS NOT NULL",
                    "secret IS NOT NULL OR kind <> 'service'::text",
                    "kind <> ALL (ARRAY['user'::text, 'refresh'::text]) OR user_id IS NOT NULL",
                    "(tier)::text <> 'gold'::text OR label IS NOT NULL",
                ]),
                json!(vec!["b"; 8]),
            ],
            vec![json!("orgs"), json!(["id", "name"]), json!([23, 25]), json!([true, true]), json!(false), json!([23, 25]), json!([]), json!(["b", "b"])],
            // `c` of a row type, whose `IS NULL` holds of a row of NULL fields; `t` of a type a user's
            // cast reads as a truth value; `e` of an enum.
            vec![
                json!("cmp"),
                json!(["id", "c", "t", "e", "x", "y", "z", "v", "w", "vv"]),
                json!([23, 16500, 16600, 16700, 25, 25, 25, 25, 25, 25]),
                json!(vec![true; 10]),
                json!(false),
                json!([23, 16500, 16600, 16700, 25, 25, 25, 25, 25, 25]),
                json!(["c IS NULL OR x IS NOT NULL", "NOT t OR y IS NOT NULL", "e <> 'paid'::plan OR z IS NOT NULL", "v <> 'a'::text OR w IS NOT NULL", "vv IS NOT NULL"]),
                // `v` and `vv` are virtual generated columns, which hold no value of their own.
                json!(["b", "c", "b", "e", "b", "b", "b", null, "b", null]),
            ],
            vec![
                json!("members"),
                json!(["id", "active", "note", "reason", "deleted_at", "deleted_by", "nick"]),
                json!([23, 16, 25, 25, 1184, 25, 25]),
                json!(vec![true; 7]),
                json!(false),
                json!([23, 16, 25, 25, 1184, 25, 25]),
                json!(["NOT active OR note IS NOT NULL", "active OR reason IS NOT NULL", "deleted_at IS NULL OR deleted_by IS NOT NULL", "nick IS NOT NULL"]),
                json!(vec!["b"; 7]),
            ],
        ])
    }

    /// Whether each column of the select list is claimed non-null for certain.
    fn held(sql: &str) -> Vec<bool> {
        let p = plan(sql, Dialect::Postgres, &Trust::default(), &catalog());
        p.head.iter().map(|claim| matches!(claim, Some(Expr::NonNull(None)))).collect()
    }

    #[test]
    fn a_literal_the_where_equates_settles_a_conditional_check() {
        assert_eq!(held("SELECT name, secret, user_id FROM tokens WHERE org_id = $1 AND kind = 'service'"), [true, true, false]);
        assert_eq!(held("SELECT t.name, t.user_id FROM tokens t WHERE 'refresh' = t.kind"), [false, true]);
        assert_eq!(held("SELECT label FROM tokens WHERE tier = 'gold'"), [true]);
        // A parameter's value is not known, another literal leaves the branch true, and an OR may not have tested it.
        assert_eq!(held("SELECT name FROM tokens WHERE kind = $1"), [false]);
        assert_eq!(held("SELECT name FROM tokens WHERE kind = 'user'"), [false]);
        assert_eq!(held("SELECT name FROM tokens WHERE kind = 'service' OR id = 1"), [false]);
        // A literal cast to another type is another value, as far as this goes.
        assert_eq!(held("SELECT name FROM tokens WHERE kind = 'service'::name"), [false]);
        // An inner join's ON holds of every row; an outer join's ON does not.
        assert_eq!(held("SELECT t.name FROM orgs o JOIN tokens t ON t.org_id = o.id AND t.kind = 'service'"), [true]);
        assert_eq!(held("SELECT t.name FROM orgs o LEFT JOIN tokens t ON t.org_id = o.id AND t.kind = 'service'"), [false]);
        // A WHERE's fact about the nullable side keeps none of its rows of NULLs.
        assert_eq!(held("SELECT t.name FROM orgs o LEFT JOIN tokens t ON t.org_id = o.id WHERE t.kind = 'service'"), [true]);
        // Another FROM item's fact says nothing of this one's row.
        assert_eq!(held("SELECT b.name FROM tokens a JOIN tokens b ON b.org_id = a.org_id WHERE a.kind = 'service'"), [false]);
        // An alias's column list renames the columns the CHECK names.
        assert_eq!(held("SELECT t.name FROM tokens t (id, org_id, name, kind) WHERE t.kind = 'service'"), [false]);
        // A WITH query of the table's name is no table.
        assert_eq!(held("WITH tokens AS (SELECT 'service' AS kind, NULL::text AS name) SELECT name FROM tokens WHERE kind = 'service'"), [false]);
    }

    #[test]
    fn a_boolean_or_a_strict_test_settles_its_own_shapes() {
        assert_eq!(held("SELECT note, reason FROM members WHERE active"), [true, false]);
        assert_eq!(held("SELECT note, reason FROM members WHERE active IS TRUE"), [true, false]);
        assert_eq!(held("SELECT note, reason FROM members WHERE NOT active"), [false, true]);
        assert_eq!(held("SELECT note, reason FROM members WHERE active = false"), [false, true]);
        assert_eq!(held("SELECT deleted_by FROM members WHERE deleted_at > $1"), [true]);
        assert_eq!(held("SELECT deleted_by FROM members WHERE deleted_at IS NOT NULL"), [true]);
        assert_eq!(held("SELECT deleted_by FROM members"), [false]);
        // A CHECK of the column alone needs no fact, but a row of NULLs fails it.
        assert_eq!(held("SELECT nick FROM members"), [true]);
        assert_eq!(held("SELECT m.nick FROM orgs o LEFT JOIN members m ON m.id = o.id"), [false]);
    }

    #[test]
    fn a_conjunct_reads_only_where_the_columns_type_gives_it_its_meaning() {
        // A row of NULL fields is a value, and `IS NULL` of it is true.
        assert_eq!(held("SELECT x FROM cmp WHERE c > $1"), [false]);
        assert_eq!(held("SELECT x FROM cmp WHERE c IS NOT NULL"), [false]);
        // A column a user's cast reads as a truth value may read otherwise later.
        assert_eq!(held("SELECT y FROM cmp WHERE t"), [false]);
        // An enum's labels are one value everywhere.
        assert_eq!(held("SELECT z FROM cmp WHERE e = 'paid'"), [true]);
        // One element's COLLATE is the whole array's collation, under which `'user'` may match otherwise.
        let collated = super::Clause::read("kind <> ALL (ARRAY['user'::text, ('refresh'::text COLLATE \"C\")]) OR user_id IS NOT NULL");
        assert!(matches!(collated.as_slice(), [super::Clause(branches)] if branches[0] == [super::Atom::Other]));
        // A virtual generated column is what the reading session computes, not what the CHECK read.
        assert_eq!(held("SELECT w, vv FROM cmp WHERE v = 'a'"), [false, false]);
    }
}
