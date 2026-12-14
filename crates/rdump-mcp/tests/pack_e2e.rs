//! End-to-end tests of the `pack` tool over child-process stdio: both styles, stateless
//! continuation, the instructions bound, allowed roots, typed diff-base errors, the
//! server's pack ceiling, cancellation, and git diffs.

use std::fs;
use std::path::{Path, PathBuf};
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
use turbomcp_client as _;
use turbomcp_protocol as _;
use turbomcp_server as _;
use turbomcp_transport as _;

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

fn spawn_server(vars: &[(&str, &std::ffi::OsStr)]) -> anyhow::Result<Child> {
    Ok(Command::new(locate_server_binary()?)
        .envs(vars.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?)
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
        let bytes_read = timeout(Duration::from_secs(30), reader.read_line(&mut line)).await??;
        if bytes_read == 0 {
            return Err(anyhow!("server closed stdout"));
        }
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            return Ok(serde_json::from_str(trimmed)?);
        }
    }
}

/// Reads messages until the one answering `id`, failing if any answers one of
/// `forbidden_ids`.
async fn read_until_id(
    reader: &mut BufReader<ChildStdout>,
    id: u64,
    forbidden_ids: &[u64],
) -> anyhow::Result<JsonValue> {
    loop {
        let message = read_json_line(reader).await?;
        if message.get("method").is_some() {
            continue;
        }
        let message_id = message.get("id").and_then(JsonValue::as_u64);
        ensure!(
            !message_id.is_some_and(|got| forbidden_ids.contains(&got)),
            "server answered a cancelled request: {message}"
        );
        if message_id == Some(id) {
            return Ok(message);
        }
    }
}

fn call(id: u64, tool: &str, arguments: &JsonValue) -> JsonValue {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    })
}

fn root_of(dir: &Path) -> JsonValue {
    json!(dir.to_string_lossy().to_string())
}

/// A `pack` call's result: its text content, its structured content and whether it is
/// an error.
struct PackReply {
    text: String,
    structured: JsonValue,
    is_error: bool,
}

impl PackReply {
    fn of(reply: &JsonValue) -> anyhow::Result<Self> {
        let result = reply.get("result").context("a tool result")?;
        Ok(Self {
            text: result
                .get("content")
                .and_then(JsonValue::as_array)
                .and_then(|content| content.first())
                .and_then(|first| first.get("text"))
                .and_then(JsonValue::as_str)
                .unwrap_or_default()
                .to_string(),
            structured: result
                .get("structuredContent")
                .cloned()
                .unwrap_or(JsonValue::Null),
            is_error: result.get("isError").and_then(JsonValue::as_bool) == Some(true),
        })
    }

    fn error_code(&self) -> Option<&str> {
        self.structured
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(JsonValue::as_str)
    }

    fn number(&self, field: &str) -> Option<u64> {
        self.structured.get(field).and_then(JsonValue::as_u64)
    }

    fn string(&self, field: &str) -> Option<&str> {
        self.structured.get(field).and_then(JsonValue::as_str)
    }
}

/// An initialized server answering one call at a time.
struct Server {
    child: Child,
    stdin: ChildStdin,
    reader: BufReader<ChildStdout>,
    next_id: u64,
}

impl Server {
    async fn start(vars: &[(&str, &std::ffi::OsStr)]) -> anyhow::Result<Self> {
        let mut child = spawn_server(vars)?;
        let mut stdin = child.stdin.take().context("missing stdin pipe")?;
        let mut reader = BufReader::new(child.stdout.take().context("missing stdout pipe")?);
        write_json_line(
            &mut stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "clientInfo": { "name": "rdump-pack-test", "version": "1.0.0" },
                    "capabilities": {}
                }
            }),
        )
        .await?;
        let _init = read_until_id(&mut reader, 1, &[]).await?;
        write_json_line(
            &mut stdin,
            &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        )
        .await?;
        Ok(Self {
            child,
            stdin,
            reader,
            next_id: 100,
        })
    }

    async fn pack(&mut self, arguments: JsonValue) -> anyhow::Result<PackReply> {
        self.next_id += 1;
        let id = self.next_id;
        write_json_line(&mut self.stdin, &call(id, "pack", &arguments)).await?;
        PackReply::of(&read_until_id(&mut self.reader, id, &[]).await?)
    }

    async fn stop(mut self) -> anyhow::Result<()> {
        drop(self.stdin);
        drop(self.child.kill().await);
        let _status = self.child.wait().await?;
        Ok(())
    }
}

