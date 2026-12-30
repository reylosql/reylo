//! jiff's dates and times on the driver the queries run on. A query's field is jiff's own type
//! (`jiff::civil::Date`, `civil::Time`, `civil::DateTime`, `Timestamp`, and a Postgres `timetz` as
//! `PgTimeTz<civil::Time, tz::Offset>`), read and bound through [`Jiff`], which converts it to the
//! `time` crate's type of the same meaning and hands that to the decoder, encoder and wire form
//! reylo already has for it. A conversion is exact or fails: jiff's Timestamp has a narrower
//! range than its civil dates, so even a year the time crate can read may be out of range.

use crate::BoxError as BoxDynError;
use ::jiff::civil::{Date, DateTime, Time};
use ::jiff::Timestamp;
#[cfg(feature = "mysql")]
use ::jiff::SignedDuration;
#[cfg(feature = "postgres")]
use crate::pg_binary::{PgBinary, PgType, PgWrite};
#[cfg(feature = "postgres")]
use crate::pg_types::PgInterval;
#[cfg(feature = "postgres")]
use ::jiff::Span;

/// A jiff value, as a query decodes and binds it.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Jiff<T>(pub T);

/// A jiff type as the `time` type of the same meaning, which converts both ways.
#[doc(hidden)]
pub trait ViaTime: Sized {
    type Time;
    fn to_time(&self) -> Result<Self::Time, BoxDynError>;
    fn from_time(time: Self::Time) -> Result<Self, BoxDynError>;
}

fn out_of_range() -> BoxDynError {
    "the value is out of jiff's range: read the column as text (`x::text`) to keep it".into()
}

/// Name the selected date library without masking infinity or an invalid wire value.
#[cfg(feature = "postgres")]
fn as_jiffs(error: BoxDynError) -> BoxDynError {
    if error.is::<crate::exact::OutOfRange>() {
        out_of_range()
    } else {
        error
    }
}

impl ViaTime for Date {
    type Time = ::time::Date;

    fn to_time(&self) -> Result<::time::Date, BoxDynError> {
        let month = ::time::Month::try_from(self.month() as u8)?;
        Ok(::time::Date::from_calendar_date(i32::from(self.year()), month, self.day() as u8)?)
    }

    fn from_time(date: ::time::Date) -> Result<Date, BoxDynError> {
        let year = i16::try_from(date.year()).map_err(|_| out_of_range())?;
        Date::new(year, date.month() as i8, date.day() as i8).map_err(|_| out_of_range())
    }
}

impl ViaTime for Time {
    type Time = ::time::Time;

    fn to_time(&self) -> Result<::time::Time, BoxDynError> {
        Ok(::time::Time::from_hms_nano(self.hour() as u8, self.minute() as u8, self.second() as u8, self.subsec_nanosecond() as u32)?)
    }

    fn from_time(time: ::time::Time) -> Result<Time, BoxDynError> {
        Time::new(time.hour() as i8, time.minute() as i8, time.second() as i8, time.nanosecond() as i32).map_err(|_| out_of_range())
    }
}

impl ViaTime for DateTime {
    type Time = ::time::PrimitiveDateTime;

    fn to_time(&self) -> Result<::time::PrimitiveDateTime, BoxDynError> {
        Ok(::time::PrimitiveDateTime::new(self.date().to_time()?, self.time().to_time()?))
    }

    fn from_time(datetime: ::time::PrimitiveDateTime) -> Result<DateTime, BoxDynError> {
        Ok(DateTime::from_parts(Date::from_time(datetime.date())?, Time::from_time(datetime.time())?))
    }
}

impl ViaTime for Timestamp {
    type Time = ::time::OffsetDateTime;

    fn to_time(&self) -> Result<::time::OffsetDateTime, BoxDynError> {
        Ok(::time::OffsetDateTime::from_unix_timestamp_nanos(self.as_nanosecond())?)
    }

