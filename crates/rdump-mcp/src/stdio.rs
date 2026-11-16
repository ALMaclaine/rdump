//! Line-delimited JSON-RPC transport over stdin/stdout for the rdump MCP server.
//!
//! Contract (Rust-OE INPUT-1, ACTOR, ASYNC practices):
//! - **Ingress bound:** each request line is accumulated only up to
//!   [`MAX_MESSAGE_SIZE`] bytes (including its newline). Longer lines are
//!   discarded without being buffered and answered with an `invalid_request`
//!   error whose `id` is `null`; the connection stays usable. Lines that are
//!   not UTF-8 or not JSON get the same treatment (`parse_error`).
//! - **JSON-RPC shape:** a message must be one JSON object with `"jsonrpc":
//!   "2.0"` and a string `method`; batches, a `null` id, and ids that are not a
//!   string or a 64-bit integer are rejected with `invalid_request` (id `null`);
//!   non-object `params` get `invalid_params`. Requests other than `initialize`
//!   and `ping` are rejected until `initialize` has been received.
//! - **stdin is always read.** Reading never waits for capacity, so stdin EOF
//!   and `notifications/cancelled` are seen at once even when every request
//!   slot is busy. At most `MAX_IN_FLIGHT_REQUESTS` requests execute
//!   concurrently; further requests wait in a bounded queue
//!   (`MAX_QUEUED_REQUESTS` requests, `MAX_QUEUED_BYTES` bytes) and beyond that
//!   are answered at once with `server_overloaded`. `ping` is answered by the
//!   transport itself, without a slot.
//! - **Request ids** are compared by their JSON value (`1` and `"1"` differ). A
//!   request whose id is queued or executing is rejected with
//!   `invalid_request` and not executed. A cancelled id may be reused at once.
//! - **Notifications** (messages without an `id`) never get a reply and never
//!   execute work: `notifications/cancelled` cancels the named request (queued
//!   or executing, including one waiting for a search slot), and, as the MCP
//!   specification asks, no response is sent for it; other notifications are
//!   ignored. A request method sent without an id (for example a `tools/call`)
//!   is not executed.
//! - **Egress bound:** no line larger than [`MAX_MESSAGE_SIZE`] is written. An
//!   oversized response is replaced by an error (`isError` tool result for
//!   `tools/call`) that names the limit.
//! - **Progress notifications** go through a bounded queue of
//!   `NOTIFICATION_QUEUE_CAPACITY`; when it is full, new progress updates are
//!   dropped (progress is advisory) and counted in the session-cache resource.
//!   Responses are never dropped, except for cancelled requests and after the
//!   shutdown bound below.
//! - **Output** is written by a separate writer, so a client that stops reading
//!   stdout does not stop the transport from reading stdin or enforcing the
//!   shutdown bound. Output waiting for the writer is bounded: responses wait in
//!   their request tasks (which keep their in-flight slots). Errors and
//!   `ping` replies produced by the transport itself wait in a backlog; when
//!   it reaches `MAX_UNANSWERED_ERROR_BACKLOG` lines, stdin is not read until
//!   the writer takes one, so a burst of requests past the queue is answered
//!   in full. Only when the writer has taken nothing for `OUTPUT_STALL_LIMIT`
//!   (5 s; the client is not reading stdout) does reading resume, and such
//!   errors are then dropped.
//! - **Shutdown:** on stdin EOF the transport stops reading and lets queued and
//!   in-flight requests finish and write their responses, for at most the drain
//!   timeout (`RDUMP_MCP_SHUTDOWN_DRAIN_MS`, default 10 s). Then every queued
//!   request is answered with an error, every in-flight search is cancelled, and
//!   after a further grace period (5 s) the transport returns, abandoning output
//!   the client has not read, even if a write is blocked. A stdout write
//!   failure cancels every in-flight search and ends the session; a broken pipe
//!   (client gone) is a clean shutdown.
//! - **Panics** in a request handler are answered with a generic internal
//!   error (the panic payload is not sent to the client).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Semaphore, mpsc};
use tokio::time::Instant;
use turbomcp::JsonRpcNotification;
use turbomcp::prelude::{McpError, McpHandler, McpResult, RequestContext};
use turbomcp_server::transport::MAX_MESSAGE_SIZE;
use turbomcp_server::{JsonRpcIncoming, JsonRpcOutgoing, route_request};

use crate::RdumpServer;

/// Maximum number of requests executing concurrently on one stdio session.
///
/// Searches are additionally limited by the server's search semaphore
/// (`RDUMP_MCP_MAX_CONCURRENT_SEARCHES`); this bound covers every request kind.
/// It bounds memory only coarsely: each in-flight request may hold its parsed
/// input (up to [`MAX_MESSAGE_SIZE`], 10 MiB) and, once finished, a response
/// whose structured content and text rendering can each approach the 8 MiB
/// total-bytes ceiling, plus up to `RESPONSE_QUEUE_CAPACITY` finished
/// responses waiting for stdout, plus [`MAX_QUEUED_BYTES`] of queued request
/// text. The worst case for one session is therefore on the order of
/// 1–1.5 GiB; typical clients pipeline a handful of calls.
/// At capacity, further requests wait in a bounded queue (see
/// [`MAX_QUEUED_REQUESTS`]); stdin is still read.
pub(crate) const MAX_IN_FLIGHT_REQUESTS: usize = 64;

/// Requests that may wait for an in-flight slot. Beyond this (or
/// [`MAX_QUEUED_BYTES`]) a request is answered with `server_overloaded`.
const MAX_QUEUED_REQUESTS: usize = 256;

/// Bound on the summed line size of queued requests.
const MAX_QUEUED_BYTES: usize = 32 * 1024 * 1024;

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

/// Held lines at which the transport stops reading stdin until the writer
/// takes some (see the module docs).
const MAX_UNANSWERED_ERROR_BACKLOG: usize = 64;

/// How long reading stays paused at [`MAX_UNANSWERED_ERROR_BACKLOG`] while the
/// writer takes no line. Past it the client is taken not to be reading
/// stdout: reading resumes (so stdin EOF still bounds shutdown) and further
/// transport-produced errors are dropped.
const OUTPUT_STALL_LIMIT: Duration = Duration::from_secs(5);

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

/// A request waiting for an in-flight slot.
struct Queued {
    request: JsonRpcIncoming,
    generation: u64,
    bytes: usize,
}

