//! Hold the JSON record readers used for structured parameters against sqlx's binary binds.
//! Compare after storage, including the database's rounding to a column's declared precision.
#![cfg(all(feature = "chrono", feature = "time", feature = "postgres", feature = "mysql"))]

use reylo::__private::{json_text, mysql_wire, pg_wire, MysqlWire, PgWire, Wire};
use reylo::sqlx::{self, postgres::types::PgRange, Connection};
use serde::Serialize;

#[derive(Serialize)]
struct Pg<T: Wire<PgWire>>(#[serde(serialize_with = "pg_wire")] T);
#[derive(Serialize)]
struct My<T: Wire<MysqlWire>>(#[serde(serialize_with = "mysql_wire")] T);

// Exact, either side of a microsecond, a double-rounding boundary and a carry into the next day.
const CASES: &[(i32, u32)] = &[
    (1998, 123_456_000), (1998, 123_456_001), (1999, 123_499_999), (1999, 999_999_999),
    (2000, 1), (2026, 123_456_000), (2026, 123_456_789), (2026, 123_499_999), (2026, 999_999_999),
];

fn dates(year: i32, ns: u32) -> (chrono::NaiveDateTime, time::PrimitiveDateTime) {
    let c = chrono::NaiveDate::from_ymd_opt(year, 12, 31).unwrap().and_hms_nano_opt(23, 59, 59, ns).unwrap();
    let t = time::Date::from_calendar_date(year, time::Month::December, 31).unwrap().with_hms_nano(23, 59, 59, ns).unwrap();
    (c, t)
}

#[tokio::test]
async fn postgres_rows_match_binds() -> Result<(), sqlx::Error> {
    let Ok(url) = std::env::var("REYLO_TEST_PG") else { return Ok(()) };
    let mut db = sqlx::PgConnection::connect(&url).await?;
    // A chrono leap second can count as exactly 24:00:00 on the wire, not midnight.
    let leap = chrono::NaiveTime::from_hms_nano_opt(23, 59, 59, 1_000_000_000).unwrap();
    let row = serde_json::json!({"clock": Pg(leap)});
    let clocks: (String, String) = sqlx::query_as("select $1::time::text, clock::text from json_to_record($2::json) as r(clock time)")
        .bind(leap).bind(json_text(&row)).fetch_one(&mut db).await?;
    assert_eq!(clocks, ("24:00:00".into(), "24:00:00".into()));
    sqlx::query("create temp table events (local_at timestamp, instant timestamptz, ms timestamp(3), clock time, span tsrange, period tstzrange, id serial)").execute(&mut db).await?;
    for &(year, ns) in CASES.iter().chain(&[(-43, 123_456_000), (-43, 123_456_001)]) {
        let (c, t) = dates(year, ns);
        // Each library binds once, then sends the same values as a JSON record.
        macro_rules! compare {
            ($local:expr, $instant:expr) => {{
                let (local, instant) = ($local, $instant);
                let span = PgRange::from(local..);
                let period = PgRange::from(instant..);
                let rows = serde_json::json!([{
                    "local_at": Pg(local), "instant": Pg(instant), "ms": Pg(local),
                    "clock": Pg(local.time()), "span": Pg(span.clone()), "period": Pg(period.clone())
                }]);
                sqlx::query("insert into events values ($1, $2, $1, $3, $4, $5)")
                    .bind(local).bind(instant).bind(local.time()).bind(span).bind(period).execute(&mut db).await?;
                sqlx::query("insert into events select * from json_to_recordset($1::json) as r(
                    local_at timestamp, instant timestamptz, ms timestamp(3), clock time, span tsrange, period tstzrange)")
                    .bind(json_text(&rows)).execute(&mut db).await?;
            }};
        }
        compare!(c, c.and_utc());
        compare!(t, t.assume_utc().to_offset(time::UtcOffset::from_hms(-3, 0, 0).unwrap()));
        let values: Vec<String> = sqlx::query_scalar("select row(local_at, instant, ms, clock, span, period)::text from events order by id").fetch_all(&mut db).await?;
        assert_eq!(values.len(), 4);
        assert!(values.iter().all(|v| v == &values[0]), "{year} {ns}: {values:?}");
        sqlx::query("delete from events").execute(&mut db).await?;
    }
    Ok(())
}

#[tokio::test]
async fn mysql_rows_match_binds() -> Result<(), sqlx::Error> {
    let Ok(url) = std::env::var("REYLO_TEST_MYSQL") else { return Ok(()) };
    let mut db = sqlx::MySqlConnection::connect(&url).await?;
    sqlx::raw_sql("create database reylo_rows_time; use reylo_rows_time").execute(&mut db).await?;
    sqlx::query("create temporary table events (id int auto_increment primary key, local_at datetime(6), instant timestamp(6), ms datetime(3))").execute(&mut db).await?;
    for &(year, ns) in CASES {
        let (c, t) = dates(year, ns);
        macro_rules! compare {
            ($local:expr, $instant:expr) => {{
                let (local, instant) = ($local, $instant);
                let rows = serde_json::json!([{"local_at": My(local), "instant": My(instant), "ms": My(local)}]);
                sqlx::query("insert into events (local_at, instant, ms) values (?, ?, ?)").bind(local).bind(instant).bind(local).execute(&mut db).await?;
                sqlx::query("insert into events (local_at, instant, ms) select * from json_table(?, '$[*]' columns (
                    local_at datetime(6) path '$.local_at' error on error,
                    instant timestamp(6) path '$.instant' error on error,
                    ms datetime(3) path '$.ms' error on error)) as r")
                    .bind(json_text(&rows)).execute(&mut db).await?;
            }};
        }
        compare!(c, c.and_utc());
        compare!(t, t.assume_utc());
        let values: Vec<String> = sqlx::query_scalar("select concat_ws(',', local_at, instant, ms) from events order by id").fetch_all(&mut db).await?;
        assert_eq!(values.len(), 4);
        assert!(values.iter().all(|v| v == &values[0]), "{year} {ns}: {values:?}");
        sqlx::query("delete from events").execute(&mut db).await?;
    }
    sqlx::query("drop database reylo_rows_time").execute(&mut db).await?;
    Ok(())
}
