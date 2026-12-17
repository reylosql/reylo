//! Every request a program answers over a connection ([`crate::Op`]), sent while another session
//! holds a lock on the table its statement names: each answers `locked`, or answers without waiting
//! for the lock, and none waits out the session's bound and then says nothing of it. A statement
//! analyzed once already, whose describes the connection answers from what it learned, is analyzed
//! again too, so that the plan read for its note meets the lock on its own. Once the lock is
//! released, each request is answered on the same connection as before it, whatever the lock left
//! of its session.
//!
//! Run against the servers `REYLO_TEST_PG`, `REYLO_TEST_MYSQL` and `REYLO_TEST_SQLSERVER` name, each
//! skipped where its variable is not set. SQLite reads a copy of a file another connection holds.
//! ClickHouse's describe waits only behind a `DROP`, `TRUNCATE` or `RENAME` that itself waits on a
//! query reading the table, which no statement holds for a set time: its lock reads as one by its
//! error's number ([`crate::clients::clickhouse::lock`]).

use crate::{Op, Program};
use serde_json::{json, Value};
use std::future::Future;
use std::time::{Duration, Instant};

/// A table of the walk's own.
fn table() -> String {
    format!("reylo_lock_walk_{}", std::process::id())
}

/// The requests that `op` is sent as under the lock, on a connection opened before it, `conn`: a
/// statement analyzed before the lock and one not (`run`), a statement not described before
/// (`describe`), a query that reads the table (`query`), and each other once.
fn requests(op: Op, url: &str, conn: u64, table: &str) -> Vec<Value> {
    let ask = |sql: String| json!({ "op": op.name(), "conn": conn, "sql": sql });
    match op {
        Op::Open => vec![json!({ "op": "open", "url": url })],
        Op::Run => vec![ask(analyzed(table)), ask(format!("select name from {table}"))],
        Op::Describe => vec![ask(format!("select id from {table}"))],
        Op::Query => vec![json!({ "op": "query", "conn": conn, "sql": format!("select count(*) from {table}"), "params": [] })],
        Op::Schema | Op::Forget | Op::Close => vec![json!({ "op": op.name(), "conn": conn })],
    }
}

/// The statement analyzed before the lock, whose describes the connection then answers itself.
fn analyzed(table: &str) -> String {
    format!("select id, name from {table} where id = :id")
}

/// Opens a connection of `program` to `url`, analyzes [`analyzed`] on it, and gives its number.
async fn opened<P: Program>(program: &mut P, url: &str, table: &str) -> u64 {
    let answer = program.serve(&json!({ "op": "open", "url": url })).await.expect("an answer");
    let conn = answer["conn"].as_u64().unwrap_or_else(|| panic!("not opened: {answer}"));
    let ran = program.serve(&json!({ "op": "run", "conn": conn, "sql": analyzed(table) })).await.expect("an answer");
    assert_eq!(ran["status"], "analysis", "{ran}");
    conn
}

/// Walks every request of `P` on `url` while `hold` holds the lock of `table`, until `release`:
/// `bound` is how long the program's sessions wait on a lock.
async fn walk<P: Program + Default>(url: &str, table: &str, bound: Duration, hold: impl Future<Output = ()>, release: impl Future<Output = ()>) {
    // A program and a connection of its own for each request, so that one request's wait or
    // retired session is nothing to another's.
    let mut walked = Vec::new();
    for op in Op::ALL {
        for at in 0..requests(op, url, 0, table).len() {
            let mut program = P::default();
            let conn = within(bound, "opening a connection", opened(&mut program, url, table)).await;
            walked.push((op, requests(op, url, conn, table).swap_remove(at), program));
        }
    }
    within(bound, "taking the lock", hold).await;
    let answers = futures(walked.iter_mut().map(|(op, request, program)| async move {
        let started = Instant::now();
        let answer = tokio::time::timeout(bound * 3, program.serve(&*request)).await.unwrap_or_else(|_| panic!("{} waited past three times the bound: {request}", op.name()));
        (answer, started.elapsed())
    }))
    .await;
    for ((op, request, _), (answer, took)) in walked.iter().zip(&answers) {
        // A request the program leaves to the core reaches no server.
        let Some(answer) = answer else { continue };
        assert!(answer["status"] == "locked" || *took < bound / 2, "{} waited {took:?} on the lock and answered {answer} to {request}", op.name());
        assert!(!matches!(answer["status"].as_str(), Some("error" | "unreachable")), "{} answered {answer} to {request}", op.name());
    }
    // Each request is answered on the same connection once the lock is gone.
    within(bound, "releasing the lock", release).await;
    for ((op, request, program), (answer, _)) in walked.iter_mut().zip(answers) {
        if answer.is_some() {
            let again = within(bound, "a request after the lock", program.serve(&*request)).await.expect("an answer");
            assert!(!matches!(again["status"].as_str(), Some("locked" | "error" | "unreachable")), "{} answered {again} to {request} after the lock", op.name());
        }
    }
}

