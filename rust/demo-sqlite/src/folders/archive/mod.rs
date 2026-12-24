//! The archive's queries, typed from `archive.db`, which this folder's `.reylo.yaml` names.

#[reylo::sql("select id from users where name = :name")]
pub mod find_user {}

pub async fn first(archive: &sqlx::SqlitePool) -> Result<String, sqlx::Error> {
    Ok(reylo::query!("select id from users order by id limit 1").run(archive).await?.expect("a user").id)
}
