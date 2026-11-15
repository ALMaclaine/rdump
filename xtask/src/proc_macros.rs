//! Build-time execution gate for proc macros (Rust-OE DEPS).
//!
//! cargo-deny's `[bans.build]` allow-list covers build scripts only, yet a proc macro runs
//! arbitrary code on every build. This check lists the registry proc-macro crates of the
//! locked workspace graph and the fuzz graph (from `cargo metadata`, which runs no build code)
//! and requires each `name@version` to appear in `supply-chain/proc-macros.toml` with a reason.
//! Entries no longer present in either graph are rejected too, so the list stays exact.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use xshell::{Shell, cmd};

/// Allow-listed `name@version` to its recorded reason.
type AllowList = BTreeMap<String, String>;

const ALLOW_LIST: &str = "supply-chain/proc-macros.toml";
/// Manifests whose locked graphs are built in CI (the fuzz harness is not a workspace member).
const MANIFESTS: [&str; 2] = ["Cargo.toml", "fuzz/Cargo.toml"];

/// Check every registry proc macro against the allow-list.
///
/// # Errors
/// Returns an error after printing every unlisted or stale entry, or if metadata fails.
pub fn check(sh: &Shell, root: &Path) -> Result<(), ()> {
    eprintln!(">> proc-macros (registry proc macros must be allow-listed in {ALLOW_LIST})");
    let text = fs::read_to_string(root.join(ALLOW_LIST))
        .map_err(|err| eprintln!("cannot read {ALLOW_LIST}: {err}"))?;
    let allowed = parse_allow_list(&text)?;

    let mut found = BTreeSet::new();
    for manifest in MANIFESTS {
        found.extend(registry_proc_macros(sh, manifest)?);
    }

    let mut problems = Vec::new();
    for crate_id in &found {
        if !allowed.contains_key(crate_id) {
            problems.push(format!(
                "{crate_id} is a registry proc macro not listed in {ALLOW_LIST}; review it and add it with a reason"
            ));
        }
    }
    for crate_id in allowed.keys() {
        if !found.contains(crate_id) {
            problems.push(format!(
                "{crate_id} is listed in {ALLOW_LIST} but no longer in a locked graph; remove it"
            ));
        }
    }
    if problems.is_empty() {
        return Ok(());
    }
    for problem in &problems {
        eprintln!("proc-macros: {problem}");
    }
    Err(())
}

/// Registry (non-path) packages with a proc-macro target in a manifest's locked graph.
///
/// # Errors
/// Returns an error if `cargo metadata` fails or its output is malformed.
fn registry_proc_macros(sh: &Shell, manifest: &str) -> Result<BTreeSet<String>, ()> {
    let text = cmd!(
        sh,
        "cargo metadata --manifest-path {manifest} --format-version 1 --locked --all-features"
    )
    .quiet()
    .read()
    .map_err(|err| eprintln!("cargo metadata for {manifest} failed: {err}"))?;
    let metadata: serde_json::Value = serde_json::from_str(&text)
        .map_err(|err| eprintln!("invalid cargo metadata for {manifest}: {err}"))?;
    let packages = metadata["packages"]
        .as_array()
        .ok_or_else(|| eprintln!("cargo metadata for {manifest} lacks packages"))?;
    Ok(packages
        .iter()
        .filter(|package| !package["source"].is_null())
        .filter(|package| is_proc_macro(package))
        .filter_map(|package| {
            Some(format!(
                "{}@{}",
                package["name"].as_str()?,
                package["version"].as_str()?
            ))
        })
        .collect())
}

fn is_proc_macro(package: &serde_json::Value) -> bool {
    package["targets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|target| target["kind"].as_array())
        .flatten()
        .any(|kind| kind.as_str() == Some("proc-macro"))
}

/// Parse the `[allow]` table: one `"name@version" = "reason"` line per crate.
///
/// # Errors
/// Returns an error for a malformed line, an empty reason, or a duplicate entry.
fn parse_allow_list(text: &str) -> Result<AllowList, ()> {
    let mut allowed = BTreeMap::new();
    let mut in_allow = false;
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_allow = line == "[allow]";
            continue;
        }
        let parsed = in_allow.then(|| parse_entry(line)).flatten();
        let Some((crate_id, reason)) = parsed else {
            eprintln!(
                "{ALLOW_LIST}:{}: expected `\"name@version\" = \"reason\"` in [allow]",
                index + 1
            );
            return Err(());
        };
        if allowed.insert(crate_id.clone(), reason).is_some() {
            eprintln!("{ALLOW_LIST}:{}: duplicate entry {crate_id}", index + 1);
            return Err(());
        }
    }
    Ok(allowed)
}

/// One `"name@version" = "reason"` entry with a non-empty reason.
fn parse_entry(line: &str) -> Option<(String, String)> {
    let (key, value) = line.split_once('=')?;
    let key = key.trim().strip_prefix('"')?.strip_suffix('"')?;
    let reason = value.trim().strip_prefix('"')?.strip_suffix('"')?;
    let (name, version) = key.split_once('@')?;
    (!name.is_empty() && !version.is_empty() && !reason.trim().is_empty())
        .then(|| (key.to_owned(), reason.to_owned()))
}

#[cfg(test)]
#[expect(clippy::missing_panics_doc, reason = "test assertions")]
mod tests {
    use super::{parse_allow_list, parse_entry};

    #[test]
    fn entries_need_a_versioned_key_and_a_reason() {
        assert_eq!(
            parse_entry(r#""serde_derive@1.0.228" = "derives""#),
            Some(("serde_derive@1.0.228".to_owned(), "derives".to_owned()))
        );
        assert_eq!(parse_entry(r#""serde_derive" = "no version""#), None);
        assert_eq!(parse_entry(r#""serde_derive@1.0.228" = """#), None);
    }

    #[test]
    fn duplicates_and_entries_outside_allow_are_rejected() {
        let ok = "# comment\n[allow]\n\"a@1.0.0\" = \"why\"\n";
        assert_eq!(parse_allow_list(ok).map(|list| list.len()), Ok(1));
        assert!(parse_allow_list("[allow]\n\"a@1\" = \"x\"\n\"a@1\" = \"y\"\n").is_err());
        assert!(parse_allow_list("\"a@1\" = \"outside the table\"\n").is_err());
    }
}
