//! Shared wire contracts for the rdump CLI, SDK, and MCP surfaces.
//!
//! Every type here is serialized with serde and described with `schemars`; doc
//! comments become JSON Schema `description` values in MCP tool schemas. The
//! serialized names and field sets are the compatibility surface tracked by
//! [`SCHEMA_VERSION`].
//!
//! Coordinate conventions used throughout (also published at runtime as
//! [`MatchCoordinateSemantics`]): line numbers are 1-indexed, columns are
//! 0-indexed byte offsets within a line, and byte ranges are 0-indexed,
//! half-open byte offsets within the file.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::BTreeMap;

/// Version identifier carried in every `schema_version` field of this contract.
///
/// `rdump.v2` (0.2.0): `null` MCP limits mean the server maximum rather than
/// unlimited, result fingerprints use a stable byte encoding, error envelopes
/// for searches that did not run report [`SearchStatus::Failed`], and limit
/// fields left unset are omitted when serialized instead of written as `null`. It also
/// adds token estimates (`tokens_estimate`, `estimated_tokens`, `token_estimator`) and the
/// `max_total_tokens` limit.
pub const SCHEMA_VERSION: &str = "rdump.v2";

/// Name of the token estimator behind every token count in the contract.
///
/// `bytes_div_4`: a text's estimate is its UTF-8 length in bytes divided by four, rounded
/// up. It is a cheap, tokenizer-independent approximation, not an exact count for any
/// model; code with many symbols or non-ASCII text usually needs more tokens. A response
/// names its estimator in [`SearchResponse::token_estimator`], so a later estimator is a
/// visible change rather than a silent one. This is the default; a request can select
/// another with [`SearchRequest::token_estimator`].
pub const TOKEN_ESTIMATOR: &str = "bytes_div_4";

/// Which estimator produces a response's token counts ([`SearchRequest::token_estimator`]).
///
/// The wire name ([`TokenEstimatorKind::as_str`]) is what responses report in
/// [`SearchResponse::token_estimator`]. Marked `#[non_exhaustive]` because more tokenizers
/// may be added; requests only construct it, so the attribute costs callers nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[non_exhaustive]
pub enum TokenEstimatorKind {
    /// UTF-8 bytes divided by four, rounded up ([`TOKEN_ESTIMATOR`]); always available.
    #[default]
    #[serde(rename = "bytes_div_4")]
    BytesDiv4,
    /// Exact token counts with OpenAI's `o200k_base` BPE encoding. Available only when
    /// rdump is built with its `tokenizer` feature; requesting it otherwise is an
    /// `invalid_request` error.
    #[serde(rename = "o200k_base")]
    O200kBase,
}

impl TokenEstimatorKind {
    /// The wire name: `bytes_div_4` or `o200k_base`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BytesDiv4 => TOKEN_ESTIMATOR,
            Self::O200kBase => "o200k_base",
        }
    }
}

const fn default_true() -> bool {
    true
}

/// Overall outcome of a search, independent of how many results it returned.
///
/// New variants may be added in minor releases. Rust code must match with a wildcard
/// arm; a value this version does not know deserializes as `Unknown`, so an older
/// client still parses a response from a newer server. rdump never produces `Unknown`,
/// and serializing it is an error (the original value is not kept, so writing anything
/// would misreport it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SearchStatus {
    /// Every candidate was evaluated and no per-file errors or truncation occurred.
    FullSuccess,
    /// Results were produced but some files errored, had content skipped, or had
    /// semantic evaluation stopped by the semantic budget (see
    /// `stats.semantic_budget_exhaustions`).
    PartialSuccess,
    /// Results were cut short by a limit or budget; see `truncation_reason`.
    TruncatedSuccess,
    /// The query could not be parsed or validated; no search was run.
    InvalidQuery,
    /// Every matched result had its content withheld by policy (for example
    /// binary, oversized, or secret-like files).
    PolicySuppressed,
    /// The search did not run or did not complete, and no results are
    /// reported; the accompanying error says why.
    Failed,
    /// A value introduced by a newer rdump that this version does not know.
    #[serde(other, skip_serializing)]
    #[schemars(skip)]
    Unknown,
}

/// Compatibility promise attached to a public surface.
///
/// Response-only: new variants may be added in minor releases. Rust code must match with
/// a wildcard arm; a value this version does not know deserializes as `Unknown` (never
/// produced by rdump; serializing it is an error).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StabilityTier {
    /// Changes follow semver; breaking changes require a major release.
    Stable,
    /// May change in a minor release; consumers should pin versions.
    Provisional,
    /// Still supported but scheduled for removal; migrate away.
    Deprecated,
    /// A value introduced by a newer rdump that this version does not know.
    #[serde(other, skip_serializing)]
    #[schemars(skip)]
    Unknown,
}

/// Stability declaration for one named public surface (for example an MCP tool).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SurfaceStability {
    /// Name of the surface the tier applies to.
    pub surface: String,
    /// Compatibility tier for the surface.
    pub tier: StabilityTier,
    /// Human-readable notes on what may change and when.
    pub semver_notes: String,
}

/// How completely rdump supports a language.
///
/// Response-only: new variants may be added in minor releases. Rust code must match with
/// a wildcard arm; a value this version does not know deserializes as `Unknown` (never
/// produced by rdump; serializing it is an error).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum LanguageSupportTier {
    /// Semantic predicates are covered by tests and expected to be reliable.
    Stable,
    /// Some semantic predicates are missing or have known caveats.
    Partial,
    /// Semantic support is early and may change or misreport.
    Experimental,
    /// A value introduced by a newer rdump that this version does not know.
    #[serde(other, skip_serializing)]
    #[schemars(skip)]
    Unknown,
}

/// Whether a result represents a whole file or specific ranges within it.
///
/// Response-only: new variants may be added in minor releases. Rust code must match with
/// a wildcard arm; a value this version does not know deserializes as `Unknown` (never
/// produced by rdump; serializing it is an error).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ResultKind {
    /// The file matched as a whole (only metadata/path predicates applied).
    WholeFile,
    /// The file matched at one or more line/byte ranges.
    Ranged,
    /// A value introduced by a newer rdump that this version does not know.
    #[serde(other, skip_serializing)]
    #[schemars(skip)]
    Unknown,
}

/// How the backend produced [`FileIdentity::resolved_path`].
///
/// Response-only: new variants may be added in minor releases. Rust code must match with
/// a wildcard arm; a value this version does not know deserializes as `Unknown` (never
/// produced by rdump; serializing it is an error).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PathResolution {
    /// The backend supplied its preferred normalized identity path.
    ///
    /// For the real filesystem this is typically canonical, but virtual
    /// backends may still use `canonical` for a stable non-host path.
    Canonical,
    /// The backend could not provide its preferred normalized identity path and
    /// fell back to a less-stable projection.
    Fallback,
    /// A value introduced by a newer rdump that this version does not know.
    #[serde(other, skip_serializing)]
    #[schemars(skip)]
    Unknown,
}

/// Identity of a file in a result, in several projections.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FileIdentity {
    /// User-facing path projection for the active backend.
    pub display_path: String,
    /// Backend-stable identity path.
    ///
    /// This is not required to be a host-filesystem canonical path.
    pub resolved_path: String,
    /// Path relative to the backend root when available.
    pub root_relative_path: Option<String>,
    /// How `resolved_path` was obtained.
    pub resolution: PathResolution,
}

/// Filesystem metadata reported for a path result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PathMetadata {
    /// File size in bytes reported by the active backend.
    pub size_bytes: u64,
    /// Last-modified timestamp in milliseconds since the Unix epoch, when the
    /// backend can provide one.
    pub modified_unix_millis: Option<i64>,
    /// Whether the backend reports the file as read-only.
    pub readonly: bool,
    /// Human-readable permissions summary from the active backend.
    pub permissions_display: String,
}

