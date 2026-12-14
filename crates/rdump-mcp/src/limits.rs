//! Server-side ceilings on the output limits MCP clients may request.
//!
//! Unset limits use rdump's defaults (`rdump::request::DEFAULT_*`); this module
//! only caps what clients ask for.

use crate::types::{LimitValue, Limits};

/// Server-side ceiling on result items per response, applied even when a client asks
/// for `null` (unlimited); larger result sets are paged with continuation tokens.
pub const SERVER_MAX_RESULTS: usize = 10_000;
/// Server-side ceiling on matches reported per file.
pub const SERVER_MAX_MATCHES_PER_FILE: usize = 10_000;
/// Server-side ceiling on content bytes per file (rdump never loads files over 10 MiB).
pub const SERVER_MAX_BYTES_PER_FILE: usize = 10 * 1024 * 1024;
/// Server-side ceiling on raw content bytes per response. It counts content before
/// JSON escaping and the text rendering, so a response can still serialize larger
/// than the 10 MiB stdio message limit (control characters escape to six bytes);
/// the stdio transport replaces any such response with an error naming the limit.
pub const SERVER_MAX_TOTAL_BYTES: usize = 8 * 1024 * 1024;
/// Server-side ceiling on estimated tokens of result text per response: the token
/// estimate of [`SERVER_MAX_TOTAL_BYTES`] (`bytes_div_4`), so a `null` token budget is
/// never looser than the byte ceiling.
pub const SERVER_MAX_TOTAL_TOKENS: usize = SERVER_MAX_TOTAL_BYTES.div_ceil(4);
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
        max_total_tokens: cap_limit(limits.max_total_tokens, SERVER_MAX_TOTAL_TOKENS),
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
            max_total_tokens: LimitValue::Unset,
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

    /// A `null` token budget means the server maximum, like every other limit; a token
    /// ceiling looser than the byte ceiling would never bind, so it is the byte ceiling's
    /// estimate.
    #[test]
    fn cap_limits_bounds_the_token_budget() {
        let capped = |requested| {
            cap_limits(Some(Limits {
                max_total_tokens: requested,
                ..Limits::default()
            }))
            .expect("limits stay present")
            .max_total_tokens
        };
        assert_eq!(
            capped(LimitValue::Unlimited),
            LimitValue::Value(SERVER_MAX_TOTAL_TOKENS)
        );
        assert_eq!(
            capped(LimitValue::Value(usize::MAX)),
            LimitValue::Value(SERVER_MAX_TOTAL_TOKENS)
        );
        assert_eq!(capped(LimitValue::Value(4_000)), LimitValue::Value(4_000));
        assert_eq!(capped(LimitValue::Unset), LimitValue::Unset);
        assert_eq!(
            SERVER_MAX_TOTAL_TOKENS,
            rdump::tokens::estimate_tokens_for_len(SERVER_MAX_TOTAL_BYTES)
        );
    }

    #[test]
    fn rdump_defaults_used_for_unset_limits_are_within_the_ceilings() {
        use rdump::request::{
            DEFAULT_MAX_BYTES_PER_FILE, DEFAULT_MAX_ERRORS, DEFAULT_MAX_MATCH_BYTES,
            DEFAULT_MAX_MATCHES_PER_FILE, DEFAULT_MAX_RESULTS, DEFAULT_MAX_SNIPPET_BYTES,
            DEFAULT_MAX_TOTAL_BYTES,
        };
        let pairs = [
            (DEFAULT_MAX_RESULTS, SERVER_MAX_RESULTS),
            (DEFAULT_MAX_MATCHES_PER_FILE, SERVER_MAX_MATCHES_PER_FILE),
            (DEFAULT_MAX_BYTES_PER_FILE, SERVER_MAX_BYTES_PER_FILE),
            (DEFAULT_MAX_TOTAL_BYTES, SERVER_MAX_TOTAL_BYTES),
            (DEFAULT_MAX_MATCH_BYTES, SERVER_MAX_MATCH_BYTES),
            (DEFAULT_MAX_SNIPPET_BYTES, SERVER_MAX_SNIPPET_BYTES),
            (DEFAULT_MAX_ERRORS, SERVER_MAX_ERRORS),
        ];
        for (default, ceiling) in pairs {
            assert!(
                default <= ceiling,
                "default {default} exceeds ceiling {ceiling}"
            );
        }
    }
}
