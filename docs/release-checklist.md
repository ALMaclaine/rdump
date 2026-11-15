# Release Checklist

Publishing happens only in CI. Locally:

1. Move the `## [Unreleased]` notes in `CHANGELOG.md` under `## [X.Y.Z]` and commit to `main`.
2. Run `cargo xtask guidance` (full `rust-oe check`; CI runs only the offline subset).
3. Run `cargo test -p rdump --test perf_smoke --release -- --ignored --test-threads=1`.
4. Run `scripts/release.sh X.Y.Z`. It requires `main` == `origin/main` and a clean tree, bumps
   `rdump-contracts`, `rdump`, and `rdump-mcp` (and their internal requirements) in lockstep,
   runs `cargo xtask ci` (which includes generated-docs drift), commits, tags, and pushes.

In CI (tag `vX.Y.Z`):

5. `test`, `platforms`, and `smoke` (workspace `cargo publish --dry-run`) must pass.
6. `release-build` builds and packages every target without secrets.
7. Approve the `release` environment deployment; `publish` checks the tag against all crate
   versions, publishes `rdump-contracts -> rdump -> rdump-mcp`, and creates the GitHub release
   with all archives and `SHA256SUMS`.
8. If `publish` fails part-way, fix the cause and re-run the job: published versions are skipped.