/// Why semantic (tree-sitter) predicates were not evaluated for a file.
///
/// New variants may be added in minor releases. Rust code must match with a wildcard
/// arm; a value this version does not know deserializes as `Unknown`, so an older
/// client still parses a response from a newer server. rdump never produces `Unknown`,
/// and serializing it is an error (the original value is not kept, so writing anything
/// would misreport it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SemanticSkipReason {
    /// No language profile exists for the file.
    UnsupportedLanguage,
    /// The parser failed to produce a syntax tree.
    ParseFailed,
    /// File content was not loaded (for example suppressed by policy).
    ContentUnavailable,
    /// The semantic time or match budget ran out before the file was evaluated.
    BudgetExhausted,
    /// A value introduced by a newer rdump that this version does not know.
    #[serde(other, skip_serializing)]
    #[schemars(skip)]
    Unknown,
}

/// Plain-language statement of the coordinate conventions used in match data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MatchCoordinateSemantics {
    /// Convention for `start_line`/`end_line` (currently "1-indexed lines").
    pub line_numbers: String,
    /// Convention for `start_column`/`end_column` (currently 0-indexed byte
    /// offsets within the line).
    pub columns: String,
    /// Convention for `byte_range` (currently 0-indexed byte offsets within the file).
    pub byte_ranges: String,
}

/// Preset bundle of time budgets (and, for `batch`, an error mode) tuned for a
/// kind of caller. A profile only fills fields the request left unset, and it
/// never changes output [`Limits`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionProfile {
    /// A human at a terminal: no extra budgets.
    Interactive,
    /// Unattended scripts: 60 s execution and 5 s per-file semantic budgets, and
    /// `fail_fast` when `error_mode` is omitted.
    Batch,
    /// Automated agents (for example MCP clients): 15 s execution and 1.5 s
    /// per-file semantic budgets, at most 25 semantic matches per file.
    Agent,
}

/// Shape of each item in [`SearchResponse::results`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum OutputMode {
    /// Matching paths with metadata only.
    Paths,
    /// Match coordinates (and optionally text) per file.
    Matches,
    /// Matches with surrounding context lines.
    Snippets,
    /// Whole file content plus match coordinates.
    Full,
    /// Per-file match counts without match data.
    Summary,
    /// Definition signatures (without bodies) per file; see [`SearchItem::Outline`].
    Outline,
}

/// SQL dialect used to select the tree-sitter grammar for `.sql` files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SqlDialectOption {
    /// Dialect-neutral SQL grammar.
    Generic,
    /// PostgreSQL.
    Postgres,
    /// MySQL / MariaDB.
    Mysql,
    /// SQLite.
    Sqlite,
}

/// What to do when an individual file fails during a search.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorMode {
    /// Record the error, continue with other files (default).
    #[default]
    SkipErrors,
    /// Abort the whole search at the first file error.
    FailFast,
}

/// How snippet text represents line endings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SnippetMode {
    /// Line endings are normalized to `\n`.
    Normalized,
    /// The file's original line endings are kept (default).
    #[default]
    PreserveLineEndings,
}

/// How semantic predicate values (for example `func:name`) are compared.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SemanticMatchMode {
    /// Exact, case-sensitive equality (default).
    #[default]
    Exact,
    /// Equality ignoring case (Unicode lowercase, as `contains:`).
    CaseInsensitive,
    /// The captured name starts with the value.
    Prefix,
    /// The value is a regular expression matched against the captured name.
    Regex,
    /// The value is a glob-style wildcard pattern (`*`, `?`).
    Wildcard,
}

/// A single limit setting.
///
/// On the wire a limit is a non-negative integer or `null`. Deserializing
/// `null` yields [`LimitValue::Unlimited`]; an omitted field (via
/// `#[serde(default)]` on the container) yields [`LimitValue::Unset`], meaning
/// "use the profile default". `Unlimited` serializes as `null`.
///
/// `Unset` has no wire form: inside [`Limits`] an `Unset` field is omitted, and
/// serializing an `Unset` value anywhere else is an error (it would otherwise be
/// written as `null` and read back as `Unlimited`). For the same reason, do not
/// wrap a `LimitValue` in `Option`: `Some(Unlimited)` and `None` are both `null`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LimitValue {
    /// Not specified; the execution profile's default applies.
    #[default]
    Unset,
    /// Explicitly no limit.
    Unlimited,
    /// An explicit maximum.
    Value(usize),
}

impl LimitValue {
    /// Whether this limit was left unspecified.
    #[must_use]
    pub const fn is_unset(&self) -> bool {
        matches!(self, Self::Unset)
    }
}

/// The wire format is a non-negative integer or `null`, matching the hand-written
/// serde implementation (not the enum's Rust shape).
impl JsonSchema for LimitValue {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("LimitValue")
    }

    fn json_schema(_generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": ["integer", "null"],
            "format": "uint",
            "minimum": 0
        })
    }
}

impl Serialize for LimitValue {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::Value(value) => {
                let value = u64::try_from(*value).map_err(serde::ser::Error::custom)?;
                serializer.serialize_u64(value)
            },
            Self::Unlimited => serializer.serialize_none(),
            Self::Unset => Err(serde::ser::Error::custom(
                "LimitValue::Unset has no wire form; omit the field instead",
            )),
        }
    }
}

impl<'de> Deserialize<'de> for LimitValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = Option::<usize>::deserialize(deserializer)?;
        Ok(match value {
            Some(value) => Self::Value(value),
            None => Self::Unlimited,
        })
    }
}

/// Output limits for a search. Omitted fields use the profile default.
///
/// `Limits` also appears in responses (for example
/// [`CapabilityMetadata::default_limits`]), so the type itself ignores unknown fields:
/// a newer server may report a limit this version does not know. Requests are strict
/// instead: [`SearchRequest::limits`] is read with [`deserialize_request_limits`], so a
/// misspelled limit (for example `max_result`) is an error rather than silently running
/// with the default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Limits {
    /// Maximum number of result items (files) returned.
    #[serde(default, skip_serializing_if = "LimitValue::is_unset")]
    pub max_results: LimitValue,
    /// Maximum number of matches reported per file.
    #[serde(default, skip_serializing_if = "LimitValue::is_unset")]
    pub max_matches_per_file: LimitValue,
    /// Maximum bytes of file content loaded or returned per file.
    #[serde(default, skip_serializing_if = "LimitValue::is_unset")]
    pub max_bytes_per_file: LimitValue,
    /// Maximum total bytes of content returned across all results.
    #[serde(default, skip_serializing_if = "LimitValue::is_unset")]
    pub max_total_bytes: LimitValue,
    /// Maximum estimated tokens of result text per page: the sum of the items'
    /// `tokens_estimate` (see [`TOKEN_ESTIMATOR`]). At least one item is always returned;
    /// a page cut by it has `truncation_reason: "token_budget"`. Unset means unlimited.
    #[serde(default, skip_serializing_if = "LimitValue::is_unset")]
    pub max_total_tokens: LimitValue,
    /// Maximum bytes of text returned for a single match.
    #[serde(default, skip_serializing_if = "LimitValue::is_unset")]
    pub max_match_bytes: LimitValue,
    /// Maximum bytes of text returned for a single snippet.
    #[serde(default, skip_serializing_if = "LimitValue::is_unset")]
    pub max_snippet_bytes: LimitValue,
    /// Maximum number of per-file errors recorded before stopping.
    #[serde(default, skip_serializing_if = "LimitValue::is_unset")]
    pub max_errors: LimitValue,
}

/// The request-side wire form of [`Limits`]: the same fields, unknown fields rejected.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StrictLimits {
    #[serde(default)]
    max_results: LimitValue,
    #[serde(default)]
    max_matches_per_file: LimitValue,
    #[serde(default)]
    max_bytes_per_file: LimitValue,
    #[serde(default)]
    max_total_bytes: LimitValue,
    #[serde(default)]
    max_total_tokens: LimitValue,
    #[serde(default)]
    max_match_bytes: LimitValue,
    #[serde(default)]
    max_snippet_bytes: LimitValue,
    #[serde(default)]
    max_errors: LimitValue,
}

