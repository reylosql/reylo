//! The columns a table's CHECKs hold to a value in the rows a statement reads, on Postgres, and the
//! partial indexes that hold every row it reads ([`reylo_engine_core::implied`] has the rules every
//! database shares).
//!
//! Every row a scan of a table reads passed the CHECKs [`crate::cardinality::COLUMNS_QUERY`] lists.
//! One reader takes a CHECK or an index's predicate, as the server prints it, and the top-level tests
//! of the WHERE and of a join's ON to the same [`Condition`]: `=`, `<>`, IN and NOT IN over a column and
//! literals, IS [NOT] NULL, a `boolean` column, IS [NOT] TRUE and IS FALSE, and AND, OR and NOT.
//! A literal reads only where every session reads it alike: a string beside a string or an enum, an
//! integer, a boolean. A date turns on `DateStyle`, and `uuid` spells one value two ways.

use crate::infer::{builtin_name, Trust};
use crate::levels::{Columns, Level};
use crate::pgtypes::oid;
use crate::resolution::{Kind, Operand};
use reylo_engine_core::implied::{self as rules, held, implied, Condition};
use reylo_engine_core::literal::Literal;
use syntax::postgres::protobuf::{self, node::Node as NodeEnum, Node};

/// The first oid a database assigns to a type of its own, among them its enums.
pub(crate) const FIRST_USER_OID: u32 = 16384;

/// Reads conditions of one table's row.
struct Conditions<'r> {
    trust: &'r Trust,
    /// The name and the type of the table's column an expression is, a domain's by its base type.
    column: &'r dyn Fn(&Node) -> Option<(String, u32)>,
}

