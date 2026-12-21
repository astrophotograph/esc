//! `telescope_focus_increment` reads the focuser position and then writes
//! position + increment. These pin what that does with the position as a
//! real telescope reports it, and with two steps asked for at once.

mod common;

use std::time::Duration;

use common::{client_for, load_session, state_with, ReplayServer, Reply};
use eesc_lib::core::{dispatch, Ctx, NoEvents};
use eesc_lib::state::{AppState, ConnectionStatus};
use serde_json::{json, Value};

async fn telescope(session: &str) -> (ReplayServer, AppState) {
    let server = ReplayServer::start(&load_session(session)).await;
    let client = client_for(&server, server.imaging_addr, Duration::from_secs(2)).await;
    let state = state_with(&server, Some(client), ConnectionStatus::Connected);
    (server, state)
}

/// The focuser positions the mock was told to move to.
fn moves(server: &ReplayServer) -> Vec<Value> {
    server
        .received()
        .into_iter()
        .filter(|m| m["method"] == "move_focuser")
        .map(|m| m["params"]["step"].clone())
        .collect()
}

async fn step(state: &AppState, increment: i32) -> Result<Value, eesc_lib::core::CommandError> {
    let ctx = Ctx {
        state,
        events: &NoEvents,
    };
    dispatch(
        &ctx,
        "telescope_focus_increment",
        json!({ "telescopeId": "t1", "increment": increment }),
    )
    .await
}

/// The recorded S50 answers `get_focuser_position` with a bare number
/// (`"result": 1517`), which is what a real telescope sends.
#[tokio::test]
async fn a_step_from_the_position_a_real_telescope_reports() {
    let (server, state) = telescope("s50_fw670_a").await;

    let answer = step(&state, 10).await;
    println!("answer: {answer:?}, moves: {:?}", moves(&server));

    assert!(answer.is_ok(), "{answer:?}");
    assert_eq!(moves(&server), vec![json!(1527)]);
}

#[tokio::test]
async fn a_step_from_a_position_given_as_an_object() {
    let (server, state) = telescope("s30_fw706_small").await;
    server.respond("get_focuser_position", json!({ "step": 1000 }));

    step(&state, -25).await.unwrap();

    assert_eq!(moves(&server), vec![json!(975)]);
}

#[tokio::test]
async fn a_position_that_cannot_be_read_moves_nothing() {
    let (server, state) = telescope("s30_fw706_small").await;
    for unreadable in [json!({}), json!(null), json!("1517"), json!({ "step": "x" })] {
        server.respond("get_focuser_position", unreadable.clone());
        let err = step(&state, 10).await.expect_err("no position, no move");
        assert_eq!(err.code, "device", "{unreadable}: {err:?}");
    }
    assert!(moves(&server).is_empty(), "{:?}", moves(&server));
}

/// The requests about the focuser, in the order the mock received them.
fn focuser_requests(server: &ReplayServer) -> Vec<String> {
    server
        .received()
        .into_iter()
        .filter_map(|m| m["method"].as_str().map(str::to_string))
        .filter(|m| m == "get_focuser_position" || m == "move_focuser")
        .collect()
}

/// Two steps at once used to both read the position before either wrote,
/// so one was lost. Each now reads and writes before the next reads.
#[tokio::test]
async fn two_steps_at_once_take_turns() {
    let (server, state) = telescope("s30_fw706_small").await;
    // The focuser is at 1000, then at 1010 once the first step has moved it.
    server.respond_seq(
        "get_focuser_position",
        vec![Reply::Result(json!(1000)), Reply::Result(json!(1010))],
    );

    let (a, b) = tokio::join!(step(&state, 10), step(&state, 10));
    a.unwrap();
    b.unwrap();

    assert_eq!(
        focuser_requests(&server),
        ["get_focuser_position", "move_focuser", "get_focuser_position", "move_focuser"]
    );
    assert_eq!(moves(&server), vec![json!(1010), json!(1020)]);
}

#[tokio::test]
async fn steps_on_two_telescopes_do_not_wait_for_each_other() {
    let (server, state) = telescope("s30_fw706_small").await;
    server.respond("get_focuser_position", json!(1000));
    // A second telescope that never answers, holding its own turn.
    let quiet = ReplayServer::start(&load_session("s30_fw706_small")).await;
    let slow = client_for(&quiet, quiet.imaging_addr, Duration::from_secs(2)).await;
    quiet.silence(true);
    state.telescopes.write().insert(
        "t2".to_string(),
        eesc_lib::state::TelescopeConnection {
            id: "t2".to_string(),
            host: "127.0.0.1".to_string(),
            port: quiet.control_addr.port(),
            protocol: "seestar".to_string(),
            name: "quiet".to_string(),
            status: ConnectionStatus::Connected,
            client: Some(std::sync::Arc::new(slow)),
        },
    );
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };
    let stuck = dispatch(
        &ctx,
        "telescope_focus_increment",
        json!({ "telescopeId": "t2", "increment": 10 }),
    );

    let began = std::time::Instant::now();
    let (stuck, moved) = tokio::join!(stuck, async {
        let moved = step(&state, 10).await;
        (moved, began.elapsed())
    });

    assert_eq!(stuck.expect_err("t2 never answers").code, "device");
    let (moved, took) = moved;
    moved.unwrap();
    assert!(took < Duration::from_secs(1), "t1 waited for t2: {took:?}");
    assert_eq!(moves(&server), vec![json!(1010)]);
}

#[tokio::test]
async fn the_position_answer_carries_the_number() {
    let (_server, state) = telescope("s50_fw670_a").await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };

    let answer = dispatch(
        &ctx,
        "telescope_get_focuser_position",
        json!({ "telescopeId": "t1" }),
    )
    .await
    .unwrap();
    println!("answer: {answer}");

    assert_eq!(answer["success"], true);
    assert_eq!(answer["position"], 1517);
}