impl From<StrictLimits> for Limits {
    fn from(strict: StrictLimits) -> Self {
        Self {
            max_results: strict.max_results,
            max_matches_per_file: strict.max_matches_per_file,
            max_bytes_per_file: strict.max_bytes_per_file,
            max_total_bytes: strict.max_total_bytes,
            max_total_tokens: strict.max_total_tokens,
            max_match_bytes: strict.max_match_bytes,
            max_snippet_bytes: strict.max_snippet_bytes,
            max_errors: strict.max_errors,
        }
    }
}

/// The result of [`deserialize_request_limits`].
pub type RequestLimitsResult<E> = Result<Option<Limits>, E>;

/// Deserializes an optional request-side [`Limits`], rejecting unknown fields.
///
/// Use with `#[serde(default, deserialize_with = "...")]` on request types that embed
/// `Option<Limits>` (as [`SearchRequest::limits`] does); pair it with
/// [`request_limits_schema`] so the published schema says the object is closed.
///
/// # Errors
/// Fails on an unknown field or an invalid limit value.
pub fn deserialize_request_limits<'de, D>(deserializer: D) -> RequestLimitsResult<D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<StrictLimits>::deserialize(deserializer)?.map(Limits::from))
}

/// JSON Schema for an optional request-side [`Limits`]: the `Limits` object with
/// `additionalProperties: false`, or `null`.
pub fn request_limits_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    let mut object = Limits::json_schema(generator);
    let _previous = object.insert(
        "additionalProperties".to_string(),
        schemars::Schema::from(false).to_value(),
    );
    schemars::json_schema!({ "anyOf": [object, { "type": "null" }] })
}

/// Schema stand-in for [`SearchRequest::limits`] (see [`request_limits_schema`]).
struct RequestLimitsSchema;

impl JsonSchema for RequestLimitsSchema {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("RequestLimits")
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        request_limits_schema(generator)
    }
}

/// How paths are rendered in result `path` fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PathDisplayMode {
    /// Relative to the current working directory.
    Relative,
    /// Absolute host path.
    Absolute,
    /// Relative to the search root.
    RootRelative,
}

/// How line endings are represented in returned text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LineEndingMode {
    /// Keep the file's original line endings.
    Preserve,
    /// Normalize line endings to `\n`.
    Normalize,
}

/// A search request, as accepted by the SDK and the MCP `search` tool.
///
/// Unknown fields are rejected, so a misspelled budget or limit is an error instead of
/// silently running with the default. (The MCP `search` tool accepts its own argument
/// type, which stays open to client-added fields, and builds this request from it.)
/// All fields except `query` are optional. [`Default`] matches the serde defaults, so
/// `..Default::default()` and an omitted JSON field mean the same thing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SearchRequest {
    /// RQL query string (for example `ext:rs & func:main`). May be empty when
    /// presets supply the query.
    pub query: String,
    /// Directory to search; defaults to the current working directory.
    #[serde(default)]
    pub root: Option<String>,
    /// Named presets from configuration, combined with `query`.
    #[serde(default)]
    pub presets: Vec<String>,
    /// Do not honor `.gitignore`/ignore files.
    #[serde(default)]
    pub no_ignore: bool,
    /// Include hidden files and directories.
    #[serde(default)]
    pub hidden: bool,
    /// Maximum directory depth below `root` to walk.
    #[serde(default)]
    pub max_depth: Option<usize>,
    /// SQL dialect for semantic predicates on SQL files.
    #[serde(default)]
    pub sql_dialect: Option<SqlDialectOption>,
    /// Fail immediately when a dialect-specific SQL parser fails instead of
    /// falling back to generic SQL.
    #[serde(default)]
    pub sql_strict: bool,
    /// Result shape; defaults per surface.
    #[serde(default)]
    pub output: Option<OutputMode>,
    /// Output limits; omitted limits use the execution profile defaults. Unknown limit
    /// names are rejected.
    #[serde(default, deserialize_with = "deserialize_request_limits")]
    #[schemars(with = "RequestLimitsSchema")]
    pub limits: Option<Limits>,
    /// Lines of context around matches in snippet output.
    #[serde(default)]
    pub context_lines: Option<usize>,
    /// Per-file error handling. When omitted, the execution profile decides
    /// (`batch` uses `fail_fast`); otherwise `skip_errors`. An explicit value is
    /// never overridden by a profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_mode: Option<ErrorMode>,
    /// Overall wall-clock budget for the search, in milliseconds. When omitted
    /// (or `0`) and no profile supplies one, the `RDUMP_MAX_SEARCH_MILLIS`
    /// environment variable of the process running the search is used, if set.
    #[serde(default)]
    pub execution_budget_ms: Option<u64>,
    /// Per-file semantic (tree-sitter) evaluation budget, in milliseconds.
    #[serde(default)]
    pub semantic_budget_ms: Option<u64>,
    /// Maximum semantic matches collected per file.
    #[serde(default)]
    pub max_semantic_matches_per_file: Option<usize>,
    /// Language id to use for extensionless or ambiguous files.
    #[serde(default)]
    pub language_override: Option<String>,
    /// Comparison mode for semantic predicate values.
    #[serde(default)]
    pub semantic_match_mode: SemanticMatchMode,
    /// Line-ending handling for snippets.
    #[serde(default)]
    pub snippet_mode: SnippetMode,
    /// Surface semantic parse failures as hard errors.
    #[serde(default)]
    pub semantic_strict: bool,
    /// Make path canonicalization fallback a hard error.
    #[serde(default)]
    pub strict_path_resolution: bool,
    /// Preset bundle of budgets (and the `batch` error mode); explicit fields win.
    #[serde(default)]
    pub execution_profile: Option<ExecutionProfile>,
    /// Number of leading results to skip (pagination).
    #[serde(default)]
    pub offset: usize,
    /// Opaque token from a previous response's `continuation_token` to fetch the next page.
    #[serde(default)]
    pub continuation_token: Option<String>,
    /// Record file metadata during evaluation and emit drift diagnostics when
    /// a file changes before materialization (default true).
    #[serde(default = "default_true")]
    pub snapshot_drift_detection: bool,
    /// Emit diagnostics explaining ignore-rule decisions.
    #[serde(default)]
    pub ignore_debug: bool,
    /// Emit diagnostics explaining language detection.
    #[serde(default)]
    pub language_debug: bool,
    /// Emit diagnostics tracing SQL dialect selection.
    #[serde(default)]
    pub sql_trace: bool,
    /// Path rendering for result `path` fields.
    #[serde(default)]
    pub path_display: Option<PathDisplayMode>,
    /// Line-ending handling for returned text.
    #[serde(default)]
    pub line_endings: Option<LineEndingMode>,
    /// Include matched text in match items (default true).
    #[serde(default = "default_true")]
    pub include_match_text: bool,
    /// With `output: outline`, list every definition in each matched file instead of
    /// only the definitions that contain a match.
    #[serde(default)]
    pub outline_all: bool,
    /// Estimator for every token count and for [`Limits::max_total_tokens`]; omitted means
    /// [`TokenEstimatorKind::BytesDiv4`]. An estimator this build does not include (see
    /// [`CapabilityMetadata::token_estimators`]) is an `invalid_request` error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_estimator: Option<TokenEstimatorKind>,
}

impl Default for SearchRequest {
    fn default() -> Self {
        Self {
            query: String::new(),
            root: None,
            presets: Vec::new(),
            no_ignore: false,
            hidden: false,
            max_depth: None,
            sql_dialect: None,
            sql_strict: false,
            output: None,
            limits: None,
            context_lines: None,
            error_mode: None,
            execution_budget_ms: None,
            semantic_budget_ms: None,
            max_semantic_matches_per_file: None,
            language_override: None,
            semantic_match_mode: SemanticMatchMode::default(),
            snippet_mode: SnippetMode::default(),
            semantic_strict: false,
            strict_path_resolution: false,
            execution_profile: None,
            offset: 0,
            continuation_token: None,
            snapshot_drift_detection: default_true(),
            ignore_debug: false,
            language_debug: false,
            sql_trace: false,
            path_display: None,
            line_endings: None,
            include_match_text: default_true(),
            outline_all: false,
            token_estimator: None,
        }
    }
}

