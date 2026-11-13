# Tokio performance diagnosis and design

## Applicability and authority

- **Scope:** A Tokio service with measured elevated tail latency, throughput loss, execution stalls, saturation, or unpredictable production behavior.
- **Authority:** Rust-OE local engineering guidance; the evidence sections identify upstream contracts and bounded experience.
- **Owner:** accountable: runtime/service maintainer; consulted: performance/SLO owner. The consuming project names the responsible person/team before enforcement.
- **Reviewed:** 2026-10-20 (UTC). Version assumptions follow the named sources and the supported project toolchain/platform.
- **Adoption:** [Common ownership, exceptions, consumer, and verification contract](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/docs/practice-adoption.md).

## Decision

Treat Tokio performance as a measured end-to-end behavior. Optimize a specific service objective only after correlating application latency/throughput with Tokio runtime and host scheduling evidence. Prefer bounded concurrency, short non-blocking critical sections, and measured batching/fairness trade-offs over blanket `spawn`, `spawn_blocking`, lock, or yield rules.

## Risks defended

- a ready task waits behind executor or OS scheduling delay;
- one pipeline or immediately-ready loop monopolizes a worker and inflates unrelated request latency;
- unbounded fan-out overloads a downstream dependency;
- high-rate blocking-pool submission or a contended lock stalls workers;
- CPU contention from application or host threads is misdiagnosed as an async-runtime defect; and
- costly runtime isolation is deployed without evidence.

## Diagnose before changing

Follow the [measurement model](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/practices/performance-observability.md#measurement-model) and [diagnostic sequence](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/practices/performance-observability.md#diagnostic-sequence); for Tokio, add:

- Correlate the degraded observable with runtime data and record the Tokio version. Where enabled, collect worker busy time, local/global queue depth, blocking queue depth, task count, poll-time distribution, schedule-latency distribution, forced-yield count, remote schedules, and steal/overflow counters from Tokio [`RuntimeMetrics`](https://docs.rs/tokio/latest/tokio/runtime/struct.RuntimeMetrics.html).

## Design and remediation patterns

### Fairness versus batching

Tokio's cooperative budget makes participating Tokio operations (the documentation names channel receives, sockets, and semaphores as examples) return `Pending` once exhausted, forcing the task to yield. A loop over non-Tokio sources, `tokio::task::unconstrained` futures, or long CPU work between budgeted operations can still process a large pipeline without yielding, increasing tail latency for unrelated work. Bound the consecutive immediately-ready operations or yield at a measured batching boundary. Compare tail latency and throughput before retaining the change.

Do not add `yield_now` mechanically. Tokio's fairness guarantee assumes bounded task count and bounded poll duration; an unnecessary yield adds scheduling overhead without proving it improves the objective.

### Blocking and task granularity

Batch related blocking or filesystem work when profiling shows submission overhead matters. Use `spawn_blocking` only for bounded operations that eventually finish; once started, they are not abortable, so their cancellation and shutdown behavior is part of the operation's contract. Use a bounded CPU executor for sustained CPU work, and give an indefinite blocking loop a dedicated thread or owner. Do not create standalone tasks for tiny units solely to obtain concurrency; task lifecycle and scheduling are work too.

### Shared state

Keep ordinary data critical sections short and synchronous; release blocking guards before suspension or potentially blocking I/O. An async mutex may intentionally guard an I/O resource across awaits when serialization is the required contract. Bound the operation, avoid dependency cycles/reentrant locking, and measure contention: async waiting does not remove serialization or guarantee deadlock freedom. A state-owning task with bounded commands is another design choice.

### Backpressure

Every fan-out path needs a resource-specific bound: connection, request, memory, CPU, queue, or provider quota. A `Semaphore`, bounded channel, or bounded worker set is sufficient when the bound is observable and matches the downstream capacity. Record how saturation is surfaced and how callers are shed, delayed, or retried.

### Runtime and host isolation

Only introduce multiple runtimes, CPU affinity, cgroups, thread priority, or spin waiting after traces demonstrate scheduling interference and the latency objective justifies reserved capacity. Tokio is not NUMA-aware; multi-runtime topology is an explicit workload/host decision, not a general default.

## Review questions

- What service objective regressed, and what trace or metric ties it to this code path?
- Can this loop make unbounded progress without yielding when inputs are already buffered—through non-Tokio sources, `unconstrained`, or long CPU work between budgeted operations?
- What caps this fan-out, and what happens at the cap?
- If a guard crosses awaiting or I/O, is it an appropriate async guard with intentional serialization, bounded work, and no cyclic dependency? Can a blocking guard be released earlier?
- Is `spawn_blocking` masking an unbounded workload or blocking-pool saturation, and can its started work be safely allowed to finish during shutdown?
- Does the proposed runtime topology solve measured host contention, and what capacity does it reserve?

## Enforcement and consumers

No lint or template default can prove Tokio performance. This record is a coding-agent and review-bot rule source: agents should ask for the objective and measurement before recommending runtime tuning; review bots should emit these as review questions, not failing static findings. Project runbooks should add the relevant metrics and tracing only where Tokio is a material runtime dependency.

## Exceptions

This guidance does not require instrumenting every Tokio application or replacing the default runtime configuration preemptively. Async guards can intentionally cross awaits for serialized I/O. Long-lived blocking loops can use owned threads; tuning/isolation needs representative workload evidence.

## Freshness

Revalidate when the supported compiler/tool/library, platform, exposure, data representation, or adopted contract changes. Re-run relevant evidence and review any exception with its owner; dated examples and measurements are not continuing guarantees.

## Evidence

- [fairness assumptions, runtime driving, scheduler/cooperative-budget interaction, implementation limits and NUMA](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/tokio-runtime.md)
- [feature/version-dependent metric availability and budget-yield counters](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/tokio-runtime-metrics.md)
- [cooperative budget, forced `Pending` on participating operations, and `unconstrained` opt-out](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/tokio-task-coop.md)
- [pool growth, nonabortable started work and shutdown](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/tokio-spawn-blocking.md)
- [short sync critical sections and legitimate async-mutex alternatives](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/tokio-shared-state.md)
- [workload diagnoses and heuristic limitations](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/dial9-tokio-performance.md)
- [cooperative polling, blocking and CPU executor choices](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/ryhl-async-what-is-blocking.md)
- [guard scope, async-lock limits and deadlock/dependency analysis](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/alice-ryhl-shared-mutable-state.md)
- [bounded send waits for capacity; unbounded is not a memory bound](https://gitlab.maclaine.io/alm/rust-oe/-/blob/19e4133c0461129b0f5fdb286abd7b87511242e2/sources/tokio-mpsc.md)
