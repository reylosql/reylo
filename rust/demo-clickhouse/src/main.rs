//! Queries on the clickhouse crate, against a live ClickHouse loaded with schema.sql.
//!
//! `DATABASE_URL=… cargo run -p demo-clickhouse --features live`

mod filters;

use futures_util::TryStreamExt;
use jiff::Timestamp;
use jiff::civil::date;
use reylo::clickhouse::types::{Decimal, UInt256};
use reylo::clickhouse::{Client, Error};
use reylo::{query, sql};
use std::net::Ipv4Addr;

#[sql("select * from users where id = {id:UInt64} limit 1")]
mod get_user {}

#[sql(
    "select id, total, score, ratio, huge, wide, placed_at, items, attributes, spot, either
     from orders where user_id = {user:UInt64} order by id"
)]
mod orders_of {}

#[sql("select count() as n, sum(total) as total, max(placed_at) as latest from orders where user_id = {user:UInt64}")]
mod stats {}

#[sql(
    "insert into orders (id, user_id, total, score, ratio, huge, placed_at, items, attributes, spot)
     values ({id:UInt64}, {user:UInt64}, {total:Decimal(12, 2)}, {score:Float64}, {ratio:Float32}, {huge:UInt256},
             {placed_at:DateTime64(9, 'UTC')}, {items:Array(Tuple(sku String, quantity UInt32, note Nullable(String)))},
             {attributes:Map(String, String)}, {spot:Point})"
)]
mod add_order {}

#[sql("insert into users (id, name, email, role, tags, token, ip, country, born, created_at) select {id:UInt64}, {name:String}, {email:Nullable(String)}, {role:Enum8('admin' = 1, 'member' = 2)}, {tags:Array(String)}, {token:UUID}, {ip:IPv4}, {country:FixedString(2)}, {born:Nullable(Date32)}, {at:DateTime64(3, 'UTC')}")]
mod add_user {}

#[sql("select id, name from users where role in {roles:Array(Enum8('admin' = 1, 'member' = 2))} and name like {like:String} order by id")]
mod with_roles {}

#[sql("select number from numbers(100000)")]
mod numbers {}

#[sql("select total from orders where id = :id::UInt64 and total = :total::Decimal(12, 2)")]
mod exactly {}

/// Lists of two widths, whose variants differ by their elements alone, and a Tuple that holds a Variant.
#[sql(
    "select cast([1]::Array(UInt8) as Variant(Array(UInt8), Array(UInt16))) as small, [small, cast([1]::Array(UInt16) as Variant(Array(UInt8), Array(UInt16)))] as both,
            cast('only' as Enum8('only' = 1)) as kind, cast((cast(toUInt64(7) as Variant(String, UInt64)), 1) as Tuple(x Variant(String, UInt64), y UInt8)) as pair
     settings allow_suspicious_variant_types = 1"
)]
mod odd {}

/// Fails with rows on their way.
#[sql("select toString(number) as n from numbers(60000) where throwIf(number = 50000) = 0 settings max_block_size = 100, http_response_buffer_size = 1000")]
mod failing {}

/// An id of the app's own type.
#[derive(Debug, Clone, Copy, PartialEq, reylo::serde::Serialize)]
#[serde(crate = "reylo::serde")]
pub struct Id(u64);

impl From<u64> for Id {
    fn from(id: u64) -> Self {
        Id(id)
    }
}

#[sql("select id, name from users order by id")]
mod ids {
    pub struct Row {
        pub id: crate::Id,
    }
}

fn decimal(text: &str) -> Decimal {
    text.parse().expect("a decimal")
}