    /// jiff's last instant is a day short of 10000-01-01 UTC, so that it is a civil time in every
    /// offset: a value in that last day is refused.
    fn from_time(instant: ::time::OffsetDateTime) -> Result<Timestamp, BoxDynError> {
        Timestamp::from_nanosecond(instant.unix_timestamp_nanos()).map_err(|_| out_of_range())
    }
}

/// A Postgres `interval`, its months, days and microseconds each kept, as jiff-sqlx reads one. Each has
/// a sign of its own there, and a span has one for all, so one that mixes them is refused.
#[cfg(feature = "postgres")]
impl ViaTime for Span {
    type Time = PgInterval;

    fn to_time(&self) -> Result<Self::Time, BoxDynError> {
        let too_long = || BoxDynError::from("the span is longer than a Postgres interval");
        let months = i32::from(self.get_years()) * 12 + self.get_months();
        let days = self.get_weeks().checked_mul(7).and_then(|d| d.checked_add(self.get_days())).ok_or_else(too_long)?;
        let microseconds = [
            (i64::from(self.get_hours()), 3_600_000_000),
            (self.get_minutes(), 60_000_000),
            (self.get_seconds(), 1_000_000),
            (self.get_milliseconds(), 1000),
            (self.get_microseconds(), 1),
            // Cut to the microsecond, as every time is.
            (self.get_nanoseconds() / 1000, 1),
        ].into_iter().try_fold(0i64, |sum, (n, unit)| sum.checked_add(n.checked_mul(unit)?)).ok_or_else(too_long)?;
        Ok(PgInterval { months, days, microseconds })
    }

    fn from_time(interval: Self::Time) -> Result<Span, BoxDynError> {
        let PgInterval { months, days, microseconds } = interval;
        let signs = [i64::from(months), i64::from(days), microseconds].map(i64::signum);
        if signs.contains(&1) && signs.contains(&-1) {
            return Err("the interval's parts differ in sign, which no jiff Span holds: read the column as text (`x::text`) to keep it".into());
        }
        // The months of an infinite interval are past any span's.
        let (hours, minutes, seconds, microseconds) = (microseconds / 3_600_000_000, microseconds / 60_000_000 % 60, microseconds / 1_000_000 % 60, microseconds % 1_000_000);
        let span = Span::new().try_months(months).and_then(|s| s.try_days(days)).and_then(|s| s.try_hours(hours)).and_then(|s| s.try_minutes(minutes)).and_then(|s| s.try_seconds(seconds)).and_then(|s| s.try_microseconds(microseconds));
        span.map_err(|_| out_of_range())
    }
}

/// A MySQL `TIME`, a duration of up to 838 hours.
#[cfg(feature = "mysql")]
impl ViaTime for SignedDuration {
    type Time = crate::sqlx::mysql::types::MySqlTime;

    fn to_time(&self) -> Result<Self::Time, BoxDynError> {
        use crate::sqlx::mysql::types::{MySqlTime, MySqlTimeSign};
        // Cut to the microsecond, as every time is.
        let micros = self.subsec_micros().unsigned_abs();
        let seconds = self.as_secs().unsigned_abs();
        let sign = if self.is_negative() && (seconds, micros) != (0, 0) { MySqlTimeSign::Negative } else { MySqlTimeSign::Positive };
        let hours = u32::try_from(seconds / 3600).map_err(|_| "the duration is longer than a MySQL TIME")?;
        Ok(MySqlTime::new(sign, hours, (seconds / 60 % 60) as u8, (seconds % 60) as u8, micros)?)
    }

    fn from_time(time: Self::Time) -> Result<SignedDuration, BoxDynError> {
        let seconds = i64::from(time.hours()) * 3600 + i64::from(time.minutes()) * 60 + i64::from(time.seconds());
        let duration = SignedDuration::new(seconds, time.microseconds() as i32 * 1000);
        // Not `time.is_negative()`, which sqlx answers the wrong way round before 0.9.1.
        Ok(if time.sign().is_negative() { -duration } else { duration })
    }
}

