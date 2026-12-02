//! File-content loading policy and structured search diagnostics.
//!
//! Content is external input. [`crate::content::load_search_content_with_backend`] enforces, in order:
//! a metadata size check against [`crate::limits::MAX_FILE_SIZE`] (larger files are skipped without
//! reading), a binary sniff of the first 8 KiB, and a secret-likeness check; non-UTF-8
//! content is decoded lossily and flagged.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::backend::{RealFsSearchBackend, SearchBackend};
use crate::limits::{BINARY_SNIFF_BYTES, MAX_FILE_SIZE, is_probably_binary, maybe_contains_secret};

/// Severity of a [`SearchDiagnostic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticLevel {
    /// Informational trace (e.g. debug explanations).
    Info,
    /// Something was skipped or degraded but the search continued.
    Warn,
    /// A failure affecting the result.
    Error,
}

/// Machine-readable category of a [`SearchDiagnostic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DiagnosticKind {
    /// File content was withheld by policy (size, binary, secret-like).
    ContentSkipped,
    /// Content was not valid UTF-8 and was decoded with replacement characters.
    ContentDecodedLossy,
    /// Directory walk problem (unreadable entry, ignore file error).
    WalkWarning,
    /// A path was excluded by an ignore rule (emitted with ignore debugging).
    IgnoreExcluded,
    /// A path resolving outside the search root was excluded.
    RootBoundaryExcluded,
    /// A non-canonical path was used because canonicalization failed.
    PathResolutionFallback,
    /// Semantic evaluation was skipped for a file.
    SemanticSkip,
    /// The file's syntax tree was mostly parse errors (often a grammar limitation), so
    /// semantic predicates ran but may have missed definitions, calls or other matches.
    SemanticDegraded,
    /// Explanation of language-profile selection (emitted with language debugging).
    LanguageSelection,
    /// SQL dialect heuristic trace (emitted with SQL tracing).
    SqlDialectTrace,
    /// The query used a deprecated predicate alias.
    DeprecatedQueryAlias,
    /// File metadata changed between evaluation and content loading.
    SnapshotDrift,
    /// The requested output format was adjusted or resolved differently.
    FormatResolution,
    /// A bounded queue was full and work was delayed or shed.
    QueueOverload,
    /// What `--remove-comments` did to a file: removed its comments (info) or kept them
    /// because its language has no profile, its parse ran out of budget, or it failed (warn).
    CommentRemoval,
}

/// A structured warning or trace attached to a search or an individual result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchDiagnostic {
    /// Severity.
    pub level: DiagnosticLevel,
    /// Machine-readable category.
    pub kind: DiagnosticKind,
    /// Human-readable explanation.
    pub message: String,
    /// File the diagnostic concerns, if any.
    pub path: Option<PathBuf>,
}

impl SearchDiagnostic {
    /// Creates a diagnostic from its parts.
    #[must_use]
    pub fn new(
        level: DiagnosticLevel,
        kind: DiagnosticKind,
        message: impl Into<String>,
        path: Option<PathBuf>,
    ) -> Self {
        Self {
            level,
            kind,
            message: message.into(),
            path,
        }
    }

    /// Warn-level [`DiagnosticKind::ContentSkipped`]; appends the reason to `message`.
    #[must_use]
    pub fn content_skipped(
        path: impl Into<PathBuf>,
        reason: ContentSkipReason,
        message: impl Into<String>,
    ) -> Self {
        Self::new(
            DiagnosticLevel::Warn,
            DiagnosticKind::ContentSkipped,
            format!("{} ({})", message.into(), reason.as_str()),
            Some(path.into()),
        )
    }

    /// Warn-level [`DiagnosticKind::WalkWarning`].
    #[must_use]
    pub fn walk_warning(path: Option<PathBuf>, message: impl Into<String>) -> Self {
        Self::new(
            DiagnosticLevel::Warn,
            DiagnosticKind::WalkWarning,
            message,
            path,
        )
    }

    /// Info-level [`DiagnosticKind::IgnoreExcluded`] naming the ignore source and pattern.
    #[must_use]
    pub fn ignore_excluded(
        path: impl Into<PathBuf>,
        source: impl AsRef<str>,
        pattern: impl AsRef<str>,
    ) -> Self {
        Self::new(
            DiagnosticLevel::Info,
            DiagnosticKind::IgnoreExcluded,
            format!(
                "Excluded by {} pattern `{}`",
                source.as_ref(),
                pattern.as_ref()
            ),
            Some(path.into()),
        )
    }

