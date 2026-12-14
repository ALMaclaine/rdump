//! Process-wide bound on the source bytes whose syntax trees are held at once.
//!
//! Tree-sitter needs far more memory than the source it parses: about 90 bytes per source byte
//! for ordinary minified JavaScript and up to about 450 for bracket-dense input (10 MiB of
//! source peaked at 4.6 GB). Each file is capped at [`MAX_FILE_SIZE`], but concurrent searches
//! (the MCP server runs one per available CPU by default, and library callers may run any
//! number) multiplied that per-file peak: four concurrent searches of a 10 MiB JavaScript file
//! peaked at 3.5 GB. Rust-OE INPUT-1 asks for limits before materialization, so every parse
//! takes a [`ParsePermit`] weighted by its source length from one gate whose capacity is
//! [`MAX_CONCURRENT_PARSE_BYTES`], and holds it for as long as the tree is cached.
//!
//! Permits are granted in arrival order (a large file is not starved by a stream of small
//! ones). A request larger than the capacity runs alone. A waiter gives up when its deadline
//! passes, which the caller reports like a parse stopped by its budget, or when its search is
//! cancelled (checked at least every [`POLL`]); otherwise it waits for the parses ahead of it,
//! which are themselves bounded by the file size limit and stop when their own search is
//! cancelled.
//!
//! A thread that already holds a permit (for example a caller keeping two [`FileContext`]s
//! with cached trees) is admitted at once instead of waiting: it would otherwise wait for
//! capacity only it can release, or, with another such thread, for each other, forever.
//!
//! [`FileContext`]: crate::evaluator::FileContext

use std::collections::{BTreeSet, HashMap};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use crate::SearchCancellationToken;
use crate::limits::MAX_FILE_SIZE;

/// Source bytes whose syntax trees may be held at once, across every search in the process.
///
/// Equal to the per-file limit: one maximum-size file at a time, or any mix of smaller files
/// that fits (a proposed default; see `docs/rust-oe-decisions.md`).
pub(crate) const MAX_CONCURRENT_PARSE_BYTES: u64 = MAX_FILE_SIZE;

/// Longest single wait between deadline checks (wake-ups normally come from releases).
const POLL: Duration = Duration::from_millis(100);

#[derive(Debug, Default)]
struct GateState {
    in_use: u64,
    next_ticket: u64,
    serving: u64,
    abandoned: BTreeSet<u64>,
    /// Permits held, by the thread that acquired them.
    holders: HashMap<ThreadId, usize>,
    #[cfg(test)]
    peak_in_use: u64,
}

impl GateState {
    /// Moves `serving` past tickets whose waiters gave up.
    fn skip_abandoned(&mut self) {
        while self.abandoned.remove(&self.serving) {
            self.serving += 1;
        }
    }
}

/// A FIFO counting gate over source bytes.
#[derive(Debug)]
pub(crate) struct ParseGate {
    capacity: u64,
    state: Mutex<GateState>,
    changed: Condvar,
}

/// Holds `weight` bytes of the gate until dropped.
#[derive(Debug)]
pub(crate) struct ParsePermit {
    gate: &'static ParseGate,
    weight: u64,
    holder: ThreadId,
}

impl Drop for ParsePermit {
    fn drop(&mut self) {
        let mut state = self.gate.lock();
        state.in_use = state.in_use.saturating_sub(self.weight);
        if let Some(count) = state.holders.get_mut(&self.holder) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                let _released = state.holders.remove(&self.holder);
            }
        }
        drop(state);
        self.gate.changed.notify_all();
    }
}

