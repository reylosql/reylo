//! The order of a Postgres row value's fields (a composite type's, or a table's). Its binary form gives
//! each field's type and never its name, so Postgres and sqlx pair them by position, and the database a
//! query runs on may order them otherwise than the one it was typed with: two fields of one type would
//! trade places, and nothing fails. So a value is read by the names the row's own type gives its fields.

use crate::pg_binary::PgBinary;
use crate::BoxError as BoxDynError;

/// A row value's fields in the order its statement was typed with: each one's name, its type's id where that is
/// built in, else 0, and its own fields where it is a row value itself, or an array of one.
pub struct PgFields(pub &'static [(&'static str, u32, Option<&'static PgFields>)]);

/// Whether a value of the built-in type `live` is read as one of the type `typed`. One that isn't built in says
/// nothing here: it may be a domain over it.
fn held(live: u32, typed: u32) -> bool {
    const BUILT_IN: std::ops::Range<u32> = 1..10_000;
    typed == 0 || !BUILT_IN.contains(&live) || same_form(live, typed)
}

/// Whether two built-in types' values have one meaning and one binary form: texts, the two JSON types, whose
/// readers tell them apart, addresses and bit strings, and an array of each.
pub(crate) fn same_form(a: u32, b: u32) -> bool {
    const FORMS: [&[u32]; 8] = [&[25, 1043, 1042, 19, 705], &[114, 3802], &[869, 650], &[1560, 1562], &[1009, 1015, 1014, 1003], &[199, 3807], &[1041, 651], &[1561, 1563]];
    a == b || FORMS.iter().any(|form| form.contains(&a) && form.contains(&b))
}

impl std::fmt::Display for PgFields {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        list(f, self.0.iter().map(|(name, _, of)| (*name, of.map(|of| of as &dyn std::fmt::Display))))
    }
}

/// `(id, home (street, city))`.
fn list<'a>(f: &mut std::fmt::Formatter<'_>, fields: impl Iterator<Item = (&'a str, Option<&'a dyn std::fmt::Display>)>) -> std::fmt::Result {
    f.write_str("(")?;
    for (i, (name, of)) in fields.enumerate() {
        f.write_str(if i > 0 { ", " } else { "" })?;
        f.write_str(name)?;
        of.map_or(Ok(()), |of| write!(f, " {of}"))?;
    }
    f.write_str(")")
}

/// A type of the database a query runs on, as far as the row values in it go. A domain is its base.
pub(crate) enum Live {
    /// Each field's name, its type's id, and that type.
    Row(Vec<(String, u32, Live)>),
    Array(Box<Live>),
    Other,
}

impl std::fmt::Display for Live {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Live::Row(fields) => list(f, fields.iter().map(|(name, _, of)| (name.as_str(), of.row().map(|of| of as &dyn std::fmt::Display)))),
            Live::Array(of) => of.fmt(f),
            Live::Other => f.write_str("no row value"),
        }
    }
}

impl Live {
    #[cfg(feature = "tokio_postgres_0_7")]
    pub(crate) fn of_tokio(ty: &::tokio_postgres::types::Type) -> Live {
        use ::tokio_postgres::types::Kind;
        match ty.kind() {
            Kind::Domain(base) => Live::of_tokio(base),
            Kind::Array(element) => Live::Array(Box::new(Live::of_tokio(element))),
            Kind::Composite(fields) => Live::Row(fields.iter().map(|field| (field.name().to_owned(), field.type_().oid(), Live::of_tokio(field.type_()))).collect()),
            _ => Live::Other,
        }
    }

    /// The row type here, or the one an array here holds.
    fn row(&self) -> Option<&Live> {
        match self {
            Live::Row(_) => Some(self),
            Live::Array(of) => of.row(),
            Live::Other => None,
        }
    }

    /// How to read a value of it in `typed`'s order, or none where it lacks one of those fields. One added
    /// since is passed over.
    fn read_as(&self, typed: &PgFields) -> Option<Order> {
        match self {
            Live::Row(fields) => {
                let field = |(name, typed, of): &(&str, u32, Option<&PgFields>)| {
                    let at = fields.iter().position(|(here, _, _)| here == name)?;
                    let (_, id, ty) = &fields[at];
                    held(*id, *typed).then_some(())?;
                    Some((at, of.map_or(Some(Order::Same), |of| ty.read_as(of))?))
                };
                typed.0.iter().map(field).collect::<Option<_>>().map(Order::Fields)
            }
            Live::Array(of) => Some(Order::Each(Box::new(of.read_as(typed)?))),
            Live::Other => None,
        }
    }

    /// The first field of `typed`'s that is there as another built-in type.
    fn retyped(&self, typed: &PgFields) -> Option<&'static str> {
        let Some(Live::Row(fields)) = self.row() else { return None };
        typed.0.iter().find_map(|(name, typed, of)| {
            let (_, id, ty) = fields.iter().find(|(here, _, _)| here == name)?;
            if held(*id, *typed) { of.and_then(|of| ty.retyped(of)) } else { Some(*name) }
        })
    }
}

