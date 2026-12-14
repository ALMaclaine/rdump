//! The `pack` tool: a search rendered as one prompt-ready document.
//!
//! A pack is one document, not a page of items, so it is its own tool rather than a
//! `search` output mode: its text is the tool's text content, and its structured content
//! is a [`PackResponse`] summary. Every `search` bound applies: allowed roots, field
//! bounds, the default and maximum execution budgets, the search permit, cancellation,
//! and typed errors.
//!
//! A pack is cut to its limits (`max_results` documents, `max_total_bytes` and
//! `max_total_tokens` for the whole pack, at most [`SERVER_MAX_PACK_BYTES`]) and each
//! document body to `max_bytes_per_file`. The rest is reached with `continuation_token`:
//! continuation is stateless (no session is cached), so the next call runs the search
//! again and packs the results after the previous pack's. The token names the offset and
//! a fingerprint of the request, so it is refused with different arguments. Each pack's
//! tree covers its own files.

use crate::search::build_search_request;
use crate::types::{
    PackArgs, PackContentOption, PackResponse, PackStyleOption, PackTreeOption, SearchArgs,
};
use rdump::pack::{PackOutput, PackRequest};
use turbomcp::prelude::{McpError, McpResult};

/// Largest inline `instructions` text.
pub const MAX_INSTRUCTIONS_BYTES: usize = 64 * 1024;

/// Ceiling on a pack's `max_total_bytes`. Half the 10 MiB stdio message limit, so the pack
/// still fits after JSON escaping (which at most doubles XML or Markdown text once XML 1.0's
/// forbidden characters are replaced) and next to its structured summary.
pub const SERVER_MAX_PACK_BYTES: usize = 4 * 1024 * 1024;

/// Prefix of pack continuation tokens.
const TOKEN_PREFIX: &str = "rdump-pack:v1";

/// A pack request built from `pack` arguments, with its continuation fingerprint.
#[derive(Debug, Clone)]
pub struct BuiltPack {
    /// The library request.
    pub request: PackRequest,
    /// Fingerprint of the arguments without `offset` and `continuation_token`.
    pub fingerprint: u64,
    /// Most warnings reported in the response (`limits.max_errors`).
    pub max_warnings: usize,
}

/// Converts `pack` arguments into a library [`PackRequest`]: the search part goes through
/// the `search` tool's request builder (field bounds, allowed roots, execution budget),
/// then the pack's own fields are bounded.
///
/// # Errors
/// `invalid_request` for out-of-bound fields, a root outside the allowed roots, a missing
/// query, oversized instructions, both `offset` and `continuation_token`, or a token from
/// another request.
pub fn build_pack_request(args: PackArgs) -> McpResult<BuiltPack> {
    if args
        .instructions
        .as_ref()
        .is_some_and(|text| text.len() > MAX_INSTRUCTIONS_BYTES)
    {
        return Err(McpError::invalid_request(format!(
            "instructions exceed the maximum of {MAX_INSTRUCTIONS_BYTES} bytes"
        )));
    }
    if args
        .diff_base
        .as_ref()
        .is_some_and(|base| base.len() > crate::search::MAX_TOKEN_BYTES)
    {
        return Err(McpError::invalid_request(format!(
            "diff_base exceeds the maximum of {} bytes",
            crate::search::MAX_TOKEN_BYTES
        )));
    }
    if args.offset.is_some() && args.continuation_token.is_some() {
        return Err(McpError::invalid_request(
            "give offset or continuation_token, not both",
        ));
    }
    let fingerprint = request_fingerprint(&args);
    let offset = match args.continuation_token.as_deref() {
        Some(token) => parse_token(token, fingerprint)?,
        None => args.offset.unwrap_or(0),
    };
    let search = build_search_request(SearchArgs {
        query: args.query.clone(),
        root: args.root.clone(),
        presets: args.presets.clone(),
        no_ignore: args.no_ignore,
        hidden: args.hidden,
        max_depth: args.max_depth,
        sql_dialect: args.sql_dialect,
        limits: args.limits,
        error_mode: args.error_mode,
        execution_budget_ms: args.execution_budget_ms,
        semantic_budget_ms: args.semantic_budget_ms,
        language_override: args.language_override.clone(),
        semantic_match_mode: args.semantic_match_mode,
        execution_profile: args.execution_profile,
        ..SearchArgs::default()
    })?;
    let limits = rdump::request::resolve_limits(search.limits);
    let max_total_bytes = limits.max_total_bytes.min(SERVER_MAX_PACK_BYTES);
    Ok(BuiltPack {
        request: PackRequest {
            query: search.query.clone(),
            options: rdump::request::search_options_from_request(&search),
            style: match args.style.unwrap_or_default() {
                PackStyleOption::Xml => rdump::PackStyle::Xml,
                PackStyleOption::Markdown => rdump::PackStyle::Markdown,
            },
            content: match args.content.unwrap_or_default() {
                PackContentOption::Full => rdump::PackContent::Full,
                PackContentOption::Snippets => rdump::PackContent::Snippets,
                PackContentOption::Outline => rdump::PackContent::Outline,
            },
            tree: match args.tree.unwrap_or_default() {
                PackTreeOption::Matched => rdump::PackTree::Matched,
                PackTreeOption::None => rdump::PackTree::None,
            },
            outline_all: args.outline_all.unwrap_or(false),
            line_numbers: args.line_numbers.unwrap_or(false),
            context_lines: args.context_lines.unwrap_or(0),
            instructions: args.instructions,
            diff: args.diff.unwrap_or(false),
            diff_base: args.diff_base,
            remove_comments: args.remove_comments.unwrap_or(false),
            remove_empty_lines: args.remove_empty_lines.unwrap_or(false),
            offset,
            max_documents: Some(limits.max_results),
            max_body_bytes: Some(limits.max_bytes_per_file.min(max_total_bytes)),
            max_total_bytes: Some(max_total_bytes),
            max_total_tokens: (limits.max_total_tokens != usize::MAX)
                .then_some(limits.max_total_tokens),
            token_estimator: args.token_estimator,
        },
        fingerprint,
        max_warnings: limits.max_errors,
    })
}

