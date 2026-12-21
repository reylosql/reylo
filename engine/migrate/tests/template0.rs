//! A hosted Postgres whose superuser owns objects in every database it makes, its shadows included:
//! here an extension in `pg_catalog`, a schema of its functions that every role may use, and one
//! that only the roles it grants may, which the server's template0 holds for the length of the test.
//! Every shadow holds them, so no command says a shadow leaves anything out, and a migration that
//! calls them replays. Once the target lets its role use the second schema, which no new database
//! does, and holds an extension only a superuser may create, the note says so, and that only a
//! superuser of the server can change that, whether or not the shadows have a role of their own. A
//! target of its own, which cargo runs alone, since template0 is every database's: a scenario
//! running beside it would take those objects into each database and shadow it made meanwhile.

use reylo_migrate::db::{with_database, Db};
use reylo_migrate::Options;

const PLATFORM: &str = "create extension fuzzystrmatch with schema pg_catalog;
    create schema host_schema;
    create function host_schema.generation() returns int language sql as 'select 1';
    grant usage on schema host_schema to public;
    create schema host_private;
    create function host_private.secret() returns int language sql as 'select 2'";
const UNDO: &str = "drop extension if exists fuzzystrmatch; drop schema if exists host_schema cascade; drop schema if exists host_private cascade";

#[test]
fn what_every_new_database_holds_is_left_out_of_no_shadow() {
    let Ok(base) = std::env::var("REYLO_TEST_PG") else {
        eprintln!("skipped: no test server for postgres");
        return;
    };
    // A stack of its own size, as each scenario's: a command's future in a debug build outgrows a
    // test thread's 2 MiB.
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(move || tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(check(base)))
        .unwrap()
        .join()
        .unwrap();
}

