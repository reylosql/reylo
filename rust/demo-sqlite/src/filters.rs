//! A list filtered, sorted and paged at run time.

use futures_util::TryStreamExt;

#[reylo::sql("select id, name from users where id >= :least")]
pub mod people {}

pub async fn run(pool: &sqlx::SqlitePool) -> Result<(), sqlx::Error> {
    let names = |rows: &[people::Row]| rows.iter().map(|row| row.name.clone()).collect::<Vec<_>>();
    let people = people::query!(least = 1);
    let found = people::filter!("name like :name and name <> :other or :name = 'x'", name = "%", other = "carol");
    let found = people::order_by!(found, "name desc");
    assert_eq!(names(&found.run(pool).await?), ["bob", "ada"]);
    assert_eq!(people::filter!("id > :least", least = 1).count().run(pool).await?, 1);
    // By another prefix than its query's.
    assert_eq!(people::filter!("id > @least and name = @name", least = 1, name = "bob").count().run(pool).await?, 1);
    let sorted = people::order_by!("id");
    assert_eq!(names(&sorted.offset(1).run(pool).await?), ["bob"]);
    assert!(sorted.limit(0).run(pool).await?.is_empty());
    let one = people::filter!("id < 3");
    let one = people::filter!(one, "name = 'ada' or name = 'bob'");
    let one = people::order_by!(one, "id desc").limit(1);
    let streamed: Vec<people::Row> = one.stream(pool).try_collect().await?;
    assert_eq!(names(&streamed), ["bob"]);
    assert_eq!(people.run(pool).await?.len(), 2);
    // A subquery names the row by the module.
    assert_eq!(names(&people::filter!("not exists (select 1 from users u where u.id < people.id)").run(pool).await?), ["ada"]);
    println!("filtered        {}", one.sql());
    Ok(())
}
