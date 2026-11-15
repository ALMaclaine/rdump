#!/usr/bin/env bash
# Usage: check-existing-release.sh TAG COMMIT [DIST_DIR]
#
# Guards the publish job against replacing a GitHub release's binaries. Exits 0 when TAG has no
# release yet (the job then creates it with every asset at once), or when the existing release
# was built from COMMIT and already holds every asset in DIST_DIR (default: dist) plus
# SOURCE_COMMIT (a re-run after a later step failed). Fails otherwise:
#   - the release records a different commit, or none: the tag was moved, or the release was
#     made by hand. Release assets are never replaced; investigate first.
#   - the release is from COMMIT but incomplete: assets from two separate builds must not be
#     mixed (SHA256SUMS would not describe them all). Delete the incomplete release, then re-run.
# Requires the GitHub CLI (`gh`) with GH_TOKEN.
set -euo pipefail

tag="${1:?usage: check-existing-release.sh TAG COMMIT [DIST_DIR]}"
commit="${2:?usage: check-existing-release.sh TAG COMMIT [DIST_DIR]}"
dist="${3:-dist}"

if ! gh release view "$tag" >/dev/null 2>&1; then
  echo "No release for $tag yet; the publish job will create it."
  exit 0
fi

recorded=$(gh release download "$tag" --pattern SOURCE_COMMIT --output - 2>/dev/null | tr -d '[:space:]' || true)
if [[ -z "$recorded" ]]; then
  echo "error: release $tag exists but records no SOURCE_COMMIT; refusing to change it" >&2
  exit 1
fi
if [[ "$recorded" != "$commit" ]]; then
  echo "error: release $tag was built from $recorded, but this run builds $commit." >&2
  echo "       The tag was moved or the release was created elsewhere; its assets are never replaced." >&2
  exit 1
fi

existing=$(gh release view "$tag" --json assets --jq '.assets[].name')
missing=()
for path in "$dist"/* SOURCE_COMMIT; do
  name=$(basename "$path")
  grep -qxF "$name" <<<"$existing" || missing+=("$name")
done
if ((${#missing[@]})); then
  echo "error: release $tag (from $commit) is incomplete; missing: ${missing[*]}" >&2
  echo "       Delete the incomplete release and re-run the publish job; assets from separate" >&2
  echo "       builds are never mixed." >&2
  exit 1
fi
echo "Release $tag already exists for $commit with every asset."
