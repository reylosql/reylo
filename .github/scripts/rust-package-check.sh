#!/usr/bin/env bash
# Reylo's Rust crates as crates.io would serve them, used the way a project outside this repository
# uses them: the Rust counterpart of install-check.ts.
#
# 1. `cargo package` packs every published crate and builds each one from its own tarball, against
#    the tarballs of the others, so a crate that reads a file its package doesn't carry, or names
#    a dependency crates.io can't resolve, fails here rather than for whoever installs it.
# 2. New projects depend on the packed crates by version alone: queries typed as the crate builds
#    on sqlx 0.9 and 0.8 and on tokio-postgres, the run time on tiberius and on the clickhouse crate, then modules generated separately, with and without migrations. Each
#    builds outside the workspace so no other member's features can affect it.
#
# REYLO_TEST_PG names the Postgres server, and REYLO_TEST_MYSQL the MySQL one, whose schema is loaded
# with the client in MYSQL_CONTAINER, else the mysql on the PATH. Run it after
# `engine/build.sh --prepare`.
set -euo pipefail
pg=${REYLO_TEST_PG:?REYLO_TEST_PG names the Postgres server}
mysql=${REYLO_TEST_MYSQL:?REYLO_TEST_MYSQL names the MySQL server}
server=${pg%/*}
root=$(pwd)

# The published crates, each with its version, from the workspace's own manifests.
metadata=$(cargo metadata --no-deps --format-version 1 --locked)
crates=$(python3 -c '
import json, sys
for p in json.load(sys.stdin)["packages"]:
    if p["publish"] is None:
        print(p["name"], p["version"])
' <<<"$metadata")
runtime_features=$(python3 -c '
import json, sys
features = next(p["features"] for p in json.load(sys.stdin)["packages"] if p["name"] == "reylo")
print(",".join("reylo/" + name for name in features if name not in ("default", "macros", "migrate", "sqlx_0_8")))
' <<<"$metadata")
echo "$crates"
flags=$(awk '{ printf "-p %s ", $1 }' <<<"$crates")

echo '::group::cargo package, each crate built from its tarball'
# The SQLite engine's package carries the amalgamation the prepare step writes into its ignored
# `.sqlite/`, and cargo counts an ignored file a package includes as uncommitted. So the tree git
# tracks must be clean, untracked files included, and `--allow-dirty` admits the prepared files alone.
if [ -n "$(git status --porcelain --untracked-files=all)" ]; then
  echo 'the working tree has changes git has not committed:' >&2
  git status --porcelain --untracked-files=all >&2
  exit 1
fi
# shellcheck disable=SC2086
cargo package --locked --allow-dirty $flags
echo '::endgroup::'

projects=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/reylo-fresh.XXXXXX")
# The new projects build on the oldest Rust the crates declare, the workspace's rust-version, so that
# every run proves it, where this repository builds on the release rust-toolchain.toml pins. They sit
# outside the repository, where that file does not reach anyway.
floor=$(sed -n 's/^rust-version = "\(.*\)"$/\1/p' Cargo.toml)
rustup toolchain install "$floor" --profile minimal
export RUSTUP_TOOLCHAIN=$floor
cargo --version
trap 'rm -rf "$projects"' EXIT
# One target directory for every project, so that what they share compiles once.
export CARGO_TARGET_DIR="$projects/target"
version=$(awk '$1 == "reylo" { print $2 }' <<<"$crates")

# A project's manifest: its dependencies, then each of Reylo's crates patched to its packed copy.
manifest() {
  cat <<EOF
[package]
name = "$1"
version = "0.0.0"
edition = "2021"
publish = false

$2

# Each of Reylo's crates is the tarball cargo package wrote, as crates.io would serve it.
[patch.crates-io]
EOF
  while read -r name crate_version; do
    echo "$name = { path = \"$root/target/package/$name-$crate_version\" }"
  done <<<"$crates"
}

mysql_client() {
  if [ -n "${MYSQL_CONTAINER:-}" ]; then
    docker exec -i "$MYSQL_CONTAINER" mysql -uroot "$@"
  else
    local address=${mysql#*@}
    mysql -h "${address%:*}" -P "${address##*:}" -uroot "$@"
  fi
}

# A project's migrations, which its app runs with reylo::migrate!() on a database of their own: a
# table in one, a row in the next, since MySQL refuses DDL beside anything else in one migration.
migrations() {
  mkdir -p "$1/reylo/migrations"
  echo "create table notes (id int primary key, body $2 not null);" > "$1/reylo/migrations/20260101000000_notes.sql"
  echo "insert into notes (id, body) values (1, 'hello');" > "$1/reylo/migrations/20260102000000_hello.sql"
}

# What each project's app runs on that database, MIGRATE_URL: the deploy, again with nothing left to
# run, then the status, as `reylo migrate deploy` and `reylo migrate status` would.
migrate_main() {
  cat <<EOF
    // The macro and build script need insertion order, but the app still gets sorted JSON keys.
    let object = reylo::serde_json::json!({"z": 1, "a": 2});
    assert_eq!(object.to_string(), r#"{"a":2,"z":1}"#);
    let fresh = sqlx::${1}::connect(&std::env::var("MIGRATE_URL").expect("MIGRATE_URL")).await?;
    let ran = reylo::migrate!().run(&fresh).await?;
    assert_eq!(ran, ["20260101000000_notes.sql", "20260102000000_hello.sql"]);
    assert!(reylo::migrate!().run(&fresh).await?.is_empty());
    let status = reylo::migrate!().status(&fresh).await?;
    assert!(status.is_current(), "{status}");
    let body: String = sqlx::query_scalar("select body from notes where id = 1").fetch_one(&fresh).await?;
    assert_eq!(body, "hello");
EOF
}

# --- sqlx 0.9, the default, with a build script ---------------------------------------------------
project="$projects/fresh"
mkdir -p "$project/src" "$project/queries"
manifest fresh '[dependencies]
reylo = { version = "='"$version"'", features = ["postgres"] }
sqlx = { version = "0.9", default-features = false, features = ["postgres", "runtime-tokio"] }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
# The oldest release reylo takes, 0.4.0, the first with Clone, Debug and PartialEq on its Vector
# as a generated row derives them, where the sqlx 0.8 project below is on the newest.
pgvector = "=0.4.0"

# The pgvector feature of reylo, forwarded through a feature of the project, which the generator
# in the build script reads from Cargo as the macro does.
[features]
default = ["vector", "networks"]
vector = ["reylo/pgvector"]
# Both network features of reylo: the macro and the build script write the type of ipnetwork.
networks = ["reylo/ipnetwork", "reylo/ipnet"]

[build-dependencies]
reylo-build = "='"$version"'"' > "$project/Cargo.toml"
cat > "$project/schema.sql" <<'EOF'
create extension vector;
create table users (id int primary key, name text not null, nickname text, embedding vector(2));
create table posts (id serial primary key, author_id int not null references users (id), title text not null);
insert into users values (1, 'ada', 'countess', '[1,2]'), (2, 'bob', null, null);
insert into posts (author_id, title) values (1, 'hello');
create table hosts (id int primary key, addr inet not null);
insert into hosts values (1, '10.0.0.5/8');
EOF
cat > "$project/queries/titles.sql" <<'EOF'
select u.name, p.title from users u left join posts p on p.author_id = u.id order by u.id
EOF
cat > "$project/queries/nearest.sql" <<'EOF'
select id from users where embedding is not null order by embedding <-> :near limit 1
EOF
cat > "$project/queries/address.sql" <<'EOF'
select addr from hosts where id = 1
EOF
cat > "$project/build.rs" <<'EOF'
fn main() {
    reylo_build::rust_sqlx().input("queries").out("queries.rs").run();
}
EOF
migrations "$project" text
cat > "$project/src/main.rs" <<EOF
#[reylo::sql("select id, name, nickname from users where id = :id")]
mod get_user {}

#[reylo::sql("select count(*) as n from users")]
mod count_users {}

#[reylo::sql("select id, embedding from users where embedding = :embedding")]
mod by_embedding {}

#[reylo::sql("select addr from hosts where addr <<= :net::cidr")]
mod within {}

mod queries {
    include!(concat!(env!("OUT_DIR"), "/queries.rs"));
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
$(migrate_main PgPool)
    let pool = sqlx::PgPool::connect(&std::env::var("DATABASE_URL").expect("DATABASE_URL")).await?;
    let bob: Option<get_user::Row> = get_user::Query { id: 2 }.run(&pool).await?;
    let nickname: Option<String> = bob.expect("bob").nickname;
    assert_eq!(nickname, None);
    let n: i64 = count_users::Query.run(&pool).await?.n;
    assert_eq!(n, 2);
    let titles: Vec<queries::titles::Row> = queries::titles::Query.run(&pool).await?;
    let title: &Option<String> = &titles[1].title;
    assert_eq!(title, &None);
    // A vector, in a module the build script wrote and in one the macro wrote.
    let nearest = queries::nearest::Query { near: pgvector::Vector::from(vec![1.0, 2.5]) }.run(&pool).await?;
    assert_eq!(nearest.map(|r| r.id), Some(1));
    let found = by_embedding::Query { embedding: pgvector::Vector::from(vec![1.0, 2.0]) }.run(&pool).await?;
    assert_eq!(found.iter().map(|r| (r.id, r.embedding.to_vec())).collect::<Vec<_>>(), [(1, vec![1.0, 2.0])]);
    // With ipnetwork and ipnet both on, ipnetwork's type, as sqlx's own macros prefer it.
    let net: sqlx::types::ipnetwork::IpNetwork = "10.0.0.0/8".parse()?;
    let found: Vec<sqlx::types::ipnetwork::IpNetwork> = within::Query { net }.run(&pool).await?.into_iter().map(|r| r.addr).collect();
    let addr: sqlx::types::ipnetwork::IpNetwork = queries::address::Query.run(&pool).await?.expect("a host").addr;
    assert_eq!((found, addr.to_string()), (vec![addr], "10.0.0.5/8".to_string()));
    println!("a project outside the workspace built Reylo from its packages, ran its queries and migrated a database");
    Ok(())
}
EOF
psql "$pg" -v ON_ERROR_STOP=1 -q -c 'drop database if exists reylo_fresh' -c 'create database reylo_fresh' -c 'drop database if exists reylo_fresh_migrate' -c 'create database reylo_fresh_migrate'
psql "$server/reylo_fresh" -v ON_ERROR_STOP=1 -q -f "$project/schema.sql"
echo '::group::a new project on sqlx 0.9, built from the packages and run'
(cd "$project" && DATABASE_URL="$server/reylo_fresh" MIGRATE_URL="$server/reylo_fresh_migrate" cargo run -q)
# An offline checkout needs only the query entries, not the rest of the ignored cache.
offline="$projects/offline"
mkdir -p "$offline/reylo/.cache/queries"
cp -R "$project"/{Cargo.toml,Cargo.lock,src,queries,build.rs} "$offline/"
cp -R "$project/reylo/migrations" "$offline/reylo/"
cp "$project"/reylo/.cache/queries/*.json "$offline/reylo/.cache/queries/"
(cd "$offline" && SQLX_OFFLINE=true DATABASE_URL="$pg" cargo build -q --locked)
echo '::endgroup::'

# --- sqlx 0.8 on Postgres: a borrowed parameter's stream, an enum bound, an exact numeric, a vector -
project="$projects/fresh-sqlx08"
mkdir -p "$project/src"
manifest fresh-sqlx08 '[dependencies]
reylo = { version = "='"$version"'", default-features = false, features = ["sqlx_0_8", "postgres", "macros", "migrate", "rust_decimal", "chrono", "pgvector", "ipnet", "mac_address", "bit-vec"] }
sqlx = { version = "0.8", default-features = false, features = ["postgres", "runtime-tokio", "rust_decimal", "chrono"] }
# The pgvector of the project, whose Vector and HalfVector the queries take, with its sqlx support on,
# which Cargo resolves to sqlx 0.9: the vectors go through the codec of reylo on sqlx 0.8 all the same.
pgvector = { version = "0.4", features = ["sqlx", "halfvec"] }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
futures-util = { version = "0.3", default-features = false }' > "$project/Cargo.toml"
cat > "$project/schema.sql" <<'EOF'
create extension vector;
create table items (id int primary key, name text not null, status text not null check (status in ('draft', 'done')), price numeric, due date, embedding vector(2));
insert into items values (1, 'a', 'draft', 1.50, '2026-11-17', '[1,2]'), (2, 'b', 'done', 1e40, 'infinity', null);
create table hosts (id int primary key, addr inet not null, net cidr not null, mac macaddr not null, flags bit(3) not null, half halfvec(2) not null);
insert into hosts values (1, '10.0.0.5/8', '10.0.0.0/8', '08:00:2b:01:02:03', B'101', '[1,2.5]');
create domain address as inet;
create domain network as cidr;
create domain hardware as macaddr;
create domain flag_bits as bit(3);
create domain half_embedding as halfvec(2);
create domain embedding as vector(2);
create table domain_arrays (id int primary key, addrs address[] not null, nets network[] not null, macs hardware[] not null, flags flag_bits[] not null, halves half_embedding[] not null, embeddings embedding[] not null);
insert into domain_arrays values (1, '{10.0.0.5/8}', '{10.0.0.0/8}', '{08:00:2b:01:02:03}', '{101}', '{"[1,2.5]"}', '{"[1,2]"}');
create type tag_pair as (label varchar(30), rank int4);
create table extra_types (id int primary key, clock timetz not null, span int4range not null, pair tag_pair not null, tsv tsvector not null, doc xml not null);
insert into extra_types values (1, '09:30:00+02', '[1,5)', row('alpha', 7)::tag_pair, 'cat:1 dog:2'::tsvector, '<a/>');
EOF
migrations "$project" text
cat > "$project/src/main.rs" <<EOF
use futures_util::StreamExt;

#[reylo::sql("select id, status from items where name <> :name order by id")]
mod other_items {}

#[reylo::sql("select id from items where status = :status")]
mod items_by_status {}

#[reylo::sql("select price from items where id = :id")]
mod price {}

#[reylo::sql("select due from items where id = :id")]
mod due {}

#[reylo::sql("select id, embedding from items where embedding = :embedding")]
mod item_by_embedding {}

#[reylo::sql("select addr, net, mac, flags, half from hosts where net = :net::cidr and mac = :mac and flags = :flags and half = :half")]
mod host {}

#[reylo::sql("select addrs, nets, macs, flags, halves, embeddings from domain_arrays where id = 1")]
mod domain_arrays {}

#[reylo::sql("update domain_arrays set addrs = :addrs, nets = :nets, macs = :macs, flags = :flags, halves = :halves, embeddings = :embeddings where id = 1")]
mod set_domain_arrays {}

#[reylo::sql("insert into items :items::rows(id int4 not null, name text not null, status text not null, price numeric) returning id, name, price")]
mod insert_items {}

#[reylo::sql("select clock, span, pair, tsv, doc from extra_types where id = 1")]
mod get_extra_types {}

#[reylo::sql("update extra_types set clock = :clock, span = :span, pair = input.pair, tsv = :tsv, doc = :doc from :input::row(pair tag_pair not null) as input where id = 1")]
mod set_extra_types {}

#[reylo::sql("select '24:00:00+00'::timetz as t")]
mod midnight_timetz {}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
$(migrate_main PgPool)
    let pool = sqlx::PgPool::connect(&std::env::var("DATABASE_URL").expect("DATABASE_URL")).await?;
    // A text parameter the rows' stream borrows.
    let name = String::from("a");
    let mut inline = reylo::query!("select id from items where name <> \$1", &name).stream(&pool);
    assert_eq!(inline.next().await.expect("one row")?.id, 2);
    drop(inline);
    let rows: Vec<other_items::Row> = other_items::Query { name: "a" }.stream(&pool).map(|row| row.expect("a row")).collect().await;
    assert_eq!(rows.len(), 1);
    // A value of the enum the CHECK lists, whose encoder writes into the buffer each sqlx version
    // names its own way: another query's parameter compared with the column takes it.
    let done = items_by_status::Query { status: reylo::Enum::cast(rows[0].status) }.run(&pool).await?;
    assert_eq!(done.len(), 1);
    let exact: Option<reylo::sqlx::types::Decimal> = price::Query { id: 1 }.run(&pool).await?.expect("a").price;
    assert_eq!(exact.map(|d| d.to_string()), Some("1.50".to_string()));
    // 10^40 is past a Decimal's range: an error, where sqlx 0.8's own decoder panics.
    assert!(price::Query { id: 2 }.run(&pool).await.is_err());
    // A date, read exactly, and infinity refused, as on sqlx 0.9.
    let date: Option<reylo::sqlx::types::chrono::NaiveDate> = due::Query { id: 1 }.run(&pool).await?.expect("a").due;
    assert_eq!(date.map(|d| d.to_string()), Some("2026-11-17".to_string()));
    assert!(due::Query { id: 2 }.run(&pool).await.is_err());
    // A vector on sqlx 0.8, beside a pgvector whose own sqlx support is on 0.9.
    let found = item_by_embedding::Query { embedding: pgvector::Vector::from(vec![1.0, 2.0]) }.run(&pool).await?;
    assert_eq!(found.iter().map(|r| (r.id, r.embedding.to_vec())).collect::<Vec<_>>(), [(1, vec![1.0, 2.0])]);
    // An inet and a cidr as ipnet's type, a macaddr, a bit string and a halfvec, on sqlx 0.8.
    let net: sqlx::types::ipnet::IpNet = "10.0.0.0/8".parse()?;
    let mac: sqlx::types::mac_address::MacAddress = "08:00:2b:01:02:03".parse()?;
    let flags = sqlx::types::BitVec::from_fn(3, |i| i != 1);
    let half = pgvector::HalfVector::from_f32_slice(&[1.0, 2.5]);
    let found = host::Query { net, mac, flags: flags.clone(), half: half.clone() }.run(&pool).await?;
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].addr.to_string(), found[0].net, found[0].mac, &found[0].flags, &found[0].half), ("10.0.0.5/8".to_string(), net, mac, &flags, &half));
    // A cidr parameter with bits set past its prefix is refused, not compared as 10.0.0.0/8.
    assert!(host::Query { net: "10.0.0.5/8".parse()?, mac, flags, half }.run(&pool).await.is_err());
    // Arrays of a domain over each, read and written back on sqlx 0.8.
    let a = domain_arrays::Query.run(&pool).await?.expect("a row");
    assert_eq!((a.addrs[0].map(|n| n.to_string()), a.nets[0], a.embeddings[0].as_ref().map(|e| e.to_vec())), (Some("10.0.0.5/8".to_string()), Some(net), Some(vec![1.0, 2.0])));
    let flat = |v: &Vec<Option<sqlx::types::ipnet::IpNet>>| v.iter().flatten().copied().collect::<Vec<_>>();
    let mut tx = pool.begin().await?;
    let changed = set_domain_arrays::Query {
        addrs: flat(&a.addrs),
        nets: flat(&a.nets),
        macs: a.macs.iter().flatten().copied().collect(),
        flags: a.flags.iter().flatten().cloned().collect(),
        halves: a.halves.iter().flatten().cloned().collect(),
        embeddings: a.embeddings.iter().flatten().cloned().collect(),
    }
    .run(&mut *tx)
    .await?;
    assert_eq!(changed, 1);
    assert_eq!(domain_arrays::Query.run(&mut *tx).await?.expect("a row"), a);
    // Structured parameters (\`::rows\`) work on sqlx 0.8 even without sqlx's \`json\` feature enabled.
    let added = insert_items::Query {
        items: vec![insert_items::Item { id: 10, name: "c".into(), status: "draft".into(), price: Some("9.99".parse()?) }],
    }
    .run(&mut *tx)
    .await?;
    assert_eq!((added[0].id, added[0].name.as_str(), added[0].price.map(|d| d.to_string()).as_deref()), (10, "c", Some("9.99")));
    // timetz, ranges, composites, tsvector and xml on sqlx 0.8 (plus 24:00:00 refusal).
    let ex = get_extra_types::Query.run(&mut *tx).await?.expect("extra");
    assert_eq!((ex.clock.time.to_string().as_str(), ex.pair.label.as_deref(), ex.pair.rank, ex.tsv.as_str(), ex.doc.as_str()), ("09:30:00", Some("alpha"), Some(7), "'cat':1 'dog':2", "<a/>"));
    assert_eq!(set_extra_types::Query { clock: ex.clock.clone(), span: ex.span.clone(), input: set_extra_types::Input { pair: set_extra_types::TagPair { label: ex.pair.label.clone(), rank: ex.pair.rank } }, tsv: ex.tsv.clone(), doc: ex.doc.clone() }.run(&mut *tx).await?, 1);
    assert!(midnight_timetz::Query.run(&mut *tx).await.is_err());
    tx.rollback().await?;
    println!("a project on sqlx 0.8 built Reylo from its packages, ran its Postgres queries and migrated a database");
    Ok(())
}
EOF
psql "$pg" -v ON_ERROR_STOP=1 -q -c 'drop database if exists reylo_fresh_sqlx08' -c 'create database reylo_fresh_sqlx08' -c 'drop database if exists reylo_fresh_sqlx08_migrate' -c 'create database reylo_fresh_sqlx08_migrate'
psql "$server/reylo_fresh_sqlx08" -v ON_ERROR_STOP=1 -q -f "$project/schema.sql"
echo '::group::a new project on sqlx 0.8 and Postgres'
(cd "$project" && cargo generate-lockfile -q && cargo tree -q -p pgvector -e normal --depth 1 | grep -q 'sqlx v0.9') || { echo "the project's pgvector did not resolve to sqlx 0.9, so the check checks nothing" >&2; exit 1; }
(cd "$project" && DATABASE_URL="$server/reylo_fresh_sqlx08" MIGRATE_URL="$server/reylo_fresh_sqlx08_migrate" cargo run -q)
echo '::endgroup::'

# --- sqlx 0.8 on MySQL: text with a binary collation ----------------------------------------------
project="$projects/fresh-sqlx08-mysql"
mkdir -p "$project/src"
manifest fresh-sqlx08-mysql '[dependencies]
reylo = { version = "='"$version"'", default-features = false, features = ["sqlx_0_8", "mysql", "macros", "migrate", "jiff", "uuid"] }
sqlx = { version = "0.8", default-features = false, features = ["mysql", "runtime-tokio", "time"] }
jiff = { version = "1", default-features = false, features = ["std"] }
uuid = { version = "1", default-features = false, features = ["std"] }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }' > "$project/Cargo.toml"
cat > "$project/schema.sql" <<'EOF'
create table links (id binary(16) primary key, word_id char(36) collate utf8mb4_bin not null, note varchar(20) not null);
create table words (id int primary key, word varchar(20) collate utf8mb4_bin not null default 'Default');
insert into words values (1, 'Hello');
create table spots (id int primary key, pin point not null, seen datetime(6) not null, lasts time not null, was time not null);
insert into spots values (1, ST_GeomFromText('POINT(1 2)'), '2000-01-01 00:00:00', '01:00:00', '-30:15:00');
EOF
migrations "$project" 'varchar(20)'
cat > "$project/src/main.rs" <<EOF
#[reylo::sql("select word from words where id = :id")]
mod word {}

#[reylo::sql("insert into words :words::rows(id int not null, word varchar(20) not null)")]
mod insert_words {}

#[reylo::sql("insert into words :words::rows(id int not null, word? varchar(20) not null)")]
mod insert_defaults {}

// Reylo's uuid feature without sqlx's own, which only a UUID column needs.
#[reylo::sql("insert into links (id, word_id, note) values (:id, :word_id, 'first')")]
mod add_link {
    pub struct Params { pub id: uuid::Uuid, pub word_id: uuid::Uuid }
}

#[reylo::sql("select id, word_id, note from links where id = :id")]
mod get_link {
    pub struct Params { pub id: uuid::Uuid }
    #[derive(Debug, PartialEq)]
    pub struct Row { pub id: uuid::Uuid, pub word_id: Option<uuid::Uuid>, pub note: String }
}

#[reylo::sql("select pin, seen from spots where id = 1")]
mod get_spot {}

#[reylo::sql("update spots set pin = :pin, seen = :seen where id = 1")]
mod set_spot {}

#[reylo::sql("select lasts, was from spots where was = :was")]
mod spot_times {}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
$(migrate_main MySqlPool)
    let pool = sqlx::MySqlPool::connect(&std::env::var("DATABASE_URL").expect("DATABASE_URL")).await?;
    // sqlx 0.8 reads no text of a binary collation into a String; Reylo's decoder does.
    assert_eq!(reylo::query!("select word from words where id = ?", 1).run(&pool).await?.expect("hello").word, "Hello");
    let word: String = word::Query { id: 1 }.run(&pool).await?.expect("hello").word;
    assert_eq!(word, "Hello");
    let (id, word_id) = (uuid::Uuid::from_u128(0x019a6b2c3d4e7f809a1b2c3d4e5f6071), uuid::Uuid::from_u128(7));
    add_link::Query { id, word_id }.run(&pool).await?;
    assert_eq!(get_link::Query { id }.run(&pool).await?, Some(get_link::Row { id, word_id: Some(word_id), note: "first".into() }));
    let mut tx = pool.begin().await?;
    let added = insert_words::Query { words: vec![insert_words::Word { id: 2, word: "World".into() }] }.run(&mut *tx).await?;
    let stored: String = word::Query { id: 2 }.run(&mut *tx).await?.expect("world").word;
    insert_defaults::Query { words: vec![insert_defaults::Word { id: 3, word: None }] }.run(&mut *tx).await?;
    assert_eq!(word::Query { id: 3 }.run(&mut *tx).await?.expect("the default").word, "Default");
    let pin: Vec<u8> = get_spot::Query.run(&mut *tx).await?.expect("spot").pin;
    assert_eq!(pin.len(), 25);
    let seen: jiff::civil::DateTime = "1999-12-31T23:59:59.123456".parse()?;
    assert_eq!(set_spot::Query { pin: pin.clone(), seen }.run(&mut *tx).await?, 1);
    let spot = get_spot::Query.run(&mut *tx).await?.expect("spot");
    assert_eq!((spot.pin, spot.seen), (pin, seen));
    // sqlx 0.8 answers a time's sign the wrong way round.
    let was = jiff::SignedDuration::new(-(30 * 3600 + 15 * 60), 0);
    let times = spot_times::Query { was }.run(&mut *tx).await?.remove(0);
    assert_eq!((times.lasts, times.was), (jiff::SignedDuration::from_hours(1), was));
    tx.rollback().await?;
    assert_eq!((added, stored.as_str()), (1, "World"));
    println!("a project on sqlx 0.8 built Reylo from its packages, ran its MySQL queries and migrated a database");
    Ok(())
}
EOF
mysql_client -e 'drop database if exists reylo_fresh_sqlx08; create database reylo_fresh_sqlx08; drop database if exists reylo_fresh_sqlx08_migrate; create database reylo_fresh_sqlx08_migrate'
mysql_client reylo_fresh_sqlx08 < "$project/schema.sql"
echo '::group::a new project on sqlx 0.8 and MySQL'
(cd "$project" && DATABASE_URL="$mysql/reylo_fresh_sqlx08" MIGRATE_URL="$mysql/reylo_fresh_sqlx08_migrate" cargo run -q)
echo '::endgroup::'

# --- tokio-postgres, with no sqlx in the project ---------------------------------------------------
project="$projects/fresh-tokio"
mkdir -p "$project/src"
manifest fresh-tokio '[dependencies]
reylo = { version = "='"$version"'", default-features = false, features = ["tokio_postgres_0_7", "postgres", "macros", "migrate", "jiff"] }
tokio-postgres = "0.7"
jiff = { version = "1", default-features = false, features = ["std"] }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }' > "$project/Cargo.toml"
cat > "$project/schema.sql" <<'EOF'
create type mood as enum ('ok', 'sad');
create table users (id int primary key, name text not null, mood mood not null, joined timestamptz not null);
insert into users values (1, 'ada', 'ok', '2026-01-01 00:00:00+00'), (2, 'bob', 'sad', '2026-02-01 00:00:00+00');
EOF
migrations "$project" text
cat > "$project/src/main.rs" <<'EOF'
use reylo::tokio_postgres::{query, sql};
use tokio_postgres::{Client, NoTls};

#[sql("select id, name, mood, json_build_object('name', name) as card from users where mood = :mood and joined < :before order by id")]
mod users_by_mood {}

async fn connect(name: &str) -> Result<Client, tokio_postgres::Error> {
    let (client, connection) = tokio_postgres::connect(&std::env::var(name).expect(name), NoTls).await?;
    tokio::spawn(connection);
    Ok(client)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = connect("DATABASE_URL").await?;
    assert_eq!(query!("select name from users where id = $1", 1).run(&client).await?.expect("ada").name, "ada");
    let before: jiff::Timestamp = "2026-06-01T00:00:00Z".parse()?;
    let sad = users_by_mood::Query { mood: users_by_mood::Mood::Sad, before }.run(&client).await?.remove(0);
    assert_eq!((sad.id, sad.mood, sad.card.name.as_str()), (2, users_by_mood::Mood::Sad, "bob"));

    let mut fresh = connect("MIGRATE_URL").await?;
    let ran = reylo::tokio_postgres::migrate!().run(&mut fresh).await?;
    assert_eq!(ran, ["20260101000000_notes.sql", "20260102000000_hello.sql"]);
    assert!(reylo::tokio_postgres::migrate!().status(&mut fresh).await?.is_current());
    println!("a project on tokio-postgres built Reylo from its packages, ran its queries and migrated a database");
    Ok(())
}
EOF
psql "$pg" -v ON_ERROR_STOP=1 -q -c 'drop database if exists reylo_fresh_tokio' -c 'create database reylo_fresh_tokio' -c 'drop database if exists reylo_fresh_tokio_migrate' -c 'create database reylo_fresh_tokio_migrate'
psql "$server/reylo_fresh_tokio" -v ON_ERROR_STOP=1 -q -f "$project/schema.sql"
echo '::group::a new project on tokio-postgres'
(cd "$project" && DATABASE_URL="$server/reylo_fresh_tokio" MIGRATE_URL="$server/reylo_fresh_tokio_migrate" cargo run -q)
if (cd "$project" && cargo tree -q --locked -e normal,build --target all --prefix none --format '{p}') | grep '^sqlx'; then
  echo 'a project on tokio-postgres builds sqlx' >&2
  exit 1
fi
echo '::endgroup::'

# --- tiberius, for SQL Server: this job has no server, so the project has the run time and no query --
project="$projects/fresh-tiberius"
mkdir -p "$project/src"
manifest fresh-tiberius '[dependencies]
reylo = { version = "='"$version"'", default-features = false, features = ["tiberius_0_13", "macros", "jiff"] }
tiberius = { version = "0.13", default-features = false, features = ["tds73", "rustls"] }
tokio = { version = "1", features = ["macros", "net", "rt-multi-thread"] }
tokio-util = { version = "0.7", features = ["compat"] }' > "$project/Cargo.toml"
cat > "$project/src/main.rs" <<'EOF'
use tokio_util::compat::Compat;

fn runs_on<C: reylo::tiberius::Connection>() {}

fn main() {
    runs_on::<tiberius::Client<Compat<tokio::net::TcpStream>>>();
    println!("a project on tiberius built Reylo from its packages");
}
EOF
echo '::group::a new project on tiberius'
(cd "$project" && cargo run -q)
echo '::endgroup::'

# --- The clickhouse crate, for ClickHouse: no server here either ------------------------------------
project="$projects/fresh-clickhouse"
mkdir -p "$project/src"
manifest fresh-clickhouse '[dependencies]
reylo = { version = "='"$version"'", default-features = false, features = ["clickhouse_0_15", "macros", "jiff"] }
clickhouse = "0.15.3"' > "$project/Cargo.toml"
cat > "$project/src/main.rs" <<'EOF'
fn main() {
    let _: reylo::clickhouse::Client = clickhouse::Client::default();
    println!("a project on the clickhouse crate built Reylo from its packages");
}
EOF
echo '::group::a new project on the clickhouse crate'
(cd "$project" && cargo run -q)
echo '::endgroup::'

# --- Modules a generator wrote, with the macros off: no statement analyzed as the crate compiles ----
# Generate outside the app so the generator's own dependencies can never mask a leak.
project="$projects/fresh-codegen"
generator="$projects/fresh-codegen-generator"
mkdir -p "$project/src" "$project/queries" "$generator/src"
manifest fresh-codegen '[dependencies]
reylo = { version = "='"$version"'", default-features = false, features = ["sqlx_0_9", "postgres"] }
sqlx = { version = "0.9", default-features = false, features = ["postgres", "runtime-tokio"] }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
[features]
migrate = ["reylo/migrate"]' > "$project/Cargo.toml"
# What `reylo generate:rust-sqlx --out src/queries.rs` runs, from the crate's directory.
manifest fresh-codegen-generator '[dependencies]
reylo-build = "='"$version"'"' > "$generator/Cargo.toml"
cat > "$generator/src/main.rs" <<'EOF'
fn main() {
    let out = std::env::args().nth(1).unwrap_or_else(|| "src/queries.rs".into());
    reylo_build::generate::rust_sqlx().input("queries").out(out).run().expect("the modules");
}
EOF
cat > "$project/schema.sql" <<'EOF'
create table users (id int primary key, name text not null, nickname text);
insert into users values (1, 'ada', 'countess'), (2, 'bob', null);
EOF
cat > "$project/queries/get_user.sql" <<'EOF'
select id, name, nickname from users where id = :id
EOF
migrations "$project" text
cat > "$project/src/main.rs" <<EOF
mod queries;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(feature = "migrate")]
    {
$(migrate_main PgPool)
    }
    let pool = sqlx::PgPool::connect(&std::env::var("DATABASE_URL").expect("DATABASE_URL")).await?;
    let bob: Option<queries::get_user::Row> = queries::get_user::Query { id: 2 }.run(&pool).await?;
    assert_eq!(bob.expect("bob").nickname, None);
    Ok(())
}
EOF
psql "$pg" -v ON_ERROR_STOP=1 -q -c 'drop database if exists reylo_fresh_codegen' -c 'create database reylo_fresh_codegen' -c 'drop database if exists reylo_fresh_codegen_migrate' -c 'create database reylo_fresh_codegen_migrate'
psql "$server/reylo_fresh_codegen" -v ON_ERROR_STOP=1 -q -f "$project/schema.sql"
echo '::group::a new project on the modules a generator wrote, with the macros off'
(cd "$project" && DATABASE_URL="$server/reylo_fresh_codegen" cargo run -q --manifest-path "$generator/Cargo.toml")
# A reverse lookup can succeed with no output for a disabled optional dependency. Check the
# complete locked build graph instead, and require packages we know should be there.
(
  cd "$project"
  cargo generate-lockfile -q
  graph() {
    cargo tree -q --locked -e normal,build --target all --prefix none --format '{p}' "$@" | awk '{print $1}' | sort -u
  }
  require() { grep -Fxq "$1" <<<"$packages" || { echo "missing dependency: $1" >&2; exit 1; }; }
  forbid() { if grep -Fxq "$1" <<<"$packages"; then echo "unexpected dependency: $1" >&2; exit 1; fi; }
  for features in '' migrate; do
    packages=$(graph --features "$features")
    require reylo
    require sqlx-postgres
    if [ "$features" = migrate ]; then
      require reylo-macros
      require reylo-migrate
    else
      for dep in reylo-macros reylo-migrate reylo-engine reylo-engine-core reylo-sql; do forbid "$dep"; done
    fi
    for dep in reylo-build reylo-engine-postgres tokio-postgres ring rustls; do forbid "$dep"; done
    env -u DATABASE_URL cargo build -q --locked --features "$features"
    DATABASE_URL="$server/reylo_fresh_codegen" MIGRATE_URL="$server/reylo_fresh_codegen_migrate" "$CARGO_TARGET_DIR/debug/fresh-codegen"
  done
  # No database or type feature may silently turn the query macros back on.
  packages=$(graph --features "$runtime_features")
  require jiff
  require sqlx-mysql
  require sqlx-sqlite
  for dep in reylo-macros reylo-migrate reylo-build reylo-engine reylo-engine-core reylo-sql; do forbid "$dep"; done
  packages=$(graph --features "$runtime_features,migrate")
  require jiff
  require reylo-macros
  forbid reylo-build
  for dep in reylo-engine-postgres reylo-engine-mysql reylo-engine-sqlite; do forbid "$dep"; done

  # With an unrelated Cargo config and no lockfile, a platform-specific driver
  # must not block a timestamp query, nor may a dev feature change the app.
  mkdir -p tests/queries .cargo
  echo 'select now() as at' > queries/event.sql
  export DATABASE_URL="$server/reylo_fresh_codegen"
  mv Cargo.lock previous.lock
  mv Cargo.toml original.toml
  printf '%s\n' '[build]' 'jobs = 2' > .cargo/config.toml
  manifest fresh-codegen '[dependencies]
reylo = { version = "='"$version"'", default-features = false, features = ["sqlx_0_9", "postgres", "chrono"] }' > Cargo.toml
  cat >> Cargo.toml <<EOF
[target.'cfg(windows)'.dependencies]
reylo = { version = "=$version", default-features = false, features = ["mysql"] }
EOF
  env -u CARGO_BUILD_TARGET "$CARGO_TARGET_DIR/debug/fresh-codegen-generator" src/app.rs
  grep -q 'chrono::DateTime' src/app.rs
  cat >> Cargo.toml <<EOF
[target.'cfg(windows)'.dev-dependencies]
reylo = { version = "=$version", default-features = false, features = ["jiff"] }
EOF
  env -u CARGO_BUILD_TARGET "$CARGO_TARGET_DIR/debug/fresh-codegen-generator" src/app.rs
  grep -q 'chrono::DateTime' src/app.rs
  if env -u CARGO_BUILD_TARGET "$CARGO_TARGET_DIR/debug/fresh-codegen-generator" tests/varies.rs 2> diagnostic; then exit 1; fi
  grep -q 'CARGO_BUILD_TARGET' diagnostic
  test ! -e Cargo.lock
  mv original.toml Cargo.toml

  # The root crate has chrono in tests and jiff on Windows. Its workspace's default
  # member uses jiff everywhere. Generate for the root, with the target set only in
  # Cargo's config and the output reached through a parent.
  cat >> Cargo.toml <<EOF
[workspace]
members = ["other"]
default-members = ["other"]
[dev-dependencies]
reylo = { version = "=$version", default-features = false, features = ["chrono"] }
[target.'cfg(windows)'.dependencies]
reylo = { version = "=$version", default-features = false, features = ["jiff"] }
EOF
  mkdir -p other/src
  touch other/src/lib.rs
  cat > other/Cargo.toml <<EOF
[package]
name = "other"
version = "0.0.0"
edition = "2021"
[dependencies]
reylo = { version = "=$version", default-features = false, features = ["sqlx_0_9", "postgres", "jiff"] }
EOF
  # With no lockfile, the generator must not silently use the host in place of
  # Cargo's configured target. The explicit target works before a first fetch.
  printf '%s\n' '[build]' 'target = "x86_64-pc-windows-msvc"' > .cargo/config.toml
  if env -u CARGO_BUILD_TARGET "$CARGO_TARGET_DIR/debug/fresh-codegen-generator" src/windows.rs 2> diagnostic; then exit 1; fi
  grep -q 'CARGO_BUILD_TARGET' diagnostic
  test ! -e src/windows.rs
  CARGO_BUILD_TARGET=x86_64-pc-windows-msvc "$CARGO_TARGET_DIR/debug/fresh-codegen-generator" src/windows.rs
  grep -q 'jiff::Timestamp' src/windows.rs
  test ! -e Cargo.lock
  mv .cargo/config.toml windows.toml
  cargo generate-lockfile -q
  cargo tree --locked --edges normal --depth 1
  "$CARGO_TARGET_DIR/debug/fresh-codegen-generator" src/../tests/queries/mod.rs
  grep -q 'chrono::DateTime' tests/queries/mod.rs
  echo 'mod queries;' > tests/check.rs
  cargo test -q --locked -p fresh-codegen --test check
  mv windows.toml .cargo/config.toml
  cargo tree --locked -p fresh-codegen --edges normal --depth 1
  "$CARGO_TARGET_DIR/debug/fresh-codegen-generator" tests/../src/queries.rs
  grep -q 'jiff::Timestamp' src/queries.rs
)
echo '::endgroup::'
