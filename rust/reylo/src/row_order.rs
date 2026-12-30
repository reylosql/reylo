//! The order of a Postgres row value's fields (a composite type's, or a table's). Its binary form gives
//! each field's type and never its name, so Postgres and sqlx pair them by position, and the database a
//! query runs on may order them otherwise than the one it was typed with: two fields of one type would
//! trade places, and nothing fails. So a value is read by the names the row's own type gives its fields,
//! and written in the order the database says the parameter's type has them.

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
    /// The element's id, and its type.
    Array(u32, Box<Live>),
    Other,
}

impl std::fmt::Display for Live {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Live::Row(fields) => list(f, fields.iter().map(|(name, _, of)| (name.as_str(), of.row().map(|of| of as &dyn std::fmt::Display)))),
            Live::Array(_, of) => of.fmt(f),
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
            Kind::Array(element) => Live::Array(element.oid(), Box::new(Live::of_tokio(element))),
            Kind::Composite(fields) => Live::Row(fields.iter().map(|field| (field.name().to_owned(), field.type_().oid(), Live::of_tokio(field.type_()))).collect()),
            _ => Live::Other,
        }
    }

    /// The row type here, or the one an array here holds.
    fn row(&self) -> Option<&Live> {
        match self {
            Live::Row(_) => Some(self),
            Live::Array(_, of) => of.row(),
            Live::Other => None,
        }
    }

    /// How to read a value of it in `typed`'s order, or none where it lacks one of those fields. One added
    /// since is passed over.
    pub(crate) fn read_as(&self, typed: &PgFields) -> Option<Order> {
        self.arrange(|fields| {
            let field = |(name, typed, of): &(&str, u32, Option<&PgFields>)| {
                let at = fields.iter().position(|(here, _, _)| here == name)?;
                let (_, id, ty) = &fields[at];
                held(*id, *typed).then_some(())?;
                Some((at, *id, of.map_or(Some(Order::Same), |of| ty.read_as(of))?))
            };
            typed.0.iter().map(field).collect()
        })
    }

    /// How to write a value in `typed`'s order as one of it, or none where the two have other fields.
    pub(crate) fn write_from(&self, typed: &PgFields) -> Option<Order> {
        self.arrange(|fields| {
            let field = |(here, id, ty): &(String, u32, Live)| {
                let at = typed.0.iter().position(|(name, _, _)| here == name)?;
                held(*id, typed.0[at].1).then_some(())?;
                Some((at, *id, typed.0[at].2.map_or(Some(Order::Same), |of| ty.write_from(of))?))
            };
            (fields.len() == typed.0.len()).then(|| fields.iter().map(field).collect())?
        })
    }

    /// The first field of `typed`'s that is there as another built-in type.
    fn retyped(&self, typed: &PgFields) -> Option<&'static str> {
        let Some(Live::Row(fields)) = self.row() else { return None };
        typed.0.iter().find_map(|(name, typed, of)| {
            let (_, id, ty) = fields.iter().find(|(here, _, _)| here == name)?;
            if held(*id, *typed) { of.and_then(|of| ty.retyped(of)) } else { Some(*name) }
        })
    }

    fn arrange(&self, row: impl Fn(&[(String, u32, Live)]) -> Option<Vec<(usize, u32, Order)>> + Copy) -> Option<Order> {
        match self {
            Live::Row(fields) => row(fields).map(Order::Fields),
            Live::Array(id, of) => Some(Order::Each(*id, Box::new(of.arrange(row)?))),
            Live::Other => None,
        }
    }
}

