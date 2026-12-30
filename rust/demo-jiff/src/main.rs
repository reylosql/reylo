//! Postgres's dates and times as jiff's types, typed by Reylo's engine at compile time from the
//! database `DATABASE_URL` names, which `schema.sql` fills. Each `let` names the type the macro
//! gave, so building this crate is the check; running it reads and binds each one.

use jiff::civil::{Date, DateTime, Time};
use jiff::tz::Offset;
use jiff::{Span, Timestamp};
use reylo::sqlx::postgres::types::PgTimeTz;
use std::ops::Bound;

#[reylo::sql("select day, starts, local, at, clock, during, days, ends from events where id = :id")]
mod get_event {}

#[reylo::sql("select id from events where at >= :since and day = any(:days) order by id")]
mod events_since {}

#[reylo::sql("select :day::date as day, :starts::time as starts, :local::timestamp as local, :at::timestamptz as at, :clock::timetz as clock, :during::tstzrange as during")]
mod echo {}

#[reylo::sql("select :period::pg_catalog.tstzrange as period, (:periods::pg_catalog.tstzrange[])[1] as first_period")]
mod echo_ranges {}

#[reylo::sql("insert into events (id, day, starts, local, at, clock, during, days) select e.id, e.day, e.starts, e.local, e.at, '00:00+00', tstzrange(e.at, null), array[e.day] from :events::rows(id int not null, day date not null, starts time not null, local timestamp not null, at timestamptz not null) as e")]
mod insert_events {}

#[reylo::sql("select '1 year 2 mons 3 days 04:05:06.000007'::interval as stored, :bound::interval as bound, (:list::interval[])[1] as first")]
mod intervals {}

#[reylo::sql("select '1 mon -1 day'::interval as mixed")]
mod mixed_signs {}

#[reylo::sql("select 'infinity'::timestamptz as at")]
mod infinity {}

#[reylo::sql("select '10000-01-01'::date as day")]
mod past_jiff {}

