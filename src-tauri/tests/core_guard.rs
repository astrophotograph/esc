//! The guard at the command core: a refused command sends nothing, a
//! clamped one sends what the rule made of it, and a stop always goes out.
//! The first tests use rules that exist only here; the last ones go through
//! `dispatch`, and so through the real rules.

mod common;

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{load_session, ReplayServer};
use eesc_lib::core::{command_names, dispatch, dispatch_with, Ctx, EventSink, NoEvents};
use eesc_lib::guard::{self, Call, GuardCtx, Rule, Verdict, NEVER_REFUSED};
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

/// What the mock received that moves or stops the mount, as `{method, params}`.
fn motion(server: &ReplayServer) -> Vec<Value> {
    const METHODS: &[&str] = &[
        "iscope_start_view",
        "scope_park",
        "scope_speed_move",
        "iscope_stop_view",
        "scope_move_to_horizon",
    ];
    server
        .received()
        .into_iter()
        .filter(|m| METHODS.contains(&m["method"].as_str().unwrap_or("")))
        .map(|m| json!({ "method": m["method"], "params": m.get("params").cloned() }))
        .collect()
}

#[derive(Default)]
struct Recorded(Mutex<Vec<(String, Value)>>);

impl EventSink for Recorded {
    fn emit(&self, name: &str, payload: Value) {
        self.0.lock().unwrap().push((name.to_string(), payload));
    }
}

/// Refuses every command it is shown.
struct RefuseAll {
    override_flag: Option<&'static str>,
}

impl Rule for RefuseAll {
    fn name(&self) -> &'static str {
        "refuse_all"
    }
    fn check(&self, _call: &Call, _ctx: &GuardCtx) -> Verdict {
        Verdict::Refuse {
            rule: "refuse_all",
            message: "nothing may run".to_string(),
            override_flag: self.override_flag,
        }
    }
}

/// Holds a jog to half speed.
struct HalfSpeed;

impl Rule for HalfSpeed {
    fn name(&self) -> &'static str {
        "half_speed"
    }
    fn check(&self, call: &Call, _ctx: &GuardCtx) -> Verdict {
        if call.name != "telescope_move" {
            return Verdict::Allow;
        }
        let mut payload = call.payload.clone();
        // Only the one spelling is written: the core has to read it back
        // however the caller spelled theirs
        payload["speed"] = json!(0.5);
        Verdict::Clamp(payload)
    }
}

const NO_OVERRIDE: RefuseAll = RefuseAll {
    override_flag: None,
};

/// The stop commands that still live outside the core. A name leaves this
/// list when its command moves into the core; the test below then fails
/// until it does.
const STOPS_NOT_YET_IN_CORE: &[&str] = &[
    "imaging_stop",
    "telescope_stop_stack",
    "telescope_stop_recording",
    "disconnect_telescope",
];

#[test]
fn every_never_refused_name_is_a_real_command() {
    for name in NEVER_REFUSED {
        let in_core = command_names().contains(name);
        let waiting = STOPS_NOT_YET_IN_CORE.contains(name);
        assert!(
            in_core != waiting,
            "{name}: in the core: {in_core}, listed as not yet in the core: {waiting}"
        );
    }
    for name in STOPS_NOT_YET_IN_CORE {
        assert!(NEVER_REFUSED.contains(name), "{name}");
    }
}

#[test]
fn a_rule_that_refuses_everything_cannot_refuse_a_stop() {
    let payload = json!({ "telescope_id": "t1" });
    for name in NEVER_REFUSED {
        let call = Call {
            name,
            payload: &payload,
        };
        assert_eq!(
            guard::check_with(&[&NO_OVERRIDE], &call, &GuardCtx::now()),
            Verdict::Allow,
            "{name}"
        );
    }
}

#[tokio::test]
async fn a_refused_goto_sends_nothing() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let events = Recorded::default();
    let ctx = Ctx {
        state: &state,
        events: &events,
    };

    let err = dispatch_with(
        &ctx,
        &[&NO_OVERRIDE],
        &GuardCtx::now(),
        "goto_target",
        json!({ "telescopeId": "t1", "params": { "target_name": "M 31", "ra": 0.712, "dec": 41.27 } }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "guard_refused");
    assert_eq!(err.message, "Refused by refuse_all: nothing may run");

    // Park moves the mount: it is refused like anything else
    let err = dispatch_with(
        &ctx,
        &[&NO_OVERRIDE],
        &GuardCtx::now(),
        "park_telescope",
        json!({ "telescopeId": "t1" }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "guard_refused");

    assert!(motion(&server).is_empty(), "{:?}", motion(&server));

    let emitted = events.0.lock().unwrap().clone();
    assert_eq!(emitted.len(), 2, "{emitted:?}");
    assert_eq!(emitted[0].0, "guard:refused");
    assert_eq!(
        emitted[0].1,
        json!({
            "command": "goto_target",
            "rule": "refuse_all",
            "message": "Refused by refuse_all: nothing may run",
            "telescopeId": "t1",
        })
    );
    assert_eq!(emitted[1].1["command"], "park_telescope");
}

#[tokio::test]
async fn a_refusal_names_the_flag_that_overrides_it() {
    let state = AppState::default();
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };
    let rule = RefuseAll {
        override_flag: Some("confirmedSolar"),
    };
    let err = dispatch_with(
        &ctx,
        &[&rule],
        &GuardCtx::now(),
        "goto_target",
        json!({ "telescopeId": "t1", "ra": 1.0, "dec": 2.0 }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "guard_refused");
    assert_eq!(
        err.message,
        "Refused by refuse_all: nothing may run (set confirmedSolar: true to override)"
    );
}

#[tokio::test]
async fn the_stops_in_the_core_go_out_past_a_rule_that_refuses_everything() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };

    for name in ["telescope_stop_move", "telescope_stop_goto"] {
        dispatch_with(
            &ctx,
            &[&NO_OVERRIDE],
            &GuardCtx::now(),
            name,
            json!({ "telescopeId": "t1" }),
        )
        .await
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    }

    let methods: Vec<Value> = motion(&server)
        .iter()
        .map(|m| m["method"].clone())
        .collect();
    assert_eq!(
        methods,
        [json!("scope_speed_move"), json!("iscope_stop_view")]
    );
}

