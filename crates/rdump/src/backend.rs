//! Search storage abstraction, the host-filesystem backend, and runtime entry points.
//!
//! [`SearchBackend`] owns discovery, path normalization, metadata, and byte reads, so
//! the engine can search real filesystems and virtual workspaces alike.

use anyhow::{Context, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};
use ignore::WalkBuilder;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::LazyLock;
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::engine;
use crate::limits::{DEFAULT_MAX_DEPTH, canonicalize_under, safe_canonicalize};
use crate::{
    FileIdentity, PathResolution, SearchCancellationToken, SearchDiagnostic, SearchOptions,
    SearchPathIterator, SearchReport, SearchResult, SearchResultIterator,
};

#[expect(
    clippy::expect_used,
    reason = "fixed literal globs; compilation is exercised by the default_ignore_set_compiles test"
)]
static DEFAULT_IGNORE_SET: LazyLock<GlobSet> = LazyLock::new(|| {
    let mut builder = GlobSetBuilder::new();
    for pattern in [
        "node_modules/**",
        "target/**",
        "dist/**",
        "build/**",
        ".git/**",
        ".svn/**",
        ".hg/**",
        "**/*.pyc",
        "**/__pycache__/**",
    ] {
        let _builder = builder.add(Glob::new(pattern).expect("default ignore glob should compile"));
    }
    builder.build().expect("default ignore set should compile")
});

const MAX_EXCLUSION_DIAGNOSTICS: usize = 25;

mod safe_files;
pub use safe_files::{MAX_IGNORE_FILE_BYTES, MAX_TOTAL_IGNORE_BYTES, MAX_TOTAL_IGNORE_RULES};
pub(crate) use safe_files::{RegularRead, open_regular_file, read_regular_bounded};

/// Walk-time filter for the host backend: depth limit, ignore rules, and hidden entries.
struct EntryFilter {
    rules: Option<Arc<safe_files::IgnoreTree>>,
    root: PathBuf,
    absolute_root: PathBuf,
    include_hidden: bool,
    max_depth: usize,
    /// Entries directly beyond the depth limit (not descended into, so not a file count).
    depth_skipped: Arc<std::sync::atomic::AtomicUsize>,
}

impl EntryFilter {
    fn keep(&self, entry: &ignore::DirEntry) -> bool {
        if entry.depth() == 0 {
            return true;
        }
        if entry.depth() > self.max_depth {
            let _previous = self
                .depth_skipped
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return false;
        }
        let is_dir = entry.file_type().is_some_and(|kind| kind.is_dir());
        let mut whitelisted = false;
        if let Some(rules) = &self.rules {
            let path = entry.path();
            let absolute = path.strip_prefix(&self.root).map_or_else(
                |_| path.to_path_buf(),
                |relative| self.absolute_root.join(relative),
            );
            match rules.matched(&absolute, is_dir) {
                ignore::Match::Ignore(()) => return false,
                ignore::Match::Whitelist(()) => whitelisted = true,
                ignore::Match::None => {},
            }
        }
        // As in the `ignore` crate: a dot-name is hidden unless an ignore rule re-included it.
        let hidden = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with('.'));
        self.include_hidden || whitelisted || !hidden
    }
}

/// Backend-neutral file kind used in search metadata and snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendFileType {
    /// Regular file.
    File,
    /// Directory.
    Directory,
    /// Symbolic link (reported only when the backend does not follow it).
    Symlink,
    /// Any other kind (device, socket, FIFO, or backend-specific).
    Other,
}

/// Backend-supplied metadata used by predicates, formatters, and drift checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendMetadata {
    /// File size in bytes.
    pub size_bytes: u64,
    /// Last-modified timestamp when the backend can provide one.
    pub modified_unix_millis: Option<i64>,
    /// Whether the file is read-only for the current user.
    pub readonly: bool,
    /// Human-readable permissions summary from the active backend.
    pub permissions_display: String,
    /// Kind of filesystem entry.
    pub file_type: BackendFileType,
    /// Optional stronger identity token for fingerprints and drift detection.
    pub stable_token: Option<String>,
    /// Device identifier (Unix `st_dev`), when available.
    pub device_id: Option<u64>,
    /// Inode number (Unix `st_ino`), when available.
    pub inode: Option<u64>,
}

impl BackendMetadata {
    /// Projects this metadata onto the contract-level [`rdump_contracts::PathMetadata`].
    #[must_use]
    pub fn to_path_metadata(&self) -> rdump_contracts::PathMetadata {
        rdump_contracts::PathMetadata {
            size_bytes: self.size_bytes,
            modified_unix_millis: self.modified_unix_millis,
            readonly: self.readonly,
            permissions_display: self.permissions_display.clone(),
        }
    }
}

/// Writes a display path with `/` separators on Windows, so text, JSON and MCP output name a
/// file the same way on every platform (and the same way as the git diff headers next to it).
/// Windows file APIs accept `/`. Verbatim `\\?\` paths keep their `\`, because that prefix
/// turns off separator parsing. On Unix `\` is an ordinary file-name byte and is left alone.
pub(crate) fn portable_display_path(path: PathBuf) -> PathBuf {
    if !cfg!(windows) {
        return path;
    }
    match path.to_str() {
        Some(text) if text.contains('\\') && !text.starts_with(r"\\?\") => {
            PathBuf::from(text.replace('\\', "/"))
        },
        _ => path,
    }
}

/// Stable path identity returned by a search backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendPathIdentity {
    /// Caller-facing path projection.
    pub display_path: PathBuf,
    /// Backend-stable identity path.
    ///
    /// For the real filesystem this is usually canonical, but virtual backends
    /// may return a stable non-host path here.
    pub resolved_path: PathBuf,
    /// Path relative to the backend root when available.
    pub root_relative_path: Option<PathBuf>,
    /// Whether `resolved_path` is canonical or a fallback.
    pub resolution: PathResolution,
}

