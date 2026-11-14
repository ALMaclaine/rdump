//! Default output limits for MCP callers and their resolution to concrete values.

use crate::types::{LimitValue, Limits};

/// Default maximum number of result items (files) per response.
pub const DEFAULT_MAX_RESULTS: usize = 50;
/// Default maximum matches reported per file.
pub const DEFAULT_MAX_MATCHES_PER_FILE: usize = 20;
/// Default maximum bytes of content returned per file.
pub const DEFAULT_MAX_BYTES_PER_FILE: usize = 20_000;
/// Default maximum bytes of content returned per response.
pub const DEFAULT_MAX_TOTAL_BYTES: usize = 200_000;
/// Default maximum bytes of text returned per match.
pub const DEFAULT_MAX_MATCH_BYTES: usize = 200;
/// Default maximum bytes of text returned per snippet.
pub const DEFAULT_MAX_SNIPPET_BYTES: usize = 2_000;
/// Default maximum per-file errors recorded per response.
pub const DEFAULT_MAX_ERRORS: usize = 10;
/// Default context lines around matches in snippet output.
pub const DEFAULT_CONTEXT_LINES: usize = 2;

/// Concrete limits after applying defaults; `usize::MAX` means unlimited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedLimits {
    /// Maximum result items.
    pub max_results: usize,
    /// Maximum matches per file.
    pub max_matches_per_file: usize,
    /// Maximum content bytes per file.
    pub max_bytes_per_file: usize,
    /// Maximum content bytes per response.
    pub max_total_bytes: usize,
    /// Maximum text bytes per match.
    pub max_match_bytes: usize,
    /// Maximum text bytes per snippet.
    pub max_snippet_bytes: usize,
    /// Maximum per-file errors.
    pub max_errors: usize,
}

/// Resolves requested limits against the `DEFAULT_*` constants of this module.
pub fn resolve_limits(limits: Option<Limits>) -> ResolvedLimits {
    let limits = limits.unwrap_or_default();
    ResolvedLimits {
        max_results: resolve_limit(limits.max_results, DEFAULT_MAX_RESULTS),
        max_matches_per_file: resolve_limit(
            limits.max_matches_per_file,
            DEFAULT_MAX_MATCHES_PER_FILE,
        ),
        max_bytes_per_file: resolve_limit(limits.max_bytes_per_file, DEFAULT_MAX_BYTES_PER_FILE),
        max_total_bytes: resolve_limit(limits.max_total_bytes, DEFAULT_MAX_TOTAL_BYTES),
        max_match_bytes: resolve_limit(limits.max_match_bytes, DEFAULT_MAX_MATCH_BYTES),
        max_snippet_bytes: resolve_limit(limits.max_snippet_bytes, DEFAULT_MAX_SNIPPET_BYTES),
        max_errors: resolve_limit(limits.max_errors, DEFAULT_MAX_ERRORS),
    }
}

/// Server-side ceiling on result items per response, applied even when a client asks
/// for `null` (unlimited); larger result sets are paged with continuation tokens.
pub const SERVER_MAX_RESULTS: usize = 10_000;
/// Server-side ceiling on matches reported per file.
pub const SERVER_MAX_MATCHES_PER_FILE: usize = 10_000;
/// Server-side ceiling on content bytes per file (rdump never loads files over 10 MiB).
pub const SERVER_MAX_BYTES_PER_FILE: usize = 10 * 1024 * 1024;
/// Server-side ceiling on content bytes per response. Kept below the 10 MiB stdio
/// message limit so a single response stays deliverable to typical clients.
pub const SERVER_MAX_TOTAL_BYTES: usize = 8 * 1024 * 1024;
/// Server-side ceiling on text bytes per match.
pub const SERVER_MAX_MATCH_BYTES: usize = 64 * 1024;
/// Server-side ceiling on text bytes per snippet.
pub const SERVER_MAX_SNIPPET_BYTES: usize = 1024 * 1024;
/// Server-side ceiling on per-file errors reported.
pub const SERVER_MAX_ERRORS: usize = 1_000;

/// Applies the `SERVER_MAX_*` ceilings to client-requested limits (Rust-OE INPUT-1:
/// budgets are enforced at the ingress boundary, not delegated to the client).
///
/// `null` (unlimited) and values above a ceiling become the ceiling; unset limits keep
/// rdump's defaults, which are all below the ceilings.
#[must_use]
pub fn cap_limits(limits: Option<Limits>) -> Option<Limits> {
    let limits = limits?;
    Some(Limits {
        max_results: cap_limit(limits.max_results, SERVER_MAX_RESULTS),
        max_matches_per_file: cap_limit(limits.max_matches_per_file, SERVER_MAX_MATCHES_PER_FILE),
        max_bytes_per_file: cap_limit(limits.max_bytes_per_file, SERVER_MAX_BYTES_PER_FILE),
        max_total_bytes: cap_limit(limits.max_total_bytes, SERVER_MAX_TOTAL_BYTES),
        max_match_bytes: cap_limit(limits.max_match_bytes, SERVER_MAX_MATCH_BYTES),
        max_snippet_bytes: cap_limit(limits.max_snippet_bytes, SERVER_MAX_SNIPPET_BYTES),
        max_errors: cap_limit(limits.max_errors, SERVER_MAX_ERRORS),
    })
}

