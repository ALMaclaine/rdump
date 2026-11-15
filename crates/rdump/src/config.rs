//! Preset configuration: discovery, bounded loading, layering, and preset resolution.
//!
//! Two layers are merged: a per-user "global" file (see [`global_config_path`]) and a
//! local `.rdump.toml` in the search root itself. Local presets override global presets of
//! the same name. Parent directories of the root are never searched, so a file planted
//! above a repository (for example in a shared `/tmp`) cannot redefine presets, and the
//! result does not depend on whether the root was spelled relatively or absolutely.
//!
//! Configuration files are external input (Rust-OE INPUT-1, INPUT-5). A candidate must be
//! a regular file (a local `.rdump.toml` must not itself be a symlink) and, on Unix, owned
//! by the current user; it is then read through a byte budget of [`MAX_CONFIG_FILE_BYTES`]
//! before TOML parsing. Candidates failing the file checks are ignored with a
//! [`ConfigDiagnostic`] instead of being opened, so a FIFO cannot block a search. Preset
//! resolution is bounded by [`MAX_PRESETS`], [`MAX_PRESET_INCLUDE_DEPTH`], the query
//! bounds, and [`MAX_RESOLVED_PRESET_BYTES`].

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Configuration schema version written by this release and assumed for files that omit it.
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

/// Largest configuration file, in bytes, that rdump will read (1 MiB).
///
/// Larger files are rejected with an error before any TOML parsing, so a hostile or
/// accidental huge file cannot force unbounded allocation.
pub const MAX_CONFIG_FILE_BYTES: u64 = 1024 * 1024;

/// Most presets a merged configuration may define.
///
/// Every preset is resolved whenever configuration loads (including for searches that
/// name no preset), so this bounds the work a repository-supplied `.rdump.toml` can cause.
pub const MAX_PRESETS: usize = 256;

/// Deepest chain of preset `includes` that resolution follows.
pub const MAX_PRESET_INCLUDE_DEPTH: usize = 32;

/// Most bytes (queries, descriptions, tags, examples, names) that resolving every preset may
/// materialize in total (16 MiB).
///
/// Each resolved preset carries the metadata of every preset it includes, so without a
/// total a small file whose presets share one large description resolves into gigabytes.
pub const MAX_RESOLVED_PRESET_BYTES: usize = 16 * 1024 * 1024;

/// Name of the local configuration file, looked up only in the search root.
pub const LOCAL_CONFIG_FILE_NAME: &str = ".rdump.toml";

/// Debug-build-only variable that relocates the global configuration directory for tests;
/// the file is `$RDUMP_TEST_CONFIG_DIR/rdump/config.toml`. Release builds ignore it, so it
/// cannot redirect a user's configuration reads or writes.
#[cfg(debug_assertions)]
const CONFIG_DIR_OVERRIDE_ENV: &str = "RDUMP_TEST_CONFIG_DIR";

/// Pre-0.2 location of the "global" file, relative to the current directory. It is no
/// longer read; when present, a diagnostic points at [`global_config_path`].
const LEGACY_GLOBAL_CONFIG: &str = ".rdump/config.toml";

fn default_config_schema_version() -> u32 {
    CONFIG_SCHEMA_VERSION
}

/// Which configuration layer a file belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigScope {
    /// The global file returned by [`global_config_path`].
    Global,
    /// The `.rdump.toml` in the search root.
    Local,
}

/// A configuration file that contributed to a merged configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigSource {
    /// Layer the file was loaded as.
    pub scope: ConfigScope,
    /// Path of the file as discovered (not canonicalized).
    pub path: PathBuf,
}

/// A non-fatal problem found while loading configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigDiagnostic {
    /// Stable machine-readable code, e.g. `schema_version_mismatch`.
    pub code: String,
    /// Human-readable explanation.
    pub message: String,
    /// File the diagnostic refers to, when it concerns a specific file.
    pub path: Option<PathBuf>,
}

impl ConfigDiagnostic {
    fn warning(code: impl Into<String>, message: impl Into<String>, path: Option<PathBuf>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            path,
        }
    }
}

/// The table form of a preset definition (`[presets.NAME]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetSpec {
    /// RQL query contributed by this preset; blank queries are treated as absent.
    #[serde(default)]
    pub query: Option<String>,
    /// Free-form description shown by `preset list` and machine reports.
    #[serde(default)]
    pub description: Option<String>,
    /// Labels for grouping/discovery; sorted and deduplicated by [`PresetSpec::normalized`].
    #[serde(default)]
    pub tags: Vec<String>,
    /// Example invocations or queries for documentation.
    #[serde(default)]
    pub examples: Vec<String>,
    /// Names of other presets whose queries are AND-ed before this preset's own query.
    /// Also accepted under the aliases `extends` and `presets`.
    #[serde(default, alias = "extends", alias = "presets")]
    pub includes: Vec<String>,
}

impl PresetSpec {
    /// Returns the spec with `tags`, `examples`, and `includes` sorted and deduplicated.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.tags.sort();
        self.tags.dedup();
        self.examples.sort();
        self.examples.dedup();
        self.includes.sort();
        self.includes.dedup();
        self
    }

    /// Returns `true` when the preset has a non-blank query or at least one include,
    /// i.e. when it can contribute a clause.
    #[must_use]
    pub fn has_query_or_includes(&self) -> bool {
        self.query
            .as_deref()
            .is_some_and(|query| !query.trim().is_empty())
            || !self.includes.is_empty()
    }
}

/// A preset as written in a configuration file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PresetDefinition {
    /// Shorthand `name = "query"` form.
    Query(String),
    /// Table form with metadata and includes.
    Detailed(PresetSpec),
}

impl Default for PresetDefinition {
    fn default() -> Self {
        Self::Detailed(PresetSpec::default())
    }
}

impl PresetDefinition {
    /// Converts either form into a normalized [`PresetSpec`].
    #[must_use]
    pub fn as_spec(&self) -> PresetSpec {
        match self {
            PresetDefinition::Query(query) => PresetSpec {
                query: Some(query.clone()),
                ..PresetSpec::default()
            },
            PresetDefinition::Detailed(spec) => spec.clone(),
        }
        .normalized()
    }
}

/// Contents of one configuration file, or the merged result of all layers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// Schema version declared by the file; defaults to [`CONFIG_SCHEMA_VERSION`].
    #[serde(default = "default_config_schema_version")]
    pub schema_version: u32,
    /// Presets keyed by name.
    #[serde(default)]
    pub presets: BTreeMap<String, PresetDefinition>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            presets: BTreeMap::new(),
        }
    }
}

/// A preset after includes have been expanded and its query validated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedPreset {
    /// Preset name.
    pub name: String,
    /// Full query: each included preset's query and this preset's own query, each
    /// parenthesized and joined with ` & `.
    pub query: String,
    /// Description from the defining layer.
    pub description: Option<String>,
    /// Normalized tags.
    pub tags: Vec<String>,
    /// Normalized examples.
    pub examples: Vec<String>,
    /// Direct includes, normalized.
    pub includes: Vec<String>,
    /// File that defined the winning definition of this preset.
    pub source: Option<ConfigSource>,
    /// Every preset (this one and transitive includes) that contributed a query clause,
    /// in clause order.
    pub contributions: Vec<PresetContribution>,
}

/// One query clause contributed by a preset to a resolved query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetContribution {
    /// Name of the contributing preset.
    pub preset: String,
    /// The contributing preset's own (unparenthesized) query.
    pub clause: String,
    /// File that defined the contributing preset.
    pub source: Option<ConfigSource>,
    /// Description of the contributing preset.
    pub description: Option<String>,
    /// Tags of the contributing preset.
    pub tags: Vec<String>,
    /// Examples of the contributing preset.
    pub examples: Vec<String>,
}

