//! The locks a plan holds on a table with rows, measured: each case in `tests/diff/postgres-locks/`
//! builds `v1.sql` with `seed.sql`'s rows (a few million, so that reading them all takes time),
//! plans to `v2.sql`, and runs the plan's lock-safe files (`reylo_migrate::locks`) while another
//! connection runs `writer.sql` over and over. The writer's longest wait for a lock, read off
//! `pg_locks` by a third connection and timed by the server from the wait's own start, must stay
//! short, and the files must reach `v2.sql`. The same plan, run as one file the way it was written
//! before the lock-safe shape, must make the writer wait several times longer: that is what shows
//! the case measures a lock at all. Run against the server `REYLO_TEST_PG` names, skipped where it
//! is not set.

use reylo_migrate::catalog::{catalog, difference};
use reylo_migrate::db::{with_database, Db};
use reylo_migrate::{diff, locks, sql::runs_alone, Dialect};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The longest the writer may wait while the lock-safe files run: the brief locks they take
/// (adding a constraint `not valid`, `set not null` once a check proves it) last milliseconds.
const BRIEF: Duration = Duration::from_millis(300);

/// How many times longer the writer must wait behind the plan run as one file.
const LONGER: u32 = 3;

fn cases() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/diff/postgres-locks");
    let mut out: Vec<PathBuf> = std::fs::read_dir(root).unwrap().map(|e| e.unwrap().path()).filter(|p| p.is_dir()).collect();
    out.sort();
    if let Ok(only) = std::env::var("REYLO_CASE") {
        out.retain(|p| p.file_name().is_some_and(|n| n.to_string_lossy().contains(&only)));
    }
    out
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// How long the session `pid` names has been waiting for a lock, as the server times it: from the
/// start of the wait it is in (`pg_locks.waitstart`) to now, or zero when it waits for none. Each
/// wait is timed from its own start, so two waits with a stretch of running between them never
/// count as one, however long a reading of them is held up.
async fn waiting(db: &mut Db, pid: i32) -> Duration {
    let rows = db.rows(&format!("select coalesce(max(extract(epoch from clock_timestamp() - waitstart)), 0)::text as s from pg_locks where pid = {pid} and not granted")).await.unwrap();
    Duration::from_secs_f64(rows[0].text("s").parse::<f64>().unwrap().max(0.0))
}

/// The same readings for the continuous watch and for the control that misses the gap between waits.
struct Monitor {
    db: Db,
    longest: Duration,
}

impl Monitor {
    async fn connect(url: &str) -> Self {
        Self { db: Db::connect(url, &std::env::temp_dir()).await.unwrap(), longest: Duration::ZERO }
    }

    async fn sample(&mut self, pid: i32) {
        self.longest = self.longest.max(waiting(&mut self.db, pid).await);
    }
}

