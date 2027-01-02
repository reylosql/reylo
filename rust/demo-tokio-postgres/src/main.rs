//! Queries on tokio-postgres, against a live Postgres loaded with schema.sql: each type and row count
//! the slice covers, on a client, a transaction and a pool's client, then what reaches the server in
//! which order when queries are polled together. With the `both` feature the crate has sqlx too, so each query
//! names its driver, as every one here does but the docs'.
//!
//! `DATABASE_URL=… cargo run -p demo-tokio-postgres --features live`

#[cfg(not(feature = "both"))]
mod docs;
mod filters;
mod values;

use futures_util::{FutureExt, TryStreamExt, future::maybe_done, poll};
use reylo::tokio_postgres::{query, sql};
use std::pin::pin;
use std::time::Duration;
use tokio_postgres::{Client, NoTls};

#[sql("select small, big, ratio, single, live, name, code, fixed, note, raw, token, mood, moods, kind, status, tags, counts, contact, contacts, doc, plain, json_build_object('id', id, 'mood', mood) as built from things where id = :id")]
mod get_thing {}

#[sql("select id from things where mood = :mood and kind is not distinct from :kind and mood = any(:moods) and status = :status and name = any(:names) and doc @> :doc and token = :token and code = :code and fixed = :fixed")]
mod find_things {}

/// An array of a domain is a type of its own, which no array of its base type equals.
#[sql("select id from things where contacts = :contacts and contact = :contact")]
mod by_contacts {}

#[sql("select id, mood from things order by id")]
mod list_things {}

#[sql("select count(*) as n from things")]
mod count_things {}

#[sql("update things set note = :note, contact = :contact where id = :id")]
mod set_note {}

#[sql("select body from note where id = :id")]
mod read_note {}

/// The crate's own types for a field and a parameter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Feeling {
    Ok,
    Sad,
}
#[sql("select id, mood from things where mood = :mood")]
mod own_types {
    pub struct Row {
        pub mood: crate::Feeling,
    }
    pub struct Params {
        pub mood: crate::Feeling,
    }
}

pub type Failure = Box<dyn std::error::Error>;

fn url() -> String {
    std::env::var("DATABASE_URL").expect("DATABASE_URL names the demo's database")
}

async fn connect(url: &str) -> Result<Client, tokio_postgres::Error> {
    let (client, connection) = tokio_postgres::connect(url, NoTls).await?;
    tokio::spawn(connection);
    Ok(client)
}

/// As the role row-level security holds to its tenant.
async fn connect_app() -> Result<Client, Failure> {
    let mut config: tokio_postgres::Config = url().parse()?;
    config.user("demo_app");
    let (client, connection) = config.connect(NoTls).await?;
    tokio::spawn(connection);
    Ok(client)
}

/// Generic over what it is given, as a crate's own function is.
async fn thing<C: tokio_postgres::GenericClient + Sync>(db: &C, id: i32) -> Result<Option<get_thing::Row>, reylo::tokio_postgres::Error> {
    get_thing::Query { id }.run(db).await
}

