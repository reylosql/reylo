//! The demo's statements on SQLite, typed by Reylo's engine at compile time from `demo.db`, which
//! `schema.sql` makes. Each `let` names the type the macro gave, so building this crate is the
//! check; running it shows the rows.

mod filters;

use jiff::civil::{date, time, Date, DateTime, Time};
use jiff::Timestamp;
use sqlx::types::Uuid;

#[reylo::sql("select u.name, p.title from users u left join posts p on p.author_id = u.id order by u.name, p.id")]
mod names_and_titles {}

#[reylo::sql("select count(*) as n from users")]
mod count_users {}

#[reylo::sql("select coalesce(nickname, name) as display from users order by id")]
mod display_names {}

#[reylo::sql("select title from posts where author_id = :author order by id")]
mod titles_by_author {}

#[reylo::sql("select id, name, nickname from users where id = :id")]
mod get_user {}

#[reylo::sql(
    "select json_object('id', u.id, 'name', u.name, 'titles', (select json_group_array(p.title) from posts p where p.author_id = u.id)) as profile from users u where u.id = :id"
)]
mod get_profile {}

#[reylo::sql("select score, active, visits, avatar, nickname is null as anonymous from users order by id")]
mod user_details {}

#[reylo::sql("insert into posts (author_id, title) values (:author, :title) returning id, title")]
mod add_post {}

#[reylo::sql("update users set nickname = :nickname where id = :id")]
mod set_nickname {}

/// A parameter written twice, bound at each `?`.
#[reylo::sql("select p.title from posts p join users u on u.id = p.author_id where p.author_id = :author and u.id = :author order by p.id")]
mod author_posts {}

/// Bulk insert via `::rows(…)` with `?` defaults, blob (via `unhex`), bool and real infinities.
#[reylo::sql("insert into users :users::rows(id integer not null, name text not null, nickname text, score? real not null, active? boolean not null, avatar blob) returning id, name, nickname, score, active, avatar")]
mod insert_users {}

/// Single-row `::row(…)` in FROM position.
#[reylo::sql("select u.id, u.name from :user::row(id integer not null, name text not null) as u")]
mod read_user_row {}

/// The same, from a type of the crate's own.
#[reylo::sql("select u.id, u.name from :user::row(id integer not null, name text not null) as u")]
mod own_user {
    pub struct Params {
        pub user: reylo::serde_json::Value,
    }
}

/// Columns declared a date or a time, whose text and the parameter's `datetime()` writes in one form.
#[reylo::sql("select day, starts, created_at, at from events where datetime(created_at, 'subsec') < datetime(:before, 'subsec') order by id")]
mod events_before {}

#[reylo::sql("select max(ends) as ends from events where id = :id")]
mod last_end {}

#[reylo::sql("select cast(ends as integer) as ends from events where id = :id")]
mod unix_end {}

/// A column a CHECK keeps to the bytes sqlx stores for a `Uuid` takes one, and one kept to text a `&str`.
#[reylo::sql("insert into sessions (id, legacy_id, seen_at) values (:id, cast(:legacy as text), :seen)")]
mod add_session {}

#[reylo::sql("select id, legacy_id, seen_at from sessions where id = :id and seen_at <= :now")]
mod get_session {}

/// UUIDs in columns declared `BLOB` and `TEXT`, which the fields say they are.
#[derive(Debug, PartialEq)]
pub struct Link {
    pub id: Uuid,
    pub legacy_id: Uuid,
    pub parent_id: Option<Uuid>,
}

#[reylo::sql("insert into links (id, legacy_id, parent_id) values (:id, :legacy_id, :parent_id) returning id, legacy_id, parent_id")]
mod add_link {
    pub use crate::Link as Row;
    pub struct Params {
        pub id: crate::Uuid,
        pub legacy_id: crate::Uuid,
    }
}

#[reylo::sql("select id, legacy_id, parent_id from links")]
mod get_link {
    pub use crate::Link as Row;
}

#[reylo::sql("select id, legacy_id from links")]
mod links {
    #[derive(Debug)]
    pub struct Row {
        pub legacy_id: crate::Uuid,
    }
}

#[reylo::sql("select * from contacts")]
mod all_contacts {}

#[reylo::sql(r#"select cast(json(:prefs::json('{"type":"object","properties":{"size":{"type":"integer","minimum":9},"theme":{"type":"string","default":"light"}},"required":["size"],"additionalProperties":false}')) as text) as prefs"#)]
mod echo_size {}

