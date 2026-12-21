//! Shared test helpers: load the vendored Seestar session corpus and replay it
//! through a localhost mock telescope.
//!
//! The corpus lives at `tests/fixtures/sessions/<name>/control.jsonl` (see the
//! README there). Each line is one captured control-channel message. We use it
//! two ways:
//!
//!   * [`Session`] exposes the recorded client commands and telescope
//!     messages directly, for pure-parsing assertions; and
//!   * [`ReplayServer`] stands up a TCP mock that speaks the Seestar wire
//!     protocol (newline-delimited JSON-RPC) and answers a real
//!     `scopinator_seestar::SeestarClient` with the *recorded* responses and
//!     async events — i.e. an end-to-end replay of traffic that actually
//!     happened on the wire. A test can also say what a method does
//!     instead ([`Reply`]): answer something else, answer with a device
//!     error, say nothing, or drop the link; and it can silence or drop
//!     everything, to stand for a telescope that has gone away.

#![allow(dead_code)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};

/// One captured control-channel message.
#[derive(Debug, Clone, Deserialize)]
pub struct Record {
    pub timestamp: f64,
    pub direction: String,
    /// The raw JSON-RPC payload, as a string (JSON-within-JSON).
    pub raw: String,
}

impl Record {
    pub fn is_client(&self) -> bool {
        self.direction == "client"
    }
    pub fn is_telescope(&self) -> bool {
        self.direction == "telescope"
    }
    /// Parse the embedded `raw` payload into a JSON value.
    pub fn message(&self) -> Value {
        serde_json::from_str(&self.raw)
            .unwrap_or_else(|e| panic!("corpus has malformed raw JSON: {e}\n  raw = {}", self.raw))
    }
}

/// A loaded session: its directory name plus all parsed records.
pub struct Session {
    pub name: String,
    pub records: Vec<Record>,
}

impl Session {
    pub fn client_messages(&self) -> impl Iterator<Item = Value> + '_ {
        self.records.iter().filter(|r| r.is_client()).map(|r| r.message())
    }
    pub fn telescope_messages(&self) -> impl Iterator<Item = Value> + '_ {
        self.records.iter().filter(|r| r.is_telescope()).map(|r| r.message())
    }
    /// Telescope→app messages that are async events (carry an `Event` field).
    pub fn events(&self) -> Vec<Value> {
        self.telescope_messages()
            .filter(|m| m.get("Event").is_some())
            .collect()
    }
    /// Telescope→app messages that are command responses (`id` + `code`/`result`).
    pub fn responses(&self) -> Vec<Value> {
        self.telescope_messages()
            .filter(|m| m.get("id").is_some() && (m.get("code").is_some() || m.get("result").is_some()))
            .collect()
    }
    /// First recorded response for `method`, if any.
    pub fn response_for(&self, method: &str) -> Option<Value> {
        self.responses()
            .into_iter()
            .find(|m| m.get("method").and_then(Value::as_str) == Some(method))
    }
}

/// Absolute path to `tests/fixtures/sessions`, resolved from this crate's manifest.
pub fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("sessions")
}

/// Load one named session from the vendored corpus.
pub fn load_session(name: &str) -> Session {
    let path = corpus_dir().join(name).join("control.jsonl");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read session {}: {e}", path.display()));
    let records = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<Record>(l).expect("parse corpus record"))
        .collect();
    Session { name: name.to_string(), records }
}

/// Names of every vendored session directory, sorted.
pub fn session_names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(corpus_dir())
        .expect("read corpus dir")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.join("control.jsonl").is_file())
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect();
    names.sort();
    assert!(!names.is_empty(), "vendored session corpus is empty");
    names
}

/// Load every vendored session.
pub fn load_all_sessions() -> Vec<Session> {
    session_names().iter().map(|n| load_session(n)).collect()
}

// ============================================================================
// ReplayServer: a localhost mock telescope that answers a real SeestarClient
// with the recorded responses/events from a captured session.
// ============================================================================