#[tokio::main]
async fn main() -> Result<(), sqlx::Error> {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL names the demo database");
    let pool = sqlx::PgPool::connect(&url).await?;

    let event = get_event::Query { id: 1 }.run(&pool).await?.expect("event 1");
    let (day, starts, local, at): (Date, Time, DateTime, Timestamp) = (event.day, event.starts, event.local, event.at);
    let clock: PgTimeTz<Time, Offset> = event.clock;
    let during: reylo::sqlx::postgres::types::PgRange<Timestamp> = event.during;
    let days: Vec<Option<Date>> = event.days.clone();
    let ends: Option<Timestamp> = event.ends;
    assert_eq!(day, Date::new(2026, 12, 20).unwrap());
    assert_eq!(starts, Time::new(17, 37, 47, 123_456_000).unwrap());
    assert_eq!(local, day.to_datetime(starts));
    assert_eq!(at, "2026-12-20T17:37:47.123456Z".parse::<Timestamp>().unwrap());
    assert_eq!((clock.time, clock.offset), (Time::new(17, 37, 47, 0).unwrap(), Offset::from_seconds(9000).unwrap()));
    assert_eq!(during.start, Bound::Included("2026-12-20T00:00:00Z".parse().unwrap()));
    assert_eq!(during.end, Bound::Excluded("2026-12-21T00:00:00Z".parse().unwrap()));
    assert_eq!(days, [Some(day), Some(Date::new(-43, 3, 15).unwrap())]);
    assert_eq!(ends, None);
    println!("1. read         {day} {starts} {local} {at} {} {:?} {days:?} {ends:?}", clock.time, during);

    let ids: Vec<i32> = events_since::Query { since: "2026-01-01T00:00:00Z".parse().unwrap(), days: vec![day] }.run(&pool).await?.into_iter().map(|r| r.id).collect();
    assert_eq!(ids, [1]);
    let inline = reylo::query!("select :at::timestamptz as at").run(&pool).await?;
    assert_eq!(inline.at, at);
    println!("2. bound        {ids:?}");

    // Each value binds as its own type and reads back unchanged, but for its nanoseconds: Postgres
    // keeps microseconds.
    let precise: Timestamp = "2026-12-20T17:37:47.123456789Z".parse().unwrap();
    let echoed = echo::Query {
        day,
        starts,
        local,
        at: precise,
        clock,
        during,
    }
    .run(&pool)
    .await?;
    assert_eq!((echoed.day, echoed.starts, echoed.local), (day, starts, local));
    assert_eq!(echoed.at, "2026-12-20T17:37:47.123456Z".parse::<Timestamp>().unwrap());
    assert_eq!((echoed.clock.time, echoed.clock.offset), (clock.time, clock.offset));
    assert_eq!((echoed.during.start, echoed.during.end), (during.start, during.end));
    println!("3. round trip   {}", echoed.at);

    // A new connection has no cached type IDs. The temporary table shadows the unqualified
    // name, but neither the scalar nor its array should need a name lookup.
    {
        use sqlx::Connection;
        let mut conn = sqlx::PgConnection::connect(&url).await?;
        sqlx::query("create temp table tstzrange (id int)").execute(&mut conn).await?;
        let ranges = echo_ranges::Query { period: during, periods: vec![during] }.run(&mut conn).await?;
        assert_eq!(ranges.period, during);
        assert_eq!(ranges.first_period, Some(during));
    }

    // Values with nanoseconds, after 2000 and just before it, are stored as the microsecond each binds
    // as alone, not one the database rounds: the last nanosecond of 1999 binds as 2000-01-01.
    let last_of_1999: Timestamp = "1999-12-31T23:59:59.999999999Z".parse().unwrap();
    let bound_1999 = echo::Query { day, starts, local, at: last_of_1999, clock, during }.run(&pool).await?.at;
    assert_eq!(bound_1999, "2000-01-01T00:00:00Z".parse::<Timestamp>().unwrap());
    let mut tx = pool.begin().await?;
    let bc = Date::new(-43, 3, 15).unwrap();
    let inserted = insert_events::Query {
        events: vec![
            insert_events::Event { id: 2, day: bc, starts, local: bc.to_datetime(starts), at: precise },
            insert_events::Event { id: 3, day, starts, local, at: last_of_1999 },
        ],
    }
    .run(&mut *tx)
    .await?;
    let stored = get_event::Query { id: 2 }.run(&mut *tx).await?.expect("event 2");
    let stored_1999 = get_event::Query { id: 3 }.run(&mut *tx).await?.expect("event 3").at;
    tx.rollback().await?;
    assert_eq!(inserted, 2);
    assert_eq!((stored.day, stored.starts, stored.local, stored.at), (bc, starts, bc.to_datetime(starts), echoed.at));
    assert_eq!(stored_1999, bound_1999);
    println!("4. ::rows       {inserted} inserted, {} {}", stored.day, stored.local);

    let bound = Span::new().weeks(1).days(1).milliseconds(1500);
    let intervals = intervals::Query { bound, list: vec![-bound] }.run(&pool).await?;
    let spans: (Span, Span, Option<Span>) = (intervals.stored, intervals.bound, intervals.first);
    assert_eq!((spans.0.to_string(), spans.1.to_string(), spans.2.unwrap().to_string()), ("P14M3DT4H5M6.000007S".into(), "P8DT1.5S".into(), "-P8DT1.5S".into()));
    let error = mixed_signs::Query.run(&pool).await.expect_err("no Span holds a month less a day").to_string();
    assert!(error.contains("mixed") && error.contains("differ in sign"), "{error}");
    println!("5. intervals    {} {}", spans.0, spans.1);

    // A value jiff can't hold is an error naming it, never a panic or another value.
    let error = infinity::Query.run(&pool).await.expect_err("infinity is no jiff Timestamp").to_string();
    assert!(error.contains("infinity is no Rust date or time"), "{error}");
    let error = past_jiff::Query.run(&pool).await.expect_err("10000-01-01 is past jiff's range").to_string();
    assert!(error.contains("out of jiff's range"), "{error}");
    println!("6. refused      infinity and the year 10000");
    Ok(())
}