/// `pack` returns the pack as text content and its summary as structured content, in
/// both styles, and its continuation token resumes only the request it was issued for.
#[tokio::test]
async fn pack_renders_both_styles_and_pages_with_its_token() -> anyhow::Result<()> {
    let dir = tempdir()?;
    for name in ["a", "b", "c"] {
        fs::write(
            dir.path().join(format!("{name}.rs")),
            format!("fn {name}() {{}}\n"),
        )?;
    }
    let mut server = Server::start(&[]).await?;

    let xml = server
        .pack(json!({ "query": "ext:rs", "root": root_of(dir.path()) }))
        .await?;
    ensure!(!xml.is_error, "{}", xml.structured);
    ensure!(xml.text.starts_with("<pack>\n<summary>"), "{}", xml.text);
    ensure!(xml.text.contains("fn b() {}"), "{}", xml.text);
    ensure!(xml.number("files") == Some(3), "{}", xml.structured);
    ensure!(
        xml.string("status") == Some("full_success"),
        "{}",
        xml.structured
    );
    ensure!(
        xml.number("pack_bytes") == u64::try_from(xml.text.len()).ok(),
        "{}",
        xml.structured
    );
    ensure!(
        xml.structured.get("continuation_token") == Some(&JsonValue::Null),
        "{}",
        xml.structured
    );

    let markdown = server
        .pack(json!({ "query": "ext:rs", "root": root_of(dir.path()), "style": "markdown" }))
        .await?;
    ensure!(
        markdown.text.starts_with("# rdump pack\n"),
        "{}",
        markdown.text
    );

    let paged = |query: &str, token: Option<&str>| {
        json!({
            "query": query,
            "root": root_of(dir.path()),
            "limits": { "max_results": 2 },
            "continuation_token": token
        })
    };
    let first = server.pack(paged("ext:rs", None)).await?;
    ensure!(first.number("files") == Some(2), "{}", first.structured);
    ensure!(
        first.number("next_offset") == Some(2),
        "{}",
        first.structured
    );
    ensure!(
        first.string("truncation_reason") == Some("max_results"),
        "{}",
        first.structured
    );
    let token = first
        .string("continuation_token")
        .context("a continuation token")?
        .to_string();
    let second = server.pack(paged("ext:rs", Some(&token))).await?;
    ensure!(!second.is_error, "{}", second.structured);
    ensure!(
        second.number("files") == Some(1) && second.number("offset") == Some(2),
        "{}",
        second.structured
    );
    ensure!(second.text.contains("fn c() {}") && !second.text.contains("fn a() {}"));

    let refused = server.pack(paged("ext:py", Some(&token))).await?;
    ensure!(
        refused.is_error && refused.error_code() == Some("invalid_request"),
        "a token is refused for other arguments: {}",
        refused.structured
    );
    server.stop().await
}

