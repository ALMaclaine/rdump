use anyhow::{Context as _, Result, anyhow};
use serde::Serialize;
use std::io::{self, Write};
use std::path::Path;

use crate::evaluator::{Evaluator, FileContext, MatchResult};
use crate::predicates::code_aware::CodeAwareSettings;
use crate::predicates::code_aware::{
    detect_sql_dialect_for_debug, detect_sql_dialect_trace_for_debug,
};
use crate::predicates::{
    content_predicate_keys, create_metadata_predicate_registry,
    create_predicate_registry_with_settings, metadata_predicate_keys, react_predicate_keys,
    semantic_predicate_keys,
};
use crate::{QueryAction, SearchOptions, parser, planner};

#[derive(Serialize)]
struct FileExplainReport {
    path: String,
    effective_query: String,
    metadata_result: String,
    full_result: String,
    diagnostics: Vec<String>,
    semantic_skip_reasons: Vec<String>,
}

/// Runs an `rdump query` subcommand (explain, validate, normalize, reference, and
/// diagnostics), writing its report to stdout.
///
/// # Errors
/// Returns an error for an invalid query (classified as invalid input by `main`),
/// an unreadable dialect file, a serialization failure, or a failed stdout write.
pub fn run_query(action: QueryAction) -> Result<()> {
    let mut out = io::stdout();
    match action {
        QueryAction::Explain {
            query,
            preset,
            json,
        } => explain(&mut out, &query, preset, json),
        QueryAction::Effective { query, preset } => effective(&mut out, query, preset),
        QueryAction::Validate {
            query,
            preset,
            json,
        } => validate(&mut out, &query, preset, json),
        QueryAction::Normalize { query } => {
            writeln!(out, "{}", planner::simplify_query(&query)?)?;
            Ok(())
        },
        QueryAction::Ast { query } => {
            writeln!(out, "{}", planner::serialize_query_ast(&query)?)?;
            Ok(())
        },
        QueryAction::Reference { json } => reference(&mut out, json),
        QueryAction::WhyNoResults {
            query,
            preset,
            root,
        } => why_no_results(&mut out, &query, preset, root),
        QueryAction::WhyFile {
            query,
            path,
            preset,
            root,
        } => {
            let options = SearchOptions {
                root,
                presets: preset,
                ..Default::default()
            };
            let report = explain_file(&query, &path, &options)?;
            writeln!(out, "{}", serde_json::to_string_pretty(&report)?)?;
            Ok(())
        },
        QueryAction::Dialect { path } => dialect(&mut out, &path),
    }
}

fn preset_options(preset: Vec<String>) -> SearchOptions {
    SearchOptions {
        presets: preset,
        ..Default::default()
    }
}

/// `rdump query explain`: the full plan report (text or JSON).
fn explain(out: &mut impl Write, query: &str, preset: Vec<String>, json: bool) -> Result<()> {
    let options = preset_options(preset);
    let explanation = crate::explain_query(query, &options)?;
    // A plan for a query every search rejects (an unknown predicate, `matches:"("`) would
    // describe stages that never run.
    validate_predicates(&explanation, &options)?;
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&explanation)?)?;
        return Ok(());
    }
    write_explanation_text(out, explanation)
}

/// The predicate checks a search runs before evaluating any file, so `explain` and
/// `validate` never accept a query a search would reject (exit status 2, Rust-OE CLI-2).
fn validate_predicates(
    explanation: &planner::QueryExplanation,
    options: &SearchOptions,
) -> Result<()> {
    let ast = planner::optimize_ast(parser::parse_query(&explanation.effective_query)?);
    crate::engine::validate_ast_predicates(
        &ast,
        &crate::predicates::create_predicate_registry(),
        options.semantic_match_mode,
    )
    .map_err(|err| crate::request::classify_as(rdump_contracts::ErrorCode::QueryValidation, err))
}

/// Writes one `Label: a, b` line when `items` is non-empty.
fn write_joined(out: &mut impl Write, label: &str, items: &[String]) -> Result<()> {
    if !items.is_empty() {
        writeln!(out, "{label}: {}", items.join(", "))?;
    }
    Ok(())
}

