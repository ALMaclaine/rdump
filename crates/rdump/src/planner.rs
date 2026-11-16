//! Query planning: preset expansion, AST simplification/optimization, lints, and the
//! structured explanations returned by `rdump query explain` and the MCP tools.

use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::config::{self, ConfigDiagnostic, PresetContribution};
use crate::parser::{self, AstNode, LogicalOperator, PredicateKey};
use crate::predicates::helpers::{parse_modified_predicate, parse_size_predicate};
use crate::predicates::{
    content_predicate_keys, metadata_predicate_keys, react_predicate_keys, semantic_predicate_keys,
};
use crate::{SearchOptions, SearchRuntime};

/// One phase of search execution and the predicates evaluated in it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryStage {
    /// Stage identifier: `discover`, `prefilter`, `evaluate`, or `materialize`.
    pub name: String,
    /// What the stage does.
    pub description: String,
    /// Predicate keys evaluated in this stage (sorted, deduplicated).
    pub predicates: Vec<String>,
}

/// Number of discovered files with one extension under the search root.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoLanguageCount {
    /// Lowercased extension without the dot; empty for extensionless files.
    pub extension: String,
    /// Candidate files with this extension after ignore filtering.
    pub files: usize,
    /// Canonical semantic profile id for the extension, if one exists.
    pub semantic_profile: Option<String>,
}

/// Repository checks run before a search to flag queries likely to scan in vain.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryPreflight {
    /// Search root as displayed to the user.
    pub root: String,
    /// Whether the query uses semantic or React predicates.
    pub semantic_predicates_present: bool,
    /// Files under the root that have a semantic language profile.
    pub semantic_candidate_files: usize,
    /// Up to ten extensions from the language inventory.
    pub dominant_extensions: Vec<RepoLanguageCount>,
    /// Human-readable preflight warnings.
    pub warnings: Vec<String>,
}

/// Version-stable, serializable query AST (`rdump query ast`).
///
/// Unlike [`AstNode`], same-operator chains are flattened into `children` lists.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StableAstNode {
    /// A `key:value` predicate.
    Predicate {
        /// Canonical predicate key.
        key: String,
        /// Unescaped predicate value.
        value: String,
    },
    /// Negation of `child`.
    Not {
        /// The negated expression.
        child: Box<StableAstNode>,
    },
    /// Conjunction of all `children`.
    And {
        /// Operands, in query order.
        children: Vec<StableAstNode>,
    },
    /// Disjunction of all `children`.
    Or {
        /// Operands, in query order.
        children: Vec<StableAstNode>,
    },
}

/// How a predicate value was interpreted.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PredicateValuePlan {
    /// A parsed `size:` comparison.
    Size {
        /// Comparison operator: `>`, `<`, or `=`.
        operator: String,
        /// Number as written, before applying the unit.
        numeric_value: f64,
        /// Unit suffix as written (`b`, `kb`, `mb`, `gb`, or abbreviations).
        unit: String,
        /// Threshold in bytes (1 KiB = 1024 bytes; fractions truncated).
        target_size_bytes: u64,
    },
    /// A parsed `modified:` comparison.
    Modified {
        /// Comparison operator: `>`, `<`, or `=`.
        operator: String,
        /// Serialized relative or absolute time value.
        value: serde_json::Value,
    },
    /// Any other predicate; the value is used as written.
    Literal {
        /// The value as it will be matched.
        normalized: String,
    },
}

/// The interpretation of one predicate occurrence in a query.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PredicatePlan {
    /// Canonical predicate key.
    pub key: String,
    /// `metadata`, `content`, `semantic`, or `react`.
    pub category: String,
    /// Value as written in the query.
    pub raw_value: String,
    /// Parsed interpretation of the value.
    pub value_plan: PredicateValuePlan,
}

/// Full explanation of how a query will be expanded, rewritten, and executed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryExplanation {
    /// Query as supplied.
    pub original_query: String,
    /// Query after preset expansion.
    pub effective_query: String,
    /// Canonical rendering of the effective query.
    pub normalized_query: String,
    /// Canonical rendering after double negations and duplicate operands are removed.
    pub simplified_query: String,
    /// Stable AST of the simplified query.
    pub stable_ast: StableAstNode,
    /// `stable_ast` as pretty-printed JSON.
    pub stable_ast_json: String,
    /// Metadata predicate keys used (sorted, deduplicated).
    pub metadata_predicates: Vec<String>,
    /// Content predicate keys used.
    pub content_predicates: Vec<String>,
    /// Semantic predicate keys used.
    pub semantic_predicates: Vec<String>,
    /// React predicate keys used.
    pub react_predicates: Vec<String>,
    /// Interpretation of each predicate occurrence, sorted by key then value.
    pub predicate_plans: Vec<PredicatePlan>,
    /// Execution stages in order.
    pub stages: Vec<QueryStage>,
    /// Coarse cost class: `low`, `medium`, or `high`.
    pub estimated_cost: String,
    /// Lint warnings and execution notes (sorted, deduplicated).
    pub notes: Vec<String>,
    /// Presets that contributed to the effective query.
    pub preset_contributions: Vec<PresetContribution>,
    /// Configuration migration/compatibility diagnostics.
    pub config_diagnostics: Vec<ConfigDiagnostic>,
    /// Repository preflight results.
    pub preflight: QueryPreflight,
}

