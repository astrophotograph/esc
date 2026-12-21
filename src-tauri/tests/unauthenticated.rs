//! A telescope whose firmware wants a signed handshake (7.18 and later),
//! with no interop key configured.
//!
//! Such a telescope answers `get_verify_str` with a challenge and then says
//! nothing to anything else on that connection (scopinator-rs
//! `docs/protocol/hardware-observations.md`). These pin what ESC shows for
//! it, in the command core and on the web API. See
//! `docs/bugs/missing-pem-silent.md`.

mod common;

use std::time::{Duration, Instant};

use common::{ask_web, load_session, state_with, ReplayServer};
use eesc_lib::core::{dispatch, Ctx, NoEvents};
use eesc_lib::state::{AppState, ConnectionStatus};
use serde_json::{json, Value};

const SESSION: &str = "s30_fw706_small";

/// A mock that behaves like firmware 7.18+ towards a client with no key,
/// and a state that knows it as "t1", not connected, with no key configured.
async fn telescope_that_wants_a_key() -> (ReplayServer, AppState) {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    server.respond(
        "get_verify_str",
        json!({ "str": "0123456789abcdef0123456789abcdef" }),
    );
    server.silence(true);
    let state = state_with(&server, None, ConnectionStatus::Disconnected);
    assert!(state.interop_pem.read().is_none());
    (server, state)
}

fn marked(state: &AppState) -> Value {
    serde_json::to_value(&state.telescopes.read()["t1"].status).unwrap()
}

fn has_client(state: &AppState) -> bool {
    state.telescopes.read()["t1"].client.is_some()
}

#[tokio::test]
async fn connecting_without_a_key_fails_and_says_a_key_is_needed() {
    let (server, state) = telescope_that_wants_a_key().await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };

    let began = Instant::now();
    let err = dispatch(&ctx, "connect_telescope", json!({ "telescopeId": "t1" }))
        .await
        .expect_err("a telescope that wants a key does not connect without one");
    println!("after {:?}: {err:?}; marked {}", began.elapsed(), marked(&state));

    assert_eq!(err.code, "device");
    // Said in this app's terms: what is missing and where it goes.
    assert!(
        err.message.contains("needs an interop key")
            && err.message.contains("Seestar Interop PEM path in Settings"),
        "{}",
        err.message
    );
    // Found out from the handshake, not by waiting out a request.
    assert!(began.elapsed() < Duration::from_secs(8), "{:?}", began.elapsed());
    assert!(!has_client(&state));
    // The handshake was tried, and no command was sent after it failed.
    assert_eq!(server.count("get_verify_str"), 1);
    for method in ["pi_get_time", "pi_set_time", "get_device_state", "iscope_start_view"] {
        assert_eq!(server.count(method), 0, "{method}");
    }

    // Not left "connecting": the entry says it failed, and why.
    let marked = marked(&state);
    assert!(
        marked["error"].as_str().unwrap().contains("needs an interop key"),
        "{marked}"
    );

    // A second attempt is made, and fails the same way.
    let again = dispatch(&ctx, "connect_telescope", json!({ "telescopeId": "t1" }))
        .await
        .expect_err("still no key");
    assert_eq!(again.code, "device");
    assert_eq!(server.count("get_verify_str"), 2);
}

#[tokio::test]
async fn the_web_api_refuses_the_same_way_and_later_commands_say_not_connected() {
    let (server, state) = telescope_that_wants_a_key().await;
    let t1 = json!({ "telescopeId": "t1" });

    let connect = ask_web(&state, "connect_telescope", &t1).await;
    println!("connect: {connect}");
    assert_eq!(connect["status"], 500);
    assert_eq!(connect["body"]["success"], false);
    assert!(
        connect["body"]["error"]
            .as_str()
            .unwrap()
            .contains("needs an interop key"),
        "{connect}"
    );

    // Nothing is sent for a goto or a view: the answer is that the
    // telescope is not connected.
    let goto = ask_web(
        &state,
        "goto_target",
        &json!({ "telescopeId": "t1", "ra": 16.69, "dec": 36.46 }),
    )
    .await;
    println!("goto: {goto}");
    assert_eq!(goto["body"]["success"], false);
    assert_eq!(goto["body"]["code"], "not_connected");
    let imaging = ask_web(&state, "imaging_start", &t1).await;
    println!("imaging: {imaging}");
    assert_eq!(imaging["body"]["code"], "not_connected");
    assert_eq!(server.count("iscope_start_view"), 0);

    // And the status says not connected, with nothing about why.
    let status = ask_web(&state, "get_telescope_status", &t1).await;
    println!("status: {status}");
    assert_eq!(status["status"], 200);
    assert_eq!(status["body"]["connected"], false);
    let mentions_a_key = status["body"]
        .as_object()
        .unwrap()
        .keys()
        .any(|k| k.to_lowercase().contains("auth") || k.to_lowercase().contains("verif"));
    assert!(!mentions_a_key, "{status}");
}
