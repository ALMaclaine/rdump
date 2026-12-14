//! End-to-end tests of the rdump MCP server over child-process stdio.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::process::Stdio;

use anyhow::{Context, anyhow, ensure};
// Dependencies used by other targets of this package (unused_crate_dependencies is forbidden).
use rdump as _;
use rdump_contracts as _;
use rdump_mcp as _;
use schemars as _;
use serde as _;
use serde_json::{Value as JsonValue, json};
use tempfile::tempdir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::{Duration, timeout};
use turbomcp as _;
use turbomcp_client::Client;
use turbomcp_protocol::types::ResourceContent;
use turbomcp_transport::{ChildProcessConfig, ChildProcessTransport};

#[tokio::test]
async fn e2e_search_tool_over_child_process_stdio() -> anyhow::Result<()> {
    let client = initialized_client().await?;
    let dir = tempdir()?;
    let file_path = dir.path().join("hello.txt");
    fs::write(&file_path, "hello world")?;
    let tools = client.list_tools().await?;
    ensure!(
        tools.iter().any(|tool| tool.name == "search"),
        "assertion failed: tools.iter().any(|tool| tool.name == \"search\")"
    );

    let mut args = HashMap::new();
    drop(args.insert("query".to_string(), json!("contains:hello")));
    drop(args.insert(
        "root".to_string(),
        json!(dir.path().to_string_lossy().to_string()),
    ));
    drop(args.insert("output".to_string(), json!("paths")));

    let result = client.call_tool("search", Some(args), None).await?;
    ensure!(
        (result.is_error) != (Some(true)),
        "assertion failed: result.is_error != Some(true)"
    );
    ensure!(
        !result.all_text().is_empty(),
        "assertion failed: !result.all_text().is_empty()"
    );
    let value = extract_structured_content(&result)?;
    let results = value
        .get("results")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    ensure!(!results.is_empty(), "assertion failed: !results.is_empty()");

    Ok(())
}

#[tokio::test]
async fn e2e_language_tools_over_stdio() -> anyhow::Result<()> {
    let client = initialized_client().await?;

    let result = client.call_tool("list_languages", None, None).await?;
    ensure!(
        (result.is_error) != (Some(true)),
        "assertion failed: result.is_error != Some(true)"
    );
    ensure!(
        !result.all_text().is_empty(),
        "assertion failed: !result.all_text().is_empty()"
    );
    ensure!(
        result.structured_content.is_some(),
        "assertion failed: result.structured_content.is_some()"
    );

    let mut args = HashMap::new();
    drop(args.insert("language".to_string(), json!("rust")));
    let described = client
        .call_tool("describe_language", Some(args), None)
        .await?;
    ensure!(
        (described.is_error) != (Some(true)),
        "assertion failed: described.is_error != Some(true)"
    );
    ensure!(
        !described.all_text().is_empty(),
        "assertion failed: !described.all_text().is_empty()"
    );
    ensure!(
        described.structured_content.is_some(),
        "assertion failed: described.structured_content.is_some()"
    );

    Ok(())
}

#[tokio::test]
async fn e2e_reference_tools_and_resources_over_stdio() -> anyhow::Result<()> {
    let client = initialized_client().await?;

    let result = client.call_tool("rql_reference", None, None).await?;
    ensure!(
        (result.is_error) != (Some(true)),
        "assertion failed: result.is_error != Some(true)"
    );
    ensure!(
        !result.all_text().is_empty(),
        "assertion failed: !result.all_text().is_empty()"
    );
    ensure!(
        result.structured_content.is_some(),
        "assertion failed: result.structured_content.is_some()"
    );

    let sdk = client.call_tool("sdk_reference", None, None).await?;
    ensure!(
        (sdk.is_error) != (Some(true)),
        "assertion failed: sdk.is_error != Some(true)"
    );
    ensure!(
        !sdk.all_text().is_empty(),
        "assertion failed: !sdk.all_text().is_empty()"
    );
    ensure!(
        sdk.structured_content.is_some(),
        "assertion failed: sdk.structured_content.is_some()"
    );

    let resources = client.list_resources().await?;
    let uris: Vec<String> = resources.iter().map(|r| r.uri.clone()).collect();
    ensure!(
        uris.iter().any(|uri| uri == "rdump://docs/rql"),
        "assertion failed: uris.iter().any(|uri| uri == \"rdump://docs/rql\")"
    );
    ensure!(
        uris.iter().any(|uri| uri == "rdump://docs/sdk"),
        "assertion failed: uris.iter().any(|uri| uri == \"rdump://docs/sdk\")"
    );
    ensure!(
        uris.iter().any(|uri| uri == "rdump://docs/languages"),
        "assertion failed: uris.iter().any(|uri| uri == \"rdump://docs/languages\")"
    );
    ensure!(
        uris.iter().any(|uri| uri == "rdump://docs/examples"),
        "assertion failed: uris.iter().any(|uri| uri == \"rdump://docs/examples\")"
    );
    ensure!(
        uris.iter().any(|uri| uri == "rdump://docs/runtime"),
        "assertion failed: uris.iter().any(|uri| uri == \"rdump://docs/runtime\")"
    );
    ensure!(
        uris.iter().any(|uri| uri == "rdump://docs/stdio"),
        "assertion failed: uris.iter().any(|uri| uri == \"rdump://docs/stdio\")"
    );
    ensure!(
        uris.iter().any(|uri| uri == "rdump://docs/stability"),
        "assertion failed: uris.iter().any(|uri| uri == \"rdump://docs/stability\")"
    );
    ensure!(
        uris.iter().any(|uri| uri == "rdump://docs/capabilities"),
        "assertion failed: uris.iter().any(|uri| uri == \"rdump://docs/capabilities\")"
    );
    ensure!(
        uris.iter().any(|uri| uri == "rdump://docs/predicates"),
        "assertion failed: uris.iter().any(|uri| uri == \"rdump://docs/predicates\")"
    );
    ensure!(
        uris.iter().any(|uri| uri == "rdump://docs/language-matrix"),
        "assertion failed: uris.iter().any(|uri| uri == \"rdump://docs/language-matrix\")"
    );
    ensure!(
        uris.iter().any(|uri| uri == "rdump://config/active"),
        "assertion failed: uris.iter().any(|uri| uri == \"rdump://config/active\")"
    );
    ensure!(
        uris.iter().any(|uri| uri == "rdump://config/presets"),
        "assertion failed: uris.iter().any(|uri| uri == \"rdump://config/presets\")"
    );

    let rql_resource = client.read_resource("rdump://docs/rql").await?;
    let rql_text = collect_resource_text(&rql_resource.contents);
    ensure!(
        rql_text.contains("RQL"),
        "assertion failed: rql_text.contains(\"RQL\")"
    );

    let language_resource = client.read_resource("rdump://docs/languages").await?;
    let language_text = collect_resource_text(&language_resource.contents);
    ensure!(
        language_text.contains("Supported languages"),
        "assertion failed: language_text.contains(\"Supported languages\")"
    );

    let capability_resource = client.read_resource("rdump://docs/capabilities").await?;
    let capability_text = collect_resource_text(&capability_resource.contents);
    ensure!(
        capability_text.contains("schema_version"),
        "assertion failed: capability_text.contains(\"schema_version\")"
    );

    let predicate_resource = client.read_resource("rdump://docs/predicates").await?;
    let predicate_text = collect_resource_text(&predicate_resource.contents);
    ensure!(
        predicate_text.contains("contains"),
        "assertion failed: predicate_text.contains(\"contains\")"
    );

    let matrix_resource = client.read_resource("rdump://docs/language-matrix").await?;
    let matrix_text = collect_resource_text(&matrix_resource.contents);
    ensure!(
        matrix_text.contains("support_tier"),
        "assertion failed: matrix_text.contains(\"support_tier\")"
    );

    Ok(())
}