/// How to write a value again with its row values' fields in another order.
pub enum Order {
    Same,
    /// Each element of an array, whose type has this id.
    Each(u32, Box<Order>),
    /// For each field written, its place in the value read, its type's id, and its own value's order.
    Fields(Vec<(usize, u32, Order)>),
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
    fn write(&self, mut value_: &[u8], out: &mut Vec<u8>) -> Result<(), BoxDynError> {
        // The type a value says it has, which Postgres holds a built-in one to. sqlx writes 0 for one it has
        // yet to look up by its name.
        let id = |said: &[u8], id: u32| if said == [0; 4] { id.to_be_bytes() } else { [said[0], said[1], said[2], said[3]] };
        let bytes = &mut value_;
        match self {
            Order::Same => out.extend_from_slice(bytes),
            Order::Each(element, order) => {
                // How many dimensions, whether an element is NULL, the elements' type, and each dimension's length and first index.
                let head = take(bytes, 12)?;
                let dimensions = u32::from_be_bytes(head[..4].try_into()?) as usize;
                out.extend_from_slice(&head[..8]);
                out.extend_from_slice(&id(&head[8..], *element));
                out.extend_from_slice(take(bytes, dimensions * 8)?);
                while !bytes.is_empty() {
                    order.write_with_len(value(bytes)?, out)?;
                }
            }
            Order::Fields(fields) => {
                let count = u32::from_be_bytes(take(bytes, 4)?.try_into()?);
                let read = (0..count).map(|_| Ok((take(bytes, 4)?, value(bytes)?))).collect::<Result<Vec<_>, BoxDynError>>()?;
                out.extend_from_slice(&u32::try_from(fields.len())?.to_be_bytes());
                for (at, ty, order) in fields {
                    let (said, value) = read.get(*at).ok_or("a row value with fewer fields than its type")?;
                    out.extend_from_slice(&id(said, *ty));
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

/// `bytes`, a value with `typed`'s fields, in the order of the type `live`.
#[cfg(feature = "tokio_postgres_0_7")]
pub(crate) fn write_row(live: &Live, name: &str, typed: &PgFields, bytes: &[u8]) -> Result<Vec<u8>, BoxDynError> {
    let order = live.write_from(typed).ok_or_else(|| other_fields(name, typed, live))?;
    let mut written = Vec::with_capacity(bytes.len());
    order.write(bytes, &mut written)?;
    Ok(written)
}

fn other_fields(name: &str, typed: &PgFields, live: &Live) -> String {
    if let Some(field) = live.retyped(typed) {
        return format!("the field {field} of {name} has another type than when the query was typed: build again on this database's schema");
    }
    format!("the fields of {name} were {typed} when the query was typed, and are {live} on this database: build again on this database's schema")
}

/// On sqlx, which reads a type's fields with the connection, before the statement that binds a value of it.
#[cfg(feature = "_sqlx")]
mod on_sqlx {
    use super::*;
    use crate::sqlx::encode::IsNull;
    use crate::sqlx::postgres::types::Oid;
    use crate::sqlx::postgres::{PgArgumentBuffer, PgConnection, PgPool, PgTypeInfo, PgTypeKind, Postgres};
    use crate::sqlx::{self, Column, Encode, Executor, Statement, Type};
    use futures_util::future::BoxFuture;
    use std::collections::HashMap;

    fn live_of(ty: &PgTypeInfo) -> Live {
        let id = |ty: &PgTypeInfo| ty.oid().map_or(0, |oid| oid.0);
        match ty.kind() {
            PgTypeKind::Domain(base) => live_of(base),
            PgTypeKind::Array(element) => Live::Array(id(element), Box::new(live_of(element))),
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
        read_row_as(&live_of(ty), sqlx::TypeInfo::name(ty), typed, bytes)
    }

    /// What a query that binds a row value runs on: a `&PgPool` or a `&mut PgConnection`, as every query does.
    /// It first asks the database in which order the value's type has its fields, once for as long as a
    /// connection is open, so it needs the connection twice, which an [`sqlx::Executor`] alone doesn't give.
    #[diagnostic::on_unimplemented(
        message = "a query that binds a row value doesn't run on `{Self}`",
        note = "pass a `&PgPool` or a `&mut PgConnection`, as `&mut *tx` is; a function generic over what it runs on takes an `impl reylo::PgSession<'_>`"
    )]
    pub trait PgSession<'c>: Executor<'c, Database = Postgres> {
        /// The same pool or connection, for one statement before the query's own.
        #[doc(hidden)]
        fn lend(&mut self) -> impl Executor<'_, Database = Postgres>;
    }

    impl<'c> PgSession<'c> for &'c PgPool {
        fn lend(&mut self) -> impl Executor<'_, Database = Postgres> {
            *self
        }
    }

    impl<'c> PgSession<'c> for &'c mut PgConnection {
        fn lend(&mut self) -> impl Executor<'_, Database = Postgres> {
            &mut **self
        }
    }