/// What the mock does with one call of a method.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    /// The response recorded for the method, or a bare success when the
    /// session has none.
    Recorded,
    /// Code 0 with this `result`.
    Result(Value),
    /// This whole response; the request's `id` is put in.
    Response(Value),
    /// A device error: this code and message, no result.
    Error(i64, String),
    /// Take the request and never answer.
    Silent,
    /// Close the connection without answering.
    Drop,
}

/// What a method does: the reply for each call in turn (the last one for
/// every call after), then these events after each answer.
#[derive(Debug, Clone, Default)]
struct Plan {
    replies: Vec<Reply>,
    calls: usize,
    events: Vec<Value>,
}

/// What the mock does when it receives a method: answer with `response`
/// (the recorded one, or a bare success, when `None`), then push `events`
/// in order. For [`ReplayServer::start_scripted`].
#[derive(Clone, Default)]
pub struct Scripted {
    pub response: Option<Value>,
    pub events: Vec<Value>,
}

struct Shared {
    /// method -> recorded response template; the request's `id` is substituted in.
    responses: HashMap<String, Value>,
    /// Recorded async events, pushed to each control connection after connect.
    events: Vec<Value>,
    /// Every client message the mock has received, in order.
    received: Mutex<Vec<Value>>,
    /// What a test said a method does, in place of the recorded response.
    plans: Mutex<HashMap<String, Plan>>,
    /// While set, nothing is answered and no event is pushed.
    silent: AtomicBool,
    /// Control connections accepted so far.
    connections: AtomicUsize,
    /// Changing this closes every open control connection.
    drop_generation: watch::Sender<u64>,
}

impl Shared {
    /// The reply for this call of `method`, and the events to push after it.
    fn next(&self, method: &str) -> (Reply, Vec<Value>) {
        let mut plans = self.plans.lock().unwrap();
        let Some(plan) = plans.get_mut(method) else {
            return (Reply::Recorded, Vec::new());
        };
        let index = plan.calls.min(plan.replies.len().saturating_sub(1));
        plan.calls += 1;
        let reply = plan.replies.get(index).cloned().unwrap_or(Reply::Recorded);
        (reply, plan.events.clone())
    }
}

/// Handle to a running replay mock. Drop it to stop accepting new connections.
pub struct ReplayServer {
    pub control_addr: SocketAddr,
    pub imaging_addr: SocketAddr,
    shared: Arc<Shared>,
}

impl ReplayServer {
    /// Start a mock telescope that replays `session`.
    pub async fn start(session: &Session) -> Self {
        Self::start_scripted(session, HashMap::new()).await
    }

