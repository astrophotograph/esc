//! The event bus: what commands and telescopes put on it, and the web
//! server's `/events` stream that reads it.

mod common;

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use common::{load_session, ReplayServer};
use eesc_lib::core::events::{BusEvent, BusEvents, DEVICE_EVENT};
use eesc_lib::core::{dispatch, Ctx};
use eesc_lib::state::{AppState, ConnectionStatus, TelescopeConnection};
use scopinator_seestar::{SeestarClient, SeestarConfig};
use serde_json::{json, Value};

const SESSION: &str = "s30_fw706_small";

/// An `AppState` with one connected telescope, "t1", talking to `server`.
async fn state_connected_to(server: &ReplayServer) -> AppState {
    let config = SeestarConfig {
        interop_key: None,
        response_timeout: Some(Duration::from_secs(2)),
        ..Default::default()
    };
    let client = SeestarClient::connect_with_ports_and_config(
        Ipv4Addr::LOCALHOST,
        server.control_addr,
        server.imaging_addr,
        config,
    )
    .await
    .expect("client should connect to the replay mock");
    client
        .wait_for_connection(Duration::from_secs(2))
        .await
        .expect("control link should come up");

    let state = AppState::default();
    state.telescopes.write().insert(
        "t1".to_string(),
        TelescopeConnection {
            id: "t1".to_string(),
            host: "127.0.0.1".to_string(),
            port: server.control_addr.port(),
            protocol: "seestar".to_string(),
            name: "mock".to_string(),
            status: ConnectionStatus::Connected,
            client: Some(Arc::new(client)),
        },
    );
    state
}

use axum::body::Body;
use axum::http::{Request, StatusCode};
use futures::StreamExt;
use tokio::sync::broadcast;
use tower::ServiceExt;

/// The next event on a subscription, or a panic after two seconds.
async fn next(events: &mut broadcast::Receiver<BusEvent>) -> BusEvent {
    tokio::time::timeout(Duration::from_secs(2), events.recv())
        .await
        .expect("an event within two seconds")
        .expect("the bus is open")
}

#[tokio::test]
async fn a_command_puts_its_response_on_the_bus() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let mut events = state.bus.subscribe();
    let sink = BusEvents(state.bus.clone());
    let ctx = Ctx {
        state: &state,
        events: &sink,
    };

    dispatch(
        &ctx,
        "goto_target",
        json!({ "telescopeId": "t1", "ra": 16.69, "dec": 36.46 }),
    )
    .await
    .unwrap();

    let event = next(&mut events).await;
    assert_eq!(event.name, "command:response");
    assert_eq!(event.telescope_id.as_deref(), Some("t1"));
    assert_eq!(event.payload["command"], "goto", "{}", event.payload);
}