/// A query after preset expansion, with the configuration that produced it.
#[derive(Debug, Clone)]
pub struct EffectiveQuery {
    /// Expanded query text: `((preset) & ...) & (query)`.
    pub effective_query: String,
    /// Presets that contributed to the expansion.
    pub preset_contributions: Vec<PresetContribution>,
    /// Diagnostics from loading configuration.
    pub config_diagnostics: Vec<ConfigDiagnostic>,
}

/// Explain `query` against the real filesystem.
///
/// # Errors
///
/// Returns an error if configuration cannot be loaded, a preset is missing, or the
/// query or one of its size/time values is invalid.
pub fn explain_query(query: &str, options: &SearchOptions) -> Result<QueryExplanation> {
    explain_query_with_runtime(&SearchRuntime::real_fs(), query, options)
}

/// Explain `query`, using `runtime`'s backend for the repository preflight.
///
/// The preflight walks `options.root` and stops when `options.execution_budget_ms` runs out;
/// it then reports a note instead of file counts.
///
/// # Errors
///
/// Same as [`explain_query`].
pub fn explain_query_with_runtime(
    runtime: &SearchRuntime,
    query: &str,
    options: &SearchOptions,
) -> Result<QueryExplanation> {
    explain_query_with_runtime_and_cancellation(runtime, query, options, None)
}

/// [`explain_query_with_runtime`] whose repository preflight also stops when `cancellation`
/// is cancelled, so a server can bound and cancel the walk like a search's discovery.
///
/// # Errors
///
/// Same as [`explain_query`]. A stopped preflight is not an error.
pub fn explain_query_with_runtime_and_cancellation(
    runtime: &SearchRuntime,
    query: &str,
    options: &SearchOptions,
    cancellation: Option<crate::SearchCancellationToken>,
) -> Result<QueryExplanation> {
    let effective = resolve_effective_query_details(query, options)?;
    let ast = parser::parse_query(&effective.effective_query)?;
    let normalized_query = ast.to_canonical_string();
    let simplified_ast = simplify_ast(ast);
    let simplified_query = simplified_ast.to_canonical_string();
    let optimized_ast = optimize_ast(simplified_ast.clone());
    // The checks a search runs before evaluating any file, so an explanation (and the
    // `validate` commands built on it) never accepts a query a search rejects.
    crate::engine::validate_ast_predicates(
        &optimized_ast,
        &crate::predicates::create_predicate_registry(),
        options.semantic_match_mode,
    )
    .map_err(invalid_predicate_value)?;
    let lint_warnings = lint_query_ast(&optimized_ast, query, &effective.effective_query);
    let predicate_plans = predicate_plans(&optimized_ast)?;

    let mut keys = Vec::new();
    collect_predicates(&optimized_ast, &mut keys);

    let metadata = classify_keys(&keys, &metadata_predicate_keys());
    let content = classify_keys(&keys, &content_predicate_keys());
    let semantic = classify_keys(&keys, &semantic_predicate_keys());
    let react = classify_keys(&keys, &react_predicate_keys());

    let estimated_cost = if !react.is_empty() || !semantic.is_empty() {
        "high"
    } else if !content.is_empty() {
        "medium"
    } else {
        "low"
    };

    let mut notes = Vec::new();
    if !metadata.is_empty() {
        notes.push(
            "Metadata predicates run during candidate prefiltering before content evaluation."
                .to_string(),
        );
    }
    if !content.is_empty() {
        notes.push("Content predicates require reading candidate file text.".to_string());
    }
    if !semantic.is_empty() || !react.is_empty() {
        notes.push(
            "Semantic predicates use tree-sitter and are limited to supported language profiles."
                .to_string(),
        );
        if !metadata.iter().any(|key| key == "ext") {
            notes.push(
                "Add ext: or presets to narrow semantic evaluation and reduce scan cost."
                    .to_string(),
            );
        }
    }
    if effective.effective_query != query {
        notes.push("Presets expanded into the effective query shown here.".to_string());
    }
    if !effective.config_diagnostics.is_empty() {
        notes.push(format!(
            "Config emitted {} migration or compatibility warning(s).",
            effective.config_diagnostics.len()
        ));
    }
    notes.extend(lint_warnings);
    notes.sort();
    notes.dedup();

    let budget = options
        .execution_budget_ms
        .filter(|budget| *budget > 0)
        .map(std::time::Duration::from_millis);
    let interrupt = crate::backend::DiscoveryInterrupt::new(
        budget.and_then(|budget| std::time::Instant::now().checked_add(budget)),
        budget,
        cancellation,
    );
    let preflight = repo_preflight(runtime, &optimized_ast, options, &interrupt);
    if !preflight.warnings.is_empty() {
        notes.extend(preflight.warnings.clone());
        notes.sort();
        notes.dedup();
    }

    let stages = vec![
        QueryStage {
            name: "discover".to_string(),
            description: "Walk candidate files under the root with ignore rules applied."
                .to_string(),
            predicates: vec![],
        },
        QueryStage {
            name: "prefilter".to_string(),
            description: "Evaluate metadata predicates to cut down the file set early.".to_string(),
            predicates: metadata.clone(),
        },
        QueryStage {
            name: "evaluate".to_string(),
            description: "Run content and semantic predicates on surviving files.".to_string(),
            predicates: [content.clone(), semantic.clone(), react.clone()].concat(),
        },
        QueryStage {
            name: "materialize".to_string(),
            description: "Convert matches into SearchResult or path-only output.".to_string(),
            predicates: vec![],
        },
    ];

    let stable_ast = stable_ast(&simplified_ast);
    let stable_ast_json = serde_json::to_string_pretty(&stable_ast)?;

    Ok(QueryExplanation {
        original_query: query.to_string(),
        effective_query: effective.effective_query,
        normalized_query,
        simplified_query,
        stable_ast,
        stable_ast_json,
        metadata_predicates: metadata,
        content_predicates: content,
        semantic_predicates: semantic,
        react_predicates: react,
        predicate_plans,
        stages,
        estimated_cost: estimated_cost.to_string(),
        notes,
        preset_contributions: effective.preset_contributions,
        config_diagnostics: effective.config_diagnostics,
        preflight,
    })
}

