# Tokio task actor design

## Applicability and authority

- **Scope:** A selected asynchronous command protocol around one owned stateful/I/O resource.
- **Authority:** Rust-OE local engineering guidance; the evidence sections identify upstream contracts and bounded experience.
- **Owner:** accountable: actor/protocol maintainer; consulted: shutdown supervisor owner. The consuming project names the responsible person/team before enforcement.
- **Reviewed:** 2026-10-20 (UTC). Version assumptions follow the named sources and the supported project toolchain/platform.
- **Adoption:** [Common ownership, exceptions, consumer, and verification contract](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/docs/practice-adoption.md).

## Decision

Use a Tokio task actor when one task should exclusively own a mutable, stateful, or I/O-backed resource and callers benefit from an explicit asynchronous command protocol. Define ownership, request/response outcomes, queue capacity, overload behavior, cancellation, and shutdown before adding the actor.

## Risk

Queues and detached task lifetimes can hide overload, cyclic waits, and dropped responses; retries after an ambiguous outcome can duplicate side effects.

## Not a default

Do not introduce an actor merely because a value is shared. For small low-contention synchronous state whose lock guard is never held across an `.await`, a `std::sync::Mutex` is usually simpler. An actor serializes access; it trades lock contention and direct coupling for a queue, protocol, and lifecycle that must be operated deliberately.

## Contract

- **Task:** owns the actor state and is the only code that mutates it.
- **Handle:** contains only the sending capability and exposes the permitted commands. Use distinct handles when different callers must have different authority.
- **Message:** an enum or equivalent command protocol. Requests that require a result carry a oneshot responder; fire-and-forget commands state their completion semantics explicitly.
- **Capacity:** a bounded `mpsc` channel unless an unbounded queue has a documented, independently bounded memory/production rate. Capacity is part of the service budget.
- **Lifecycle:** defines startup ownership, normal close, draining policy, cancellation behavior, supervisor responsibility, and the consumer-visible failure returned if the task exits.

## Design rules

### Creation and ownership

Create the channel, state, and task at the composition boundary; retain only command handles. Moving state does not itself make a future `Send + 'static`: owned structs can contain borrows or non-Send members. Check the chosen spawn API's bounds and the data retained across suspension. A local/scoped execution model requires its own lifecycle contract.

### Backpressure and overload

Bounded channel capacity applies backpressure: asynchronous `send` waits for capacity, while `try_send` reports immediate overload. Pick one observable policy per command class: wait within a deadline, reject with a typed overload result, coalesce/drop deliberately, or stop the connection/resource. Do not bury an unbounded producer behind an actor handle.

### Responses and caller cancellation

The caller holds the response receiver and the actor receives the responder. Caller timeout/drop does not undo an accepted operation or revoke external side effects; define whether queued work is skipped, completed, or compensated and how retries avoid duplicates. Distinguish full queues from closed channels and map each to the selected overload/stopped outcome. A failed reply send (the caller dropped its receiver) normally reflects caller cancellation, not an actor fault. A responder dropped without a reply surfaces to the caller as a receive error and indicates that the actor dropped the request, stopped, or panicked.

### Shutdown and cycles

Define close, rejection, draining, and supervisor/join behavior explicitly. Channel draining does not acknowledge successful business processing. Account for outstanding reservations using the selected channel API, and await task completion when the shutdown contract needs it. Avoid permanent strong-handle cycles and cyclic request/response or capacity waits, including self-requests. A shutdown signal resolves such a cycle only if every blocked state can observe it and release or reject pending work.

### I/O boundaries

Keep transport reader/writer tasks focused on I/O. Forward parsed commands to the domain actor and forward actor output to the writer. This isolates connection failure and backpressure from the resource's state-transition logic.

## Review questions

- Why does exclusive task ownership improve this resource over direct ownership or a low-contention mutex?
- What is the queue capacity derived from, and what caller-visible behavior occurs at capacity?
- Does each command state whether acceptance, processing, or response completion is being acknowledged?
- Can a cancelled requester, closed receiver, or actor crash be handled without panic or leaked work?
- Who owns every sender, and can any handle/channel cycle keep actors alive indefinitely?
- Is there a cycle of bounded sends that can leave all actors awaiting capacity?
- Does shutdown reject, drain, or abort pending commands, and is that behavior tested at the protocol boundary?

## Enforcement and consumers

Coding agents should not recommend actorization without naming the exclusive resource and the queue/lifecycle contract. Review bots can identify new unbounded `mpsc` command queues, actor handles without a defined closed-send error path, and bounded-send cycles as review questions; semantic ownership and capacity decisions require human evidence, not a failing lint. Service templates should not prescribe actors globally.

## Exceptions

Use direct ownership or short low-contention synchronization when simpler. Unbounded channels require an independent production/memory bound; local tasks need their own lifetime contract.

## Freshness

Revalidate when the supported compiler/tool/library, platform, exposure, data representation, or adopted contract changes. Re-run relevant evidence and review any exception with its owner; dated examples and measurements are not continuing guarantees.

## Evidence

- [exclusive resource, messages/oneshot, queue and lifecycle pattern](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/ryhl-actors-with-tokio.md)
- [bounded/unbounded variants, closed/drain behavior and permit-detail limits](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/tokio-mpsc.md)
- [receive error when the sender is dropped without sending; failed send when the receiver is dropped](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/tokio-oneshot.md)
- [mutex versus state-owning task](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/tokio-shared-state.md)
- [runtime lifecycle/fairness assumptions](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/tokio-runtime.md)
- [non-Send guards across `.await` and Send task diagnostics](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/alice-ryhl-shared-mutable-state.md)