/// Result of loading and validating all configuration layers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigReport {
    /// Merged configuration (local overrides global), stamped with the current schema version.
    pub merged: Config,
    /// Non-fatal problems found while loading.
    pub diagnostics: Vec<ConfigDiagnostic>,
    /// Files that were loaded, global first.
    pub sources: Vec<ConfigSource>,
    /// Every merged preset, fully resolved.
    pub resolved_presets: BTreeMap<String, ResolvedPreset>,
}

#[derive(Debug, Clone)]
struct LayeredPresetDefinition {
    definition: PresetDefinition,
    source: ConfigSource,
}

/// Returns the path of the per-user "global" configuration file,
/// `<platform config dir>/rdump/config.toml` (for example `~/.config/rdump/config.toml` on
/// Linux and `~/Library/Application Support/rdump/config.toml` on macOS): the directory that
/// also holds the global `ignore` file.
///
/// Debug builds check `RDUMP_TEST_CONFIG_DIR` first, for test isolation only.
///
/// Returns `None` when the platform config directory cannot be determined.
#[must_use]
pub fn global_config_path() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    let override_dir = env::var_os(CONFIG_DIR_OVERRIDE_ENV).map(PathBuf::from);
    #[cfg(not(debug_assertions))]
    let override_dir = None;
    global_config_path_from(override_dir, dirs::config_dir())
}

/// Pure resolution behind [`global_config_path`], with every input explicit so tests never
/// mutate the process environment.
fn global_config_path_from(
    override_dir: Option<PathBuf>,
    platform_config_dir: Option<PathBuf>,
) -> Option<PathBuf> {
    override_dir
        .or(platform_config_dir)
        .map(|dir| dir.join("rdump/config.toml"))
}

/// The local configuration candidate for `root`: `.rdump.toml` in `root` itself.
fn local_config_path(root: &Path) -> PathBuf {
    root.join(LOCAL_CONFIG_FILE_NAME)
}

/// A diagnostic when the pre-0.2 `<cwd>/.rdump/config.toml` exists but is no longer read.
fn legacy_global_config_diagnostic(global_path: Option<&Path>) -> Option<ConfigDiagnostic> {
    let legacy = env::current_dir().ok()?.join(LEGACY_GLOBAL_CONFIG);
    if Some(legacy.as_path()) == global_path || fs::symlink_metadata(&legacy).is_err() {
        return None;
    }
    let destination = global_path.map_or_else(
        || "the platform config directory".to_string(),
        |path| path.display().to_string(),
    );
    Some(ConfigDiagnostic::warning(
        "legacy_global_config_ignored",
        format!(
            "{} is no longer read as the global configuration; move its presets to {destination}.",
            legacy.display()
        ),
        Some(legacy),
    ))
}

/// Whether a configuration candidate may be read, checked without opening it.
enum CandidateCheck {
    /// No file at the path.
    Missing,
    /// A regular file that passed every check.
    Readable,
    /// A file that exists but is not read, and why.
    Ignored(ConfigDiagnostic),
}

/// Checks a configuration candidate without opening it, so a FIFO or device never blocks.
///
/// The local layer is repository-controlled: its file must not be a symlink. The global
/// layer lives in the user's own config directory, where symlinked dotfiles are common, so
/// its symlinks are followed. Either way the target must be a regular file and, on Unix,
/// owned by the current user.
///
/// # Errors
/// Fails when the metadata cannot be read for a reason other than the file being absent.
fn check_candidate(path: &Path, scope: ConfigScope) -> Result<CandidateCheck> {
    let metadata = match scope {
        ConfigScope::Local => fs::symlink_metadata(path),
        ConfigScope::Global => fs::metadata(path),
    };
    let metadata = match metadata {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(CandidateCheck::Missing),
        Err(err) => {
            return Err(anyhow::Error::new(err)
                .context(format!("Failed to inspect config at {}", path.display())));
        },
    };
    let ignored = |code: &str, why: &str| {
        Ok(CandidateCheck::Ignored(ConfigDiagnostic::warning(
            code,
            format!("Ignoring config {}: {why}.", path.display()),
            Some(path.to_path_buf()),
        )))
    };
    if metadata.file_type().is_symlink() {
        return ignored(
            "config_symlink_ignored",
            "a local .rdump.toml must not be a symlink",
        );
    }
    if !metadata.is_file() {
        return ignored("config_not_regular_file", "it is not a regular file");
    }
    if !owned_by_current_user(&metadata) {
        return ignored("config_foreign_owner", "it is owned by another user");
    }
    Ok(CandidateCheck::Readable)
}

/// Whether `metadata` belongs to the current user (Unix); always `true` elsewhere or when
/// the current user cannot be determined.
fn owned_by_current_user(metadata: &fs::Metadata) -> bool {
    #[cfg(unix)]
    let uid = current_uid();
    #[cfg(not(unix))]
    let uid = None;
    owned_by(metadata, uid)
}

/// Whether `metadata` is owned by `uid` (`None`: the user is unknown, so nothing is rejected).
#[cfg(unix)]
fn owned_by(metadata: &fs::Metadata, uid: Option<u32>) -> bool {
    use std::os::unix::fs::MetadataExt;
    uid.is_none_or(|uid| metadata.uid() == uid)
}

#[cfg(not(unix))]
fn owned_by(_metadata: &fs::Metadata, _uid: Option<u32>) -> bool {
    true
}

/// The current user's id without a libc dependency: the owner of `/proc/self` (Linux), else
/// the owner of the home directory unless that is root (containers often run an unprivileged
/// user with `HOME=/`, where the home owner says nothing about the process).
#[cfg(unix)]
fn current_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata("/proc/self")
        .map(|metadata| metadata.uid())
        .ok()
        .or_else(|| {
            dirs::home_dir()
                .and_then(|home| fs::metadata(home).ok())
                .map(|metadata| metadata.uid())
                .filter(|&uid| uid != 0)
        })
}

/// Loads the merged configuration for the current directory.
///
/// # Errors
/// Fails if the current directory is unavailable or any layer fails to load or resolve
/// (see [`load_config_report_for_dir`]).
pub fn load_config() -> Result<Config> {
    Ok(load_config_report()?.merged)
}

/// Loads, merges, and resolves configuration for the current directory.
///
/// # Errors
/// Same as [`load_config_report_for_dir`], plus failure to read the current directory.
pub fn load_config_report() -> Result<ConfigReport> {
    let current_dir = env::current_dir()?;
    load_config_report_for_dir(&current_dir)
}

/// Loads the merged configuration that applies to `start_dir`.
///
/// # Errors
/// Same as [`load_config_report_for_dir`].
pub fn load_config_for_dir(start_dir: &Path) -> Result<Config> {
    Ok(load_config_report_for_dir(start_dir)?.merged)
}

/// Loads the global layer and the nearest local `.rdump.toml` for `start_dir`, merges them
/// (local wins per preset name), and resolves every preset.
///
/// # Errors
/// Fails if a configuration file cannot be read, exceeds [`MAX_CONFIG_FILE_BYTES`], is not
/// valid TOML for [`Config`], or if any preset has an invalid query, an unknown include, a
/// reference cycle, or neither a query nor includes.
pub fn load_config_report_for_dir(start_dir: &Path) -> Result<ConfigReport> {
    let global_path = global_config_path();
    let mut report = load_config_report_with_global(start_dir, global_path.as_deref())
        .map_err(classify_config_error)?;
    report
        .diagnostics
        .extend(legacy_global_config_diagnostic(global_path.as_deref()));
    Ok(report)
}

