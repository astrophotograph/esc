//! The Sun rule and the plan command, through the command core against a
//! mock telescope: a goto or a plan near the Sun sends nothing unless a
//! solar filter is confirmed.

mod common;

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use common::{load_session, ReplayServer};
use eesc_lib::catalog::sun_ra_dec;
use eesc_lib::core::CommandError;
use eesc_lib::core::{dispatch_with, Ctx, NoEvents};
use eesc_lib::guard::{self, GuardCtx};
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

/// The gotos and plans the mock received, as `{method, params}`.
fn pointing(server: &ReplayServer) -> Vec<Value> {
    server
        .received()
        .into_iter()
        .filter(|m| {
            let method = m["method"].as_str().unwrap_or("");
            method == "iscope_start_view" || method == "set_view_plan"
        })
        .map(|m| json!({ "method": m["method"], "params": m.get("params").cloned() }))
        .collect()
}

/// A fixed time: the rules are given it, and never read the clock.
fn midsummer_noon() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 6, 21, 12, 0, 0).unwrap()
}

/// Run a command under the real rules at [`midsummer_noon`].
async fn run(ctx: &Ctx<'_>, name: &str, payload: Value) -> Result<Value, CommandError> {
    dispatch_with(
        ctx,
        guard::rules(),
        &GuardCtx {
            now: midsummer_noon(),
        },
        name,
        payload,
    )
    .await
}

#[tokio::test]
async fn a_goto_at_the_sun_sends_nothing_until_a_solar_filter_is_confirmed() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };
    let (ra, dec) = sun_ra_dec(midsummer_noon());

    // As the frontend sends a goto, and flat; by any name
    for payload in [
        json!({ "telescopeId": "t1", "params": { "target_name": "Sun", "ra": ra, "dec": dec } }),
        json!({ "telescopeId": "t1", "targetName": "M 42", "ra": ra, "dec": dec + 9.0 }),
        // a string is not a confirmation
        json!({ "telescopeId": "t1", "ra": ra, "dec": dec, "confirmedSolar": "true" }),
        json!({ "telescopeId": "t1", "ra": ra, "dec": dec, "confirmedSolar": false }),
    ] {
        let err = run(&ctx, "goto_target", payload.clone()).await.unwrap_err();
        assert_eq!(err.code, "guard_refused", "{payload}: {err}");
        assert!(
            err.message
                .starts_with("Refused by sun_avoidance: the target is "),
            "{err}"
        );
        assert!(
            err.message
                .ends_with("(set confirmedSolar: true to override)"),
            "{err}"
        );
    }
    assert!(pointing(&server).is_empty(), "{:?}", pointing(&server));

    // Confirmed, in either spelling and at either level
    for payload in [
        json!({ "telescopeId": "t1", "params": { "target_name": "Sun", "ra": ra, "dec": dec }, "confirmedSolar": true }),
        json!({ "telescope_id": "t1", "ra": ra, "dec": dec, "confirmed_solar": true }),
    ] {
        run(&ctx, "goto_target", payload.clone())
            .await
            .unwrap_or_else(|e| panic!("{payload}: {e}"));
    }
    // and away from the Sun nothing needs confirming
    run(
        &ctx,
        "goto_target",
        json!({ "telescopeId": "t1", "params": { "target_name": "M 13", "ra": 16.69, "dec": 36.46 } }),
    )
    .await
    .unwrap();

    let sent = pointing(&server);
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert!(sent.iter().all(|m| m["method"] == "iscope_start_view"));
}

fn night_plan() -> Value {
    json!({
        "plan_name": "night",
        "update_time_seestar": "2026.06.21",
        "list": [
            { "target_id": 1, "target_name": "M 13", "alias_name": "", "target_ra_dec": [16.69, 36.46], "start_min": 1300, "duration_min": 60, "lp_filter": false },
            { "target_id": 2, "target_name": "M 57", "alias_name": "", "target_ra_dec": [18.89, 33.03], "start_min": 1400, "duration_min": 45, "lp_filter": true },
        ]
    })
}

#[tokio::test]
async fn a_plan_goes_to_the_device_as_it_was_given() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };

    let result = run(
        &ctx,
        "schedule_set_view_plan",
        json!({ "telescopeId": "t1", "plan": night_plan() }),
    )
    .await
    .unwrap();
    assert_eq!(result["success"], true, "{result}");
    assert_eq!(result["code"], 0);

    let sent = pointing(&server);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0]["method"], "set_view_plan");
    // Every member of the plan arrives, unchanged
    let params = sent[0]["params"].to_string();
    for expected in [
        "\"plan_name\":\"night\"",
        "\"update_time_seestar\":\"2026.06.21\"",
        "\"target_name\":\"M 13\"",
        "\"target_ra_dec\":[16.69,36.46]",
        "\"start_min\":1300",
        "\"duration_min\":60",
        "\"target_name\":\"M 57\"",
        "\"target_ra_dec\":[18.89,33.03]",
        "\"lp_filter\":true",
    ] {
        assert!(params.contains(expected), "{expected} not in {params}");
    }
}