/// Stable machine-readable error category.
///
/// New variants may be added in minor releases. Rust code must match with a wildcard
/// arm; a value this version does not know deserializes as `Unknown`, so an older
/// client still parses a response from a newer server. rdump never produces `Unknown`,
/// and serializing it is an error (the original value is not kept, so writing anything
/// would misreport it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ErrorCode {
    /// The request was malformed or had invalid field values.
    InvalidRequest,
    /// The query string did not parse. Not produced since 0.2.0: rdump and `rdump-mcp` report
    /// parse failures as [`ErrorCode::QueryValidation`]; kept so older payloads still parse.
    QuerySyntax,
    /// The query parsed but is semantically invalid (for example an unknown predicate).
    QueryValidation,
    /// Configuration could not be loaded or is invalid.
    Config,
    /// A failure while executing the search (I/O, backend).
    SearchExecution,
    /// The execution budget was exceeded.
    SearchBudgetExceeded,
    /// The search was cancelled before completion.
    SearchCancelled,
    /// A background search task failed to join (panicked or was aborted).
    AsyncJoin,
    /// A language-specific feature was requested for an unsupported language.
    UnsupportedLanguage,
    /// An unexpected internal error (a bug).
    Internal,
    /// A value introduced by a newer rdump that this version does not know.
    #[serde(other, skip_serializing)]
    #[schemars(skip)]
    Unknown,
}

/// Guidance for recovering from an error.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ErrorRemediation {
    /// Whether retrying the same request may succeed.
    pub retryable: bool,
    /// Suggested next step for the caller, when one is known.
    pub suggested_action: Option<String>,
    /// Link to relevant documentation, when available.
    pub docs_uri: Option<String>,
}

/// A structured error returned by any rdump surface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ContractError {
    /// Machine-readable category.
    pub code: ErrorCode,
    /// Human-readable description.
    pub message: String,
    /// Request field the error refers to, when applicable.
    pub field: Option<String>,
    /// Recovery guidance.
    pub remediation: ErrorRemediation,
}

/// Counters and timings describing a search execution.
///
/// Counts are numbers of files/entries unless stated otherwise; durations are
/// wall-clock milliseconds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SearchStats {
    /// Result items (files) returned in this response.
    pub returned_files: usize,
    /// Matches returned across all result items.
    pub returned_matches: usize,
    /// Bytes of content/text returned across all result items.
    pub returned_bytes: usize,
    /// Per-file errors recorded.
    pub errors: usize,
    /// Returned results that matched as whole files.
    pub whole_file_results: usize,
    /// Returned results that matched at specific ranges.
    pub ranged_results: usize,
    /// Files discovered by the directory walk.
    pub candidate_files: usize,
    /// Candidates rejected by metadata prefilters before content evaluation.
    pub prefiltered_files: usize,
    /// Files whose content predicates were evaluated.
    pub evaluated_files: usize,
    /// Files that matched the query.
    pub matched_files: usize,
    /// Match ranges found across matched files.
    pub matched_ranges: usize,
    /// Entries skipped because they are hidden.
    pub hidden_skipped: usize,
    /// Entries skipped by ignore rules.
    pub ignore_skipped: usize,
    /// Entries skipped because they exceed `max_depth`.
    pub max_depth_skipped: usize,
    /// Entries that could not be read.
    pub unreadable_entries: usize,
    /// Entries excluded because they resolve outside the search root.
    pub root_boundary_excluded: usize,
    /// Matched files whose content was withheld for exceeding size limits.
    pub suppressed_too_large: usize,
    /// Matched files whose content was withheld because it is binary.
    pub suppressed_binary: usize,
    /// Matched files whose content was withheld because it looks like a secret.
    pub suppressed_secret_like: usize,
    /// Diagnostics emitted.
    pub diagnostics: usize,
    /// Time spent walking directories, in milliseconds.
    pub walk_millis: u64,
    /// Time spent in metadata prefilters, in milliseconds.
    pub prefilter_millis: u64,
    /// Time spent evaluating predicates, in milliseconds.
    pub evaluate_millis: u64,
    /// Time spent materializing result items, in milliseconds.
    pub materialize_millis: u64,
    /// Files for which semantic parsing failed.
    pub semantic_parse_failures: usize,
    /// Files for which the semantic budget was exhausted.
    pub semantic_budget_exhaustions: usize,
    /// Tree-sitter query cache hits.
    pub query_cache_hits: usize,
    /// Tree-sitter query cache misses.
    pub query_cache_misses: usize,
    /// Syntax-tree cache hits.
    pub tree_cache_hits: usize,
    /// Syntax-tree cache misses.
    pub tree_cache_misses: usize,
    /// Time spent waiting for the concurrent-search semaphore, in milliseconds.
    pub semaphore_wait_millis: u64,
    /// Semantic parse failures keyed by language id.
    pub semantic_parse_failures_by_language: BTreeMap<String, usize>,
    /// Files whose syntax tree was mostly parse errors, so semantic matches in them may be
    /// missing (each also gets a `semantic_degraded` warning diagnostic).
    pub semantic_degraded_parses: usize,
    /// Mostly-error parses keyed by language id.
    pub semantic_degraded_parses_by_language: BTreeMap<String, usize>,
    /// Directories contributing the most candidate files.
    pub directory_hotspots: Vec<DirectoryHotspot>,
}

/// A directory and how many candidate files it contributed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DirectoryHotspot {
    /// Directory path.
    pub path: String,
    /// Candidate files discovered under the directory.
    pub candidate_files: usize,
}

/// A non-fatal note about the search (skipped content, debug traces, warnings).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SearchDiagnostic {
    /// Severity, for example `info` or `warning`.
    pub level: String,
    /// Diagnostic category identifier.
    pub kind: String,
    /// Human-readable description.
    pub message: String,
    /// File the diagnostic refers to, when applicable.
    pub path: Option<String>,
}

/// The complete response to a search request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SearchResponse {
    /// Contract version; equals [`SCHEMA_VERSION`].
    pub schema_version: String,
    /// Resource URI documenting this schema (for example `rdump://docs/sdk`).
    pub schema_reference: String,
    /// Overall outcome.
    pub status: SearchStatus,
    /// Coordinate conventions for match data.
    pub coordinate_semantics: MatchCoordinateSemantics,
    /// Query as supplied by the caller.
    pub query: String,
    /// Query actually executed after combining presets and normalization.
    pub effective_query: String,
    /// Search root that was used.
    pub root: String,
    /// Shape of the items in `results`.
    pub output: OutputMode,
    /// Error handling mode that was applied.
    pub error_mode: ErrorMode,
    /// Result items for this page.
    pub results: Vec<SearchItem>,
    /// Estimated tokens of the page's result text: the sum of the items'
    /// `tokens_estimate` (items without text count 0). This is what
    /// [`Limits::max_total_tokens`] budgets.
    #[serde(default)]
    pub estimated_tokens: usize,
    /// Name of the estimator behind every token count in this response; equals
    /// [`TOKEN_ESTIMATOR`] for this version.
    #[serde(default)]
    pub token_estimator: String,
    /// Execution counters and timings.
    pub stats: SearchStats,
    /// Non-fatal diagnostics.
    pub diagnostics: Vec<SearchDiagnostic>,
    /// Per-file or request errors.
    pub errors: Vec<ContractError>,
    /// Whether results were cut short by a limit or budget.
    pub truncated: bool,
    /// Why results were truncated, when `truncated` is true.
    pub truncation_reason: Option<String>,
    /// Offset to request for the next page, when more results exist.
    pub next_offset: Option<usize>,
    /// Opaque token to fetch the next page, when more results exist.
    pub continuation_token: Option<String>,
    /// Number of results per page, when the response is paginated.
    pub page_size: Option<usize>,
}

