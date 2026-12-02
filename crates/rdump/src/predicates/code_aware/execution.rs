//! Running tree-sitter queries against a file and collecting matching ranges.

use super::{CodeAwareSettings, SqlDialect, profiles};
use crate::evaluator::{FileContext, MatchResult, ParseDeadlineExceeded};
use crate::parser::PredicateKey;
use anyhow::Result;
use rdump_contracts::SemanticMatchMode;
use regex::Regex;
use std::ops::ControlFlow;
use std::time::Instant;
use tree_sitter::{Query, QueryCursor, QueryCursorOptions, StreamingIterator, Tree};

/// Records a semantic budget exhaustion for `context`'s file.
fn record_budget_exhaustion(context: &mut FileContext, settings: &CodeAwareSettings, what: &str) {
    if let Some(telemetry) = &settings.telemetry {
        telemetry.record_budget_exhaustion();
    }
    let message = format!(
        "Semantic {what} for {} stopped at its time budget",
        context.display_path.display()
    );
    context.push_semantic_skip(crate::SemanticSkipReason::BudgetExhausted, message);
}

/// Whether `err` is a parse abandoned at its deadline.
fn is_parse_deadline(err: &anyhow::Error) -> bool {
    err.downcast_ref::<ParseDeadlineExceeded>().is_some()
}

/// The profile and parsed tree a semantic predicate will run against.
pub(super) struct ExecutionPlan {
    /// Key of the profile actually used (may differ from the selected one after SQL fallback).
    pub(super) profile_key: String,
    /// Profile whose queries are executed.
    pub(super) profile: &'static profiles::LanguageProfile,
    /// Syntax tree parsed with that profile's grammar.
    pub(super) tree: Tree,
}

/// The predicate being evaluated: its key and user-supplied value.
#[derive(Clone, Copy)]
pub(super) struct CaptureTarget<'a> {
    /// Predicate key, which selects the capture-matching rule.
    pub(super) key: &'a PredicateKey,
    /// Predicate value compared against captured text.
    pub(super) value: &'a str,
}

/// A semantic predicate value prepared for comparison with captured names.
///
/// `regex` and `wildcard` values are compiled once per predicate evaluation (not once
/// per capture) with the bounded regex builder.
pub(super) struct TextMatcher<'a> {
    value: &'a str,
    mode: SemanticMatchMode,
    regex: Option<Regex>,
}

impl<'a> TextMatcher<'a> {
    /// Prepares `value` for `mode`.
    ///
    /// # Errors
    ///
    /// Returns an error when a `regex` or `wildcard` value does not compile within the
    /// regex size limits.
    pub(super) fn new(value: &'a str, mode: SemanticMatchMode) -> Result<Self> {
        let regex = compile_semantic_pattern(value, mode)?;
        Ok(Self { value, mode, regex })
    }

    fn matches(&self, captured_text: &str, default_contains: bool) -> bool {
        let value = self.value;
        match self.mode {
            SemanticMatchMode::Exact => {
                if default_contains {
                    captured_text.contains(value)
                } else {
                    captured_text == value
                }
            },
            // Unicode lowercase, as `contains:` does: `Größe` and `GRÖßE` are one name.
            SemanticMatchMode::CaseInsensitive => {
                let captured_text = captured_text.to_lowercase();
                let value = value.to_lowercase();
                if default_contains {
                    captured_text.contains(&value)
                } else {
                    captured_text == value
                }
            },
            SemanticMatchMode::Prefix => captured_text.starts_with(value),
            SemanticMatchMode::Wildcard if value == "." || value == "*" => true,
            SemanticMatchMode::Regex | SemanticMatchMode::Wildcard => self
                .regex
                .as_ref()
                .is_some_and(|regex| regex.is_match(captured_text)),
        }
    }
}

/// The regex a semantic `value` compiles to under `mode`, if the mode uses one.
///
/// # Errors
///
/// Returns an error when the pattern is invalid or exceeds the regex size limits.
pub(crate) fn compile_semantic_pattern(
    value: &str,
    mode: SemanticMatchMode,
) -> Result<Option<Regex>> {
    match mode {
        SemanticMatchMode::Regex => crate::predicates::build_bounded_regex(value)
            .map(Some)
            .map_err(|err| err.context(format!("invalid semantic regex {value:?}"))),
        SemanticMatchMode::Wildcard => {
            if value == "." || value == "*" {
                return Ok(None);
            }
            let pattern = regex::escape(value)
                .replace("\\*", ".*")
                .replace("\\?", ".");
            crate::predicates::build_bounded_regex(&format!("^{pattern}$"))
                .map(Some)
                .map_err(|err| err.context(format!("invalid semantic wildcard {value:?}")))
        },
        SemanticMatchMode::Exact
        | SemanticMatchMode::CaseInsensitive
        | SemanticMatchMode::Prefix => Ok(None),
    }
}

