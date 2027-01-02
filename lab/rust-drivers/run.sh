#!/usr/bin/env bash
# Everything this directory measures, against a throwaway Postgres 18 that PGURL names as its superuser
# (`postgres://postgres@127.0.0.1:<port>/postgres`): it drops and makes the database and role of its
# own. `./run.sh reads` and `./run.sh builds` run one half.
set -euo pipefail
cd "$(dirname "$0")"
psql=${PSQL:-psql}
server=${PGURL%/*}
"$psql" "$PGURL" -v ON_ERROR_STOP=1 -q -c 'drop database if exists rust_drivers' -c 'drop role if exists bench_app' -c 'create database rust_drivers'
"$psql" "$server/rust_drivers" -v ON_ERROR_STOP=1 -q -f schema.sql
export DATABASE_URL="$server/rust_drivers" BENCH_DB=rust_drivers BENCH_PORT="${server##*:}"

if [ "${1:-reads}" = reads ]; then
  cargo build -q --release --features on_sqlx --bin on_sqlx
  cp target/release/on_sqlx target/bench_sqlx
  cargo build -q --release --features on_tokio --bin on_tokio
  printf 'driver\tread\tdelay\tmedian ms\t10%%\t90%%\truns\n'
  target/bench_sqlx
  target/release/on_tokio
fi

if [ "${1:-builds}" = builds ]; then
  # What the queries' own analysis costs is the same on each driver, so it is read from the cache.
  for driver in ${DRIVERS:-on_sqlx on_tokio both}; do
    cargo build -q -p app --features "$driver"
    target/debug/app
  done
  export REYLO_OFFLINE=1
  export RUSTC_WRAPPER=
  now() { date +%s.%N; }
  since() { awk -v a="$1" -v b="$(now)" 'BEGIN { printf "%.2f", b - a }'; }
  median() { sort -n | awk '{a[NR]=$1} END {print a[int((NR+1)/2)]}'; }
  printf 'driver\tbuild\tseconds, median\truns\n'
  for driver in ${DRIVERS:-on_sqlx on_tokio both}; do
    clean=() edits=() checks=()
    export CARGO_TARGET_DIR="$PWD/target/app-$driver"
    for _ in 1 2 3; do
      rm -rf "$CARGO_TARGET_DIR"
      t=$(now); cargo build -q -p app --features "$driver"; clean+=("$(since $t)")
    done
    cargo check -q -p app --features "$driver"
    for i in $(seq 1 9); do
      sed -i "s/edit [0-9]*/edit $i/" app/src/main.rs
      t=$(now); cargo check -q -p app --features "$driver"; checks+=("$(since $t)")
      t=$(now); cargo build -q -p app --features "$driver"; edits+=("$(since $t)")
    done
    printf '%s\tclean\t%s\t3\n' "$driver" "$(printf '%s\n' "${clean[@]}" | median)"
    printf '%s\tcargo check after an edit\t%s\t9\n' "$driver" "$(printf '%s\n' "${checks[@]}" | median)"
    printf '%s\tcargo build after an edit\t%s\t9\n' "$driver" "$(printf '%s\n' "${edits[@]}" | median)"
    printf '%s\tcrates built\t%s\t1\n' "$driver" "$(cargo tree -p app --features "$driver" --edges normal,build --prefix none | sort -u | wc -l)"
    printf '%s\tbytes the macros expand to\t%s\t1\n' "$driver" "$(RUSTC_BOOTSTRAP=1 cargo rustc -q -p app --features "$driver" --profile check -- -Zunpretty=expanded 2>/dev/null | wc -c)"
    unset CARGO_TARGET_DIR
  done
  sed -i "s/edit [0-9]*/edit 0/" app/src/main.rs
fi