#[tokio::test]
async fn a_clamp_changes_what_the_device_receives() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };

    // In the shape the jog buttons send, and flat
    for payload in [
        json!({ "telescopeId": "t1", "params": { "direction": "n", "speed": 1.0, "duration_sec": 5.0 } }),
        json!({ "telescopeId": "t1", "direction": "n", "speed": 1.0, "durationSec": 5.0 }),
    ] {
        dispatch_with(
            &ctx,
            &[&HalfSpeed],
            &GuardCtx::now(),
            "telescope_move",
            payload,
        )
        .await
        .unwrap();
    }
    // The same jog with no rules, for comparison
    dispatch(
        &ctx,
        "telescope_move",
        json!({ "telescopeId": "t1", "params": { "direction": "n", "speed": 1.0, "duration_sec": 5.0 } }),
    )
    .await
    .unwrap();

    let percents: Vec<Value> = motion(&server)
        .iter()
        .map(|m| m["params"]["percent"].clone())
        .collect();
    assert_eq!(percents, [json!(50), json!(50), json!(100)]);
}

#[tokio::test]
async fn an_unknown_command_is_unknown_before_any_rule_sees_it() {
    let state = AppState::default();
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };
    let err = dispatch_with(
        &ctx,
        &[&NO_OVERRIDE],
        &GuardCtx::now(),
        "no_such_command",
        json!({}),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, "unknown_command");
}

// ---------------------------------------------------------------------------
// The real rules, through `dispatch`
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_goto_outside_the_sky_sends_nothing() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };

    for (ra, dec) in [(25.0, 10.0), (-0.5, 10.0), (5.0, 91.0), (5.0, -91.0)] {
        let err = dispatch(
            &ctx,
            "goto_target",
            json!({ "telescopeId": "t1", "params": { "target_name": "nowhere", "ra": ra, "dec": dec } }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, "guard_refused", "ra {ra} dec {dec}: {err}");
        assert!(err.message.contains("goto_range"), "{err}");
    }
    assert!(motion(&server).is_empty(), "{:?}", motion(&server));

    // The edges of the sky are on it
    for (ra, dec) in [(0.0, -90.0), (24.0, 90.0)] {
        dispatch(
            &ctx,
            "goto_target",
            json!({ "telescopeId": "t1", "ra": ra, "dec": dec }),
        )
        .await
        .unwrap_or_else(|e| panic!("ra {ra} dec {dec}: {e}"));
    }
    assert_eq!(motion(&server).len(), 2);
}

#[tokio::test]
async fn a_wild_jog_reaches_the_device_at_full_speed_for_ten_seconds() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };

    for payload in [
        json!({ "telescopeId": "t1", "direction": "n", "speed": 50, "durationSec": 3600 }),
        // as the jog buttons would send it
        json!({ "telescopeId": "t1", "params": { "direction": "n", "speed": 50.0, "duration_sec": 3600.0 } }),
        json!({ "telescope_id": "t1", "direction": "n", "speed": 1.01, "duration_sec": 10.5 }),
    ] {
        dispatch(&ctx, "telescope_move", payload.clone())
            .await
            .unwrap_or_else(|e| panic!("{payload}: {e}"));
    }
    let expected = json!({
        "method": "scope_speed_move",
        "params": { "angle": 90, "level": 1, "dur_sec": 10, "percent": 100, "verify": true }
    });
    assert_eq!(
        motion(&server),
        [expected.clone(), expected.clone(), expected]
    );
}

#[tokio::test]
async fn a_jog_in_range_is_what_it_was_and_a_negative_one_sends_nothing() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };

    for (payload, percent, dur_sec) in [
        // what the jog buttons send
        (
            json!({ "telescopeId": "t1", "params": { "direction": "w", "speed": 1.0, "duration_sec": 5.0 } }),
            100,
            5,
        ),
        (
            json!({ "telescopeId": "t1", "direction": "w", "speed": 0.3, "durationSec": 10.0 }),
            30,
            10,
        ),
        // the defaults
        (json!({ "telescopeId": "t1", "direction": "w" }), 100, 5),
    ] {
        // with the real rules and with none: the same message
        dispatch(&ctx, "telescope_move", payload.clone())
            .await
            .unwrap();
        dispatch_with(&ctx, &[], &GuardCtx::now(), "telescope_move", payload)
            .await
            .unwrap();
        let sent = motion(&server);
        let n = sent.len();
        assert_eq!(sent[n - 1], sent[n - 2]);
        assert_eq!(
            sent[n - 1],
            json!({
                "method": "scope_speed_move",
                "params": { "angle": 0, "level": 1, "dur_sec": dur_sec, "percent": percent, "verify": true }
            })
        );
    }

    let before = motion(&server).len();
    for payload in [
        json!({ "telescopeId": "t1", "direction": "w", "speed": -1.0 }),
        json!({ "telescopeId": "t1", "params": { "direction": "w", "duration_sec": -5.0 } }),
    ] {
        let err = dispatch(&ctx, "telescope_move", payload.clone())
            .await
            .unwrap_err();
        assert_eq!(err.code, "guard_refused", "{payload}: {err}");
    }
    assert_eq!(motion(&server).len(), before);
}