/// State of the transport loop.
struct Transport {
    /// Serialized output lines waiting for room in the writer queue.
    pending: VecDeque<String>,
    /// Requests that are queued or executing: canonical JSON of the client's
    /// id → the transport's generation number for that request.
    running: HashMap<String, u64>,
    /// Generations cancelled by the client, whose responses are suppressed.
    suppressed: HashSet<u64>,
    /// Requests waiting for an in-flight slot, in arrival order.
    queued: VecDeque<Queued>,
    queued_bytes: usize,
    next_generation: u64,
    /// Whether `initialize` has been received.
    initialized: bool,
    shutdown: Shutdown,
    /// Replies dropped by [`Self::push_error`] not yet added to the handler's
    /// `replies_dropped` metric.
    replies_dropped: u64,
}

impl Transport {
    fn new() -> Self {
        Self {
            pending: VecDeque::new(),
            running: HashMap::new(),
            suppressed: HashSet::new(),
            queued: VecDeque::new(),
            queued_bytes: 0,
            next_generation: 1,
            initialized: false,
            shutdown: Shutdown::Running,
            replies_dropped: 0,
        }
    }

    /// Queues an error produced by the transport itself (a malformed line, a
    /// rejected id, an overload) or a `ping` reply. These are only produced in
    /// response to client input, so a client flooding requests while not
    /// reading stdout could grow the queue; past
    /// [`MAX_UNANSWERED_ERROR_BACKLOG`] they are dropped.
    fn push_error(&mut self, line: String) {
        if self.pending.len() < MAX_UNANSWERED_ERROR_BACKLOG {
            self.pending.push_back(line);
        } else {
            self.replies_dropped = self.replies_dropped.saturating_add(1);
        }
    }

    /// Answers request `id` with `error`.
    fn reject(&mut self, id: serde_json::Value, error: McpError) -> McpResult<()> {
        let line = encode_line(&JsonRpcOutgoing::error(Some(id), error))?;
        self.push_error(line);
        Ok(())
    }

    /// Answers a message that cannot be tied to a request.
    fn reject_unidentified(&mut self, error: McpError) -> McpResult<()> {
        let line = null_id_error_line(error)?;
        self.push_error(line);
        Ok(())
    }

    /// The flush deadline once every request has answered.
    fn flush_deadline(&self, timings: ShutdownTimings, now: Instant) -> Instant {
        match self.shutdown {
            Shutdown::Running => now + timings.grace,
            Shutdown::Draining { cancel_at } => cancel_at + timings.grace,
            Shutdown::Cancelled { abandon_at } => abandon_at,
        }
    }

    /// Handles one complete, UTF-8, non-empty input line.
    #[expect(
        clippy::too_many_lines,
        reason = "one linear validation of the JSON-RPC message shape"
    )]
    fn handle_message(&mut self, handler: &RdumpServer, text: &str) -> McpResult<()> {
        let value = match serde_json::from_str::<serde_json::Value>(text) {
            Ok(value) => value,
            Err(err) => return self.reject_unidentified(McpError::parse_error(err.to_string())),
        };
        let mut object = match value {
            serde_json::Value::Object(object) => object,
            serde_json::Value::Array(_) => {
                return self.reject_unidentified(McpError::invalid_request(
                    "Batch requests are not supported; send one JSON-RPC object per line",
                ));
            },
            serde_json::Value::Null
            | serde_json::Value::Bool(_)
            | serde_json::Value::Number(_)
            | serde_json::Value::String(_) => {
                return self.reject_unidentified(McpError::invalid_request(
                    "A JSON-RPC message must be an object",
                ));
            },
        };
        let id = match object.remove("id") {
            None => None,
            Some(id) if is_valid_id(&id) => Some(id),
            Some(_) => {
                return self.reject_unidentified(McpError::invalid_request(
                    "Request id must be a string or an integer that fits in 64 bits (not null)",
                ));
            },
        };
        if object.get("jsonrpc").and_then(serde_json::Value::as_str) != Some("2.0") {
            let error = McpError::invalid_request("`jsonrpc` must be \"2.0\"");
            return match id {
                Some(id) => self.reject(id, error),
                None => self.reject_unidentified(error),
            };
        }
        let Some(serde_json::Value::String(method)) = object.remove("method") else {
            let error = McpError::invalid_request("`method` must be a string");
            return match id {
                Some(id) => self.reject(id, error),
                None => self.reject_unidentified(error),
            };
        };
        let params = object.remove("params");
        if params.as_ref().is_some_and(|params| !params.is_object()) {
            return match id {
                Some(id) => self.reject(id, McpError::invalid_params("`params` must be an object")),
                // Notifications are never answered.
                None => Ok(()),
            };
        }
        let request = JsonRpcIncoming {
            jsonrpc: "2.0".to_owned(),
            id,
            method,
            params,
        };

        let Some(request_id) = request.id.clone() else {
            // A notification: never answered and never executed.
            if request.method == "notifications/cancelled"
                && let Some(key) = cancelled_request_id(&request)
            {
                self.cancel(handler, &key);
            }
            return Ok(());
        };

        if request.method == "ping" {
            // Answered here, without an in-flight slot, so a client can tell a
            // busy server from a dead one.
            let line = encode_line(&JsonRpcOutgoing::success(
                Some(request_id),
                serde_json::json!({}),
            ))?;
            self.push_error(line);
            return Ok(());
        }
        if request.method == "initialize" {
            self.initialized = true;
        } else if !self.initialized {
            return self.reject(
                request_id,
                McpError::invalid_request("Server not initialized: send `initialize` first"),
            );
        }

        let key = request_id_key(&request_id);
        if self.running.contains_key(&key) {
            // Two live requests with one id could not be told apart by
            // cancellation or by the client.
            return self.reject(
                request_id,
                McpError::invalid_request(format!("Request id {key} is already in flight")),
            );
        }
        let bytes = text.len();
        if self.queued.len() >= MAX_QUEUED_REQUESTS
            || self.queued_bytes.saturating_add(bytes) > MAX_QUEUED_BYTES
        {
            return self.reject(request_id, McpError::server_overloaded());
        }
        let generation = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1);
        handler.begin_request(handler_key(generation));
        let _previous = self.running.insert(key, generation);
        self.queued_bytes = self.queued_bytes.saturating_add(bytes);
        self.queued.push_back(Queued {
            request,
            generation,
            bytes,
        });
        Ok(())
    }

    /// Handles `notifications/cancelled` for the request whose id key is `key`.
    fn cancel(&mut self, handler: &RdumpServer, key: &str) {
        let Some(&generation) = self.running.get(key) else {
            return;
        };
        if let Some(position) = self
            .queued
            .iter()
            .position(|queued| queued.generation == generation)
        {
            // Never started: forget it; it is not answered.
            if let Some(queued) = self.queued.remove(position) {
                self.queued_bytes = self.queued_bytes.saturating_sub(queued.bytes);
            }
            handler.end_request(&handler_key(generation));
            let _removed = self.running.remove(key);
            return;
        }
        if handler.cancel_request(&handler_key(generation)) {
            // Its reply is suppressed by generation, so the client may reuse
            // the id right away.
            let _newly_suppressed = self.suppressed.insert(generation);
            let _removed = self.running.remove(key);
        }
        // Otherwise the request already finished and its reply is on the way.
    }

    /// Records a finished request's reply; returns the line to send, if any.
    fn finish(&mut self, reply: &Reply) -> McpResult<Option<String>> {
        if self.running.get(&reply.id_key) == Some(&reply.generation) {
            let _removed = self.running.remove(&reply.id_key);
        }
        if self.suppressed.remove(&reply.generation) {
            return Ok(None);
        }
        if !reply.response.should_send() {
            return Ok(None);
        }
        encode_reply(reply).map(Some)
    }

    /// Answers every queued request with a shutdown error (drain expired).
    /// These replies bypass the error backlog bound: there are at most
    /// `MAX_QUEUED_REQUESTS` of them, and each is its request's only answer.
    fn abandon_queued(&mut self, handler: &RdumpServer) -> McpResult<()> {
        while let Some(queued) = self.queued.pop_front() {
            handler.end_request(&handler_key(queued.generation));
            if let Some(id) = queued.request.id {
                let _removed = self.running.remove(&request_id_key(&id));
                let error = McpError::cancelled("The server shut down before the request started");
                self.pending
                    .push_back(encode_line(&JsonRpcOutgoing::error(Some(id), error))?);
            }
        }
        self.queued_bytes = 0;
        Ok(())
    }
}