/// One result item; the `kind` tag matches the requested [`OutputMode`].
///
/// Common fields: `path` (rendered per `path_display`), `file` (identity),
/// `fingerprint` (opaque change-detection token for the file, reproducible across rdump builds and platforms for the same path and metadata), `result_kind`,
/// and `item_truncated` (whether this item was shortened by limits).
/// `content_state` describes whether content was loaded or withheld by policy
/// (absent when not applicable); `semantic_skip_reasons` lists why semantic
/// predicates were not evaluated.
///
/// Response-only: new item kinds may be added in minor releases. Rust code must match
/// with a wildcard arm; an unknown `kind` deserializes as [`SearchItem::Unknown`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "lowercase")]
#[non_exhaustive]
pub enum SearchItem {
    /// A matching path with metadata.
    Path {
        /// Rendered path.
        path: String,
        /// File identity.
        file: FileIdentity,
        /// Opaque change-detection token.
        fingerprint: String,
        /// Filesystem metadata.
        metadata: PathMetadata,
        /// Whole-file or ranged match.
        result_kind: ResultKind,
        /// Whether this item was shortened by limits.
        item_truncated: bool,
    },
    /// Per-file match counts.
    Summary {
        /// Rendered path.
        path: String,
        /// File identity.
        file: FileIdentity,
        /// Opaque change-detection token.
        fingerprint: String,
        /// Number of matches in the file.
        matches: usize,
        /// Whether the file matched as a whole.
        whole_file_match: bool,
        /// Whole-file or ranged match.
        result_kind: ResultKind,
        /// Whether the match count was capped by `max_matches_per_file`.
        matches_truncated: bool,
        /// Content load state, when applicable.
        content_state: Option<String>,
        /// Diagnostics recorded for this file.
        diagnostic_count: usize,
        /// Why semantic predicates were skipped for this file.
        semantic_skip_reasons: Vec<SemanticSkipReason>,
        /// Whether this item was shortened by limits.
        item_truncated: bool,
    },
    /// Match coordinates (and optionally text).
    Matches {
        /// Rendered path.
        path: String,
        /// File identity.
        file: FileIdentity,
        /// Opaque change-detection token.
        fingerprint: String,
        /// Matches in the file.
        matches: Vec<MatchInfo>,
        /// Estimated tokens of the matches' `text` (see [`TOKEN_ESTIMATOR`]); `None` when
        /// no match carries text (`include_match_text` is false or content is withheld).
        #[serde(default)]
        tokens_estimate: Option<usize>,
        /// Whether the file matched as a whole.
        whole_file_match: bool,
        /// Whole-file or ranged match.
        result_kind: ResultKind,
        /// Whether `matches` was capped by `max_matches_per_file`.
        matches_truncated: bool,
        /// Content load state, when applicable.
        content_state: Option<String>,
        /// Diagnostics recorded for this file.
        diagnostic_count: usize,
        /// Why semantic predicates were skipped for this file.
        semantic_skip_reasons: Vec<SemanticSkipReason>,
        /// Whether this item was shortened by limits.
        item_truncated: bool,
    },
    /// Matches with context lines.
    Snippets {
        /// Rendered path.
        path: String,
        /// File identity.
        file: FileIdentity,
        /// Opaque change-detection token.
        fingerprint: String,
        /// Context snippets around matches.
        snippets: Vec<Snippet>,
        /// Estimated tokens of the snippets' `text` (see [`TOKEN_ESTIMATOR`]); always
        /// present for this kind.
        #[serde(default)]
        tokens_estimate: Option<usize>,
        /// Whether the file matched as a whole.
        whole_file_match: bool,
        /// Whole-file or ranged match.
        result_kind: ResultKind,
        /// Whether matches were capped by `max_matches_per_file`.
        matches_truncated: bool,
        /// Content load state, when applicable.
        content_state: Option<String>,
        /// Diagnostics recorded for this file.
        diagnostic_count: usize,
        /// Why semantic predicates were skipped for this file.
        semantic_skip_reasons: Vec<SemanticSkipReason>,
        /// Whether this item was shortened by limits.
        item_truncated: bool,
    },
    /// Whole file content with match coordinates.
    Full {
        /// Rendered path.
        path: String,
        /// File identity.
        file: FileIdentity,
        /// Opaque change-detection token.
        fingerprint: String,
        /// File content (possibly truncated; see `content_truncated`).
        content: String,
        /// Estimated tokens of `content` (see [`TOKEN_ESTIMATOR`]); always present for this
        /// kind, `Some(0)` when content is withheld.
        #[serde(default)]
        tokens_estimate: Option<usize>,
        /// Matches in the file.
        matches: Vec<MatchInfo>,
        /// Whether `content` was cut by byte limits.
        content_truncated: bool,
        /// Whether `matches` was capped by `max_matches_per_file`.
        matches_truncated: bool,
        /// Whole-file or ranged match.
        result_kind: ResultKind,
        /// Content load state, when applicable.
        content_state: Option<String>,
        /// Diagnostics recorded for this file.
        diagnostic_count: usize,
        /// Why semantic predicates were skipped for this file.
        semantic_skip_reasons: Vec<SemanticSkipReason>,
        /// Whether this item was shortened by limits.
        item_truncated: bool,
    },
    /// Definition signatures (without bodies) in a matched file.
    ///
    /// By default `definitions` lists the definitions that contain a match (a `func:`
    /// match lists that function and any class or module around it); a whole-file
    /// match lists every definition, as does [`SearchRequest::outline_all`].
    Outline {
        /// Rendered path.
        path: String,
        /// File identity.
        file: FileIdentity,
        /// Opaque change-detection token.
        fingerprint: String,
        /// Definitions in source order.
        definitions: Vec<OutlineEntry>,
        /// Estimated tokens of the definitions' `signature` text (see [`TOKEN_ESTIMATOR`]);
        /// always present for this kind.
        #[serde(default)]
        tokens_estimate: Option<usize>,
        /// Whether the file matched as a whole.
        whole_file_match: bool,
        /// Whole-file or ranged match.
        result_kind: ResultKind,
        /// Content load state, when applicable.
        content_state: Option<String>,
        /// Diagnostics recorded for this file.
        diagnostic_count: usize,
        /// Why semantic predicates (or the outline itself) were skipped for this file.
        semantic_skip_reasons: Vec<SemanticSkipReason>,
        /// Whether `definitions` was capped by `max_matches_per_file`, a signature was
        /// shortened, or the outline stopped at its time budget.
        item_truncated: bool,
    },
    /// An item kind introduced by a newer rdump that this version does not know; its
    /// fields are discarded. Never produced by rdump; serializing it is an error.
    #[serde(other, skip_serializing)]
    #[schemars(skip)]
    Unknown,
}

impl SearchItem {
    /// The item's rendered path, or `None` for [`SearchItem::Unknown`].
    #[must_use]
    pub fn path(&self) -> Option<&str> {
        match self {
            Self::Path { path, .. }
            | Self::Summary { path, .. }
            | Self::Matches { path, .. }
            | Self::Snippets { path, .. }
            | Self::Full { path, .. }
            | Self::Outline { path, .. } => Some(path),
            Self::Unknown => None,
        }
    }

    /// The token estimate of the text the item carries, when it carries text.
    #[must_use]
    pub fn tokens_estimate(&self) -> Option<usize> {
        match self {
            Self::Matches {
                tokens_estimate, ..
            }
            | Self::Snippets {
                tokens_estimate, ..
            }
            | Self::Full {
                tokens_estimate, ..
            }
            | Self::Outline {
                tokens_estimate, ..
            } => *tokens_estimate,
            Self::Path { .. } | Self::Summary { .. } | Self::Unknown => None,
        }
    }
}

/// One match within a file.
///
/// This is a data-transfer type: rdump produces values that follow the documented
/// coordinate conventions, but deserialization does not check them (for example that
/// lines are 1-indexed or that `byte_range[0] <= byte_range[1]`). Validate input from an
/// untrusted producer before relying on these invariants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MatchInfo {
    /// First line of the match (1-indexed).
    pub start_line: usize,
    /// Last line of the match (1-indexed, inclusive).
    pub end_line: usize,
    /// Byte offset of the match start within `start_line` (0-indexed).
    pub start_column: usize,
    /// Byte offset of the match end within `end_line` (0-indexed).
    pub end_column: usize,
    /// `[start, end)` byte offsets of the match within the file (0-indexed).
    pub byte_range: [usize; 2],
    /// Matched text; absent when `include_match_text` is false or content is withheld.
    pub text: Option<String>,
    /// Whether `text` was cut by `max_match_bytes`.
    pub text_truncated: bool,
}

