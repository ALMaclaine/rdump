//! Check that every Rust version pin agrees with `rust-toolchain.toml`.
//!
//! The stable pin appears in `rust-toolchain.toml` (source of truth), the workspace
//! `rust-version`, and the CI workflows (`RUSTUP_TOOLCHAIN` and `toolchain:` inputs, which
//! override the toolchain file). The dated nightly appears in `tooling/tools.json` and the
//! workflows. A bump that misses one copy would leave CI on a different compiler without
//! failing, so this check rejects any disagreement. Tool installs in the workflows
//! (`tool: PACKAGE@VERSION`) must likewise equal the versions in `tooling/tools.json`.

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
    let tools = tool_versions(&catalog)?;
    problems.extend(check_workflows(root, channel, &nightly, &tools)?);
    Ok(problems)
}

/// `(package, version)` of every tool in `tooling/tools.json`.
type ToolPins = Vec<(String, String)>;

/// `package -> version` for every tool in `tooling/tools.json`.
///
/// # Errors
/// Returns an error when the catalog has no `tools` table or an entry lacks a string field.
fn tool_versions(catalog: &str) -> Result<ToolPins, String> {
    let value: serde_json::Value = serde_json::from_str(catalog)
        .map_err(|err| format!("tooling/tools.json is not valid JSON: {err}"))?;
    let tools = value["tools"]
        .as_object()
        .ok_or("tooling/tools.json has no `tools` table")?;
    tools
        .iter()
        .map(|(name, spec)| {
            let field = |key: &str| {
                spec[key].as_str().map(str::to_owned).ok_or(format!(
                    "tooling/tools.json tool {name} has no string `{key}`"
                ))
            };
            Ok((field("package")?, field("version")?))
        })
        .collect()
}

/// Compare every workflow `RUSTUP_TOOLCHAIN:`/`toolchain:` pin with the expected
/// stable channel or dated nightly (`stable` and other symbolic values are not pins), and every
/// `tool: PACKAGE@VERSION` install with `tooling/tools.json`: lanes that call a tool directly
/// (`cargo vet`, `cargo semver-checks`, `cargo fuzz`) would otherwise run a version the
/// catalog and `cargo xtask` do not pin.
///
/// # Errors
/// Returns an error when the workflow directory or a workflow cannot be read.
fn check_workflows(
    root: &Path,
    channel: &str,
    nightly: &str,
    tools: &[(String, String)],
) -> Result<Vec<String>, String> {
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
            if let Some(install) = tool_install(line) {
                problems.extend(
                    tool_pin_problem(install, tools)
                        .map(|problem| format!("{name}:{}: {problem}", index + 1)),
                );
                continue;
            }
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

/// Why a workflow tool install disagrees with the catalog, if it does.
fn tool_pin_problem(
    (package, version): (&str, &str),
    tools: &[(String, String)],
) -> Option<String> {
    match tools.iter().find(|(known, _)| known == package) {
        Some((_, pinned)) if pinned == version => None,
        Some((_, pinned)) => Some(format!(
            "installs {package}@{version}, tooling/tools.json pins {pinned}"
        )),
        None => Some(format!(
            "installs {package}@{version}, which tooling/tools.json does not pin"
        )),
    }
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

/// The `(package, version)` of a workflow `tool: PACKAGE@VERSION` line (install-action input).
/// An unversioned `tool:` yields an empty version, which no catalog entry matches.
fn tool_install(line: &str) -> Option<(&str, &str)> {
    let rest = line.trim().trim_start_matches("- ").strip_prefix("tool:")?;
    let value = rest
        .split('#')
        .next()?
        .trim()
        .trim_matches('"')
        .trim_matches('\'');
    if value.is_empty() {
        return None;
    }
    Some(value.split_once('@').unwrap_or((value, "")))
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
    use super::{is_version, pin_value, toml_string, tool_install};

    #[test]
    fn tool_install_lines_are_recognized() {
        assert_eq!(
            tool_install("          tool: cargo-vet@0.10.2"),
            Some(("cargo-vet", "0.10.2"))
        );
        assert_eq!(
            tool_install("  tool: \"cargo-deny@0.19.8\" # pinned"),
            Some(("cargo-deny", "0.19.8"))
        );
        assert_eq!(tool_install("  tool: cargo-fuzz"), Some(("cargo-fuzz", "")));
        assert_eq!(tool_install("  toolchain: 1.98.1"), None);
    }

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
