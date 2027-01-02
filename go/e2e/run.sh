#!/usr/bin/env bash
# Generates Go code for each dialect's statements in ../internal/gen/testdata, on a database made
# from its schema, and runs the checks on the drivers people use. A dialect whose URL is unset
# (REYLO_TEST_PG, REYLO_TEST_MYSQL, REYLO_TEST_SQLSERVER, REYLO_TEST_CLICKHOUSE) is skipped, and so is a check of it;
# ClickHouse's native protocol is reached at REYLO_TEST_CLICKHOUSE_NATIVE, its host and port.
# REYLO_GO_E2E_ALL=1 refuses a skip, as CI runs it. SQLite always runs. The matrix (matrix/) runs every
# type of a dialect in every place a value can be, MySQL's on REYLO_TEST_MYSQL_9 where that is set, since
# an older server has no VECTOR.
#
# run.sh [<part>...]: all of it, or those parts alone, which CI runs side by side: samples, every statement of testdata,
# and the matrix of postgres, of clickhouse, or of the others, MySQL, SQLite and SQL Server.
set -euo pipefail
cd "$(dirname "$0")"
parts="${*:-samples postgres clickhouse others}"
for p in $parts; do case $p in samples | postgres | clickhouse | others) ;; *) echo "run.sh: $p is no part: samples, postgres, clickhouse or others" >&2; exit 2 ;; esac; done
part() { [[ " $parts " == *" $1 "* ]]; }
if [ "${REYLO_GO_E2E_ALL:-}" = 1 ]; then
  for v in REYLO_TEST_PG REYLO_TEST_MYSQL REYLO_TEST_MYSQL_9 REYLO_TEST_SQLSERVER REYLO_TEST_CLICKHOUSE REYLO_TEST_CLICKHOUSE_NATIVE; do
    [ -n "${!v:-}" ] || { echo "run.sh: $v is unset" >&2; exit 1; }
  done
