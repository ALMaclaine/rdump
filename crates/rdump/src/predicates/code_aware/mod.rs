//! Semantic (tree-sitter) predicates such as `func:`, `class:`, and `call:`.

use crate::evaluator::{FileContext, MatchResult};
use crate::parser::PredicateKey;
use crate::predicates::PredicateEvaluator;
use anyhow::Result;
use rdump_contracts::SemanticMatchMode;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

mod cache;
pub(crate) mod comments;
mod execution;
pub(crate) mod outline;
pub(crate) use execution::compile_semantic_pattern;
pub mod profiles;
mod selection;

/// Options that control semantic (tree-sitter) predicate evaluation.
#[derive(Debug, Clone, Default)]
pub struct CodeAwareSettings {
    /// Force a SQL dialect instead of detecting it from file content.
    pub sql_dialect: Option<SqlDialect>,
    /// Skip SQL files whose dialect cannot be determined instead of falling back to generic SQL.
    pub sql_strict: bool,
    /// Per-file time budget for semantic evaluation, in milliseconds.
    pub semantic_budget_ms: Option<u64>,
    /// Stop collecting semantic matches in a file after this many.
    pub max_semantic_matches_per_file: Option<usize>,
    /// Use this language profile key instead of the file extension.
    pub language_override: Option<String>,
    /// How semantic predicate values are compared with captured names.
    pub semantic_match_mode: SemanticMatchMode,
    /// Treat semantic parse failures as errors instead of skips.
    pub semantic_strict: bool,
    /// Emit diagnostics describing language-profile selection.
    pub language_debug: bool,
    /// Emit diagnostics describing SQL dialect detection.
    pub sql_trace: bool,
    /// Optional sink for semantic evaluation counters.
    pub telemetry: Option<Arc<SemanticTelemetry>>,
    /// The search's execution-budget clock; semantic parsing and querying stop when it
    /// runs out, not only when the per-file semantic budget does.
    pub(crate) search_clock: Option<Arc<crate::engine::SearchClock>>,
    /// The search's cancellation token; semantic parsing and querying stop when it fires,
    /// not only before the next candidate file.
    pub(crate) cancellation: Option<crate::SearchCancellationToken>,
}

impl CodeAwareSettings {
    /// The semantic settings `options` asks for, without telemetry, search clock or
    /// cancellation.
    pub(crate) fn from_options(options: &crate::SearchOptions) -> Self {
        Self {
            sql_dialect: options.sql_dialect,
            sql_strict: options.sql_strict,
            semantic_budget_ms: options.semantic_budget_ms,
            max_semantic_matches_per_file: options.max_semantic_matches_per_file,
            language_override: options.language_override.clone(),
            semantic_match_mode: options.semantic_match_mode,
            semantic_strict: options.semantic_strict,
            language_debug: options.language_debug,
            sql_trace: options.sql_trace,
            ..Self::default()
        }
    }

    /// Whether the search this evaluation belongs to was cancelled.
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancellation
            .as_ref()
            .is_some_and(crate::SearchCancellationToken::is_cancelled)
    }

    /// When semantic work started now must stop: the earlier of the per-file semantic
    /// budget and the search's remaining execution budget.
    pub(crate) fn semantic_deadline(&self) -> Option<std::time::Instant> {
        let semantic = self.semantic_budget_ms.and_then(|budget| {
            std::time::Instant::now().checked_add(std::time::Duration::from_millis(budget))
        });
        let execution = self
            .search_clock
            .as_ref()
            .and_then(|clock| clock.deadline());
        match (semantic, execution) {
            (Some(left), Some(right)) => Some(left.min(right)),
            (left, right) => left.or(right),
        }
    }
}

