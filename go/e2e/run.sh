#!/usr/bin/env bash
# Generates Go code for each dialect's statements in ../internal/gen/testdata, on a database made
# from its schema, and runs the checks on the drivers people use. A dialect whose URL is unset
# (REYLO_TEST_PG, REYLO_TEST_MYSQL, REYLO_TEST_SQLSERVER, REYLO_TEST_CLICKHOUSE) is skipped, and so is a check of it;
# ClickHouse's native protocol is reached at REYLO_TEST_CLICKHOUSE_NATIVE, its host and port.
# REYLO_GO_E2E_ALL=1 refuses a skip, as CI runs it. SQLite always runs. The matrix (matrix/) runs every
# type of a dialect in every place a value can be, MySQL's on REYLO_TEST_MYSQL_9 where that is set, since
# an older server has no VECTOR.
set -euo pipefail
cd "$(dirname "$0")"
if [ "${REYLO_GO_E2E_ALL:-}" = 1 ]; then
  for v in REYLO_TEST_PG REYLO_TEST_MYSQL REYLO_TEST_MYSQL_9 REYLO_TEST_SQLSERVER REYLO_TEST_CLICKHOUSE REYLO_TEST_CLICKHOUSE_NATIVE; do
    [ -n "${!v:-}" ] || { echo "run.sh: $v is unset" >&2; exit 1; }
  done
