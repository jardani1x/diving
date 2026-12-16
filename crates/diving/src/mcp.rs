//! The MCP face of the engine: the tool list, tool calls and cancellation.
//!
//! Every tool failure is returned as a tool result with `isError: true`, never
//! as a protocol error: clients show protocol errors as opaque failures, and
//! the agent would lose the recovery step that each Diving error carries.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use base64::Engine as _;
use diving_core::{AGENT_GUIDE, Caller, CancelToken, Engine, ToolOutput, tools};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    InitializeResult, JsonObject, ListToolsResult, PaginatedRequestParams, ServerCapabilities,
    ServerConfig, Tool, ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::Value;
use tokio::io::{AsyncRead, ReadBuf};
use tokio::sync::Semaphore;

/// What every agent connection of this process shares: the engine and the
/// calls in progress.
pub struct Hub {
    shared: Arc<Shared>,
}

struct Shared {
    engine: Arc<Engine>,
    tools: Vec<Tool>,
    /// One engine call at a time (the engine is serial). Calls that wait for
    /// their turn wait here, as futures, not as blocked threads.
    turn: Arc<Semaphore>,
    inflight: Arc<AtomicUsize>,
    next_connection: AtomicU64,
    next_call: AtomicU64,
    open: Mutex<HashMap<u64, Open>>,
}

/// A call whose request is still open.
struct Open {
    connection: u64,
    /// The HTTP session (`Mcp-Session-Id`) the request came in, if any.
    session: Option<String>,
    token: CancelToken,
}

impl Shared {
    fn cancel_where(&self, which: impl Fn(&Open) -> bool) {
        let open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        for call in open.values() {
            if which(call) {
                call.token.cancel();
            }
        }
    }
}

impl Hub {
    pub fn new(engine: Arc<Engine>) -> Hub {
        Hub {
            shared: Arc::new(Shared {
                engine,
                tools: tool_list(),
                turn: Arc::new(Semaphore::new(1)),
                inflight: Arc::new(AtomicUsize::new(0)),
                next_connection: AtomicU64::new(1),
                next_call: AtomicU64::new(1),
                open: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// The MCP server for a new agent connection. When the last clone of it
    /// is dropped (the agent disconnected, or its HTTP session ended), its
    /// open calls are cancelled and its "allow for this session" answers end.
    pub fn connect(&self) -> DivingServer {
        let id = self.shared.next_connection.fetch_add(1, Ordering::SeqCst);
        DivingServer {
            connection: Arc::new(Connection {
                id,
                shared: self.shared.clone(),
            }),
        }
    }

    /// Cancel every open call, e.g. because the server is shutting down:
    /// Diving must not keep acting for agents that are gone.
    pub fn cancel_all(&self) {
        self.shared.cancel_where(|_| true);
    }

    /// Cancel the calls of an HTTP session that its client is ending
    /// (`DELETE`): rmcp would let them run on for up to 5 s.
    pub fn cancel_session(&self, session: &str) {
        self.shared
            .cancel_where(|c| c.session.as_deref() == Some(session));
    }

    /// Tool calls still running (their threads cannot be aborted; a stop or
    /// a cancel makes them end at the next check).
    pub fn inflight(&self) -> Arc<AtomicUsize> {
        self.shared.inflight.clone()
    }
}

/// One agent connection: an stdio session, or an HTTP session.
struct Connection {
    id: u64,
    shared: Arc<Shared>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        let id = self.id;
        self.shared.cancel_where(|c| c.connection == id);
        self.shared.engine.end_connection(id);
    }
}

/// The MCP server of one agent connection. Clones share the connection.
#[derive(Clone)]
pub struct DivingServer {
    connection: Arc<Connection>,
}

impl DivingServer {
    /// Cancel this connection's open calls (its input ended).
    pub fn cancel_calls(&self) {
        let id = self.connection.id;
        self.connection.shared.cancel_where(|c| c.connection == id);
    }

    /// Who is calling, from the client's self-description.
    fn caller(&self, context: &RequestContext<RoleServer>) -> Caller {
        let name = context
            .client_info()
            .map(|info| {
                info.title
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or(info.name)
            })
            .unwrap_or_default();
        Caller::new(&name, self.connection.id)
    }
}

/// The tool definitions in MCP form.
pub fn tool_list() -> Vec<Tool> {
    tools::definitions()
        .into_iter()
        .map(|d| {
            let schema = match d.schema {
                Value::Object(map) => map,
                _ => JsonObject::new(),
            };
            Tool::new(d.name, d.description, Arc::new(schema))
                .with_title(d.title)
                .with_annotations(
                    ToolAnnotations::new()
                        .read_only(d.read_only)
                        .destructive(d.destructive)
                        .open_world(d.open_world),
                )
        })
        .collect()
}

/// The `Mcp-Session-Id` of a request that came over HTTP.
fn http_session(context: &RequestContext<RoleServer>) -> Option<String> {
    let parts = context.extensions.get::<axum::http::request::Parts>()?;
    let id = parts.headers.get("mcp-session-id")?.to_str().ok()?;
    Some(id.to_string())
}

/// A tool output as an MCP result: the text, then the image if there is one.
pub fn to_result(out: ToolOutput) -> CallToolResult {
    let mut content = vec![ContentBlock::text(out.text)];
    if let Some(img) = out.image {
        let data = base64::engine::general_purpose::STANDARD.encode(&img.data);
        content.push(ContentBlock::image(data, img.mime));
    }
    if out.is_error {
        CallToolResult::error(content)
    } else {
        CallToolResult::success(content)
    }
}

/// An open call. Dropping it cancels the engine call, whatever the reason the
/// request went away: the client cancelled it, the connection closed, or the
/// server is shutting down. Cancelling a finished call does nothing.
struct OpenCall {
    shared: Arc<Shared>,
    id: u64,
    token: CancelToken,
}

impl OpenCall {
    fn open(shared: &Arc<Shared>, connection: u64, session: Option<String>) -> OpenCall {
        let id = shared.next_call.fetch_add(1, Ordering::SeqCst);
        let token = CancelToken::new();
        shared
            .open
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                id,
                Open {
                    connection,
                    session,
                    token: token.clone(),
                },
            );
        OpenCall {
            shared: shared.clone(),
            id,
            token,
        }
    }
}

impl Drop for OpenCall {
    fn drop(&mut self) {
        self.token.cancel();
        self.shared
            .open
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
    }
}

/// Counts a running call until its thread finishes.
struct Inflight(Arc<AtomicUsize>);

impl Inflight {
    fn start(counter: &Arc<AtomicUsize>) -> Inflight {
        counter.fetch_add(1, Ordering::SeqCst);
        Inflight(counter.clone())
    }
}

impl Drop for Inflight {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl ServerHandler for DivingServer {
    fn get_info(&self) -> ServerConfig {
        InitializeResult::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new("diving", env!("CARGO_PKG_VERSION")).with_title("Diving"),
            )
            .with_instructions(AGENT_GUIDE)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(
            self.connection.shared.tools.clone(),
        ))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let shared = &self.connection.shared;
        let name = request.name.to_string();
        let args = Value::Object(request.arguments.unwrap_or_default());
        let caller = self.caller(&context);
        let call = OpenCall::open(shared, caller.connection, http_session(&context));
        // Wait for the engine's turn without holding a thread. A call
        // cancelled while it waits keeps its place: the engine then logs it as
        // cancelled without running it (every call is audited).
        let wait = shared.turn.clone().acquire_owned();
        tokio::pin!(wait);
        let turn = tokio::select! {
            t = &mut wait => t,
            _ = context.ct.cancelled() => {
                call.token.cancel();
                wait.await
            }
        };
        let turn = turn.map_err(|_| ErrorData::internal_error("Diving is shutting down", None))?;
        let token = call.token.clone();
        let engine = shared.engine.clone();
        let running = Inflight::start(&shared.inflight);
        let mut task = tokio::task::spawn_blocking(move || {
            // The turn ends when the engine call does, not when the request
            // goes away: the next call must not start while this one runs.
            let _turn = turn;
            let _running = running;
            engine.call_as(&caller, &name, args, &token)
        });
        let joined = tokio::select! {
            r = &mut task => r,
            _ = context.ct.cancelled() => {
                call.token.cancel();
                task.await
            }
        };
        drop(call);
        let out = joined
            .map_err(|e| ErrorData::internal_error(format!("tool call failed: {e}"), None))?;
        Ok(to_result(out).into())
    }
}

/// A reader that runs a callback once, when the input ends or fails: for
/// stdio, the moment the agent app closes the connection.
pub struct WatchEnd<R> {
    inner: R,
    on_end: Option<Box<dyn FnOnce() + Send>>,
}

impl<R> WatchEnd<R> {
    pub fn new(inner: R, on_end: impl FnOnce() + Send + 'static) -> WatchEnd<R> {
        WatchEnd {
            inner,
            on_end: Some(Box::new(on_end)),
        }
    }