/// Thread-safe counters describing semantic evaluation across a search.
///
/// Counters are recorded through `&self`; lock poisoning is ignored because each
/// update is a single increment that cannot be left half-applied.
#[derive(Debug, Default)]
pub struct SemanticTelemetry {
    parse_failures_by_language: Mutex<BTreeMap<String, usize>>,
    degraded_parses_by_language: Mutex<BTreeMap<String, usize>>,
    budget_exhaustions: AtomicUsize,
    unsupported_language_skips: AtomicUsize,
    tree_cache_hits: AtomicUsize,
    tree_cache_misses: AtomicUsize,
}

impl SemanticTelemetry {
    /// Count a tree-sitter parse failure for `profile_key`.
    pub fn record_parse_failure(&self, profile_key: &str) {
        let mut guard = self
            .parse_failures_by_language
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let count = guard.entry(profile_key.to_string()).or_default();
        *count = count.saturating_add(1);
    }

    /// Count a file whose syntax tree for `profile_key` was mostly parse errors.
    pub fn record_degraded_parse(&self, profile_key: &str) {
        let mut guard = self
            .degraded_parses_by_language
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let count = guard.entry(profile_key.to_string()).or_default();
        *count = count.saturating_add(1);
    }

    /// Count a file whose semantic time budget ran out.
    pub fn record_budget_exhaustion(&self) {
        let _previous = self.budget_exhaustions.fetch_add(1, Ordering::SeqCst);
    }

    /// Count a file skipped because no language profile matched.
    pub fn record_unsupported_language(&self) {
        let _previous = self
            .unsupported_language_skips
            .fetch_add(1, Ordering::SeqCst);
    }

    /// Count a reuse of an already parsed syntax tree.
    pub fn record_tree_cache_hit(&self) {
        let _previous = self.tree_cache_hits.fetch_add(1, Ordering::SeqCst);
    }

    /// Count a syntax tree that had to be parsed.
    pub fn record_tree_cache_miss(&self) {
        let _previous = self.tree_cache_misses.fetch_add(1, Ordering::SeqCst);
    }