impl BackendPathIdentity {
    /// Converts this identity into the result-level [`FileIdentity`].
    #[must_use]
    pub fn to_file_identity(&self) -> FileIdentity {
        FileIdentity {
            display_path: self.display_path.clone(),
            resolved_path: self.resolved_path.clone(),
            root_relative_path: self.root_relative_path.clone(),
            resolution: self.resolution,
        }
    }
}

/// Search-oriented discovery input passed to [`SearchBackend::discover`].
#[derive(Debug, Clone)]
pub struct DiscoveryRequest {
    /// Normalized root (from [`SearchBackend::normalize_root`]) to walk.
    pub root: PathBuf,
    /// Root as the caller supplied it; used to build display paths.
    pub display_root: PathBuf,
    /// Disable `.gitignore`, `.rdumpignore`, global, and default ignore rules.
    pub no_ignore: bool,
    /// Include hidden files and directories.
    pub hidden: bool,
    /// Maximum walk depth; `None` uses the default limit.
    pub max_depth: Option<usize>,
    /// Emit (bounded) diagnostics explaining ignore-based exclusions.
    pub ignore_debug: bool,
}

/// Deadline and cancellation that bound one discovery walk.
///
/// Passed to [`SearchBackend::discover_with_interrupt`]; backends that walk large trees
/// should call [`check`](Self::check) per visited entry so a search's execution budget
/// and cancellation also cover discovery.
#[derive(Debug, Clone, Default)]
pub struct DiscoveryInterrupt {
    deadline: Option<Instant>,
    budget: Option<Duration>,
    cancellation: Option<SearchCancellationToken>,
}

impl DiscoveryInterrupt {
    /// An interrupt that fires at `deadline` (reporting `budget` in its message) or when
    /// `cancellation` is cancelled.
    #[must_use]
    pub const fn new(
        deadline: Option<Instant>,
        budget: Option<Duration>,
        cancellation: Option<SearchCancellationToken>,
    ) -> Self {
        Self {
            deadline,
            budget,
            cancellation,
        }
    }

    /// Returns an error once the deadline has passed or the search was cancelled.
    ///
    /// # Errors
    ///
    /// A `SearchCancelled` or `SearchBudgetExceeded` [`ClassifiedError`](crate::request::ClassifiedError).
    pub fn check(&self) -> Result<()> {
        if self
            .cancellation
            .as_ref()
            .is_some_and(SearchCancellationToken::is_cancelled)
        {
            return Err(anyhow::Error::new(crate::request::ClassifiedError::new(
                rdump_contracts::ErrorCode::SearchCancelled,
                "search was cancelled during file discovery",
            )));
        }
        if self
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            let budget = self.budget.map_or(0, |budget| budget.as_millis());
            return Err(anyhow::Error::new(crate::request::ClassifiedError::new(
                rdump_contracts::ErrorCode::SearchBudgetExceeded,
                format!(
                    "search exceeded configured time budget of {budget}ms during file discovery"
                ),
            )));
        }
        Ok(())
    }
}

/// Candidate file identities and skip counters returned by backend discovery.
#[derive(Debug, Clone, Default)]
pub struct DiscoveryReport {
    /// Candidate files, sorted by display path then resolved path.
    pub candidates: Vec<BackendPathIdentity>,
    /// Walk warnings and optional ignore/root-boundary diagnostics.
    pub diagnostics: Vec<SearchDiagnostic>,
    /// Entries skipped because they are hidden.
    pub hidden_skipped: usize,
    /// Entries skipped by ignore rules.
    pub ignore_skipped: usize,
    /// Entries skipped for exceeding the maximum depth.
    pub max_depth_skipped: usize,
    /// Entries that could not be read.
    pub unreadable_entries: usize,
    /// Entries that resolve outside the root (e.g. via symlinks) and were excluded.
    pub root_boundary_excluded: usize,
}

/// Search storage abstraction for real filesystems and virtual workspaces.
///
/// Implementors own discovery, path normalization, metadata reads, and byte
/// reads. The rest of the search engine stays in `rdump`.
///
/// Configuration is not routed through the backend: presets are always read from the host
/// filesystem (`.rdump.toml` at the root path, if it exists there, and the per-user global
/// config), whatever the backend.
pub trait SearchBackend: Send + Sync + fmt::Debug {
    /// Normalizes the caller-supplied root into a backend-stable root path.
    ///
    /// # Errors
    ///
    /// The root does not exist or is not a directory; the search then fails as an invalid
    /// request.
    fn normalize_root(&self, root: &Path) -> Result<PathBuf>;
    /// Discovers candidate files plus skip diagnostics for one search session.
    ///
    /// # Errors
    ///
    /// A failure that prevents discovery as a whole; entries that cannot be read should be
    /// reported in the [`DiscoveryReport`] instead.
    fn discover(&self, request: &DiscoveryRequest) -> Result<DiscoveryReport>;
    /// [`discover`](Self::discover), stopping early when `interrupt` fires.
    ///
    /// The search engine calls this. The default implementation checks `interrupt`
    /// once before delegating to `discover`; backends that walk large trees should
    /// override it and check per entry.
    ///
    /// # Errors
    ///
    /// Discovery errors, or the interrupt's cancellation or budget error.
    fn discover_with_interrupt(
        &self,
        request: &DiscoveryRequest,
        interrupt: &DiscoveryInterrupt,
    ) -> Result<DiscoveryReport> {
        interrupt.check()?;
        self.discover(request)
    }
    /// Normalizes one path into backend identity projections.
    ///
    /// # Errors
    ///
    /// The path cannot be resolved; the engine skips that candidate.
    fn normalize_path(
        &self,
        root: &Path,
        display_root: &Path,
        path: &Path,
    ) -> Result<BackendPathIdentity>;
    /// Returns backend metadata for predicates, snapshots, and formatting.
    ///
    /// # Errors
    ///
    /// The metadata cannot be read; a per-file error for that file.
    fn stat(&self, path: &Path) -> Result<BackendMetadata>;
    /// Returns raw file bytes for content loading and semantic evaluation.
    ///
    /// # Errors
    ///
    /// The bytes cannot be read; a per-file error for that file.
    fn read_bytes(&self, path: &Path) -> Result<Vec<u8>>;
}