#[tokio::test]
async fn a_plan_with_a_target_at_the_sun_sends_nothing() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };
    let (ra, dec) = sun_ra_dec(midsummer_noon());
    let mut plan = night_plan();
    plan["list"].as_array_mut().unwrap().push(json!({
        "target_id": 3, "target_name": "Daytime", "target_ra_dec": [ra, dec], "start_min": 1700, "duration_min": 30
    }));

    let err = run(
        &ctx,
        "schedule_set_view_plan",
        json!({ "telescopeId": "t1", "plan": plan.clone() }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "guard_refused");
    assert!(
        err.message.contains("target 3 of the plan (Daytime)"),
        "{err}"
    );
    assert!(pointing(&server).is_empty(), "{:?}", pointing(&server));

    // With a solar filter confirmed, the whole plan goes
    run(
        &ctx,
        "schedule_set_view_plan",
        json!({ "telescopeId": "t1", "plan": plan, "confirmedSolar": true }),
    )
    .await
    .unwrap();
    assert_eq!(pointing(&server).len(), 1);
}

#[tokio::test]
async fn a_plan_that_is_empty_or_has_a_target_without_coordinates_sends_nothing() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };

    let mut no_coordinates = night_plan();
    no_coordinates["list"][1]
        .as_object_mut()
        .unwrap()
        .remove("target_ra_dec");
    let mut half_a_coordinate = night_plan();
    half_a_coordinate["list"][0]["target_ra_dec"] = json!([16.69]);
    let mut text_coordinate = night_plan();
    text_coordinate["list"][0]["target_ra_dec"] = json!(["16.69", 36.46]);

    for (payload, expected) in [
        (json!({ "telescopeId": "t1" }), "plan"),
        (
            json!({ "telescopeId": "t1", "plan": { "plan_name": "x", "list": [] } }),
            "Plan has no targets",
        ),
        (
            json!({ "telescopeId": "t1", "plan": { "plan_name": "x" } }),
            "Plan has no targets",
        ),
        (
            json!({ "telescopeId": "t1", "plan": no_coordinates }),
            "target 2 has no target_ra_dec",
        ),
        (
            json!({ "telescopeId": "t1", "plan": half_a_coordinate }),
            "target 1 has no target_ra_dec",
        ),
        (
            json!({ "telescopeId": "t1", "plan": text_coordinate }),
            "target 1 has no target_ra_dec",
        ),
    ] {
        let err = run(&ctx, "schedule_set_view_plan", payload.clone())
            .await
            .unwrap_err();
        assert_eq!(err.code, "invalid_params", "{payload}: {err}");
        assert!(err.message.contains(expected), "{payload}: {err}");
    }
    assert!(pointing(&server).is_empty(), "{:?}", pointing(&server));
}

/// The web server's `/api/...` reaches the same rule.
#[tokio::test]
async fn the_web_api_refuses_the_sun_as_it_is_now() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = Arc::new(state_connected_to(&server).await);
    let router = eesc_lib::web::create_router(state, None);
    // This path reads the clock, so the Sun is asked for at the same moment
    let (ra, dec) = sun_ra_dec(Utc::now());
    let post = |command: &str, body: Value| {
        Request::post(format!("/api/{command}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    };

    let response = router
        .clone()
        .oneshot(post(
            "goto_target",
            json!({ "telescopeId": "t1", "params": { "target_name": "Sun", "ra": ra, "dec": dec } }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = router
        .clone()
        .oneshot(post(
            "schedule_set_view_plan",
            json!({ "telescopeId": "t1", "plan": {
                "plan_name": "day",
                "list": [{ "target_id": 1, "target_name": "Sun", "target_ra_dec": [ra, dec], "start_min": 700, "duration_min": 30 }]
            } }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(pointing(&server).is_empty(), "{:?}", pointing(&server));

    let response = router
        .oneshot(post(
            "goto_target",
            json!({ "telescopeId": "t1", "params": { "target_name": "Sun", "ra": ra, "dec": dec }, "confirmedSolar": true }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(pointing(&server).len(), 1);
}
