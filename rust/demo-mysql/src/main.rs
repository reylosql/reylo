//! The demo's statements on MySQL, typed by Reylo's engine at compile time from the database
//! `DATABASE_URL` names, which `schema.sql` fills. Each `let` names the type the macro gave, so
//! building this crate is the check; running it shows the rows.

mod filters;

use sqlx::types::{Decimal, Uuid};

#[reylo::sql("select u.name, p.title from users u left join posts p on p.author_id = u.id order by u.name, p.id")]
mod names_and_titles {}

#[reylo::sql("select count(*) as n from users")]
mod count_users {}

/// MySQL sends each of these as an INT or a BIGINT, by how it runs the statement.
#[reylo::sql("select author_id, max(id) as newest from posts group by author_id")]
mod newest_posts {}

#[reylo::sql("select 1 as place, id from posts union select 2, 9 order by place, id")]
mod ranked {}

#[reylo::sql("select coalesce(nickname, name) as display from users order by id")]
mod display_names {}

#[reylo::sql("select title from posts where author_id = :author order by id")]
mod titles_by_author {}

#[reylo::sql("select id, name, nickname from users where id = :id")]
mod get_user {}

#[reylo::sql(
    "select json_object('id', u.id, 'name', u.name, 'titles', (select json_arrayagg(p.title) from posts p where p.author_id = u.id)) as profile from users u where u.id = :id"
)]
mod get_profile {}

/// MySQL's own types: BOOLEAN, ENUM, TIMESTAMP, DATE, TIME, DECIMAL, YEAR, BIT and BLOB.
#[reylo::sql("select active, status, joined, born, span, balance, since, flags, avatar from users where id = 1")]
mod user_details {}

/// The crate's enum for an ENUM column: MySQL has no enum types, so the database says it is a column.
#[reylo::reflect("users.status")]
#[derive(Debug, PartialEq)]
enum AccountStatus {}

/// An ENUM parameter: the enum of its values.
#[reylo::sql("select name from users where status = :status order by id")]
mod users_by_status {}

#[reylo::sql("insert into posts (author_id, title) values (:author, :title)")]
mod add_post {}

#[reylo::sql("update users set nickname = :nickname where id = :id")]
mod set_nickname {}

/// A JSON column a CHECK holds to a JSON Schema: a struct of what the schema admits.
#[reylo::sql("select prefs from settings where user_id = :id")]
mod get_prefs {}

#[reylo::sql("update settings set prefs = :prefs where user_id = :id")]
mod set_prefs {}

#[reylo::sql("insert into settings :given::rows(user_id bigint unsigned not null, prefs json not null) on duplicate key update prefs = given.prefs")]
mod put_settings {}

/// A parameter written twice, bound at each `?`.
#[reylo::sql("select p.title from posts p join users u on u.id = p.author_id where p.author_id = :author and u.id = :author order by p.id")]
mod author_posts {}

/// Bulk insert via `::rows(…)` across MySQL types: unsigned bigint, bool, enum, timestamp(3), date,
/// time, decimal, year, bit(8) and blob.
#[reylo::sql("insert into users :users::rows(id bigint unsigned not null, name varchar(50) not null, nickname varchar(50), active boolean not null, status enum('new', 'gone') not null, joined timestamp(3) not null, born date, span time, balance decimal(10, 2) not null, since year, flags bit(8), avatar blob)")]
mod insert_users {}

/// Members that take their columns' defaults where a call leaves them out.
#[reylo::sql("insert into users :users::rows(id bigint unsigned not null, name varchar(50) not null, nickname varchar(50), active? boolean not null, status? enum('new', 'gone') not null)")]
mod insert_new_users {}

/// The same, one row of the crate's own type.
#[reylo::sql("insert into users :user::row(id bigint unsigned not null, name varchar(50) not null, status? enum('new', 'gone') not null)")]
mod insert_new_user {
    pub struct Params {
        pub user: reylo::serde_json::Value,
    }
}

