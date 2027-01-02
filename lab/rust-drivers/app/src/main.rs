//! Each query once, on the driver whose feature is on.
mod queries;
use queries::*;
#[cfg(feature = "on_sqlx")]
use reylo::sqlx::sql;
#[cfg(not(feature = "on_sqlx"))]
use reylo::tokio_postgres::sql;

#[cfg(feature = "on_sqlx")]
type Db = sqlx::PgPool;
#[cfg(not(feature = "on_sqlx"))]
type Db = tokio_postgres::Client;

async fn each(db: &Db) -> Result<(), Box<dyn std::error::Error>> {
    let _ = person_0::Query { id: 1 }.run(db).await?;
    let _ = posts_0::Query { id: 1, title: "post%" }.run(db).await?;
    let _ = moods_0::Query { mood: moods_0::Mood::Ok, ids: vec![1, 2] }.run(db).await?;
    let _ = built_0::Query { team_id: 1 }.run(db).await?;
    let _ = write_0::Query { name: "x", id: 0 }.run(db).await?;
    let _ = person_1::Query { id: 1 }.run(db).await?;
    let _ = posts_1::Query { id: 1, title: "post%" }.run(db).await?;
    let _ = moods_1::Query { mood: moods_1::Mood::Ok, ids: vec![1, 2] }.run(db).await?;
    let _ = built_1::Query { team_id: 1 }.run(db).await?;
    let _ = write_1::Query { name: "x", id: 0 }.run(db).await?;
    let _ = person_2::Query { id: 1 }.run(db).await?;
    let _ = posts_2::Query { id: 1, title: "post%" }.run(db).await?;
    let _ = moods_2::Query { mood: moods_2::Mood::Ok, ids: vec![1, 2] }.run(db).await?;
    let _ = built_2::Query { team_id: 1 }.run(db).await?;
    let _ = write_2::Query { name: "x", id: 0 }.run(db).await?;
    let _ = person_3::Query { id: 1 }.run(db).await?;
    let _ = posts_3::Query { id: 1, title: "post%" }.run(db).await?;
    let _ = moods_3::Query { mood: moods_3::Mood::Ok, ids: vec![1, 2] }.run(db).await?;
    let _ = built_3::Query { team_id: 1 }.run(db).await?;
    let _ = write_3::Query { name: "x", id: 0 }.run(db).await?;
    let _ = person_4::Query { id: 1 }.run(db).await?;
    let _ = posts_4::Query { id: 1, title: "post%" }.run(db).await?;
    let _ = moods_4::Query { mood: moods_4::Mood::Ok, ids: vec![1, 2] }.run(db).await?;
    let _ = built_4::Query { team_id: 1 }.run(db).await?;
    let _ = write_4::Query { name: "x", id: 0 }.run(db).await?;
    let _ = person_5::Query { id: 1 }.run(db).await?;
    let _ = posts_5::Query { id: 1, title: "post%" }.run(db).await?;
    let _ = moods_5::Query { mood: moods_5::Mood::Ok, ids: vec![1, 2] }.run(db).await?;
    let _ = built_5::Query { team_id: 1 }.run(db).await?;
    let _ = write_5::Query { name: "x", id: 0 }.run(db).await?;
    let _ = person_6::Query { id: 1 }.run(db).await?;
    let _ = posts_6::Query { id: 1, title: "post%" }.run(db).await?;
    let _ = moods_6::Query { mood: moods_6::Mood::Ok, ids: vec![1, 2] }.run(db).await?;
    let _ = built_6::Query { team_id: 1 }.run(db).await?;
    let _ = write_6::Query { name: "x", id: 0 }.run(db).await?;
    let _ = person_7::Query { id: 1 }.run(db).await?;
    let _ = posts_7::Query { id: 1, title: "post%" }.run(db).await?;
    let _ = moods_7::Query { mood: moods_7::Mood::Ok, ids: vec![1, 2] }.run(db).await?;
    let _ = built_7::Query { team_id: 1 }.run(db).await?;
    let _ = write_7::Query { name: "x", id: 0 }.run(db).await?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("DATABASE_URL")?;
    #[cfg(feature = "on_sqlx")]
    let db = sqlx::PgPool::connect(&url).await?;
    #[cfg(not(feature = "on_sqlx"))]
    let db = {
        let (client, connection) = tokio_postgres::connect(&url, tokio_postgres::NoTls).await?;
        tokio::spawn(connection);
        client
    };
    each(&db).await?;
    println!("edit 0");
    Ok(())
}
