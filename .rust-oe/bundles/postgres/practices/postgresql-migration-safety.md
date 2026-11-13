# PostgreSQL migration safety

## Applicability and authority

- **Scope:** Owned PostgreSQL migrations for a declared server/framework/version and deployment.
- **Authority:** Rust-OE local engineering guidance; the evidence sections identify upstream contracts and bounded experience.
- **Owner:** accountable: database/migration owner; consulted: deployment/recovery owner. The consuming project names the responsible person/team before enforcement.
- **Reviewed:** 2026-10-20 (UTC). Version assumptions follow the named sources and the supported project toolchain/platform.
- **Adoption:** [Common ownership, exceptions, consumer, and verification contract](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/docs/practice-adoption.md).

## Decision

For owned PostgreSQL migrations, review the proposed change against the relevant history and operational schema, with a plan for locking, rewrites, backfills, destructive changes, and application compatibility. A catalog-aware linter is an optional early check after its history/configuration and selected release have been piloted; live-version/schema/data verification remains necessary.

## Risk

A syntactically valid migration can block traffic, rewrite a large table, fail because transactional and concurrent operations conflict, silently remove needed schema, or make an application version incompatible during rollout or rollback.

## Required review questions

1. Is the operation against newly created/empty state or an existing populated object?
2. What lock mode, transaction boundary, rewrite, scan, and backfill behavior does the deployed PostgreSQL version have?
3. Does the migration need to be split into compatible expand/backfill/validate/contract releases?
4. Are concurrent operations outside a transaction where PostgreSQL requires that, with recovery instructions for partial state?
5. Are destructive changes, DML, idempotency guards, foreign-key indexes, and rollback/application-compatibility impact intentional and documented?
6. When a transaction fails with a retryable serialization conflict, is the entire transaction retried under a bounded policy? Keep external side effects behind a committed outcome or a separately verified idempotent coordination protocol. Sequence values are not rolled back; a down migration is not a data restore.

## Enforcement

- Configure migration paths and ordering explicitly.
- If selected and piloted, run a pinned catalog-aware lint on changed files with the complete required history and correct transaction/schema/order configuration. Record its thresholds and output policy; distinguish findings from parse/configuration failures. PR annotation/comment output requires a separate forge token/permission and fork-trust contract.
- Run migration statements that take strong locks on existing tables with a session `lock_timeout` (and, where appropriate, `statement_timeout`) so a lock request that cannot be granted aborts after a bounded wait instead of waiting indefinitely; retry under a bounded policy and record the abort outcome.
- Enforce only the findings and exception policy the project adopted. The retained analyzer is not PostgreSQL-version-aware and downgrades down-migration findings to informational, so absence of a blocking finding does not establish rollback safety.
- Require each inline suppression to name the rule, exact safety reason, owner, and review context. A suppression is never a generic waiver.
- Run migration tests or rehearsals against the supported PostgreSQL version with representative data/lock conditions before production changes that affect existing large tables or availability.

## Exceptions

Do not install a PostgreSQL migration linter in a Rust template or a repository without owned PostgreSQL migrations. Static lint cannot replace live lock tracing, database backup/recovery policy, deployment sequencing, or a migration framework's transaction configuration.

## Consumers and freshness

Coding agents must not silently add suppressions, `CONCURRENTLY`, or transaction toggles. Review bots can detect missing explanation around a lint suppression but must not infer data volume or lock safety. Recheck rules and PostgreSQL semantics when changing the PostgreSQL support floor or linter version.

## Evidence

- [history/schema/configuration model, threshold exits and version/down-migration limits](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/robert-sjoblom-pg-migration-lint.md)
- [statement/transaction snapshots, whole-transaction retries, sequences and external-side-effect limits](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/postgresql-18-transaction-isolation.md)
- [backup method taxonomy only; no restore-procedure assurance](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/postgresql-18-backup-overview.md)
- [table lock modes, conflicts and indefinite lock waits](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/postgresql-18-explicit-locking.md)
- [per-subcommand lock levels, table rewrites and validation scans](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/postgresql-18-alter-table.md)
- [`CONCURRENTLY` builds, transaction-block restriction and invalid-index recovery](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/postgresql-18-create-index.md)
- [`lock_timeout` and `statement_timeout` semantics](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/postgresql-18-client-connection-defaults.md)