/// The structured result for `pack`, with a continuation token when results remain.
#[must_use]
pub fn pack_response(output: &PackOutput, fingerprint: u64, max_warnings: usize) -> PackResponse {
    let summary = &output.summary;
    let warnings = output
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.level != rdump::content::DiagnosticLevel::Info)
        .take(max_warnings)
        .map(|diagnostic| match &diagnostic.path {
            Some(path) => format!("{}: {}", path.display(), diagnostic.message),
            None => diagnostic.message.clone(),
        })
        .collect();
    PackResponse {
        schema_version: rdump::contracts::SCHEMA_VERSION.to_string(),
        status: summary.status,
        truncation_reason: summary.truncation_reason.clone(),
        files: summary.files,
        files_omitted: summary.files_omitted,
        total_files: summary.total_files,
        offset: summary.offset,
        next_offset: summary.next_offset,
        continuation_token: summary
            .next_offset
            .map(|offset| format_token(offset, fingerprint)),
        bytes: summary.bytes,
        pack_bytes: summary.pack_bytes,
        estimated_tokens: summary.estimated_tokens,
        token_estimator: summary.token_estimator.clone(),
        diff_base: summary.diff_base.clone(),
        comments_kept: summary.comments_kept,
        warnings,
    }
}

fn format_token(offset: usize, fingerprint: u64) -> String {
    format!("{TOKEN_PREFIX}:{offset}:{fingerprint:016x}")
}

/// The offset `token` names, when it was issued for a request with `fingerprint`.
fn parse_token(token: &str, fingerprint: u64) -> McpResult<usize> {
    if token.len() > crate::search::MAX_TOKEN_BYTES {
        return Err(McpError::invalid_request(format!(
            "continuation_token exceeds the maximum of {} bytes",
            crate::search::MAX_TOKEN_BYTES
        )));
    }
    let invalid = || McpError::invalid_request("continuation_token is not a pack token");
    let rest = token
        .strip_prefix(TOKEN_PREFIX)
        .and_then(|rest| rest.strip_prefix(':'))
        .ok_or_else(invalid)?;
    let (offset, issued_for) = rest.split_once(':').ok_or_else(invalid)?;
    let offset: usize = offset.parse().map_err(|_bad_offset| invalid())?;
    let issued_for = u64::from_str_radix(issued_for, 16).map_err(|_bad_fingerprint| invalid())?;
    if issued_for != fingerprint {
        return Err(McpError::invalid_request(
            "continuation_token was issued for a pack with different arguments",
        ));
    }
    Ok(offset)
}

