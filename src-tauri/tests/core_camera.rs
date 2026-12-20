//! The focuser and camera-setting commands, through the command core
//! against a mock telescope.

mod common;

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{load_session, ReplayServer};
use eesc_lib::core::{command_names, dispatch, Ctx, EventSink};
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

/// What the mock received with one of these methods, as `{method, params}`.
fn sent(server: &ReplayServer, methods: &[&str]) -> Vec<Value> {
    server
        .received()
        .into_iter()
        .filter(|m| methods.contains(&m["method"].as_str().unwrap_or("")))
        .map(|m| json!({ "method": m["method"], "params": m.get("params").cloned() }))
        .collect()
}

const METHODS: &[&str] = &[
    "move_focuser",
    "get_focus_position",
    "get_focuser_position",
    "start_auto_focuse",
    "set_control_value",
    "set_setting",
];

#[derive(Default)]
struct Recorded(Mutex<Vec<(String, Value)>>);

impl EventSink for Recorded {
    fn emit(&self, name: &str, payload: Value) {
        self.0.lock().unwrap().push((name.to_string(), payload));
    }
}

/// A mock telescope, a state connected to it, and what the commands emit.
async fn setup() -> (ReplayServer, AppState, Recorded) {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    (server, state, Recorded::default())
}

#[test]
fn the_core_handles_every_focus_and_camera_command() {
    for name in [
        "telescope_focus",
        "set_focus",
        "telescope_focus_increment",
        "telescope_auto_focus",
        "telescope_get_focuser_position",
        "telescope_set_gain",
        "telescope_set_exposure",
    ] {
        assert!(command_names().contains(&name), "{name}");
    }
}

#[tokio::test]
async fn set_focus_and_telescope_focus_are_the_same_command() {
    let (server, state, events) = setup().await;
    let ctx = Ctx {
        state: &state,
        events: &events,
    };
    for (name, payload) in [
        (
            "telescope_focus",
            json!({ "telescopeId": "t1", "position": 1500 }),
        ),
        (
            "set_focus",
            json!({ "telescope_id": "t1", "position": 1500 }),
        ),
        // a browser may write a whole number as a float
        (
            "telescope_focus",
            json!({ "telescopeId": "t1", "position": 1500.0 }),
        ),
    ] {
        dispatch(&ctx, name, payload.clone())
            .await
            .unwrap_or_else(|e| panic!("{name} {payload}: {e}"));
    }
    let moves = sent(&server, &["move_focuser"]);
    assert_eq!(moves.len(), 3, "{moves:?}");
    assert_eq!(moves[0], moves[1]);
    assert_eq!(moves[0], moves[2]);
    assert_eq!(moves[0]["params"]["step"], 1500, "{}", moves[0]);
    assert_eq!(moves[0]["params"]["ret_step"], true, "{}", moves[0]);

    let emitted = events.0.lock().unwrap().clone();
    assert_eq!(emitted.len(), 3);
    assert_eq!(emitted[0].0, "command:response");
    assert_eq!(emitted[0].1["command"], "focus");
    assert_eq!(emitted[0].1["position"], 1500);
    assert_eq!(emitted[0].1["telescope_id"], "t1");
}

