//! Line-delimited JSON-RPC transport over stdin/stdout for the rdump MCP server.
//!
//! Contract (Rust-OE INPUT-1, ACTOR, ASYNC practices):
//! - **Ingress bound:** each request line is accumulated only up to
//!   [`MAX_MESSAGE_SIZE`] bytes (including its newline). Longer lines are
//!   discarded without being buffered and answered with an `invalid_request`
//!   error; the connection stays usable. Lines that are not UTF-8 get the same
//!   treatment.
//! - **Backpressure:** at most `MAX_IN_FLIGHT_REQUESTS` requests execute
//!   concurrently. At capacity the transport stops reading stdin until a request
//!   finishes, so a fast client is slowed by its own pipe instead of growing
//!   server memory.
//! - **Progress notifications** go through a bounded queue of
//!   `NOTIFICATION_QUEUE_CAPACITY`; when it is full, new progress updates are
//!   dropped (progress is advisory). Responses are never dropped.
//! - **Shutdown:** on stdin EOF the transport stops reading, lets every
//!   in-flight request finish, writes its response, and only then runs
//!   `on_shutdown`. A write failure on stdout ends the session immediately.

use std::sync::Arc;

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Semaphore, mpsc};
use turbomcp::CallToolRequest;
use turbomcp::JsonRpcNotification;
use turbomcp::prelude::{McpError, McpHandler, McpResult, RequestContext};
use turbomcp_server::transport::MAX_MESSAGE_SIZE;
use turbomcp_server::{JsonRpcOutgoing, parse_request, route_request};

use crate::RdumpServer;

/// Maximum number of requests executing concurrently on one stdio session.
///
/// Searches are additionally limited by the server's search semaphore
/// (`RDUMP_MCP_MAX_CONCURRENT_SEARCHES`); this bound covers every request kind
/// and caps the memory held by queued request futures and their pending
/// responses at 64 messages of at most [`MAX_MESSAGE_SIZE`] input each. A
/// single MCP client rarely pipelines more than a handful of calls, so 64 only
/// engages for misbehaving or flooding clients. At capacity, stdin is not read
/// until a request completes.
pub(crate) const MAX_IN_FLIGHT_REQUESTS: usize = 64;

/// Capacity of the progress-notification queue between request tasks and the
/// stdout writer. When full, further progress notifications are dropped.
pub(crate) const NOTIFICATION_QUEUE_CAPACITY: usize = 256;

/// Capacity of the response queue between request tasks and the stdout writer.
/// Request tasks wait for space, so responses are never dropped.
const RESPONSE_QUEUE_CAPACITY: usize = 32;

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
/// be read, or if a response cannot be written to stdout.
pub async fn run(handler: RdumpServer) -> McpResult<()> {
    handler.on_initialize().await?;

    let mut reader = BufReader::new(tokio::io::stdin());
    let mut writer = tokio::io::stdout();
    let result = serve(&handler, &mut reader, &mut writer).await;

    handler.on_shutdown().await?;
    result
}

async fn serve<R, W>(handler: &RdumpServer, reader: &mut R, writer: &mut W) -> McpResult<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let (response_tx, mut response_rx) = mpsc::channel::<JsonRpcOutgoing>(RESPONSE_QUEUE_CAPACITY);
    let (notification_tx, mut notification_rx) =
        mpsc::channel::<JsonRpcNotification>(NOTIFICATION_QUEUE_CAPACITY);
    // The loop's own senders; dropped at EOF so the channels close once every
    // in-flight request task has finished.
    let mut senders = Some((response_tx, notification_tx));
    let in_flight = Arc::new(Semaphore::new(MAX_IN_FLIGHT_REQUESTS));
    let mut line_reader = BoundedLineReader::default();

    loop {
        let reading = senders.is_some();
        tokio::select! {
            biased;

            Some(notification) = notification_rx.recv() => {
                write_json_line(writer, &notification).await?;
            }

            response = response_rx.recv() => {
                let Some(response) = response else {
                    // Only reachable after EOF: all request tasks are done.
                    break;
                };
                if response.should_send() {
                    write_json_line(writer, &response).await?;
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
                    },
                    LineRead::Oversized => {
                        drop(permit);
                        write_invalid_request(
                            writer,
                            format!("Message exceeds maximum size of {MAX_MESSAGE_SIZE} bytes"),
                        )
                        .await?;
                    },
                    LineRead::Line => {
                        let bytes = line_reader.take_line();
                        let Ok(text) = std::str::from_utf8(&bytes) else {
                            drop(permit);
                            write_invalid_request(writer, "Message is not valid UTF-8".to_owned())
                                .await?;
                            continue;
                        };
                        let trimmed = text.trim();
                        if trimmed.is_empty() {
                            drop(permit);
                            continue;
                        }
                        match parse_request(trimmed) {
                            Ok(request) => {
                                if let Some((responses, notifications)) = senders.as_ref() {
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
                                write_json_line(writer, &JsonRpcOutgoing::error(None, err)).await?;
                            },
                        }
                    },
                }
            }
        }
    }

    Ok(())
}

fn spawn_request(
    handler: &RdumpServer,
    request: turbomcp_server::JsonRpcIncoming,
    response_tx: mpsc::Sender<JsonRpcOutgoing>,
    notification_tx: mpsc::Sender<JsonRpcNotification>,
    permit: tokio::sync::OwnedSemaphorePermit,
) {
    let handler = handler.clone();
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
        }

        // A send error means the writer stopped after a stdout failure; the
        // session is already ending, so the response has nowhere to go.
        drop(response_tx.send(response).await);
    }));
}

async fn write_invalid_request<W>(writer: &mut W, message: String) -> McpResult<()>
where
    W: AsyncWrite + Unpin,
{
    write_json_line(
        writer,
        &JsonRpcOutgoing::error(None, McpError::invalid_request(message)),
    )
    .await
}

fn request_context(request: &turbomcp_server::JsonRpcIncoming) -> RequestContext {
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

fn progress_token(request: &turbomcp_server::JsonRpcIncoming) -> Option<String> {
    if request.method != "tools/call" {
        return None;
    }

    let params = request.params.as_ref()?;
    let call = serde_json::from_value::<CallToolRequest>(params.clone()).ok()?;
    if call.name != "search" {
        return None;
    }

    match call._meta?.get("progressToken")? {
        serde_json::Value::String(value) => Some(value.clone()),
        serde_json::Value::Number(value) => Some(value.to_string()),
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Array(_)
        | serde_json::Value::Object(_) => None,
    }
}

async fn write_json_line<W, T>(writer: &mut W, value: &T) -> McpResult<()>
where
    W: AsyncWrite + Unpin,
    T: serde::Serialize,
{
    let line = serde_json::to_string(value)
        .map_err(|err| McpError::internal(format!("Failed to serialize stdio payload: {err}")))?;
    writer
        .write_all(line.as_bytes())
        .await
        .map_err(|err| McpError::internal(format!("Failed to write stdio payload: {err}")))?;
    writer
        .write_all(b"\n")
        .await
        .map_err(|err| McpError::internal(format!("Failed to write stdio newline: {err}")))?;
    writer
        .flush()
        .await
        .map_err(|err| McpError::internal(format!("Failed to flush stdio payload: {err}")))?;
    Ok(())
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
