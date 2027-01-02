#!/usr/bin/env bash
# The Rust crate's demos (rust/demo-*), built and run on the CI job's databases: each statement typed
# by #[reylo::sql] as the crate compiles, against a database made from the demo's schema, then the
# modules reylo generate and reylo-build write, compiled and run, then a misspelt column in a
# statement of each, which must fail the build at its file, line and column. A demo builds only with
# its `live` feature, so the workspace's own build, which has no database, leaves them out.
#
# REYLO_TEST_PG and REYLO_TEST_MYSQL name the servers, as for the migrations' tests. The MySQL schema
# is loaded with the client in MYSQL_CONTAINER, the service's container, else the mysql on the PATH.
# SQL Server's demo runs where SQLSERVER_CONTAINER names the container REYLO_TEST_SQLSERVER reaches, and
# ClickHouse's where CLICKHOUSE_CONTAINER names REYLO_TEST_CLICKHOUSE's.
# The reylo binary is the workspace's debug build, target/debug/reylo.
set -euo pipefail
pg=${REYLO_TEST_PG:?REYLO_TEST_PG names the Postgres server}
mysql=${REYLO_TEST_MYSQL:?REYLO_TEST_MYSQL names the MySQL server}
server=${pg%/*}

psql "$pg" -v ON_ERROR_STOP=1 -q -c 'drop database if exists rust_demo' -c 'create database rust_demo' -c 'drop database if exists rust_docs' -c 'create database rust_docs' -c 'drop database if exists rust_docs_migrate' -c 'create database rust_docs_migrate' -c 'drop database if exists rust_jiff' -c 'create database rust_jiff'
psql "$server/rust_demo" -v ON_ERROR_STOP=1 -q -f rust/demo-reylo/schema.sql
psql "$server/rust_docs" -v ON_ERROR_STOP=1 -q -f rust/demo-docs/schema.sql
psql "$server/rust_jiff" -v ON_ERROR_STOP=1 -q -f rust/demo-jiff/schema.sql
mysql_client() {
  if [ -n "${MYSQL_CONTAINER:-}" ]; then
    docker exec -i "$MYSQL_CONTAINER" mysql -uroot "$@"
  else
    local address=${mysql#*@}
    mysql -h "${address%:*}" -P "${address##*:}" -uroot "$@"
  fi
}
mysql_client -e 'drop database if exists rust_demo; create database rust_demo'
mysql_client rust_demo < rust/demo-mysql/schema.sql
mysql_client -e 'drop database if exists rust_jiff; create database rust_jiff'
mysql_client rust_jiff < rust/demo-jiff/schema-mysql.sql
rm -f rust/demo-sqlite/demo.db rust/demo-sqlite/archive.db
python3 -c 'import sqlite3, sys; sqlite3.connect(sys.argv[1]).executescript(open(sys.argv[2]).read())' rust/demo-sqlite/demo.db rust/demo-sqlite/schema.sql
python3 -c 'import sqlite3, sys; sqlite3.connect(sys.argv[1]).executescript("create table users (id text primary key not null, name text not null); insert into users values (\x27u-1\x27, \x27ada\x27);")' rust/demo-sqlite/archive.db

echo '::group::demo-reylo, on Postgres'
DATABASE_URL="$server/rust_demo" cargo run -q -p demo-reylo --features live
# Force another expansion, this time without the URL: the cache must cover both macros.
env -u DATABASE_URL REYLO_ANALYSIS_KEY=offline cargo build -q -p demo-reylo --features live
# Only the live requirement changes. Cargo must expand the macros again, not reuse the offline build.
if env -u DATABASE_URL REYLO_ANALYSIS_KEY=offline REYLO_REQUIRE_LIVE=1 cargo build -q -p demo-reylo --features live 2> "${RUNNER_TEMP:-/tmp}/require-live.log"; then
  echo 'cargo reused an offline macro expansion with REYLO_REQUIRE_LIVE=1' >&2
  exit 1
fi
grep -q 'REYLO_REQUIRE_LIVE=1' "${RUNNER_TEMP:-/tmp}/require-live.log" || { cat "${RUNNER_TEMP:-/tmp}/require-live.log"; exit 1; }
# An offline build reads the cache with a URL set too, as a CI that sets SQLX_OFFLINE for sqlx's own
# macros keeps DATABASE_URL for its tests: here a database that can be reached and holds none of the
# demo's tables, whose own answer would refuse every statement. Each variable is watched, so turning
# one on or off analyzes again.
psql "$pg" -v ON_ERROR_STOP=1 -q -c 'drop database if exists rust_demo_empty' -c 'create database rust_demo_empty'
demo_fresh() {
  cargo build -q -p demo-reylo --features live --message-format=json |
    jq -es --argjson fresh "$1" '[.[] | select(.reason == "compiler-artifact" and .target.name == "demo-reylo") | .fresh] == [$fresh]'
}
SQLX_OFFLINE=true DATABASE_URL="$server/rust_demo_empty" REYLO_ANALYSIS_KEY=offline demo_fresh false
REYLO_OFFLINE=1 SQLX_OFFLINE=true DATABASE_URL="$server/rust_demo_empty" REYLO_ANALYSIS_KEY=offline demo_fresh false
REYLO_OFFLINE=1 DATABASE_URL="$server/rust_demo_empty" REYLO_ANALYSIS_KEY=offline demo_fresh false
# The same cached build, now with live checks required. Neither policy can silently win.
conflict() {
  local log=${RUNNER_TEMP:-/tmp}/conflict.log name=$1
  shift
  if REYLO_REQUIRE_LIVE=1 "$@" 2> "$log"; then
    echo "a live check accepted $name" >&2
    exit 1
  fi
  grep -Fq "REYLO_REQUIRE_LIVE=1 conflicts with $name" "$log" || { cat "$log"; exit 1; }
}
REYLO_OFFLINE=1 DATABASE_URL="$server/rust_demo_empty" REYLO_ANALYSIS_KEY=offline conflict REYLO_OFFLINE cargo build -q -p demo-reylo --features live
REYLO_REQUIRE_LIVE=1 REYLO_OFFLINE=false SQLX_OFFLINE=true DATABASE_URL="$server/rust_demo" REYLO_ANALYSIS_KEY=offline demo_fresh false
# Reylo's own variable decides over sqlx's: with it off, the empty database answers, and refuses.
if REYLO_OFFLINE=false SQLX_OFFLINE=true DATABASE_URL="$server/rust_demo_empty" REYLO_ANALYSIS_KEY=offline cargo build -q -p demo-reylo --features live 2> "${RUNNER_TEMP:-/tmp}/empty.log"; then
  echo "REYLO_OFFLINE=false built from the cache, where the database must answer" >&2
  exit 1
fi
grep -q 'does not exist (42P01)' "${RUNNER_TEMP:-/tmp}/empty.log" || { cat "${RUNNER_TEMP:-/tmp}/empty.log"; exit 1; }
# Its refusals are cached too, newer than the analyses, which an offline build still reads.
REYLO_OFFLINE=1 DATABASE_URL="$server/rust_demo_empty" REYLO_ANALYSIS_KEY=offline demo_fresh false
# Its types are its own manifest's, chrono's, where another crate in the build turns on jiff too, and an
# edit to that manifest or its workspace's expands the macros again.
demo_beside_jiff() {
  DATABASE_URL="$server/rust_demo" cargo build -q -p demo-reylo --features live,reylo/jiff --message-format=json |
    jq -es --argjson fresh "$1" '[.[] | select(.reason == "compiler-artifact" and .target.name == "demo-reylo") | .fresh] == [$fresh]'
}
demo_beside_jiff false
demo_beside_jiff true
for manifest in rust/demo-reylo/Cargo.toml Cargo.toml; do
  touch "$manifest"
  demo_beside_jiff false
done
echo '::endgroup::'
echo '::group::demo-docs, the docs site'"'"'s snippets'
DATABASE_URL="$server/rust_docs" MIGRATE_URL="$server/rust_docs_migrate" cargo run -q -p demo-docs --features live
echo '::endgroup::'
echo '::group::demo-mysql, on MySQL'
DATABASE_URL="$mysql/rust_demo" cargo run -q -p demo-mysql --features live
SQLX_OFFLINE=1 DATABASE_URL="$server/rust_demo_empty" cargo build -q -p demo-mysql --features live
echo '::endgroup::'
echo '::group::demo-jiff, dates and times as jiff'"'"'s types on Postgres and MySQL'
DATABASE_URL="$server/rust_jiff" cargo run -q -p demo-jiff --features live --bin demo-jiff
# The cached analysis still gives jiff's types where another dependency enables chrono.
env -u DATABASE_URL REYLO_OFFLINE=1 cargo build -q -p demo-jiff --features live,reylo/chrono --bin demo-jiff
DATABASE_URL="$mysql/rust_jiff" cargo run -q -p demo-jiff --features live-mysql --bin demo-jiff-mysql
# The project file picks among the date libraries that are on, and an edit to it expands the macros again.
jiff_picks=$(mktemp -d)
jiff_picked() {
  REYLO_CONFIG="$jiff_picks/.reylo.yaml" DATABASE_URL="$server/rust_jiff" cargo build -q -p demo-jiff --features live,reylo/chrono --bin demo-jiff "$@"
}
printf 'rust:\n  codecs:\n    dates: jiff\n' > "$jiff_picks/.reylo.yaml"
jiff_picked
jiff_picked --message-format=json | jq -es '[.[] | select(.reason == "compiler-artifact" and .target.name == "demo-jiff") | .fresh] == [true]'
printf 'rust:\n  codecs:\n    dates: chrono\n' > "$jiff_picks/.reylo.yaml"
if jiff_picked 2> "$jiff_picks/error"; then
  echo 'an edit to rust.codecs left the macros on jiff' >&2
  exit 1
fi
grep -q 'DateTime<Utc>' "$jiff_picks/error" || { cat "$jiff_picks/error"; exit 1; }
rm -rf "$jiff_picks"
echo '::endgroup::'
echo '::group::demo-tokio-postgres, on Postgres'
psql "$pg" -q -c 'drop database if exists rust_tokio' -c 'drop role if exists demo_app' -c 'create database rust_tokio'
psql "$server/rust_tokio" -v ON_ERROR_STOP=1 -q -f rust/demo-tokio-postgres/schema.sql
DATABASE_URL="$server/rust_tokio" cargo run -q -p demo-tokio-postgres --features live
# With sqlx on too, whose queries the crate has beside these.
DATABASE_URL="$server/rust_tokio" cargo run -q -p demo-tokio-postgres --features live,both
echo '::endgroup::'
echo '::group::the driver each kind of crate runs on'
DATABASE_URL="$server/rust_tokio" "$(dirname "$0")/rust-drivers-check.sh"
echo '::endgroup::'
if [ -n "${SQLSERVER_CONTAINER:-}" ]; then
  echo '::group::demo-tiberius, on SQL Server'
  sqlserver=${REYLO_TEST_SQLSERVER:?REYLO_TEST_SQLSERVER names the SQL Server server}
  sqlcmd() {
    docker exec -i -e SQLCMDPASSWORD="$(sed -E 's#^[a-z]+://[^:]+:([^@]+)@.*#\1#' <<<"$sqlserver")" "$SQLSERVER_CONTAINER" /opt/mssql-tools18/bin/sqlcmd -C -S localhost -U sa -b -I -f 65001 "$@"
  }
  sqlcmd -Q 'drop database if exists rust_tiberius; create database rust_tiberius'
  sqlcmd -d rust_tiberius < rust/demo-tiberius/schema.sql > /dev/null
  DATABASE_URL="${sqlserver/\/master/\/rust_tiberius}" cargo run -q -p demo-tiberius --features live
  echo '::endgroup::'
else
  echo 'demo-tiberius was not run: SQLSERVER_CONTAINER names no SQL Server container'
fi
if [ -n "${CLICKHOUSE_CONTAINER:-}" ]; then
  echo '::group::demo-clickhouse, on ClickHouse'
  clickhouse=${REYLO_TEST_CLICKHOUSE:?REYLO_TEST_CLICKHOUSE names the ClickHouse server}
  login=${clickhouse#http://}
  login=${login%@*}
  client() { docker exec -i -e CLICKHOUSE_PASSWORD="${login#*:}" "$CLICKHOUSE_CONTAINER" clickhouse-client --user "${login%%:*}" --multiquery "$@"; }
  client <<<'drop database if exists rust_clickhouse; create database rust_clickhouse'
  client -d rust_clickhouse < rust/demo-clickhouse/schema.sql
  DATABASE_URL="clickhouse+$clickhouse/rust_clickhouse" cargo run -q -p demo-clickhouse --features live
  echo '::endgroup::'
else
  echo 'demo-clickhouse was not run: CLICKHOUSE_CONTAINER names no ClickHouse container'
fi
echo '::group::demo-sqlite, on SQLite'
DATABASE_URL=sqlite:demo.db cargo run -q -p demo-sqlite --features live --bin demo-sqlite
# Two databases in one crate: a folder's own .reylo.yaml names the one its statements are typed from.
DATABASE_URL=sqlite:demo.db cargo run -q -p demo-sqlite --features live-folders --bin demo-sqlite-folders
REYLO_OFFLINE=true DATABASE_URL="$server/rust_demo_empty" cargo build -q -p demo-sqlite --features live
bash rust/demo-sqlite/refresh.sh
echo '::endgroup::'
echo '::group::demo-codegen, reylo generate and reylo-build'
(cd rust/demo-codegen && DATABASE_URL="$server/rust_demo" ../../target/debug/reylo generate:rust-sqlx src/queries --out src/queries.rs)
(
  cd rust/demo-codegen
  export REYLO_OFFLINE=1 DATABASE_URL="$server/rust_demo_empty"
  ../../target/debug/reylo generate:rust-sqlx src/queries --out src/queries.rs
  # Even a valid URL cannot fill in a missing entry. Start with a project with no cache.
  fresh=$(mktemp -d)
  trap 'rm -rf "$fresh"' EXIT
  cp src/queries/get_user.sql "$fresh/"
  if DATABASE_URL="$server/rust_demo" ../../target/debug/reylo generate:rust-sqlx "$fresh/get_user.sql" --out "$fresh/report.rs" 2> "$fresh/missing.log"; then
    echo 'offline codegen analyzed an uncached statement' >&2
    exit 1
  fi
  grep -q 'get_user.sql: Offline (REYLO_OFFLINE in the environment)' "$fresh/missing.log" || { cat "$fresh/missing.log"; exit 1; }
  # Resolution itself would execute this command; a connection failure would be too late.
  printf '%s\n' 'direct_url: "$(exit 1)"' > "$fresh/.reylo.yaml"
  generate=(../../target/debug/reylo generate:rust-sqlx "$fresh/get_user.sql" --out "$fresh/report.rs")
  conflict REYLO_OFFLINE "${generate[@]}"
  REYLO_REQUIRE_LIVE=1 "${generate[@]}" --url "$server/rust_demo"
  REYLO_REQUIRE_LIVE=1 REYLO_ANALYSIS_URL="$server/rust_demo" "${generate[@]}"
  ../../target/debug/reylo generate:rust-sqlx "$fresh/get_user.sql" --out "$fresh/report.rs"
)
DATABASE_URL="$server/rust_demo" cargo run -q -p demo-codegen --features live
# Cargo stores each watched variable's value. A change to the URL alone must leave the
# build script fresh, but a dry run's opaque key must make it run again.
codegen_fresh() {
  cargo build -q -p demo-codegen --features live --message-format=json |
    jq -es --argjson fresh "$1" '[.[] | select(.reason == "compiler-artifact" and .target.name == "demo-codegen") | .fresh] == [$fresh]'
}
DATABASE_URL="$server/rust_demo?application_name=other" codegen_fresh true
# Codegen reads dependency features from both manifests, not just the build script's features.
for manifest in rust/demo-codegen/Cargo.toml Cargo.toml; do
  touch "$manifest"
  DATABASE_URL="$server/rust_demo" codegen_fresh false
done
REYLO_REQUIRE_LIVE=1 DATABASE_URL="$server/rust_demo" codegen_fresh false
DATABASE_URL="$server/rust_demo" codegen_fresh false
SQLX_OFFLINE=true DATABASE_URL="$server/rust_demo_empty" codegen_fresh false
SQLX_OFFLINE=true DATABASE_URL="$server/rust_demo_empty" conflict SQLX_OFFLINE cargo build -q -p demo-codegen --features live
SQLX_OFFLINE=true REYLO_OFFLINE=1 DATABASE_URL="$server/rust_demo_empty" codegen_fresh false
SQLX_OFFLINE=true REYLO_OFFLINE=false DATABASE_URL="$server/rust_demo" codegen_fresh false
REYLO_REQUIRE_LIVE=1 SQLX_OFFLINE=true REYLO_OFFLINE=false DATABASE_URL="$server/rust_demo" codegen_fresh false
DATABASE_URL="$server/rust_demo" codegen_fresh false
REYLO_ANALYSIS_KEY=shadow DATABASE_URL="$server/rust_demo" codegen_fresh false
query=rust/demo-codegen/src/queries/get_user.sql
cp "$query" "${RUNNER_TEMP:-/tmp}/get_user.sql"
# A checkout that ends its lines in CRLF, as git does on Windows, compiles the same modules.
sed 's/$/\r/' "${RUNNER_TEMP:-/tmp}/get_user.sql" > "$query"
DATABASE_URL="$server/rust_demo" cargo build -q -p demo-codegen --features live
# An edited query fails to compile until its module is written again.
cp "${RUNNER_TEMP:-/tmp}/get_user.sql" "$query"
echo '-- edited' >> "$query"
if DATABASE_URL="$server/rust_demo" cargo build -q -p demo-codegen --features live 2> "${RUNNER_TEMP:-/tmp}/stale.log"; then
  echo '::error::demo-codegen compiled with a query edited after its module was written'
  exit 1
fi
grep -q 'get_user.sql changed after its module was written' "${RUNNER_TEMP:-/tmp}/stale.log" || { cat "${RUNNER_TEMP:-/tmp}/stale.log"; exit 1; }
mv "${RUNNER_TEMP:-/tmp}/get_user.sql" "$query"
echo '::endgroup::'

echo '::group::examples/rust, the project the docs point to'
# On the workspace's own versions, since the example commits no lockfile.
psql "$pg" -v ON_ERROR_STOP=1 -q -c 'drop database if exists rust_example' -c 'create database rust_example'
psql "$server/rust_example" -v ON_ERROR_STOP=1 -q -f examples/rust/setup.sql
cp Cargo.lock examples/rust/Cargo.lock
for run in run test; do DATABASE_URL="$server/rust_example" cargo "$run" -q --manifest-path examples/rust/Cargo.toml; done
echo '::endgroup::'

echo '::group::a refused statement fails the build where it is written'
# The macro's error names the line and column inside the string, since rustc underlines the whole string.
queries=rust/demo-reylo/src/queries.rs
cp "$queries" "${RUNNER_TEMP:-/tmp}/queries.rs"
lines=$(wc -l < "$queries")
printf '\n#[reylo::sql("\n    select id,\n        nme from users\n")]\npub mod misspelt {}\n' >> "$queries"
# A misspelt reflect names what the database said, and one in a form it does not take keeps its enum,
# so that the enum's uses fail with nothing of their own.
printf '\n#[reylo::reflect("posts.stauts")]\npub enum Misspelt {}\n\n#[reylo::reflect(column = "posts.status")]\npub enum OldForm {}\n\n#[allow(dead_code)]\nfn uses(_: OldForm) {}\n' >> "$queries"
refused=0
DATABASE_URL="$server/rust_demo" cargo build -q -p demo-reylo --features live 2> "${RUNNER_TEMP:-/tmp}/refused.log" || refused=$?
mv "${RUNNER_TEMP:-/tmp}/queries.rs" "$queries"
cat "${RUNNER_TEMP:-/tmp}/refused.log"
[ "$refused" -ne 0 ] || { echo '::error::demo-reylo compiled with a misspelt column'; exit 1; }
grep -q "column \"nme\" does not exist (42703)" "${RUNNER_TEMP:-/tmp}/refused.log" || { echo "::error::the error is not the database's own"; exit 1; }
grep -q "at $queries:$((lines + 4)):9\$" "${RUNNER_TEMP:-/tmp}/refused.log" || { echo "::error::the error does not name $queries:$((lines + 4)):9"; exit 1; }
grep -q 'as a column: column "stauts" does not exist' "${RUNNER_TEMP:-/tmp}/refused.log" || { echo "::error::a misspelt reflect does not say what the database said"; exit 1; }
if grep -q 'cannot find type `OldForm`' "${RUNNER_TEMP:-/tmp}/refused.log"; then
  echo '::error::a reflect in a form it does not take left its enum out'
  exit 1
fi
# A build script's statement fails with Cargo's own error at its file, line and column, not a panic.
report=rust/demo-codegen/src/reports/post_counts.sql
cp "$report" "${RUNNER_TEMP:-/tmp}/post_counts.sql"
sed 's/max(u\.joined)/max(u.joind)/' "${RUNNER_TEMP:-/tmp}/post_counts.sql" > "$report"
refused=0
DATABASE_URL="$server/rust_demo" cargo build -q -p demo-codegen --features live 2> "${RUNNER_TEMP:-/tmp}/build-script.log" || refused=$?
mv "${RUNNER_TEMP:-/tmp}/post_counts.sql" "$report"
cat "${RUNNER_TEMP:-/tmp}/build-script.log"
[ "$refused" -ne 0 ] || { echo '::error::demo-codegen built with a misspelt column in its build script'"'"'s query'; exit 1; }
grep -q '^error: demo-codegen@0.0.0: src/reports/post_counts.sql:1:42: column u.joind does not exist (42703)$' "${RUNNER_TEMP:-/tmp}/build-script.log" || { echo '::error::the build script'"'"'s error is not a Cargo error at post_counts.sql:1:42'; exit 1; }
if grep -q 'panicked' "${RUNNER_TEMP:-/tmp}/build-script.log"; then
  echo '::error::the build script panicked'
  exit 1
fi
echo '::endgroup::'

echo '::group::a filter its database refuses, and each other wrong one, fails the build where it is written'
filter_errors() { DATABASE_URL="$2" node .github/scripts/rust-filter-errors.ts "$1"; }
filter_errors demo-reylo "$server/rust_demo"
filter_errors demo-tokio-postgres "$server/rust_tokio"
filter_errors demo-mysql "$mysql/rust_demo"
filter_errors demo-sqlite sqlite:demo.db
if [ -n "${SQLSERVER_CONTAINER:-}" ]; then filter_errors demo-tiberius "${sqlserver/\/master/\/rust_tiberius}"; fi
if [ -n "${CLICKHOUSE_CONTAINER:-}" ]; then filter_errors demo-clickhouse "clickhouse+$clickhouse/rust_clickhouse"; fi
echo '::endgroup::'

echo '::group::inline SQL and argument errors point at the literal and the expression'
cp "$queries" "${RUNNER_TEMP:-/tmp}/queries.rs"
cat >> "$queries" <<'EOF'
fn inline_errors(id: i64) {
    let _ = reylo::query!("select nme from users");
    let _ = reylo::query!("select name from users where id = $1", id + 1);
    let _ = reylo::query!("select name from users where id = :id", id = id + 2);
    let _ = reylo::query!("select name from users where id = :id", id);
    let _ = reylo::query!("select name from users where id = $1 or id = :other", 1, other = 2);
    let _ = reylo::query!("select name from users where id = $1 or id = $3", 1, 2, 3);
    let _ = reylo::query!("select name from users where id = $1 or id = $2", 1, other = 2);
    let _ = reylo::query!("update extras set addrs = :addrs where id = 1");
    let _ = reylo::query!("select r.id from :ids::rows(id int) as r");
    let _ = reylo::query!("select name from users where id = :user.id");
}
#[reylo::sql("select name from users where id = :user.id")]
mod dotted {}
EOF
refused=0
report=${RUNNER_TEMP:-/tmp}/inline.jsonl
DATABASE_URL="$server/rust_demo" cargo check -q -p demo-reylo --features live --message-format=json > "$report" || refused=$?
mv "${RUNNER_TEMP:-/tmp}/queries.rs" "$queries"
[ "$refused" -ne 0 ] || { echo '::error::demo-reylo compiled with invalid inline queries'; exit 1; }
jq -r 'select(.reason == "compiler-message") | .message.rendered' "$report"
jq -es '
  [.[] | select(.reason == "compiler-message") | .message | select(.level == "error")] as $errors |
  any($errors[]; .message | contains("Named and positional parameters cannot be mixed")) and
  any($errors[]; .message | contains("could not determine data type of parameter $2")) and
  any($errors[]; .message | contains("use `#[reylo::sql]` for the structured parameter `ids`")) and
  any($errors[]; .message | contains("The parameter :addrs is a row value of public.mailing_address[], which Postgres reads by position") and contains("from :input::row(addrs public.mailing_address[]) as input")) and
  any($errors[]; .message | contains("use a simple placeholder such as `:id` and pass `id = user.id`")) and
  any($errors[]; .message | contains("use a simple placeholder such as `:id` and set `id: user.id` in `Query`")) and
  ([$errors[] | select(.code.code == "E0308" or (.message | contains("column \"nme\" does not exist (42703)") or contains("omit the argument") or contains("without a name"))) |
    .spans[] | select(.is_primary) | .text[] | .text[.highlight_start - 1:.highlight_end - 1]] |
   sort == ["\"select nme from users\"", "id", "id + 1", "id + 2", "other = 2"])
' "$report"
# An unresolved local can stop rustc before it checks any argument's type.
cp "$queries" "${RUNNER_TEMP:-/tmp}/queries.rs"
printf '\nfn missing() { let _ = reylo::query!("select name from users where id = :missing_id"); }\n' >> "$queries"
refused=0
DATABASE_URL="$server/rust_demo" cargo check -q -p demo-reylo --features live 2> "${RUNNER_TEMP:-/tmp}/missing.log" || refused=$?
mv "${RUNNER_TEMP:-/tmp}/queries.rs" "$queries"
cat "${RUNNER_TEMP:-/tmp}/missing.log"
[ "$refused" -ne 0 ] && grep -q 'cannot find value `missing_id`' "${RUNNER_TEMP:-/tmp}/missing.log" || exit 1
echo '::endgroup::'

echo '::group::a cast into an enum that cannot hold the value fails to compile'
# A list of three values into one of two, and a Postgres enum type into a list: each a type error,
# which cargo check and the editor see, not one that waits for the code to be generated.
cp "$queries" "${RUNNER_TEMP:-/tmp}/queries.rs"
printf '\n#[allow(dead_code)]\nfn narrower(state: set_task_state::State) -> planned_states::State {\n    reylo::Enum::cast(state)\n}\n\n#[allow(dead_code)]\nfn into_a_list(mood: users_by_mood::Mood) -> planned_states::Mood {\n    reylo::Enum::cast(mood)\n}\n' >> "$queries"
refused=0
DATABASE_URL="$server/rust_demo" cargo check -q -p demo-reylo --features live 2> "${RUNNER_TEMP:-/tmp}/casts.log" || refused=$?
mv "${RUNNER_TEMP:-/tmp}/queries.rs" "$queries"
cat "${RUNNER_TEMP:-/tmp}/casts.log"
[ "$refused" -ne 0 ] || { echo '::error::demo-reylo compiled with a cast into an enum that cannot hold the value'; exit 1; }
grep -q 'planned_states::State` has no variant for one of the values of the enum cast into it' "${RUNNER_TEMP:-/tmp}/casts.log" || { echo '::error::a cast of a list into an enum lacking one of its values does not say so'; exit 1; }
grep -qE 'error\[E0271\]: type mismatch resolving `<[^`]*Mood as [^`]*Enum>::Id == [^`]*EnumId<' "${RUNNER_TEMP:-/tmp}/casts.log" || { echo '::error::a cast of a Postgres enum type into a list does not fail on the type'; exit 1; }
echo '::endgroup::'

echo '::group::a parameter the crate declares in a type its kind does not take fails to compile'
# A field declared as a type that doesn't convert into the parameter's own: a cidr or an integer as
# text, an integer as a wider one, an array as one value, a vector as a double precision[], an integer[] or a halfvec, and a
# halfvec as a real[] or a vector. Each a type error naming the parameter, with pgvector's own sqlx
# support on, so that each type would otherwise bind. Each is checked alone, for its own error.
refuses() {
  local name=$1 query=$2 field=$3 expected=$4 refused=0
  cp "$queries" "${RUNNER_TEMP:-/tmp}/queries.rs"
  printf '\n#[reylo::sql("%s")]\npub mod %s {\n    pub struct Params {\n        pub %s,\n    }\n}\n' "$query" "$name" "$field" >> "$queries"
  DATABASE_URL="$server/rust_demo" cargo check -q -p demo-reylo --features live 2> "${RUNNER_TEMP:-/tmp}/$name.log" || refused=$?
  mv "${RUNNER_TEMP:-/tmp}/queries.rs" "$queries"
  cat "${RUNNER_TEMP:-/tmp}/$name.log"
  [ "$refused" -ne 0 ] || { echo "::error::demo-reylo compiled with $name"; exit 1; }
  grep -qE "$expected" "${RUNNER_TEMP:-/tmp}/$name.log" || { echo "::error::$name failed to compile for another reason"; exit 1; }
}
refuses cidr_as_text 'select :net::cidr::text as shown' 'net: String' 'the parameter `net` is cidr, and takes a `Clone` type that converts into `ipnetwork::IpNetwork`, not `(std::string::)?String`'
refuses int_as_text 'select :n::int4 + 1 as next' 'n: String' 'the parameter `n` is int4, and takes a `Clone` type that converts into `i32`, not `(std::string::)?String`'
refuses int_as_wider 'select :n::int4 + 1 as next' 'n: i64' 'the parameter `n` is int4, and takes a `Clone` type that converts into `i32`, not `i64`'
refuses array_as_scalar 'select id from users where id = any(:ids::int[])' 'ids: i32' 'the parameter `ids` is an array, and takes a `Vec`, not `i32`'
refuses vector_as_doubles 'update items set embedding = :near where id = 1' 'near: Vec<f64>' 'the parameter `near` is [a-z_."]*vector, and takes a `pgvector::Vector`, a `Vec<f32>` or its text, not `(std::vec::)?Vec<f64>`'
refuses vector_as_integers 'update items set embedding = :near where id = 1' 'near: Vec<i32>' 'the parameter `near` is [a-z_."]*vector, and takes .*, not `(std::vec::)?Vec<i32>`'
refuses vector_as_halfvec 'update items set embedding = :near where id = 1' 'near: pgvector::HalfVector' 'the parameter `near` is [a-z_."]*vector, and takes .*, not `(pgvector::)?HalfVector`'
refuses halfvec_as_values 'update halves set half = :near where id = 1' 'near: Vec<f32>' 'the parameter `near` is [a-z_."]*halfvec, and takes a `pgvector::HalfVector` or its text, not `(std::vec::)?Vec<f32>`'
refuses halfvec_as_vector 'update halves set half = :near where id = 1' 'near: pgvector::Vector' 'the parameter `near` is [a-z_."]*halfvec, and takes .*, not `(pgvector::)?Vector`'
# Text takes a Reylo enum as its label, and refuses anything else with the parameter's own message.
refuses number_as_text 'select id from users where name = :name' 'name: i32' 'the parameter `name` is text, and takes a `Clone` type that converts into `String`, or a Reylo enum, not `i32`'
refuses rows_as_scalar 'insert into users :users::rows(id int4 not null, name text not null)' 'users: crate::queries::CustomUserRow' 'the parameter `users` is a list of rows, and takes a `Vec` of values serde writes, not `((crate::)?queries::)?CustomUserRow`'
# Postgres multirange columns/parameters are refused at compile time because sqlx rejects pg_type.typtype = 'm'.
cp "$queries" "${RUNNER_TEMP:-/tmp}/queries.rs"
printf '\n#[reylo::sql("select \x27{}\x27::int4multirange as r")]\npub mod pg_multirange_col {}\n' >> "$queries"
refused=0
DATABASE_URL="$server/rust_demo" cargo check -q -p demo-reylo --features live 2> "${RUNNER_TEMP:-/tmp}/pg_mr.log" || refused=$?
mv "${RUNNER_TEMP:-/tmp}/queries.rs" "$queries"
cat "${RUNNER_TEMP:-/tmp}/pg_mr.log"
[ "$refused" -ne 0 ] || { echo '::error::demo-reylo compiled with direct int4multirange column'; exit 1; }
grep -q "pg_type.typtype = 'm'" "${RUNNER_TEMP:-/tmp}/pg_mr.log" || { echo '::error::pg_multirange_col failed for another reason'; exit 1; }
echo '::endgroup::'

echo '::group::a field of the crate'"'"'s own row in a type its column does not convert into fails to compile'
# A partial row whose field takes a column that may be null without an Option, and a whole row of
# the crate's own whose field is narrower than its column: each a type error naming the column.
row_refuses() {
  local name=$1 package=$2 url=$3 source=$4 expected=$5 refused=0
  cp "$source" "${RUNNER_TEMP:-/tmp}/queries.rs"
  cat >> "$source"
  DATABASE_URL="$url" cargo check -q -p "$package" --features live 2> "${RUNNER_TEMP:-/tmp}/$name.log" || refused=$?
  mv "${RUNNER_TEMP:-/tmp}/queries.rs" "$source"
  cat "${RUNNER_TEMP:-/tmp}/$name.log"
  [ "$refused" -ne 0 ] || { echo "::error::$package compiled with $name"; exit 1; }
  grep -qE "$expected" "${RUNNER_TEMP:-/tmp}/$name.log" || { echo "::error::$name failed to compile for another reason"; exit 1; }
}
row_refuses nullable_into_plain demo-reylo "$server/rust_demo" "$queries" 'the column `nickname` may be null, and reads as `Option<String>`, which doesn'"'"'t convert into `(std::string::)?String`' <<'EOF'
#[reylo::sql("select id, nickname from users where id = :id::int")]
pub mod plain_nickname {
    pub struct Row {
        pub nickname: String,
    }
}
EOF
row_refuses whole_row_narrower demo-reylo "$server/rust_demo" "$queries" 'the column `id` reads as `i32`, which doesn'"'"'t convert into `i16`' <<'EOF'
#[allow(dead_code)]
pub struct NarrowUser {
    pub id: i16,
    pub name: String,
}

#[reylo::sql("select id, name from users where id = :id::int")]
pub mod narrow_user {
    pub use super::NarrowUser as Row;
}
EOF
# A column of bytes or text is read into a Uuid and into nothing else it doesn't convert into: a type
# with a fallible conversion, as an i32 from a BIGINT, fails to compile, not to run.
mysql_main=rust/demo-mysql/src/main.rs
row_refuses bytes_into_text demo-mysql "$mysql/rust_demo" "$mysql_main" 'the column `id` reads as `Vec<u8>`, which doesn'"'"'t convert into `(std::string::)?String`' <<'EOF'
#[reylo::sql("select id from sessions")]
mod session_text {
    pub struct Row { pub id: String }
}
EOF
row_refuses integer_into_narrower demo-mysql "$mysql/rust_demo" "$mysql_main" 'the column `id` reads as `u64`, which doesn'"'"'t convert into `i32`' <<'EOF'
#[reylo::sql("select id from users")]
mod user_ids {
    pub struct Row { pub id: i32 }
}
EOF
# A shape's braces must not keep rustc from substituting the field's type.
row_refuses json_into_plain demo-sqlite sqlite:demo.db rust/demo-sqlite/src/main.rs 'the column `profile` is json \{ id: INTEGER \}, which doesn'"'"'t convert into `(std::string::)?String`' <<'EOF'
#[reylo::sql("select json_object('id', id) as profile from users")]
mod plain_profile {
    pub struct Row { pub profile: String }
}
EOF
echo '::endgroup::'