#[tokio::test]
async fn e2e_list_tools_contains_expected() -> anyhow::Result<()> {
    let client = initialized_client().await?;
    let tools = client.list_tools().await?;
    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();

    for expected in [
        "search",
        "pack",
        "list_languages",
        "describe_language",
        "rql_reference",
        "sdk_reference",
        "validate_query",
        "explain_query",
        "capability_metadata",
        "predicate_catalog",
        "language_matrix",
    ] {
        ensure!(
            names.contains(&expected),
            "assertion failed: names.contains(&expected)"
        );
    }

    Ok(())
}

/// `--version` and `--help` answer without serving, and any other argument is rejected with
/// exit 2 instead of being ignored (the seventh-pass audit found `rdump-mcp --version` and
/// `rdump-mcp --root /x` silently started an unconfined server).
#[test]
fn e2e_command_line_is_help_version_or_nothing() -> anyhow::Result<()> {
    let bin = locate_server_binary()?;
    let run = |args: &[&str]| {
        std::process::Command::new(&bin)
            .args(args)
            .stdin(Stdio::null())
            .output()
    };
    let version = run(&["--version"])?;
    ensure!(version.status.success(), "--version: {version:?}");
    ensure!(
        String::from_utf8_lossy(&version.stdout).trim()
            == concat!("rdump-mcp ", env!("CARGO_PKG_VERSION")),
        "--version printed {:?}",
        String::from_utf8_lossy(&version.stdout)
    );
    let help = run(&["--help"])?;
    ensure!(help.status.success(), "--help: {help:?}");
    ensure!(String::from_utf8_lossy(&help.stdout).contains("Usage: rdump-mcp"));
    let invalid = run(&["--root", "/tmp"])?;
    ensure!(
        invalid.status.code() == Some(2),
        "an unknown argument exits 2: {invalid:?}"
    );
    ensure!(
        invalid.stdout.is_empty(),
        "no protocol output for a rejected command line"
    );
    ensure!(String::from_utf8_lossy(&invalid.stderr).contains("unexpected argument '--root'"));
    Ok(())
}

