//! Per-file query evaluation: lazily loaded file context and AST evaluation.

use anyhow::{Context, Result, anyhow};
use std::fmt;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use tree_sitter::{Parser, Range, Tree};

use crate::SemanticSkipReason;
use crate::backend::{BackendMetadata, RealFsSearchBackend, SearchBackend};
use crate::content::{
    ContentState, LoadedContent, SearchDiagnostic, load_search_content_with_backend,
};
use crate::parser::{AstNode, LogicalOperator, PredicateKey};
use crate::predicates::PredicateRegistry;

/// The result of an evaluation for a single file.
#[derive(Debug, Clone)]
pub enum MatchResult {
    /// Whole-file result for non-hunkable predicates like `ext:rs` or `size:>10kb`.
    Boolean(bool),
    /// Matching source ranges from code-aware predicates; empty means no match.
    Hunks(Vec<Range>),
}

/// A tree-sitter parse was abandoned because its time budget ran out.
#[derive(Debug, Clone)]
pub struct ParseDeadlineExceeded {
    /// File whose parse was abandoned.
    pub path: PathBuf,
}

impl fmt::Display for ParseDeadlineExceeded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "tree-sitter parsing of {} stopped at its time budget",
            self.path.display()
        )
    }
}

impl std::error::Error for ParseDeadlineExceeded {}

/// Holds the context for a single file being evaluated.
/// It lazily loads content and caches the tree-sitter AST.
pub struct FileContext {
    /// Backend-resolved path used for reads.
    pub path: PathBuf,
    /// Normalized search root the file was found under.
    pub root: PathBuf,
    /// Path shown to users in results and diagnostics.
    pub display_path: PathBuf,
    backend: Arc<dyn SearchBackend>,
    metadata: Option<BackendMetadata>,
    content: Option<LoadedContent>,
    // Cache for the parsed tree-sitter AST
    tree: Option<Tree>,
    /// Share of the process-wide parse gate held while `tree` is cached (Rust-OE INPUT-1).
    parse_permit: Option<crate::parse_gate::ParsePermit>,
    /// Language key for the cached tree (used to reparse when dialect changes).
    tree_language_key: Option<String>,
    /// Whether the cached tree's error coverage has been checked (once per parse).
    tree_quality_checked: bool,
    /// Cached SQL dialect/profile key chosen for this file.
    sql_profile_key: Option<String>,
    diagnostics: Vec<SearchDiagnostic>,
    semantic_skip_reasons: Vec<SemanticSkipReason>,
}

impl fmt::Debug for FileContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileContext")
            .field("path", &self.path)
            .field("root", &self.root)
            .field("display_path", &self.display_path)
            .field("content_loaded", &self.content.is_some())
            .field("tree_language_key", &self.tree_language_key)
            .finish_non_exhaustive()
    }
}

impl FileContext {
    /// Create a context for `path` under `root` using the real filesystem backend.
    pub fn new(path: PathBuf, root: PathBuf) -> Self {
        Self::with_backend(path, root, Arc::new(RealFsSearchBackend))
    }

    /// Create a context that resolves and reads `path` through `backend`.
    ///
    /// If the backend cannot normalize the root or path, the given values are used as-is.
    pub fn with_backend(path: PathBuf, root: PathBuf, backend: Arc<dyn SearchBackend>) -> Self {
        let canonical_root = backend.normalize_root(&root).unwrap_or(root.clone());
        let identity = backend
            .normalize_path(&canonical_root, &root, &path)
            .unwrap_or(crate::backend::BackendPathIdentity {
                display_path: path.clone(),
                resolved_path: path.clone(),
                root_relative_path: None,
                resolution: crate::PathResolution::Fallback,
            });
        FileContext {
            display_path: identity.display_path,
            path: identity.resolved_path,
            root: canonical_root,
            backend,
            metadata: None,
            content: None,
            tree: None,
            parse_permit: None,
            tree_language_key: None,
            tree_quality_checked: false,
            sql_profile_key: None,
            diagnostics: Vec::new(),
            semantic_skip_reasons: Vec::new(),
        }
    }

