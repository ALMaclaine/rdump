# Release Checklist

Publishing happens only in CI. Neither local step pushes to `main` or publishes, so the flow
works with a protected `main` (required checks and code-owner review).

Locally:

1. In `CHANGELOG.md`, rename the `## Unreleased` heading to `## [X.Y.Z]` (keep a fresh empty
   `## Unreleased` above it if you like) and merge that change to `main`.
2. Run `cargo xtask guidance` (full `rust-oe check`; CI runs only the offline subset).
3. Run `cargo test --locked --release -p rdump --test perf_smoke -- --ignored --test-threads=1`
   (prints the median of five samples per workload).
4. Run `scripts/release.sh prepare X.Y.Z` from an up-to-date, clean `main`. It bumps
   `rdump-contracts`, `rdump`, and `rdump-mcp` and their exact internal requirements
   (`=X.Y.Z`) in lockstep, runs `cargo xtask ci`, commits on `release/vX.Y.Z`, and pushes that
   branch.
5. Open a pull request from `release/vX.Y.Z`, let the required checks pass, and merge it.
6. Run `scripts/release.sh tag X.Y.Z`. It checks that `origin/main` is at version X.Y.Z, tags
   that commit, and pushes only the tag.

In CI (tag `vX.Y.Z`):

7. `test`, `platforms` (Windows is required on tag runs), and `smoke` (workspace
   `cargo publish --dry-run`) must pass.
8. `release-build` checks that the tagged commit is on `main`, then builds and packages every
   target without secrets and records a `.sha256` next to each archive.
9. Approve the `release` environment deployment. `publish` re-checks the tag (crate versions,
   exact internal requirements, commit on `main`), downloads each target's artifact by exact
   name, verifies every archive against its recorded digest (any missing or extra file fails),
   publishes `rdump-contracts -> rdump -> rdump-mcp`, and creates the GitHub release with all
   archives and `SHA256SUMS`.
10. If `publish` fails part-way, fix the cause and re-run the job: published versions are
    skipped (`scripts/publish-crates.sh --check-index` shows the index state).
