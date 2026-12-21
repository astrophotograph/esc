//! What `get_telescope_status` does when the link to the telescope comes and
//! goes: the state a poller sees, and what is sent while it is down.
//!
//! The desktop marks a telescope that answers nothing as disconnected, keeps
//! its client (which reconnects by itself), and on the next request sends one
//! probe; an answer makes it connected again. The web server leaves the entry
//! alone and only says `connected: false`.

mod common;

use std::time::Duration;

use common::{client_for, load_session, state_with, until, ReplayServer, Reply};
use eesc_lib::state::{AppState, ConnectionStatus};
use eesc_lib::telescope::{telescope_status, OnDeadLink};
use serde_json::{json, Value};

const SESSION: &str = "s30_fw706_small";
/// How long the client waits for an answer in these tests.
const PATIENCE: Duration = Duration::from_millis(300);
/// The three requests one status takes.
const STATUS_METHODS: &[&str] = &["get_device_state", "scope_get_equ_coord", "get_view_state"];

async fn connected() -> (ReplayServer, AppState) {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let client = client_for(&server, server.imaging_addr, PATIENCE).await;
    let state = state_with(&server, Some(client), ConnectionStatus::Connected);
    (server, state)
}

/// One status request, as JSON.
async fn poll(state: &AppState, on_dead_link: OnDeadLink) -> Value {
    let status = telescope_status(state, "t1", on_dead_link)
        .await
        .expect("a known telescope always has a status");
    serde_json::to_value(status).unwrap()
}

fn marked(state: &AppState) -> String {
    let telescopes = state.telescopes.read();
    serde_json::to_value(&telescopes["t1"].status)
        .unwrap()
        .as_str()
        .unwrap_or("error")
        .to_string()
}

fn has_client(state: &AppState) -> bool {
    state.telescopes.read()["t1"].client.is_some()
}

/// How many status requests the mock has been sent.
fn status_requests(server: &ReplayServer) -> usize {
    STATUS_METHODS.iter().map(|m| server.count(m)).sum()
}

/// A status that says nothing but "not connected".
fn says_only_disconnected(status: &Value) -> bool {
    status["connected"] == false
        && status
            .as_object()
            .unwrap()
            .iter()
            .all(|(key, value)| key == "connected" || value.is_null())
}

#[tokio::test]
async fn a_blip_shows_as_disconnected_and_then_connected_again() {
    let (server, state) = connected().await;

    let before = poll(&state, OnDeadLink::MarkDisconnected).await;
    println!("before: {before}");
    assert_eq!(before["connected"], true);
    assert!(before["batteryPercent"].is_number(), "{before}");
    assert_eq!(marked(&state), "connected");

    // The telescope stops answering.
    server.silence(true);
    let sent = status_requests(&server);
    let during = poll(&state, OnDeadLink::MarkDisconnected).await;
    println!("during: {during}");
    assert!(says_only_disconnected(&during), "{during}");
    assert_eq!(marked(&state), "disconnected");
    assert!(has_client(&state), "the client is kept so it can reconnect");
    assert_eq!(status_requests(&server) - sent, 3);

    // It answers again: one probe, then a full status, the same as before.
    server.silence(false);
    let sent = status_requests(&server);
    let after = poll(&state, OnDeadLink::MarkDisconnected).await;
    println!("after: {after}");
    assert_eq!(after, before);
    assert_eq!(marked(&state), "connected");
    assert_eq!(status_requests(&server) - sent, 4, "one probe and three requests");
}

#[tokio::test]
async fn a_telescope_that_stays_silent_stays_disconnected_and_costs_one_probe_a_poll() {
    let (server, state) = connected().await;
    server.silence(true);

    let first = poll(&state, OnDeadLink::MarkDisconnected).await;
    assert!(says_only_disconnected(&first), "{first}");

    for round in 0..4 {
        let sent = status_requests(&server);
        let probes = server.count("get_view_state");
        let status = poll(&state, OnDeadLink::MarkDisconnected).await;
        assert!(says_only_disconnected(&status), "round {round}: {status}");
        assert_eq!(marked(&state), "disconnected", "round {round}");
        assert!(has_client(&state), "round {round}");
        assert_eq!(status_requests(&server) - sent, 1, "round {round}");
        assert_eq!(server.count("get_view_state") - probes, 1, "round {round}");
    }
}

