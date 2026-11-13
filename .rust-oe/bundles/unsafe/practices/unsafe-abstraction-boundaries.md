# Unsafe abstraction boundaries

## Applicability and authority

- **Scope:** Changes to unsafe operations, unsafe interfaces, or safe code maintaining their trusted invariants.
- **Authority:** Rust-OE local engineering guidance; the evidence sections identify upstream contracts and bounded experience.
- **Owner:** accountable: unsafe-component maintainer; consulted: designated safety reviewer. The consuming project names the responsible person/team before enforcement.
- **Reviewed:** 2026-10-20 (UTC). Version assumptions follow the named sources and the supported project toolchain/platform.
- **Adoption:** [Common ownership, exceptions, consumer, and verification contract](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/docs/practice-adoption.md).

## Decision

Write `unsafe` only to implement a narrow, documented abstraction whose public safe interface prevents callers from violating its safety invariants. Every unsafe operation needs a local proof tied to explicit preconditions, checked conditions, and output invariants. If a caller must uphold an unchecked safety condition, expose it as `unsafe fn`, `unsafe trait`, or another explicit unsafe boundary instead of hiding it behind a safe API.

## Risk

A safe wrapper can expose UB when unchecked assumptions escape its proof boundary.

## Contract

- **Safe interface:** cannot cause UB for any safe caller, including callers that violate non-safety usage expectations. Conditions not guaranteed by types must be checked before an unsafe operation relies on them; a safe API may return an error or panic rather than satisfy every functional request.
- **Unsafe interface:** documents the extra safety conditions that callers or implementors must uphold; the signature makes the proof obligation visible.
- **Unsafe block:** is as small as practical and explains why its operations' obligations hold at that point. A block discharges obligations; it does not create a blanket exemption from them.
- **Output:** is valid for every safe consumer implied by its returned type, including initialization, pointer/provenance requirements, aliasing/exclusivity, lifetimes, layout, and bounds where relevant.
- **Edition 2024:** `unsafe_op_in_unsafe_fn` warns by default when an `unsafe fn` body performs an unsafe operation outside an `unsafe {}` block; the function's `unsafe` states a caller obligation, not a proof for its body. Wrap unsafe operations in the smallest practical `unsafe {}` blocks, each with a `// SAFETY:` comment covering every operation it contains; one operation per block is opt-in local policy (a Clippy restriction lint can enforce it; confirm the lint name and toolchain before adopting). Validated candidate C04 in [control adoption](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/docs/control-adoption.md) denies the lint through `RUSTFLAGS` or `[workspace.lints.rust]` (Cargo 1.74+; members set `lints.workspace = true`); the manifest form avoids overriding `build.rustflags`.
- **Safe-only crates:** a project may adopt `#![forbid(unsafe_code)]` for a named crate whose purpose fits that restriction, with a migration/exception path. This is an optional local policy, not a Rust requirement or a ban on unsafe code inside dependencies.

## Review workflow

1. State the abstraction goal and why safe Rust cannot express it without unacceptable cost or complexity.
2. Derive the trusted input facts from the public signature. List all additional conditions the implementation needs.
3. For each additional condition, either validate it before the unsafe operation or move it to a documented unsafe precondition.
4. Uphold each unsafe operation's actual preconditions and Rust validity/aliasing rules throughout execution. Establish abstraction invariants before safe observation, callbacks, unwinding, cancellation, or return can expose state; private intermediate state is not permission to create invalid Rust values.
5. Keep raw-pointer arithmetic, unchecked indexing, FFI calls, and other unsafe operations adjacent to the proof/checks that justify them.
6. Test boundary cases that exercise the validation path. Use Miri, sanitizers, fuzzing, or model checking when the invariant cannot be adequately covered by ordinary tests; these strengthen evidence but do not replace the proof.

## Review questions

- Which exact safety condition permits this operation, and where is it established?
- Could any safe caller provide inputs that invalidate the assumption? If yes, why is the API safe?
- Does every `unsafe fn` or `unsafe trait` document caller/implementor obligations in a `# Safety` section?
- Can an error, panic, cancellation, or early return leave invalid state observable by safe code?
- Are unchecked operations isolated, bounded, and independently auditable?
- Is the boundary smaller than the API surface it protects, rather than spreading `unsafe` into ordinary application logic?

## Proposal-status context

Matsakis's 2024 roadmap discusses valid programs the borrow checker cannot express and proposed extensions. Its place-based lifetime syntax, view types, and internal-reference proposals are not established language features. Resolve present ownership conflicts with supported representations, disjoint borrows, indices/keys, or redesigned ownership; verify behavior on the project's compiler before choosing a remedy.

## Enforcement and consumers

Coding agents must present the invariant and safety proof before introducing `unsafe`; performance intuition alone is insufficient. Review bots can require `# Safety` docs on public unsafe items, flag large unsafe blocks, and flag safe wrappers around unchecked operations without a visible validation path. Apart from validated candidate C04, these are review questions unless a project has an agreed static policy. The Rust template should not ban unsafe globally; it should make documented, auditable unsafety the path of least resistance.

## Exceptions

A crate-level unsafe ban is a selected local restriction. FFI/hardware/abstraction crates may require reviewed unsafe code; no exception can authorize UB.

## Freshness

Revalidate when the supported compiler/tool/library, platform, exposure, data representation, or adopted contract changes. Re-run relevant evidence and review any exception with its owner; dated examples and measurements are not continuing guarantees.

## Evidence

- [creating and discharging caller/implementor obligations](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/rust-reference-unsafe-keyword.md)
- [2024 `unsafe_op_in_unsafe_fn` default warning and explicit unsafe blocks](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/rust-edition-guide-2024.md)
- [package `[lints]` table supported from Cargo 1.74](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/cargo-manifest.md)
- [`[workspace.lints]` and member `lints.workspace = true` inheritance](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/cargo-workspaces.md)
- [soundness for safe clients, validity and evolving aliasing rules](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/rust-reference-undefined-behavior.md)
- [checked split boundary and private Vec/RawVec invariant scope; historical explanation](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/babysteps-unsafe-abstractions.md)
- [proposed extensions; not current language guarantees](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/babysteps-borrow-checker-within.md)
- [dynamic exercised checks and unsupported boundaries](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/miri.md)
- [per-block SAFETY justification; caller obligations versus local proof](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/stdlib-safety-comments.md)
- [`RUSTFLAGS` precedence over configured `build.rustflags`](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/cargo-configuration.md)