/// One definition in a [`SearchItem::Outline`].
///
/// Like [`MatchInfo`], an unchecked data-transfer type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OutlineEntry {
    /// The predicate whose query found the definition (`func`, `class`, `struct`, ...;
    /// `def` when only a language's own `def:` patterns did, e.g. OCaml values or HTML tags).
    pub kind: String,
    /// The definition's name as written in the source.
    pub name: String,
    /// First line of the definition (1-indexed).
    pub start_line: usize,
    /// Last line of the definition, body included (1-indexed, inclusive).
    pub end_line: usize,
    /// The definition's text up to its body, with whitespace runs collapsed to one
    /// space; the first line when the grammar has no body to split off.
    pub signature: String,
    /// Whether `signature` was cut at the signature byte limit.
    pub signature_truncated: bool,
}

/// A block of lines around one or more matches.
///
/// Like [`MatchInfo`], an unchecked data-transfer type: deserialization does not verify
/// the documented line conventions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Snippet {
    /// First line included in the snippet (1-indexed).
    pub start_line: usize,
    /// Last line included in the snippet (1-indexed, inclusive).
    pub end_line: usize,
    /// First line of the underlying match (1-indexed).
    pub match_start_line: usize,
    /// Last line of the underlying match (1-indexed, inclusive).
    pub match_end_line: usize,
    /// Snippet text.
    pub text: String,
    /// Whether `text` was cut by `max_snippet_bytes`.
    pub text_truncated: bool,
    /// Line ending used in `text` (for example `\n` or `\r\n`).
    pub line_ending: String,
}

/// Predicates supported for a language, grouped by evaluation category.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LanguagePredicates {
    /// Metadata predicates (path, size, time).
    pub metadata: Vec<String>,
    /// Content predicates (text and regex).
    pub content: Vec<String>,
    /// Semantic predicates backed by tree-sitter.
    pub semantic: Vec<String>,
}

/// Capabilities of one supported language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LanguageInfo {
    /// Stable language id used by `language_override`.
    pub id: String,
    /// Human-readable language name.
    pub name: String,
    /// File extensions mapped to this language (without the leading dot).
    pub extensions: Vec<String>,
    /// Alternative ids accepted for the language.
    pub aliases: Vec<String>,
    /// Support tier.
    pub support_tier: LanguageSupportTier,
    /// Supported predicates.
    pub predicates: LanguagePredicates,
    /// Known limitations of semantic predicates for this language.
    pub semantic_caveats: Vec<String>,
    /// Definition outline support: `signatures` (up to the body), `partial` (opening line
    /// or name only), or `none`.
    #[serde(default)]
    pub outline: String,
}

/// One RQL predicate and its names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PredicateDescriptor {
    /// Canonical predicate name.
    pub name: String,
    /// Evaluation category (`metadata`, `content`, `semantic`, ...).
    pub category: String,
    /// Accepted alternative names.
    pub aliases: Vec<String>,
    /// Alternative names that still work but are scheduled for removal.
    pub deprecated_aliases: Vec<String>,
}

/// Machine-readable list of every RQL predicate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PredicateCatalog {
    /// Contract version; equals [`SCHEMA_VERSION`].
    pub schema_version: String,
    /// All predicates.
    pub predicates: Vec<PredicateDescriptor>,
}

/// Machine-readable language support matrix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LanguageCapabilityMatrix {
    /// Contract version; equals [`SCHEMA_VERSION`].
    pub schema_version: String,
    /// Description of how semantic predicates map to tree-sitter captures.
    pub capture_convention: String,
    /// Supported languages.
    pub languages: Vec<LanguageInfo>,
}

/// Reference card for the RQL query language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RqlReference {
    /// Contract version; equals [`SCHEMA_VERSION`].
    pub schema_version: String,
    /// Boolean operators and grouping syntax.
    pub operators: Vec<String>,
    /// Usage notes.
    pub notes: Vec<String>,
    /// Predicate aliases.
    pub aliases: Vec<String>,
    /// Predicates scheduled for removal.
    pub deprecated_predicates: Vec<String>,
    /// Metadata predicate names.
    pub metadata_predicates: Vec<String>,
    /// Content predicate names.
    pub content_predicates: Vec<String>,
    /// Semantic predicate names.
    pub semantic_predicates: Vec<String>,
    /// React-specific semantic predicate names.
    pub react_predicates: Vec<String>,
    /// Example queries.
    pub examples: Vec<String>,
}

/// Documentation of one field in an SDK type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FieldDoc {
    /// Field name.
    pub name: String,
    /// What the field controls.
    pub description: String,
    /// Default value, rendered as text.
    pub default: String,
}

/// Documentation of one SDK function.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FunctionDoc {
    /// Function name.
    pub name: String,
    /// Rust signature, rendered as text.
    pub signature: String,
    /// What the function does.
    pub description: String,
}

/// Documentation of one SDK type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TypeDoc {
    /// Type name.
    pub name: String,
    /// What the type represents.
    pub description: String,
    /// Documented fields.
    pub fields: Vec<FieldDoc>,
}

/// Machine-readable SDK reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SdkReference {
    /// Contract version; equals [`SCHEMA_VERSION`].
    pub schema_version: String,
    /// Public entry points.
    pub functions: Vec<FunctionDoc>,
    /// Public types.
    pub types: Vec<TypeDoc>,
    /// Usage notes.
    pub notes: Vec<String>,
}

/// Result of validating a query without running it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ValidateQueryResponse {
    /// Contract version; equals [`SCHEMA_VERSION`].
    pub schema_version: String,
    /// Whether the query is valid.
    pub valid: bool,
    /// Normalized form of the query, when valid.
    pub normalized_query: Option<String>,
    /// Non-fatal warnings (for example deprecated predicates).
    pub warnings: Vec<String>,
    /// Validation errors, when invalid.
    pub errors: Vec<ContractError>,
}

/// Static description of server capabilities and defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CapabilityMetadata {
    /// Contract version; equals [`SCHEMA_VERSION`].
    pub schema_version: String,
    /// Output modes the surface accepts. When parsing a newer server's metadata, modes
    /// this version does not know are dropped (it could not request them anyway).
    #[serde(deserialize_with = "deserialize_known_values")]
    pub supported_outputs: Vec<OutputMode>,
    /// Context lines used when a snippet request omits `context_lines`.
    pub default_context_lines: usize,
    /// Stability tier of each public surface.
    pub stability: Vec<SurfaceStability>,
    /// Limits applied when a request omits them.
    pub default_limits: Limits,
    /// Coordinate conventions for match data.
    pub coordinate_semantics: MatchCoordinateSemantics,
    /// Execution profiles the surface accepts. When parsing a newer server's metadata,
    /// profiles this version does not know are dropped.
    #[serde(deserialize_with = "deserialize_known_values")]
    pub execution_profiles: Vec<ExecutionProfile>,
    /// Default estimator behind every token count ([`TOKEN_ESTIMATOR`]); budget pages with
    /// [`Limits::max_total_tokens`].
    #[serde(default)]
    pub token_estimator: String,
    /// Every estimator this build accepts in [`SearchRequest::token_estimator`], by wire
    /// name; `o200k_base` appears only in builds with the `tokenizer` feature.
    #[serde(default)]
    pub token_estimators: Vec<String>,
}

/// The result of [`deserialize_known_values`].
type KnownValuesResult<T, E> = Result<Vec<T>, E>;

/// One element of a response list: a value this version knows, or anything else.
#[derive(Deserialize)]
#[serde(untagged)]
enum KnownOrIgnored<T> {
    Known(T),
    Ignored(serde::de::IgnoredAny),
}