/// Built-in backend that searches the host filesystem.
#[derive(Debug, Default, Clone, Copy)]
pub struct RealFsSearchBackend;

/// Search session wrapper bound to one [`SearchBackend`] implementation.
#[derive(Debug, Clone)]
pub struct SearchRuntime {
    backend: Arc<dyn SearchBackend>,
}

impl SearchRuntime {
    /// Constructs a runtime backed by the default host filesystem behavior.
    pub fn real_fs() -> Self {
        Self::with_backend(Arc::new(RealFsSearchBackend))
    }

    /// Constructs a runtime from a caller-supplied backend implementation.
    pub fn with_backend(backend: Arc<dyn SearchBackend>) -> Self {
        Self { backend }
    }

    /// Returns the backend bound to this runtime.
    pub fn backend(&self) -> &Arc<dyn SearchBackend> {
        &self.backend
    }

    /// Runs a streaming search that materializes full [`SearchResult`] values.
    ///
    /// # Errors
    /// - Invalid query syntax or validation failure, or an unknown preset name
    /// - Root directory missing, inaccessible, or not a directory
    /// - An invalid `RDUMP_MAX_SEARCH_MILLIS`
    ///
    /// Per-file errors and an exhausted execution budget are `Err` items of the iterator,
    /// whatever [`SearchOptions::error_mode`] says: skipping is left to the caller.
    pub fn search_iter(
        &self,
        query: &str,
        options: &SearchOptions,
    ) -> Result<SearchResultIterator> {
        Ok(SearchResultIterator::from_raw_iter(
            self.search_raw_iter(query, options, None)?,
        ))
    }

    /// Runs a streaming search that emits only matching paths.
    ///
    /// # Errors
    /// - Invalid query syntax or validation failure, or an unknown preset name
    /// - Root directory missing, inaccessible, or not a directory
    /// - An invalid `RDUMP_MAX_SEARCH_MILLIS`
    ///
    /// Per-file errors and an exhausted execution budget are `Err` items of the iterator,
    /// whatever [`SearchOptions::error_mode`] says: skipping is left to the caller.
    pub fn search_path_iter(
        &self,
        query: &str,
        options: &SearchOptions,
    ) -> Result<SearchPathIterator> {
        Ok(SearchPathIterator::from_raw_iter(
            self.search_raw_iter(query, options, None)?,
        ))
    }

    pub(crate) fn search_raw_iter(
        &self,
        query: &str,
        options: &SearchOptions,
        cancellation: Option<SearchCancellationToken>,
    ) -> Result<engine::SearchRawIterator> {
        engine::SearchRawIterator::new(Arc::clone(&self.backend), query, options, cancellation)
    }

    /// Collects results plus engine statistics and diagnostics.
    ///
    /// # Errors
    /// - Invalid query syntax or validation failure, or an unknown preset name
    /// - Root directory missing, inaccessible, or not a directory
    /// - An invalid `RDUMP_MAX_SEARCH_MILLIS`
    /// - An exhausted execution budget, or cancellation
    /// - The first per-file error under `ErrorMode::FailFast` (or with `sql_strict` /
    ///   `semantic_strict`); under `ErrorMode::SkipErrors` the file is skipped and reported in
    ///   the diagnostics
    pub fn search_with_stats(&self, query: &str, options: &SearchOptions) -> Result<SearchReport> {
        collect_search_report(self, query, options, options.error_mode, None)
    }

    /// Collects all results into memory.
    ///
    /// Discards the statistics and diagnostics, including diagnostics for files
    /// skipped after a per-file error under [`ErrorMode::SkipErrors`](rdump_contracts::ErrorMode::SkipErrors),
    /// so an empty result can also mean every candidate failed. Use
    /// [`search_with_stats`](Self::search_with_stats) to see them.
    ///
    /// # Errors
    ///
    /// Invalid queries or presets, an inaccessible root, an exhausted execution budget,
    /// cancellation during discovery, and per-file errors under fail-fast. (Cancellation
    /// after discovery ends the search early with the results found so far.)
    pub fn search(&self, query: &str, options: &SearchOptions) -> Result<Vec<SearchResult>> {
        Ok(self.search_with_stats(query, options)?.results)
    }

    pub(crate) fn collect_raw_search(
        &self,
        query: &str,
        options: &SearchOptions,
        cancellation: Option<SearchCancellationToken>,
    ) -> Result<engine::RawSearchReport> {
        let mut iter = self.search_raw_iter(query, options, cancellation)?;
        let mut results = Vec::new();
        for item in iter.by_ref() {
            results.push(item?);
        }

        Ok(engine::RawSearchReport {
            results,
            stats: iter.stats().clone(),
            diagnostics: iter.diagnostics().to_vec(),
        })
    }
}