    /// Parse failures per language profile key.
    pub fn parse_failures_by_language(&self) -> BTreeMap<String, usize> {
        self.parse_failures_by_language
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Parse failures summed over all languages.
    pub fn total_parse_failures(&self) -> usize {
        self.parse_failures_by_language().values().copied().sum()
    }

    /// Mostly-error parses per language profile key.
    pub fn degraded_parses_by_language(&self) -> BTreeMap<String, usize> {
        self.degraded_parses_by_language
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Mostly-error parses summed over all languages.
    pub fn total_degraded_parses(&self) -> usize {
        self.degraded_parses_by_language().values().copied().sum()
    }

    /// Number of files whose semantic time budget ran out.
    pub fn budget_exhaustions(&self) -> usize {
        self.budget_exhaustions.load(Ordering::SeqCst)
    }

    /// Number of syntax-tree cache hits.
    pub fn tree_cache_hits(&self) -> usize {
        self.tree_cache_hits.load(Ordering::SeqCst)
    }

    /// Number of syntax-tree cache misses.
    pub fn tree_cache_misses(&self) -> usize {
        self.tree_cache_misses.load(Ordering::SeqCst)
    }
}

/// Defined at the crate root (it is public API; this module is `#[doc(hidden)]`).
pub use crate::SqlDialect;

/// The evaluator that uses tree-sitter to perform code-aware queries.
#[derive(Debug, Clone)]
pub struct CodeAwareEvaluator {
    settings: CodeAwareSettings,
}

impl CodeAwareEvaluator {
    /// Create an evaluator with the given semantic settings.
    pub fn new(settings: CodeAwareSettings) -> Self {
        Self { settings }
    }

    fn select_language_profile(
        &self,
        extension: &str,
        context: &mut FileContext,
    ) -> Result<Option<selection::SelectedProfile>> {
        selection::select_language_profile(&self.settings, extension, context)
    }

    #[cfg(test)]
    fn select_sql_profile(&self, context: &mut FileContext) -> Result<String> {
        selection::select_sql_profile(&self.settings, context)
    }

    fn compiled_query(
        &self,
        profile_key: &str,
        profile: &'static profiles::LanguageProfile,
        key: &PredicateKey,
        query: &str,
    ) -> Result<Arc<tree_sitter::Query>> {
        cache::compiled_query(profile_key, profile, key, query)
    }
}

/// Cumulative (hits, misses) for the process-wide compiled-query cache.
pub fn query_cache_metrics_snapshot() -> (usize, usize) {
    cache::cache_metrics_snapshot()
}

/// Detect the SQL dialect of `content`, or `None` when no dialect marker is found.
pub fn detect_sql_dialect_for_debug(content: &str) -> Option<SqlDialect> {
    selection::detect_sql_dialect(content)
}

/// Detect the SQL dialect of `content` and return a human-readable detection trace.
pub fn detect_sql_dialect_trace_for_debug(content: &str) -> (Option<SqlDialect>, String) {
    selection::detect_sql_dialect_with_trace(content)
}

impl PredicateEvaluator for CodeAwareEvaluator {
    fn evaluate(
        &self,
        context: &mut FileContext,
        key: &PredicateKey,
        value: &str,
    ) -> Result<MatchResult> {
        // 1. Determine the language from the file extension.
        let extension = context
            .path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        let Some((profile_key, mut profile)) = self.select_language_profile(&extension, context)?
        else {
            if let Some(telemetry) = &self.settings.telemetry {
                telemetry.record_unsupported_language();
            }
            context.push_semantic_skip(
                crate::SemanticSkipReason::UnsupportedLanguage,
                format!(
                    "Skipping semantic evaluation for {} because no supported language profile matched.",
                    context.path.display()
                ),
            );
            return Ok(MatchResult::Boolean(false)); // Not a supported language for this predicate.
        };

        // 2. Resolve the execution profile and tree, including SQL fallback when needed.
        let Some(plan) =
            execution::resolve_execution_plan(context, profile_key, profile, &self.settings)?
        else {
            return Ok(MatchResult::Boolean(false));
        };
        profile = plan.profile;

        // 3. Check the content and get the tree-sitter query for the execution profile.
        if !context.content_state()?.is_loaded() {
            context.push_semantic_skip(
                crate::SemanticSkipReason::ContentUnavailable,
                format!(
                    "Skipping semantic evaluation for {} because content was not available after safety checks.",
                    context.path.display()
                ),
            );
            return Ok(MatchResult::Boolean(false));
        }
        let Some(ts_query_str) = profile.queries.get(key).filter(|q| !q.is_empty()) else {
            return Ok(MatchResult::Boolean(false));
        };
        let query = self.compiled_query(&plan.profile_key, profile, key, ts_query_str)?;

        // 4. Execute the query and build match hunks.
        execution::execute_captures(
            context,
            &plan.tree,
            &query,
            execution::CaptureTarget { key, value },
            &self.settings,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evaluator::FileContext;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn test_sql_dialect_key() {
        assert_eq!(SqlDialect::Generic.key(), "sql");
        assert_eq!(SqlDialect::Postgres.key(), "sqlpg");
        assert_eq!(SqlDialect::Mysql.key(), "sqlmysql");
        assert_eq!(SqlDialect::Sqlite.key(), "sqlsqlite");
    }

    #[test]
    fn test_detect_sql_dialect_mysql() {
        let content = "DELIMITER //\nCREATE PROCEDURE foo() BEGIN END//";
        assert_eq!(
            selection::detect_sql_dialect(content),
            Some(SqlDialect::Mysql)
        );
    }

    #[test]
    fn test_detect_sql_dialect_sqlite() {
        let content = "CREATE TRIGGER foo BEGIN ATOMIC UPDATE t; END;";
        assert_eq!(
            selection::detect_sql_dialect(content),
            Some(SqlDialect::Sqlite)
        );
    }

    #[test]
    fn test_detect_sql_dialect_postgres() {
        let content = "CREATE FUNCTION foo() RETURNS TABLE (id INT) AS $$ BEGIN END $$";
        assert_eq!(
            selection::detect_sql_dialect(content),
            Some(SqlDialect::Postgres)
        );
    }

    #[test]
    fn test_detect_sql_dialect_postgres_plpgsql() {
        let content = "CREATE FUNCTION foo() language plpgsql AS $$ BEGIN END $$";
        assert_eq!(
            selection::detect_sql_dialect(content),
            Some(SqlDialect::Postgres)
        );
    }

    #[test]
    fn test_detect_sql_dialect_generic() {
        let content = "SELECT * FROM users;";
        assert_eq!(selection::detect_sql_dialect(content), None);
    }

    /// Markers found in real migrations, which rarely contain the strong ones above.
    #[test]
    fn test_detect_sql_dialect_from_common_migration_markers() {
        let cases = [
            (
                "CREATE TABLE t (id INT AUTO_INCREMENT PRIMARY KEY);",
                Some(SqlDialect::Mysql),
            ),
            (
                "CREATE TABLE t (id INT) ENGINE=InnoDB;",
                Some(SqlDialect::Mysql),
            ),
            (
                "CREATE TABLE t (id INTEGER PRIMARY KEY AUTOINCREMENT);",
                Some(SqlDialect::Sqlite),
            ),
            (
                "PRAGMA foreign_keys = ON;\nCREATE TABLE t (id INT);",
                Some(SqlDialect::Sqlite),
            ),
            (
                "CREATE TABLE t (k TEXT PRIMARY KEY) WITHOUT ROWID;",
                Some(SqlDialect::Sqlite),
            ),
            ("DO $$ BEGIN PERFORM 1; END $$;", Some(SqlDialect::Postgres)),
            (
                "CREATE TABLE t (doc JSONB NOT NULL);",
                Some(SqlDialect::Postgres),
            ),
            (
                "CREATE TABLE t (at TIMESTAMPTZ);",
                Some(SqlDialect::Postgres),
            ),
            (
                "CREATE EXTENSION IF NOT EXISTS pgcrypto;",
                Some(SqlDialect::Postgres),
            ),
            (
                "CREATE FUNCTION f() RETURNS void LANGUAGE PLPGSQL AS 'x';",
                Some(SqlDialect::Postgres),
            ),
            // SQLite's `jsonb()` function is not the PostgreSQL type.
            ("SELECT jsonb(payload) FROM t;", None),
            ("SELECT jsonb (payload) FROM t;", None),
        ];
        for (content, expected) in cases {
            assert_eq!(
                selection::detect_sql_dialect(content),
                expected,
                "{content}"
            );
        }
    }

    #[test]
    fn test_code_aware_evaluator_new() {
        let settings = CodeAwareSettings::default();
        let evaluator = CodeAwareEvaluator::new(settings);
        assert!(evaluator.settings.sql_dialect.is_none());
    }

    #[test]
    fn test_code_aware_evaluator_with_dialect() {
        let settings = CodeAwareSettings {
            sql_dialect: Some(SqlDialect::Postgres),
            ..Default::default()
        };
        let evaluator = CodeAwareEvaluator::new(settings);
        assert_eq!(evaluator.settings.sql_dialect, Some(SqlDialect::Postgres));
    }

    #[test]
    fn test_select_language_profile_rust() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.rs");
        fs::write(&file_path, "fn main() {}").unwrap();

        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());
        let mut context = FileContext::new(file_path, dir.path().to_path_buf());

        let result = evaluator
            .select_language_profile("rs", &mut context)
            .unwrap();
        assert!(result.is_some());
        let (key, profile) = result.unwrap();
        assert_eq!(key, "rs");
        assert_eq!(profile.name, "Rust");
    }

    /// Every extension `rdump lang` lists selects its language: `.h` was listed for C (and
    /// `.htm`, `.phtml`, `.pgsql`, ... for theirs) but resolved to no profile at all.
    #[test]
    fn every_declared_extension_selects_its_profile() {
        let dir = tempdir().unwrap();
        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());
        for entry in profiles::list_canonical_language_profiles() {
            for extension in &entry.profile.extensions {
                if *extension == "sql" {
                    continue; // dialect detection, covered below
                }
                let file_path = dir.path().join(format!("file.{extension}"));
                fs::write(&file_path, "x").unwrap();
                let mut context = FileContext::new(file_path, dir.path().to_path_buf());
                let (key, profile) = evaluator
                    .select_language_profile(extension, &mut context)
                    .unwrap()
                    .unwrap_or_else(|| panic!("`.{extension}` selects no profile"));
                assert_eq!(profile.name, entry.profile.name, ".{extension} -> {key}");
            }
        }
    }

    #[test]
    fn test_select_language_profile_unsupported() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.xyz");
        fs::write(&file_path, "some content").unwrap();

        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());
        let mut context = FileContext::new(file_path, dir.path().to_path_buf());