    /// A context for a file whose content was already loaded (for example a
    /// materialized result), so it is not read again. Parses still go through the
    /// parse gate.
    pub(crate) fn with_loaded_content(
        display_path: PathBuf,
        resolved_path: PathBuf,
        backend: Arc<dyn SearchBackend>,
        content: LoadedContent,
    ) -> Self {
        let root = resolved_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        FileContext {
            display_path,
            path: resolved_path,
            root,
            backend,
            metadata: None,
            content: Some(content),
            tree: None,
            parse_permit: None,
            tree_language_key: None,
            tree_quality_checked: false,
            sql_profile_key: None,
            diagnostics: Vec::new(),
            semantic_skip_reasons: Vec::new(),
        }
    }

    /// The backend used for metadata and content reads.
    pub fn backend(&self) -> &Arc<dyn SearchBackend> {
        &self.backend
    }

    /// The backend-resolved path of the file.
    pub fn resolved_path(&self) -> &Path {
        &self.path
    }

    /// The normalized search root.
    pub fn root_path(&self) -> &Path {
        &self.root
    }

    /// The file path relative to the root, or `None` if it lies outside the root.
    pub fn root_relative_path(&self) -> Option<&Path> {
        self.path.strip_prefix(&self.root).ok()
    }

    /// File metadata, fetched from the backend on first use and cached.
    ///
    /// # Errors
    ///
    /// Returns the backend's error if the file cannot be stat-ed.
    pub fn metadata(&mut self) -> Result<&BackendMetadata> {
        if self.metadata.is_none() {
            let stat = self.backend.stat(&self.path)?;
            return Ok(self.metadata.insert(stat));
        }
        self.metadata
            .as_ref()
            .ok_or_else(|| anyhow!("metadata cache unexpectedly empty"))
    }

    /// Normalize `path` relative to this context's root through the backend.
    ///
    /// # Errors
    ///
    /// Returns the backend's error if the path cannot be normalized.
    pub fn normalized_path(&self, path: &Path) -> Result<crate::backend::BackendPathIdentity> {
        self.backend.normalize_path(&self.root, &self.root, path)
    }

    /// Load the file content through the backend on first use and cache it.
    fn loaded_content(&mut self) -> Result<&LoadedContent> {
        if self.content.is_none() {
            let loaded = load_search_content_with_backend(
                self.backend.as_ref(),
                &self.path,
                &self.display_path,
            )?;
            return Ok(self.content.insert(loaded));
        }
        self.content
            .as_ref()
            .ok_or_else(|| anyhow!("content cache unexpectedly empty"))
    }

    /// The searchable file content (empty when the content was skipped).
    ///
    /// # Errors
    ///
    /// Returns an error if the content cannot be read.
    pub fn get_content(&mut self) -> Result<&str> {
        Ok(self.loaded_content()?.content.as_ref())
    }

    /// The searchable file content as a shared string.
    ///
    /// # Errors
    ///
    /// Returns an error if the content cannot be read.
    pub fn get_content_arc(&mut self) -> Result<Arc<str>> {
        Ok(Arc::clone(&self.loaded_content()?.content))
    }

    /// Whether the content was loaded, decoded lossily, or skipped.
    ///
    /// # Errors
    ///
    /// Returns an error if the content cannot be read.
    pub fn content_state(&mut self) -> Result<ContentState> {
        Ok(self.loaded_content()?.state)
    }

    /// The load diagnostics when content was already loaded and withheld for exceeding the
    /// size bound, without loading it. A predicate that needed this content saw only an
    /// empty string, so a non-match is not a real answer (Rust-OE INPUT-7).
    pub(crate) fn too_large_content_diagnostics(&self) -> Option<&[SearchDiagnostic]> {
        self.content
            .as_ref()
            .filter(|content| {
                matches!(
                    content.state,
                    ContentState::Skipped {
                        reason: crate::content::ContentSkipReason::TooLarge
                    }
                )
            })
            .map(|content| content.diagnostics.as_slice())
    }

    /// Diagnostics produced while loading the content.
    ///
    /// # Errors
    ///
    /// Returns an error if the content cannot be read.
    pub fn content_diagnostics(&mut self) -> Result<Vec<SearchDiagnostic>> {
        Ok(self.loaded_content()?.diagnostics.clone())
    }

