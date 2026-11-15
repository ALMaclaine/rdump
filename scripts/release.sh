#!/usr/bin/env bash
# Prepare a release: bump every publishable crate to VERSION in lockstep, run the full
# local CI contract, commit, tag that commit, and push. Publishing happens only in CI
# (the tag-triggered release-build and publish jobs), never from this machine.
#
# Usage: scripts/release.sh X.Y.Z
set -euo pipefail

CRATES=(rdump-contracts rdump rdump-mcp)

die() {
  echo "error: $*" >&2
  exit 1
}

for tool in git cargo; do
  command -v "$tool" >/dev/null 2>&1 || die "required command '$tool' is not installed"
done

VERSION="${1:-}"
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "usage: scripts/release.sh X.Y.Z"
TAG="v$VERSION"

cd "$(git rev-parse --show-toplevel)"

[[ "$(git rev-parse --abbrev-ref HEAD)" == "main" ]] || die "releases are cut from main"
[[ -z "$(git status --porcelain)" ]] || die "working tree is not clean (including untracked files)"
git fetch --quiet origin main --tags
[[ "$(git rev-parse HEAD)" == "$(git rev-parse origin/main)" ]] || die "main is not identical to origin/main"
if git rev-parse -q --verify "refs/tags/$TAG" >/dev/null; then
  die "tag $TAG already exists"
fi
grep -q "^## \[$VERSION\]" CHANGELOG.md || die "CHANGELOG.md has no '## [$VERSION]' section"

echo "Release $TAG will:"
echo "  - set ${CRATES[*]} (and their internal dependency requirements) to $VERSION"
echo "  - run cargo xtask ci, then commit 'chore(release): $TAG' and tag it"
echo "  - push main and $TAG; CI then builds, publishes to crates.io, and creates the release"
read -r -p "Continue? (y/N) " reply
[[ "$reply" =~ ^[Yy]$ ]] || die "release cancelled"

for crate in "${CRATES[@]}"; do
  manifest="crates/$crate/Cargo.toml"
  # Package version: the first `version =` line (in [package]).
  VERSION="$VERSION" perl -0pi -e 's/^version = "[^"]+"/version = "$ENV{VERSION}"/m' "$manifest"
  # Internal dependency requirements, e.g. rdump = { version = "...", path = "../rdump" }.
  VERSION="$VERSION" perl -pi -e 's/^((?:rdump|rdump-contracts|rdump-mcp) = \{ version = ")[^"]+(", path = )/$1$ENV{VERSION}$2/' "$manifest"
done

cargo update --workspace --offline
./scripts/check-release-tag.sh "$TAG"
cargo xtask ci

git add Cargo.lock crates/*/Cargo.toml
git commit -m "chore(release): $TAG"
git tag -a "$TAG" -m "$TAG"
git push --atomic origin main "$TAG"

echo "Pushed $TAG. Approve the 'release' environment deployment in GitHub Actions to publish."
