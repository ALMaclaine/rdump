//! Choosing the language profile (including SQL dialect) for a file.

use super::{CodeAwareSettings, SqlDialect, profiles};
use crate::evaluator::FileContext;
use anyhow::Result;
use regex::Regex;
use std::sync::LazyLock;

/// A selected language profile and the key it was registered under.
pub(super) type SelectedProfile = (String, &'static profiles::LanguageProfile);

/// Pick the language profile for a file: explicit override, SQL dialect detection,
/// extension, then shebang for extensionless files.
pub(super) fn select_language_profile(
    settings: &CodeAwareSettings,
    extension: &str,
    context: &mut FileContext,
) -> Result<Option<SelectedProfile>> {
    if let Some(override_key) = settings.language_override.as_deref() {
        let override_key = override_key.to_ascii_lowercase();
        if let Some(profile) = profiles::get_profile(&override_key) {
            emit_language_debug(
                settings,
                context,
                format!("Selected semantic profile `{override_key}` via explicit override."),
            );
            return Ok(Some((override_key, profile)));
        }
        if let Some(profile) = profiles::find_canonical_language_profile(&override_key) {
            emit_language_debug(
                settings,
                context,
                format!(
                    "Selected semantic profile `{}` via canonical override `{override_key}`.",
                    profile.id
                ),
            );
            return Ok(Some((profile.id.to_string(), profile.profile)));
        }
    }

    if is_generated_non_source(context) {
        emit_language_debug(
            settings,
            context,
            "No semantic profile: a generated file that only borrows a source extension."
                .to_string(),
        );
        return Ok(None);
    }

    if extension.eq_ignore_ascii_case("sql") {
        let selected_key = select_sql_profile(settings, context)?;
        if let Some(profile) = profiles::get_profile(&selected_key) {
            emit_language_debug(
                settings,
                context,
                format!("Selected SQL semantic profile `{selected_key}` for `.sql` file."),
            );
            return Ok(Some((selected_key, profile)));
        }
        emit_language_debug(
            settings,
            context,
            "No SQL semantic profile was available after dialect selection.".to_string(),
        );
        return Ok(None);
    }

    let key = extension.to_lowercase();
    if let Some((profile_key, profile)) = profiles::profile_for_extension(&key) {
        emit_language_debug(
            settings,
            context,
            format!("Selected semantic profile `{profile_key}` from extension `.{extension}`."),
        );
        return Ok(Some((profile_key.to_string(), profile)));
    }

    if key.is_empty() {
        if is_shell_startup_file(context)
            && let Some(profile) = profiles::get_profile("sh")
        {
            emit_language_debug(
                settings,
                context,
                "Selected semantic profile `sh` for a shell startup file.".to_string(),
            );
            return Ok(Some(("sh".to_string(), profile)));
        }
        if let Some(shebang_key) = detect_shebang_profile(context)?
            && let Some(profile) = profiles::get_profile(&shebang_key)
        {
            emit_language_debug(
                settings,
                context,
                format!("Selected semantic profile `{shebang_key}` from shebang detection."),
            );
            return Ok(Some((shebang_key, profile)));
        }
        emit_language_debug(
            settings,
            context,
            "No semantic profile matched this extensionless file.".to_string(),
        );
    } else {
        emit_language_debug(
            settings,
            context,
            format!("No semantic profile matched extension `.{extension}`."),
        );
    }

    Ok(None)
}

pub(super) fn select_sql_profile(
    settings: &CodeAwareSettings,
    context: &mut FileContext,
) -> Result<String> {
    if let Some(cached) = context.sql_profile_key() {
        let cached = cached.to_string();
        emit_sql_trace(
            settings,
            context,
            format!("Reused cached SQL profile `{cached}` for this file."),
        );
        return Ok(cached);
    }

    if let Some(dialect) = &settings.sql_dialect {
        let key = dialect.key().to_string();
        context.set_sql_profile_key(&key);
        emit_sql_trace(
            settings,
            context,
            format!("Selected SQL profile `{key}` from explicit dialect override."),
        );
        return Ok(key);
    }

    let content = context.get_content()?;
    let (detected, trace) = detect_sql_dialect_with_trace(content);
    let key = detected.unwrap_or(SqlDialect::Generic).key().to_string();
    context.set_sql_profile_key(&key);
    emit_sql_trace(settings, context, trace);
    Ok(key)
}

pub(crate) fn detect_sql_dialect(content: &str) -> Option<SqlDialect> {
    detect_sql_dialect_with_trace(content).0
}

pub(crate) fn detect_sql_dialect_with_trace(content: &str) -> (Option<SqlDialect>, String) {
    if MYSQL_DELIMITER_RE.is_match(content) {
        return (
            Some(SqlDialect::Mysql),
            "Detected `sqlmysql` because the file contains a `DELIMITER //` directive.".to_string(),
        );
    }
    if SQLITE_BEGIN_ATOMIC_RE.is_match(content) {
        return (
            Some(SqlDialect::Sqlite),
            "Detected `sqlsqlite` because the file contains `BEGIN ATOMIC`.".to_string(),
        );
    }
    if POSTGRES_RETURNS_TABLE_RE.is_match(content) || POSTGRES_PLPGSQL_RE.is_match(content) {
        return (
            Some(SqlDialect::Postgres),
            "Detected `sqlpostgres` because the file contains PostgreSQL-specific `RETURNS TABLE` or `LANGUAGE plpgsql` syntax."
                .to_string(),
        );
    }
    // Weaker markers, after the ones above. Most real migrations have none of those (a pass
    // over 432 real files detected 6), so `--sql-strict` skipped nearly every file.
    for (dialect, marker, pattern) in DIALECT_MARKERS.iter() {
        if pattern.is_match(content) {
            return (
                Some(*dialect),
                format!(
                    "Detected `{}` because the file contains {marker}.",
                    match dialect {
                        SqlDialect::Mysql => "sqlmysql",
                        SqlDialect::Sqlite => "sqlsqlite",
                        SqlDialect::Postgres => "sqlpostgres",
                        SqlDialect::Generic => "sqlgeneric",
                    }
                ),
            );
        }
    }
    (
        None,
        "No dialect-specific SQL heuristic matched; falling back to `sqlgeneric`.".to_string(),
    )
}

fn detect_shebang_profile(context: &mut FileContext) -> Result<Option<String>> {
    let first_line = context.get_content()?.lines().next().unwrap_or("");
    Ok(shebang_profile_key(first_line).map(str::to_string))
}

/// The profile key for a `#!` line, judged by the interpreter's name alone: `/bin/bash`,
/// `/usr/bin/env -S python3 -u` and `/opt/py3.12/bin/python3.12` all name their interpreter,
/// while a directory such as `/home/shared/bin/python` says nothing about the language.
fn shebang_profile_key(first_line: &str) -> Option<&'static str> {
    // Some editors write a UTF-8 byte-order mark before `#!`; the language is still clear.
    let command = first_line
        .trim_start_matches('\u{feff}')
        .strip_prefix("#!")?;
    let mut words = command.split_whitespace();
    let mut program = words.next()?;
    if program.rsplit('/').next() == Some("env") {
        // `env [-S] [-i] [NAME=value]... program`
        program = words.find(|word| !word.starts_with('-') && !word.contains('='))?;
    }
    if matches!(program.rsplit('/').next(), Some("npx" | "bunx" | "pnpx")) {
        // Package runners: `npx [--yes] tsx` names its interpreter next.
        program = words.find(|word| !word.starts_with('-'))?;
    }
    let name = program.rsplit('/').next()?.to_ascii_lowercase();
    // `python3.12`, `lua5.4`, `php8`: drop the version suffix.
    let name = name.trim_end_matches(|ch: char| ch.is_ascii_digit() || ch == '.');
    match name {
        "sh" | "bash" | "dash" | "ash" => Some("sh"),
        "python" | "pypy" => Some("py"),
        // TypeScript runners; the TypeScript grammar also reads their plain JavaScript.
        "deno" | "bun" | "ts-node" | "tsx" => Some("ts"),
        "node" | "nodejs" => Some("js"),
        "ruby" => Some("rb"),
        "php" => Some("php"),
        "lua" | "luajit" => Some("lua"),
        _ => None,
    }
}