fn write_explanation_text(
    out: &mut impl Write,
    explanation: planner::QueryExplanation,
) -> Result<()> {
    writeln!(out, "Original query: {}", explanation.original_query)?;
    writeln!(out, "Effective query: {}", explanation.effective_query)?;
    writeln!(out, "Normalized query: {}", explanation.normalized_query)?;
    writeln!(out, "Simplified query: {}", explanation.simplified_query)?;
    writeln!(out, "Estimated cost: {}", explanation.estimated_cost)?;
    write_joined(out, "Metadata predicates", &explanation.metadata_predicates)?;
    write_joined(out, "Content predicates", &explanation.content_predicates)?;
    write_joined(out, "Semantic predicates", &explanation.semantic_predicates)?;
    write_joined(out, "React predicates", &explanation.react_predicates)?;
    for stage in explanation.stages {
        writeln!(out, "Stage {}: {}", stage.name, stage.description)?;
    }
    if !explanation.preset_contributions.is_empty() {
        writeln!(out, "Preset provenance:")?;
        for contribution in explanation.preset_contributions {
            writeln!(
                out,
                "  - {} => {}",
                contribution.preset, contribution.clause
            )?;
        }
    }
    if !explanation.predicate_plans.is_empty() {
        writeln!(out, "Predicate plan:")?;
        for plan in explanation.predicate_plans {
            writeln!(
                out,
                "  - {} [{}] {}",
                plan.key, plan.category, plan.raw_value
            )?;
        }
    }
    if !explanation.config_diagnostics.is_empty() {
        writeln!(out, "Config warnings:")?;
        for diagnostic in explanation.config_diagnostics {
            writeln!(out, "  - {}: {}", diagnostic.code, diagnostic.message)?;
        }
    }
    if !explanation.preflight.warnings.is_empty() {
        writeln!(out, "Repo preflight:")?;
        for warning in explanation.preflight.warnings {
            writeln!(out, "  - {warning}")?;
        }
    }
    for note in explanation.notes {
        writeln!(out, "Note: {note}")?;
    }
    Ok(())
}

/// `rdump query effective`: the query after presets are applied.
fn effective(out: &mut impl Write, query: Option<String>, preset: Vec<String>) -> Result<()> {
    let options = preset_options(preset);
    let query = query.unwrap_or_default();
    let explanation = crate::explain_query(&query, &options)?;
    writeln!(out, "{}", explanation.effective_query)?;
    Ok(())
}

/// `rdump query validate`: validity, normalized forms, and lint warnings.
fn validate(out: &mut impl Write, query: &str, preset: Vec<String>, json: bool) -> Result<()> {
    let options = preset_options(preset);
    let explanation = crate::explain_query(query, &options)?;
    // Never "Valid" for a query a search would reject (e.g. `matches:"("`).
    validate_predicates(&explanation, &options)?;
    let lints = planner::lint_query(query, &options)?;
    if json {
        writeln!(
            out,
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "valid": true,
                "effective_query": explanation.effective_query,
                "normalized_query": explanation.normalized_query,
                "simplified_query": explanation.simplified_query,
                "warnings": lints,
                "config_diagnostics": explanation.config_diagnostics,
            }))?
        )?;
        return Ok(());
    }
    writeln!(out, "Valid")?;
    writeln!(out, "Effective query: {}", explanation.effective_query)?;
    writeln!(out, "Normalized query: {}", explanation.normalized_query)?;
    writeln!(out, "Simplified query: {}", explanation.simplified_query)?;
    for lint in lints {
        writeln!(out, "Lint: {lint}")?;
    }
    Ok(())
}

/// `rdump query reference`: predicate families and aliases (text or JSON).
fn reference(out: &mut impl Write, json: bool) -> Result<()> {
    let catalog = crate::request::predicate_catalog();
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&catalog)?)?;
        return Ok(());
    }
    writeln!(
        out,
        "Metadata predicates: {}",
        join_keys(metadata_predicate_keys())
    )?;
    writeln!(
        out,
        "Content predicates: {}",
        join_keys(content_predicate_keys())
    )?;
    writeln!(
        out,
        "Semantic predicates: {}",
        join_keys(semantic_predicate_keys())
    )?;
    writeln!(
        out,
        "React predicates: {}",
        join_keys(react_predicate_keys())
    )?;
    writeln!(out, "\nAliases:")?;
    for descriptor in &catalog.predicates {
        if !descriptor.aliases.is_empty() {
            writeln!(
                out,
                "- {} => {}",
                descriptor.name,
                descriptor.aliases.join(", ")
            )?;
        }
        if !descriptor.deprecated_aliases.is_empty() {
            writeln!(
                out,
                "- deprecated {} => {}",
                descriptor.deprecated_aliases.join(", "),
                descriptor.name
            )?;
        }
    }
    Ok(())
}