impl ParseGate {
    pub(crate) fn new(capacity: u64) -> Self {
        Self {
            capacity,
            state: Mutex::new(GateState {
                in_use: 0,
                next_ticket: 0,
                serving: 0,
                abandoned: BTreeSet::new(),
                holders: HashMap::new(),
                #[cfg(test)]
                peak_in_use: 0,
            }),
            changed: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, GateState> {
        // A panic while holding this lock leaves the counters consistent (every update is a
        // single assignment), so a poisoned lock is still usable.
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Waits for `weight` bytes of capacity, in arrival order.
    ///
    /// Returns `None` if `deadline` passes first. A thread that already holds a permit is
    /// admitted at once (waiting could only end when it released its own permits).
    #[cfg(test)]
    pub(crate) fn acquire(
        &'static self,
        weight: u64,
        deadline: Option<Instant>,
    ) -> Option<ParsePermit> {
        self.acquire_unless_cancelled(weight, deadline, None)
    }

    /// [`acquire`](Self::acquire) that also gives up once `cancellation` is cancelled, so a
    /// cancelled search does not keep waiting (and keep its search slot) behind other parses.
    pub(crate) fn acquire_unless_cancelled(
        &'static self,
        weight: u64,
        deadline: Option<Instant>,
        cancellation: Option<&SearchCancellationToken>,
    ) -> Option<ParsePermit> {
        let cancelled = || cancellation.is_some_and(SearchCancellationToken::is_cancelled);
        let holder = std::thread::current().id();
        let mut state = self.lock();
        if state.holders.contains_key(&holder) {
            state.in_use = state.in_use.saturating_add(weight);
            return Some(Self::grant(&mut state, self, weight, holder));
        }
        let ticket = state.next_ticket;
        state.next_ticket += 1;
        loop {
            if self.try_admit(&mut state, ticket, weight) {
                let permit = Self::grant(&mut state, self, weight, holder);
                drop(state);
                // The next ticket may fit alongside this one.
                self.changed.notify_all();
                return Some(permit);
            }
            let now = Instant::now();
            if deadline.is_some_and(|deadline| now >= deadline) || cancelled() {
                Self::abandon(&mut state, ticket);
                drop(state);
                self.changed.notify_all();
                return None;
            }
            let wait = deadline.map_or(POLL, |deadline| (deadline - now).min(POLL));
            state = self
                .changed
                .wait_timeout(state, wait)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }

    /// Records `holder` as holding one more permit of `weight` bytes (already counted in use).
    fn grant(
        state: &mut GateState,
        gate: &'static Self,
        weight: u64,
        holder: ThreadId,
    ) -> ParsePermit {
        *state.holders.entry(holder).or_insert(0) += 1;
        #[cfg(test)]
        {
            state.peak_in_use = state.peak_in_use.max(state.in_use);
        }
        ParsePermit {
            gate,
            weight,
            holder,
        }
    }

    /// Admits `ticket` if it is next in line and its weight fits (an empty gate admits any).
    fn try_admit(&self, state: &mut GateState, ticket: u64, weight: u64) -> bool {
        let fits = state.in_use == 0 || state.in_use.saturating_add(weight) <= self.capacity;
        if state.serving != ticket || !fits {
            return false;
        }
        state.in_use = state.in_use.saturating_add(weight);
        state.serving += 1;
        state.skip_abandoned();
        true
    }

    /// Gives up `ticket`'s turn: skipped now if it is being served, otherwise when reached.
    fn abandon(state: &mut GateState, ticket: u64) {
        if state.serving == ticket {
            state.serving += 1;
            state.skip_abandoned();
        } else {
            let _new = state.abandoned.insert(ticket);
        }
    }

    #[cfg(test)]
    fn peak_in_use(&self) -> u64 {
        self.lock().peak_in_use
    }

    #[cfg(test)]
    fn reset_peak(&self) {
        let mut state = self.lock();
        state.peak_in_use = state.in_use;
    }
}

/// The gate shared by every search in the process.
pub(crate) fn global() -> &'static ParseGate {
    static GATE: OnceLock<ParseGate> = OnceLock::new();
    GATE.get_or_init(|| ParseGate::new(MAX_CONCURRENT_PARSE_BYTES))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaked(capacity: u64) -> &'static ParseGate {
        Box::leak(Box::new(ParseGate::new(capacity)))
    }

    fn soon(millis: u64) -> Option<Instant> {
        Some(Instant::now() + Duration::from_millis(millis))
    }

    /// Acquires on a new thread (a thread holding a permit is admitted without waiting).
    fn elsewhere(
        gate: &'static ParseGate,
        weight: u64,
        deadline: Option<Instant>,
    ) -> Option<ParsePermit> {
        std::thread::spawn(move || gate.acquire(weight, deadline))
            .join()
            .expect("join")
    }

    #[test]
    fn permits_that_fit_are_held_together_and_released_on_drop() {
        let gate = leaked(10);
        let first = elsewhere(gate, 4, None).expect("fits");
        let second = elsewhere(gate, 6, None).expect("fits beside the first");
        assert!(elsewhere(gate, 1, soon(30)).is_none(), "the gate is full");
        drop(first);
        let third = elsewhere(gate, 4, soon(1_000)).expect("released capacity is reused");
        assert_eq!(gate.peak_in_use(), 10);
        drop((second, third));
        assert_eq!(gate.lock().in_use, 0);
    }

    #[test]
    fn a_request_larger_than_the_capacity_runs_alone() {
        let gate = leaked(10);
        let big = elsewhere(gate, 25, None).expect("an empty gate admits any size");
        assert!(elsewhere(gate, 1, soon(30)).is_none());
        drop(big);
        assert!(elsewhere(gate, 1, soon(1_000)).is_some());
    }

    #[test]
    fn waiters_are_served_in_arrival_order_and_abandoned_tickets_are_skipped() {
        let gate = leaked(10);
        let holder = elsewhere(gate, 8, None).expect("fits");
        // Ticket 1 (needs 5) cannot fit; ticket 2 (needs 1) would fit but must not pass it.
        let large = std::thread::spawn(move || gate.acquire(5, soon(2_000)).map(|_permit| ()));
        while gate.lock().next_ticket < 2 {
            std::thread::yield_now();
        }
        assert!(
            elsewhere(gate, 1, soon(50)).is_none(),
            "a later small request does not overtake the waiting large one"
        );
        drop(holder);
        assert!(
            large.join().expect("join").is_some(),
            "the large request ran"
        );
        // Ticket 2, abandoned above, no longer blocks the queue.
        assert!(elsewhere(gate, 10, soon(1_000)).is_some());
    }

    /// Eighth-pass audit: a thread holding a permit (a caller keeping one `FileContext`'s
    /// tree while parsing another) waited for capacity only it could release, forever when it
    /// had no deadline. It is now admitted at once.
    #[test]
    fn a_thread_holding_a_permit_is_not_made_to_wait_for_itself() {
        let gate = leaked(10);
        let first = gate.acquire(8, None).expect("fits");
        let second = gate
            .acquire(5, soon(200))
            .expect("the holder is admitted instead of waiting on its own permit");
        drop((first, second));
        assert_eq!(gate.lock().in_use, 0);
        assert!(gate.lock().holders.is_empty(), "holders are released");
        // Another thread, holding nothing, still waits its turn.
        let holder = gate.acquire(8, None).expect("fits");
        assert!(
            elsewhere(gate, 5, soon(50)).is_none(),
            "a non-holder still waits"
        );
        drop(holder);
    }

    #[test]
    fn a_waiter_past_its_deadline_gives_up_and_frees_its_turn() {
        let gate = leaked(4);
        let holder = elsewhere(gate, 4, None).expect("fits");
        let started = Instant::now();
        assert!(elsewhere(gate, 4, soon(80)).is_none());
        assert!(started.elapsed() >= Duration::from_millis(80));
        drop(holder);
        assert!(
            elsewhere(gate, 4, soon(1_000)).is_some(),
            "the queue moved on"
        );
    }

    /// Eighth-pass audit: a waiter only watched its deadline, so a cancelled MCP search kept
    /// waiting behind other parses (and kept its search slot) until the gate freed up.
    #[test]
    fn a_waiter_whose_search_is_cancelled_gives_up() {
        let gate = leaked(4);
        let holder = gate.acquire(4, None).expect("fits");
        let token = SearchCancellationToken::new();
        let waiter_token = token.clone();
        let waiter = std::thread::spawn(move || {
            let started = Instant::now();
            let permit = gate.acquire_unless_cancelled(4, None, Some(&waiter_token));
            (permit.is_none(), started.elapsed())
        });
        std::thread::sleep(Duration::from_millis(50));
        token.cancel();
        // Without the cancellation check the waiter is admitted only when this releases.
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            drop(holder);
        });
        let (gave_up, waited) = waiter.join().expect("join");
        assert!(gave_up, "a cancelled waiter gets no permit");
        assert!(
            waited < Duration::from_secs(2),
            "the waiter stopped soon after cancellation ({waited:?})"
        );
        releaser.join().expect("join releaser");
        assert!(gate.acquire(4, soon(1_000)).is_some(), "the queue moved on");
    }