/// `future`'s output, failing the walk where it takes three times the bound, rather than hanging it.
async fn within<F: Future>(bound: Duration, what: &str, future: F) -> F::Output {
    tokio::time::timeout(bound * 3, future).await.unwrap_or_else(|_| panic!("{what} took past three times the bound"))
}

/// The futures' outputs, polled together.
async fn futures<F: Future>(futures: impl Iterator<Item = F>) -> Vec<F::Output> {
    let mut futures: Vec<_> = futures.map(Box::pin).collect();
    let mut outputs: Vec<Option<F::Output>> = futures.iter().map(|_| None).collect();
    std::future::poll_fn(|cx| {
        for (future, output) in futures.iter_mut().zip(outputs.iter_mut()) {
            if output.is_none() {
                if let std::task::Poll::Ready(value) = future.as_mut().poll(cx) {
                    *output = Some(value);
                }
            }
        }
        if outputs.iter().all(Option::is_some) { std::task::Poll::Ready(()) } else { std::task::Poll::Pending }
    })
    .await;
    outputs.into_iter().map(|output| output.expect("settled")).collect()
}

/// A plan that meets the lock fails as a lock, within the plan's bound of a second.
#[cfg(any(feature = "postgres", feature = "mysql"))]
async fn planned_at_the_lock(plan: impl Future<Output = Result<crate::scans::Planned, crate::Failure>>) {
    let started = Instant::now();
    let planned = within(Duration::from_secs(10), "a plan at the lock", plan).await;
    assert!(matches!(planned, Err(crate::Failure::Locked(_))), "{planned:?}");
    assert!(started.elapsed() < Duration::from_millis(2500), "the plan waited {:?}", started.elapsed());
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime")
}

/// On Postgres, with a session `lock_timeout` of six seconds, which the program keeps.
#[cfg(feature = "postgres")]
#[test]
fn every_postgres_request_answers_a_lock_as_one() {
    let Ok(base) = std::env::var("REYLO_TEST_PG") else {
        eprintln!("skipped: REYLO_TEST_PG is not set");
        return;
    };
    let table = table();
    let url = format!("{base}{}options=-c%20lock_timeout%3D6s", if base.contains('?') { '&' } else { '?' });
    runtime().block_on(async {
        let (setup, _) = crate::postgres::open(&base).await.expect("the test server");
        setup.batch_execute(&format!("drop table if exists {table}; create table {table} (id int primary key, name text not null)")).await.unwrap();
        let (holder, _) = crate::postgres::open(&base).await.expect("the test server");
        walk::<crate::postgres::Postgres>(
            &url,
            &table,
            Duration::from_secs(6),
            async { holder.batch_execute(&format!("begin; lock table {table} in access exclusive mode")).await.unwrap() },
            async { holder.batch_execute("rollback").await.unwrap() },
        )
        .await;
        // `run`s the host sent together: the one answered from what the connection learned before
        // answers without its plan's note, the one whose describe meets the lock answers `locked`,
        // and the one that names another table is analyzed, though its describe was queued behind
        // the lock on the session the lock retired.
        let mut program = crate::postgres::Postgres::default();
        let conn = opened(&mut program, &url, &table).await;
        holder.batch_execute(&format!("begin; lock table {table} in access exclusive mode")).await.unwrap();
        let runs: Vec<Value> = [analyzed(&table), format!("select name from {table}"), "select 1 as n".to_string()].into_iter().map(|sql| json!({ "op": "run", "conn": conn, "sql": sql })).collect();
        let answers = within(Duration::from_secs(6), "runs sent together", program.serve_runs(&runs)).await.expect("answered together");
        holder.batch_execute("rollback").await.unwrap();
        let statuses: Vec<&str> = answers.iter().map(|answer| answer["status"].as_str().unwrap_or_default()).collect();
        assert_eq!(statuses, ["analysis", "locked", "analysis"], "{answers:?}");
        let again = within(Duration::from_secs(6), "runs after the lock", program.serve_runs(&runs)).await.expect("answered together");
        assert!(again.iter().all(|answer| answer["status"] == "analysis"), "{again:?}");
        // A command line's session (`reylo lint`): the plan of a statement analyzed before the lock
        // meets it within a second, as a lock, and plans once the lock is gone.
        let mut session = crate::postgres::Session::open(&url).await.expect("the test server");
        let analysis = session.analyze(&analyzed(&table)).await.expect("analyzed");
        holder.batch_execute(&format!("begin; lock table {table} in access exclusive mode")).await.unwrap();
        planned_at_the_lock(session.scans(&analyzed(&table), &analysis)).await;
        holder.batch_execute("rollback").await.unwrap();
        session.scans(&analyzed(&table), &analysis).await.expect("planned once the lock is gone");
        setup.batch_execute(&format!("drop table {table}")).await.unwrap();
    });
}