/// Return lint warnings for `query` after preset expansion.
///
/// # Errors
///
/// Returns an error if configuration cannot be loaded, a preset is missing, or the
/// query is invalid.
pub fn lint_query(query: &str, options: &SearchOptions) -> Result<Vec<String>> {
    let effective = resolve_effective_query_details(query, options)?;
    let ast = parser::parse_query(&effective.effective_query)?;
    let optimized = optimize_ast(simplify_ast(ast));
    Ok(lint_query_ast(
        &optimized,
        query,
        &effective.effective_query,
    ))
}

/// Parse, simplify (see [`simplify_ast`]), and render `query` canonically.
///
/// # Errors
///
/// Returns the parse error for an invalid query, and an `invalid query syntax` error when
/// the canonical form would exceed [`parser::MAX_QUERY_BYTES`] (it would not parse again).
pub fn simplify_query(query: &str) -> Result<String> {
    let ast = parser::parse_query(query)?;
    parser::bounded_canonical_string(&simplify_ast(ast))
}

/// Parse and simplify `query`, returning its [`StableAstNode`] as pretty JSON.
///
/// # Errors
///
/// Returns the parse error for an invalid query.
pub fn serialize_query_ast(query: &str) -> Result<String> {
    let ast = parser::parse_query(query)?;
    let stable = stable_ast(&simplify_ast(ast));
    Ok(serde_json::to_string_pretty(&stable)?)
}

/// Reorder each `AND` chain so cheaper predicates run first (metadata before content
/// before semantic), preserving the query's meaning.
pub fn optimize_ast(ast: AstNode) -> AstNode {
    match ast {
        AstNode::LogicalOp(LogicalOperator::And, _, _) => {
            let mut operands = Vec::new();
            collect_same_operator(&ast, LogicalOperator::And, &mut operands);
            let mut optimized: Vec<AstNode> = operands.into_iter().map(optimize_ast).collect();
            optimized.sort_by_key(predicate_cost);
            rebuild_chain(LogicalOperator::And, optimized)
        },
        AstNode::LogicalOp(op, left, right) => AstNode::LogicalOp(
            op,
            Box::new(optimize_ast(*left)),
            Box::new(optimize_ast(*right)),
        ),
        AstNode::Not(inner) => AstNode::Not(Box::new(optimize_ast(*inner))),
        predicate @ AstNode::Predicate(_, _) => predicate,
    }
}

/// Remove double negations and duplicate operands within same-operator chains.
pub fn simplify_ast(ast: AstNode) -> AstNode {
    match ast {
        AstNode::Predicate(_, _) => ast,
        AstNode::Not(inner) => match simplify_ast(*inner) {
            AstNode::Not(grandchild) => *grandchild,
            other @ (AstNode::Predicate(..) | AstNode::LogicalOp(..)) => {
                AstNode::Not(Box::new(other))
            },
        },
        AstNode::LogicalOp(op, left, right) => {
            let simplified_left = simplify_ast(*left);
            let simplified_right = simplify_ast(*right);
            let mut nodes = Vec::new();
            collect_same_operator(&simplified_left, op, &mut nodes);
            collect_same_operator(&simplified_right, op, &mut nodes);

            let mut deduped = Vec::new();
            let mut seen = BTreeSet::new();
            for node in nodes {
                let key = node.to_canonical_string();
                if seen.insert(key) {
                    deduped.push(node);
                }
            }

            rebuild_chain(op, deduped)
        },
    }
}

pub(crate) fn resolve_effective_query(query: &str, options: &SearchOptions) -> Result<String> {
    Ok(resolve_effective_query_details(query, options)?.effective_query)
}

