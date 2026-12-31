//! A list filtered, sorted and paged at run time.

use clickhouse::Client;
use futures_util::TryStreamExt;

#[reylo::sql("select id, name, role, tags from users where id >= {least:UInt64}")]
pub mod people {}

#[reylo::sql("select id from users where id >= :least::UInt64")]
mod cast {}

pub async fn run(client: &Client) -> Result<(), Box<dyn std::error::Error>> {
    let ids = |rows: &[people::Row]| rows.iter().map(|row| row.id).collect::<Vec<_>>();
    let people = people::query!(least = 1);
    assert_eq!((people.run(client).await?.len(), people.count().run(client).await?), (2, 2));
    // A count beside its page, neither of them kept.
    let (total, page) = tokio::try_join!(people.count().run(client), people.limit(1).run(client))?;
    assert_eq!((total, page.len()), (2, 1));
    // A value is the filter's own, whatever the query names its own.
    let found = people::filter!("name like {name:String} and id > {least:UInt64} or {name:String} = 'x'", name = "%", least = 1);
    assert_eq!((ids(&found.run(client).await?), found.count().run(client).await?), (vec![2], 1));
    let role = people::Role::Admin;
    let tagged = people::filter!("role = {role:Enum8('admin' = 1, 'member' = 2)} and hasAll(tags, {tags:Array(String)})", tags = ["a", "b'c"]);
    assert_eq!(ids(&tagged.run(client).await?), [1]);
    let newest = people::order_by!("id desc");
    assert_eq!((ids(&newest.limit(1).run(client).await?), ids(&newest.offset(1).run(client).await?)), (vec![2], vec![1]));
    assert_eq!((ids(&newest.limit(1).offset(1).run(client).await?), newest.limit(0).run(client).await?.len()), (vec![1], 0));
    // Its types either way, whichever its query has.
    let either = people::filter!("name <> :name::String and id > :least::UInt64", name = "x", least = 1);
    assert_eq!(ids(&either.run(client).await?), [2]);
    let cast = cast::query!(least = 1);
    assert_eq!(cast::filter!("id > {least:UInt64}", least = 1).count().run(client).await?, 1);
    // Each of the server's comments ends with its clause.
    let noted = people::order_by!(people::filter!("id > 0 // everyone"), "id desc # newest first");
    assert_eq!(ids(&noted.limit(1).run(client).await?), [2]);
    let streamed: Vec<people::Row> = newest.limit(5).stream(client).try_collect().await?;
    assert_eq!(ids(&streamed), [2, 1]);
    // A subquery's own column, and the row's by the module.
    assert_eq!(ids(&people::filter!("people.id in (select user_id from orders)").run(client).await?), [1]);
    println!("filtered: {}", found.sql());
    Ok(())
}