/// On MySQL, where `lock_wait_timeout` is the program's ten seconds, and a session's `LOCK TABLES`
/// holds the table's metadata lock.
#[cfg(feature = "mysql")]
#[test]
fn every_mysql_request_answers_a_lock_as_one() {
    use mysql_async::prelude::Queryable;
    let Ok(base) = std::env::var("REYLO_TEST_MYSQL") else {
        eprintln!("skipped: REYLO_TEST_MYSQL is not set");
        return;
    };
    let (table, database) = (table(), table());
    let url = format!("{}/{database}", base.trim_end_matches('/'));
    runtime().block_on(async {
        let (mut setup, _) = crate::mysql::open(&base).await.expect("the test server");
        setup.query_drop(format!("drop database if exists {database}")).await.unwrap();
        setup.query_drop(format!("create database {database}")).await.unwrap();
        setup.query_drop(format!("create table {database}.{table} (id int primary key, name varchar(50) not null)")).await.unwrap();
        let (holder, _) = crate::mysql::open(&url).await.expect("the test server");
        let holder = std::cell::RefCell::new(holder);
        walk::<crate::mysql::Mysql>(
            &url,
            &table,
            Duration::from_secs(10),
            async { holder.borrow_mut().query_drop(format!("lock tables {table} write")).await.unwrap() },
            async { holder.borrow_mut().query_drop("unlock tables").await.unwrap() },
        )
        .await;
        // A command line's session (`reylo lint`), as on Postgres, with a `lock_wait_timeout` of its
        // own, which each plan puts back, the second taking it from the first.
        let mut session = crate::mysql::Session::open(&url).await.expect("the test server");
        session.query("set session lock_wait_timeout = 7").await.expect("set");
        let analysis = session.analyze(&analyzed(&table)).await.expect("analyzed");
        holder.borrow_mut().query_drop(format!("lock tables {table} write")).await.unwrap();
        planned_at_the_lock(session.scans(&analysis)).await;
        planned_at_the_lock(session.scans(&analysis)).await;
        holder.borrow_mut().query_drop("unlock tables").await.unwrap();
        session.scans(&analysis).await.expect("planned once the lock is gone");
        let kept = session.query("select @@session.lock_wait_timeout").await.expect("rows");
        assert_eq!(kept[0][0].to_string().trim_matches('"'), "7");
        setup.query_drop(format!("drop database {database}")).await.unwrap();
    });
}

/// On SQL Server, where `lock_timeout` is the program's ten seconds, and an `alter table` in another
/// session's open transaction holds the table's schema lock.
#[cfg(feature = "sqlserver")]
#[test]
fn every_sqlserver_request_answers_a_lock_as_one() {
    let Ok(base) = std::env::var("REYLO_TEST_SQLSERVER") else {
        eprintln!("skipped: REYLO_TEST_SQLSERVER is not set");
        return;
    };
    // A database of the walk's own, so that the lock blocks nothing of another test's.
    let (table, database) = (table(), table());
    let url = match base.split_once('?') {
        Some((path, query)) => format!("{}/{database}?{query}", &path[..path.rfind('/').expect("a database in the URL")]),
        None => format!("{}/{database}", &base[..base.rfind('/').expect("a database in the URL")]),
    };
    runtime().block_on(async {
        async fn batch(client: &mut crate::sqlserver::Conn, sql: &str) {
            client.simple_query(sql).await.unwrap().into_results().await.unwrap();
        }
        let (mut setup, _) = crate::sqlserver::open(&base).await.expect("the test server");
        batch(&mut setup, &format!("drop database if exists {database}; create database {database}")).await;
        let (mut owner, _) = crate::sqlserver::open(&url).await.expect("the test database");
        batch(&mut owner, &format!("create table {table} (id int primary key, name nvarchar(50) not null)")).await;
        drop(owner);
        let (holder, _) = crate::sqlserver::open(&url).await.expect("the test database");
        let holder = std::cell::RefCell::new(holder);
        walk::<crate::sqlserver::Sqlserver>(
            &url,
            &table,
            Duration::from_secs(10),
            async { batch(&mut holder.borrow_mut(), &format!("begin transaction; alter table {table} add held int null")).await },
            async { batch(&mut holder.borrow_mut(), "rollback").await },
        )
        .await;
        drop(holder);
        batch(&mut setup, &format!("alter database {database} set single_user with rollback immediate; drop database {database}")).await;
    });
}