#[tokio::test]
async fn the_web_server_says_disconnected_and_leaves_the_entry_alone() {
    let (server, state) = connected().await;
    server.silence(true);

    for round in 0..3 {
        let sent = status_requests(&server);
        let status = poll(&state, OnDeadLink::Leave).await;
        assert!(says_only_disconnected(&status), "round {round}: {status}");
        // Still marked connected, so the streams keep serving and every
        // request asks all three questions again.
        assert_eq!(marked(&state), "connected", "round {round}");
        assert_eq!(status_requests(&server) - sent, 3, "round {round}");
    }

    server.silence(false);
    let status = poll(&state, OnDeadLink::Leave).await;
    assert_eq!(status["connected"], true);
}

#[tokio::test]
async fn two_polls_at_once_during_an_outage_agree() {
    let (server, state) = connected().await;
    server.silence(true);

    let (a, b) = tokio::join!(
        poll(&state, OnDeadLink::MarkDisconnected),
        poll(&state, OnDeadLink::MarkDisconnected)
    );
    assert!(says_only_disconnected(&a), "{a}");
    assert!(says_only_disconnected(&b), "{b}");
    assert_eq!(marked(&state), "disconnected");
    assert!(has_client(&state));

    server.silence(false);
    let (a, b) = tokio::join!(
        poll(&state, OnDeadLink::MarkDisconnected),
        poll(&state, OnDeadLink::MarkDisconnected)
    );
    assert_eq!(a["connected"], true, "{a}");
    assert_eq!(b["connected"], true, "{b}");
    assert_eq!(marked(&state), "connected");
}

#[tokio::test]
async fn a_probe_that_times_out_does_not_undo_a_later_one_that_was_answered() {
    let (server, state) = connected().await;
    server.silence(true);
    poll(&state, OnDeadLink::MarkDisconnected).await;
    assert_eq!(marked(&state), "disconnected");

    // The telescope is back, but the first probe sent to it is lost.
    server.silence(false);
    server.respond_seq("get_view_state", vec![Reply::Silent, Reply::Recorded]);
    let probes = server.count("get_view_state");

    let slow = poll(&state, OnDeadLink::MarkDisconnected);
    let fast = async {
        // Start once the first probe is on its way.
        until("the first probe", Duration::from_secs(2), || {
            server.count("get_view_state") > probes
        })
        .await;
        poll(&state, OnDeadLink::MarkDisconnected).await
    };
    let (slow, fast) = tokio::join!(slow, fast);
    println!("slow: {slow}\nfast: {fast}");

    assert!(says_only_disconnected(&slow), "{slow}");
    assert_eq!(fast["connected"], true, "{fast}");
    // The poll whose probe was lost ends last, and leaves the telescope
    // connected.
    assert_eq!(marked(&state), "connected");
}

#[tokio::test]
async fn a_dropped_link_reconnects_by_itself_and_the_next_poll_sees_it() {
    let (server, state) = connected().await;
    assert_eq!(server.connection_count(), 1);
    assert_eq!(poll(&state, OnDeadLink::MarkDisconnected).await["connected"], true);

    server.drop_connections();
    // Whatever a poll sees while the link is down, it does not panic and
    // the client is kept.
    let during = poll(&state, OnDeadLink::MarkDisconnected).await;
    println!("during: {during}, marked {}", marked(&state));
    assert!(has_client(&state));

    until("the client to reconnect", Duration::from_secs(20), || {
        server.connection_count() >= 2
    })
    .await;
    let client = state.telescopes.read()["t1"].client.clone().unwrap();
    client
        .wait_for_connection(Duration::from_secs(10))
        .await
        .expect("the control link should come back");

    let after = poll(&state, OnDeadLink::MarkDisconnected).await;
    println!("after: {after}");
    assert_eq!(after["connected"], true);
    assert_eq!(marked(&state), "connected");
}

#[tokio::test]
async fn a_telescope_that_answers_with_errors_is_still_connected() {
    let (server, state) = connected().await;
    for method in STATUS_METHODS {
        server.respond_error(method, 207, "fail to operate");
    }

    let status = poll(&state, OnDeadLink::MarkDisconnected).await;
    println!("status: {status}");

    // An answer, even a refusal, is a live link. Nothing is known, though:
    // every other field is empty.
    assert_eq!(status["connected"], true);
    assert_eq!(status["batteryPercent"], json!(null));
    assert_eq!(status["ra"], json!(null));
    assert_eq!(marked(&state), "connected");
}

#[tokio::test]
async fn a_telescope_with_no_client_is_disconnected_without_asking() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_with(&server, None, ConnectionStatus::Disconnected);

    let status = poll(&state, OnDeadLink::MarkDisconnected).await;

    assert!(says_only_disconnected(&status), "{status}");
    assert_eq!(status_requests(&server), 0);
}
