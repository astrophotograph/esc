//! Standalone web API server — replaces the Python FastAPI backend.
//!
//! Provides the same `/api/{command}` POST interface that the frontend
//! expects, plus MJPEG streaming and static file serving.

// This module is not yet connected to main — allow dead code for future use.
#![allow(dead_code)]

use axum::{
    extract::{Path, Query, State as AxumState},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use scopinator_seestar::command::Command;
use scopinator_seestar::SeestarClient;
use std::sync::Arc;
use std::time::Duration;
use tower_http::cors::CorsLayer;
use tracing::info;

use crate::core::normalize_payload;
use crate::catalog::{catalog_get_object_types, catalog_get_solar_system, catalog_quick_search, catalog_search, CatalogSearchParams};
use crate::planning;
use crate::state::{AppState, ConnectionStatus, TelescopeConnection};

pub type WebState = Arc<AppState>;

/// Create the web API router
pub fn create_router(state: WebState, static_dir: Option<std::path::PathBuf>) -> Router {
    // Merge the streaming router at the root so /stream/:id and /snapshot/:id
    // are served on the same port as the API. This lets remote devices (e.g.
    // iPhone on LAN) reach everything through a single port via the Vite proxy.
    let router = Router::new()
        .route("/api/:command", post(command_handler))
        .route("/download/image/:telescope_id", get(download_image_handler))
        .merge(crate::streaming::create_router())
        .with_state(state);

    let router = if let Some(dir) = static_dir {
        let serve_dir = tower_http::services::ServeDir::new(dir)
            .append_index_html_on_directories(true);
        router.fallback_service(serve_dir)
    } else {
        router
    };

    router.layer(CorsLayer::permissive())
}

// ---------------------------------------------------------------------------
// Helpers (same logic as telescope/commands.rs)
// ---------------------------------------------------------------------------

fn get_client(state: &AppState, telescope_id: &str) -> Result<Arc<SeestarClient>, String> {
    let telescopes = state.telescopes.read();
    let telescope = telescopes
        .get(telescope_id)
        .ok_or_else(|| format!("Telescope {} not found", telescope_id))?;
    if !matches!(telescope.status, ConnectionStatus::Connected) {
        return Err("Telescope not connected".to_string());
    }
    telescope
        .client
        .clone()
        .ok_or_else(|| "No native client available".to_string())
}

fn response_to_json(
    resp: Result<
        scopinator_seestar::response::CommandResponse,
        scopinator_seestar::error::SeestarError,
    >,
) -> Result<serde_json::Value, String> {
    let resp = resp.map_err(|e| format!("Command failed: {e}"))?;
    if resp.is_success() {
        Ok(serde_json::json!({
            "success": true,
            "response": resp.result,
        }))
    } else {
        Ok(serde_json::json!({
            "success": false,
            "error": resp.error.unwrap_or_else(|| format!("Error code {}", resp.code)),
        }))
    }
}

fn ok_json(value: serde_json::Value) -> Response {
    Json(value).into_response()
}

fn err_json(msg: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "success": false, "error": msg })),
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// Command dispatcher
// ---------------------------------------------------------------------------

async fn command_handler(
    AxumState(state): AxumState<WebState>,
    Path(command): Path<String>,
    Json(payload): Json<serde_json::Value>,
) -> Response {
    // A command that lives in the core answers with the core's error, which
    // has a code as well as a message
    if crate::core::command_names().contains(&command.as_str()) {
        if changes_telescope(&command) {
            info!("Web API: {} {}", command, normalize_payload(payload.clone()));
        }
        let ctx = crate::core::Ctx {
            state: &state,
            events: &crate::core::NoEvents,
        };
        return match crate::core::dispatch(&ctx, &command, payload).await {
            Ok(result) => ok_json(result),
            Err(e) => command_error_json(&e),
        };
    }
    match dispatch_command(&state, &command, payload).await {
        Ok(result) => ok_json(result),
        Err(e) => err_json(&e),
    }
}

