#!/usr/bin/env bash
# The driver `reylo::query!`, `#[reylo::sql]` and `reylo::migrate!()` run on, in a crate for each way to depend on
# one, all of a single workspace: Cargo builds one `reylo` for them, with both of Postgres's drivers on, so each
# crate's own manifest says which is its. A query's `.run()` takes its own driver's connection alone, so a crate
# that compiles got the right one.
#   DATABASE_URL=<a throwaway Postgres> .github/scripts/rust-drivers-check.sh
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
work="${CARGO_TARGET_DIR:-$root/target}/rust-drivers"
rm -rf "$work" && mkdir -p "$work"
cp "$root/Cargo.lock" "$work/Cargo.lock"
cp "$root/rust-toolchain.toml" "$work/" 2>/dev/null || true

reylo="path = \"$root/rust/reylo\""
members=()
# crate <name> <its dependencies and features> <src/lib.rs>
crate() {
  members+=("\"$1\"")
  mkdir -p "$work/$1/src" "$work/$1/reylo/migrations"
  printf '[package]\nname = "%s"\nversion = "0.0.0"\nedition = "2021"\n\n%s\n' "$1" "$2" > "$work/$1/Cargo.toml"
  printf '%s\n' "$3" > "$work/$1/src/lib.rs"
}
on_sqlx='pub async fn run(db: &sqlx::PgPool) -> Result<(), Box<dyn std::error::Error>> {
    let _: i32 = reylo::query!("select 1 as n").run(db).await?.n;
    let _: i32 = module::Query.run(db).await?.n;
    reylo::migrate!().run(db).await?;
    Ok(())
}
#[reylo::sql("select 1 as n")]
pub mod module {}'
on_tokio="$(sed 's/db: &sqlx::PgPool/db: \&mut tokio_postgres::Client/; s/run(db).await?.n/run(\&*db).await?.n/' <<<"$on_sqlx")"
sqlx='sqlx = { version = "0.9", default-features = false, features = ["postgres", "runtime-tokio"] }'
tokio='tokio-postgres = "0.7"'

crate sqlx-by-default "[dependencies]
reylo = { $reylo }
$sqlx" "$on_sqlx"

