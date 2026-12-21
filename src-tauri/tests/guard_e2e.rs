//! The property the guard exists for, end to end: there is no way to the
//! device that skips it, and a stop always gets through.
//!
//! Two ways in are driven here against a mock telescope:
//!
//! - the web server's router (`web::create_router`), as a browser or a
//!   script reaches it;
//! - `core::dispatch_with`, which is what every desktop (Tauri) command
//!   calls. A Tauri command itself cannot be called without a running app,
//!   so `the_desktop_commands_delegate_to_the_core` reads the source instead
//!   and checks that each one does nothing but hand over to the core.
//!
//! The rule modules have their own tests for where each line is drawn.

mod common;

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Utc};
use common::{load_session, ReplayServer};
use eesc_lib::catalog::sun_ra_dec;
use eesc_lib::core::{command_names, dispatch_with, CommandError, Ctx, NoEvents};
use eesc_lib::guard::{self, Call, GuardCtx, Rule, Verdict, NEVER_REFUSED};
use eesc_lib::state::{AppState, ConnectionStatus, TelescopeConnection};
use scopinator_seestar::{SeestarClient, SeestarConfig};
use serde_json::{json, Value};
use tower::ServiceExt;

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

/// What the client sends by itself, whatever is asked of it: everything
/// else the mock receives was a command's doing.
const HOUSEKEEPING: &[&str] = &[
    "test_connection",
    "get_device_state",
    "get_view_state",
    "scope_get_equ_coord",
    "get_verify_str",
    "verify_client",
    "pi_is_verified",
    "pi_get_time",
];

/// What the mock received from commands, as `{method, params}`: none of the
/// client's own housekeeping.
fn commanded(server: &ReplayServer) -> Vec<Value> {
    server
        .received()
        .into_iter()
        .filter(|m| !HOUSEKEEPING.contains(&m["method"].as_str().unwrap_or("")))
        .map(|m| json!({ "method": m["method"], "params": m.get("params").cloned() }))
        .collect()
}

/// One way into the device.
enum Entry {
    /// The web server: `POST /api/<command>`. It reads the clock.
    Web(Router),
    /// What the desktop commands call, with the real rules.
    Core(AppState),
}

/// What came back, in the terms both entries share.
#[derive(Debug)]
struct Outcome {
    /// `None` when the command ran.
    error_code: Option<String>,
    message: String,
    /// The web entry's status.
    status: Option<StatusCode>,
}

impl Entry {
    fn name(&self) -> &'static str {
        match self {
            Entry::Web(_) => "web",
            Entry::Core(_) => "core",
        }
    }

    async fn send(&self, now: DateTime<Utc>, command: &str, payload: Value) -> Outcome {
        match self {
            Entry::Web(router) => {
                let request = Request::post(format!("/api/{command}"))
                    .header("content-type", "application/json")
                    .body(Body::from(payload.to_string()))
                    .unwrap();
                let response = router.clone().oneshot(request).await.unwrap();
                let status = response.status();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap();
                let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                Outcome {
                    error_code: if status.is_success() {
                        None
                    } else {
                        Some(body["code"].as_str().unwrap_or("(no code)").to_string())
                    },
                    message: body["error"].as_str().unwrap_or("").to_string(),
                    status: Some(status),
                }
            }
            Entry::Core(state) => {
                let ctx = Ctx {
                    state,
                    events: &NoEvents,
                };
                let result =
                    dispatch_with(&ctx, guard::rules(), &GuardCtx { now }, command, payload).await;
                match result {
                    Ok(_) => Outcome {
                        error_code: None,
                        message: String::new(),
                        status: None,
                    },
                    Err(CommandError { code, message }) => Outcome {
                        error_code: Some(code),
                        message,
                        status: None,
                    },
                }
            }
        }
    }
}

/// A mock telescope and one way into it. `web` picks which.
async fn entry(web: bool) -> (ReplayServer, Entry) {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let entry = if web {
        Entry::Web(eesc_lib::web::create_router(Arc::new(state), None))
    } else {
        Entry::Core(state)
    };
    (server, entry)
}

fn assert_refused(entry: &Entry, outcome: &Outcome, what: &str) {
    assert_eq!(
        outcome.error_code.as_deref(),
        Some("guard_refused"),
        "{}: {what}: {outcome:?}",
        entry.name()
    );
    if let Some(status) = outcome.status {
        assert_eq!(status, StatusCode::CONFLICT, "{what}: {outcome:?}");
    }
}

