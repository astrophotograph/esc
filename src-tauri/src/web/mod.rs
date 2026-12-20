//! The web API server (`web_server`, behind esc.bcc.sh).
//!
//! Provides the `/api/{command}` POST interface that the frontend expects,
//! plus MJPEG streaming and static file serving. A telescope command is
//! implemented once, in [`crate::core`], for this server and the desktop app
//! alike; what is left here are the commands that live in other modules.

// The desktop binary compiles this module and does not serve it: there it
// is all dead code. The `web_server` binary and the tests use it.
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
        .route("/events", get(events_handler))
        .route("/download/image/:telescope_id", get(download_image_handler))
        .merge(crate::streaming::create_router())
        .with_state(state);

    let router = if let Some(dir) = static_dir {
        // /obs/<telescope id> is a page of the frontend, not a file: the
        // frontend reads the address and shows the picture alone.
        let index = tower_http::services::ServeFile::new(dir.join("index.html"));
        let serve_dir = tower_http::services::ServeDir::new(dir)
            .append_index_html_on_directories(true);
        router
            .route_service("/obs", index.clone())
            .route_service("/obs/", index.clone())
            .route_service("/obs/*telescope_id", index)
            .fallback_service(serve_dir)
    } else {
        router
    };

    router.layer(CorsLayer::permissive())
}

// ---------------------------------------------------------------------------
// Helpers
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
    match dispatch_command(&state, &command, payload).await {
        Ok(result) => ok_json(result),
        Err(e) => command_error_json(&e),
    }
}

/// The code of an error from a command that is not in the core. These have
/// only ever had a message.
const OTHER_ERROR: &str = "error";

