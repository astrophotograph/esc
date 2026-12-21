//! A telescope marked remote is operated and never set up: its clock,
//! location, settings and mount mode are left alone and it is not rebooted
//! (`core::remote`). A changed setting on a telescope at another site can
//! need a person there to put right.

mod common;

use std::time::Duration;

use common::{ask_web, client_for, load_session, state_with, ReplayServer};
use eesc_lib::core::remote::{CODE, REFUSED};
use eesc_lib::core::{dispatch, Ctx, NoEvents};
use eesc_lib::state::{AppState, ConnectionStatus};
use serde_json::{json, Value};

const SESSION: &str = "s30_fw706_small";

/// A telescope whose clock was never set.
fn wrong_clock() -> Value {
    json!({ "year": 2020, "mon": 1, "day": 1, "hour": 0, "min": 3, "sec": 7, "time_zone": "Asia/Shanghai" })
}

/// A mock with a wrong clock, known to the state as "t1" and not connected.
async fn telescope_with_a_wrong_clock() -> (ReplayServer, AppState) {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    server.respond("pi_get_time", wrong_clock());
    let state = state_with(&server, None, ConnectionStatus::Disconnected);
    (server, state)
}

async fn connect(state: &AppState, payload: Value) -> Value {
    let ctx = Ctx {
        state,
        events: &NoEvents,
    };
    dispatch(&ctx, "connect_telescope", payload).await.unwrap()
}

#[tokio::test]
async fn connecting_sets_a_wrong_clock_on_a_telescope_that_is_not_remote() {
    let (server, state) = telescope_with_a_wrong_clock().await;

    let answer = connect(&state, json!({ "telescopeId": "t1" })).await;

    assert_eq!(answer["remote"], false);
    assert_eq!(server.count("pi_get_time"), 1);
    assert_eq!(server.count("pi_set_time"), 1);
}

#[tokio::test]
async fn connecting_leaves_a_remote_telescopes_wrong_clock_alone() {
    let (server, state) = telescope_with_a_wrong_clock().await;

    let answer = connect(&state, json!({ "telescopeId": "t1", "remote": true })).await;

    assert_eq!(answer["remote"], true);
    assert_eq!(server.count("pi_get_time"), 1, "read, to report it");
    assert_eq!(server.count("pi_set_time"), 0);
    let status = ask_web(&state, "get_telescope_status", &json!({ "telescopeId": "t1" })).await;
    assert_eq!(status["body"]["remote"], true);
}

/// The mark is the server's, not the caller's: a client that does not know
/// of it (another browser) does not lift it, and one that says so does.
#[tokio::test]
async fn the_mark_is_kept_until_it_is_taken_off() {
    let (server, state) = telescope_with_a_wrong_clock().await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };
    let t1 = json!({ "telescopeId": "t1" });

    connect(&state, json!({ "telescopeId": "t1", "remote": true })).await;
    dispatch(&ctx, "disconnect_telescope", t1.clone()).await.unwrap();

    let answer = connect(&state, t1.clone()).await;
    assert_eq!(answer["remote"], true);
    assert_eq!(server.count("pi_set_time"), 0);
    dispatch(&ctx, "disconnect_telescope", t1.clone()).await.unwrap();

    let answer = connect(&state, json!({ "telescopeId": "t1", "remote": false })).await;
    assert_eq!(answer["remote"], false);
    assert_eq!(server.count("pi_set_time"), 1);
}

/// The same telescope reached under another id is still remote.
#[tokio::test]
async fn the_mark_follows_the_address() {
    let (server, state) = telescope_with_a_wrong_clock().await;
    let (host, port) = {
        let telescopes = state.telescopes.read();
        (telescopes["t1"].host.clone(), telescopes["t1"].port)
    };
    state.remote.set("some-other-id", &host, port, true);

    let answer = connect(&state, json!({ "telescopeId": "t1" })).await;

    assert_eq!(answer["remote"], true);
    assert_eq!(server.count("pi_set_time"), 0);
}

fn payload_for(command: &str) -> Value {
    match command {
        "telescope_startup" | "set_scope_location" => {
            json!({ "telescopeId": "t1", "lat": 30.0, "lon": -100.0 })
        }
        "set_scope_settings" => {
            json!({ "telescopeId": "t1", "settings": { "autoPowerOff": true, "dewHeaterEnabled": true } })
        }
        "telescope_set_mount_mode" => json!({ "telescopeId": "t1", "eqMode": true }),
        "telescope_reboot" => json!({ "telescopeId": "t1" }),
        other => panic!("no payload for {other}: add one, it is refused for remote telescopes"),
    }
}

/// What each refused command would have sent.
const WRITES: &[&str] = &[
    "pi_set_time",
    "set_user_location",
    "set_setting",
    "pi_output_set2",
    "scope_park",
    "pi_reboot",
];

async fn connected(remote: bool) -> (ReplayServer, AppState) {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let client = client_for(&server, server.imaging_addr, Duration::from_secs(2)).await;
    let state = state_with(&server, Some(client), ConnectionStatus::Connected);
    if remote {
        let (host, port) = {
            let telescopes = state.telescopes.read();
            (telescopes["t1"].host.clone(), telescopes["t1"].port)
        };
        state.remote.set("t1", &host, port, true);
    }
    (server, state)
}

#[tokio::test]
async fn a_remote_telescope_is_not_sent_what_would_change_its_setup() {
    let (server, state) = connected(true).await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };

    for command in REFUSED {
        let err = dispatch(&ctx, command, payload_for(command))
            .await
            .expect_err(command);
        assert_eq!(err.code, CODE, "{command}");
        assert!(err.message.contains("marked remote"), "{command}: {}", err.message);
    }
    for write in WRITES {
        assert_eq!(server.count(write), 0, "{write} was sent");
    }

    // and on the web API
    let web = ask_web(&state, "telescope_reboot", &json!({ "telescopeId": "t1" })).await;
    println!("web: {web}");
    assert_ne!(web["status"], 200);
    assert!(web["body"].to_string().contains("marked remote"), "{web}");
    assert_eq!(server.count("pi_reboot"), 0);
}

#[tokio::test]
async fn a_remote_telescope_is_still_operated() {
    let (server, state) = connected(true).await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };
    server.respond("get_focuser_position", json!(1000));

    dispatch(
        &ctx,
        "telescope_focus_increment",
        json!({ "telescopeId": "t1", "increment": 10 }),
    )
    .await
    .unwrap();
    dispatch(
        &ctx,
        "telescope_set_exposure",
        json!({ "telescopeId": "t1", "exposureMs": 10000 }),
    )
    .await
    .unwrap();

    assert_eq!(server.count("move_focuser"), 1);
    assert_eq!(server.count("set_setting"), 1, "the exposure, which is operating it");
}

#[tokio::test]
async fn the_same_commands_reach_a_telescope_that_is_not_remote() {
    let (server, state) = connected(false).await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };

    for command in REFUSED {
        if let Err(err) = dispatch(&ctx, command, payload_for(command)).await {
            assert_ne!(err.code, CODE, "{command}");
        }
    }

    assert_eq!(server.count("pi_reboot"), 1);
    assert!(server.count("set_user_location") >= 1);
    assert!(server.count("set_setting") >= 1);
}