    /// Warn-level [`DiagnosticKind::RootBoundaryExcluded`].
    #[must_use]
    pub fn root_boundary(path: impl Into<PathBuf>, message: impl Into<String>) -> Self {
        Self::new(
            DiagnosticLevel::Warn,
            DiagnosticKind::RootBoundaryExcluded,
            message,
            Some(path.into()),
        )
    }

    /// Warn-level [`DiagnosticKind::PathResolutionFallback`].
    #[must_use]
    pub fn path_resolution_fallback(path: impl Into<PathBuf>, message: impl Into<String>) -> Self {
        Self::new(
            DiagnosticLevel::Warn,
            DiagnosticKind::PathResolutionFallback,
            message,
            Some(path.into()),
        )
    }

    /// Warn-level [`DiagnosticKind::SemanticSkip`].
    #[must_use]
    pub fn semantic_skip(path: impl Into<PathBuf>, message: impl Into<String>) -> Self {
        Self::new(
            DiagnosticLevel::Warn,
            DiagnosticKind::SemanticSkip,
            message,
            Some(path.into()),
        )
    }

    /// Warn-level [`DiagnosticKind::SemanticDegraded`].
    #[must_use]
    pub fn semantic_degraded(path: impl Into<PathBuf>, message: impl Into<String>) -> Self {
        Self::new(
            DiagnosticLevel::Warn,
            DiagnosticKind::SemanticDegraded,
            message,
            Some(path.into()),
        )
    }

    /// Info-level [`DiagnosticKind::LanguageSelection`].
    #[must_use]
    pub fn language_selection(path: impl Into<PathBuf>, message: impl Into<String>) -> Self {
        Self::new(
            DiagnosticLevel::Info,
            DiagnosticKind::LanguageSelection,
            message,
            Some(path.into()),
        )
    }

    /// Info-level [`DiagnosticKind::SqlDialectTrace`].
    #[must_use]
    pub fn sql_dialect_trace(path: impl Into<PathBuf>, message: impl Into<String>) -> Self {
        Self::new(
            DiagnosticLevel::Info,
            DiagnosticKind::SqlDialectTrace,
            message,
            Some(path.into()),
        )
    }

    /// Warn-level [`DiagnosticKind::DeprecatedQueryAlias`] (not tied to a path).
    #[must_use]
    pub fn deprecated_query_alias(message: impl Into<String>) -> Self {
        Self::new(
            DiagnosticLevel::Warn,
            DiagnosticKind::DeprecatedQueryAlias,
            message,
            None,
        )
    }

    /// Warn-level [`DiagnosticKind::SnapshotDrift`].
    #[must_use]
    pub fn snapshot_drift(path: impl Into<PathBuf>, message: impl Into<String>) -> Self {
        Self::new(
            DiagnosticLevel::Warn,
            DiagnosticKind::SnapshotDrift,
            message,
            Some(path.into()),
        )
    }

    /// Warn-level [`DiagnosticKind::FormatResolution`] (not tied to a path).
    #[must_use]
    pub fn format_resolution(message: impl Into<String>) -> Self {
        Self::new(
            DiagnosticLevel::Warn,
            DiagnosticKind::FormatResolution,
            message,
            None,
        )
    }

    /// Warn-level [`DiagnosticKind::QueueOverload`] (not tied to a path).
    #[must_use]
    pub fn queue_overload(message: impl Into<String>) -> Self {
        Self::new(
            DiagnosticLevel::Warn,
            DiagnosticKind::QueueOverload,
            message,
            None,
        )
    }
}

/// Why a file's content was withheld from a result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ContentSkipReason {
    /// Larger than [`MAX_FILE_SIZE`].
    TooLarge,
    /// The first 8 KiB look binary.
    Binary,
    /// The content looks like it contains credentials or keys.
    SecretLike,
}

impl ContentSkipReason {
    /// Returns the stable snake_case name (`too_large`, `binary`, `secret_like`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            ContentSkipReason::TooLarge => "too_large",
            ContentSkipReason::Binary => "binary",
            ContentSkipReason::SecretLike => "secret_like",
        }
    }
}

/// How a result's content field was produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ContentState {
    /// Content is the file's exact UTF-8 text.
    Loaded,
    /// Content was decoded with UTF-8 replacement characters.
    LoadedLossy,
    /// Content was withheld (empty string) by policy.
    Skipped {
        /// Why the content was withheld.
        reason: ContentSkipReason,
    },
}

