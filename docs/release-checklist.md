# Release Checklist

Publishing happens only in CI. Neither local step pushes to `main` or publishes, so the flow
works with a protected `main` (required checks and code-owner review).

No local step builds or tests the workspace. A build or test run executes every dependency's
build scripts and proc macros, and on the maintainer's machine that code runs next to cargo
registry credentials (`~/.cargo/credentials.toml`) and git push access. The release pull
request's CI is the gate instead. If you want a local `cargo xtask ci` anyway, run it with an
isolated, credential-free `CARGO_HOME` (for example `CARGO_HOME=$(mktemp -d) cargo xtask ci`,
which downloads the graph again).

Locally:

1. In `CHANGELOG.md`, rename the `## Unreleased` heading to `## [X.Y.Z]` (the bracketed form
   `scripts/release.sh` requires; keep a fresh empty `## Unreleased` above it if you like).
   Update version snippets in the READMEs and crate docs (`rdump = "X.Y"`). Merge that change
   to `main`.
2. Run `cargo xtask guidance` (full `rust-oe check`; CI runs only the offline subset).
3. Run `scripts/release.sh prepare X.Y.Z` from an up-to-date, clean `main`. It bumps
   `rdump-contracts`, `rdump`, and `rdump-mcp` and their exact internal requirements
   (`=X.Y.Z`, in any key order) in lockstep, updates `Cargo.lock` and `fuzz/Cargo.lock`
   offline, checks the result with `cargo metadata` and `scripts/check-release-tag.sh`, commits
   on `release/vX.Y.Z`, and pushes that branch. It runs no build.
4. Open a pull request from `release/vX.Y.Z`. Let the required checks pass, and dispatch the
   workflow on the branch (`workflow_dispatch`) so `perf-review` (median of five samples per
   workload against the recorded budgets), `semver`, `vet`, and `fuzz-smoke` run too. Merge it.
5. Run `scripts/release.sh tag X.Y.Z`. It checks that `origin/main` is at version X.Y.Z, tags
   that commit, and pushes only the tag.

In CI (tag `vX.Y.Z`):

6. `test`, `platforms` (Windows is required on tag runs), and `smoke` (workspace
   `cargo publish --dry-run`) must pass.
7. `release-build` checks that the tagged commit is on `main`, then builds and packages every
   target without secrets and records a `.sha256` next to each archive.
8. Approve the `release` environment deployment. `publish` re-checks the tag (crate versions,
   exact internal requirements, commit on `main`), downloads each target's artifact by exact
   name, verifies every archive against its recorded digest (any missing or extra file fails),
   refuses to continue if a release for the tag already exists from a different commit
   (`scripts/check-existing-release.sh`), attests build provenance for the archives, publishes
   `rdump-contracts -> rdump -> rdump-mcp`, and creates the GitHub release with all archives,
   `SHA256SUMS`, and `SOURCE_COMMIT` (the commit the release was built from).
9. If `publish` fails part-way, fix the cause and re-run the job: published crate versions are
   skipped (`scripts/publish-crates.sh --check-index` shows the index state and exits nonzero if
   the index cannot be queried). Release assets are never replaced: a release from the same
   commit that already has every asset is left as is, and an incomplete one makes the job fail.
   Delete the incomplete release, then re-run.
10. Verify a downloaded archive with `gh attestation verify <archive> --repo almaclaine/rdump`
    and against `SHA256SUMS`.
