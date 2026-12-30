//! The docs site's snippets for tokio-postgres (rust.mdx, migrate-usage.mdx), as the pages write them.

use reylo::tokio_postgres::{Prepared, query, sql};
use tokio_postgres::{Client, NoTls};

#[sql("select id, name, email from users where id = :id")]
pub mod get_user {}

#[sql("select id, title from posts where user_id = :user_id::int order by id")]
pub mod posts_by_user {}

#[sql("select id, name from users where role = :role order by id")]
pub mod users_by_role {}

pub async fn run(client: &Client, url: &str) -> Result<(), super::Failure> {
    let id: i32 = 1;
    let user = query!("select name from users where id = $1", id).run(client).await?;
    assert_eq!(user.expect("ada").name, "ada");

    let user = get_user::Query { id: 1 }.run(client).await?;
    let posts = query!("select count(*) as n from posts").run(client).await?.n;
    assert_eq!((user.expect("ada").email.as_deref(), posts), (Some("ada@example.com"), 2));

    {
        let pool = bb8::Pool::builder().build(bb8_postgres::PostgresConnectionManager::new_from_stringlike(url, NoTls)?).await?;
        let client = pool.get().await?;
        let user = get_user::Query { id: 1 }.run(&*client).await?;
        assert!(user.is_some());
    }

    let (user, posts) = (get_user::Query { id: 1 }, posts_by_user::Query { user_id: 1 });
    let (user, posts) = tokio::join!(user.run(client), posts.run(client));
    assert_eq!((user?.expect("ada").id, posts?.len()), (1, 2));

    let statement = client.prepare(users_by_role::SQL).await?;
    let admins = users_by_role::Query { role: users_by_role::UserRole::Admin }
        .run(&Prepared::new(client, &statement))
        .await?;
    assert_eq!(admins.iter().map(|user| &*user.name).collect::<Vec<_>>(), ["ada"]);

    // Migrations, on a database of their own.
    client.batch_execute("drop database if exists rust_tokio_migrate").await?;
    client.batch_execute("create database rust_tokio_migrate").await?;
    let mut config: tokio_postgres::Config = url.parse()?;
    let (mut client, connection) = config.dbname("rust_tokio_migrate").connect(NoTls).await?;
    tokio::spawn(connection);
    let ran = reylo::tokio_postgres::migrate!().run(&mut client).await?;
    assert_eq!(ran, ["20260101000000_notes.sql"]);
    assert!(reylo::tokio_postgres::migrate!().status(&mut client).await?.is_current());
    println!("the docs' snippets, and the demo's migrations: ok");
    Ok(())
}