async fn types(client: &mut Client) -> Result<(), Failure> {
    let row = thing(client, 1).await?.expect("the row");
    assert_eq!((row.small, row.big, row.ratio, row.single, row.live), (2, 9007199254740993, 1.5, 0.25, true));
    assert_eq!((&*row.name, &*row.code, &*row.fixed, row.note.as_deref(), &*row.raw), ("ada", "a1", "ab  ", None, &[0u8, 255][..]));
    assert_eq!((row.token.as_u128(), row.mood, row.kind), (1, get_thing::Mood::Ok, Some(get_thing::ResourceKind::BOOK)));
    assert_eq!((row.moods, row.status), (vec![Some(get_thing::Mood::Ok), Some(get_thing::Mood::Sad)], get_thing::Status::Draft));
    assert_eq!((row.tags, row.counts), (vec![Some("x".to_string()), None], vec![Some(1), Some(2)]));
    assert_eq!((&*row.contact, row.contacts), ("a@x", vec![Some("a@x".to_string()), Some("b@y".to_string())]));
    assert_eq!((row.doc, row.plain), (serde_json::json!({"n": 1}), serde_json::json!([1])));
    assert_eq!(row.built.id, 1);
    assert_eq!(by_contacts::Query { contacts: vec!["a@x".into(), "b@y".into()], contact: "a@x" }.run(client).await?.len(), 1);

    let found = find_things::Query {
        mood: find_things::Mood::Ok,
        kind: find_things::ResourceKind::BOOK,
        moods: vec![find_things::Mood::Ok, find_things::Mood::Sad],
        status: find_things::Status::Draft,
        names: vec!["ada".into(), "zed".into()],
        doc: serde_json::json!({"n": 1}),
        token: uuid::Uuid::from_u128(1),
        code: "a1",
        fixed: "ab",
    };
    assert_eq!(found.run(client).await?.iter().map(|r| r.id).collect::<Vec<_>>(), [1]);
    assert_eq!(own_types::Query { mood: Feeling::Sad }.run(client).await?.iter().map(|r| (r.id, r.mood)).collect::<Vec<_>>(), [(2, Feeling::Sad)]);

    // Each row count: none or one, one, many, many as a stream, and what a write changed.
    assert!(thing(client, 9).await?.is_none());
    assert_eq!(count_things::Query.run(client).await?.n, 2);
    assert_eq!(list_things::Query.run(client).await?.len(), 2);
    assert_eq!(list_things::Query.stream(client).try_collect::<Vec<_>>().await?.len(), 2);
    let id = 2;
    assert_eq!(query!("select name from things where id = :id").run(client).await?.map(|r| r.name).as_deref(), Some("bob"));
    assert_eq!(query!("select id from things where tags = $1", vec!["x".to_string()]).run(client).await?.len(), 0);

    // On a transaction, rolled back.
    let tx = client.transaction().await?;
    assert_eq!(set_note::Query { note: Some("new"), contact: "c@x", id: 1 }.run(&tx).await?, 1);
    assert_eq!(thing(&tx, 1).await?.and_then(|r| r.note).as_deref(), Some("new"));
    tx.rollback().await?;
    assert_eq!(thing(client, 1).await?.and_then(|r| r.note), None);
    // The domain's check is the database's, and its error the driver's.
    let refused = set_note::Query { note: None, contact: "nobody", id: 1 }.run(client).await.unwrap_err();
    assert!(matches!(&refused, reylo::tokio_postgres::Error::Postgres(e) if e.code() == Some(&tokio_postgres::error::SqlState::CHECK_VIOLATION)), "{refused}");
    println!("types and row counts: ok");
    Ok(())
}

async fn pool() -> Result<(), Failure> {
    let mut config = deadpool_postgres::Config::new();
    config.url = Some(url());
    let pool = config.create_pool(Some(deadpool_postgres::Runtime::Tokio1), NoTls)?;
    let mut client = pool.get().await?;
    assert_eq!(count_things::Query.run(&**client).await?.n, 2);
    let tx = client.transaction().await?;
    assert_eq!(count_things::Query.run(&*tx).await?.n, 2);
    tx.commit().await?;
    // The pool's own statement cache, for a query whose statement is worth keeping.
    let statement = client.prepare_cached(count_things::SQL).await?;
    assert_eq!(count_things::Query.run(&reylo::tokio_postgres::Prepared::new(&**client, &statement)).await?.n, 2);
    println!("deadpool-postgres: ok");
    Ok(())
}

