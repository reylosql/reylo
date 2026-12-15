//! pgvector's `vector` and `halfvec` on the sqlx the queries run on. A query's field is the crate's
//! own `pgvector::Vector`, of whatever version its `Cargo.toml` names, made from the `Vec<f32>` of
//! [`PgVector`] with `From` and giving it back with `.to_vec()`, which every release of the crate
//! has, while [`PgVector`] reads and writes the type's binary form itself; and its
//! `pgvector::HalfVector` the same way, from the `Vec<half::f16>` of [`PgHalfVector`]. So reylo
//! depends on no version of the `pgvector` crate, and none of that crate's sqlx support, which may
//! resolve to another sqlx than the project's, is in the path.
//!
//! A field the crate declares as a vector's text is bound as the vector too ([`PgVectorText`],
//! [`PgHalfVectorText`]), read as pgvector reads its text, so that every value of a vector or a
//! halfvec parameter is declared that type. sqlx keys the statements it keeps prepared by their text
//! alone, so a value declared as text would be read as the vector's binary form by a statement of
//! the same text another query prepared for the vector.

use crate::sqlx::encode::IsNull;
use crate::sqlx::error::BoxDynError;
use crate::sqlx::postgres::{PgArgumentBuffer, PgHasArrayType, PgTypeInfo, PgValueFormat, PgValueRef, Postgres};
use crate::sqlx::{Decode, Encode, Type, TypeInfo};
use half::f16;

/// A vector's values, as a query decodes and binds them.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq)]
pub struct PgVector(pub Vec<f32>);

/// A vector's text, `[1,2.5,-3]`, bound as the vector it reads as.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq)]
pub struct PgVectorText(pub String);

/// A halfvec's values, as a query decodes and binds them.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq)]
pub struct PgHalfVector(pub Vec<f16>);

/// A halfvec's text, bound as the halfvec it reads as.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq)]
pub struct PgHalfVectorText(pub String);

macro_rules! pg_type {
    ($ty:ty, $name:literal, $array:literal) => {
        impl Type<Postgres> for $ty {
            fn type_info() -> PgTypeInfo {
                PgTypeInfo::with_name($name)
            }

            fn compatible(ty: &PgTypeInfo) -> bool {
                ty.name() == $name
            }
        }

        impl PgHasArrayType for $ty {
            fn array_type_info() -> PgTypeInfo {
                PgTypeInfo::with_name($array)
            }

            fn array_compatible(ty: &PgTypeInfo) -> bool {
                ty.name() == $array || ty.name() == concat!($name, "[]")
            }
        }
    };
}

pg_type!(PgVector, "vector", "_vector");
pg_type!(PgVectorText, "vector", "_vector");
pg_type!(PgHalfVector, "halfvec", "_halfvec");
pg_type!(PgHalfVectorText, "halfvec", "_halfvec");

/// The values of a vector's text, `[1,2.5,-3]`, each read as an f32, as pgvector reads them: whitespace
/// around the brackets and each value, which pgvector's text never writes, passes.
fn parse(text: &str, what: &str) -> Result<Vec<f32>, String> {
    let inner = text.trim().strip_prefix('[').and_then(|t| t.strip_suffix(']')).ok_or_else(|| format!("{text:?} is no {what}"))?;
    inner.split(',').map(|v| v.trim().parse::<f32>().map_err(|_| format!("{text:?} is no {what}"))).collect()
}

/// The binary form's header and value count: the dimension count and a reserved u16, then `values`.
fn header(len: usize, what: &str, buf: &mut PgArgumentBuffer) -> Result<(), BoxDynError> {
    let dimensions = u16::try_from(len).map_err(|_| format!("a {what} of {len} dimensions is past pgvector's 16,000"))?;
    buf.extend_from_slice(&dimensions.to_be_bytes());
    buf.extend_from_slice(&0u16.to_be_bytes());
    Ok(())
}

/// The values after a binary form's header, each `width` bytes, as `read` makes each one.
fn values<T>(bytes: &[u8], what: &str, width: usize, read: impl Fn(&[u8]) -> T) -> Result<Vec<T>, BoxDynError> {
    let (head, rest) = bytes.split_at_checked(4).ok_or_else(|| format!("a {what}'s binary value is shorter than its header"))?;
    let dimensions = usize::from(u16::from_be_bytes([head[0], head[1]]));
    if rest.len() != dimensions * width {
        return Err(format!("a {what} of {dimensions} dimensions arrived with {} bytes of values", rest.len()).into());
    }
    Ok(rest.chunks_exact(width).map(read).collect())
}

pub(crate) fn decode_vector_binary(bytes: &[u8]) -> Result<Vec<f32>, BoxDynError> {
    values(bytes, "vector", 4, |c| f32::from_be_bytes([c[0], c[1], c[2], c[3]]))
}

pub(crate) fn decode_halfvec_binary(bytes: &[u8]) -> Result<Vec<f16>, BoxDynError> {
    values(bytes, "halfvec", 2, |c| f16::from_bits(u16::from_be_bytes([c[0], c[1]])))
}

fn write_vector(values: &[f32], buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
    header(values.len(), "vector", buf)?;
    for v in values {
        buf.extend_from_slice(&v.to_be_bytes());
    }
    Ok(IsNull::No)
}

fn write_halfvec(values: &[f16], buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
    header(values.len(), "halfvec", buf)?;
    for v in values {
        buf.extend_from_slice(&v.to_bits().to_be_bytes());
    }
    Ok(IsNull::No)
}

impl<'r> Decode<'r, Postgres> for PgVector {
    fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
        Ok(PgVector(match value.format() {
            // Each element as a big-endian f32.
            PgValueFormat::Binary => decode_vector_binary(value.as_bytes()?)?,
            // `[1,2.5,-3]`, which pgvector writes as the shortest text that reads back as the same f32.
            PgValueFormat::Text => parse(value.as_str()?, "vector")?,
        }))
    }
}

impl<'r> Decode<'r, Postgres> for PgHalfVector {
    fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
        Ok(PgHalfVector(match value.format() {
            // Each element as a big-endian half.
            PgValueFormat::Binary => decode_halfvec_binary(value.as_bytes()?)?,
            // Each the shortest text that reads back as the same half, which an f32 holds exactly.
            PgValueFormat::Text => parse(value.as_str()?, "halfvec")?.into_iter().map(f16::from_f32).collect(),
        }))
    }
}

impl Encode<'_, Postgres> for PgVector {
    fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
        write_vector(&self.0, buf)
    }
}

impl Encode<'_, Postgres> for PgVectorText {
    fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
        write_vector(&parse(&self.0, "vector")?, buf)
    }
}

impl Encode<'_, Postgres> for PgHalfVector {
    fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
        write_halfvec(&self.0, buf)
    }
}

impl Encode<'_, Postgres> for PgHalfVectorText {
    /// Each value read as an f32 and rounded to the nearest half, as pgvector's `halfvec_in` rounds it;
    /// one past a half's range is infinite, which the server refuses.
    fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
        let values: Vec<f16> = parse(&self.0, "halfvec")?.into_iter().map(f16::from_f32).collect();
        write_halfvec(&values, buf)
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn a_vectors_text_reads_as_pgvector_reads_it() {
        assert_eq!(parse("[1,2.5,-3]", "vector"), Ok(vec![1.0, 2.5, -3.0]));
        assert_eq!(parse(" [ 1 , 2e1 ] ", "vector"), Ok(vec![1.0, 20.0]));
        for bad in ["1,2", "[]", "[1,,2]", "[a]", "[1,2"] {
            assert!(parse(bad, "vector").is_err(), "{bad}");
        }
    }
}
