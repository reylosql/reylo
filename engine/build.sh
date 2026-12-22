#!/usr/bin/env bash
# Prepares the engine's sources for cargo, and builds the WebAssembly engine the docs site's
# playground runs. The engine users install is the native `reylo` binary (`cargo build --release -p
# reylo-cli`, packaged per platform by scripts/build.ts); this script builds no part of it but its
# inputs.
#
#   engine/build.sh --prepare      the inputs below, and nothing else
#   engine/build.sh                the playground's engine, after the inputs
#
# The playground's engine is Postgres's, built as one WebAssembly component (`wasm32-wasip2`, from
# wasip2/): the engine and the program that would connect it to its database (native/), behind the
# exports `call` and `serve`. jco transpiles it into `target/playground/postgres/` (`engine.js` and
# its `engine.core*.wasm` modules), which nothing commits. The site calls only `call`, through
# src/engine-core.ts's replay loop, and answers the engine's needs from PGlite in the page itself,
# so the component opens no connection there.
#
# Inputs: rustup's `wasm32-wasip2` target, wasi-sdk 34 (set WASI_SDK_PATH, or unpack it under
# `.wasi-sdk/`) and jco from the root's install, for the playground's engine only. SQLite is the
# 3.54.1 amalgamation fetched into `sqlite/.sqlite/` and checked against a SHA-256, with the hooks of
# `sqlite/csrc/patch-sqlite.py` applied. tiberius 0.13.0, SQL Server's client, is fetched from
# crates.io into `native/.patched/` with the patch beside it, which makes ring its TLS fallback, as
# every other connection of the binary, for aws-lc-rs.
# `./build.sh --prepare` stops after that, which is what a native build of the binary needs, and
# what any cargo command in the workspace needs first.
set -euo pipefail
cd "$(dirname "$0")"

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi
}
# fetch <url> <file> <sha256>: a download, tried again after any failure, a name that didn't
# resolve included (curl's own --retry leaves those alone, and the oldest build containers' curl has
# no --retry-all-errors), then held to its SHA-256.
fetch() {
  local try
  for try in 1 2 3 4 5; do
    curl -fsSL -A reylo-build -o "$2" "$1" && break
    [ "$try" = 5 ] && { echo "$1: the download failed 5 times" >&2; exit 1; }
    sleep $((try * 5))
  done
  if [ "$(sha256 "$2")" != "$3" ]; then
    echo "$1: the download's SHA-256 is $(sha256 "$2"), expected $3" >&2
    exit 1
  fi
}
SQLITE_ZIP="sqlite-amalgamation-3540100.zip"
SQLITE_URL="https://sqlite.org/2026/$SQLITE_ZIP"
SQLITE_SHA256=0a9c8e34352dad46006aa82836d5383bff9dc6bc9ce5a60553c05aa30e6ad1f9
SQLITE=sqlite/.sqlite
SQLITE_DIR="$SQLITE/${SQLITE_ZIP%.zip}"
if [ ! -f "$SQLITE_DIR/sqlite3.c" ]; then
  mkdir -p "$SQLITE"
  echo "fetching $SQLITE_URL"
  fetch "$SQLITE_URL" "$SQLITE/$SQLITE_ZIP" "$SQLITE_SHA256"
  # Python's zipfile, which this step needs anyway, rather than unzip, which some runners lack.
  (cd "$SQLITE" && python3 -c 'import sys, zipfile; zipfile.ZipFile(sys.argv[1]).extractall()' "$SQLITE_ZIP")
fi
# The patched copy is of the pinned amalgamation and this patcher, which the stamp beside it names
# with the SHA-256 of the zip, of the patcher and of the copy they made. Another pin, another
# patcher, or a copy anything else wrote or cut short (an older checkout's build.sh, which knows no
# stamp, rewrites it from its own pin) patches again, whatever the files' dates.
SQLITE_INPUTS="$SQLITE_SHA256 $(sha256 sqlite/csrc/patch-sqlite.py)"
if [ ! -f "$SQLITE/sqlite3-patched.c" ] \
  || [ "$(cat "$SQLITE/sqlite3-patched.stamp" 2>/dev/null)" != "$SQLITE_INPUTS $(sha256 "$SQLITE/sqlite3-patched.c")" ]; then
  python3 sqlite/csrc/patch-sqlite.py "$SQLITE_DIR/sqlite3.c" "$SQLITE/sqlite3-patched.c"
  printf '%s\n' "$SQLITE_INPUTS $(sha256 "$SQLITE/sqlite3-patched.c")" > "$SQLITE/sqlite3-patched.stamp"
