//! Each statement is typed from the database as the crate compiles.

#[reylo::sql("
    select id, name, email, role, created_at
    from users
    where id = :id
")]
pub mod get_user {}

#[reylo::sql("
    select p.id, p.title, p.body, u.name as author
    from posts p
    join users u on u.id = p.user_id
    where u.role = :role
    order by p.id
")]
pub mod list_posts {}

#[reylo::sql("
    insert into posts (user_id, title, body)
    values (:user_id, :title, :body)
    returning id, title
")]
pub mod create_post {}

/// Filtered, sorted and paged as it runs, by `search` in main.rs.
#[reylo::sql("
    select p.id, p.title, u.name as author
    from posts p
    join users u on u.id = p.user_id
")]
pub mod posts {}

#[cfg(test)]
mod tests {
    use super::{create_post, get_user, list_posts};
    use sqlx::PgPool;

    async fn pool() -> PgPool {
        dotenvy::dotenv().ok();
        PgPool::connect(&std::env::var("DATABASE_URL").expect("DATABASE_URL")).await.expect("the database")
    }

    #[tokio::test]
    async fn get_user_finds_ada_and_nobody_for_an_id_nobody_has() -> sqlx::Result<()> {
        let pool = pool().await;
        let ada = get_user::Query { id: 1 }.run(&pool).await?.expect("ada");
        assert_eq!((ada.name.as_str(), ada.role), ("ada", get_user::UserRole::Admin));
        assert!(ada.created_at <= jiff::Timestamp::now());
        assert!(get_user::Query { id: 999 }.run(&pool).await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn create_post_returns_the_new_row_which_list_posts_then_lists() -> sqlx::Result<()> {
        // The transaction is rolled back as it's dropped, so the test leaves no row behind.
        let mut tx = pool().await.begin().await?;
        let post = create_post::Query { user_id: 1, title: "From the test", body: Some("draft") }.run(&mut *tx).await?;
        assert_eq!(post.title, "From the test");

        let posts = list_posts::Query { role: list_posts::UserRole::Admin }.run(&mut *tx).await?;
        assert_eq!(posts.iter().take(2).map(|p| p.title.as_str()).collect::<Vec<_>>(), ["Hello", "Again"]);
        assert_eq!(posts[1].body, None);
        assert!(posts.iter().all(|p| p.author == "ada"));
        assert_eq!(posts.last().map(|p| p.id), Some(post.id));
        Ok(())
    }
}