/// What reaches the server in which order when a query is polled between a `begin` and a `commit`.
async fn order() -> Result<(), Failure> {
    let set = |tenant: i32| format!("begin; set local app.tenant = '{tenant}'");

    // Reylo's, with nothing prepared, on a connection's first use: sent between them.
    let client = connect_app().await?;
    let begin = set(7);
    let query = read_note::Query { id: 1 };
    let (begun, note, done) = tokio::join!(client.batch_execute(&begin), query.run(&client), client.batch_execute("commit"));
    begun?;
    done?;
    assert_eq!(note?.expect("tenant 7 sees its note").body, "seven's");
    println!("join!, Reylo's .run(): tenant 7 reads its own note");

    // The tenant as a parameter, and `begin` alone, which no text of the caller's can keep from
    // parsing: a setup that fails, fails inside the transaction, and the read after it is refused.
    let read = |tenant: &'static str| {
        let client = &client;
        async move {
            let set = query!("select set_config('app.tenant', $1, true) as set", tenant);
            let note = read_note::Query { id: 1 };
            let (begun, set, note, done) = tokio::join!(client.batch_execute("begin"), set.run(client), note.run(client), client.batch_execute("commit"));
            begun?;
            set?;
            done?;
            Ok::<_, reylo::tokio_postgres::Error>(note?.map(|n| n.body))
        }
    };
    assert_eq!(read("7").await?.as_deref(), Some("seven's"));
    assert_eq!(read("8").await?, None);
    assert!(read("'; drop table note").await.is_err());
    println!("join!, begin, set_config, the read, commit: each tenant reads its own, and a bad tenant is an error");

    // The plain driver, given the statement's text: it prepares first, and the values go after the
    // commit, where no tenant is set.
    let (begun, note, done) = tokio::join!(client.batch_execute(&begin), client.query_opt(read_note::SQL, &[&1i32]), client.batch_execute("commit"));
    begun?;
    done?;
    assert!(note?.is_none(), "it ran inside the transaction");
    println!("join!, client.query_opt(text): ran after the commit, with no tenant, and found nothing");

    // Two tenants' reads queued on one connection: the late one runs in the other's transaction.
    let other = set(8);
    let (_, note, _, _, _) = tokio::join!(
        client.batch_execute(&begin),
        async {
            // Tenant 7 asks for note 2, which is tenant 8's.
            client.query_opt(read_note::SQL, &[&2i32]).await
        },
        client.batch_execute("commit"),
        client.batch_execute(&other),
        async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            client.batch_execute("commit").await
        },
    );
    assert_eq!(note?.expect("the late read").get::<_, &str>(0), "eight's");
    println!("join!, client.query_opt(text), two tenants queued: tenant 7's read returned tenant 8's note");
    let stolen = read_note::Query { id: 2 };
    let (_, note, _, _, _) = tokio::join!(
        client.batch_execute(&begin),
        stolen.run(&client),
        client.batch_execute("commit"),
        client.batch_execute(&other),
        async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            client.batch_execute("commit").await
        },
    );
    assert!(note?.is_none());
    println!("join!, Reylo's .run(), two tenants queued: tenant 7's read found nothing");

    // Sent whole on the first poll: polled once, then left alone while a commit is sent after it.
    let query = read_note::Query { id: 1 };
    let mut begun = pin!(maybe_done(client.batch_execute(&begin)));
    let _ = poll!(begun.as_mut());
    let mut read = pin!(maybe_done(query.run(&client)));
    let _ = poll!(read.as_mut());
    client.batch_execute("commit").await?;
    begun.as_mut().await;
    begun.take_output().expect("begun")?;
    read.as_mut().await;
    assert_eq!(read.take_output().expect("read")?.expect("sent before the commit").body, "seven's");
    println!("polled once, then a commit awaited: still inside the transaction");
    Ok(())
}