/// Expand configured presets into the effective query.
///
/// With presets, the result is `((p1) & (p2)) & (query)`, or just the presets when
/// `query` is blank.
///
/// # Errors
///
/// Returns an error if configuration cannot be loaded, a preset is not defined, or
/// both the query and preset list are empty.
pub fn resolve_effective_query_details(
    query: &str,
    options: &SearchOptions,
) -> Result<EffectiveQuery> {
    let report = config::load_config_report_for_dir(&options.root)?;
    let mut final_query = if query.trim().is_empty() {
        None
    } else {
        Some(query.to_string())
    };
    let mut preset_contributions = Vec::new();

    if !options.presets.is_empty() {
        let (all_presets, contributions) =
            config::join_named_presets(&options.presets, &report.resolved_presets)?;
        preset_contributions = contributions;

        if let Some(user_query) = final_query {
            final_query = Some(format!("({all_presets}) & ({user_query})"));
        } else {
            final_query = Some(all_presets);
        }
    }

    let effective_query = final_query.ok_or_else(|| {
        empty_query_error(anyhow!(
            "empty query. Please provide a query or use a preset"
        ))
    })?;
    if effective_query.trim().is_empty() {
        return Err(empty_query_error(anyhow!("empty query")));
    }

    Ok(EffectiveQuery {
        effective_query,
        preset_contributions,
        config_diagnostics: report.diagnostics,
    })
}

/// An empty effective query is an invalid request, classified at its source.
fn empty_query_error(err: anyhow::Error) -> anyhow::Error {
    crate::request::classify_as(rdump_contracts::ErrorCode::QueryValidation, err)
}

/// Count candidate files by extension under `options.root` on the real filesystem.
///
/// Returns an empty list if the root cannot be normalized or discovered.
pub fn repo_language_inventory(options: &SearchOptions) -> Vec<RepoLanguageCount> {
    repo_language_inventory_with_runtime(&SearchRuntime::real_fs(), options)
}

/// Count candidate files by extension using `runtime`'s backend.
///
/// Returns an empty list if the root cannot be normalized or discovered.
pub fn repo_language_inventory_with_runtime(
    runtime: &SearchRuntime,
    options: &SearchOptions,
) -> Vec<RepoLanguageCount> {
    language_inventory(
        runtime,
        options,
        &crate::backend::DiscoveryInterrupt::default(),
    )
    .unwrap_or_default()
}

/// [`repo_language_inventory_with_runtime`] whose walk stops when `interrupt` fires.
///
/// `Ok(empty)` when the root cannot be normalized or discovered; `Err` only when the
/// interrupt stopped the walk.
fn language_inventory(
    runtime: &SearchRuntime,
    options: &SearchOptions,
    interrupt: &crate::backend::DiscoveryInterrupt,
) -> Result<Vec<RepoLanguageCount>> {
    let Ok(root) = runtime.backend().normalize_root(&options.root) else {
        return Ok(Vec::new());
    };
    let discovery = match runtime.backend().discover_with_interrupt(
        &crate::backend::DiscoveryRequest {
            root,
            display_root: options.root.clone(),
            no_ignore: options.no_ignore,
            hidden: options.hidden,
            max_depth: options.max_depth,
            ignore_debug: false,
        },
        interrupt,
    ) {
        Ok(discovery) => discovery,
        Err(err) if interrupt.check().is_err() => return Err(err),
        Err(_) => return Ok(Vec::new()),
    };
    let mut counts = BTreeMap::<String, usize>::new();
    for candidate in discovery.candidates {
        let extension = candidate
            .resolved_path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let count = counts.entry(extension).or_default();
        *count = count.saturating_add(1);
    }

    Ok(counts
        .into_iter()
        .map(|(extension, files)| {
            let semantic_profile =
                crate::predicates::code_aware::profiles::find_canonical_language_profile(
                    &extension,
                )
                .map(|profile| profile.id.to_string());
            RepoLanguageCount {
                extension,
                files,
                semantic_profile,
            }
        })
        .collect())
}

fn predicate_plans(ast: &AstNode) -> Result<Vec<PredicatePlan>> {
    let mut plans = Vec::new();
    collect_predicate_plans(ast, &mut plans)?;
    plans.sort_by(|left, right| {
        left.key
            .cmp(&right.key)
            .then(left.raw_value.cmp(&right.raw_value))
    });
    Ok(plans)
}

/// A malformed predicate (unknown key or bad value) is invalid input (exit status 2), as
/// it is when a search validates it (Rust-OE CLI-2).
fn invalid_predicate_value(err: anyhow::Error) -> anyhow::Error {
    crate::request::classify_as(rdump_contracts::ErrorCode::QueryValidation, err)
}