/// Stdout carries the protocol, so no logging or diagnostics setting may write anything
/// else there, and the server writes nothing to stderr while serving (Rust-OE OBS; the
/// eighth-pass audit found the runtime guide claiming `RDUMP_LOG_DIAGNOSTICS` applies to
/// `rdump-mcp`, which reads it nowhere). Searches with skipped entries, a query error, and
/// an undefined preset run under every log-ish setting.
#[test]
fn e2e_stdout_is_only_protocol_and_stderr_is_silent_under_log_settings() -> anyhow::Result<()> {
    use std::io::Write as _;

    let dir = tempdir()?;
    fs::write(dir.path().join("a.txt"), "hello\n")?;
    let root = dir.path().display().to_string();
    let mut lines = vec![
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "t", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    ];
    for (id, (query, presets)) in [
        ("contains:hello", json!([])),
        ("contains:(", json!([])),
        ("ext:txt", json!(["no-such-preset"])),
        ("bogus:x", json!([])),
    ]
    .into_iter()
    .enumerate()
    {
        lines.push(
            json!({"jsonrpc": "2.0", "id": id + 1, "method": "tools/call", "params": {
            "name": "search", "arguments": {"query": query, "root": root, "presets": presets}}}),
        );
    }
    lines.push(json!({"jsonrpc": "2.0", "id": 9, "method": "no/such/method"}));
    let input: String = lines.iter().map(|line| format!("{line}\n")).collect();

    for (name, value) in [
        ("RDUMP_LOG_DIAGNOSTICS", "1"),
        ("RUST_LOG", "trace"),
        ("RUST_BACKTRACE", "full"),
    ] {
        let mut child = std::process::Command::new(locate_server_binary()?)
            .env(name, value)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child
            .stdin
            .take()
            .context("stdin")?
            .write_all(input.as_bytes())?;
        let output = child.wait_with_output()?;
        ensure!(output.status.success(), "{name}: {output:?}");
        let stdout = String::from_utf8(output.stdout)?;
        let mut replies = 0;
        for line in stdout.lines() {
            let reply: JsonValue = serde_json::from_str(line)
                .with_context(|| format!("{name}: non-protocol stdout line {line:?}"))?;
            ensure!(
                reply.get("jsonrpc") == Some(&json!("2.0")),
                "{name}: {line}"
            );
            replies += 1;
        }
        ensure!(replies == 6, "{name}: {replies} replies in {stdout}");
        ensure!(
            output.stderr.is_empty(),
            "{name}: stderr {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

/// The README is the crates.io page hosts configure the server from, so its "Tools" and
/// "Resources" lists must name every tool and resource the live server offers (Rust-OE §2;
/// the seventh-pass audit found 2 of 10 tools and 6 of 14 resources missing).
#[tokio::test]
async fn e2e_readme_lists_every_tool_and_resource() -> anyhow::Result<()> {
    let readme = fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("README.md"))?;
    let client = initialized_client().await?;
    let mut missing = Vec::new();
    for tool in client.list_tools().await? {
        if !readme.contains(&format!("- `{}`", tool.name)) {
            missing.push(tool.name);
        }
    }
    for resource in client.list_resources().await? {
        if !readme.contains(&format!("- `{}`", resource.uri)) {
            missing.push(resource.uri);
        }
    }
    ensure!(missing.is_empty(), "README.md does not list {missing:?}");
    Ok(())
}

#[tokio::test]
async fn e2e_search_full_output_truncates_content() -> anyhow::Result<()> {
    let client = initialized_client().await?;
    let dir = tempdir()?;
    let file_path = dir.path().join("long.txt");
    fs::write(&file_path, "hello world hello world")?;

    let mut args = HashMap::new();
    drop(args.insert("query".to_string(), json!("contains:hello")));
    drop(args.insert(
        "root".to_string(),
        json!(dir.path().to_string_lossy().to_string()),
    ));
    drop(args.insert("output".to_string(), json!("full")));
    drop(args.insert(
        "limits".to_string(),
        json!({
            "max_bytes_per_file": 5
        }),
    ));

    let result = client.call_tool("search", Some(args), None).await?;
    let structured = extract_structured_content(&result)?;
    let results = structured
        .get("results")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    ensure!(!results.is_empty(), "assertion failed: !results.is_empty()");
    let first = results.first().context("expected at least one result")?;
    ensure!(
        (first.get("kind").and_then(|v| v.as_str())) == (Some("full")),
        "assertion failed: first.get(\"kind\").and_then(|v| v.as_str()) == Some(\"full\")"
    );
    ensure!(
        (first.get("content_truncated").and_then(|v| v.as_bool())) == (Some(true)),
        "assertion failed: first.get(\"content_truncated\").and_then(|v| v.as_bool()) == Some(true)"
    );

    Ok(())
}

#[tokio::test]
async fn e2e_search_max_results_truncates() -> anyhow::Result<()> {
    let client = initialized_client().await?;
    let dir = tempdir()?;
    fs::write(dir.path().join("one.txt"), "hello one")?;
    fs::write(dir.path().join("two.txt"), "hello two")?;

    let mut args = HashMap::new();
    drop(args.insert("query".to_string(), json!("contains:hello")));
    drop(args.insert(
        "root".to_string(),
        json!(dir.path().to_string_lossy().to_string()),
    ));
    drop(args.insert("output".to_string(), json!("paths")));
    drop(args.insert(
        "limits".to_string(),
        json!({
            "max_results": 1
        }),
    ));

    let result = client.call_tool("search", Some(args), None).await?;
    let structured = extract_structured_content(&result)?;
    ensure!(
        (structured.get("truncated").and_then(|v| v.as_bool())) == (Some(true)),
        "assertion failed: structured.get(\"truncated\").and_then(|v| v.as_bool()) == Some(true)"
    );
    ensure!(
        (structured.get("truncation_reason").and_then(|v| v.as_str())) == (Some("max_results")),
        "assertion failed: structured.get(\"truncation_reason\").and_then(|v| v.as_str()) == Some(\"max_results\")"
    );

    Ok(())
}

/// A server built with `tokenizer` counts exactly when asked, and a budget follows those
/// counts: 400 `a`s are 100 `bytes_div_4` tokens but 50 `o200k_base` tokens, so a 160-token
/// budget holds all three files.
#[cfg(feature = "tokenizer")]
#[tokio::test]
async fn e2e_search_o200k_counts_and_budgets_exactly() -> anyhow::Result<()> {
    let client = initialized_client().await?;
    let dir = tempdir()?;
    for name in ["a", "b", "c"] {
        fs::write(dir.path().join(format!("{name}.txt")), "a".repeat(400))?;
    }

    let mut args = HashMap::new();
    drop(args.insert("query".to_string(), json!("ext:txt")));
    drop(args.insert(
        "root".to_string(),
        json!(dir.path().to_string_lossy().to_string()),
    ));
    drop(args.insert("output".to_string(), json!("full")));
    drop(args.insert("limits".to_string(), json!({ "max_total_tokens": 160 })));
    drop(args.insert("token_estimator".to_string(), json!("o200k_base")));

    let page = extract_structured_content(&client.call_tool("search", Some(args), None).await?)?;
    ensure!(
        page.get("token_estimator").and_then(|v| v.as_str()) == Some("o200k_base"),
        "page: {page}"
    );
    ensure!(
        page.get("estimated_tokens").and_then(|v| v.as_u64()) == Some(150),
        "page: {page}"
    );
    ensure!(
        page.get("results").and_then(|v| v.as_array()).map(Vec::len) == Some(3),
        "page: {page}"
    );
    ensure!(
        page.get("truncated").and_then(|v| v.as_bool()) == Some(false),
        "page: {page}"
    );
    Ok(())
}

#[tokio::test]
async fn e2e_search_token_budget_pages_by_estimated_tokens() -> anyhow::Result<()> {
    let client = initialized_client().await?;
    let dir = tempdir()?;
    // 40 bytes each: 10 estimated tokens per file, so a 15-token budget holds one file.
    for name in ["a", "b", "c"] {
        fs::write(
            dir.path().join(format!("{name}.txt")),
            format!("hello {name}{}", "x".repeat(32)),
        )?;
    }

    let mut args = HashMap::new();
    drop(args.insert("query".to_string(), json!("contains:hello")));
    drop(args.insert(
        "root".to_string(),
        json!(dir.path().to_string_lossy().to_string()),
    ));
    drop(args.insert("output".to_string(), json!("full")));
    drop(args.insert("limits".to_string(), json!({ "max_total_tokens": 15 })));

    let first = extract_structured_content(&client.call_tool("search", Some(args), None).await?)?;
    ensure!(
        first.get("truncation_reason").and_then(|v| v.as_str()) == Some("token_budget"),
        "first page: {first}"
    );
    ensure!(
        first.get("estimated_tokens").and_then(|v| v.as_u64()) == Some(10),
        "first page: {first}"
    );
    ensure!(
        first.get("token_estimator").and_then(|v| v.as_str()) == Some("bytes_div_4"),
        "first page: {first}"
    );
    let first_results = first
        .get("results")
        .and_then(|v| v.as_array())
        .context("results")?;
    ensure!(first_results.len() == 1, "first page: {first}");
    ensure!(
        first_results
            .first()
            .and_then(|item| item.get("tokens_estimate"))
            .and_then(|v| v.as_u64())
            == Some(10),
        "first page: {first}"
    );

    let token = first
        .get("continuation_token")
        .and_then(|value| value.as_str())
        .context("a token-budget page continues")?;
    let mut continuation_args = HashMap::new();
    drop(continuation_args.insert("continuation_token".to_string(), json!(token)));
    let second = extract_structured_content(
        &client
            .call_tool("search", Some(continuation_args), None)
            .await?,
    )?;
    let second_path = second
        .get("results")
        .and_then(|v| v.as_array())
        .and_then(|results| results.first())
        .and_then(|item| item.get("path"))
        .and_then(|v| v.as_str())
        .context("second page has a result")?;
    ensure!(
        second_path.ends_with("b.txt"),
        "the second page resumes at the next file: {second}"
    );

    Ok(())
}

#[tokio::test]
async fn e2e_search_outline_lists_signatures_without_bodies() -> anyhow::Result<()> {
    let client = initialized_client().await?;
    let dir = tempdir()?;
    fs::write(
        dir.path().join("lib.rs"),
        "pub struct Point { x: i32 }\n\npub fn alpha(x: u32) -> u32 {\n    let secret_body = x;\n    secret_body\n}\n\nfn beta() {}\n",
    )?;

    let search = |outline_all: bool| {
        let mut args = HashMap::new();
        drop(args.insert("query".to_string(), json!("func:alpha")));
        drop(args.insert(
            "root".to_string(),
            json!(dir.path().to_string_lossy().to_string()),
        ));
        drop(args.insert("output".to_string(), json!("outline")));
        drop(args.insert("outline_all".to_string(), json!(outline_all)));
        args
    };

    let matched = extract_structured_content(
        &client
            .call_tool("search", Some(search(false)), None)
            .await?,
    )?;
    let item = matched
        .get("results")
        .and_then(|v| v.as_array())
        .and_then(|results| results.first())
        .context("one result")?;
    ensure!(
        item.get("kind").and_then(|v| v.as_str()) == Some("outline"),
        "{matched}"
    );
    let definitions = item
        .get("definitions")
        .and_then(|v| v.as_array())
        .context("definitions")?;
    let signatures: Vec<&str> = definitions
        .iter()
        .filter_map(|definition| definition.get("signature").and_then(|v| v.as_str()))
        .collect();
    ensure!(
        signatures == ["pub fn alpha(x: u32) -> u32"],
        "only the matched function is listed, without its body: {matched}"
    );
    ensure!(
        item.get("tokens_estimate").and_then(|v| v.as_u64()) == Some(7),
        "the estimate covers the signature text: {matched}"
    );
    ensure!(!matched.to_string().contains("secret_body"), "{matched}");

    let all =
        extract_structured_content(&client.call_tool("search", Some(search(true)), None).await?)?;
    let names: Vec<&str> = all
        .get("results")
        .and_then(|v| v.as_array())
        .and_then(|results| results.first())
        .and_then(|first| first.get("definitions"))
        .and_then(|v| v.as_array())
        .context("definitions")?
        .iter()
        .filter_map(|definition| definition.get("name").and_then(|v| v.as_str()))
        .collect();
    ensure!(
        names == ["Point", "alpha", "beta"],
        "outline_all lists every definition in source order: {all}"
    );
    Ok(())
}

#[tokio::test]
async fn e2e_search_continuation_token_pages_without_rerun_from_client() -> anyhow::Result<()> {
    let client = initialized_client().await?;
    let dir = tempdir()?;
    fs::write(dir.path().join("one.txt"), "hello one")?;
    fs::write(dir.path().join("two.txt"), "hello two")?;
    fs::write(dir.path().join("three.txt"), "hello three")?;

    let mut args = HashMap::new();
    drop(args.insert("query".to_string(), json!("contains:hello")));
    drop(args.insert(
        "root".to_string(),
        json!(dir.path().to_string_lossy().to_string()),
    ));
    drop(args.insert("output".to_string(), json!("paths")));
    drop(args.insert(
        "limits".to_string(),
        json!({
            "max_results": 1
        }),
    ));

    let first = client.call_tool("search", Some(args), None).await?;
    let first_structured = extract_structured_content(&first)?;
    let token = first_structured
        .get("continuation_token")
        .and_then(|value| value.as_str())
        .expect("first page should contain continuation token");

    let mut continuation_args = HashMap::new();
    drop(continuation_args.insert("continuation_token".to_string(), json!(token)));
    let second = client
        .call_tool("search", Some(continuation_args), None)
        .await?;
    let second_structured = extract_structured_content(&second)?;
    ensure!(
        (second_structured
            .get("status")
            .and_then(|value| value.as_str()))
            == (Some("truncated_success")),
        "assertion failed: second_structured .get(\"status\") .and_then(|value| value.as_str()) == Some(\"truncated_success\")"
    );
    ensure!(
        second_structured.get("results").is_some(),
        "assertion failed: second_structured.get(\"results\").is_some()"
    );
    ensure!(
        second_structured.get("continuation_token").is_some(),
        "assertion failed: second_structured.get(\"continuation_token\").is_some()"
    );

    Ok(())
}

#[tokio::test]
async fn e2e_search_invalid_query_returns_error() -> anyhow::Result<()> {
    let client = initialized_client().await?;
    let mut args = HashMap::new();
    drop(args.insert("query".to_string(), json!("invalid((syntax")));
    drop(args.insert("output".to_string(), json!("paths")));
    let result = client.call_tool("search", Some(args), None).await?;
    ensure!(
        (result.is_error) == (Some(true)),
        "assertion failed: result.is_error == Some(true)"
    );
    let structured = extract_structured_content(&result)?;
    ensure!(
        (structured.get("status").and_then(|value| value.as_str())) == (Some("invalid_query")),
        "assertion failed: structured.get(\"status\").and_then(|value| value.as_str()) == Some(\"invalid_query\")"
    );
    ensure!(
        structured.get("error").is_some(),
        "assertion failed: structured.get(\"error\").is_some()"
    );
    ensure!(
        structured
            .get("error")
            .and_then(|value| value.get("code"))
            .is_some(),
        "assertion failed: structured .get(\"error\") .and_then(|value| value.get(\"code\")) .is_some()"
    );
    Ok(())
}

#[tokio::test]
async fn e2e_validate_query_tool() -> anyhow::Result<()> {
    let client = initialized_client().await?;

    let mut args = HashMap::new();
    drop(args.insert("query".to_string(), json!("contains:hello")));
    let result = client.call_tool("validate_query", Some(args), None).await?;
    ensure!(
        (result.is_error) != (Some(true)),
        "assertion failed: result.is_error != Some(true)"
    );
    let structured = extract_structured_content(&result)?;
    ensure!(
        (structured.get("valid").and_then(|v| v.as_bool())) == (Some(true)),
        "assertion failed: structured.get(\"valid\").and_then(|v| v.as_bool()) == Some(true)"
    );
    ensure!(
        (structured
            .get("schema_version")
            .and_then(|value| value.as_str()))
            == (Some("rdump.v2")),
        "assertion failed: structured .get(\"schema_version\") .and_then(|value| value.as_str()) == Some(\"rdump.v2\")"
    );

    Ok(())
}

#[tokio::test]
async fn e2e_explain_query_tool() -> anyhow::Result<()> {
    let client = initialized_client().await?;

    let mut args = HashMap::new();
    drop(args.insert("query".to_string(), json!("ext:rs & func:main")));
    let result = client.call_tool("explain_query", Some(args), None).await?;
    ensure!(
        (result.is_error) != (Some(true)),
        "assertion failed: result.is_error != Some(true)"
    );
    let structured = extract_structured_content(&result)?;
    ensure!(
        (structured
            .get("effective_query")
            .and_then(|value| value.as_str()))
            == (Some("ext:rs & func:main")),
        "assertion failed: structured .get(\"effective_query\") .and_then(|value| value.as_str()) == Some(\"ext:rs & func:main\")"
    );
    ensure!(
        structured.get("stages").is_some(),
        "assertion failed: structured.get(\"stages\").is_some()"
    );

    Ok(())
}

#[tokio::test]
async fn e2e_search_summary_output() -> anyhow::Result<()> {
    let client = initialized_client().await?;
    let dir = tempdir()?;
    fs::write(dir.path().join("hello.txt"), "hello world")?;

    let mut args = HashMap::new();
    drop(args.insert("query".to_string(), json!("contains:hello")));
    drop(args.insert(
        "root".to_string(),
        json!(dir.path().to_string_lossy().to_string()),
    ));
    drop(args.insert("output".to_string(), json!("summary")));

    let result = client.call_tool("search", Some(args), None).await?;
    ensure!(
        (result.is_error) != (Some(true)),
        "assertion failed: result.is_error != Some(true)"
    );
    let structured = extract_structured_content(&result)?;
    let results = structured
        .get("results")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    ensure!(!results.is_empty(), "assertion failed: !results.is_empty()");
    let first = results.first().context("expected at least one result")?;
    ensure!(
        (first.get("kind").and_then(|v| v.as_str())) == (Some("summary")),
        "assertion failed: first.get(\"kind\").and_then(|v| v.as_str()) == Some(\"summary\")"
    );

    Ok(())
}

#[tokio::test]
async fn e2e_search_snippets_preserve_line_endings() -> anyhow::Result<()> {
    let client = initialized_client().await?;
    let dir = tempdir()?;
    fs::write(
        dir.path().join("hello.txt"),
        b"line 1\r\nhello world\r\nline 3\r\n",
    )?;

    let mut args = HashMap::new();
    drop(args.insert("query".to_string(), json!("contains:hello")));
    drop(args.insert(
        "root".to_string(),
        json!(dir.path().to_string_lossy().to_string()),
    ));
    drop(args.insert("output".to_string(), json!("snippets")));

    let result = client.call_tool("search", Some(args), None).await?;
    let structured = extract_structured_content(&result)?;
    let snippets = structured
        .get("results")
        .and_then(|value| value.as_array())
        .and_then(|results| results.first())
        .and_then(|first| first.get("snippets"))
        .and_then(|value| value.as_array())
        .cloned()
        .unwrap_or_default();
    ensure!(
        !snippets.is_empty(),
        "assertion failed: !snippets.is_empty()"
    );
    ensure!(
        (snippets
            .first()
            .context("expected a snippet")?
            .get("line_ending")
            .and_then(|value| value.as_str()))
            == (Some("crlf")),
        "assertion failed: snippets.first() .get(\"line_ending\") .and_then(|value| value.as_str()) == Some(\"crlf\")"
    );
    Ok(())
}

#[tokio::test]
async fn e2e_search_repeated_requests_soak() -> anyhow::Result<()> {
    let client = initialized_client().await?;
    let dir = tempdir()?;
    for index in 0..8 {
        fs::write(
            dir.path().join(format!("file{index}.txt")),
            format!("hello from file {index}"),
        )?;
    }

    for _ in 0..12 {
        let mut args = HashMap::new();
        drop(args.insert("query".to_string(), json!("contains:hello")));
        drop(args.insert(
            "root".to_string(),
            json!(dir.path().to_string_lossy().to_string()),
        ));
        drop(args.insert("output".to_string(), json!("summary")));
        let result = client.call_tool("search", Some(args), None).await?;
        let structured = extract_structured_content(&result)?;
        ensure!(
            (structured
                .get("schema_version")
                .and_then(|value| value.as_str()))
                == (Some("rdump.v2")),
            "assertion failed: structured .get(\"schema_version\") .and_then(|value| value.as_str()) == Some(\"rdump.v2\")"
        );
    }

    Ok(())
}

#[tokio::test]
async fn e2e_search_emits_progress_notifications_when_progress_token_present() -> anyhow::Result<()>
{
    let dir = tempdir()?;
    for index in 0..24 {
        fs::write(
            dir.path().join(format!("file{index}.txt")),
            format!("hello from file {index}"),
        )?;
    }

    let mut child = spawn_raw_server()?;
    let mut stdin = child.stdin.take().context("missing stdin pipe")?;
    let stdout = child.stdout.take().context("missing stdout pipe")?;
    let _stderr = child.stderr.take().context("missing stderr pipe")?;
    let mut reader = BufReader::new(stdout);

    write_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "clientInfo": {
                    "name": "rdump-progress-test",
                    "version": "1.0.0"
                },
                "capabilities": {}
            }
        }),
    )
    .await?;

    let init = read_json_line(&mut reader).await?;
    ensure!(
        (init.get("id")) == (Some(&json!(1))),
        "assertion failed: init.get(\"id\") == Some(&json!(1))"
    );
    ensure!(
        init.get("result").is_some(),
        "assertion failed: init.get(\"result\").is_some()"
    );

    write_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }),
    )
    .await?;

    write_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "search",
                "arguments": {
                    "query": "contains:hello",
                    "root": dir.path().to_string_lossy().to_string(),
                    "output": "summary"
                },
                "_meta": {
                    "progressToken": "search-progress-1"
                }
            }
        }),
    )
    .await?;

    let mut saw_progress = false;
    let mut final_response = None;
    for _ in 0..32 {
        let message = read_json_line(&mut reader).await?;
        if message.get("method").and_then(|value| value.as_str()) == Some("notifications/progress")
        {
            saw_progress = true;
            ensure!(
                (message
                    .get("params")
                    .and_then(|value| value.get("progressToken"))
                    .and_then(|value| value.as_str()))
                    == (Some("search-progress-1")),
                "assertion failed: message .get(\"params\") .and_then(|value| value.get(\"progressToken\")) .and_then(|value| value.as_str()) == Some(\"search-progress-1\")"
            );
            continue;
        }

        if message.get("id") == Some(&json!(2)) {
            final_response = Some(message);
            break;
        }
    }

    ensure!(
        saw_progress,
        "expected at least one MCP progress notification"
    );
    let final_response = final_response.context("missing final tools/call response")?;
    ensure!(
        final_response.get("result").is_some(),
        "assertion failed: final_response.get(\"result\").is_some()"
    );

    shutdown_raw_server(child).await
}