#[tokio::main]
async fn main() -> Result<(), sqlx::Error> {
    // The file the macro read at compile time, wherever the demo is run from.
    let pool = sqlx::SqlitePool::connect(concat!("sqlite:", env!("CARGO_MANIFEST_DIR"), "/demo.db")).await?;
    filters::run(&pool).await?;
    let user = reylo::query!("select name from users where id = ?", 1).run(&pool).await?.expect("ada");
    assert_eq!(user.name, "ada");
    let rows = reylo::query!("select name from users where id <= ?2 and id > ?1", 1, 2).run(&pool).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, "bob");
    let r#type = 2;
    assert_eq!(reylo::query!("select name from users where id = @type").run(&pool).await?.expect("bob").name, "bob");

    let rows = names_and_titles::Query.run(&pool).await?;
    let title: &Option<String> = &rows[rows.len() - 1].title;
    println!("1. left join    {rows:?} (bob's title: {title:?})");

    let n: i64 = count_users::Query.run(&pool).await?.n;
    println!("2. count(*)     {n}");

    let rows = display_names::Query.run(&pool).await?;
    let display: &String = &rows[1].display;
    println!("3. coalesce     {rows:?} ({display})");

    let rows = titles_by_author::Query { author: 1 }.run(&pool).await?;
    println!("4. :author      {rows:?}");

    let user: Option<get_user::Row> = get_user::Query { id: 2 }.run(&pool).await?;
    println!("5. by key       {user:?}");

    let profile = get_profile::Query { id: 1 }.run(&pool).await?.expect("ada").profile.0;
    let (id, name): (i64, &String) = (profile.id, &profile.name);
    println!("6. json         {profile:?} ({id}, {name})");

    let rows = user_details::Query.run(&pool).await?;
    let (score, active, visits, avatar, anonymous): (f64, bool, i64, &Option<Vec<u8>>, bool) = (rows[0].score, rows[0].active, rows[0].visits, &rows[0].avatar, rows[0].anonymous);
    println!("7. types        {score} {active} {visits} {avatar:?} {anonymous}");

    // Writes, in a transaction that is rolled back: one returns its row, the other a count.
    let mut tx = pool.begin().await?;
    let post = add_post::Query { author: 2, title: "first" }.run(&mut *tx).await?;
    let renamed: u64 = set_nickname::Query { nickname: Some("b"), id: 2 }.run(&mut *tx).await?;
    tx.rollback().await?;
    println!("8. writes       {post:?}, {renamed} renamed");

    let titles: Vec<String> = author_posts::Query { author: 1 }.run(&pool).await?.into_iter().map(|r| r.title).collect();
    assert_eq!(titles, ["hello", "again"]);
    println!("9. twice        {titles:?}");

    let mut tx = pool.begin().await?;
    let inserted = insert_users::Query {
        users: vec![
            insert_users::User { id: 10, name: "grace".into(), nickname: None, score: None, active: None, avatar: Some(vec![0x00, 0xff]) },
            insert_users::User { id: 11, name: "linus".into(), nickname: Some("torvalds".into()), score: Some(f64::INFINITY), active: Some(false), avatar: None },
        ],
    }
    .run(&mut *tx)
    .await?;
    tx.rollback().await?;
    assert_eq!((inserted[0].id, inserted[0].score, inserted[0].active, inserted[0].avatar.as_deref()), (10, 0.0, true, Some(&[0x00, 0xff][..])));
    assert_eq!((inserted[1].id, inserted[1].nickname.as_deref(), inserted[1].score, inserted[1].active, inserted[1].avatar.as_deref()), (11, Some("torvalds"), f64::INFINITY, false, None));

    let single = read_user_row::Query { user: read_user_row::User { id: 7, name: "ada".into() } }.run(&pool).await?.expect("row");
    assert_eq!((single.id, single.name.as_str()), (7, "ada"));
    // A list where `::row` takes one object would write a row of NULLs.
    let own = |user| own_user::Query { user };
    let bob = reylo::serde_json::json!({ "id": 8, "name": "bob" });
    assert_eq!(own(bob.clone()).run(&pool).await?.expect("row").name, "bob");
    let refused = own(reylo::serde_json::json!([bob])).run(&pool).await.unwrap_err().to_string();
    assert!(refused.contains("the parameter user: invalid type: sequence, expected an object"), "{refused}");
    // A JSON parameter is held to the schema in its cast before it is sent.
    let sized = |size| echo_size::Query { prefs: reylo::sqlx::types::Json(echo_size::Prefs { size, theme: None }) };
    assert_eq!(reylo::serde_json::json!(sized(9).run(&pool).await?.prefs), r#"{"size":9,"theme":"light"}"#);
    let refused = sized(8).run(&pool).await.unwrap_err().to_string();
    assert!(refused.ends_with("the parameter prefs at /size must be at least 9"), "{refused}");
    println!("10. ::rows      {} inserted, {single:?}", inserted.len());

    let before = "2027-01-01T00:00:00Z".parse::<Timestamp>().unwrap().to_string();
    let events = events_before::Query { before: &before }.run(&pool).await?;
    let read: Vec<(Date, Time, DateTime, Timestamp)> = events.iter().map(|e| (e.day, e.starts, e.created_at, e.at)).collect();
    assert_eq!(read, [
        (date(2026, 12, 20), time(17, 37, 47, 500_000_000), date(2026, 12, 20).at(17, 37, 47, 0), "2026-12-20T17:37:47Z".parse().unwrap()),
        (date(2026, 12, 21), time(9, 0, 0, 0), date(2026, 12, 21).at(9, 0, 0, 0), "2026-12-21T09:00:00Z".parse().unwrap()),
    ]);
    let none: Option<DateTime> = last_end::Query { id: 1 }.run(&pool).await?.ends;
    assert_eq!(none, None);
    let error = last_end::Query { id: 2 }.run(&pool).await.unwrap_err().to_string();
    assert!(error.contains("cast(x as integer)"), "{error}");
    assert_eq!(unix_end::Query { id: 2 }.run(&pool).await?.expect("the event").ends, Some(1_797_843_600));
    println!("11. dates       {events:?}, {error}");

    let mut tx = pool.begin().await?;
    let (id, legacy) = (Uuid::from_u128(0x019a6b2c3d4e7f809a1b2c3d4e5f6071), Uuid::from_u128(7));
    add_session::Query { id, legacy: &legacy.to_string(), seen: "2026-12-20T17:37:47Z" }.run(&mut *tx).await?;
    let session = get_session::Query { id, now: "2026-12-21T00:00:00Z" }.run(&mut *tx).await?.expect("the session");
    let read: (Uuid, Uuid, Timestamp) = (session.id, session.legacy_id, session.seen_at);
    assert_eq!(read, (id, legacy, "2026-12-20T17:37:47Z".parse().unwrap()));
    // The table refuses the other form, which no `:id` would find.
    let error = sqlx::query("insert into sessions values (?1, ?1, 'now')").bind(id.to_string()).execute(&mut *tx).await.unwrap_err().to_string();
    assert!(error.contains("CHECK constraint failed"), "{error}");
    tx.rollback().await?;
    println!("12. uuids       {session:?}, {error}");

    let mut tx = pool.begin().await?;
    let link = add_link::Query { id, legacy_id: legacy, parent_id: Some(legacy.as_bytes().to_vec()) }.run(&mut *tx).await?;
    assert_eq!(link, Link { id, legacy_id: legacy, parent_id: Some(legacy) });
    // Either column may hold the other form: sqlx writes a `Uuid` as bytes, into text too.
    sqlx::query("update links set id = ?1, legacy_id = ?2").bind(id.to_string()).bind(legacy).execute(&mut *tx).await?;
    assert_eq!(get_link::Query.run(&mut *tx).await?, [Link { id, legacy_id: legacy, parent_id: Some(legacy) }]);
    sqlx::query("update links set legacy_id = 'job-1'").execute(&mut *tx).await?;
    let error = links::Query.run(&mut *tx).await.unwrap_err().to_string();
    assert!(error.contains(r#"column legacy_id: the column holds "job-1", which is no UUID: read it as text (`cast(x as text)`) to keep it, in the query `select id, legacy_id from links`"#), "{error}");
    tx.rollback().await?;
    println!("13. links       {link:?}, {error}");

    // `select *` on a database that holds the table's columns in another order, with one more.
    let mut conn = pool.acquire().await?.detach();
    sqlx::raw_sql("create temp table contacts (id integer primary key, family text not null, given text not null, added text); insert into contacts values (1, 'Lovelace', 'Ada', null)").execute(&mut conn).await?;
    let contact = all_contacts::Query.run(&mut conn).await?.remove(0);
    assert_eq!((contact.id, &*contact.given, &*contact.family), (1, "Ada", "Lovelace"));
    println!("14. order       {contact:?}");
    Ok(())
}
