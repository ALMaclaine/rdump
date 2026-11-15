//! Check that every Rust version pin agrees with `rust-toolchain.toml`.
//!
//! The stable pin appears in `rust-toolchain.toml` (source of truth), the workspace
//! `rust-version`, and the CI workflows (`RUSTUP_TOOLCHAIN` and `toolchain:` inputs, which
//! override the toolchain file). The dated nightly appears in `tooling/tools.json` and the
//! workflows. A bump that misses one copy would leave CI on a different compiler without
//! failing, so this check rejects any disagreement.

use std::fs;
use std::path::Path;

/// Verify every pin against the toolchain file and the tool catalog.
///
/// # Errors
/// Returns an error after printing every disagreement found.
pub fn check(root: &Path) -> Result<(), ()> {
    eprintln!(">> toolchain-pins (Rust version pins agree with rust-toolchain.toml)");
    let problems = match collect_problems(root) {
        Ok(problems) => problems,
        Err(err) => vec![err],
    };
    if problems.is_empty() {
        return Ok(());
    }
    for problem in &problems {
        eprintln!("toolchain-pins: {problem}");
    }
    Err(())
}

/// Gather every pin that disagrees with its source of truth.
///
/// # Errors
/// Returns an error when a required file cannot be read or has no pin.
fn collect_problems(root: &Path) -> Result<Vec<String>, String> {
    let toolchain = read(root, "rust-toolchain.toml")?;
    let channel = toml_string(&toolchain, "channel")
        .ok_or("rust-toolchain.toml has no `channel = \"...\"`")?;
    let catalog = read(root, "tooling/tools.json")?;
    let nightly = serde_json::from_str::<serde_json::Value>(&catalog)
        .map_err(|err| format!("tooling/tools.json is not valid JSON: {err}"))?["nightly"]
        .as_str()
        .map(str::to_owned)
        .ok_or("tooling/tools.json has no string `nightly`")?;

    let mut problems = Vec::new();
    let manifest = read(root, "Cargo.toml")?;
    match toml_string(&manifest, "rust-version") {
        Some(version) if version == channel => {},
        Some(version) => problems.push(format!(
            "Cargo.toml rust-version {version} differs from rust-toolchain.toml {channel}"
        )),
        None => problems.push("Cargo.toml has no workspace rust-version".to_owned()),
    }
    if let Some(msrv) = toml_string(&read(root, "clippy.toml")?, "msrv") {
        problems.push(format!(
            "clippy.toml sets msrv = {msrv}; remove it (clippy reads rust-version)"
        ));
    }
    problems.extend(check_workflows(root, channel, &nightly)?);
    Ok(problems)
}

/// Compare every workflow `RUSTUP_TOOLCHAIN:`/`toolchain:` pin with the expected
/// stable channel or dated nightly. `stable` and other symbolic values are not pins.
///
/// # Errors
/// Returns an error when the workflow directory or a workflow cannot be read.
fn check_workflows(root: &Path, channel: &str, nightly: &str) -> Result<Vec<String>, String> {
    let mut problems = Vec::new();
    let workflows = root.join(".github/workflows");
    let mut entries: Vec<_> = fs::read_dir(&workflows)
        .map_err(|err| format!("cannot read {}: {err}", workflows.display()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|ext| ext == "yml" || ext == "yaml")
        })
        .collect();
    entries.sort();
    for path in entries {
        let text = fs::read_to_string(&path)
            .map_err(|err| format!("cannot read {}: {err}", path.display()))?;
        let name = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .display()
            .to_string();
        for (index, line) in text.lines().enumerate() {
            let Some(value) = pin_value(line) else {
                continue;
            };
            let expected = if value.starts_with("nightly") {
                nightly
            } else if is_version(value) {
                channel
            } else {
                continue;
            };
            if value != expected {
                problems.push(format!(
                    "{name}:{}: toolchain {value} differs from {expected}",
                    index + 1
                ));
            }
        }
    }
    Ok(problems)
}

/// Read a workspace file.
///
/// # Errors
/// Returns the I/O error as a message.
fn read(root: &Path, relative: &str) -> Result<String, String> {
    fs::read_to_string(root.join(relative)).map_err(|err| format!("cannot read {relative}: {err}"))
}

/// The quoted value of the first top-level-looking `key = "value"` line.
fn toml_string<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().map(str::trim).find_map(|line| {
        let rest = line.strip_prefix(key)?.trim_start().strip_prefix('=')?;
        let value = rest.trim().strip_prefix('"')?;
        value.split('"').next()
    })
}

/// The value of a workflow `RUSTUP_TOOLCHAIN:` or `toolchain:` line, unquoted.
fn pin_value(line: &str) -> Option<&str> {
    let line = line.trim().trim_start_matches("- ");
    let rest = line
        .strip_prefix("RUSTUP_TOOLCHAIN:")
        .or_else(|| line.strip_prefix("toolchain:"))?;
    let value = rest
        .split('#')
        .next()?
        .trim()
        .trim_matches('"')
        .trim_matches('\'');
    (!value.is_empty()).then_some(value)
}

/// Whether `value` is a numeric Rust version such as `1.98.1`.
fn is_version(value: &str) -> bool {
    !value.is_empty()
        && value.split('.').count() >= 2
        && value
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

#[cfg(test)]
#[expect(clippy::missing_panics_doc, reason = "test assertions")]
mod tests {
    use super::{is_version, pin_value, toml_string};

    #[test]
    fn workflow_pin_lines_are_recognized() {
        assert_eq!(pin_value("  RUSTUP_TOOLCHAIN: \"1.98.1\""), Some("1.98.1"));
        assert_eq!(pin_value("          toolchain: stable"), Some("stable"));
        assert_eq!(
            pin_value("      toolchain: nightly-2026-10-19 # dated"),
            Some("nightly-2026-10-19")
        );
        assert_eq!(pin_value("  tool: cargo-deny@0.19.8"), None);
    }

    #[test]
    fn versions_and_toml_strings_parse() {
        assert!(is_version("1.98.1"));
        assert!(!is_version("stable"));
        assert!(!is_version("nightly-2026-10-19"));
        assert_eq!(
            toml_string("[toolchain]\nchannel = \"1.98.1\"\n", "channel"),
            Some("1.98.1")
        );
    }
}
