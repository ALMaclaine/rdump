#!/usr/bin/env bash
# Publish rdump-contracts -> rdump -> rdump-mcp, skipping versions already on crates.io.
# Idempotent so a partially failed release can be re-run.
set -euo pipefail

user_agent="rdump-release-ci (+https://github.com/almaclaine/rdump)"

crate_version() {
  sed -nE 's/^version = "([^"]+)"$/\1/p' "crates/$1/Cargo.toml" | head -n1
}

# Query the sparse index (crates.io rejects API requests without an identifying User-Agent).
# Returns 0 when VERSION is published, 1 when it is not (including a crate that has never been
# published: the index answers 404), and 2 when the index cannot be queried.
crate_published() {
  local crate="$1" version="$2" index_path body code
  index_path="${crate:0:2}/${crate:2:2}/${crate}"
  body=$(mktemp)
  if ! code=$(curl -sS -A "$user_agent" -o "$body" -w '%{http_code}' "https://index.crates.io/${index_path}"); then
    rm -f "$body"
    echo "error: could not query the crates.io index for ${crate}" >&2
    return 2
  fi
  case "$code" in
    200)
      if grep -q "\"vers\":\"${version}\"" "$body"; then
        rm -f "$body"
        return 0
      fi
      rm -f "$body"
      return 1
      ;;
    404)
      rm -f "$body"
      return 1
      ;;
    *)
      rm -f "$body"
      echo "error: crates.io index returned HTTP ${code} for ${crate}" >&2
      return 2
      ;;
  esac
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
    if ! grep -Eqi "timed out|timeout|connection (refused|reset|closed)|status 429|too many requests|status 5[0-9]{2}|failed to select a version" <<<"$output"; then
      echo "error: ${crate} publish failed with a non-transient error" >&2
      return 1
    fi
    echo "${crate} publish attempt ${attempt}/3 failed transiently; retrying in 30s..." >&2
    sleep 30
  done
  echo "error: failed to publish ${crate} ${version}" >&2
  return 1
}

if [[ "${1:-}" == "--check-index" ]]; then
  # Diagnostic: report the index state of each crate's current version without publishing.
  # Exits 2 if any crate's state could not be determined (an "unpublished" answer is only
  # trustworthy when the index actually answered).
  overall=0
  for crate in rdump-contracts rdump rdump-mcp; do
    version=$(crate_version "$crate")
    state=0
    crate_published "$crate" "$version" || state=$?
    case "$state" in
      0) echo "${crate} ${version}: published" ;;
      1) echo "${crate} ${version}: unpublished" ;;
      *) echo "${crate} ${version}: error"; overall=2 ;;
    esac
  done
  exit "$overall"
fi

publish rdump-contracts
publish rdump
publish rdump-mcp
