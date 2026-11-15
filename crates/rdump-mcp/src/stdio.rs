//! Line-delimited JSON-RPC transport over stdin/stdout for the rdump MCP server.
//!
//! Contract (Rust-OE INPUT-1, ACTOR, ASYNC practices):
//! - **Ingress bound:** each request line is accumulated only up to
//!   [`MAX_MESSAGE_SIZE`] bytes (including its newline). Longer lines are
//!   discarded without being buffered and answered with an `invalid_request`
//!   error whose `id` is `null`; the connection stays usable. Lines that are
//!   not UTF-8 or not JSON-RPC get the same treatment.
//! - **Backpressure:** at most `MAX_IN_FLIGHT_REQUESTS` requests execute
//!   concurrently. At capacity the transport stops reading stdin until a request
//!   finishes, so a fast client is slowed by its own pipe instead of growing
//!   server memory.
//! - **Notifications** (messages without an `id`) never get a reply.
//!   `notifications/cancelled` cancels the named in-flight request: its search
//!   stops at the next cancellation check and, as the MCP specification asks,
//!   no response is sent for it. Other notifications are dispatched to the
//!   handler and their result is discarded.
//! - **Progress notifications** go through a bounded queue of
//!   `NOTIFICATION_QUEUE_CAPACITY`; when it is full, new progress updates are
//!   dropped (progress is advisory) and counted in the session-cache resource.
//!   Responses are never dropped, except for cancelled requests.
//! - **Shutdown:** on stdin EOF the transport stops reading and lets in-flight
//!   requests finish and write their responses, for at most the drain timeout
//!   (`RDUMP_MCP_SHUTDOWN_DRAIN_MS`, default 10 s). Then every in-flight search
//!   is cancelled, and after a further grace period the transport stops waiting.
//!   A stdout write failure cancels every in-flight search and ends the
//!   session; a broken pipe (client gone) is a clean shutdown.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Semaphore, mpsc};
use tokio::time::Instant;
use turbomcp::JsonRpcNotification;
use turbomcp::prelude::{McpError, McpHandler, McpResult, RequestContext};
use turbomcp_server::transport::MAX_MESSAGE_SIZE;
use turbomcp_server::{JsonRpcIncoming, JsonRpcOutgoing, parse_request, route_request};

use crate::RdumpServer;

/// Maximum number of requests executing concurrently on one stdio session.
///
/// Searches are additionally limited by the server's search semaphore
/// (`RDUMP_MCP_MAX_CONCURRENT_SEARCHES`); this bound covers every request kind.
/// It bounds memory only coarsely: each in-flight request may hold its parsed
/// input (up to [`MAX_MESSAGE_SIZE`], 10 MiB) and, once finished, a response
/// whose structured content and text rendering can each approach the 8 MiB
/// total-bytes ceiling, plus up to `RESPONSE_QUEUE_CAPACITY` finished
/// responses waiting for stdout. The worst case for one session is therefore
/// on the order of 1–1.5 GiB; typical clients pipeline a handful of calls.
/// At capacity, stdin is not read until a request completes.
pub(crate) const MAX_IN_FLIGHT_REQUESTS: usize = 64;

/// Capacity of the progress-notification queue between request tasks and the
/// stdout writer. When full, further progress notifications are dropped.
pub(crate) const NOTIFICATION_QUEUE_CAPACITY: usize = 256;

/// Capacity of the response queue between request tasks and the stdout writer.
/// Request tasks wait for space, so responses are never dropped.
const RESPONSE_QUEUE_CAPACITY: usize = 32;

/// Environment variable overriding [`DEFAULT_SHUTDOWN_DRAIN`], in milliseconds.
pub const SHUTDOWN_DRAIN_ENV: &str = "RDUMP_MCP_SHUTDOWN_DRAIN_MS";

/// How long in-flight requests may keep running after stdin closes before
/// they are cancelled.
pub const DEFAULT_SHUTDOWN_DRAIN: Duration = Duration::from_secs(10);

