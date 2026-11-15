use crate::PresetAction;
use crate::config::{self, Config, PresetDefinition};
use crate::formatter::escape_human_text;
use anyhow::{Result, anyhow};
use std::io::{self, Write};

/// Runs an `rdump preset` subcommand: lists resolved presets or adds/removes a preset
/// in the global configuration file.
///
/// # Errors
/// Returns an error if the configuration path cannot be determined, the config file
/// cannot be read, parsed, or saved, a preset to remove does not exist, or writing
/// to stdout fails.
pub fn run_preset(action: PresetAction) -> Result<()> {
    let mut out = io::stdout();
    match action {
        PresetAction::List => {
            let report = config::load_config_report()?;
            if report.resolved_presets.is_empty() {
                writeln!(out, "No presets found.")?;
            } else {
                writeln!(out, "Available presets:")?;
                let max_len = report
                    .resolved_presets
                    .keys()
                    .map(|key| key.len())
                    .max()
                    .unwrap_or(0);
                // Preset text can come from a repository's `.rdump.toml`: escape terminal
                // control characters (Rust-OE INPUT-2).
                let esc = |text: &str| escape_human_text(text);
                for (name, preset) in report.resolved_presets {
                    writeln!(out, "  {:<max_len$} : {}", esc(&name), esc(&preset.query))?;
                    if let Some(description) = preset.description {
                        writeln!(out, "    description: {}", esc(&description))?;
                    }
                    if !preset.tags.is_empty() {
                        writeln!(out, "    tags: {}", esc(&preset.tags.join(", ")))?;
                    }
                    if !preset.examples.is_empty() {
                        writeln!(out, "    examples: {}", esc(&preset.examples.join(" | ")))?;
                    }
                    if !preset.includes.is_empty() {
                        writeln!(out, "    includes: {}", esc(&preset.includes.join(", ")))?;
                    }
                }
            }
        },
        PresetAction::Add { name, query } => {
            let path = config::global_config_path()
                .ok_or_else(|| anyhow!("Could not determine global config path"))?;

            // Rust-OE INPUT-1: config reads are byte-bounded before parsing.
            let mut config = if path.exists() {
                config::load_config_file(&path)?
            } else {
                Config::default()
            };

            writeln!(out, "Adding/updating preset '{name}'...")?;
            let _replaced = config.presets.insert(name, PresetDefinition::Query(query));
            let saved = config::save_config_at(&config)?;
            writeln!(out, "Successfully saved config to {saved:?}")?;
        },
        PresetAction::Remove { name } => {
            let path = config::global_config_path()
                .ok_or_else(|| anyhow!("Could not determine global config path"))?;

            if !path.exists() {
                return Err(not_found(anyhow!(
                    "Global config file does not exist. No presets to remove."
                )));
            }

            let mut config: Config = config::load_config_file(&path)?;

            if config.presets.remove(&name).is_some() {
                writeln!(out, "Removing preset '{name}'...")?;
                let saved = config::save_config_at(&config)?;
                writeln!(out, "Successfully saved config to {saved:?}")?;
            } else {
                return Err(not_found(anyhow!(
                    "Preset '{}' not found in global config.",
                    escape_human_text(&name)
                )));
            }
        },
    }
    Ok(())
}

/// Removing a preset that does not exist is invalid input (exit 2), as `search -p` treats an
/// undefined preset (Rust-OE CLI-2).
fn not_found(err: anyhow::Error) -> anyhow::Error {
    crate::request::classify_as(rdump_contracts::ErrorCode::InvalidRequest, err)
}