/// The rows bound twice, once to insert them and once to count them.
#[reylo::sql("insert into users :users::rows(id bigint unsigned not null, name varchar(50) not null, nickname varchar(50)) on duplicate key update nickname = (select count(*) from :users::rows(id bigint unsigned not null, name varchar(50) not null, nickname varchar(50)) as n)")]
mod insert_and_count {
    pub struct Params {
        pub users: Vec<reylo::serde_json::Value>,
    }
}

#[reylo::sql("select r.days as days from :rows::rows(days set('mon', 'tue', 'wed')) as r")]
mod set_rows {}

/// A double, a float and a decimal, each of which MySQL may read as a neighbor from a number in JSON.
#[reylo::sql("select r.id as id, r.x as x, r.y as y, r.n as n from :rows::rows(id int not null, x double not null, y float not null, n decimal(20, 18) not null) as r order by r.id")]
mod numbers {}
#[reylo::sql("select r.x as x, r.y as y, r.n as n from :rows::rows(id int not null, x double not null, y float not null, n decimal(20, 18) not null) as r order by r.id")]
mod own_numbers {
    pub struct Params {
        pub rows: Vec<crate::Numbers>,
    }
}

/// A row of the crate's own, whose numbers serde writes as numbers.
#[derive(reylo::serde::Serialize)]
#[serde(crate = "reylo::serde")]
pub struct Numbers {
    id: i32,
    x: f64,
    y: f32,
    n: Decimal,
}

#[reylo::sql("select r.f as f from :rows::rows(f float(10, 2) not null) as r")]
mod own_scaled {
    pub struct Params {
        pub rows: Vec<reylo::serde_json::Value>,
    }
}

#[reylo::sql("select r.days as days from :rows::rows(days set('mon', 'tue', 'wed')) as r")]
mod own_shifts {
    pub struct Params {
        pub rows: Vec<crate::Shift>,
    }
}

/// The crate's own enum for a SET's labels, in a row and in a parameter.
#[derive(Debug, Clone, Copy, PartialEq, reylo::serde::Serialize)]
#[serde(crate = "reylo::serde", rename_all = "lowercase")]
pub enum Day {
    Mon,
    Tue,
    Wed,
}

