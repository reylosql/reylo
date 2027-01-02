//! A list filtered, sorted and paged at run time.

use crate::Failure;
use futures_util::TryStreamExt;
use reylo::tokio_postgres::sql;

#[sql("select id, mood from things where id >= :least")]
pub mod things {}

pub async fn run(client: &mut tokio_postgres::Client) -> Result<(), Failure> {
    let things = things::query!(least = 1);
    // An enum's value, which the server looks up by its column, and an array of them.
    let mood = things.limit(1).run(client).await?[0].mood;
    assert!(things::filter!("mood = :mood").count().run(client).await? >= 1);
    let moods = vec![mood];
    let found = things::filter!("mood = any(:moods) or :id = id or id = :id", id = 2);
    assert_eq!(found.sql().split_once(") \"things\" ").expect("the query around it").1.split(" /*").next(), Some("where (mood = any($2) or $3 = id or id = $3)"));
    assert_eq!(things::filter!("not exists (select from things t where t.id < things.id)").count().run(client).await?, 1);
    let sorted = things::order_by!(found, "id desc");
    let ids = |rows: Vec<things::Row>| rows.into_iter().map(|row| row.id).collect::<Vec<_>>();
    let all = ids(sorted.run(client).await?);
    assert_eq!((all.len() as u64, all[0] > all[1]), (sorted.count().run(client).await?, true));
    // A count beside its page, neither of them kept.
    let (total, page) = tokio::try_join!(sorted.count().run(client), sorted.limit(1).run(client))?;
    assert_eq!((total, page.len()), (all.len() as u64, 1));
    // On a transaction, as a stream that outlives the chain, and as a task of its own.
    let transaction = client.transaction().await?;
    assert_eq!(ids(sorted.offset(1).limit(1).stream(&transaction).try_collect().await?), all[1..2]);
    assert_eq!(ids(sorted.offset(1).run(&transaction).await?), all[1..]);
    transaction.commit().await?;
    let client = crate::connect(&crate::url()).await?;
    let spawned = tokio::spawn(async move { things::filter!(things, "id = :id", id = 1).run(&client).await });
    assert_eq!(ids(spawned.await??), [1]);
    let refused = sorted.limit(1).count().run(&crate::connect(&crate::url()).await?).await.unwrap_err();
    assert!(refused.to_string().contains("before .limit() and .offset()"), "{refused}");
    println!("filtered: {}", sorted.sql());
    Ok(())
}
