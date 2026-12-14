# FFI security boundaries

## Applicability and authority

- **Scope:** Native/foreign/Wasm ABI translations and wrappers; exact foreign API and target contract required.
- **Authority:** Rust-OE local engineering guidance; the evidence sections identify upstream contracts and bounded experience.
- **Owner:** accountable: FFI-component maintainer; consulted: foreign-library owner. The consuming project names the responsible person/team before enforcement.
- **Reviewed:** 2026-10-20 (UTC). Version assumptions follow the named sources and the supported project toolchain/platform.
- **Adoption:** [Common ownership, exceptions, consumer, and verification contract](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/docs/practice-adoption.md).

## Decision

Treat a foreign-language interface as a trust and ABI boundary. Keep the translation small and close to the foreign declaration; expose a safe Rust wrapper only when its implementation can establish every required safety condition. Otherwise retain a documented unsafe caller obligation. Safe callers must not be able to trigger undefined behavior through valid wrapper inputs.

## Risk

Invalid references, mismatched ABI, wrong allocator, retained callbacks, or incompatible unwinding can cause UB across languages.

## Boundary contract

- Use an explicit ABI and only types whose layout is specified for that ABI. Use portable C aliases for platform-dependent C types.
- Check representable facts such as permitted nulls, lengths, tags, and alignment before creating constrained Rust values. An address check, `as_ref`, or `as_mut` cannot establish allocation liveness, provenance, initialization, accessible extent, lifetime, or aliasing. Establish those facts through a trusted foreign contract, owned allocation/registered handle, or explicit unsafe precondition; isolate hostile code when that trust is unavailable.
- Model foreign opaque objects as opaque pointers in the ABI and as owned or borrowed Rust wrappers with one documented destroy path. State which side allocates, frees, retains, and may use each value.
- Do not transfer Rust types with unspecified layout, Rust-managed destruction, or invalid bit patterns across the boundary. Use ABI data-transfer objects and convert at the boundary.
- Keep generated bindings in the low-level layer. Generated declarations are not a safe API; review generator configuration and expose only the validated wrapper.
- Default to explicit status/error translation across a non-unwind ABI. An intentionally unwind-capable interface uses a `*-unwind` ABI (for example `extern "C-unwind"`) with a documented cross-language exception/destructor contract. A Rust panic leaving a non-unwind `extern "C"` function aborts the process. `catch_unwind` catches only unwinding panics, not aborts; catching a foreign exception with it either aborts or returns an opaque `Err`, and which occurs is unspecified. It does not restore or guarantee application state.
- Edition 2024: declare imports in `unsafe extern "ABI" {}` blocks and write export attributes as `#[unsafe(no_mangle)]`/`#[unsafe(export_name = ...)]`. Local rule: mark a foreign item `safe` only when every call with any type-valid arguments is sound; otherwise leave it unsafe and wrap it.

## Review workflow

1. Write the foreign signature and ownership table before the wrapper: each parameter, return value, callback, and handle has an allocator, owner, valid duration, nullability rule, and thread rule.
2. Match the ABI declaration to the foreign header or specification, including calling convention, layout, width, and alignment.
3. For every inbound representation, separate checkable facts from trusted safety preconditions before constructing a reference, enum, function pointer, or owned value. Never attempt to validate an arbitrary pointer by dereferencing it.
4. Implement the low-level call in one small unsafe site adjacent to those checks. Convert foreign errors to a Rust result after the call.
5. Exercise the real foreign adapter for supported use, safely rejectable invalid representations, ownership transfer, cleanup, and callback deregistration/threading. Tests must not invoke undefined behavior merely to test rejection of an unsafe precondition. Where the project has a validated sanitizer lane for the native boundary, use it (local choice); use Miri for supported Rust-side models, since arbitrary native calls may be unavailable there.

## Review questions

- What prevents a caller-controlled pointer, length, tag, callback, or status value from becoming an invalid Rust value?
- Who owns the returned or passed handle at every exit path, including failure and cancellation?
- Does any path leak Rust panic/unwind behavior, `Drop` assumptions, or Rust layout into foreign code?
- Is the low-level binding separately identifiable and is the safe wrapper the default consumer API?
- Are platform-specific C widths represented by portable aliases or generated for each target?

## Enforcement and consumers

Coding agents provide the ABI declaration, ownership table, checkable facts, trusted preconditions, and unwind policy before adding FFI. Reviewers inspect exposed foreign declarations, reference conversions, and public safe wrappers against that contract. These are review questions; a raw-pointer or extern declaration alone does not establish a defect.

## Exceptions

Retain an unsafe interface where a safe implementation cannot establish obligations. Intentionally supported unwinding requires a compatible ABI and verified lifecycle; hostile pointers require isolation rather than pretend validation.

## Freshness

Revalidate when the supported compiler/tool/library, platform, exposure, data representation, or adopted contract changes. Re-run relevant evidence and review any exception with its owner; dated examples and measurements are not continuing guarantees.

## Evidence

- [C/transparent/packed representations; layout versus ABI](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/rust-reference-layout.md)
- [validity, pointer spans, aliasing, ABI and unwinding](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/rust-reference-undefined-behavior.md)
- [buffer wrappers, ownership, asynchronous callbacks and unwinding](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/rustonomicon-ffi.md)
- [institutional wrapper guidance; explicit pointer/unwind qualifications](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/anssi-rust-ffi.md)
- [foreign-call support limits](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/miri.md)
- [unsafe extern blocks, item safety qualifiers and unsafe attributes](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/rust-reference-unsafe-keyword.md)
- [2024 `unsafe extern`, `safe` items and `#[unsafe(...)]` export attributes](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/rust-edition-guide-2024.md)
- [`catch_unwind` scope: unwinding panics only; foreign exceptions abort or yield an opaque error](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/std-panic-catch-unwind.md)