impl Conditions<'_> {
    fn read(&self, node: &Node) -> Condition {
        self.known(node).unwrap_or(Condition::Other)
    }

    fn known(&self, node: &Node) -> Option<Condition> {
        use protobuf::{AExprKind, BoolExprType, BoolTestType, NullTestType};
        Some(match node.node.as_ref()? {
            NodeEnum::BoolExpr(b) => {
                let mut of: Vec<Condition> = b.args.iter().map(|arg| self.read(arg)).collect();
                match BoolExprType::try_from(b.boolop).ok()? {
                    BoolExprType::AndExpr => Condition::All(of),
                    BoolExprType::OrExpr => Condition::any(of),
                    BoolExprType::NotExpr => Condition::not(of.pop()?),
                    _ => return None,
                }
            }
            NodeEnum::NullTest(t) => {
                let null = Condition::Null((self.column)(t.arg.as_deref()?)?.0);
                if t.nulltesttype == NullTestType::IsNull as i32 { null } else { Condition::not(null) }
            }
            // A test that is FALSE of NULL is an AND of one, whose NOT, true of NULL, is no test of the
            // column.
            NodeEnum::BooleanTest(t) => {
                let of = self.known(t.arg.as_deref()?)?;
                match BoolTestType::try_from(t.booltesttype).ok()? {
                    BoolTestType::IsTrue => Condition::All(vec![of]),
                    BoolTestType::IsFalse => Condition::All(vec![Condition::not(of)]),
                    BoolTestType::IsNotTrue => Condition::untrue(of),
                    _ => return None,
                }
            }
            NodeEnum::ColumnRef(_) => {
                let (column, ty) = (self.column)(node)?;
                (ty == oid::BOOL).then_some(Condition::OneOf(column, vec![Literal::Boolean(true)]))?
            }
            NodeEnum::AExpr(e) => {
                let operator = builtin_name(&e.name)?;
                let (left, right) = (e.lexpr.as_deref()?, e.rexpr.as_deref()?);
                let equal = match (AExprKind::try_from(e.kind).ok()?, right.node.as_ref()?) {
                    (AExprKind::AexprOp, _) => self.one_of(&operator, left, std::slice::from_ref(right)).or_else(|| self.one_of(&operator, right, std::slice::from_ref(left))).or_else(|| {
                        self.trust.resolves(Kind::Infix, &operator, &[Operand::Is(oid::BOOL); 2])?;
                        Some(Condition::same((self.known(left)?, None), (self.known(right)?, None)))
                    })?,
                    (AExprKind::AexprIn, NodeEnum::List(list)) => self.one_of(&operator, left, &list.items)?,
                    // `IN` and `NOT IN` as the server prints them, a `varchar` column's list under a cast.
                    (AExprKind::AexprOpAny, _) if operator == "=" => self.one_of_array(&operator, left, right)?,
                    (AExprKind::AexprOpAll, _) if operator == "<>" => self.one_of_array(&operator, left, right)?,
                    _ => return None,
                };
                match operator.as_str() {
                    "=" => equal,
                    "<>" => Condition::not(equal),
                    _ => return None,
                }
            }
            _ => return None,
        })
    }

    /// That a column is one of these literals, where `operator` compares it with each as the
    /// built-in does.
    fn one_of(&self, operator: &str, column: &Node, values: &[Node]) -> Option<Condition> {
        let (name, ty) = (self.column)(column)?;
        // The server compares a `varchar` as `text`, and prints the cast.
        let left = if matches!(column.node, Some(NodeEnum::TypeCast(_))) { oid::TEXT } else { ty };
        let values = values.iter().map(|value| {
            let (value, right) = literal(value, ty)?;
            self.trust.resolves(Kind::Infix, operator, &[Operand::Is(left), right])?;
            Some(value)
        });
        Some(Condition::one_of(name, values.collect::<Option<_>>()?))
    }

    /// That a column is one of an array's elements. An array has a type of its own, `text[]` where a
    /// string in it has no cast, and a `char` column is compared with one as `text`, where the spaces
    /// at the end of a literal count, as they do not in `=` or IN.
    fn one_of_array(&self, operator: &str, column: &Node, array: &Node) -> Option<Condition> {
        let cast = |node: &Node| matches!(node.node, Some(NodeEnum::TypeCast(_)));
        let elements = elements(array)?;
        let text = cast(array) || !elements.iter().all(cast);
        if text && (self.column)(column)?.1 == oid::BPCHAR {
            return None;
        }
        self.one_of(operator, column, elements)
    }
}

/// The elements of an array the server prints a list as, under no cast but one to `text[]`, which
/// keeps each as written.
fn elements(node: &Node) -> Option<&[Node]> {
    match node.node.as_ref()? {
        NodeEnum::AArrayExpr(array) => Some(&array.elements),
        NodeEnum::TypeCast(cast) if to_text(cast) == Some(1) => elements(cast.arg.as_deref()?),
        _ => None,
    }
}

/// How many dimensions the `text` a cast names has, where it names one with no modifier.
fn to_text(cast: &protobuf::TypeCast) -> Option<usize> {
    let name = cast.type_name.as_ref().filter(|name| name.typmods.is_empty())?;
    (builtin_name(&name.names).as_deref() == Some("text")).then_some(name.array_bounds.len())
}