fi
# The checkout's own engine, as the loader's tests run it, where one is built and none is named.
if [ -z "${REYLO_ENGINE_PATH:-}" ] && [ -x ../../target/release/reylo ]; then export REYLO_ENGINE_PATH="$PWD/../../target/release/reylo"; fi
rm -rf alone matrixdb sqlitecodecs pgdb pgcodecs pgexact gisdb mysqldb mysqlcodecs sqlitedb mssqldb mssqlcodecs clickhousedb clickhousecodecs pagesdb
(cd .. && go build -o e2e/.bin/reylo ./cmd/reylo)
go run ./setup > setup.env
set -a; . ./setup.env; set +a
if [ "${REYLO_GO_E2E_ALL:-}" = 1 ] && [ -z "${PG_GIS_URL:-}" ]; then echo "run.sh: the Postgres server has no PostGIS" >&2; exit 1; fi
gen() { # gen <generator> <dir> <testdata dialect> <url> [<project file>]
  rm -rf "$2" && mkdir -p "$2"
  for f in ../internal/gen/testdata/"$3"/*.sql; do [ "$(basename "$f")" = schema.sql ] || cp "$f" "$2/"; done
  [ -z "${5:-}" ] || cp ../internal/gen/testdata/"$3"/"$5" "$2/.reylo.yaml"
  .bin/reylo generate "$1" "./$2" --url "$4"
}
coded() { # coded <generator> <dir> <testdata dialect> <url> [<file>]: gen, with the Go types codecs.yaml names, or another file
  gen "$1" "$2" "$3" "$4" "${5:-codecs.yaml}"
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
if [ -n "${CLICKHOUSE_URL:-}" ]; then alone go-clickhouse clickhouse "$CLICKHOUSE_URL"; fi
gen go-sql sqlitedb sqlite "$SQLITE_URL"
coded go-sql sqlitecodecs sqlite "$SQLITE_URL"
skip=()
if [ -n "${PG_URL:-}" ]; then gen go-pgx pgdb postgres "$PG_URL"; coded go-pgx pgcodecs postgres "$PG_URL"; coded go-pgx pgexact postgres "$PG_URL" exact.yaml; else skip+=(./pgcheck); fi
if [ -n "${PG_GIS_URL:-}" ]; then gen go-pgx gisdb postgis "$PG_GIS_URL"; else skip+=(./gischeck); fi
if [ -n "${MYSQL_URL:-}" ]; then gen go-sql mysqldb mysql "$MYSQL_URL"; coded go-sql mysqlcodecs mysql "$MYSQL_URL"; else skip+=(./mysqlcheck); fi
if [ -n "${SQLSERVER_URL:-}" ]; then gen go-sql mssqldb sqlserver "$SQLSERVER_URL"; coded go-sql mssqlcodecs sqlserver "$SQLSERVER_URL"; else skip+=(./mssqlcheck ./pagescheck); fi
if [ -n "${SQLSERVER_URL:-}" ]; then # a package on a database in each of SQL Server's code pages of two bytes
  for page in shiftjis gbk euckr big5; do
    url="SQLSERVER_$(tr a-z A-Z <<< "$page")_URL"
    mkdir -p "pagesdb/$page" && cp pagescheck/*.sql "pagesdb/$page/"
    .bin/reylo generate go-sql "./pagesdb/$page" --url "${!url}"
  done
fi
if [ -n "${CLICKHOUSE_URL:-}" ]; then gen go-clickhouse clickhousedb clickhouse "$CLICKHOUSE_URL"; coded go-clickhouse clickhousecodecs clickhouse "$CLICKHOUSE_URL"; else skip+=(./clickhousecheck); fi
packages=(./sqlitedb ./sqlitecodecs ./moderncsql ./mattnsql ./ncrucessql)
for d in pgdb pgcodecs pgexact gisdb mysqldb mysqlcodecs mssqldb mssqlcodecs clickhousedb clickhousecodecs; do [ -d "$d" ] && packages+=("./$d"); done
for p in ./pgcheck ./gischeck ./mysqlcheck ./mssqlcheck ./pagescheck ./clickhousecheck; do
  [ -d "$p" ] || continue
  [[ " ${skip[*]:-} " == *" $p "* ]] && echo "run.sh: skipped $p, its URL is unset" || packages+=("$p")
done
writers=()
matrix() { # matrix <dialect> <url> <check>...: the matrix's code, beside the others'
  go run ./matrix/write "$1" "$2" & writers+=($!)
  shift 2 && packages+=("$@")
}
go build -o /dev/null ./matrix/write
matrix sqlite "" ./matrix/modernc ./matrix/mattn ./matrix/ncruces
if [ -n "${PG_GIS_URL:-}" ]; then matrix postgres "$REYLO_TEST_PG" ./matrix/postgres; fi
if [ -n "${MYSQL_URL:-}" ]; then matrix mysql "${REYLO_TEST_MYSQL_9:-$REYLO_TEST_MYSQL}" ./matrix/mysql; fi
if [ -n "${SQLSERVER_URL:-}" ]; then matrix sqlserver "$REYLO_TEST_SQLSERVER" ./matrix/sqlserver; fi
if [ -n "${CLICKHOUSE_URL:-}" ]; then matrix clickhouse "$REYLO_TEST_CLICKHOUSE" ./matrix/clickhouse; fi
for w in "${writers[@]}"; do wait "$w"; done
go vet ./alone/... "${packages[@]}"
go test -count=1 "${packages[@]}"
if [ -d pgdb ]; then go test -race -count=1 -run TestConcurrent ./pgcheck; fi
# The oldest of each driver ../README.md names, and the newest pgvector-go that takes that pgx.
cp go.mod oldest.mod && cp go.sum oldest.sum
go get -modfile=oldest.mod github.com/jackc/pgx/v5@v5.7.0 github.com/pgvector/pgvector-go@v0.2.3 \
  github.com/go-sql-driver/mysql@v1.9.0 github.com/microsoft/go-mssqldb@v1.7.2 modernc.org/sqlite@v1.38.0 \
  github.com/ClickHouse/clickhouse-go/v2@v2.52.0
older=()
for p in "${packages[@]}"; do
  # Those of the two SQLite drivers that take minutes to compile are left out.
  case $p in ./pgcheck | ./mysqlcheck | ./mssqlcheck | ./pagescheck | ./clickhousecheck | ./moderncsql | ./matrix/*) [[ $p == */mattn || $p == */ncruces ]] || older+=("$p") ;; esac
done
REYLO_GO_OLDEST=1 go test -modfile=oldest.mod -count=1 "${older[@]}"