fn collect_predicate_plans(node: &AstNode, plans: &mut Vec<PredicatePlan>) -> Result<()> {
    match node {
        AstNode::Predicate(key, value) => {
            let category = if metadata_predicate_keys().contains(key) {
                "metadata"
            } else if content_predicate_keys().contains(key) {
                "content"
            } else if react_predicate_keys().contains(key) {
                "react"
            } else {
                "semantic"
            };
            let value_plan = match key {
                PredicateKey::Size => {
                    let parsed = parse_size_predicate(value).map_err(invalid_predicate_value)?;
                    PredicateValuePlan::Size {
                        operator: parsed.operator.as_str().to_string(),
                        numeric_value: parsed.numeric_value,
                        unit: parsed.unit,
                        target_size_bytes: parsed.target_size_bytes,
                    }
                },
                PredicateKey::Modified => {
                    let parsed =
                        parse_modified_predicate(value).map_err(invalid_predicate_value)?;
                    PredicateValuePlan::Modified {
                        operator: parsed.operator.as_str().to_string(),
                        value: serde_json::to_value(parsed.value)?,
                    }
                },
                PredicateKey::Ext
                | PredicateKey::Changed
                | PredicateKey::Name
                | PredicateKey::Path
                | PredicateKey::PathExact
                | PredicateKey::Contains
                | PredicateKey::Matches
                | PredicateKey::In
                | PredicateKey::Def
                | PredicateKey::Func
                | PredicateKey::Import
                | PredicateKey::Class
                | PredicateKey::Struct
                | PredicateKey::Enum
                | PredicateKey::Interface
                | PredicateKey::Trait
                | PredicateKey::Type
                | PredicateKey::Impl
                | PredicateKey::Macro
                | PredicateKey::Module
                | PredicateKey::Object
                | PredicateKey::Protocol
                | PredicateKey::Comment
                | PredicateKey::Str
                | PredicateKey::Call
                | PredicateKey::Component
                | PredicateKey::Element
                | PredicateKey::Hook
                | PredicateKey::CustomHook
                | PredicateKey::Prop
                | PredicateKey::Other(_) => PredicateValuePlan::Literal {
                    normalized: value.to_string(),
                },
            };

            plans.push(PredicatePlan {
                key: key.as_ref().to_string(),
                category: category.to_string(),
                raw_value: value.clone(),
                value_plan,
            });
        },
        AstNode::LogicalOp(_, left, right) => {
            collect_predicate_plans(left, plans)?;
            collect_predicate_plans(right, plans)?;
        },
        AstNode::Not(inner) => collect_predicate_plans(inner, plans)?,
    }

    Ok(())
}

fn collect_predicates(node: &AstNode, keys: &mut Vec<PredicateKey>) {
    match node {
        AstNode::Predicate(key, _) => keys.push(key.clone()),
        AstNode::LogicalOp(_, left, right) => {
            collect_predicates(left, keys);
            collect_predicates(right, keys);
        },
        AstNode::Not(inner) => collect_predicates(inner, keys),
    }
}

fn classify_keys(keys: &[PredicateKey], members: &[PredicateKey]) -> Vec<String> {
    let mut names: Vec<String> = keys
        .iter()
        .filter(|key| members.contains(key))
        .map(|key| key.as_ref().to_string())
        .collect();
    names.sort();
    names.dedup();
    names
}

fn lint_query_ast(ast: &AstNode, original_query: &str, effective_query: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    if contains_deprecated_content_alias(original_query)
        || contains_deprecated_content_alias(effective_query)
    {
        warnings.push(
            "Deprecated predicate alias `content:` was used. Prefer `contains:`; the alias is accepted for compatibility but may be removed in a future major release."
                .to_string(),
        );
    }
    lint_and_groups(ast, &mut warnings);
    warnings.sort();
    warnings.dedup();
    warnings
}

fn lint_and_groups(node: &AstNode, warnings: &mut Vec<String>) {
    match node {
        AstNode::LogicalOp(LogicalOperator::And, _, _) => {
            let mut group = Vec::new();
            collect_and_predicates(node, &mut group);
            lint_conjunction(&group, warnings);
        },
        AstNode::LogicalOp(_, left, right) => {
            lint_and_groups(left, warnings);
            lint_and_groups(right, warnings);
        },
        AstNode::Not(inner) => lint_and_groups(inner, warnings),
        AstNode::Predicate(_, _) => {},
    }
}

fn collect_and_predicates<'a>(
    node: &'a AstNode,
    predicates: &mut Vec<(&'a PredicateKey, &'a str)>,
) {
    match node {
        AstNode::LogicalOp(LogicalOperator::And, left, right) => {
            collect_and_predicates(left, predicates);
            collect_and_predicates(right, predicates);
        },
        AstNode::Predicate(key, value) => predicates.push((key, value.as_str())),
        AstNode::LogicalOp(LogicalOperator::Or, _, _) | AstNode::Not(_) => {},
    }
}

