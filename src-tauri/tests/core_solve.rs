//! `telescope_solve` and `telescope_sync`, through the command core against
//! a mock telescope that answers `start_solve` the way the test says.

mod common;

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{load_session, ReplayServer, Scripted};
use eesc_lib::core::{command_names, dispatch, Ctx, NoEvents};
use eesc_lib::state::{AppState, ConnectionStatus, TelescopeConnection};
use scopinator_seestar::{SeestarClient, SeestarConfig};
use serde_json::{json, Value};

const SESSION: &str = "s30_fw706_small";

/// A mock telescope with these methods scripted, and a state with one
/// connected telescope, "t1", talking to it.
///
/// The session's own events are left out: it holds the `PlateSolve` events
/// of a goto, which the mock would push on connect and a solve would then
/// take for its own.
async fn telescope(scripted: &[(&str, Scripted)]) -> (ReplayServer, AppState) {
    let mut session = load_session(SESSION);
    session
        .records
        .retain(|r| r.is_client() || r.message().get("Event").is_none());
    let scripted: HashMap<String, Scripted> = scripted
        .iter()
        .map(|(method, s)| (method.to_string(), s.clone()))
        .collect();
    let server = ReplayServer::start_scripted(&session, scripted).await;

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
    (server, state)
}

fn event(data: Value) -> Value {
    let mut event = json!({ "Event": "PlateSolve", "Timestamp": "1.0" });
    event
        .as_object_mut()
        .unwrap()
        .extend(data.as_object().unwrap().clone());
    event
}

fn events(list: &[Value]) -> Scripted {
    Scripted {
        response: None,
        events: list.iter().cloned().map(event).collect(),
    }
}

/// The methods the mock received, of these.
fn sent(server: &ReplayServer, methods: &[&str]) -> Vec<Value> {
    server
        .received()
        .into_iter()
        .filter(|m| methods.contains(&m["method"].as_str().unwrap_or("")))
        .map(|m| json!({ "method": m["method"], "params": m.get("params").cloned() }))
        .collect()
}

async fn solve(state: &AppState, payload: Value) -> Value {
    let ctx = Ctx {
        state,
        events: &NoEvents,
    };
    dispatch(&ctx, "telescope_solve", payload).await.unwrap()
}

// The events of a solve asked for with `start_solve`, as the hardware sends
// them: the position is in the first `complete`, the second has none.
fn a_solve_that_works() -> Vec<Value> {
    vec![
        json!({"page": "focus", "state": "start"}),
        json!({"page": "focus", "state": "solving", "star_number": 817}),
        json!({"page": "focus", "state": "complete", "result": {
            "angle": 0.779999, "duration_ms": 2768, "focal_len": 149.809067,
            "fov": [1.1987, 2.12953], "image_id": 65535,
            "ra_dec": [0.164201, 29.244796], "star_number": 817}}),
        json!({"state": "complete", "lapse_ms": 2770, "route": []}),
    ]
}

#[test]
fn the_core_handles_solve_and_sync() {
    for name in ["telescope_solve", "telescope_sync"] {
        assert!(command_names().contains(&name), "{name}");
    }
}

#[tokio::test]
async fn a_solve_returns_the_position_the_telescope_found() {
    let (server, state) = telescope(&[("start_solve", events(&a_solve_that_works()))]).await;

    let answer = solve(&state, json!({ "telescopeId": "t1" })).await;
    println!("answer: {answer}");

    assert_eq!(answer["success"], true);
    assert_eq!(answer["status"], "success");
    assert_eq!(answer["solver"], "seestar");
    assert_eq!(answer["raHours"], 0.164201);
    assert!((answer["ra"].as_f64().unwrap() - 0.164201 * 15.0).abs() < 1e-9);
    assert_eq!(answer["dec"], 29.244796);
    assert_eq!(answer["fovDeg"], json!([1.1987, 2.12953]));
    assert_eq!(answer["orientation"], 0.779999);
    assert_eq!(answer["starCount"], 817);
    assert_eq!(answer["durationMs"], 2768);
    // One solve was started, and the stored result was not needed.
    let methods: Vec<Value> = sent(&server, &["start_solve", "get_solve_result"])
        .into_iter()
        .map(|m| m["method"].clone())
        .collect();
    assert_eq!(methods, vec![json!("start_solve")]);
}

#[tokio::test]
async fn a_solve_that_fails_says_why() {
    let failing = events(&[
        json!({"page": "focus", "state": "start"}),
        json!({"page": "focus", "state": "fail", "error": "solve failed", "code": 251,
               "star_number": 723}),
    ]);
    let (_server, state) = telescope(&[("start_solve", failing)]).await;

    let answer = solve(&state, json!({ "telescopeId": "t1" })).await;
    println!("answer: {answer}");

    assert_eq!(answer["success"], false);
    assert_eq!(answer["status"], "failed");
    assert_eq!(answer["error"], "solve failed");
    assert_eq!(answer["code"], 251);
    assert_eq!(answer["starCount"], 723);
    assert!(answer.get("ra").is_none());
}