    /// Parse the file with tree-sitter for `language_key`, caching the tree.
    ///
    /// The cached tree is reused only when it was built for the same language key.
    ///
    /// # Errors
    ///
    /// Returns an error if the content cannot be read, the grammar cannot be loaded,
    /// or tree-sitter fails to produce a tree.
    pub fn get_tree(
        &mut self,
        language_key: &str,
        language: tree_sitter::Language,
    ) -> Result<&Tree> {
        self.get_tree_before(language_key, language, None)
    }

    /// [`get_tree`](Self::get_tree), abandoning the parse once `deadline` passes.
    ///
    /// # Errors
    ///
    /// As [`get_tree`](Self::get_tree); a parse stopped by the deadline returns a
    /// [`ParseDeadlineExceeded`] error and caches nothing.
    pub fn get_tree_before(
        &mut self,
        language_key: &str,
        language: tree_sitter::Language,
        deadline: Option<std::time::Instant>,
    ) -> Result<&Tree> {
        self.get_tree_unless_cancelled(language_key, language, deadline, None)
    }

    /// [`get_tree_before`](Self::get_tree_before) that also stops, with the same
    /// [`ParseDeadlineExceeded`] error, once `cancellation` is cancelled: while waiting for
    /// the parse gate and during the parse itself, so a cancelled search does not keep a
    /// CPU (and the parse's memory) busy for the rest of a large file.
    pub(crate) fn get_tree_unless_cancelled(
        &mut self,
        language_key: &str,
        language: tree_sitter::Language,
        deadline: Option<std::time::Instant>,
        cancellation: Option<&crate::SearchCancellationToken>,
    ) -> Result<&Tree> {
        let cancelled = || cancellation.is_some_and(crate::SearchCancellationToken::is_cancelled);
        if self.tree.is_none() || self.tree_language_key.as_deref() != Some(language_key) {
            // Release any tree (and its permit) cached for another language before waiting,
            // so a reparse never waits on this file's own share of the gate.
            self.tree = None;
            self.tree_language_key = None;
            self.parse_permit = None;
            let path_display = self.path.display().to_string();
            let content = self.get_content()?;
            let mut parser = Parser::new();
            parser.set_language(&language).with_context(|| {
                format!("Failed to set language for tree-sitter parser on {path_display}")
            })?;
            let bytes = content.as_bytes();
            let weight = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
            let Some(permit) = crate::parse_gate::global().acquire_unless_cancelled(
                weight,
                deadline,
                cancellation,
            ) else {
                return Err(anyhow::Error::new(ParseDeadlineExceeded {
                    path: self.path.clone(),
                }));
            };
            let mut timed_out = false;
            let mut progress = |_state: &tree_sitter::ParseState| {
                if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline)
                    || cancelled()
                {
                    timed_out = true;
                    std::ops::ControlFlow::Break(())
                } else {
                    std::ops::ControlFlow::Continue(())
                }
            };
            let parsed = parser.parse_with_options(
                &mut |offset, _| bytes.get(offset..).unwrap_or_default(),
                None,
                Some(tree_sitter::ParseOptions::new().progress_callback(&mut progress)),
            );
            let tree = match parsed {
                Some(tree) => tree,
                None if timed_out => {
                    return Err(anyhow::Error::new(ParseDeadlineExceeded {
                        path: self.path.clone(),
                    }));
                },
                None => return Err(anyhow!("tree-sitter failed to parse {path_display}")),
            };
            self.tree_language_key = Some(language_key.to_string());
            self.tree_quality_checked = false;
            self.parse_permit = Some(permit);
            return Ok(self.tree.insert(tree));
        }
        self.tree
            .as_ref()
            .ok_or_else(|| anyhow!("syntax tree cache unexpectedly empty"))
    }

    /// `true` the first time it is called for the cached tree, then `false` until the file
    /// is parsed again, so a parse's error coverage is reported once however many
    /// predicates reuse the tree.
    pub(crate) fn first_tree_quality_check(&mut self) -> bool {
        !std::mem::replace(&mut self.tree_quality_checked, true)
    }

    /// Whether a tree for `language_key` is already cached.
    pub fn has_tree_for(&self, language_key: &str) -> bool {
        self.tree.is_some() && self.tree_language_key.as_deref() == Some(language_key)
    }

    /// Returns the cached SQL profile key, if any.
    pub fn sql_profile_key(&self) -> Option<&str> {
        self.sql_profile_key.as_deref()
    }

    /// Stores the SQL profile key chosen for this file.
    pub fn set_sql_profile_key(&mut self, key: &str) {
        self.sql_profile_key = Some(key.to_string());
    }

    /// Record a diagnostic to report with this file's result.
    pub fn push_diagnostic(&mut self, diagnostic: SearchDiagnostic) {
        self.diagnostics.push(diagnostic);
    }

    /// Record that semantic evaluation was skipped, with a user-facing diagnostic.
    pub fn push_semantic_skip(&mut self, reason: SemanticSkipReason, message: impl Into<String>) {
        self.semantic_skip_reasons.push(reason);
        self.diagnostics.push(SearchDiagnostic::semantic_skip(
            self.display_path.clone(),
            message,
        ));
    }

    /// Remove and return all recorded diagnostics.
    pub fn take_diagnostics(&mut self) -> Vec<SearchDiagnostic> {
        std::mem::take(&mut self.diagnostics)
    }

    /// Remove and return all recorded semantic skip reasons.
    pub fn take_semantic_skip_reasons(&mut self) -> Vec<SemanticSkipReason> {
        std::mem::take(&mut self.semantic_skip_reasons)
    }
}

