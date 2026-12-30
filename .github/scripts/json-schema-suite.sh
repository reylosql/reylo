#!/usr/bin/env bash
# Fetches the JSON Schema Test Suite at the commit lab/json-schema-suite holds TypeScript's checks to, and names it
# to the steps after this one, as REYLO_JSON_SCHEMA_SUITE.
set -euo pipefail
commit=$(sed -n 's/^const COMMIT = "\(.*\)";$/\1/p' lab/json-schema-suite/run.ts)
git init -q "$RUNNER_TEMP/suite"
git -C "$RUNNER_TEMP/suite" fetch -q --depth 1 https://github.com/json-schema-org/JSON-Schema-Test-Suite.git "$commit"
git -C "$RUNNER_TEMP/suite" checkout -q FETCH_HEAD
echo "REYLO_JSON_SCHEMA_SUITE=$RUNNER_TEMP/suite" >> "$GITHUB_ENV"
