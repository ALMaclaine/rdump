//! Tool argument types for the MCP surface, plus re-exports of the shared wire contract.
//!
//! Doc comments on these types become the JSON Schema `description`s that MCP
//! clients see in `tools/list`. All argument objects are open schemas: unknown
//! fields are ignored.

pub use rdump_contracts::{
    CapabilityMetadata, ContractError, ErrorCode, ErrorEnvelope, ErrorMode, ExecutionProfile,
    FieldDoc, FunctionDoc, LanguageCapabilityMatrix, LanguageInfo, LanguagePredicates, LimitValue,
    Limits, LineEndingMode, MatchInfo, OutlineEntry, OutputMode, PathDisplayMode, PredicateCatalog,
    ProgressEvent, RqlReference, SCHEMA_VERSION, SdkReference, SearchDiagnostic, SearchItem,
    SearchRequest, SearchResponse, SearchStats, SemanticMatchMode, Snippet, SnippetMode,
    SqlDialectOption, TypeDoc, ValidateQueryResponse,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Arguments of the `search` tool; mirrors [`SearchRequest`] with every field optional.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct SearchArgs {
    /// RQL query string. Optional when `presets` supplies the query.
    pub query: Option<String>,
    /// Directory to search; defaults to the server's working directory.
    pub root: Option<String>,
    /// Named presets from rdump configuration, combined with `query`.
    pub presets: Option<Vec<String>>,
    /// Do not honor `.gitignore`/ignore files (default false).
    pub no_ignore: Option<bool>,
    /// Include hidden files and directories (default false).
    pub hidden: Option<bool>,
    /// Maximum directory depth below `root` to walk.
    pub max_depth: Option<usize>,
    /// SQL dialect for semantic predicates on SQL files.
    pub sql_dialect: Option<SqlDialectOption>,
    /// Fail instead of falling back to generic SQL when a dialect parser fails (default false).
    pub sql_strict: Option<bool>,
    /// Result shape: paths, matches, snippets, full, summary, or outline (definition
    /// signatures without bodies).
    pub output: Option<OutputMode>,
    /// Output limits; omitted fields use the defaults and `null` means the server maximum.
    /// Unknown limit names are rejected.
    #[serde(
        default,
        deserialize_with = "rdump_contracts::deserialize_request_limits"
    )]
    pub limits: Option<Limits>,
    /// Lines of context around matches in snippet output.
    pub context_lines: Option<usize>,
    /// Per-file error handling; takes precedence over `skip_errors`.
    pub error_mode: Option<ErrorMode>,
    /// Legacy switch: true selects `skip_errors`, false selects `fail_fast`.
    pub skip_errors: Option<bool>,
    /// End-to-end search time budget, in milliseconds. Defaults to 60000 unless a `batch` or `agent` profile supplies one.
    pub execution_budget_ms: Option<u64>,
    /// Per-file semantic evaluation budget, in milliseconds.
    pub semantic_budget_ms: Option<u64>,
    /// Maximum semantic captures retained per file.
    pub max_semantic_matches_per_file: Option<usize>,
    /// Language id to use for extensionless or ambiguous files.
    pub language_override: Option<String>,
    /// Comparison mode for semantic predicate values (default exact).
    pub semantic_match_mode: Option<SemanticMatchMode>,
    /// Line-ending handling for snippets.
    pub snippet_mode: Option<SnippetMode>,
    /// Surface semantic parse failures as hard errors (default false).
    pub semantic_strict: Option<bool>,
    /// Make path canonicalization fallback a hard error (default false).
    pub strict_path_resolution: Option<bool>,
    /// Emit drift diagnostics when files change before materialization (default true).
    pub snapshot_drift_detection: Option<bool>,
    /// Emit diagnostics explaining ignore-rule decisions (default false).
    pub ignore_debug: Option<bool>,
    /// Emit diagnostics explaining language detection (default false).
    pub language_debug: Option<bool>,
    /// Emit diagnostics tracing SQL dialect selection (default false).
    pub sql_trace: Option<bool>,
    /// Preset bundle of limits and budgets.
    pub execution_profile: Option<ExecutionProfile>,
    /// Number of leading results to skip.
    pub offset: Option<usize>,
    /// Token from a previous response's `continuation_token` to fetch the next page of a cached session.
    pub continuation_token: Option<String>,
    /// Path rendering for result `path` fields.
    pub path_display: Option<PathDisplayMode>,
    /// Line-ending handling for returned text.
    pub line_endings: Option<LineEndingMode>,
    /// Include matched text in match items (default true).
    pub include_match_text: Option<bool>,
    /// With `output: outline`, list every definition in each matched file instead of only
    /// the definitions that contain a match (default false).
    pub outline_all: Option<bool>,
    /// How token counts and `limits.max_total_tokens` are measured: `bytes_div_4`
    /// (default) or `o200k_base` (exact BPE counts; only in servers built with the
    /// `tokenizer` feature, listed in `capability_metadata.token_estimators`).
    pub token_estimator: Option<rdump_contracts::TokenEstimatorKind>,
}

