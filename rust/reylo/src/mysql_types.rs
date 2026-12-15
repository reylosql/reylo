//! MySQL codecs for types sqlx does not map directly across 0.8 and 0.9: `GEOMETRY` (and its
//! subtypes `POINT`, `LINESTRING`, `POLYGON`, …) as raw SRID-prefixed WKB bytes, and MySQL 9's
//! `VECTOR` as `Vec<f32>` in little-endian IEEE 754 order.

use crate::sqlx::encode::IsNull;
use crate::sqlx::error::BoxDynError;
use crate::sqlx::mysql::{MySql, MySqlTypeInfo, MySqlValueRef};
use crate::sqlx::{Decode, Encode, Type, TypeInfo};
use crate::__private::ArgumentBuffer;

/// A MySQL spatial value (`GEOMETRY`, `POINT`, `LINESTRING`, `POLYGON`, …), read and written as
/// MySQL's SRID-prefixed WKB bytes.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MySqlGeometry(pub Vec<u8>);

impl Type<MySql> for MySqlGeometry {
    fn type_info() -> MySqlTypeInfo {
        <Vec<u8> as Type<MySql>>::type_info()
    }

    fn compatible(ty: &MySqlTypeInfo) -> bool {
        ty.name() == "GEOMETRY" || <Vec<u8> as Type<MySql>>::compatible(ty)
    }
}

impl<'r> Decode<'r, MySql> for MySqlGeometry {
    fn decode(value: MySqlValueRef<'r>) -> Result<Self, BoxDynError> {
        Ok(MySqlGeometry(<Vec<u8> as Decode<'r, MySql>>::decode(value)?))
    }
}

impl<'q> Encode<'q, MySql> for MySqlGeometry {
    fn encode_by_ref(&self, buf: &mut ArgumentBuffer<'q, MySql>) -> Result<IsNull, BoxDynError> {
        <Vec<u8> as Encode<'q, MySql>>::encode_by_ref(&self.0, buf)
    }

    fn size_hint(&self) -> usize {
        <Vec<u8> as Encode<'q, MySql>>::size_hint(&self.0)
    }
}

/// A MySQL 9 `VECTOR`, read and written as packed little-endian `f32` values.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq)]
pub struct MySqlVector(pub Vec<f32>);

impl Type<MySql> for MySqlVector {
    fn type_info() -> MySqlTypeInfo {
        <Vec<u8> as Type<MySql>>::type_info()
    }

    fn compatible(ty: &MySqlTypeInfo) -> bool {
        ty.name() == "VECTOR" || <Vec<u8> as Type<MySql>>::compatible(ty)
    }
}

pub(crate) fn decode_mysql_vector(bytes: &[u8]) -> Result<Vec<f32>, BoxDynError> {
    if bytes.len() % 4 != 0 {
        return Err(format!("MySQL VECTOR arrived with {} bytes, not a multiple of 4", bytes.len()).into());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4);
    for chunk in bytes.chunks_exact(4) {
        out.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    Ok(out)
}

pub(crate) fn encode_mysql_vector(values: &[f32]) -> Result<Vec<u8>, BoxDynError> {
    let mut out = Vec::with_capacity(values.len() * 4);
    for &v in values {
        if !v.is_finite() {
            return Err(format!("{v} is no MySQL VECTOR element: MySQL holds finite floats alone").into());
        }
        out.extend_from_slice(&v.to_le_bytes());
    }
    Ok(out)
}

impl<'r> Decode<'r, MySql> for MySqlVector {
    fn decode(value: MySqlValueRef<'r>) -> Result<Self, BoxDynError> {
        Ok(MySqlVector(decode_mysql_vector(<&'r [u8] as Decode<'r, MySql>>::decode(value)?)?))
    }
}

impl<'q> Encode<'q, MySql> for MySqlVector {
    fn encode_by_ref(&self, buf: &mut ArgumentBuffer<'q, MySql>) -> Result<IsNull, BoxDynError> {
        let bytes = encode_mysql_vector(&self.0)?;
        <Vec<u8> as Encode<'q, MySql>>::encode(bytes, buf)
    }

    fn size_hint(&self) -> usize {
        self.0.len() * 4 + 9
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mysql_vector_round_trips_little_endian_f32_and_refuses_non_finite() {
        let bytes = encode_mysql_vector(&[1.0, -2.5, 0.0]).unwrap();
        assert_eq!(bytes.len(), 12);
        assert_eq!(decode_mysql_vector(&bytes).unwrap(), vec![1.0, -2.5, 0.0]);
        assert!(decode_mysql_vector(&[0, 1, 2]).is_err());
        assert!(encode_mysql_vector(&[f32::NAN]).is_err());
        assert!(encode_mysql_vector(&[f32::INFINITY]).is_err());
    }
}
