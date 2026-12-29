#!/usr/bin/env bash
# Writes both packages' queries and runs their tests: `run.sh` on a throwaway Postgres, BLOG_URL, whose
# database is dropped and made again. `run.sh --check` compares what is committed without writing it.
set -euo pipefail
cd "$(dirname "$0")"
reylo="${REYLO_ENGINE_PATH:-reylo}" blood="${BLOOD:-blood}"
server="${BLOG_SERVER:-postgres://postgres@127.0.0.1:57310}"
export BLOG_URL="$server/reylo_blood_blog"
psql -q "$server/postgres" -c "drop database if exists reylo_blood_blog" -c "create database reylo_blood_blog"
psql -q -v ON_ERROR_STOP=1 "$BLOG_URL" -f blog/schema.sql
shop="$(mktemp -d)/shop.db"
python3 -c 'import sqlite3, sys; sqlite3.connect(sys.argv[1]).executescript(open("shop/schema.sql").read())' "$shop"
"$reylo" generate:blood blog/queries --out blog/queries.blood --url "$BLOG_URL" "$@"
"$reylo" generate:blood shop/queries --out shop/queries.blood --url "sqlite:$shop" "$@"
for package in blog shop; do
    (cd "$package" && "$blood" pkg lock && "$blood" check && "$blood" test)
done
