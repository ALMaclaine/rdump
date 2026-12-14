#!/usr/bin/env bash
# Verify the downloaded release artifacts and stage them for publication.
#
# Usage: verify-release-artifacts.sh ARTIFACT_DIR OUT_DIR   (TAG must be set)
#
# ARTIFACT_DIR holds one directory per target (as downloaded by exact artifact name). Each
# must contain exactly the two expected archives and their .sha256 files written by the job
# that built them; any missing, extra, or mismatching file fails the release. Verified
# archives are copied to OUT_DIR together with a combined SHA256SUMS.
set -euo pipefail

artifacts="${1:?usage: verify-release-artifacts.sh ARTIFACT_DIR OUT_DIR}"
out="${2:?usage: verify-release-artifacts.sh ARTIFACT_DIR OUT_DIR}"
tag="${TAG:?TAG must be set}"

targets=(
  "x86_64-unknown-linux-gnu tar.gz"
  "x86_64-apple-darwin tar.gz"
  "aarch64-apple-darwin tar.gz"
  "x86_64-pc-windows-msvc zip"
)

mkdir -p "$out"
: > "$out/SHA256SUMS"
status=0
for entry in "${targets[@]}"; do
  read -r target ext <<<"$entry"
  dir="$artifacts/$target"
  expected=()
  for bin in rdump rdump-mcp; do
    expected+=("$bin-$tag-$target.$ext" "$bin-$tag-$target.$ext.sha256")
  done
  actual=$(cd "$dir" && find . -mindepth 1 | sed 's|^\./||' | LC_ALL=C sort)
  wanted=$(printf '%s\n' "${expected[@]}" | LC_ALL=C sort)
  if [[ "$actual" != "$wanted" ]]; then
    echo "error: $dir does not contain exactly the expected files" >&2
    diff <(echo "$wanted") <(echo "$actual") >&2 || true
    status=1
    continue
  fi
  for bin in rdump rdump-mcp; do
    archive="$bin-$tag-$target.$ext"
    recorded=$(awk '{print $1; exit}' "$dir/$archive.sha256")
    computed=$(sha256sum "$dir/$archive" | awk '{print $1}')
    if [[ ! "$recorded" =~ ^[0-9a-f]{64}$ || "$recorded" != "$computed" ]]; then
      echo "error: $archive digest $computed does not match the recorded $recorded" >&2
      status=1
      continue
    fi
    cp "$dir/$archive" "$out/$archive"
    printf '%s  %s\n' "$computed" "$archive" >> "$out/SHA256SUMS"
  done
done
if [[ $status -ne 0 ]]; then
  exit "$status"
fi
cat "$out/SHA256SUMS"