impl ContentState {
    /// Returns `true` when content holds file text (exact or lossy).
    #[must_use]
    pub fn is_loaded(&self) -> bool {
        matches!(self, ContentState::Loaded | ContentState::LoadedLossy)
    }
}

/// Content loaded for one file under the content policy.
#[derive(Debug, Clone)]
pub struct LoadedContent {
    /// File text, or the empty string when skipped.
    pub content: Arc<str>,
    /// How `content` was produced.
    pub state: ContentState,
    /// Diagnostics explaining skips or lossy decoding.
    pub diagnostics: Vec<SearchDiagnostic>,
}

/// Loads `path` from the host filesystem under the content policy.
///
/// # Errors
/// Same as [`load_search_content_with_backend`].
pub fn load_search_content(path: &Path) -> Result<LoadedContent> {
    load_search_content_with_backend(&RealFsSearchBackend, path, path)
}

/// The skip result for content larger than [`MAX_FILE_SIZE`].
fn too_large(display_path: &Path) -> LoadedContent {
    LoadedContent {
        content: Arc::<str>::from(""),
        state: ContentState::Skipped {
            reason: ContentSkipReason::TooLarge,
        },
        diagnostics: vec![SearchDiagnostic::content_skipped(
            display_path.to_path_buf(),
            ContentSkipReason::TooLarge,
            format!(
                "Skipping {} because it exceeds the max file size of {} bytes",
                display_path.display(),
                MAX_FILE_SIZE
            ),
        )],
    }
}

/// Loads `resolved_path` through `backend` under the content policy (see module docs).
///
/// Policy skips are returned as `Ok` with [`ContentState::Skipped`]. The size limit is
/// checked against backend metadata before the read and again against the bytes read, so
/// a file that grows between the two calls is skipped as too large. The real-filesystem
/// backend never reads more than the limit plus one byte.
///
/// # Errors
/// Fails if metadata or bytes cannot be read; messages use `display_path`.
pub fn load_search_content_with_backend(
    backend: &dyn SearchBackend,
    resolved_path: &Path,
    display_path: &Path,
) -> Result<LoadedContent> {
    let metadata = backend
        .stat(resolved_path)
        // The backend's `stat` already names the path.
        ?;

    if metadata.size_bytes > MAX_FILE_SIZE {
        return Ok(too_large(display_path));
    }

    let bytes = backend
        .read_bytes(resolved_path)
        .with_context(|| format!("failed to read file {}", display_path.display()))?;
    if u64::try_from(bytes.len()).map_or(true, |len| len > MAX_FILE_SIZE) {
        return Ok(too_large(display_path));
    }
    let check_len = bytes.len().min(BINARY_SNIFF_BYTES);

    if is_probably_binary(bytes.get(..check_len).unwrap_or(&bytes)) {
        return Ok(LoadedContent {
            content: Arc::<str>::from(""),
            state: ContentState::Skipped {
                reason: ContentSkipReason::Binary,
            },
            diagnostics: vec![SearchDiagnostic::content_skipped(
                display_path.to_path_buf(),
                ContentSkipReason::Binary,
                format!("Skipping binary file {}", display_path.display()),
            )],
        });
    }

    match String::from_utf8(bytes) {
        Ok(content) => {
            if maybe_contains_secret(&content) {
                return Ok(LoadedContent {
                    content: Arc::<str>::from(""),
                    state: ContentState::Skipped {
                        reason: ContentSkipReason::SecretLike,
                    },
                    diagnostics: vec![SearchDiagnostic::content_skipped(
                        display_path.to_path_buf(),
                        ContentSkipReason::SecretLike,
                        format!(
                            "Skipping possible secret-containing file {}",
                            display_path.display()
                        ),
                    )],
                });
            }

            Ok(LoadedContent {
                content: Arc::from(content.into_boxed_str()),
                state: ContentState::Loaded,
                diagnostics: Vec::new(),
            })
        },
        Err(err) => {
            let content = String::from_utf8_lossy(err.as_bytes()).into_owned();
            if maybe_contains_secret(&content) {
                return Ok(LoadedContent {
                    content: Arc::<str>::from(""),
                    state: ContentState::Skipped {
                        reason: ContentSkipReason::SecretLike,
                    },
                    diagnostics: vec![SearchDiagnostic::content_skipped(
                        display_path.to_path_buf(),
                        ContentSkipReason::SecretLike,
                        format!(
                            "Skipping possible secret-containing file {}",
                            display_path.display()
                        ),
                    )],
                });
            }

            Ok(LoadedContent {
                content: Arc::from(content.into_boxed_str()),
                state: ContentState::LoadedLossy,
                diagnostics: vec![SearchDiagnostic::new(
                    DiagnosticLevel::Warn,
                    DiagnosticKind::ContentDecodedLossy,
                    format!(
                        "Decoded {} with lossy UTF-8 replacement",
                        display_path.display()
                    ),
                    Some(display_path.to_path_buf()),
                )],
            })
        },
    }
}