/// Bash startup files, which carry neither an extension nor a shebang.
/// Generated files whose extension names a language they are not written in. CMake writes a
/// `compiler_depend.ts` timestamp file (a `#` comment line) into every target's build
/// directory; parsing it as TypeScript is all errors and reports a degraded parse for each one.
const GENERATED_NON_SOURCE_NAMES: &[&str] = &["compiler_depend.ts"];

fn is_generated_non_source(context: &FileContext) -> bool {
    context
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| GENERATED_NON_SOURCE_NAMES.contains(&name))
}

fn is_shell_startup_file(context: &FileContext) -> bool {
    matches!(
        context.path.file_name().and_then(|name| name.to_str()),
        Some(".bashrc" | ".bash_profile" | ".bash_login" | ".bash_logout" | ".profile")
    )
}

fn emit_language_debug(settings: &CodeAwareSettings, context: &mut FileContext, message: String) {
    if settings.language_debug {
        context.push_diagnostic(crate::SearchDiagnostic::language_selection(
            context.path.clone(),
            message,
        ));
    }
}

fn emit_sql_trace(settings: &CodeAwareSettings, context: &mut FileContext, message: String) {
    if settings.sql_trace {
        context.push_diagnostic(crate::SearchDiagnostic::sql_dialect_trace(
            context.path.clone(),
            message,
        ));
    }
}