impl SearchBackend for RealFsSearchBackend {
    /// # Errors
    /// The root does not exist, is not accessible, or is not a directory.
    fn normalize_root(&self, root: &Path) -> Result<PathBuf> {
        let canonical = dunce::canonicalize(root).with_context(|| {
            format!(
                "root path '{}' does not exist or is not accessible",
                root.display()
            )
        })?;
        if !canonical.is_dir() {
            anyhow::bail!("root path '{}' is not a directory.", root.display());
        }
        Ok(canonical)
    }

    fn discover(&self, request: &DiscoveryRequest) -> Result<DiscoveryReport> {
        self.discover_with_interrupt(request, &DiscoveryInterrupt::default())
    }

    fn discover_with_interrupt(
        &self,
        request: &DiscoveryRequest,
        interrupt: &DiscoveryInterrupt,
    ) -> Result<DiscoveryReport> {
        let mut files = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut diagnostics = Vec::new();
        let mut unreadable_entries = 0usize;
        let root_unignores = if request.no_ignore {
            None
        } else {
            load_root_unignore_set(&request.root)
        };

        // The `ignore` crate's own ignore-file reading opens files that the searched tree
        // controls (a FIFO blocks the open; a huge file is read whole), so it is disabled and
        // the same rules are rebuilt from files read through `safe_files` (Rust-OE INPUT-1).
        let ignore_rules = (!request.no_ignore).then(|| {
            // Next to the global config file, so the debug-build test override that
            // relocates the config relocates this file too.
            let global_ignore = crate::config::global_config_path()
                .and_then(|config| config.parent().map(|dir| dir.join("ignore")));
            Arc::new(safe_files::IgnoreTree::new(global_ignore.as_deref()))
        });
        let depth_skipped = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let effective_max_depth = request.max_depth.unwrap_or(DEFAULT_MAX_DEPTH);
        let mut walker_builder = WalkBuilder::new(&request.root);
        let _walker = walker_builder
            .standard_filters(false)
            .parents(false)
            .hidden(false)
            .ignore(false)
            .git_ignore(false)
            .git_global(false)
            .git_exclude(false)
            .require_git(false)
            .max_depth(None)
            .follow_links(false);
        let filter = EntryFilter {
            rules: ignore_rules.clone(),
            absolute_root: std::path::absolute(&request.root)
                .unwrap_or_else(|_| request.root.clone()),
            root: request.root.clone(),
            include_hidden: request.hidden,
            max_depth: effective_max_depth,
            depth_skipped: Arc::clone(&depth_skipped),
        };
        let _walker_filter = walker_builder.filter_entry(move |entry| filter.keep(entry));

        // Canonicalized once per walk; if that fails, each file reports the failure as before.
        // The boundary re-check compares against the same canonical root, so a root that is
        // not already canonical (a symlinked directory, macOS `/var` → `/private/var`) still
        // bounds files by their real paths.
        let canonical_root = dunce::canonicalize(&request.root).ok();
        let boundary_root = canonical_root
            .clone()
            .unwrap_or_else(|| request.root.clone());

        for result in walker_builder.build() {
            interrupt.check()?;
            let entry = match result {
                Ok(entry) => entry,
                Err(err) => {
                    unreadable_entries += 1;
                    diagnostics.push(SearchDiagnostic::walk_warning(
                        walk_error_path(&err),
                        format!("Could not access entry: {err}"),
                    ));
                    continue;
                },
            };
            if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                continue;
            }
            let original_path = entry.into_path();
            if !request.no_ignore
                && is_default_ignored(&original_path, &request.root, root_unignores.as_ref())
            {
                continue;
            }
            let canonical_path = match canonical_root.as_deref().map_or_else(
                || safe_canonicalize(&original_path, &request.root),
                |canonical_root| canonicalize_under(&original_path, canonical_root),
            ) {
                Ok(canonical_path) => canonical_path,
                Err(err) => {
                    diagnostics.push(SearchDiagnostic::root_boundary(
                        original_path,
                        format!("Skipping path outside root ({err})"),
                    ));
                    continue;
                },
            };
            if !seen.insert(canonical_path.clone()) {
                continue;
            }
            let identity =
                self.normalize_path(&request.root, &request.display_root, &canonical_path)?;
            // `normalize_path` resolves the path again: a file swapped for a symlink since the
            // boundary check above resolves outside the root (Rust-OE INPUT-5), so its identity
            // is checked too.
            if !identity.resolved_path.starts_with(&boundary_root) {
                diagnostics.push(SearchDiagnostic::root_boundary(
                    original_path,
                    format!(
                        "Skipping path outside root (it resolved to {} after the root check)",
                        identity.resolved_path.display()
                    ),
                ));
                continue;
            }
            files.push(identity);
        }

