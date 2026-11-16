//! Token estimates for search results.
//!
//! Every count is an estimate made by [`estimate_tokens`], named
//! [`TOKEN_ESTIMATOR`] (`bytes_div_4`) in responses. It is cheap and needs no
//! tokenizer, so it is not an exact count for any model: code dense with symbols, or
//! non-ASCII text, usually needs more tokens than estimated.

pub use rdump_contracts::TOKEN_ESTIMATOR;

/// Estimated tokens of `text`: its UTF-8 length in bytes divided by four, rounded up.
///
/// The empty string is 0 tokens and any non-empty text is at least 1.
///
/// ```
/// assert_eq!(rdump::tokens::estimate_tokens(""), 0);
/// assert_eq!(rdump::tokens::estimate_tokens("fn"), 1);
/// assert_eq!(rdump::tokens::estimate_tokens("fn main() {}"), 3);
/// ```
#[must_use]
pub const fn estimate_tokens(text: &str) -> usize {
    estimate_tokens_for_len(text.len())
}

/// Estimated tokens of a text `len` bytes long; [`estimate_tokens`] without the text.
#[must_use]
pub const fn estimate_tokens_for_len(len: usize) -> usize {
    len.div_ceil(4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimate_rounds_bytes_up_to_whole_tokens() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("a"), 1);
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("abcde"), 2);
        assert_eq!(estimate_tokens(&"x".repeat(4_000)), 1_000);
    }

    #[test]
    fn estimate_counts_utf8_bytes_not_chars() {
        // Four two-byte characters are eight bytes, so two tokens, not one.
        assert_eq!(estimate_tokens("éééé"), 2);
        assert_eq!(estimate_tokens("😀"), 1);
    }

    #[test]
    fn estimator_name_is_stable() {
        assert_eq!(TOKEN_ESTIMATOR, "bytes_div_4");
    }
}