/// Sends `initialize` + `notifications/initialized` on a raw server connection.
async fn initialize_raw(
    stdin: &mut ChildStdin,
    reader: &mut BufReader<ChildStdout>,
) -> anyhow::Result<()> {
    write_json_line(
        stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "clientInfo": { "name": "rdump-raw-test", "version": "1.0.0" },
                "capabilities": {}
            }
        }),
    )
    .await?;
    let init = read_json_line(reader).await?;
    ensure!(
        init.get("id") == Some(&json!(1)),
        "initialize response id mismatch: {init}"
    );
    write_json_line(
        stdin,
        &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    )
    .await
}

/// Kills a raw server child and reaps it; the test has already asserted what it needs.
async fn shutdown_raw_server(mut child: Child) -> anyhow::Result<()> {
    // kill() errors only if the child already exited, which is fine here.
    drop(child.kill().await);
    let _status = child.wait().await?;
    Ok(())
}

/// Rust-OE INPUT-1: an oversized line is rejected without being buffered, and
/// the connection keeps serving requests afterwards.
#[tokio::test]
async fn e2e_oversized_line_is_rejected_and_session_continues() -> anyhow::Result<()> {
    let mut child = spawn_raw_server()?;
    let mut stdin = child.stdin.take().context("missing stdin pipe")?;
    let stdout = child.stdout.take().context("missing stdout pipe")?;
    let mut reader = BufReader::new(stdout);
    initialize_raw(&mut stdin, &mut reader).await?;

    let oversized = vec![b'x'; turbomcp_server::transport::MAX_MESSAGE_SIZE.saturating_add(1)];
    stdin.write_all(&oversized).await?;
    stdin.write_all(b"\n").await?;
    stdin.flush().await?;
    let rejection = read_json_line(&mut reader).await?;
    let message = rejection
        .pointer("/error/message")
        .and_then(JsonValue::as_str)
        .unwrap_or_default();
    ensure!(
        message.contains("exceeds maximum size"),
        "expected size rejection, got {rejection}"
    );

    write_json_line(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
    )
    .await?;
    let listed = read_json_line(&mut reader).await?;
    ensure!(
        listed.get("id") == Some(&json!(2)),
        "expected tools/list response, got {listed}"
    );
    ensure!(
        listed.get("result").is_some(),
        "tools/list should succeed after rejection"
    );

    drop(stdin);
    shutdown_raw_server(child).await
}

