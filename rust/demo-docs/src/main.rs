//! The docs' Rust snippets (site/content/docs/index.mdx, rust.mdx, rust-usage.mdx), each as the page
//! writes it, with the type the page names for each value written out, run against the schema of
//! the docs' examples.

use futures_util::TryStreamExt;
use reylo::Enum;
use sqlx::PgPool;

mod arrays;

// The intro (index.mdx).
#[reylo::sqlx::sql("
    select u.id, u.name, count(p.id)::int as post_count
    from users u
    left join posts p on p.user_id = u.id
    where u.id = :id::int
    group by u.id
")]
pub mod get_author {}

// Setup (rust.mdx), and The module (rust-usage.mdx).
#[reylo::sqlx::sql("select id, name, email from users where id = :id::int")]
pub mod get_user {}

// .run() (rust-usage.mdx).
#[reylo::sqlx::sql("select count(*) as n from users")]
pub mod count_users {}

// .stream().
#[reylo::sqlx::sql("select id, title from posts where user_id = :user_id::int order by id")]
pub mod posts_by_user {}

#[reylo::sqlx::sql("update users set name = :name where id = :id::int")]
pub mod rename_user {}

// Parameters.
#[reylo::sqlx::sql("select id, name from users where role = :role order by id")]
pub mod users_by_role {}

#[reylo::sqlx::sql("select id, title from posts where user_id = coalesce(:user_id::nullable(int), user_id) order by id")]
pub mod posts_of {}

#[derive(Clone)]
pub struct UserId(pub i32);

impl From<UserId> for i32 {
    fn from(id: UserId) -> i32 { id.0 }
}

#[reylo::sqlx::sql("select id, title from posts where user_id = :user_id::int order by id")]
pub mod posts_by {
    pub struct Params { pub user_id: crate::UserId }
}

// Enums.
#[reylo::sqlx::sql("select id, status from posts order by id")]
pub mod post_statuses {}

#[reylo::sqlx::sql("select id, role from users where id = :id::int")]
pub mod get_role {}

#[reylo::sqlx::sql("select id, case when published_at is not null then 'published' else 'draft' end as status from posts")]
pub mod derived_statuses {}

#[reylo::sqlx::sql("update posts set status = :status where id = :id::int")]
pub mod set_status {}

// Your own types.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Role { Admin, Member }

#[reylo::sqlx::sql("select id, name, role from users where id = :id::int")]
pub mod get_member {
    pub struct Row {
        pub role: crate::Role,
    }
}

#[reylo::reflect("public.user_role")]
pub enum UserRole {} // filled in: Admin, Member

pub struct Member { pub id: i32, pub name: String, pub role: UserRole }

#[reylo::sqlx::sql("select id, name, role from users where id = :id::int")]
pub mod find_member {
    pub use crate::Member as Row;
}

// A UUID kept as bytes.
#[reylo::sqlx::sql("select id, user_name from sessions where id = :id")]
pub mod get_session {
    pub struct Params { pub id: uuid::Uuid }
    pub struct Row { pub id: uuid::Uuid } // a bytea, BINARY(16), or CHAR(36) column
}

// Your own methods.
#[reylo::sqlx::sql("select id, name, email from users where id = :id::int")]
pub mod get_contact {
    impl Row {
        pub fn label(&self) -> &str {
            self.email.as_deref().unwrap_or(&self.name)
        }
    }
}

// JSON.
#[reylo::sqlx::sql("select json_build_object('id', u.id, 'name', u.name, 'since', u.created_at) as author from users u where u.id = :id::int")]
pub mod author_json {}