/// A `timetz` of each driver's: a time of day and the offset it was written in, which jiff's `Offset` holds
/// to the second as `time`'s `UtcOffset` does.
#[cfg(feature = "postgres")]
macro_rules! timetz {
    ($($ty:tt)*) => {
        impl ViaTime for $($ty)*<::jiff::civil::Time, ::jiff::tz::Offset> {
            type Time = $($ty)*<::time::Time, ::time::UtcOffset>;

            fn to_time(&self) -> Result<Self::Time, BoxDynError> {
                Ok($($ty)* { time: self.time.to_time()?, offset: ::time::UtcOffset::from_whole_seconds(self.offset.seconds())? })
            }

            fn from_time(value: Self::Time) -> Result<Self, BoxDynError> {
                let offset = ::jiff::tz::Offset::from_seconds(value.offset.whole_seconds()).map_err(|_| out_of_range())?;
                Ok($($ty)* { time: ::jiff::civil::Time::from_time(value.time)?, offset })
            }
        }
    };
}
#[cfg(feature = "postgres")]
timetz!(crate::pg_types::PgTimeTz);
#[cfg(all(feature = "postgres", feature = "_sqlx"))]
timetz!(crate::sqlx::postgres::types::PgTimeTz);

/// Read as `time` reads it, which refuses infinity, `24:00:00` and a year past 9999, then converted.
#[cfg(feature = "postgres")]
impl<T: ViaTime<Time: PgBinary>> PgBinary for Jiff<T> {
    fn decode_pg_binary(bytes: &[u8], oid: u32) -> Result<Self, BoxDynError> {
        T::from_time(<T::Time as PgBinary>::decode_pg_binary(bytes, oid).map_err(as_jiffs)?).map(Jiff)
    }
}

#[cfg(feature = "postgres")]
impl<T: ViaTime<Time: PgWrite>> PgWrite for Jiff<T> {
    fn write_pg(&self, ty: PgType, out: &mut Vec<u8>) -> Result<(), BoxDynError> {
        self.0.to_time()?.write_pg(ty, out)
    }
}

#[cfg(all(feature = "postgres", feature = "_sqlx"))]
mod postgres {
    use super::{as_jiffs, Jiff, ViaTime};
    use crate::pg_binary::{PgBinary, PgType, PgWrite};
    use crate::pg_types::PgInterval;
    use crate::sqlx::encode::IsNull;
    use crate::sqlx::postgres::{PgArgumentBuffer, PgHasArrayType, PgTypeInfo, PgValueRef, Postgres};
    use crate::sqlx::{Decode, Encode, Type};
    use crate::BoxError as BoxDynError;
    use crate::Exact;

    crate::pg_codecs::on_sqlx!(PgInterval, 1186, 1187, |_text| Err("reylo reads an interval in its binary form alone".into()));

    impl<T: ViaTime> Type<Postgres> for Jiff<T>
    where
        T::Time: Type<Postgres>,
    {
        fn type_info() -> PgTypeInfo {
            <T::Time as Type<Postgres>>::type_info()
        }

        fn compatible(ty: &PgTypeInfo) -> bool {
            <T::Time as Type<Postgres>>::compatible(ty)
        }
    }

    impl<T: ViaTime> PgHasArrayType for Jiff<T>
    where
        T::Time: PgHasArrayType,
    {
        fn array_type_info() -> PgTypeInfo {
            <T::Time as PgHasArrayType>::array_type_info()
        }

        fn array_compatible(ty: &PgTypeInfo) -> bool {
            <T::Time as PgHasArrayType>::array_compatible(ty)
        }
    }

    /// Read as `time` reads it through `reylo::Exact`, which refuses infinity, `24:00:00` and a year
    /// past 9999, then converted.
    impl<'r, T: ViaTime> Decode<'r, Postgres> for Jiff<T>
    where
        Exact<T::Time>: Decode<'r, Postgres>,
    {
        fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
            Ok(Jiff(T::from_time(<Exact<T::Time> as Decode<'r, Postgres>>::decode(value).map_err(as_jiffs)?.0)?))
        }
    }

    impl<'q, T: ViaTime> Encode<'q, Postgres> for Jiff<T>
    where
        T::Time: Encode<'q, Postgres>,
    {
        fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
            <T::Time as Encode<'q, Postgres>>::encode_by_ref(&self.0.to_time()?, buf)
        }
    }

    /// Every interval `PgInterval` holds.
    impl<'r> Decode<'r, Postgres> for Exact<PgInterval> {
        fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
            <PgInterval as Decode<'r, Postgres>>::decode(value).map(Exact)
        }
    }
}

