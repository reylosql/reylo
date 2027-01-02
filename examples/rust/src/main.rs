mod queries;

use queries::{create_post, get_user, list_posts, posts};
use sqlx::PgPool;

/// The newest posts, those whose title holds `term` where there is one.
async fn search(pool: &PgPool, term: Option<&str>, page: u64) -> sqlx::Result<(u64, Vec<posts::Row>)> {
    let mut posts = posts::query!();
    if let Some(term) = term {
        posts = posts::filter!("title ilike :term", term = format!("%{term}%"));
    }
    let total = posts.count().run(pool).await?;
    let rows = posts::order_by!("id desc").limit(10).offset(page * 10).run(pool).await?;
    Ok((total, rows))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv().ok();
    let pool = PgPool::connect(&std::env::var("DATABASE_URL")?).await?;

    // Option<get_user::Row>
    let user = get_user::Query { id: 1 }.run(&pool).await?;
    if let Some(user) = user {
        println!("{} ({}) joined {}", user.name, user.role.label(), user.created_at);
    }

    // create_post::Row
    let post = create_post::Query { user_id: 1, title: "From main.rs", body: None }.run(&pool).await?;
    println!("created #{} {}", post.id, post.title);

    // Vec<list_posts::Row>
    let posts = list_posts::Query { role: list_posts::UserRole::Admin }.run(&pool).await?;
    for post in posts {
        println!("#{} {} by {}", post.id, post.title, post.author);
    }

    let (total, found) = search(&pool, Some("again"), 0).await?;
    println!("{total} titled like \"again\", the newest {}", found[0].title);
    Ok(())
}
