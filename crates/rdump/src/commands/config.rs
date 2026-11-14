use anyhow::Result;
use serde::Serialize;
use std::io::{self, Write};

use crate::{ConfigAction, config};

#[derive(Serialize)]
struct ConfigValidationOutput {
    valid: bool,
    schema_version: u32,
    preset_count: usize,
    diagnostics: Vec<config::ConfigDiagnostic>,
}

#[derive(Serialize)]
struct ConfigDoctorOutput {
    config_path: Option<String>,
    cwd: Option<String>,
    temp_dir: String,
    schema_version: u32,
    preset_count: usize,
    diagnostics: Vec<config::ConfigDiagnostic>,
    execution_policy: DoctorExecutionPolicy,
    default_limits: rdump_contracts::Limits,
}

#[derive(Serialize)]
struct DoctorExecutionPolicy {
    max_concurrent_searches: usize,
    async_channel_capacity: usize,
    cancel_check_interval: usize,
}

/// Runs an `rdump config` subcommand, writing its report to stdout.
///
/// # Errors
/// Returns an error if the configuration cannot be loaded, validated, or serialized,
/// or if writing to stdout fails (Rust-OE CLI-1: write errors propagate to `main`).
pub fn run_config(action: ConfigAction) -> Result<()> {
    let mut out = io::stdout();
    match action {
        ConfigAction::Path => {
            if let Some(path) = config::global_config_path() {
                writeln!(out, "{}", path.display())?;
            }
        },
        ConfigAction::Show => {
            let config = config::load_config()?;
            writeln!(out, "{}", toml::to_string_pretty(&config)?)?;
        },
        ConfigAction::Validate { json } => {
            let report = config::validate_config_report()?;
            let payload = ConfigValidationOutput {
                valid: true,
                schema_version: report.merged.schema_version,
                preset_count: report.merged.presets.len(),
                diagnostics: report.diagnostics,
            };
            if json {
                writeln!(out, "{}", serde_json::to_string_pretty(&payload)?)?;
            } else {
                writeln!(out, "Valid")?;
                writeln!(out, "schema_version={}", payload.schema_version)?;
                writeln!(out, "preset_count={}", payload.preset_count)?;
                for diagnostic in payload.diagnostics {
                    writeln!(out, "warning:{} {}", diagnostic.code, diagnostic.message)?;
                }
            }
        },
        ConfigAction::Doctor { json } => {
            let report = config::load_config_report()?;
            let execution = crate::search_execution_policy();
            let payload = ConfigDoctorOutput {
                config_path: config::global_config_path().map(|path| path.display().to_string()),
                cwd: std::env::current_dir()
                    .ok()
                    .map(|path| path.display().to_string()),
                temp_dir: std::env::temp_dir().display().to_string(),
                schema_version: report.merged.schema_version,
                preset_count: report.merged.presets.len(),
                diagnostics: report.diagnostics,
                execution_policy: DoctorExecutionPolicy {
                    max_concurrent_searches: execution.max_concurrent_searches,
                    async_channel_capacity: execution.async_channel_capacity,
                    cancel_check_interval: execution.cancellation_check_interval,
                },
                default_limits: crate::request::default_limits(),
            };
            if json {
                writeln!(out, "{}", serde_json::to_string_pretty(&payload)?)?;
            } else {
                writeln!(out, "rdump doctor")?;
                writeln!(
                    out,
                    "config_path={}",
                    payload.config_path.as_deref().unwrap_or("<unavailable>")
                )?;
                writeln!(out, "schema_version={}", payload.schema_version)?;
                writeln!(out, "preset_count={}", payload.preset_count)?;
                writeln!(
                    out,
                    "cwd={}",
                    payload.cwd.as_deref().unwrap_or("<unavailable>")
                )?;
                writeln!(out, "temp_dir={}", payload.temp_dir)?;
                writeln!(
                    out,
                    "execution_policy=max_concurrent_searches:{} async_channel_capacity:{} cancel_check_interval:{}",
                    payload.execution_policy.max_concurrent_searches,
                    payload.execution_policy.async_channel_capacity,
                    payload.execution_policy.cancel_check_interval
                )?;
                writeln!(
                    out,
                    "default_limits={}",
                    serde_json::to_string(&payload.default_limits)?
                )?;
                for diagnostic in payload.diagnostics {
                    writeln!(out, "warning:{} {}", diagnostic.code, diagnostic.message)?;
                }
            }
        },
    }

    Ok(())
}