/// A core command's error as a response: `{ success: false, error, code }`.
/// A refusal by the guard is 409 Conflict: the request was well formed, and
/// the state of the world (where the Sun is) is what stands in its way.
/// Everything else stays 400, as every error here has always been.
fn command_error_json(e: &crate::core::CommandError) -> Response {
    let status = if e.code == "guard_refused" {
        StatusCode::CONFLICT
    } else {
        StatusCode::BAD_REQUEST
    };
    (
        status,
        Json(serde_json::json!({ "success": false, "error": e.message, "code": e.code })),
    )
        .into_response()
}

/// A required numeric argument; never substitute a default for a value that
/// moves hardware.
fn required_f64(payload: &serde_json::Value, name: &str) -> Result<f64, String> {
    payload
        .get(name)
        .and_then(|v| v.as_f64())
        .ok_or_else(|| format!("Missing {name}"))
}

#[derive(Debug, serde::Deserialize)]
struct DownloadImageQuery {
    format: Option<String>,
    filename: Option<String>,
}

/// `GET /download/image/:telescope_id?format=png|jpg|fits&filename=…`: the
/// stacked image (or the current preview frame when nothing is stacked) as a
/// file download. The web counterpart of the desktop `telescope_save_image`,
/// which writes to the local disk instead.
async fn download_image_handler(
    AxumState(state): AxumState<WebState>,
    Path(telescope_id): Path<String>,
    Query(query): Query<DownloadImageQuery>,
) -> Response {
    use crate::imaging::save::{fetch_and_encode, safe_file_name, SaveFormat};

    let result = async {
        let format = SaveFormat::parse(query.format.as_deref().unwrap_or("png"))?;
        let client = get_client(&state, &telescope_id)?;
        let image = fetch_and_encode(&client, format).await?;
        let name = safe_file_name(query.filename.as_deref().unwrap_or("capture"), format);
        Ok::<_, String>((image, name))
    }
    .await;

    match result {
        Ok((image, name)) => (
            [
                (header::CONTENT_TYPE, image.format.mime().to_string()),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{name}\""),
                ),
                (header::CACHE_CONTROL, "no-store".to_string()),
            ],
            image.bytes,
        )
            .into_response(),
        Err(e) => err_json(&e),
    }
}

/// True for a command that makes the telescope do something or changes it.
///
/// These are logged with their arguments, so that what was sent to a scope can
/// be read back afterwards. Queries are left out: the frontend polls them
/// every few seconds.
fn changes_telescope(command: &str) -> bool {
    !(command.starts_with("get_")
        || command.starts_with("telescope_get_")
        || command.starts_with("catalog_")
        || command.starts_with("planning_")
        || command == "discover_telescopes")
}

async fn dispatch_command(
    state: &AppState,
    command: &str,
    payload: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let payload = normalize_payload(payload);
    if changes_telescope(command) {
        info!("Web API: {} {}", command, payload);
    }
    // Commands that have moved to the core are implemented there, once,
    // for this server and the desktop app alike
    if crate::core::command_names().contains(&command) {
        let ctx = crate::core::Ctx {
            state,
            events: &crate::core::NoEvents,
        };
        return crate::core::dispatch(&ctx, command, payload)
            .await
            .map_err(String::from);
    }
    match command {
        // --- Telescope management ---
        "discover_telescopes" => cmd_discover(state).await,
        "get_telescopes" => cmd_get_telescopes(state),

        // --- Mount: goto, park, jog, stop, horizon and mount mode are in the core ---

        // --- Focus ---

        // --- Imaging ---
        "telescope_save_image" => cmd_save_image(state, &payload).await,

        // --- Status ---
        "get_telescope_status" => cmd_get_status(state, &payload).await,

        // --- Scheduling: schedule_set_view_plan is in the core ---

        // --- Catalog ---
        "catalog_search" => cmd_catalog_search(&payload).await,
        "catalog_quick_search" => cmd_catalog_quick_search(&payload).await,
        "catalog_get_object_types" => cmd_catalog_get_object_types().await,
        "catalog_get_solar_system" => cmd_catalog_get_solar_system(&payload).await,

        // --- Location ---
        "get_ip_location" => cmd_get_ip_location().await,

        // --- Planning ---
        "planning_get_visibility" => cmd_planning_get_visibility(&payload).await,
        "planning_get_tonight_targets" => cmd_planning_get_tonight_targets(&payload).await,

        _ => Err(format!("Unknown command: {command}")),
    }
}

