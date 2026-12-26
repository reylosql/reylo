#!/usr/bin/env bash
# Starts a throwaway Postgres 18 and MySQL 8.4 and loads the schema into each, and into a SQLite file. COMPARE_PG_SERVER and COMPARE_MYSQL_SERVER name servers already running, and then neither is started.
set -euo pipefail
cd "$(dirname "$0")"
mkdir -p .out
if [ -z "${COMPARE_PG_SERVER:-}" ]; then
  COMPARE_PG_SERVER=$(LANG=en_US.UTF-8 ../../oracle/cluster.sh start "${PG18_BIN:-/opt/homebrew/opt/postgresql@18/bin}" "${COMPARE_PG_PORT:-57700}")
fi
if [ -z "${COMPARE_MYSQL_SERVER:-}" ]; then
  MYSQL_BIN="${MYSQL_BIN:-/opt/homebrew/opt/mysql@8.4/bin}"
  MY_PORT="${COMPARE_MYSQL_PORT:-57701}"
  D="/tmp/reylo-compare-mysql-$MY_PORT"
  if ! "$MYSQL_BIN/mysqladmin" -uroot -S "$D/sock" ping >/dev/null 2>&1; then
    rm -rf "$D" && mkdir -p "$D"
    "$MYSQL_BIN/mysqld" --no-defaults --initialize-insecure --datadir="$D/data" --user="$USER"
    "$MYSQL_BIN/mysqld" --no-defaults --daemonize --datadir="$D/data" --socket="$D/sock" --port="$MY_PORT" --bind-address=127.0.0.1 --mysqlx=OFF --pid-file="$D/pid" --log-error="$D/err.log" --user="$USER"
  fi
  COMPARE_MYSQL_SERVER="mysql://root@127.0.0.1:$MY_PORT"
fi
env -u NODE_COMPAT node load.ts "$COMPARE_PG_SERVER" "$COMPARE_MYSQL_SERVER"
