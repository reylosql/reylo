//! Queries written by `reylo generate:rust-sqlx` into one file (src/queries.rs, from src/queries/),
//! and by a build script into OUT_DIR (src/reports/), run. Each `let` names the type the module holds.

mod queries;

mod reports {
    include!(concat!(env!("OUT_DIR"), "/reports.rs"));
}

#[tokio::main]
async fn main() -> Result<(), sqlx::Error> {
    let pool = sqlx::PgPool::connect(&std::env::var("DATABASE_URL").expect("DATABASE_URL names the demo database")).await?;

    let user: Option<queries::get_user::Row> = queries::get_user::Query { id: 1 }.run(&pool).await?;
    let name: &String = &user.as_ref().expect("ada").name;
    println!("1. by key        {user:?} ({name})");

    let n: i64 = queries::count_users::Query.run(&pool).await?.n;
    println!("2. count(*)      {n}");

    let rows: Vec<reports::post_counts::Row> = reports::post_counts::Query.run(&pool).await?;
    // Each group has its user, so max(joined) is never NULL.
    let joined: &reylo::sqlx::types::chrono::DateTime<reylo::sqlx::types::chrono::Utc> = &rows[0].joined;
    println!("3. build script  {rows:?} ({joined})");

    // One file declares each enum type once, so one query's value of it is another's parameter.
    let moods = reports::moods::Query.run(&pool).await?;
    let bob: reports::enums::public::Mood = moods[1].mood.expect("bob");
    let same: reports::Mood = bob;
    let sad = reports::sad_users::Query { mood: same }.run(&pool).await?;
    println!("4. shared enum   {moods:?} {sad:?}");
    // One whose `where` leaves a single label gives the same type, with every variant.
    let ada: reports::Mood = reports::cheerful::Query.run(&pool).await?[0].mood;
    assert!(match ada {
        reports::Mood::Ok => moods[0].mood == Some(ada),
        reports::Mood::Sad => false,
    });

    // A list of either file filters and sorts as one in an attribute does, in the scope that uses its module or not.
    let members = reports::members::query!();
    let sad = reports::members::filter!("mood = :mood", mood = same).run(&pool).await?;
    assert_eq!(sad.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["bob"]);
    assert_eq!(members.count().run(&pool).await?, 2);
    use queries::members_by_name;
    let members_by_name: members_by_name::List = members_by_name::query!(name = "%");
    let first = members_by_name::order_by!("id desc").limit(1).run(&pool).await?;
    assert_eq!(first[0].name, "bob");

    // ipnet's type, as the crate's reylo feature picks, which a build script reads from Cargo.
    use reylo::sqlx::types::ipnet::IpNet;
    let within: IpNet = "10.0.0.0/8".parse().expect("a network");
    let hosts: Vec<reports::networks::Row> = reports::networks::Query { within }.run(&pool).await?;
    let (addr, net): (IpNet, Option<IpNet>) = (hosts[0].addr, hosts[0].net);
    assert_eq!((hosts.len(), addr.to_string(), net.map(|n| n.to_string())), (1, "10.0.0.5/8".into(), Some("10.0.0.0/8".into())));
    let found = reports::hosts_in_net::Query { net: within }.run(&pool).await?;
    assert_eq!(found.iter().map(|r| r.id).collect::<Vec<_>>(), [1]);
    // A cidr parameter with bits set past its prefix is refused, not matched as 10.0.0.0/8.
    assert!(reports::hosts_in_net::Query { net: addr }.run(&pool).await.is_err());
    println!("5. ipnet         {}", reylo::serde_json::to_string(&hosts).expect("json"));
    Ok(())
}