/// Deserializes a response-side list of request enums (for example
/// [`CapabilityMetadata::supported_outputs`]), dropping values this version does not know,
/// so a newer server's list still parses. The enums themselves stay strict, so a request
/// naming an unknown value is still rejected.
fn deserialize_known_values<'de, D, T>(deserializer: D) -> KnownValuesResult<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Vec::<KnownOrIgnored<T>>::deserialize(deserializer)?
        .into_iter()
        .filter_map(|value| match value {
            KnownOrIgnored::Known(value) => Some(value),
            KnownOrIgnored::Ignored(_) => None,
        })
        .collect())
}

/// Envelope for a request that failed before producing a search response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ErrorEnvelope {
    /// Contract version; equals [`SCHEMA_VERSION`].
    pub schema_version: String,
    /// Outcome category (for example `invalid_query`).
    pub status: SearchStatus,
    /// The error.
    pub error: ContractError,
}

/// Progress notification emitted during a long-running search.
///
/// Every event carries the `session_id` of the search it belongs to. Progress
/// is advisory: surfaces may drop events under backpressure.
///
/// New variants may be added in minor releases. Rust code must match with a wildcard
/// arm; a value this version does not know deserializes as `Unknown`, so an older
/// client still parses a response from a newer server. rdump never produces `Unknown`,
/// and serializing it is an error (the original value is not kept, so writing anything
/// would misreport it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProgressEvent {
    /// The search began executing.
    Started {
        /// Search session identifier.
        session_id: String,
        /// Query as supplied.
        query: String,
        /// Query actually executed.
        effective_query: String,
        /// Search root.
        root: String,
        /// Time spent waiting for a concurrency slot, in milliseconds.
        queue_wait_millis: u64,
    },
    /// A named execution phase made progress.
    Phase {
        /// Search session identifier.
        session_id: String,
        /// Phase name (`discover`, `prefilter`, `evaluate`, or `materialize`).
        name: String,
        /// Items completed in the phase so far.
        completed_items: usize,
        /// Total items in the phase, when known.
        total_items: Option<usize>,
    },
    /// A result item was produced.
    Result {
        /// Search session identifier.
        session_id: String,
        /// Path of the result.
        path: String,
        /// Results emitted so far, including this one.
        emitted_results: usize,
    },
    /// The search finished.
    Finished {
        /// Search session identifier.
        session_id: String,
        /// Result items returned.
        returned_files: usize,
        /// Matches returned.
        returned_matches: usize,
        /// Whether results were truncated.
        truncated: bool,
    },
    /// An event kind introduced by a newer rdump that this version does not know;
    /// its fields are discarded.
    #[serde(other, skip_serializing)]
    #[schemars(skip)]
    Unknown,
}

#[cfg(test)]
mod tests {

    #[test]
    fn items_expose_their_path_and_token_estimate() {
        let file = crate::FileIdentity {
            display_path: "a.rs".to_string(),
            resolved_path: "/r/a.rs".to_string(),
            root_relative_path: None,
            resolution: PathResolution::Canonical,
        };
        let path_item = SearchItem::Path {
            path: "a.rs".to_string(),
            file: file.clone(),
            fingerprint: String::new(),
            metadata: crate::PathMetadata {
                size_bytes: 4,
                modified_unix_millis: None,
                readonly: false,
                permissions_display: String::new(),
            },
            result_kind: ResultKind::WholeFile,
            item_truncated: false,
        };
        assert_eq!(path_item.path(), Some("a.rs"));
        assert_eq!(path_item.tokens_estimate(), None);
        let full = SearchItem::Full {
            path: "a.rs".to_string(),
            file,
            fingerprint: String::new(),
            content: "abcd".to_string(),
            tokens_estimate: Some(1),
            matches: Vec::new(),
            content_truncated: false,
            matches_truncated: false,
            result_kind: ResultKind::WholeFile,
            content_state: None,
            diagnostic_count: 0,
            semantic_skip_reasons: Vec::new(),
            item_truncated: false,
        };
        assert_eq!(full.path(), Some("a.rs"));
        assert_eq!(full.tokens_estimate(), Some(1));
        assert_eq!(SearchItem::Unknown.path(), None);
    }
    use super::{
        CapabilityMetadata, ErrorCode, ExecutionProfile, LanguageSupportTier, LimitValue, Limits,
        OutputMode, PathResolution, ProgressEvent, ResultKind, SearchItem, SearchRequest,
        SearchResponse, SearchStats, SearchStatus, SemanticSkipReason, StabilityTier,
    };

