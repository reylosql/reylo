#!/usr/bin/env bash
# Writes the packages' queries and runs their tests: `run.sh` on a throwaway Postgres with pgvector,
# BLOG_SERVER, whose databases for them are dropped and made again. `run.sh --check` compares what is committed, each
# package's lock included, without writing it.
set -euo pipefail
cd "$(dirname "$0")"
reylo="${REYLO_ENGINE_PATH:-reylo}" blood="${BLOOD:-blood}"
server="${BLOG_SERVER:-postgres://postgres@127.0.0.1:25432}"
# No zone but the values' own reaches one: the process has a zone the server's sessions don't.
export TZ=Asia/Kolkata

# generate <package> <url> [--check]: its queries in one module, and each in a module of its own too,
# which compiles only with every helper that query calls.
generate() {
    local package="$1" url="$2" query name
    "$reylo" generate:blood "$package/queries" --out "$package/queries.blood" --url "$url" "${@:3}"
    rm -f "$package"/alone_*.blood
    for query in "$package"/queries/*.sql; do
        name="alone_$(basename "$query" .sql)"
        "$reylo" generate:blood "$query" --out "$package/$name.blood" --url "$url" > /dev/null
    done
}

for package in blog codecs names; do
    url="$server/reylo_blood_$package"
    psql -q "$server/postgres" -c "drop database if exists reylo_blood_$package" -c "create database reylo_blood_$package"
    psql -q -v ON_ERROR_STOP=1 "$url" -f "$package/schema.sql"
    export "$(tr '[:lower:]' '[:upper:]' <<<"$package")_URL=$url"
    generate "$package" "$url" "$@"
done
shop="$(mktemp -d)/shop.db"
python3 -c 'import sqlite3, sys; sqlite3.connect(sys.argv[1]).executescript(open("shop/schema.sql").read())' "$shop"
generate shop "sqlite:$shop" "$@"

# lock [--check]: the package's lock, written anew, which --check holds to the one committed.
lock() {
    local before
    before="$(cat package.lock)"
    "$blood" pkg lock || return 1
    if [ "${1:-}" = --check ] && [ "$before" != "$(cat package.lock)" ]; then echo "package.lock is out of date: run blood pkg lock" && return 1; fi
}

# The packages side by side, each one's output kept whole.
logs="$(mktemp -d)" failed=0
for package in blog codecs names shop; do
    (cd "$package" && lock "$@" && "$blood" check && "$blood" test) > "$logs/$package" 2>&1 &
    echo $! > "$logs/$package.pid"
done
for package in blog codecs names shop; do
    wait "$(cat "$logs/$package.pid")" || failed=1
    echo "== $package" && cat "$logs/$package"
done
exit $failed