/// What goes wrong when it is used carelessly, each shown rather than told.
async fn careless() -> Result<(), Failure> {
    connect(&url()).await?.batch_execute("truncate audit").await?;
    // A setup whose text does not parse never begins a transaction, and the write after it is kept.
    let client = connect_app().await?;
    let line = "written with no transaction".to_string();
    let write = query!("insert into audit values (0, $1)", &line);
    let (begun, wrote, rolled) = tokio::join!(client.batch_execute("begin; set local app.tenant = "), write.run(&client), client.batch_execute("rollback"));
    assert!(begun.is_err());
    assert_eq!(wrote?, 1);
    rolled?;
    assert_eq!(client.query_one("select count(*) from audit", &[]).await?.get::<_, i64>(0), 1);
    println!("careless: a begin that fails to parse leaves the write outside any transaction, kept though a rollback followed");

    // A setup that fails as it runs does begin one, and the query is refused.
    let query = read_note::Query { id: 1 };
    let (begun, note, _) = tokio::join!(client.batch_execute("begin; select 1 / 0"), query.run(&client), client.batch_execute("commit"));
    assert!(begun.is_err());
    let refused = note.unwrap_err();
    assert!(matches!(&refused, reylo::tokio_postgres::Error::Postgres(e) if e.code() == Some(&tokio_postgres::error::SqlState::IN_FAILED_SQL_TRANSACTION)), "{refused}");
    println!("careless: a begin whose setup fails as it runs has the query refused");

    // A commit of a transaction a statement failed in rolls it back, and reports no error.
    let (_, failed, committed) = tokio::join!(client.batch_execute("begin"), client.batch_execute("select 1 / 0"), client.batch_execute("commit"));
    assert!(failed.is_err() && committed.is_ok());
    println!("careless: the commit of a failed transaction rolls back and returns Ok");

    // Another task on the same client lands inside the transaction.
    let begin = "begin; set local app.tenant = '7'";
    let (_, other, _) = tokio::join!(client.batch_execute(begin), async { read_note::Query { id: 1 }.run(&client).await }, client.batch_execute("commit"));
    assert!(other?.is_some());
    println!("careless: a query another task runs on the shared client reads as the transaction's tenant");

    // A dropped write has still been sent.
    let line = "dropped".to_string();
    let _ = query!("insert into audit values (0, $1)", &line).run(&client).now_or_never();
    assert_eq!(client.query_one("select count(*) from audit where line = 'dropped'", &[]).await?.get::<_, i64>(0), 1);
    println!("careless: a write dropped after its first poll is still done");
    Ok(())
}

/// Many rows with an enum column, on a connection that has not looked the enum up: the driver would wait
/// for the lookup's answer behind rows it does not read (rust-postgres/rust-postgres#1420), so the statement
/// is prepared first.
async fn enum_rows() -> Result<(), Failure> {
    for rows in [10i32, 10_000] {
        let client = connect(&url()).await?;
        let query = query!("select mood, repeat('x', 100) as pad from things, generate_series(1, $1::int) where things.id = 1", rows);
        assert_eq!(tokio::time::timeout(Duration::from_secs(20), query.run(&client)).await??.len(), rows as usize);
    }
    println!("an enum column in 10,000 rows, first use on a connection: every row");
    Ok(())
}

#[sql("select c as entry, array_agg(c) over () as entries from contacts c")]
mod contact_rows {}

#[sql("select to_jsonb(input.contact) as doc, to_jsonb(input.contacts) as docs, input.contact from :input::row(contact contacts not null, contacts contacts[] not null) as input")]
mod echo_contacts {}

