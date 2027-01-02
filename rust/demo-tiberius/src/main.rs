//! Queries on tiberius, against a live SQL Server loaded with schema.sql.
//!
//! `DATABASE_URL=… cargo run -p demo-tiberius --features live`

mod filters;

use futures_util::TryStreamExt;
use jiff::civil::{date, time};
use reylo::tiberius::types::Decimal;
use reylo::tiberius::Error;
use reylo::{query, sql};
use tiberius::{AuthMethod, Client, Config, EncryptionLevel};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

#[sql("select id, name, email, status, active, token, created_at from users where id = @id")]
mod get_user {}

#[sql("select id, total, fee, weight, ratio, level, rank, placed_at, legacy, minute, ships_on, opens, receipt, note, layout from orders where user_id = @user order by id")]
mod orders_of {}

#[sql("select count(*) as n, sum(total) as total from orders")]
mod totals {}

#[sql("insert into users (name, email, token, created_at) output inserted.id, inserted.created_at values (@name, @email, @token, @at)")]
mod add_user {}

#[sql("update users set name = @name where email = @email")]
mod rename {}

#[sql("select id from users where status = @status and email like @like order by id")]
mod with_status {}

#[sql("select o.id, o.total, o.placed_at, o.ships_on, o.receipt from orders o where o.placed_at = @at and o.total = @total and o.ships_on = @ships and o.opens = @opens and o.legacy = @legacy and o.receipt = @receipt and o.ratio = @ratio")]
mod exactly {}

/// The value itself, through a cast that keeps fewer digits.
#[sql("select :at::datetime2(3) as at, :total::decimal(6,2) as total, :old::datetime as old")]
mod kept {}

/// A time finer than the column's, which goes with every digit, so a row just before it isn't found.
#[sql("select q.id from (values (1, cast('2026-01-02T12:00:00.003' as datetime))) as q (id, placed) where q.placed >= :from and q.placed < dateadd(hour, 1, :from)")]
mod within_the_hour {}

#[sql("select u.id, (select o.id, o.total, o.placed_at, o.receipt, o.ships_on from orders o where o.user_id = u.id order by o.id for json path) as orders from users u where u.id = @id")]
mod with_orders {}

/// A batch, whose count is its last write's whatever comes after it.
#[sql("update users set active = 1 where id = @id; if @@rowcount = 0 throw 50001, 'no such user', 1;")]
mod touch {}

#[sql("insert into users (name, email) values (@name, @email); select cast(scope_identity() as int) as id")]
mod added_id {}

/// A rate, whose digits a product keeps.
#[sql(
    "select cast(round(cast(@amount as decimal(18, 2)) * @rate, 2) as decimal(18, 2)) as one, cast(round(cast(@qty as int) * cast(@amount as decimal(18, 2)) * @rate, 2) as decimal(18, 2)) as each,
            cast(round(cast(@amount as decimal(18, 2)) * (@apr / 12.0), 2) as decimal(18, 2)) as month"
)]
mod taxed {}

/// One a call hides, and one of a `money` column.
#[sql(
    "select cast(round(cast(@amount as decimal(18, 2)) * isnull(@rate, 1.0), 2) as decimal(18, 2)) as called,
            cast(round(cast(@fee as money) * @share, 2) as decimal(18, 2)) as of_money"
)]
mod shared {}

/// Casts that hold less than a value may have.
#[sql("select :code::varchar(5) as code, :bytes::varbinary(2) as bytes")]
mod short {}

type Db = Client<Compat<TcpStream>>;

/// The parts of `sqlserver://sa:password@host:port/database`.
async fn connect() -> Result<Db, Box<dyn std::error::Error>> {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL names the demo's database");
    let (login, server) = url.split_once("://").and_then(|(_, rest)| rest.rsplit_once('@')).ok_or("a sqlserver:// URL")?;
    let (user, password) = login.split_once(':').ok_or("a user and a password")?;
    let (address, database) = server.split_once('/').ok_or("a database")?;
    let (host, port) = address.split_once(':').unwrap_or((address, "1433"));
    let mut config = Config::new();
    config.host(host);
    config.port(port.parse()?);
    config.database(database.split('?').next().unwrap_or_default());
    config.authentication(AuthMethod::sql_server(user, password));
    config.encryption(EncryptionLevel::Required);
    config.trust_cert();
    let stream = TcpStream::connect(config.get_addr()).await?;
    stream.set_nodelay(true)?;
    Ok(Client::connect(config, stream.compat_write()).await?)
}