    /// [`start`](Self::start), with some methods doing what the test says.
    pub async fn start_scripted(session: &Session, scripted: HashMap<String, Scripted>) -> Self {
        let mut responses = HashMap::new();
        for resp in session.responses() {
            if let Some(method) = resp.get("method").and_then(Value::as_str) {
                // Keep the first recorded response per method (initial state).
                responses.entry(method.to_string()).or_insert(resp);
            }
        }
        let plans = scripted
            .into_iter()
            .map(|(method, s)| {
                let reply = s.response.map_or(Reply::Recorded, Reply::Response);
                let plan = Plan {
                    replies: vec![reply],
                    calls: 0,
                    events: s.events,
                };
                (method, plan)
            })
            .collect();

        let shared = Arc::new(Shared {
            responses,
            events: session.events(),
            received: Mutex::new(Vec::new()),
            plans: Mutex::new(plans),
            silent: AtomicBool::new(false),
            connections: AtomicUsize::new(0),
            drop_generation: watch::channel(0).0,
        });

        let control = TcpListener::bind("127.0.0.1:0").await.expect("bind control");
        let imaging = TcpListener::bind("127.0.0.1:0").await.expect("bind imaging");
        let control_addr = control.local_addr().unwrap();
        let imaging_addr = imaging.local_addr().unwrap();

        // Control accept loop.
        {
            let shared = Arc::clone(&shared);
            tokio::spawn(async move {
                while let Ok((stream, _)) = control.accept().await {
                    shared.connections.fetch_add(1, Ordering::SeqCst);
                    let shared = Arc::clone(&shared);
                    tokio::spawn(async move { serve_control(stream, shared).await });
                }
            });
        }
        // Imaging accept loop — accept and drain so the imaging task stays quiet.
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = imaging.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    use tokio::io::AsyncReadExt;
                    while let Ok(n) = stream.read(&mut buf).await {
                        if n == 0 {
                            break;
                        }
                    }
                });
            }
        });

        ReplayServer { control_addr, imaging_addr, shared }
    }

    /// Every client message the mock has received so far.
    pub fn received(&self) -> Vec<Value> {
        self.shared.received.lock().unwrap().clone()
    }

    /// Number of recorded events this mock will push on connect.
    pub fn event_count(&self) -> usize {
        self.shared.events.len()
    }

    // ---- Scripting: what a method does from now on ----------------------

    /// Each call of `method` gets the next of these; the last one repeats.
    /// Counting starts again from the first.
    pub fn respond_seq(&self, method: &str, replies: Vec<Reply>) {
        let mut plans = self.shared.plans.lock().unwrap();
        let plan = plans.entry(method.to_string()).or_default();
        plan.replies = replies;
        plan.calls = 0;
    }

    /// Every call of `method` is answered with code 0 and this `result`.
    pub fn respond(&self, method: &str, result: Value) {
        self.respond_seq(method, vec![Reply::Result(result)]);
    }

    /// Every call of `method` is answered with a device error.
    pub fn respond_error(&self, method: &str, code: i64, message: &str) {
        self.respond_seq(method, vec![Reply::Error(code, message.to_string())]);
    }

    /// `method` is taken and never answered.
    pub fn silent_on(&self, method: &str) {
        self.respond_seq(method, vec![Reply::Silent]);
    }

    /// The connection is closed when `method` arrives.
    pub fn drop_on(&self, method: &str) {
        self.respond_seq(method, vec![Reply::Drop]);
    }

    /// `method` goes back to its recorded response.
    pub fn reset(&self, method: &str) {
        self.shared.plans.lock().unwrap().remove(method);
    }

    /// While `true`, the mock answers nothing and pushes nothing: a
    /// telescope that is there on the network and says nothing. Requests
    /// are still recorded. A method a test has scripted (`respond`,
    /// `respond_seq`, ...) still does what its script says.
    pub fn silence(&self, silent: bool) {
        self.shared.silent.store(silent, Ordering::SeqCst);
    }

    /// Close every open control connection. New ones are still accepted.
    pub fn drop_connections(&self) {
        self.shared.drop_generation.send_modify(|g| *g += 1);
    }

    /// Control connections accepted so far: 1 after the first connect, one
    /// more for each reconnect.
    pub fn connection_count(&self) -> usize {
        self.shared.connections.load(Ordering::SeqCst)
    }

    /// How many requests with this method have arrived.
    pub fn count(&self, method: &str) -> usize {
        self.received()
            .iter()
            .filter(|m| m["method"].as_str() == Some(method))
            .count()
    }
}