/// A literal a column of type `ty` compares with as written, and its type as an operand.
fn literal(node: &Node, ty: u32) -> Option<(Literal, Operand)> {
    let (constant, cast) = match node.node.as_ref()? {
        NodeEnum::TypeCast(cast) => (cast.arg.as_deref()?, Some(cast.type_name.as_ref()?)),
        _ => (node, None),
    };
    let NodeEnum::AConst(constant) = constant.node.as_ref()? else { return None };
    let value = crate::literals::constant(constant)?;
    let string = match ty {
        oid::TEXT | oid::VARCHAR => &["text", "varchar"][..],
        oid::BPCHAR => &["bpchar"],
        _ => &[],
    };
    Some(match (&value, cast) {
        // Of the database's own types, an enum: only a literal of the type compares, and an array's or
        // a range's spells one value many ways, in brackets or after spaces.
        (Literal::Text(label), cast) if ty >= FIRST_USER_OID && !label.starts_with(['{', '[', '(', ' ']) => (value, cast.map_or(Operand::Unknown, |_| Operand::Is(ty))),
        (Literal::Text(_), None) if !string.is_empty() => (value, Operand::Unknown),
        (Literal::Text(_), Some(cast)) if cast.typmods.is_empty() && cast.array_bounds.is_empty() && string.contains(&builtin_name(&cast.names)?.as_str()) => (value, Operand::Is(if ty == oid::BPCHAR { ty } else { oid::TEXT })),
        // The server prints a negative number as `'-1'::integer`, and one of a `bigint` as `1::bigint`.
        (_, Some(cast)) if matches!(ty, oid::INT2 | oid::INT4 | oid::INT8) && cast.typmods.is_empty() && cast.array_bounds.is_empty() => {
            let name = builtin_name(&cast.names)?;
            let of = match name.as_str() {
                "int2" => oid::INT2,
                "int4" => oid::INT4,
                "int8" => oid::INT8,
                _ => return None,
            };
            (crate::literals::cast_to(&name, value)?, Operand::Is(of))
        }
        (Literal::Number(n), None) if matches!(ty, oid::INT2 | oid::INT4 | oid::INT8) && !n.contains(['.', 'e', 'E']) => (value, Operand::Is(oid::INT4)),
        (Literal::Boolean(_), None) if ty == oid::BOOL => (value, Operand::Is(oid::BOOL)),
        _ => return None,
    })
}

/// The column a comparison reads, past the cast to `text` a string column is compared under.
fn compared(node: &Node) -> &Node {
    match node.node.as_ref() {
        Some(NodeEnum::TypeCast(cast)) if to_text(cast) == Some(0) => cast.arg.as_deref().unwrap_or(node),
        _ => node,
    }
}

/// The name and the type of the table's column a side of a comparison reads, where `ty` gives each
/// column's and `own` tells the names of the table's own from another item's.
fn typed(node: &Node, ty: &dyn Fn(&str) -> Option<u32>, own: &dyn Fn(&[&str]) -> bool) -> Option<(String, u32)> {
    let read = compared(node);
    let Some(NodeEnum::ColumnRef(c)) = read.node.as_ref() else { return None };
    let fields: Vec<&str> = c.fields.iter().map(|f| match f.node.as_ref() {
        Some(NodeEnum::String(s)) => Some(s.sval.as_str()),
        _ => None,
    }).collect::<Option<_>>()?;
    let name = *fields.last()?;
    let ty = ty(name).filter(|ty| std::ptr::eq(read, node) || matches!(*ty, oid::TEXT | oid::VARCHAR))?;
    own(&fields).then(|| (name.to_string(), ty))
}

/// Whether a name is one the server prints a CHECK's or an index's own column by.
fn bare(fields: &[&str]) -> bool {
    fields.len() == 1
}

/// Whether `condition`, a conjunct of a partial index's predicate as the server prints it, is TRUE of
/// each row of the index's table that passed every one of `tests`, which hold each column of `equal`
/// to a value. `ty` gives the type of each of the table's columns, and `own` tells the names the tests
/// read them by.
pub(crate) fn admits(condition: &Node, tests: &[&Node], equal: &[String], trust: &Trust, ty: &dyn Fn(&str) -> Option<u32>, own: &dyn Fn(&[&str]) -> bool) -> bool {
    let stored = Conditions { trust, column: &|node| typed(node, ty, &bare) };
    let tested = Conditions { trust, column: &|node| typed(node, ty, own) };
    let facts: Vec<Condition> = tests.iter().map(|test| tested.read(test)).chain(equal.iter().map(Condition::holds)).collect();
    implied(&stored.read(condition), &facts)
}