fn decimal(text: &str) -> Decimal {
    text.parse().expect("a decimal")
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut client = connect().await?;
    filters::run(&mut client).await?;

    let ada = get_user::Query { id: 1 }.run(&mut client).await?.expect("ada");
    let (id, name, email): (i32, &String, &Option<String>) = (ada.id, &ada.name, &ada.email);
    assert_eq!((id, name.as_str(), email.as_deref(), ada.active), (1, "Ada 😀", Some("ada@example.com"), true));
    // Text whatever its CHECK lists, since 'active ' passes that too.
    assert_eq!(ada.status, "active");
    assert_eq!(ada.token.map(|token| token.to_string()).as_deref(), Some("6f9619ff-8b86-d011-b42d-00c04fc964ff"));
    assert_eq!(ada.created_at, date(2026, 10, 20).at(10, 0, 0, 123_000_000));
    assert!(get_user::Query { id: 99 }.run(&mut client).await?.is_none());

    let orders = orders_of::Query { user: 1 }.run(&mut client).await?;
    let order = &orders[0];
    assert_eq!((order.total, order.fee, order.weight, order.ratio, order.level, order.rank), (decimal("1234567890.12"), Some(decimal("214748.3647")), Some(1.5), Some(0.1), Some(255), Some(-32768)));
    assert_eq!(order.placed_at.to_string(), "2026-10-20T23:30:00.5+05:30[+05:30]");
    assert_eq!((order.legacy, order.minute), (Some(date(2026, 10, 20).at(23, 59, 59, 997_000_000)), Some(date(2026, 10, 20).at(10, 0, 0, 0))));
    assert_eq!((order.ships_on, order.opens), (Some(date(9999, 12, 31)), Some(time(23, 59, 59, 0))));
    assert_eq!((order.receipt.as_deref(), order.note.as_deref(), order.layout.as_deref()), (Some(&[0, 255, 16][..]), Some("a \"quote\""), Some("<a>1</a>")));
    assert_eq!((orders.len(), orders[1].total, orders[1].fee, orders[1].placed_at.offset().seconds()), (2, decimal("0.05"), None, 0));

    let sum = totals::Query.run(&mut client).await?;
    assert_eq!((sum.n, sum.total), (2, Some(decimal("1234567890.17"))));

    // Each value finds the row that holds it, whose types the parameters are declared as.
    let same = exactly::Query {
        at: order.placed_at.clone(), total: order.total, ships: order.ships_on.unwrap(), opens: order.opens.unwrap(), legacy: order.legacy.unwrap(), receipt: vec![0, 255, 16], ratio: 0.1,
    };
    assert_eq!(same.run(&mut client).await?.iter().map(|row| row.id).collect::<Vec<_>>(), [order.id]);
    // One no order can hold finds none, and isn't rounded to one that some does.
    let finer = exactly::Query { total: decimal("1234567890.121"), ..same };
    assert_eq!(finer.run(&mut client).await?.len(), 0);

    let kept = kept::Query { at: date(2026, 10, 20).at(23, 59, 59, 999_999_999), total: decimal("1.50"), old: date(2026, 10, 20).at(23, 59, 59, 999_999_999) }.run(&mut client).await?;
    assert_eq!((kept.at, kept.total, kept.old), (Some(date(2026, 10, 20).at(23, 59, 59, 999_000_000)), Some(decimal("1.50")), Some(date(2026, 10, 20).at(23, 59, 59, 997_000_000))));
    for (nanoseconds, rows) in [(2_100_000, 1), (4_500_000, 0)] {
        let found = within_the_hour::Query { from: date(2026, 1, 2).at(12, 0, 0, nanoseconds) }.run(&mut client).await?;
        assert_eq!(found.into_iter().count(), rows);
    }
    let refused = kept::Query { at: date(2026, 10, 20).at(0, 0, 0, 0), total: decimal("1.505"), old: date(2026, 10, 20).at(0, 0, 0, 0) }.run(&mut client).await.unwrap_err();
    assert_eq!(refused.to_string(), "the parameter total: it keeps 2 digits after the point, so 1.505 would be rounded");

    // Products just under half a cent, which SQL Server's own type for a rate rounds up.
    for (qty, amount, rate, one, each) in [(1, "146.34", "1.08347", "158.55", "158.55"), (1, "488.53", "0.92415", "451.47", "451.47"), (6, "146.34", "1.06949", "156.51", "939.05")] {
        let taxed = taxed::Query { amount: decimal(amount), rate: decimal(rate), qty, apr: decimal("0") }.run(&mut client).await?;
        assert_eq!((taxed.one, taxed.each), (Some(decimal(one)), Some(decimal(each))), "{qty} * {amount} * {rate}");
    }
    let month = taxed::Query { amount: decimal("1234567.89"), rate: decimal("1"), qty: 1, apr: decimal("0.05") }.run(&mut client).await?.month;
    assert_eq!(month, Some(decimal("5144.03")));
    for (amount, rate, share, called, of_money) in [("146.34", "1.08347", "1", "158.55", "146.34"), ("2124.64", "1", "0.639", "2124.64", "1357.64")] {
        let shared = shared::Query { amount: decimal(amount), fee: decimal(amount), rate: decimal(rate), share: decimal(share) }.run(&mut client).await?;
        assert_eq!((shared.called, shared.of_money), (Some(decimal(called)), Some(decimal(of_money))), "{amount}");
    }

    // Writes, in a transaction the app begins and ends.
    client.simple_query("begin transaction").await?.into_results().await?;
    let at = date(2026, 10, 22).at(1, 2, 3, 456_000_000);
    let added = add_user::Query { name: "Çelik 😀", email: Some("c@example.com"), token: ada.token, at }.run(&mut client).await?;
    assert_eq!(added.created_at, at);
    let renamed: u64 = rename::Query { name: "C", email: "c@example.com" }.run(&mut client).await?;
    assert_eq!((renamed, get_user::Query { id: added.id }.run(&mut client).await?.map(|user| user.name)), (1, Some("C".into())));
    let duplicate = add_user::Query { name: "D", email: Some("ada@example.com"), token: None, at }.run(&mut client).await.unwrap_err();
    assert!(matches!(&duplicate, Error::SqlServer(e) if e.code() == Some(2627)), "{duplicate}");

    // A varchar is compared as one: as an nvarchar, 'æ' is 'ae' too under SQL Server's default collation.
    for email in ["aether@example.com", "æther@example.com"] {
        add_user::Query { name: "E", email: Some(email), token: None, at }.run(&mut client).await?;
    }
    assert_eq!(rename::Query { name: "F", email: "æther@example.com" }.run(&mut client).await?, 1);
    let lacks = rename::Query { name: "F", email: "李" }.run(&mut client).await.unwrap_err();
    assert_eq!(lacks.to_string(), "the parameter email: it has the character 李 (U+674E), which the database's code page doesn't have: cast it to nvarchar in the statement");
    let held = short::Query { code: "abcdé", bytes: vec![1, 2] }.run(&mut client).await?;
    assert_eq!((held.code.as_deref(), held.bytes), (Some("abcdé"), Some(vec![1, 2])));
    let cut = short::Query { code: "abcdeé", bytes: vec![1, 2] }.run(&mut client).await.unwrap_err();
    assert_eq!(cut.to_string(), "the parameter code: its cast to varchar(5) would cut it");

    assert_eq!(touch::Query { id: 1 }.run(&mut client).await?, 1);
    assert!(added_id::Query { name: "G", email: Some("g@example.com") }.run(&mut client).await?.id.is_some());
    // The rows of a trigger made since aren't the query's.
    client.simple_query("create trigger told on users after insert as select 99 as id").await?.into_results().await?;
    let told = added_id::Query { name: "H", email: Some("h@example.com") }.run(&mut client).await.map(|row| row.id);
    assert!(matches!(told, Err(Error::UnexpectedResult)), "{told:?}");
    client.simple_query("if @@trancount > 0 rollback").await?.into_results().await?;
    assert_eq!(get_user::Query { id: added.id }.run(&mut client).await?.map(|user| user.id), None);

    let active: Vec<i32> = with_status::Query { status: "active", like: "ada%" }.stream(&mut client).map_ok(|row| row.id).try_collect().await?;
    assert_eq!(active, [1]);

    let nested = with_orders::Query { id: 1 }.run(&mut client).await?.expect("ada");
    let first = &nested.orders.as_ref().expect("orders")[0];
    assert_eq!((first.id, first.total, first.receipt.as_deref(), first.ships_on), (order.id, order.total, Some(&[0, 255, 16][..]), order.ships_on));
    assert_eq!(first.placed_at, order.placed_at);

    let id = 2;
    let bob = query!("select name, email from users where id = @id").run(&mut client).await?.expect("bob");
    assert_eq!((bob.name.as_str(), bob.email), ("Bob", None));
    println!("tiberius: {} orders, {name}", orders.len());
    Ok(())
}
