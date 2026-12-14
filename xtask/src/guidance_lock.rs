//! Offline integrity check for adopted Rust-OE guidance.
//!
//! `rust-oe check` needs the private source repository and the `rust-oe` binary, so it cannot
//! run in GitHub CI. This check needs neither: it recomputes the SHA-256 of every managed file
//! recorded in `rust-oe.lock.json`, rejects unrecorded files under the managed directory, checks
//! the managed `AGENTS.md` block, and requires every bundle revision to match `rust-oe.toml`.
//! It does not detect an upstream revision change or recompute the config fingerprint; run
//! `cargo xtask guidance` for the full check.

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

type JsonObject = Map<String, Value>;

const LOCK: &str = "rust-oe.lock.json";
const CONFIG: &str = "rust-oe.toml";
const AGENT_START: &str = "<!-- rust-oe:start -->";
const AGENT_END: &str = "<!-- rust-oe:end -->";
const DEFAULT_AGENT_PATH: &str = "AGENTS.md";

/// Verify managed guidance against the committed lock.
///
/// # Errors
/// Returns an error after printing every mismatch found.
pub fn check(root: &Path) -> Result<(), ()> {
    eprintln!(">> guidance-lock (offline Rust-OE integrity check)");
    let problems = match collect_problems(root) {
        Ok(problems) => problems,
        Err(err) => vec![err],
    };
    if problems.is_empty() {
        return Ok(());
    }
    for problem in &problems {
        eprintln!("guidance-lock: {problem}");
    }
    eprintln!(
        "guidance-lock failed: run `rust-oe sync` (or restore the managed files) and commit the result"
    );
    Err(())
}

/// Gather every mismatch between the managed files and the lock.
///
/// # Errors
/// Returns an error when the lock or config cannot be read or is malformed.
fn collect_problems(root: &Path) -> Result<Vec<String>, String> {
    let lock: Value = serde_json::from_slice(&read(&root.join(LOCK))?)
        .map_err(|err| format!("{LOCK} is not valid JSON: {err}"))?;
    let config = String::from_utf8(read(&root.join(CONFIG))?)
        .map_err(|_| format!("{CONFIG} is not UTF-8"))?;

    let directory = str_field(&lock, "directory")?;
    if directory.is_empty() || directory.contains("..") || Path::new(directory).is_absolute() {
        return Err(format!(
            "{LOCK} directory {directory:?} is not a relative managed path"
        ));
    }
    let files = object_field(&lock, "files")?;

    let mut problems = check_files(&root.join(directory), directory, files)?;
    match lock.get("agent") {
        Some(agent) => problems.extend(check_agent_block(root, agent)?),
        // Without an `agent` entry the managed AGENTS.md block would go unchecked.
        None if fs::read_to_string(root.join(DEFAULT_AGENT_PATH))
            .is_ok_and(|text| text.contains(AGENT_START)) =>
        {
            problems.push(format!(
                "{DEFAULT_AGENT_PATH} has a managed block but {LOCK} has no `agent` entry"
            ));
        },
        None => {},
    }
    let revision =
        config_revision(&config).ok_or_else(|| format!("{CONFIG} has no [source] revision"))?;
    for (name, bundle) in object_field(&lock, "bundles")? {
        if str_field(bundle, "revision")? != revision {
            problems.push(format!(
                "bundle {name} is locked at a revision other than {CONFIG}'s"
            ));
        }
    }
    Ok(problems)
}

