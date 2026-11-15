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
//! - **Request ids** are compared by their JSON value (`1` and `"1"` differ). A
//!   request whose id is already in flight is rejected with `invalid_request`
//!   and not executed.
//! - **Notifications** (messages without an `id`) never get a reply.
//!   `notifications/cancelled` cancels the named in-flight request, including
//!   one still waiting for a search slot: its search stops at the next
//!   cancellation check and, as the MCP specification asks, no response is sent
//!   for it. Other notifications are dispatched to the handler and their result
//!   is discarded.
//! - **Progress notifications** go through a bounded queue of
//!   `NOTIFICATION_QUEUE_CAPACITY`; when it is full, new progress updates are
//!   dropped (progress is advisory) and counted in the session-cache resource.
//!   Responses are never dropped, except for cancelled requests and after the
//!   shutdown bound below.
//! - **Output** is written by a separate writer, so a client that stops reading
//!   stdout does not stop the transport from reading stdin or enforcing the
//!   shutdown bound. Output waiting for the writer is bounded: responses wait in
//!   their request tasks (which keep their in-flight slots), and errors for
//!   malformed input beyond `MAX_UNANSWERED_ERROR_BACKLOG` are dropped. If the
//!   client keeps `MAX_IN_FLIGHT_REQUESTS` requests waiting on an unread stdout,
//!   stdin is no longer read (backpressure) until stdout drains or closes.
//! - **Shutdown:** on stdin EOF the transport stops reading and lets in-flight
//!   requests finish and write their responses, for at most the drain timeout
//!   (`RDUMP_MCP_SHUTDOWN_DRAIN_MS`, default 10 s). Then every in-flight search
//!   is cancelled, and after a further grace period (5 s) the transport returns,
//!   abandoning output the client has not read, even if a write is blocked.
//!   A stdout write failure cancels every in-flight search and ends the
//!   session; a broken pipe (client gone) is a clean shutdown.
//! - **Panics** in a request handler are answered with an internal error.

use std::collections::{HashSet, VecDeque};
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

/// Capacity of the queue of serialized lines feeding the stdout writer.
const OUTPUT_QUEUE_CAPACITY: usize = 16;

/// Serialized lines the transport loop holds while the writer queue is full.
/// At this bound, it stops taking responses and progress from request tasks.
const MAX_PENDING_LINES: usize = 16;

/// Bound on held lines past which errors for malformed input are dropped
/// rather than queued (see the module docs).
const MAX_UNANSWERED_ERROR_BACKLOG: usize = 64;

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
    let timings = ShutdownTimings {
        drain: shutdown_drain(),
        grace: SHUTDOWN_CANCEL_GRACE,
    };
    let result = serve(&handler, &mut reader, &mut writer, timings).await;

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

/// How long shutdown waits at each stage.
#[derive(Debug, Clone, Copy)]
struct ShutdownTimings {
    /// After stdin EOF, how long in-flight requests may keep running.
    drain: Duration,
    /// After cancelling in-flight work, how long to keep delivering output.
    grace: Duration,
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
    timings: ShutdownTimings,
) -> McpResult<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let result = serve_inner(handler, reader, writer, timings).await;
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

/// Runs the transport loop and the stdout writer side by side.
///
/// Stdout is written by its own future, so a client that stops reading stdout
/// blocks only that future: the transport loop keeps reading stdin, notices
/// EOF, and enforces the shutdown deadlines. When the last deadline passes, the
/// writer is dropped mid-write and the session ends.
async fn serve_inner<R, W>(
    handler: &RdumpServer,
    reader: &mut R,
    writer: &mut W,
    timings: ShutdownTimings,
) -> Result<(), ServeError>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let (line_tx, line_rx) = mpsc::channel::<String>(OUTPUT_QUEUE_CAPACITY);
    let writing = write_lines(writer, line_rx);
    tokio::pin!(writing);
    let transport = transport_loop(handler, reader, line_tx, timings);
    tokio::pin!(transport);

    let flush_until = tokio::select! {
        // Biased toward the writer: a write error must win over the transport
        // noticing that the writer is gone.
        biased;

        written = &mut writing => {
            // The writer only ends on its own after a write error: its queue
            // stays open while the transport loop runs.
            written?;
            return Ok(());
        }
        end = &mut transport => end.map_err(ServeError::Other)?,
    };

    let Some(flush_until) = flush_until else {
        // Abandoned: the client is not reading and the grace period is over.
        return Ok(());
    };
    tokio::select! {
        written = &mut writing => written.map_err(ServeError::Write),
        () = tokio::time::sleep_until(flush_until) => Ok(()),
    }
}