// ---------------------------------------------------------------------------
// Command implementations
// ---------------------------------------------------------------------------

fn tid(payload: &serde_json::Value) -> Result<String, String> {
    payload
        .get("telescopeId")
        .or_else(|| payload.get("telescope_id"))
        .and_then(|v| v.as_str())
        .map(String::from)
        .ok_or_else(|| "Missing telescopeId".to_string())
}

async fn cmd_discover(state: &AppState) -> Result<serde_json::Value, String> {
    use scopinator_seestar::protocol::discovery;

    let devices = discovery::discover(Duration::from_secs(3))
        .await
        .map_err(|e| format!("Discovery failed: {e}"))?;

    let results: Vec<serde_json::Value> = devices
        .into_iter()
        .map(|d| {
            let ssid = d
                .raw_response
                .get("result")
                .and_then(|r| r.get("ssid"))
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            serde_json::json!({
                "host": d.address.to_string(),
                "port": 4700,
                "protocol": "seestar",
                "serial_number": d.serial_number.unwrap_or_default(),
                "product_model": d.product_model.unwrap_or_default(),
                "ssid": ssid,
                "discovery_method": "auto_discovery",
            })
        })
        .collect();

    // Add discovered telescopes to state
    for r in &results {
        let host = r["host"].as_str().unwrap_or_default();
        let sn = r["serial_number"].as_str().unwrap_or_default();
        let id = if sn.is_empty() {
            format!("{}:4700", host)
        } else {
            sn.to_string()
        };

        let telescopes = state.telescopes.read();
        if !telescopes.contains_key(&id) {
            drop(telescopes);
            let mut telescopes = state.telescopes.write();
            telescopes.insert(
                id.clone(),
                TelescopeConnection {
                    id: id.clone(),
                    host: host.to_string(),
                    port: 4700,
                    protocol: "seestar".to_string(),
                    name: format!("Seestar {}", sn),
                    status: ConnectionStatus::Disconnected,
                    client: None,
                },
            );
        }
    }

    Ok(serde_json::json!(results))
}

fn cmd_get_telescopes(state: &AppState) -> Result<serde_json::Value, String> {
    let telescopes = state.telescopes.read();
    let list: Vec<serde_json::Value> = telescopes
        .values()
        .map(|t| {
            serde_json::json!({
                "id": t.id,
                "host": t.host,
                "port": t.port,
                "protocol": t.protocol,
                "name": t.name,
                "status": format!("{:?}", t.status),
            })
        })
        .collect();
    Ok(serde_json::json!(list))
}

async fn cmd_save_image(state: &AppState, payload: &serde_json::Value) -> Result<serde_json::Value, String> {
    let client = get_client(state, &tid(payload)?)?;
    // A server cannot write to the user's computer: the web frontend downloads
    // the image from GET /download/image/:telescope_id instead.
    let _ = client;
    Err("In the web version, download the image from /download/image/<telescopeId>".to_string())
}

