//! The reads on sqlx, as Reylo runs them.
#[path = "../common.rs"]
mod common;
#[path = "../queries.rs"]
mod queries;
use common::*;
use queries::*;
use reylo::sql;
use sqlx::{Connection, Executor, PgConnection};
use std::time::Duration;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (server, url) = server();
    for (name, ms) in DELAYS {
        let url = url(proxy(server, Duration::from_millis(ms)));
        let mut conn = PgConnection::connect(&url).await?;
        report("sqlx", "tenant read, setup in one statement", name, timed!(runs(ms), {
            let mut tx = conn.begin_with("begin; set local app.tenant = '7'").await?;
            let row = read_note::Query { id: 7 }.run(&mut *tx).await?;
            tx.commit().await?;
            assert!(row.is_some());
        }));
        report("sqlx", "tenant read, begin() then set_config", name, timed!(runs(ms), {
            let mut tx = conn.begin().await?;
            sqlx::query("select set_config('app.tenant', $1, true)").bind("7").execute(&mut *tx).await?;
            let row = read_note::Query { id: 7 }.run(&mut *tx).await?;
            tx.commit().await?;
            assert!(row.is_some());
        }));
        let pool = sqlx::postgres::PgPoolOptions::new().max_connections(1).connect(&url).await?;
        report("sqlx", "tenant read, through its pool", name, timed!(runs(ms), {
            let mut tx = pool.begin_with("begin; set local app.tenant = '7'").await?;
            let row = read_note::Query { id: 7 }.run(&mut *tx).await?;
            tx.commit().await?;
            assert!(row.is_some());
        }));
        report("sqlx", "ten reads, one after another", name, timed!(runs(ms) / 2, {
            for id in 1..=10 {
                assert!(read_person::Query { id }.run(&mut conn).await?.is_some());
            }
        }));
        // The first read on a new connection, its connecting left out.
        let mut first = Vec::new();
        for _ in 0..50 {
            let mut conn = PgConnection::connect(&url).await?;
            conn.execute("select 1").await?;
            let started = std::time::Instant::now();
            assert!(read_person::Query { id: 5 }.run(&mut conn).await?.is_some());
            first.push(started.elapsed());
        }
        report("sqlx", "a connection's first read", name, first);
        let mut first = Vec::new();
        for _ in 0..50 {
            let mut conn = PgConnection::connect(&url).await?;
            conn.execute("select set_config('app.tenant', '7', false)").await?;
            let started = std::time::Instant::now();
            assert!(read_mood::Query { id: 7 }.run(&mut conn).await?.is_some());
            first.push(started.elapsed());
        }
        report("sqlx", "a connection's first read, of an enum", name, first);
    }
    let mut conn = PgConnection::connect(&url(server)).await?;
    report("sqlx", "one read repeated", "direct", timed!(20_000, assert!(read_person::Query { id: 5 }.run(&mut conn).await?.is_some())));
    report("sqlx", "a four-table join repeated", "direct", timed!(20_000, assert!(!read_posts::Query { id: 5 }.run(&mut conn).await?.is_empty())));
    Ok(())
}