/// How long the transport keeps writing responses after cancelling in-flight
/// work at shutdown. Searches stop at their next cancellation check, so this
/// only expires when a single file's evaluation is still running.
const SHUTDOWN_CANCEL_GRACE: Duration = Duration::from_secs(5);

/// Outcome of reading one bounded line from stdin.
#[derive(Debug, PartialEq, Eq)]
enum LineRead {
    /// End of input with no pending bytes.
    Eof,
    /// A complete line (or the final unterminated line) is in the buffer.
    Line,
    /// The line exceeded [`MAX_MESSAGE_SIZE`]; its bytes were discarded.
    Oversized,
}

/// Cancel-safe bounded line reader state.
///
/// All state lives here rather than in the read future, so dropping a pending
/// read (as `tokio::select!` does) loses no bytes: data is only consumed from
/// the underlying buffer after it has been recorded.
#[derive(Debug, Default)]
struct BoundedLineReader {
    line: Vec<u8>,
    oversized: bool,
}

impl BoundedLineReader {
    async fn read<R>(&mut self, reader: &mut R) -> std::io::Result<LineRead>
    where
        R: AsyncBufRead + Unpin,
    {
        loop {
            let available = reader.fill_buf().await?;
            if available.is_empty() {
                return Ok(self.finish(self.oversized || !self.line.is_empty()));
            }
            let newline = available.iter().position(|byte| *byte == b'\n');
            let take = newline.map_or(available.len(), |index| index.saturating_add(1));
            let chunk = available.get(..take).unwrap_or(available);
            if !self.oversized {
                if self.line.len().saturating_add(chunk.len()) > MAX_MESSAGE_SIZE {
                    self.oversized = true;
                    self.line.clear();
                } else {
                    self.line.extend_from_slice(chunk);
                }
            }
            reader.consume(take);
            if newline.is_some() {
                return Ok(self.finish(true));
            }
        }
    }

    fn finish(&mut self, has_line: bool) -> LineRead {
        if !has_line {
            return LineRead::Eof;
        }
        if std::mem::take(&mut self.oversized) {
            self.line.clear();
            LineRead::Oversized
        } else {
            LineRead::Line
        }
    }

    /// Takes the completed line, leaving the buffer empty for the next read.
    fn take_line(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.line)
    }
}

/// Runs the MCP server over the process's stdin and stdout until stdin closes.
///
/// # Errors
/// Returns an error if initialization or shutdown hooks fail, if stdin cannot
/// be read, or if stdout fails for a reason other than the client closing it.
pub async fn run(handler: RdumpServer) -> McpResult<()> {
    handler.on_initialize().await?;

    let mut reader = BufReader::new(tokio::io::stdin());
    let mut writer = tokio::io::stdout();
    let result = serve(&handler, &mut reader, &mut writer, shutdown_drain()).await;

    handler.on_shutdown().await?;
    result
}

/// The drain timeout from [`SHUTDOWN_DRAIN_ENV`], or [`DEFAULT_SHUTDOWN_DRAIN`].
fn shutdown_drain() -> Duration {
    std::env::var(SHUTDOWN_DRAIN_ENV)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map_or(DEFAULT_SHUTDOWN_DRAIN, Duration::from_millis)
}

/// Shutdown progress after stdin EOF.
#[derive(Debug, Clone, Copy)]
enum Shutdown {
    /// Still reading stdin.
    Running,
    /// Stdin closed; in-flight requests may finish until the deadline.
    Draining { cancel_at: Instant },
    /// In-flight requests were cancelled; stop waiting at `abandon_at`.
    Cancelled { abandon_at: Instant },
}

async fn serve<R, W>(
    handler: &RdumpServer,
    reader: &mut R,
    writer: &mut W,
    drain: Duration,
) -> McpResult<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let result = serve_inner(handler, reader, writer, drain).await;
    match result {
        Ok(()) => Ok(()),
        Err(ServeError::Write(err)) => {
            // Nobody can receive results any more: stop the work.
            handler.cancel_all_requests();
            if err.kind() == std::io::ErrorKind::BrokenPipe {
                Ok(())
            } else {
                Err(McpError::internal(format!(
                    "Failed to write to stdout: {err}"
                )))
            }
        },
        Err(ServeError::Other(err)) => {
            handler.cancel_all_requests();
            Err(err)
        },
    }
}