#[cfg(feature = "mysql")]
mod mysql {
    use super::{Jiff, ViaTime};
    use crate::__private::ArgumentBuffer;
    use crate::sqlx::encode::IsNull;
    use crate::sqlx::error::BoxDynError;
    use crate::sqlx::mysql::{MySql, MySqlTypeInfo, MySqlValueRef};
    use crate::sqlx::{Decode, Encode, Type};

    impl<T: ViaTime> Type<MySql> for Jiff<T>
    where
        T::Time: Type<MySql>,
    {
        fn type_info() -> MySqlTypeInfo {
            <T::Time as Type<MySql>>::type_info()
        }

        fn compatible(ty: &MySqlTypeInfo) -> bool {
            <T::Time as Type<MySql>>::compatible(ty)
        }
    }

    impl<'r, T: ViaTime> Decode<'r, MySql> for Jiff<T>
    where
        T::Time: Decode<'r, MySql>,
    {
        fn decode(value: MySqlValueRef<'r>) -> Result<Self, BoxDynError> {
            Ok(Jiff(T::from_time(<T::Time as Decode<'r, MySql>>::decode(value)?)?))
        }
    }

    impl<'q, T: ViaTime> Encode<'q, MySql> for Jiff<T>
    where
        T::Time: Encode<'q, MySql>,
    {
        fn encode_by_ref(&self, buf: &mut ArgumentBuffer<'q, MySql>) -> Result<IsNull, BoxDynError> {
            <T::Time as Encode<'q, MySql>>::encode_by_ref(&self.0.to_time()?, buf)
        }
    }
}

#[cfg(feature = "sqlite")]
mod sqlite {
    use super::{Jiff, ViaTime};
    use crate::sqlx::error::BoxDynError;
    use crate::sqlx::sqlite::{Sqlite, SqliteTypeInfo, SqliteValueRef};
    use crate::sqlx::{Decode, Type};
    use crate::Exact;

    impl<T: ViaTime> Type<Sqlite> for Jiff<T>
    where
        Exact<T::Time>: Type<Sqlite>,
    {
        fn type_info() -> SqliteTypeInfo {
            <Exact<T::Time> as Type<Sqlite>>::type_info()
        }

        fn compatible(ty: &SqliteTypeInfo) -> bool {
            <Exact<T::Time> as Type<Sqlite>>::compatible(ty)
        }
    }

    /// Read as `time` reads it through `reylo::Exact`, which refuses a number, then converted.
    impl<'r, T: ViaTime> Decode<'r, Sqlite> for Jiff<T>
    where
        Exact<T::Time>: Decode<'r, Sqlite>,
    {
        fn decode(value: SqliteValueRef<'r>) -> Result<Self, BoxDynError> {
            let time = <Exact<T::Time> as Decode<'r, Sqlite>>::decode(value)?.0;
            // jiff's last instant is a day short of year 10000, a year `time` reads to its end.
            Ok(Jiff(T::from_time(time).map_err(|_| "the value is out of jiff's range: read the column as text (`cast(x as text)`) to keep it")?))
        }
    }
}

/// A jiff value inside a `::row(…)` or `::rows(…)` parameter, and a bound of a range, written as
/// the `time` value it converts to is.
mod wire {
    use super::ViaTime;
    use crate::structured::{MysqlWire, PgWire, Wire};
    use serde::Serializer;

    macro_rules! wire {
        ($ty:ty => $($m:ty),+) => {
            $(
                impl Wire<$m> for $ty {
                    fn serialize_wire<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                        let value = self.to_time().map_err(serde::ser::Error::custom)?;
                        <<$ty as ViaTime>::Time as Wire<$m>>::serialize_wire(&value, serializer)
                    }
                }
            )+
        };
    }

    wire!(::jiff::civil::Date => PgWire, MysqlWire);
    wire!(::jiff::civil::Time => PgWire);
    wire!(::jiff::civil::DateTime => PgWire, MysqlWire);
    wire!(::jiff::Timestamp => PgWire, MysqlWire);
    #[cfg(feature = "postgres")]
    wire!(::jiff::Span => PgWire);
    #[cfg(feature = "mysql")]
    wire!(::jiff::SignedDuration => MysqlWire);
    #[cfg(feature = "postgres")]
    wire!(crate::pg_types::PgTimeTz<::jiff::civil::Time, ::jiff::tz::Offset> => PgWire);
    #[cfg(all(feature = "postgres", feature = "_sqlx"))]
    wire!(crate::sqlx::postgres::types::PgTimeTz<::jiff::civil::Time, ::jiff::tz::Offset> => PgWire);

    #[cfg(feature = "postgres")]
    macro_rules! range_text {
        ($($ty:ty),+) => {
            $(
                impl crate::structured::PgRangeText for $ty {
                    fn pg_range_text(&self) -> Result<String, super::BoxDynError> {
                        let value = self.to_time()?;
                        <<$ty as ViaTime>::Time as crate::structured::PgRangeText>::pg_range_text(&value)
                    }
                }
            )+
        };
    }

    #[cfg(feature = "postgres")]
    range_text!(::jiff::civil::Date, ::jiff::civil::Time, ::jiff::civil::DateTime, ::jiff::Timestamp, crate::pg_types::PgTimeTz<::jiff::civil::Time, ::jiff::tz::Offset>);
    #[cfg(all(feature = "postgres", feature = "_sqlx"))]
    range_text!(crate::sqlx::postgres::types::PgTimeTz<::jiff::civil::Time, ::jiff::tz::Offset>);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_converts_to_time_and_back_unchanged() {
        let date = Date::new(2026, 12, 20).unwrap();
        let time = Time::new(23, 59, 59, 123_456_789).unwrap();
        let datetime = DateTime::from_parts(date, time);
        assert_eq!(Date::from_time(date.to_time().unwrap()).unwrap(), date);
        assert_eq!(Time::from_time(time.to_time().unwrap()).unwrap(), time);
        assert_eq!(DateTime::from_time(datetime.to_time().unwrap()).unwrap(), datetime);
        for instant in [Timestamp::MIN, Timestamp::UNIX_EPOCH, Timestamp::new(1_766_275_200, 999_999_999).unwrap(), Timestamp::MAX] {
            assert_eq!(Timestamp::from_time(instant.to_time().unwrap()).unwrap(), instant);
        }
        #[cfg(feature = "postgres")]
        {
            for (interval, iso) in [((14, 2, 11_045_000_006), "P14M2DT3H4M5.000006S"), ((0, 0, 0), "PT0S"), ((-1, -2, -3_600_000_000), "-P1M2DT1H")] {
                let interval = PgInterval { months: interval.0, days: interval.1, microseconds: interval.2 };
                let span = Span::from_time(interval.clone()).unwrap();
                assert_eq!((span.to_string().as_str(), span.to_time().unwrap()), (iso, interval));
            }
            assert!(Span::from_time(PgInterval { months: 1, days: -1, microseconds: 0 }).unwrap_err().to_string().contains("differ in sign"));
            assert!(Span::from_time(PgInterval { months: i32::MAX, days: i32::MAX, microseconds: i64::MAX }).is_err());
            assert_eq!(Span::new().years(1).weeks(1).milliseconds(1500).to_time().unwrap(), PgInterval { months: 12, days: 7, microseconds: 1_500_000 });
            assert_eq!(Span::new().microseconds(-2).nanoseconds(-1999).to_time().unwrap(), PgInterval { months: 0, days: 0, microseconds: -3 });
        }
        #[cfg(feature = "mysql")]
        {
            for (seconds, nanos) in [(3_020_398, 999_999_000), (3_020_399, 0), (0, 0), (-3661, -5_000_000)] {
                let duration = SignedDuration::new(seconds, nanos);
                assert_eq!(SignedDuration::from_time(duration.to_time().unwrap()).unwrap(), duration);
            }
            // Finer than a TIME's microseconds, and past 838:59:59, the last it holds.
            assert_eq!(SignedDuration::new(-1, -1999).to_time().unwrap(), SignedDuration::new(-1, -1000).to_time().unwrap());
            assert_eq!(SignedDuration::new(0, -1).to_time().unwrap(), crate::sqlx::mysql::types::MySqlTime::ZERO);
            assert!(SignedDuration::new(3_020_399, 1000).to_time().is_err());
        }
        let bc = Date::new(-44, 3, 15).unwrap();
        assert_eq!(bc.to_time().unwrap(), ::time::Date::from_calendar_date(-44, ::time::Month::March, 15).unwrap());
        assert_eq!(Date::from_time(bc.to_time().unwrap()).unwrap(), bc);
    }

    #[test]
    fn a_time_value_past_jiffs_range_is_refused() {
        // jiff's last instant is 9999-12-30 22:00:00 UTC; `time` holds the day after it.
        let last = ::time::Date::from_calendar_date(9999, ::time::Month::December, 31).unwrap().midnight().assume_utc();
        assert!(Timestamp::from_time(last).is_err());
        let first = ::time::Date::from_calendar_date(-9999, ::time::Month::January, 1).unwrap().midnight().assume_utc();
        assert!(Timestamp::from_time(first).is_err());
    }

    #[test]
    #[cfg(feature = "postgres")]
    fn clock_range_bounds_use_the_same_microseconds_as_time_fields() {
        use crate::pg_types::PgRange;
        use crate::structured::pg_wire;

        #[derive(serde::Serialize)]
        struct Hours(#[serde(serialize_with = "pg_wire")] PgRange<Time>);
        let clock = Time::new(23, 59, 59, 999_999_999).unwrap();
        assert_eq!(serde_json::to_value(Hours(PgRange::from(clock..))).unwrap(), "[23:59:59.999999,)");
    }

    #[test]
    fn a_jiff_value_writes_as_its_time_value_does() {
        use crate::structured::{mysql_wire, pg_wire};
        use serde::Serialize;

        #[derive(Serialize)]
        struct Dates {
            #[serde(serialize_with = "pg_wire")]
            pg_date: Date,
            #[serde(serialize_with = "pg_wire")]
            pg_bc: Date,
            #[serde(serialize_with = "pg_wire")]
            pg_time: Time,
            #[serde(serialize_with = "pg_wire")]
            pg_ts: DateTime,
            #[serde(serialize_with = "pg_wire")]
            pg_tstz: Timestamp,
            #[serde(serialize_with = "mysql_wire")]
            my_ts: DateTime,
            #[serde(serialize_with = "mysql_wire")]
            my_tstz: Timestamp,
        }

        let date = Date::new(2026, 10, 15).unwrap();
        let time = Time::new(12, 34, 56, 780_000_000).unwrap();
        let datetime = DateTime::from_parts(date, time);
        let instant = ::jiff::tz::Offset::from_hours(2).unwrap().to_timestamp(datetime).unwrap();
        let got: serde_json::Value = serde_json::to_value(Dates {
            pg_date: date,
            pg_bc: Date::new(0, 1, 2).unwrap(),
            pg_time: time,
            pg_ts: datetime,
            pg_tstz: instant,
            my_ts: datetime,
            my_tstz: instant,
        })
        .unwrap();
        assert_eq!(got["pg_date"], "2026-10-15");
        assert_eq!(got["pg_bc"], "0001-01-02 BC");
        assert_eq!(got["pg_time"], "12:34:56.78");
        assert_eq!(got["pg_ts"], "2026-10-15 12:34:56.78");
        assert_eq!(got["pg_tstz"], "2026-10-15 10:34:56.78+00");
        assert_eq!(got["my_ts"], "2026-10-15 12:34:56.78");
        assert_eq!(got["my_tstz"], "2026-10-15 10:34:56.78+00:00");
    }
}