/// Loads and resolves configuration for `start_dir` with an explicit global file instead of
/// the user's own (`None`: no global layer), so the result depends only on the arguments.
///
/// For callers that must be deterministic (tests, the `preset_expansion` fuzz harness) or
/// that manage their own global layer.
///
/// # Errors
/// Same as [`load_config_report_for_dir`].
pub fn load_config_report_for_dir_with_global(
    start_dir: &Path,
    global_path: Option<&Path>,
) -> Result<ConfigReport> {
    load_config_report_with_global(start_dir, global_path).map_err(classify_config_error)
}

/// Joins the resolved queries of `names` from `report` as `(q1) & (q2) & ...`, under the
/// same bounds as [`resolve_named_presets_for_dir`].
///
/// # Errors
/// Fails if a name is not a resolved preset of `report` or the joined query exceeds the
/// query bounds.
pub fn join_report_presets(names: &[String], report: &ConfigReport) -> Result<NamedPresetQuery> {
    join_named_presets(names, &report.resolved_presets)
}

/// Classify a configuration-loading failure as [`ErrorCode::Config`] at its source.
///
/// [`ErrorCode::Config`]: rdump_contracts::ErrorCode::Config
fn classify_config_error(err: anyhow::Error) -> anyhow::Error {
    crate::request::classify_as(rdump_contracts::ErrorCode::Config, err)
}

/// [`load_config_report_for_dir`] with an explicit global configuration path.
fn load_config_report_with_global(
    start_dir: &Path,
    global_path: Option<&Path>,
) -> Result<ConfigReport> {
    let (layers, mut diagnostics) = load_layers_for_dir(start_dir, global_path)?;
    let mut merged = Config::default();
    let mut layered_presets = BTreeMap::new();
    let mut sources = Vec::new();

    for (config, source) in layers {
        sources.push(source.clone());
        if config.schema_version != CONFIG_SCHEMA_VERSION {
            diagnostics.push(ConfigDiagnostic::warning(
                "schema_version_mismatch",
                format!(
                    "Config schema version {} at {} will be migrated to {} semantics.",
                    config.schema_version,
                    source.path.display(),
                    CONFIG_SCHEMA_VERSION
                ),
                Some(source.path.clone()),
            ));
        }

        for (name, definition) in config.presets {
            let _overridden = layered_presets.insert(
                name,
                LayeredPresetDefinition {
                    definition,
                    source: source.clone(),
                },
            );
        }
    }

    merged.schema_version = CONFIG_SCHEMA_VERSION;
    merged.presets = layered_presets
        .iter()
        .map(|(name, layered)| (name.clone(), layered.definition.clone()))
        .collect();

    let resolved_presets = resolve_all_presets(&layered_presets)?;

    Ok(ConfigReport {
        merged,
        diagnostics,
        sources,
        resolved_presets,
    })
}

/// Validates configuration for the current directory; identical to [`load_config_report`].
///
/// # Errors
/// Same as [`load_config_report`].
pub fn validate_config_report() -> Result<ConfigReport> {
    load_config_report()
}

/// Validates configuration for `start_dir`; identical to [`load_config_report_for_dir`].
///
/// # Errors
/// Same as [`load_config_report_for_dir`].
pub fn validate_config_report_for_dir(start_dir: &Path) -> Result<ConfigReport> {
    load_config_report_for_dir(start_dir)
}

/// A combined preset query and the clauses that produced it.
pub type NamedPresetQuery = (String, Vec<PresetContribution>);

/// Resolves `names` against the configuration for the current directory.
///
/// # Errors
/// Same as [`resolve_named_presets_for_dir`].
pub fn resolve_named_presets(names: &[String]) -> Result<NamedPresetQuery> {
    let current_dir = env::current_dir()?;
    resolve_named_presets_for_dir(names, &current_dir)
}

/// Resolves `names` against the configuration for `start_dir` and joins their queries.
///
/// Returns the parenthesized resolved queries joined with ` & `, and the concatenated
/// contributions of every named preset.
///
/// # Errors
/// Fails if configuration loading fails or a name is not a defined preset.
pub fn resolve_named_presets_for_dir(
    names: &[String],
    start_dir: &Path,
) -> Result<NamedPresetQuery> {
    let report = load_config_report_for_dir(start_dir)?;
    join_named_presets(names, &report.resolved_presets)
}

/// Join the resolved queries of `names` as `(q1) & (q2) & ...` with their contributions.
///
/// The joined query is bounded by [`MAX_QUERY_BYTES`](crate::parser::MAX_QUERY_BYTES)
/// and [`MAX_QUERY_PREDICATES`](crate::parser::MAX_QUERY_PREDICATES) clauses while it is
/// built, so a long or repeated name list cannot multiply a large preset in memory.
///
/// # Errors
/// Fails if a name is not a resolved preset or the joined query exceeds the bounds.
pub(crate) fn join_named_presets(
    names: &[String],
    resolved_presets: &BTreeMap<String, ResolvedPreset>,
) -> Result<NamedPresetQuery> {
    let mut clauses = Vec::new();
    let mut contributions = Vec::new();
    let mut expansion = ExpansionBudget::default();

    for name in names {
        // Naming an undefined preset is a mistake in the request (CLI exit 2), not a broken
        // configuration file.
        let resolved = resolved_presets.get(name).ok_or_else(|| {
            crate::request::classify_as(
                rdump_contracts::ErrorCode::InvalidRequest,
                anyhow!("Preset '{name}' not found"),
            )
        })?;
        expansion
            .add(&resolved.query, resolved.contributions.len())
            .map_err(|limit| {
                crate::request::classify_as(
                    rdump_contracts::ErrorCode::QueryValidation,
                    anyhow!(
                        "Invalid query: the requested presets expand to more than {}",
                        limit.describe()
                    ),
                )
            })?;
        clauses.push(format!("({})", resolved.query));
        contributions.extend(resolved.contributions.clone());
    }

    Ok((clauses.join(" & "), contributions))
}

/// Writes `config` to the global configuration file, stamped with [`CONFIG_SCHEMA_VERSION`].
///
/// This function does not print; use [`save_config_at`] to learn the written path.
///
/// # Errors
/// Same as [`save_config_at`].
pub fn save_config(config: &Config) -> Result<()> {
    let _written = save_config_at(config)?;
    Ok(())
}

/// Writes `config` to [`global_config_path`] and returns the path written.
///
/// Output integrity (Rust-OE CLI-4): the TOML is written to a new, exclusively created,
/// uniquely named `config.toml.<unique>.partial` sibling (a planted `config.toml.partial`
/// symlink is never followed), synced, and renamed over the destination, so a failed write
/// leaves the previous complete file in place (and the partial file visible).
///
/// # Errors
/// Fails if the path cannot be determined, the directory cannot be created, serialization
/// fails, or writing/renaming the file fails.
pub fn save_config_at(config: &Config) -> Result<PathBuf> {
    let path = global_config_path().ok_or_else(|| anyhow!("Could not determine config path"))?;
    save_config_to(config, &path)?;
    Ok(path)
}