async fn serve_control(stream: TcpStream, shared: Arc<Shared>) {
    let (read_half, mut write_half) = stream.into_split();
    let mut dropped = shared.drop_generation.subscribe();

    // Single writer task drains an mpsc channel so the reader and the
    // event-pusher can both write to the socket without interleaving bytes.
    let (out_tx, mut out_rx) = mpsc::channel::<String>(256);
    let writer = tokio::spawn(async move {
        while let Some(mut line) = out_rx.recv().await {
            if !line.ends_with('\n') {
                line.push('\n');
            }
            if write_half.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
    });

    // Push recorded async events shortly after the connection opens.
    {
        let events = shared.events.clone();
        let out_tx = out_tx.clone();
        let shared = Arc::clone(&shared);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
            for ev in events {
                if shared.silent.load(Ordering::SeqCst) {
                    break;
                }
                if out_tx.send(ev.to_string()).await.is_err() {
                    break;
                }
            }
        });
    }

    // Read client commands; reply with the recorded response per method.
    let mut lines = BufReader::new(read_half).lines();
    loop {
        let line = tokio::select! {
            _ = dropped.changed() => break,
            line = lines.next_line() => match line {
                Ok(Some(line)) => line,
                _ => break,
            },
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        shared.received.lock().unwrap().push(msg.clone());

        let id = msg.get("id").cloned().unwrap_or(json!(0));
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");

        // What a test said about this method holds even while the mock is
        // otherwise silent.
        let planned = shared.plans.lock().unwrap().contains_key(method);
        if !planned && shared.silent.load(Ordering::SeqCst) {
            continue;
        }
        let (reply, events) = shared.next(method);
        let mut response = match reply {
            Reply::Silent => continue,
            Reply::Drop => break,
            Reply::Recorded => shared.responses.get(method).cloned().unwrap_or_else(|| {
                // Unmodeled / fire-and-forget command: synthesize a bare success so
                // the client's correlation (and heartbeats) don't time out.
                json!({"jsonrpc": "2.0", "method": method, "code": 0, "result": {}})
            }),
            Reply::Result(result) => {
                json!({"jsonrpc": "2.0", "method": method, "code": 0, "result": result})
            }
            Reply::Response(response) => response,
            Reply::Error(code, message) => {
                json!({"jsonrpc": "2.0", "method": method, "code": code, "error": message, "result": null})
            }
        };
        if let Some(obj) = response.as_object_mut() {
            obj.insert("id".to_string(), id);
        }
        if out_tx.send(response.to_string()).await.is_err() {
            break;
        }
        for event in events {
            if out_tx.send(event.to_string()).await.is_err() {
                break;
            }
        }
    }

    // Closing the write half is what the client sees as the link going down.
    drop(out_tx);
    writer.abort();
    let _ = writer.await;
}

// ============================================================================
// An app state talking to the mock
// ============================================================================

/// A client connected to `server`, giving up on a request after `patience`.
pub async fn client_for(
    server: &ReplayServer,
    imaging_addr: SocketAddr,
    patience: std::time::Duration,
) -> scopinator_seestar::SeestarClient {
    use scopinator_seestar::{SeestarClient, SeestarConfig};
    let config = SeestarConfig {
        interop_key: None,
        response_timeout: Some(patience),
        ..Default::default()
    };
    let client = SeestarClient::connect_with_ports_and_config(
        std::net::Ipv4Addr::LOCALHOST,
        server.control_addr,
        imaging_addr,
        config,
    )
    .await
    .expect("client should connect to the replay mock");
    client
        .wait_for_connection(std::time::Duration::from_secs(5))
        .await
        .expect("control link should come up");
    client
}

/// An `AppState` with one telescope, "t1", at the mock's address, with this
/// client (or none) and this status.
pub fn state_with(
    server: &ReplayServer,
    client: Option<scopinator_seestar::SeestarClient>,
    status: eesc_lib::state::ConnectionStatus,
) -> eesc_lib::state::AppState {
    let state = eesc_lib::state::AppState::default();
    state.telescopes.write().insert(
        "t1".to_string(),
        eesc_lib::state::TelescopeConnection {
            id: "t1".to_string(),
            host: "127.0.0.1".to_string(),
            port: server.control_addr.port(),
            protocol: "seestar".to_string(),
            name: "mock".to_string(),
            status,
            client: client.map(Arc::new),
        },
    );
    state
}

/// Wait until `done` says so, looking every few milliseconds; panics with
/// `what` after `limit`.
pub async fn until(what: &str, limit: std::time::Duration, mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + limit;
    while !done() {
        assert!(std::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// Ask the web server, as a browser does: `POST /api/<command>`. The answer
/// is `{ status, body }`.
pub async fn ask_web(state: &eesc_lib::state::AppState, command: &str, request: &Value) -> Value {
    use tower::ServiceExt;
    let router = eesc_lib::web::create_router(Arc::new(state.clone()), None);
    let http = axum::http::Request::post(format!("/api/{command}"))
        .header("content-type", "application/json")
        .body(axum::body::Body::from(request.to_string()))
        .unwrap();
    let response = router.oneshot(http).await.unwrap();
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    json!({ "status": status, "body": body })
}