/// What comment removal did to a text ([`strip_comments`], `--remove-comments`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum CommentRemoval {
    /// The comments were removed.
    Removed {
        /// How many comment nodes were removed.
        comments: usize,
    },
    /// No language profile matched, so the text is unchanged.
    UnsupportedLanguage,
    /// The parse or the comment walk ran out of its time budget; the text is unchanged.
    BudgetExhausted,
    /// The text could not be parsed; it is unchanged.
    NotParsed,
    /// The content was withheld by policy; there was nothing to change.
    ContentUnavailable,
}

impl CommentRemoval {
    /// Whether the comments were removed.
    #[must_use]
    pub fn removed(self) -> bool {
        matches!(self, Self::Removed { .. })
    }

    /// The stable `snake_case` name (`removed`, `unsupported_language`, ...).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Removed { .. } => "removed",
            Self::UnsupportedLanguage => "unsupported_language",
            Self::BudgetExhausted => "budget_exhausted",
            Self::NotParsed => "not_parsed",
            Self::ContentUnavailable => "content_unavailable",
        }
    }
}

/// A text after [`strip_comments`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrippedText {
    /// The text without comments, or the original text when [`Self::removal`] says why
    /// nothing was removed.
    pub text: String,
    /// What happened.
    pub removal: CommentRemoval,
}

/// Removes the comments of `text`, written in `language` (a profile key or extension such
/// as `rs` or `py`, or a language name such as `rust`), using its tree-sitter grammar.
///
/// String literals are separate nodes, so comment-like text inside them is kept. Line
/// breaks are kept, so line numbers stay true; an inline comment between two tokens
/// becomes a space; spaces left at the end of a line by a removed comment are trimmed; a
/// leading `#!` line is kept. The parse goes through the process-wide parse gate and stops
/// after `budget` (when given). The text is returned unchanged, with the reason, when the
/// language has no profile, the budget runs out, or the parse fails.
///
/// # Errors
///
/// Returns an error only for internal failures (a grammar that cannot be loaded).
///
/// # Examples
///
/// ```
/// let stripped = rdump::content::strip_comments(
///     "let url = \"https://x\"; // a comment\n",
///     "rs",
///     None,
/// )?;
/// assert_eq!(stripped.text, "let url = \"https://x\";\n");
/// assert!(stripped.removal.removed());
/// # Ok::<(), anyhow::Error>(())
/// ```
pub fn strip_comments(
    text: &str,
    language: &str,
    budget: Option<std::time::Duration>,
) -> Result<StrippedText> {
    let settings = crate::predicates::code_aware::CodeAwareSettings {
        language_override: Some(language.to_string()),
        semantic_budget_ms: budget
            .map(|budget| u64::try_from(budget.as_millis()).unwrap_or(u64::MAX)),
        ..crate::predicates::code_aware::CodeAwareSettings::default()
    };
    let path = PathBuf::from("<text>");
    let stripped = crate::predicates::code_aware::comments::strip_file(
        crate::predicates::code_aware::outline::OutlineSource {
            display_path: path.clone(),
            resolved_path: path,
            backend: Arc::new(RealFsSearchBackend),
            content: LoadedContent {
                content: Arc::from(text),
                state: ContentState::Loaded,
                diagnostics: Vec::new(),
            },
            matches: &[],
        },
        &settings,
    )?;
    Ok(StrippedText {
        text: stripped.text,
        removal: stripped.removal,
    })
}