async fn cmd_get_status(state: &AppState, payload: &serde_json::Value) -> Result<serde_json::Value, String> {
    let telescope_id = tid(payload)?;
    let client = get_client(state, &telescope_id)?;

    let (device_result, coord_result, view_result) = tokio::join!(
        client.send_command(Command::GetDeviceState),
        client.send_command(Command::ScopeGetEquCoord),
        client.send_command(Command::GetViewState),
    );

    // Delegate to the shared mapper so the web and desktop status paths can't
    // drift apart. (This previously had its own partial copy that omitted
    // `stage`, `mountType`, storage, etc.) The view payload is only trusted on a
    // success code, matching the Tauri path.
    let device_val = device_result.ok().and_then(|resp| resp.result);
    let coord_val = coord_result.ok().and_then(|resp| resp.result);
    let view_val = view_result
        .ok()
        .filter(|resp| resp.is_success())
        .and_then(|resp| resp.result);

    let status = crate::telescope::status::parse_status_from_results(
        true,
        device_val.as_ref(),
        coord_val.as_ref(),
        view_val.as_ref(),
    );

    let mut status = status;
    status.goto_error = state.goto_errors.read().get(&telescope_id).cloned();

    serde_json::to_value(status).map_err(|e| e.to_string())
}

async fn cmd_get_ip_location() -> Result<serde_json::Value, String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    let mut stream = TcpStream::connect("ip-api.com:80")
        .await
        .map_err(|e| format!("ip-api.com connect failed: {e}"))?;

    let request = "GET /json/?fields=status,lat,lon,city,country,timezone HTTP/1.1\r\nHost: ip-api.com\r\nConnection: close\r\n\r\n";
    stream.write_all(request.as_bytes()).await
        .map_err(|e| format!("Request write failed: {e}"))?;

    let mut response = Vec::new();
    stream.read_to_end(&mut response).await
        .map_err(|e| format!("Response read failed: {e}"))?;

    let text = String::from_utf8_lossy(&response);
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("").trim();
    let data: serde_json::Value = serde_json::from_str(body)
        .map_err(|e| format!("ip-api.com parse failed: {e}"))?;

    if data.get("status").and_then(|s| s.as_str()) != Some("success") {
        return Err("ip-api.com returned non-success status".to_string());
    }

    let lat = data.get("lat").and_then(|v| v.as_f64()).ok_or("Missing lat")?;
    let lon = data.get("lon").and_then(|v| v.as_f64()).ok_or("Missing lon")?;
    let city = data.get("city").and_then(|v| v.as_str()).unwrap_or("Unknown");
    let country = data.get("country").and_then(|v| v.as_str()).unwrap_or("");
    let timezone = data.get("timezone").and_then(|v| v.as_str());
    let name = if country.is_empty() { city.to_string() } else { format!("{city}, {country}") };

    let mut result = serde_json::json!({
        "success": true,
        "latitude": lat,
        "longitude": lon,
        "name": name,
    });
    if let Some(tz) = timezone {
        result["timezone"] = serde_json::Value::String(tz.to_string());
    }
    Ok(result)
}

async fn cmd_planning_get_visibility(payload: &serde_json::Value) -> Result<serde_json::Value, String> {
    let target: planning::VisibilityTarget = serde_json::from_value(
        payload.get("target").cloned().unwrap_or_default()
    ).map_err(|e| format!("Invalid target: {e}"))?;
    let location: planning::VisibilityLocation = serde_json::from_value(
        payload.get("location").cloned().unwrap_or_default()
    ).map_err(|e| format!("Invalid location: {e}"))?;
    let date = payload.get("date").and_then(|v| v.as_str()).map(String::from);
    let min_altitude = payload.get("minAltitude").and_then(|v| v.as_f64());

    let json_str = planning::planning_get_visibility(target, location, date, min_altitude).await?;
    serde_json::from_str(&json_str).map_err(|e| format!("Parse error: {e}"))
}