/// Percentage of a file's bytes inside parse-error nodes above which its parse is reported
/// as degraded: most of the file is then invisible to semantic queries.
const DEGRADED_PARSE_ERROR_PERCENT: usize = 50;

/// Parse the file for `profile_key`, falling back to generic SQL when a dialect-specific
/// SQL parse fails or reports syntax errors.
///
/// A fresh tree that is mostly parse errors is counted in telemetry and reported as a
/// [`SemanticDegraded`](crate::content::DiagnosticKind::SemanticDegraded) warning, so
/// matches lost to a grammar limitation are visible instead of silently missing.
///
/// A `.h` file is C by its extension, but many are C++. When its C parse has any error it
/// is parsed as C++ too, and the parse with fewer error bytes is used (and kept cached, so
/// later predicates on the file reuse it). A header that parses cleanly as C is parsed once.
pub(super) fn resolve_execution_plan(
    context: &mut FileContext,
    mut profile_key: String,
    mut profile: &'static profiles::LanguageProfile,
    settings: &CodeAwareSettings,
) -> Result<Option<ExecutionPlan>> {
    let header = is_c_header(context, &profile_key);
    if header
        && context.has_tree_for(CPP_KEY)
        && let Some(cpp) = profiles::get_profile(CPP_KEY)
    {
        // An earlier predicate already found this header parses better as C++.
        profile_key = CPP_KEY.to_string();
        profile = cpp;
    }
    let mut plan = parse_execution_plan(context, profile_key, profile, settings)?;
    let Some(current) = &plan else {
        return Ok(None);
    };
    if !context.first_tree_quality_check() {
        return Ok(plan);
    }
    let mut percent = error_percent(&current.tree);
    if header && current.profile_key == C_KEY && current.tree.root_node().has_error() {
        let c_profile = current.profile;
        if let Some(cpp) = profiles::get_profile(CPP_KEY)
            && let Some(cpp_plan) =
                parse_execution_plan(context, CPP_KEY.to_string(), cpp, settings)?
        {
            let _cpp_checked = context.first_tree_quality_check();
            let cpp_percent = error_percent(&cpp_plan.tree);
            if cpp_percent < percent {
                percent = cpp_percent;
                plan = Some(cpp_plan);
            } else {
                // C was no worse: cache its tree again so later predicates reuse it.
                plan = parse_execution_plan(context, C_KEY.to_string(), c_profile, settings)?;
                let _c_checked = context.first_tree_quality_check();
            }
        }
    }
    if let Some(plan) = &plan
        && percent > DEGRADED_PARSE_ERROR_PERCENT
    {
        report_degraded_parse(context, plan, percent, settings);
    }
    Ok(plan)
}

const C_KEY: &str = "c";
const CPP_KEY: &str = "cpp";

/// Whether the file is a `.h` header selected as C.
fn is_c_header(context: &FileContext, profile_key: &str) -> bool {
    profile_key == C_KEY
        && context
            .path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("h"))
}

/// Percentage of `tree`'s bytes inside parse errors (0 for an empty file).
fn error_percent(tree: &Tree) -> usize {
    let len = tree.root_node().byte_range().len();
    if len == 0 {
        return 0;
    }
    // File content is bounded by MAX_FILE_SIZE, far below usize::MAX / 100.
    error_bytes(tree).saturating_mul(100) / len
}

/// Bytes covered by the outermost `ERROR` nodes of `tree` (nested errors are not counted
/// twice). Zero-width `MISSING` nodes cover nothing.
fn error_bytes(tree: &Tree) -> usize {
    let root = tree.root_node();
    if !root.has_error() {
        return 0;
    }
    let mut total = 0usize;
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        if node.is_error() {
            total = total.saturating_add(node.byte_range().len());
        } else if node.has_error() && cursor.goto_first_child() {
            continue;
        }
        // Next sibling, or climb until one exists.
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return total;
            }
        }
    }
}

/// Count and report a parse that is `percent`% errors (above
/// [`DEGRADED_PARSE_ERROR_PERCENT`]).
fn report_degraded_parse(
    context: &mut FileContext,
    plan: &ExecutionPlan,
    percent: usize,
    settings: &CodeAwareSettings,
) {
    if let Some(telemetry) = &settings.telemetry {
        telemetry.record_degraded_parse(&plan.profile_key);
    }
    let diagnostic = crate::content::SearchDiagnostic::semantic_degraded(
        context.display_path.clone(),
        format!(
            "{percent}% of {} did not parse as {}; semantic matches in it may be missing \
             (often a grammar limitation, not a problem with the file)",
            context.display_path.display(),
            plan.profile_key
        ),
    );
    context.push_diagnostic(diagnostic);
}

