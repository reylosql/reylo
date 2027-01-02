//! A list filtered, sorted and paged at run time.

use crate::Db;
use futures_util::TryStreamExt;

#[reylo::sql(";with placed as (select id, user_id, total, note, placed_at from orders) select p.id, p.total, p.note, u.name from placed p join users u on u.id = p.user_id where u.id = @user;")]
pub mod orders {}

/// Named as a parameter is, which goes by its own name still.
pub struct UserId(pub i32);

#[reylo::sql("; select id, total from orders where user_id = @UserId")]
mod by_user {}

pub async fn run(client: &mut Db) -> Result<(), Box<dyn std::error::Error>> {
    let ids = |rows: &[orders::Row]| rows.iter().map(|row| row.id).collect::<Vec<_>>();
    let orders = orders::query!(user = 1);
    assert_eq!((orders.run(client).await?.len(), orders.count().run(client).await?), (2, 2));
    let found = orders::filter!("total < @most and name like @name or @id = id or id = @id", most = reylo::tiberius::types::Decimal::ONE, name = "Ada%", id = 9);
    assert_eq!((ids(&found.run(client).await?), found.count().run(client).await?), (vec![2], 1));
    // Its first rows, a page past them, and a page of none, with a sort and without.
    let newest = orders::order_by!("id desc");
    assert_eq!((ids(&newest.limit(1).run(client).await?), ids(&newest.offset(1).run(client).await?)), (vec![2], vec![1]));
    assert_eq!((ids(&newest.limit(1).offset(1).run(client).await?), newest.limit(0).offset(1).run(client).await?.len()), (vec![1], 0));
    assert_eq!((orders.offset(1).run(client).await?.len(), orders.offset(5).limit(1).run(client).await?.len()), (1, 0));
    // A page's tie-break by a column the request sorts by, which SQL Server takes once.
    let tied = orders::order_by!(newest, "total, orders.id");
    let commented = orders::order_by!("(ID) -- newest, first
        desc, lower(name)");
    assert_eq!(ids(&orders::order_by!(commented, "LOWER( orders.[Name] ) desc, 1").run(client).await?), [2, 1]);
    let counted = orders.count().run(client);
    assert_eq!(counted.await?, 2);
    let by_user = by_user::query!(UserId = UserId(1).0);
    assert_eq!(by_user::filter!("id > 1").count().run(client).await?, 1);
    assert_eq!((ids(&tied.limit(1).run(client).await?), ids(&orders::order_by!(tied, "[ID] desc, total desc").run(client).await?)), (vec![2], vec![2, 1]));
    // By either prefix, whichever its query has.
    assert_eq!(ids(&orders::filter!("name like :name and id > :user", name = "Ada%", user = 1).run(client).await?), [2]);
    let noted = orders::filter!("case when note is null then 0 else 1 end = @noted", noted = 1);
    let streamed: Vec<orders::Row> = noted.limit(5).stream(client).try_collect().await?;
    assert_eq!(streamed[0].note.as_deref(), Some("a \"quote\""));
    // A subquery names the row by the module.
    assert_eq!(ids(&orders::filter!("not exists (select 1 from orders o where o.id < orders.id)").run(client).await?), [1]);
    let refused = newest.limit(1).count().run(client).await.unwrap_err();
    assert!(refused.to_string().contains("before .limit() and .offset()"), "{refused}");
    println!("filtered: {}", found.sql());
    Ok(())
}