fi
# The checkout's own engine, as the loader's tests run it, where one is built and none is named.
if [ -z "${REYLO_ENGINE_PATH:-}" ] && [ -x ../../target/release/reylo ]; then export REYLO_ENGINE_PATH="$PWD/../../target/release/reylo"; fi
rm -rf reylo alone matrixdb sqlitecodecs pgdb pgcodecs pgexact pgplain gisdb giscodecs mysqldb mysqlcodecs mysqlplain sqlitedb mssqldb mssqlcodecs mssqlplain clickhousedb clickhousecodecs clickhouseplain pagesdb
(cd .. && go build -o e2e/.bin/reylo ./cmd/reylo)
go run ./setup > setup.env
set -a; . ./setup.env; set +a
if [ "${REYLO_GO_E2E_ALL:-}" = 1 ] && [ -z "${PG_GIS_URL:-}" ]; then echo "run.sh: the Postgres server has no PostGIS" >&2; exit 1; fi
gen() { # gen <dir> <testdata dialect> <url> [<project file>]
  rm -rf "$1" && mkdir -p "$1"
  for f in ../internal/gen/testdata/"$2"/*.sql; do [ "$(basename "$f")" = schema.sql ] || cp "$f" "$1/"; done
  [ -z "${4:-}" ] || cp ../internal/gen/testdata/"$2"/"$4" "$1/.reylo.yaml"
  .bin/reylo generate:go "./$1" --url "$3"
}
coded() { # coded <dir> <testdata dialect> <url> [<file>]: gen, with the Go types codecs.yaml names, or another file
  gen "$1" "$2" "$3" "${4:-codecs.yaml}"
}
alone() { # alone <testdata dialect> <url>: each statement in a package of its own, which must build with no other's help
  for f in ../internal/gen/testdata/"$1"/*.sql; do
    n="$(basename "$f" .sql)"
    [ "$n" = schema ] || { mkdir -p "alone/$1/$n" && cp "$f" "alone/$1/$n/"; }
  done
  .bin/reylo generate:go "./alone/$1/..." --url "$2"
}
packages=() built=()
if part samples; then
built=(./alone/...)
alone sqlite "$SQLITE_URL"
if [ -n "${PG_URL:-}" ]; then alone postgres "$PG_URL"; fi
if [ -n "${PG_GIS_URL:-}" ]; then alone postgis "$PG_GIS_URL"; fi
if [ -n "${MYSQL_URL:-}" ]; then alone mysql "$MYSQL_URL"; fi
if [ -n "${SQLSERVER_URL:-}" ]; then alone sqlserver "$SQLSERVER_URL"; fi
if [ -n "${CLICKHOUSE_URL:-}" ]; then alone clickhouse "$CLICKHOUSE_URL"; fi
gen sqlitedb sqlite "$SQLITE_URL"
coded sqlitecodecs sqlite "$SQLITE_URL"
skip=()
if [ -n "${PG_URL:-}" ]; then gen pgdb postgres "$PG_URL"; coded pgcodecs postgres "$PG_URL"; coded pgexact postgres "$PG_URL" exact.yaml; coded pgplain postgres "$PG_URL" plain.yaml; else skip+=(./pgcheck); fi
if [ -n "${PG_GIS_URL:-}" ]; then gen gisdb postgis "$PG_GIS_URL"; coded giscodecs postgis "$PG_GIS_URL"; else skip+=(./gischeck); fi
if [ -n "${MYSQL_URL:-}" ]; then gen mysqldb mysql "$MYSQL_URL"; coded mysqlcodecs mysql "$MYSQL_URL"; coded mysqlplain mysql "$MYSQL_URL" plain.yaml; else skip+=(./mysqlcheck); fi
if [ -n "${SQLSERVER_URL:-}" ]; then gen mssqldb sqlserver "$SQLSERVER_URL"; coded mssqlcodecs sqlserver "$SQLSERVER_URL"; coded mssqlplain sqlserver "$SQLSERVER_URL" plain.yaml; else skip+=(./mssqlcheck ./pagescheck); fi
if [ -n "${SQLSERVER_URL:-}" ]; then # a package on a database in each of SQL Server's code pages of two bytes
  for page in shiftjis gbk euckr big5; do
    url="SQLSERVER_$(tr a-z A-Z <<< "$page")_URL"
    mkdir -p "pagesdb/$page" && cp pagescheck/*.sql "pagesdb/$page/"
    .bin/reylo generate:go "./pagesdb/$page" --url "${!url}"
  done
fi
if [ -n "${CLICKHOUSE_URL:-}" ]; then gen clickhousedb clickhouse "$CLICKHOUSE_URL"; coded clickhousecodecs clickhouse "$CLICKHOUSE_URL"; coded clickhouseplain clickhouse "$CLICKHOUSE_URL" plain.yaml; else skip+=(./clickhousecheck); fi
packages=(./commandcheck ./sqlitedb ./sqlitecodecs ./moderncsql ./mattnsql ./ncrucessql)
for d in pgdb pgcodecs pgexact pgplain gisdb giscodecs mysqldb mysqlcodecs mysqlplain mssqldb mssqlcodecs mssqlplain clickhousedb clickhousecodecs clickhouseplain; do [ -d "$d" ] && packages+=("./$d"); done
for p in ./pgcheck ./gischeck ./mysqlcheck ./mssqlcheck ./pagescheck ./clickhousecheck; do
  [ -d "$p" ] || continue
  [[ " ${skip[*]:-} " == *" $p "* ]] && echo "run.sh: skipped $p, its URL is unset" || packages+=("$p")
done
fi
writers=()
matrix() { # matrix <dialect> <url> <check>...: the matrix's code, beside the others'
  go run ./matrix/write "$1" "$2" & writers+=($!)
  shift 2 && packages+=("$@")
}
go build -o /dev/null ./matrix/write
if part others; then matrix sqlite "" ./matrix/modernc ./matrix/mattn ./matrix/ncruces; fi
if part postgres && [ -n "${PG_GIS_URL:-}" ]; then matrix postgres "$REYLO_TEST_PG" ./matrix/postgres; fi
if part others && [ -n "${MYSQL_URL:-}" ]; then matrix mysql "${REYLO_TEST_MYSQL_9:-$REYLO_TEST_MYSQL}" ./matrix/mysql; fi
if part others && [ -n "${SQLSERVER_URL:-}" ]; then matrix sqlserver "$REYLO_TEST_SQLSERVER" ./matrix/sqlserver; fi
if part clickhouse && [ -n "${CLICKHOUSE_URL:-}" ]; then matrix clickhouse "$REYLO_TEST_CLICKHOUSE" ./matrix/clickhouse; fi
for w in ${writers[@]+"${writers[@]}"}; do wait "$w"; done
if [ ${#packages[@]} = 0 ]; then echo "run.sh: skipped $parts, its URL is unset"; exit 0; fi
go vet ${built[@]+"${built[@]}"} "${packages[@]}"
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