/// A CHECK as the server prints it, as a condition of the table's row.
fn check(text: &str, conditions: &Conditions) -> Option<Condition> {
    let parsed = crate::stack::view(&format!("SELECT 1 WHERE {text}")).ok()?;
    let Some(NodeEnum::SelectStmt(select)) = parsed.protobuf.stmts.first()?.stmt.as_deref()?.node.as_ref() else { return None };
    Some(conditions.read(select.where_clause.as_deref()?))
}

/// The values each column of `relation` keeps to, by its name: those the CHECKs list for one that holds a
/// `text`, a `varchar` or a whole number, and the labels of the enum one is of. A `char` pads what it lists.
pub(crate) fn listed(columns: &Columns, relation: &str, trust: &Trust) -> Vec<(String, Vec<Literal>)> {
    let ty = |column: &str| columns.type_of(relation, column).filter(|ty| matches!(*ty, oid::TEXT | oid::VARCHAR | oid::INT2 | oid::INT4 | oid::INT8));
    let stored = Conditions { trust, column: &|node| typed(node, &ty, &bare) };
    let checks: Vec<Condition> = columns.listing(relation).iter().filter_map(|text| check(text, &stored)).collect();
    let labels = columns.of(relation).into_iter().flatten().enumerate().filter_map(|(at, column)| {
        let labels = columns.labels(columns.type_at(relation, at)?)?;
        Some((column.clone(), labels.iter().cloned().map(Literal::Text).collect()))
    });
    rules::listed(&checks, |_, _| true).into_iter().map(|(column, values)| (column.to_string(), values)).chain(labels).collect()
}

/// Which of `values`, a column's of type `ty`, a row that passed every one of `tests` may hold in it,
/// where `reads` tells the column's name from another's ([`rules::passing`]).
pub(crate) fn passing(values: Vec<Literal>, tests: &[&Node], ty: u32, trust: &Trust, reads: &dyn Fn(&Node) -> bool) -> Vec<Literal> {
    let column = |node: &Node| {
        let read = compared(node);
        (reads(read) && (std::ptr::eq(read, node) || matches!(ty, oid::TEXT | oid::VARCHAR))).then(|| (String::new(), ty))
    };
    let tested = Conditions { trust, column: &column };
    let facts: Vec<Condition> = tests.iter().map(|test| tested.read(test)).collect();
    rules::passing("", values, &facts)
}

/// The column, as `tests` write it, whose every value ([`listed`]) is one they are FALSE of, so that it is
/// NULL in a row each is TRUE of.
pub(crate) fn exhausted<'t>(level: &Level, columns: &Columns, trust: &Trust, tests: &[&'t Node]) -> Option<&'t Node> {
    fn compared_in<'t>(test: &'t Node, out: &mut Vec<&'t Node>) {
        match test.node.as_ref() {
            Some(NodeEnum::BooleanTest(t)) => t.arg.iter().for_each(|of| compared_in(of, out)),
            Some(NodeEnum::BoolExpr(b)) => b.args.iter().for_each(|of| compared_in(of, out)),
            Some(NodeEnum::AExpr(e)) => out.extend([&e.lexpr, &e.rexpr].into_iter().flatten().map(|side| compared(side)).filter(|side| matches!(side.node, Some(NodeEnum::ColumnRef(_))))),
            _ => {}
        }
    }
    let place = |node: &Node| {
        let Some(NodeEnum::ColumnRef(c)) = node.node.as_ref() else { return None };
        let names: Vec<&str> = c.fields.iter().map(|f| match f.node.as_ref() {
            Some(NodeEnum::String(s)) => Some(s.sval.as_str()),
            _ => None,
        }).collect::<Option<_>>()?;
        let (column, qualifier) = names.split_last()?;
        level.place_of(qualifier, column)
    };
    let mut read = Vec::new();
    tests.iter().for_each(|test| compared_in(test, &mut read));
    let mut seen = Vec::new();
    read.into_iter().find(|node| {
        let Some(at @ (item, position)) = place(node).filter(|at| !seen.contains(at)) else { return false };
        seen.push(at);
        let Some((relation, ty)) = level.relation_at(item).and_then(|relation| Some((relation, columns.type_at(relation, position)?))) else { return false };
        let name = columns.of(relation).and_then(|names| names.get(position));
        let Some((_, values)) = listed(columns, relation, trust).into_iter().find(|(column, _)| Some(column) == name) else { return false };
        let tested = Conditions { trust, column: &|node| typed(node, &|_| Some(ty), &|_| place(compared(node)) == Some(at)).map(|(_, ty)| (String::new(), ty)) };
        rules::excluded("", &values, &tests.iter().map(|test| tested.read(test)).collect::<Vec<_>>())
    })
}

