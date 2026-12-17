#!/bin/sh
# Adds PGDG's apt repository, where the runner hasn't it yet, with PGDG's own setup script, which
# ends by fetching the package lists. That fetch fails when any repository the runner's image lists
# fails (one of Microsoft's answering 403 once it was no longer signed), though PGDG's lists came:
# here that is a warning, since a package a step then can't find still fails its own install.
#
#   .github/scripts/pgdg.sh
set -eu

has_pgdg() { [ -f /etc/apt/sources.list.d/pgdg.sources ] || [ -f /etc/apt/sources.list.d/pgdg.list ]; }
has_pgdg && exit 0
if ! sudo /usr/share/postgresql-common/pgdg/apt.postgresql.org.sh -y; then
  if ! has_pgdg; then
    echo "::error::PGDG's setup script failed before it added the repository"
    exit 1
  fi
  echo "::warning::fetching the package lists failed for a repository; going on with the lists that came"
fi