/// The server and the database `clickhouse+http://user:password@host:port/database` names.
fn connect() -> Client {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL names the demo's database");
    let (login, server) = url.trim_start_matches("clickhouse+http://").rsplit_once('@').expect("a user and a password");
    let (user, password) = login.split_once(':').expect("a password");
    let (address, database) = server.split_once('/').expect("a database");
    Client::default().with_url(format!("http://{address}")).with_user(user).with_password(password).with_database(database)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = connect();
    filters::run(&client).await?;

    let ada = get_user::Query { id: 1 }.run(&client).await?.expect("ada");
    let (id, name, email): (u64, &String, &Option<String>) = (ada.id, &ada.name, &ada.email);
    assert_eq!((id, name.as_str(), email.as_deref(), ada.active), (1, "Ada 😀", Some("ada@example.com"), true));
    assert!(matches!(ada.role, get_user::Role::Admin));
    assert_eq!((&ada.tags[..], ada.token.to_string().as_str()), (&["a".to_string(), "b'c".into()][..], "6f9619ff-8b86-d011-b42d-00c04fc964ff"));
    assert_eq!((ada.ip, ada.host.map(|host| host.to_string()).as_deref(), &ada.country), (Ipv4Addr::new(203, 0, 113, 7), Some("2001:db8::1"), b"GB"));
    assert_eq!((ada.born, ada.created_at.to_string(), ada.seen_at.map(|at| at.to_string())), (Some(date(1815, 12, 10)), "2026-10-20T10:00:00.123Z".into(), Some("2026-10-20T10:00:00Z".into())));
    assert!(get_user::Query { id: 99 }.run(&client).await?.is_none());
    assert_eq!(serde_json::to_value(&ada)?["role"], "admin");

    let orders = orders_of::Query { user: 1 }.run(&client).await?;
    let order = &orders[0];
    assert_eq!((order.total, order.score, order.ratio, order.wide), (decimal("1234567890.12"), 0.9073038322028689, 0.1, i128::MIN));
    assert_eq!((order.huge, order.placed_at.as_nanosecond()), (UInt256::MAX, -1));
    // Fields of a named tuple, in a struct.
    let item: &orders_of::Item = &order.items[1];
    assert_eq!((item.sku.as_str(), item.quantity, item.note.as_deref()), ("B2", 1, Some("it's")));
    // A map keeps a key that comes twice.
    assert_eq!(order.attributes, [("color".to_string(), "red".to_string()), ("color".into(), "blue".into())]);
    assert_eq!((order.spot, &order.either), ((1.5, -2.5), &Some(orders_of::Either::UInt64(7))));
    assert_eq!(orders[1].either, Some(orders_of::Either::String("x".into())));

    let sum = stats::Query { user: 1 }.run(&client).await?;
    assert_eq!((sum.n, sum.total), (2, decimal("1234567890.17")));

    // Each value a write sends is the one a read gives back.
    let placed_at: Timestamp = "2026-10-22T01:02:03.123456789Z".parse()?;
    let items = vec![add_order::Item { sku: "C\\3'\n".into(), quantity: 3, note: None }];
    let attributes = vec![("k'".to_string(), "v\t".to_string())];
    let sent = add_order::Query { id: 3, user: 2, total: decimal("12.50"), score: f64::MIN_POSITIVE, ratio: 0.1, huge: UInt256::MAX, placed_at, items, attributes: attributes.clone(), spot: (0.1, f64::MAX) };
    let written: () = sent.run(&client).await?;
    let back = &orders_of::Query { user: 2 }.run(&client).await?[0];
    assert_eq!((written, back.total, back.score, back.ratio, back.huge, back.placed_at), ((), decimal("12.5"), f64::MIN_POSITIVE, 0.1, UInt256::MAX, placed_at));
    assert_eq!((back.items[0].sku.as_str(), back.items[0].note.as_deref(), &back.attributes, back.spot), ("C\\3'\n", None, &attributes, (0.1, f64::MAX)));

    let at: Timestamp = "2026-10-22T01:02:03.999999Z".parse()?;
    let cyd = add_user::Query { id: 3, name: "Çelik", email: None, role: add_user::Role::Member, tags: vec!["x".into()], token: ada.token, ip: ada.ip, country: *b"TR", born: Some(date(2299, 12, 31)), at };
    cyd.run(&client).await?;
    let read = get_user::Query { id: 3 }.run(&client).await?.expect("cyd");
    // A time is cut to the digits its type keeps, never rounded up.
    assert_eq!((read.name.as_str(), read.email, read.born, read.created_at.to_string().as_str()), ("Çelik", None, Some(date(2299, 12, 31)), "2026-10-22T01:02:03.999Z"));

    // What ClickHouse would store as another value is refused, by the parameter's name.
    let refused = |error: Error| error.to_string();
    let finer = exactly::Query { id: 1, total: decimal("1.505") }.run(&client).await.map(drop).map_err(refused);
    assert_eq!(finer, Err("the parameter total: it keeps 2 digits after the point, so 1.505 would be rounded".into()));
    let late = add_user::Query { born: Some(date(9999, 12, 31)), ..cyd }.run(&client).await.map_err(refused);
    assert_eq!(late, Err("the parameter born: 9999-12-31 is no date from 1900 to 2299, which every ClickHouse since 25.11 reads as written".into()));

    // The server's own error, and one of a result whose types the client's settings change.
    let gone = client.clone().with_setting("max_rows_to_read", "1").with_setting("read_overflow_mode", "throw");
    assert!(matches!(orders_of::Query { user: 1 }.run(&gone).await, Err(Error::ClickHouse(e)) if e.to_string().contains("TOO_MANY_ROWS")));

    let admins = with_roles::Query { roles: vec![with_roles::Role::Admin], like: "Ada%" }.run(&client).await?;
    assert_eq!(admins.iter().map(|user| user.id).collect::<Vec<_>>(), [1]);

    let total: u64 = numbers::Query.stream(&client).map_ok(|row| row.number).try_fold(0, |sum, n| async move { Ok(sum + n) }).await?;
    assert_eq!(total, 4_999_950_000);

    // Each value is of the variant its own type is, however alike the two.
    let odd = odd::Query.run(&client).await?;
    let arms: Vec<_> = odd.both.iter().map(|list| std::mem::discriminant(list.as_ref().expect("a list"))).collect();
    assert_ne!(arms[0], arms[1]);
    assert_eq!((odd.kind.as_str(), odd.pair.y, format!("{:?} {:?}", odd.small, odd.pair.x).contains("[1]")), ("only", 1, true));

    // A statement that fails with rows on their way gives those, and then the server's error, never its text as rows.
    let (mut rows, mut read) = (failing::Query.stream(&client), 0);
    let error = loop {
        match rows.try_next().await {
            Ok(row) => assert_eq!(row.expect("an error before the end").n, read.to_string()),
            Err(e) => break e.to_string(),
        }
        read += 1;
    };
    assert!(error.contains("Code: 395"), "after {read} rows: {error}");

    assert_eq!(ids::Query.run(&client).await?.iter().map(|row| row.id).collect::<Vec<_>>(), [Id(1), Id(2), Id(3)]);

    let id = 2;
    let bob = query!("select name, email from users where id = {id:UInt64} limit 1").run(&client).await?.expect("bob");
    assert_eq!((bob.name.as_str(), bob.email), ("Bob", None));
    println!("clickhouse: {} orders, {name}", orders.len());
    Ok(())
}