        let mut report = analyze_discovery_impl(request, interrupt)?;
        // Counted by the search walk itself, which prunes ignored and hidden directories, so
        // an unreadable directory inside an ignored tree is not reported as a gap.
        report.unreadable_entries = unreadable_entries;
        report.max_depth_skipped = depth_skipped.load(std::sync::atomic::Ordering::Relaxed);
        if let Some(rules) = &ignore_rules {
            report.diagnostics.extend(rules.take_diagnostics());
        }
        report.diagnostics.extend(diagnostics);
        report.candidates = files;
        report.candidates.sort_by(|left, right| {
            left.display_path
                .cmp(&right.display_path)
                .then(left.resolved_path.cmp(&right.resolved_path))
        });
        Ok(report)
    }

    fn normalize_path(
        &self,
        root: &Path,
        display_root: &Path,
        path: &Path,
    ) -> Result<BackendPathIdentity> {
        let resolved_path = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if let Ok(relative) = resolved_path.strip_prefix(root) {
            let relative = relative.to_path_buf();
            Ok(BackendPathIdentity {
                display_path: portable_display_path(display_root.join(&relative)),
                resolved_path,
                root_relative_path: Some(relative),
                resolution: PathResolution::Canonical,
            })
        } else {
            Ok(BackendPathIdentity {
                display_path: portable_display_path(resolved_path.clone()),
                resolved_path,
                root_relative_path: None,
                resolution: PathResolution::Fallback,
            })
        }
    }

    fn stat(&self, path: &Path) -> Result<BackendMetadata> {
        let metadata = std::fs::metadata(path)
            .with_context(|| format!("failed to read metadata for {}", path.display()))?;
        Ok(backend_metadata_from_std(&metadata))
    }

    /// Reads at most [`MAX_FILE_SIZE`](crate::limits::MAX_FILE_SIZE) + 1 bytes, so a file
    /// that grew after its metadata check is never materialized in full (Rust-OE INPUT-1);
    /// the content loader treats an over-limit result as too large.
    /// Callers add the file-path context, so it is not repeated here.
    ///
    /// A path whose last component is a symlink is not read (Rust-OE INPUT-5): the walk never
    /// yields symlinks and searches read canonical paths, so a symlink here means the tree
    /// changed after discovery, for example a file swapped for a link to a file outside the
    /// root. On Unix the open is re-checked by identity, so a swap between the check and the
    /// open is rejected too; on Windows only a symlink already in place is (no stable file
    /// identity in `std`). Symlinked directories above the file are not covered (no
    /// descriptor-based confinement; see `docs/threat-model.md`).
    fn read_bytes(&self, path: &Path) -> Result<Vec<u8>> {
        Ok(read_bounded(path, crate::limits::MAX_FILE_SIZE)?)
    }
}

/// Returns `true` when `path` matches the built-in default ignore set (e.g. `target/**`,
/// `node_modules/**`) and is not re-included by a root `.rdumpignore` `!pattern`.
fn is_default_ignored(path: &Path, root: &Path, root_unignores: Option<&GlobSet>) -> bool {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let explicitly_unignored = root_unignores.is_some_and(|set| set.is_match(relative));
    DEFAULT_IGNORE_SET.is_match(relative) && !explicitly_unignored
}

/// Converts `std::fs::Metadata` into backend-neutral [`BackendMetadata`].
///
/// Modification times before the Unix epoch, or beyond `i64::MAX` milliseconds, are
/// reported as `None`.
#[must_use]
pub fn backend_metadata_from_std(metadata: &std::fs::Metadata) -> BackendMetadata {
    let readonly = metadata.permissions().readonly();
    #[cfg(unix)]
    let permissions_display = crate::formatter::format_mode(metadata.permissions().mode());
    #[cfg(not(unix))]
    let permissions_display = if readonly {
        "readonly".to_string()
    } else {
        "readwrite".to_string()
    };

    BackendMetadata {
        size_bytes: metadata.len(),
        modified_unix_millis: metadata
            .modified()
            .ok()
            .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
            .and_then(|duration| i64::try_from(duration.as_millis()).ok()),
        readonly,
        permissions_display,
        file_type: if metadata.is_file() {
            BackendFileType::File
        } else if metadata.is_dir() {
            BackendFileType::Directory
        } else if metadata.file_type().is_symlink() {
            BackendFileType::Symlink
        } else {
            BackendFileType::Other
        },
        stable_token: None,
        #[cfg(unix)]
        device_id: Some(metadata.dev()),
        #[cfg(not(unix))]
        device_id: None,
        #[cfg(unix)]
        inode: Some(metadata.ino()),
        #[cfg(not(unix))]
        inode: None,
    }
}

pub(crate) fn build_directory_hotspots(
    candidates: &[BackendPathIdentity],
) -> Vec<rdump_contracts::DirectoryHotspot> {
    let mut counts = BTreeMap::<String, usize>::new();
    for candidate in candidates {
        let bucket = candidate
            .root_relative_path
            .as_ref()
            .and_then(|path| path.components().next())
            .map(|component| component.as_os_str().to_string_lossy().to_string())
            .unwrap_or_else(|| ".".to_string());
        *counts.entry(bucket).or_default() += 1;
    }

    let mut hotspots: Vec<_> = counts
        .into_iter()
        .map(
            |(path, candidate_files)| rdump_contracts::DirectoryHotspot {
                path,
                candidate_files,
            },
        )
        .collect();
    hotspots.sort_by(|left, right| {
        right
            .candidate_files
            .cmp(&left.candidate_files)
            .then(left.path.cmp(&right.path))
    });
    hotspots.truncate(10);
    hotspots
}

