#!/usr/bin/env bash
# Fail unless the commit being released (default: GITHUB_SHA, else HEAD) is reachable from
# origin/main. Needs full history (actions/checkout with fetch-depth: 0).
set -euo pipefail

commit="${1:-${GITHUB_SHA:-HEAD}}"
if ! git rev-parse -q --verify "refs/remotes/origin/main" >/dev/null; then
  git fetch --quiet --no-tags origin main:refs/remotes/origin/main
fi
if ! git merge-base --is-ancestor "$commit" refs/remotes/origin/main; then
  echo "error: $commit is not on origin/main; release tags must point at a commit on main" >&2
  exit 1
fi
echo "$commit is on origin/main."