/// Writes each queued line and a newline to `writer`, flushing after each.
async fn write_lines<W>(writer: &mut W, mut lines: mpsc::Receiver<String>) -> std::io::Result<()>
where
    W: AsyncWrite + Unpin,
{
    while let Some(line) = lines.recv().await {
        writer.write_all(line.as_bytes()).await?;
        writer.write_all(b"\n").await?;
        writer.flush().await?;
    }
    Ok(())
}

/// State of the transport loop.
struct Transport {
    /// Serialized output lines waiting for room in the writer queue.
    pending: VecDeque<String>,
    /// Ids of requests currently executing (canonical JSON of the id).
    running: HashSet<String>,
    /// Ids cancelled by the client, whose responses are suppressed.
    suppressed: HashSet<String>,
    shutdown: Shutdown,
}

impl Transport {
    /// Queues an error that answers no running request (a malformed line or a
    /// rejected id). These are only produced in response to client input, so a
    /// client flooding bad lines while not reading stdout could grow the
    /// queue; past [`MAX_UNANSWERED_ERROR_BACKLOG`] they are dropped.
    fn push_error(&mut self, line: String) {
        if self.pending.len() < MAX_UNANSWERED_ERROR_BACKLOG {
            self.pending.push_back(line);
        }
    }

    /// The flush deadline once every request has answered.
    fn flush_deadline(&self, timings: ShutdownTimings) -> Instant {
        match self.shutdown {
            Shutdown::Running => Instant::now() + timings.grace,
            Shutdown::Draining { cancel_at } => cancel_at + timings.grace,
            Shutdown::Cancelled { abandon_at } => abandon_at,
        }
    }
}

