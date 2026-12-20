//! The imaging and stacking commands, through the command core against a
//! mock telescope whose view state the test sets.

mod common;

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{load_session, Record, ReplayServer};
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

/// The methods the commands in this file send on the control port.
const METHODS: &[&str] = &[
    "iscope_start_view",
    "iscope_stop_view",
    "iscope_start_stack",
    "get_stack_info",
    "start_solve",
];

#[derive(Default)]
struct Recorded(Mutex<Vec<(String, Value)>>);

impl EventSink for Recorded {
    fn emit(&self, name: &str, payload: Value) {
        self.0.lock().unwrap().push((name.to_string(), payload));
    }
}

/// A mock telescope whose `get_view_state` answers with this view, and a
/// state connected to it.
async fn telescope_with_view(view: Value) -> (ReplayServer, AppState, Recorded) {
    let mut session = load_session(SESSION);
    // The mock answers a method with the first response recorded for it
    session.records.insert(
        0,
        Record {
            timestamp: 0.0,
            direction: "telescope".to_string(),
            raw: json!({
                "jsonrpc": "2.0", "id": 1, "method": "get_view_state", "code": 0,
                "result": { "View": view }
            })
            .to_string(),
        },
    );
    let server = ReplayServer::start(&session).await;
    let state = state_connected_to(&server).await;
    (server, state, Recorded::default())
}

fn idle() -> Value {
    json!({ "state": "cancel", "stage": "Stack" })
}

#[test]
fn the_core_handles_every_imaging_command() {
    for name in [
        "imaging_start",
        "imaging_stop",
        "telescope_start_recording",
        "telescope_stop_recording",
        "telescope_plate_solve",
        "telescope_start_stack",
        "telescope_stop_stack",
        "telescope_get_stacking_status",
        "telescope_set_view_mode",
    ] {
        assert!(command_names().contains(&name), "{name}");
    }
}