fi
# libSQL's engine for the migrations (`migrate/csrc/reylo_libsql.c`): the amalgamation Turso's
# `libsql-ffi` crate carries, fetched from crates.io and checked against its SHA-256, with each
# `SQLITE_API extern` declaration made a plain one, so that the amalgamation compiles with its API
# private (`SQLITE_API` static) beside the other copies of SQLite the binary links; and the sqlean
# extensions the crate carries beside it, with the headers they include, which Turso Cloud loads.
LIBSQL_CRATE="libsql-ffi-0.10.0"
LIBSQL_SHA256=f232292810b6298d17466b59bf8077d075fb016d89c281ca9dc968ea4a3b9d03
LIBSQL=migrate/.libsql
if [ ! -f "$LIBSQL/sqlite3-private.c" ] || [ ! -d "$LIBSQL/sqlean" ]; then
  mkdir -p "$LIBSQL"
  echo "fetching $LIBSQL_CRATE from crates.io"
  fetch "https://static.crates.io/crates/libsql-ffi/$LIBSQL_CRATE.crate" "$LIBSQL/$LIBSQL_CRATE.crate" "$LIBSQL_SHA256"
  tar -xzf "$LIBSQL/$LIBSQL_CRATE.crate" -C "$LIBSQL" "$LIBSQL_CRATE/bundled/src/sqlite3.c" "$LIBSQL_CRATE/bundled/src/sqlite3.h" "$LIBSQL_CRATE/bundled/src/sqlite3ext.h" "$LIBSQL_CRATE/bundled/sqlean"
  rm -rf "$LIBSQL/sqlean"
  mv "$LIBSQL/$LIBSQL_CRATE/bundled/sqlean" "$LIBSQL/sqlean"
  mv "$LIBSQL/$LIBSQL_CRATE/bundled/src/sqlite3.h" "$LIBSQL/$LIBSQL_CRATE/bundled/src/sqlite3ext.h" "$LIBSQL/"
  sed 's/SQLITE_API extern /SQLITE_API /' "$LIBSQL/$LIBSQL_CRATE/bundled/src/sqlite3.c" > "$LIBSQL/sqlite3-private.c.tmp"
  mv "$LIBSQL/sqlite3-private.c.tmp" "$LIBSQL/sqlite3-private.c"
  rm -rf "$LIBSQL/$LIBSQL_CRATE" "$LIBSQL/$LIBSQL_CRATE.crate"
fi
# tiberius falls back to aws-lc-rs, a C library, for TLS where the process installed no crypto
# provider, and builds tokio-rustls with it: the patch beside it makes the fallback ring, which the
# binary's other connections use, so its TLS builds no C, and makes it the crate `reylo-tiberius`,
# without tiberius's own tests and examples. tiberius-rs/tiberius#456 makes the provider a feature.
# It also carries tiberius-rs/tiberius#461, the `exact-money` feature, which decodes money and
# smallmoney as exact decimals rather than as floats that lose digits past 2^53; encrypts nothing
# where the server supports no encryption, as LocalDB, and the client doesn't require it, as the TDS
# specification has it, where tiberius would start TLS; checks no certificate where TLS encrypts the
# login alone, as Microsoft.Data.SqlClient does; and on Windows signs in as the Windows user through
# SSPI's Negotiate package (`negotiate`), Kerberos or NTLM, where tiberius's `winauth` is NTLM alone.
TIB=native/.patched/tiberius
TIB_SHA256=e07324791de2bdaed058af4aa433a0b5ec5c0beac407a9797419c19805df2415
TIB_SOURCE="$TIB_SHA256 $(sha256 native/tiberius-0.13.0.patch)"
if [ "$(cat $TIB/.source 2>/dev/null || true)" != "$TIB_SOURCE" ]; then
  rm -rf "$TIB" && mkdir -p native/.patched
  fetch https://static.crates.io/crates/tiberius/tiberius-0.13.0.crate native/.patched/tiberius.crate "$TIB_SHA256"
  tar -xzf native/.patched/tiberius.crate -C native/.patched && mv native/.patched/tiberius-0.13.0 "$TIB" && rm native/.patched/tiberius.crate
  (cd "$TIB" && patch -s -p1 < ../../tiberius-0.13.0.patch)
  echo "$TIB_SOURCE" > "$TIB/.source"