/// `text` without its lines that are empty or hold only whitespace; other lines keep
/// their line endings.
#[must_use]
pub fn remove_empty_lines(text: &str) -> String {
    crate::predicates::code_aware::comments::remove_blank_lines(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{
        BackendFileType, BackendMetadata, BackendPathIdentity, DiscoveryReport, DiscoveryRequest,
        SearchBackend,
    };
    use std::path::PathBuf;
    use tempfile::tempdir;

    /// Backend whose metadata reports `stat_size` bytes but whose read returns `len` bytes,
    /// modelling a file that grew (or shrank) between `stat` and `read_bytes`.
    #[derive(Debug)]
    struct GrowingFileBackend {
        len: usize,
        stat_size: u64,
    }

    impl SearchBackend for GrowingFileBackend {
        fn normalize_root(&self, root: &Path) -> Result<PathBuf> {
            Ok(root.to_path_buf())
        }

        fn discover(&self, _request: &DiscoveryRequest) -> Result<DiscoveryReport> {
            Err(anyhow::anyhow!("not used"))
        }

        fn normalize_path(
            &self,
            _root: &Path,
            _display_root: &Path,
            _path: &Path,
        ) -> Result<BackendPathIdentity> {
            Err(anyhow::anyhow!("not used"))
        }

        fn stat(&self, _path: &Path) -> Result<BackendMetadata> {
            Ok(BackendMetadata {
                size_bytes: self.stat_size,
                modified_unix_millis: None,
                readonly: false,
                permissions_display: String::new(),
                file_type: BackendFileType::File,
                stable_token: None,
                device_id: None,
                inode: None,
            })
        }

        fn read_bytes(&self, _path: &Path) -> Result<Vec<u8>> {
            Ok(vec![b'a'; self.len])
        }
    }

    #[test]
    fn content_that_grew_past_the_limit_after_stat_is_skipped() {
        let limit = usize::try_from(MAX_FILE_SIZE).expect("limit fits usize");
        let path = Path::new("grown.txt");

        let at_limit = load_search_content_with_backend(
            &GrowingFileBackend {
                len: limit,
                stat_size: 1,
            },
            path,
            path,
        )
        .expect("load at limit");
        assert!(
            at_limit.state.is_loaded(),
            "a file exactly at the limit is loaded"
        );

        let over = load_search_content_with_backend(
            &GrowingFileBackend {
                len: limit + 1,
                stat_size: 1,
            },
            path,
            path,
        )
        .expect("load over limit");
        assert_eq!(
            over.state,
            ContentState::Skipped {
                reason: ContentSkipReason::TooLarge
            },
            "one byte over the limit is skipped as too large"
        );
    }

    #[test]
    fn metadata_size_check_accepts_the_limit_and_rejects_one_more_byte() {
        let path = Path::new("reported.txt");
        let at_limit = load_search_content_with_backend(
            &GrowingFileBackend {
                len: 1,
                stat_size: MAX_FILE_SIZE,
            },
            path,
            path,
        )
        .expect("load at limit");
        assert!(
            at_limit.state.is_loaded(),
            "metadata exactly at the limit is read"
        );

        let over = load_search_content_with_backend(
            &GrowingFileBackend {
                len: 1,
                stat_size: MAX_FILE_SIZE + 1,
            },
            path,
            path,
        )
        .expect("load over limit");
        assert_eq!(
            over.state,
            ContentState::Skipped {
                reason: ContentSkipReason::TooLarge
            },
            "metadata one byte over the limit is skipped before reading"
        );
    }

    #[test]
    fn loads_utf8_content() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.txt");
        std::fs::write(&path, "hello").unwrap();

        let loaded = load_search_content(&path).unwrap();
        assert_eq!(loaded.content.as_ref(), "hello");
        assert_eq!(loaded.state, ContentState::Loaded);
        assert!(loaded.diagnostics.is_empty());
    }

    #[test]
    fn decodes_invalid_utf8_lossily() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.txt");
        std::fs::write(&path, [0x41, 0x42, 0xC3, 0x28, 0x43]).unwrap();

        let loaded = load_search_content(&path).unwrap();
        assert!(loaded.state.is_loaded());
        assert_eq!(loaded.state, ContentState::LoadedLossy);
        assert!(!loaded.diagnostics.is_empty());
    }

    #[test]
    fn skips_binary_files() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.bin");
        std::fs::write(&path, b"abc\x00def").unwrap();

        let loaded = load_search_content(&path).unwrap();
        assert_eq!(
            loaded.state,
            ContentState::Skipped {
                reason: ContentSkipReason::Binary
            }
        );
        assert!(loaded.content.is_empty());
    }

    #[test]
    fn skips_secret_like_files() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("secret.txt");
        std::fs::write(
            &path,
            "aws_secret_access_key=wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        )
        .unwrap();

        let loaded = load_search_content(&path).unwrap();
        assert_eq!(
            loaded.state,
            ContentState::Skipped {
                reason: ContentSkipReason::SecretLike
            }
        );
        assert!(loaded.content.is_empty());
    }
}