/// The columns the CHECKs of each table of a FROM hold to a value in the rows `tests` keep, each
/// by the name its table goes by and its own. `tests` are the top-level conjuncts of the WHERE and
/// of the ON of each inner join no outer join nulls a side of, and `strict` the columns, as written,
/// a NULL in which fails one of them. Under an outer join (`outer`), a table may be a row of NULLs no
/// CHECK tested, unless a test keeps no such row.
pub(crate) fn columns(level: &Level, columns: &Columns, trust: &Trust, tests: &[&Node], strict: &[&[String]], outer: bool) -> Vec<[String; 2]> {
    let mut out = Vec::new();
    for (item, relation) in level.tables(columns) {
        let checks = columns.checks(relation);
        if checks.is_empty() {
            continue;
        }
        // The table's own column a name of the statement reads.
        let own = |fields: &[&str]| match fields {
            [column] => level.reader_of(column).as_deref() == Some(item),
            [of, column] => *of == item && level.has_column(of, column),
            _ => false,
        };
        let ty = |column: &str| columns.type_of(relation, column);
        let tested = Conditions { trust, column: &|node| typed(node, &ty, &own) };
        let mut facts: Vec<Condition> = tests.iter().map(|test| tested.read(test)).collect();
        for fields in strict {
            let fields: Vec<&str> = fields.iter().map(String::as_str).collect();
            facts.extend(fields.last().filter(|_| own(&fields)).map(|column| Condition::holds(*column)));
        }
        let stored = Conditions { trust, column: &|node| typed(node, &ty, &bare) };
        let checks: Vec<Condition> = checks.iter().filter_map(|text| check(text, &stored)).collect();
        out.extend(held(&checks, &facts, outer).into_iter().map(|column| [item.to_string(), column]));
    }
    out
}