    fn ended(&mut self) {
        if let Some(f) = self.on_end.take() {
            f();
        }
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for WatchEnd<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let polled = Pin::new(&mut self.inner).poll_read(cx, buf);
        match &polled {
            Poll::Ready(Ok(())) if buf.filled().len() == before && buf.remaining() > 0 => {
                self.ended()
            }
            Poll::Ready(Err(_)) => self.ended(),
            _ => {}
        }
        polled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use diving_core::EncodedImage;

    #[test]
    fn every_tool_is_listed_with_its_flags() {
        let defs = tools::definitions();
        let listed = tool_list();
        assert_eq!(listed.len(), defs.len());
        assert_eq!(listed.len(), 18);
        for (t, d) in listed.iter().zip(defs.iter()) {
            assert_eq!(t.name, d.name);
            assert_eq!(t.title.as_deref(), Some(d.title));
            assert_eq!(t.input_schema.get("type"), Some(&Value::from("object")));
            let a = t.annotations.as_ref().expect("annotations");
            assert_eq!(a.read_only_hint, Some(d.read_only), "{}", d.name);
            assert_eq!(a.destructive_hint, Some(d.destructive), "{}", d.name);
            assert_eq!(a.open_world_hint, Some(d.open_world), "{}", d.name);
        }
    }

    #[test]
    fn outputs_become_text_then_image() {
        let ok = to_result(ToolOutput {
            text: "done".into(),
            image: Some(EncodedImage {
                mime: "image/png",
                data: vec![1, 2, 3],
                width: 1,
                height: 1,
            }),
            is_error: false,
        });
        assert_eq!(ok.is_error, Some(false));
        assert_eq!(ok.content.len(), 2);
        let v = serde_json::to_value(&ok.content).unwrap();
        assert_eq!(v[0]["text"], "done");
        assert_eq!(v[1]["type"], "image");
        assert_eq!(v[1]["data"], "AQID");
        assert_eq!(v[1]["mimeType"], "image/png");

        let err = to_result(ToolOutput {
            text: "invalid_arguments: no\nNext step: fix it".into(),
            image: None,
            is_error: true,
        });
        assert_eq!(err.is_error, Some(true));
        assert_eq!(err.content.len(), 1);
    }
}