/// How to write a value again with its row values' fields in another order.
enum Order {
    Same,
    /// Each element of an array.
    Each(Box<Order>),
    /// For each field written, its place in the value read, and its own value's order.
    Fields(Vec<(usize, Order)>),
}

/// The next `n` bytes of `rest`.
fn take<'b>(rest: &mut &'b [u8], n: usize) -> Result<&'b [u8], BoxDynError> {
    let (taken, left) = rest.split_at_checked(n).ok_or("a row value shorter than it says")?;
    *rest = left;
    Ok(taken)
}

/// A value after its length, none for NULL.
fn value<'b>(rest: &mut &'b [u8]) -> Result<Option<&'b [u8]>, BoxDynError> {
    let len = i32::from_be_bytes(take(rest, 4)?.try_into()?);
    if len < 0 { Ok(None) } else { take(rest, len as usize).map(Some) }
}

impl Order {
    fn write(&self, mut bytes: &[u8], out: &mut Vec<u8>) -> Result<(), BoxDynError> {
        let bytes = &mut bytes;
        match self {
            Order::Same => out.extend_from_slice(bytes),
            Order::Each(order) => {
                // How many dimensions, whether an element is NULL, the elements' type, and each dimension's length and first index.
                let head = take(bytes, 12)?;
                let dimensions = u32::from_be_bytes(head[..4].try_into()?) as usize;
                out.extend_from_slice(head);
                out.extend_from_slice(take(bytes, dimensions * 8)?);
                while !bytes.is_empty() {
                    order.write_with_len(value(bytes)?, out)?;
                }
            }
            Order::Fields(fields) => {
                // Each field is its type's id, and its value.
                let count = u32::from_be_bytes(take(bytes, 4)?.try_into()?);
                let read = (0..count).map(|_| Ok((take(bytes, 4)?, value(bytes)?))).collect::<Result<Vec<_>, BoxDynError>>()?;
                out.extend_from_slice(&u32::try_from(fields.len())?.to_be_bytes());
                for (at, order) in fields {
                    let (id, value) = read.get(*at).ok_or("a row value with fewer fields than its type")?;
                    out.extend_from_slice(id);
                    order.write_with_len(*value, out)?;
                }
            }
        }
        Ok(())
    }

    fn write_with_len(&self, value: Option<&[u8]>, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
        let start = out.len();
        out.extend_from_slice(&(-1i32).to_be_bytes());
        if let Some(value) = value {
            self.write(value, out)?;
            let len = i32::try_from(out.len() - start - 4)?;
            out[start..start + 4].copy_from_slice(&len.to_be_bytes());
        }
        Ok(())
    }
}

/// A row value of the type `live`, which `name` names, read by its fields' names. An unnamed record says
/// nothing of them, and is read as it stands.
pub(crate) fn read_row_as<T: PgBinary>(live: &Live, name: &str, typed: &PgFields, bytes: &[u8]) -> Result<T, BoxDynError> {
    if live.row().is_none() {
        return T::decode_pg_binary(bytes, 0);
    }
    let order = live.read_as(typed).ok_or_else(|| other_fields(name, typed, live))?;
    let mut read = Vec::with_capacity(bytes.len());
    order.write(bytes, &mut read)?;
    T::decode_pg_binary(&read, 0)
}

fn other_fields(name: &str, typed: &PgFields, live: &Live) -> String {
    if let Some(field) = live.retyped(typed) {
        return format!("the field {field} of {name} has another type than when the query was typed: build again on this database's schema");
    }
    format!("the fields of {name} were {typed} when the query was typed, and are {live} on this database: build again on this database's schema")
}

/// On sqlx, whose `PgTypeInfo` holds a type's fields.
#[cfg(feature = "_sqlx")]
mod on_sqlx {
    use super::*;
    use crate::sqlx::postgres::{PgTypeInfo, PgTypeKind};
    use crate::sqlx::TypeInfo;

    fn live_of(ty: &PgTypeInfo) -> Live {
        let id = |ty: &PgTypeInfo| ty.oid().map_or(0, |oid| oid.0);
        match ty.kind() {
            PgTypeKind::Domain(base) => live_of(base),
            PgTypeKind::Array(element) => Live::Array(Box::new(live_of(element))),
            PgTypeKind::Composite(fields) => Live::Row(fields.iter().map(|(name, ty)| (name.to_string(), id(ty), live_of(ty))).collect()),
            _ => Live::Other,
        }
    }

    /// Whether every row value of the type has the fields `typed` has, in its order.
    fn in_order(ty: &PgTypeInfo, typed: &PgFields) -> bool {
        match ty.kind() {
            PgTypeKind::Domain(ty) | PgTypeKind::Array(ty) => in_order(ty, typed),
            PgTypeKind::Composite(fields) => {
                fields.len() == typed.0.len() && fields.iter().zip(typed.0).all(|((here, ty), (name, id, of))| here.as_str() == *name && held(ty.oid().map_or(0, |oid| oid.0), *id) && of.is_none_or(|of| in_order(ty, of)))
            }
            // An unnamed record says nothing of its fields' names.
            _ => true,
        }
    }

