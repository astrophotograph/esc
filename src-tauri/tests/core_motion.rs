//! The commands that move the mount, through the command core, against a
//! mock telescope: what each one sends to the device.

mod common;

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{load_session, ReplayServer};
use eesc_lib::core::{command_names, dispatch, dispatch_with, Ctx, EventSink, NoEvents};
use eesc_lib::guard::GuardCtx;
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

/// The methods a command in this file can send.
const MOTION_METHODS: &[&str] = &[
    "scope_park",
    "scope_speed_move",
    "iscope_stop_view",
    "scope_move_to_horizon",
];

/// What the mock has received that moves or stops the mount, as
/// `{method, params}`: no request ids, and none of the client's own
/// housekeeping.
fn motion(server: &ReplayServer) -> Vec<Value> {
    server
        .received()
        .into_iter()
        .filter(|m| MOTION_METHODS.contains(&m["method"].as_str().unwrap_or("")))
        .map(|m| json!({ "method": m["method"], "params": m.get("params").cloned() }))
        .collect()
}

/// Run one command and return the one message it sent.
async fn sent_by(name: &str, payload: Value) -> Value {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };
    dispatch(&ctx, name, payload.clone())
        .await
        .unwrap_or_else(|e| panic!("{name} {payload}: {e}"));
    let sent = motion(&server);
    assert_eq!(sent.len(), 1, "{name} {payload}: {sent:?}");
    sent[0].clone()
}

/// Keeps what a command emitted.
#[derive(Default)]
struct Recorded(Mutex<Vec<(String, Value)>>);

impl EventSink for Recorded {
    fn emit(&self, name: &str, payload: Value) {
        self.0.lock().unwrap().push((name.to_string(), payload));
    }
}

#[test]
fn the_core_handles_every_mount_command() {
    for name in [
        "goto_target",
        "park_telescope",
        "telescope_move",
        "telescope_stop_move",
        "telescope_stop_goto",
        "telescope_move_to_horizon",
        "telescope_set_mount_mode",
    ] {
        assert!(command_names().contains(&name), "{name}");
    }
}

#[tokio::test]
async fn park_sends_a_plain_park() {
    assert_eq!(
        sent_by("park_telescope", json!({ "telescopeId": "t1" })).await,
        json!({ "method": "scope_park", "params": ["verify"] })
    );
}

#[tokio::test]
async fn a_jog_sends_a_speed_move_with_the_defaults_of_before() {
    // Speed 1.0 and five seconds when neither is given; west is angle 0
    assert_eq!(
        sent_by(
            "telescope_move",
            json!({ "telescopeId": "t1", "params": { "direction": "w" } })
        )
        .await,
        json!({
            "method": "scope_speed_move",
            "params": { "angle": 0, "level": 1, "dur_sec": 5, "percent": 100, "verify": true }
        })
    );
    // The four cardinal directions and the four diagonals
    for (direction, angle) in [
        ("w", 0),
        ("nw", 45),
        ("n", 90),
        ("ne", 135),
        ("e", 180),
        ("se", 225),
        ("s", 270),
        ("sw", 315),
    ] {
        let sent = sent_by(
            "telescope_move",
            json!({ "telescopeId": "t1", "direction": direction, "speed": 0.5, "durationSec": 2.0 }),
        )
        .await;
        assert_eq!(
            sent,
            json!({
                "method": "scope_speed_move",
                "params": { "angle": angle, "level": 1, "dur_sec": 2, "percent": 50, "verify": true }
            }),
            "{direction}"
        );
    }
}

#[tokio::test]
async fn a_jog_is_the_same_message_nested_or_flat() {
    // What the jog buttons send: the Tauri command's argument shape
    let nested = sent_by(
        "telescope_move",
        json!({ "telescopeId": "t1", "params": { "direction": "n", "speed": 0.3, "duration_sec": 4.0 } }),
    )
    .await;
    let flat_camel = sent_by(
        "telescope_move",
        json!({ "telescopeId": "t1", "direction": "n", "speed": 0.3, "durationSec": 4.0 }),
    )
    .await;
    let flat_snake = sent_by(
        "telescope_move",
        json!({ "telescope_id": "t1", "direction": "n", "speed": 0.3, "duration_sec": 4.0 }),
    )
    .await;
    assert_eq!(nested, flat_camel);
    assert_eq!(nested, flat_snake);
    assert_eq!(
        nested,
        json!({
            "method": "scope_speed_move",
            "params": { "angle": 90, "level": 1, "dur_sec": 4, "percent": 30, "verify": true }
        })
    );
}

/// The handler itself limits nothing: with the guard's rules taken away, a
/// jog goes out as it came. The limits are the guard's (`guard::ranges`),
/// and this pins that there is no second copy of them here.
#[tokio::test]
async fn a_jog_is_not_limited_by_its_handler() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };
    dispatch_with(
        &ctx,
        &[],
        &GuardCtx::now(),
        "telescope_move",
        json!({ "telescopeId": "t1", "direction": "e", "speed": 3.0, "durationSec": 600.0 }),
    )
    .await
    .unwrap();
    assert_eq!(
        motion(&server),
        [json!({
            "method": "scope_speed_move",
            "params": { "angle": 180, "level": 1, "dur_sec": 600, "percent": 300, "verify": true }
        })]
    );
}

#[tokio::test]
async fn a_jog_in_no_direction_sends_nothing() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };

    let err = dispatch(
        &ctx,
        "telescope_move",
        json!({ "telescopeId": "t1", "params": { "direction": "x" } }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "invalid_params");
    assert_eq!(err.message, "Unknown direction: x");

    for payload in [
        json!({ "telescopeId": "t1" }),
        json!({ "telescopeId": "t1", "direction": 7 }),
        json!({ "telescopeId": "t1", "direction": "n", "speed": "fast" }),
    ] {
        let err = dispatch(&ctx, "telescope_move", payload.clone())
            .await
            .unwrap_err();
        assert_eq!(err.code, "invalid_params", "{payload}: {err}");
    }

    assert!(motion(&server).is_empty(), "{:?}", motion(&server));
}