#[tokio::test]
async fn imaging_does_not_start_on_a_parked_telescope() {
    for state_name in ["Parked", "Parking"] {
        let (server, state, events) = telescope_with_view(json!({ "state": state_name })).await;
        let ctx = Ctx {
            state: &state,
            events: &events,
        };
        // as the frontend sends it, and as a script might
        for payload in [
            json!({ "telescopeId": "t1", "params": { "exposure_ms": 10000, "gain": 80, "target_name": "M 31" } }),
            json!({ "telescopeId": "t1" }),
        ] {
            let err = dispatch(&ctx, "imaging_start", payload).await.unwrap_err();
            assert_eq!(err.code, "parked", "{state_name}: {err}");
            assert_eq!(err.message, "Cannot start imaging: telescope is parked");
        }
        assert!(
            sent(&server, METHODS).is_empty(),
            "{state_name}: {:?}",
            sent(&server, METHODS)
        );
        assert!(events.0.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn imaging_starts_a_star_view_on_an_idle_telescope() {
    let (server, state, events) = telescope_with_view(idle()).await;
    let ctx = Ctx {
        state: &state,
        events: &events,
    };
    let result = dispatch(
        &ctx,
        "imaging_start",
        json!({ "telescopeId": "t1", "params": { "exposure_ms": 10000, "gain": 80, "target_name": "M 31" } }),
    )
    .await
    .unwrap();
    assert_eq!(result["success"], true, "{result}");
    // Without a name, and with nothing but the telescope
    dispatch(&ctx, "imaging_start", json!({ "telescopeId": "t1" }))
        .await
        .unwrap();

    let all = sent(&server, METHODS);
    println!("imaging_start sent: {all:?}");
    assert_eq!(all.len(), 2, "{all:?}");
    assert_eq!(all[0]["method"], "iscope_start_view");
    assert_eq!(all[0]["params"]["mode"], "star", "{}", all[0]);
    assert_eq!(all[0]["params"]["target_name"], "M 31", "{}", all[0]);
    assert!(all[1]["params"].get("target_name").is_none(), "{}", all[1]);

    let emitted = events.0.lock().unwrap().clone();
    assert_eq!(emitted.len(), 2);
    assert_eq!(emitted[0].0, "imaging:started");
    assert_eq!(
        emitted[0].1,
        json!({
            "telescope_id": "t1",
            "params": { "exposure_ms": 10000, "gain": 80, "target_name": "M 31" },
            "result": result,
        })
    );
}

#[tokio::test]
async fn imaging_leaves_a_running_view_alone() {
    let (server, state, events) =
        telescope_with_view(json!({ "state": "working", "stage": "Stack" })).await;
    let ctx = Ctx {
        state: &state,
        events: &events,
    };
    let result = dispatch(&ctx, "imaging_start", json!({ "telescopeId": "t1" }))
        .await
        .unwrap();
    assert_eq!(
        result,
        json!({ "success": true, "already_running": "Stack" })
    );
    // Starting a view again would end the stack
    assert!(
        sent(&server, METHODS).is_empty(),
        "{:?}",
        sent(&server, METHODS)
    );
    assert!(events.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_stops_and_the_stack_send_what_they_did() {
    let (server, state, events) = telescope_with_view(idle()).await;
    let ctx = Ctx {
        state: &state,
        events: &events,
    };
    let t1 = json!({ "telescopeId": "t1" });

    dispatch(&ctx, "telescope_start_stack", t1.clone())
        .await
        .unwrap();
    dispatch(
        &ctx,
        "telescope_start_stack",
        json!({ "telescopeId": "t1", "restart": true }),
    )
    .await
    .unwrap();
    dispatch(&ctx, "telescope_get_stacking_status", t1.clone())
        .await
        .unwrap();
    dispatch(&ctx, "telescope_plate_solve", t1.clone())
        .await
        .unwrap();
    dispatch(&ctx, "telescope_stop_stack", t1.clone())
        .await
        .unwrap();
    dispatch(&ctx, "imaging_stop", t1.clone()).await.unwrap();

    let all = sent(&server, METHODS);
    println!("stack and stops sent: {all:?}");
    let methods: Vec<&str> = all.iter().map(|m| m["method"].as_str().unwrap()).collect();
    assert_eq!(
        methods,
        [
            "iscope_start_stack",
            "iscope_start_stack",
            "get_stack_info",
            "start_solve",
            "iscope_stop_view",
            "iscope_stop_view",
        ]
    );
    // With no restart asked for, none is sent; asked for, it is
    assert!(!all[0].to_string().contains("restart"), "{}", all[0]);
    assert_eq!(all[1]["params"]["restart"], true, "{}", all[1]);
    // Stopping the stack names its stage; stopping imaging stops the view
    assert_eq!(all[4]["params"]["stage"], "Stack", "{}", all[4]);
    assert!(!all[5].to_string().contains("stage"), "{}", all[5]);

    let emitted: Vec<(String, Value)> = events
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|(name, p)| (name.clone(), p.get("type").cloned().unwrap_or(Value::Null)))
        .collect();
    assert_eq!(
        emitted,
        [
            ("imaging:started".to_string(), json!("stacking")),
            ("imaging:started".to_string(), json!("stacking")),
            ("imaging:stopped".to_string(), json!("stacking")),
            ("imaging:stopped".to_string(), Value::Null),
        ]
    );
}

#[tokio::test]
async fn recording_starts_and_stops_the_frame_stream() {
    let (_server, state, events) = telescope_with_view(idle()).await;
    let ctx = Ctx {
        state: &state,
        events: &events,
    };
    // These go to the imaging port, which the mock only drains: what can be
    // seen is that they are accepted
    for name in ["telescope_start_recording", "telescope_stop_recording"] {
        let result = dispatch(&ctx, name, json!({ "telescopeId": "t1" }))
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(result, json!({ "success": true }), "{name}");
    }
}

#[tokio::test]
async fn the_view_mode_switches_between_the_sky_and_scenery() {
    let (server, state, events) = telescope_with_view(idle()).await;
    let ctx = Ctx {
        state: &state,
        events: &events,
    };
    // As TelescopeHeader.tsx sends it
    for mode in ["scenery", "star"] {
        let result = dispatch(
            &ctx,
            "telescope_set_view_mode",
            json!({ "telescopeId": "t1", "mode": mode }),
        )
        .await
        .unwrap();
        assert_eq!(result["success"], true, "{result}");
    }
    let all = sent(&server, METHODS);
    println!("telescope_set_view_mode sent: {all:?}");
    assert_eq!(all.len(), 2, "{all:?}");
    assert_eq!(all[0]["method"], "iscope_start_view");
    assert_eq!(all[0]["params"]["mode"], "scenery", "{}", all[0]);
    assert_eq!(all[1]["params"]["mode"], "star", "{}", all[1]);
    // a mode and no target, so nothing slews
    for m in &all {
        for absent in ["target_ra_dec", "target_name", "target_type"] {
            assert!(m["params"].get(absent).is_none(), "{m}");
        }
    }

    // Only those two: the solar system view is not switched to from here
    for mode in [
        json!("solar_sys"),
        json!("Scenery"),
        json!(""),
        json!(1),
        Value::Null,
    ] {
        let err = dispatch(
            &ctx,
            "telescope_set_view_mode",
            json!({ "telescopeId": "t1", "mode": mode }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, "invalid_params", "{mode}: {err}");
    }
    assert_eq!(sent(&server, METHODS).len(), 2);
}

#[tokio::test]
async fn the_view_mode_is_not_changed_on_a_parked_mount_or_under_a_stack() {
    for (view, code) in [
        (json!({ "state": "Parked" }), "parked"),
        (json!({ "state": "Parking" }), "parked"),
        (json!({ "state": "working", "stage": "Stack" }), "busy"),
    ] {
        let (server, state, events) = telescope_with_view(view.clone()).await;
        let ctx = Ctx {
            state: &state,
            events: &events,
        };
        let err = dispatch(
            &ctx,
            "telescope_set_view_mode",
            json!({ "telescopeId": "t1", "mode": "scenery" }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, code, "{view}: {err}");
        assert!(
            sent(&server, METHODS).is_empty(),
            "{view}: {:?}",
            sent(&server, METHODS)
        );
    }

    // A live view that is not stacking is switched
    let (server, state, events) =
        telescope_with_view(json!({ "state": "working", "stage": "ContinuousExposure" })).await;
    let ctx = Ctx {
        state: &state,
        events: &events,
    };
    dispatch(
        &ctx,
        "telescope_set_view_mode",
        json!({ "telescopeId": "t1", "mode": "scenery" }),
    )
    .await
    .unwrap();
    assert_eq!(sent(&server, METHODS).len(), 1);
}