    /// A row value read by its fields' names, from the binary form of a value of the type `ty`.
    pub fn read_row<T: PgBinary>(ty: &PgTypeInfo, typed: &PgFields, bytes: &[u8]) -> Result<T, BoxDynError> {
        if in_order(ty, typed) {
            return T::decode_pg_binary(bytes, 0);
        }
        read_row_as(&live_of(ty), ty.name(), typed, bytes)
    }
}
#[cfg(feature = "_sqlx")]
pub use on_sqlx::read_row;

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: PgFields = PgFields(&[("given", 25, None), ("family", 25, None)]);
    const CARD: PgFields = PgFields(&[("main", 0, Some(&NAME)), ("n", 23, None), ("others", 0, Some(&NAME))]);

    fn row(fields: Vec<(&str, u32, Live)>) -> Live {
        Live::Row(fields.into_iter().map(|(name, id, ty)| (name.into(), id, ty)).collect())
    }

    fn record(fields: &[(u32, Option<Vec<u8>>)]) -> Vec<u8> {
        let mut out = (fields.len() as u32).to_be_bytes().to_vec();
        for (id, value) in fields {
            out.extend(id.to_be_bytes());
            out.extend(value.as_ref().map_or(-1, |v| v.len() as i32).to_be_bytes());
            out.extend(value.iter().flatten());
        }
        out
    }

    fn array(id: u32, elements: &[Option<Vec<u8>>]) -> Vec<u8> {
        let mut out = [1, 1, id, elements.len() as u32, 1].map(u32::to_be_bytes).concat();
        for value in elements {
            out.extend(value.as_ref().map_or(-1, |v| v.len() as i32).to_be_bytes());
            out.extend(value.iter().flatten());
        }
        out
    }

    fn read(live: &Live, typed: &PgFields, value: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        live.read_as(typed).unwrap().write(value, &mut out).unwrap();
        out
    }

    #[test]
    fn a_row_value_is_read_by_its_fields_names_at_any_depth() {
        let name = || row(vec![("family", 25, Live::Other), ("given", 25, Live::Other)]);
        let live = row(vec![("n", 23, Live::Other), ("others", 20001, Live::Array(Box::new(name()))), ("main", 20000, name())]);
        let text = |s: &str| (25, Some(s.as_bytes().to_vec()));
        let (ada, mary) = ([text("Ada"), text("Lovelace")], [text("Mary"), (25, None)]);
        let turned = |[given, family]: [(u32, Option<Vec<u8>>); 2]| record(&[family, given]);
        let here = record(&[(23, Some(vec![0, 0, 0, 1])), (20001, Some(array(20000, &[Some(turned(mary.clone())), None]))), (20000, Some(turned(ada.clone())))]);
        let typed = record(&[(20000, Some(record(&ada))), (23, Some(vec![0, 0, 0, 1])), (20001, Some(array(20000, &[Some(record(&mary)), None])))]);
        assert_eq!(read(&live, &CARD, &here), typed);
        // An array of them, and an empty one.
        let each = Live::Array(Box::new(name()));
        assert_eq!(read(&each, &NAME, &array(20000, &[Some(turned(ada.clone()))])), array(20000, &[Some(record(&ada))]));
        assert_eq!(read(&each, &NAME, &[0; 12]), [0; 12]);
    }

    #[test]
    fn a_field_of_another_type_is_refused_by_its_name() {
        // An int4's four bytes, which a float4 would read as another number.
        let card = |n| row(vec![("main", 20000, row(vec![("family", 1043, Live::Other), ("given", 25, Live::Other)])), ("n", n, Live::Other), ("others", 20001, Live::Array(Box::new(row(vec![("family", 25, Live::Other), ("given", 25, Live::Other)]))))]);
        assert!(card(23).read_as(&CARD).is_some() && card(20002).read_as(&CARD).is_some());
        assert!(card(700).read_as(&CARD).is_none());
        assert_eq!(other_fields("card", &CARD, &card(700)), "the field n of card has another type than when the query was typed: build again on this database's schema");
    }

    #[test]
    fn a_type_with_other_fields_is_read_where_it_has_each() {
        let more = row(vec![("id", 23, Live::Other), ("family", 25, Live::Other), ("given", 25, Live::Other)]);
        assert!(more.read_as(&NAME).is_some());
        let other = row(vec![("family", 25, Live::Other), ("nickname", 25, Live::Other)]);
        assert!(other.read_as(&NAME).is_none() && Live::Other.read_as(&NAME).is_none());
        let card = row(vec![("main", 20000, other), ("n", 23, Live::Other), ("others", 20001, Live::Array(Box::new(more)))]);
        assert!(card.read_as(&CARD).is_none());
        assert_eq!(
            other_fields("public.card", &CARD, &card),
            "the fields of public.card were (main (given, family), n, others (given, family)) when the query was typed, and are (main (family, nickname), n, others (id, family, given)) on this database: build again on this database's schema"
        );
    }
}