/// `rdump query why-no-results`: explains an empty result set, or reports matches.
///
/// Invalid queries and search failures are reported on stdout with status 0, as this
/// is a diagnostic command.
fn why_no_results(
    out: &mut impl Write,
    query: &str,
    preset: Vec<String>,
    root: std::path::PathBuf,
) -> Result<()> {
    let options = SearchOptions {
        root,
        presets: preset,
        ..Default::default()
    };
    let explanation = match crate::explain_query(query, &options) {
        Ok(explanation) => explanation,
        Err(err) => {
            writeln!(out, "Invalid query.")?;
            writeln!(out, "Error: {err}")?;
            writeln!(
                out,
                "Hint: use explicit '&' or '|' operators between predicates, or run `rdump query explain`."
            )?;
            return Ok(());
        },
    };
    let report = match crate::search_with_stats(query, options) {
        Ok(report) => report,
        Err(err) => {
            writeln!(out, "Search failed before results could be analyzed.")?;
            writeln!(out, "Error: {err}")?;
            return Ok(());
        },
    };
    if !report.results.is_empty() {
        writeln!(
            out,
            "Query returned {} result(s); use search or query explain for more detail.",
            report.results.len()
        )?;
        return Ok(());
    }
    writeln!(out, "No results.")?;
    writeln!(out, "Effective query: {}", explanation.effective_query)?;
    writeln!(
        out,
        "Engine stats: candidates={} prefiltered={} evaluated={} matched_files={}",
        report.stats.candidate_files,
        report.stats.prefiltered_files,
        report.stats.evaluated_files,
        report.stats.matched_files
    )?;
    for note in explanation.notes {
        writeln!(out, "Note: {note}")?;
    }
    for diagnostic in &report.diagnostics {
        writeln!(out, "Diagnostic: {}", diagnostic.message.replace('\n', " "))?;
    }
    writeln!(out, "Hint: {}", no_results_hint(&report))?;
    Ok(())
}

/// The most specific explanation for an empty result set, from engine stats.
fn no_results_hint(report: &crate::SearchReport) -> String {
    let unsupported_language_skips = unsupported_language_skip_count(report);
    if report.stats.candidate_files == 0 {
        "the root and ignore settings produced zero candidate files.".to_string()
    } else if report.stats.prefiltered_files == 0 {
        "metadata predicates filtered everything before content or semantic evaluation.".to_string()
    } else if unsupported_language_skips > 0 {
        format!(
            "semantic predicates targeted unsupported languages in {unsupported_language_skips} candidate file(s)."
        )
    } else if report.stats.semantic_parse_failures > 0 {
        format!(
            "semantic parsing failed for {} file(s).",
            report.stats.semantic_parse_failures
        )
    } else if report.stats.semantic_degraded_parses > 0 {
        format!(
            "{} file(s) mostly failed to parse, so their semantic matches may be missing.",
            report.stats.semantic_degraded_parses
        )
    } else {
        "surviving files did not produce true content or semantic matches.".to_string()
    }
}

/// Read `path` for dialect detection, through the same [`MAX_FILE_SIZE`] bound as
/// searched content. The I/O error stays in the chain so it is classified as an
/// operational failure, whatever the path contains.
///
/// Like searched content, only a regular file is opened, without blocking: a FIFO named
/// `schema.sql` in a cloned repository used to hang the command (Rust-OE INPUT-1).
///
/// [`MAX_FILE_SIZE`]: crate::limits::MAX_FILE_SIZE
fn read_dialect_input(path: &Path) -> Result<String> {
    use crate::backend::RegularRead;
    use std::io::Read as _;
    let limit = crate::limits::MAX_FILE_SIZE;
    let file = match crate::backend::open_regular_file(path, true)
        .with_context(|| format!("failed to read {}", path.display()))?
    {
        RegularRead::Regular((file, _metadata)) => file,
        RegularRead::Missing => {
            return Err(anyhow!(io::Error::from(io::ErrorKind::NotFound)))
                .with_context(|| format!("failed to read {}", path.display()));
        },
        RegularRead::NotRegular | RegularRead::TooLarge => {
            return Err(crate::request::classify_as(
                rdump_contracts::ErrorCode::InvalidRequest,
                anyhow!(
                    "{} is not a regular file",
                    crate::formatter::escape_human_text(&path.display().to_string())
                ),
            ));
        },
    };
    let mut text = String::new();
    let _read = file
        .take(limit.saturating_add(1))
        .read_to_string(&mut text)
        .with_context(|| format!("failed to read {}", path.display()))?;
    if u64::try_from(text.len()).map_or(true, |len| len > limit) {
        return Err(anyhow!(
            "{} exceeds the maximum size of {limit} bytes",
            path.display()
        ));
    }
    Ok(text)
}