/// Runs `files` in order, each as `deploy` runs a file, while a second connection runs `writer`
/// over and over: the writer's longest wait, and how many times it ran.
async fn with_writer(url: &str, db: &mut Db, files: &[String], writer: &str) -> Result<(Duration, usize), String> {
    let stop = Arc::new(AtomicBool::new(false));
    let pid = Arc::new(AtomicI32::new(0));
    // How many of the writer and the monitor are under way: the writer once it has run, the
    // monitor once it is connected.
    let ready = Arc::new(AtomicUsize::new(0));
    let (writer_url, writer, flag, writer_pid, writer_ready) = (url.to_string(), writer.to_string(), stop.clone(), pid.clone(), ready.clone());
    let task = tokio::spawn(async move {
        let mut db = Db::connect(&writer_url, &std::env::temp_dir()).await.unwrap();
        writer_pid.store(db.rows("select pg_backend_pid() as p").await.unwrap()[0].text("p").parse().unwrap(), Ordering::Relaxed);
        let mut runs = 0usize;
        while !flag.load(Ordering::Relaxed) {
            db.exec(&writer).await.unwrap();
            runs += 1;
            if runs == 1 {
                writer_ready.fetch_add(1, Ordering::Relaxed);
            }
            tokio::task::yield_now().await;
        }
        db.close().await;
        runs
    });
    let (monitor_url, flag, watched, monitor_ready) = (url.to_string(), stop.clone(), pid.clone(), ready.clone());
    let monitor = tokio::spawn(async move {
        let mut monitor = Monitor::connect(&monitor_url).await;
        monitor_ready.fetch_add(1, Ordering::Relaxed);
        while !flag.load(Ordering::Relaxed) {
            let p = watched.load(Ordering::Relaxed);
            if p != 0 {
                monitor.sample(p).await;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        monitor.db.close().await;
        monitor.longest
    });
    // The writer is running, and the monitor reading it, before the first file is: a fixed pause
    // let a slow connection miss a file's whole lock, which then measured as no wait at all.
    let deadline = Instant::now() + Duration::from_secs(60);
    while ready.load(Ordering::Relaxed) < 2 {
        if task.is_finished() || monitor.is_finished() {
            // One of them failed on its way up: its own error, at once, rather than the deadline's.
            stop.store(true, Ordering::Relaxed);
            let (runs, longest) = (task.await, monitor.await);
            runs.unwrap();
            longest.unwrap();
            return Err("the writer or the monitor stopped before the first file".to_string());
        }
        assert!(Instant::now() < deadline, "the writer and the monitor were not under way within a minute");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let mut failed = None;
    for file in files {
        let sql = if runs_alone(file, Dialect::Postgres) { file.clone() } else { format!("begin;\n{file}\ncommit;") };
        if let Err(e) = db.exec(&sql).await {
            failed = Some(format!("{e}\n{file}"));
            let _ = db.exec("rollback").await;
            break;
        }
    }
    stop.store(true, Ordering::Relaxed);
    let runs = task.await.unwrap();
    let longest = monitor.await.unwrap();
    match failed {
        Some(e) => Err(e),
        None => Ok((longest, runs)),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn postgres_locks() {
    let Ok(base) = std::env::var("REYLO_TEST_PG") else {
        eprintln!("skipped: REYLO_TEST_PG is not set");
        return;
    };
    let here = std::env::temp_dir();
    let mut admin = Db::connect(&base, &here).await.unwrap();
    let version: i64 = admin.rows("select current_setting('server_version_num') as v").await.unwrap()[0].text("v").parse().unwrap();
    let alterer = diff::postgres::PostgresAlterer::read(&mut admin, version).await.unwrap();
    let mut failures = Vec::new();
    for (n, case) in cases().into_iter().enumerate() {
        let name = case.file_name().unwrap().to_string_lossy().into_owned();
        let [safe, whole, target] = ["s", "w", "t"].map(|x| format!("locks_{}_{n}_{x}", std::process::id()));
        for db in [&safe, &whole, &target] {
            admin.exec(&format!("drop database if exists {db} with (force)")).await.unwrap();
            admin.exec(&format!("create database {db}")).await.unwrap();
        }
        let mut to = Db::connect(&with_database(&base, &target), &here).await.unwrap();
        to.exec(&read(&case.join("v2.sql"))).await.unwrap_or_else(|e| panic!("{name}: v2.sql: {e}"));
        let mut wanted = diff::postgres::read(&mut to).await.unwrap();
        diff::postgres::declare(&mut to, &mut wanted, &read(&case.join("v2.sql")), None).await.unwrap();
        let writer = read(&case.join("writer.sql"));
        let mut results = Vec::new();
        for (db_name, lock_safe) in [(&safe, true), (&whole, false)] {
            let url = with_database(&base, db_name);
            let mut from = Db::connect(&url, &here).await.unwrap();
            from.exec(&read(&case.join("v1.sql"))).await.unwrap_or_else(|e| panic!("{name}: v1.sql: {e}"));
            from.exec(&read(&case.join("seed.sql"))).await.unwrap_or_else(|e| panic!("{name}: seed.sql: {e}"));
            from.exec("vacuum analyze").await.unwrap();
            let now = diff::postgres::read(&mut from).await.unwrap();
            let mut plan = diff::plan(&now, &wanted, &alterer);
            diff::postgres::style(&mut from, &mut plan, &now, &wanted).await.unwrap();
            let existing = locks::existing(&mut from).await.unwrap();
            let files = match (lock_safe, locks::lock_safe(&plan, &existing)) {
                (true, Some(files)) => locks::file_texts(&plan, &files),
                (true, None) => panic!("{name}: the plan has no lock-safe shape to measure:\n{}", plan.sql()),
                (false, _) => vec![plan.sql()],
            };
            let result = with_writer(&url, &mut from, &files, &writer).await;
            let (only_a, only_b) = difference(&catalog(&mut from).await.unwrap(), &catalog(&mut to).await.unwrap());
            results.push((result, only_a, only_b, files));
            from.close().await;
        }
        let mut problems = Vec::new();
        let [(safe_run, safe_a, safe_b, safe_files), (whole_run, _, _, _)] = <[_; 2]>::try_from(results).ok().unwrap();
        match (&safe_run, &whole_run) {
            (Ok((brief, runs)), Ok((long, _))) => {
                if *runs == 0 {
                    problems.push("the writer never ran".to_string());
                }
                if *brief > BRIEF {
                    problems.push(format!("the writer waited {brief:?} behind the lock-safe files, past {BRIEF:?}"));
                }
                if *long < *brief.max(&Duration::from_millis(10)) * LONGER {
                    problems.push(format!("the writer waited {long:?} behind the plan as one file, against {brief:?} behind the lock-safe files: not {LONGER} times longer, so the case measures no lock (more rows in seed.sql)"));
                }
            }
            (Err(e), _) => problems.push(format!("the lock-safe files failed: {e}")),
            (_, Err(e)) => problems.push(format!("the plan as one file failed: {e}")),
        }
        if !safe_a.is_empty() || !safe_b.is_empty() {
            problems.push(format!("after the lock-safe files the database differs from v2:\n{}", safe_a.iter().map(|l| format!("  - {l}")).chain(safe_b.iter().map(|l| format!("  + {l}"))).collect::<Vec<_>>().join("\n")));
        }
        eprintln!("{name}: lock-safe {:?}, as one file {:?}", safe_run.as_ref().map(|r| r.0), whole_run.as_ref().map(|r| r.0));
        if !problems.is_empty() {
            failures.push(format!("{name}:\n{}\nfiles:\n{}", problems.join("\n"), safe_files.join("-- next file\n")));
        }
        to.close().await;
        for db in [&safe, &whole, &target] {
            admin.exec(&format!("drop database if exists {db} with (force)")).await.unwrap();
        }
    }
    admin.close().await;
    assert!(failures.is_empty(), "{} cases failed:\n\n{}", failures.len(), failures.join("\n\n"));
}

/// Sample two lock waits but miss the one-second gap between them. A monitor that joins
/// consecutive sightings of a blocked writer counts that gap as time spent waiting.
#[tokio::test(flavor = "current_thread")]
async fn waits_read_apart_stay_apart() {
    let Ok(base) = std::env::var("REYLO_TEST_PG") else {
        eprintln!("skipped: REYLO_TEST_PG is not set");
        return;
    };
    let here = std::env::temp_dir();
    let name = format!("locks_apart_{}", std::process::id());
    let mut admin = Db::connect(&base, &here).await.unwrap();
    admin.exec(&format!("drop database if exists {name} with (force)")).await.unwrap();
    admin.exec(&format!("create database {name}")).await.unwrap();
    let url = with_database(&base, &name);
    let control = tokio::time::timeout(Duration::from_secs(60), async move {
        let mut holder = Db::connect(&url, &here).await.unwrap();
        holder.exec("create table t (id int primary key, n int); insert into t values (1, 1)").await.unwrap();
        let mut writer = Db::connect(&url, &here).await.unwrap();
        let pid: i32 = writer.rows("select pg_backend_pid() as p").await.unwrap()[0].text("p").parse().unwrap();
        let mut monitor = Monitor::connect(&url).await;
        let mut upper = Duration::ZERO;
        for (gap_ms, hold_ms) in [(0, 100), (1000, 200)] {
            tokio::time::sleep(Duration::from_millis(gap_ms)).await;
            holder.exec("begin; lock table t in access exclusive mode").await.unwrap();
            let hold = Duration::from_millis(hold_ms);
            let update = writer.exec("update t set n = n where id = 1");
            tokio::pin!(update);
            tokio::select! {
                result = &mut update => panic!("the writer finished before its lock wait was sampled: {result:?}"),
                _ = async {
                    while waiting(&mut holder, pid).await.is_zero() {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    monitor.sample(pid).await;
                    tokio::time::sleep(hold).await;
                    monitor.sample(pid).await;
                } => {}
            }
            // The wait is still going. Bound the reading by its actual age, not the speed of the runner.
            upper = upper.max(waiting(&mut holder, pid).await);
            assert!((hold..=upper).contains(&monitor.longest), "longest wait {:?}, expected {hold:?} to {upper:?}", monitor.longest);
            holder.exec("commit").await.unwrap();
            update.await.unwrap();
        }
        monitor.db.close().await;
        writer.close().await;
        holder.close().await;
    });
    // A failed assertion or query must not leave the test database behind.
    let result = tokio::spawn(control).await;
    admin.exec(&format!("drop database if exists {name} with (force)")).await.unwrap();
    admin.close().await;
    result.unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic())).expect("the two lock waits did not finish within a minute");
}