pub(crate) fn collect_search_report(
    runtime: &SearchRuntime,
    query: &str,
    options: &SearchOptions,
    error_mode: rdump_contracts::ErrorMode,
    cancellation: Option<SearchCancellationToken>,
) -> Result<SearchReport> {
    let force_fail_fast = options.sql_strict || options.semantic_strict;
    let mut iter = runtime.search_raw_iter(query, options, cancellation)?;
    let mut result_diagnostics = Vec::new();
    let mut results = Vec::with_capacity(iter.remaining_hint());
    let materialize_started = Instant::now();

    for item in iter.by_ref() {
        match crate::materialize_raw_search_item(item) {
            Ok(result) => {
                result_diagnostics.extend(result.diagnostics.iter().cloned());
                results.push(result);
            },
            // An exhausted budget or a cancellation ends the whole search; reporting it as
            // a skipped file would present a partial result set as complete.
            Err(err) if is_search_wide_error(&err) => {
                return Err(err);
            },
            Err(err) => match error_mode {
                rdump_contracts::ErrorMode::SkipErrors => {
                    if force_fail_fast {
                        return Err(err);
                    }
                    let path = engine::failed_file_path(&err).or_else(|| {
                        err.downcast_ref::<crate::SearchMaterializationError>()
                            .map(|failure| failure.path.clone())
                    });
                    result_diagnostics.push(SearchDiagnostic::new(
                        crate::content::DiagnosticLevel::Error,
                        crate::content::DiagnosticKind::WalkWarning,
                        format!("Skipping result after per-file error: {err:#}"),
                        path,
                    ));
                },
                rdump_contracts::ErrorMode::FailFast => return Err(err),
            },
        }
    }

    let mut diagnostics = iter.diagnostics().to_vec();
    diagnostics.extend(result_diagnostics);
    let mut stats = iter.stats().clone();
    stats.whole_file_results = results
        .iter()
        .filter(|result| result.is_whole_file_match())
        .count();
    stats.ranged_results = results.len().saturating_sub(stats.whole_file_results);
    stats.suppressed_too_large = results
        .iter()
        .filter(|result| {
            matches!(
                result.content_state,
                crate::ContentState::Skipped {
                    reason: crate::ContentSkipReason::TooLarge
                }
            )
        })
        .count();
    stats.suppressed_binary = results
        .iter()
        .filter(|result| {
            matches!(
                result.content_state,
                crate::ContentState::Skipped {
                    reason: crate::ContentSkipReason::Binary
                }
            )
        })
        .count();
    stats.suppressed_secret_like = results
        .iter()
        .filter(|result| {
            matches!(
                result.content_state,
                crate::ContentState::Skipped {
                    reason: crate::ContentSkipReason::SecretLike
                }
            )
        })
        .count();
    stats.diagnostics = diagnostics.len();
    stats.materialize_millis = saturating_millis(materialize_started.elapsed());

    Ok(SearchReport {
        results,
        stats,
        diagnostics,
    })
}

/// Whether `err` ends a whole search (budget exhausted, cancelled) rather than one file.
pub(crate) fn is_search_wide_error(err: &anyhow::Error) -> bool {
    matches!(
        crate::request::explicit_error_code(err),
        Some(
            rdump_contracts::ErrorCode::SearchBudgetExceeded
                | rdump_contracts::ErrorCode::SearchCancelled
        )
    )
}

/// Elapsed milliseconds as `u64`, saturating at `u64::MAX` (about 584 million years).
pub(crate) fn saturating_millis(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

#[derive(Debug, Default)]
struct RootIgnorePatterns {
    source: &'static str,
    patterns: Vec<String>,
    globset: Option<GlobSet>,
    unignore_globset: Option<GlobSet>,
}

/// The path a directory-walk error concerns, when the walker recorded one.
fn walk_error_path(err: &ignore::Error) -> Option<PathBuf> {
    match err {
        ignore::Error::WithPath { path, .. } => Some(path.clone()),
        ignore::Error::WithDepth { err, .. } | ignore::Error::WithLineNumber { err, .. } => {
            walk_error_path(err)
        },
        ignore::Error::Loop { child, .. } => Some(child.clone()),
        ignore::Error::Partial(errors) => errors.iter().find_map(walk_error_path),
        ignore::Error::Io(_)
        | ignore::Error::Glob { .. }
        | ignore::Error::UnrecognizedFileType(_)
        | ignore::Error::InvalidDefinition => None,
    }
}

fn analyze_discovery_impl(
    request: &DiscoveryRequest,
    interrupt: &DiscoveryInterrupt,
) -> Result<DiscoveryReport> {
    let root = request.root.as_path();
    let no_ignore = request.no_ignore;
    let hidden = request.hidden;
    let max_depth = request.max_depth;
    let ignore_debug = request.ignore_debug;
    let mut report = DiscoveryReport::default();
    let effective_max_depth = max_depth.unwrap_or(DEFAULT_MAX_DEPTH);
    let root_unignores = if no_ignore {
        None
    } else {
        load_root_unignore_set(root)
    };
    let gitignore = if no_ignore {
        RootIgnorePatterns::default()
    } else {
        load_root_ignore_patterns(root, ".gitignore")
    };
    let rdumpignore = if no_ignore {
        RootIgnorePatterns::default()
    } else {
        load_root_ignore_patterns(root, ".rdumpignore")
    };

    let canonical_root = dunce::canonicalize(root).ok();
    let mut walker_builder = WalkBuilder::new(root);
    let _walker = walker_builder
        .hidden(false)
        .follow_links(false)
        .max_depth(None)
        .ignore(false)
        .git_ignore(false)
        .git_global(false)
        .git_exclude(false);

    for result in walker_builder.build() {
        interrupt.check()?;
        match result {
            Ok(entry) => {
                if !entry
                    .file_type()
                    .is_some_and(|file_type| file_type.is_file())
                {
                    continue;
                }
                let path = entry.into_path();
                let relative = path.strip_prefix(root).unwrap_or(path.as_path());

                if relative.components().count() > effective_max_depth {
                    report.max_depth_skipped += 1;
                    continue;
                }

                if !hidden && path_has_hidden_component(relative) {
                    report.hidden_skipped += 1;
                    maybe_record_ignore_debug(
                        &mut report,
                        ignore_debug,
                        &path,
                        "hidden",
                        "path contains hidden component",
                    );
                    continue;
                }

                if !no_ignore {
                    let explicitly_unignored = root_unignores
                        .as_ref()
                        .is_some_and(|set| set.is_match(relative));
                    if DEFAULT_IGNORE_SET.is_match(relative) && !explicitly_unignored {
                        report.ignore_skipped += 1;
                        maybe_record_ignore_debug(
                            &mut report,
                            ignore_debug,
                            &path,
                            "default_ignore",
                            relative.to_string_lossy().as_ref(),
                        );
                        continue;
                    }
                    if let Some(pattern) = gitignore.matching_pattern(relative) {
                        report.ignore_skipped += 1;
                        maybe_record_ignore_debug(
                            &mut report,
                            ignore_debug,
                            &path,
                            gitignore.source,
                            &pattern,
                        );
                        continue;
                    }
                    if let Some(pattern) = rdumpignore.matching_pattern(relative) {
                        report.ignore_skipped += 1;
                        maybe_record_ignore_debug(
                            &mut report,
                            ignore_debug,
                            &path,
                            rdumpignore.source,
                            &pattern,
                        );
                        continue;
                    }
                }

                if canonical_root
                    .as_deref()
                    .map_or_else(
                        || safe_canonicalize(&path.clone(), &root.to_path_buf()),
                        |canonical_root| canonicalize_under(&path, canonical_root),
                    )
                    .is_err()
                {
                    report.root_boundary_excluded += 1;
                }
            },
            // Unreadable entries are counted and reported by the search walk in `discover`,
            // which prunes ignored and hidden trees; reporting them here as well listed every
            // unreadable directory twice.
            Err(_) => {},
        }
    }

    Ok(report)
}

fn maybe_record_ignore_debug(
    report: &mut DiscoveryReport,
    ignore_debug: bool,
    path: &Path,
    source: &str,
    pattern: &str,
) {
    if !ignore_debug || report.diagnostics.len() >= MAX_EXCLUSION_DIAGNOSTICS {
        return;
    }
    report.diagnostics.push(SearchDiagnostic::ignore_excluded(
        path.to_path_buf(),
        source,
        pattern,
    ));
}

fn path_has_hidden_component(path: &Path) -> bool {
    path.components().any(|component| {
        component
            .as_os_str()
            .to_str()
            .is_some_and(|segment| segment.starts_with('.') && segment != "." && segment != "..")
    })
}

/// Reads up to `limit + 1` bytes of the regular file at `path` without blocking on a FIFO
/// or device and without following a symlink as the last component (see `safe_files`);
/// callers compare the length with `limit`.
fn read_bounded(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    match open_regular_file(path, false)? {
        RegularRead::Regular((file, _metadata)) => {
            let mut bytes = Vec::new();
            let _read = file.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
            Ok(bytes)
        },
        RegularRead::Missing => Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
        RegularRead::NotRegular | RegularRead::TooLarge => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a regular file",
        )),
    }
}

