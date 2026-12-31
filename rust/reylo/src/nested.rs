//! [`Nested`], what an array holds where the project file sets `allow_nested_arrays: true`, and how it is read
//! and bound. A Postgres array's type says nothing of its dimensions, so each is then a list of either.

use crate::fit::{Fit, Limit};
use crate::structured::Wire;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::value::RawValue;

/// What a Postgres array of any number of dimensions holds: a list of them, one dimension down, or a value.
///
/// With `allow_nested_arrays: true` in `.reylo.yaml`, a column of type `int[]` is a `Vec<Nested<Option<i32>>>`:
///
/// ```
/// use reylo::Nested;
///
/// // `{{1,2},{3,4}}`, and `{1,2}`.
/// let grid: Vec<Nested<i32>> = vec![vec![1, 2].into(), vec![3, 4].into()];
/// let flat = vec![Nested::Item(1), Nested::Item(2)];
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged, expecting = "expected a value of the array's type, or a list of them")]
pub enum Nested<T> {
    /// The arrays, or the values, one dimension down. Each list of one dimension has the same length.
    List(Vec<Nested<T>>),
    /// A value of the array.
    Item(T),
}

impl<T> From<Vec<T>> for Nested<T> {
    fn from(values: Vec<T>) -> Self {
        Nested::List(values.into_iter().map(Nested::Item).collect())
    }
}

/// `list` with each value in it through `to`.
#[doc(hidden)]
pub fn nest<T, U>(list: Vec<Nested<T>>, to: &mut impl FnMut(T) -> U) -> Vec<Nested<U>> {
    let one = |value| match value {
        Nested::List(list) => Nested::List(nest(list, to)),
        Nested::Item(value) => Nested::Item(to(value)),
    };
    list.into_iter().map(one).collect()
}

/// [`nest`], of values borrowed.
#[doc(hidden)]
pub fn nest_ref<'a, T, U>(list: &'a [Nested<T>], to: &mut impl FnMut(&'a T) -> U) -> Vec<Nested<U>> {
    let one = |value: &'a _| match value {
        Nested::List(list) => Nested::List(nest_ref(list, to)),
        Nested::Item(value) => Nested::Item(to(value)),
    };
    list.iter().map(one).collect()
}

impl<T: Fit> Fit for Nested<T> {
    type Sent = Nested<T::Sent>;
    fn fit(self, limit: Limit) -> Result<Self::Sent, String> {
        Ok(match self {
            Nested::List(list) => Nested::List(list.fit(limit)?),
            Nested::Item(value) => Nested::Item(value.fit(limit)?),
        })
    }
}

impl<M, T: Wire<M>> Wire<M> for Nested<T> {
    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Nested::List(list) => list.serialize_wire(serializer),
            Nested::Item(value) => value.serialize_wire(serializer),
        }
    }
}

/// An array of any number of dimensions, as it is about to be sent.
#[doc(hidden)]
pub trait Lists {
    /// How long each dimension is, which every list of one dimension shares; or why no Postgres array is as this
    /// one. Inside a row Postgres would take a list beside a value for a text of its JSON, and an array of empty
    /// lists, which it holds as one of no dimensions, would come back as another value.
    fn dimensions(&self) -> Result<Vec<usize>, &'static str>;
}

impl<T> Lists for [Nested<T>] {
    fn dimensions(&self) -> Result<Vec<usize>, &'static str> {
        shared(self.iter().map(|value| match value {
            Nested::List(list) => list.dimensions(),
            Nested::Item(_) => Ok(Vec::new()),
        }))
    }
}

impl<T> Lists for Vec<Nested<T>> {
    fn dimensions(&self) -> Result<Vec<usize>, &'static str> {
        self.as_slice().dimensions()
    }
}

impl<T: Lists> Lists for Option<T> {
    fn dimensions(&self) -> Result<Vec<usize>, &'static str> {
        self.as_ref().map_or(Ok(Vec::new()), T::dimensions)
    }
}

