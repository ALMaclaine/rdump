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
