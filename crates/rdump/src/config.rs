//! Preset configuration: discovery, bounded loading, layering, and preset resolution.
//!
//! Two layers are merged: a "global" file (see [`global_config_path`]) and the nearest
//! local `.rdump.toml` found by walking up from the search root. Local presets override
//! global presets of the same name.
//!
//! Configuration files are external input (Rust-OE INPUT-1): each file is read through a
//! byte budget of [`MAX_CONFIG_FILE_BYTES`] before TOML parsing.

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Configuration schema version written by this release and assumed for files that omit it.
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

/// Largest configuration file, in bytes, that rdump will read (1 MiB).
///
/// Larger files are rejected with an error before any TOML parsing, so a hostile or
/// accidental huge file cannot force unbounded allocation.
pub const MAX_CONFIG_FILE_BYTES: u64 = 1024 * 1024;

/// Environment variable that relocates the global configuration directory (used by tests
/// and isolated environments). The file is `$RDUMP_TEST_CONFIG_DIR/rdump/config.toml`.
const CONFIG_DIR_OVERRIDE_ENV: &str = "RDUMP_TEST_CONFIG_DIR";

fn default_config_schema_version() -> u32 {
    CONFIG_SCHEMA_VERSION
}

/// Which configuration layer a file belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigScope {
    /// The global file returned by [`global_config_path`].
    Global,
    /// The nearest `.rdump.toml` at or above the search root.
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

/// Returns the path of the "global" configuration file.
///
/// Resolution order:
/// 1. `$RDUMP_TEST_CONFIG_DIR/rdump/config.toml` when that variable is set;
/// 2. `<current directory>/.rdump/config.toml` (keeps writes repo-local instead of
///    touching host-global directories);
/// 3. `<platform config dir>/rdump/config.toml` if the current directory is unavailable.
///
/// Returns `None` only when none of these can be determined.
#[must_use]
pub fn global_config_path() -> Option<PathBuf> {
    global_config_path_from(
        env::var_os(CONFIG_DIR_OVERRIDE_ENV),
        env::current_dir().ok(),
        dirs::config_dir(),
    )
}

/// Pure resolution behind [`global_config_path`], with every input explicit so tests never
/// mutate the process environment.
fn global_config_path_from(
    override_dir: Option<OsString>,
    cwd: Option<PathBuf>,
    platform_config_dir: Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(dir) = override_dir {
        return Some(PathBuf::from(dir).join("rdump/config.toml"));
    }
    if let Some(cwd) = cwd {
        return Some(cwd.join(".rdump/config.toml"));
    }
    platform_config_dir.map(|dir| dir.join("rdump/config.toml"))
}

/// Searches for a local `.rdump.toml` in the given directory and its parents.
fn find_local_config(start_dir: &Path) -> Option<PathBuf> {
    for ancestor in start_dir.ancestors() {
        let config_path = ancestor.join(".rdump.toml");
        if config_path.exists() {
            return Some(config_path);
        }
    }
    None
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
    load_config_report_with_global(start_dir, global_config_path().as_deref())
}

