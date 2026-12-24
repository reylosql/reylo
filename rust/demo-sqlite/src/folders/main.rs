//! One crate on two databases: a statement here is typed from `demo.db`, the crate's, and one in
//! `archive/` from the database that folder's `.reylo.yaml` names. Both have a table `users`, whose
//! `id` is an integer in one and text in the other, so building this is the check.

mod archive;

#[tokio::main]
async fn main() -> Result<(), sqlx::Error> {
    let open = |url| sqlx::SqlitePool::connect(url);
    let demo = open(concat!("sqlite:", env!("CARGO_MANIFEST_DIR"), "/demo.db")).await?;
    let old = open(concat!("sqlite:", env!("CARGO_MANIFEST_DIR"), "/archive.db")).await?;
    let id: i64 = reylo::query!("select id from users where name = ?", "ada").run(&demo).await?.remove(0).id;
    let archived: String = archive::find_user::Query { name: "ada" }.run(&old).await?.remove(0).id;
    assert_eq!((id, archived.as_str(), archive::first(&old).await?.as_str()), (1, "u-1", "u-1"));
    println!("ada is {id}, and {archived} in the archive");
    Ok(())
}