/// The main evaluator struct. It holds the AST and the predicate registry.
pub struct Evaluator {
    ast: AstNode,
    registry: PredicateRegistry,
}

impl fmt::Debug for Evaluator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Evaluator")
            .field("ast", &self.ast)
            .field("registered_keys", &self.registry.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl Evaluator {
    /// Create an evaluator for `ast`; predicates missing from `registry` evaluate as matches.
    pub fn new(ast: AstNode, registry: PredicateRegistry) -> Self {
        Evaluator { ast, registry }
    }

    /// Evaluates the query for a given file path.
    ///
    /// # Errors
    ///
    /// Returns the first error from a predicate evaluator.
    pub fn evaluate(&self, context: &mut FileContext) -> Result<MatchResult> {
        self.evaluate_node(&self.ast, context)
    }

    /// Recursively evaluates an AST node.
    fn evaluate_node(&self, node: &AstNode, context: &mut FileContext) -> Result<MatchResult> {
        match node {
            AstNode::Predicate(key, value) => self.evaluate_predicate(key, value, context),
            AstNode::LogicalOp(op, left, right) => {
                let left_res = self.evaluate_node(left, context)?;

                // Short-circuit AND if left is false
                if *op == LogicalOperator::And && !left_res.is_match() {
                    return Ok(MatchResult::Boolean(false));
                }

                // Short-circuit OR if left is a full-file match
                if *op == LogicalOperator::Or && matches!(left_res, MatchResult::Boolean(true)) {
                    return Ok(left_res);
                }

                let right_res = self.evaluate_node(right, context)?;
                Ok(left_res.combine_with(right_res, op))
            },
            AstNode::Not(inner_node) => {
                // If the inner predicate of a NOT is not in the registry (e.g., a content
                // predicate during the metadata-only pass), we cannot definitively say the file
                // *doesn't* match. We must assume it *could* match and let the full evaluator decide.
                if let AstNode::Predicate(key, _) = &**inner_node
                    && !self.registry.contains_key(key)
                {
                    return Ok(MatchResult::Boolean(true));
                }
                let result = self.evaluate_node(inner_node, context)?;
                Ok(MatchResult::Boolean(!result.is_match()))
            },
        }
    }

    /// Evaluates a single predicate.
    fn evaluate_predicate(
        &self,
        key: &PredicateKey,
        value: &str,
        context: &mut FileContext,
    ) -> Result<MatchResult> {
        if let Some(evaluator) = self.registry.get(key) {
            evaluator.evaluate(context, key, value)
        } else {
            // If a predicate is not in the current registry (e.g., a content predicate
            // during the metadata-only pass), it's considered a "pass" for this stage.
            Ok(MatchResult::Boolean(true))
        }
    }
}

impl MatchResult {
    /// Returns true if the result is considered a match.
    pub fn is_match(&self) -> bool {
        match self {
            MatchResult::Boolean(b) => *b,
            MatchResult::Hunks(h) => !h.is_empty(),
        }
    }

    /// Combines two match results based on a logical operator.
    pub fn combine_with(self, other: MatchResult, op: &LogicalOperator) -> Self {
        match op {
            LogicalOperator::And => self.combine_and(other),
            LogicalOperator::Or => self.combine_or(other),
        }
    }

    // Helper for AND logic
    fn combine_and(self, other: MatchResult) -> Self {
        if !self.is_match() || !other.is_match() {
            return MatchResult::Boolean(false);
        }
        match (self, other) {
            // Both are hunks: combine them, sort, and deduplicate.
            (MatchResult::Hunks(mut a), MatchResult::Hunks(b)) => {
                a.extend(b);
                a.sort_by_key(|r| r.start_byte);
                a.dedup();
                MatchResult::Hunks(a)
            },
            // One is a hunk, the other is a full-file match (true). Keep the hunks.
            (h @ MatchResult::Hunks(_), MatchResult::Boolean(true)) => h,
            (MatchResult::Boolean(true), h @ MatchResult::Hunks(_)) => h,
            // Both are full-file matches.
            (MatchResult::Boolean(true), MatchResult::Boolean(true)) => MatchResult::Boolean(true),
            // Unreachable due to the initial `is_match` check.
            (MatchResult::Boolean(false), _) | (_, MatchResult::Boolean(false)) => {
                MatchResult::Boolean(false)
            },
        }
    }

    // Helper for OR logic
    fn combine_or(self, other: MatchResult) -> Self {
        match (self, other) {
            // If either is a full-file match, the result is a full-file match.
            (MatchResult::Boolean(true), _) | (_, MatchResult::Boolean(true)) => {
                MatchResult::Boolean(true)
            },
            // Both are hunks: combine them, sort, and deduplicate.
            (MatchResult::Hunks(mut a), MatchResult::Hunks(b)) => {
                a.extend(b);
                a.sort_by_key(|r| r.start_byte);
                a.dedup();
                MatchResult::Hunks(a)
            },
            // One is a hunk, the other is a non-match. Keep the hunks.
            (h @ MatchResult::Hunks(_), MatchResult::Boolean(false)) => h,
            (MatchResult::Boolean(false), h @ MatchResult::Hunks(_)) => h,
            // Both are non-matches.
            (MatchResult::Boolean(false), MatchResult::Boolean(false)) => {
                MatchResult::Boolean(false)
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::LogicalOperator;
    use std::fs;
    use tempfile::tempdir;
    use tree_sitter::Point;
    use tree_sitter_rust::LANGUAGE;

    #[test]
    fn test_match_result_is_match_boolean() {
        assert!(MatchResult::Boolean(true).is_match());
        assert!(!MatchResult::Boolean(false).is_match());
    }

    #[test]
    fn test_match_result_is_match_hunks() {
        let empty_hunks = MatchResult::Hunks(vec![]);
        assert!(!empty_hunks.is_match());

        let with_hunks = MatchResult::Hunks(vec![Range {
            start_byte: 0,
            end_byte: 10,
            start_point: Point { row: 0, column: 0 },
            end_point: Point { row: 0, column: 10 },
        }]);
        assert!(with_hunks.is_match());
    }

    #[test]
    fn test_combine_and_both_false() {
        let result1 = MatchResult::Boolean(false);
        let result2 = MatchResult::Boolean(false);
        let combined = result1.combine_with(result2, &LogicalOperator::And);
        assert!(!combined.is_match());
    }

    #[test]
    fn test_combine_and_left_false() {
        let result1 = MatchResult::Boolean(false);
        let result2 = MatchResult::Boolean(true);
        let combined = result1.combine_with(result2, &LogicalOperator::And);
        assert!(!combined.is_match());
    }

    #[test]
    fn test_combine_and_right_false() {
        let result1 = MatchResult::Boolean(true);
        let result2 = MatchResult::Boolean(false);
        let combined = result1.combine_with(result2, &LogicalOperator::And);
        assert!(!combined.is_match());
    }

    #[test]
    fn test_combine_and_hunks_with_empty() {
        let hunks = vec![Range {
            start_byte: 0,
            end_byte: 10,
            start_point: Point { row: 0, column: 0 },
            end_point: Point { row: 0, column: 10 },
        }];
        let result1 = MatchResult::Hunks(hunks);
        let result2 = MatchResult::Hunks(vec![]);
        let combined = result1.combine_with(result2, &LogicalOperator::And);
        assert!(!combined.is_match());
    }

    #[test]
    fn test_combine_or_left_true() {
        let result1 = MatchResult::Boolean(true);
        let result2 = MatchResult::Boolean(false);
        let combined = result1.combine_with(result2, &LogicalOperator::Or);
        assert!(combined.is_match());
        if let MatchResult::Boolean(true) = combined {
            // expected
        } else {
            panic!("Expected Boolean(true)");
        }
    }

    #[test]
    fn test_combine_or_right_true() {
        let result1 = MatchResult::Boolean(false);
        let result2 = MatchResult::Boolean(true);
        let combined = result1.combine_with(result2, &LogicalOperator::Or);
        assert!(combined.is_match());
    }

    #[test]
    fn test_combine_or_hunks_with_false() {
        let hunks = vec![Range {
            start_byte: 0,
            end_byte: 10,
            start_point: Point { row: 0, column: 0 },
            end_point: Point { row: 0, column: 10 },
        }];
        let result1 = MatchResult::Hunks(hunks.clone());
        let result2 = MatchResult::Boolean(false);
        let combined = result1.combine_with(result2, &LogicalOperator::Or);
        if let MatchResult::Hunks(h) = combined {
            assert_eq!(h.len(), 1);
        } else {
            panic!("Expected Hunks");
        }
    }

    #[test]
    fn test_combine_or_false_with_hunks() {
        let hunks = vec![Range {
            start_byte: 0,
            end_byte: 10,
            start_point: Point { row: 0, column: 0 },
            end_point: Point { row: 0, column: 10 },
        }];
        let result1 = MatchResult::Boolean(false);
        let result2 = MatchResult::Hunks(hunks.clone());
        let combined = result1.combine_with(result2, &LogicalOperator::Or);
        if let MatchResult::Hunks(h) = combined {
            assert_eq!(h.len(), 1);
        } else {
            panic!("Expected Hunks");
        }
    }

    #[test]
    fn test_file_context_sql_profile() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.sql");
        fs::write(&file_path, "SELECT 1;").unwrap();

        let mut context = FileContext::new(file_path, dir.path().to_path_buf());
        assert!(context.sql_profile_key().is_none());

        context.set_sql_profile_key("sqlpg");
        assert_eq!(context.sql_profile_key(), Some("sqlpg"));
    }

    #[test]
    fn test_combine_and_hunk_with_true() {
        let hunks = vec![Range {
            start_byte: 0,
            end_byte: 10,
            start_point: Point { row: 0, column: 0 },
            end_point: Point { row: 0, column: 10 },
        }];
        let result1 = MatchResult::Hunks(hunks.clone());
        let result2 = MatchResult::Boolean(true);
        let combined = result1.combine_with(result2, &LogicalOperator::And);
        if let MatchResult::Hunks(h) = combined {
            assert_eq!(h.len(), 1);
        } else {
            panic!("Expected Hunks");
        }
    }

    #[test]
    fn test_combine_and_true_with_hunk() {
        let hunks = vec![Range {
            start_byte: 0,
            end_byte: 10,
            start_point: Point { row: 0, column: 0 },
            end_point: Point { row: 0, column: 10 },
        }];
        let result1 = MatchResult::Boolean(true);
        let result2 = MatchResult::Hunks(hunks.clone());
        let combined = result1.combine_with(result2, &LogicalOperator::And);
        if let MatchResult::Hunks(h) = combined {
            assert_eq!(h.len(), 1);
        } else {
            panic!("Expected Hunks");
        }
    }

    #[test]
    fn test_combine_and_both_true() {
        let result1 = MatchResult::Boolean(true);
        let result2 = MatchResult::Boolean(true);
        let combined = result1.combine_with(result2, &LogicalOperator::And);
        if let MatchResult::Boolean(true) = combined {
            // expected
        } else {
            panic!("Expected Boolean(true)");
        }
    }

    #[test]
    fn test_combine_with_hunks_and() {
        let hunks1 = vec![Range {
            start_byte: 10,
            end_byte: 20,
            start_point: Point { row: 0, column: 0 },
            end_point: Point { row: 0, column: 0 },
        }];
        let hunks2 = vec![Range {
            start_byte: 30,
            end_byte: 40,
            start_point: Point { row: 0, column: 0 },
            end_point: Point { row: 0, column: 0 },
        }];
        let result1 = MatchResult::Hunks(hunks1);
        let result2 = MatchResult::Hunks(hunks2);

        let combined = result1.combine_with(result2, &LogicalOperator::And);

        if let MatchResult::Hunks(h) = combined {
            assert_eq!(h.len(), 2);
            let starts: Vec<usize> = h.iter().map(|range| range.start_byte).collect();
            assert_eq!(starts, vec![10, 30], "hunks must be sorted by start byte");
        } else {
            panic!("Expected Hunks result");
        }
    }

    #[test]
    fn test_combine_with_hunks_or() {
        let hunks1 = vec![Range {
            start_byte: 10,
            end_byte: 20,
            start_point: Point { row: 0, column: 0 },
            end_point: Point { row: 0, column: 0 },
        }];
        let hunks2 = vec![Range {
            start_byte: 30,
            end_byte: 40,
            start_point: Point { row: 0, column: 0 },
            end_point: Point { row: 0, column: 0 },
        }];
        let result1 = MatchResult::Hunks(hunks1);
        let result2 = MatchResult::Hunks(hunks2);

        let combined = result1.combine_with(result2, &LogicalOperator::Or);

        if let MatchResult::Hunks(h) = combined {
            assert_eq!(h.len(), 2);
        } else {
            panic!("Expected Hunks result");
        }
    }

    #[test]
    fn test_file_context_content_caching() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.txt");
        fs::write(&file_path, "hello").unwrap();

        let mut context = FileContext::new(file_path.clone(), dir.path().to_path_buf());

        // First access should read from file
        assert_eq!(context.get_content().unwrap(), "hello");
        assert!(context.content.is_some());

        // Modify the file content
        fs::write(&file_path, "world").unwrap();

        // Second access should return cached content
        assert_eq!(context.get_content().unwrap(), "hello");
    }

    #[test]
    fn test_file_context_tree_caching() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.rs");
        fs::write(&file_path, "fn main() {}").unwrap();

        let mut context = FileContext::new(file_path, dir.path().to_path_buf());
        let language: tree_sitter::Language = LANGUAGE.into();

        // First access should parse and cache the tree
        let tree1_sexp = context
            .get_tree("rust", language.clone())
            .unwrap()
            .root_node()
            .to_sexp();
        assert!(context.tree.is_some());

        // Second access should return the cached tree
        let tree2_sexp = context
            .get_tree("rust", language)
            .unwrap()
            .root_node()
            .to_sexp();

        assert_eq!(tree1_sexp, tree2_sexp);
    }

    #[test]
    fn test_file_context_binary_file() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("binary.bin");
        // Write binary content with null bytes
        fs::write(&file_path, b"hello\x00world").unwrap();

        let mut context = FileContext::new(file_path, dir.path().to_path_buf());
        let content = context.get_content().unwrap();
        // Binary files return empty content
        assert_eq!(content, "");
        assert!(!context.content_state().unwrap().is_loaded());
    }

    #[test]
    fn test_file_context_secret_file() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("secrets.txt");
        fs::write(&file_path, "aws_secret_access_key=AKIAIOSFODNN7EXAMPLE").unwrap();

        let mut context = FileContext::new(file_path, dir.path().to_path_buf());
        let content = context.get_content().unwrap();
        // Secret files return empty content
        assert_eq!(content, "");
        assert!(!context.content_state().unwrap().is_loaded());
    }

    #[test]
    fn test_file_context_tree_different_language() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.rs");
        fs::write(&file_path, "fn main() {}").unwrap();

        let mut context = FileContext::new(file_path, dir.path().to_path_buf());
        let language: tree_sitter::Language = LANGUAGE.into();

        // First parse with rust
        let _ = context.get_tree("rust", language.clone()).unwrap();
        assert_eq!(context.tree_language_key, Some("rust".to_string()));

        // Parse again with different key - should reparse
        let _ = context.get_tree("other", language).unwrap();
        assert_eq!(context.tree_language_key, Some("other".to_string()));
    }

    /// Eighth-pass audit: a parse watched only its deadline, so a cancelled MCP search kept
    /// parsing a large file (one 10 MiB file: about 16 s of CPU and 1.5 GB) after the client
    /// cancelled it. A cancelled search's parse now stops and caches nothing.
    #[test]
    fn a_parse_stops_once_its_search_is_cancelled() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("large.rs");
        fs::write(&file_path, "fn f() { let x = [1, 2, 3]; }\n".repeat(40_000)).unwrap();
        let mut context = FileContext::new(file_path, dir.path().to_path_buf());
        let token = crate::SearchCancellationToken::new();
        token.cancel();

        let parsed = context.get_tree_unless_cancelled("rust", LANGUAGE.into(), None, Some(&token));
        let err = parsed.expect_err("a cancelled search's parse stops");
        assert!(
            err.downcast_ref::<ParseDeadlineExceeded>().is_some(),
            "{err:#}"
        );
        assert!(context.tree.is_none(), "nothing is cached");
        assert!(context.parse_permit.is_none(), "the gate share is released");

        let reparsed = context.get_tree_unless_cancelled("rust", LANGUAGE.into(), None, None);
        assert!(
            reparsed.is_ok(),
            "an uncancelled parse of the same file completes"
        );
    }

    /// `has_tree_for` is true only for the language key the cached tree was built for.
    #[test]
    fn has_tree_for_names_only_the_cached_language() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("test.rs");
        fs::write(&file_path, "fn main() {}").unwrap();
        let mut context = FileContext::new(file_path, dir.path().to_path_buf());
        assert!(!context.has_tree_for("rust"), "nothing parsed yet");
        let _ = context.get_tree("rust", LANGUAGE.into()).unwrap();
        assert!(context.has_tree_for("rust"));
        assert!(
            !context.has_tree_for("other"),
            "the tree was built for rust"
        );
    }

    /// A deadline that has not passed lets the parse finish; one that has passed stops it
    /// with [`ParseDeadlineExceeded`], naming the file, and caches nothing.
    #[test]
    fn a_parse_deadline_stops_only_parses_that_run_past_it() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("big.rs");
        fs::write(&file_path, "fn f() { let a = [1, 2, 3]; }\n".repeat(20_000)).unwrap();
        let language: tree_sitter::Language = LANGUAGE.into();

        let mut context = FileContext::new(file_path.clone(), dir.path().to_path_buf());
        let later = std::time::Instant::now() + std::time::Duration::from_secs(600);
        assert!(
            context
                .get_tree_before("rust", language.clone(), Some(later))
                .is_ok(),
            "a future deadline does not stop the parse"
        );

        let mut stopped = FileContext::new(file_path, dir.path().to_path_buf());
        let passed = std::time::Instant::now();
        let err = stopped
            .get_tree_before("rust", language, Some(passed))
            .expect_err("a passed deadline stops the parse");
        let exceeded = err
            .downcast_ref::<ParseDeadlineExceeded>()
            .expect("reported as a deadline");
        assert!(
            exceeded.to_string().contains("big.rs") && exceeded.to_string().contains("budget"),
            "{exceeded}"
        );
        assert!(!stopped.has_tree_for("rust"), "nothing is cached");
    }

    /// Diagnostics produced while loading content (here, lossy UTF-8 decoding) are returned.
    #[test]
    fn content_diagnostics_reports_lossy_decoding() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("latin1.txt");
        fs::write(&file_path, b"caf\xe9 au lait").unwrap();
        let mut context = FileContext::new(file_path, dir.path().to_path_buf());
        let diagnostics = context.content_diagnostics().unwrap();
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        let clean = dir.path().join("clean.txt");
        fs::write(&clean, "plain").unwrap();
        let mut clean_context = FileContext::new(clean, dir.path().to_path_buf());
        assert!(clean_context.content_diagnostics().unwrap().is_empty());
    }
}