/// Why the serve loop stopped early.
enum ServeError {
    /// Writing to stdout failed.
    Write(std::io::Error),
    /// Reading stdin or the request limiter failed.
    Other(McpError),
}

impl From<std::io::Error> for ServeError {
    fn from(err: std::io::Error) -> Self {
        Self::Write(err)
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one select loop owns the transport state; splitting it would scatter that state"
)]
async fn serve_inner<R, W>(
    handler: &RdumpServer,
    reader: &mut R,
    writer: &mut W,
    drain: Duration,
) -> Result<(), ServeError>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let (response_tx, mut response_rx) = mpsc::channel::<Reply>(RESPONSE_QUEUE_CAPACITY);
    let (notification_tx, mut notification_rx) =
        mpsc::channel::<JsonRpcNotification>(NOTIFICATION_QUEUE_CAPACITY);
    // The loop's own senders; dropped at EOF so the channels close once every
    // in-flight request task has finished.
    let mut senders = Some((response_tx, notification_tx));
    let in_flight = Arc::new(Semaphore::new(MAX_IN_FLIGHT_REQUESTS));
    let mut line_reader = BoundedLineReader::default();
    // Ids of requests currently executing, and those cancelled by the client
    // (whose responses are suppressed).
    let mut running: HashSet<String> = HashSet::new();
    let mut suppressed: HashSet<String> = HashSet::new();
    let mut shutdown = Shutdown::Running;

    loop {
        let reading = senders.is_some();
        let deadline = match shutdown {
            Shutdown::Running => None,
            Shutdown::Draining { cancel_at } => Some(cancel_at),
            Shutdown::Cancelled { abandon_at } => Some(abandon_at),
        };
        tokio::select! {
            biased;

            Some(notification) = notification_rx.recv() => {
                write_json_line(writer, &notification).await?;
            }

            reply = response_rx.recv() => {
                let Some(reply) = reply else {
                    // Only reachable after EOF: all request tasks are done.
                    break;
                };
                if let Some(id) = reply.request_id.as_deref() {
                    let _was_running = running.remove(id);
                    if suppressed.remove(id) {
                        continue;
                    }
                }
                if reply.response.should_send() {
                    write_json_line(writer, &reply.response).await?;
                }
            }

            () = sleep_until_or_forever(deadline), if deadline.is_some() => {
                match shutdown {
                    Shutdown::Draining { .. } => {
                        handler.cancel_all_requests();
                        shutdown = Shutdown::Cancelled {
                            abandon_at: Instant::now() + SHUTDOWN_CANCEL_GRACE,
                        };
                    },
                    Shutdown::Cancelled { .. } | Shutdown::Running => break,
                }
            }

            read = async {
                let permit = Arc::clone(&in_flight)
                    .acquire_owned()
                    .await
                    .map_err(|err| McpError::internal(format!("Request limiter closed: {err}")))?;
                let read = line_reader
                    .read(reader)
                    .await
                    .map_err(|err| McpError::internal(format!("Failed to read stdio line: {err}")))?;
                Ok::<_, McpError>((permit, read))
            }, if reading => {
                let (permit, read) = read.map_err(ServeError::Other)?;
                match read {
                    LineRead::Eof => {
                        // Stop reading; keep writing until in-flight requests drain.
                        drop(senders.take());
                        shutdown = Shutdown::Draining { cancel_at: Instant::now() + drain };
                    },
                    LineRead::Oversized => {
                        drop(permit);
                        write_null_id_error(
                            writer,
                            McpError::invalid_request(format!(
                                "Message exceeds maximum size of {MAX_MESSAGE_SIZE} bytes"
                            )),
                        )
                        .await?;
                    },
                    LineRead::Line => {
                        let bytes = line_reader.take_line();
                        let Ok(text) = std::str::from_utf8(&bytes) else {
                            drop(permit);
                            write_null_id_error(
                                writer,
                                McpError::invalid_request("Message is not valid UTF-8"),
                            )
                            .await?;
                            continue;
                        };
                        let trimmed = text.trim();
                        if trimmed.is_empty() {
                            drop(permit);
                            continue;
                        }
                        match parse_request(trimmed) {
                            Ok(request) if request.is_notification() => {
                                if request.method == "notifications/cancelled" {
                                    drop(permit);
                                    if let Some(id) = cancelled_request_id(&request)
                                        && running.contains(&id)
                                        && handler.cancel_request(&id)
                                    {
                                        let _newly_suppressed = suppressed.insert(id);
                                    }
                                } else if let Some((responses, notifications)) = senders.as_ref() {
                                    spawn_request(
                                        handler,
                                        request,
                                        responses.clone(),
                                        notifications.clone(),
                                        permit,
                                    );
                                }
                            },
                            Ok(request) => {
                                if let Some((responses, notifications)) = senders.as_ref() {
                                    if let Some(id) = request.id.as_ref().map(request_id_key) {
                                        handler.begin_request(id.clone());
                                        let _inserted = running.insert(id);
                                    }
                                    spawn_request(
                                        handler,
                                        request,
                                        responses.clone(),
                                        notifications.clone(),
                                        permit,
                                    );
                                }
                            },
                            Err(err) => {
                                drop(permit);
                                write_null_id_error(writer, err).await?;
                            },
                        }
                    },
                }
            }
        }
    }

    Ok(())
}