#[tokio::test]
async fn a_number_that_is_missing_is_never_defaulted() {
    let (server, state, events) = setup().await;
    let ctx = Ctx {
        state: &state,
        events: &events,
    };
    for (name, payload) in [
        ("telescope_focus", json!({ "telescopeId": "t1" })),
        ("set_focus", json!({ "telescopeId": "t1" })),
        (
            "telescope_focus",
            json!({ "telescopeId": "t1", "position": "1500" }),
        ),
        (
            "telescope_focus",
            json!({ "telescopeId": "t1", "position": null }),
        ),
        (
            "telescope_focus",
            json!({ "telescopeId": "t1", "position": 1e12 }),
        ),
        ("telescope_focus_increment", json!({ "telescopeId": "t1" })),
        ("telescope_set_gain", json!({ "telescopeId": "t1" })),
        ("telescope_set_exposure", json!({ "telescopeId": "t1" })),
        (
            "telescope_set_exposure",
            json!({ "telescopeId": "t1", "exposure": 10000 }),
        ),
    ] {
        let err = dispatch(&ctx, name, payload.clone()).await.unwrap_err();
        assert_eq!(err.code, "invalid_params", "{name} {payload}: {err}");
    }
    assert!(
        sent(&server, METHODS).is_empty(),
        "{:?}",
        sent(&server, METHODS)
    );
    assert!(events.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_focus_increment_reads_the_position_and_moves_from_it() {
    let (server, state, events) = setup().await;
    let ctx = Ctx {
        state: &state,
        events: &events,
    };
    let result = dispatch(
        &ctx,
        "telescope_focus_increment",
        json!({ "telescopeId": "t1", "increment": 25 }),
    )
    .await;

    let all = sent(&server, METHODS);
    let moves = sent(&server, &["move_focuser"]);
    match result {
        // The mock knew the position: the move is from there
        Ok(_) => {
            assert_eq!(all.len(), 2, "{all:?}");
            assert_ne!(
                all[0]["method"], "move_focuser",
                "the position is read first"
            );
            assert_eq!(moves.len(), 1);
            let step = moves[0]["params"]["step"].as_i64().unwrap();
            println!("focus increment: moved to {step}");
            assert_ne!(
                step, 25,
                "moved to 0 + increment: the position was not read"
            );
            let emitted = events.0.lock().unwrap().clone();
            assert_eq!(emitted[0].1["command"], "focus_increment");
            assert_eq!(emitted[0].1["increment"], 25);
        }
        // The mock did not: nothing moves, where 0 + increment used to
        Err(e) => {
            println!("focus increment refused: {e}");
            assert_eq!(e.message, "Focuser position unknown; not moving");
            assert!(moves.is_empty(), "{moves:?}");
        }
    }
}

#[tokio::test]
async fn the_camera_commands_send_what_they_did() {
    let (server, state, events) = setup().await;
    let ctx = Ctx {
        state: &state,
        events: &events,
    };

    dispatch(&ctx, "telescope_auto_focus", json!({ "telescopeId": "t1" }))
        .await
        .unwrap();
    dispatch(
        &ctx,
        "telescope_get_focuser_position",
        json!({ "telescopeId": "t1" }),
    )
    .await
    .unwrap();
    dispatch(
        &ctx,
        "telescope_set_gain",
        json!({ "telescopeId": "t1", "gain": 80 }),
    )
    .await
    .unwrap();
    // as the frontend names it, and in the other spelling
    dispatch(
        &ctx,
        "telescope_set_exposure",
        json!({ "telescopeId": "t1", "exposureMs": 10000 }),
    )
    .await
    .unwrap();
    dispatch(
        &ctx,
        "telescope_set_exposure",
        json!({ "telescope_id": "t1", "exposure_ms": 20000 }),
    )
    .await
    .unwrap();

    let all = sent(&server, METHODS);
    println!("camera commands sent: {all:?}");
    assert_eq!(all.len(), 5, "{all:?}");
    assert_eq!(all[0]["method"], "start_auto_focuse");
    let gain = all[2].to_string();
    assert!(gain.contains("gain") && gain.contains("80"), "{gain}");
    assert_eq!(all[3]["method"], "set_setting");
    assert_eq!(all[3]["params"]["exp_ms"], json!({ "stack_l": 10000 }));
    assert_eq!(all[4]["params"]["exp_ms"], json!({ "stack_l": 20000 }));

    // The position query emits nothing; the other four do
    let commands: Vec<Value> = events
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|(_, p)| p["command"].clone())
        .collect();
    assert_eq!(
        commands,
        [
            json!("auto_focus"),
            json!("set_gain"),
            json!("set_exposure"),
            json!("set_exposure")
        ]
    );
    let emitted = events.0.lock().unwrap().clone();
    assert_eq!(emitted[1].1["gain"], 80);
    assert_eq!(emitted[2].1["exposure_ms"], 10000);
}