/// Reads requests, dispatches them, and queues their output for the writer.
///
/// Returns `Some(deadline)` when every request has answered (the writer may
/// flush until then), or `None` when the shutdown grace period expired first.
#[expect(
    clippy::too_many_lines,
    reason = "one select loop owns the transport state; splitting it would scatter that state"
)]
async fn transport_loop<R>(
    handler: &RdumpServer,
    reader: &mut R,
    lines: mpsc::Sender<String>,
    timings: ShutdownTimings,
) -> Result<Option<Instant>, McpError>
where
    R: AsyncBufRead + Unpin,
{
    let (response_tx, mut response_rx) = mpsc::channel::<Reply>(RESPONSE_QUEUE_CAPACITY);
    let (notification_tx, mut notification_rx) =
        mpsc::channel::<JsonRpcNotification>(NOTIFICATION_QUEUE_CAPACITY);
    // The loop's own senders; dropped at EOF so the channels close once every
    // in-flight request task has finished.
    let mut senders = Some((response_tx, notification_tx));
    let in_flight = Arc::new(Semaphore::new(MAX_IN_FLIGHT_REQUESTS));
    let mut line_reader = BoundedLineReader::default();
    let mut state = Transport {
        pending: VecDeque::new(),
        running: HashSet::new(),
        suppressed: HashSet::new(),
        shutdown: Shutdown::Running,
    };
    let mut replies_done = false;

    loop {
        if replies_done && state.pending.is_empty() {
            return Ok(Some(state.flush_deadline(timings)));
        }
        let reading = senders.is_some();
        let room = state.pending.len() < MAX_PENDING_LINES;
        let deadline = match state.shutdown {
            Shutdown::Running => None,
            Shutdown::Draining { cancel_at } => Some(cancel_at),
            Shutdown::Cancelled { abandon_at } => Some(abandon_at),
        };
        tokio::select! {
            biased;

            permit = lines.reserve(), if !state.pending.is_empty() => {
                let permit = permit
                    .map_err(|_closed| McpError::internal("stdout writer stopped"))?;
                if let Some(line) = state.pending.pop_front() {
                    permit.send(line);
                }
            }

            Some(notification) = notification_rx.recv(), if room => {
                state.pending.push_back(encode_line(&notification)?);
            }

            reply = response_rx.recv(), if room && !replies_done => {
                let Some(reply) = reply else {
                    // Only reachable after EOF: all request tasks are done.
                    replies_done = true;
                    continue;
                };
                if let Some(id) = reply.request_id.as_deref() {
                    let _was_running = state.running.remove(id);
                    if state.suppressed.remove(id) {
                        continue;
                    }
                }
                if reply.response.should_send() {
                    state.pending.push_back(encode_line(&reply.response)?);
                }
            }

            () = sleep_until_or_forever(deadline), if deadline.is_some() => {
                match state.shutdown {
                    Shutdown::Draining { .. } => {
                        handler.cancel_all_requests();
                        state.shutdown = Shutdown::Cancelled {
                            abandon_at: Instant::now() + timings.grace,
                        };
                    },
                    Shutdown::Cancelled { .. } | Shutdown::Running => return Ok(None),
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
                let (permit, read) = read?;
                match read {
                    LineRead::Eof => {
                        // Stop reading; keep writing until in-flight requests drain.
                        drop(senders.take());
                        state.shutdown = Shutdown::Draining {
                            cancel_at: Instant::now() + timings.drain,
                        };
                    },
                    LineRead::Oversized => {
                        drop(permit);
                        state.push_error(null_id_error_line(McpError::invalid_request(format!(
                            "Message exceeds maximum size of {MAX_MESSAGE_SIZE} bytes"
                        )))?);
                    },
                    LineRead::Line => {
                        let bytes = line_reader.take_line();
                        let Ok(text) = std::str::from_utf8(&bytes) else {
                            drop(permit);
                            state.push_error(null_id_error_line(McpError::invalid_request(
                                "Message is not valid UTF-8",
                            ))?);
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
                                        && state.running.contains(&id)
                                        && handler.cancel_request(&id)
                                    {
                                        let _newly_suppressed = state.suppressed.insert(id);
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
                                    if let Some(id_value) = request.id.as_ref() {
                                        let id = request_id_key(id_value);
                                        if state.running.contains(&id) {
                                            // Two live requests with one id could not be
                                            // told apart by cancellation or by the client.
                                            drop(permit);
                                            state.push_error(encode_line(&JsonRpcOutgoing::error(
                                                Some(id_value.clone()),
                                                McpError::invalid_request(format!(
                                                    "Request id {id} is already in flight"
                                                )),
                                            ))?);
                                            continue;
                                        }
                                        handler.begin_request(id.clone());
                                        let _inserted = state.running.insert(id);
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
                                state.push_error(null_id_error_line(err)?);
                            },
                        }
                    },
                }
            }
        }
    }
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

        let id = request.id.clone();
        let routing_handler = handler.clone();
        let response = route_isolated(
            async move { route_request(&routing_handler, request, &ctx).await },
            id,
        )
        .await;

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

/// Runs request routing in its own task so a panic in a handler still yields
/// an internal-error response (and the caller's cleanup still runs) instead of
/// leaving the client waiting forever.
async fn route_isolated<F>(routing: F, id: Option<serde_json::Value>) -> JsonRpcOutgoing
where
    F: Future<Output = JsonRpcOutgoing> + Send + 'static,
{
    tokio::spawn(routing).await.unwrap_or_else(|err| {
        JsonRpcOutgoing::error(
            id,
            McpError::internal(format!("Request handler failed: {err}")),
        )
    })
}

/// Serializes a JSON-RPC error that cannot be tied to a request. JSON-RPC 2.0
/// requires `"id": null` here, not an absent `id`.
fn null_id_error_line(error: McpError) -> McpResult<String> {
    let mut value = serde_json::to_value(JsonRpcOutgoing::error(None, error))
        .map_err(|err| McpError::internal(format!("Failed to encode response: {err}")))?;
    if let Some(object) = value.as_object_mut() {
        drop(object.insert("id".to_owned(), serde_json::Value::Null));
    }
    encode_line(&value)
}

fn request_context(request: &JsonRpcIncoming) -> RequestContext {
    let mut ctx = RequestContext::stdio();
    ctx.request_id = request
        .id
        .as_ref()
        .map_or_else(|| "notification".to_owned(), request_id_key);
    ctx
}

/// The key identifying a request id: its canonical JSON text, so the number
/// `1` and the string `"1"` are different requests.
fn request_id_key(id: &serde_json::Value) -> String {
    id.to_string()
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

/// Serializes one JSON value as an output line (without the newline).
fn encode_line<T>(value: &T) -> McpResult<String>
where
    T: serde::Serialize,
{
    serde_json::to_string(value)
        .map_err(|err| McpError::internal(format!("Failed to encode response: {err}")))
}

#[cfg(test)]
mod tests {
    use super::{
        BoundedLineReader, JsonRpcOutgoing, LineRead, MAX_MESSAGE_SIZE, ShutdownTimings,
        route_isolated, serve,
    };
    use crate::RdumpServer;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::Semaphore;

    /// Runs `serve` over `input` and returns the parsed output lines, failing if
    /// the session does not end within `within`.
    async fn serve_lines(
        server: &RdumpServer,
        input: &str,
        timings: ShutdownTimings,
        within: Duration,
    ) -> Vec<serde_json::Value> {
        let mut reader = tokio::io::BufReader::new(input.as_bytes());
        let mut output = Vec::new();
        let served = tokio::time::timeout(within, serve(server, &mut reader, &mut output, timings))
            .await
            .expect("the session ends within the bound");
        served.expect("serve succeeds");
        String::from_utf8(output)
            .expect("utf-8 output")
            .lines()
            .map(|line| serde_json::from_str(line).expect("json output line"))
            .collect()
    }

    fn search_line(id: &str, root: &std::path::Path) -> String {
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": serde_json::from_str::<serde_json::Value>(id).expect("id literal"),
            "method": "tools/call",
            "params": {"name": "search", "arguments": {"query": "ext:rs", "root": root}},
        })
        .to_string()
    }

    /// A server whose searches can never get a search slot.
    fn server_without_search_slots() -> RdumpServer {
        RdumpServer {
            search_semaphore: Arc::new(Semaphore::new(0)),
            ..RdumpServer::default()
        }
    }

    const LONG: ShutdownTimings = ShutdownTimings {
        drain: Duration::from_secs(60),
        grace: Duration::from_secs(60),
    };

    #[tokio::test]
    async fn duplicate_ids_are_rejected_and_number_and_string_ids_differ() {
        let root = tempfile::tempdir().expect("tempdir");
        let server = server_without_search_slots();
        let input = [
            search_line("1", root.path()),
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#.to_owned(),
            r#"{"jsonrpc":"2.0","id":"1","method":"tools/list"}"#.to_owned(),
            r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}}"#
                .to_owned(),
        ]
        .join("\n");
        let lines = serve_lines(&server, &input, LONG, Duration::from_secs(20)).await;

        let numeric: Vec<_> = lines
            .iter()
            .filter(|line| line.get("id") == Some(&serde_json::json!(1)))
            .collect();
        assert_eq!(numeric.len(), 1, "one answer for id 1: {lines:?}");
        let message = numeric
            .first()
            .and_then(|line| line.pointer("/error/message"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        assert!(
            message.contains("already in flight"),
            "the duplicate is rejected and the cancelled search is not answered: {lines:?}"
        );
        let string_id = lines
            .iter()
            .find(|line| line.get("id") == Some(&serde_json::json!("1")))
            .expect("the string id \"1\" is a different request");
        assert!(
            string_id.get("result").is_some(),
            "the string-id request runs: {string_id:?}"
        );
    }

    #[tokio::test]
    async fn cancelling_a_search_waiting_for_a_slot_frees_it_at_once() {
        let root = tempfile::tempdir().expect("tempdir");
        let server = server_without_search_slots();
        let input = [
            search_line("7", root.path()),
            r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":7}}"#
                .to_owned(),
        ]
        .join("\n");
        // With 60 s of drain and grace, finishing quickly means the waiting
        // search observed the cancellation instead of waiting for a slot.
        let lines = serve_lines(&server, &input, LONG, Duration::from_secs(20)).await;
        assert!(
            lines.is_empty(),
            "a cancelled request is not answered: {lines:?}"
        );
    }

    #[tokio::test]
    async fn a_client_that_stops_reading_stdout_cannot_hold_shutdown_open() {
        // One response (every request answered, output left unflushed) and
        // enough responses to fill every output queue (requests still waiting
        // to deliver when the grace period ends).
        for requests in [1_usize, 48] {
            let server = RdumpServer::default();
            let input = (1..=requests)
                .map(|id| {
                    format!(
                        r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"rql_reference","arguments":{{}}}}}}"#
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            let mut reader = tokio::io::BufReader::new(input.as_bytes());
            // A 64-byte pipe whose reader never reads: the first write blocks.
            let (_unread, mut writer) = tokio::io::duplex(64);
            let timings = ShutdownTimings {
                drain: Duration::from_millis(100),
                grace: Duration::from_millis(100),
            };
            let served = tokio::time::timeout(
                Duration::from_secs(10),
                serve(&server, &mut reader, &mut writer, timings),
            )
            .await
            .expect("shutdown is bounded even while a stdout write is blocked");
            assert!(
                served.is_ok(),
                "abandoning unread output is a clean end ({requests} requests)"
            );
        }
    }

    #[tokio::test]
    async fn a_panicking_handler_still_gets_an_internal_error_reply() {
        fn buggy_handler() -> JsonRpcOutgoing {
            panic!("handler bug")
        }
        let response = route_isolated(async { buggy_handler() }, Some(serde_json::json!(3))).await;
        let value = serde_json::to_value(&response).expect("encode");
        assert_eq!(value.get("id"), Some(&serde_json::json!(3)));
        assert!(
            value.pointer("/error/message").is_some(),
            "a panic is answered with an error: {value}"
        );
    }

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
