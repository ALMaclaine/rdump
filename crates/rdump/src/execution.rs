//! Process-wide search execution policy and cooperative cancellation primitives.

use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// Concurrency and cancellation settings shared by all searches in the process.
///
/// Each field is read once from the environment and cached for the process lifetime.
/// Only positive integers are accepted (anything else falls back to the default), and
/// values above 1,048,576 are lowered to it: Tokio panics on a semaphore or channel past
/// its own maximum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchExecutionPolicy {
    /// Maximum searches run concurrently by the async API
    /// (`RDUMP_MAX_CONCURRENT_SEARCHES`; default: available parallelism, or 4).
    pub max_concurrent_searches: usize,
    /// Bounded result-channel capacity for async streams
    /// (`RDUMP_SEARCH_CHANNEL_CAPACITY` or `RDUMP_ASYNC_CHANNEL_CAPACITY`; default 100).
    pub async_channel_capacity: usize,
    /// Candidates between the engine's cancellation checks
    /// (`RDUMP_CANCEL_CHECK_INTERVAL`; default 1, every candidate). Semantic parsing and
    /// querying inside a file check the token whatever this says.
    pub cancellation_check_interval: usize,
}

impl Default for SearchExecutionPolicy {
    fn default() -> Self {
        Self {
            max_concurrent_searches: parse_positive_env("RDUMP_MAX_CONCURRENT_SEARCHES")
                .unwrap_or_else(default_parallelism),
            async_channel_capacity: parse_positive_env("RDUMP_SEARCH_CHANNEL_CAPACITY")
                .or_else(|| parse_positive_env("RDUMP_ASYNC_CHANNEL_CAPACITY"))
                .unwrap_or(100),
            cancellation_check_interval: parse_positive_env("RDUMP_CANCEL_CHECK_INTERVAL")
                .unwrap_or(1),
        }
    }
}

/// Shared, clonable flag used to request cooperative cancellation of a search.
///
/// Clones observe the same flag. Cancellation is one-way. The engine checks it during
/// discovery, before each candidate file (see
/// [`SearchExecutionPolicy::cancellation_check_interval`]), and during semantic parsing and
/// querying; other work already in progress for a file (reading it, `contains:` and
/// `matches:` scans, bounded by the file size limit) finishes first.
#[derive(Debug, Clone, Default)]
pub struct SearchCancellationToken {
    inner: Arc<AtomicBool>,
}

impl SearchCancellationToken {
    /// Creates a token that is not cancelled.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests cancellation for every clone of this token.
    pub fn cancel(&self) {
        self.inner.store(true, Ordering::SeqCst);
    }

    /// Returns `true` once [`Self::cancel`] has been called on any clone.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.inner.load(Ordering::SeqCst)
    }
}

/// Guard that cancels its token when dropped unless [`Self::disarm`] was called.
///
/// Useful for tying a search's lifetime to a caller scope (e.g. a dropped future).
#[derive(Debug)]
pub struct CancelOnDrop {
    token: SearchCancellationToken,
    armed: bool,
}

impl CancelOnDrop {
    /// Creates an armed guard for `token`.
    #[must_use]
    pub fn new(token: SearchCancellationToken) -> Self {
        Self { token, armed: true }
    }

    /// Prevents the guard from cancelling its token on drop.
    pub fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if self.armed {
            self.token.cancel();
        }
    }
}

static EXECUTION_POLICY: LazyLock<SearchExecutionPolicy> =
    LazyLock::new(SearchExecutionPolicy::default);

/// Returns the process-wide execution policy (read from the environment on first use).
#[must_use]
pub fn search_execution_policy() -> SearchExecutionPolicy {
    *EXECUTION_POLICY
}

/// Returns [`SearchExecutionPolicy::max_concurrent_searches`] for this process.
#[must_use]
pub fn default_max_concurrent_searches() -> usize {
    EXECUTION_POLICY.max_concurrent_searches
}

/// Largest value any `SearchExecutionPolicy` field takes from the environment.
///
/// The async API builds a Tokio semaphore and bounded channel from these values, and
/// Tokio panics above its own maximum (`usize::MAX >> 3` permits), so a larger setting
/// would make every async search panic. It is far above any useful concurrency or
/// channel depth.
const MAX_EXECUTION_POLICY_VALUE: usize = 1 << 20;

fn parse_positive_env(key: &str) -> Option<usize> {
    parse_positive_value(std::env::var(key).ok().as_deref())
}

/// A positive policy value: surrounding whitespace is ignored, as `rdump-mcp` validates these
/// variables at startup; `None` when unset, zero, or invalid. Capped at
/// [`MAX_EXECUTION_POLICY_VALUE`].
fn parse_positive_value(value: Option<&str>) -> Option<usize> {
    value
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| *value > 0)
        .map(|value| value.min(MAX_EXECUTION_POLICY_VALUE))
}

fn default_parallelism() -> usize {
    std::thread::available_parallelism()
        .map(|value| value.get())
        .unwrap_or(4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_token_defaults_to_not_cancelled() {
        let token = SearchCancellationToken::new();
        assert!(!token.is_cancelled(), "new token starts uncancelled");
        token.cancel();
        assert!(token.is_cancelled(), "cancel is observed");
    }

    /// Seventh-pass audit: `rdump-mcp` validated ` 3` at startup (it trims), but this reader
    /// did not trim, so the value silently meant the default.
    #[test]
    fn policy_values_ignore_surrounding_whitespace() {
        assert_eq!(parse_positive_value(Some(" 3")), Some(3), "leading space");
        assert_eq!(parse_positive_value(Some("7 ")), Some(7), "trailing space");
        assert_eq!(parse_positive_value(Some("0")), None, "zero means unset");
        assert_eq!(
            parse_positive_value(Some("8x")),
            None,
            "invalid means unset"
        );
        assert_eq!(
            parse_positive_value(Some("99999999999")),
            Some(MAX_EXECUTION_POLICY_VALUE),
            "capped"
        );
    }

    #[test]
    fn search_execution_policy_has_positive_values() {
        let policy = search_execution_policy();
        assert!(
            policy.max_concurrent_searches > 0,
            "concurrency is positive"
        );
        assert!(
            policy.async_channel_capacity > 0,
            "channel capacity is positive"
        );
        assert!(
            policy.cancellation_check_interval > 0,
            "check interval is positive"
        );
    }
}
