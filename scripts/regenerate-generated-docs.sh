#!/bin/bash
# Regenerate docs/generated from the rdump generator example.
#
# Output contract (Rust-OE CLI-4): each artifact is written to a new, uniquely
# named `.partial.XXXXXX` sibling created by mktemp (exclusive creation, so a planted
# file or symlink at a predictable name is never written through) and renamed
# into place only after the generator succeeds, so a failed run never truncates
# a previously complete committed file.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

mkdir -p docs/generated

generate() {
  local kind="$1"
  local destination="$2"
  local partial
  partial="$(mktemp "${destination}.partial.XXXXXX")"

  if ! cargo run --locked --quiet -p rdump --example generate_docs -- "$kind" > "$partial"; then
    echo "error: generating ${destination} failed; left incomplete output at ${partial}" >&2
    return 1
  fi
  chmod 644 "$partial"
  mv -f "$partial" "$destination"
}

generate predicate-catalog docs/generated/predicate-catalog.json
generate language-matrix docs/generated/language-matrix.json
generate language-profiles docs/generated/language-profile-reference.md
generate support-matrix docs/generated/test-support-matrix.md