/// Rust-OE ACTOR shutdown: closing stdin right after a request still delivers
/// its response before the server exits.
#[tokio::test]
async fn e2e_in_flight_request_is_answered_after_stdin_closes() -> anyhow::Result<()> {
    let dir = tempdir()?;
    for index in 0..64 {
        fs::write(
            dir.path().join(format!("file{index}.txt")),
            format!("hello from file {index}"),
        )?;
    }

    let mut child = spawn_raw_server()?;
    let mut stdin = child.stdin.take().context("missing stdin pipe")?;
    let stdout = child.stdout.take().context("missing stdout pipe")?;
    let mut reader = BufReader::new(stdout);
    initialize_raw(&mut stdin, &mut reader).await?;

    write_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "search",
                "arguments": {
                    "query": "contains:hello",
                    "root": dir.path().to_string_lossy().to_string(),
                    "output": "summary"
                }
            }
        }),
    )
    .await?;
    // Close stdin immediately: the server must drain the in-flight search.
    drop(stdin);

    let mut answered = false;
    loop {
        match read_json_line(&mut reader).await {
            Ok(message) if message.get("id") == Some(&json!(7)) => {
                ensure!(
                    message.get("result").is_some(),
                    "search should succeed: {message}"
                );
                answered = true;
            },
            Ok(_) => {},
            Err(_closed) => break,
        }
    }
    ensure!(
        answered,
        "response to the in-flight request was dropped at EOF"
    );
    let status = timeout(Duration::from_secs(10), child.wait()).await??;
    ensure!(
        status.success(),
        "server should exit cleanly after draining: {status}"
    );
    Ok(())
}

async fn initialized_client() -> anyhow::Result<Client<ChildProcessTransport>> {
    let bin = locate_server_binary()?;
    let config = ChildProcessConfig {
        command: bin,
        args: Vec::new(),
        working_directory: None,
        environment: None,
        ..Default::default()
    };

    let transport = ChildProcessTransport::new(config);
    let client = Client::new(transport);
    let _init = client.initialize().await?;
    Ok(client)
}