/// JSON-RPC 2.0 ids: a string or a number; MCP excludes `null`. Numbers must
/// be integers that round-trip exactly (larger values would come back changed).
fn is_valid_id(id: &serde_json::Value) -> bool {
    match id {
        serde_json::Value::String(_) => true,
        serde_json::Value::Number(number) => number.is_i64() || number.is_u64(),
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Array(_)
        | serde_json::Value::Object(_) => false,
    }
}

/// The key the handler tracks a request under. It is unique per request, so a
/// client reusing an id never touches the earlier request's state.
fn handler_key(generation: u64) -> String {
    format!("req-{generation}")
}

/// The senders a request task needs: replies and progress notifications.
type Senders = (mpsc::Sender<Reply>, mpsc::Sender<JsonRpcNotification>);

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
    // The loop's own senders; dropped once stdin is closed and the queue is
    // empty, so the channels close once every request task has finished.
    let mut senders: Option<Senders> = Some((response_tx, notification_tx));
    let in_flight = Arc::new(Semaphore::new(MAX_IN_FLIGHT_REQUESTS));
    let mut line_reader = BoundedLineReader::default();
    let mut state = Transport::new();
    let mut eof = false;
    let mut replies_done = false;
    // When the error backlog filled up without the writer taking a line since.
    let mut stalled_since: Option<Instant> = None;

    loop {
        if state.replies_dropped > 0 {
            handler.record_replies_dropped(std::mem::take(&mut state.replies_dropped));
        }
        // Start queued requests while slots are free.
        while !state.queued.is_empty() {
            let Some(current) = senders.as_ref() else {
                break;
            };
            let Ok(permit) = Arc::clone(&in_flight).try_acquire_owned() else {
                break;
            };
            if let Some(queued) = state.queued.pop_front() {
                state.queued_bytes = state.queued_bytes.saturating_sub(queued.bytes);
                spawn_request(handler, queued, current, permit);
            }
        }
        if eof && state.queued.is_empty() {
            drop(senders.take());
        }
        if replies_done && state.pending.is_empty() {
            return Ok(Some(state.flush_deadline(timings, Instant::now())));
        }
        let room = state.pending.len() < MAX_PENDING_LINES;
        let stall_limit_at = if state.pending.len() >= MAX_UNANSWERED_ERROR_BACKLOG {
            Some(*stalled_since.get_or_insert_with(Instant::now) + OUTPUT_STALL_LIMIT)
        } else {
            stalled_since = None;
            None
        };
        // Reading pauses while the backlog is full, unless the writer stalled.
        let read_paused = stall_limit_at.is_some_and(|at| Instant::now() < at);
        let deadline = match state.shutdown {
            Shutdown::Running => None,
            Shutdown::Draining { cancel_at } => Some(cancel_at),
            Shutdown::Cancelled { abandon_at } => Some(abandon_at),
        };
        let waiting = !state.queued.is_empty() && senders.is_some();
        tokio::select! {
            biased;

            permit = lines.reserve(), if !state.pending.is_empty() => {
                let permit = permit
                    .map_err(|_closed| McpError::internal("stdout writer stopped"))?;
                if let Some(line) = state.pending.pop_front() {
                    permit.send(line);
                }
                stalled_since = None;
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
                if let Some(line) = state.finish(&reply)? {
                    state.pending.push_back(line);
                }
            }

            () = sleep_until_or_forever(deadline), if deadline.is_some() => {
                match state.shutdown {
                    Shutdown::Draining { .. } => {
                        state.abandon_queued(handler)?;
                        handler.cancel_all_requests();
                        state.shutdown = Shutdown::Cancelled {
                            abandon_at: Instant::now() + timings.grace,
                        };
                    },
                    Shutdown::Cancelled { .. } | Shutdown::Running => return Ok(None),
                }
            }

            // Wakes the loop when a slot frees up for a queued request; the
            // permit is returned and taken again at the top of the loop.
            permit = Arc::clone(&in_flight).acquire_owned(), if waiting => {
                drop(permit.map_err(|err| {
                    McpError::internal(format!("Request limiter closed: {err}"))
                })?);
            }

            // Wakes the loop when the stall limit passes, so reading resumes.
            () = sleep_until_or_forever(stall_limit_at), if read_paused => {}

            read = line_reader.read(reader), if !eof && !read_paused => {
                let read = read.map_err(|err| {
                    McpError::internal(format!("Failed to read stdio line: {err}"))
                })?;
                match read {
                    LineRead::Eof => {
                        // Stop reading; keep writing until requests drain.
                        eof = true;
                        state.shutdown = Shutdown::Draining {
                            cancel_at: Instant::now() + timings.drain,
                        };
                    },
                    LineRead::Oversized => {
                        state.reject_unidentified(McpError::invalid_request(format!(
                            "Message exceeds maximum size of {MAX_MESSAGE_SIZE} bytes"
                        )))?;
                    },
                    LineRead::Line => {
                        let bytes = line_reader.take_line();
                        match std::str::from_utf8(&bytes) {
                            Ok(text) if text.trim().is_empty() => {},
                            Ok(text) => state.handle_message(handler, text.trim())?,
                            Err(_) => state.reject_unidentified(McpError::invalid_request(
                                "Message is not valid UTF-8",
                            ))?,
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

/// A finished request task's output.
struct Reply {
    /// Canonical JSON of the client's id.
    id_key: String,
    /// The transport's number for this request.
    generation: u64,
    /// Whether the request was a `tools/call` (an oversized reply becomes a
    /// tool error).
    tool_call: bool,
    response: JsonRpcOutgoing,
}

/// Serializes a reply, replacing it with an error when the line would exceed
/// [`MAX_MESSAGE_SIZE`] (clients that enforce the limit would drop it).
fn encode_reply(reply: &Reply) -> McpResult<String> {
    let line = encode_line(&reply.response)?;
    // The newline written after the line counts toward the limit.
    if line.len() < MAX_MESSAGE_SIZE {
        return Ok(line);
    }
    let message = format!(
        "The response ({} bytes) exceeds the {MAX_MESSAGE_SIZE}-byte stdio message limit and was not sent. Lower `limits.max_total_bytes` or `limits.max_bytes_per_file`, use `output: \"summary\"` or `\"paths\"`, or page with a smaller `limits.max_results`.",
        line.len()
    );
    let id = reply.response.id.clone();
    let replacement = if reply.tool_call {
        JsonRpcOutgoing::success(
            id,
            serde_json::json!({
                "content": [{"type": "text", "text": message}],
                "isError": true,
            }),
        )
    } else {
        JsonRpcOutgoing::error(id, McpError::internal(message))
    };
    encode_line(&replacement)
}

/// The id key named by a `notifications/cancelled` message.
fn cancelled_request_id(request: &JsonRpcIncoming) -> Option<String> {
    request
        .params
        .as_ref()?
        .get("requestId")
        .map(request_id_key)
}

fn spawn_request(
    handler: &RdumpServer,
    queued: Queued,
    senders: &Senders,
    permit: tokio::sync::OwnedSemaphorePermit,
) {
    let handler = handler.clone();
    let (response_tx, notification_tx) = senders.clone();
    let Queued {
        request,
        generation,
        ..
    } = queued;
    let Some(id) = request.id.clone() else {
        // Only requests with an id are queued.
        return;
    };
    let id_key = request_id_key(&id);
    let key = handler_key(generation);
    let tool_call = request.method == "tools/call";
    let progress_token = progress_token(&request);
    let mut ctx = RequestContext::stdio();
    ctx.request_id.clone_from(&key);

    // Detached on purpose: completion is observed through `response_tx`, whose
    // closure (after EOF) tells the transport that every request has finished.
    drop(tokio::spawn(async move {
        let _permit = permit;
        if let Some(progress_token) = progress_token {
            handler.register_progress_sink(key.clone(), progress_token, notification_tx);
        }

        let routing_handler = handler.clone();
        let response = route_isolated(
            async move { route_request(&routing_handler, request, &ctx).await },
            Some(id),
        )
        .await;

        handler.remove_progress_sink(&key);
        handler.end_request(&key);

        // A send error means the writer stopped after a stdout failure; the
        // session is already ending, so the response has nowhere to go.
        drop(
            response_tx
                .send(Reply {
                    id_key,
                    generation,
                    tool_call,
                    response,
                })
                .await,
        );
    }));
}

/// Runs request routing in its own task so a panic in a handler still yields
/// an internal-error response (and the caller's cleanup still runs) instead of
/// leaving the client waiting forever. The panic payload is not sent: it can
/// carry internal details.
async fn route_isolated<F>(routing: F, id: Option<serde_json::Value>) -> JsonRpcOutgoing
where
    F: Future<Output = JsonRpcOutgoing> + Send + 'static,
{
    tokio::spawn(routing).await.unwrap_or_else(|_join_error| {
        JsonRpcOutgoing::error(id, McpError::internal("Request handler failed"))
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

/// The key identifying a request id: its canonical JSON text, so the number
/// `1` and the string `"1"` are different requests.
fn request_id_key(id: &serde_json::Value) -> String {
    id.to_string()
}

/// The progress token of a `search` tool call, as the client sent it (a string
/// or an integer; MCP requires it to be echoed unchanged).
fn progress_token(request: &JsonRpcIncoming) -> Option<serde_json::Value> {
    if request.method != "tools/call" {
        return None;
    }

    let params = request.params.as_ref()?;
    if params.get("name").and_then(serde_json::Value::as_str) != Some("search") {
        return None;
    }

    match params.get("_meta")?.get("progressToken")? {
        token @ (serde_json::Value::String(_) | serde_json::Value::Number(_)) => {
            Some(token.clone())
        },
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
        BoundedLineReader, JsonRpcOutgoing, LineRead, MAX_IN_FLIGHT_REQUESTS, MAX_MESSAGE_SIZE,
        MAX_QUEUED_BYTES, MAX_QUEUED_REQUESTS, Reply, Shutdown, ShutdownTimings, Transport,
        encode_line, encode_reply, route_isolated, serve,
    };
    use crate::RdumpServer;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::Semaphore;

    /// The `initialize` request every session starts with (id `"init"`).
    const INIT: &str = r#"{"jsonrpc":"2.0","id":"init","method":"initialize","params":{"protocolVersion":"2025-11-25","clientInfo":{"name":"t","version":"1"},"capabilities":{}}}"#;

    /// Runs `serve` over `initialize` plus `input` and returns the parsed
    /// output lines (without the `initialize` reply), failing if the session
    /// does not end within `within`.
    async fn serve_lines(
        server: &RdumpServer,
        input: &str,
        timings: ShutdownTimings,
        within: Duration,
    ) -> Vec<serde_json::Value> {
        let input = format!("{INIT}\n{input}");
        serve_raw(server, &input, timings, within)
            .await
            .into_iter()
            .filter(|line| line.get("id") != Some(&serde_json::json!("init")))
            .collect()
    }

    /// Runs `serve` over exactly `input`.
    async fn serve_raw(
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

    fn cancel_line(id: &str) -> String {
        format!(
            r#"{{"jsonrpc":"2.0","method":"notifications/cancelled","params":{{"requestId":{id}}}}}"#
        )
    }

    fn error_code(line: &serde_json::Value) -> Option<i64> {
        line.pointer("/error/code")
            .and_then(serde_json::Value::as_i64)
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

    /// The stdio guide states the transport's request bounds as numbers; they are the values
    /// enforced here (eighth-pass mutation testing: every bound test is relative to the
    /// constants, so a changed constant passed the suite while the guide went stale).
    #[test]
    fn the_stdio_guide_states_the_enforced_request_bounds() {
        let guide = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/mcp-stdio-guide.md"),
        )
        .expect("read the stdio guide");
        let stated = format!(
            "At most {MAX_IN_FLIGHT_REQUESTS} requests execute at once; up to \
             {MAX_QUEUED_REQUESTS} more ({} MiB of request text) wait",
            MAX_QUEUED_BYTES / (1024 * 1024)
        );
        assert_eq!(MAX_QUEUED_BYTES % (1024 * 1024), 0, "a whole number of MiB");
        assert!(
            guide.contains(&stated),
            "the guide no longer says: {stated}"
        );
    }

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
        // to deliver when the grace period ends), and a burst past the queue
        // (reading pauses on the error backlog until the output stall limit).
        for requests in [1_usize, 48, 300, 1_000] {
            let server = RdumpServer::default();
            let input = std::iter::once(INIT.to_owned())
                .chain((1..=requests).map(|id| {
                    format!(
                        r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"rql_reference","arguments":{{}}}}}}"#
                    )
                }))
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
            // Rejections past the queue that could not be delivered are counted.
            let cache = server.session_cache_text();
            let dropped = cache
                .lines()
                .find_map(|line| line.strip_prefix("replies_dropped="))
                .and_then(|count| count.parse::<u64>().ok());
            if requests > 300 {
                assert!(dropped.is_some_and(|count| count > 0), "{cache}");
            } else {
                assert_eq!(dropped, Some(0), "{cache}");
            }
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
        let message = value
            .pointer("/error/message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        assert_eq!(
            message, "Request handler failed",
            "a panic is answered with a generic error, not its payload: {value}"
        );
    }

    /// Audit (a5): with every in-flight slot held, stdin EOF was never read,
    /// so shutdown had no bound.
    #[tokio::test]
    async fn shutdown_is_bounded_with_every_slot_busy() {
        let root = tempfile::tempdir().expect("tempdir");
        let server = server_without_search_slots();
        let input = (1..=MAX_IN_FLIGHT_REQUESTS + 6)
            .map(|id| search_line(&id.to_string(), root.path()))
            .collect::<Vec<_>>()
            .join("\n");
        let timings = ShutdownTimings {
            drain: Duration::from_millis(100),
            grace: Duration::from_millis(100),
        };
        let lines = serve_lines(&server, &input, timings, Duration::from_secs(10)).await;
        assert_eq!(
            lines.len(),
            MAX_IN_FLIGHT_REQUESTS + 6,
            "every request is answered (cancelled) once the drain expires: {lines:?}"
        );
    }

    /// Audit (a6): abandoning a full queue at shutdown queued one error per
    /// request in one go, and every error past the 64-line backlog was dropped,
    /// so those requests never got a reply.
    #[tokio::test]
    async fn shutdown_answers_every_queued_request() {
        let root = tempfile::tempdir().expect("tempdir");
        let server = server_without_search_slots();
        let requests = MAX_IN_FLIGHT_REQUESTS + 200;
        let input = (1..=requests)
            .map(|id| search_line(&id.to_string(), root.path()))
            .collect::<Vec<_>>()
            .join("\n");
        let timings = ShutdownTimings {
            drain: Duration::from_millis(100),
            grace: Duration::from_secs(5),
        };
        let lines = serve_lines(&server, &input, timings, Duration::from_secs(20)).await;
        assert_eq!(
            lines.len(),
            requests,
            "every queued and in-flight request is answered at shutdown"
        );
    }

    /// Audit (a6): a burst of requests past the queue was answered with
    /// `server_overloaded` errors that were silently dropped once 64 of them
    /// waited for stdout, so most of the burst never got any reply.
    #[tokio::test]
    async fn a_burst_past_the_queue_gets_a_reply_for_every_request() {
        let server = RdumpServer::default();
        let requests = 1_000_usize;
        let input = (1..=requests)
            .map(|id| format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/list"}}"#))
            .collect::<Vec<_>>()
            .join("\n");
        let input = format!("{INIT}\n{input}\n");
        let mut reader = tokio::io::BufReader::new(input.as_bytes());
        // A small pipe drained by a reader that starts late, like a client that
        // writes its whole burst before reading.
        let (mut client, mut writer) = tokio::io::duplex(4 * 1024);
        let collect = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let mut output = Vec::new();
            let _read = tokio::io::AsyncReadExt::read_to_end(&mut client, &mut output)
                .await
                .expect("read output");
            output
        });
        let served = tokio::time::timeout(
            Duration::from_secs(30),
            serve(&server, &mut reader, &mut writer, LONG),
        )
        .await
        .expect("the session ends");
        served.expect("serve succeeds");
        drop(writer);
        let output = collect.await.expect("collector");
        let answered: std::collections::HashSet<String> = String::from_utf8(output)
            .expect("utf-8")
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter_map(|line| line.get("id").map(ToString::to_string))
            .collect();
        let missing = (1..=requests)
            .filter(|id| !answered.contains(&id.to_string()))
            .count();
        assert_eq!(missing, 0, "every request in the burst is answered");
    }

    /// Audit (a5): at capacity, `notifications/cancelled`, `ping` and new
    /// requests were not read until a search finished.
    #[tokio::test]
    async fn cancellation_ping_and_requests_are_handled_at_capacity() {
        let root = tempfile::tempdir().expect("tempdir");
        let server = server_without_search_slots();
        let searches = MAX_IN_FLIGHT_REQUESTS + 4;
        let mut input: Vec<String> = (1..=searches)
            .map(|id| search_line(&id.to_string(), root.path()))
            .collect();
        input.push(r#"{"jsonrpc":"2.0","id":"p","method":"ping"}"#.to_owned());
        input.extend((1..=searches).map(|id| cancel_line(&id.to_string())));
        input.push(r#"{"jsonrpc":"2.0","id":999,"method":"tools/list"}"#.to_owned());
        // With 60 s of drain, ending quickly means every search was cancelled.
        let lines = serve_lines(&server, &input.join("\n"), LONG, Duration::from_secs(20)).await;
        let ids: Vec<_> = lines.iter().filter_map(|line| line.get("id")).collect();
        assert_eq!(
            ids,
            vec![&serde_json::json!("p"), &serde_json::json!(999)],
            "cancelled searches are not answered; ping and tools/list are: {lines:?}"
        );
        assert!(
            lines.iter().all(|line| line.get("result").is_some()),
            "{lines:?}"
        );
    }

    /// Runs `serve` over a pipe: sends `initialize`, waits for its reply (so it
    /// no longer holds an in-flight slot), then sends `input` and closes stdin.
    /// Returns the output lines after the `initialize` reply.
    async fn serve_after_init(
        server: &RdumpServer,
        input: &str,
        timings: ShutdownTimings,
        within: Duration,
    ) -> Vec<serde_json::Value> {
        use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
        let (mut client_in, server_in) = tokio::io::duplex(1 << 20);
        let (mut server_out, client_out) = tokio::io::duplex(1 << 20);
        let mut server_in = tokio::io::BufReader::new(server_in);
        let session = async {
            let served = serve(server, &mut server_in, &mut server_out, timings).await;
            drop(server_out);
            served
        };
        let client = async {
            let mut replies = tokio::io::BufReader::new(client_out).lines();
            client_in
                .write_all(format!("{INIT}\n").as_bytes())
                .await
                .expect("send initialize");
            let init = replies.next_line().await.expect("read").expect("reply");
            assert!(init.contains("\"init\""), "{init}");
            let writer = async {
                client_in
                    .write_all(format!("{input}\n").as_bytes())
                    .await
                    .expect("send input");
                drop(client_in);
            };
            let reader = async {
                let mut lines = Vec::new();
                while let Some(line) = replies.next_line().await.expect("read") {
                    lines.push(serde_json::from_str(&line).expect("json output line"));
                }
                lines
            };
            tokio::join!(writer, reader).1
        };
        let (served, lines) = tokio::time::timeout(within, async { tokio::join!(session, client) })
            .await
            .expect("the session ends within the bound");
        served.expect("serve succeeds");
        lines
    }

    /// The ids answered with `server_overloaded` in `lines`.
    fn overloaded_ids(lines: &[serde_json::Value]) -> Vec<serde_json::Value> {
        lines
            .iter()
            .filter(|line| {
                line.pointer("/error/message")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|message| message.contains("overloaded"))
            })
            .filter_map(|line| line.get("id").cloned())
            .collect()
    }

    /// Sixth-pass audit: no test reached `server_overloaded`, so the request
    /// bound on the wait queue could be removed with every test passing.
    #[tokio::test]
    async fn requests_beyond_the_wait_queue_are_overloaded_at_once() {
        let root = tempfile::tempdir().expect("tempdir");
        let server = server_without_search_slots();
        let accepted = MAX_IN_FLIGHT_REQUESTS + MAX_QUEUED_REQUESTS;
        let mut input: Vec<String> = (1..=accepted + 2)
            .map(|id| search_line(&id.to_string(), root.path()))
            .collect();
        input.extend((1..=accepted).map(|id| cancel_line(&id.to_string())));
        // With 60 s of drain, ending quickly means every accepted search was
        // cancelled; only the two over the bound are answered.
        let lines =
            serve_after_init(&server, &input.join("\n"), LONG, Duration::from_secs(30)).await;
        assert_eq!(
            overloaded_ids(&lines),
            vec![
                serde_json::json!(accepted + 1),
                serde_json::json!(accepted + 2)
            ],
            "{lines:?}"
        );
        assert_eq!(lines.len(), 2, "{lines:?}");
    }

    /// Sixth-pass audit: the byte bound on the wait queue was untested too.
    #[tokio::test]
    async fn queued_request_bytes_are_bounded() {
        let root = tempfile::tempdir().expect("tempdir");
        let server = server_without_search_slots();
        let big = |id: usize| {
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": {
                    "name": "search",
                    "arguments": {"query": "ext:rs", "root": root.path()},
                    "_pad": "x".repeat(MAX_QUEUED_BYTES / 4 + 1024),
                },
            })
            .to_string()
        };
        let mut input: Vec<String> = (1..=MAX_IN_FLIGHT_REQUESTS)
            .map(|id| search_line(&id.to_string(), root.path()))
            .collect();
        // Three padded requests fit in the byte budget; the fourth does not,
        // although the queue holds far fewer than its request bound.
        let first_big = MAX_IN_FLIGHT_REQUESTS + 1;
        input.extend((first_big..first_big + 4).map(big));
        input.extend((1..first_big + 3).map(|id| cancel_line(&id.to_string())));
        let lines =
            serve_after_init(&server, &input.join("\n"), LONG, Duration::from_secs(30)).await;
        assert_eq!(
            overloaded_ids(&lines),
            vec![serde_json::json!(first_big + 3)],
            "{lines:?}"
        );
        assert_eq!(lines.len(), 1, "{lines:?}");
    }

    /// Audit (a5): a cancelled id was "already in flight" until its suppressed
    /// reply arrived, so a client could not reuse it.
    #[tokio::test]
    async fn a_cancelled_id_can_be_reused_at_once() {
        let root = tempfile::tempdir().expect("tempdir");
        let server = server_without_search_slots();
        let input = [
            search_line("5", root.path()),
            cancel_line("5"),
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/list"}"#.to_owned(),
        ]
        .join("\n");
        let lines = serve_lines(&server, &input, LONG, Duration::from_secs(20)).await;
        assert_eq!(lines.len(), 1, "only the reused id is answered: {lines:?}");
        let reply = lines.first().expect("one reply");
        assert_eq!(reply.get("id"), Some(&serde_json::json!(5)));
        assert!(
            reply.pointer("/result/tools").is_some(),
            "the new request runs and the old reply stays suppressed: {reply}"
        );
    }

    /// Audit (a5): request methods sent without an id were executed (creating
    /// sessions no one could use or cancel).
    #[tokio::test]
    async fn request_methods_without_an_id_are_not_executed() {
        let root = tempfile::tempdir().expect("tempdir");
        for index in 0..3 {
            std::fs::write(root.path().join(format!("f{index}.rs")), "fn f() {}\n")
                .expect("fixture");
        }
        let server = RdumpServer::default();
        let input = serde_json::json!({
            "jsonrpc": "2.0",
            "method": "tools/call",
            "params": {"name": "search", "arguments": {
                "query": "ext:rs", "root": root.path(), "limits": {"max_results": 1}
            }},
        })
        .to_string();
        let lines = serve_lines(&server, &input, LONG, Duration::from_secs(20)).await;
        assert!(
            lines.is_empty(),
            "notifications are not answered: {lines:?}"
        );
        assert_eq!(
            server
                .session_metrics
                .created
                .load(std::sync::atomic::Ordering::Relaxed),
            0,
            "the search did not run"
        );
    }

    /// JSON-RPC 2.0 / MCP message-shape rules (audit a5).
    #[tokio::test]
    async fn malformed_json_rpc_messages_get_the_standard_errors() {
        let server = RdumpServer::default();
        let cases: [(&str, i64); 10] = [
            (
                r#"{"jsonrpc":"2.0","id":null,"method":"tools/list"}"#,
                -32600,
            ),
            (
                r#"[{"jsonrpc":"2.0","id":1,"method":"tools/list"}]"#,
                -32600,
            ),
            ("[]", -32600),
            (r#"{"id":2,"method":"tools/list"}"#, -32600),
            (r#"{"jsonrpc":"1.0","id":3,"method":"tools/list"}"#, -32600),
            (
                r#"{"jsonrpc":"2.0","id":1.5,"method":"tools/list"}"#,
                -32600,
            ),
            (
                r#"{"jsonrpc":"2.0","id":18446744073709551616,"method":"tools/list"}"#,
                -32600,
            ),
            (
                r#"{"jsonrpc":"2.0","id":{"a":1},"method":"tools/list"}"#,
                -32600,
            ),
            (
                r#"{"jsonrpc":"2.0","id":true,"method":"tools/list"}"#,
                -32600,
            ),
            (
                r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":"str"}"#,
                -32602,
            ),
        ];
        for (line, code) in cases {
            let lines = serve_lines(&server, line, LONG, Duration::from_secs(20)).await;
            assert_eq!(lines.len(), 1, "{line}: {lines:?}");
            let reply = lines.first().expect("one reply");
            assert_eq!(error_code(reply), Some(code), "{line}: {reply}");
        }
        // Ids that cannot be echoed exactly are answered with `"id": null`.
        let unexact = serve_lines(
            &server,
            r#"{"jsonrpc":"2.0","id":18446744073709551616,"method":"tools/list"}"#,
            LONG,
            Duration::from_secs(20),
        )
        .await;
        assert_eq!(
            unexact.first().and_then(|line| line.get("id")),
            Some(&serde_json::Value::Null)
        );
        // The largest u64 is a valid id and comes back unchanged.
        let largest = serve_lines(
            &server,
            r#"{"jsonrpc":"2.0","id":18446744073709551615,"method":"tools/list"}"#,
            LONG,
            Duration::from_secs(20),
        )
        .await;
        assert_eq!(
            largest.first().and_then(|line| line.get("id")),
            Some(&serde_json::json!(18_446_744_073_709_551_615_u64))
        );
    }

    /// MCP lifecycle: only `initialize` and `ping` are served before
    /// `initialize`.
    #[tokio::test]
    async fn requests_before_initialize_are_rejected() {
        let server = RdumpServer::default();
        let input = [
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
            INIT,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
        ]
        .join("\n");
        let lines = serve_raw(&server, &input, LONG, Duration::from_secs(20)).await;
        let find = |id: serde_json::Value| {
            lines
                .iter()
                .find(|line| line.get("id") == Some(&id))
                .cloned()
                .unwrap_or_default()
        };
        assert_eq!(
            error_code(&find(serde_json::json!(1))),
            Some(-32600),
            "{lines:?}"
        );
        assert!(
            find(serde_json::json!(2)).get("result").is_some(),
            "{lines:?}"
        );
        assert!(
            find(serde_json::json!(3)).get("result").is_some(),
            "{lines:?}"
        );
    }

    /// Audit (a5): JSON escaping let one response line reach 2.4x the 10 MiB
    /// message limit; such replies are replaced by an error naming the limit.
    #[test]
    fn oversized_replies_are_replaced_by_an_error() {
        let big = "x".repeat(MAX_MESSAGE_SIZE);
        let reply = |tool_call| Reply {
            id_key: "7".to_owned(),
            generation: 1,
            tool_call,
            response: JsonRpcOutgoing::success(
                Some(serde_json::json!(7)),
                serde_json::json!({ "content": [{"type": "text", "text": big}] }),
            ),
        };
        let tool = encode_reply(&reply(true)).expect("encode");
        assert!(tool.len() < MAX_MESSAGE_SIZE, "replacement fits");
        let tool: serde_json::Value = serde_json::from_str(&tool).expect("json");
        assert_eq!(tool.get("id"), Some(&serde_json::json!(7)));
        assert_eq!(
            tool.pointer("/result/isError"),
            Some(&serde_json::json!(true))
        );
        let other: serde_json::Value =
            serde_json::from_str(&encode_reply(&reply(false)).expect("encode")).expect("json");
        assert!(
            other.get("error").is_some(),
            "non-tool replies become errors: {other}"
        );

        let small = Reply {
            id_key: "8".to_owned(),
            generation: 2,
            tool_call: true,
            response: JsonRpcOutgoing::success(Some(serde_json::json!(8)), serde_json::json!({})),
        };
        let line = encode_reply(&small).expect("encode");
        assert!(
            line.contains(r#""result":{}"#),
            "small replies are unchanged: {line}"
        );
    }

    /// The size limit counts the newline written after the line: a line one
    /// byte under `MAX_MESSAGE_SIZE` is sent unchanged, one of exactly that
    /// size is replaced (eighth-pass mutation testing: `<` vs `<=` survived).
    #[test]
    fn the_reply_size_limit_counts_the_newline() {
        let sized = |len: usize| {
            let base = encode_line(&JsonRpcOutgoing::success(
                Some(serde_json::json!(9)),
                serde_json::json!({ "pad": "" }),
            ))
            .expect("encode")
            .len();
            Reply {
                id_key: "9".to_owned(),
                generation: 3,
                tool_call: true,
                response: JsonRpcOutgoing::success(
                    Some(serde_json::json!(9)),
                    serde_json::json!({ "pad": "x".repeat(len - base) }),
                ),
            }
        };
        let fits = sized(MAX_MESSAGE_SIZE - 1);
        assert_eq!(
            encode_line(&fits.response).expect("encode").len(),
            MAX_MESSAGE_SIZE - 1
        );
        let line = encode_reply(&fits).expect("encode");
        assert_eq!(line.len(), MAX_MESSAGE_SIZE - 1, "sent unchanged");
        let replaced = encode_reply(&sized(MAX_MESSAGE_SIZE)).expect("encode");
        assert!(replaced.len() < 4096, "replaced by the size error");
    }

    /// A `tools/call` whose reply would exceed the message limit comes back as
    /// an `isError` tool result, not a JSON-RPC error (eighth-pass mutation
    /// testing: only `encode_reply` was tested, with a hand-set `tool_call`).
    #[tokio::test]
    async fn an_oversized_tool_reply_becomes_a_tool_error() {
        let root = tempfile::tempdir().expect("tempdir");
        // Each control byte is escaped to six bytes in JSON: 2 MiB of them
        // stays under the 8 MiB result budget but not the 10 MiB line limit.
        std::fs::write(root.path().join("c.txt"), "\u{1}".repeat(2 * 1024 * 1024)).expect("write");
        let call = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "search",
                "arguments": {
                    "query": "ext:txt",
                    "root": root.path(),
                    "output": "full",
                    "limits": {"max_bytes_per_file": 4_194_304_u64, "max_total_bytes": 8_388_608_u64},
                },
            },
        })
        .to_string();
        let lines = serve_lines(
            &RdumpServer::default(),
            &call,
            LONG,
            Duration::from_secs(60),
        )
        .await;
        let reply = lines
            .iter()
            .find(|line| line.get("id") == Some(&serde_json::json!(5)))
            .expect("answered");
        assert_eq!(
            reply.pointer("/result/isError"),
            Some(&serde_json::json!(true)),
            "{reply}"
        );
        assert!(reply.to_string().contains("stdio message limit"), "{reply}");
    }

    /// A `tools/list` request line with id `id`, padded with `pad` bytes.
    fn list_line(id: u64, pad: usize) -> String {
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/list",
            "params": {"_pad": "x".repeat(pad)},
        })
        .to_string()
    }

    /// Eighth-pass mutation testing: the queue bounds are inclusive (a request
    /// that brings the queue to exactly `MAX_QUEUED_BYTES`, or to exactly
    /// `MAX_QUEUED_REQUESTS`, is accepted), and the session tests could not
    /// tell `>` from `>=`.
    #[test]
    fn the_wait_queue_bounds_are_inclusive() {
        let server = RdumpServer::default();
        let mut transport = Transport::new();
        transport.handle_message(&server, INIT).expect("initialize");
        // Nothing is dispatched here, so every request stays queued.
        let mut queued = INIT.len();
        let last = 4_u64;
        for id in 1..last {
            let line = list_line(id, MAX_QUEUED_BYTES / 4);
            queued += line.len();
            transport.handle_message(&server, &line).expect("queue");
        }
        let base = list_line(last, 0).len();
        let exact = list_line(last, MAX_QUEUED_BYTES - queued - base);
        assert_eq!(queued + exact.len(), MAX_QUEUED_BYTES);
        transport.handle_message(&server, &exact).expect("queue");
        assert!(
            transport.pending.is_empty(),
            "filling the byte bound exactly is accepted"
        );
        transport
            .handle_message(&server, &list_line(last + 1, 0))
            .expect("reject");
        assert_eq!(transport.pending.len(), 1, "one byte more is overloaded");

        let mut transport = Transport::new();
        transport.handle_message(&server, INIT).expect("initialize");
        for id in 1..u64::try_from(MAX_QUEUED_REQUESTS).expect("small") {
            transport
                .handle_message(&server, &list_line(id, 0))
                .expect("queue");
        }
        assert_eq!(transport.queued.len(), MAX_QUEUED_REQUESTS);
        assert!(
            transport.pending.is_empty(),
            "the request bound is inclusive"
        );
        transport
            .handle_message(&server, &list_line(100_000, 0))
            .expect("reject");
        assert_eq!(transport.pending.len(), 1);
    }

    /// Eighth-pass mutation testing: the transport-error backlog keeps exactly
    /// `MAX_UNANSWERED_ERROR_BACKLOG` lines and counts each one dropped past it.
    #[test]
    fn the_error_backlog_keeps_exactly_its_bound() {
        let mut transport = Transport::new();
        for index in 0..=super::MAX_UNANSWERED_ERROR_BACKLOG {
            transport.push_error(index.to_string());
        }
        assert_eq!(transport.pending.len(), super::MAX_UNANSWERED_ERROR_BACKLOG);
        assert_eq!(transport.replies_dropped, 1);
    }

    /// Eighth-pass mutation testing: a finished request frees its id, so the
    /// client can send the same id again (inverting the generation check in
    /// `finish` left the id "already in flight" forever, and passed the suite).
    #[test]
    fn a_finished_request_frees_its_id() {
        let server = RdumpServer::default();
        let mut transport = Transport::new();
        transport.handle_message(&server, INIT).expect("initialize");
        let line = list_line(7, 0);
        transport.handle_message(&server, &line).expect("queue");
        let key = super::request_id_key(&serde_json::json!(7));
        let generation = *transport.running.get(&key).expect("tracked");
        let reply = Reply {
            id_key: key.clone(),
            generation,
            tool_call: false,
            response: JsonRpcOutgoing::success(Some(serde_json::json!(7)), serde_json::json!({})),
        };
        assert!(transport.finish(&reply).expect("encode").is_some());
        assert!(!transport.running.contains_key(&key), "the id is free");
        transport
            .handle_message(&server, &line)
            .expect("queue again");
        assert!(
            transport.pending.is_empty(),
            "the reused id is accepted, not rejected as in flight"
        );
    }

    /// The output flush deadline: `grace` after now while running, after the
    /// cancel deadline while draining, and the abandon deadline once cancelled.
    #[test]
    fn flush_deadline_adds_the_grace_period() {
        let timings = ShutdownTimings {
            drain: Duration::from_secs(10),
            grace: Duration::from_secs(3),
        };
        let now = tokio::time::Instant::now();
        let mut transport = Transport::new();
        assert_eq!(
            transport.flush_deadline(timings, now),
            now + Duration::from_secs(3)
        );
        transport.shutdown = Shutdown::Draining {
            cancel_at: now + Duration::from_secs(10),
        };
        assert_eq!(
            transport.flush_deadline(timings, now),
            now + Duration::from_secs(13)
        );
        transport.shutdown = Shutdown::Cancelled {
            abandon_at: now + Duration::from_secs(1),
        };
        assert_eq!(
            transport.flush_deadline(timings, now),
            now + Duration::from_secs(1)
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
