//! The demo's statements on MySQL, typed by Reylo's engine at compile time from the database
//! `DATABASE_URL` names, which `schema.sql` fills. Each `let` names the type the macro gave, so
//! building this crate is the check; running it shows the rows.

#[reylo::query("select u.name, p.title from users u left join posts p on p.author_id = u.id order by u.name, p.id")]
mod names_and_titles {}

#[reylo::query("select count(*) as n from users")]
mod count_users {}

#[reylo::query("select coalesce(nickname, name) as display from users order by id")]
mod display_names {}

#[reylo::query("select title from posts where author_id = :author order by id")]
mod titles_by_author {}

#[reylo::query("select id, name, nickname from users where id = :id")]
mod get_user {}

#[reylo::query(
    "select json_object('id', u.id, 'name', u.name, 'titles', (select json_arrayagg(p.title) from posts p where p.author_id = u.id)) as profile from users u where u.id = :id"
)]
mod get_profile {}

/// MySQL's own types: BOOLEAN, ENUM, TIMESTAMP, DATE, TIME, DECIMAL, YEAR, BIT and BLOB.
#[reylo::query("select active, status, joined, born, span, balance, since, flags, avatar from users where id = 1")]
mod user_details {}

/// The crate's enum for an ENUM column: MySQL has no enum types, so the database says it is a column.
#[reylo::reflect("users.status")]
#[derive(Debug, PartialEq)]
enum AccountStatus {}

/// An ENUM parameter: the enum of its values.
#[reylo::query("select name from users where status = :status order by id")]
mod users_by_status {}

#[reylo::query("insert into posts (author_id, title) values (:author, :title)")]
mod add_post {}

#[reylo::query("update users set nickname = :nickname where id = :id")]
mod set_nickname {}

/// A JSON column a CHECK holds to a JSON Schema: a struct of what the schema admits.
#[reylo::query("select prefs from settings where user_id = :id")]
mod get_prefs {}

/// A parameter written twice, bound at each `?`.
#[reylo::query("select p.title from posts p join users u on u.id = p.author_id where p.author_id = :author and u.id = :author order by p.id")]
mod author_posts {}

/// Bulk insert via `::rows(…)` across MySQL types: unsigned bigint, bool, enum, timestamp(3), date,
/// time, decimal, year, bit(8) and blob.
#[reylo::query("insert into users :users::rows(id bigint unsigned not null, name varchar(50) not null, nickname varchar(50), active boolean not null, status enum('new', 'gone') not null, joined timestamp(3) not null, born date, span time, balance decimal(10, 2) not null, since year, flags bit(8), avatar blob)")]
mod insert_users {}

#[reylo::query("select id, name, nickname, active, status, joined, born, span, balance, since, flags, avatar from users where id >= :min_id order by id")]
mod users_from {}

/// Single-row `::row(…)` in FROM position.
#[reylo::query("select u.id, u.name from :user::row(id bigint unsigned not null, name varchar(50) not null) as u")]
mod read_user_row {}

/// Spatial `GEOMETRY` and `POINT`, read and written as SRID-prefixed WKB bytes (`Vec<u8>`).
#[reylo::query("select pin, shape from places where id = :id")]
mod get_place {}

#[reylo::query("update places set pin = :pin, shape = :shape where id = :id")]
mod set_place {}

#[tokio::main]
async fn main() -> Result<(), sqlx::Error> {
    let pool = sqlx::MySqlPool::connect(&std::env::var("DATABASE_URL").expect("DATABASE_URL names the demo database")).await?;
    let user = reylo::sql!("select name from users where id = ?", 1).run(&pool).await?.expect("ada");
    assert_eq!(user.name, "ada");
    let id = 1;
    assert_eq!(reylo::sql!("select name from users where id = :id").run(&pool).await?.expect("ada").name, user.name);
    let mut calls = 0;
    let rows = reylo::sql!("select name from users where id = :id or id = :id", id = { calls += 1; 2 }).run(&pool).await?;
    assert_eq!((calls, rows[0].name.as_str()), (1, "bob"));

    let rows = names_and_titles::Query.run(&pool).await?;
    let title: &Option<String> = &rows[rows.len() - 1].title;
    println!("1. left join    {rows:?} (bob's title: {title:?})");

    let n: i64 = count_users::Query.run(&pool).await?.n;
    println!("2. count(*)     {n}");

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
    let balance: reylo::sqlx::types::Decimal = ada.balance;
    println!("7. types        {active} {status:?} {joined} {born:?} {span:?} {balance} {since:?} {flags:?} {:?}", ada.avatar);

    // One query's ENUM value as another's: the same values, so `cast` compiles.
    let new = users_by_status::Query { status: reylo::Enum::cast(status) }.run(&pool).await?;
    assert_eq!(status, user_details::Status::New);
    let reflected: AccountStatus = reylo::Enum::cast(status);
    assert_eq!(reflected, AccountStatus::New);
    println!("8. :status      {new:?}");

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
    tx.rollback().await?;
    assert_eq!(count, 2);
    assert_eq!(stored.len(), 2);
    assert_eq!((stored[0].id, stored[0].name.as_str(), stored[0].nickname.as_deref(), stored[0].active, stored[0].status, stored[0].joined, stored[0].born, stored[0].span, stored[0].balance.to_string().as_str(), stored[0].since, stored[0].flags, stored[0].avatar.as_deref()), (10, "grace", None, true, users_from::Status::New, ts, Some(born), ada.span, "123.45", Some(1952), Some(0b1010_0101), Some(&[0x00, 0x01, 0xff][..])));
    assert_eq!((stored[1].id, stored[1].name.as_str(), stored[1].nickname.as_deref(), stored[1].active, stored[1].status, stored[1].born, stored[1].span, stored[1].balance.to_string().as_str(), stored[1].since, stored[1].flags, stored[1].avatar.as_deref()), (11, "linus", Some("torvalds"), false, users_from::Status::Gone, None, None, "0.00", None, None, None));

    let single = read_user_row::Query { user: read_user_row::User { id: 7, name: "ada".into() } }.run(&pool).await?;
    assert_eq!(single.len(), 1);
    assert_eq!((single[0].id, single[0].name.as_deref()), (Some(7), Some("ada")));
    println!("12. ::rows      {count} inserted, {single:?}");

    let place = get_place::Query { id: 1 }.run(&pool).await?.expect("place 1");
    let (pin, shape): (Vec<u8>, Option<Vec<u8>>) = (place.pin.clone(), place.shape.clone());
    assert_eq!(pin.len(), 25); // 4-byte SRID + 21-byte WKB POINT
    let mut tx = pool.begin().await?;
    let changed = set_place::Query { pin: pin.clone(), shape: shape.clone(), id: 1 }.run(&mut *tx).await?;
    let reread = get_place::Query { id: 1 }.run(&mut *tx).await?.expect("place 1");
    tx.rollback().await?;
    assert_eq!((changed, reread.pin, reread.shape), (1, pin, shape));
    println!("13. geometry    {} bytes", place.pin.len());
    Ok(())
}