/// A row of the crate's own, whose set serde writes as a list, or as text.
#[derive(reylo::serde::Serialize)]
#[serde(crate = "reylo::serde", untagged)]
pub enum Shift {
    Listed { days: Vec<Day> },
    Text { days: &'static str },
}

#[reylo::sql("insert into shifts (id, days, notes) values (:id, :days, :notes)")]
mod add_shift {}

#[reylo::sql("select days, notes from shifts where id = :id")]
mod get_shift {
    pub struct Row {
        pub days: Vec<crate::Day>,
    }
}

/// A SET inside JSON the statement builds.
#[reylo::sql("select json_object('days', days, 'notes', notes) as shift from shifts where id = :id")]
mod shift_json {}

/// A SET whose labels the catalog hides, for one that has a `?`, as it writes an emoji too.
#[reylo::sql("insert into reactions (id, tags) values (:id, :tags)")]
mod add_reaction {}
#[reylo::sql("select tags from reactions where id = :id")]
mod get_reaction {}

#[reylo::sql("update shifts set days = :days where id = :id")]
mod set_days {
    pub struct Params {
        pub days: Vec<crate::Day>,
    }
}

#[reylo::sql("select id, name, nickname, active, status, joined, born, span, balance, since, flags, avatar from users where id >= :min_id order by id")]
mod users_from {}

/// An upsert that stores the bytes of the row it is given over the ones there.
#[reylo::sql("insert into users :users::rows(id bigint unsigned not null, name varchar(50) not null, avatar blob) as n on duplicate key update avatar = n.avatar")]
mod set_avatars {}

/// Single-row `::row(…)` in FROM position.
#[reylo::sql("select u.id, u.name from :user::row(id bigint unsigned not null, name varchar(50) not null) as u")]
mod read_user_row {}

/// Spatial `GEOMETRY` and `POINT`, read and written as SRID-prefixed WKB bytes (`Vec<u8>`).
#[reylo::sql("select pin, shape from places where id = :id")]
mod get_place {}

#[reylo::sql("update places set pin = :pin, shape = :shape where id = :id")]
mod set_place {}

/// UUIDs in columns of bytes and of text, which nothing in the schema says they are: the fields do.
#[derive(Debug, PartialEq)]
pub struct Session {
    pub id: Uuid,
    pub legacy_id: Uuid,
    pub parent_id: Option<Uuid>,
}

#[reylo::sql("insert into sessions (id, legacy_id, parent_id) values (:id, :legacy_id, :parent_id)")]
mod add_session {
    pub struct Params {
        pub id: crate::Uuid,
        pub legacy_id: crate::Uuid,
        pub parent_id: Option<crate::Uuid>,
    }
}

#[reylo::sql("select id, legacy_id, parent_id from sessions where id = :id")]
mod get_session {
    pub use crate::Session as Row;
    pub struct Params {
        pub id: crate::Uuid,
    }
}

/// Some of the fields, one of them of a column that is never NULL as an `Option`.
#[reylo::sql("select id, legacy_id, parent_id from sessions where legacy_id = :legacy_id")]
mod sessions_by_legacy_id {
    pub struct Row {
        pub id: Option<crate::Uuid>,
        pub parent_id: Option<crate::Uuid>,
    }
}

#[reylo::sql("update sessions set parent_id = unhex(:parent) where id = :id")]
mod set_parent {}

/// The bytes `uuid_to_bin(x, 1)` reorders, put back by the statement.
#[reylo::sql("select bin_to_uuid(uuid_to_bin(:id, 1), 1) as id")]
mod swapped {
    pub struct Row {
        pub id: Option<crate::Uuid>,
    }
}

#[reylo::sql("select * from contacts")]
mod all_contacts {}

#[reylo::sql(r#"select cast(:prefs::json('{"type":"object","properties":{"size":{"type":"integer","minimum":9},"theme":{"type":"string","default":"light"}},"required":["size"],"additionalProperties":false}') as char) as prefs"#)]
mod echo_size {}

#[tokio::main]
async fn main() -> Result<(), sqlx::Error> {
    let pool = sqlx::MySqlPool::connect(&std::env::var("DATABASE_URL").expect("DATABASE_URL names the demo database")).await?;
    filters::run(&pool).await?;
    let user = reylo::query!("select name from users where id = ?", 1).run(&pool).await?.expect("ada");
    assert_eq!(user.name, "ada");
    let id = 1;
    assert_eq!(reylo::query!("select name from users where id = :id").run(&pool).await?.expect("ada").name, user.name);
    let mut calls = 0;
    let rows = reylo::query!("select name from users where id = :id or id = :id", id = { calls += 1; 2 }).run(&pool).await?;
    assert_eq!((calls, rows[0].name.as_str()), (1, "bob"));

    let rows = names_and_titles::Query.run(&pool).await?;
    let title: &Option<String> = &rows[rows.len() - 1].title;
    println!("1. left join    {rows:?} (bob's title: {title:?})");

    let n: i64 = count_users::Query.run(&pool).await?.n;
    println!("2. count(*)     {n}");

    let newest = newest_posts::Query.run(&pool).await?;
    let ranked: Vec<i64> = ranked::Query.run(&pool).await?.into_iter().map(|row| row.place).collect();
    let id: i64 = newest[0].newest;
    assert_eq!((id, ranked), (2, vec![1, 1, 2]));

    let rows = display_names::Query.run(&pool).await?;
    let display: &String = &rows[1].display;
    println!("3. coalesce     {rows:?} ({display})");

    // The parameter takes the type of the column it is compared with: an unsigned BIGINT.
    let rows = titles_by_author::Query { author: 1 }.run(&pool).await?;
    println!("4. :author      {rows:?}");

    let user = get_user::Query { id: 2 }.run(&pool).await?;
    let (id, nickname): (Option<u64>, Option<String>) = (user.as_ref().map(|u| u.id), user.clone().and_then(|u| u.nickname));
    println!("5. by key       {user:?} ({id:?}, nickname: {nickname:?})");

    let profile = get_profile::Query { id: 1 }.run(&pool).await?.expect("ada").profile.0;
    let (id, name): (u64, &String) = (profile.id, &profile.name);
    println!("6. json         {profile:?} ({id}, {name})");

    let ada = user_details::Query.run(&pool).await?.expect("ada");
    let (active, status, born, since, flags): (bool, user_details::Status, Option<reylo::sqlx::types::chrono::NaiveDate>, Option<u16>, Option<u64>) = (ada.active, ada.status, ada.born, ada.since, ada.flags);
    let joined: reylo::sqlx::types::chrono::DateTime<reylo::sqlx::types::chrono::Utc> = ada.joined;
    let span: Option<reylo::sqlx::mysql::types::MySqlTime> = ada.span;
    let balance: Decimal = ada.balance;
    // A DECIMAL of more digits than a Decimal holds is an error, where sqlx's own decoder rounds it.
    let wide = reylo::query!("select cast('12345678901234567890.12' as decimal(65, 30)) as wide").run(&pool).await?.wide;
    assert!(format!("{wide:?}").contains("12345678901234567890.12"), "{wide:?}");
    let refused = reylo::query!("select cast('12345678901234567890.123456789012' as decimal(65, 30)) as wide").run(&pool).await.unwrap_err().to_string();
    assert!(refused.contains("the value is out of rust_decimal's range"), "{refused}");
    assert_eq!(reylo::query!("select price from padded").run(&pool).await?.remove(0).price.to_string(), "12.50");
    println!("7. types        {active} {status:?} {joined} {born:?} {span:?} {balance} {since:?} {flags:?} {:?}", ada.avatar);

    // One query's ENUM value as another's: the same values, so `cast` compiles.
    let new = users_by_status::Query { status: reylo::Enum::cast(status) }.run(&pool).await?;
    assert_eq!(status, user_details::Status::New);
    let reflected: AccountStatus = reylo::Enum::cast(status);
    assert_eq!(reflected, AccountStatus::New);
    println!("8. :status      {new:?}");

    // A SET is a list of its labels, in the column's order, and none of them an empty list. Read back out of
    // rows it is the text MySQL says it is.
    use set_rows::Day::{Mon, Wed};
    let days = |days| set_rows::RowInput { days };
    let read = set_rows::Query { rows: vec![days(Some(vec![Wed, Mon])), days(Some(vec![])), days(None)] }.run(&pool).await?;
    assert_eq!(read.iter().map(|row| row.days.as_deref()).collect::<Vec<_>>(), [Some("mon,wed"), Some(""), None]);
    // The crate's own row, as a list or as text. A label the SET lacks is an error, where MySQL leaves it out.
    let read = own_shifts::Query { rows: vec![Shift::Listed { days: vec![Day::Tue, Day::Mon] }, Shift::Text { days: "wed,mon" }] }.run(&pool).await?;
    assert_eq!(read.iter().map(|row| row.days.as_deref()).collect::<Vec<_>>(), [Some("mon,tue"), Some("mon,wed")]);
    let refused = own_shifts::Query { rows: vec![Shift::Text { days: "mon,friday" }] }.run(&pool).await.unwrap_err().to_string();
    assert!(refused.contains(r#"the member days is a SET of "mon", "tue", "wed", and holds "friday""#), "{refused}");
    let mut tx = pool.begin().await?;
    add_shift::Query { id: 7, days: vec![add_shift::Day::Tue, add_shift::Day::Mon], notes: None }.run(&mut *tx).await?;
    let shift = get_shift::Query { id: 7 }.run(&mut *tx).await?.expect("shift 7");
    assert_eq!((shift.days, shift.notes), (vec![Day::Mon, Day::Tue], None));
    set_days::Query { days: vec![Day::Wed], id: 7 }.run(&mut *tx).await?;
    assert_eq!(get_shift::Query { id: 7 }.run(&mut *tx).await?.expect("shift 7").days, [Day::Wed]);
    let shift = shift_json::Query { id: 7 }.run(&mut *tx).await?.expect("shift 7").shift.0;
    assert_eq!((shift.days, shift.notes), (vec![shift_json::ShiftDay::Wed], None));
    for (id, tags) in [(1, "sure,really?"), (2, "")] {
        add_reaction::Query { id, tags: tags.into() }.run(&mut *tx).await?;
    }
    assert_eq!(get_reaction::Query { id: 1 }.run(&mut *tx).await?.expect("reaction 1").tags, ["sure", "really?"]);
    assert!(get_reaction::Query { id: 2 }.run(&mut *tx).await?.expect("reaction 2").tags.is_empty());
    tx.rollback().await?;

    // Doubles of every size, floats and decimals inside rows, each stored as it is, in the generated type and the crate's own.
    let mut bits = 0x9E37_79B9_7F4A_7C15u64;
    let mut random = |scale: f64| {
        bits ^= bits << 13;
        bits ^= bits >> 7;
        bits ^= bits << 17;
        (bits >> 11) as f64 / (1u64 << 53) as f64 * scale
    };
    let sent: Vec<(f64, f32, Decimal)> = (0..600).map(|i| {
        let x = random([1.0, 1e-9, 1e12, 1e300, 1e-300, -1.0][i % 6]);
        (x, random(1.0) as f32, Decimal::from_str_exact(&format!("{:.16}", random(1.0))).unwrap())
    }).chain([(-0.0, -0.0, Decimal::ONE), (f64::MAX, f32::MAX, Decimal::ZERO), (f64::MIN_POSITIVE, f32::MIN_POSITIVE, Decimal::ONE)]).collect();
    let same = |i: usize, x: f64, y: f32, n: Decimal| {
        let want = sent[i];
        assert_eq!((x.to_bits(), y.to_bits(), n), (want.0.to_bits(), want.1.to_bits(), want.2), "row {i}: {x:e} and {:e}", want.0);
    };
    let rows = sent.iter().zip(0..).map(|(&(x, y, n), id)| numbers::RowInput { id, x, y, n }).collect();
    let read = numbers::Query { rows }.run(&pool).await?;
    assert_eq!(read.len(), sent.len());
    read.iter().enumerate().for_each(|(i, row)| same(i, row.x.unwrap(), row.y.unwrap(), row.n.unwrap()));
    let rows = sent.iter().zip(0..).map(|(&(x, y, n), id)| Numbers { id, x, y, n }).collect();
    own_numbers::Query { rows }.run(&pool).await?.iter().enumerate().for_each(|(i, row)| same(i, row.x.unwrap(), row.y.unwrap(), row.n.unwrap()));

    let scaled = own_scaled::Query { rows: vec![reylo::serde_json::json!({ "f": 0.015 })] }.run(&pool).await?;
    assert_eq!(scaled[0].f, Some(0.02));

    // Writes, in a transaction that is rolled back: each returns how many rows it wrote.
    let mut tx = pool.begin().await?;
    let added: u64 = add_post::Query { author: 2, title: "first" }.run(&mut *tx).await?;
    let renamed: u64 = set_nickname::Query { nickname: Some("b"), id: 2 }.run(&mut *tx).await?;
    tx.rollback().await?;
    println!("9. writes       {added} added, {renamed} renamed");

    let prefs: reylo::sqlx::types::Json<get_prefs::Prefs> = get_prefs::Query { id: 2 }.run(&pool).await?.expect("bob").prefs;
    let (theme, font_size, tabs): (&String, i64, &Option<Vec<String>>) = (&prefs.theme, prefs.font_size, &prefs.tabs);
    assert_eq!((theme.as_str(), font_size, tabs), ("light", 12, &None));
    println!("10. json schema {:?}", prefs.0);
    // A key left out, and one that is null, each written back as it was read.
    for (id, want) in [(1, Some(None)), (2, None)] {
        let prefs = get_prefs::Query { id }.run(&pool).await?.expect("a user").prefs.0;
        let accent: &Option<Option<String>> = &prefs.accent;
        assert_eq!((accent, reylo::serde_json::to_value(&prefs).unwrap().get("accent").map(|v| v.is_null())), (&want, want.as_ref().map(|_| true)));
    }

    // The column written: a struct of what the schema admits, as it is read.
    let mut tx = pool.begin().await?;
    let prefs = set_prefs::Prefs { theme: "dark".into(), font_size: 16, tabs: None, accent: Some(None) };
    assert_eq!(set_prefs::Query { prefs: reylo::sqlx::types::Json(prefs), id: 2 }.run(&mut *tx).await?, 1);
    let written = get_prefs::Query { id: 2 }.run(&mut *tx).await?.expect("bob").prefs.0;
    assert_eq!((written.theme.as_str(), written.font_size, written.tabs, written.accent), ("dark", 16, None, Some(None)));
    // And as a row's member.
    let prefs = put_settings::Prefs { theme: "light".into(), font_size: 9, tabs: Some(vec!["b".into()]), accent: None };
    put_settings::Query { given: vec![put_settings::Given { user_id: 2, prefs }] }.run(&mut *tx).await?;
    let written = get_prefs::Query { id: 2 }.run(&mut *tx).await?.expect("bob").prefs.0;
    assert_eq!((written.theme.as_str(), written.font_size, written.tabs, written.accent), ("light", 9, Some(vec!["b".to_string()]), None));
    tx.rollback().await?;

    // A JSON parameter is held to the schema in its cast before it is sent.
    let sized = |size| echo_size::Query { prefs: reylo::sqlx::types::Json(echo_size::Prefs { size, theme: None }) };
    assert_eq!(sized(9).run(&pool).await?.prefs.as_deref(), Some(r#"{"size": 9, "theme": "light"}"#));
    let refused = sized(8).run(&pool).await.unwrap_err().to_string();
    assert!(refused.ends_with("the parameter prefs at /size must be at least 9"), "{refused}");

    let titles: Vec<String> = author_posts::Query { author: 1 }.run(&pool).await?.into_iter().map(|r| r.title).collect();
    assert_eq!(titles, ["hello", "again"]);
    println!("11. twice       {titles:?}");

    let ts: reylo::sqlx::types::chrono::DateTime<reylo::sqlx::types::chrono::Utc> = "2026-10-15T12:34:56.780Z".parse().expect("ts");
    let born = reylo::sqlx::types::chrono::NaiveDate::from_ymd_opt(1906, 12, 9).expect("date");
    let mut tx = pool.begin().await?;
    let count = insert_users::Query {
        users: vec![
            insert_users::User {
                id: 10,
                name: "grace".into(),
                nickname: None,
                active: true,
                status: insert_users::Status::New,
                joined: ts,
                born: Some(born),
                span: ada.span,
                balance: "123.45".parse().expect("decimal"),
                since: Some(1952),
                flags: Some(0b1010_0101),
                avatar: Some(vec![0x00, 0x01, 0xff]),
            },
            insert_users::User {
                id: 11,
                name: "linus".into(),
                nickname: Some("torvalds".into()),
                active: false,
                status: insert_users::Status::Gone,
                joined: ts,
                born: None,
                span: None,
                balance: "0.00".parse().expect("decimal"),
                since: None,
                flags: None,
                avatar: None,
            },
        ],
    }
    .run(&mut *tx)
    .await?;
    let stored = users_from::Query { min_id: 10 }.run(&mut *tx).await?;
    set_avatars::Query { users: vec![set_avatars::User { id: 10, name: "grace".into(), avatar: Some(vec![0xff, 0x00, 0x10]) }, set_avatars::User { id: 11, name: "linus".into(), avatar: Some(vec![0x00]) }] }.run(&mut *tx).await?;
    let avatars: Vec<_> = users_from::Query { min_id: 10 }.run(&mut *tx).await?.into_iter().map(|u| u.avatar).collect();
    assert_eq!(avatars, [Some(vec![0xff, 0x00, 0x10]), Some(vec![0x00])]);
    tx.rollback().await?;
    assert_eq!(count, 2);
    assert_eq!(stored.len(), 2);
    assert_eq!((stored[0].id, stored[0].name.as_str(), stored[0].nickname.as_deref(), stored[0].active, stored[0].status, stored[0].joined, stored[0].born, stored[0].span, stored[0].balance.to_string().as_str(), stored[0].since, stored[0].flags, stored[0].avatar.as_deref()), (10, "grace", None, true, users_from::Status::New, ts, Some(born), ada.span, "123.45", Some(1952), Some(0b1010_0101), Some(&[0x00, 0x01, 0xff][..])));
    assert_eq!((stored[1].id, stored[1].name.as_str(), stored[1].nickname.as_deref(), stored[1].active, stored[1].status, stored[1].born, stored[1].span, stored[1].balance.to_string().as_str(), stored[1].since, stored[1].flags, stored[1].avatar.as_deref()), (11, "linus", Some("torvalds"), false, users_from::Status::Gone, None, None, "0.00", None, None, None));

    let single = read_user_row::Query { user: read_user_row::User { id: 7, name: "ada".into() } }.run(&pool).await?;
    assert_eq!(single.len(), 1);
    assert_eq!((single[0].id, single[0].name.as_deref()), (Some(7), Some("ada")));
    println!("12. ::rows      {count} inserted, {single:?}");

    // Members left out take their columns' defaults, the same ones in every row of a call.
    let mut tx = pool.begin().await?;
    let new = |id, active, status| insert_new_users::User { id, name: format!("user {id}"), nickname: None, active, status };
    insert_new_users::Query { users: vec![new(20, None, None), new(21, None, None)] }.run(&mut *tx).await?;
    insert_new_users::Query { users: vec![new(22, Some(false), None)] }.run(&mut *tx).await?;
    insert_new_users::Query { users: vec![new(23, Some(false), Some(insert_new_users::Status::Gone))] }.run(&mut *tx).await?;
    insert_new_users::Query { users: Vec::new() }.run(&mut *tx).await?;
    insert_new_user::Query { user: reylo::serde_json::json!({ "id": 24, "name": "own" }) }.run(&mut *tx).await?;
    let uneven = insert_new_users::Query { users: vec![new(25, None, None), new(26, Some(true), None)] }.run(&mut *tx).await.unwrap_err().to_string();
    assert!(uneven.contains("the parameter users: row 2 gives active, which row 1 leaves out."), "{uneven}");
    let missing = insert_new_user::Query { user: reylo::serde_json::json!({ "id": 27 }) }.run(&mut *tx).await.unwrap_err().to_string();
    assert!(missing.contains("the parameter user: row 1 has no name"), "{missing}");
    let misspelt = insert_new_user::Query { user: reylo::serde_json::json!({ "id": 27, "name": "own", "statsu": "gone" }) }.run(&mut *tx).await.unwrap_err().to_string();
    assert!(misspelt.contains(r#"the parameter user: row 1 has "statsu", which the column list doesn't name"#), "{misspelt}");
    insert_and_count::Query { users: vec![reylo::serde_json::json!({ "id": 24, "name": "own", "nickname": "o" })] }.run(&mut *tx).await?;
    assert_eq!(users_from::Query { min_id: 24 }.run(&mut *tx).await?[0].nickname.as_deref(), Some("1"));
    let stored: Vec<_> = users_from::Query { min_id: 20 }.run(&mut *tx).await?.into_iter().map(|u| (u.id, u.active, u.status)).collect();
    tx.rollback().await?;
    use users_from::Status::{Gone, New};
    assert_eq!(stored, [(20, true, New), (21, true, New), (22, false, New), (23, false, Gone), (24, true, New)]);

    let place = get_place::Query { id: 1 }.run(&pool).await?.expect("place 1");
    let (pin, shape): (Vec<u8>, Option<Vec<u8>>) = (place.pin.clone(), place.shape.clone());
    assert_eq!(pin.len(), 25); // 4-byte SRID + 21-byte WKB POINT
    let mut tx = pool.begin().await?;
    let changed = set_place::Query { pin: pin.clone(), shape: shape.clone(), id: 1 }.run(&mut *tx).await?;
    let reread = get_place::Query { id: 1 }.run(&mut *tx).await?.expect("place 1");
    tx.rollback().await?;
    assert_eq!((changed, reread.pin, reread.shape), (1, pin, shape));
    println!("13. geometry    {} bytes", place.pin.len());

    let mut tx = pool.begin().await?;
    let (id, legacy_id, parent_id) = (Uuid::from_u128(0x019a6b2c3d4e7f809a1b2c3d4e5f6071), Uuid::from_u128(7), Uuid::from_u128(8));
    add_session::Query { id, legacy_id, parent_id: Some(parent_id) }.run(&mut *tx).await?;
    add_session::Query { id: parent_id, legacy_id, parent_id: None }.run(&mut *tx).await?;
    assert_eq!(get_session::Query { id }.run(&mut *tx).await?, Some(Session { id, legacy_id, parent_id: Some(parent_id) }));
    assert_eq!(get_session::Query { id: parent_id }.run(&mut *tx).await?, Some(Session { id: parent_id, legacy_id, parent_id: None }));
    let rows = sessions_by_legacy_id::Query { legacy_id: &legacy_id.to_string() }.run(&mut *tx).await?;
    assert_eq!(rows.iter().filter_map(|row| row.id).collect::<std::collections::HashSet<_>>(), [id, parent_id].into());
    set_parent::Query { parent: "0102", id: id.as_bytes().to_vec() }.run(&mut *tx).await?;
    let error = get_session::Query { id }.run(&mut *tx).await.unwrap_err().to_string();
    assert!(error.contains(r#"column parent_id: the column holds 2 bytes, and a UUID is 16, in the query `select id, legacy_id"#), "{error}");
    assert_eq!(swapped::Query { id: &id.to_string() }.run(&mut *tx).await?.id, Some(id));
    tx.rollback().await?;
    println!("14. uuids       {error}");

    // `select *` on a database that holds the table's columns in another order, with one more.
    {
        use sqlx::Connection;
        let mut conn = sqlx::MySqlConnection::connect(&std::env::var("DATABASE_URL").expect("read above")).await?;
        sqlx::raw_sql("create temporary table contacts (id int primary key, family varchar(50) not null, given varchar(50) not null, added varchar(50)); insert into contacts values (1, 'Lovelace', 'Ada', null)").execute(&mut conn).await?;
        let contact = all_contacts::Query.run(&mut conn).await?.remove(0);
        assert_eq!((contact.id, &*contact.given, &*contact.family), (1, "Ada", "Lovelace"));
        println!("15. order       {contact:?}");
    }
    Ok(())
}
