#!/usr/bin/env bash
# Run from the workspace root. Keep the demo's sources and database untouched.
set -euo pipefail
project=$(mktemp -d)
trap 'rm -rf "$project"' EXIT
unset DATABASE_URL REYLO_ANALYSIS_URL REYLO_ANALYSIS_KEY REYLO_MISSING_HOST
export REYLO_CONFIG="$project/.reylo.yaml"
mkdir "$project/reylo"
cp rust/demo-sqlite/schema.sql "$project/reylo/schema.sql"
echo 'env: [.env, credentials] # private-marker' > "$REYLO_CONFIG"
echo 'OTHER=unrelated' > "$project/credentials"
python3 - "$project" <<'PY'
import pathlib, sqlite3, sys
root = pathlib.Path(sys.argv[1])
schema = (root / "reylo/schema.sql").read_text()
sqlite3.connect(root / "a.db").executescript(schema)
sqlite3.connect(root / "b.db").executescript(schema.replace("id integer primary key", "id text primary key not null", 1))
PY

build() { cargo build -q --locked -p demo-sqlite --features live "$@"; }
fresh() {
    build --message-format=json | jq -es '[.[] | select(.reason == "compiler-artifact" and .target.name == "demo-sqlite") | .fresh] == [true]'
}
# The project file is watched through its text, which no file Cargo keeps for the crate may hold, as the
# statement's is held: a search that finds neither proves nothing.
kept() { [ -n "$(find target/debug "$project/incremental" -type f \( -path '*demo[-_]sqlite*' -o -path "$project/incremental/*" \) -exec grep -laF -- "$1" {} + || true)" ]; }
unkept() {
    # With the crate's incremental cache, which a developer's build keeps and CI's leave out.
    cargo rustc -q --locked -p demo-sqlite --features live --bin demo-sqlite -- -C incremental="$project/incremental"
    [ -n "$(find "$project/incremental" -type f)" ]
    kept 'from users' || { echo 'The build holds no statement, so nothing was searched' >&2; exit 1; }
    if kept private-marker; then
        echo 'The build holds the project file'"'"'s text' >&2
        exit 1
    fi
}
for source in variable dotenv; do
    select_db() {
        if [ "$source" = variable ]; then
            export DATABASE_URL="sqlite:$1.db"
        else
            unset DATABASE_URL
            echo "DATABASE_URL=sqlite:$1.db" > "$project/.env"
        fi
    }
    select_db a
    cargo clean -p demo-sqlite
    build
    # An unchanged build stays fresh. It depends on the schema and the project file, never on the env files.
    fresh
    deps=target/debug/demo-sqlite.d
    grep -Fq 'reylo/schema.sql' "$deps"
    grep -Fq '.reylo.yaml' "$deps"
    if grep -Eq '/(credentials|\.env)( |$)' "$deps"; then
        echo 'The query macro included an env file' >&2
        exit 1
    fi
    # An option_env! watch would record the raw URL and recompile on this change.
    DATABASE_URL=sqlite:a.db?mode=ro fresh
    unkept

    # Follow the documented refresh after switching the database, without editing Rust.
    select_db b
    cargo clean -p demo-sqlite
    if build --message-format=short 2>"$project/error"; then
        echo "The refreshed build kept integer IDs after switching via $source" >&2
        exit 1
    fi
    grep -E 'E0308.*expected `i64`, found `String`' "$project/error" || { cat "$project/error"; exit 1; }
done

# A project file with a database's URL written in it may hold its password, so the macros don't name it.
unset DATABASE_URL
echo 'direct_url: sqlite:a.db # private-marker' > "$REYLO_CONFIG"
cargo clean -p demo-sqlite
build
grep -Fq 'reylo/schema.sql' "$deps"
if grep -Fq '.reylo.yaml' "$deps"; then
    echo 'The query macro included a project file that holds a URL' >&2
    exit 1
fi
unkept

# Compiler diagnostics go to Cargo too. Neither the URL nor a failed command belongs there.
diagnostic() {
    printf '%s\n' "$1" > "$REYLO_CONFIG"
    cargo clean -p demo-sqlite
    if build --message-format=short 2>"$project/error"; then exit 1; fi
    if grep -q private-marker "$project/error"; then
        echo 'A compiler error included a credential' >&2
        exit 1
    fi
    grep -Fq "$2" "$project/error"
}
diagnostic 'direct_url: "file:///bad%2Fpath?key=private-marker"' 'Cannot read the SQLite URL'
diagnostic 'direct_url: "sqlite:.?key=private-marker"' 'cannot open'
diagnostic 'direct_url: "$(echo private-marker >&2; exit 1)"' 'command in direct_url failed'
diagnostic 'direct_url: "$(echo private-marker)${REYLO_MISSING_HOST}"' '${REYLO_MISSING_HOST}'
diagnostic 'direct_url postgres://u:private-marker@h/db' '.reylo.yaml:1:1: invalid project file'