#[reylo::sqlx::sql(r#"
    insert into clicks (point) values (:point::jsonb('{
      "type": "object",
      "properties": {
        "x": { "type": "integer", "minimum": 0 },
        "y": { "type": "integer", "minimum": 0 }
      },
      "required": ["x", "y"],
      "additionalProperties": false
    }'))
"#)]
pub mod record_click {}

// Dates and times.
#[reylo::sqlx::sql("select title, published_at from posts order by id")]
pub mod published {}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPool::connect(&std::env::var("DATABASE_URL")?).await?;

    // author: Option<get_author::Row>
    let author: Option<get_author::Row> = get_author::Query { id: 1 }.run(&pool).await?;
    let a = author.expect("ada");
    let (_, _, _): (i32, String, i32) = (a.id, a.name.clone(), a.post_count);
    println!("intro       {a:?}");

    let id: i32 = 1;
    let user = reylo::sqlx::query!("select name from users where id = $1", id).run(&pool).await?;
    let same = reylo::sqlx::query!("select name from users where id = :id").run(&pool).await?;
    let other = reylo::sqlx::query!("select name from users where id = :id", id = id + 1).run(&pool).await?;
    assert_eq!(user.expect("ada").name, same.expect("ada").name);
    assert_eq!(other.expect("bob").name, "bob");

    // The homepage's hero (site/lib/home-examples.ts): author: Option<Row>
    let author = reylo::query!("
        select u.id, u.name, count(p.id)::int as post_count
        from users u
        left join posts p on p.user_id = u.id
        where u.id = :id::int
        group by u.id
    ", id = 1).run(&pool).await?;
    let _: &Option<_> = &author;
    let a = author.expect("ada");
    let (_, _, _): (i32, String, i32) = (a.id, a.name.clone(), a.post_count);
    println!("hero        {a:?}");

    // user: Option<get_user::Row>
    let user = get_user::Query { id: 1 }.run(&pool).await?;
    let u: get_user::Row = user.expect("ada");
    let (_, _, _): (i32, String, Option<String>) = (u.id, u.name.clone(), u.email.clone());
    println!("setup       {u:?}");

    let count: count_users::Row = count_users::Query.run(&pool).await?;
    let user: Option<get_user::Row> = get_user::Query { id: 1 }.run(&pool).await?;
    let posts: Vec<posts_by_user::Row> =
        posts_by_user::Query { user_id: 1 }.run(&pool).await?;
    let changed: u64 = rename_user::Query { name: "ada", id: 1 }.run(&pool).await?;
    let _: i64 = count.n;
    println!("run         {count:?} {} {} {changed}", user.is_some(), posts.len());

    let mut tx = pool.begin().await?;
    let user: Option<get_user::Row> = get_user::Query { id: 1 }.run(&mut *tx).await?;
    tx.commit().await?;
    println!("transaction {}", user.is_some());

    let role = users_by_role::UserRole::Admin;
    let admins = users_by_role::Query { role }.run(&pool).await?;
    let everyone = posts_of::Query { user_id: None }.run(&pool).await?;
    let ada_s = posts_of::Query { user_id: Some(1) }.run(&pool).await?;
    let ada_by_key = posts_by::Query { user_id: UserId(1) }.run(&pool).await?;
    assert_eq!(ada_by_key.len(), ada_s.len());
    println!("params      {admins:?} {} {}", everyone.len(), ada_s.len());

    let mut posts = posts_by_user::Query { user_id: 1 }.stream(&pool);
    let mut titles = Vec::new();
    while let Some(post) = posts.try_next().await? {
        titles.push(post.title);
    }
    println!("stream      {titles:?}");

    let label: &str = users_by_role::UserRole::Admin.label();
    let rows = post_statuses::Query.run(&pool).await?;
    let status: post_statuses::Status = rows[0].status;
    let ada = get_role::Query { id: 1 }.run(&pool).await?.expect("ada");
    let admins = users_by_role::Query { role: ada.role.cast() }.run(&pool).await?;
    println!("enums       {label} {status:?} {admins:?}");

    for post in derived_statuses::Query.run(&pool).await? {
        set_status::Query { status: post.status.cast(), id: post.id }.run(&pool).await?;
    }
    let statuses = post_statuses::Query.run(&pool).await?;
    assert_eq!((statuses[0].status, statuses[1].status), (post_statuses::Status::Published, post_statuses::Status::Draft));
    println!("enum lists  {statuses:?}");

    let member = get_member::Query { id: 2 }.run(&pool).await?.expect("bob");
    let role: Role = member.role;
    let found = find_member::Query { id: 1 }.run(&pool).await?.expect("ada");
    let (_, _, whole): (i32, String, UserRole) = (found.id, found.name, found.role);
    assert_eq!((role, whole.label()), (Role::Member, "admin"));
    println!("own types   {role:?} {}", whole.label());

    let id: uuid::Uuid = "019a6b2c-3d4e-7f80-9a1b-2c3d4e5f6071".parse().expect("a uuid");
    let session = get_session::Query { id }.run(&pool).await?.expect("ada's session");
    let read: uuid::Uuid = session.id;
    assert_eq!((read, session.user_name.as_str()), (id, "ada"));
    println!("uuids       {read}");

    let contact = get_contact::Query { id: 2 }.run(&pool).await?.expect("bob");
    println!("methods     {}", contact.label());

    let row = author_json::Query { id: 1 }.run(&pool).await?.expect("ada");
    let author: author_json::Author = row.author.0;
    let (_, _, _): (i32, String, jiff::Timestamp) = (author.id, author.name.clone(), author.since);
    println!("json        {author:?}");
    let click = |x| record_click::Query { point: sqlx::types::Json(record_click::Point { x, y: 20 }) };
    let refused = click(-1).run(&pool).await.unwrap_err().to_string();
    assert!(refused.ends_with("the parameter point at /x must be at least 0"), "{refused}");
    assert_eq!(click(0).run(&pool).await?, 1);

    let rows = published::Query.run(&pool).await?;
    let _: Option<jiff::Timestamp> = rows[0].published_at;
    println!("dates       {rows:?}");

    arrays::grids(&pool).await?;

    // Migrations (rust.mdx), on a database of their own, whose `reylo/migrations` are the demo's.
    let pool = PgPool::connect(&std::env::var("MIGRATE_URL")?).await?;
    // ran: Vec<String>, the names of the migrations it ran
    let ran = reylo::migrate!().run(&pool).await?;
    let _: &Vec<String> = &ran;
    let status = reylo::migrate!().status(&pool).await?;
    if !status.is_current() {
        eprintln!("{status}");
    }
    assert!(status.is_current() && ran == ["20260101000000_notes.sql"]);
    println!("migrations  {ran:?}");
    Ok(())
}