/// The status a command's error is answered with.
///
/// - 400: the request itself is wrong (`invalid_params`), and every error of
///   the commands outside the core, as it has always been.
/// - 404: no such command.
/// - 409: the request is well formed and the state of the world stands in
///   its way: the guard refused it (where the Sun is), the mount is parked,
///   a stack is running, the telescope is not connected.
/// - 500: anything else, which is the telescope failing or refusing.
pub fn error_status(code: &str) -> StatusCode {
    match code {
        "invalid_params" | OTHER_ERROR => StatusCode::BAD_REQUEST,
        "unknown_command" => StatusCode::NOT_FOUND,
        "guard_refused" | "parked" | "busy" | "not_connected" => StatusCode::CONFLICT,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// A command's error as a response: `{ success: false, error, code }`.
fn command_error_json(e: &crate::core::CommandError) -> Response {
    (
        error_status(&e.code),
        Json(serde_json::json!({ "success": false, "error": e.message, "code": e.code })),
    )
        .into_response()
}

#[derive(Debug, serde::Deserialize)]
struct EventsQuery {
    /// Only this telescope's events, and those that concern no telescope.
    telescope_id: Option<String>,
}

/// `GET /events[?telescope_id=…]`: the event bus as Server-Sent Events.
///
/// Each message's `event:` is the bus event's name and its `data:` is JSON
/// `{ telescopeId, payload }`. A reader that falls too far behind gets one
/// `event: resync` with `data: {"missed": n}` and should fetch state again.
/// The subscription lives in the stream and ends with it, when the reader
/// goes away.
async fn events_handler(
    AxumState(state): AxumState<WebState>,
    Query(query): Query<EventsQuery>,
) -> axum::response::sse::Sse<
    impl futures::Stream<Item = Result<axum::response::sse::Event, std::convert::Infallible>>,
> {
    use axum::response::sse::{Event, KeepAlive, Sse};
    use tokio::sync::broadcast::error::RecvError;

    // Subscribed before the response starts: nothing published from here
    // on is missed
    let subscription = state.bus.subscribe();
    let stream = futures::stream::unfold(
        (subscription, query.telescope_id),
        |(mut subscription, only)| async move {
            loop {
                let message = match subscription.recv().await {
                    Ok(event) => {
                        if let (Some(only), Some(telescope)) = (&only, &event.telescope_id) {
                            if only != telescope {
                                continue;
                            }
                        }
                        Event::default().event(&event.name).data(
                            serde_json::json!({
                                "telescopeId": event.telescope_id,
                                "payload": event.payload,
                            })
                            .to_string(),
                        )
                    }
                    Err(RecvError::Lagged(missed)) => Event::default()
                        .event("resync")
                        .data(serde_json::json!({ "missed": missed }).to_string()),
                    Err(RecvError::Closed) => return None,
                };
                return Some((Ok(message), (subscription, only)));
            }
        },
    );
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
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

/// Run one command: in the core if it is a telescope command, otherwise
/// in the module it belongs to.
async fn dispatch_command(
    state: &AppState,
    command: &str,
    payload: serde_json::Value,
) -> Result<serde_json::Value, crate::core::CommandError> {
    let payload = normalize_payload(payload);
    if changes_telescope(command) {
        info!("Web API: {} {}", command, payload);
    }
    if crate::core::command_names().contains(&command) {
        let ctx = crate::core::Ctx {
            state,
            events: &crate::core::events::BusEvents(state.bus.clone()),
        };
        return crate::core::dispatch(&ctx, command, payload).await;
    }
    let result = match command {
        // Finding telescopes, and the status the frontend polls
        "discover_telescopes" => cmd_discover(state).await,
        "get_telescopes" => cmd_get_telescopes(state),
        "get_telescope_status" => cmd_get_status(state, &payload).await,
        // A server cannot write to the user's disk; see the handler
        "telescope_save_image" => cmd_save_image(state, &payload).await,

        "catalog_search" => cmd_catalog_search(&payload).await,
        "catalog_quick_search" => cmd_catalog_quick_search(&payload).await,
        "catalog_get_object_types" => cmd_catalog_get_object_types().await,
        "catalog_get_solar_system" => cmd_catalog_get_solar_system(&payload).await,

        "get_ip_location" => cmd_get_ip_location().await,

        "planning_get_visibility" => cmd_planning_get_visibility(&payload).await,
        "planning_get_tonight_targets" => cmd_planning_get_tonight_targets(&payload).await,
        "planning_get_visibility_curve" => cmd_planning_get_visibility_curve(&payload).await,

        _ => {
            return Err(crate::core::CommandError::new(
                "unknown_command",
                format!("Unknown command: {command}"),
            ))
        }
    };
    result.map_err(|message| crate::core::CommandError::new(OTHER_ERROR, message))
}

/// The commands this server answers outside the core.
pub const OTHER_COMMANDS: &[&str] = &[
    "discover_telescopes",
    "get_telescopes",
    "get_telescope_status",
    "telescope_save_image",
    "catalog_search",
    "catalog_quick_search",
    "catalog_get_object_types",
    "catalog_get_solar_system",
    "get_ip_location",
    "planning_get_visibility",
    "planning_get_tonight_targets",
    "planning_get_visibility_curve",
];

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

/// Roughly where this machine is, from its public IP address (asks
/// ip-api.com). The frontend falls back to it when the browser's own
/// geolocation fails.
pub async fn cmd_get_ip_location() -> Result<serde_json::Value, String> {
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

async fn cmd_planning_get_visibility_curve(payload: &serde_json::Value) -> Result<serde_json::Value, String> {
    let number = |name: &str| {
        payload
            .get(name)
            .and_then(|v| v.as_f64())
            .ok_or_else(|| format!("Missing {name}"))
    };
    let tz = payload.get("tz").and_then(|v| v.as_str()).map(String::from);
    let json_str = planning::planning_get_visibility_curve(
        number("ra")?,
        number("dec")?,
        number("lat")?,
        number("lon")?,
        tz,
    )
    .await?;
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

    #[tokio::test]
    async fn the_obs_page_is_the_index_document_whatever_telescope_it_names() {
        use axum::body::Body;
        use axum::http::{Request, StatusCode};
        use http_body_util::BodyExt;
        use tower::ServiceExt;

        let dir = std::env::temp_dir().join(format!("esc-static-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("index.html"), "<html>the frontend</html>").unwrap();
        std::fs::write(dir.join("assets/app.js"), "// script").unwrap();

        let get = |static_dir: Option<std::path::PathBuf>, path: &'static str| async move {
            let response = create_router(Arc::new(AppState::default()), static_dir)
                .oneshot(Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            let status = response.status();
            let body = response.into_body().collect().await.unwrap().to_bytes();
            (status, String::from_utf8_lossy(&body).into_owned())
        };

        for path in ["/obs", "/obs/", "/obs/anything", "/obs/seestar%201", "/obs/anything/"] {
            let (status, body) = get(Some(dir.clone()), path).await;
            assert_eq!(status, StatusCode::OK, "{path}");
            assert_eq!(body, "<html>the frontend</html>", "{path}");
        }
        // Files are still files, and other unknown paths are still not found
        let (status, body) = get(Some(dir.clone()), "/assets/app.js").await;
        assert_eq!((status, body.as_str()), (StatusCode::OK, "// script"));
        let (status, _) = get(Some(dir.clone()), "/observe").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        // Without a frontend to serve there is no page
        let (status, _) = get(None, "/obs/anything").await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let _ = std::fs::remove_dir_all(&dir);
    }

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
            let err = dispatch_command(&state, command, body).await.unwrap_err().message;
            assert!(
                err.contains("not found") || err.contains(missing),
                "{command}: {err}"
            );
        }
    }

    #[tokio::test]
    async fn every_command_is_in_the_core_or_named_here() {
        // The names in OTHER_COMMANDS are the arms of the match, no more and
        // no fewer: each is answered by something other than "unknown"
        let state = AppState::default();
        for command in OTHER_COMMANDS {
            assert!(
                !crate::core::command_names().contains(command),
                "{command} is in the core and here"
            );
            // Catalog, planning and location reach outside this process
            if !changes_telescope(command) && !command.starts_with("get_telescope") {
                continue;
            }
            if let Err(e) = dispatch_command(&state, command, json!({})).await {
                assert_ne!(e.code, "unknown_command", "{command}");
            }
        }
        let err = dispatch_command(&state, "telescope_levitate", json!({}))
            .await
            .unwrap_err();
        assert_eq!(err.code, "unknown_command");
    }

    #[tokio::test]
    async fn the_visibility_curve_is_served_as_the_frontend_asks_for_it() {
        let state = AppState::default();
        // What ObjectSearch.tsx sends
        let asked = json!({
            "ra": 83.82, "dec": -5.39, "lat": 35.4, "lon": -99.35,
            "elevation": 0, "tz": "America/Chicago", "min_altitude": 20
        });
        let curve = dispatch_command(&state, "planning_get_visibility_curve", asked)
            .await
            .unwrap();
        assert_eq!(curve["curve"].as_array().unwrap().len(), 145);
        for member in ["time_local", "time_label", "altitude_deg", "azimuth_deg", "sun_altitude_deg"] {
            assert!(curve["curve"][0].get(member).is_some(), "{member}");
        }
        assert!(curve["events"].get("transit_time_local").is_some());
        assert!(curve["twilight"].get("astro_dark_start").is_some());

        let err = dispatch_command(
            &state,
            "planning_get_visibility_curve",
            json!({ "ra": 83.82, "dec": -5.39, "lat": 35.4 }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.message, "Missing lon");
        let err = dispatch_command(
            &state,
            "planning_get_visibility_curve",
            json!({ "ra": 83.82, "dec": -95.0, "lat": 35.4, "lon": -99.35 }),
        )
        .await
        .unwrap_err();
        assert!(err.message.contains("dec"), "{err}");
    }

    #[test]
    fn an_error_is_answered_with_the_status_that_fits_it() {
        for (code, status) in [
            ("invalid_params", 400),
            ("error", 400),
            ("unknown_command", 404),
            ("guard_refused", 409),
            ("parked", 409),
            ("busy", 409),
            ("not_connected", 409),
            ("device", 500),
            ("anything else", 500),
        ] {
            assert_eq!(error_status(code).as_u16(), status, "{code}");
        }
    }
}