    /// The order the parameter `param` is written in, a value of the type `name`, on the database `db` is on.
    /// `null` is a statement that returns a NULL of the type. Boxed, so that a spawned query's future, which
    /// holds this one, is `Send` whatever `C`'s lifetime.
    pub fn row_order<'a, 'c: 'a, C: PgSession<'c> + 'a>(db: &'a mut C, null: &'static str, name: &'static str, typed: &'static PgFields, param: &'static str) -> BoxFuture<'a, sqlx::Result<Order>> {
        Box::pin(async move {
            #[cfg(feature = "sqlx_0_9")]
            let null = sqlx::SqlSafeStr::into_sql_str(null);
            // sqlx keeps a statement it has prepared, and the types in it, for as long as the connection is open.
            let statement = db.lend().prepare(null).await?;
            let kept = statement.columns().first().map_or(Live::Other, |column| live_of(column.type_info()));
            if let Some(order) = kept.write_from(typed) {
                return Ok(order);
            }
            // One it can't be written as may have been put right since, so the catalog says what it is now.
            let live = in_catalog(db.lend(), name).await?;
            live.write_from(typed).ok_or_else(|| sqlx::Error::Encode(format!("the parameter {param} can't be written: {}", other_fields(name.trim_end_matches("[]"), typed, &live)).into()))
        })
    }

    /// The type `name` as the catalog has it now.
    async fn in_catalog(db: impl Executor<'_, Database = Postgres>, name: &str) -> sqlx::Result<Live> {
        const SQL: &str = "with recursive t(oid) as (
      select $1::regtype::oid
      union
      select n.oid from t join pg_catalog.pg_type p on p.oid = t.oid cross join lateral (
        select a.atttypid from pg_catalog.pg_attribute a where p.typrelid <> 0 and a.attrelid = p.typrelid and a.attnum > 0 and not a.attisdropped
        union all select p.typbasetype
        union all select p.typelem
      ) n(oid) where n.oid >= 10000
    )
    select p.oid, p.typbasetype, p.typelem, a.names, a.types from t join pg_catalog.pg_type p on p.oid = t.oid cross join lateral (
      select coalesce(array_agg(a.attname::text order by a.attnum), '{}') as names, coalesce(array_agg(a.atttypid order by a.attnum), '{}') as types
      from pg_catalog.pg_attribute a where p.typrelid <> 0 and a.attrelid = p.typrelid and a.attnum > 0 and not a.attisdropped
    ) a
    order by p.oid = $1::regtype desc";
        type Known = (Oid, Oid, Oid, Vec<String>, Vec<Oid>);
        let rows: Vec<Known> = sqlx::query_as(SQL).bind(name).fetch_all(db).await?;
        fn live(types: &HashMap<u32, &Known>, id: u32) -> Live {
            match types.get(&id) {
                Some((_, base, _, _, _)) if base.0 != 0 => live(types, base.0),
                Some((_, _, _, names, fields)) if !names.is_empty() => Live::Row(names.iter().zip(fields).map(|(name, ty)| (name.clone(), ty.0, live(types, ty.0))).collect()),
                Some((_, _, element, _, _)) if element.0 != 0 => Live::Array(element.0, Box::new(live(types, element.0))),
                _ => Live::Other,
            }
        }
        let types = rows.iter().map(|row| (row.0 .0, row)).collect();
        // The type itself is the first.
        Ok(rows.first().map_or(Live::Other, |first| live(&types, first.0 .0)))
    }

    /// A row value, or an array of them, as the parameter it is written for.
    pub struct PgRowValue {
        ty: PgTypeInfo,
        bytes: Option<Vec<u8>>,
    }

    /// `value` with its row values' fields in `order` ([`row_order`]).
    pub fn row_value<'q, T: Encode<'q, Postgres> + Type<Postgres>>(value: T, order: &Order) -> sqlx::Result<PgRowValue> {
        let mut typed = PgArgumentBuffer::default();
        let written = value.encode_by_ref(&mut typed).and_then(|null| match null {
            IsNull::Yes => Ok(None),
            IsNull::No => {
                let mut bytes = Vec::with_capacity(typed.len());
                order.write(&typed, &mut bytes).map(|()| Some(bytes))
            }
        });
        Ok(PgRowValue { ty: value.produces().unwrap_or_else(T::type_info), bytes: written.map_err(sqlx::Error::Encode)? })
    }

    impl Type<Postgres> for PgRowValue {
        /// Never declared: each value says its own ([`Encode::produces`]).
        fn type_info() -> PgTypeInfo {
            PgTypeInfo::with_oid(Oid(2249))
        }
    }

    impl Encode<'_, Postgres> for PgRowValue {
        fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
            let Some(bytes) = &self.bytes else { return Ok(IsNull::Yes) };
            buf.extend_from_slice(bytes);
            Ok(IsNull::No)
        }

        fn produces(&self) -> Option<PgTypeInfo> {
            Some(self.ty.clone())
        }
    }
}
#[cfg(feature = "_sqlx")]
pub use on_sqlx::{read_row, row_order, row_value, PgRowValue, PgSession};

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

    fn written(order: Order, value: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        order.write(value, &mut out).unwrap();
        out
    }

    #[test]
    fn a_row_value_is_written_and_read_by_its_fields_names_at_any_depth() {
        let name = || row(vec![("family", 25, Live::Other), ("given", 25, Live::Other)]);
        let live = row(vec![("n", 23, Live::Other), ("others", 20001, Live::Array(20000, Box::new(name()))), ("main", 20000, name())]);
        let text = |s: &str| (25, Some(s.as_bytes().to_vec()));
        let (ada, mary) = ([text("Ada"), text("Lovelace")], [text("Mary"), (25, None)]);
        let turned = |[given, family]: [(u32, Option<Vec<u8>>); 2]| record(&[family, given]);
        // As sqlx writes it: each type named, whose id it has yet to look up, a 0, and any other by its id.
        let typed = record(&[(0, Some(record(&ada))), (23, Some(vec![0, 0, 0, 1])), (0, Some(array(0, &[Some(record(&mary)), None])))]);
        let here = record(&[(23, Some(vec![0, 0, 0, 1])), (20001, Some(array(20000, &[Some(turned(mary.clone())), None]))), (20000, Some(turned(ada.clone())))]);
        assert_eq!(written(live.write_from(&CARD).unwrap(), &typed), here);
        let back = record(&[(20000, Some(record(&ada))), (23, Some(vec![0, 0, 0, 1])), (20001, Some(array(20000, &[Some(record(&mary)), None])))]);
        assert_eq!(written(live.read_as(&CARD).unwrap(), &here), back);
        // An array of them, and an empty one.
        let each = Live::Array(20000, Box::new(name()));
        assert_eq!(written(each.write_from(&NAME).unwrap(), &array(0, &[Some(record(&ada))])), array(20000, &[Some(turned(ada))]));
        assert_eq!(written(each.write_from(&NAME).unwrap(), &[0; 12]), [&[0; 8][..], &20000u32.to_be_bytes()].concat());
    }

    #[test]
    fn a_field_of_another_type_is_refused_by_its_name() {
        // An int4's four bytes, which a float4 would read as another number.
        let card = |n| row(vec![("main", 20000, row(vec![("family", 1043, Live::Other), ("given", 25, Live::Other)])), ("n", n, Live::Other), ("others", 20001, Live::Array(20000, Box::new(row(vec![("family", 25, Live::Other), ("given", 25, Live::Other)]))))]);
        assert!(card(23).read_as(&CARD).is_some() && card(23).write_from(&CARD).is_some() && card(20002).read_as(&CARD).is_some());
        assert!(card(700).read_as(&CARD).is_none() && card(700).write_from(&CARD).is_none());
        assert_eq!(other_fields("card", &CARD, &card(700)), "the field n of card has another type than when the query was typed: build again on this database's schema");
    }

    #[test]
    fn a_type_with_other_fields_is_read_where_it_has_each_and_never_written() {
        let more = row(vec![("id", 23, Live::Other), ("family", 25, Live::Other), ("given", 25, Live::Other)]);
        assert!(more.read_as(&NAME).is_some() && more.write_from(&NAME).is_none());
        let other = row(vec![("family", 25, Live::Other), ("nickname", 25, Live::Other)]);
        assert!(other.read_as(&NAME).is_none() && other.write_from(&NAME).is_none() && Live::Other.write_from(&NAME).is_none());
        let card = row(vec![("main", 20000, other), ("n", 23, Live::Other), ("others", 20001, Live::Array(20000, Box::new(more)))]);
        assert!(card.write_from(&CARD).is_none());
        assert_eq!(
            other_fields("public.card", &CARD, &card),
            "the fields of public.card were (main (given, family), n, others (given, family)) when the query was typed, and are (main (family, nickname), n, others (id, family, given)) on this database: build again on this database's schema"
        );
    }
}