/// A database that has a table's columns, and so its row values' fields, in another order than the one
/// these statements were typed with.
async fn row_values() -> Result<(), Failure> {
    let ada = || echo_contacts::Contacts { id: Some(1), given: Some("Ada".into()), family: Some("Lovelace".into()) };
    let doc = serde_json::json!({ "id": 1, "given": "Ada", "family": "Lovelace" });
    for setup in ["select 1", "drop table contacts; create table contacts (added text, family text not null, id int primary key, given text not null); alter table contacts drop column added; insert into contacts values ('Lovelace', 1, 'Ada')"] {
        // The driver keeps a type it has looked up for as long as the connection is open.
        let mut client = connect(&url()).await?;
        let tx = client.transaction().await?;
        tx.batch_execute(setup).await?;
        let row = contact_rows::Query.run(&tx).await?.remove(0);
        assert_eq!((row.entry.id, &*row.entry.given, &*row.entry.family), (1, "Ada", "Lovelace"));
        assert_eq!(row.entries.len(), 1);
        let row = echo_contacts::Query { input: echo_contacts::Input { contact: ada(), contacts: vec![Some(ada())] } }.run(&tx).await?.expect("the one row");
        assert_eq!((serde_json::to_value(&row.doc)?, serde_json::to_value(&row.docs)?), (doc.clone(), serde_json::json!([doc])));
        assert_eq!(row.contact, ada());
    }
    let mut client = connect(&url()).await?;
    let tx = client.transaction().await?;
    tx.batch_execute("alter table contacts rename column given to nickname").await?;
    let gone = contact_rows::Query.run(&tx).await.unwrap_err().to_string();
    assert!(gone.contains("the fields of contacts were (id, given, family) when the query was typed, and are (id, nickname, family) on this database"), "{gone}");
    drop(tx);
    // On a connection of its own, since the driver keeps a type it has looked up.
    let mut client = connect(&url()).await?;
    let tx = client.transaction().await?;
    // An int4's four bytes are another number as a float4's.
    tx.batch_execute("alter table contacts alter column id type float4").await?;
    let retyped = contact_rows::Query.run(&tx).await.unwrap_err().to_string();
    assert!(retyped.contains("the field id of contacts has another type than when the query was typed"), "{retyped}");
    println!("row values: read by their fields' names, and refused where one is gone or of another type");
    Ok(())
}

/// Each kind of query spawned, whose future is the runtime's to move between threads.
async fn spawned() -> Result<(), Failure> {
    let client = std::sync::Arc::new(connect(&url()).await?);
    let (one, many, streamed) = (client.clone(), client.clone(), client);
    let ada = echo_contacts::Contacts { id: Some(1), given: Some("Ada".into()), family: Some("Lovelace".into()) };
    let echoed = tokio::spawn(async move { echo_contacts::Query { input: echo_contacts::Input { contact: ada, contacts: vec![] } }.run(&*one).await });
    let listed = tokio::spawn(async move { list_things::Query.run(&*many).await });
    let read = tokio::spawn(async move { list_things::Query.stream(&*streamed).try_collect::<Vec<_>>().await });
    assert_eq!(echoed.await??.expect("the one row").contact.id, Some(1));
    assert_eq!((listed.await??.len(), read.await??.len()), (2, 2));
    println!("spawned: a query of each kind");
    Ok(())
}

/// The crate's other queries, on sqlx, by its name.
#[cfg(feature = "both")]
async fn both() -> Result<(), Failure> {
    use reylo::Enum;
    #[reylo::sqlx::sql("select mood, at::text as at, json_build_object('id', id) as built from things where id = :id")]
    mod on_sqlx {}
    let pool = sqlx::PgPool::connect(&url()).await?;
    let row = on_sqlx::Query { id: 1 }.run(&pool).await?.expect("the row");
    let _: sqlx::types::Json<on_sqlx::Built> = row.built;
    assert_eq!(reylo::sqlx::query!("select count(*) as n from things").run(&pool).await?.n, 2);
    // A value of one driver's enum is the other's, through the type both name.
    assert_eq!(list_things::Query.run(&connect(&url()).await?).await?[0].mood.cast::<on_sqlx::Mood>(), row.mood);
    println!("both drivers on: each query ran on its own");
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Failure> {
    let mut client = connect(&url()).await?;
    types(&mut client).await?;
    values::run(&client).await?;
    filters::run(&mut client).await?;
    #[cfg(not(feature = "both"))]
    docs::run(&client, &url()).await?;
    pool().await?;
    order().await?;
    careless().await?;
    #[cfg(feature = "both")]
    both().await?;
    row_values().await?;
    spawned().await?;
    enum_rows().await
}