#[tokio::test]
async fn a_solve_the_telescope_refuses_to_start_fails_at_once() {
    let refused = Scripted {
        response: Some(json!({"jsonrpc": "2.0", "method": "start_solve", "code": 207,
            "error": "fail to operate", "result": null})),
        events: vec![],
    };
    let (_server, state) = telescope(&[("start_solve", refused)]).await;

    let began = Instant::now();
    let answer = solve(&state, json!({ "telescopeId": "t1" })).await;
    println!("answer: {answer}");

    assert_eq!(answer["status"], "failed");
    assert_eq!(answer["error"], "fail to operate");
    assert!(began.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn a_complete_without_a_position_reads_the_stored_result() {
    // Only the second `complete` arrives.
    let start = events(&[json!({"state": "complete", "lapse_ms": 2770, "route": []})]);
    let stored = Scripted {
        response: Some(json!({"jsonrpc": "2.0", "method": "get_solve_result", "code": 0,
            "result": {"state": "complete", "ra_dec": [5.5, -5.25], "fov": [1.2, 2.1],
                       "angle": 10.0, "star_number": 400, "duration_ms": 3000}})),
        events: vec![],
    };
    let (server, state) =
        telescope(&[("start_solve", start), ("get_solve_result", stored)]).await;

    let answer = solve(&state, json!({ "telescopeId": "t1" })).await;
    println!("answer: {answer}");

    assert_eq!(answer["status"], "success");
    assert_eq!(answer["raHours"], 5.5);
    assert_eq!(answer["dec"], -5.25);
    let methods: Vec<Value> = sent(&server, &["start_solve", "get_solve_result"])
        .into_iter()
        .map(|m| m["method"].clone())
        .collect();
    assert_eq!(methods, vec![json!("start_solve"), json!("get_solve_result")]);
}

#[tokio::test]
async fn a_complete_with_nothing_stored_is_a_failure() {
    let start = events(&[json!({"state": "complete", "lapse_ms": 2770, "route": []})]);
    let nothing = Scripted {
        response: Some(json!({"jsonrpc": "2.0", "method": "get_solve_result", "code": 215,
            "error": "no solve data", "result": null})),
        events: vec![],
    };
    let (_server, state) =
        telescope(&[("start_solve", start), ("get_solve_result", nothing)]).await;

    let answer = solve(&state, json!({ "telescopeId": "t1" })).await;
    println!("answer: {answer}");

    assert_eq!(answer["success"], false);
    assert_eq!(answer["status"], "failed");
    assert!(answer["error"]
        .as_str()
        .unwrap()
        .contains("without a position"));
}

#[tokio::test]
async fn a_solve_that_never_ends_times_out() {
    let stuck = events(&[json!({"page": "focus", "state": "start"})]);
    let (_server, state) = telescope(&[("start_solve", stuck)]).await;

    let began = Instant::now();
    // Below the shortest wait allowed, so it is raised to that.
    let answer = solve(&state, json!({ "telescopeId": "t1", "timeoutSecs": 1 })).await;
    let took = began.elapsed();
    println!("answer after {took:?}: {answer}");

    assert_eq!(answer["success"], false);
    assert_eq!(answer["status"], "timeout");
    assert!(took >= Duration::from_secs(5) && took < Duration::from_secs(8));
}

#[tokio::test]
async fn solve_on_a_telescope_that_is_not_there_sends_nothing() {
    let (server, state) = telescope(&[]).await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };
    let err = dispatch(&ctx, "telescope_solve", json!({ "telescopeId": "nope" }))
        .await
        .unwrap_err();
    assert_eq!(err.code, "not_connected");
    assert!(sent(&server, &["start_solve"]).is_empty());
}

#[tokio::test]
async fn sync_sends_hours_and_degrees() {
    let (server, state) = telescope(&[]).await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };

    let answer = dispatch(
        &ctx,
        "telescope_sync",
        json!({ "telescopeId": "t1", "ra": 0.164201, "dec": 29.244796 }),
    )
    .await
    .unwrap();
    println!("answer: {answer}");

    assert_eq!(answer["success"], true);
    // The client appends "verify" for this firmware; the position leads.
    let all = sent(&server, &["scope_sync"]);
    assert_eq!(all.len(), 1, "{all:?}");
    let params = all[0]["params"].as_array().unwrap();
    assert_eq!(params[..2], [json!(0.164201), json!(29.244796)]);
}

#[tokio::test]
async fn sync_to_a_position_off_the_sky_sends_nothing() {
    let (server, state) = telescope(&[]).await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };

    for (ra, dec) in [(24.0, 0.0), (-1.0, 0.0), (1.0, 91.0), (1.0, -90.5), (360.0, 10.0)] {
        let err = dispatch(
            &ctx,
            "telescope_sync",
            json!({ "telescopeId": "t1", "ra": ra, "dec": dec }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, "invalid_params", "{ra} {dec}: {err:?}");
    }
    // A missing coordinate is not defaulted.
    let err = dispatch(&ctx, "telescope_sync", json!({ "telescopeId": "t1", "ra": 1.0 }))
        .await
        .unwrap_err();
    assert_eq!(err.code, "invalid_params");

    assert!(sent(&server, &["scope_sync"]).is_empty());
}
