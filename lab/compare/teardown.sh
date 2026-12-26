#!/usr/bin/env bash
# Stops the servers setup.sh started, and none that it was given.
set -uo pipefail
cd "$(dirname "$0")"
[ -n "${COMPARE_PG_SERVER:-}" ] || ../../oracle/cluster.sh stop "${COMPARE_PG_PORT:-57700}"
if [ -z "${COMPARE_MYSQL_SERVER:-}" ]; then
  D="/tmp/reylo-compare-mysql-${COMPARE_MYSQL_PORT:-57701}"
  "${MYSQL_BIN:-/opt/homebrew/opt/mysql@8.4/bin}/mysqladmin" -uroot -S "$D/sock" shutdown && rm -rf "$D"
fi