/// Arguments of the `describe_language` tool.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DescribeLanguageArgs {
    /// Language name, alias, or file extension (for example `rust`, `rs`).
    pub language: String,
}

/// Arguments of the `validate_query` tool.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ValidateQueryArgs {
    /// RQL query string to validate.
    pub query: String,
}

/// Arguments of the `explain_query` tool.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ExplainQueryArgs {
    /// RQL query string to explain.
    pub query: String,
    /// Named presets to expand into the query.
    #[serde(default)]
    pub presets: Vec<String>,
}

/// How a `pack` wraps its parts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PackStyleOption {
    /// `<pack>` with `<summary>`, `<directory_structure>`, `<documents>` and `<instructions>`.
    #[default]
    Xml,
    /// Markdown sections with fenced code blocks.
    Markdown,
}

/// What each `pack` document holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PackContentOption {
    /// The whole file text, cut to `limits.max_bytes_per_file` (marked `truncated`).
    #[default]
    Full,
    /// Context snippets around each match (`context_lines` sets the context).
    Snippets,
    /// Definition signatures without bodies (see `outline_all`).
    Outline,
}

/// Which directory tree a `pack` includes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PackTreeOption {
    /// A tree of this pack's files.
    #[default]
    Matched,
    /// No tree.
    None,
}