#[expect(
    clippy::unwrap_used,
    reason = "literal pattern; compiled by the SQL dialect detection tests"
)]
static MYSQL_DELIMITER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("(?i)delimiter\\s+//").unwrap());
#[expect(
    clippy::unwrap_used,
    reason = "literal pattern; compiled by the SQL dialect detection tests"
)]
static SQLITE_BEGIN_ATOMIC_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("(?i)begin\\s+atomic").unwrap());
#[expect(
    clippy::unwrap_used,
    reason = "literal pattern; compiled by the SQL dialect detection tests"
)]
static POSTGRES_RETURNS_TABLE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("(?i)returns\\s+table").unwrap());
#[expect(
    clippy::unwrap_used,
    reason = "literal pattern; compiled by the SQL dialect detection tests"
)]
static POSTGRES_PLPGSQL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("(?i)language\\s+plpgsql").unwrap());

/// A dialect marker: the dialect, a description for the trace, and its pattern.
type DialectMarker = (SqlDialect, &'static str, Regex);

/// Dialect markers tried in order after the strong ones: `(dialect, description, pattern)`.
/// Each is syntax only that dialect accepts. Type names count only as types, not as calls
/// (SQLite has a `jsonb()` function).
#[expect(
    clippy::unwrap_used,
    reason = "literal patterns; compiled by the SQL dialect detection tests"
)]
static DIALECT_MARKERS: LazyLock<Vec<DialectMarker>> = LazyLock::new(|| {
    [
        (
            SqlDialect::Mysql,
            "MySQL `AUTO_INCREMENT`",
            r"(?i)\bauto_increment\b",
        ),
        (
            SqlDialect::Mysql,
            "a MySQL `ENGINE=` table option",
            r"(?i)\bengine\s*=",
        ),
        (
            SqlDialect::Sqlite,
            "SQLite `AUTOINCREMENT`",
            r"(?i)\bautoincrement\b",
        ),
        (
            SqlDialect::Sqlite,
            "a SQLite `PRAGMA`",
            r"(?im)^\s*pragma\s+\w",
        ),
        (
            SqlDialect::Sqlite,
            "SQLite `WITHOUT ROWID`",
            r"(?i)\bwithout\s+rowid\b",
        ),
        (
            SqlDialect::Postgres,
            "a PostgreSQL `$$` dollar-quoted body",
            r"\$\$",
        ),
        (
            SqlDialect::Postgres,
            "a PostgreSQL-only type (`JSONB`, `TIMESTAMPTZ`, `BIGSERIAL`, `BYTEA`)",
            r"(?i)\b(jsonb|timestamptz|bigserial|bytea)\b\s*([^\s(]|$)",
        ),
        (
            SqlDialect::Postgres,
            "PostgreSQL `CREATE EXTENSION`",
            r"(?i)\bcreate\s+extension\b",
        ),
    ]
    .into_iter()
    .map(|(dialect, marker, pattern)| (dialect, marker, Regex::new(pattern).unwrap()))
    .collect()
});

#[cfg(test)]
mod tests {
    use super::shebang_profile_key;

    #[test]
    fn shebangs_are_judged_by_the_interpreter_name() {
        for (line, key) in [
            ("#!/bin/bash", Some("sh")),
            ("#!/bin/sh -e", Some("sh")),
            ("#!/usr/bin/env sh", Some("sh")),
            ("#!/usr/bin/env bash", Some("sh")),
            ("#!/bin/dash", Some("sh")),
            ("#!/usr/bin/env -S python3 -u", Some("py")),
            ("#!/opt/py3.12/bin/python3.12", Some("py")),
            ("#!/home/shared/venv/bin/python", Some("py")),
            ("#!/usr/bin/env LANG=C node", Some("js")),
            ("#!/usr/bin/env -S deno run", Some("ts")),
            ("#!/usr/bin/ruby", Some("rb")),
            ("#!/usr/bin/env php8", Some("php")),
            ("#!/usr/bin/lua5.4", Some("lua")),
            ("#!/usr/bin/env zsh", None),
            ("#!/usr/bin/shellcheck", None),
            ("\u{feff}#!/bin/bash", Some("sh")),
            ("#!", None),
            ("# not a shebang", None),
        ] {
            assert_eq!(shebang_profile_key(line), key, "{line}");
        }
    }
}