/// Reads a root ignore file as UTF-8 text, or `None` when it is missing, not a regular file
/// (a FIFO never blocks), unreadable, not UTF-8, or larger than [`MAX_IGNORE_FILE_BYTES`].
fn read_ignore_file(path: &Path) -> Option<String> {
    match read_regular_bounded(path, false, MAX_IGNORE_FILE_BYTES).ok()? {
        RegularRead::Regular(bytes) => String::from_utf8(bytes).ok(),
        RegularRead::Missing | RegularRead::NotRegular | RegularRead::TooLarge => None,
    }
}

fn load_root_unignore_set(root: &Path) -> Option<GlobSet> {
    let ignore_path = root.join(".rdumpignore");
    let contents = read_ignore_file(&ignore_path)?;

    let mut builder = GlobSetBuilder::new();
    let mut added_any = false;

    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if !line.starts_with('!') || line.len() <= 1 {
            continue;
        }

        let Some(pattern) = line.strip_prefix('!').map(str::trim) else {
            continue;
        };
        if pattern.is_empty() {
            continue;
        }

        let glob_pattern = if pattern.ends_with('/') {
            format!("{pattern}**")
        } else {
            pattern.to_string()
        };

        if let Ok(glob) = Glob::new(&glob_pattern) {
            let _builder = builder.add(glob);
            added_any = true;
        }
    }

    added_any.then(|| builder.build().ok()).flatten()
}

fn load_root_ignore_patterns(root: &Path, filename: &'static str) -> RootIgnorePatterns {
    let path = root.join(filename);
    let Some(contents) = read_ignore_file(&path) else {
        return RootIgnorePatterns {
            source: filename,
            ..RootIgnorePatterns::default()
        };
    };

    let mut include_builder = GlobSetBuilder::new();
    let mut unignore_builder = GlobSetBuilder::new();
    let mut patterns = Vec::new();
    let mut added_include = false;
    let mut added_unignore = false;

    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        let (target, builder, added_any) = if let Some(pattern) = line.strip_prefix('!') {
            (pattern.trim(), &mut unignore_builder, &mut added_unignore)
        } else {
            (line, &mut include_builder, &mut added_include)
        };

        if target.is_empty() {
            continue;
        }

        let glob_pattern = normalize_ignore_pattern(target);
        if let Ok(glob) = Glob::new(&glob_pattern) {
            let _builder = builder.add(glob);
            *added_any = true;
            if !line.starts_with('!') {
                patterns.push(glob_pattern);
            }
        }
    }

    RootIgnorePatterns {
        source: filename,
        patterns,
        globset: added_include
            .then(|| include_builder.build().ok())
            .flatten(),
        unignore_globset: added_unignore
            .then(|| unignore_builder.build().ok())
            .flatten(),
    }
}

fn normalize_ignore_pattern(pattern: &str) -> String {
    let trimmed = pattern.trim_start_matches("./");
    if trimmed.ends_with('/') {
        return format!("{trimmed}**");
    }
    if trimmed.contains('/') || trimmed.contains('*') || trimmed.starts_with('.') {
        return trimmed.to_string();
    }
    format!("**/{trimmed}")
}