async fn check(base: String) {
    let name = format!("mtemplate0_{}", std::process::id());
    let dir = std::env::temp_dir().join(format!("reylo-migrate-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("migrations")).unwrap();
    let template0 = Template0::holding(&base, PLATFORM);
    // Made as the server makes every database, from template0, which holds the platform's objects.
    let mut admin = Db::connect(&base, &dir).await.unwrap();
    admin.exec("do $$ begin create role madv_hostapp login createdb createrole; exception when duplicate_object or unique_violation then null; end $$").await.unwrap();
    admin.exec(&format!("drop database if exists {name} with (force)")).await.unwrap();
    admin.exec(&format!("create database {name} template template0 owner madv_hostapp")).await.unwrap();
    admin.close().await;
    // An extension a migration creates, which the platform made for the role that asked, so that the
    // superuser owns it here, as one that creates extensions for its roles makes them.
    let mut target = Db::connect(&with_database(&base, &name), &dir).await.unwrap();
    target.exec("create extension hstore").await.unwrap();
    target.close().await;
    std::fs::write(
        dir.join("migrations").join("20261220100000_tags.sql"),
        "create extension if not exists hstore;\n\ncreate table tags (id int primary key, tags hstore, made int default host_schema.generation(), near int default levenshtein('a', 'b'));\n",
    )
    .unwrap();
    let url = regex::Regex::new(r"^([a-z]+://)(?:[^@/]*@)?").unwrap().replace(&with_database(&base, &name), "${1}madv_hostapp@").into_owned();
    let opts = Options {
        url: url.clone(),
        shadow_url: None,
        dir: dir.join("migrations"),
        schema: dir.join("schema.sql"),
        declared: None,
        lock: dir.join(reylo_migrate::lock::LOCK),
        cache: dir.join(".cache"),
        root: dir.clone(),
        embedded: None,
        exclude: Default::default(),
        strict_checks: true,
        allow: Vec::new(),
        drift_check: true,
    };
    // No replay is cached: a cached shadow made while template0 holds the platform's objects would
    // outlive this test.
    reylo_migrate::cache::set_enabled(Some(false));
    let mut said: Vec<String> = Vec::new();
    let mut log = |l: &str| said.push(l.to_string());
    let dev = Box::pin(reylo_migrate::dev(&opts, false, &mut log)).await;
    let dry_run = Box::pin(reylo_migrate::dry_run(&opts, &mut log)).await;
    let status = Box::pin(reylo_migrate::status(&opts, &mut log)).await;
    // The schema only the roles it grants may use, granted here to the target's role: a new database's
    // grants are its template's, which no role the shadows take on may change. And an extension its
    // server lets only a superuser create, which the superuser made here.
    let mut target = Db::connect(&with_database(&base, &name), &dir).await.unwrap();
    target.exec("grant usage on schema host_private to madv_hostapp").await.unwrap();
    target.exec("create extension pageinspect with schema pg_catalog").await.unwrap();
    target.close().await;
    let mut noted: Vec<String> = Vec::new();
    let granted = Box::pin(reylo_migrate::dry_run(&opts, &mut |l: &str| noted.push(l.to_string()))).await;
    // The same with a role of the shadows' own, which makes what a role may and not that.
    let mut admin = Db::connect(&base, &dir).await.unwrap();
    let existed = !admin.rows("select 1 from pg_roles where rolname = 'reylo_platform'").await.unwrap().is_empty();
    admin.exec("do $$ begin create role reylo_platform nologin; exception when duplicate_object or unique_violation then null; end $$").await.unwrap();
    admin.exec("grant reylo_platform to madv_hostapp").await.unwrap();
    let mut roled: Vec<String> = Vec::new();
    let with_role = Box::pin(reylo_migrate::dry_run(&opts, &mut |l: &str| roled.push(l.to_string()))).await;
    let _ = admin.exec("revoke reylo_platform from madv_hostapp").await;
    if !existed {
        let _ = admin.exec("drop role reylo_platform").await;
    }
    let runs = [dev, dry_run, status, granted, with_role];
    drop(template0);
    let _ = admin.exec(&format!("drop database if exists {name} with (force)")).await;
    admin.close().await;
    let said = said.join("\n");
    let (noted, roled) = (noted.join("\n"), roled.join("\n"));
    let codes: Vec<i32> = runs.into_iter().map(|r| r.unwrap_or_else(|e| panic!("{e}\n{said}\n{noted}\n{roled}"))).collect();
    assert_eq!(codes, [0, 0, 0, 0, 0], "{said}\n{noted}\n{roled}");
    assert!(!said.contains("Shadow databases"), "{said}");
    let held = regex::Regex::new(
        r"Shadow databases leave out the extension pageinspect and USAGE on the schema host_private, owned here by \S+ \(a role madv_hostapp can't act as\)\. This matters only to a migration that uses one of them, which fails in a shadow database, and only a superuser of the shadow server can change that\.",
    )
    .unwrap();
    for out in [&noted, &roled] {
        assert_eq!(held.find_iter(out).count(), 1, "{out}");
        assert!(!out.contains("reylo run") && !out.contains("reylo_platform"), "{out}");
    }
}

/// template0 holding what `sql` makes for as long as this lives; given back as it was with [`UNDO`]
/// before (a run that died mid-way may have left it otherwise) and when this goes, a test that fails
/// included. Each runs as `admin`, a superuser, on a thread of its own, so that it runs from `Drop`
/// too.
struct Template0 {
    admin: String,
}

impl Template0 {
    fn holding(admin: &str, sql: &'static str) -> Template0 {
        let template0 = Template0 { admin: admin.to_string() };
        template0.run(UNDO).unwrap();
        template0.run(sql).unwrap();
        template0
    }

    fn run(&self, sql: &'static str) -> Result<(), String> {
        let admin = self.admin.clone();
        std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async move {
                let dir = std::env::temp_dir();
                let allow = async |on: bool| -> Result<(), String> {
                    let mut db = Db::connect(&admin, &dir).await.map_err(|e| e.message)?;
                    let done = db.exec(&format!("alter database template0 allow_connections {on}")).await.map_err(|e| e.message);
                    db.close().await;
                    done
                };
                allow(true).await?;
                let done = async {
                    let mut t0 = Db::connect(&with_database(&admin, "template0"), &dir).await.map_err(|e| e.message)?;
                    let done = t0.script(sql).await.map_err(|e| e.message);
                    t0.close().await;
                    done
                }
                .await;
                allow(false).await.and(done)
            })
        })
        .join()
        .unwrap_or_else(|_| Err("panicked".to_string()))
    }
}

impl Drop for Template0 {
    fn drop(&mut self) {
        if let Err(e) = self.run(UNDO) {
            eprintln!("couldn't give template0 back: {e}");
        }
    }
}
