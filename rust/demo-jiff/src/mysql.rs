//! MySQL's dates and times as jiff's types, typed by Reylo's engine at compile time from the
//! database `DATABASE_URL` names, which `schema-mysql.sql` fills.

use jiff::civil::{Date, DateTime};
use jiff::{SignedDuration, Timestamp};

#[reylo::sql("select day, local, at, ends from events where id = :id")]
mod get_event {}

#[reylo::sql("insert into events (id, day, local, at) values (:id, :day, :local, :at)")]
mod add_event {}

#[reylo::sql("insert into events :events::rows(id int not null, day date not null, local datetime(6) not null, at timestamp(6) not null, ends datetime)")]
mod insert_events {}

#[reylo::sql("select id from events where at >= :since and day = :day order by id")]
mod events_since {}

#[reylo::sql("select id, lasts from events where lasts = :lasts")]
mod events_lasting {}

#[tokio::main]
async fn main() -> Result<(), sqlx::Error> {
    let pool = sqlx::MySqlPool::connect(&std::env::var("DATABASE_URL").expect("DATABASE_URL names the demo database")).await?;

    let event = get_event::Query { id: 1 }.run(&pool).await?.expect("event 1");
    let (day, local, at, ends): (Date, DateTime, Timestamp, Option<DateTime>) = (event.day, event.local, event.at, event.ends);
    assert_eq!(day, Date::new(2026, 12, 20).unwrap());
    assert_eq!(local, "2026-12-20T17:37:47.123456".parse::<DateTime>().unwrap());
    assert_eq!(at, "2026-12-20T17:37:47.123456Z".parse::<Timestamp>().unwrap());
    assert_eq!(ends, None);
    println!("1. read         {day} {local} {at} {ends:?}");

    let ids: Vec<i32> = events_since::Query { since: "2026-01-01T00:00:00".parse().unwrap(), day }.run(&pool).await?.into_iter().map(|r| r.id).collect();
    assert_eq!(ids, [1]);
    println!("2. bound        {ids:?}");

    // A TIME is a length of time, up to 838 hours either way.
    let lasts = SignedDuration::new(-(30 * 3600 + 15 * 60), -500_000_000);
    let lasting = events_lasting::Query { lasts }.run(&pool).await?;
    let read: Vec<(i32, SignedDuration)> = lasting.into_iter().map(|r| (r.id, r.lasts)).collect();
    assert_eq!(read, [(1, lasts)]);

    let mut tx = pool.begin().await?;
    let precise: Timestamp = "1999-12-31T23:59:59.999999999Z".parse().unwrap();
    let micros: Timestamp = "1999-12-31T23:59:59.999999Z".parse().unwrap();
    let old = Date::new(1000, 1, 1).unwrap();
    // MySQL describes a value inserted into a TIMESTAMP as a DATETIME: the session's time, which is UTC.
    let added = add_event::Query { id: 2, day: old, local: old.at(0, 0, 0, 0), at: jiff::tz::Offset::UTC.to_datetime(precise) }.run(&mut *tx).await?;
    let inserted = insert_events::Query {
        events: vec![insert_events::Event { id: 3, day, local, at: precise, ends: None }],
    }
    .run(&mut *tx)
    .await?;
    let second = get_event::Query { id: 2 }.run(&mut *tx).await?.expect("event 2");
    let third = get_event::Query { id: 3 }.run(&mut *tx).await?.expect("event 3");
    tx.rollback().await?;
    assert_eq!((added, inserted), (1, 1));
    assert_eq!((second.day, second.local, second.at), (old, old.at(0, 0, 0, 0), micros));
    assert_eq!((third.day, third.local, third.at, third.ends), (day, local, second.at, None));
    println!("3. writes       {} {} {}", second.day, second.local, third.at);
    Ok(())
}