#[tokio::test]
async fn stopping_a_jog_sends_a_speed_move_of_zero() {
    assert_eq!(
        sent_by("telescope_stop_move", json!({ "telescopeId": "t1" })).await,
        json!({
            "method": "scope_speed_move",
            "params": { "angle": 0, "level": 0, "dur_sec": 1, "percent": 0, "verify": true }
        })
    );
}

#[tokio::test]
async fn stopping_a_goto_stops_the_auto_goto_stage() {
    assert_eq!(
        sent_by("telescope_stop_goto", json!({ "telescopeId": "t1" })).await,
        json!({ "method": "iscope_stop_view", "params": { "stage": "AutoGoto", "verify": true } })
    );
}

#[tokio::test]
async fn move_to_horizon_sends_it() {
    assert_eq!(
        sent_by("telescope_move_to_horizon", json!({ "telescopeId": "t1" })).await,
        json!({ "method": "scope_move_to_horizon", "params": ["verify"] })
    );
}

#[tokio::test]
async fn the_mount_mode_is_a_park_with_a_mode() {
    assert_eq!(
        sent_by(
            "telescope_set_mount_mode",
            json!({ "telescopeId": "t1", "eqMode": true })
        )
        .await,
        json!({ "method": "scope_park", "params": { "equ_mode": true, "verify": true } })
    );
    assert_eq!(
        sent_by(
            "telescope_set_mount_mode",
            json!({ "telescope_id": "t1", "eq_mode": false })
        )
        .await,
        json!({ "method": "scope_park", "params": { "equ_mode": false, "verify": true } })
    );

    // Without a mode there is nothing to default to
    let state = AppState::default();
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };
    let err = dispatch(
        &ctx,
        "telescope_set_mount_mode",
        json!({ "telescopeId": "t1" }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "invalid_params");
}

#[tokio::test]
async fn the_desktop_hears_the_same_command_responses_as_before() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let events = Recorded::default();
    let ctx = Ctx {
        state: &state,
        events: &events,
    };

    let park = dispatch(&ctx, "park_telescope", json!({ "telescopeId": "t1" }))
        .await
        .unwrap();
    // The desktop wrapper sends the Tauri `MoveParams`, absent members as null
    let jog = dispatch(
        &ctx,
        "telescope_move",
        json!({ "telescopeId": "t1", "params": { "direction": "n", "speed": 0.5, "duration_sec": null } }),
    )
    .await
    .unwrap();
    let stop_move = dispatch(&ctx, "telescope_stop_move", json!({ "telescopeId": "t1" }))
        .await
        .unwrap();
    let stop_goto = dispatch(&ctx, "telescope_stop_goto", json!({ "telescopeId": "t1" }))
        .await
        .unwrap();
    // These two never emitted anything
    dispatch(
        &ctx,
        "telescope_move_to_horizon",
        json!({ "telescopeId": "t1" }),
    )
    .await
    .unwrap();
    dispatch(
        &ctx,
        "telescope_set_mount_mode",
        json!({ "telescopeId": "t1", "eqMode": true }),
    )
    .await
    .unwrap();

    let emitted = events.0.lock().unwrap().clone();
    assert!(
        emitted.iter().all(|(name, _)| name == "command:response"),
        "{emitted:?}"
    );
    let payloads: Vec<Value> = emitted.into_iter().map(|(_, p)| p).collect();
    assert_eq!(
        payloads,
        vec![
            json!({ "telescope_id": "t1", "command": "park", "result": park }),
            json!({
                "telescope_id": "t1",
                "command": "move",
                "params": { "direction": "n", "speed": 0.5, "duration_sec": null },
                "result": jog,
            }),
            json!({ "telescope_id": "t1", "command": "stop_move", "result": stop_move }),
            json!({ "telescope_id": "t1", "command": "stop_goto", "result": stop_goto }),
        ]
    );
}

/// The web server reaches the same commands, including the two it did not
/// have before.
#[tokio::test]
async fn the_web_api_reaches_the_mount_commands() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = Arc::new(state_connected_to(&server).await);
    let router = eesc_lib::web::create_router(state, None);
    let post = |command: &str, body: Value| {
        Request::post(format!("/api/{command}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    };

    for (command, body) in [
        (
            "telescope_move",
            json!({ "telescopeId": "t1", "params": { "direction": "w", "speed": 1.0, "duration_sec": 5.0 } }),
        ),
        ("telescope_stop_move", json!({ "telescopeId": "t1" })),
        ("telescope_stop_goto", json!({ "telescopeId": "t1" })),
        ("telescope_move_to_horizon", json!({ "telescopeId": "t1" })),
        (
            "telescope_set_mount_mode",
            json!({ "telescopeId": "t1", "eqMode": false }),
        ),
        ("park_telescope", json!({ "telescopeId": "t1" })),
    ] {
        let response = router.clone().oneshot(post(command, body)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{command}");
    }
    let methods: Vec<String> = motion(&server)
        .iter()
        .map(|m| m["method"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        methods,
        [
            "scope_speed_move",
            "scope_speed_move",
            "iscope_stop_view",
            "scope_move_to_horizon",
            "scope_park",
            "scope_park",
        ]
    );

    let before = motion(&server).len();
    let response = router
        .oneshot(post(
            "telescope_move",
            json!({ "telescopeId": "t1", "params": { "direction": "x" } }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(motion(&server).len(), before);
}
