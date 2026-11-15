#!/usr/bin/env bash
# Publish rdump-contracts -> rdump -> rdump-mcp, skipping versions already on crates.io.
# Idempotent so a partially failed release can be re-run.
set -euo pipefail

user_agent="rdump-release-ci (+https://github.com/almaclaine/rdump)"

crate_version() {
  sed -nE 's/^version = "([^"]+)"$/\1/p' "crates/$1/Cargo.toml" | head -n1
}

# Query the sparse index (crates.io rejects API requests without an identifying User-Agent).
crate_published() {
  local crate="$1" version="$2" index_path body
  index_path="${crate:0:2}/${crate:2:2}/${crate}"
  if ! body=$(curl -fsS -A "$user_agent" "https://index.crates.io/${index_path}"); then
    echo "error: could not query the crates.io index for ${crate}" >&2
    return 2
  fi
  grep -q "\"vers\":\"${version}\"" <<<"$body"
}

publish() {
  local crate="$1" version output status
  version=$(crate_version "$crate")
  status=0
  crate_published "$crate" "$version" || status=$?
  if [[ $status -eq 0 ]]; then
    echo "${crate} ${version} is already published; skipping."
    return 0
  elif [[ $status -ne 1 ]]; then
    return "$status"
  fi
  for attempt in 1 2 3; do
    if output=$(cargo publish -p "$crate" --locked --no-verify 2>&1); then
      echo "$output"
      echo "Published ${crate} ${version}."
      return 0
    fi
    echo "$output" >&2
    if grep -q "already exists" <<<"$output"; then
      echo "${crate} ${version} already exists on crates.io; treating as published."
      return 0
    fi
    # Retry only failures that look transient (network, rate limit, index propagation).
    if ! grep -Eqi "timed out|timeout|connection|429|too many requests|5[0-9][0-9]|failed to select a version" <<<"$output"; then
      echo "error: ${crate} publish failed with a non-transient error" >&2
      return 1
    fi
    echo "${crate} publish attempt ${attempt}/3 failed transiently; retrying in 30s..." >&2
    sleep 30
  done
  echo "error: failed to publish ${crate} ${version}" >&2
  return 1
}

publish rdump-contracts
publish rdump
publish rdump-mcp