fn parse_execution_plan(
    context: &mut FileContext,
    profile_key: String,
    profile: &'static profiles::LanguageProfile,
    settings: &CodeAwareSettings,
) -> Result<Option<ExecutionPlan>> {
    if let Some(telemetry) = &settings.telemetry {
        if context.has_tree_for(&profile_key) {
            telemetry.record_tree_cache_hit();
        } else {
            telemetry.record_tree_cache_miss();
        }
    }
    match context.get_tree_unless_cancelled(
        &profile_key,
        profile.language.clone(),
        settings.semantic_deadline(),
        settings.cancellation.as_ref(),
    ) {
        Err(err) if is_parse_deadline(&err) => {
            // A cancelled search ends after this file; its parse did not run out of budget.
            if !settings.is_cancelled() {
                record_budget_exhaustion(context, settings, "parsing");
            }
            Ok(None)
        },
        Ok(tree) => {
            if profile_key != SqlDialect::Generic.key()
                && profile_key.starts_with("sql")
                && tree.root_node().has_error()
            {
                return fallback_execution_plan(
                    context,
                    &profile_key,
                    anyhow::anyhow!(
                        "tree-sitter reported syntax errors for dialect-specific SQL parse"
                    ),
                    profile,
                    settings,
                );
            }
            Ok(Some(ExecutionPlan {
                profile_key,
                profile,
                tree: tree.clone(),
            }))
        },
        Err(err) => fallback_execution_plan(context, &profile_key, err, profile, settings),
    }
}