/// Rust-OE INPUT-5: with `RDUMP_MCP_ALLOWED_ROOTS` set, a search root outside the
/// allow-list is rejected and one inside it is served.
#[tokio::test]
async fn e2e_search_root_outside_allow_list_is_rejected() -> anyhow::Result<()> {
    let allowed = tempdir()?;
    let outside = tempdir()?;
    fs::write(allowed.path().join("a.txt"), "hello")?;
    fs::write(outside.path().join("b.txt"), "hello")?;

    let mut child =
        spawn_raw_server_with_env(&[("RDUMP_MCP_ALLOWED_ROOTS", allowed.path().as_os_str())])?;
    let mut stdin = child.stdin.take().context("missing stdin pipe")?;
    let stdout = child.stdout.take().context("missing stdout pipe")?;
    let _stderr = child.stderr.take().context("missing stderr pipe")?;
    let mut reader = BufReader::new(stdout);

    write_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "clientInfo": { "name": "rdump-allow-list-test", "version": "1.0.0" },
                "capabilities": {}
            }
        }),
    )
    .await?;
    let _init = read_json_line(&mut reader).await?;
    write_json_line(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
    )
    .await?;

    for (id, root, expect_error) in [(2, outside.path(), true), (3, allowed.path(), false)] {
        write_json_line(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": {
                    "name": "search",
                    "arguments": {
                        "query": "contains:hello",
                        "root": root.to_string_lossy().to_string(),
                        "output": "paths"
                    }
                }
            }),
        )
        .await?;
        let response = read_json_line(&mut reader).await?;
        let text = response.to_string();
        let rejected = response.get("error").is_some()
            || response
                .get("result")
                .and_then(|result| result.get("isError"))
                .and_then(JsonValue::as_bool)
                == Some(true);
        ensure!(
            rejected == expect_error,
            "root {} expected rejected={expect_error}, got: {text}",
            root.display()
        );
        if expect_error {
            ensure!(
                text.contains("RDUMP_MCP_ALLOWED_ROOTS"),
                "rejection should name the allow-list: {text}"
            );
        }
    }

    drop(stdin);
    let _status = child.wait().await?;
    Ok(())
}

fn locate_server_binary() -> anyhow::Result<String> {
    if let Ok(path) = std::env::var("CARGO_BIN_EXE_rdump-mcp") {
        return Ok(path);
    }

    let exe = std::env::current_exe()?;
    let target_dir = exe
        .parent()
        .and_then(|p| p.parent())
        .context("failed to resolve target dir")?;
    let mut bin_path = PathBuf::from(target_dir);
    bin_path.push("rdump-mcp");
    if cfg!(windows) {
        let _has_extension = bin_path.set_extension("exe");
    }
    Ok(bin_path.to_string_lossy().to_string())
}

fn spawn_raw_server() -> anyhow::Result<Child> {
    spawn_raw_server_with_env(&[])
}

fn spawn_raw_server_with_env(vars: &[(&str, &std::ffi::OsStr)]) -> anyhow::Result<Child> {
    let bin = locate_server_binary()?;
    let child = Command::new(bin)
        .envs(vars.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    Ok(child)
}

fn collect_resource_text(contents: &[ResourceContent]) -> String {
    let mut text = String::new();
    for content in contents {
        if let ResourceContent::Text(inner) = content {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&inner.text);
        }
    }
    text
}

fn extract_structured_content(
    result: &turbomcp_protocol::types::CallToolResult,
) -> anyhow::Result<JsonValue> {
    if let Some(value) = result.structured_content.clone() {
        Ok(value)
    } else {
        Err(anyhow!("missing structured content"))
    }
}

async fn write_json_line(stdin: &mut ChildStdin, value: &JsonValue) -> anyhow::Result<()> {
    let line = serde_json::to_string(value)?;
    stdin.write_all(line.as_bytes()).await?;
    stdin.write_all(b"\n").await?;
    stdin.flush().await?;
    Ok(())
}

async fn read_json_line(reader: &mut BufReader<ChildStdout>) -> anyhow::Result<JsonValue> {
    loop {
        let mut line = String::new();
        let bytes_read = timeout(Duration::from_secs(10), reader.read_line(&mut line)).await??;
        if bytes_read == 0 {
            return Err(anyhow!("server closed stdout"));
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        return Ok(serde_json::from_str(trimmed)?);
    }
}

/// Writes `count` Rust files that make `func:` searches parse every file, so a
/// search over the directory runs for several seconds in a debug build.
fn write_slow_search_fixture(dir: &std::path::Path, count: usize) -> anyhow::Result<()> {
    let body: String = (0..200)
        .map(|index| format!("fn f{index}(a: u32) -> u32 {{ let x = a + {index}; x * 2 }}\n"))
        .collect();
    for index in 0..count {
        fs::write(dir.join(format!("f{index}.rs")), &body)?;
    }
    Ok(())
}

/// A `tools/call` search request line.
fn search_call(id: u64, query: &str, root: &std::path::Path) -> JsonValue {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {
            "name": "search",
            "arguments": {
                "query": query,
                "root": root.to_string_lossy().to_string(),
                "output": "summary"
            }
        }
    })
}

/// Reads messages until the one answering `id`, failing if any message answers
/// one of `forbidden_ids` or is a reply without an id (a reply to a notification).
async fn read_until_id(
    reader: &mut BufReader<ChildStdout>,
    id: u64,
    forbidden_ids: &[u64],
) -> anyhow::Result<JsonValue> {
    loop {
        let message = read_json_line(reader).await?;
        if message.get("method").is_some() {
            continue; // server-to-client notification (progress)
        }
        let message_id = message.get("id").and_then(JsonValue::as_u64);
        ensure!(
            message.get("id").is_some(),
            "server sent a reply without an id (answered a notification?): {message}"
        );
        ensure!(
            !message_id.is_some_and(|got| forbidden_ids.contains(&got)),
            "server answered a cancelled request: {message}"
        );
        if message_id == Some(id) {
            return Ok(message);
        }
    }
}

/// Rust-OE ACTOR "caller cancellation": `notifications/cancelled` stops the
/// named search (its search permit is released) and, per the MCP spec, the
/// cancelled request gets no response and the notification gets no reply.
#[tokio::test]
async fn e2e_cancelled_search_stops_and_is_not_answered() -> anyhow::Result<()> {
    let slow = tempdir()?;
    write_slow_search_fixture(slow.path(), 1000)?;
    let quick = tempdir()?;
    fs::write(quick.path().join("hello.txt"), "hello world")?;

    let one = std::ffi::OsStr::new("1");
    let mut child = spawn_raw_server_with_env(&[("RDUMP_MCP_MAX_CONCURRENT_SEARCHES", one)])?;
    let mut stdin = child.stdin.take().context("missing stdin pipe")?;
    let stdout = child.stdout.take().context("missing stdout pipe")?;
    let mut reader = BufReader::new(stdout);
    initialize_raw(&mut stdin, &mut reader).await?;

    write_json_line(&mut stdin, &search_call(20, "func:zzz_absent", slow.path())).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    write_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": { "requestId": 20, "reason": "test" }
        }),
    )
    .await?;
    let cancelled_at = std::time::Instant::now();
    // With one search permit, this search can only run once search 20 stopped.
    write_json_line(&mut stdin, &search_call(21, "contains:hello", quick.path())).await?;
    let answered = read_until_id(&mut reader, 21, &[20]).await?;
    ensure!(
        answered.get("result").is_some(),
        "follow-up search should succeed: {answered}"
    );
    ensure!(
        cancelled_at.elapsed() < Duration::from_secs(4),
        "cancelled search kept its permit for {:?}",
        cancelled_at.elapsed()
    );

    // A later round trip still sees no response for the cancelled request.
    write_json_line(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "id": 22, "method": "tools/list" }),
    )
    .await?;
    let _listed = read_until_id(&mut reader, 22, &[20]).await?;

    drop(stdin);
    shutdown_raw_server(child).await
}