    #[test]
    fn unknown_enum_values_from_a_newer_server_still_parse() {
        let status: SearchStatus = serde_json::from_str("\"cancelled\"").expect("status");
        assert_eq!(status, SearchStatus::Unknown);
        let code: ErrorCode = serde_json::from_str("\"rate_limited\"").expect("code");
        assert_eq!(code, ErrorCode::Unknown);
        let reason: SemanticSkipReason =
            serde_json::from_str("\"grammar_missing\"").expect("reason");
        assert_eq!(reason, SemanticSkipReason::Unknown);
        let event: ProgressEvent =
            serde_json::from_str(r#"{"kind":"heartbeat","session_id":"s","n":1}"#).expect("event");
        assert_eq!(event, ProgressEvent::Unknown);
        // Known values still parse to themselves.
        let known: SearchStatus = serde_json::from_str("\"failed\"").expect("known");
        assert_eq!(known, SearchStatus::Failed);
        // Response-only enums are forward-compatible too.
        let kind: ResultKind = serde_json::from_str("\"partial_file\"").expect("result kind");
        assert_eq!(kind, ResultKind::Unknown);
        let resolution: PathResolution =
            serde_json::from_str("\"virtual\"").expect("path resolution");
        assert_eq!(resolution, PathResolution::Unknown);
        let item: SearchItem =
            serde_json::from_str(r#"{"kind":"counts","path":"a.rs","n":3}"#).expect("item");
        assert_eq!(item, SearchItem::Unknown);
    }

    /// Fifth-pass audit: `Unknown` re-serialized as `"unknown"`, so a proxy that parsed
    /// and re-emitted a response silently replaced the newer value. The original is not
    /// kept, so serializing `Unknown` must fail instead.
    #[test]
    fn unknown_values_refuse_to_serialize() {
        assert!(serde_json::to_string(&SearchStatus::Unknown).is_err());
        assert!(serde_json::to_string(&ErrorCode::Unknown).is_err());
        assert!(serde_json::to_string(&SemanticSkipReason::Unknown).is_err());
        assert!(serde_json::to_string(&ProgressEvent::Unknown).is_err());
        assert!(serde_json::to_string(&ResultKind::Unknown).is_err());
        assert!(serde_json::to_string(&PathResolution::Unknown).is_err());
        assert!(serde_json::to_string(&SearchItem::Unknown).is_err());
        // Known values are unaffected.
        assert_eq!(
            serde_json::to_string(&SearchStatus::Failed).expect("known"),
            "\"failed\""
        );
    }

    /// Request-side enums stay strict: an unknown `output` is a request error.
    #[test]
    fn request_enums_reject_unknown_values() {
        let err = serde_json::from_str::<SearchRequest>(r#"{"query":"x","output":"table"}"#)
            .expect_err("unknown output mode");
        assert!(err.to_string().contains("table"), "{err}");
    }

    #[test]
    fn whole_response_with_unknown_values_parses() {
        let response = serde_json::json!({
            "schema_version": "rdump.v2",
            "schema_reference": "rdump://docs/sdk",
            "status": "some_future_status",
            "coordinate_semantics": {
                "line_numbers": "1-indexed lines",
                "columns": "0-indexed byte columns",
                "byte_ranges": "0-indexed byte offsets"
            },
            "query": "ext:rs",
            "effective_query": "ext:rs",
            "root": ".",
            "output": "summary",
            "error_mode": "skip_errors",
            "results": [{
                "kind": "summary",
                "path": "a.rs",
                "file": {
                    "display_path": "a.rs",
                    "resolved_path": "/r/a.rs",
                    "root_relative_path": "a.rs",
                    "resolution": "canonical"
                },
                "fingerprint": "0",
                "matches": 0,
                "whole_file_match": true,
                "result_kind": "whole_file",
                "matches_truncated": false,
                "content_state": null,
                "diagnostic_count": 0,
                "semantic_skip_reasons": ["future_reason"],
                "item_truncated": false
            }],
            "stats": serde_json::to_value(SearchStats::default()).expect("stats"),
            "diagnostics": [],
            "errors": [{
                "code": "future_code",
                "message": "m",
                "field": null,
                "remediation": {"retryable": false, "suggested_action": null, "docs_uri": null}
            }],
            "truncated": false,
            "truncation_reason": null,
            "next_offset": null,
            "continuation_token": null,
            "page_size": null
        });
        let parsed: SearchResponse = serde_json::from_value(response).expect("parse");
        assert_eq!(parsed.status, SearchStatus::Unknown);
        assert_eq!(
            parsed.errors.first().map(|error| error.code),
            Some(ErrorCode::Unknown)
        );
    }

    #[test]
    fn fallback_variants_are_not_in_the_published_schema() {
        for schema in [
            serde_json::to_value(schemars::schema_for!(SearchStatus)).expect("schema"),
            serde_json::to_value(schemars::schema_for!(ErrorCode)).expect("schema"),
            serde_json::to_value(schemars::schema_for!(SemanticSkipReason)).expect("schema"),
            serde_json::to_value(schemars::schema_for!(ProgressEvent)).expect("schema"),
        ] {
            let text = schema.to_string();
            assert!(
                !text.contains("\"unknown\""),
                "schema lists unknown: {text}"
            );
            assert!(
                !text.contains("\"Unknown\""),
                "schema lists Unknown: {text}"
            );
        }
    }

    #[test]
    fn limit_value_round_trips_on_its_own_or_refuses() {
        for value in [
            LimitValue::Unlimited,
            LimitValue::Value(0),
            LimitValue::Value(7),
        ] {
            let json = serde_json::to_string(&value).expect("serialize");
            let back: LimitValue = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(back, value, "round trip through {json}");
        }
        assert!(
            serde_json::to_string(&LimitValue::Unset).is_err(),
            "Unset must not be written as null (which reads back as Unlimited)"
        );
        assert!(serde_json::to_string(&vec![LimitValue::Unset]).is_err());
    }

    #[test]
    fn misspelled_limits_and_request_fields_are_rejected() {
        // `Limits` is also a response type: a limit from a newer server is ignored there.
        let newer = serde_json::from_str::<Limits>(r#"{"max_results":1,"max_future":2}"#)
            .expect("response-side limits stay open");
        assert_eq!(newer.max_results, LimitValue::Value(1));
        let capabilities = serde_json::from_value::<CapabilityMetadata>(serde_json::json!({
            "schema_version": "rdump.v9",
            "supported_outputs": ["paths"],
            "default_context_lines": 2,
            "stability": [],
            "default_limits": { "max_results": 50, "max_future": 3 },
            "coordinate_semantics": { "line_numbers": "", "columns": "", "byte_ranges": "" },
            "execution_profiles": ["agent"]
        }));
        assert!(capabilities.is_ok(), "{capabilities:?}");
        let typo = serde_json::from_str::<SearchRequest>(r#"{"query":"x","exection_budget_ms":5}"#)
            .expect_err("typo");
        assert!(typo.to_string().contains("exection_budget_ms"), "{typo}");
        let nested =
            serde_json::from_str::<SearchRequest>(r#"{"query":"x","limits":{"max_result":1}}"#)
                .expect_err("nested typo");
        assert!(nested.to_string().contains("max_result"), "{nested}");
    }

    /// Sixth-pass audit: capability and language metadata from a newer server failed to
    /// parse when it listed an output mode, execution profile, stability tier, or
    /// language support tier this version does not know.
    #[test]
    fn capability_metadata_from_a_newer_server_still_parses() {
        let capabilities = serde_json::from_value::<CapabilityMetadata>(serde_json::json!({
            "schema_version": "rdump.v9",
            "supported_outputs": ["paths", "counts", "full"],
            "default_context_lines": 2,
            "stability": [
                { "surface": "cli", "tier": "stable", "semver_notes": "" },
                { "surface": "grpc", "tier": "experimental", "semver_notes": "" }
            ],
            "default_limits": {},
            "coordinate_semantics": { "line_numbers": "", "columns": "", "byte_ranges": "" },
            "execution_profiles": ["agent", "ci"]
        }))
        .expect("capabilities from a newer server parse");
        assert_eq!(
            capabilities.supported_outputs,
            [OutputMode::Paths, OutputMode::Full],
            "unknown output modes are dropped: this client cannot request them"
        );
        assert_eq!(capabilities.execution_profiles, [ExecutionProfile::Agent]);
        assert_eq!(
            capabilities.stability.get(1).map(|surface| surface.tier),
            Some(StabilityTier::Unknown)
        );

        let tier: LanguageSupportTier =
            serde_json::from_str("\"deprecated\"").expect("language tier");
        assert_eq!(tier, LanguageSupportTier::Unknown);
        assert!(serde_json::to_string(&StabilityTier::Unknown).is_err());
        assert!(serde_json::to_string(&LanguageSupportTier::Unknown).is_err());
        for schema in [
            serde_json::to_value(schemars::schema_for!(StabilityTier)).expect("schema"),
            serde_json::to_value(schemars::schema_for!(LanguageSupportTier)).expect("schema"),
        ] {
            let text = schema.to_string();
            assert!(!text.contains("\"unknown\""), "{text}");
            assert!(!text.contains("\"Unknown\""), "{text}");
        }

        // Requests stay strict: an unknown output mode is still an error there.
        assert!(
            serde_json::from_str::<SearchRequest>(r#"{"query":"x","output":"counts"}"#).is_err()
        );
    }

    #[test]
    fn limit_schema_matches_the_wire_format() {
        let schema = serde_json::to_value(schemars::schema_for!(Limits)).expect("schema");
        let text = schema.to_string();
        for rust_shape in ["\"Unset\"", "\"Unlimited\"", "\"Value\"", "oneOf"] {
            assert!(
                !text.contains(rust_shape),
                "schema leaks {rust_shape}: {text}"
            );
        }
        let max_results = schema
            .pointer("/properties/max_results")
            .expect("max_results property");
        assert_eq!(
            max_results.get("type"),
            Some(&serde_json::json!(["integer", "null"]))
        );
        assert_eq!(max_results.get("minimum"), Some(&serde_json::json!(0)));
    }

    #[test]
    fn limits_round_trip_through_json() {
        let cases = [
            Limits::default(),
            Limits {
                max_results: LimitValue::Value(5),
                max_matches_per_file: LimitValue::Unlimited,
                ..Limits::default()
            },
        ];
        for limits in cases {
            let json = serde_json::to_string(&limits).expect("serialize");
            let back: Limits = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(back, limits, "round trip through {json}");
        }
        assert_eq!(
            serde_json::to_string(&Limits::default()).expect("serialize"),
            "{}"
        );
        let mixed = Limits {
            max_results: LimitValue::Value(5),
            max_errors: LimitValue::Unlimited,
            ..Limits::default()
        };
        assert_eq!(
            serde_json::to_string(&mixed).expect("serialize"),
            r#"{"max_results":5,"max_errors":null}"#
        );
    }

    #[test]
    fn request_default_matches_serde_defaults() {
        let from_json: SearchRequest = serde_json::from_str(r#"{"query":""}"#).expect("parse");
        assert_eq!(SearchRequest::default(), from_json);
        assert!(SearchRequest::default().snapshot_drift_detection);
        assert!(SearchRequest::default().include_match_text);
    }

    #[test]
    fn request_with_default_limits_round_trips() {
        let request = SearchRequest {
            limits: Some(Limits::default()),
            ..SearchRequest::default()
        };
        let json = serde_json::to_string(&request).expect("serialize");
        let back: SearchRequest = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, request);
    }
}