#[tokio::test]
async fn a_goto_at_the_sun_is_refused_by_either_way_in_and_sent_once_confirmed() {
    for web in [true, false] {
        let (server, entry) = entry(web).await;
        // The web entry reads the clock; the Sun is asked for at the same moment
        let now = Utc::now();
        let (ra, dec) = sun_ra_dec(now);
        let goto = json!({ "telescopeId": "t1", "params": { "target_name": "Sun", "ra": ra, "dec": dec } });

        let outcome = entry.send(now, "goto_target", goto.clone()).await;
        assert_refused(&entry, &outcome, "goto at the Sun");
        assert!(
            outcome.message.contains("sun_avoidance") && outcome.message.contains("confirmedSolar"),
            "{}: {outcome:?}",
            entry.name()
        );
        assert!(commanded(&server).is_empty(), "{:?}", commanded(&server));

        let mut confirmed = goto;
        confirmed["confirmedSolar"] = json!(true);
        let outcome = entry.send(now, "goto_target", confirmed).await;
        assert_eq!(outcome.error_code, None, "{}: {outcome:?}", entry.name());
        let sent = commanded(&server);
        assert_eq!(sent.len(), 1, "{}: {sent:?}", entry.name());
        assert_eq!(sent[0]["method"], "iscope_start_view");
    }
}

#[tokio::test]
async fn a_goto_outside_the_sky_is_refused_by_either_way_in() {
    for web in [true, false] {
        let (server, entry) = entry(web).await;
        let outcome = entry
            .send(
                Utc::now(),
                "goto_target",
                json!({ "telescopeId": "t1", "params": { "target_name": "nowhere", "ra": 25, "dec": 10 } }),
            )
            .await;
        assert_refused(&entry, &outcome, "ra 25");
        assert!(outcome.message.contains("goto_range"), "{outcome:?}");
        assert!(commanded(&server).is_empty(), "{:?}", commanded(&server));
    }
}

#[tokio::test]
async fn a_wild_jog_arrives_at_full_speed_for_ten_seconds_by_either_way_in() {
    for web in [true, false] {
        let (server, entry) = entry(web).await;
        let outcome = entry
            .send(
                Utc::now(),
                "telescope_move",
                json!({ "telescopeId": "t1", "direction": "n", "speed": 50, "durationSec": 3600 }),
            )
            .await;
        assert_eq!(outcome.error_code, None, "{}: {outcome:?}", entry.name());
        assert_eq!(
            commanded(&server),
            [json!({
                "method": "scope_speed_move",
                "params": { "angle": 90, "level": 1, "dur_sec": 10, "percent": 100, "verify": true }
            })],
            "{}",
            entry.name()
        );
    }
}

/// Refuses every command it is shown.
struct RefuseAll;

impl Rule for RefuseAll {
    fn name(&self) -> &'static str {
        "refuse_all"
    }
    fn check(&self, _call: &Call, _ctx: &GuardCtx) -> Verdict {
        Verdict::Refuse {
            rule: "refuse_all",
            message: "nothing may run".to_string(),
            override_flag: None,
        }
    }
}

/// Commands that speak only on the imaging port, where the mock listens to
/// nothing: for these the answer is all there is to check.
const IMAGING_PORT_ONLY: &[&str] = &["telescope_start_recording", "telescope_stop_recording"];

/// The commands that open and close the link, checked on their own.
const LINK: &[&str] = &["connect_telescope", "disconnect_telescope"];

/// A payload each core command accepts, so that a refusal can only be the
/// guard's and a success means the device was reached.
fn valid_payload(command: &str) -> Value {
    match command {
        "goto_target" => json!({ "telescopeId": "t1", "ra": 16.69, "dec": 36.46 }),
        "telescope_move" => json!({ "telescopeId": "t1", "direction": "n" }),
        "telescope_set_mount_mode" => json!({ "telescopeId": "t1", "eqMode": true }),
        "telescope_set_view_mode" => json!({ "telescopeId": "t1", "mode": "scenery" }),
        "schedule_set_view_plan" => json!({ "telescopeId": "t1", "plan": {
            "plan_name": "night",
            "list": [{ "target_id": 1, "target_name": "M 13", "target_ra_dec": [16.69, 36.46], "start_min": 1300, "duration_min": 60 }]
        } }),
        "telescope_sync" => json!({ "telescopeId": "t1", "ra": 16.69, "dec": 36.46 }),
        // The mock never ends a solve; wait the shortest time allowed
        "telescope_solve" => json!({ "telescopeId": "t1", "timeoutSecs": 5 }),
        "telescope_focus" | "set_focus" => json!({ "telescopeId": "t1", "position": 1500 }),
        "telescope_focus_increment" => json!({ "telescopeId": "t1", "increment": 10 }),
        "telescope_set_gain" => json!({ "telescopeId": "t1", "gain": 80 }),
        "telescope_set_exposure" => json!({ "telescopeId": "t1", "exposureMs": 10000 }),
        "telescope_startup" | "set_scope_location" => {
            json!({ "telescopeId": "t1", "lat": 35.4, "lon": -99.35 })
        }
        "set_scope_settings" => {
            json!({ "telescopeId": "t1", "settings": { "stackExposureMs": 10000 } })
        }
        _ => json!({ "telescopeId": "t1" }),
    }
}

