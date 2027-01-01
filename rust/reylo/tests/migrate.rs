//! `reylo::migrate!()`'s deploy and status, run on sqlx from the app, against `reylo migrate`'s own
//! on the same databases: each reads what the other wrote (the history, and the fingerprint of the
//! schema each deploy stores), so a database the app migrated is in step for the command line, and
//! the other way round. Then what the app's runs must do as the command's do (two at once, an edited
//! migration, a draft), and what they leave on the pool's connection. Postgres's and MySQL's run
//! against the servers `REYLO_TEST_PG` and `REYLO_TEST_MYSQL` name, SQL Server's, on tiberius, against
//! `REYLO_TEST_SQLSERVER`'s, and each is skipped where its variable is not set; SQLite's always run.
#![cfg(feature = "migrate")]

use reylo::migrate::{Migrator, State};
use reylo::sqlx;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Postgres,
    Mysql,
    Sqlite,
    Sqlserver,
}

/// A project directory and a database of its own.
struct Project {
    kind: Kind,
    dir: PathBuf,
    url: String,
}

const NAMES: [&str; 3] = ["20260101000000_users.sql", "20260102000000_posts.sql", "20260103000000_seed.sql"];

impl Project {
    async fn new(kind: Kind) -> Option<Project> {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let name = format!("rmapp_{}_{n}", std::process::id());
        let dir = std::env::temp_dir().join(format!("reylo-app-migrate-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("reylo").join("migrations")).unwrap();
        let url = match kind {
            Kind::Sqlite => format!("sqlite:{}", dir.join("app.db").display()),
            #[cfg(feature = "postgres")]
            Kind::Postgres => {
                let Ok(base) = std::env::var("REYLO_TEST_PG") else {
                    eprintln!("skipped: REYLO_TEST_PG is not set");
                    return None;
                };
                let admin = sqlx::PgPool::connect(&base).await.unwrap();
                // Each alone: Postgres runs the statements of one simple query in one transaction, which create database refuses.
                sqlx::raw_sql(text(&format!("drop database if exists {name} with (force)"))).execute(&admin).await.unwrap();
                sqlx::raw_sql(text(&format!("create database {name}"))).execute(&admin).await.unwrap();
                admin.close().await;
                format!("{}/{name}", base.rsplit_once('/').unwrap().0)
            }
            #[cfg(feature = "mysql")]
            Kind::Mysql => {
                let Ok(base) = std::env::var("REYLO_TEST_MYSQL") else {
                    eprintln!("skipped: REYLO_TEST_MYSQL is not set");
                    return None;
                };
                let base = base.trim_end_matches('/').to_string();
                let admin = sqlx::MySqlPool::connect(&base).await.unwrap();
                sqlx::raw_sql(text(&format!("drop database if exists {name}"))).execute(&admin).await.unwrap();
                sqlx::raw_sql(text(&format!("create database {name}"))).execute(&admin).await.unwrap();
                admin.close().await;
                format!("{base}/{name}")
            }
            #[cfg(feature = "tiberius_0_13")]
            Kind::Sqlserver => {
                let Ok(base) = std::env::var("REYLO_TEST_SQLSERVER") else {
                    eprintln!("skipped: REYLO_TEST_SQLSERVER is not set");
                    return None;
                };
                let mut admin = on_tiberius::connect(&base).await;
                for sql in [format!("drop database if exists {name}"), format!("create database {name}")] {
                    admin.simple_query(sql).await.unwrap().into_results().await.unwrap();
                }
                let (server, options) = base.split_once('?').unwrap();
                format!("{}/{name}?{options}", server.rsplit_once('/').unwrap().0)
            }
            #[allow(unreachable_patterns)]
            _ => return None,
        };
        let p = Project { kind, dir, url };
        let (int, words) = match kind {
            Kind::Postgres => ("int", "text"),
            Kind::Mysql => ("int", "varchar(100)"),
            Kind::Sqlite => ("integer", "text"),
            Kind::Sqlserver => ("int", "nvarchar(100)"),
        };
        p.write(NAMES[0], &format!("create table users (id {int} primary key, name {words} not null);\n"));
        p.write(NAMES[1], &format!("create table posts (id {int} primary key, user_id {int} not null references users (id));\n"));
        // On MySQL, `1 || 0` is an `or` with the server's own sql_mode, and `10` with sqlx's, which
        // adds PIPES_AS_CONCAT: the app's run must give the row the command line's would.
        let seed = "insert into users (id, name) values (1, 'ada');\ninsert into posts (id, user_id) values (1, 1);\n";
        p.write(NAMES[2], &if kind == Kind::Mysql { format!("{seed}insert into users (id, name) values (2, concat(1 || 0));\n") } else { seed.to_string() });
        p.lock();
        Some(p)
    }

    /// A second database with the same project, its files copied.
    async fn beside(&self) -> Project {
        let other = Project::new(self.kind).await.unwrap();
        for name in NAMES {
            other.write(name, &std::fs::read_to_string(self.dir.join("reylo/migrations").join(name)).unwrap());
        }
        other.lock();
        other
    }

    fn write(&self, name: &str, sql: &str) {
        std::fs::write(self.dir.join("reylo/migrations").join(name), sql).unwrap();
    }

    /// The lock of the migrations as they stand, as `reylo migrate dev` writes it.
    fn lock(&self) {
        let (files, _) = reylo_migrate::commands::read_migrations(&self.dir.join("reylo/migrations")).unwrap();
        let entries = reylo_migrate::lock::chain(files.iter().map(|f| (f.name.as_str(), f.sql.as_str())));
        reylo_migrate::lock::write(&self.dir.join("reylo").join(reylo_migrate::lock::LOCK), &reylo_migrate::lock::Lock { schema: None, entries }).unwrap();
    }

    /// The project's files as `reylo::migrate!()` would compile them in.
    fn migrator(&self) -> Migrator {
        let (files, lock) = self.files();
        Migrator::__new("reylo", files, lock, None, "{}")
    }

    fn files(&self) -> (&'static [(&'static str, &'static str)], Option<&'static str>) {
        let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
        let mut names: Vec<String> = std::fs::read_dir(self.dir.join("reylo/migrations")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        let files: Vec<(&'static str, &'static str)> = names.into_iter().map(|name| (leak(name.clone()), leak(std::fs::read_to_string(self.dir.join("reylo/migrations").join(&name)).unwrap()))).collect();
        let lock = std::fs::read_to_string(self.dir.join("reylo").join(reylo_migrate::lock::LOCK)).ok().map(leak);
        (Box::leak(files.into_boxed_slice()), lock)
    }

    fn options(&self) -> reylo_migrate::Options {
        let home = self.dir.join("reylo");
        reylo_migrate::Options {
            url: self.url.clone(),
            shadow_url: None,
            dir: home.join("migrations"),
            schema: home.join("schema.sql"),
            declared: None,
            lock: home.join(reylo_migrate::lock::LOCK),
            cache: home.join(".cache"),
            root: self.dir.clone(),
            embedded: None,
            exclude: Default::default(),
            strict_checks: true,
            drift_check: true,
        }
    }

    /// `reylo migrate deploy` or `reylo migrate status` from the command line: its exit status and
    /// what it printed.
    async fn cli(&self, deploy: bool) -> (i32, String) {
        let mut lines = Vec::new();
        let mut log = |line: &str| lines.push(line.to_string());
        let code = if deploy { reylo_migrate::deploy(&self.options(), &mut log).await } else { reylo_migrate::status(&self.options(), &mut log).await }.unwrap();
        (code, lines.join("\n"))
    }
}

#[cfg(feature = "sqlx_0_9")]
fn text(sql: &str) -> sqlx::AssertSqlSafe<String> {
    sqlx::AssertSqlSafe(sql.to_owned())
}
#[cfg(not(feature = "sqlx_0_9"))]
fn text(sql: &str) -> &str {
    sql
}

/// What each database's run must do the same way, on a pool of one connection, so that a lock or
/// a setting the run left on it would show.
async fn scenario<DB: reylo::migrate::Database>(p: &Project, pool: impl AsyncFn(&Project) -> sqlx::Pool<DB>) {
    let app = pool(p).await;
    let m = p.migrator();

    let status = m.status(&app).await.unwrap();
    assert!(!status.is_current(), "{status}");
    assert_eq!(status.pending().collect::<Vec<_>>(), NAMES);

    assert_eq!(m.run(&app).await.unwrap(), NAMES);
    assert_eq!(m.run(&app).await.unwrap(), Vec::<String>::new());
    let status = m.status(&app).await.unwrap();
    assert!(status.is_current(), "{status}");
    assert!(status.migrations().iter().all(|s| s.state == State::Applied && s.applied_at.is_some()), "{status:?}");

    // The command line reads the app's history and the fingerprint its deploy stored.
    let (code, out) = p.cli(false).await;
    assert_eq!(code, 0, "reylo migrate status after the app's deploy:\n{out}");
    let (code, out) = p.cli(true).await;
    assert_eq!(code, 0, "reylo migrate deploy after the app's deploy:\n{out}");

    // And the app the command line's.
    let other = p.beside().await;
    let (code, out) = other.cli(true).await;
    assert_eq!(code, 0, "{out}");
    let elsewhere = pool(&other).await;
    let status = m.status(&elsewhere).await.unwrap();
    assert!(status.is_current(), "the app's status after reylo migrate deploy:\n{status}");
    assert_eq!(m.run(&elsewhere).await.unwrap(), Vec::<String>::new());

    // Two instances starting at once run each migration once: the second waits for the first's lock.
    let fresh = p.beside().await;
    let (a, b) = (pool(&fresh).await, pool(&fresh).await);
    // On one task, so a lock waited for by holding the thread would never be released.
    let both = tokio::time::timeout(std::time::Duration::from_secs(120), async { tokio::join!(m.run(&a), m.run(&b)) });
    let (ran_a, ran_b) = both.await.expect("two deploys at once, waiting on each other");
    let mut ran = [ran_a.unwrap(), ran_b.unwrap()].concat();
    ran.sort();
    assert_eq!(ran, NAMES);

    // A migration that fails rolls back alone: those before it stay applied, and the error says so.
    let broken = p.beside().await;
    broken.write("20260104000000_broken.sql", "insert into nowhere (id) values (1);\n");
    broken.lock();
    let failed = broken.migrator().run(&pool(&broken).await).await.unwrap_err();
    assert_eq!(failed.applied(), NAMES, "{failed}");
    assert!(failed.to_string().lines().next().is_some_and(|lead| lead.starts_with("reylo migrate deploy failed: 20260104000000_broken.sql: ") && lead.contains("nowhere")), "{failed}");

    // A migration that fails on rows the table holds says which constraint they break, as the
    // command line does: `ada`, the seed's, is three characters long.
    if p.kind != Kind::Sqlite {
        let rows = p.beside().await;
        rows.write("20260104000000_short.sql", "alter table users add constraint name_short check (char_length(name) < 3);\n");
        rows.lock();
        let broke = rows.migrator().run(&pool(&rows).await).await.unwrap_err();
        assert!(broke.problems().iter().any(|problem| problem.code == "rows-break-constraint"), "{broke}");
    }

    // With no lock, a migration that sorts before one the database ran is replayed in a shadow
    // database, which the app has none of: refused, for the command line to deploy, even where
    // the build has the command line's code, as this test's does.
    let free = p.beside().await;
    std::fs::remove_file(free.dir.join("reylo").join(reylo_migrate::lock::LOCK)).unwrap();
    let pooled = pool(&free).await;
    assert_eq!(free.migrator().run(&pooled).await.unwrap(), NAMES);
    free.write("20260102120000_late.sql", "create table late (id int primary key);\n");
    let late = free.migrator().run(&pooled).await.unwrap_err();
    assert!(late.problems().iter().any(|problem| problem.code == "late-migration-unchecked"), "{late}");

    // A migration edited since the database ran it, relocked: refused, running nothing.
    p.write(NAMES[0], &std::fs::read_to_string(p.dir.join("reylo/migrations").join(NAMES[0])).unwrap().replace("not null", "not null default 'x'"));
    p.lock();
    let edited = p.migrator();
    let refused = edited.run(&app).await.unwrap_err();
    assert!(refused.problems().iter().any(|problem| problem.code == "applied-migration-edited"), "{refused}");
    let status = edited.status(&app).await.unwrap();
    assert!(!status.is_current());
    assert_eq!(status.migrations()[0].state, State::Edited, "{status}");

    // A migration the lock doesn't list: a draft, which only reylo migrate dev runs.
    p.write(NAMES[0], &std::fs::read_to_string(other.dir.join("reylo/migrations").join(NAMES[0])).unwrap());
    p.lock();
    p.write("20260104000000_draft.sql", "create table drafts (id int primary key);\n");
    let drafted = p.migrator();
    let refused = drafted.run(&app).await.unwrap_err();
    assert!(refused.problems().iter().any(|problem| problem.code == "migration-draft"), "{refused}");
    let status = drafted.status(&app).await.unwrap();
    assert!(!status.is_current());
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn postgres() {
    let Some(p) = Project::new(Kind::Postgres).await else { return };
    let pool = async |p: &Project| sqlx::postgres::PgPoolOptions::new().max_connections(1).connect(&p.url).await.unwrap();
    scenario(&p, pool).await;
    // The deploy's connection is closed with its lock, rather than handed back to the pool.
    let p2 = p.beside().await;
    let app2 = pool(&p2).await;
    p2.migrator().run(&app2).await.unwrap();
    let held: i64 = sqlx::query_scalar(text("select count(*) from pg_locks where locktype = 'advisory' and database = (select oid from pg_database where datname = current_database())")).fetch_one(&app2).await.unwrap();
    assert_eq!(held, 0);
}

/// A run holds a session, so neither call starts on a transaction pooler, and the pool never
/// connects. The project is SQLite's, which needs no server: only its files are read.
#[cfg(all(feature = "postgres", feature = "sqlite"))]
#[tokio::test]
async fn a_transaction_pooler_is_refused() {
    let p = Project::new(Kind::Sqlite).await.expect("SQLite needs no server");
    let migrator = p.migrator();
    for (url, says) in [
        ("postgres://app:secret@ep-cool-darkness-a1b2c3d4-pooler.c-15.us-east-1.aws.neon.tech/app?sslmode=require", "host ep-cool-darkness-a1b2c3d4.c-15.us-east-1.aws.neon.tech"),
        ("postgres://app.abc:secret@aws-1-us-east-1.pooler.supabase.com:6543/app?sslmode=require", "port 5432"),
        ("postgres://app:secret@db.abc.supabase.co:6543/app?sslmode=require", "port 5432"),
        ("postgres://ops%2Fbatch:secret@ep-cool-darkness-a1b2c3d4-pooler.c-15.us-east-1.aws.neon.tech/app?sslmode=require", "host ep-cool-darkness-a1b2c3d4.c-15.us-east-1.aws.neon.tech"),
    ] {
        let pool = sqlx::postgres::PgPoolOptions::new().max_connections(1).connect_lazy(url).unwrap();
        let refused = [migrator.run(&pool).await.unwrap_err().to_string(), migrator.status(&pool).await.unwrap_err().to_string()];
        for message in refused {
            assert!(message.contains(says) && !message.contains("secret"), "{message}");
        }
    }
}

#[cfg(feature = "mysql")]
#[tokio::test]
async fn mysql() {
    let Some(p) = Project::new(Kind::Mysql).await else { return };
    let pool = async |p: &Project| sqlx::mysql::MySqlPoolOptions::new().max_connections(1).connect(&p.url).await.unwrap();
    scenario(&p, pool).await;
    let app = pool(&p).await;
    // The seed's `1 || 0` ran with the server's sql_mode, as the command line runs it.
    let server: String = sqlx::query_scalar(text("select @@global.sql_mode")).fetch_one(&app).await.unwrap();
    let name: String = sqlx::query_scalar(text("select name from users where id = 2")).fetch_one(&app).await.unwrap();
    assert_eq!(name, if server.contains("PIPES_AS_CONCAT") { "10" } else { "1" });
    // Status hands its connection back to the pool with the app's settings as they were: sqlx's
    // sql_mode, and a time zone and quoting the app set itself, which the run changes.
    sqlx::query(text("set session time_zone = '+02:00', sql_quote_show_create = 0")).execute(&app).await.unwrap();
    let settings = "select concat_ws(' ', connection_id(), @@session.sql_mode, @@session.time_zone, @@session.sql_quote_show_create)";
    let before: String = sqlx::query_scalar(text(settings)).fetch_one(&app).await.unwrap();
    assert!(before.contains("PIPES_AS_CONCAT") && before.ends_with(" +02:00 0"), "{before}");
    p.migrator().status(&app).await.unwrap();
    let after: String = sqlx::query_scalar(text(settings)).fetch_one(&app).await.unwrap();
    assert_eq!(after, before);
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite() {
    let p = Project::new(Kind::Sqlite).await.expect("SQLite needs no server");
    let pool = async |p: &Project| {
        let options = <sqlx::sqlite::SqliteConnectOptions as std::str::FromStr>::from_str(&p.url).unwrap().create_if_missing(true);
        sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect_with(options).await.unwrap()
    };
    scenario(&p, pool).await;
    // The deploy's connection goes back to the pool with foreign keys on, as sqlx opened it.
    let p2 = p.beside().await;
    let app = pool(&p2).await;
    p2.migrator().run(&app).await.unwrap();
    let on: i64 = sqlx::query_scalar(text("pragma foreign_keys")).fetch_one(&app).await.unwrap();
    assert_eq!(on, 1);
    // A database changed by hand is refused, and the error names the change, as the command line does.
    sqlx::raw_sql(text("alter table users add column hotfix integer")).execute(&app).await.unwrap();
    let refused = p2.migrator().run(&app).await.unwrap_err();
    let changed = refused.problems().iter().find(|problem| problem.code == "database-changed").unwrap_or_else(|| panic!("{refused}"));
    assert!(changed.detail.iter().any(|line| line == "+ column users.hotfix integer"), "{changed:?}");
    assert!(refused.to_string().contains("\n  + column users.hotfix integer\n"), "{refused}");
    // Told not to check for drift, as on a database another app shares, the same deploy goes ahead.
    assert_eq!(p2.migrator().drift_check(false).run(&app).await.unwrap(), Vec::<String>::new());
}

/// The two calls' futures are `Send`, so a run can be spawned onto the runtime or awaited in a
/// handler.
#[allow(dead_code)]
fn send<DB: reylo::migrate::Database>(m: &'static Migrator, pool: &'static sqlx::Pool<DB>) {
    fn spawnable<T: Send + 'static>(_: T) {}
    spawnable(m.run(pool));
    spawnable(m.status(pool));
}

/// `reylo::tokio_postgres::migrate!()`'s runs, on a client the app keeps: what the command line reads of
/// them, and what they leave on the client, whether they finish, fail or are cut off.
#[cfg(feature = "tokio_postgres_0_7")]
mod on_tokio_postgres {
    use super::*;
    use reylo::tokio_postgres::Migrator;
    use std::time::Duration;
    use tokio_postgres::Client;

    async fn connect(p: &Project) -> Client {
        let (client, connection) = tokio_postgres::connect(&p.url, tokio_postgres::NoTls).await.unwrap();
        tokio::spawn(connection);
        client
    }

    /// The project's files, as [`Project::migrator`] gives them to sqlx's.
    fn migrator(p: &Project) -> Migrator {
        let (files, lock) = p.files();
        Migrator::__new("reylo", files, lock, None, "{}")
    }

    /// Fails unless the client is out of any transaction and holds no lock.
    async fn free(client: &Client) {
        // Which no transaction block runs.
        client.batch_execute("vacuum pg_catalog.pg_am").await.unwrap();
        let held: i64 = client.query_one("select count(*) from pg_locks where locktype = 'advisory' and pid = pg_backend_pid()", &[]).await.unwrap().get(0);
        assert_eq!(held, 0);
        let path: String = client.query_one("select current_setting('search_path')", &[]).await.unwrap().get(0);
        assert_eq!(path, r#""$user", public"#);
    }

    #[tokio::test]
    async fn a_client() {
        let Some(p) = Project::new(Kind::Postgres).await else { return };
        let mut client = connect(&p).await;
        let m = migrator(&p);
        assert_eq!(m.status(&mut client).await.unwrap().pending().collect::<Vec<_>>(), NAMES);
        assert_eq!(m.run(&mut client).await.unwrap(), NAMES);
        assert_eq!(m.run(&mut client).await.unwrap(), Vec::<String>::new());
        let status = m.status(&mut client).await.unwrap();
        assert!(status.is_current() && status.migrations().iter().all(|s| s.applied_at.is_some()), "{status}");
        free(&client).await;

        // The command line reads the app's history and the fingerprint its deploy stored.
        for deploy in [false, true] {
            let (code, out) = p.cli(deploy).await;
            assert_eq!(code, 0, "{out}");
        }

        // A client in a transaction of the app's keeps it.
        client.batch_execute("begin; insert into users (id, name) values (9, 'the app''s own')").await.unwrap();
        let inside = m.run(&mut client).await.unwrap_err();
        assert!(inside.to_string().contains("the client is in a transaction"), "{inside}");
        // A status runs in it, and one whose future is dropped partway leaves it open.
        assert!(m.status(&mut client).await.unwrap().is_current());
        for ms in [2, 5, 10] {
            let _ = tokio::time::timeout(Duration::from_millis(ms), m.status(&mut client)).await;
            let kept = client.query_one("select count(*), current_setting('search_path') from users where id = 9", &[]).await.unwrap();
            assert_eq!((kept.get::<_, i64>(0), kept.get::<_, String>(1)), (1, r#""$user", public"#.into()), "after {ms} ms");
        }
        client.batch_execute("rollback").await.unwrap();
        assert_eq!(client.query_one("select count(*) from users where id = 9", &[]).await.unwrap().get::<_, i64>(0), 0);

        // Two instances starting at once run each migration once.
        let fresh = p.beside().await;
        let (mut a, mut b) = (connect(&fresh).await, connect(&fresh).await);
        let both = tokio::time::timeout(Duration::from_secs(120), async { tokio::join!(m.run(&mut a), m.run(&mut b)) });
        let (ran_a, ran_b) = both.await.expect("two deploys at once, waiting on each other");
        let mut ran = [ran_a.unwrap(), ran_b.unwrap()].concat();
        ran.sort();
        assert_eq!(ran, NAMES);

        // One that fails says which constraint the rows break, and leaves the client ready for the next.
        fresh.write("20260104000000_short.sql", "alter table users add constraint name_short check (char_length(name) < 3);\n");
        fresh.lock();
        let broke = migrator(&fresh).run(&mut a).await.unwrap_err();
        assert!(broke.problems().iter().any(|problem| problem.code == "rows-break-constraint"), "{broke}");
        free(&a).await;

        // One whose future is dropped partway, as a timeout drops it, is as if it had never started.
        let slow = p.beside().await;
        let mut client = connect(&slow).await;
        assert_eq!(migrator(&slow).run(&mut client).await.unwrap(), NAMES);
        slow.write("20260104000000_slow.sql", "create table slow (id int primary key);\nselect pg_sleep(1);\n");
        slow.lock();
        for ms in [5, 50, 500] {
            assert!(tokio::time::timeout(Duration::from_millis(ms), migrator(&slow).run(&mut client)).await.is_err());
            free(&client).await;
        }
        assert_eq!(migrator(&slow).run(&mut client).await.unwrap(), ["20260104000000_slow.sql"]);
    }

    #[allow(dead_code)]
    fn send(m: &'static Migrator, client: &'static mut Client) {
        fn spawnable<T: Send + 'static>(_: T) {}
        spawnable(m.run(client));
    }
}

/// `reylo::tiberius::migrate!()`'s runs, on a client the app keeps.
#[cfg(feature = "tiberius_0_13")]
mod on_tiberius {
    use super::*;
    use reylo::tiberius::Migrator;
    use std::time::Duration;
    use tiberius::{AuthMethod, Client, Config};
    use tokio::net::TcpStream;
    use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

    type Connected = Client<Compat<TcpStream>>;

    /// The app's own client on `sqlserver://user:password@host:port/database?…`.
    pub(super) async fn connect(url: &str) -> Connected {
        let (login, server) = url.split_once("://").unwrap().1.rsplit_once('@').unwrap();
        let (user, password) = login.split_once(':').unwrap();
        let (address, database) = server.split_once('/').unwrap();
        let (host, port) = address.split_once(':').unwrap();
        let mut config = Config::new();
        config.host(host);
        config.port(port.parse().unwrap());
        config.database(database.split('?').next().unwrap());
        config.authentication(AuthMethod::sql_server(user, password));
        config.trust_cert();
        let stream = TcpStream::connect(config.get_addr()).await.unwrap();
        stream.set_nodelay(true).unwrap();
        Client::connect(config, stream.compat_write()).await.unwrap()
    }

    fn migrator(p: &Project) -> Migrator {
        let (files, lock) = p.files();
        Migrator::__new("reylo", files, lock, None, "{}")
    }

    /// What a run must leave as it found it: the transactions open, the locks held, the session's options and how
    /// long it waits for a lock.
    async fn state(client: &mut Connected) -> [Option<i32>; 4] {
        let sql = "select @@trancount as opened, (select count(*) from sys.dm_tran_locks where resource_type = 'APPLICATION' and request_session_id = @@spid) as held, @@options as options, @@lock_timeout as waits";
        let row = client.simple_query(sql).await.unwrap().into_row().await.unwrap().unwrap();
        ["opened", "held", "options", "waits"].map(|name| row.get(name))
    }

    async fn exec(client: &mut Connected, sql: &str) {
        client.simple_query(sql).await.unwrap().into_results().await.unwrap();
    }

    #[tokio::test]
    async fn a_client() {
        let Some(p) = Project::new(Kind::Sqlserver).await else { return };
        let mut client = connect(&p.url).await;
        exec(&mut client, "set lock_timeout 5000").await;
        let untouched = state(&mut client).await;
        assert_eq!(untouched[..2], [Some(0), Some(0)]);
        let m = migrator(&p);
        assert_eq!(m.status(&mut client).await.unwrap().pending().collect::<Vec<_>>(), NAMES);
        assert_eq!(m.run(&mut client).await.unwrap(), NAMES);
        assert_eq!(m.run(&mut client).await.unwrap(), Vec::<String>::new());
        let status = m.status(&mut client).await.unwrap();
        assert!(status.is_current() && status.migrations().iter().all(|s| s.applied_at.is_some()), "{status}");
        assert_eq!(state(&mut client).await, untouched);

        // A client in a transaction of the app's keeps it, and one that begins them by itself has none begun.
        exec(&mut client, "begin transaction; insert into users (id, name) values (9, 'the app''s own')").await;
        let inside = m.run(&mut client).await.unwrap_err();
        assert!(inside.to_string().contains("the client is in a transaction"), "{inside}");
        assert_eq!(state(&mut client).await[0], Some(1));
        exec(&mut client, "rollback; set implicit_transactions on").await;
        let implicit = m.run(&mut client).await.unwrap_err();
        assert!(implicit.to_string().contains("implicit_transactions on"), "{implicit}");
        exec(&mut client, "set implicit_transactions off").await;
        assert_eq!(state(&mut client).await, untouched);

        // The command line reads the app's history and the fingerprint its deploy stored, and the app its.
        for deploy in [false, true] {
            let (code, out) = p.cli(deploy).await;
            assert_eq!(code, 0, "{out}");
        }
        let other = p.beside().await;
        let (code, out) = other.cli(true).await;
        assert_eq!(code, 0, "{out}");
        let mut client = connect(&other.url).await;
        let status = migrator(&other).status(&mut client).await.unwrap();
        assert!(status.is_current(), "{status}");
        assert_eq!(migrator(&other).run(&mut client).await.unwrap(), Vec::<String>::new());

        // Two instances starting at once run each migration once.
        let fresh = p.beside().await;
        let (mut a, mut b) = (connect(&fresh.url).await, connect(&fresh.url).await);
        let both = tokio::time::timeout(Duration::from_secs(120), async { tokio::join!(m.run(&mut a), m.run(&mut b)) });
        let (ran_a, ran_b) = both.await.expect("two deploys at once, waiting on each other");
        let mut ran = [ran_a.unwrap(), ran_b.unwrap()].concat();
        ran.sort();
        assert_eq!(ran, NAMES);

        // A change made by hand is refused, with the drift the command line sees.
        a.simple_query("alter table users add nick nvarchar(20) null").await.unwrap().into_results().await.unwrap();
        let drifted = m.run(&mut a).await.unwrap_err();
        let (code, out) = fresh.cli(true).await;
        assert_ne!(code, 0, "{out}");
        assert!(drifted.to_string().contains("nick") && out.contains("nick"), "{drifted}\n{out}");
        a.simple_query("alter table users drop column nick").await.unwrap().into_results().await.unwrap();

        // One that fails gives the server's error, rolls back and leaves the client ready for the next.
        fresh.write("20260104000000_twice.sql", "create table twice (id int primary key);\ninsert into twice (id) values (1), (1);\n");
        fresh.lock();
        let broke = migrator(&fresh).run(&mut a).await.unwrap_err();
        assert!(broke.to_string().contains("PRIMARY KEY"), "{broke}");
        assert_eq!(state(&mut a).await[..2], untouched[..2]);
        let made: Option<i32> = a.simple_query("select object_id('twice') as id").await.unwrap().into_row().await.unwrap().unwrap().get("id");
        assert_eq!(made, None);

        // One whose future is dropped partway holds its lock until its client closes, and is then as if it had never started.
        let slow = p.beside().await;
        let mut client = connect(&slow.url).await;
        assert_eq!(migrator(&slow).run(&mut client).await.unwrap(), NAMES);
        slow.write("20260104000000_slow.sql", "create table slow (id int primary key);\nwaitfor delay '00:00:01';\n");
        slow.lock();
        for ms in [5, 50, 500] {
            assert!(tokio::time::timeout(Duration::from_millis(ms), migrator(&slow).run(&mut client)).await.is_err());
            drop(std::mem::replace(&mut client, connect(&slow.url).await));
        }
        assert_eq!(migrator(&slow).run(&mut client).await.unwrap(), ["20260104000000_slow.sql"]);
    }

    #[allow(dead_code)]
    fn send(m: &'static Migrator, client: &'static mut Connected) {
        fn spawnable<T: Send + 'static>(_: T) {}
        spawnable(m.run(client));
    }
}
