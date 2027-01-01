//! A value of each type the driver has no Rust type for, and of each a crate has, written as a parameter and
//! read back: as the same value, and as the text the server gives for the value it was sent.

use reylo::tokio_postgres::{query, sql};
use reylo::tokio_postgres::types::{BitVec, PgBox, PgCircle, PgCube, PgInterval, PgLSeg, PgLine, PgMoney, PgPath, PgPoint, PgPolygon, PgRange, PgTimeTz};
use std::ops::Bound::{Excluded, Included, Unbounded};
use tokio_postgres::Client;

#[sql("select :clock::timetz as clock, :gap::interval as gap, :cash::money as cash, :span::int4range as span, :spans::int4multirange as spans, :days::daterange as days, :fr::floatrange as fr, :frs::floatmultirange as frs, input.places,
    row(:clock::timetz, :gap::interval, :cash::money, :span::int4range, :spans::int4multirange, :days::daterange, :fr::floatrange, :frs::floatmultirange, input.places)::text as read from :input::row(places mailing_address[] not null) as input")]
mod own {}

#[sql("select :pin::point as pin, :axis::line as axis, :edge::lseg as edge, :area::box as area, :route::path as route, :outline::polygon as outline, :reach::circle as reach, :corners::cube as corners, :pins::point[] as pins,
    row(:pin::point, :axis::line, :edge::lseg, :area::box, :route::path, :outline::polygon, :reach::circle, :corners::cube, :pins::point[])::text as read")]
mod shapes {}

#[sql("select :day::date as day, :at::time as at, :stamp::timestamp as stamp, :instant::timestamptz as instant, :price::numeric as price, :prices::numeric[] as prices, :host::inet as host, :net::cidr as net, :mac::macaddr as mac, :flags::bit(3) as flags, :mask::varbit as mask, :emb::vector(3) as emb, :half::halfvec(3) as half,
    row(:day::date, :at::time, :stamp::timestamp, :instant::timestamptz, :price::numeric, :prices::numeric[], :host::inet, :net::cidr, :mac::macaddr, :flags::bit(3), :mask::varbit, :emb::vector(3), :half::halfvec(3))::text as read")]
mod crates {}

#[sql("select :id::oid as id, :rel::regclass as rel, :ids::oidvector as ids, :nums::int2vector as nums, :xid::xid as xid, :big::xid8 as big, :lsn::pg_lsn as lsn, :tid::tid as tid, :mac::macaddr8 as mac, :one::\"char\" as one, :doc::xml as doc, :jp::jsonpath as jp, :words::tsvector as words, :search::tsquery as search, :attrs::hstore as attrs, :path::ltree as path, :lq::lquery as lq, :ltx::ltxtquery as ltx, :name::citext as name, :names::citext[] as names, :sparse::sparsevec(5) as sparse,
    row(:id::oid, :rel::regclass, :ids::oidvector, :nums::int2vector, :xid::xid, :big::xid8, :lsn::pg_lsn, :tid::tid, :mac::macaddr8, :one::\"char\", :jp::jsonpath, :words::tsvector, :search::tsquery, :attrs::hstore, :path::ltree, :lq::lquery, :ltx::ltxtquery, :name::citext, :names::citext[], :sparse::sparsevec(5))::text as read")]
mod plain {}

#[sql("select r.at, r.gap, r.span, r.spans, r.pin, r.attrs, r.id, r.home from :rows::rows(at timestamptz not null, gap interval not null, span int4range not null, spans int4multirange not null, pin point not null, attrs hstore not null, id oid not null, home mailing_address not null) as r")]
mod members {}

#[sql("select null::interval as gap, null::mailing_address as home, null::int4range as span, input.home as sent, :gap::interval as sent_gap from :input::row(home mailing_address not null) as input")]
mod nulls {}

fn parsed<T: std::str::FromStr<Err: std::fmt::Debug>>(text: &str) -> T {
    text.parse().expect(text)
}

/// A column's value, which is an `Option` where the engine can't say a cast keeps it from NULL.
trait Held<T> {
    fn held(&self) -> Option<&T>;
}
impl<T> Held<T> for T {
    fn held(&self) -> Option<&T> {
        Some(self)
    }
}
impl<T> Held<T> for Option<T> {
    fn held(&self) -> Option<&T> {
        self.as_ref()
    }
}

fn is<T: PartialEq + std::fmt::Debug>(read: &impl Held<T>, want: &T) {
    assert_eq!(read.held(), Some(want));
}

/// Each named column is the parameter of its name.
macro_rules! same {
    ($row:ident, $sent:ident; $($field:ident),*) => { $(is(&$row.$field, &$sent.$field);)* };
}

/// What the server gives for the same values, written as SQL.
async fn said(client: &Client, values: &str) -> Result<String, tokio_postgres::Error> {
    Ok(client.query_one(&format!("select row({values})::text"), &[]).await?.get(0))
}

