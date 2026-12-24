//! What a SQLite column declared a date or a time is read as, by each crate, from every kind of value
//! SQLite stores there: a text in a form SQLite's own date functions read is the value it writes, and
//! any other, a number or an offset the type has no place for is an error, the same in each crate.
#![cfg(all(feature = "chrono", feature = "time", feature = "jiff", feature = "sqlite"))]

use reylo::__private::Jiff;
use reylo::sqlx::{self, sqlite::SqliteConnection, Connection};
use reylo::Exact;
use std::fmt::Debug;

/// The value the literal `written` is read back as from a column declared `ty`, or the error.
async fn read<T>(db: &mut SqliteConnection, ty: &str, written: &str) -> Result<Option<String>, String>
where
    T: Debug + Send + Unpin + sqlx::Type<sqlx::Sqlite> + for<'r> sqlx::Decode<'r, sqlx::Sqlite>,
{
    for sql in ["drop table if exists t".to_string(), format!("create table t (at {ty})"), format!("insert into t values ({written})")] {
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&mut *db).await.unwrap();
    }
    sqlx::query_scalar::<_, Option<T>>("select at from t").fetch_one(db).await.map(|at| at.map(|at| format!("{at:?}"))).map_err(|e| e.to_string())
}

macro_rules! reads {
    ($db:expr, $ty:literal, [$($rust:ty),+], $cases:expr) => {
        for (written, expected) in $cases {
            $(
                let got = read::<$rust>(&mut $db, $ty, written).await;
                let shown = got.as_ref().map(|at| at.as_deref().map(plain)).map_err(String::as_str);
                match expected {
                    Ok(at) => assert_eq!(shown, Ok(at.map(String::from)), "{} {written} as {}", $ty, stringify!($rust)),
                    Err(message) => assert!(shown.clone().is_err_and(|e| e.contains(message)), "{} {written} as {}: {shown:?}", $ty, stringify!($rust)),
                }
            )+
        }
    };
}

/// A value as its wrapper's `Debug` writes it, in the one form the crates' own differ from.
fn plain(at: &str) -> String {
    let inner = at.split_once('(').map_or(at, |(_, rest)| rest.trim_end_matches(')'));
    let at = inner.trim_end_matches(" +00:00:00").trim_end_matches('Z').replace('T', " ");
    // `time` writes an hour below ten in one digit and always a fraction.
    let (date, clock) = at.rsplit_once(' ').map_or(("", at.as_str()), |(d, c)| (d, c));
    let (whole, fraction) = clock.split_once('.').unwrap_or((clock, ""));
    let whole = if whole.contains(':') { format!("{whole:0>8}") } else { whole.to_string() };
    let fraction = fraction.trim_end_matches('0');
    let clock = if fraction.is_empty() { whole } else { format!("{whole}.{fraction}") };
    if date.is_empty() { clock } else { format!("{date} {clock}") }
}

