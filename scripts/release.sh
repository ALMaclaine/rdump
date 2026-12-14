#!/usr/bin/env bash
# Two-step release that works with a protected `main` (required checks, code-owner review).
# Publishing happens only in CI (the tag-triggered release-build and publish jobs).
#
#   scripts/release.sh prepare X.Y.Z
#     From an up-to-date clean `main`: bump every publishable crate (and the exact internal
#     requirements) to X.Y.Z in lockstep, update Cargo.lock and fuzz/Cargo.lock offline, check
#     the result with `cargo metadata` and check-release-tag.sh, commit on branch
#     `release/vX.Y.Z`, and push that branch. Open a pull request and merge it: the pull
#     request's CI (`cargo xtask ci` and the other required lanes) is the release gate.
#
#     `prepare` deliberately runs no build, test, build script, or proc macro: those would
#     execute the whole dependency graph on the maintainer's machine next to cargo registry
#     credentials and git push access (Rust-OE DEPS / standards section 8).
#
#   scripts/release.sh tag X.Y.Z
#     After the pull request is merged: check that `origin/main` carries version X.Y.Z, then
#     create the annotated tag vX.Y.Z on that commit and push only the tag.
#
# Neither step pushes to `main` directly or publishes anything.
set -euo pipefail

CRATES=(rdump-contracts rdump rdump-mcp)

die() {
  echo "error: $*" >&2
  exit 1
}

usage() {
  die "usage: scripts/release.sh prepare X.Y.Z | scripts/release.sh tag X.Y.Z"
}

for tool in git cargo perl; do
  command -v "$tool" >/dev/null 2>&1 || die "required command '$tool' is not installed"
done

STEP="${1:-}"
VERSION="${2:-}"
[[ "$STEP" == prepare || "$STEP" == tag ]] || usage
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || usage
TAG="v$VERSION"
BRANCH="release/$TAG"

cd "$(git rev-parse --show-toplevel)"

[[ -z "$(git status --porcelain)" ]] || die "working tree is not clean (including untracked files)"
git fetch --quiet origin main --tags
if git rev-parse -q --verify "refs/tags/$TAG" >/dev/null; then
  die "tag $TAG already exists"
fi

confirm() {
  read -r -p "Continue? (y/N) " reply
  [[ "$reply" =~ ^[Yy]$ ]] || die "release cancelled"
}

bump_manifests() {
  for crate in "${CRATES[@]}"; do
    manifest="crates/$crate/Cargo.toml"
    # Package version: the first `version =` line (in [package]).
    VERSION="$VERSION" perl -0pi -e 's/^version = "[^"]+"/version = "$ENV{VERSION}"/m' "$manifest"
    # Exact internal requirements in inline tables, in any key order, e.g.
    # rdump = { path = "../rdump", version = "=X.Y.Z" }. Another spelling (a dotted
    # [dependencies.rdump] table, a missing `version`) is not rewritten; check-release-tag.sh
    # below reads `cargo metadata` and fails the release on it.
    VERSION="$VERSION" perl -pi -e 's/^((?:rdump|rdump-contracts|rdump-mcp) = \{[^}]*?\bversion = ")[^"]*(")/$1=$ENV{VERSION}$2/' "$manifest"
  done
}

case "$STEP" in
  prepare)
    [[ "$(git rev-parse --abbrev-ref HEAD)" == "main" ]] || die "prepare runs from main"
    [[ "$(git rev-parse HEAD)" == "$(git rev-parse origin/main)" ]] || die "main is not identical to origin/main"
    grep -q "^## \[$VERSION\]" CHANGELOG.md || die "CHANGELOG.md has no '## [$VERSION]' section"
    if git ls-remote --exit-code --heads origin "$BRANCH" >/dev/null 2>&1; then
      die "branch $BRANCH already exists on origin"
    fi

    echo "Prepare $TAG will:"
    echo "  - set ${CRATES[*]} (and their exact internal requirements) to $VERSION"
    echo "  - update Cargo.lock and fuzz/Cargo.lock offline and check them (no build runs)"
    echo "  - commit 'chore(release): $TAG' on $BRANCH and push $BRANCH (its PR CI is the gate)"
    confirm

    git switch -c "$BRANCH"
    bump_manifests
    cargo update --workspace --offline
    # The fuzz harness depends on rdump by path; its lock records the version too, and the
    # weekly fuzz-smoke lane rejects a stale one.
    cargo update --manifest-path fuzz/Cargo.toml -p rdump -p rdump-contracts --offline
    cargo metadata --locked --offline --format-version 1 >/dev/null
    cargo metadata --manifest-path fuzz/Cargo.toml --locked --offline --format-version 1 >/dev/null
    ./scripts/check-release-tag.sh "$TAG"

    git add Cargo.lock fuzz/Cargo.lock crates/*/Cargo.toml
    git commit -m "chore(release): $TAG"
    git push origin "$BRANCH"
    echo "Pushed $BRANCH. Open a pull request into main; after it merges run:"
    echo "  scripts/release.sh tag $VERSION"
    ;;
  tag)
    target="$(git rev-parse origin/main)"
    original="$(git symbolic-ref -q --short HEAD || git rev-parse HEAD)"
    # Inspect origin/main's manifests in place; return to the original checkout on any exit.
    trap 'git switch --quiet "$original" 2>/dev/null || git switch --quiet --detach "$original"' EXIT
    git switch --detach --quiet "$target"
    ./scripts/check-release-tag.sh "$TAG" || die "origin/main is not at version $VERSION; merge the release pull request first"

    echo "Tag $TAG will:"
    echo "  - create the annotated tag $TAG on origin/main ($target)"
    echo "  - push only the tag; CI then builds, publishes to crates.io, and creates the release"
    confirm

    git tag -a "$TAG" -m "$TAG" "$target"
    git push origin "refs/tags/$TAG"
    echo "Pushed $TAG. Approve the 'release' environment deployment in GitHub Actions to publish."
    ;;
esac
