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

#[cfg(feature = "_sqlx")]
use crate::pg_binary::PgBinary;
use crate::pg_binary::{PgType, PgWrite};
use crate::pg_codecs::on_sqlx;
use crate::BoxError as BoxDynError;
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

/// The values of a vector's text, `[1,2.5,-3]`, each read as an f32, as pgvector reads them: whitespace
/// around the brackets and each value, which pgvector's text never writes, passes.
fn parse(text: &str, what: &str) -> Result<Vec<f32>, String> {
    let inner = text.trim().strip_prefix('[').and_then(|t| t.strip_suffix(']')).ok_or_else(|| format!("{text:?} is no {what}"))?;
    inner.split(',').map(|v| v.trim().parse::<f32>().map_err(|_| format!("{text:?} is no {what}"))).collect()
}

/// The binary form's header and value count: the dimension count and a reserved u16, then `values`.
fn header(len: usize, what: &str, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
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

fn write_vector(values: &[f32], buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
    header(values.len(), "vector", buf)?;
    for v in values {
        buf.extend_from_slice(&v.to_be_bytes());
    }
    Ok(())
}

fn write_halfvec(values: &[f16], buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
    header(values.len(), "halfvec", buf)?;
    for v in values {
        buf.extend_from_slice(&v.to_bits().to_be_bytes());
    }
    Ok(())
}

/// The text sqlx reads some results in: `[1,2.5,-3]`, which pgvector writes as the shortest text that reads
/// back as the same f32, or as the same half, which an f32 holds exactly.
on_sqlx!(PgVector, "vector", "_vector", |text| Ok(PgVector(parse(text, "vector")?)));
on_sqlx!(PgHalfVector, "halfvec", "_halfvec", |text| Ok(PgHalfVector(halves(text)?)));
on_sqlx!(PgVectorText, "vector", "_vector");
on_sqlx!(PgHalfVectorText, "halfvec", "_halfvec");

impl PgWrite for PgVector {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        write_vector(&self.0, buf)
    }
}

impl PgWrite for PgVectorText {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        write_vector(&parse(&self.0, "vector")?, buf)
    }
}

impl PgWrite for PgHalfVector {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        write_halfvec(&self.0, buf)
    }
}

impl PgWrite for PgHalfVectorText {
    fn write_pg(&self, _: PgType, buf: &mut Vec<u8>) -> Result<(), BoxDynError> {
        write_halfvec(&halves(&self.0)?, buf)
    }
}

/// A halfvec's text, each value read as an f32 and rounded to the nearest half, as pgvector's `halfvec_in`
/// rounds it; one past a half's range is infinite, which the server refuses.
fn halves(text: &str) -> Result<Vec<f16>, BoxDynError> {
    Ok(parse(text, "halfvec")?.into_iter().map(f16::from_f32).collect())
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
