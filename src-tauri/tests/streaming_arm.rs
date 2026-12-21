//! What can be seen when the picture stream cannot start.
//!
//! The stream is asked for on the imaging port, fire-and-forget. Here that
//! port refuses connections. These pin that nothing a client of ESC can
//! see says so. See `docs/bugs/streaming-fire-and-forget.md`.

mod common;

use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::Duration;

use common::{ask_web, client_for, load_session, state_with, until, ReplayServer};
use eesc_lib::core::{dispatch, Ctx, EventSink, NoEvents};
use eesc_lib::state::{AppState, ConnectionStatus};
use serde_json::{json, Value};

const SESSION: &str = "s30_fw706_small";

/// An address on this machine where nothing listens.
async fn closed_port() -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap()
}

/// A connected telescope whose imaging port refuses connections.
async fn telescope_without_a_stream() -> (ReplayServer, AppState) {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let client = client_for(&server, closed_port().await, Duration::from_secs(2)).await;
    assert!(!client.is_imaging_connected());
    let state = state_with(&server, Some(client), ConnectionStatus::Connected);
    (server, state)
}

#[derive(Default)]
struct Recorded(Mutex<Vec<(String, Value)>>);

impl EventSink for Recorded {
    fn emit(&self, name: &str, payload: Value) {
        self.0.lock().unwrap().push((name.to_string(), payload));
    }
}

#[tokio::test]
async fn arming_the_stream_reports_success_with_no_imaging_link() {
    let (_server, state) = telescope_without_a_stream().await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };
    let t1 = json!({ "telescopeId": "t1" });

    // The command whose whole job is to arm the stream says it worked.
    let armed = dispatch(&ctx, "telescope_start_recording", t1.clone())
        .await
        .unwrap();
    assert_eq!(armed, json!({ "success": true }));

    let client = state.telescopes.read()["t1"].client.clone().unwrap();
    assert!(!client.is_imaging_connected(), "the only place that knows");
}

#[tokio::test]
async fn starting_a_view_reports_success_with_no_imaging_link() {
    let (server, state) = telescope_without_a_stream().await;
    let events = Recorded::default();
    let ctx = Ctx {
        state: &state,
        events: &events,
    };

    let started = dispatch(&ctx, "imaging_start", json!({ "telescopeId": "t1" }))
        .await
        .unwrap();
    println!("started: {started}; events: {:?}", events.0.lock().unwrap());

    assert_eq!(started["success"], true);
    assert!(server.count("iscope_start_view") <= 1);
    // No event says the stream failed.
    let names: Vec<String> = events.0.lock().unwrap().iter().map(|(n, _)| n.clone()).collect();
    assert!(
        names.iter().all(|n| !n.contains("error") && !n.contains("fail")),
        "{names:?}"
    );
}

#[tokio::test]
async fn the_status_says_connected_and_nothing_about_the_stream() {
    let (_server, state) = telescope_without_a_stream().await;

    let status = ask_web(&state, "get_telescope_status", &json!({ "telescopeId": "t1" })).await;
    println!("status: {status}");

    assert_eq!(status["status"], 200);
    assert_eq!(status["body"]["connected"], true);
    let about_the_stream: Vec<&String> = status["body"]
        .as_object()
        .unwrap()
        .keys()
        .filter(|k| {
            let k = k.to_lowercase();
            k.contains("stream") || k.contains("imaging") || k.contains("frame") && k != "stackedframe"
        })
        .collect();
    assert!(about_the_stream.is_empty(), "{about_the_stream:?}");
}

/// `connect_telescope` looks for the imaging port at the control port plus
/// 100, where nothing listens here.
#[tokio::test]
async fn connecting_succeeds_with_no_imaging_port() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_with(&server, None, ConnectionStatus::Disconnected);
    let events = Recorded::default();
    let ctx = Ctx {
        state: &state,
        events: &events,
    };

    let connected = dispatch(&ctx, "connect_telescope", json!({ "telescopeId": "t1" }))
        .await
        .unwrap();
    println!("connected: {connected}; events: {:?}", events.0.lock().unwrap());

    assert_eq!(connected, json!({ "success": true }));
    let names: Vec<String> = events.0.lock().unwrap().iter().map(|(n, _)| n.clone()).collect();
    assert_eq!(names, ["telescope:connected"]);

    let client = state.telescopes.read()["t1"].client.clone().unwrap();
    // Give the imaging link the time it would need if it were going to come up.
    let came_up = tokio::time::timeout(Duration::from_secs(2), async {
        until("never", Duration::from_secs(60), || client.is_imaging_connected()).await
    })
    .await
    .is_ok();
    assert!(!came_up, "nothing listens on the imaging port");
    assert_eq!(
        serde_json::to_value(&state.telescopes.read()["t1"].status).unwrap(),
        json!("connected")
    );
}