    /// Concurrent parses through [`crate::evaluator::FileContext`] never hold more than the
    /// gate's capacity of source bytes at once. Two 6 MiB files would hold 12 MiB together.
    #[test]
    fn concurrent_file_parses_stay_within_the_gate() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = "var a = [1, 2, 3];\n".repeat(6 * 1024 * 1024 / 19);
        let paths: Vec<_> = (0..2)
            .map(|index| {
                let path = dir.path().join(format!("f{index}.js"));
                std::fs::write(&path, &source).expect("write");
                path
            })
            .collect();
        global().reset_peak();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(paths.len()));
        let workers: Vec<_> = paths
            .into_iter()
            .map(|path| {
                let root = dir.path().to_path_buf();
                let barrier = std::sync::Arc::clone(&barrier);
                std::thread::spawn(move || {
                    let mut context = crate::evaluator::FileContext::new(path, root);
                    let language: tree_sitter::Language = tree_sitter_javascript::LANGUAGE.into();
                    let _leader = barrier.wait();
                    context.get_tree("javascript", language).map(|_tree| ())
                })
            })
            .collect();
        for worker in workers {
            worker.join().expect("join").expect("parse");
        }
        let peak = global().peak_in_use();
        assert!(
            peak <= MAX_CONCURRENT_PARSE_BYTES,
            "{peak} source bytes held at once (capacity {MAX_CONCURRENT_PARSE_BYTES})"
        );
        assert!(peak > 0, "the parses went through the gate");
    }
}
