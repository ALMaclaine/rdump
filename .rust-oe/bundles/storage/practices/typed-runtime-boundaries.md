# Typed runtime boundary design

## Applicability and authority

- **Scope:** Opt-in batch/columnar execution engines with runtime tags and compound storage; ordinary polymorphism can use simpler designs.
- **Authority:** Rust-OE local engineering guidance; the evidence sections identify upstream contracts and bounded experience.
- **Owner:** accountable: execution-engine maintainer; consulted: operator/kernel implementers. The consuming project names the responsible person/team before enforcement.
- **Reviewed:** 2026-10-20 (UTC). Version assumptions follow the named sources and the supported project toolchain/platform.
- **Adoption:** [Common ownership, exceptions, consumer, and verification contract](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/docs/practice-adoption.md).

## Decision

For a batch/columnar engine with runtime-selected variants, evaluate conversion at a checked boundary, typed inner loops, and erasure of whole operations. These are architecture choices to justify for that workload, not requirements for all polymorphic Rust APIs. Make representation invariants and semantic policy explicit before optimizing.

## Risk

Shape/type erasure and partial multi-buffer writes can expose inconsistent state or wrong runtime semantics.

## Design sequence

1. **Name the static family.** Connect owned values, borrowed views, storage, builders, and output through traits or associated types where that reduces complexity. Preserve borrow lifetimes; copying/cloning is a legitimate alternative when its ownership simplicity and measured cost fit the contract.
2. **Name the runtime representation.** Use enums/tags only where runtime choice is genuinely required. Every erased-to-typed conversion validates the actual tag and reports expected versus actual type.
3. **Validate before traversal.** Check arity, runtime types, compatible lengths, and representation-specific invariants once at the public boundary. The hot loop then works over typed, equal-length inputs.
4. **Choose semantic policy before generic lifting.** Separate total operations, fallible operations, and operations where null/absence is itself an input. Do not let a generic loop silently select the policy.
5. **Publish compound output transactionally.** If a row updates values, offsets, validity, and metadata together, keep partial state unobservable and implement rollback or discard on failure. A consuming writer can restrict normal reuse; it does not force callers to complete it or prove rollback on panic/drop. Test actual error, cancellation, and unwind paths selected by the contract.
6. **Optimize after a correct fallback exists.** Specialize common shapes only after tests demonstrate equivalence with the generic path. Keep an explicit fallback for indirection or uncommon input forms.
7. **Choose erasure granularity.** A dynamic catalog may return an erased batch/job with inspectable metadata. Moving dispatch outside the item loop is a performance/design candidate; retain item-level dispatch where extensibility or measured cost justifies it.
8. **Bind logical contracts separately.** Resolve names, arity, coercion, and overloads once. Reject unsupported calls rather than guessing; execution receives an already-selected physical operation.

## Invariants worth testing

- Typed-null state preserves its declared type even with no present values.
- Checked construction rejects inconsistent metadata, index ranges, offsets, or buffer lengths before publishing the value.
- A failed append/write/conversion does not leave observable partial output.
- Specialized and fallback paths produce identical values, absence/null behavior, output types, and errors.
- An erased operation rejects wrong arity/types and rejects an implementation output that violates its declared metadata.
- A deferred batch adapter performs no work at construction and produces the synchronous path's agreed result when driven to completion. Test its single-evaluation behavior explicitly. Wrapping CPU work in a future does not offload it, guarantee responsiveness, or provide exactly-once external effects across cancellation/retry.

## Review and agent contract

Agents identify the runtime boundary, checked conversion, failure policy, and publication path. Reviewers ask whether Any/downcasts or per-item dispatch fit the declared architecture and measurements. Metadata checks establish shape/type, not kernel semantics. These are review questions, not syntax-based rejection rules.

## Exceptions

Use ordinary enums, Any, cloning, or per-item dispatch when they fit the measured workload and simplify ownership. Typestate does not waive failure/cancellation/rollback testing.

## Freshness

Revalidate when the supported compiler/tool/library, platform, exposure, data representation, or adopted contract changes. Re-run relevant evidence and review any exception with its owner; dated examples and measurements are not continuing guarantees.

## Evidence

- [owned and borrowed type family](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/skyzh-type-exercise-checkpoint-1.md)
- [checked scalar/array erasure and typed nulls](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/skyzh-type-exercise-checkpoint-2.md)
- [consuming writer, compound row publication, and rollback](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/skyzh-type-exercise-checkpoint-4.md)
- [arity/type/length and output metadata checks; whole-batch erasure](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/skyzh-type-exercise-checkpoint-7.md)
- [physical catalog: checked signature construction, lossless widening and fallible ternary lifting](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/skyzh-type-exercise-checkpoint-8.md)
- [logical names, typing, coercion and binding before execution](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/skyzh-type-exercise-checkpoint-9.md)
- [associated types and dyn compatibility](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/rust-reference-traits.md)
- [allowed coercion sites and unsizing](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/rust-reference-coercions.md)
- [checked list construction and deferred synchronous batch future](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/skyzh-type-exercise-checkpoint-10.md)