/// Compare each recorded file's digest and reject unrecorded files.
///
/// # Errors
/// Returns an error when a lock entry is malformed or the directory cannot be walked.
fn check_files(managed: &Path, directory: &str, files: &JsonObject) -> Result<Vec<String>, String> {
    let mut problems = Vec::new();
    for (relative, expected) in files {
        let expected = expected
            .as_str()
            .ok_or_else(|| format!("{LOCK} files.{relative} is not a string"))?;
        if relative.contains("..") || Path::new(relative).is_absolute() {
            problems.push(format!(
                "lock entry {relative:?} escapes the managed directory"
            ));
            continue;
        }
        match fs::read(managed.join(relative)) {
            Ok(bytes) if sha256(&bytes) == expected => {},
            Ok(_) => problems.push(format!("{directory}/{relative} differs from the lock")),
            Err(err) => problems.push(format!("{directory}/{relative} unreadable: {err}")),
        }
    }

    let recorded: BTreeSet<&str> = files.keys().map(String::as_str).collect();
    for path in walk(managed).map_err(|err| format!("cannot walk {directory}: {err}"))? {
        let relative = path
            .strip_prefix(managed)
            .map_err(|err| err.to_string())?
            .to_string_lossy()
            .replace('\\', "/");
        if !recorded.contains(relative.as_str()) {
            problems.push(format!(
                "{directory}/{relative} is not recorded in the lock"
            ));
        }
    }
    Ok(problems)
}

/// Compare the managed `AGENTS.md` block with its recorded digest.
///
/// # Errors
/// Returns an error when the lock entry is malformed or the file cannot be read.
fn check_agent_block(root: &Path, agent: &Value) -> Result<Option<String>, String> {
    let path = str_field(agent, "path")?;
    let expected = str_field(agent, "sha256")?;
    let text =
        String::from_utf8(read(&root.join(path))?).map_err(|_| format!("{path} is not UTF-8"))?;
    if text.matches(AGENT_START).count() > 1 || text.matches(AGENT_END).count() > 1 {
        return Ok(Some(format!(
            "{path} has more than one managed block; keep exactly one"
        )));
    }
    Ok(match managed_block(&text) {
        Some(block) if sha256(block.as_bytes()) == expected => None,
        Some(_) => Some(format!("{path} managed block differs from the lock")),
        None => Some(format!("{path} has no complete managed block")),
    })
}

/// Read a file.
///
/// # Errors
/// Returns the I/O error as a message.
fn read(path: &Path) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|err| format!("cannot read {}: {err}", path.display()))
}

/// A required string field of a lock object.
///
/// # Errors
/// Returns an error when the field is missing or not a string.
fn str_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{LOCK} is missing string field {key:?}"))
}

/// A required object field of the lock.
///
/// # Errors
/// Returns an error when the field is missing or not an object.
fn object_field<'a>(value: &'a Value, key: &str) -> Result<&'a JsonObject, String> {
    value
        .get(key)
        .and_then(Value::as_object)
        .ok_or_else(|| format!("{LOCK} has no {key} table"))
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// The managed block from its start marker through its end marker, without a trailing newline.
fn managed_block(text: &str) -> Option<&str> {
    let start = text.find(AGENT_START)?;
    let end = start + text[start..].find(AGENT_END)? + AGENT_END.len();
    Some(&text[start..end])
}

/// The `revision` value inside the `[source]` table.
fn config_revision(config: &str) -> Option<&str> {
    let mut in_source = false;
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            in_source = line == "[source]";
        } else if in_source
            && let Some(rest) = line.strip_prefix("revision")
            && let Some(value) = rest.trim_start().strip_prefix('=')
        {
            return Some(value.trim().trim_matches('"'));
        }
    }
    None
}

/// Every file below `dir`, sorted.
///
/// # Errors
/// Returns the first I/O error.
fn walk(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push(entry.path());
            } else {
                out.push(entry.path());
            }
        }
    }
    out.sort();
    Ok(out)
}

#[cfg(test)]
#[expect(clippy::missing_panics_doc, reason = "test assertions")]
mod tests {
    use super::{config_revision, managed_block};

    #[test]
    fn managed_block_excludes_surrounding_text() {
        let text = "intro\n<!-- rust-oe:start -->\nbody\n<!-- rust-oe:end -->\ntail\n";
        assert_eq!(
            managed_block(text),
            Some("<!-- rust-oe:start -->\nbody\n<!-- rust-oe:end -->")
        );
        assert_eq!(managed_block("<!-- rust-oe:start --> only"), None);
    }

    #[test]
    fn revision_is_read_only_from_the_source_table() {
        let config = "[other]\nrevision = \"no\"\n[source]\nrevision = \"abc\"\n";
        assert_eq!(config_revision(config), Some("abc"));
        assert_eq!(config_revision("[other]\nrevision = \"no\"\n"), None);
    }
}
