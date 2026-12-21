//! The connection and settings commands, through the command core against
//! a mock telescope.

mod common;

use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{load_session, ReplayServer};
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

#[derive(Default)]
struct Recorded(Mutex<Vec<(String, Value)>>);

impl EventSink for Recorded {
    fn emit(&self, name: &str, payload: Value) {
        self.0.lock().unwrap().push((name.to_string(), payload));
    }
}

#[test]
fn the_core_handles_every_connection_and_settings_command() {
    for name in [
        "connect_telescope",
        "disconnect_telescope",
        "telescope_startup",
        "set_scope_location",
        "telescope_reboot",
        "get_scope_settings",
        "set_scope_settings",
    ] {
        assert!(command_names().contains(&name), "{name}");
    }
}

/// How a telescope stands in the state: its status, and whether it has a client.
fn standing(state: &AppState, id: &str) -> Option<(String, bool)> {
    state
        .telescopes
        .read()
        .get(id)
        .map(|t| (format!("{:?}", t.status), t.client.is_some()))
}

#[tokio::test]
async fn connect_then_disconnect_through_the_core() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = AppState::default();
    let events = Recorded::default();
    let ctx = Ctx {
        state: &state,
        events: &events,
    };
    let port = server.control_addr.port();

    // A telescope the state has never heard of, with no address: not found
    let err = dispatch(&ctx, "connect_telescope", json!({ "telescopeId": "t1" }))
        .await
        .unwrap_err();
    assert_eq!(err.code, "not_connected", "{err}");
    assert!(standing(&state, "t1").is_none());

    // With its address it is added and connected
    let result = dispatch(
        &ctx,
        "connect_telescope",
        json!({ "telescopeId": "t1", "host": "127.0.0.1", "port": port }),
    )
    .await
    .unwrap();
    assert_eq!(result, json!({ "success": true, "remote": false }));
    assert_eq!(
        standing(&state, "t1"),
        Some(("Connected".to_string(), true))
    );
    {
        let telescopes = state.telescopes.read();
        let t = &telescopes["t1"];
        assert_eq!(
            (t.host.as_str(), t.port, t.protocol.as_str()),
            ("127.0.0.1", port, "seestar")
        );
    }

    // A command now reaches the mock through that connection
    dispatch(&ctx, "telescope_reboot", json!({ "telescopeId": "t1" }))
        .await
        .unwrap();
    assert_eq!(sent(&server, &["pi_reboot"]).len(), 1);

    let result = dispatch(&ctx, "disconnect_telescope", json!({ "telescopeId": "t1" }))
        .await
        .unwrap();
    assert_eq!(result, json!({ "success": true }));
    assert_eq!(
        standing(&state, "t1"),
        Some(("Disconnected".to_string(), false))
    );

    // Known now: it connects again from its stored address
    dispatch(&ctx, "connect_telescope", json!({ "telescopeId": "t1" }))
        .await
        .unwrap();
    assert_eq!(
        standing(&state, "t1"),
        Some(("Connected".to_string(), true))
    );
    dispatch(&ctx, "disconnect_telescope", json!({ "telescopeId": "t1" }))
        .await
        .unwrap();

    // Disconnecting what is not connected, or not known, is not an error
    dispatch(&ctx, "disconnect_telescope", json!({ "telescopeId": "t1" }))
        .await
        .unwrap();
    dispatch(
        &ctx,
        "disconnect_telescope",
        json!({ "telescopeId": "nobody" }),
    )
    .await
    .unwrap();
    assert!(standing(&state, "nobody").is_none());

    let emitted: Vec<(String, Value)> = events.0.lock().unwrap().clone();
    let names: Vec<&str> = emitted.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            "telescope:connected",
            "telescope:disconnected",
            "telescope:connected",
            "telescope:disconnected",
            "telescope:disconnected",
            "telescope:disconnected",
        ]
    );
    assert_eq!(emitted[0].1, json!({ "id": "t1" }));
}