fi
if [ "${1:-}" = "--prepare" ]; then
  exit 0
fi

if [ $# -gt 0 ]; then
  echo "usage: engine/build.sh [--prepare]" >&2
  exit 2
fi

if [ -z "${WASI_SDK_PATH:-}" ]; then
  WASI_SDK_PATH=$(ls -d .wasi-sdk/wasi-sdk-* 2>/dev/null | head -1 || true)
fi
if [ -z "$WASI_SDK_PATH" ] || [ ! -x "$WASI_SDK_PATH/bin/clang" ]; then
  echo "wasi-sdk not found: set WASI_SDK_PATH or unpack wasi-sdk 34 under engine/.wasi-sdk/" >&2
  exit 1
fi
WASI_SDK_PATH=$(cd "$WASI_SDK_PATH" && pwd)
SYSROOT="$WASI_SDK_PATH/share/wasi-sysroot"
JCO="$(cd .. && pwd)/node_modules/@bytecodealliance/jco/dist/jco.js"
[ -f "$JCO" ] || { echo "jco not found: nub install at the repository's root" >&2; exit 1; }

# The component is served to every reader of the site, so it names no path on the machine that
# built it: the checkout, the Cargo registry and wasi-sdk are written as /reylo, /cargo and
# /wasi-sdk wherever the Rust panic locations and the C sources' __FILE__ would record them.
REPO_ROOT=$(cd .. && pwd)
CARGO_HOME_DIR=$(cd "${CARGO_HOME:-$HOME/.cargo}" 2>/dev/null && pwd || echo "$HOME/.cargo")
PREFIX_MAPS="-ffile-prefix-map=$REPO_ROOT=/reylo -ffile-prefix-map=$CARGO_HOME_DIR=/cargo -ffile-prefix-map=$WASI_SDK_PATH=/wasi-sdk"
export CC_wasm32_wasip2="$WASI_SDK_PATH/bin/clang" AR_wasm32_wasip2="$WASI_SDK_PATH/bin/llvm-ar"
# The C flags for the C crates (ring).
export CFLAGS_wasm32_wasip2="--sysroot=$SYSROOT $PREFIX_MAPS"
# tokio's wasip2 sockets are behind `tokio_unstable` (tokio 1.51). The shadow stack, where the Rust
# frames that spill keep their locals, is 8 MiB: the analysis of a statement as deep as
# the engine reads (core/src/stack.rs) needs about 0.5 MiB of it.
export CARGO_TARGET_WASM32_WASIP2_RUSTFLAGS="--cfg tokio_unstable -C link-arg=-L$SYSROOT/lib/wasm32-wasip2 -C link-arg=-zstack-size=8388608 --remap-path-prefix=$REPO_ROOT=/reylo --remap-path-prefix=$CARGO_HOME_DIR=/cargo"
# The component crate is a workspace of its own, so that its release profile reaches no native
# build. It is built without LTO: the depth a statement may nest was measured on that code, and
# LTO's larger frames spend more of the JavaScript engine's stack at the bound.
TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target/wasip2}"
CARGO_TARGET_DIR="$TARGET_DIR/postgres" cargo build --manifest-path wasip2/Cargo.toml --release --target wasm32-wasip2 --features postgres
OUT="$REPO_ROOT/target/playground/postgres"
rm -rf "$OUT" && mkdir -p "$OUT"
node "$JCO" transpile "$TARGET_DIR/postgres/wasm32-wasip2/release/reylo_engine_wasip2.wasm" -o "$OUT" --name engine --instantiation sync --bindgen-enable-wasm-exnref --no-typescript --quiet
# src/engine-core.ts types the component itself; jco writes declarations with sync instantiation all the same.
rm -rf "$OUT/interfaces" "$OUT"/*.d.ts
ls -l "$OUT"/*.wasm "$OUT"/engine.js