/// [`load_config_report_for_dir`] with an explicit global configuration path.
fn load_config_report_with_global(
    start_dir: &Path,
    global_path: Option<&Path>,
) -> Result<ConfigReport> {
    let layers = load_layers_for_dir(start_dir, global_path)?;
    let mut merged = Config::default();
    let mut diagnostics = Vec::new();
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
    let mut clauses = Vec::new();
    let mut contributions = Vec::new();

    for name in names {
        let resolved = report
            .resolved_presets
            .get(name)
            .ok_or_else(|| anyhow!("Preset '{name}' not found"))?;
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
/// Output integrity (Rust-OE CLI-4): the TOML is written to a `config.toml.partial`
/// sibling, flushed, and renamed over the destination, so a failed write leaves the
/// previous complete file in place (and the partial file visible).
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
fn save_config_to(config: &Config, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create config directory at {parent:?}"))?;
    }

    let mut config = config.clone();
    config.schema_version = CONFIG_SCHEMA_VERSION;

    let toml_string = toml::to_string_pretty(&config)?;
    let mut partial_name = path.as_os_str().to_owned();
    partial_name.push(".partial");
    let partial = PathBuf::from(partial_name);
    {
        let mut file = fs::File::create(&partial)
            .with_context(|| format!("Failed to create partial config at {partial:?}"))?;
        file.write_all(toml_string.as_bytes())
            .with_context(|| format!("Failed to write partial config at {partial:?}"))?;
        file.sync_all()
            .with_context(|| format!("Failed to flush partial config at {partial:?}"))?;
    }
    fs::rename(&partial, path)
        .with_context(|| format!("Failed to write global config to {path:?}"))?;
    Ok(())
}

/// Reads and parses one configuration file through the [`MAX_CONFIG_FILE_BYTES`] budget.
///
/// # Errors
/// Fails if the file cannot be read, is larger than [`MAX_CONFIG_FILE_BYTES`], is not
/// UTF-8, or is not valid TOML for [`Config`].
pub fn load_config_file(path: &Path) -> Result<Config> {
    parse_config_file(path)
}

/// One loaded configuration file and where it came from.
type ConfigLayer = (Config, ConfigSource);

fn load_layers_for_dir(start_dir: &Path, global_path: Option<&Path>) -> Result<Vec<ConfigLayer>> {
    let mut layers = Vec::new();

    if let Some(path) = global_path
        .filter(|path| path.exists())
        .map(Path::to_path_buf)
    {
        layers.push((
            parse_config_file(&path)?,
            ConfigSource {
                scope: ConfigScope::Global,
                path,
            },
        ));
    }

    if let Some(path) = find_local_config(start_dir).filter(|path| path.exists()) {
        layers.push((
            parse_config_file(&path)?,
            ConfigSource {
                scope: ConfigScope::Local,
                path,
            },
        ));
    }

    Ok(layers)
}

fn parse_config_file(path: &Path) -> Result<Config> {
    let text = read_bounded_config(path)?;
    let config: Config =
        toml::from_str(&text).with_context(|| format!("Invalid TOML in {}", path.display()))?;
    Ok(config)
}

/// Reads at most [`MAX_CONFIG_FILE_BYTES`] bytes, rejecting larger files before parsing.
fn read_bounded_config(path: &Path) -> Result<String> {
    let file =
        fs::File::open(path).with_context(|| format!("Failed to read config at {path:?}"))?;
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
    let mut resolved = BTreeMap::new();
    let mut visiting = BTreeSet::new();

    for name in presets.keys() {
        let _resolved_preset = resolve_preset(name, presets, &mut visiting, &mut resolved)?;
    }

    Ok(resolved)
}

fn resolve_preset(
    name: &str,
    presets: &BTreeMap<String, LayeredPresetDefinition>,
    visiting: &mut BTreeSet<String>,
    resolved: &mut BTreeMap<String, ResolvedPreset>,
) -> Result<ResolvedPreset> {
    if let Some(cached) = resolved.get(name) {
        return Ok(cached.clone());
    }

    let Some(layered) = presets.get(name) else {
        return Err(anyhow!("Preset '{name}' not found"));
    };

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

    for include in &spec.includes {
        let child = resolve_preset(include, presets, visiting, resolved).with_context(|| {
            format!("Preset '{name}' references unknown or invalid preset '{include}'")
        })?;
        clauses.push(format!("({})", child.query));
        contributions.extend(child.contributions.clone());
    }

    if let Some(query) = spec
        .query
        .as_deref()
        .filter(|query| !query.trim().is_empty())
    {
        let _validated = crate::parser::parse_query(query)
            .with_context(|| format!("Preset '{name}' has an invalid query"))?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_find_local_config_in_parent() {
        let root = tempdir().unwrap();
        let sub = root.path().join("sub");
        fs::create_dir(&sub).unwrap();

        let config_path = root.path().join(".rdump.toml");
        let _created = fs::File::create(&config_path).unwrap();

        let found_path = find_local_config(&sub).unwrap();
        assert_eq!(
            found_path, config_path,
            "nearest ancestor config should be found"
        );
    }

    #[test]
    fn test_find_local_config_not_found() {
        let root = tempdir().unwrap();
        assert!(
            find_local_config(root.path()).is_none(),
            "no config should be found in an empty temp dir"
        );
    }

    #[test]
    fn test_global_config_path_resolution_order() {
        let override_dir = OsString::from("/override");
        let cwd = PathBuf::from("/work");
        let platform = PathBuf::from("/platform");

        assert_eq!(
            global_config_path_from(
                Some(override_dir),
                Some(cwd.clone()),
                Some(platform.clone())
            ),
            Some(PathBuf::from("/override/rdump/config.toml")),
            "override dir wins"
        );
        assert_eq!(
            global_config_path_from(None, Some(cwd), Some(platform.clone())),
            Some(PathBuf::from("/work/.rdump/config.toml")),
            "repo-local dir is preferred over the platform dir"
        );
        assert_eq!(
            global_config_path_from(None, None, Some(platform)),
            Some(PathBuf::from("/platform/rdump/config.toml")),
            "platform dir is the last fallback"
        );
        assert_eq!(
            global_config_path_from(None, None, None),
            None,
            "no inputs means no path"
        );
    }

    #[test]
    fn test_load_config_merging_and_overriding() {
        let test_dir = tempdir().unwrap();

        let fake_home_dir = test_dir.path().join("home");
        let global_config_path =
            global_config_path_from(Some(fake_home_dir.clone().into_os_string()), None, None)
                .unwrap();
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
    fn test_save_config_prefers_repo_local_dir() {
        let temp = tempdir().unwrap();
        let path =
            global_config_path_from(Some(temp.path().as_os_str().to_owned()), None, None).unwrap();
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
        let saved = parse_config_file(&path).unwrap();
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
            parse_config_file(&at_limit).is_ok(),
            "file at the limit is accepted"
        );

        // First rejected: one byte over the limit.
        accepted.push(' ');
        let over_limit = temp.path().join("over_limit.toml");
        fs::write(&over_limit, &accepted).unwrap();
        let err = parse_config_file(&over_limit).unwrap_err();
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
}