/// Inline instructions are bounded and escaped; roots outside the allow-list and bad diff
/// bases are typed errors.
#[tokio::test]
async fn pack_bounds_instructions_roots_and_bases() -> anyhow::Result<()> {
    let allowed = tempdir()?;
    let outside = tempdir()?;
    fs::write(allowed.path().join("a.rs"), "fn a() {}\n")?;
    fs::write(outside.path().join("b.rs"), "fn b() {}\n")?;
    let mut server =
        Server::start(&[("RDUMP_MCP_ALLOWED_ROOTS", allowed.path().as_os_str())]).await?;

    let refused_root = server
        .pack(json!({ "query": "ext:rs", "root": root_of(outside.path()) }))
        .await?;
    ensure!(
        refused_root.is_error && refused_root.text.contains("RDUMP_MCP_ALLOWED_ROOTS"),
        "{}",
        refused_root.text
    );

    let too_long = server
        .pack(json!({
            "query": "ext:rs",
            "root": root_of(allowed.path()),
            "instructions": "x".repeat(64 * 1024 + 1)
        }))
        .await?;
    ensure!(
        too_long.is_error && too_long.error_code() == Some("invalid_request"),
        "{}",
        too_long.structured
    );
    let instructed = server
        .pack(json!({
            "query": "ext:rs",
            "root": root_of(allowed.path()),
            "instructions": "Review ]]> this"
        }))
        .await?;
    ensure!(
        instructed
            .text
            .contains("<instructions><![CDATA[Review ]]]]><![CDATA[> this]]></instructions>"),
        "{}",
        instructed.text
    );

    // Not a git work tree, and an option-shaped base: typed query errors.
    for base in ["worktree", "--output=/tmp/x"] {
        let refused = server
            .pack(json!({
                "query": "ext:rs",
                "root": root_of(allowed.path()),
                "diff": true,
                "diff_base": base
            }))
            .await?;
        ensure!(
            refused.is_error && refused.error_code() == Some("query_validation"),
            "base {base}: {}",
            refused.structured
        );
    }
    server.stop().await
}

/// Six 1 MiB files with every limit at the server maximum: the 4 MiB pack ceiling cuts the
/// pack, which continues at the next offset.
#[tokio::test]
async fn pack_is_bounded_by_the_server_ceiling() -> anyhow::Result<()> {
    let big = tempdir()?;
    for index in 0..6 {
        let line = format!("// file {index}\n");
        fs::write(
            big.path().join(format!("f{index}.rs")),
            line.repeat((1 << 20) / line.len()),
        )?;
    }
    let mut server = Server::start(&[]).await?;
    let packed = server
        .pack(json!({
            "query": "ext:rs",
            "root": root_of(big.path()),
            "limits": {
                "max_results": null,
                "max_bytes_per_file": null,
                "max_total_bytes": null,
                "max_total_tokens": null
            }
        }))
        .await?;
    ensure!(!packed.is_error, "{}", packed.structured);
    ensure!(
        packed.text.len() <= 4 * 1024 * 1024,
        "a {}-byte pack exceeds the 4 MiB ceiling",
        packed.text.len()
    );
    ensure!(
        packed.string("truncation_reason") == Some("max_total_bytes")
            && packed.number("files").is_some_and(|files| files < 6)
            && packed.number("next_offset") == packed.number("files"),
        "{}",
        packed.structured
    );
    server.stop().await
}

/// `notifications/cancelled` stops a pack in progress: its search permit is released and
/// the cancelled request is not answered.
#[tokio::test]
async fn a_cancelled_pack_stops_and_is_not_answered() -> anyhow::Result<()> {
    let slow = tempdir()?;
    let body: String = (0..200)
        .map(|index| format!("fn f{index}(a: u32) -> u32 {{ let x = a + {index}; x * 2 }}\n"))
        .collect();
    for index in 0..1000 {
        fs::write(slow.path().join(format!("f{index}.rs")), &body)?;
    }
    let quick = tempdir()?;
    fs::write(quick.path().join("hello.txt"), "hello world")?;
    let one = std::ffi::OsStr::new("1");
    let mut server = Server::start(&[("RDUMP_MCP_MAX_CONCURRENT_SEARCHES", one)]).await?;

    write_json_line(
        &mut server.stdin,
        &call(
            30,
            "pack",
            &json!({ "query": "func:zzz_absent", "root": root_of(slow.path()) }),
        ),
    )
    .await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    write_json_line(
        &mut server.stdin,
        &json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": { "requestId": 30, "reason": "test" }
        }),
    )
    .await?;
    let cancelled_at = std::time::Instant::now();
    // With one search permit, this call can only run once pack 30 stopped.
    write_json_line(
        &mut server.stdin,
        &call(
            31,
            "pack",
            &json!({ "query": "contains:hello", "root": root_of(quick.path()) }),
        ),
    )
    .await?;
    let answered = read_until_id(&mut server.reader, 31, &[30]).await?;
    ensure!(!PackReply::of(&answered)?.is_error, "{answered}");
    ensure!(
        cancelled_at.elapsed() < Duration::from_secs(4),
        "cancelled pack kept its permit for {:?}",
        cancelled_at.elapsed()
    );
    write_json_line(
        &mut server.stdin,
        &json!({ "jsonrpc": "2.0", "id": 32, "method": "tools/list" }),
    )
    .await?;
    let _listed = read_until_id(&mut server.reader, 32, &[30]).await?;
    server.stop().await
}

