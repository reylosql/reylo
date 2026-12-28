//! The reads on tokio-postgres: the driver alone, Reylo's `.run()` with nothing prepared, and the ways
//! to spare the server parsing each one.
#[path = "../common.rs"]
mod common;
#[path = "../queries.rs"]
mod queries;
use common::*;
use futures_util::future::try_join_all;
use queries::*;
use reylo::tokio_postgres::sql;
use reylo::{Connection, Prepared};
use std::collections::HashMap;
use std::future::Future;
use std::sync::Mutex;
use std::time::Duration;
use tokio_postgres::types::{ToSql, Type};
use tokio_postgres::{Client, NoTls, RowStream, Statement};

#[sql("select set_config('app.tenant', :tenant, true) as tenant")]
mod set_tenant {}

async fn connect(url: &str) -> Result<Client, tokio_postgres::Error> {
    let (client, connection) = tokio_postgres::connect(url, NoTls).await?;
    tokio::spawn(connection);
    Ok(client)
}

/// A client that keeps each statement prepared, as Reylo could: the first run of one sends it to be
/// prepared and, in the same trip, runs it unprepared, and later runs use the prepared one.
struct Keeping {
    client: Client,
    statements: Mutex<HashMap<&'static str, Statement>>,
}

type Args<'a> = Vec<(&'a (dyn ToSql + Sync), Type)>;

impl Connection for Keeping {
    fn rows(&self, sql: &'static str, args: Args<'_>) -> impl Future<Output = Result<RowStream, tokio_postgres::Error>> + Send {
        let kept = self.statements.lock().unwrap().get(sql).cloned();
        async move {
            if let Some(statement) = kept {
                return Prepared::new(&self.client, &statement).rows(sql, args).await;
            }
            let types: Vec<Type> = args.iter().map(|(_, ty)| ty.clone()).collect();
            let (statement, rows) = futures_util::join!(self.client.prepare_typed(sql, &types), self.client.query_typed_raw(sql, args));
            if let Ok(statement) = statement {
                self.statements.lock().unwrap().insert(sql, statement);
            }
            rows
        }
    }