/// FNV-1a over the arguments' JSON without `offset` and `continuation_token`: stable
/// across processes and builds, so a token survives a server restart. A staleness check,
/// not tamper protection.
fn request_fingerprint(args: &PackArgs) -> u64 {
    let mut keyed = args.clone();
    keyed.offset = None;
    keyed.continuation_token = None;
    let json = serde_json::to_string(&keyed).unwrap_or_default();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in rdump::contracts::SCHEMA_VERSION
        .bytes()
        .chain([0])
        .chain(json.bytes())
    {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(query: &str) -> PackArgs {
        PackArgs {
            query: Some(query.to_string()),
            ..PackArgs::default()
        }
    }

    #[test]
    fn a_token_resumes_only_the_request_it_was_issued_for() {
        let first = build_pack_request(args("ext:rs")).expect("build");
        let token = format_token(7, first.fingerprint);
        let resumed = build_pack_request(PackArgs {
            continuation_token: Some(token.clone()),
            ..args("ext:rs")
        })
        .expect("same arguments");
        assert_eq!(resumed.request.offset, 7);
        let other = build_pack_request(PackArgs {
            continuation_token: Some(token),
            ..args("ext:py")
        })
        .expect_err("different arguments");
        assert!(other.to_string().contains("different arguments"), "{other}");
        for bad in ["", "rdump-pack:v1:x:0", "rdump-pack:v1:1", "other:1:00"] {
            assert!(
                build_pack_request(PackArgs {
                    continuation_token: Some(bad.to_string()),
                    ..args("ext:rs")
                })
                .is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn pack_limits_are_bounded_by_the_server() {
        let built = build_pack_request(PackArgs {
            limits: Some(crate::types::Limits {
                max_total_bytes: crate::types::LimitValue::Unlimited,
                max_bytes_per_file: crate::types::LimitValue::Unlimited,
                max_total_tokens: crate::types::LimitValue::Unlimited,
                ..crate::types::Limits::default()
            }),
            ..args("ext:rs")
        })
        .expect("build");
        assert_eq!(built.request.max_total_bytes, Some(SERVER_MAX_PACK_BYTES));
        assert_eq!(built.request.max_body_bytes, Some(SERVER_MAX_PACK_BYTES));
        assert_eq!(
            built.request.max_total_tokens,
            Some(crate::limits::SERVER_MAX_TOTAL_TOKENS)
        );
        let defaults = build_pack_request(args("ext:rs")).expect("build");
        assert_eq!(
            defaults.request.max_documents,
            Some(rdump::request::DEFAULT_MAX_RESULTS)
        );
        assert_eq!(
            defaults.request.max_total_bytes,
            Some(rdump::request::DEFAULT_MAX_TOTAL_BYTES)
        );
        assert_eq!(defaults.request.max_total_tokens, None);
        assert!(
            defaults.request.options.execution_budget_ms.is_some(),
            "the server's default budget applies"
        );
    }

    #[test]
    fn oversized_or_conflicting_fields_are_rejected() {
        for (what, args) in [
            (
                "instructions",
                PackArgs {
                    instructions: Some("x".repeat(MAX_INSTRUCTIONS_BYTES + 1)),
                    ..args("ext:rs")
                },
            ),
            (
                "diff_base",
                PackArgs {
                    diff_base: Some("x".repeat(crate::search::MAX_TOKEN_BYTES + 1)),
                    ..args("ext:rs")
                },
            ),
            (
                "offset and token",
                PackArgs {
                    offset: Some(1),
                    continuation_token: Some("rdump-pack:v1:1:00".to_string()),
                    ..args("ext:rs")
                },
            ),
            ("no query", PackArgs::default()),
        ] {
            assert!(build_pack_request(args).is_err(), "{what}");
        }
        assert!(
            build_pack_request(PackArgs {
                instructions: Some("x".repeat(MAX_INSTRUCTIONS_BYTES)),
                ..args("ext:rs")
            })
            .is_ok(),
            "instructions at the limit are accepted"
        );
    }
}