/// Sleeps until `deadline`, or forever when there is none (the branch is
/// disabled then, but `select!` still builds its future).
async fn sleep_until_or_forever(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

/// A finished request task's output: the response and the request id it answers.
struct Reply {
    request_id: Option<String>,
    response: JsonRpcOutgoing,
}

/// The `requestId` named by a `notifications/cancelled` message.
fn cancelled_request_id(request: &JsonRpcIncoming) -> Option<String> {
    request
        .params
        .as_ref()?
        .get("requestId")
        .map(request_id_key)
}

fn spawn_request(
    handler: &RdumpServer,
    request: JsonRpcIncoming,
    response_tx: mpsc::Sender<Reply>,
    notification_tx: mpsc::Sender<JsonRpcNotification>,
    permit: tokio::sync::OwnedSemaphorePermit,
) {
    let handler = handler.clone();
    let is_notification = request.is_notification();
    let request_id = request.id.as_ref().map(request_id_key);
    let progress_token = progress_token(&request);
    let ctx = request_context(&request);

    // Detached on purpose: completion is observed through `response_tx`, whose
    // closure (after EOF) tells the transport that every request has finished.
    drop(tokio::spawn(async move {
        let _permit = permit;
        if let (Some(request_id), Some(progress_token)) =
            (request_id.as_ref(), progress_token.as_ref())
        {
            handler.register_progress_sink(
                request_id.clone(),
                progress_token.clone(),
                notification_tx,
            );
        }

        let response = route_request(&handler, request, &ctx).await;

        if let Some(request_id) = request_id.as_deref() {
            handler.remove_progress_sink(request_id);
            handler.end_request(request_id);
        }
        if is_notification {
            // JSON-RPC: a notification is never answered.
            return;
        }

        // A send error means the writer stopped after a stdout failure; the
        // session is already ending, so the response has nowhere to go.
        drop(
            response_tx
                .send(Reply {
                    request_id,
                    response,
                })
                .await,
        );
    }));
}

/// Writes a JSON-RPC error that cannot be tied to a request. JSON-RPC 2.0
/// requires `"id": null` here, not an absent `id`.
async fn write_null_id_error<W>(writer: &mut W, error: McpError) -> std::io::Result<()>
where
    W: AsyncWrite + Unpin,
{
    let mut value =
        serde_json::to_value(JsonRpcOutgoing::error(None, error)).map_err(std::io::Error::other)?;
    if let Some(object) = value.as_object_mut() {
        drop(object.insert("id".to_owned(), serde_json::Value::Null));
    }
    write_json_line(writer, &value).await
}

fn request_context(request: &JsonRpcIncoming) -> RequestContext {
    let mut ctx = RequestContext::stdio();
    ctx.request_id = request
        .id
        .as_ref()
        .map_or_else(|| "notification".to_owned(), request_id_key);
    ctx
}

fn request_id_key(id: &serde_json::Value) -> String {
    match id {
        serde_json::Value::String(value) => value.clone(),
        serde_json::Value::Number(value) => value.to_string(),
        other @ (serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Array(_)
        | serde_json::Value::Object(_)) => other.to_string(),
    }
}

/// The progress token of a `search` tool call, read without copying the params.
fn progress_token(request: &JsonRpcIncoming) -> Option<String> {
    if request.method != "tools/call" {
        return None;
    }

    let params = request.params.as_ref()?;
    if params.get("name").and_then(serde_json::Value::as_str) != Some("search") {
        return None;
    }

    match params.get("_meta")?.get("progressToken")? {
        serde_json::Value::String(value) => Some(value.clone()),
        serde_json::Value::Number(value) => Some(value.to_string()),
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Array(_)
        | serde_json::Value::Object(_) => None,
    }
}

/// Writes one JSON value and a newline, then flushes.
async fn write_json_line<W, T>(writer: &mut W, value: &T) -> std::io::Result<()>
where
    W: AsyncWrite + Unpin,
    T: serde::Serialize,
{
    let line = serde_json::to_string(value).map_err(std::io::Error::other)?;
    writer.write_all(line.as_bytes()).await?;
    writer.write_all(b"\n").await?;
    writer.flush().await
}

#[cfg(test)]
mod tests {
    use super::{BoundedLineReader, LineRead, MAX_MESSAGE_SIZE};

    async fn read_all(input: &[u8], capacity: usize) -> Vec<(LineRead, Vec<u8>)> {
        let mut reader = tokio::io::BufReader::with_capacity(capacity, input);
        let mut state = BoundedLineReader::default();
        let mut out = Vec::new();
        loop {
            let read = state.read(&mut reader).await.expect("in-memory read");
            if read == LineRead::Eof {
                return out;
            }
            let line = state.take_line();
            out.push((read, line));
        }
    }

    #[tokio::test]
    async fn bounded_reader_splits_lines_and_keeps_final_unterminated_line() {
        // A tiny buffer exercises lines split across many fill_buf calls.
        let lines = read_all(b"first\nsecond line\nlast", 7).await;
        let expected = vec![
            (LineRead::Line, b"first\n".to_vec()),
            (LineRead::Line, b"second line\n".to_vec()),
            (LineRead::Line, b"last".to_vec()),
        ];
        assert_eq!(lines, expected, "lines should be split at newlines");
    }

    #[tokio::test]
    async fn bounded_reader_accepts_largest_line_and_rejects_next_size() {
        let mut largest = vec![b'a'; MAX_MESSAGE_SIZE.saturating_sub(1)];
        largest.push(b'\n');
        let mut too_large = vec![b'b'; MAX_MESSAGE_SIZE];
        too_large.push(b'\n');
        let mut input = largest.clone();
        input.extend_from_slice(&too_large);
        input.extend_from_slice(b"after\n");

        let lines = read_all(&input, 64 * 1024).await;
        let kinds: Vec<&LineRead> = lines.iter().map(|(kind, _)| kind).collect();
        assert_eq!(
            kinds,
            vec![&LineRead::Line, &LineRead::Oversized, &LineRead::Line],
            "a line of exactly MAX_MESSAGE_SIZE bytes is accepted, one more is rejected"
        );
        let first_len = lines.first().map(|(_, line)| line.len());
        assert_eq!(
            first_len,
            Some(MAX_MESSAGE_SIZE),
            "accepted line is kept whole"
        );
        let oversized_len = lines.get(1).map(|(_, line)| line.len());
        assert_eq!(oversized_len, Some(0), "oversized bytes are discarded");
        let last = lines.get(2).map(|(_, line)| line.as_slice());
        assert_eq!(
            last,
            Some(&b"after\n"[..]),
            "reading resumes after the oversized line"
        );
    }
}