/// Arguments of the `pack` tool: a search, rendered as one prompt-ready document.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct PackArgs {
    /// RQL query string. Optional when `presets` supplies the query.
    pub query: Option<String>,
    /// Directory to search; defaults to the server's working directory.
    pub root: Option<String>,
    /// Named presets from rdump configuration, combined with `query`.
    pub presets: Option<Vec<String>>,
    /// Do not honor `.gitignore`/ignore files (default false).
    pub no_ignore: Option<bool>,
    /// Include hidden files and directories (default false).
    pub hidden: Option<bool>,
    /// Maximum directory depth below `root` to walk.
    pub max_depth: Option<usize>,
    /// SQL dialect for semantic predicates on SQL files.
    pub sql_dialect: Option<SqlDialectOption>,
    /// Limits for one pack: `max_results` documents, `max_bytes_per_file` bytes per
    /// document body, `max_total_bytes` bytes and `max_total_tokens` estimated tokens for
    /// the whole pack (bytes capped at 4 MiB). Omitted fields use the `search` defaults
    /// and `null` means the server maximum; other limits do not apply to packs.
    #[serde(
        default,
        deserialize_with = "rdump_contracts::deserialize_request_limits"
    )]
    pub limits: Option<Limits>,
    /// Lines of context around matches with `content: snippets` (default 0).
    pub context_lines: Option<usize>,
    /// Per-file error handling (default `skip_errors`).
    pub error_mode: Option<ErrorMode>,
    /// End-to-end time budget, in milliseconds. Defaults to 60000 unless a `batch` or `agent` profile supplies one.
    pub execution_budget_ms: Option<u64>,
    /// Per-file semantic evaluation budget, in milliseconds.
    pub semantic_budget_ms: Option<u64>,
    /// Language id to use for extensionless or ambiguous files.
    pub language_override: Option<String>,
    /// Comparison mode for semantic predicate values (default exact).
    pub semantic_match_mode: Option<SemanticMatchMode>,
    /// Preset bundle of limits and budgets.
    pub execution_profile: Option<ExecutionProfile>,
    /// `xml` (default) or `markdown`.
    pub style: Option<PackStyleOption>,
    /// `full` (default), `snippets` or `outline`.
    pub content: Option<PackContentOption>,
    /// `matched` (default: a tree of this pack's files) or `none`.
    pub tree: Option<PackTreeOption>,
    /// With `content: outline`, list every definition instead of those containing a match.
    pub outline_all: Option<bool>,
    /// Number the lines of full and snippet bodies (default false).
    pub line_numbers: Option<bool>,
    /// Text appended as the pack's instructions (at most 64 KiB). Inline text only: the
    /// server never reads an instructions file for a client.
    pub instructions: Option<String>,
    /// Remove comments from full content with each file's grammar (default false).
    pub remove_comments: Option<bool>,
    /// Remove empty lines from full content; not with `line_numbers` (default false).
    pub remove_empty_lines: Option<bool>,
    /// Attach each changed file's `git diff` (default false).
    pub diff: Option<bool>,
    /// Diff base: `worktree`, `staged` or a revision. Defaults to the query's only
    /// `changed:` value, else `worktree`. Requires `diff`.
    pub diff_base: Option<String>,
    /// Results to skip before the first document.
    pub offset: Option<usize>,
    /// Token from a previous pack's `continuation_token`: the next pack of the same
    /// request. Not with `offset`.
    pub continuation_token: Option<String>,
    /// How the pack's token counts and `limits.max_total_tokens` are measured:
    /// `bytes_div_4` (default) or `o200k_base` (exact BPE counts; only in servers built
    /// with the `tokenizer` feature, listed in `capability_metadata.token_estimators`).
    pub token_estimator: Option<rdump_contracts::TokenEstimatorKind>,
}

/// Structured result of the `pack` tool; the pack itself is the text content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PackResponse {
    /// Contract version; equals [`SCHEMA_VERSION`].
    pub schema_version: String,
    /// The pack's status, as its summary states it.
    pub status: rdump_contracts::SearchStatus,
    /// Why results are missing, when they are (`max_results`, `max_total_bytes`,
    /// `token_budget`).
    pub truncation_reason: Option<String>,
    /// Documents in this pack.
    pub files: usize,
    /// Results after this pack's documents that it does not hold.
    pub files_omitted: usize,
    /// Results the search found.
    pub total_files: usize,
    /// Results skipped before this pack's first document.
    pub offset: usize,
    /// The `offset` of the next pack, when results remain.
    pub next_offset: Option<usize>,
    /// Pass as `continuation_token` (with the same arguments) for the next pack.
    pub continuation_token: Option<String>,
    /// Bytes of the documents' text (bodies and diffs).
    pub bytes: usize,
    /// Bytes of the whole pack.
    pub pack_bytes: usize,
    /// Estimated tokens of the whole pack.
    pub estimated_tokens: usize,
    /// How tokens were estimated.
    pub token_estimator: String,
    /// The diff base, when diffs were attached.
    pub diff_base: Option<String>,
    /// Files whose comments `remove_comments` had to keep.
    pub comments_kept: usize,
    /// Warnings and errors about packed or skipped files (at most `limits.max_errors`).
    pub warnings: Vec<String>,
}
