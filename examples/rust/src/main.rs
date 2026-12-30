mod queries;

use queries::{create_post, get_user, list_posts};
use sqlx::PgPool;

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
    Ok(())
}