/// The dimensions of a list whose values have `inner`'s.
fn shared(mut inner: impl Iterator<Item = Result<Vec<usize>, &'static str>>) -> Result<Vec<usize>, &'static str> {
    let Some(first) = inner.next().transpose()? else { return Ok(vec![0]) };
    if first.contains(&0) {
        return Err("a Postgres array can't keep an empty list inside another");
    }
    let mut length = 1;
    for other in inner {
        if other? != first {
            return Err("a Postgres array has lists of one length in each dimension, and this one's differ");
        }
        length += 1;
    }
    Ok([vec![length], first].concat())
}

/// Refuses the member `name` of a row where no Postgres array is as its lists are.
#[doc(hidden)]
pub fn even<T: Lists, E: serde::ser::Error>(name: &str, value: &T) -> Result<(), E> {
    value.dimensions().map(|_| ()).map_err(|why| E::custom(format!("the member {name} can't be sent: {why}")))
}

/// [`even`], of the JSON a crate's own type writes for an array.
pub(crate) fn even_json(text: &RawValue) -> Result<Vec<usize>, &'static str> {
    match serde_json::from_str::<Vec<&RawValue>>(text.get()) {
        Ok(list) => shared(list.into_iter().map(even_json)),
        Err(_) => Ok(Vec::new()),
    }
}

/// Refuses a composite's field that is an array of whole arrays, as one of a domain over an array type is: inside a
/// row Postgres would read each as another dimension.
#[doc(hidden)]
pub fn whole_arrays<T: Serialize, S: Serializer>(value: &T, serializer: S) -> Result<S::Ok, S::Error> {
    match serde_json::to_string(value).map_err(serde::ser::Error::custom)?.as_str() {
        "null" | "[]" => value.serialize(serializer),
        _ => Err(serde::ser::Error::custom("an array of a domain over an array can't be written inside a row: take it as text, and cast it in the statement")),
    }
}

#[cfg(feature = "postgres")]
pub use postgres::{BindNested, PgNested, PgOptNested};

#[cfg(feature = "postgres")]
mod postgres {
    use super::{Lists, Nested};
    use crate::pg_binary::{decode_pg_array, write_with_len, PgBinary, PgType, PgWrite};
    use crate::row_order::PgFields;
    use crate::BoxError as BoxDynError;
    use std::marker::PhantomData;

    /// Reads an array whose elements are never NULL, each a `T`. `E` is the type sqlx knows an element by, which
    /// the column is checked against.
    #[doc(hidden)]
    pub struct PgNested<T, E>(pub Vec<Nested<T>>, PhantomData<E>);

    /// [`PgNested`], whose elements may be NULL.
    #[doc(hidden)]
    pub struct PgOptNested<T, E>(pub Vec<Nested<Option<T>>>, PhantomData<E>);

    /// `values` in lists of each length of `dimensions`, the last the innermost.
    fn listed<T>(dimensions: &[usize], values: &mut impl Iterator<Item = T>) -> Vec<Nested<T>> {
        match dimensions {
            [] => Vec::new(),
            [length] => values.take(*length).map(Nested::Item).collect(),
            [length, inner @ ..] => (0..*length).map(|_| Nested::List(listed(inner, values))).collect(),
        }
    }