#[tokio::test]
async fn text_is_read_in_each_form_and_anything_else_is_an_error() {
    let mut db = SqliteConnection::connect("sqlite::memory:").await.unwrap();
    let noon = Ok(Some("2024-10-20 12:00:00"));
    let number = Err("holds a number here");
    let refused = |what: &'static str| Err::<Option<&str>, _>(what);
    let utc = [
        ("'2024-10-20 12:00:00'", noon),
        ("datetime(1729425600, 'unixepoch')", noon),
        ("'2024-10-20 12:00'", noon),
        ("'2024-10-20T12:00:00Z'", noon),
        ("'2024-10-20T12:00:00.000Z'", noon),
        ("'2024-10-20T12:00:00+00:00'", noon),
        ("'2024-10-20 12:00-00:00'", noon),
        ("strftime('%Y-%m-%dT%H:%M:%fZ', 1729425600.5, 'unixepoch')", Ok(Some("2024-10-20 12:00:00.5"))),
        ("'2024-10-20 12:00:00.123456789'", Ok(Some("2024-10-20 12:00:00.123456789"))),
        ("'1969-12-31 23:59:59.9'", Ok(Some("1969-12-31 23:59:59.9"))),
        ("null", Ok(None)),
        ("1729425600", number),
        ("'1729425600'", number),
        ("1729425600.5", number),
        ("julianday('2024-10-20 12:00')", number),
        ("julianday('2024-10-20 18:00')", number),
        ("x'00'", refused("BLOB")),
    ];
    // Each is a value some parser reads as another: a two-digit year, a day no month has, a second no
    // clock of these crates counts, a fraction past nanoseconds, and a zone in a form of its own.
    let misread = [
        "'yesterday'", "''", "'2024-10-20'", "'12:00:00'", "'24-10-20 12:00:00'", "'01-02-24 12:00'", "'2024-02-30 12:00:00'", "'2016-12-31T23:59:60Z'", "'2024-10-20 24:00:00'",
        "'2024-10-20 12:00:00.1234567891'", "'2024-10-20 12:00:00.'", "'2024-10-20 12:00.5'", "'2024-10-20 12:00:00+24:00'", "'2024-10-20 12:00:00+0200'", "'2024-10-20 12:00:00+02'",
        "'2024-10-20 12:00:00\u{2212}02:00'", "'2024-10-20 12:00:00 UTC'", "'2024-10-20 12:00:00 +02:00'", "'2024-10-20 1:00:00'", "' 2024-10-20 12:00:00'",
    ];
    // An offset is part of an instant, read in UTC, and an error where the type holds none.
    let zoned = [("'2024-10-20T14:00:00+02:00'", noon), ("'2024-10-20 11:30:00.25-00:30'", Ok(Some("2024-10-20 12:00:00.25"))), ("'2024-10-20T01:00+14:00'", Ok(Some("2024-10-19 11:00:00")))];
    let civil = "is no date and time in UTC";
    reads!(db, "datetime", [Exact<chrono::NaiveDateTime>, Exact<time::PrimitiveDateTime>, Jiff<jiff::civil::DateTime>], utc);
    reads!(db, "datetime", [Exact<chrono::NaiveDateTime>, Exact<time::PrimitiveDateTime>, Jiff<jiff::civil::DateTime>], misread.map(|text| (text, refused(civil))));
    reads!(db, "datetime", [Exact<chrono::NaiveDateTime>, Exact<time::PrimitiveDateTime>, Jiff<jiff::civil::DateTime>], zoned.map(|(text, _)| (text, refused(civil))));
    reads!(db, "timestamptz", [Exact<chrono::DateTime<chrono::Utc>>, Exact<time::OffsetDateTime>, Jiff<jiff::Timestamp>], utc);
    reads!(db, "timestamptz", [Exact<chrono::DateTime<chrono::Utc>>, Exact<time::OffsetDateTime>, Jiff<jiff::Timestamp>], misread.map(|text| (text, refused("is no date and time"))));
    reads!(db, "timestamptz", [Exact<chrono::DateTime<chrono::Utc>>, Exact<time::OffsetDateTime>, Jiff<jiff::Timestamp>], zoned);

    // The last second of year 9999, which jiff's instants stop a day short of.
    let last = "'9999-12-31 23:59:59'";
    reads!(db, "timestamptz", [Exact<chrono::DateTime<chrono::Utc>>, Exact<time::OffsetDateTime>], [(last, Ok::<_, &str>(Some("9999-12-31 23:59:59")))]);
    reads!(db, "timestamptz", [Jiff<jiff::Timestamp>], [(last, refused("out of jiff's range: read the column as text (`cast(x as text)`)"))]);

    let days = [("'2024-10-20'", Ok(Some("2024-10-20"))), ("null", Ok(None)), ("20240", number), ("'2024-10-20 12:00:00'", refused("is no date")), ("'24-10-20'", refused("is no date")), ("'20-10-2024'", refused("is no date"))];
    reads!(db, "date", [Exact<chrono::NaiveDate>, Exact<time::Date>, Jiff<jiff::civil::Date>], days);
    let clocks = [("'12:30:00'", Ok(Some("12:30:00"))), ("'12:30'", Ok(Some("12:30:00"))), ("'12:30:00.25'", Ok(Some("12:30:00.25"))), ("0.5", number), ("'12:30+02:00'", refused("is no time of day")), ("'12:30Z'", refused("is no time of day")), ("'24:00:00'", refused("is no time of day"))];
    reads!(db, "time", [Exact<chrono::NaiveTime>, Exact<time::Time>, Jiff<jiff::civil::Time>], clocks);
}