#[tokio::test]
async fn a_protocol_that_is_not_seestar_is_refused() {
    let state = AppState::default();
    let events = Recorded::default();
    let ctx = Ctx {
        state: &state,
        events: &events,
    };
    let err = dispatch(
        &ctx,
        "connect_telescope",
        json!({ "telescopeId": "t1", "host": "127.0.0.1", "port": 4700, "protocol": "alpaca" }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.message, "Unsupported protocol: alpaca");
    assert!(events.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_site_and_the_reboot_send_what_they_did() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let events = Recorded::default();
    let ctx = Ctx {
        state: &state,
        events: &events,
    };

    dispatch(
        &ctx,
        "set_scope_location",
        json!({ "telescopeId": "t1", "lat": 35.4, "lon": -99.35 }),
    )
    .await
    .unwrap();
    // the names the web API has always taken as well
    dispatch(
        &ctx,
        "set_scope_location",
        json!({ "telescopeId": "t1", "latitude": 35.4, "longitude": -99.35 }),
    )
    .await
    .unwrap();
    let located = sent(&server, &["set_user_location"]);
    println!("set_scope_location sent: {located:?}");
    assert_eq!(located.len(), 2);
    assert_eq!(located[0], located[1]);
    assert_eq!(located[0]["params"]["lat"], 35.4, "{}", located[0]);
    assert_eq!(located[0]["params"]["lon"], -99.35, "{}", located[0]);
    assert_eq!(located[0]["params"]["force"], true, "{}", located[0]);

    // A site with a coordinate missing is never completed with a default
    for payload in [
        json!({ "telescopeId": "t1", "lat": 35.4 }),
        json!({ "telescopeId": "t1", "lon": -99.35 }),
        json!({ "telescopeId": "t1", "lat": "35.4", "lon": -99.35 }),
    ] {
        for name in ["set_scope_location", "telescope_startup"] {
            let err = dispatch(&ctx, name, payload.clone()).await.unwrap_err();
            assert_eq!(err.code, "invalid_params", "{name} {payload}: {err}");
        }
    }
    assert_eq!(sent(&server, &["set_user_location"]).len(), 2);

    let before = server.received().len();
    let result = dispatch(
        &ctx,
        "telescope_startup",
        json!({ "telescopeId": "t1", "lat": 35.4, "lon": -99.35 }),
    )
    .await
    .unwrap();
    assert_eq!(result["success"], true, "{result}");
    let startup: Vec<String> = server.received()[before..]
        .iter()
        .map(|m| m["method"].as_str().unwrap_or("").to_string())
        .collect();
    println!("telescope_startup sent: {startup:?}");
    assert!(
        startup.iter().any(|m| m == "set_user_location"),
        "{startup:?}"
    );
    assert!(startup.iter().any(|m| m == "pi_set_time"), "{startup:?}");
}

#[tokio::test]
async fn settings_are_read_and_only_the_given_ones_are_written() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let state = state_connected_to(&server).await;
    let events = Recorded::default();
    let ctx = Ctx {
        state: &state,
        events: &events,
    };

    let settings = dispatch(&ctx, "get_scope_settings", json!({ "telescopeId": "t1" }))
        .await
        .unwrap();
    println!("get_scope_settings: {settings}");
    // The shape the settings panel reads: camelCase members, each one present
    for member in [
        "stackExposureMs",
        "lpFilterEnabled",
        "ditherEnabled",
        "focalPos",
        "viewplanGohome",
    ] {
        assert!(
            settings.get(member).is_some(),
            "{member} missing in {settings}"
        );
    }
    assert_eq!(sent(&server, &["get_setting"]).len(), 1);

    let before = sent(&server, &["set_setting", "pi_output_set2"]).len();
    dispatch(
        &ctx,
        "set_scope_settings",
        json!({ "telescopeId": "t1", "settings": {
            "stackExposureMs": 20000,
            "ditherEnabled": true,
            "ditherPixels": 50,
            "stackDrizzle2x": false,
            "darkMode": true,
            "dewHeaterEnabled": true
        } }),
    )
    .await
    .unwrap();
    let written = sent(&server, &["set_setting", "pi_output_set2"])[before..].to_vec();
    println!("set_scope_settings sent: {written:?}");
    assert_eq!(written.len(), 2, "{written:?}");
    let main = &written[0]["params"];
    assert_eq!(main["exp_ms"], json!({ "stack_l": 20000 }));
    assert_eq!(main["stack_dither"], json!({ "enable": true, "pix": 50 }));
    assert_eq!(main["stack"], json!({ "drizzle2x": false }));
    // the firmware wants dark mode as 0 or 1
    assert_eq!(main["dark_mode"], 1);
    // nothing that was not given
    for absent in [
        "stack_lenhance",
        "focal_pos",
        "auto_power_off",
        "frame_calib",
    ] {
        assert!(main.get(absent).is_none(), "{absent} was sent: {main}");
    }
    assert_eq!(written[1]["method"], "pi_output_set2");
    assert_eq!(
        written[1]["params"]["heater"],
        json!({ "state": true, "value": 90 })
    );

    // Settings that are not an object, or absent, send nothing
    for payload in [
        json!({ "telescopeId": "t1" }),
        json!({ "telescopeId": "t1", "settings": "all of them" }),
        json!({ "telescopeId": "t1", "settings": { "stackExposureMs": "long" } }),
    ] {
        let err = dispatch(&ctx, "set_scope_settings", payload.clone())
            .await
            .unwrap_err();
        assert_eq!(err.code, "invalid_params", "{payload}: {err}");
    }
    assert_eq!(
        sent(&server, &["set_setting", "pi_output_set2"]).len(),
        before + 2
    );
}