/// Writes `config` to `path` through a partial file and rename.
///
/// Refuses to write through a symlinked config directory, and refuses to rewrite an
/// existing file that has keys [`Config`] does not model (they would be silently dropped).
/// The existing file's permissions are kept (see [`crate::atomic_write::publish`]).
fn save_config_to(config: &Config, path: &Path) -> Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        if fs::symlink_metadata(parent).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
            return Err(anyhow!(
                "Refusing to write config through symlinked directory {}",
                parent.display()
            ));
        }
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create config directory at {parent:?}"))?;
    }
    if fs::symlink_metadata(path).is_ok() {
        let existing = load_config_text(path)?;
        let unknown = unknown_config_keys(&existing)
            .with_context(|| format!("Failed to check existing config {}", path.display()))?;
        if !unknown.is_empty() {
            return Err(anyhow!(
                "Refusing to rewrite {}: it has keys rdump does not manage ({}); edit the file \
                 by hand instead",
                path.display(),
                unknown.join(", ")
            ));
        }
    }

    let mut config = config.clone();
    config.schema_version = CONFIG_SCHEMA_VERSION;

    let toml_string = toml::to_string_pretty(&config)?;
    crate::atomic_write::publish(path, true, |writer| {
        writer.write_all(toml_string.as_bytes())?;
        Ok(())
    })
    .with_context(|| format!("Failed to write global config to {path:?}"))
}

/// Reads and parses one configuration file through the [`MAX_CONFIG_FILE_BYTES`] budget.
///
/// # Errors
/// Fails if the file cannot be read, is larger than [`MAX_CONFIG_FILE_BYTES`], is not
/// UTF-8, or is not valid TOML for [`Config`]; or if it is not a regular file owned by the
/// current user (it is checked before being opened, so a FIFO does not block).
pub fn load_config_file(path: &Path) -> Result<Config> {
    match check_candidate(path, ConfigScope::Global)? {
        CandidateCheck::Readable => parse_config_file(path, ConfigScope::Global),
        CandidateCheck::Missing => Err(anyhow!("Config at {} does not exist", path.display())),
        CandidateCheck::Ignored(diagnostic) => Err(anyhow!(diagnostic.message)),
    }
}

/// [`load_config_file`]'s checks and bounded read, returning the raw text.
fn load_config_text(path: &Path) -> Result<String> {
    match check_candidate(path, ConfigScope::Global)? {
        CandidateCheck::Readable => read_bounded_config(path, ConfigScope::Global),
        CandidateCheck::Missing => Err(anyhow!("Config at {} does not exist", path.display())),
        CandidateCheck::Ignored(diagnostic) => Err(anyhow!(diagnostic.message)),
    }
}

/// Dotted paths of keys in `text` that do not survive a parse into [`Config`] and back
/// (for example a stray top-level `important = "..."` or a misspelled preset field).
///
/// The `extends` and `presets` aliases of a preset's `includes` count as known.
fn unknown_config_keys(text: &str) -> Result<Vec<String>> {
    let original: toml::Table = toml::from_str(text).context("Invalid TOML")?;
    let parsed: Config = toml::from_str(text).context("Invalid TOML")?;
    let round_trip = toml::Table::try_from(&parsed).context("Failed to serialize config")?;
    let mut unknown = Vec::new();
    collect_unknown_keys(&original, &round_trip, "", &mut unknown);
    Ok(unknown)
}

fn collect_unknown_keys(
    original: &toml::Table,
    known: &toml::Table,
    prefix: &str,
    unknown: &mut Vec<String>,
) {
    // A preset table sits at `presets.<name>`: exactly one dot and the `presets.` prefix.
    let in_preset = prefix.starts_with("presets.") && prefix.matches('.').count() == 1;
    for (key, value) in original {
        let lookup = if in_preset && matches!(key.as_str(), "extends" | "presets") {
            "includes"
        } else {
            key.as_str()
        };
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match (value, known.get(lookup)) {
            (_, None) => unknown.push(path),
            (toml::Value::Table(inner), Some(toml::Value::Table(known_inner))) => {
                collect_unknown_keys(inner, known_inner, &path, unknown);
            },
            _ => {},
        }
    }
}

/// One loaded configuration file and where it came from.
type ConfigLayer = (Config, ConfigSource);

/// Loaded layers plus diagnostics for candidates that were ignored.
type LoadedLayers = (Vec<ConfigLayer>, Vec<ConfigDiagnostic>);

/// Loads the global layer and the root's local layer, returning ignored candidates (and a
/// legacy-location notice) as diagnostics.
fn load_layers_for_dir(start_dir: &Path, global_path: Option<&Path>) -> Result<LoadedLayers> {
    let mut layers = Vec::new();
    let mut diagnostics = Vec::new();

    let local_path = local_config_path(start_dir);
    let candidates = global_path
        .map(|path| (path.to_path_buf(), ConfigScope::Global))
        .into_iter()
        .chain(std::iter::once((local_path, ConfigScope::Local)));
    for (path, scope) in candidates {
        match check_candidate(&path, scope)? {
            CandidateCheck::Missing => {},
            CandidateCheck::Ignored(diagnostic) => diagnostics.push(diagnostic),
            CandidateCheck::Readable => {
                layers.push((
                    parse_config_file(&path, scope)?,
                    ConfigSource { scope, path },
                ));
            },
        }
    }

    Ok((layers, diagnostics))
}

fn parse_config_file(path: &Path, scope: ConfigScope) -> Result<Config> {
    let text = read_bounded_config(path, scope)?;
    let config: Config =
        toml::from_str(&text).with_context(|| format!("Invalid TOML in {}", path.display()))?;
    Ok(config)
}