#[tokio::test]
async fn with_a_rule_that_refuses_everything_only_the_stops_reach_the_device() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };

    for name in command_names() {
        if LINK.contains(name) {
            continue;
        }
        let before = commanded(&server).len();
        let payload = valid_payload(name);

        // With no rules the payload is good and the device is reached: so
        // what follows is about the guard and nothing else. (Some commands
        // send more than one message.)
        // A device-side failure is fine here (the mock does not know its
        // focuser position, so a focus step stops after asking): what
        // matters is that the payload was accepted and the device reached
        if let Err(e) = dispatch_with(&ctx, &[], &GuardCtx::now(), name, payload.clone()).await {
            assert_eq!(e.code, "device", "{name} with no rules: {e}");
        }
        let unguarded = commanded(&server).len();
        let seen = !IMAGING_PORT_ONLY.contains(name);
        assert!(
            !seen || unguarded > before,
            "{name} with no rules sent nothing"
        );

        let result = dispatch_with(&ctx, &[&RefuseAll], &GuardCtx::now(), name, payload).await;
        let reached = commanded(&server).len() - unguarded;
        if NEVER_REFUSED.contains(name) {
            result.unwrap_or_else(|e| panic!("{name} is a stop and was refused: {e}"));
            assert!(
                !seen || reached > 0,
                "{name} is a stop and did not reach the device"
            );
        } else {
            // Queries too: a rule is shown every command but the stops,
            // and it is the rule that decides which ones it cares about
            let err = result.expect_err(name);
            assert_eq!(err.code, "guard_refused", "{name}: {err}");
            assert_eq!(reached, 0, "{name} was refused and reached the device");
        }
    }

    // The link itself, last, since nothing reaches a telescope without it.
    // What these two do shows in the state and not in what the mock is sent.
    let connected = || state.telescopes.read()["t1"].client.is_some();
    let t1 = json!({ "telescopeId": "t1" });
    assert!(connected());
    let err = dispatch_with(
        &ctx,
        &[&RefuseAll],
        &GuardCtx::now(),
        "connect_telescope",
        t1.clone(),
    )
    .await
    .expect_err("connect_telescope");
    assert_eq!(err.code, "guard_refused", "{err}");
    // Disconnecting is a stop: a rule that refuses everything does not stop it
    dispatch_with(
        &ctx,
        &[&RefuseAll],
        &GuardCtx::now(),
        "disconnect_telescope",
        t1.clone(),
    )
    .await
    .unwrap_or_else(|e| panic!("disconnect_telescope is a stop and was refused: {e}"));
    assert!(!connected());
    let err = dispatch_with(
        &ctx,
        &[&RefuseAll],
        &GuardCtx::now(),
        "connect_telescope",
        t1.clone(),
    )
    .await
    .expect_err("connect_telescope");
    assert_eq!(err.code, "guard_refused", "{err}");
    assert!(!connected(), "a refused connect connected");
    dispatch_with(&ctx, &[], &GuardCtx::now(), "connect_telescope", t1)
        .await
        .unwrap();
    assert!(connected());

    // The loop and the link check above covered the stops that are in the core
    let stops_in_core: Vec<&&str> = NEVER_REFUSED
        .iter()
        .filter(|name| command_names().contains(name))
        .collect();
    assert_eq!(
        stops_in_core,
        [
            &"telescope_stop_move",
            &"telescope_stop_goto",
            &"imaging_stop",
            &"telescope_stop_stack",
            &"telescope_stop_recording",
            &"disconnect_telescope"
        ],
        "a stop moved into the core: check it is exercised above"
    );
}

/// Every core command asked of the web server is answered by the core. Only
/// the core's errors carry a `code`, so an empty payload shows who answered.
#[tokio::test]
async fn the_web_server_hands_every_core_command_to_the_core() {
    let (server, entry) = entry(true).await;
    for name in command_names() {
        let outcome = entry.send(Utc::now(), name, json!({})).await;
        assert_eq!(
            outcome.error_code.as_deref(),
            Some("invalid_params"),
            "{name}: {outcome:?}"
        );
        assert_eq!(outcome.status, Some(StatusCode::BAD_REQUEST), "{name}");
    }
    assert!(commanded(&server).is_empty(), "{:?}", commanded(&server));
}

/// Names the web API accepts for a command the desktop has under another
/// name. They have no desktop command of their own.
const WEB_ALIASES: &[&str] = &["set_focus"];

/// The desktop's commands cannot be called here, so their source is read:
/// the function for each core command must hand over to `core::dispatch`
/// under its own name, and must not reach for the telescope itself.
#[test]
fn the_desktop_commands_delegate_to_the_core() {
    let source = include_str!("../src/telescope/commands.rs");
    let functions: Vec<&str> = source.split("#[tauri::command]").skip(1).collect();

    for name in command_names() {
        if WEB_ALIASES.contains(name) {
            continue;
        }
        let body = functions
            .iter()
            .find(|f| f.contains(&format!("pub async fn {name}(")))
            .unwrap_or_else(|| panic!("no #[tauri::command] named {name}"));
        assert!(
            body.contains("crate::core::dispatch(") && body.contains(&format!("\"{name}\"")),
            "{name} does not call core::dispatch under its own name"
        );
        for direct in ["get_client(", "send_command(", ".goto(", ".jog("] {
            assert!(
                !body.contains(direct),
                "{name} still talks to the telescope itself ({direct})"
            );
        }
    }
}