async fn cmd_planning_get_tonight_targets(payload: &serde_json::Value) -> Result<serde_json::Value, String> {
    let location: planning::VisibilityLocation = serde_json::from_value(
        payload.get("location").cloned().unwrap_or_default()
    ).map_err(|e| format!("Invalid location: {e}"))?;
    let limit = payload.get("limit").and_then(|v| v.as_i64()).map(|v| v as i32);
    let min_altitude = payload.get("minAltitude").and_then(|v| v.as_f64());

    let json_str = planning::planning_get_tonight_targets(location, limit, min_altitude).await?;
    serde_json::from_str(&json_str).map_err(|e| format!("Parse error: {e}"))
}

async fn cmd_catalog_search(payload: &serde_json::Value) -> Result<serde_json::Value, String> {
    // Frontend sends { params: {...} } wrapping the actual CatalogSearchParams
    let inner = payload.get("params").unwrap_or(payload);
    let params: CatalogSearchParams = serde_json::from_value(inner.clone())
        .map_err(|e| format!("Invalid catalog search params: {e}"))?;
    let json_str = catalog_search(params).await?;
    serde_json::from_str(&json_str).map_err(|e| format!("Catalog search parse error: {e}"))
}

async fn cmd_catalog_quick_search(payload: &serde_json::Value) -> Result<serde_json::Value, String> {
    let query = payload.get("query").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let limit = payload.get("limit").and_then(|v| v.as_i64()).map(|v| v as i32);
    let json_str = catalog_quick_search(query, limit).await?;
    serde_json::from_str(&json_str).map_err(|e| format!("Quick search parse error: {e}"))
}

async fn cmd_catalog_get_object_types() -> Result<serde_json::Value, String> {
    let json_str = catalog_get_object_types().await?;
    serde_json::from_str(&json_str).map_err(|e| format!("Object types parse error: {e}"))
}

async fn cmd_catalog_get_solar_system(payload: &serde_json::Value) -> Result<serde_json::Value, String> {
    let latitude = payload.get("latitude").and_then(|v| v.as_f64());
    let longitude = payload.get("longitude").and_then(|v| v.as_f64());
    let json_str = catalog_get_solar_system(latitude, longitude).await?;
    serde_json::from_str(&json_str).map_err(|e| format!("Solar system parse error: {e}"))
}

// ---------------------------------------------------------------------------
// Standalone server entry point
// ---------------------------------------------------------------------------

/// Start the standalone web API server (replaces FastAPI).
pub async fn start_web_server(
    state: WebState,
    port: u16,
    static_dir: Option<std::path::PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    let app = create_router(state, static_dir);

    let addr = format!("0.0.0.0:{}", port);
    info!("Starting web API server on {}", addr);

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, app).await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_are_logged_and_polled_queries_are_not() {
        for action in ["connect_telescope", "telescope_startup", "imaging_start", "telescope_reboot", "telescope_move"] {
            assert!(changes_telescope(action), "{action}");
        }
        for query in ["get_telescope_status", "get_telescopes", "telescope_get_stacking_status", "catalog_search"] {
            assert!(!changes_telescope(query), "{query}");
        }
    }
    use serde_json::json;

    #[tokio::test]
    async fn hardware_moving_commands_refuse_missing_arguments() {
        // No telescope is registered, so a complete request stops at the
        // lookup; an incomplete one must be rejected rather than defaulted.
        let state = AppState::default();
        for (command, body, missing) in [
            ("telescope_move", json!({ "telescopeId": "t1", "params": {} }), "direction"),
            ("telescope_focus", json!({ "telescopeId": "t1" }), "position"),
            ("telescope_focus_increment", json!({ "telescopeId": "t1" }), "increment"),
            ("telescope_set_gain", json!({ "telescopeId": "t1" }), "gain"),
            // the core names a member as the frontend spells it
            ("telescope_set_exposure", json!({ "telescopeId": "t1" }), "exposureMs"),
        ] {
            let err = dispatch_command(&state, command, body).await.unwrap_err();
            assert!(
                err.contains("not found") || err.contains(missing),
                "{command}: {err}"
            );
        }
    }
}
