//! The golden contract corpus: what each backend answers to one command of
//! the frontend, pinned as it is today.
//!
//! The corpus is `tests/contract/<command>.json` at the top of the repository
//! (its README describes the format). For every case this test puts a
//! telescope in the state the case names, sends the request two ways, and
//! compares what comes back with what the file records:
//!
//! - `web`: `POST /api/<command>` on `web::create_router`, as a browser does;
//! - `tauri`: the desktop command's own function, called through a mock app.
//!
//! Where the two backends answer differently, the case must be listed in
//! `tests/contract/allowed-differences.json`, and a listed case must really
//! differ. Nothing here judges which answer is right.
//!
//! To record the answers again after an intended change:
//! `CONTRACT_UPDATE=1 cargo test --test contract_test`, then read the diff.

mod common;

use std::collections::BTreeSet;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::Request;
use common::{load_session, ReplayServer};
use eesc_lib::state::{AppState, ConnectionStatus, TelescopeConnection};
use eesc_lib::telescope::status::get_telescope_status;
use scopinator_seestar::{SeestarClient, SeestarConfig};
use serde_json::{json, Value};
use tauri::Manager;
use tower::ServiceExt;

const TELESCOPE_ID: &str = "t1";

fn contract_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../tests/contract")
}

fn read_json(name: &str) -> Value {
    let path = contract_dir().join(name);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{} is not JSON: {e}", path.display()))
}

/// The telescope entry of `AppState` for a case, with the mock it talks to
/// (kept alive by the caller) when the case is connected.
async fn state_for(telescope: &Value) -> (AppState, Option<ReplayServer>) {
    let state = AppState::default();
    let kind = telescope["state"].as_str().expect("telescope.state");
    let (status, client, server) = match kind {
        "absent" => return (state, None),
        "disconnected" => (ConnectionStatus::Disconnected, None, None),
        "connected" => {
            let session = load_session(telescope["session"].as_str().expect("telescope.session"));
            let server = ReplayServer::start(&session).await;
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
            (ConnectionStatus::Connected, Some(Arc::new(client)), Some(server))
        }
        other => panic!("unknown telescope.state {other:?}"),
    };
    state.telescopes.write().insert(
        TELESCOPE_ID.to_string(),
        TelescopeConnection {
            id: TELESCOPE_ID.to_string(),
            host: "127.0.0.1".to_string(),
            port: server.as_ref().map(|s| s.control_addr.port()).unwrap_or(4700),
            protocol: "seestar".to_string(),
            name: "mock".to_string(),
            status,
            client,
        },
    );
    (state, server)
}

/// The web server's answer: `{ status, body }`.
async fn ask_web(state: &AppState, command: &str, request: &Value) -> Value {
    let router = eesc_lib::web::create_router(Arc::new(state.clone()), None);
    let http = Request::post(format!("/api/{command}"))
        .header("content-type", "application/json")
        .body(Body::from(request.to_string()))
        .unwrap();
    let response = router.oneshot(http).await.unwrap();
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    json!({ "status": status, "body": body })
}

/// The desktop command's answer: `{ ok }` or `{ err }`, which is what the
/// frontend's `invoke` resolves or rejects with.
async fn ask_tauri(state: &AppState, request: &Value) -> Value {
    let app = tauri::test::mock_app();
    app.manage(state.clone());
    let telescope_id = request["telescopeId"].as_str().expect("telescopeId").to_string();
    match get_telescope_status(app.state::<AppState>(), telescope_id).await {
        Ok(status) => json!({ "ok": serde_json::to_value(status).unwrap() }),
        Err(message) => json!({ "err": message }),
    }
}

/// What the frontend ends up holding from each answer, for comparing the
/// two: the value on success, the message on failure.
fn payload(backend: &str, answer: &Value) -> Value {
    match backend {
        "web" if answer["status"] == 200 => json!({ "value": answer["body"] }),
        "web" => json!({ "error": answer["body"]["error"] }),
        _ if answer.get("ok").is_some() => json!({ "value": answer["ok"] }),
        _ => json!({ "error": answer["err"] }),
    }
}

#[tokio::test]
async fn get_telescope_status_answers_as_recorded() {
    let file = "get_telescope_status.json";
    let mut corpus = read_json(file);
    let allowed: BTreeSet<String> = read_json("allowed-differences.json")["between_backends"]
        .as_array()
        .expect("between_backends")
        .iter()
        .filter(|d| d["command"] == corpus["command"])
        .map(|d| d["case"].as_str().expect("case").to_string())
        .collect();
    let update = std::env::var("CONTRACT_UPDATE").is_ok();
    let command = corpus["command"].as_str().unwrap().to_string();
    let request = corpus["request"].clone();

    let mut problems = Vec::new();
    let mut differing = BTreeSet::new();
    for case in corpus["cases"].as_array_mut().expect("cases") {
        let name = case["name"].as_str().expect("case name").to_string();
        let (state, _server) = state_for(&case["telescope"]).await;
        let web = ask_web(&state, &command, &request).await;
        let tauri = ask_tauri(&state, &request).await;

        if payload("web", &web) != payload("tauri", &tauri) {
            differing.insert(name.clone());
        }
        if update {
            case["expect"] = json!({ "web": web, "tauri": tauri });
            continue;
        }
        for (backend, got) in [("web", &web), ("tauri", &tauri)] {
            let want = &case["expect"][backend];
            if got != want {
                problems.push(format!(
                    "{name} / {backend}:\n  recorded: {want}\n  now:      {got}"
                ));
            }
        }
    }

    if update {
        let path = contract_dir().join(file);
        let text = serde_json::to_string_pretty(&corpus).unwrap() + "\n";
        std::fs::write(&path, text).unwrap();
        eprintln!("recorded {}", path.display());
    }
    assert!(
        problems.is_empty(),
        "answers differ from tests/contract/{file}:\n{}",
        problems.join("\n")
    );
    assert_eq!(
        differing, allowed,
        "cases where web and tauri answer differently (left) must be exactly \
         those listed in tests/contract/allowed-differences.json (right)"
    );
}

/// The status fields the frontend reads and no backend sends, as listed in
/// the allow-list, must really be absent from every recorded status; and the
/// list of fields the backend sends is the same for every connected case.
#[test]
fn recorded_status_fields_match_the_documented_gap() {
    let corpus = read_json("get_telescope_status.json");
    let allowed = read_json("allowed-differences.json");
    let missing: Vec<&str> = allowed["frontend_reads_but_no_backend_sends"]["get_telescope_status"]
        .as_array()
        .expect("frontend_reads_but_no_backend_sends.get_telescope_status")
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(!missing.is_empty());

    let mut key_sets = BTreeSet::new();
    for case in corpus["cases"].as_array().unwrap() {
        let Some(status) = case["expect"]["tauri"]["ok"].as_object() else { continue };
        for field in &missing {
            assert!(
                !status.contains_key(*field),
                "{}: the backend now sends {field}; take it off the list",
                case["name"]
            );
        }
        key_sets.insert(status.keys().cloned().collect::<Vec<_>>());
    }
    assert_eq!(key_sets.len(), 1, "every status has the same fields: {key_sets:?}");
}
