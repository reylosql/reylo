//! A list a call filters, sorts and pages as it runs, each clause checked by the database as the crate compiles.

use futures_util::TryStreamExt;

#[reylo::sql("
    select p.id, p.title, p.status, u.mood
    from posts p join users u on u.id = p.author_id
    where p.author_id = :author -- each clause goes after this comment
")]
pub mod posts {}

/// A row type of this module's own, which no other can name.
struct Post {
    #[allow(dead_code)]
    id: i32,
    title: String,
}

#[reylo::sql("select id, title from posts")]
mod own_posts {
    use super::Post as Row;
}

#[reylo::sql("with named as (select id, name from users where name like :name) select id, name from named")]
mod r#type {}

/// As an app would write it: each filter only where the request has one.
async fn search(pool: &sqlx::PgPool, author: i32, title: Option<&str>, status: Option<posts::Status>, newest: bool) -> Result<Vec<i32>, sqlx::Error> {
    let mut posts = posts::query!(author);
    if let Some(title) = title {
        posts = posts::filter!("title ilike :title", title = title);
    }
    if let Some(status) = status {
        posts = posts::filter!("status = :status");
    }
    posts = if newest { posts::order_by!("id desc") } else { posts::order_by!("title, id") };
    Ok(posts.run(pool).await?.into_iter().map(|post| post.id).collect())
}

/// A filter of its own, on a query another function made.
fn after(posts: &posts::List, id: i32) -> posts::List {
    posts::filter!("id > :id")
}

pub async fn run(pool: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    let spawned = tokio::spawn({
        let pool = pool.clone();
        async move { search(&pool, 1, Some("%A%"), None, true).await }
    });
    assert_eq!(spawned.await.expect("the task")?, [2]);
    assert_eq!(search(pool, 1, None, None, false).await?, [2, 1]);
    assert!(search(pool, 1, None, Some(posts::Status::Published), false).await?.is_empty());
    assert!(search(pool, 2, Some("%"), Some(posts::Status::Draft), true).await?.is_empty());

    let posts = posts::query!(author = 1);
    // Each call leaves the query it is given as it was.
    let drafts = posts::filter!("status = 'draft' and title <> :title", title = "hello");
    assert_eq!((posts.run(pool).await?.len(), drafts.run(pool).await?.len(), posts.count().run(pool).await?), (2, 1, 2));
    // On another variable, by its name or as any expression.
    let none = posts::filter!(drafts, "id = :id", id = 1);
    assert_eq!((none.count().run(pool).await?, drafts.count().run(pool).await?), (0, 1));
    assert_eq!(after(&posts, 1).run(pool).await?.len(), 1);
    assert_eq!(posts::filter!(after(&posts, 0), "id < :most", most = 2).run(pool).await?[0].title, "hello");
    // By a longer path, where the module's own name is in no scope.
    async {
        let posts = crate::filters::posts::query!(author = 1);
        crate::filters::posts::order_by!("id desc").limit(1).run(pool).await
    }
    .await
    .map(|rows| assert_eq!(rows[0].title, "again"))?;

    // An `or` stays inside its filter, and a value is the filter's own, whatever the query names its own.
    let either = posts::filter!("title = :author or title = :other or :author is null", author = "hello", other = format!("ag{}", "ain"));
    let either = posts::filter!(either, "id > :id -- as written", id = 1);
    assert_eq!(
        either.sql().split_once(") reylo_query ").expect("the query around it").1.split(" /*").next(),
        Some("where (title = $2 or title = $3 or $2 is null) and (id > $4)")
    );
    assert_eq!(either.run(pool).await?.len(), 1);
    // As one chain, whose rows outlive it, and a value from a list of borrowed text.
    let mut found = Vec::new();
    for word in ["hello", "nothing"].iter() {
        let mut rows = posts::filter!("title = :word").limit(5).stream(pool);
        while let Some(post) = rows.try_next().await? {
            found.push(post.title);
        }
    }
    assert_eq!(found, ["hello"]);
    let own_posts = own_posts::query!();
    let own: Vec<Post> = own_posts::order_by!("id").limit(1).run(pool).await?;
    assert_eq!(own[0].title, "hello");
    let r#type = r#type::query!(name = "a%");
    assert_eq!(r#type::filter!("id = 1").run(pool).await?[0].name, "ada");
    let moods = vec![posts::Mood::Ok];
    assert_eq!(posts::filter!("mood = any(:moods)").count().run(pool).await?, 2);

    // As a request holds them, and nothing its column doesn't list.
    let statuses: Vec<posts::Status> = serde_json::from_str(r#"["draft", "published"]"#).expect("statuses");
    assert_eq!(posts::filter!("status = any(:statuses)").count().run(pool).await?, 2);
    let unknown = serde_json::from_str::<posts::Status>(r#""gone""#).unwrap_err().to_string();
    assert!(unknown.starts_with("unknown variant `gone`, expected `draft` or `published`"), "{unknown}");

    // Sorted twice, by the second where the first is the same.
    let sorted = posts::order_by!("status");
    let page = posts::order_by!(sorted, "id").limit(1).offset(1);
    let streamed: Vec<posts::Row> = page.stream(pool).try_collect().await?;
    assert_eq!((streamed.len(), streamed[0].title.as_str()), (1, "again"));
    let refused = page.count().run(pool).await.unwrap_err().to_string();
    assert!(refused.contains("before .limit() and .offset()"), "{refused}");
    // As many times as it is run.
    let first = page.limit(5).offset(0);
    assert_eq!((first.run(pool).await?.len(), first.run(pool).await?.len()), (2, 2));
    assert!(posts.limit(0).run(pool).await?.is_empty());
    println!("filtered: {either:?}");
    Ok(())
}