    async fn execute(&self, sql: &'static str, args: Args<'_>) -> Result<u64, tokio_postgres::Error> {
        self.client.execute_typed(sql, &args).await
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (server, url) = server();
    let begin = "begin; set local app.tenant = '7'";
    for (name, ms) in DELAYS {
        let url = url(proxy(server, Duration::from_millis(ms)));
        let mut client = connect(&url).await?;
        let statement = client.prepare(read_note::SQL).await?;
        report("tokio-postgres", "tenant read, prepared by hand, pipelined", name, timed!(runs(ms), {
            let (begun, row, done) = tokio::join!(client.batch_execute(begin), client.query_opt(&statement, &[&7i32]), client.batch_execute("commit"));
            begun?;
            done?;
            assert!(row?.is_some());
        }));
        report("Reylo on tokio-postgres", "tenant read, nothing prepared, pipelined", name, timed!(runs(ms), {
            let query = read_note::Query { id: 7 };
            let (begun, row, done) = tokio::join!(client.batch_execute(begin), query.run(&client), client.batch_execute("commit"));
            begun?;
            done?;
            assert!(row?.is_some());
        }));
        report("Reylo on tokio-postgres", "tenant read, the tenant a parameter, pipelined", name, timed!(runs(ms), {
            let (set, query) = (set_tenant::Query { tenant: "7" }, read_note::Query { id: 7 });
            let (begun, set, row, done) = tokio::join!(client.batch_execute("begin"), set.run(&client), query.run(&client), client.batch_execute("commit"));
            begun?;
            set?;
            done?;
            assert!(row?.is_some());
        }));
        report("Reylo on tokio-postgres", "tenant read, client.transaction()", name, timed!(runs(ms), {
            let tx = client.transaction().await?;
            let query = read_note::Query { id: 7 };
            let (set, row) = tokio::join!(tx.batch_execute("set local app.tenant = '7'"), query.run(&tx));
            set?;
            assert!(row?.is_some());
            tx.commit().await?;
        }));
        let mut config = deadpool_postgres::Config::new();
        config.url = Some(url.clone());
        config.pool = Some(deadpool_postgres::PoolConfig::new(1));
        let pool = config.create_pool(Some(deadpool_postgres::Runtime::Tokio1), NoTls)?;
        report("Reylo on tokio-postgres", "tenant read, through deadpool, pipelined", name, timed!(runs(ms), {
            let client = pool.get().await?;
            let query = read_note::Query { id: 7 };
            let (begun, row, done) = tokio::join!(client.batch_execute(begin), query.run(&**client), client.batch_execute("commit"));
            begun?;
            done?;
            assert!(row?.is_some());
        }));
        report("Reylo on tokio-postgres", "ten reads at once", name, timed!(runs(ms) / 2, {
            let queries: Vec<_> = (1..=10).map(|id| read_person::Query { id }).collect();
            assert_eq!(try_join_all(queries.iter().map(|q| q.run(&client))).await?.len(), 10);
        }));
        report("Reylo on tokio-postgres", "ten reads, one after another", name, timed!(runs(ms) / 2, {
            for id in 1..=10 {
                assert!(read_person::Query { id }.run(&client).await?.is_some());
            }
        }));
        let mut first = Vec::new();
        for _ in 0..50 {
            let client = connect(&url).await?;
            client.batch_execute("select 1").await?;
            let started = std::time::Instant::now();
            assert!(read_person::Query { id: 5 }.run(&client).await?.is_some());
            first.push(started.elapsed());
        }
        report("Reylo on tokio-postgres", "a connection's first read", name, first);
        let mut first = Vec::new();
        for _ in 0..50 {
            let client = connect(&url).await?;
            client.batch_execute("select set_config('app.tenant', '7', false)").await?;
            let started = std::time::Instant::now();
            assert!(read_mood::Query { id: 7 }.run(&client).await?.is_some());
            first.push(started.elapsed());
        }
        report("Reylo on tokio-postgres", "a connection's first read, of an enum", name, first);
    }

    let client = connect(&url(server)).await?;
    let (person, posts) = (client.prepare(read_person::SQL).await?, client.prepare(read_posts::SQL).await?);
    let keeping = Keeping { client: connect(&url(server)).await?, statements: Mutex::default() };
    report("tokio-postgres", "one read repeated, prepared by hand", "direct", timed!(20_000, assert!(client.query_opt(&person, &[&5i32]).await?.is_some())));
    report("Reylo on tokio-postgres", "one read repeated, nothing prepared", "direct", timed!(20_000, assert!(read_person::Query { id: 5 }.run(&client).await?.is_some())));
    report("Reylo on tokio-postgres", "one read repeated, prepared by the caller", "direct", timed!(20_000, assert!(read_person::Query { id: 5 }.run(&Prepared::new(&client, &person)).await?.is_some())));
    report("Reylo on tokio-postgres", "one read repeated, kept prepared", "direct", timed!(20_000, assert!(read_person::Query { id: 5 }.run(&keeping).await?.is_some())));
    report("tokio-postgres", "a four-table join repeated, prepared by hand", "direct", timed!(20_000, assert!(!client.query(&posts, &[&5i32]).await?.is_empty())));
    report("Reylo on tokio-postgres", "a four-table join repeated, nothing prepared", "direct", timed!(20_000, assert!(!read_posts::Query { id: 5 }.run(&client).await?.is_empty())));
    report("Reylo on tokio-postgres", "a four-table join repeated, prepared by the caller", "direct", timed!(20_000, assert!(!read_posts::Query { id: 5 }.run(&Prepared::new(&client, &posts)).await?.is_empty())));
    report("Reylo on tokio-postgres", "a four-table join repeated, kept prepared", "direct", timed!(20_000, assert!(!read_posts::Query { id: 5 }.run(&keeping).await?.is_empty())));
    Ok(())
}