/// JSON-RPC 2.0: errors for messages that cannot be tied to a request carry
/// `"id": null`, and notifications are never answered.
#[tokio::test]
async fn e2e_unparseable_line_gets_null_id_error_and_notifications_get_no_reply()
-> anyhow::Result<()> {
    let mut child = spawn_raw_server()?;
    let mut stdin = child.stdin.take().context("missing stdin pipe")?;
    let stdout = child.stdout.take().context("missing stdout pipe")?;
    let mut reader = BufReader::new(stdout);
    initialize_raw(&mut stdin, &mut reader).await?;

    stdin.write_all(b"this is not json\n").await?;
    stdin.flush().await?;
    let rejection = read_json_line(&mut reader).await?;
    ensure!(
        rejection.get("id") == Some(&JsonValue::Null),
        "parse error must carry \"id\": null: {rejection}"
    );
    ensure!(
        rejection.get("error").is_some(),
        "expected an error: {rejection}"
    );

    write_json_line(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "method": "notifications/not_a_real_one" }),
    )
    .await?;
    write_json_line(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 999 } }),
    )
    .await?;
    write_json_line(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/list" }),
    )
    .await?;
    let next = read_json_line(&mut reader).await?;
    ensure!(
        next.get("id") == Some(&json!(5)),
        "notifications must not be answered; first message after them was {next}"
    );

    drop(stdin);
    shutdown_raw_server(child).await
}

/// Rust-OE ACTOR shutdown: a search still running when stdin closes is allowed
/// to finish within the default drain (10 s) and its complete answer is
/// delivered. Eighth-pass mutation testing: replacing the drain with zero
/// passed every test, because the other EOF tests either set a 200 ms drain or
/// ran a search that finished before EOF was seen.
#[tokio::test]
async fn e2e_a_search_running_at_eof_finishes_within_the_default_drain() -> anyhow::Result<()> {
    let slow = tempdir()?;
    write_slow_search_fixture(slow.path(), 150)?;

    let mut child = spawn_raw_server()?;
    let mut stdin = child.stdin.take().context("missing stdin pipe")?;
    let mut reader = BufReader::new(child.stdout.take().context("missing stdout pipe")?);
    initialize_raw(&mut stdin, &mut reader).await?;

    write_json_line(&mut stdin, &search_call(31, "func:zzz_absent", slow.path())).await?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(stdin);

    let answer = timeout(Duration::from_secs(15), async {
        loop {
            let message = read_json_line(&mut reader).await?;
            if message.get("id") == Some(&json!(31)) {
                return Ok::<_, anyhow::Error>(message);
            }
        }
    })
    .await
    .context("no answer to the search running at EOF")??;
    let status = answer
        .pointer("/result/structuredContent/status")
        .and_then(JsonValue::as_str);
    ensure!(
        status == Some("full_success"),
        "the drained search should complete, not be cancelled: {answer}"
    );
    shutdown_raw_server(child).await
}

/// Rust-OE ACTOR shutdown: when the client closes both pipes while a search
/// runs, the drain deadline cancels the search and the server exits promptly
/// and cleanly (a broken stdout pipe is a client disconnect, not a failure).
#[tokio::test]
async fn e2e_server_exits_promptly_when_client_disconnects_mid_search() -> anyhow::Result<()> {
    let slow = tempdir()?;
    write_slow_search_fixture(slow.path(), 1000)?;

    let drain = std::ffi::OsStr::new("200");
    let mut child = spawn_raw_server_with_env(&[("RDUMP_MCP_SHUTDOWN_DRAIN_MS", drain)])?;
    let mut stdin = child.stdin.take().context("missing stdin pipe")?;
    let stdout = child.stdout.take().context("missing stdout pipe")?;
    let mut reader = BufReader::new(stdout);
    initialize_raw(&mut stdin, &mut reader).await?;

    write_json_line(&mut stdin, &search_call(30, "func:zzz_absent", slow.path())).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let closed_at = std::time::Instant::now();
    drop(stdin);
    drop(reader);

    let status = timeout(Duration::from_secs(5), child.wait())
        .await
        .context("server kept running after the client disconnected")??;
    ensure!(
        status.success(),
        "client disconnect should be a clean exit: {status}"
    );
    ensure!(
        closed_at.elapsed() < Duration::from_secs(4),
        "server took {:?} to exit",
        closed_at.elapsed()
    );
    Ok(())
}

/// Rust-OE ACTOR backpressure: more requests than the 64 in-flight slots are
/// pipelined behind one search permit; the transport stops reading stdin at
/// capacity, and every request is still answered exactly once.
#[tokio::test]
async fn e2e_pipelined_requests_beyond_in_flight_limit_are_all_answered() -> anyhow::Result<()> {
    const REQUESTS: u64 = 80;
    let dir = tempdir()?;
    for index in 0..20 {
        fs::write(
            dir.path().join(format!("file{index}.txt")),
            format!("hello {index}"),
        )?;
    }

    let one = std::ffi::OsStr::new("1");
    let mut child = spawn_raw_server_with_env(&[("RDUMP_MCP_MAX_CONCURRENT_SEARCHES", one)])?;
    let mut stdin = child.stdin.take().context("missing stdin pipe")?;
    let stdout = child.stdout.take().context("missing stdout pipe")?;
    let mut reader = BufReader::new(stdout);
    initialize_raw(&mut stdin, &mut reader).await?;

    let writer = tokio::spawn({
        let root = dir.path().to_path_buf();
        async move {
            for id in 100..100 + REQUESTS {
                write_json_line(&mut stdin, &search_call(id, "contains:hello", &root)).await?;
            }
            Ok::<_, anyhow::Error>(stdin)
        }
    });

    let mut seen = std::collections::BTreeSet::new();
    while seen.len() < usize::try_from(REQUESTS)? {
        let message = read_json_line(&mut reader).await?;
        if message.get("method").is_some() {
            continue;
        }
        let id = message
            .get("id")
            .and_then(JsonValue::as_u64)
            .with_context(|| format!("response without numeric id: {message}"))?;
        ensure!(
            message.get("result").is_some(),
            "search {id} failed: {message}"
        );
        ensure!(seen.insert(id), "request {id} was answered twice");
    }
    ensure!(
        seen.iter().copied().eq(100..100 + REQUESTS),
        "unexpected response ids: {seen:?}"
    );

    let returned_stdin = writer.await??;
    drop(returned_stdin);
    shutdown_raw_server(child).await
}

/// A search request with an explicit (long) execution budget.
fn long_search_call(id: u64, root: &std::path::Path) -> JsonValue {
    let mut call = search_call(id, "func:zzz_absent", root);
    if let Some(arguments) = call.pointer_mut("/params/arguments")
        && let Some(arguments) = arguments.as_object_mut()
    {
        drop(arguments.insert("execution_budget_ms".to_owned(), json!(600_000)));
    }
    call
}

