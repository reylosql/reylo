//! The demo's statements, run. Each `let` names the type the macro gave, so building this crate is
//! the check; running it shows the rows.

mod queries;

use futures_util::TryStreamExt;
use queries::*;
use reylo::Enum;

#[tokio::main]
async fn main() -> Result<(), sqlx::Error> {
    let pool = sqlx::PgPool::connect(&std::env::var("DATABASE_URL").expect("DATABASE_URL names the demo database")).await?;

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
    tx.rollback().await?;
    assert_eq!(published, PostStatus::Published);
    println!("14. own param   {changed} changed, now {published:?}");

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
            insert_posts::Post { author_id: 10, title: "explicit".into(), tags: Some(vec![]), status: Some("published".into()) },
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
    Ok(())
}
