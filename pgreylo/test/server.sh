#!/bin/sh
# The extension against one server version, in a throwaway cluster: the regression suite, a session
# whose memory is capped, and the parity check where REYLO_ENGINE_PATH names a `reylo` binary.
#
#   pgreylo/test/server.sh <pg_config> [port]
#
# `make install` comes first. Postgres refuses to run as root, so run this as another user.
set -eu
PG_CONFIG=$1
PORT=${2:-54399}
HERE=$(cd "$(dirname "$0")/.." && pwd)
BIN=$("$PG_CONFIG" --bindir)
WORK=$(mktemp -d "${TMPDIR:-/tmp}/pgreylo.XXXXXX")
trap '"$BIN/pg_ctl" -D "$WORK/data" -m immediate stop >/dev/null 2>&1 || true; rm -rf "$WORK"' EXIT
start() { "$BIN/pg_ctl" -D "$WORK/data" -o "-p $PORT -c listen_addresses=127.0.0.1 -c unix_socket_directories=$WORK" -l "$WORK/log" -w start >/dev/null; }
sql() { "$BIN/psql" -h 127.0.0.1 -p "$PORT" -U postgres -X -q -At "$@"; }

"$BIN/initdb" -D "$WORK/data" -U postgres -A trust --no-sync >/dev/null
start
make -s -C "$HERE" PG_CONFIG="$PG_CONFIG" installcheck \
  REGRESS_OPTS="--inputdir=test --outputdir=$WORK --host=127.0.0.1 --port=$PORT --user=postgres" || { cat "$WORK/regression.diffs"; exit 1; }

if [ -n "${REYLO_ENGINE_PATH:-}" ]; then
  sql -c 'CREATE DATABASE parity'
  for setup in "$HERE"/parity/statements/*/setup.sql; do sql -d parity -v ON_ERROR_STOP=1 -f "$setup" >/dev/null; done
  sql -d parity -c 'CREATE EXTENSION reylo'
  # As a role that owns nothing, as a client connects. pg_read_all_data reaches every schema, so
  # test/sql/privileges.sql holds the extension's own grant to a role granted nothing.
  sql -d parity -c 'CREATE ROLE pgreylo_reader LOGIN' -c 'GRANT pg_read_all_data TO pgreylo_reader'
  DATABASE_URL="postgres://pgreylo_reader@127.0.0.1:$PORT/parity" node "$HERE/parity/parity.ts"
fi

# The engine's process ending, of an abort, a kill or a refused allocation, ends only its statement: where
# Rust in the backend would abort the backend and restart the server. And what the session may hold
# is its own again after it. Only Linux holds a process to a limit on its data.
if [ "$(uname)" = Linux ]; then
  sql -c 'CREATE EXTENSION IF NOT EXISTS reylo'
  analyze() { echo "SELECT reylo.analyze('select 1 where ' || (SELECT string_agg('1 = ' || i, ' or ') FROM generate_series(1, $1) i)) ->> 'cardinality'"; }
  # An engine ended mid-analysis by signal $1 ends its statement with the error $2 names.
  ended() {
    PGAPPNAME=pgreylo_ended sql -c '\set VERBOSITY verbose' -c "$(analyze 20000)" > "$WORK/ended" 2>&1 &
    job=$!
    engine=
    for _ in $(seq 200); do
      backend=$(sql -c "SELECT pid FROM pg_stat_activity WHERE application_name = 'pgreylo_ended' AND state = 'active'")
      [ -z "$backend" ] || engine=$(grep -l "^PPid:[[:space:]]*$backend\$" /proc/[0-9]*/status 2>/dev/null | head -n 1 | cut -d/ -f3)
      [ -z "$engine" ] || break
      sleep 0.05
    done
    [ -n "$engine" ] || { echo "no engine process to end"; exit 1; }
    kill "-$1" "$engine"
    wait "$job" || true
    grep -q "$2" "$WORK/ended" || { cat "$WORK/ended"; exit 1; }
  }
  ended ABRT 'XX000: reylo: the analysis engine was ended by signal 6'
  echo "an engine that aborts ends its statement alone"
  # As the kernel ends the largest process when memory runs out.
  ended KILL '53200: out of memory'
  echo "an engine the kernel kills is out of memory, and ends its statement alone"

  "$BIN/pg_ctl" -D "$WORK/data" -w stop >/dev/null
  (ulimit -S -d 150000 && start)
  answer=$(sql -c '\set VERBOSITY sqlstate' -c "$(analyze 3000)" -c "$(analyze 60000)" -c "$(analyze 3000)" 2>&1 | tr '\n' ' ')
  [ "$answer" = "at_most_one ERROR:  53200 at_most_one " ] || { echo "a capped session answered: $answer" | cut -c1-600; tail -n 20 "$WORK/log"; exit 1; }
  # Memory runs out at a different place in each: every one is refused, and no backend dies of it.
  for n in $(seq 4000 2500 60000); do sql -c "$(analyze "$n")" >/dev/null 2>&1 || true; done
  if grep 'terminated by signal' "$WORK/log"; then exit 1; fi
  echo "a capped session's refused allocation is an error, and the session goes on"
fi
