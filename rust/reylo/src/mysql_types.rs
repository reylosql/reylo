//! MySQL codecs for types sqlx does not map directly across 0.8 and 0.9: `GEOMETRY` (and its
//! subtypes `POINT`, `LINESTRING`, `POLYGON`, …) as raw SRID-prefixed WKB bytes, and MySQL 9's
//! `VECTOR` as `Vec<f32>` (decoded from packed little-endian IEEE 754 bytes, bound as float-list
//! text for the analyzer's `to_vector(?)` wrapper).

use crate::__private::ArgumentBuffer;
use crate::sqlx::encode::IsNull;
use crate::sqlx::error::BoxDynError;
use crate::sqlx::mysql::{MySql, MySqlTypeInfo, MySqlValueRef};
use crate::sqlx::{Decode, Encode, Type, TypeInfo};
use std::fmt::Write as _;
use std::marker::PhantomData;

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

/// A date or a time in one of MySQL's years, 0 to 9999. sqlx sends any that a `u16` holds, which MySQL takes for
/// its zero date or for NULL, with no error.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq)]
pub struct MySqlYears<T>(pub T);

/// The year a value is sent in.
#[doc(hidden)]
pub trait SentYear {
    fn year(&self) -> i32;
}

macro_rules! sent_years {
    ($($(#[$on:meta])* $ty:ty => |$v:ident| $year:expr),* $(,)?) => {$(
        $(#[$on])*
        impl SentYear for $ty {
            fn year(&self) -> i32 {
                let $v = self;
                $year
            }
        }
    )*};
}
sent_years! {
    #[cfg(feature = "chrono")] ::chrono::NaiveDate => |v| ::chrono::Datelike::year(v),
    #[cfg(feature = "chrono")] ::chrono::NaiveDateTime => |v| ::chrono::Datelike::year(v),
    #[cfg(feature = "chrono")] ::chrono::DateTime<::chrono::Utc> => |v| ::chrono::Datelike::year(v),
    #[cfg(feature = "_time")] ::time::Date => |v| ::time::Date::year(*v),
    #[cfg(feature = "_time")] ::time::PrimitiveDateTime => |v| ::time::PrimitiveDateTime::year(*v),
    #[cfg(feature = "_time")] ::time::OffsetDateTime => |v| crate::moment::date_of(v.unix_timestamp().div_euclid(86_400) + crate::moment::days((1970, 1, 1))).0,
}

impl<T: Type<MySql>> Type<MySql> for MySqlYears<T> {
    fn type_info() -> MySqlTypeInfo {
        T::type_info()
    }

    fn compatible(ty: &MySqlTypeInfo) -> bool {
        T::compatible(ty)
    }
}

impl<'q, T: Encode<'q, MySql> + SentYear> Encode<'q, MySql> for MySqlYears<T> {
    fn encode_by_ref(&self, buf: &mut ArgumentBuffer<'q, MySql>) -> Result<IsNull, BoxDynError> {
        let year = self.0.year();
        if !(0..=9999).contains(&year) {
            return Err(format!("the year {year} is none of MySQL's, which are 0 to 9999").into());
        }
        self.0.encode_by_ref(buf)
    }

    fn produces(&self) -> Option<MySqlTypeInfo> {
        self.0.produces()
    }
}

impl<T: crate::fit::Fit<Sent = T>> crate::fit::Fit for MySqlYears<T> {
    type Sent = Self;
    fn fit(self, limit: crate::fit::Limit) -> Result<Self, String> {
        self.0.fit(limit).map(MySqlYears)
    }
}

/// Marker trait implemented only under `reylo`'s `sqlx_0_9` feature so generated code naming
/// `MySqlVector` fails to compile on `sqlx_0_8` even if generated standalone before switching
/// features.
#[diagnostic::on_unimplemented(
    message = "MySQL VECTOR requires sqlx 0.9 (sqlx 0.8 rejects MySQL's 0xf2 column type)",
    note = "upgrade to sqlx 0.9 (reylo's `sqlx_0_9` feature), or cast it in the statement (`cast(col as binary)`)"
)]
#[doc(hidden)]
pub trait Sqlx09Only {}

#[cfg(feature = "sqlx_0_9")]
impl Sqlx09Only for () {}

/// A MySQL 9 `VECTOR`: decoded from MySQL's packed little-endian `f32` bytes (`0xf2`) and bound
/// as the float-list text (`"[1,2.5,-3]"`) that the analyzer's `to_vector(?)` wrapper reads.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq)]
pub struct MySqlVectorCodec<S = ()>(pub Vec<f32>, PhantomData<S>);

#[doc(hidden)]
pub type MySqlVector = MySqlVectorCodec<()>;

impl<S: Sqlx09Only> MySqlVectorCodec<S> {
    pub fn new(values: Vec<f32>) -> Self {
        Self(values, PhantomData)
    }
}

