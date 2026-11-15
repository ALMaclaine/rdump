#!/usr/bin/env bash
# Fail unless TAG (vX.Y.Z) equals the version of every publishable crate and every internal
# requirement between them is the exact pin `=X.Y.Z` (the crates release in lockstep).
set -euo pipefail

tag="${1:?usage: check-release-tag.sh vX.Y.Z}"
expected="${tag#v}"
if [[ ! "$expected" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "error: tag '$tag' is not of the form vMAJOR.MINOR.PATCH" >&2
  exit 1
fi

status=0
for manifest in crates/rdump-contracts/Cargo.toml crates/rdump/Cargo.toml crates/rdump-mcp/Cargo.toml; do
  version=$(sed -nE 's/^version = "([^"]+)"$/\1/p' "$manifest" | head -n1)
  if [[ "$version" != "$expected" ]]; then
    echo "error: $manifest has version '$version', tag requires '$expected'" >&2
    status=1
  fi
  while IFS= read -r line; do
    requirement=$(sed -nE 's/^[a-z-]+ = \{ version = "([^"]+)", path = .*/\1/p' <<<"$line")
    if [[ "$requirement" != "=$expected" ]]; then
      echo "error: $manifest internal requirement '$line' must be version \"=$expected\"" >&2
      status=1
    fi
  done < <(grep -E '^(rdump|rdump-contracts|rdump-mcp) = \{ version = ' "$manifest" || true)
done
exit "$status"