pub async fn run(client: &Client) -> Result<(), super::Failure> {
    let from = |start: i32, end: i32| PgRange { start: Included(start), end: Excluded(end) };
    let home = |street: &str| own::MailingAddress { street: Some(street.into()), zip: Some(94107), meta: Some(serde_json::json!({ "floor": 2 })), mood: Some(own::Mood::Ok), tags: Some(vec![Some("a, b".into()), None]) };
    let sent = own::Query {
        clock: PgTimeTz { time: parsed("12:34:56.78"), offset: reylo::tokio_postgres::types::chrono::FixedOffset::east_opt(7200).expect("an offset") },
        gap: PgInterval { months: 14, days: -2, microseconds: 500 },
        cash: PgMoney(-1234),
        span: from(1, 5),
        spans: vec![from(1, 3), from(5, 8)],
        days: PgRange { start: Included(parsed("2026-01-01")), end: Unbounded },
        fr: PgRange { start: Excluded(1.5), end: Included(3.25) },
        frs: vec![PgRange { start: Included(-0.0), end: Excluded(1.5) }],
        input: own::Input { places: vec![Some(home("123 Main St"))] },
    };
    let row = sent.run(client).await?.expect("the one row");
    same!(row, sent; clock, gap, cash, span, spans, days, fr, frs);
    is(&row.places, &vec![Some(home("123 Main St"))]);
    let want = r#"'12:34:56.78+02'::timetz, '14 mons -2 days 00:00:00.0005'::interval, '-12.34'::money, '[1,5)'::int4range, '{[1,3),[5,8)}'::int4multirange, '[2026-01-01,)'::daterange, '(1.5,3.25]'::floatrange, '{[-0,1.5)}'::floatmultirange, array[row('123 Main St', 94107, '{"floor":2}', 'ok', array['a, b', null])]::mailing_address[]"#;
    assert_eq!(row.read, said(client, want).await?);

    let at = |x, y| PgPoint { x, y };
    let sent = shapes::Query {
        pin: at(1.5, -0.0),
        axis: PgLine { a: 1.0, b: -1.0, c: 0.5 },
        edge: PgLSeg { start_x: 0.0, start_y: 1.0, end_x: 2.0, end_y: 3.0 },
        area: PgBox { upper_right_x: 3.0, upper_right_y: 4.0, lower_left_x: 1.0, lower_left_y: 2.0 },
        route: PgPath { closed: false, points: vec![at(0.0, 0.0), at(1.0, 1.0)] },
        outline: PgPolygon { points: vec![at(0.0, 0.0), at(1.0, 0.0), at(0.0, 1.0)] },
        reach: PgCircle { x: 1.0, y: 2.0, radius: 3.0 },
        corners: PgCube::MultiDimension(vec![vec![1.0, 2.0], vec![3.0, 4.0]]),
        pins: vec![at(f64::INFINITY, 1.0)],
    };
    let row = sent.run(client).await?;
    same!(row, sent; pin, axis, edge, area, route, outline, reach, corners);
    is(&row.pins, &vec![Some(at(f64::INFINITY, 1.0))]);
    let want = "'(1.5,-0)'::point, '{1,-1,0.5}'::line, '[(0,1),(2,3)]'::lseg, '(3,4),(1,2)'::box, '[(0,0),(1,1)]'::path, '((0,0),(1,0),(0,1))'::polygon, '<(1,2),3>'::circle, '(1,2),(3,4)'::cube, array['(Infinity,1)'::point]";
    assert_eq!(row.read, said(client, want).await?);

    let bits = |text: &str| text.chars().map(|c| c == '1').collect::<BitVec>();
    let sent = crates::Query {
        day: parsed("2026-12-29"),
        at: parsed("23:59:59.999999"),
        stamp: parsed("1999-12-31T23:59:59.999999"),
        instant: parsed("2026-12-29T12:00:00.000001Z"),
        price: parsed("-1234567890.0100"),
        prices: vec![parsed("0.0001"), parsed("0"), parsed("120000")],
        host: parsed("10.0.0.5/8"),
        net: parsed("2001:db8::/32"),
        mac: parsed("08:00:2b:01:02:03"),
        flags: bits("101"),
        mask: bits("1111111100"),
        emb: vec![1.0, 2.5, -3.0].into(),
        half: pgvector::HalfVector::from_f32_slice(&[1.0, 2.5, -3.0]),
    };
    let row = sent.run(client).await?;
    same!(row, sent; day, at, stamp, instant, price, host, net, mac, flags, mask, emb, half);
    assert_eq!(row.price.scale(), 4);
    let want = "'2026-12-29'::date, '23:59:59.999999'::time, '1999-12-31 23:59:59.999999'::timestamp, '2026-12-29 12:00:00.000001+00'::timestamptz, -1234567890.0100, array[0.0001, 0, 120000]::numeric[], '10.0.0.5/8'::inet, '2001:db8::/32'::cidr, '08:00:2b:01:02:03'::macaddr, B'101', B'1111111100'::varbit, '[1,2.5,-3]'::vector(3), '[1,2.5,-3]'::halfvec(3)";
    assert_eq!(row.read, said(client, want).await?);

    let sent = plain::Query {
        id: 4_294_967_295,
        rel: client.query_one("select 'things'::regclass::oid", &[]).await?.get(0),
        ids: vec![23, 25],
        nums: vec![1, -2],
        xid: 7,
        big: u64::MAX,
        lsn: "16/B374D848".into(),
        tid: "(12,34)".into(),
        mac: "08:00:2b:01:02:03:04:05".into(),
        one: "r".into(),
        doc: "<a>é</a>".into(),
        jp: r#"$."a"[*]"#.into(),
        words: "'cat':3 'fat':2A,4B".into(),
        search: "'a' & !'b'".into(),
        attrs: [("color".to_string(), Some("a \"b\"".to_string())), ("size".to_string(), None)].into(),
        path: "Top.a-b.Science".into(),
        lq: "*{,3}.Astronomy.*".into(),
        ltx: "Science & !History".into(),
        name: "Ada".into(),
        names: vec!["Ada".into(), "Bob".into()],
        sparse: "{1:1.5,3:-2.5}/5".into(),
    };
    let row = sent.run(client).await?;
    same!(row, sent; id, rel, ids, nums, xid, big);
    same!(row, sent; lsn, tid, mac, one, doc, jp, words, search, path, lq, ltx, name, sparse);
    same!(row, sent; attrs);
    is(&row.names, &vec![Some("Ada".into()), Some("Bob".into())]);
    let want = r#"4294967295::oid, 'things'::regclass, '23 25'::oidvector, '1 -2'::int2vector, '7'::xid, '18446744073709551615'::xid8, '16/B374D848'::pg_lsn, '(12,34)'::tid, '08:00:2b:01:02:03:04:05'::macaddr8, 'r'::"char", '$."a"[*]'::jsonpath, '''cat'':3 ''fat'':2A,4B'::tsvector, '''a'' & !''b'''::tsquery, 'color=>"a \"b\"", size=>NULL'::hstore, 'Top.a-b.Science'::ltree, '*{,3}.Astronomy.*'::lquery, 'Science & !History'::ltxtquery, 'Ada'::citext, array['Ada', 'Bob']::citext[], '{1:1.5,3:-2.5}/5'::sparsevec(5)"#;
    assert_eq!(row.read, said(client, want).await?);

    // Inside a `::rows(…)` parameter, each is written as the database reads it from JSON.
    let member = members::RowInput {
        at: parsed("2026-12-29T12:00:00.000001Z"),
        gap: PgInterval { months: -1, days: 2, microseconds: -3 },
        span: from(1, 5),
        spans: vec![from(1, 3)],
        pin: at(1.5, -2.0),
        attrs: [("a".to_string(), None)].into(),
        id: 42,
        home: members::MailingAddress { street: Some("1 \"A\" St".into()), zip: None, meta: None, mood: Some(members::Mood::Sad), tags: Some(vec![]) },
    };
    let row = members::Query { rows: vec![member.clone()] }.run(client).await?.remove(0);
    assert_eq!((row.at, row.gap, row.span, row.spans, row.pin, row.attrs, row.id, row.home), (member.at, member.gap, member.span, member.spans, member.pin, member.attrs, member.id, member.home));

    let none = nulls::Query { input: nulls::Input { home: nulls::MailingAddress { street: None, zip: None, meta: None, mood: None, tags: None } }, gap: PgInterval::default() }.run(client).await?.expect("the one row");
    assert!(none.gap.is_none() && none.home.is_none() && none.span.is_none());
    is(&none.sent, &nulls::MailingAddress { street: None, zip: None, meta: None, mood: None, tags: None });
    is(&none.sent_gap, &PgInterval::default());

    // What no Rust value holds is an error that names the column, and so is a value of no such type.
    for (read, why) in [
        (query!("select '24:00'::timetz as c").run(client).await.map(drop), "24:00:00 is no Rust time of day"),
        (query!("select 'infinity'::date as c").run(client).await.map(drop), "infinity is no Rust date"),
        (query!("select 'empty'::int4range as c").run(client).await.map(drop), "an empty range has no representation"),
        (query!("select 'NaN'::numeric as c").run(client).await.map(drop), "NaN is no Rust decimal"),
    ] {
        let error = read.unwrap_err();
        assert!(matches!(&error, reylo::tokio_postgres::Error::Column { name, .. } if name == "c") && error.to_string().contains(why), "{error}");
    }
    let refused = query!("select :mac::macaddr8 as mac", mac = "nope".to_string()).run(client).await.unwrap_err();
    assert!(refused.to_string().contains("the parameter mac: \"nope\" is no macaddr8"), "{refused}");
    println!("values: each type written and read back as it was, and what no Rust value holds refused by name");
    Ok(())
}