impl RootIgnorePatterns {
    fn matching_pattern(&self, relative: &Path) -> Option<String> {
        if self
            .unignore_globset
            .as_ref()
            .is_some_and(|globset| globset.is_match(relative))
        {
            return None;
        }
        if !self
            .globset
            .as_ref()
            .is_some_and(|globset| globset.is_match(relative))
        {
            return None;
        }

        let relative = relative.to_string_lossy();
        self.patterns.iter().find_map(|pattern| {
            Glob::new(pattern).ok().and_then(|glob| {
                glob.compile_matcher()
                    .is_match(relative.as_ref())
                    .then(|| pattern.clone())
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn display_paths_use_forward_slashes_on_windows() {
        assert_eq!(
            portable_display_path(PathBuf::from(r".\src\main.rs")),
            PathBuf::from("./src/main.rs")
        );
        assert_eq!(
            portable_display_path(PathBuf::from(r"C:\work\a.rs")),
            PathBuf::from("C:/work/a.rs")
        );
        let verbatim = PathBuf::from(r"\\?\C:\work\a.rs");
        assert_eq!(portable_display_path(verbatim.clone()), verbatim);
    }

    #[cfg(not(windows))]
    #[test]
    fn a_backslash_in_a_unix_file_name_is_kept() {
        let path = PathBuf::from(r"./dir/a\b.rs");
        assert_eq!(portable_display_path(path.clone()), path);
    }

    #[test]
    fn ignore_files_over_the_limit_are_treated_as_absent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let limit = usize::try_from(MAX_IGNORE_FILE_BYTES).expect("limit fits usize");
        let path = dir.path().join(".rdumpignore");

        let mut at_limit = "x".repeat(limit - 1);
        at_limit.push('\n');
        std::fs::write(&path, &at_limit).expect("write ignore file");
        assert_eq!(
            read_ignore_file(&path).map(|text| text.len()),
            Some(limit),
            "an ignore file exactly at the limit is read"
        );

        at_limit.push('y');
        std::fs::write(&path, &at_limit).expect("write ignore file");
        assert_eq!(
            read_ignore_file(&path),
            None,
            "one byte over the limit is ignored"
        );
    }

    #[test]
    fn default_ignore_set_compiles() {
        assert!(
            DEFAULT_IGNORE_SET.is_match("node_modules/pkg/index.js"),
            "default ignore set should match node_modules"
        );
        assert!(
            !DEFAULT_IGNORE_SET.is_match("src/main.rs"),
            "default ignore set should not match ordinary sources"
        );
    }

    #[test]
    fn saturating_millis_converts_without_truncation() {
        assert_eq!(
            saturating_millis(Duration::from_millis(1500)),
            1500,
            "ordinary durations convert exactly"
        );
        assert_eq!(
            saturating_millis(Duration::MAX),
            u64::MAX,
            "durations beyond u64 milliseconds saturate"
        );
    }

    /// Sixth-pass audit: a file swapped for a symlink to a file outside the root after
    /// discovery was read through the link (17 of 150 racing CLI runs printed the outside
    /// file). The walk never yields symlinks, so the content read refuses them.
    #[cfg(unix)]
    #[test]
    fn content_reads_do_not_follow_a_swapped_in_symlink() {
        let dir = tempfile::tempdir().expect("tempdir");
        let outside = dir.path().join("outside.txt");
        std::fs::write(&outside, "outside the root\n").expect("write");
        let root = dir.path().join("root");
        std::fs::create_dir(&root).expect("mkdir");
        let candidate = root.join("a.txt");
        std::fs::write(&candidate, "inside\n").expect("write");
        assert_eq!(
            RealFsSearchBackend
                .read_bytes(&candidate)
                .expect("read the regular file"),
            b"inside\n"
        );

        std::fs::remove_file(&candidate).expect("remove");
        std::os::unix::fs::symlink(&outside, &candidate).expect("symlink");
        let swapped = RealFsSearchBackend.read_bytes(&candidate);
        assert!(
            swapped.is_err(),
            "read through the swapped-in symlink: {:?}",
            swapped.map(String::from_utf8)
        );
    }

    /// Seventh-pass audit: the sixth-pass re-check after `normalize_path` dropped every file
    /// when `DiscoveryRequest::root` was not already canonical (a symlinked directory, or a
    /// macOS temp dir under `/var` → `/private/var`), reporting files inside the root as
    /// "outside root". The boundary check before it canonicalizes the root, so the re-check
    /// must compare against the same canonical root.
    #[cfg(unix)]
    #[test]
    fn discovery_through_a_symlinked_root_keeps_files_inside_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real");
        std::fs::create_dir(&real).expect("mkdir");
        std::fs::write(real.join("a.txt"), "inside\n").expect("write");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        let report = RealFsSearchBackend
            .discover(&DiscoveryRequest {
                root: link.clone(),
                display_root: link,
                no_ignore: true,
                hidden: false,
                max_depth: None,
                ignore_debug: false,
            })
            .expect("discover");
        let names: Vec<_> = report
            .candidates
            .iter()
            .filter_map(|candidate| candidate.resolved_path.file_name())
            .collect();
        assert_eq!(names, ["a.txt"], "diagnostics: {:?}", report.diagnostics);
    }

    #[test]
    fn a_file_root_is_rejected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "x\n").expect("write");
        let err = RealFsSearchBackend
            .normalize_root(&file)
            .expect_err("a file is not a search root");
        assert!(format!("{err}").contains("is not a directory"), "{err}");
        assert!(RealFsSearchBackend.normalize_root(dir.path()).is_ok());
    }
}
