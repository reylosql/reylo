#!/usr/bin/env bash
# Starts the servers, runs every tool, writes results.json and RESULTS.md, and stops the servers. `--moved` pins each tool with a newer release than its results and runs those alone; any other arguments go to run.ts (--only <ids>).
set -euo pipefail
cd "$(dirname "$0")"
unset NODE_COMPAT
if [ "${1:-}" = --moved ]; then
  moved=$(node bump.ts)
  if [ -z "$moved" ]; then echo "No tool has a newer release than its results."; exit 0; fi
  set -- --only "$moved"
fi
nub install --no-frozen-lockfile
trap ./teardown.sh EXIT
./setup.sh
node run.ts "$@"