/// Caps one requested limit at `ceiling`; `Unset` stays unset.
#[must_use]
pub const fn cap_limit(value: LimitValue, ceiling: usize) -> LimitValue {
    match value {
        LimitValue::Unset => LimitValue::Unset,
        LimitValue::Unlimited => LimitValue::Value(ceiling),
        LimitValue::Value(requested) => LimitValue::Value(if requested < ceiling {
            requested
        } else {
            ceiling
        }),
    }
}

/// Resolves one limit: an explicit value is kept, `Unlimited` becomes
/// `usize::MAX`, and `Unset` becomes `default`.
pub fn resolve_limit(value: LimitValue, default: usize) -> usize {
    match value {
        LimitValue::Value(value) => value,
        LimitValue::Unlimited => usize::MAX,
        LimitValue::Unset => default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_limits_bounds_unlimited_and_oversized_requests() {
        let capped = cap_limits(Some(Limits {
            max_results: LimitValue::Unlimited,
            max_matches_per_file: LimitValue::Value(SERVER_MAX_MATCHES_PER_FILE),
            max_bytes_per_file: LimitValue::Value(SERVER_MAX_BYTES_PER_FILE + 1),
            max_total_bytes: LimitValue::Unlimited,
            max_match_bytes: LimitValue::Value(5),
            max_snippet_bytes: LimitValue::Unset,
            max_errors: LimitValue::Unlimited,
        }))
        .expect("limits stay present");
        assert_eq!(
            capped.max_results,
            LimitValue::Value(SERVER_MAX_RESULTS),
            "null → ceiling"
        );
        assert_eq!(
            capped.max_matches_per_file,
            LimitValue::Value(SERVER_MAX_MATCHES_PER_FILE),
            "a value at the ceiling is kept"
        );
        assert_eq!(
            capped.max_bytes_per_file,
            LimitValue::Value(SERVER_MAX_BYTES_PER_FILE),
            "one above the ceiling is capped"
        );
        assert_eq!(
            capped.max_total_bytes,
            LimitValue::Value(SERVER_MAX_TOTAL_BYTES),
            "null → ceiling"
        );
        assert_eq!(
            capped.max_match_bytes,
            LimitValue::Value(5),
            "small values are kept"
        );
        assert_eq!(
            capped.max_snippet_bytes,
            LimitValue::Unset,
            "unset keeps rdump defaults"
        );
        assert_eq!(cap_limits(None), None, "absent limits stay absent");
    }

    #[test]
    fn resolve_limits_defaults() {
        let resolved = resolve_limits(None);
        assert_eq!(resolved.max_results, DEFAULT_MAX_RESULTS);
        assert_eq!(resolved.max_matches_per_file, DEFAULT_MAX_MATCHES_PER_FILE);
        assert_eq!(resolved.max_bytes_per_file, DEFAULT_MAX_BYTES_PER_FILE);
        assert_eq!(resolved.max_total_bytes, DEFAULT_MAX_TOTAL_BYTES);
        assert_eq!(resolved.max_match_bytes, DEFAULT_MAX_MATCH_BYTES);
        assert_eq!(resolved.max_snippet_bytes, DEFAULT_MAX_SNIPPET_BYTES);
        assert_eq!(resolved.max_errors, DEFAULT_MAX_ERRORS);
    }

    #[test]
    fn resolve_limits_null_values_become_unlimited() {
        let limits = Limits {
            max_results: LimitValue::Unlimited,
            max_matches_per_file: LimitValue::Unlimited,
            max_bytes_per_file: LimitValue::Unlimited,
            max_total_bytes: LimitValue::Unlimited,
            max_match_bytes: LimitValue::Unlimited,
            max_snippet_bytes: LimitValue::Unlimited,
            max_errors: LimitValue::Unlimited,
        };
        let resolved = resolve_limits(Some(limits));
        assert_eq!(resolved.max_results, usize::MAX);
        assert_eq!(resolved.max_matches_per_file, usize::MAX);
        assert_eq!(resolved.max_bytes_per_file, usize::MAX);
        assert_eq!(resolved.max_total_bytes, usize::MAX);
        assert_eq!(resolved.max_match_bytes, usize::MAX);
        assert_eq!(resolved.max_snippet_bytes, usize::MAX);
        assert_eq!(resolved.max_errors, usize::MAX);
    }

    #[test]
    fn resolve_limits_zero_values_remain_zero() {
        let limits = Limits {
            max_results: LimitValue::Value(0),
            max_matches_per_file: LimitValue::Value(0),
            max_bytes_per_file: LimitValue::Value(0),
            max_total_bytes: LimitValue::Value(0),
            max_match_bytes: LimitValue::Value(0),
            max_snippet_bytes: LimitValue::Value(0),
            max_errors: LimitValue::Value(0),
        };
        let resolved = resolve_limits(Some(limits));
        assert_eq!(resolved.max_results, 0);
        assert_eq!(resolved.max_matches_per_file, 0);
        assert_eq!(resolved.max_bytes_per_file, 0);
        assert_eq!(resolved.max_total_bytes, 0);
        assert_eq!(resolved.max_match_bytes, 0);
        assert_eq!(resolved.max_snippet_bytes, 0);
        assert_eq!(resolved.max_errors, 0);
    }
}