fn lint_conjunction(predicates: &[(&PredicateKey, &str)], warnings: &mut Vec<String>) {
    let mut exts = BTreeSet::new();
    let mut exact_path_names = HashSet::new();
    for (key, value) in predicates {
        match key {
            PredicateKey::Ext => {
                let _newly_seen = exts.insert((*value).to_string());
            },
            PredicateKey::Name => {
                let _newly_seen = exact_path_names.insert((*value).to_string());
            },
            PredicateKey::Path
            | PredicateKey::PathExact
            | PredicateKey::Contains
            | PredicateKey::Matches
            | PredicateKey::Size
            | PredicateKey::Modified
            | PredicateKey::Changed
            | PredicateKey::In
            | PredicateKey::Def
            | PredicateKey::Func
            | PredicateKey::Import
            | PredicateKey::Class
            | PredicateKey::Struct
            | PredicateKey::Enum
            | PredicateKey::Interface
            | PredicateKey::Trait
            | PredicateKey::Type
            | PredicateKey::Impl
            | PredicateKey::Macro
            | PredicateKey::Module
            | PredicateKey::Object
            | PredicateKey::Protocol
            | PredicateKey::Comment
            | PredicateKey::Str
            | PredicateKey::Call
            | PredicateKey::Component
            | PredicateKey::Element
            | PredicateKey::Hook
            | PredicateKey::CustomHook
            | PredicateKey::Prop
            | PredicateKey::Other(_) => {},
        }
    }

    if exts.len() > 1 {
        warnings.push(format!(
            "Conjunction contains multiple ext: predicates ({}) which likely yields zero results unless files have compound extensions.",
            exts.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    if exact_path_names.len() > 1 {
        warnings.push(
            "Conjunction contains multiple name: predicates. If they are exact names this is likely impossible."
                .to_string(),
        );
    }
    let has_semantic = predicates.iter().any(|(key, _)| {
        semantic_predicate_keys().contains(key) || react_predicate_keys().contains(key)
    });
    let has_narrowing_metadata = predicates.iter().any(|(key, _)| {
        matches!(
            key,
            PredicateKey::Ext
                | PredicateKey::Path
                | PredicateKey::PathExact
                | PredicateKey::In
                | PredicateKey::Name
        )
    });
    if has_semantic && !has_narrowing_metadata {
        warnings.push(
            "Semantic predicates are present without ext:/path:/in:/name: narrowing filters. Add a metadata predicate or preset to reduce fan-out."
                .to_string(),
        );
    }
}

fn contains_deprecated_content_alias(query: &str) -> bool {
    let lower = query.to_ascii_lowercase();
    lower.contains("content:")
}

fn collect_same_operator(node: &AstNode, operator: LogicalOperator, nodes: &mut Vec<AstNode>) {
    match node {
        AstNode::LogicalOp(op, left, right) if *op == operator => {
            collect_same_operator(left, operator, nodes);
            collect_same_operator(right, operator, nodes);
        },
        other @ (AstNode::LogicalOp(..) | AstNode::Predicate(..) | AstNode::Not(_)) => {
            nodes.push(other.clone());
        },
    }
}

fn rebuild_chain(operator: LogicalOperator, nodes: Vec<AstNode>) -> AstNode {
    let mut operands = nodes.into_iter();
    let Some(first) = operands.next() else {
        return AstNode::Predicate(PredicateKey::Other("true".to_string()), "true".to_string());
    };
    operands.fold(first, |left, right| {
        AstNode::LogicalOp(operator, Box::new(left), Box::new(right))
    })
}

fn predicate_cost(node: &AstNode) -> usize {
    match node {
        AstNode::Predicate(key, _) if metadata_predicate_keys().contains(key) => 0,
        AstNode::Predicate(key, _) if content_predicate_keys().contains(key) => 10,
        AstNode::Predicate(key, _) if semantic_predicate_keys().contains(key) => 20,
        AstNode::Predicate(key, _) if react_predicate_keys().contains(key) => 25,
        AstNode::Predicate(_, _) => 30,
        AstNode::Not(inner) => predicate_cost(inner).saturating_add(5),
        AstNode::LogicalOp(LogicalOperator::Or, _, _) => 40,
        AstNode::LogicalOp(LogicalOperator::And, _, _) => 15,
    }
}

fn stable_ast(node: &AstNode) -> StableAstNode {
    match node {
        AstNode::Predicate(key, value) => StableAstNode::Predicate {
            key: key.as_ref().to_string(),
            value: value.clone(),
        },
        AstNode::Not(inner) => StableAstNode::Not {
            child: Box::new(stable_ast(inner)),
        },
        AstNode::LogicalOp(LogicalOperator::And, _, _) => {
            let mut children = Vec::new();
            collect_stable_children(node, LogicalOperator::And, &mut children);
            StableAstNode::And { children }
        },
        AstNode::LogicalOp(LogicalOperator::Or, _, _) => {
            let mut children = Vec::new();
            collect_stable_children(node, LogicalOperator::Or, &mut children);
            StableAstNode::Or { children }
        },
    }
}

fn collect_stable_children(
    node: &AstNode,
    operator: LogicalOperator,
    children: &mut Vec<StableAstNode>,
) {
    match node {
        AstNode::LogicalOp(op, left, right) if *op == operator => {
            collect_stable_children(left, operator, children);
            collect_stable_children(right, operator, children);
        },
        other @ (AstNode::LogicalOp(..) | AstNode::Predicate(..) | AstNode::Not(_)) => {
            children.push(stable_ast(other));
        },
    }
}

fn repo_preflight(
    runtime: &SearchRuntime,
    ast: &AstNode,
    options: &SearchOptions,
    interrupt: &crate::backend::DiscoveryInterrupt,
) -> QueryPreflight {
    let semantic_predicates_present = contains_semantic_predicates(ast);
    let mut warnings = Vec::new();
    let (inventory, stopped) = match language_inventory(runtime, options, interrupt) {
        Ok(inventory) => (inventory, false),
        Err(err) => {
            warnings.push(format!(
                "Repository preflight stopped before the walk finished ({err:#}); file counts are unavailable."
            ));
            (Vec::new(), true)
        },
    };
    let semantic_candidate_files = inventory
        .iter()
        .filter(|entry| entry.semantic_profile.is_some())
        .map(|entry| entry.files)
        .sum();
    let dominant_extensions = inventory.into_iter().take(10).collect::<Vec<_>>();

    if semantic_predicates_present && semantic_candidate_files == 0 && !stopped {
        warnings.push(
            "Semantic predicates are present but the current root contains zero plausible semantic target files after ignore filtering."
                .to_string(),
        );
    }

    QueryPreflight {
        root: options.root.display().to_string(),
        semantic_predicates_present,
        semantic_candidate_files,
        dominant_extensions,
        warnings,
    }
}

fn contains_semantic_predicates(ast: &AstNode) -> bool {
    match ast {
        AstNode::Predicate(key, _) => {
            semantic_predicate_keys().contains(key) || react_predicate_keys().contains(key)
        },
        AstNode::LogicalOp(_, left, right) => {
            contains_semantic_predicates(left) || contains_semantic_predicates(right)
        },
        AstNode::Not(inner) => contains_semantic_predicates(inner),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{
        BackendFileType, BackendMetadata, BackendPathIdentity, DiscoveryReport, DiscoveryRequest,
        SearchBackend,
    };
    use anyhow::{Result, anyhow};
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    /// `rdump query normalize` prints `simplify_query`'s result: it must be a query a search
    /// accepts, even when alias expansion makes it longer than the input.
    #[test]
    fn simplify_query_never_returns_a_query_that_does_not_parse() {
        // Distinct values: simplification removes duplicate predicates.
        let query = (0..parser::MAX_QUERY_PREDICATES)
            .map(|index| format!("c:{index:04}{}", "a".repeat(54)))
            .collect::<Vec<_>>()
            .join(" & ");
        assert!(parser::parse_query(&query).is_ok(), "fixture must parse");
        match simplify_query(&query) {
            Ok(simplified) => assert!(
                parser::parse_query(&simplified).is_ok(),
                "simplified query must parse"
            ),
            Err(error) => assert!(
                error
                    .to_string()
                    .starts_with("invalid query syntax: normalized query is"),
                "unexpected error: {error}"
            ),
        }
    }

    #[derive(Debug)]
    struct FakeBackend {
        root: PathBuf,
        files: BTreeMap<PathBuf, BackendMetadata>,
    }

    impl FakeBackend {
        fn new(root: PathBuf, files: impl IntoIterator<Item = PathBuf>) -> Self {
            let files = files
                .into_iter()
                .map(|relative| {
                    (
                        relative.clone(),
                        BackendMetadata {
                            size_bytes: 1,
                            modified_unix_millis: Some(1_700_000_000_000),
                            readonly: false,
                            permissions_display: "-rw-r--r--".to_string(),
                            file_type: BackendFileType::File,
                            stable_token: Some(format!("token:{}", relative.display())),
                            device_id: None,
                            inode: None,
                        },
                    )
                })
                .collect();
            Self { root, files }
        }

        fn relative_key(&self, path: &Path) -> Result<PathBuf> {
            if let Ok(relative) = path.strip_prefix(&self.root) {
                return Ok(relative.to_path_buf());
            }
            if self.files.contains_key(path) {
                return Ok(path.to_path_buf());
            }
            Err(anyhow!("unknown virtual path {}", path.display()))
        }
    }

    impl SearchBackend for FakeBackend {
        fn normalize_root(&self, root: &Path) -> Result<PathBuf> {
            if root == self.root {
                Ok(self.root.clone())
            } else {
                Err(anyhow!("unexpected root {}", root.display()))
            }
        }

        fn discover(&self, request: &DiscoveryRequest) -> Result<DiscoveryReport> {
            if request.root != self.root {
                return Err(anyhow!("unexpected root {}", request.root.display()));
            }

            let candidates = self
                .files
                .keys()
                .cloned()
                .map(|relative| BackendPathIdentity {
                    display_path: relative.clone(),
                    resolved_path: self.root.join(&relative),
                    root_relative_path: Some(relative),
                    resolution: crate::PathResolution::Canonical,
                })
                .collect();

            Ok(DiscoveryReport {
                candidates,
                ..Default::default()
            })
        }

        fn normalize_path(
            &self,
            root: &Path,
            _display_root: &Path,
            path: &Path,
        ) -> Result<BackendPathIdentity> {
            if root != self.root {
                return Err(anyhow!("unexpected root {}", root.display()));
            }
            let relative = self.relative_key(path)?;
            Ok(BackendPathIdentity {
                display_path: relative.clone(),
                resolved_path: self.root.join(&relative),
                root_relative_path: Some(relative),
                resolution: crate::PathResolution::Canonical,
            })
        }

        fn stat(&self, path: &Path) -> Result<BackendMetadata> {
            let relative = self.relative_key(path)?;
            self.files
                .get(&relative)
                .cloned()
                .ok_or_else(|| anyhow!("missing metadata for {}", path.display()))
        }

        fn read_bytes(&self, path: &Path) -> Result<Vec<u8>> {
            let _relative = self.relative_key(path)?;
            Ok(b"placeholder".to_vec())
        }
    }

    #[test]
    fn runtime_inventory_and_preflight_use_supplied_backend() {
        let root = PathBuf::from("/virtual");
        let runtime = SearchRuntime::with_backend(Arc::new(FakeBackend::new(
            root.clone(),
            [
                PathBuf::from("src/lib.rs"),
                PathBuf::from("src/main.rs"),
                PathBuf::from("README.md"),
            ],
        )));
        let options = SearchOptions {
            root,
            ..Default::default()
        };

        let inventory = repo_language_inventory_with_runtime(&runtime, &options);
        let summary: Vec<String> = inventory
            .iter()
            .map(|entry| {
                format!(
                    "{}:{}:{}",
                    entry.extension,
                    entry.files,
                    entry.semantic_profile.as_deref().unwrap_or("-")
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec!["md:1:-", "rs:2:rs"],
            "inventory is sorted by extension with semantic profiles resolved"
        );

        let explanation = explain_query_with_runtime(&runtime, "func:main", &options).unwrap();
        assert!(explanation.preflight.semantic_predicates_present);
        assert_eq!(explanation.preflight.semantic_candidate_files, 2);
        assert!(explanation.preflight.warnings.is_empty());
    }

    #[test]
    fn explain_query_classifies_predicates() {
        let options = SearchOptions::default();
        let explanation = explain_query("ext:rs & contains:main & func:main", &options).unwrap();

        assert_eq!(explanation.metadata_predicates, vec!["ext"]);
        assert_eq!(explanation.content_predicates, vec!["contains"]);
        assert_eq!(explanation.semantic_predicates, vec!["func"]);
        assert_eq!(explanation.estimated_cost, "high");
        assert!(explanation.stable_ast_json.contains("\"kind\": \"and\""));
    }

    #[test]
    fn simplify_query_removes_duplicate_clauses() {
        let simplified = simplify_query("ext:rs & func:main & ext:rs").unwrap();
        assert_eq!(simplified, "ext:rs & func:main");
    }

    #[test]
    fn serialize_query_ast_is_machine_readable() {
        let serialized = serialize_query_ast("ext:rs | func:main").unwrap();
        assert!(serialized.contains("\"kind\": \"or\""));
        assert!(serialized.contains("\"key\": \"ext\""));
    }

    fn classified_code(query: &str, options: &SearchOptions) -> rdump_contracts::ErrorCode {
        let err = resolve_effective_query_details(query, options)
            .expect_err("effective query resolution must fail");
        crate::request::classify_error(&err).code
    }

    /// Request errors are classified where they are raised, not by message heuristics
    /// (which previously reported a missing preset as a search-execution failure).
    #[test]
    fn effective_query_errors_are_classified_at_their_source() {
        use rdump_contracts::ErrorCode;
        let temp = tempfile::tempdir().expect("tempdir");
        let mut options = SearchOptions {
            root: temp.path().to_path_buf(),
            ..SearchOptions::default()
        };

        assert_eq!(classified_code("", &options), ErrorCode::QueryValidation);
        assert_eq!(classified_code("   ", &options), ErrorCode::QueryValidation);

        // Naming an undefined preset is a mistake in the request (CLI exit 2).
        options.presets = vec!["definitely_missing_preset".to_string()];
        assert_eq!(
            classified_code("ext:rs", &options),
            ErrorCode::InvalidRequest
        );

        std::fs::write(temp.path().join(".rdump.toml"), "presets = [not toml").expect("write");
        options.presets.clear();
        assert_eq!(classified_code("ext:rs", &options), ErrorCode::Config);

        std::fs::write(
            temp.path().join(".rdump.toml"),
            "[presets]\nbroken = \"ext:rs & & (\"\n",
        )
        .expect("write");
        assert_eq!(
            classified_code("ext:rs", &options),
            ErrorCode::Config,
            "a preset's invalid query is a config error, not an invalid request"
        );
    }

    /// Eighth-pass audit: the preflight walk used `discover`, which no budget or
    /// cancellation reaches, so a cancelled MCP `explain_query` walked the whole tree.
    #[test]
    fn a_cancelled_explanation_stops_its_preflight_walk() {
        let root = PathBuf::from("/virtual");
        let runtime = SearchRuntime::with_backend(Arc::new(FakeBackend::new(
            root.clone(),
            [PathBuf::from("src/lib.rs")],
        )));
        let options = SearchOptions {
            root,
            ..Default::default()
        };
        let token = crate::SearchCancellationToken::new();
        token.cancel();
        let explanation = explain_query_with_runtime_and_cancellation(
            &runtime,
            "func:main",
            &options,
            Some(token),
        )
        .expect("a stopped preflight is not an error");
        assert!(explanation.preflight.dominant_extensions.is_empty());
        assert!(
            explanation
                .preflight
                .warnings
                .iter()
                .any(|warning| warning.contains("preflight stopped")),
            "{:?}",
            explanation.preflight.warnings
        );
        assert!(
            !explanation
                .preflight
                .warnings
                .iter()
                .any(|warning| warning.contains("zero plausible")),
            "an unfinished walk does not claim the root has no semantic files"
        );

        let full = explain_query_with_runtime(&runtime, "func:main", &options).expect("explain");
        assert_eq!(full.preflight.semantic_candidate_files, 1);
    }
}
