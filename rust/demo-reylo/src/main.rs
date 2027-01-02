//! The demo's statements, run. Each `let` names the type the macro gave, so building this crate is
//! the check; running it shows the rows.

mod filters;
mod json;
mod queries;

use futures_util::TryStreamExt;
use queries::*;
use reylo::Enum;

#[reylo::sqlx::sql("select count(*) as n from users")]
mod by_driver {}

async fn inline(pool: &sqlx::PgPool) -> sqlx::Result<()> {
    let count: i64 = reylo::query!("select count(*) as n from users").run(pool).await?.n;
    assert_eq!(count, 2);
    // The same macros, by their driver's name.
    let named: i64 = reylo::sqlx::query!("select count(*) as n from users").run(pool).await?.n;
    assert_eq!((named, by_driver::Query.run(pool).await?.n), (count, count));
    let id = 1;
    let user = reylo::query!("select name, mood, jsonb_build_object('id', id) as profile from users where id = $1", id).run(pool).await?.expect("ada");
    let profile_id: i32 = user.profile.0.id;
    assert_eq!((user.name.as_str(), profile_id), ("ada", id));
    // What returns nothing is nothing inside JSON too.
    let told = reylo::query!("select json_build_object('told', pg_notify('users', 'ada')) as d").run(pool).await?;
    let _ = told.d.0.told;
    // A forwarded literal captures at its caller, not the local in the forwarding macro.
    macro_rules! lookup {
        ($sql:literal) => {{
            let id = 2;
            let _ = id;
            reylo::query!($sql)
        }};
    }
    let captured = lookup!("select name from users where id = :id /* :not_a_parameter */").run(pool).await?.expect("ada");
    assert_eq!(captured.name, user.name);
    let r#gen = id;
    let keyword = reylo::query!("select name as gen from users where id = :gen").run(pool).await?.expect("ada");
    assert_eq!(keyword.r#gen, user.name);
    macro_rules! by_name {
        ($arg:expr) => { reylo::query!("select id from users where name = :name", $arg) };
    }
    mod __reylo_sql {
        pub const SQL: &str = "ada";
    }
    let found = by_name!(name = __reylo_sql::SQL).run(pool).await?;
    assert_eq!(found[0].id, id);
    let found = by_name!(name = &format!("a{}", "da")).run(pool).await?;
    assert_eq!(found[0].id, id);
    // sqlx 0.9 encodes the text before stream returns.
    let mut found = {
        let name = user.name.clone();
        by_name!(name = &name).stream(pool)
    };
    assert_eq!(found.try_next().await?.expect("ada").id, id);
    let mood: Mood = user.mood.expect("mood").cast();
    assert!(matches!(mood, Mood::Ok));
    let users = reylo::query!("select id from users where mood = :mood", mood = mood.cast()).run(pool).await?;
    assert_eq!(users[0].id, id);
    let doc = serde_json::json!({ "name": "ada" });
    let name = reylo::query!("select $1::jsonb ->> 'name' as name", doc).run(pool).await?.name;
    assert_eq!(name.as_deref(), Some("ada"));

    // Each statement is sent with the file it is in, which the project file's `sqlcommenter` turns off.
    let sent = reylo::query!("select current_query() as text").run(pool).await?.text;
    assert_eq!(sent.as_deref(), Some("select current_query() as text /*file='src%2Fmain.rs'*/"));

    let mut conn = pool.acquire().await?;
    let post = reylo::query!("select status, case when id = 1 then 'ok' else 'sad' end as mood from posts where id = :id").run(&mut *conn).await?.expect("post");
    assert_eq!(post.status.label(), "draft");
    assert_eq!(post.status.cast::<Publication>(), Publication::Draft);
    assert_eq!(post.mood.cast::<Mood>(), Mood::Ok);
    let ids = vec![1, 2];
    let mut stream = reylo::query!("select name from users where id = any($1::int[]) order by id", ids).stream(&mut *conn);
    assert_eq!(stream.try_next().await?.expect("first").name, "ada");
    assert_eq!(stream.try_next().await?.expect("second").name, "bob");
    assert!(stream.try_next().await?.is_none());

    let mut tx = pool.begin().await?;
    let changed: u64 = reylo::query!("update users set name = $2 where id = $1", id, "new").run(&mut *tx).await?;
    assert_eq!(changed, 1);
    let row = reylo::query!("select id from users where id = :id and name = :name", name = "new",).run(&mut *tx).await?;
    assert_eq!(row.expect("updated").id, id);
    let names: Vec<_> = reylo::query!("select name from users order by id").stream(&mut *tx).try_collect().await?;
    assert_eq!(names[0].name, "new");
    tx.rollback().await
}

#[reylo::sql("select * from contacts order by id")]
mod all_contacts {}

#[reylo::sql("select c as entry from contacts c")]
mod contact_rows {}

#[reylo::sql("select array_agg(c) as entries from contacts c")]
mod contact_arrays {}

#[reylo::sql("select d as card from cards d")]
mod card_rows {}

#[reylo::sql("select to_jsonb(input.contact) as contact, to_jsonb(input.contacts) as contacts, to_jsonb(input.card) as card from :input::row(contact contacts, contacts contacts[], card cards) as input")]
mod echo_contacts {}

#[reylo::sql("select r.flagged from :rows::rows(flagged flagged) as r")]
mod echo_flagged {}

#[reylo::sql("select r.id, r.doc from :rows::rows(id int not null, doc jsonb not null, note jsonb) as r")]
mod json_rows {}

#[reylo::sql("select r.docs from :entries::rows(docs jsonb[]) as r")]
mod echo_docs {}

#[reylo::sql("select r.home from :rows::rows(home mailing_address not null) as r")]
mod home_rows {}

#[reylo::sql("select r.id, r.doc from :rows::rows(id int not null, doc jsonb not null, note jsonb) as r")]
mod own_rows {
    pub struct Params {
        pub rows: Vec<serde_json::Value>,
    }
}

#[reylo::sql("select r.total::text as total, (r.at at time zone 'utc')::text as at, (r.starts)::text as starts, r.took::text as took from :rows::rows(total numeric(6,2) not null, at timestamptz not null, starts time(3) not null, took interval not null) as r")]
mod own_limits {
    pub struct Params {
        pub rows: Vec<serde_json::Value>,
    }
}

#[tokio::main]
async fn main() -> Result<(), sqlx::Error> {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL names the demo database");
    let pool = sqlx::PgPool::connect(&url).await?;
    inline(&pool).await?;
    json::held(&pool).await;
    filters::run(&pool).await?;

    let rows = names_and_titles::Query.run(&pool).await?;
    let title: &Option<String> = &rows[rows.len() - 1].title;
    println!("1. left join    {rows:?} (bob's title: {title:?})");

    let row = count_users::Query.run(&pool).await?;
    let n: i64 = row.n;
    println!("2. count(*)     {n}");

    let rows = display_names::Query.run(&pool).await?;
    let display: &String = &rows[1].display;
    println!("3. coalesce     {rows:?} ({display})");

    let rows = titles_by_author::Query { author: 1 }.run(&pool).await?;
    println!("4. :author      {rows:?}");

    let user: Option<get_user::Row> = get_user::Query { id: 2 }.run(&pool).await?;
    println!("5. by key       {user:?} ({})", user.as_ref().map_or("none", |u| u.display_name()));

    let profile = get_profile::Query { id: 1 }.run(&pool).await?.expect("ada").profile.0;
    let (id, name): (i32, &String) = (profile.id, &profile.name);
    println!("6. jsonb        {profile:?} ({id}, {name})");
    for (id, want) in [(1, serde_json::json!({ "name": "ada", "nickname": "countess", "draft": { "title": "hello", "nickname": "countess" } })), (2, serde_json::json!({ "name": "bob" }))] {
        let card = user_card::Query { id }.run(&pool).await?.expect("a user").card.0;
        let (nickname, title): (Option<&String>, Option<&String>) = (card.nickname.as_ref(), card.draft.as_ref().map(|d| &d.title));
        assert_eq!((nickname.is_some(), title.is_some()), (id == 1, id == 1));
        assert_eq!(serde_json::to_value(&card).unwrap(), want);
    }

    let rows = post_tags::Query.run(&pool).await?;
    let tags: &Vec<Option<String>> = &rows[1].tags;
    println!("7. text[]       {rows:?} ({tags:?})");

    let row = user_details::Query { id: 1 }.run(&pool).await?.expect("ada");
    let since: reylo::sqlx::postgres::types::PgInterval = row.since;
    let (joined, token, balance): (reylo::sqlx::types::chrono::DateTime<reylo::sqlx::types::chrono::Utc>, reylo::sqlx::types::Uuid, reylo::sqlx::types::Decimal) = (row.joined, row.token, row.balance);
    println!("8. types        mood {:?} ({}), joined {joined}, token {token}, balance {balance}, since {since:?}", row.mood, row.mood.map_or("none", |m| m.label()));

    let sad = users_by_mood::Query { mood: users_by_mood::Mood::Sad }.run(&pool).await?;
    println!("9. :mood        {sad:?}");

    let page = user_page(&pool, 1).await?.expect("ada");
    println!("10. composed    {} {}", page.user, serde_json::to_string(&page).expect("json"));

    let mut tx = pool.begin().await?;
    let changed: u64 = set_nickname::Query { nickname: Some("b"), id: 2 }.run(&mut *tx).await?;
    tx.rollback().await?;
    println!("11. write       {changed} changed");

    let rows = post_statuses::Query.run(&pool).await?;
    let status: post_statuses::Status = rows[0].status;
    assert_eq!(status, post_statuses::Status::Draft);
    let reflected: Publication = status.cast();
    assert_eq!(reflected, Publication::Draft);
    println!("12. CHECK list  {rows:?} ({}, {reflected:?})", status.label());

    let post = get_post::Query { id: 1 }.run(&pool).await?.expect("hello");
    let own: PostStatus = post.status;
    assert_eq!(own, PostStatus::Draft);
    println!("13. own enum    {post:?}");

    let mut tx = pool.begin().await?;
    let changed = set_post_status::Query { status: PostStatus::Published, id: 1 }.run(&mut *tx).await?;
    let published = get_post::Query { id: 1 }.run(&mut *tx).await?.expect("hello").status;
    let by_label = posts_by_publication::Query { status: Publication::Published }.run(&mut *tx).await?;
    let by_labels = posts_by_publications::Query { statuses: vec![Publication::Draft, Publication::Published] }.run(&mut *tx).await?;
    tx.rollback().await?;
    assert_eq!(published, PostStatus::Published);
    assert_eq!(by_label.iter().map(|p| p.id).collect::<Vec<_>>(), [1]);
    assert_eq!(by_labels.iter().map(|p| p.id).collect::<Vec<_>>(), [1, 2]);
    let codes = publication_codes::Query { status: post_statuses::Status::Published, statuses: vec![post_statuses::Status::Draft] }.run(&pool).await?;
    assert_eq!(codes.code, "P");
    assert_eq!(codes.codes, [Some(String::from("D"))]);
    println!("14. own param   {changed} changed, now {published:?}, found by its label");

    let moods = user_moods::Query.run(&pool).await?;
    let mood: Option<Mood> = moods[1].mood;
    assert_eq!((moods[1].id, mood), (2, Some(Mood::Sad)));
    println!("15. own row     {moods:?}");

    // One query's enum as another's, and the crate's as a query's: the same database enum.
    let ada = user_details::Query { id: 1 }.run(&pool).await?.expect("ada").mood.expect("ok");
    let as_param: users_by_mood::Mood = ada.cast();
    let sad: users_by_mood::Mood = Mood::Sad.cast();
    let ok = users_by_mood::Query { mood: as_param }.run(&pool).await?;
    println!("16. cast        {ok:?} {sad:?} ({})", Mood::Ok.label());

    // A list the statement names, cast into a CHECK column's enum of three values, and into the
    // Postgres enum type, the module's and the crate's.
    let planned = planned_states::Query.run(&pool).await?;
    let mut tx = pool.begin().await?;
    let changed = set_task_state::Query { state: planned[0].state.cast(), id: 1 }.run(&mut *tx).await?;
    tx.rollback().await?;
    let sad = users_by_mood::Query { mood: planned[0].mood.cast() }.run(&pool).await?;
    let reflected: Mood = planned[1].mood.cast();
    assert_eq!((changed, reflected), (0, Mood::Ok));
    let code: ReflectedCode = all_codes::Code::V199.cast();
    assert_eq!(code.label(), "v199");
    println!("17. widen       {planned:?} {changed} changed, {sad:?}, {} of 200", code.label());

    let mut titles = titles_by_author::Query { author: 1 }.stream(&pool);
    let mut streamed = Vec::new();
    while let Some(row) = titles.try_next().await? {
        streamed.push(row.title);
    }
    assert_eq!(streamed.len(), 2);
    println!("18. stream      {streamed:?}");
    println!("19. SQL         {}", get_user::SQL.trim());

    use reylo::sqlx::postgres::types::{PgCircle, PgHstore, PgPoint};
    let place = get_place::Query { id: 1 }.run(&pool).await?.expect("place 1");
    let pin: PgPoint = place.pin.clone();
    assert_eq!((pin.x, pin.y), (1.5, -2.0));
    let reach: &PgCircle = &place.reach;
    assert_eq!((reach.x, reach.y, reach.radius), (1.0, 2.0, 3.0));
    assert_eq!((place.route.closed, place.route.points.len(), place.outline.points.len()), (false, 2, 3));
    let attrs: &PgHstore = &place.attrs;
    assert_eq!((attrs.get("color"), attrs.get("size")), (Some(&Some("red".to_string())), Some(&None)));
    let mut tx = pool.begin().await?;
    let attrs: PgHstore = [("color".to_string(), Some("blue".to_string()))].into_iter().collect();
    let changed = move_place::Query { pin: PgPoint { x: 0.25, y: 1e300 }, attrs, id: 1 }.run(&mut *tx).await?;
    let moved = get_place::Query { id: 1 }.run(&mut *tx).await?.expect("place 1");
    tx.rollback().await?;
    assert_eq!((changed, moved.pin.x, moved.pin.y, moved.attrs.len()), (1, 0.25, 1e300, 1));
    println!("20. geometry    {place:?}");

    let slept = nap::Query.run(&pool).await?.slept;
    println!("21. void        {slept:?}");

    let skip: Vec<i32> = vec![1];
    let others = users_but::Query { skip }.run(&pool).await?;
    assert_eq!(others.iter().map(|r| r.id).collect::<Vec<_>>(), [2]);
    println!("22. int[] param {others:?}");

    let near = pgvector::Vector::from(vec![1.0, 2.0, -3.0]);
    let item = nearest_item::Query { near }.run(&pool).await?.expect("an item");
    let embedding: pgvector::Vector = item.embedding.clone();
    assert_eq!((item.id, embedding.to_vec()), (1, vec![1.0, 2.5, -3.0]));
    println!("23. vector      {item:?} {}", serde_json::to_string(&embedding).expect("json"));
    let declared = nearest_item_id::Query { near: pgvector::Vector::from(vec![0.0, 0.0, 1.0]) }.run(&pool).await?;
    assert_eq!(declared.map(|r| r.id), Some(2));
    let text = vector_text::Query { near: vec![1.0, 2.0, 3.0] }.run(&pool).await?.near;
    assert!(format!("{text:?}").contains("[1,2,3]"), "{text:?}");

    let mut tx = pool.begin().await?;
    let inserted = insert_resource::Query { kind: insert_resource::ResourceKind::MOVIE }.run(&mut *tx).await?;
    tx.rollback().await?;
    assert_eq!(inserted.kind, insert_resource::ResourceKind::MOVIE);
    println!("24. \"Enum\"      {inserted:?}");

    let renamed = nearest_item_renamed::Query { near: pgvector::Vector::from(vec![0.0, 0.0, 1.0]) }.run(&pool).await?;
    assert_eq!(renamed.map(|r| r.id), Some(2));
    let order = orders_by_state::Query { state: orders_by_state::Check::Paid }.run(&pool).await?.remove(0);
    assert_eq!((order.entry.id, order.entry.state, order.entries.len(), order.state), (2, orders_by_state::Check::Paid, 1, orders_by_state::Check::Paid));
    let kinds = resource_kinds::Query { kinds: vec![resource_kinds::ResourceKind::BOOK, resource_kinds::ResourceKind::MOVIE] }.run(&pool).await?.kinds;
    let shown = format!("{kinds:?}");
    assert!(shown.find("BOOK").is_some_and(|b| shown.find("MOVIE").is_some_and(|m| b < m)), "{shown}");
    println!("25. enum[]      {kinds:?}");

    let none = vectors_text::Query { near: None }.run(&pool).await?.shown;
    let some = vectors_text::Query { near: Some(vec![pgvector::Vector::from(vec![1.0, 2.0])]) }.run(&pool).await?.shown;
    assert!(format!("{none:?}") == "None" && format!("{some:?}").contains("[1,2]"), "{none:?} {some:?}");

    let shown = vector_from_text::Query { v: "[1,2]".to_string() }.run(&pool).await?.shown;
    assert!(format!("{shown:?}").contains("[1,2]"), "{shown:?}");
    let n = count_vectors::Query { vs: vec![Some(pgvector::Vector::from(vec![1.0])), None] }.run(&pool).await?.n;
    assert_eq!(format!("{n:?}"), "Some(2)");
    let row = dimensions::Query { v: pgvector::Vector::from(vec![1.0, 2.0]) }.run(&pool).await?;
    println!("26. dimensions  {}", serde_json::to_string(&row).expect("json"));
    let by_values = nearest_item_by_values::Query { near: vec![0.0, 0.0, 1.0] }.run(&pool).await?;
    assert_eq!(by_values.map(|r| r.id), Some(2));

    use reylo::sqlx::types::{ipnetwork::IpNetwork, mac_address::MacAddress, BitVec};
    let host = get_host::Query { id: 1 }.run(&pool).await?.expect("host 1");
    let (addr, net, mac): (IpNetwork, Option<IpNetwork>, MacAddress) = (host.addr, host.net, host.mac);
    let (flags, mask, nets): (&BitVec, &Option<BitVec>, &Vec<Option<IpNetwork>>) = (&host.flags, &host.mask, &host.nets);
    assert_eq!((addr.to_string(), net.map(|n| n.to_string()), mac.to_string()), ("10.0.0.5/8".into(), Some("10.0.0.0/8".into()), "08:00:2B:01:02:03".into()));
    assert_eq!((flags.iter().collect::<Vec<_>>(), mask.as_ref().map(|m| m.len())), (vec![true, false, true], Some(2)));
    assert_eq!(nets.iter().map(|n| n.map(|n| n.to_string())).collect::<Vec<_>>(), [Some("192.168.0.0/16".to_string())]);
    println!("27. inet        {host:?}");
    let within: IpNetwork = "10.0.0.0/8".parse().expect("a network");
    let found = hosts_matching::Query { within, mac, flags: flags.clone() }.run(&pool).await?;
    assert_eq!(found.iter().map(|r| r.id).collect::<Vec<_>>(), [1]);
    let mut tx = pool.begin().await?;
    let net: IpNetwork = "172.16.0.0/12".parse().expect("a network");
    let changed = set_networks::Query { net: Some(net), nets: vec![net, within], id: 2 }.run(&mut *tx).await?;
    let set = get_host::Query { id: 2 }.run(&mut *tx).await?.expect("host 2");
    assert_eq!((changed, set.net, set.nets), (1, Some(net), vec![Some(net), Some(within)]));
    // A cidr with bits set past its prefix: refused, not stored as 172.16.0.0/12.
    let host_bits: IpNetwork = "172.16.0.1/12".parse().expect("a network");
    assert!(set_networks::Query { net: Some(host_bits), nets: vec![], id: 2 }.run(&mut *tx).await.is_err());
    tx.rollback().await?;
    assert!(set_networks::Query { net: None, nets: vec![host_bits], id: 2 }.run(&pool).await.is_err());
    assert!(cidr_text::Query { net: host_bits }.run(&pool).await.is_err());
    let shown = cidr_text::Query { net }.run(&pool).await?.shown;
    assert!(format!("{shown:?}").contains("\"172.16.0.0/12\""), "{shown:?}");
    let macs = macs::Query.run(&pool).await?;
    println!("28. macaddr     {}", serde_json::to_string(&macs).expect("json"));

    let near = pgvector::HalfVector::from_f32_slice(&[1.0, 2.0, -3.0]);
    let row = nearest_half::Query { near: near.clone() }.run(&pool).await?.expect("a halfvec");
    let half: pgvector::HalfVector = row.half;
    assert_eq!((row.id, half.to_vec().into_iter().map(f32::from).collect::<Vec<_>>()), (1, vec![1.0, 2.5, -3.0]));
    let shown = halfvec_text::Query { near: near.clone() }.run(&pool).await?.shown;
    assert!(format!("{shown:?}").contains("\"[1,2,-3]\""), "{shown:?}");
    let none = halfvecs_text::Query { near: None }.run(&pool).await?.shown;
    let some = halfvecs_text::Query { near: Some(vec![near]) }.run(&pool).await?.shown;
    assert!(none.is_none() && format!("{some:?}").contains("[1,2,-3]"), "{none:?} {some:?}");
    let shown = halfvec_from_text::Query { v: "[1,2]".to_string() }.run(&pool).await?.shown;
    assert!(format!("{shown:?}").contains("[1,2]"), "{shown:?}");
    // Statements of the same text on one connection, which sqlx keeps prepared by their text: a value
    // and a text bound to each, in both orders, each declared the parameter's own type.
    let mut conn = pool.acquire().await?;
    let from_values = halfvec_text::Query { near: pgvector::HalfVector::from_f32_slice(&[1.0, 2.0]) }.run(&mut *conn).await?.shown;
    let from_text = halfvec_from_text::Query { v: "[1,2]".to_string() }.run(&mut *conn).await?.shown;
    assert_eq!(format!("{from_values:?}"), format!("{from_text:?}"));
    let from_text = vector_from_text::Query { v: "[1,2]".to_string() }.run(&mut *conn).await?.shown;
    let from_values = vector_text::Query { near: vec![1.0, 2.0] }.run(&mut *conn).await?.near;
    assert_eq!(format!("{from_values:?}"), format!("{from_text:?}"));
    drop(conn);
    println!("29. halfvec     {:?}", half.to_vec());

    let d = get_domained::Query { id: 1 }.run(&pool).await?.expect("domained 1");
    let (addr, net, mac): (IpNetwork, IpNetwork, MacAddress) = (d.addr, d.net, d.mac);
    let (flags, mask, half, embedding): (&BitVec, &BitVec, &pgvector::HalfVector, &pgvector::Vector) = (&d.flags, &d.mask, &d.half, &d.embedding);
    assert_eq!((addr.to_string(), net.to_string(), mac.to_string()), ("10.0.0.5/8".into(), "10.0.0.0/8".into(), "08:00:2B:01:02:03".into()));
    assert_eq!((flags.len(), mask.len(), half.to_vec().len(), embedding.to_vec()), (3, 2, 3, vec![1.0, 2.5, -3.0]));
    let set = |addr: IpNetwork, net: IpNetwork| set_domained::Query { addr, net, mac, flags: flags.clone(), mask: mask.clone(), half: half.clone(), embedding: embedding.clone(), id: 1 };
    let mut tx = pool.begin().await?;
    assert_eq!(set(addr, net).run(&mut *tx).await?, 1);
    tx.rollback().await?;
    // The domain's own check, run by the database: an IPv6 address refused.
    let mut tx = pool.begin().await?;
    assert!(set("::1".parse().expect("an address"), net).run(&mut *tx).await.is_err());
    tx.rollback().await?;
    // A cidr domain bound as a cidr: host bits refused, not zeroed.
    let mut tx = pool.begin().await?;
    assert!(set(addr, "10.0.0.5/8".parse().expect("a network")).run(&mut *tx).await.is_err());
    tx.rollback().await?;
    println!("30. domains     {d:?}");

    let a = get_domain_arrays::Query { id: 1 }.run(&pool).await?.expect("domain_arrays 1");
    let (addrs, nets, macs): (&Vec<Option<IpNetwork>>, &Vec<Option<IpNetwork>>, &Vec<Option<MacAddress>>) = (&a.addrs, &a.nets, &a.macs);
    let (flags, masks): (&Vec<Option<BitVec>>, &Vec<Option<BitVec>>) = (&a.flags, &a.masks);
    let (halves, embeddings): (&Vec<Option<pgvector::HalfVector>>, &Vec<Option<pgvector::Vector>>) = (&a.halves, &a.embeddings);
    let shown = |v: &Vec<Option<IpNetwork>>| v.iter().map(|n| n.map(|n| n.to_string())).collect::<Vec<_>>();
    assert_eq!((shown(addrs), shown(nets)), (vec![Some("10.0.0.5/8".to_string())], vec![Some("10.0.0.0/8".to_string()), Some("192.168.0.0/16".to_string())]));
    assert_eq!((macs.len(), flags.len(), masks.len(), halves.len()), (1, 1, 2, 1));
    assert_eq!(embeddings.iter().map(|e| e.as_ref().map(|e| e.to_vec())).collect::<Vec<_>>(), [Some(vec![1.0, 2.5, -3.0]), Some(vec![0.0, 0.0, 1.0])]);
    let all = |v: &Vec<Option<IpNetwork>>| v.iter().flatten().copied().collect::<Vec<_>>();
    let set = |nets: Vec<IpNetwork>| set_domain_arrays::Query {
        addrs: all(addrs),
        nets,
        macs: macs.iter().flatten().copied().collect(),
        flags: flags.iter().flatten().cloned().collect(),
        masks: masks.iter().flatten().cloned().collect(),
        halves: halves.iter().flatten().cloned().collect(),
        embeddings: embeddings.iter().flatten().cloned().collect(),
        id: 1,
    };
    let mut tx = pool.begin().await?;
    assert_eq!(set(all(nets)).run(&mut *tx).await?, 1);
    let written = get_domain_arrays::Query { id: 1 }.run(&mut *tx).await?.expect("domain_arrays 1");
    tx.rollback().await?;
    assert_eq!(written, a);
    // A cidr in an array of a cidr domain, bound as a cidr: host bits refused, not zeroed.
    let mut tx = pool.begin().await?;
    assert!(set(vec!["10.0.0.5/8".parse().expect("a network")]).run(&mut *tx).await.is_err());
    tx.rollback().await?;
    println!("31. domain[]    {a:?}");

    // Statements of the same text with their parameters declared as other types, on one connection,
    // in both orders: each is bound as the parameter's own type, so the statement sqlx keeps prepared
    // for the first reads every later one's value right.
    let mut conn = pool.acquire().await?;
    let plain = next_id::Query { id: 41 }.run(&mut *conn).await?.next;
    let own = next_user_id::Query { id: UserId(41) }.run(&mut *conn).await?.next;
    let small = next_small_id::Query { id: 41 }.run(&mut *conn).await?.next;
    assert_eq!((format!("{plain:?}"), format!("{own:?}"), format!("{small:?}")), ("42".into(), "42".into(), "42".into()));
    drop(conn);
    let mut conn = pool.acquire().await?;
    let small = next_small_id::Query { id: 6 }.run(&mut *conn).await?.next;
    let plain = next_id::Query { id: 6 }.run(&mut *conn).await?.next;
    assert_eq!((format!("{small:?}"), format!("{plain:?}")), ("7".into(), "7".into()));
    let own = user_doc_name::Query { doc: Profile { name: "ada".into() } }.run(&mut *conn).await?.name;
    let plain = doc_name::Query { doc: serde_json::json!({ "name": "bob" }) }.run(&mut *conn).await?.name;
    assert_eq!((own.as_deref(), plain.as_deref()), (Some("ada"), Some("bob")));
    drop(conn);
    let ids: Ids = vec![2, 1];
    let found = users_in::Query { ids }.run(&pool).await?;
    assert_eq!(found.iter().map(|r| r.id).collect::<Vec<_>>(), [1, 2]);
    let mut tx = pool.begin().await?;
    let cleared: MaybeName = None;
    assert_eq!(rename_nickname::Query { nickname: cleared, id: 1 }.run(&mut *tx).await?, 1);
    assert_eq!(set_nickname::Query { nickname: Some("ada"), id: 1 }.run(&mut *tx).await?, 1);
    tx.rollback().await?;
    let moods: Moods = vec![Mood::Sad];
    let sad = users_by_moods::Query { moods }.run(&pool).await?;
    assert_eq!(sad.iter().map(|r| r.id).collect::<Vec<_>>(), [2]);
    println!("32. declared    {plain:?} {found:?} {sad:?}");

    // Structured parameters: `::rows(…)` and `::row(…)`, defaults by `?`, wire codecs and overrides.
    let mut tx = pool.begin().await?;
    let inserted = insert_users::Query {
        users: vec![
            insert_users::User {
                id: 10,
                name: "grace".into(),
                nickname: None,
                mood: Some(insert_users::Mood::Ok),
                balance: None,
            },
            insert_users::User {
                id: 11,
                name: "linus".into(),
                nickname: Some("torvalds".into()),
                mood: None,
                balance: Some("42.50".parse().expect("decimal")),
            },
        ],
    }
    .run(&mut *tx)
    .await?;
    assert_eq!(inserted.len(), 2);
    assert_eq!((inserted[0].id, inserted[0].nickname.as_deref(), inserted[0].balance.to_string().as_str()), (10, None, "0.00"));
    assert_eq!((inserted[1].id, inserted[1].nickname.as_deref(), inserted[1].balance.to_string().as_str()), (11, Some("torvalds"), "42.50"));
    let added_posts = insert_posts::Query {
        posts: vec![
            insert_posts::Post { author_id: 10, title: "defaulted".into(), tags: None, status: None },
            insert_posts::Post { author_id: 10, title: "explicit".into(), tags: Some(vec![]), status: Some(insert_posts::Status::Published) },
            insert_posts::Post { author_id: 11, title: "tagged".into(), tags: Some(vec![Some("rust".into()), None]), status: None },
        ],
    }
    .run(&mut *tx)
    .await?;
    assert_eq!(
        added_posts.iter().map(|p| (p.title.as_str(), p.tags.clone(), p.status)).collect::<Vec<_>>(),
        vec![
            ("defaulted", vec![], insert_posts::Status::Draft),
            ("explicit", vec![], insert_posts::Status::Published),
            ("tagged", vec![Some("rust".into()), None], insert_posts::Status::Draft),
        ]
    );
    let custom = insert_custom_users::Query {
        users: vec![CustomUserRow { id: 12, name: "alan".into() }],
    }
    .run(&mut *tx)
    .await?;
    assert_eq!(custom.iter().map(|r| (r.id, r.name.as_str())).collect::<Vec<_>>(), [(12, "alan")]);
    tx.rollback().await?;

    let ts: reylo::sqlx::types::chrono::DateTime<reylo::sqlx::types::chrono::Utc> = "2026-10-15T12:34:56.78Z".parse().expect("ts");
    let echoed = read_rows::Query {
        rows: vec![
            read_rows::RowInput {
                id: 1,
                raw: vec![0x00, 0x01, 0xff],
                score: f64::INFINITY,
                pin: PgPoint { x: 1.5, y: -2.0 },
                when_at: ts,
                meta: read_rows::Meta { tag: "a".into() },
            },
            read_rows::RowInput {
                id: 2,
                raw: vec![],
                score: f64::NAN,
                pin: PgPoint { x: 0.0, y: 0.0 },
                when_at: ts,
                meta: read_rows::Meta { tag: "b".into() },
            },
        ],
    }
    .run(&pool)
    .await?;
    assert_eq!((echoed[0].id, echoed[0].raw.as_slice(), echoed[0].score, &echoed[0].pin, echoed[0].when_at, echoed[0].meta["tag"].as_str()), (1, &[0x00, 0x01, 0xff][..], f64::INFINITY, &PgPoint { x: 1.5, y: -2.0 }, ts, Some("a")));
    assert!(echoed[1].raw.is_empty() && echoed[1].score.is_nan() && echoed[1].meta["tag"] == "b");

    let single = read_user_row::Query { user: read_user_row::User { id: 7, name: "ada".into() } }.run(&pool).await?.expect("row");
    assert_eq!((single.id, single.name.as_str()), (7, "ada"));

    let vec_rows = read_vec_rows::Query {
        vectors: vec![read_vec_rows::Vector { id: 1, emb: pgvector::Vector::from(vec![-0.0, 1.5, -3.0]) }],
    }
    .run(&pool)
    .await?;
    assert_eq!((vec_rows[0].id, vec_rows[0].emb.to_vec()), (1, vec![-0.0, 1.5, -3.0]));
    println!("33. ::rows      {} inserted, {} echoed", inserted.len(), echoed.len());

    // All remaining Postgres types: timetz, ranges, composites, contrib & catalog codecs.
    let ex = get_extras::Query { id: 1 }.run(&pool).await?.expect("extras 1");
    let inline = reylo::query!("select addr from extras where id = $1", 1).run(&pool).await?.expect("extras 1");
    assert_eq!(inline.addr.zip, ex.addr.zip);
    assert_eq!(ex.clock.time.to_string(), "12:34:56.780");
    assert_eq!(ex.clock.offset.local_minus_utc(), 7200);
    assert_eq!(ex.span, reylo::sqlx::postgres::types::PgRange::from(1..5));
    let mr_ranges: Vec<reylo::sqlx::postgres::types::PgRange<i32>> = ex.spans.iter().flatten().cloned().collect();
    assert_eq!(mr_ranges.len(), 2);
    assert_eq!(ex.fr.start, std::ops::Bound::Excluded(1.5));
    assert_eq!(ex.fr.end, std::ops::Bound::Included(3.25));
    assert_eq!((ex.addr.street.as_deref(), ex.addr.zip, ex.addr.email.as_deref(), ex.addr.mood), (Some("123 Main St"), Some(94107), Some("ada@example.com"), Some(get_extras::Mood::Ok)));
    assert_eq!(ex.addr.meta.as_ref().and_then(|v| v["floor"].as_i64()), Some(2));
    assert_eq!(ex.vaddr.email.as_deref(), Some("bob@example.com"));
    assert_eq!(ex.addrs.len(), 1);
    assert_eq!((ex.ch.as_str(), ex.doc.as_str(), ex.jp.as_str()), ("r", "<note>hi</note>", r#"$."a"."b""#));
    assert_eq!((ex.mac8.as_str(), ex.lsn.as_str()), ("08:00:2b:01:02:03:04:05", "16/B374D848"));
    assert_eq!((ex.i2v.as_slice(), ex.oidv.as_slice()), (&[1i16, 2, 3][..], &[reylo::sqlx::postgres::types::Oid(23), reylo::sqlx::postgres::types::Oid(25)][..]));
    assert_eq!(ex.tsv, "'cat':3 'fat':2A,4B 'rat':1,5");
    assert_eq!(ex.tsq, "('a' | 'b') & 'c' <-> 'd'");
    assert_eq!((ex.ci.as_str(), ex.cis.len()), ("Ada", 2));
    assert_eq!((ex.path.to_string().as_str(), ex.lq.to_string().as_str(), ex.ltx.as_str()), ("Top.Science.Astronomy", "*.Astronomy.*", "Science & !History"));
    assert_eq!(ex.sv, "{1:1.5,3:-2.5}/5");

    // Round-trip every extra type back through parameters inside a rolled-back transaction.
    let mut tx = pool.begin().await?;
    let address = |a: &get_extras::MailingAddress| set_extras::MailingAddress {
        street: a.street.clone(),
        zip: a.zip,
        meta: a.meta.clone(),
        email: a.email.clone(),
        mood: a.mood.map(|m| m.cast()),
    };
    let changed = set_extras::Query {
        clock: ex.clock.clone(),
        span: ex.span.clone(),
        dates: ex.dates.clone(),
        pos: ex.pos.clone(),
        fr: ex.fr.clone(),
        input: set_extras::Input { addr: address(&ex.addr), vaddr: address(&ex.vaddr), addrs: ex.addrs.iter().map(|a| a.as_ref().map(address)).collect() },
        ch: ex.ch.clone(),
        doc: ex.doc.clone(),
        jp: ex.jp.clone(),
        mac8: ex.mac8.clone(),
        lsn: ex.lsn.clone(),
        i2v: ex.i2v.clone(),
        oidv: ex.oidv.clone(),
        tsv: ex.tsv.clone(),
        tsq: ex.tsq.clone(),
        ci: ex.ci.clone(),
        cis: ex.cis.iter().flatten().cloned().collect(),
        path: ex.path.clone(),
        lq: ex.lq.clone(),
        ltx: ex.ltx.clone(),
        cb: ex.cb.clone(),
        loc: ex.loc.clone(),
        sv: ex.sv.clone(),
        id: 1,
    }
    .run(&mut *tx)
    .await?;
    assert_eq!(changed, 1);
    let reread = get_extras::Query { id: 1 }.run(&mut *tx).await?.expect("extras 1");
    tx.rollback().await?;
    assert_eq!(reread, ex);

    // System & catalog types + round-trip.
    let sys = get_sys_types::Query.run(&pool).await?.expect("sys");
    let snap = sys.snap.clone();
    assert!(sys.tid.starts_with('(') && sys.cur == "cur1" && sys.rel.0 > 0 && sys.typ.0 == 23 && sys.ns.0 > 0);
    let echoed_sys = echo_sys_types::Query {
        tid: sys.tid.clone(),
        xid: sys.xid,
        xid8: sys.xid8,
        rel: sys.rel,
        snap: snap.clone(),
        cur: sys.cur.clone(),
    }
    .run(&pool)
    .await?;
    assert_eq!((echoed_sys.tid, echoed_sys.xid, echoed_sys.xid8, echoed_sys.rel, echoed_sys.snap, echoed_sys.cur), (sys.tid, sys.xid, sys.xid8, sys.rel, snap, sys.cur));

    // Exact refusals: 24:00:00 timetz and empty range.
    assert!(midnight_timetz::Query.run(&pool).await.is_err());
    assert!(empty_range::Query.run(&pool).await.is_err());

    // Whole-row table, subquery record, and array of subquery records.
    let u = whole_user::Query { id: 1 }.run(&pool).await?.expect("ada").u;
    assert_eq!((u.id, u.name.as_str(), u.mood), (1, "ada", Some(whole_user::Mood::Ok)));
    let sq = subquery_row::Query { id: 2 }.run(&pool).await?.expect("bob").summary;
    assert_eq!((sq.id, sq.name.as_str(), sq.mood), (2, "bob", Some(subquery_row::Mood::Sad)));
    let ups = user_post_records::Query.run(&pool).await?;
    assert_eq!(ups[0].posts.len(), 2);
    assert_eq!(ups[0].posts[0].title.as_str(), "hello");
    assert!(ups[1].posts.is_empty());

    // A composite field uses Postgres microseconds only on the wire, not in the result's JSON.
    let at: sqlx::types::chrono::NaiveDateTime = "2026-12-31T23:59:59.999999999".parse().unwrap();
    let data = event_times::S { at: Some(at), label: None };
    assert_eq!(serde_json::to_value(&data).unwrap()["at"], "2026-12-31T23:59:59.999999999");
    let times = event_times::Query { events: vec![event_times::Event { data }] }.run(&pool).await?;
    let bound: sqlx::types::chrono::NaiveDateTime = sqlx::query_scalar("select $1::timestamp").bind(at).fetch_one(&pool).await?;
    assert_eq!(times.len(), 1);
    assert_eq!(times[0].at, Some(bound));

    // Every member of a composite uses its row codec, even beside a range without Serialize.
    let mut item = mixed_events::EventSlot {
        details: Some(mixed_events::S { at: Some(at), label: None }),
        span: Some(sqlx::postgres::types::PgRange::from(at..)),
        hours: Some(sqlx::postgres::types::PgRange::from(at.time()..)),
        raw: Some(vec![0, 255]),
        score: Some(f64::INFINITY),
        docs: Some(vec![Some(serde_json::json!({"id": 1}))]),
    };
    let mut partial = item.clone();
    partial.docs = None;
    let entries = vec![mixed_events::Entry { item: item.clone() }, mixed_events::Entry { item: partial }];
    let mut mixed = mixed_events::Query { entries }.run(&pool).await?;
    assert_eq!(mixed.len(), 2);
    assert_eq!((mixed[0].docs.take(), mixed[1].docs.take()), (item.docs.clone(), None));
    assert_eq!(mixed[0], mixed[1]);
    assert_eq!(mixed[0].details.as_ref().unwrap().at, Some(bound));
    assert_eq!(mixed[0].span, Some(sqlx::postgres::types::PgRange::from(bound..)));
    assert_eq!(mixed[0].hours, Some(sqlx::postgres::types::PgRange::from(bound.time()..)));
    assert_eq!(mixed[0].raw, item.raw);
    assert_eq!(mixed[0].score, item.score);
    // A document that is a list, JSON's own null, and SQL's: each its own element.
    item.docs = Some(vec![Some(serde_json::json!([1, { "a": "\"\\" }])), Some(serde_json::Value::Null), None]);
    let docs = item.docs.clone();
    assert_eq!(mixed_events::Query { entries: vec![mixed_events::Entry { item }] }.run(&pool).await?[0].docs, docs);
    assert_eq!(echo_docs::Query { entries: vec![echo_docs::Entry { docs: docs.clone() }] }.run(&pool).await?[0].docs, docs);

    // A composite's bit strings, each written as the type its field has.
    let bits = |text: &str| text.chars().map(|c| c == '1').collect::<sqlx::types::BitVec>();
    let flagged = echo_flagged::Flagged { flags: Some(bits("101")), sets: Some(vec![Some(bits("011")), None]), mask: Some(bits("1")) };
    let read = echo_flagged::Query { rows: vec![echo_flagged::RowInput { flagged: Some(flagged.clone()) }] }.run(&pool).await?.remove(0).flagged.expect("one");
    assert_eq!((read.flags, read.sets, read.mask), (flagged.flags, flagged.sets, flagged.mask));

    // A JSON null in a member declared `not null` is refused by the member's name: Postgres would read it as
    // NULL, and drop the row.
    let row = |doc| json_rows::RowInput { id: 1, doc, note: None };
    let refused = "holds JSON's null, which the database reads as NULL inside rows";
    assert_eq!(json_rows::Query { rows: vec![row(serde_json::json!([null]))] }.run(&pool).await?.len(), 1);
    let error = json_rows::Query { rows: vec![row(serde_json::Value::Null)] }.run(&pool).await.unwrap_err().to_string();
    assert!(error.contains(&format!("the member doc {refused}")), "{error}");
    // So is one in a member, or a composite's field, that may be NULL: it would come back as NULL.
    let error = json_rows::Query { rows: vec![json_rows::RowInput { note: Some(serde_json::Value::Null), ..row(serde_json::json!(1)) }] }.run(&pool).await.unwrap_err().to_string();
    assert!(error.contains(&format!("the member note {refused}")), "{error}");
    let homeless = home_rows::MailingAddress { street: None, zip: None, meta: Some(serde_json::Value::Null), email: None, mood: None };
    let error = home_rows::Query { rows: vec![home_rows::RowInput { home: homeless }] }.run(&pool).await.unwrap_err().to_string();
    assert!(error.contains(&format!("the member meta {refused}")), "{error}");
    // A row type of the crate's own is held to the same.
    let own = |row| own_rows::Query { rows: vec![serde_json::json!({ "id": 1, "doc": {} }), row] };
    assert_eq!(own(serde_json::json!({ "id": 2, "doc": [] })).run(&pool).await?.len(), 2);
    for row in [serde_json::json!({ "id": 2, "doc": null }), serde_json::json!({ "id": 2 })] {
        let error = own(row).run(&pool).await.unwrap_err().to_string();
        assert!(error.contains("the parameter rows: row 2 has no doc, which is declared `not null`"), "{error}");
    }
    // And to the type written for each member: its times are cut where Postgres would round them up.
    let own = |total: serde_json::Value| own_limits::Query { rows: vec![serde_json::json!({ "total": total, "at": "2026-12-31T23:59:59.9999996Z", "starts": "23:59:59.9996", "took": "PT59.9999996S" })] };
    let limited = own(serde_json::json!(1234.5)).run(&pool).await?.remove(0);
    assert_eq!([limited.total, limited.at, limited.starts, limited.took], ["1234.50", "2026-12-31 23:59:59.999999", "23:59:59.999", "00:00:59.999999"]);
    let error = own(serde_json::json!("1.505")).run(&pool).await.unwrap_err().to_string();
    assert!(error.contains("the parameter rows: the member total keeps 2 digits after the point, so 1.505 would be rounded"), "{error}");

    // Extra types inside `::rows(…)`, including a multirange bound via JSON text.
    let ex_rows = read_extra_rows::Query {
        rows: vec![read_extra_rows::RowInput {
            span: ex.span.clone(),
            spans: mr_ranges,
            clock: ex.clock.clone(),
            i2v: ex.i2v.clone(),
            oidv: ex.oidv.clone(),
            path: ex.path.clone(),
            cb: ex.cb.clone(),
        }],
    }
    .run(&pool)
    .await?;
    assert_eq!((&ex_rows[0].span, &ex_rows[0].spans, &ex_rows[0].clock, &ex_rows[0].i2v, &ex_rows[0].oidv, &ex_rows[0].path, &ex_rows[0].cb), (&ex.span, &ex.spans, &ex.clock, &ex.i2v, &ex.oidv, &ex.path, &ex.cb));

    // Case-insensitive `citext` equality (`"ada"` matches `"Ada"`), and schema-qualified bind/decode
    // on a fresh connection with an empty `search_path`.
    let by_ci = find_extra_by_ci::Query { ci: "ada".into() }.run(&pool).await?;
    assert_eq!(by_ci.len(), 1);
    assert_eq!(by_ci[0].id, 1);
    {
        use sqlx::Connection;
        let mut conn = sqlx::PgConnection::connect(&url).await?;
        let mut sp_tx = conn.begin().await?;
        sqlx::query("set local search_path = ''").execute(&mut *sp_tx).await?;
        let updated = set_extra_ci::Query { ci: "Grace".into(), id: 1 }.run(&mut *sp_tx).await?.expect("extras 1");
        sp_tx.rollback().await?;
        assert_eq!(updated.ci, "Grace");
    }

    // Empty int2vector / oidvector decode cleanly; binary bind returns a clear error.
    let ev = empty_vectors::Query.run(&pool).await?;
    assert!(ev.i2v.is_empty() && ev.oidv.is_empty());
    let empty_err = echo_int2vector::Query { i2v: vec![] }.run(&pool).await.unwrap_err().to_string();
    assert!(empty_err.contains("empty vectors"), "{empty_err}");

    // `tsvector` with repeated positions keeps the highest weight per position.
    let etsv = echo_tsvector::Query { tsv: "word:1B,1A,2D,2C".into() }.run(&pool).await?;
    assert_eq!(etsv.tsv, "'word':1A,2C");

    println!("34. all types   timetz, ranges, multiranges, composites, extensions, catalog codecs OK");

    let mut tx = pool.begin().await?;
    let (id, legacy_id) = (sqlx::types::Uuid::from_u128(0x019a6b2c3d4e7f809a1b2c3d4e5f6071), sqlx::types::Uuid::from_u128(7));
    let link = add_link::Query { id, legacy_id, parent_id: Some(legacy_id.as_bytes().to_vec()) }.run(&mut *tx).await?;
    assert_eq!(link, Link { id, legacy_id, parent_id: Some(legacy_id) });
    sqlx::query(r"update links set id = '\x0102'").execute(&mut *tx).await?;
    let error = link_ids::Query.run(&mut *tx).await.unwrap_err().to_string();
    assert!(error.contains(r#"column id: the column holds 2 bytes, and a UUID is 16, in the query `select id, legacy_id from links`"#), "{error}");
    tx.rollback().await?;
    println!("35. uuids       {link:?}, {error}");

    // A table whose columns another database holds in another order. Its rows, which Postgres gives by
    // position, are read by their fields' names, at any depth, and one a member of `::row` takes is written so.
    {
        use sqlx::Connection;
        let ada = serde_json::json!({ "id": 1, "given": "Ada", "family": "Lovelace" });
        let turned = "drop table cards; drop table contacts; create table contacts (added text, family text not null, id int primary key, given text not null); alter table contacts drop column added;
            create table cards (holder contacts not null, id int primary key); insert into contacts values ('Lovelace', 1, 'Ada'); insert into cards values (('Lovelace', 1, 'Ada'), 1)";
        for setup in ["select 1", turned] {
            // sqlx keeps what it reads of a type for as long as the connection is open.
            let mut conn = sqlx::PgConnection::connect(&url).await?;
            let mut tx = conn.begin().await?;
            sqlx::raw_sql(setup).execute(&mut *tx).await?;
            let contact = all_contacts::Query.run(&mut *tx).await?.remove(0);
            let entry = contact_rows::Query.run(&mut *tx).await?.remove(0).entry;
            assert_eq!((contact.id, &*contact.given, &*contact.family), (1, "Ada", "Lovelace"));
            assert_eq!((entry.id, &*entry.given, &*entry.family), (1, "Ada", "Lovelace"));
            let entries = contact_arrays::Query.run(&mut *tx).await?.entries.expect("one");
            assert_eq!((&*entries[0].given, &*entries[0].family), ("Ada", "Lovelace"));
            let card = card_rows::Query.run(&mut *tx).await?.remove(0).card;
            assert_eq!((card.id, card.holder.given.as_deref(), card.holder.family.as_deref()), (1, Some("Ada"), Some("Lovelace")));

            let contact = echo_contacts::Contacts { id: Some(1), given: Some("Ada".into()), family: Some("Lovelace".into()) };
            let card = echo_contacts::Cards { id: Some(7), holder: Some(contact.clone()) };
            let input = echo_contacts::Input { contact: Some(contact.clone()), contacts: Some(vec![Some(contact)]), card: Some(card) };
            let echoed = echo_contacts::Query { input }.run(&mut *tx).await?;
            // A row value inside JSON is the struct its column is; `to_jsonb` of an array is JSON of no known depth.
            let (contact, contacts, card): (Option<echo_contacts::Contacts>, _, Option<echo_contacts::Cards>) = (echoed.contact.map(|c| c.0), echoed.contacts, echoed.card.map(|c| c.0));
            let echoed = [serde_json::to_value(contact), serde_json::to_value(contacts), serde_json::to_value(card)].map(|doc| doc.expect("JSON"));
            assert_eq!(echoed, [ada.clone(), serde_json::json!([ada]), serde_json::json!({ "id": 7, "holder": ada })]);
            tx.rollback().await?;
        }

        // A field the type no longer has is an error.
        let mut conn = sqlx::PgConnection::connect(&url).await?;
        let mut tx = conn.begin().await?;
        sqlx::raw_sql("alter table contacts add column added text; alter table contacts rename column given to nickname").execute(&mut *tx).await?;
        let unread = contact_rows::Query.run(&mut *tx).await.unwrap_err().to_string();
        assert!(unread.contains("the fields of contacts were (id, given, family) when the query was typed, and are (id, nickname, family, added) on this database: build again on this database's schema"), "{unread}");
        let error = reylo::query!("select * from contacts limit 1").run(&mut *tx).await.unwrap_err().to_string();
        assert_eq!(error, "no column found for name: given");
        tx.rollback().await?;
        println!("36. order       {unread}, {error}");
    }
    Ok(())
}
