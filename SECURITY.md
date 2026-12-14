# Security policy

## Reporting a vulnerability

Report suspected vulnerabilities **privately** through GitHub's private vulnerability
reporting: <https://github.com/almaclaine/rdump/security/advisories/new>.
Do not open a public issue, pull request, or discussion for an unfixed vulnerability.

Include the affected crate(s) and version(s), the platform, a minimal reproduction (query,
files, MCP request, or command line), and the impact you observed. Reports are triaged by
the rdump maintainer.

## Scope

In scope: the `rdump` CLI and library, `rdump-contracts`, and the `rdump-mcp` server,
including the trust boundaries documented in [docs/threat-model.md](docs/threat-model.md):
untrusted RQL queries, searched file contents, configuration files, and MCP stdio requests.

Known, documented behavior that is not a vulnerability by itself: an `rdump-mcp` server can
read whatever its own process can read unless `RDUMP_MCP_ALLOWED_ROOTS` is set. Run it with
the least filesystem access your client needs.

## Supported versions

Security fixes are released for the latest published minor version of each crate (for
`0.y.z` crates, the latest `0.y`). Older versions are not patched; upgrade to the latest release.

## Process

1. Acknowledge the report and confirm or reject the issue privately.
2. Prepare a fix and regression test on a private branch or GitHub security advisory fork.
3. Release patched crates to crates.io and binaries through the tagged release workflow,
   then publish the GitHub security advisory (and request a RustSec advisory where it
   applies) with affected and fixed versions.
4. Credit the reporter unless they ask not to be credited.

Disclosure timing is coordinated with the reporter. `cargo yank` is used only to stop new
resolutions of a vulnerable version; it does not remove the release.