/// Run `query` over `tree` and collect the `@match` captures accepted for `target`.
///
/// Stops when the semantic deadline (the per-file semantic budget or the search's
/// remaining execution budget, whichever is sooner) passes, including while tree-sitter
/// is still searching for the next match, and records the file as budget-exhausted.
/// The per-file match limit is passed to tree-sitter, saturating at `u32::MAX`.
pub(super) fn execute_captures(
    context: &mut FileContext,
    tree: &Tree,
    query: &Query,
    target: CaptureTarget<'_>,
    settings: &CodeAwareSettings,
) -> Result<MatchResult> {
    let CaptureTarget { key, value } = target;
    let matcher = TextMatcher::new(value, settings.semantic_match_mode)?;
    let mut cursor = QueryCursor::new();
    if let Some(limit) = settings.max_semantic_matches_per_file {
        // tree-sitter takes a u32 limit; larger configured values saturate.
        cursor.set_match_limit(u32::try_from(limit.max(1)).unwrap_or(u32::MAX));
    }
    let mut ranges = Vec::new();
    // Nodes a query captures as `@exclude` are never hits, whichever pattern captured them
    // as `@match` (queries cannot say "a string not inside an identifier").
    let mut excluded = std::collections::HashSet::new();
    let content = context.get_content_arc()?;
    let source = content.as_bytes();
    let deadline = settings.semantic_deadline();
    let past_deadline = || deadline.is_some_and(|deadline| Instant::now() >= deadline);
    // Cancellation stops the query too, without counting as an exhausted budget.
    let stop = || past_deadline() || settings.is_cancelled();
    let mut timed_out = false;
    let mut progress = |_state: &tree_sitter::QueryCursorState| {
        if stop() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let mut captures = cursor.matches_with_options(
        query,
        tree.root_node(),
        source,
        QueryCursorOptions::new().progress_callback(&mut progress),
    );

    while let Some(matched) = captures.next() {
        if stop() {
            timed_out = true;
            break;
        }
        for capture in matched.captures() {
            let capture_name = usize::try_from(capture.index)
                .ok()
                .and_then(|index| query.capture_names().get(index));
            if capture_name.is_some_and(|name| *name == profiles::EXCLUDE_CAPTURE) {
                let _ = excluded.insert((capture.node.start_byte(), capture.node.end_byte()));
                continue;
            }
            if capture_name.is_none_or(|name| *name != "match") {
                continue;
            }

            let captured_node = capture.node;
            let captured_text = captured_node.utf8_text(source)?;
            if is_capture_match(key, &matcher, captured_text) {
                ranges.push(captured_node.range());
            }
        }
    }
    // A progress-callback stop ends the iteration without a final check above.
    if (timed_out || past_deadline()) && !settings.is_cancelled() {
        record_budget_exhaustion(context, settings, "query evaluation");
    }
    // One node can be captured by several patterns of one query (`def:` unites the
    // definition predicates, which overlap), so each range is reported once.
    ranges.retain(|range| !excluded.contains(&(range.start_byte, range.end_byte)));
    ranges.sort_by_key(|range| (range.start_byte, range.end_byte));
    ranges.dedup();

    Ok(MatchResult::Hunks(ranges))
}

fn fallback_execution_plan(
    context: &mut FileContext,
    profile_key: &str,
    err: anyhow::Error,
    profile: &'static profiles::LanguageProfile,
    settings: &CodeAwareSettings,
) -> Result<Option<ExecutionPlan>> {
    if profile_key != SqlDialect::Generic.key() && profile_key.starts_with("sql") {
        if settings.sql_strict {
            if let Some(telemetry) = &settings.telemetry {
                telemetry.record_parse_failure(profile_key);
            }
            context.push_semantic_skip(
                crate::SemanticSkipReason::ParseFailed,
                format!(
                    "Strict SQL mode rejected fallback for {} after {} failed to parse: {}",
                    context.path.display(),
                    profile_key,
                    err
                ),
            );
            return Err(anyhow::anyhow!(
                "strict SQL mode: failed to parse {} with {}: {}",
                context.path.display(),
                profile_key,
                err
            ));
        }
        if let Some(generic_profile) = profiles::get_profile(SqlDialect::Generic.key()) {
            context.set_sql_profile_key(SqlDialect::Generic.key());
            if let Some(telemetry) = &settings.telemetry {
                if context.has_tree_for(SqlDialect::Generic.key()) {
                    telemetry.record_tree_cache_hit();
                } else {
                    telemetry.record_tree_cache_miss();
                }
            }
            match context.get_tree_unless_cancelled(
                SqlDialect::Generic.key(),
                generic_profile.language.clone(),
                settings.semantic_deadline(),
                settings.cancellation.as_ref(),
            ) {
                Err(fallback_err) if is_parse_deadline(&fallback_err) => {
                    if !settings.is_cancelled() {
                        record_budget_exhaustion(context, settings, "parsing");
                    }
                    return Ok(None);
                },
                Ok(tree) => {
                    return Ok(Some(ExecutionPlan {
                        profile_key: SqlDialect::Generic.key().to_string(),
                        profile: generic_profile,
                        tree: tree.clone(),
                    }));
                },
                Err(fallback_err) => {
                    if let Some(telemetry) = &settings.telemetry {
                        telemetry.record_parse_failure(profile_key);
                    }
                    context.push_semantic_skip(
                        crate::SemanticSkipReason::ParseFailed,
                        format!(
                            "Failed to parse {} with {} and generic SQL fallback: {err}; {fallback_err}",
                            context.path.display(),
                            profile_key
                        ),
                    );
                    if settings.semantic_strict {
                        return Err(anyhow::anyhow!(
                            "strict semantic mode: failed to parse {} with {} and generic SQL fallback: {err}; {fallback_err}",
                            context.path.display(),
                            profile_key
                        ));
                    }
                    return Ok(None);
                },
            }
        }

        if let Some(telemetry) = &settings.telemetry {
            telemetry.record_parse_failure(profile_key);
        }
        context.push_semantic_skip(
            crate::SemanticSkipReason::ParseFailed,
            format!(
                "Failed to parse {} with {} and no SQL fallback was available: {}",
                context.path.display(),
                profile_key,
                err
            ),
        );
        if settings.semantic_strict {
            return Err(anyhow::anyhow!(
                "strict semantic mode: failed to parse {} with {} and no SQL fallback was available: {}",
                context.path.display(),
                profile_key,
                err
            ));
        }
        return Ok(None);
    }

    if let Some(telemetry) = &settings.telemetry {
        telemetry.record_parse_failure(profile_key);
    }
    context.push_semantic_skip(
        crate::SemanticSkipReason::ParseFailed,
        format!("Failed to parse {}: {}", context.path.display(), err),
    );
    if settings.semantic_strict {
        return Err(anyhow::anyhow!(
            "strict semantic mode: failed to parse {}: {}",
            context.path.display(),
            err
        ));
    }
    let _ = profile;
    Ok(None)
}

fn is_capture_match(key: &PredicateKey, matcher: &TextMatcher<'_>, captured_text: &str) -> bool {
    let value = matcher.value;
    match key {
        // These match by substring, but `.` is still the match-any value: without this,
        // `call:.` would only find callees containing a dot and `!import:.` would list
        // files whose imports happen to contain no dot.
        PredicateKey::Import | PredicateKey::Comment | PredicateKey::Str | PredicateKey::Call => {
            value == "." || matcher.matches(captured_text, true)
        },
        PredicateKey::Hook | PredicateKey::CustomHook => {
            value == "." || matcher.matches(captured_text, false)
        },
        PredicateKey::Ext
        | PredicateKey::Name
        | PredicateKey::Path
        | PredicateKey::PathExact
        | PredicateKey::Contains
        | PredicateKey::Matches
        | PredicateKey::Size
        | PredicateKey::Modified
        | PredicateKey::Changed
        | PredicateKey::In
        | PredicateKey::Def
        | PredicateKey::Func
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
        | PredicateKey::Component
        | PredicateKey::Element
        | PredicateKey::Prop
        | PredicateKey::Other(_) => value == "." || matcher.matches(captured_text, false),
    }
}