impl<S: Sqlx09Only> Type<MySql> for MySqlVectorCodec<S> {
    fn type_info() -> MySqlTypeInfo {
        <str as Type<MySql>>::type_info()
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

pub(crate) fn encode_mysql_vector_text(values: &[f32]) -> Result<String, BoxDynError> {
    let mut out = String::with_capacity(values.len() * 8 + 2);
    out.push('[');
    for (i, &v) in values.iter().enumerate() {
        if !v.is_finite() {
            return Err(format!("{v} is no MySQL VECTOR element: MySQL holds finite floats alone").into());
        }
        if i > 0 {
            out.push(',');
        }
        let _ = write!(out, "{v}");
    }
    out.push(']');
    Ok(out)
}

impl<'r, S: Sqlx09Only> Decode<'r, MySql> for MySqlVectorCodec<S> {
    fn decode(value: MySqlValueRef<'r>) -> Result<Self, BoxDynError> {
        Ok(MySqlVectorCodec(decode_mysql_vector(<&'r [u8] as Decode<'r, MySql>>::decode(value)?)?, PhantomData))
    }
}

impl<'q, S: Sqlx09Only> Encode<'q, MySql> for MySqlVectorCodec<S> {
    fn encode_by_ref(&self, buf: &mut ArgumentBuffer<'q, MySql>) -> Result<IsNull, BoxDynError> {
        let text = encode_mysql_vector_text(&self.0)?;
        <String as Encode<'q, MySql>>::encode(text, buf)
    }

    fn size_hint(&self) -> usize {
        self.0.len() * 8 + 4
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "chrono")]
    #[test]
    fn a_year_past_mysqls_is_refused() {
        let sent = |year| {
            let day = ::chrono::NaiveDate::from_ymd_opt(year, 1, 1).unwrap();
            let at = day.and_hms_opt(0, 0, 0).unwrap();
            [MySqlYears(day).encode_by_ref(&mut Vec::new()).is_ok(), MySqlYears(at).encode_by_ref(&mut Vec::new()).is_ok(), MySqlYears(at.and_utc()).encode_by_ref(&mut Vec::new()).is_ok()]
        };
        assert_eq!((sent(9999), sent(10_000), sent(65_535), sent(-1), sent(0)), ([true; 3], [false; 3], [false; 3], [false; 3], [true; 3]));
    }

    #[cfg(feature = "_time")]
    #[test]
    fn a_year_of_times_is_its_own() {
        let day = ::time::Date::from_calendar_date(0, ::time::Month::January, 1).unwrap();
        let (at, west) = (day.midnight(), ::time::UtcOffset::from_hms(-1, 0, 0).unwrap());
        let sent = |value: &dyn SentYear| value.year();
        assert_eq!((sent(&day), sent(&day.previous_day().unwrap()), sent(&at), sent(&at.assume_utc())), (0, -1, 0, 0));
        // An instant is sent in UTC, where it may be past the years `time` holds.
        let last = ::time::Date::from_calendar_date(9999, ::time::Month::December, 31).unwrap().with_hms(23, 30, 0).unwrap();
        assert_eq!((sent(&last.assume_offset(west)), sent(&last.assume_utc())), (10_000, 9999));
        assert!(MySqlYears(day).encode_by_ref(&mut Vec::new()).is_ok() && MySqlYears(last.assume_offset(west)).encode_by_ref(&mut Vec::new()).is_err());
    }

    #[test]
    fn mysql_vector_decodes_le_f32_encodes_to_vector_text_and_refuses_non_finite() {
        let mut raw = Vec::new();
        for v in [1.0f32, -2.5, 0.0] {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        assert_eq!(decode_mysql_vector(&raw).unwrap(), vec![1.0, -2.5, 0.0]);
        assert!(decode_mysql_vector(&[0, 1, 2]).is_err());

        assert_eq!(encode_mysql_vector_text(&[1.0, 2.5, -3.0, -0.0]).unwrap(), "[1,2.5,-3,-0]");
        assert_eq!(encode_mysql_vector_text(&[]).unwrap(), "[]");
        assert!(encode_mysql_vector_text(&[f32::NAN]).is_err());
        assert!(encode_mysql_vector_text(&[f32::INFINITY]).is_err());
        assert!(encode_mysql_vector_text(&[f32::NEG_INFINITY]).is_err());

        #[cfg(feature = "sqlx_0_9")]
        {
            assert_eq!(<MySqlVector as Type<MySql>>::type_info(), <str as Type<MySql>>::type_info());
            let mut buf = Vec::new();
            assert!(matches!(MySqlVector::new(vec![1.0, 2.5]).encode_by_ref(&mut buf).unwrap(), IsNull::No));
            let mut expected = Vec::new();
            assert!(matches!(<String as Encode<'_, MySql>>::encode("[1,2.5]".to_owned(), &mut expected).unwrap(), IsNull::No));
            assert_eq!(buf, expected);
        }
    }
}