#[tokio::test]
async fn a_refusal_by_the_guard_is_on_the_bus() {
    let state = AppState::default();
    let mut events = state.bus.subscribe();
    let sink = BusEvents(state.bus.clone());
    let ctx = Ctx {
        state: &state,
        events: &sink,
    };
    let err = dispatch(
        &ctx,
        "goto_target",
        json!({ "telescopeId": "t1", "ra": 30.0, "dec": 0.0 }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "guard_refused");

    let event = next(&mut events).await;
    assert_eq!(event.name, "guard:refused");
    assert_eq!(event.telescope_id.as_deref(), Some("t1"));
    assert_eq!(event.payload["rule"], "goto_range", "{}", event.payload);
}

#[tokio::test]
async fn publishing_with_nobody_listening_does_not_fail_the_command() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    assert_eq!(state.bus.receiver_count(), 0);
    let sink = BusEvents(state.bus.clone());
    let ctx = Ctx {
        state: &state,
        events: &sink,
    };
    dispatch(
        &ctx,
        "goto_target",
        json!({ "telescopeId": "t1", "ra": 16.69, "dec": 36.46 }),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn a_connected_telescope_s_events_reach_the_bus_under_its_id() {
    let session = load_session(SESSION);
    let recorded: Vec<String> = session
        .events()
        .iter()
        .map(|e| e["Event"].as_str().unwrap().to_string())
        .collect();
    assert!(!recorded.is_empty());
    let server = ReplayServer::start(&session).await;

    let state = AppState::default();
    let mut events = state.bus.subscribe();
    let sink = BusEvents(state.bus.clone());
    let ctx = Ctx {
        state: &state,
        events: &sink,
    };
    dispatch(
        &ctx,
        "connect_telescope",
        json!({ "telescopeId": "scope-7", "host": "127.0.0.1", "port": server.control_addr.port() }),
    )
    .await
    .unwrap();

    // Everything the mock pushed after the link opened, and the connection
    // itself, in whatever order they came
    let mut device = Vec::new();
    let mut connected = false;
    while device.len() < recorded.len() || !connected {
        let event = next(&mut events).await;
        assert_eq!(event.telescope_id.as_deref(), Some("scope-7"), "{event:?}");
        if event.name == DEVICE_EVENT {
            device.push(event.payload["Event"].as_str().unwrap().to_string());
        } else {
            assert_eq!(event.name, "telescope:connected");
            connected = true;
        }
    }
    assert_eq!(device, recorded);

    // Disconnecting ends the forwarding: the bus has only this test's
    // senders left once the client is gone
    dispatch(
        &ctx,
        "disconnect_telescope",
        json!({ "telescopeId": "scope-7" }),
    )
    .await
    .unwrap();
    assert_eq!(next(&mut events).await.name, "telescope:disconnected");
}

// ---------------------------------------------------------------------------
// GET /events
// ---------------------------------------------------------------------------

/// An open `/events` stream, read one message at a time.
struct EventStream {
    body: axum::body::BodyDataStream,
    buffer: String,
}

impl EventStream {
    async fn open(state: &Arc<AppState>, uri: &str) -> Self {
        let router = eesc_lib::web::create_router(state.clone(), None);
        let response = router
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()["content-type"].to_str().unwrap(),
            "text/event-stream"
        );
        Self {
            body: response.into_body().into_data_stream(),
            buffer: String::new(),
        }
    }

    /// The next message as (`event:`, `data:` parsed), skipping keep-alives.
    async fn message(&mut self) -> (String, Value) {
        loop {
            if let Some(end) = self.buffer.find("\n\n") {
                let block: String = self.buffer.drain(..end + 2).collect();
                let field = |name: &str| {
                    block
                        .lines()
                        .find_map(|line| line.strip_prefix(name))
                        .map(|v| v.trim().to_string())
                };
                if let (Some(event), Some(data)) = (field("event:"), field("data:")) {
                    return (event, serde_json::from_str(&data).expect("data is JSON"));
                }
                continue;
            }
            let chunk = tokio::time::timeout(Duration::from_secs(2), self.body.next())
                .await
                .expect("a message within two seconds")
                .expect("the stream is open")
                .expect("a chunk");
            self.buffer.push_str(std::str::from_utf8(&chunk).unwrap());
        }
    }
}

fn event(name: &str, telescope: Option<&str>, payload: Value) -> BusEvent {
    BusEvent {
        name: name.to_string(),
        telescope_id: telescope.map(str::to_owned),
        payload,
    }
}

#[tokio::test]
async fn an_event_on_the_bus_arrives_on_the_stream() {
    let state = Arc::new(AppState::default());
    let mut stream = EventStream::open(&state, "/events").await;

    state
        .bus
        .send(event(
            "guard:refused",
            Some("t1"),
            json!({ "rule": "sun_avoidance" }),
        ))
        .unwrap();
    state.bus.send(event("error", None, json!("odd"))).unwrap();

    assert_eq!(
        stream.message().await,
        (
            "guard:refused".to_string(),
            json!({ "telescopeId": "t1", "payload": { "rule": "sun_avoidance" } })
        )
    );
    assert_eq!(
        stream.message().await,
        (
            "error".to_string(),
            json!({ "telescopeId": null, "payload": "odd" })
        )
    );
}

#[tokio::test]
async fn a_command_asked_of_the_web_server_shows_on_its_stream() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = Arc::new(state_connected_to(&server).await);
    let mut stream = EventStream::open(&state, "/events").await;

    let router = eesc_lib::web::create_router(state.clone(), None);
    let response = router
        .oneshot(
            Request::post("/api/goto_target")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "telescopeId": "t1", "ra": 30.0, "dec": 0.0 }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);

    let (name, data) = stream.message().await;
    assert_eq!(name, "guard:refused");
    assert_eq!(data["telescopeId"], "t1");
    assert_eq!(data["payload"]["command"], "goto_target", "{data}");
}

#[tokio::test]
async fn the_telescope_filter_drops_another_telescope_s_events() {
    let state = Arc::new(AppState::default());
    let mut stream = EventStream::open(&state, "/events?telescope_id=t1").await;

    for (telescope, n) in [
        (Some("t2"), 1),
        (Some("t1"), 2),
        (None, 3),
        (Some("t2"), 4),
        (Some("t1"), 5),
    ] {
        state
            .bus
            .send(event("command:response", telescope, json!(n)))
            .unwrap();
    }
    let mut seen = Vec::new();
    for _ in 0..3 {
        seen.push(stream.message().await.1["payload"].clone());
    }
    assert_eq!(seen, [json!(2), json!(3), json!(5)]);
}

#[tokio::test]
async fn a_reader_that_falls_behind_is_told_to_resync() {
    let state = AppState {
        bus: broadcast::channel(4).0,
        ..Default::default()
    };
    let state = Arc::new(state);
    let mut stream = EventStream::open(&state, "/events").await;

    // Ten into a bus that holds four, before the stream is read at all
    for n in 0..10 {
        state
            .bus
            .send(event("command:response", None, json!(n)))
            .unwrap();
    }
    assert_eq!(
        stream.message().await,
        ("resync".to_string(), json!({ "missed": 6 }))
    );
    // and then it goes on with what the bus still holds
    assert_eq!(stream.message().await.1["payload"], 6);
}

#[tokio::test]
async fn a_reader_that_goes_away_leaves_nothing_behind() {
    let state = Arc::new(AppState::default());
    let before = state.bus.receiver_count();
    let stream = EventStream::open(&state, "/events").await;
    assert_eq!(state.bus.receiver_count(), before + 1);
    drop(stream);
    assert_eq!(state.bus.receiver_count(), before);
}