/// Reads at most [`MAX_CONFIG_FILE_BYTES`] bytes, rejecting larger files before parsing.
///
/// The open never blocks (a FIFO swapped in after [`check_candidate`] is rejected, not waited
/// on), and the opened file must be the same regular file that was checked (same device and
/// inode, so a local file swapped for a symlink is rejected) and still owned by the current
/// user.
fn read_bounded_config(path: &Path, scope: ConfigScope) -> Result<String> {
    use crate::backend::RegularRead;
    let follow_symlinks = matches!(scope, ConfigScope::Global);
    let (file, metadata) = match crate::backend::open_regular_file(path, follow_symlinks)
        .with_context(|| format!("Failed to read config at {path:?}"))?
    {
        RegularRead::Regular(opened) => opened,
        RegularRead::Missing => {
            return Err(anyhow!("Config at {} does not exist", path.display()));
        },
        RegularRead::NotRegular | RegularRead::TooLarge => {
            return Err(anyhow!(
                "Config at {} is not a regular file (or changed while it was opened)",
                path.display()
            ));
        },
    };
    if !owned_by_current_user(&metadata) {
        return Err(anyhow!(
            "Config at {} is owned by another user",
            path.display()
        ));
    }
    let mut bytes = Vec::new();
    let _read = file
        .take(MAX_CONFIG_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .with_context(|| format!("Failed to read config at {path:?}"))?;
    if !u64::try_from(bytes.len()).is_ok_and(|len| len <= MAX_CONFIG_FILE_BYTES) {
        return Err(anyhow!(
            "Config at {} exceeds the maximum size of {MAX_CONFIG_FILE_BYTES} bytes",
            path.display()
        ));
    }
    String::from_utf8(bytes).with_context(|| format!("Config at {path:?} is not valid UTF-8"))
}

fn resolve_all_presets(
    presets: &BTreeMap<String, LayeredPresetDefinition>,
) -> Result<BTreeMap<String, ResolvedPreset>> {
    if presets.len() > MAX_PRESETS {
        return Err(config_bound_error(format!(
            "Configuration defines {} presets; the maximum is {MAX_PRESETS}",
            presets.len()
        )));
    }
    let mut resolved = BTreeMap::new();
    let mut visiting = BTreeSet::new();
    let mut total = ResolvedBytes::default();

    for name in presets.keys() {
        let _resolved_preset =
            resolve_preset(name, presets, &mut visiting, &mut resolved, &mut total)?;
    }

    Ok(resolved)
}

/// Running total of bytes materialized by preset resolution, bounded by
/// [`MAX_RESOLVED_PRESET_BYTES`] across every preset.
#[derive(Debug, Default)]
struct ResolvedBytes(usize);

impl ResolvedBytes {
    /// Charge `bytes` before they are copied into another resolved preset.
    fn charge(&mut self, preset: &str, bytes: usize) -> Result<()> {
        self.0 = self
            .0
            .checked_add(bytes)
            .filter(|&total| total <= MAX_RESOLVED_PRESET_BYTES)
            .ok_or_else(|| {
                config_bound_error(format!(
                    "Resolving preset '{preset}' would materialize more than \
                     {MAX_RESOLVED_PRESET_BYTES} bytes of preset queries and metadata"
                ))
            })?;
        Ok(())
    }
}

/// Bytes one contribution owns (its strings; the source path is shared per layer and small).
fn contribution_bytes(contribution: &PresetContribution) -> usize {
    contribution.preset.len()
        + contribution.clause.len()
        + contribution.description.as_ref().map_or(0, String::len)
        + contribution.tags.iter().map(String::len).sum::<usize>()
        + contribution.examples.iter().map(String::len).sum::<usize>()
}

fn resolve_preset(
    name: &str,
    presets: &BTreeMap<String, LayeredPresetDefinition>,
    visiting: &mut BTreeSet<String>,
    resolved: &mut BTreeMap<String, ResolvedPreset>,
    total: &mut ResolvedBytes,
) -> Result<ResolvedPreset> {
    if let Some(cached) = resolved.get(name) {
        return Ok(cached.clone());
    }

    let Some(layered) = presets.get(name) else {
        return Err(anyhow!("Preset '{name}' not found"));
    };

    if visiting.len() > MAX_PRESET_INCLUDE_DEPTH && !visiting.contains(name) {
        return Err(config_bound_error(format!(
            "Preset includes nest deeper than {MAX_PRESET_INCLUDE_DEPTH} levels at '{name}'"
        )));
    }

    if !visiting.insert(name.to_string()) {
        let cycle = visiting.iter().cloned().collect::<Vec<_>>().join(" -> ");
        return Err(anyhow!(
            "Preset reference cycle detected: {cycle} -> {name}"
        ));
    }

    let spec = layered.definition.as_spec();
    if !spec.has_query_or_includes() {
        return Err(anyhow!(
            "Preset '{name}' must define a query or include at least one other preset"
        ));
    }

    let mut clauses = Vec::new();
    let mut contributions = Vec::new();
    let mut expansion = ExpansionBudget::default();

    for include in &spec.includes {
        let child =
            resolve_preset(include, presets, visiting, resolved, total).with_context(|| {
                format!("Preset '{name}' references unknown or invalid preset '{include}'")
            })?;
        expansion.add_to_preset(name, &child.query, child.contributions.len())?;
        // The child's contributions (with their metadata) are copied into this preset.
        total.charge(
            name,
            child
                .contributions
                .iter()
                .map(contribution_bytes)
                .sum::<usize>()
                .saturating_add(child.query.len()),
        )?;
        clauses.push(format!("({})", child.query));
        contributions.extend(child.contributions.iter().cloned());
    }

    if let Some(query) = spec
        .query
        .as_deref()
        .filter(|query| !query.trim().is_empty())
    {
        // A preset's invalid query is a configuration error, not an invalid request, so
        // replace the parser's `QueryValidation` class rather than inherit it.
        let _validated = crate::parser::parse_query(query).map_err(|err| {
            classify_config_error(anyhow!("Preset '{name}' has an invalid query: {err:#}"))
        })?;
        expansion.add_to_preset(name, query, 1)?;
        clauses.push(format!("({query})"));
        contributions.push(PresetContribution {
            preset: name.to_string(),
            clause: query.to_string(),
            source: Some(layered.source.clone()),
            description: spec.description.clone(),
            tags: spec.tags.clone(),
            examples: spec.examples.clone(),
        });
    }

    let resolved_preset = ResolvedPreset {
        name: name.to_string(),
        query: clauses.join(" & "),
        description: spec.description.clone(),
        tags: spec.tags.clone(),
        examples: spec.examples.clone(),
        includes: spec.includes.clone(),
        source: Some(layered.source.clone()),
        contributions,
    };

    let _was_visiting = visiting.remove(name);
    let _previous = resolved.insert(name.to_string(), resolved_preset.clone());
    Ok(resolved_preset)
}

/// A configuration error explicitly classified as [`ErrorCode::Config`](rdump_contracts::ErrorCode::Config).
fn config_bound_error(message: String) -> anyhow::Error {
    crate::request::classify_as(rdump_contracts::ErrorCode::Config, anyhow!(message))
}

/// Running size of one preset's expanded query, checked before each clause is built so
/// expansion fails before materializing more than the query bounds allow.
#[derive(Default)]
struct ExpansionBudget {
    bytes: usize,
    contributions: usize,
}

/// Which expansion bound a preset query would exceed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpansionLimit {
    Bytes,
    Clauses,
}

impl ExpansionLimit {
    fn describe(self) -> String {
        match self {
            Self::Bytes => format!("{} bytes", crate::parser::MAX_QUERY_BYTES),
            Self::Clauses => format!("{} clauses", crate::parser::MAX_QUERY_PREDICATES),
        }
    }
}

impl ExpansionBudget {
    /// Account for a clause rendered as `(clause)` joined with ` & `.
    fn add(&mut self, clause: &str, contributions: usize) -> Result<(), ExpansionLimit> {
        let separator = if self.bytes == 0 { 0 } else { " & ".len() };
        let bytes = clause
            .len()
            .checked_add(2 + separator)
            .and_then(|clause_bytes| self.bytes.checked_add(clause_bytes))
            .filter(|&total| total <= crate::parser::MAX_QUERY_BYTES)
            .ok_or(ExpansionLimit::Bytes)?;
        let total_contributions = self
            .contributions
            .checked_add(contributions)
            .filter(|&total| total <= crate::parser::MAX_QUERY_PREDICATES)
            .ok_or(ExpansionLimit::Clauses)?;
        self.bytes = bytes;
        self.contributions = total_contributions;
        Ok(())
    }

