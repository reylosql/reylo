//! What a connection is worth after a query's future is dropped part-way, on each driver.
use futures_util::TryStreamExt;
use sqlx::{Connection, PgConnection, Row};
use std::time::{Duration, Instant};
use tokio::time::timeout;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("DATABASE_URL")?;
    let sleep = "select pg_sleep(0.5)";
    let rows = "select i, repeat('x', 1000) as pad from generate_series(1, 200000) i";

    let mut conn = PgConnection::connect(&url).await?;
    assert!(timeout(Duration::from_millis(50), sqlx::query(sleep).execute(&mut conn)).await.is_err());
    let started = Instant::now();
    let next: i32 = sqlx::query("select 7").fetch_one(&mut conn).await?.get(0);
    println!("sqlx\ta 500 ms query dropped after 50 ms\tthe next query answered {next} after {:?}", started.elapsed());
    let mut read = sqlx::query(rows).fetch(&mut conn);
    read.try_next().await?;
    drop(read);
    let started = Instant::now();
    let next: i32 = sqlx::query("select 8").fetch_one(&mut conn).await?.get(0);
    println!("sqlx\ta 200 MB read dropped after one row\tthe next query answered {next} after {:?}", started.elapsed());
    // Dropped at every point of a query's life, each followed by one whose answer is known.
    let mut wrong = 0;
    for i in 0..3000u64 {
        let _ = timeout(Duration::from_micros(i % 300), sqlx::query("select i from generate_series(1, 2000) i").fetch_all(&mut conn)).await;
        match timeout(Duration::from_secs(5), sqlx::query("select $1::int8").bind(i as i64).fetch_one(&mut conn)).await {
            Ok(Ok(row)) if row.get::<i64, _>(0) == i as i64 => {}
            _ => wrong += 1,
        }
    }
    println!("sqlx\t3000 reads dropped 0 to 300 µs in\t{wrong} of the queries after them failed or answered wrongly");

    let (client, connection) = tokio_postgres::connect(&url, tokio_postgres::NoTls).await?;
    tokio::spawn(connection);
    assert!(timeout(Duration::from_millis(50), client.execute(sleep, &[])).await.is_err());
    let started = Instant::now();
    let next: i32 = client.query_one("select 7", &[]).await?.get(0);
    println!("tokio-postgres\ta 500 ms query dropped after 50 ms\tthe next query answered {next} after {:?}", started.elapsed());
    let mut read = Box::pin(client.query_raw(rows, Vec::<i32>::new()).await?);
    read.try_next().await?;
    drop(read);
    let started = Instant::now();
    let next: i32 = client.query_one("select 8", &[]).await?.get(0);
    println!("tokio-postgres\ta 200 MB read dropped after one row\tthe next query answered {next} after {:?}", started.elapsed());
    let mut wrong = 0;
    for i in 0..3000u64 {
        let _ = timeout(Duration::from_micros(i % 300), client.query("select i from generate_series(1, 2000) i", &[])).await;
        match timeout(Duration::from_secs(5), client.query_one("select $1::int8", &[&(i as i64)])).await {
            Ok(Ok(row)) if row.get::<_, i64>(0) == i as i64 => {}
            _ => wrong += 1,
        }
    }
    println!("tokio-postgres\t3000 reads dropped 0 to 300 µs in\t{wrong} of the queries after them failed or answered wrongly");
    Ok(())
}