# The sqlx `reylo` itself has.
crate sqlx-of-reylos-own "[dependencies]
reylo = { $reylo }" "${on_sqlx//sqlx::PgPool/reylo::sqlx::PgPool}"

crate sqlx-by-name "[dependencies]
reylo = { $reylo, default-features = false, features = [\"sqlx_0_9\", \"postgres\", \"macros\", \"migrate\"] }
$sqlx" "$on_sqlx"

crate tokio-alone "[dependencies]
reylo = { $reylo, default-features = false, features = [\"tokio_postgres_0_7\", \"macros\", \"migrate\"] }
$tokio" "$on_tokio"

# `cargo add reylo --features tokio_postgres_0_7`, which leaves the default features on, sqlx's among them.
crate tokio-beside-the-defaults "[dependencies]
reylo = { $reylo, features = [\"tokio_postgres_0_7\"] }
$tokio" "$on_tokio"

crate tokio-through-a-pool "[dependencies]
reylo = { $reylo, features = [\"tokio_postgres_0_7\"] }
deadpool-postgres = \"0.14\"" "${on_tokio//tokio_postgres::Client/deadpool_postgres::tokio_postgres::Client}"

crate tokio-from-the-workspace "[dependencies]
reylo = { workspace = true, features = [\"tokio_postgres_0_7\"] }
$tokio" "$on_tokio"

crate tokio-by-a-default-feature "[features]
default = [\"db\"]
db = [\"reylo/tokio_postgres_0_7\"]

[dependencies]
reylo = { $reylo, default-features = false, features = [\"postgres\", \"macros\", \"migrate\"] }
$tokio" "$on_tokio"

# As a crate that also builds for wasm takes what only its server needs.
crate tokio-on-some-targets "[target.'cfg(not(target_arch = \"wasm32\"))'.dependencies]
reylo = { $reylo, features = [\"tokio_postgres_0_7\"] }
$tokio" "$on_tokio"

# A library with the name of a build script's crate.
crate build-script-tools "[dependencies]
reylo = { $reylo, features = [\"tokio_postgres_0_7\"] }
$tokio" "$on_tokio"

# The code runs on sqlx, whatever its tests do.
crate tokio-in-the-tests "[dependencies]
reylo = { $reylo }
$sqlx

[dev-dependencies]
reylo = { $reylo, features = [\"tokio_postgres_0_7\"] }
$tokio" "$on_sqlx"

crate sqlx-in-the-tests "[dependencies]
reylo = { $reylo, features = [\"tokio_postgres_0_7\"] }
$tokio

[dev-dependencies]
$sqlx" "$on_tokio"

# A build script and a test in files of any name, each on its own dependencies.
crate elsewhere "[dependencies]
reylo = { $reylo }

[build-dependencies]
reylo = { $reylo, default-features = false, features = [\"tokio_postgres_0_7\", \"macros\", \"migrate\"] }
$tokio

[dev-dependencies]
reylo = { $reylo, features = [\"tokio_postgres_0_7\"] }
$tokio

[[test]]
name = \"checks\"
path = \"checks/all.rs\"" "${on_sqlx//sqlx::PgPool/reylo::sqlx::PgPool}"
sed -i.bak 's|^edition = .*|&\nbuild = "build/main.rs"|' "$work/elsewhere/Cargo.toml"
mkdir -p "$work/elsewhere/build" "$work/elsewhere/checks"
printf '%s\nfn main() {}\n' "$on_tokio" > "$work/elsewhere/build/main.rs"
echo "$on_tokio" > "$work/elsewhere/checks/all.rs"

# An enum of the crate's own, where the build script's `reylo` has the other driver.
crate tokio-with-an-enum "[dependencies]
reylo = { $reylo, default-features = false, features = [\"tokio_postgres_0_7\", \"macros\", \"migrate\"] }
$tokio

[build-dependencies]
reylo = { $reylo }" "$on_tokio
#[reylo::reflect(\"driver_mood\")]
pub enum Mood {}"
echo 'fn main() {}' > "$work/tokio-with-an-enum/build.rs"

# In the directory of a workspace it is no member of, as a vendored crate is, and takes its dependencies from, as one
# of a workspace whose other members weren't copied does.
vendor="$(mktemp -d)" # Out of this checkout, which Cargo would take for its workspace.
trap 'rm -rf "$vendor"' EXIT
crate a-package-of-another-workspace "[dependencies]
store = { path = \"$vendor/store\" }" 'pub use store::run;'
mkdir -p "$vendor/store/src" "$vendor/store/reylo/migrations"
printf '[workspace]\nmembers = ["not-copied"]\n\n[workspace.dependencies]\nreylo = { %s, features = ["tokio_postgres_0_7"] }\n%s\n' "$reylo" "$tokio" > "$vendor/Cargo.toml"
printf '[package]\nname = "store"\nversion = "0.0.0"\nedition = "2021"\n\n[dependencies]\nreylo.workspace = true\ntokio-postgres.workspace = true\n' > "$vendor/store/Cargo.toml"
echo "$on_tokio" > "$vendor/store/src/lib.rs"

# Each driver by its name; `reylo::migrate!()` stays on sqlx.
crate both-by-name "[dependencies]
reylo = { $reylo, features = [\"tokio_postgres_0_7\"] }
$sqlx
$tokio" 'pub async fn run(db: &sqlx::PgPool, client: &mut tokio_postgres::Client) -> Result<(), Box<dyn std::error::Error>> {
    let _: i32 = reylo::sqlx::query!("select 1 as n").run(db).await?.n;
    let _: i32 = on_sqlx::Query.run(db).await?.n;
    let _: i32 = reylo::tokio_postgres::query!("select 1 as n").run(&*client).await?.n;
    let _: i32 = on_tokio::Query.run(&*client).await?.n;
    reylo::migrate!().run(db).await?;
    reylo::tokio_postgres::migrate!().run(client).await?;
    Ok(())
}
#[reylo::sqlx::sql("select 1 as n")]
pub mod on_sqlx {}
#[reylo::tokio_postgres::sql("select 1 as n")]
pub mod on_tokio {}'

# SQL Server's migrations alone, since this script has no server to type its queries on.
tiberius='tiberius = { version = "0.13", default-features = false, features = ["tds73"] }
tokio = { version = "1", features = ["net"] }
tokio-util = { version = "0.7", features = ["compat"] }'
on_tiberius='pub async fn run(client: &mut tiberius::Client<tokio_util::compat::Compat<tokio::net::TcpStream>>) -> Result<(), Box<dyn std::error::Error>> {
    reylo::migrate!().run(client).await?;
    Ok(())
}'
crate tiberius-migrations "[dependencies]
reylo = { $reylo, default-features = false, features = [\"tiberius_0_13\", \"migrate\"] }
$tiberius" "$on_tiberius"

# workspace <members>
workspace() {
  printf '[workspace]\nmembers = [%s]\nresolver = "2"\n\n[workspace.dependencies]\nreylo = { %s, default-features = false, features = ["postgres", "macros", "migrate"] }\n' "$1" "$reylo" > "$work/Cargo.toml"
}
compiles() { IFS=,; workspace "${members[*]}"; unset IFS; }
compiles
cd "$work"
psql "$DATABASE_URL" -qc "drop type if exists driver_mood" -c "create type driver_mood as enum ('ok', 'sad')"
trap 'rm -rf "$vendor"; psql "$DATABASE_URL" -qc "drop type if exists driver_mood"' EXIT
cargo check --quiet --workspace --all-targets
# Alone, one that leaves the default features on has both in its build as well, and one that doesn't has its own.
for alone in tokio-beside-the-defaults tokio-on-some-targets tokio-alone sqlx-of-reylos-own; do cargo check --quiet -p "$alone"; done

# refused <name> <dependencies and features> <src/lib.rs> <what the error says>
refused() {
  local said
  crate "$1" "$2" "$3"; compiles
  # Alone, and beside crates on every other driver.
  for build in "-p $1 --all-features" --workspace; do
    if said="$(cargo check --quiet $build 2>&1)"; then echo "$1 compiled, and should be refused: $4" >&2; exit 1; fi
    grep -qF "$4" <<<"$said" || { echo "$1 is refused for something else than: $4" >&2; echo "$said" >&2; exit 1; }
  done
  unset 'members[-1]'; compiles
}
which="this crate's Cargo.toml doesn't say whether this query runs on sqlx or tokio-postgres: name the one it does"
refused both-unnamed "[dependencies]
reylo = { $reylo, features = [\"tokio_postgres_0_7\"] }
$sqlx
$tokio" "$on_sqlx" "$which"
refused both-by-a-feature "[features]
fast = [\"reylo/tokio_postgres_0_7\"]

[dependencies]
reylo = { $reylo }
$sqlx" "$on_sqlx" "$which"
refused sqlx-given-to-tokio "[dependencies]
reylo = { $reylo, features = [\"tokio_postgres_0_7\"] }" "${on_sqlx//sqlx::PgPool/reylo::sqlx::PgPool}" 'to run the query on sqlx, name it: `reylo::sqlx::query!`'
refused migrations-unnamed "[dependencies]
reylo = { $reylo, default-features = false, features = [\"tokio_postgres_0_7\", \"tiberius_0_13\", \"migrate\"] }
$tiberius" "$on_tiberius" 'name the one its migrations run on'

# A migration moves to the crate's new driver with its manifest, and the code on the old one stops compiling.
only='pub async fn run(db: &reylo::sqlx::PgPool) -> Result<(), Box<dyn std::error::Error>> { reylo::migrate!().run(db).await?; Ok(()) }'
crate moved "[dependencies]
reylo = { $reylo }" "$only"; compiles
cargo check --quiet --workspace
sed -i.bak 's/^reylo = { /&features = ["tokio_postgres_0_7"], /' moved/Cargo.toml
if said="$(cargo check --quiet --workspace 2>&1)"; then echo "moved compiled on the driver it left" >&2; exit 1; fi
grep -q 'mismatched types' <<<"$said" || { echo "$said" >&2; exit 1; }
echo "each crate runs on the driver it depends on"