/// Audit (a5) repro: with all 64 in-flight slots held by searches, stdin EOF
/// was never read, so the server outlived the shutdown drain (it stayed up
/// until the searches finished: up to 600 s each).
#[tokio::test]
async fn e2e_shutdown_is_bounded_with_every_in_flight_slot_busy() -> anyhow::Result<()> {
    let slow = tempdir()?;
    write_slow_search_fixture(slow.path(), 1000)?;
    let two = std::ffi::OsStr::new("2");
    let drain = std::ffi::OsStr::new("200");
    let mut child = spawn_raw_server_with_env(&[
        ("RDUMP_MCP_MAX_CONCURRENT_SEARCHES", two),
        ("RDUMP_MCP_SHUTDOWN_DRAIN_MS", drain),
    ])?;
    let mut stdin = child.stdin.take().context("missing stdin pipe")?;
    let stdout = child.stdout.take().context("missing stdout pipe")?;
    let mut reader = BufReader::new(stdout);
    initialize_raw(&mut stdin, &mut reader).await?;

    for id in 100..170 {
        write_json_line(&mut stdin, &long_search_call(id, slow.path())).await?;
    }
    let closed_at = std::time::Instant::now();
    drop(stdin);
    // Keep reading so stdout never blocks the server.
    let drained = tokio::spawn(async move {
        let mut line = String::new();
        while reader.read_line(&mut line).await.unwrap_or(0) > 0 {
            line.clear();
        }
    });
    let status = timeout(Duration::from_secs(20), child.wait())
        .await
        .context("server outlived the shutdown bound with every slot busy")??;
    ensure!(status.success(), "clean exit expected: {status}");
    ensure!(
        closed_at.elapsed() < Duration::from_secs(6),
        "server took {:?} to exit",
        closed_at.elapsed()
    );
    drop(drained.await);
    Ok(())
}

/// Audit (a5) repro: at capacity, cancels and new requests were not read
/// until a search finished, so a `tools/list` waited ~24 s and cancelled
/// searches were still answered.
#[tokio::test]
async fn e2e_cancellation_and_requests_are_served_at_capacity() -> anyhow::Result<()> {
    let slow = tempdir()?;
    write_slow_search_fixture(slow.path(), 300)?;
    let one = std::ffi::OsStr::new("1");
    let mut child = spawn_raw_server_with_env(&[("RDUMP_MCP_MAX_CONCURRENT_SEARCHES", one)])?;
    let mut stdin = child.stdin.take().context("missing stdin pipe")?;
    let stdout = child.stdout.take().context("missing stdout pipe")?;
    let mut reader = BufReader::new(stdout);
    initialize_raw(&mut stdin, &mut reader).await?;

    let ids: Vec<u64> = (100..164).collect();
    for &id in &ids {
        write_json_line(&mut stdin, &long_search_call(id, slow.path())).await?;
    }
    for &id in &ids {
        write_json_line(
            &mut stdin,
            &json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": id } }),
        )
        .await?;
    }
    let sent_at = std::time::Instant::now();
    write_json_line(
        &mut stdin,
        &json!({ "jsonrpc": "2.0", "id": 999, "method": "tools/list" }),
    )
    .await?;
    let listed = timeout(
        Duration::from_secs(10),
        read_until_id(&mut reader, 999, &ids),
    )
    .await
    .context("tools/list was not answered at capacity")??;
    ensure!(listed.get("result").is_some(), "{listed}");
    ensure!(
        sent_at.elapsed() < Duration::from_secs(5),
        "tools/list waited {:?}",
        sent_at.elapsed()
    );

    drop(stdin);
    shutdown_raw_server(child).await
}

/// A numeric setting that does not parse fails startup and names the
/// variable (it used to fall back silently: `60s` gave 600 s).
#[tokio::test]
async fn e2e_invalid_numeric_setting_fails_startup() -> anyhow::Result<()> {
    let bad = std::ffi::OsStr::new("60s");
    let mut child = spawn_raw_server_with_env(&[("RDUMP_MCP_MAX_EXECUTION_BUDGET_MS", bad)])?;
    let mut stderr = BufReader::new(child.stderr.take().context("missing stderr pipe")?);
    let status = timeout(Duration::from_secs(10), child.wait())
        .await
        .context("server did not exit on an invalid setting")??;
    ensure!(!status.success(), "an invalid setting must fail startup");
    let mut message = String::new();
    let _read = stderr.read_line(&mut message).await?;
    ensure!(
        message.contains("RDUMP_MCP_MAX_EXECUTION_BUDGET_MS") && message.contains("60s"),
        "stderr names the variable and value: {message}"
    );
    Ok(())
}

/// Audit (a7): `RDUMP_MAX_CONCURRENT_SEARCHES`, the fallback for the search-slot count,
/// was not checked at startup, so `8x` silently meant the default.
#[tokio::test]
async fn e2e_invalid_rdump_concurrency_fallback_fails_startup() -> anyhow::Result<()> {
    let bad = std::ffi::OsStr::new("8x");
    let mut child = spawn_raw_server_with_env(&[("RDUMP_MAX_CONCURRENT_SEARCHES", bad)])?;
    let mut stderr = BufReader::new(child.stderr.take().context("missing stderr pipe")?);
    let status = timeout(Duration::from_secs(10), child.wait())
        .await
        .context("server did not exit on an invalid setting")??;
    ensure!(!status.success(), "an invalid setting must fail startup");
    let mut message = String::new();
    let _read = stderr.read_line(&mut message).await?;
    ensure!(
        message.contains("RDUMP_MAX_CONCURRENT_SEARCHES") && message.contains("8x"),
        "stderr names the variable and value: {message}"
    );
    Ok(())
}

/// Audit (a6): startup validation trimmed whitespace and accepted ` 3`, but the
/// settings were then read untrimmed, failed to parse, and silently fell back
/// to their defaults. A value startup accepts must be the value used.
#[tokio::test]
async fn e2e_numeric_settings_accepted_at_startup_are_applied() -> anyhow::Result<()> {
    let mut child = spawn_raw_server_with_env(&[
        ("RDUMP_MCP_MAX_CACHED_SESSIONS", std::ffi::OsStr::new(" 3")),
        ("RDUMP_MCP_SESSION_TTL_SECONDS", std::ffi::OsStr::new("7 ")),
    ])?;
    let mut stdin = child.stdin.take().context("missing stdin pipe")?;
    let mut reader = BufReader::new(child.stdout.take().context("missing stdout pipe")?);
    initialize_raw(&mut stdin, &mut reader).await?;
    write_json_line(
        &mut stdin,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "resources/read",
            "params": { "uri": "rdump://docs/session-cache" }
        }),
    )
    .await?;
    let text = read_until_id(&mut reader, 2, &[]).await?.to_string();
    ensure!(
        text.contains("max_cached_sessions=3") && text.contains("session_ttl_seconds=7"),
        "the padded settings are applied: {text}"
    );
    drop(stdin);
    shutdown_raw_server(child).await
}

/// Seventh-pass audit: the sixth pass capped `rdump`'s env-sized pools, but
/// `RDUMP_MCP_MAX_CONCURRENT_SEARCHES=18446744073709551615` passed startup
/// validation and then panicked building the search semaphore (exit 101
/// before any reply).
#[tokio::test]
async fn e2e_a_huge_concurrency_setting_does_not_crash_the_server() -> anyhow::Result<()> {
    let mut child = spawn_raw_server_with_env(&[(
        "RDUMP_MCP_MAX_CONCURRENT_SEARCHES",
        std::ffi::OsStr::new("18446744073709551615"),
    )])?;
    let mut stdin = child.stdin.take().context("missing stdin pipe")?;
    let mut reader = BufReader::new(child.stdout.take().context("missing stdout pipe")?);
    initialize_raw(&mut stdin, &mut reader).await?;
    drop(stdin);
    shutdown_raw_server(child).await
}
