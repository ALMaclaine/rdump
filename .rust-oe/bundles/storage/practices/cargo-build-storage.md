# Cargo build-storage management

## Applicability and authority

- **Scope:** Developer/CI machines where Cargo artifact volume is a measured operational cost.
- **Authority:** Rust-OE local engineering guidance; the evidence sections identify upstream contracts and bounded experience.
- **Owner:** accountable: developer-environment or CI-cache owner; consulted: affected project maintainers. The consuming project names the responsible person/team before enforcement.
- **Reviewed:** 2026-10-20 (UTC). Version assumptions follow the named sources and the supported project toolchain/platform.
- **Adoption:** [Common ownership, exceptions, consumer, and verification contract](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/docs/practice-adoption.md).

## Decision

Treat Cargo build storage as an operational budget. Diagnose its composition before changing cache layout, and keep project templates neutral: shared build artifacts are a developer-machine or CI-cache policy, not a repository default.

## Risk

Blind cleanup or shared cache relocation loses work, changes output paths, or crosses trust/permission boundaries.

## Diagnose

Measure the workspace `target` tree before cleanup or relocation. Segment by project/workspace, target triple, Cargo profile, toolchain, branch/worktree, package, and intermediate versus final artifacts. Record whether the cost is local development, CI caching, debug information, generated code, or duplicate builds.

## Layout choices

- `build.target-dir` controls where Cargo places all compiler output. A shared target directory changes where final artifacts as well as intermediates live.
- `build.build-dir` controls intermediate artifacts and defaults to the target directory. It is stable from Cargo 1.91; verify behavior on each supported toolchain, including MSRV lanes. The value supports path templates (`{workspace-root}`, `{cargo-cache-home}`, `{workspace-path-hash}`); the layout inside it is an unstable implementation detail. Where a shared cache is justified, prefer evaluating a shared build directory first so project-local final output remains local.
- Cargo's configuration is hierarchical. Keep a machine-wide storage policy in the developer or CI environment; do not commit an organization-wide absolute path into a reusable crate template.

## Controls

- Allocate a disk budget and monitor it where build volume is material.
- Give cache locations explicit ownership and cleanup policy. Cache cleanup trades disk for rebuild time; it is not a routine source-code operation.
- Treat toolchain, profile, target, feature, branch, and dependency changes as likely cache multipliers. Do not assume two workspaces can reuse every artifact.
- Validate a proposed shared layout with representative projects: check cache compatibility, isolation/permissions, rebuild behavior, and output discovery. Reproducible compilation requires its own controlled-input and artifact-comparison evidence; sharing a directory does not establish it. Verify `build-dir` support and behavior for the selected Cargo release.

## Review and agent contract

Coding agents should report build-storage growth when they add generated artifacts, targets, large build dependencies, or profile/toolchain variation. They must not run `cargo clean`, set a global Cargo directory, or add shared-cache configuration solely to address an anecdote. A review bot can flag repository-committed absolute `target-dir`/`build-dir` settings and ask for a portability rationale; it cannot infer the correct host storage budget.

## Exceptions

Project-local defaults remain appropriate absent measured pressure. Shared storage needs compatibility/isolation and cleanup ownership; clean only through the selected operational procedure.

## Freshness

Revalidate when the supported compiler/tool/library, platform, exposure, data representation, or adopted contract changes. Re-run relevant evidence and review any exception with its owner; dated examples and measurements are not continuing guarantees.

## Evidence

- [hierarchical configuration and build/target directory roles](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/cargo-configuration.md)
- [build.build-dir stabilization version and unstable internal layout](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/cargo-changelog-build-dir.md)
- [profiles/targets, artifacts, lockfile and input scope](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/cargo-build-command.md)
- [debug/incremental/overrides and compilation duplication](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/cargo-profiles.md)
- [bounded archived machine-specific disk report; motivation only](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/reddit-rust-build-storage-pain-point.md)
- [resolver 2 feature separation can compile a dependency twice](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/cargo-features.md)