/// `rdump query dialect`: the SQL dialect detected for a file and why.
fn dialect(out: &mut impl Write, path: &Path) -> Result<()> {
    let text = read_dialect_input(path)?;
    let (_debug_detected, trace) = detect_sql_dialect_trace_for_debug(&text);
    let detected = detect_sql_dialect_for_debug(&text)
        .map(|dialect| dialect.key().to_string())
        .unwrap_or_else(|| "sql".to_string());
    writeln!(out, "path={}", path.display())?;
    writeln!(out, "detected_dialect={detected}")?;
    writeln!(out, "reason={trace}")?;
    Ok(())
}

fn explain_file(query: &str, path: &Path, options: &SearchOptions) -> Result<FileExplainReport> {
    let effective_query = planner::resolve_effective_query(query, options)?;
    let ast = planner::optimize_ast(parser::parse_query(&effective_query)?);

    let absolute_path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        options.root.join(path)
    };

    let changed_sets = crate::predicates::changed::resolve_changed_sets(
        &ast,
        &options.root,
        &crate::predicates::changed::GitInterrupt::default(),
    )?;
    let mut metadata_registry = create_metadata_predicate_registry();
    if let Some(sets) = &changed_sets {
        crate::predicates::changed::install_changed_sets(&mut metadata_registry, sets);
    }
    let mut metadata_context = FileContext::new(absolute_path.clone(), options.root.clone());
    let metadata_result =
        Evaluator::new(ast.clone(), metadata_registry).evaluate(&mut metadata_context)?;
    let metadata_diagnostics = metadata_context.take_diagnostics();

    let code_settings = CodeAwareSettings {
        sql_dialect: options.sql_dialect,
        sql_strict: options.sql_strict,
        language_override: options.language_override.clone(),
        semantic_budget_ms: options.semantic_budget_ms,
        max_semantic_matches_per_file: options.max_semantic_matches_per_file,
        semantic_match_mode: options.semantic_match_mode,
        semantic_strict: options.semantic_strict,
        language_debug: options.language_debug,
        sql_trace: options.sql_trace,
        ..Default::default()
    };
    let mut full_context = FileContext::new(absolute_path.clone(), options.root.clone());
    let mut full_registry = create_predicate_registry_with_settings(code_settings);
    if let Some(sets) = &changed_sets {
        crate::predicates::changed::install_changed_sets(&mut full_registry, sets);
    }
    let full_result = Evaluator::new(ast, full_registry).evaluate(&mut full_context)?;
    let full_diagnostics = full_context.take_diagnostics();
    let semantic_skip_reasons = full_context
        .take_semantic_skip_reasons()
        .into_iter()
        .map(|reason| format!("{reason:?}").to_lowercase())
        .collect();

    Ok(FileExplainReport {
        path: absolute_path.display().to_string(),
        effective_query,
        metadata_result: match_result_label(&metadata_result),
        full_result: match_result_label(&full_result),
        diagnostics: metadata_diagnostics
            .into_iter()
            .chain(full_diagnostics)
            .map(|diagnostic| diagnostic.message)
            .collect(),
        semantic_skip_reasons,
    })
}

fn join_keys(keys: Vec<parser::PredicateKey>) -> String {
    let mut names: Vec<_> = keys
        .into_iter()
        .map(|key| key.as_ref().to_string())
        .collect();
    names.sort();
    names.dedup();
    names.join(", ")
}

fn match_result_label(result: &MatchResult) -> String {
    match result {
        MatchResult::Boolean(value) => format!("boolean:{value}"),
        MatchResult::Hunks(hunks) => format!("hunks:{}", hunks.len()),
    }
}

fn unsupported_language_skip_count(report: &crate::SearchReport) -> usize {
    report
        .diagnostics
        .iter()
        .filter(|diagnostic| {
            diagnostic.kind == crate::content::DiagnosticKind::SemanticSkip
                && diagnostic
                    .message
                    .contains("no supported language profile matched")
        })
        .count()
}