        let result = evaluator
            .select_language_profile("xyz", &mut context)
            .unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn test_select_language_profile_via_shebang() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("script");
        fs::write(&file_path, "#!/usr/bin/env python3\nprint('hi')\n").unwrap();

        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());
        let mut context = FileContext::new(file_path, dir.path().to_path_buf());

        let result = evaluator.select_language_profile("", &mut context).unwrap();
        assert!(result.is_some());
        let (key, profile) = result.unwrap();
        assert_eq!(key, "py");
        assert_eq!(profile.name, "Python");
    }

    #[test]
    fn typescript_runner_shebangs_select_typescript() {
        let dir = tempdir().unwrap();
        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());
        for (shebang, expected) in [
            ("#!/usr/bin/env node", "js"),
            ("#!/usr/bin/env -S deno run --allow-read", "ts"),
            ("#!/usr/bin/env ts-node", "ts"),
            ("#!/usr/bin/env -S npx tsx", "ts"),
            ("#!/usr/bin/env bun", "ts"),
        ] {
            let file_path = dir.path().join("script");
            fs::write(&file_path, format!("{shebang}\nconst x: number = 1;\n")).unwrap();
            let mut context = FileContext::new(file_path, dir.path().to_path_buf());
            let (key, _) = evaluator
                .select_language_profile("", &mut context)
                .unwrap()
                .unwrap();
            assert_eq!(key, expected, "{shebang}");
        }
    }

    #[test]
    fn test_select_language_profile_sql_with_dialect() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.sql");
        fs::write(&file_path, "SELECT * FROM users;").unwrap();

        let settings = CodeAwareSettings {
            sql_dialect: Some(SqlDialect::Postgres),
            ..Default::default()
        };
        let evaluator = CodeAwareEvaluator::new(settings);
        let mut context = FileContext::new(file_path, dir.path().to_path_buf());

        let result = evaluator
            .select_language_profile("sql", &mut context)
            .unwrap();
        assert!(result.is_some());
        let (key, _) = result.unwrap();
        assert_eq!(key, "sqlpg");
    }

    #[test]
    fn test_select_sql_profile_cached() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.sql");
        fs::write(&file_path, "SELECT * FROM users;").unwrap();

        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());
        let mut context = FileContext::new(file_path, dir.path().to_path_buf());

        // Pre-set the cached key
        context.set_sql_profile_key("cached_key");

        let result = evaluator.select_sql_profile(&mut context).unwrap();
        assert_eq!(result, "cached_key");
    }

    #[test]
    fn test_evaluate_unsupported_extension() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.xyz");
        fs::write(&file_path, "some content").unwrap();

        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());
        let mut context = FileContext::new(file_path, dir.path().to_path_buf());

        let result = evaluator
            .evaluate(&mut context, &PredicateKey::Func, "main")
            .unwrap();
        assert!(!result.is_match());
    }

    #[test]
    fn test_evaluate_unsupported_predicate_for_language() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.css");
        fs::write(&file_path, ".class { color: red; }").unwrap();

        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());
        let mut context = FileContext::new(file_path, dir.path().to_path_buf());

        // CSS doesn't support func predicate
        let result = evaluator
            .evaluate(&mut context, &PredicateKey::Func, "main")
            .unwrap();
        assert!(!result.is_match());
    }

    #[test]
    fn test_evaluate_rust_func() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.rs");
        fs::write(&file_path, "fn main() {}\nfn helper() {}").unwrap();

        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());
        let mut context = FileContext::new(file_path, dir.path().to_path_buf());

        let result = evaluator
            .evaluate(&mut context, &PredicateKey::Func, "main")
            .unwrap();
        assert!(result.is_match());
    }

    #[test]
    fn test_evaluate_rust_func_not_found() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.rs");
        fs::write(&file_path, "fn main() {}").unwrap();

        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());
        let mut context = FileContext::new(file_path, dir.path().to_path_buf());

        let result = evaluator
            .evaluate(&mut context, &PredicateKey::Func, "nonexistent")
            .unwrap();
        assert!(!result.is_match());
    }

    #[test]
    fn test_evaluate_import_contains() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.rs");
        fs::write(&file_path, "use std::collections::HashMap;").unwrap();

        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());
        let mut context = FileContext::new(file_path, dir.path().to_path_buf());

        // Import predicate uses contains matching
        let result = evaluator
            .evaluate(&mut context, &PredicateKey::Import, "HashMap")
            .unwrap();
        assert!(result.is_match());
    }

    #[test]
    fn test_evaluate_comment_contains() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.rs");
        fs::write(&file_path, "// TODO: fix this\nfn main() {}").unwrap();

        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());
        let mut context = FileContext::new(file_path, dir.path().to_path_buf());

        let result = evaluator
            .evaluate(&mut context, &PredicateKey::Comment, "TODO")
            .unwrap();
        assert!(result.is_match());
    }

    #[test]
    fn test_evaluate_string_contains() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.rs");
        fs::write(&file_path, "fn main() { let s = \"hello world\"; }").unwrap();

        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());
        let mut context = FileContext::new(file_path, dir.path().to_path_buf());

        let result = evaluator
            .evaluate(&mut context, &PredicateKey::Str, "hello")
            .unwrap();
        assert!(result.is_match());
    }

    #[test]
    fn test_evaluate_call_contains() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.rs");
        fs::write(&file_path, "fn main() { println!(\"hi\"); }").unwrap();

        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());
        let mut context = FileContext::new(file_path, dir.path().to_path_buf());

        let result = evaluator
            .evaluate(&mut context, &PredicateKey::Call, "println")
            .unwrap();
        assert!(result.is_match());
    }

    #[test]
    fn test_evaluate_wildcard_match() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.rs");
        fs::write(&file_path, "fn any_func() {}").unwrap();

        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());
        let mut context = FileContext::new(file_path, dir.path().to_path_buf());

        // Wildcard "." should match any function
        let result = evaluator
            .evaluate(&mut context, &PredicateKey::Func, ".")
            .unwrap();
        assert!(result.is_match());
    }

    #[test]
    fn test_evaluate_no_extension() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("Makefile");
        fs::write(&file_path, "all:\n\techo hello").unwrap();

        let evaluator = CodeAwareEvaluator::new(CodeAwareSettings::default());
        let mut context = FileContext::new(file_path, dir.path().to_path_buf());

        // No extension means unsupported
        let result = evaluator
            .evaluate(&mut context, &PredicateKey::Func, "main")
            .unwrap();
        assert!(!result.is_match());
    }
}
