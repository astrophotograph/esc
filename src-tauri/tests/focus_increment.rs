//! `telescope_focus_increment` reads the focuser position and then writes
//! position + increment. These pin what that does with the position as a
//! real telescope reports it, and with two steps asked for at once.

mod common;

use std::time::Duration;

use common::{client_for, load_session, state_with, ReplayServer};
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

/// Known and not fixed (docs/bugs/input-validation.md): two steps at once
/// both read the position before either writes, so one of them is lost.
#[tokio::test]
async fn two_steps_at_once_lose_one() {
    let (server, state) = telescope("s30_fw706_small").await;
    server.respond("get_focuser_position", json!({ "step": 1000 }));

    let (a, b) = tokio::join!(step(&state, 10), step(&state, 10));
    a.unwrap();
    b.unwrap();

    // Two steps of 10 from 1000 should end at 1020. Both went to 1010.
    assert_eq!(moves(&server), vec![json!(1010), json!(1010)]);
}