/// Runs the `git` executable in `dir` with a fixed identity.
fn run_git(dir: &Path, args: &[&str]) -> std::io::Result<std::process::Output> {
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
}

/// `diff: true` attaches a changed file's diff in a temp repository (skipped without the
/// `git` executable).
#[tokio::test]
async fn pack_attaches_diffs_of_changed_files() -> anyhow::Result<()> {
    let dir = tempdir()?;
    if run_git(dir.path(), &["init", "-q"]).map_or(true, |out| !out.status.success()) {
        // The `git` executable is not available: nothing to test.
        return Ok(());
    }
    fs::write(dir.path().join("a.rs"), "fn a() {}\n")?;
    fs::write(dir.path().join("b.rs"), "fn b() {}\n")?;
    ensure!(run_git(dir.path(), &["add", "."])?.status.success());
    ensure!(
        run_git(dir.path(), &["commit", "-q", "-m", "init"])?
            .status
            .success()
    );
    fs::write(dir.path().join("a.rs"), "fn a() { changed_line(); }\n")?;

    let mut server = Server::start(&[]).await?;
    let packed = server
        .pack(json!({
            "query": "changed:worktree",
            "root": root_of(dir.path()),
            "diff": true
        }))
        .await?;
    ensure!(!packed.is_error, "{}", packed.structured);
    ensure!(packed.number("files") == Some(1), "{}", packed.structured);
    ensure!(
        packed.string("diff_base") == Some("worktree"),
        "{}",
        packed.structured
    );
    ensure!(
        packed.text.contains("status=\"modified\"")
            && packed.text.contains("<diff base=\"worktree\"")
            && packed.text.contains("+fn a() { changed_line(); }"),
        "{}",
        packed.text
    );
    server.stop().await
}

/// `token_estimator: "o200k_base"` counts the pack exactly and names the estimator; a
/// continuation token issued for one estimator is refused for another.
#[cfg(feature = "tokenizer")]
#[tokio::test]
async fn pack_counts_with_the_selected_token_estimator() -> anyhow::Result<()> {
    let dir = tempdir()?;
    for name in ["a", "b", "c"] {
        fs::write(dir.path().join(format!("{name}.txt")), "a".repeat(2_000))?;
    }
    let mut server = Server::start(&[]).await?;
    let root = root_of(dir.path());

    let bytes = server
        .pack(json!({ "query": "ext:txt", "root": root }))
        .await?;
    ensure!(
        bytes.string("token_estimator") == Some("bytes_div_4"),
        "{}",
        bytes.structured
    );
    let exact = server
        .pack(json!({ "query": "ext:txt", "root": root, "token_estimator": "o200k_base" }))
        .await?;
    ensure!(!exact.is_error, "{}", exact.structured);
    ensure!(
        exact.string("token_estimator") == Some("o200k_base"),
        "{}",
        exact.structured
    );
    ensure!(
        exact
            .text
            .contains("<estimated_tokens estimator=\"o200k_base\">")
            && exact.text.matches(" tokens=\"250\">").count() == 3,
        "{}",
        exact.text
    );
    ensure!(
        exact.number("estimated_tokens") < bytes.number("estimated_tokens"),
        "{} vs {}",
        exact.structured,
        bytes.structured
    );

    let first = server
        .pack(json!({
            "query": "ext:txt", "root": root, "token_estimator": "o200k_base",
            "limits": { "max_results": 1 }
        }))
        .await?;
    let token = first
        .string("continuation_token")
        .context("more results remain")?
        .to_string();
    let other = server
        .pack(json!({
            "query": "ext:txt", "root": root,
            "limits": { "max_results": 1 }, "continuation_token": token
        }))
        .await?;
    ensure!(other.is_error, "{}", other.structured);
    server.stop().await
}
