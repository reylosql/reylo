//! The docs' dynamic queries, each as the page writes it.

use sqlx::PgPool;

#[reylo::sql("
    select id, title, status, published_at from posts
    where user_id = :user_id
")]
pub mod posts {}

#[derive(serde::Deserialize)]
pub struct Search {
    pub term: Option<String>,
    pub statuses: Vec<posts::Status>,
}

pub enum Sort { Title, Newest }

fn published(posts: &posts::List) -> posts::List {
    posts::filter!("published_at is not null")
}

pub async fn run(pool: &PgPool) -> Result<(), sqlx::Error> {
    for (term, sort) in [(None, Sort::Newest), (Some("e"), Sort::Title)] {
        let mut posts = posts::query!(user_id = 1);
        let filtered = term.is_some();
        if let Some(term) = term {
            posts = posts::filter!("title ilike :term", term = format!("%{term}%"));
        }
        posts = match sort {
            Sort::Title => posts::order_by!("title"),
            Sort::Newest => posts::order_by!("id desc"),
        };

        let total: u64 = posts.count().run(pool).await?;
        let rows: Vec<posts::Row> = posts.limit(20).offset(0).run(pool).await?;
        assert_eq!((total, rows.len()), if filtered { (1, 1) } else { (2, 2) });

        let drafts = posts::filter!("published_at is null");
        let everything = posts.run(pool).await?; // still unfiltered
        assert_eq!((drafts.count().run(pool).await? + published(&posts).count().run(pool).await?, everything.len()), (total, rows.len()));

        posts = posts::filter!("id = any(:ids)", ids = vec![1, 2, 3]);
        assert_eq!(posts.count().run(pool).await?, total);

        let discussed = posts::filter!("exists (select 1 from comments c where c.post_id = posts.id)");
        assert_eq!(discussed.count().run(pool).await?, 0);

        let untitled = posts::filter!(drafts, "title = ''");
        assert!(untitled.run(pool).await?.is_empty());
        println!("dynamic     {total} {}", drafts.sql());
    }
    let Search { term, statuses } = reylo::serde_json::from_str(r#"{"term": "h%", "statuses": ["draft"]}"#).expect("a search");
    let posts = posts::query!(user_id = 1);
    let posts = posts::filter!("title like :term and status = any(:statuses)", term = term.expect("a term"));
    assert_eq!(posts.run(pool).await?[0].title, "hello");
    Ok(())
}
