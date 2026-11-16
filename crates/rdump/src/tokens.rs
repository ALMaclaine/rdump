//! Token counts for search results.
//!
//! By default every count is an estimate made by [`estimate_tokens`], named
//! [`TOKEN_ESTIMATOR`] (`bytes_div_4`) in responses. It is cheap and needs no
//! tokenizer, so it is not an exact count for any model: code dense with symbols, or
//! non-ASCII text, usually needs more tokens than estimated.
//!
//! Builds with the `tokenizer` feature can count exactly with OpenAI's `o200k_base` BPE
//! encoding instead ([`TokenEstimatorKind::O200kBase`]). Select it with
//! [`TokenCounter::new`]; [`TokenCounter::available`] lists what this build includes.
//! The encoding (via `bpe-openai`) is linear in the text length, so a hostile file cannot
//! make counting quadratic: a 10 MiB file of random printable characters takes about half
//! a second. Its table is loaded the first time it is used (about 30 ms and 70 MB).

pub use rdump_contracts::{TOKEN_ESTIMATOR, TokenEstimatorKind};

use anyhow::Result;
use rdump_contracts::ErrorCode;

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

/// Counts tokens with one [`TokenEstimatorKind`]; cheap to copy.
///
/// ```
/// use rdump::tokens::{TokenCounter, TokenEstimatorKind};
///
/// let bytes = TokenCounter::new(TokenEstimatorKind::BytesDiv4)?;
/// assert_eq!(bytes.count("fn main() {}"), 3);
/// assert_eq!(bytes.name(), "bytes_div_4");
/// # Ok::<(), anyhow::Error>(())
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenCounter {
    kind: TokenEstimatorKind,
}

impl TokenCounter {
    /// The default counter: [`estimate_tokens`] (`bytes_div_4`).
    pub const BYTES: Self = Self {
        kind: TokenEstimatorKind::BytesDiv4,
    };

    /// A counter for `kind`.
    ///
    /// # Errors
    /// `kind` is not included in this build (see [`TokenCounter::available`]): an error
    /// classified as [`ErrorCode::InvalidRequest`] that names the `tokenizer` feature.
    pub fn new(kind: TokenEstimatorKind) -> Result<Self> {
        if Self::available().contains(&kind) {
            Ok(Self { kind })
        } else {
            Err(crate::request::classify_as(
                ErrorCode::InvalidRequest,
                anyhow::anyhow!(
                    "token estimator {} is not available in this build (rebuild rdump with the \
                     `tokenizer` feature, or use {TOKEN_ESTIMATOR})",
                    kind.as_str()
                ),
            ))
        }
    }

    /// The counter a request selects: [`TokenCounter::BYTES`] when it names none.
    ///
    /// # Errors
    /// As [`TokenCounter::new`].
    pub fn for_request(kind: Option<TokenEstimatorKind>) -> Result<Self> {
        kind.map_or(Ok(Self::BYTES), Self::new)
    }

    /// The counter whose [`name`](Self::name) is `name`, when this build includes it; how
    /// a renderer counts in the estimator a [`rdump_contracts::SearchResponse`] names.
    #[must_use]
    pub fn for_name(name: &str) -> Option<Self> {
        Self::available()
            .iter()
            .find(|kind| kind.as_str() == name)
            .map(|&kind| Self { kind })
    }

    /// Tokens of a rendered text plus `extra_bytes` of text that is not at hand, as an
    /// upper bound for budgets: `bytes_div_4` divides the total length by four; a real
    /// tokenizer counts `text` and charges each extra byte one token (every token covers
    /// at least one byte).
    #[must_use]
    pub fn count_with_extra_bytes(self, text: &[u8], extra_bytes: usize) -> usize {
        match self.kind {
            TokenEstimatorKind::BytesDiv4 => {
                estimate_tokens_for_len(text.len().saturating_add(extra_bytes))
            },
            TokenEstimatorKind::O200kBase | _ => self
                .count(&String::from_utf8_lossy(text))
                .saturating_add(extra_bytes),
        }
    }

    /// Every estimator this build includes; `bytes_div_4` is always first.
    #[must_use]
    pub const fn available() -> &'static [TokenEstimatorKind] {
        #[cfg(feature = "tokenizer")]
        {
            &[TokenEstimatorKind::BytesDiv4, TokenEstimatorKind::O200kBase]
        }
        #[cfg(not(feature = "tokenizer"))]
        {
            &[TokenEstimatorKind::BytesDiv4]
        }
    }

    /// Which estimator this counter uses.
    #[must_use]
    pub const fn kind(self) -> TokenEstimatorKind {
        self.kind
    }

    /// The estimator's wire name, as responses report it in `token_estimator`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        self.kind.as_str()
    }

    /// Tokens of `text` under this counter's estimator.
    #[must_use]
    pub fn count(self, text: &str) -> usize {
        match self.kind {
            #[cfg(feature = "tokenizer")]
            TokenEstimatorKind::O200kBase => bpe_openai::o200k_base().count(text),
            // Without the `tokenizer` feature `new` never builds an `O200kBase` counter.
            TokenEstimatorKind::BytesDiv4 | _ => estimate_tokens(text),
        }
    }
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
        assert_eq!(TokenCounter::BYTES.name(), TOKEN_ESTIMATOR);
        assert_eq!(TokenEstimatorKind::O200kBase.as_str(), "o200k_base");
    }

    #[test]
    fn a_request_without_an_estimator_counts_bytes() {
        let counter = TokenCounter::for_request(None).unwrap();
        assert_eq!(counter, TokenCounter::BYTES);
        assert_eq!(counter.count("abcde"), 2);
        assert_eq!(
            TokenCounter::available().first(),
            Some(&TokenEstimatorKind::BytesDiv4)
        );
    }

    #[cfg(not(feature = "tokenizer"))]
    #[test]
    fn o200k_without_the_tokenizer_feature_is_an_invalid_request() {
        let err = TokenCounter::new(TokenEstimatorKind::O200kBase).unwrap_err();
        assert_eq!(
            crate::request::classify_error(&err).code,
            ErrorCode::InvalidRequest
        );
        assert!(err.to_string().contains("`tokenizer` feature"), "{err}");
        assert_eq!(TokenCounter::available(), &[TokenEstimatorKind::BytesDiv4]);
    }

    /// Reference counts from OpenAI's `tiktoken` (`o200k_base`), confirmed against the
    /// independent `tiktoken-rs` implementation.
    #[cfg(feature = "tokenizer")]
    #[test]
    fn o200k_counts_match_the_reference_encoding() {
        let counter = TokenCounter::new(TokenEstimatorKind::O200kBase).unwrap();
        assert_eq!(counter.name(), "o200k_base");
        assert_eq!(counter.count(""), 0);
        assert_eq!(counter.count("hello world"), 2);
        assert_eq!(counter.count("fn main() {}"), 4);
        assert_eq!(counter.count(&"a".repeat(1_000)), 125);
        assert!(TokenCounter::available().contains(&TokenEstimatorKind::O200kBase));
    }

    /// A long whitespace run made `tiktoken-rs` overflow its regex stack and panic; the
    /// linear encoder counts it.
    #[cfg(feature = "tokenizer")]
    #[test]
    fn o200k_counts_a_megabyte_of_whitespace_without_failing() {
        let counter = TokenCounter::new(TokenEstimatorKind::O200kBase).unwrap();
        assert!(counter.count(&" ".repeat(1 << 20)) > 0);
    }
}