    impl<T: PgBinary, E> PgBinary for PgNested<T, E> {
        const FIELDS: Option<&'static PgFields> = T::FIELDS;

        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
            let (dimensions, values) = decode_pg_array::<T>(bytes)?;
            let values = values.into_iter().collect::<Option<Vec<T>>>().ok_or("unexpected NULL element in non-null Postgres array")?;
            Ok(PgNested(listed(&dimensions, &mut values.into_iter()), PhantomData))
        }
    }

    impl<T: PgBinary, E> PgBinary for PgOptNested<T, E> {
        const FIELDS: Option<&'static PgFields> = T::FIELDS;

        fn decode_pg_binary(bytes: &[u8], _oid: u32) -> Result<Self, BoxDynError> {
            let (dimensions, values) = decode_pg_array::<T>(bytes)?;
            Ok(PgOptNested(listed(&dimensions, &mut values.into_iter()), PhantomData))
        }
    }

    /// Binds an array of any number of dimensions, each value a `T`.
    #[doc(hidden)]
    pub struct BindNested<T>(pub Vec<Nested<T>>);

    fn values<'a, T>(list: &'a [Nested<T>], each: &mut impl FnMut(&'a T) -> Result<(), BoxDynError>) -> Result<(), BoxDynError> {
        list.iter().try_for_each(|value| match value {
            Nested::List(list) => values(list, each),
            Nested::Item(value) => each(value),
        })
    }

    impl<T: PgWrite> PgWrite for BindNested<T> {
        fn write_pg(&self, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
            let dimensions = self.0.dimensions()?;
            let mut nulls = false;
            values(&self.0, &mut |value: &T| { nulls |= value.is_null(); Ok(()) })?;
            let count = if dimensions.contains(&0) { 0 } else { dimensions.len() };
            out.extend_from_slice(&i32::try_from(count)?.to_be_bytes());
            out.extend_from_slice(&i32::from(nulls).to_be_bytes());
            out.extend_from_slice(&ty.element.to_be_bytes());
            for length in &dimensions[..count] {
                out.extend_from_slice(&i32::try_from(*length)?.to_be_bytes());
                out.extend_from_slice(&1i32.to_be_bytes());
            }
            values(&self.0, &mut |value| write_with_len(value, PgType::of(ty.element), out))
        }
    }

    #[cfg(feature = "_sqlx")]
    mod on_sqlx {
        use super::{values, BindNested, BoxDynError, Lists, PgBinary, PgNested, PgOptNested};
        use crate::pg_binary::{encode_pg_len_prefixed, unwrap_domain};
        use crate::row_order::read_row;
        use crate::sqlx::encode::IsNull;
        use crate::sqlx::postgres::{PgArgumentBuffer, PgHasArrayType, PgTypeInfo, PgTypeKind, PgValueFormat, PgValueRef, Postgres};
        use crate::sqlx::{Decode, Encode, Type, ValueRef};

        /// Whether `ty` is an array of what `E` is, each through its domains.
        fn holds<E: Type<Postgres>>(ty: &PgTypeInfo) -> bool {
            matches!(unwrap_domain(ty).kind(), PgTypeKind::Array(element) if E::compatible(unwrap_domain(element)))
        }

        fn decode<T: PgBinary>(value: PgValueRef<'_>) -> Result<T, BoxDynError> {
            match (value.format(), T::FIELDS) {
                (PgValueFormat::Binary, Some(fields)) => read_row(&value.type_info(), fields, value.as_bytes()?),
                (PgValueFormat::Binary, None) => T::decode_pg_binary(value.as_bytes()?, 0),
                // sqlx reads one only of a statement sent with no parameters bound, which Reylo sends none of.
                (PgValueFormat::Text, _) => Err("an array of any number of dimensions is read in Postgres's binary form alone".into()),
            }
        }

        macro_rules! column {
            ($($wrapper:ident),*) => {$(
                impl<T, E: Type<Postgres>> Type<Postgres> for $wrapper<T, E> {
                    fn type_info() -> PgTypeInfo {
                        PgTypeInfo::with_name("anyarray")
                    }

                    fn compatible(ty: &PgTypeInfo) -> bool {
                        holds::<E>(ty)
                    }
                }

                impl<'r, T: PgBinary, E> Decode<'r, Postgres> for $wrapper<T, E> {
                    fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
                        decode(value)
                    }
                }
            )*};
        }
        column!(PgNested, PgOptNested);

        impl<T: PgHasArrayType> Type<Postgres> for BindNested<T> {
            fn type_info() -> PgTypeInfo {
                T::array_type_info()
            }

            fn compatible(ty: &PgTypeInfo) -> bool {
                T::array_compatible(ty)
            }
        }

        impl<'q, T: Encode<'q, Postgres> + Type<Postgres>> Encode<'q, Postgres> for BindNested<T> {
            fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
                let dimensions = self.0.dimensions()?;
                let start = buf.len();
                // An empty array as sqlx writes one, whose elements' type it may have yet to look up by name: how
                // many dimensions, whether an element is NULL, that type, and the one dimension's length and first index.
                let none: &[T] = &[];
                let _ = none.encode_by_ref(buf)?;
                if dimensions.contains(&0) {
                    return Ok(IsNull::No);
                }
                buf[start..start + 4].copy_from_slice(&i32::try_from(dimensions.len())?.to_be_bytes());
                buf.truncate(start + 12);
                for length in dimensions {
                    buf.extend_from_slice(&i32::try_from(length)?.to_be_bytes());
                    buf.extend_from_slice(&1i32.to_be_bytes());
                }
                values(&self.0, &mut |value| encode_pg_len_prefixed(value, buf))?;
                Ok(IsNull::No)
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use Nested::{Item, List};

        /// On tokio-postgres, and on sqlx, which writes the same but for an empty array, of one dimension there.
        fn sent(list: Vec<Nested<i32>>) -> Result<Vec<u8>, String> {
            let mut out = Vec::new();
            let written = BindNested(list.clone()).write_pg(PgType::array(1007, 23), &mut out).map(|_| out).map_err(|e| e.to_string());
            #[cfg(feature = "_sqlx")]
            {
                use crate::sqlx::Encode;
                let mut buf = crate::sqlx::postgres::PgArgumentBuffer::default();
                let bound = BindNested(list).encode_by_ref(&mut buf).map(|_| buf.to_vec()).map_err(|e| e.to_string());
                match (&written, &bound) {
                    (Ok(written), Ok(bound)) if written[..4] == [0; 4] => assert!(PgNested::<i32, i32>::decode_pg_binary(bound, 0).unwrap().0.is_empty()),
                    _ => assert_eq!(written, bound),
                }
            }
            written
        }

        #[test]
        fn an_array_goes_and_comes_back_with_its_dimensions() {
            let cube = vec![List(vec![vec![1, 2].into(), vec![3, 4].into()]), List(vec![vec![5, 6].into(), vec![7, 8].into()])];
            for list in [cube, vec![vec![1, 2].into()], vec![Item(1), Item(2)], vec![]] {
                assert_eq!(PgNested::<i32, i32>::decode_pg_binary(&sent(list.clone()).unwrap(), 0).unwrap().0, list);
            }
            assert!(sent(vec![List(vec![]), List(vec![])]).unwrap_err().contains("an empty list inside another"));
            let json = |text: &str| super::super::even_json(&serde_json::value::RawValue::from_string(text.into()).unwrap());
            assert_eq!((json(r#"[["a"],[null]]"#), json(r#"[1,2]"#), json("null"), json("[]")), (Ok(vec![2, 1]), Ok(vec![2]), Ok(vec![]), Ok(vec![0])));
            assert!(json(r#"[null,["a"]]"#).is_err() && json("[[],[]]").is_err());
            for uneven in [vec![vec![1].into(), vec![2, 3].into()], vec![Item(1), vec![2].into()], vec![vec![2].into(), List(vec![])]] {
                assert!(sent(uneven).unwrap_err().contains("lists of one length"));
            }
        }

        #[test]
        fn a_row_holds_no_array_of_whole_arrays() {
            let written = |list: Option<Vec<Option<Vec<i32>>>>| super::super::whole_arrays(&list, serde_json::value::Serializer).map(|v| v.to_string());
            assert_eq!((written(None).unwrap(), written(Some(vec![])).unwrap()), ("null".into(), "[]".into()));
            assert!(written(Some(vec![Some(vec![])])).unwrap_err().to_string().contains("take it as text"));
        }

        #[test]
        fn json_nests_as_it_is_written() {
            let text = r#"[[1,null],[3,4]]"#;
            let read: Vec<Nested<Option<i64>>> = serde_json::from_str(text).unwrap();
            assert_eq!(read, [vec![Some(1), None].into(), vec![Some(3), Some(4)].into()]);
            assert_eq!(serde_json::to_string(&read).unwrap(), text);
            let wrong = serde_json::from_str::<Vec<Nested<i64>>>(r#"[["a"]]"#).unwrap_err().to_string();
            assert!(wrong.starts_with("expected a value of the array's type, or a list of them"), "{wrong}");
        }
    }
}