#[cfg(test)]
mod tests {
    use crate::dialect::Dialect;
    use crate::infer::{plan, Expr, Trust};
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
            ],
            vec![json!("orgs"), json!(["id", "name"]), json!([23, 25]), json!([true, true]), json!(false), json!([23, 25]), json!([])],
            // `t` of a type a user's cast reads as a truth value, `e` of an enum, `d` a date.
            vec![
                json!("odd"),
                json!(["id", "t", "e", "d", "x", "y", "z"]),
                json!([23, 16600, 16700, 1082, 25, 25, 25]),
                json!(vec![true; 7]),
                json!(false),
                json!([23, 16600, 16700, 1082, 25, 25, 25]),
                json!(["NOT t OR y IS NOT NULL", "e <> 'paid'::plan OR z IS NOT NULL", "d <> '2026-01-02'::date OR x IS NOT NULL"]),
            ],
            vec![
                json!("shapes"),
                json!(["id", "kind", "tier", "radius", "side", "note"]),
                json!([23, 25, 1043, 23, 23, 25]),
                json!(vec![true; 6]),
                json!(false),
                json!([23, 25, 1043, 23, 23, 25]),
                json!([
                    "kind = 'circle'::text AND radius IS NOT NULL AND side IS NULL OR kind = 'square'::text AND side IS NOT NULL AND radius IS NULL",
                    "((tier)::text = ANY ((ARRAY['gold'::character varying, 'silver'::character varying])::text[])) = (note IS NOT NULL)",
                ]),
            ],
            // `k` a `char(3)`.
            vec![
                json!("padded"),
                json!(["id", "k", "note"]),
                json!([23, 1042, 25]),
                json!(vec![true; 3]),
                json!(false),
                json!([23, 1042, 25]),
                json!(["k = 'A '::bpchar OR note IS NOT NULL"]),
            ],
            vec![
                json!("members"),
                json!(["id", "active", "note", "reason", "deleted_at", "deleted_by", "nick"]),
                json!([23, 16, 25, 25, 1184, 25, 25]),
                json!(vec![true; 7]),
                json!(false),
                json!([23, 16, 25, 25, 1184, 25, 25]),
                json!(["NOT active OR note IS NOT NULL", "active OR reason IS NOT NULL", "deleted_at IS NULL OR deleted_by IS NOT NULL", "nick IS NOT NULL"]),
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
    fn a_check_reads_one_branch_per_kind_and_two_conditions_that_agree() {
        assert_eq!(held("SELECT radius, side FROM shapes WHERE kind = 'circle'"), [true, false]);
        assert_eq!(held("SELECT radius, side FROM shapes WHERE kind = 'square'"), [false, true]);
        assert_eq!(held("SELECT radius, side FROM shapes WHERE side IS NOT NULL"), [false, true]);
        assert_eq!(held("SELECT note FROM shapes WHERE tier = 'gold'"), [true]);
        assert_eq!(held("SELECT note FROM shapes WHERE tier IN ('gold', 'silver')"), [true]);
        assert_eq!(held("SELECT note FROM shapes WHERE tier IN ('gold', 'tin')"), [false]);
        // A test that was FALSE or NULL, as one before a CASE's branch was.
        assert_eq!(held("SELECT deleted_by FROM members WHERE (deleted_at IS NULL) IS NOT TRUE"), [true]);
        // A cast that cuts each element, and a list of none, which a row of NULLs passes.
        assert_eq!(held("SELECT note FROM shapes WHERE tier = ANY (ARRAY['gold', 'silver']::varchar(4)[])"), [false]);
        assert_eq!(held("SELECT m.nick FROM orgs o LEFT JOIN members m ON m.id = o.id WHERE m.note <> ALL (ARRAY[]::text[])"), [false]);
        // `where kind <> 'service'` leaves every other kind, among them one with no name.
        assert_eq!(held("SELECT name FROM tokens WHERE kind <> 'service'"), [false]);
    }

    #[test]
    fn a_char_column_reads_an_array_only_as_its_own_type() {
        let held = |test: &str| held(&format!("SELECT note FROM padded WHERE {test}"));
        for blanks_ignored in ["k <> 'A '", "k NOT IN ('A ', 'C ')", "k <> ALL (ARRAY['A '::bpchar])"] {
            assert_eq!(held(blanks_ignored), [true], "{blanks_ignored}");
        }
        // `text`, by which the stored 'A' is not 'A '.
        for as_text in ["k <> ALL (ARRAY['A '])", "k <> ALL (ARRAY['A ']::text[])", "k <> ALL (ARRAY['A '::bpchar]::text[])", "NOT k = ANY (ARRAY['A '])", "k <> 'A '::text"] {
            assert_eq!(held(as_text), [false], "{as_text}");
        }
    }

    #[test]
    fn a_comparison_reads_only_where_the_columns_type_gives_it_its_meaning() {
        // A column a user's cast reads as a truth value may read otherwise later.
        assert_eq!(held("SELECT y FROM odd WHERE t"), [false]);
        // An enum's labels are one value everywhere, and a date's text is the session's to read.
        assert_eq!(held("SELECT z FROM odd WHERE e = 'paid'"), [true]);
        assert_eq!(held("SELECT x FROM odd WHERE d = '2026-01-02'"), [false]);
    }
}
