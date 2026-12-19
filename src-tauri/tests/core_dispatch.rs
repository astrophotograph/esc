//! The command core against a mock telescope: what a command sends to the
//! device, whichever shape its payload arrives in.

mod common;

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{load_session, ReplayServer};
use eesc_lib::core::{dispatch, Ctx, EventSink, NoEvents};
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

/// The gotos the mock has received, without the request ids.
fn gotos(server: &ReplayServer) -> Vec<Value> {
    server
        .received()
        .into_iter()
        .filter(|m| m["method"] == "iscope_start_view")
        .map(|m| m["params"].clone())
        .collect()
}

/// Keeps what a command emitted.
#[derive(Default)]
struct Recorded(Mutex<Vec<(String, Value)>>);

impl EventSink for Recorded {
    fn emit(&self, name: &str, payload: Value) {
        self.0.lock().unwrap().push((name.to_string(), payload));
    }
}

#[tokio::test]
async fn a_goto_is_the_same_message_in_every_payload_shape() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };

    let shapes = [
        // What the frontend sends: the Tauri command's argument shape
        json!({ "telescopeId": "t1", "params": { "target_name": "M 31", "ra": 0.712, "dec": 41.27 } }),
        json!({ "telescopeId": "t1", "targetName": "M 31", "ra": 0.712, "dec": 41.27 }),
        json!({ "telescope_id": "t1", "target_name": "M 31", "ra": 0.712, "dec": 41.27 }),
    ];
    for shape in shapes {
        let result = dispatch(&ctx, "goto_target", shape.clone())
            .await
            .unwrap_or_else(|e| panic!("{shape}: {e}"));
        assert_eq!(result["success"], true, "{shape}");
    }

    let sent = gotos(&server);
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert_eq!(sent[0], sent[1]);
    assert_eq!(sent[0], sent[2]);
    // and it is the goto that was asked for
    let text = sent[0].to_string();
    assert!(text.contains("M 31"), "{text}");
    assert!(text.contains("41.27"), "{text}");
    assert!(text.contains("0.712"), "{text}");
}

#[tokio::test]
async fn a_goto_without_a_coordinate_sends_nothing() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };

    for payload in [
        json!({ "telescopeId": "t1", "params": { "target_name": "M 31", "ra": 0.712 } }),
        json!({ "telescopeId": "t1", "targetName": "M 31", "dec": 41.27 }),
        json!({ "telescopeId": "t1", "ra": "0.712", "dec": 41.27 }),
        json!({ "telescopeId": "t1", "ra": null, "dec": 41.27 }),
    ] {
        let err = dispatch(&ctx, "goto_target", payload.clone())
            .await
            .unwrap_err();
        assert_eq!(err.code, "invalid_params", "{payload}: {err}");
    }
    assert!(gotos(&server).is_empty(), "{:?}", gotos(&server));

    // The name is the one member with a default
    dispatch(
        &ctx,
        "goto_target",
        json!({ "telescopeId": "t1", "ra": 0.712, "dec": 41.27 }),
    )
    .await
    .unwrap();
    let sent = gotos(&server);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].to_string().contains("Unknown"), "{}", sent[0]);
}

#[tokio::test]
async fn a_goto_emits_the_command_response_the_desktop_listens_for() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let events = Recorded::default();
    let ctx = Ctx {
        state: &state,
        events: &events,
    };

    let result = dispatch(
        &ctx,
        "goto_target",
        json!({ "telescopeId": "t1", "params": { "target_name": "M 31", "ra": 0.712, "dec": 41.27 } }),
    )
    .await
    .unwrap();

    let emitted = events.0.lock().unwrap().clone();
    assert_eq!(emitted.len(), 1, "{emitted:?}");
    assert_eq!(emitted[0].0, "command:response");
    assert_eq!(
        emitted[0].1,
        json!({
            "telescope_id": "t1",
            "command": "goto",
            "params": { "target_name": "M 31", "ra": 0.712, "dec": 41.27 },
            "result": result,
        })
    );
}

#[tokio::test]
async fn an_unknown_telescope_is_not_connected() {
    let state = AppState::default();
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };
    let err = dispatch(
        &ctx,
        "goto_target",
        json!({ "telescopeId": "nope", "ra": 1.0, "dec": 2.0 }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "not_connected");
    assert!(err.message.contains("nope"), "{err}");
}

/// The web server's `/api/goto_target` is the same command.
#[tokio::test]
async fn the_web_api_reaches_the_core() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = Arc::new(state_connected_to(&server).await);
    let router = eesc_lib::web::create_router(state, None);
    let post = |body: Value| {
        Request::post("/api/goto_target")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    };

    let response = router
        .clone()
        .oneshot(post(json!({
            "telescopeId": "t1",
            "params": { "target_name": "M 31", "ra": 0.712, "dec": 41.27 }
        })))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(gotos(&server).len(), 1);

    let response = router
        .oneshot(post(
            json!({ "telescopeId": "t1", "params": { "ra": 0.712 } }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(gotos(&server).len(), 1, "the incomplete goto sent nothing");
}