    /// [`Self::add`] for a clause of preset `preset`, as a classified config error.
    fn add_to_preset(&mut self, preset: &str, clause: &str, contributions: usize) -> Result<()> {
        self.add(clause, contributions).map_err(|limit| {
            config_bound_error(format!(
                "Preset '{preset}' expands to more than {}",
                limit.describe()
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    /// Audit finding: an absolute root read `.rdump.toml` from every ancestor (a file
    /// planted in a shared parent redefined presets), while `.` read none.
    #[test]
    fn local_config_is_read_only_from_the_root_itself() {
        let parent = tempdir().unwrap();
        let root = parent.path().join("proj");
        fs::create_dir(&root).unwrap();
        write_config(parent.path(), "[presets]\nrust = \"ext:txt\"\n");

        let without_local = load_config_report_with_global(&root, None).unwrap();
        assert!(
            without_local.sources.is_empty(),
            "parent config must not be read"
        );
        assert!(without_local.resolved_presets.is_empty());

        write_config(&root, "[presets]\nrust = \"ext:rs\"\n");
        let report = load_config_report_with_global(&root, None).unwrap();
        assert_eq!(
            report.sources,
            vec![ConfigSource {
                scope: ConfigScope::Local,
                path: root.join(LOCAL_CONFIG_FILE_NAME),
            }]
        );
        assert_eq!(
            report
                .resolved_presets
                .get("rust")
                .map(|p| p.query.as_str()),
            Some("(ext:rs)")
        );
    }

    /// Audit finding: a FIFO named `.rdump.toml` blocked every search (and an MCP request
    /// past its budget and cancellation) inside `open`.
    #[cfg(unix)]
    #[test]
    fn fifo_config_is_ignored_without_blocking() {
        let root = tempdir().unwrap();
        let fifo = root.path().join(LOCAL_CONFIG_FILE_NAME);
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("run mkfifo");
        assert!(made.success(), "mkfifo failed");

        let dir = root.path().to_path_buf();
        let report = within(std::time::Duration::from_secs(10), move || {
            load_config_report_with_global(&dir, None)
        })
        .expect("a FIFO is ignored, not an error");
        assert!(report.sources.is_empty());
        let codes: Vec<&str> = report.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert_eq!(codes, ["config_not_regular_file"]);

        let fifo_for_load = fifo.clone();
        let err = within(std::time::Duration::from_secs(10), move || {
            load_config_file(&fifo_for_load)
        })
        .expect_err("loading a FIFO directly is refused");
        assert!(format!("{err:#}").contains("not a regular file"), "{err:#}");
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_local_config_is_ignored() {
        let root = tempdir().unwrap();
        let target = root.path().join("elsewhere.toml");
        fs::write(&target, "[presets]\nrust = \"ext:rs\"\n").unwrap();
        std::os::unix::fs::symlink(&target, root.path().join(LOCAL_CONFIG_FILE_NAME)).unwrap();

        let report = load_config_report_with_global(root.path(), None).unwrap();
        assert!(report.resolved_presets.is_empty());
        let codes: Vec<&str> = report.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert_eq!(codes, ["config_symlink_ignored"]);
    }

    #[test]
    fn test_global_config_path_resolution_order() {
        let override_dir = PathBuf::from("/override");
        let platform = PathBuf::from("/platform");

        assert_eq!(
            global_config_path_from(Some(override_dir), Some(platform.clone())),
            Some(PathBuf::from("/override/rdump/config.toml")),
            "override dir wins"
        );
        assert_eq!(
            global_config_path_from(None, Some(platform)),
            Some(PathBuf::from("/platform/rdump/config.toml")),
            "the per-user platform config dir is used, never the current directory"
        );
        assert_eq!(
            global_config_path_from(None, None),
            None,
            "no inputs means no path"
        );
    }

    #[test]
    fn test_load_config_merging_and_overriding() {
        let test_dir = tempdir().unwrap();

        let fake_home_dir = test_dir.path().join("home");
        let global_config_path =
            global_config_path_from(Some(fake_home_dir.clone()), None).unwrap();
        fs::create_dir_all(global_config_path.parent().unwrap()).unwrap();
        fs::write(
            &global_config_path,
            r#"
            schema_version = 1
            [presets]
            rust = "ext:rs"
            docs = "ext:md"
        "#,
        )
        .unwrap();

        let project_dir = test_dir.path().join("project");
        fs::create_dir(&project_dir).unwrap();
        fs::write(
            project_dir.join(".rdump.toml"),
            r#"
            schema_version = 1
            [presets]
            docs = "ext:md | ext:txt"

            [presets.scripts]
            query = "ext:sh"
            description = "Shell scripts"
            tags = ["shell", "ops"]
        "#,
        )
        .unwrap();

        let report =
            load_config_report_with_global(&project_dir, Some(&global_config_path)).unwrap();

        assert_eq!(
            report.merged.presets.len(),
            3,
            "global and local presets merge"
        );
        assert_eq!(
            report
                .resolved_presets
                .get("rust")
                .map(|preset| preset.query.as_str()),
            Some("(ext:rs)"),
            "global-only preset resolves"
        );
        assert_eq!(
            report
                .resolved_presets
                .get("docs")
                .map(|preset| preset.query.as_str()),
            Some("(ext:md | ext:txt)"),
            "local preset overrides global preset of the same name"
        );
        assert_eq!(
            report
                .resolved_presets
                .get("scripts")
                .and_then(|preset| preset.description.as_deref()),
            Some("Shell scripts"),
            "detailed preset keeps its description"
        );
        assert!(report.diagnostics.is_empty(), "no diagnostics expected");
    }

    #[test]
    fn test_save_config_writes_through_a_partial_file() {
        let temp = tempdir().unwrap();
        let path = global_config_path_from(Some(temp.path().to_path_buf()), None).unwrap();
        assert!(
            path.ends_with("rdump/config.toml"),
            "override layout is rdump/config.toml"
        );

        let mut cfg = Config::default();
        let _previous = cfg.presets.insert(
            "local".to_string(),
            PresetDefinition::Query("ext:rs".to_string()),
        );
        save_config_to(&cfg, &path).unwrap();

        assert!(path.exists(), "config should be written");
        let mut partial = path.as_os_str().to_owned();
        partial.push(".partial");
        assert!(
            !PathBuf::from(partial).exists(),
            "partial file must be renamed away"
        );
        let saved = parse_config_file(&path, ConfigScope::Local).unwrap();
        assert_eq!(
            saved.schema_version, CONFIG_SCHEMA_VERSION,
            "schema version stamped"
        );
        assert_eq!(saved.presets, cfg.presets, "presets round-trip");
    }

    #[test]
    fn test_config_size_bound_accepts_limit_and_rejects_one_more_byte() {
        let temp = tempdir().unwrap();
        let header = "schema_version = 1\n";
        let limit = usize::try_from(MAX_CONFIG_FILE_BYTES).unwrap();

        // Largest accepted: header padded with a TOML comment to exactly the limit.
        let mut accepted = String::from(header);
        accepted.push('#');
        accepted.push_str(&"x".repeat(limit - header.len() - 2));
        accepted.push('\n');
        assert_eq!(accepted.len(), limit, "fixture is exactly at the limit");
        let at_limit = temp.path().join("at_limit.toml");
        fs::write(&at_limit, &accepted).unwrap();
        assert!(
            parse_config_file(&at_limit, ConfigScope::Local).is_ok(),
            "file at the limit is accepted"
        );

        // First rejected: one byte over the limit.
        accepted.push(' ');
        let over_limit = temp.path().join("over_limit.toml");
        fs::write(&over_limit, &accepted).unwrap();
        let err = parse_config_file(&over_limit, ConfigScope::Local).unwrap_err();
        assert!(
            err.to_string().contains("exceeds the maximum size"),
            "oversized config is rejected before parsing: {err:#}"
        );
    }

    #[test]
    fn test_resolve_named_presets_reports_unknown_reference() {
        let temp = tempdir().unwrap();
        fs::write(
            temp.path().join(".rdump.toml"),
            r#"
schema_version = 1
[presets.backend]
includes = ["missing"]
query = "ext:rs"
"#,
        )
        .unwrap();

        let err = load_config_report_with_global(temp.path(), None).unwrap_err();

        assert!(
            format!("{err:#}").contains("unknown or invalid preset"),
            "unknown include is reported: {err:#}"
        );
    }

    #[test]
    fn test_load_config_report_warns_on_schema_version_drift() {
        let temp = tempdir().unwrap();
        fs::write(
            temp.path().join(".rdump.toml"),
            r#"
schema_version = 0
[presets]
rust = "ext:rs"
"#,
        )
        .unwrap();

        let report = load_config_report_with_global(temp.path(), None).unwrap();

        assert_eq!(
            report.merged.schema_version, CONFIG_SCHEMA_VERSION,
            "merged is current"
        );
        let codes: Vec<&str> = report
            .diagnostics
            .iter()
            .map(|diag| diag.code.as_str())
            .collect();
        assert_eq!(codes, ["schema_version_mismatch"], "one drift diagnostic");
    }

    /// Run `f` on a thread with a production-sized (2 MiB) worker stack.
    fn on_worker_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(f)
            .expect("spawn worker")
            .join()
            .expect("worker must not panic or overflow")
    }

    /// Run `f` on a production-sized (2 MiB) worker stack and fail the test if it has not
    /// finished within `limit`, instead of waiting for a runaway computation to complete.
    fn within<T: Send + 'static>(
        limit: std::time::Duration,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> T {
        let (tx, rx) = std::sync::mpsc::channel();
        let _worker = std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || drop(tx.send(f())))
            .expect("spawn worker");
        rx.recv_timeout(limit)
            .unwrap_or_else(|err| panic!("did not finish within {limit:?}: {err}"))
    }

    fn write_config(dir: &Path, body: &str) {
        fs::write(
            dir.join(".rdump.toml"),
            format!("schema_version = 1\n{body}"),
        )
        .unwrap();
    }

    fn assert_config_bound_error(err: &anyhow::Error) {
        assert_eq!(
            crate::request::classify_error(err).code,
            rdump_contracts::ErrorCode::Config,
            "bound violations are classified as config errors: {err:#}"
        );
    }

    /// Audit finding: a 2 KB config whose presets include each other twice per level
    /// expanded to gigabytes before any bound applied.
    #[test]
    fn exponential_preset_expansion_is_rejected_by_the_byte_bound() {
        let temp = tempdir().unwrap();
        let mut body: String = (0..30)
            .map(|k| {
                format!(
                    "[presets.p{k}]\nincludes = [\"p{n}\", \"r{n}\"]\nquery = \"ext:rs\"\n[presets.r{k}]\nincludes = [\"p{n}\"]\nquery = \"ext:rs\"\n",
                    n = k + 1
                )
            })
            .collect();
        body.push_str("[presets.p30]\nquery = \"ext:rs\"\n[presets.r30]\nquery = \"ext:rs\"\n");
        write_config(temp.path(), &body);
        let root = temp.path().to_path_buf();
        let err = within(std::time::Duration::from_secs(10), move || {
            load_config_report_with_global(&root, None)
        })
        .expect_err("exponential expansion must be rejected");
        assert!(
            format!("{err:#}").contains("expands to more than"),
            "unexpected error: {err:#}"
        );
        assert_config_bound_error(&err);
    }

    /// Audit finding: a 20,000-preset include chain (under the 1 MiB file bound)
    /// overflowed the stack. The preset-count bound rejects that file outright, so the chain
    /// here stays under [`MAX_PRESETS`] and must be stopped by the include-depth guard.
    #[test]
    fn long_preset_include_chain_is_rejected_without_stack_overflow() {
        let length = MAX_PRESETS - 1;
        let temp = tempdir().unwrap();
        let mut body: String = (0..length)
            .map(|k| format!("[presets.c{k}]\nincludes = [\"c{}\"]\n", k + 1))
            .collect();
        body.extend(std::iter::once(format!(
            "[presets.c{length}]\nquery = \"ext:rs\"\n"
        )));
        write_config(temp.path(), &body);
        let root = temp.path().to_path_buf();
        let err = on_worker_stack(move || load_config_report_with_global(&root, None))
            .expect_err("a chain deeper than the include bound must be rejected");
        assert!(
            format!("{err:#}").contains("nest deeper than"),
            "rejected by the depth guard, not another bound: {err:#}"
        );
        assert_config_bound_error(&err);
    }

    #[test]
    fn include_depth_bound_accepts_limit_and_rejects_next() {
        let chain = |depth: usize| {
            (0..depth)
                .map(|k| format!("[presets.c{k}]\nincludes = [\"c{}\"]\n", k + 1))
                .chain(std::iter::once(format!(
                    "[presets.c{depth}]\nquery = \"ext:rs\"\n"
                )))
                .collect::<String>()
        };
        let temp = tempdir().unwrap();
        write_config(temp.path(), &chain(MAX_PRESET_INCLUDE_DEPTH));
        let report = load_config_report_with_global(temp.path(), None)
            .expect("include depth at the limit is accepted");
        assert_eq!(
            report
                .resolved_presets
                .get("c0")
                .map(|preset| preset.contributions.len()),
            Some(1)
        );

        write_config(temp.path(), &chain(MAX_PRESET_INCLUDE_DEPTH + 1));
        let err = load_config_report_with_global(temp.path(), None)
            .expect_err("include depth beyond the limit is rejected");
        assert!(
            format!("{err:#}").contains("deeper"),
            "unexpected error: {err:#}"
        );
        assert_config_bound_error(&err);
    }

    #[test]
    fn preset_count_bound_accepts_limit_and_rejects_next() {
        let presets = |count: usize| {
            (0..count)
                .map(|k| format!("[presets.p{k}]\nquery = \"ext:rs\"\n"))
                .collect::<String>()
        };
        let temp = tempdir().unwrap();
        write_config(temp.path(), &presets(MAX_PRESETS));
        assert!(load_config_report_with_global(temp.path(), None).is_ok());
        write_config(temp.path(), &presets(MAX_PRESETS + 1));
        let err = load_config_report_with_global(temp.path(), None)
            .expect_err("more presets than the limit are rejected");
        assert_config_bound_error(&err);
    }

    /// Audit finding: repeating one large preset name multiplied it in memory before any
    /// query bound applied (reachable from MCP `explain_query.presets`).
    #[test]
    fn repeated_preset_names_are_bounded_while_joining() {
        let temp = tempdir().unwrap();
        let big = format!("contains:\"{}\"", "a".repeat(4096));
        write_config(temp.path(), &format!("[presets.big]\nquery = '{big}'\n"));
        let report = load_config_report_with_global(temp.path(), None).unwrap();

        let few = vec!["big".to_string(); 4];
        let (query, contributions) = join_named_presets(&few, &report.resolved_presets).unwrap();
        assert_eq!(contributions.len(), 4);
        assert!(query.len() < crate::parser::MAX_QUERY_BYTES);

        let many = vec!["big".to_string(); 100_000];
        let err = join_named_presets(&many, &report.resolved_presets)
            .expect_err("joining past the query bound is rejected");
        assert_eq!(
            crate::request::classify_error(&err).code,
            rdump_contracts::ErrorCode::QueryValidation,
            "{err:#}"
        );
    }

    #[test]
    fn unknown_preset_name_is_an_invalid_request() {
        let err = join_named_presets(&["nope".to_string()], &BTreeMap::new())
            .expect_err("undefined preset");
        assert_eq!(
            crate::request::classify_error(&err).code,
            rdump_contracts::ErrorCode::InvalidRequest,
            "{err:#}"
        );
    }

    /// Audit finding: a 616 KB file (one 600 KiB description, a 10-level doubling include
    /// chain, and 40 presets including its top) resolved into 12.4 GB, because every
    /// contribution's metadata was copied into each including preset and never counted.
    #[test]
    fn shared_preset_metadata_cannot_amplify_memory() {
        let mut body = format!(
            "[presets.x0]\nquery = \"ext:rs\"\ndescription = \"{}\"\n",
            "d".repeat(600 * 1024)
        );
        body.extend((0..10).map(|k| {
            format!(
                "[presets.y{k}]\nincludes = [\"x{k}\"]\n[presets.x{n}]\nincludes = [\"x{k}\", \"y{k}\"]\n",
                n = k + 1
            )
        }));
        body.extend((0..40).map(|k| format!("[presets.top{k}]\nincludes = [\"x10\"]\n")));
        let temp = tempdir().unwrap();
        write_config(temp.path(), &body);
        let root = temp.path().to_path_buf();
        let err = within(std::time::Duration::from_secs(20), move || {
            load_config_report_with_global(&root, None)
        })
        .expect_err("amplified metadata must be rejected");
        assert!(
            format!("{err:#}").contains(&MAX_RESOLVED_PRESET_BYTES.to_string()),
            "rejected by the total resolved-bytes bound: {err:#}"
        );
        assert_config_bound_error(&err);
    }

    #[test]
    fn resolved_byte_total_accepts_the_limit_and_rejects_one_more() {
        let mut total = ResolvedBytes::default();
        total.charge("p", MAX_RESOLVED_PRESET_BYTES - 1).unwrap();
        total.charge("p", 1).expect("exactly at the limit");
        assert!(total.charge("p", 1).is_err(), "one byte over the limit");
    }

    /// Pins the `(clause)` + ` & ` accounting at the exact [`MAX_QUERY_BYTES`] boundary.
    ///
    /// [`MAX_QUERY_BYTES`]: crate::parser::MAX_QUERY_BYTES
    #[test]
    fn expansion_budget_counts_parentheses_and_separators_exactly() {
        let max = crate::parser::MAX_QUERY_BYTES;
        // One clause: `(` + clause + `)` and no separator.
        let mut single = ExpansionBudget::default();
        single
            .add(&"a".repeat(max - 2), 1)
            .expect("fills the bound");
        assert_eq!(single.bytes, max);
        assert_eq!(
            single.add("", 1),
            Err(ExpansionLimit::Bytes),
            "nothing more fits"
        );

        // Two clauses: the second also pays for ` & `.
        let first = 10;
        let second = max - (first + 2) - (3 + 2);
        let mut pair = ExpansionBudget::default();
        pair.add(&"a".repeat(first), 1).unwrap();
        assert_eq!(pair.bytes, first + 2, "the first clause pays no separator");
        pair.add(&"b".repeat(second), 1)
            .expect("exactly at the bound");
        assert_eq!(pair.bytes, max);

        let mut over = ExpansionBudget::default();
        over.add(&"a".repeat(first), 1).unwrap();
        assert_eq!(
            over.add(&"b".repeat(second + 1), 1),
            Err(ExpansionLimit::Bytes),
            "one byte over the bound"
        );

        let mut clauses = ExpansionBudget::default();
        clauses
            .add("a", crate::parser::MAX_QUERY_PREDICATES)
            .expect("clause count at the bound");
        assert_eq!(clauses.add("b", 1), Err(ExpansionLimit::Clauses));
    }

    /// Audit finding: `preset add` followed a symlinked config directory, replaced a 0600
    /// file with a 0644 one, and dropped keys it does not model.
    #[cfg(unix)]
    #[test]
    fn save_refuses_a_symlinked_config_directory() {
        let temp = tempdir().unwrap();
        let victim = temp.path().join("victim");
        fs::create_dir(&victim).unwrap();
        fs::write(victim.join("config.toml"), "important = \"keep me\"\n").unwrap();
        let link = temp.path().join("rdump");
        std::os::unix::fs::symlink(&victim, &link).unwrap();

        let err = save_config_to(&Config::default(), &link.join("config.toml"))
            .expect_err("symlinked directory");
        assert!(
            format!("{err:#}").contains("symlinked directory"),
            "{err:#}"
        );
        assert_eq!(
            fs::read_to_string(victim.join("config.toml")).unwrap(),
            "important = \"keep me\"\n"
        );
    }

    #[test]
    fn save_refuses_to_drop_unknown_keys() {
        let temp = tempdir().unwrap();
        let path = temp.path().join("config.toml");
        let original = "important = \"keep me\"\n[presets.x]\nquery = \"ext:rs\"\nextends = []\nquerry = \"typo\"\n";
        fs::write(&path, original).unwrap();

        let err = save_config_to(&Config::default(), &path).expect_err("unknown keys");
        let message = format!("{err:#}");
        assert!(message.contains("important"), "{message}");
        assert!(message.contains("presets.x.querry"), "{message}");
        assert!(!message.contains("extends"), "aliases are known: {message}");
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            original,
            "file untouched"
        );

        fs::write(&path, "[presets.x]\nquery = \"ext:rs\"\nextends = []\n").unwrap();
        save_config_to(&Config::default(), &path).expect("only known keys");
    }

    #[cfg(unix)]
    #[test]
    fn save_keeps_the_existing_file_mode() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempdir().unwrap();
        let path = temp.path().join("config.toml");
        fs::write(&path, "[presets]\nold = \"ext:rs\"\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        save_config_to(&Config::default(), &path).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    /// The owner check compares the file's uid with the current user's, and an unknown
    /// current user rejects nothing (fifth-pass audit: the check had no test).
    #[cfg(unix)]
    #[test]
    fn owner_check_compares_uids() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempdir().unwrap();
        let path = dir.path().join("f");
        fs::write(&path, "x").unwrap();
        let metadata = fs::metadata(&path).unwrap();
        assert!(owned_by(&metadata, Some(metadata.uid())));
        assert!(!owned_by(&metadata, Some(metadata.uid().wrapping_add(1))));
        assert!(owned_by(&metadata, None));
    }

    /// `current_uid` (derived without libc) must agree with the owner of a file this process
    /// just created; otherwise every local config would be ignored as foreign.
    #[cfg(unix)]
    #[test]
    fn current_uid_is_the_owner_of_new_files() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempdir().unwrap();
        let path = dir.path().join("mine");
        fs::write(&path, "x").unwrap();
        assert_eq!(current_uid(), Some(fs::metadata(&path).unwrap().uid()));
        assert!(owned_by_current_user(&fs::metadata(&path).unwrap()));
    }

    /// An absent candidate is `Missing`; any other metadata failure is an error, not silently
    /// treated as absent.
    #[cfg(unix)]
    #[test]
    fn absent_candidates_are_missing_and_other_failures_are_errors() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        assert!(matches!(
            check_candidate(&dir.path().join(LOCAL_CONFIG_FILE_NAME), ConfigScope::Local),
            Ok(CandidateCheck::Missing)
        ));
        // A file below a non-directory fails with ENOTDIR, not NotFound.
        let file = dir.path().join("plain");
        fs::write(&file, "x").unwrap();
        assert!(check_candidate(&file.join(LOCAL_CONFIG_FILE_NAME), ConfigScope::Local).is_err());
        let locked = dir.path().join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let denied = check_candidate(&locked.join(LOCAL_CONFIG_FILE_NAME), ConfigScope::Local);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        // Running as root bypasses permissions; the ENOTDIR case above still covers the guard.
        if current_uid() != Some(0) {
            assert!(denied.is_err(), "{:?}", denied.map(|_| ()));
        }
    }

    /// A FIFO swapped in after the candidate check must be rejected by the read itself
    /// without blocking (the old check-after-open blocked inside `open`).
    #[cfg(unix)]
    #[test]
    fn reading_a_fifo_config_fails_without_blocking() {
        let dir = tempdir().unwrap();
        let fifo = dir.path().join(LOCAL_CONFIG_FILE_NAME);
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let (tx, rx) = std::sync::mpsc::channel();
        let _reader = std::thread::spawn(move || {
            let _sent = tx.send(read_bounded_config(&fifo, ConfigScope::Local).is_err());
        });
        let rejected = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("reading a FIFO config blocked");
        assert!(rejected);
    }

    /// The read re-checks the no-symlink rule for local files: a symlink swapped in after the
    /// check is rejected even though it points at a regular file.
    #[cfg(unix)]
    #[test]
    fn reading_a_local_config_rejects_a_symlink() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("elsewhere.toml");
        fs::write(&target, "[presets]\nx = \"ext:rs\"\n").unwrap();
        let link = dir.path().join(LOCAL_CONFIG_FILE_NAME);
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(read_bounded_config(&link, ConfigScope::Local).is_err());
        assert!(read_bounded_config(&link, ConfigScope::Global).is_ok());
    }
}
