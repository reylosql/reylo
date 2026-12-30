#!/usr/bin/env bash
# Generates Go code for each dialect's statements in ../internal/gen/testdata, on a database made
# from its schema, and runs the checks on the drivers people use. A dialect whose URL is unset
# (REYLO_TEST_PG, REYLO_TEST_MYSQL, REYLO_TEST_SQLSERVER) is skipped, and so is a check of it;
# REYLO_GO_E2E_ALL=1 refuses a skip, as CI runs it. SQLite always runs.
set -euo pipefail
cd "$(dirname "$0")"
if [ "${REYLO_GO_E2E_ALL:-}" = 1 ]; then
  for v in REYLO_TEST_PG REYLO_TEST_MYSQL REYLO_TEST_SQLSERVER; do
    [ -n "${!v:-}" ] || { echo "run.sh: $v is unset" >&2; exit 1; }
  done
fi
# The checkout's own engine, as the loader's tests run it, where one is built and none is named.
if [ -z "${REYLO_ENGINE_PATH:-}" ] && [ -x ../../target/release/reylo ]; then export REYLO_ENGINE_PATH="$PWD/../../target/release/reylo"; fi
rm -rf alone sqlitecodecs pgdb pgcodecs pgexact pgplain gisdb giscodecs mysqldb mysqlcodecs mysqlplain sqlitedb mssqldb mssqlcodecs mssqlplain
(cd .. && go build -o e2e/.bin/reylo ./cmd/reylo)
go run ./setup > setup.env
set -a; . ./setup.env; set +a
if [ "${REYLO_GO_E2E_ALL:-}" = 1 ] && [ -z "${PG_GIS_URL:-}" ]; then echo "run.sh: the Postgres server has no PostGIS" >&2; exit 1; fi
gen() { # gen <generator> <dir> <testdata dialect> <url>
  rm -rf "$2" && mkdir -p "$2"
  for f in ../internal/gen/testdata/"$3"/*.sql; do [ "$(basename "$f")" = schema.sql ] || cp "$f" "$2/"; done
  .bin/reylo generate "$1" "./$2" --url "$4"
}
coded() { # coded <generator> <dir> <testdata dialect> <url> [<file>]: the invoice, order, customer and place statements and codes_after.sql, with the Go types codecs.yaml names, or another file
  rm -rf "$2" && mkdir -p "$2"
  cp $(ls ../internal/gen/testdata/"$3"/*.sql | grep -E 'invoice|order|customer|place|codes_after') "$2/"
  cp ../internal/gen/testdata/"$3"/"${5:-codecs.yaml}" "$2/.reylo.yaml"
  .bin/reylo generate "$1" "./$2" --url "$4"
}
alone() { # alone <generator> <testdata dialect> <url>: each statement in a package of its own, which must build with no other's help
  for f in ../internal/gen/testdata/"$2"/*.sql; do
    n="$(basename "$f" .sql)"
    [ "$n" = schema ] || { mkdir -p "alone/$2/$n" && cp "$f" "alone/$2/$n/"; }
  done
  .bin/reylo generate "$1" "./alone/$2/..." --url "$3"
}
alone go-sql sqlite "$SQLITE_URL"
if [ -n "${PG_URL:-}" ]; then alone go-pgx postgres "$PG_URL"; fi
if [ -n "${PG_GIS_URL:-}" ]; then alone go-pgx postgis "$PG_GIS_URL"; fi
if [ -n "${MYSQL_URL:-}" ]; then alone go-sql mysql "$MYSQL_URL"; fi
if [ -n "${SQLSERVER_URL:-}" ]; then alone go-sql sqlserver "$SQLSERVER_URL"; fi
gen go-sql sqlitedb sqlite "$SQLITE_URL"
coded go-sql sqlitecodecs sqlite "$SQLITE_URL"
skip=()
if [ -n "${PG_URL:-}" ]; then gen go-pgx pgdb postgres "$PG_URL"; coded go-pgx pgcodecs postgres "$PG_URL"; coded go-pgx pgexact postgres "$PG_URL" exact.yaml; coded go-pgx pgplain postgres "$PG_URL" plain.yaml; else skip+=(./pgcheck); fi
if [ -n "${PG_GIS_URL:-}" ]; then gen go-pgx gisdb postgis "$PG_GIS_URL"; coded go-pgx giscodecs postgis "$PG_GIS_URL"; else skip+=(./gischeck); fi
if [ -n "${MYSQL_URL:-}" ]; then gen go-sql mysqldb mysql "$MYSQL_URL"; coded go-sql mysqlcodecs mysql "$MYSQL_URL"; coded go-sql mysqlplain mysql "$MYSQL_URL" plain.yaml; else skip+=(./mysqlcheck); fi
if [ -n "${SQLSERVER_URL:-}" ]; then gen go-sql mssqldb sqlserver "$SQLSERVER_URL"; coded go-sql mssqlcodecs sqlserver "$SQLSERVER_URL"; coded go-sql mssqlplain sqlserver "$SQLSERVER_URL" plain.yaml; else skip+=(./mssqlcheck); fi
packages=(./sqlitedb ./sqlitecodecs ./moderncsql ./mattnsql ./ncrucessql)
for d in pgdb pgcodecs pgexact pgplain gisdb giscodecs mysqldb mysqlcodecs mysqlplain mssqldb mssqlcodecs mssqlplain; do [ -d "$d" ] && packages+=("./$d"); done
for p in ./pgcheck ./gischeck ./mysqlcheck ./mssqlcheck; do
  [ -d "$p" ] || continue
  [[ " ${skip[*]:-} " == *" $p "* ]] && echo "run.sh: skipped $p, its URL is unset" || packages+=("$p")
done
go vet ./alone/... "${packages[@]}"
go test -count=1 "${packages[@]}"
if [ -d pgdb ]; then
  # The oldest pgx ../README.md names, and the newest pgvector-go that takes it.
  cp go.mod oldest.mod && cp go.sum oldest.sum
  go get -modfile=oldest.mod github.com/jackc/pgx/v5@v5.7.0 github.com/pgvector/pgvector-go@v0.2.3
  go test -modfile=oldest.mod -count=1 ./pgcheck
fi
