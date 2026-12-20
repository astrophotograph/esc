//! The view of each telescope: how its picture is shown (per-channel
//! stretch and curve, colour mix, green removal, saturation, master curve).
//!
//! It lives on the server so that every page showing a telescope shows the
//! same thing: the control page writes it, and the control page, the OBS
//! page and any other tab draw the same linear frame (`GET /frame/:id`)
//! through it.
//!
//! - `GET /view/:telescope_id` → `{version, view}`; the default view at
//!   version 0 when none was ever stored.
//! - `PUT /view/:telescope_id` with a view → stores it, `{version, view}`
//!   with the version one higher; 400 `{error}` when it is not a valid view.
//! - `GET /view/:telescope_id/events` → Server-Sent Events: a `view` event
//!   with `{version, view}` on connect and after every PUT.
//!
//! The shape and the bounds are stretchinator's `schema.json`; the types are
//! processinator's. Like the rest of the API these routes are not
//! authenticated.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::{
    body::Bytes,
    extract::{Path, State},
    http::StatusCode,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    Json,
};
use parking_lot::Mutex;
pub use processinator::{ChannelView, View};
use serde::Serialize;
use tokio::sync::watch;

use crate::database::Database;
use crate::state::AppState;

const MAX_CHANNELS: usize = 8;
const MAX_CURVE_POINTS: usize = 16;
const MAX_ID_CHARS: usize = 40;
/// Telescope ids are short; this only stops the table filling with junk.
const MAX_TELESCOPE_ID_CHARS: usize = 100;

/// A view and how many times it has been stored.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VersionedView {
    /// 0 for the default nobody has changed; one more with every PUT.
    pub version: u64,
    pub view: View,
}

fn identity_curve() -> Vec<(f64, f64)> {
    vec![(0.0, 0.0), (1.0, 1.0)]
}

/// Red, green and blue each stretched on its own statistics, nothing else
/// changed. (stretchinator's "default RGB view".)
pub fn default_view() -> View {
    let channel = |id: &str, color: [f64; 3]| ChannelView {
        id: id.to_string(),
        enabled: true,
        color,
        auto: true,
        black: 0.0,
        white: 1.0,
        mid: 0.5,
        curve: identity_curve(),
    };
    View {
        channels: vec![
            channel("R", [1.0, 0.0, 0.0]),
            channel("G", [0.0, 1.0, 0.0]),
            channel("B", [0.0, 0.0, 1.0]),
        ],
        linked: false,
        master: identity_curve(),
        saturation: 1.0,
        green_removal: 0.0,
        background: 0.2,
    }
}

fn within(name: &str, v: f64, low: f64, high: f64) -> Result<(), String> {
    if v.is_finite() && (low..=high).contains(&v) {
        Ok(())
    } else {
        Err(format!("{name} must be between {low} and {high}, not {v}"))
    }
}

fn valid_curve(name: &str, points: &[(f64, f64)]) -> Result<(), String> {
    if !(2..=MAX_CURVE_POINTS).contains(&points.len()) {
        return Err(format!(
            "{name} must have 2 to {MAX_CURVE_POINTS} points, not {}",
            points.len()
        ));
    }
    for (i, &(x, y)) in points.iter().enumerate() {
        within(&format!("{name} point {i} x"), x, 0.0, 1.0)?;
        within(&format!("{name} point {i} y"), y, 0.0, 1.0)?;
        if i > 0 && x <= points[i - 1].0 {
            return Err(format!(
                "{name}: x must increase from point to point, but point {i} has x {x} after {}",
                points[i - 1].0
            ));
        }
    }
    Ok(())
}

/// Check a view against the bounds of stretchinator's `schema.json`.
pub fn validate(view: &View) -> Result<(), String> {
    if view.channels.len() > MAX_CHANNELS {
        return Err(format!(
            "a view has at most {MAX_CHANNELS} channels, not {}",
            view.channels.len()
        ));
    }
    for (i, channel) in view.channels.iter().enumerate() {
        let name = format!("channel {i}");
        let id_chars = channel.id.chars().count();
        if !(1..=MAX_ID_CHARS).contains(&id_chars) {
            return Err(format!("{name}: id must be 1 to {MAX_ID_CHARS} characters"));
        }
        for (c, &v) in channel.color.iter().enumerate() {
            within(&format!("{name} color[{c}]"), v, 0.0, 2.0)?;
        }
        within(&format!("{name} black"), channel.black, 0.0, 1.0)?;
        within(&format!("{name} white"), channel.white, 0.0, 1.0)?;
        if !(channel.mid > 0.0 && channel.mid < 1.0) {
            return Err(format!(
                "{name} mid must be more than 0 and less than 1, not {}",
                channel.mid
            ));
        }
        valid_curve(&format!("{name} curve"), &channel.curve)?;
    }
    valid_curve("master", &view.master)?;
    within("saturation", view.saturation, 0.0, 3.0)?;
    within("greenRemoval", view.green_removal, 0.0, 1.0)?;
    within("background", view.background, 0.02, 0.5)?;
    Ok(())
}

/// Read a view from a request body and check it. A member the schema does
/// not have is ignored and not stored.
pub fn parse_view(body: &[u8]) -> Result<View, String> {
    let view: View = serde_json::from_slice(body).map_err(|e| format!("not a view: {e}"))?;
    validate(&view)?;
    Ok(view)
}

/// The view of every telescope. Kept in memory, and in the database once
/// [`persist_to`](Self::persist_to) has been called.
#[derive(Default)]
pub struct ViewStore {
    db: OnceLock<Database>,
    /// The current view of each telescope asked about so far; the channel is
    /// also how the event streams hear of a change.
    views: Mutex<HashMap<String, watch::Sender<VersionedView>>>,
}

impl ViewStore {
    /// Keep views in this database from now on, and read from it the ones
    /// not asked about yet. The first call decides; later ones are ignored.
    pub fn persist_to(&self, db: Database) {
        let _ = self.db.set(db);
    }

    fn load(&self, telescope_id: &str) -> VersionedView {
        let stored = self.db.get().and_then(|db| {
            db.get_view(telescope_id)
                .map_err(|e| tracing::warn!("view of '{telescope_id}': {e}"))
                .ok()
                .flatten()
        });
        stored
            .map(|(json, version)| {
                // One that no longer passes (the bounds changed) is dropped
                // for the default; its version is kept so clients see a change.
                let view = parse_view(json.as_bytes())
                    .map_err(|e| tracing::warn!("stored view of '{telescope_id}' ignored: {e}"))
                    .unwrap_or_else(|_| default_view());
                VersionedView { version, view }
            })
            .unwrap_or_else(|| VersionedView {
                version: 0,
                view: default_view(),
            })
    }

    fn sender(&self, telescope_id: &str) -> watch::Sender<VersionedView> {
        let mut views = self.views.lock();
        if let Some(sender) = views.get(telescope_id) {
            return sender.clone();
        }
        let sender = watch::Sender::new(self.load(telescope_id));
        views.insert(telescope_id.to_string(), sender.clone());
        sender
    }

    /// The view of a telescope: the stored one, or the default.
    pub fn get(&self, telescope_id: &str) -> VersionedView {
        self.sender(telescope_id).borrow().clone()
    }

    /// Store a view (already validated) and tell every subscriber.
    pub fn put(&self, telescope_id: &str, view: View) -> Result<VersionedView, String> {
        let sender = self.sender(telescope_id);
        // Held across the write, so two PUTs cannot take the same version
        let _guard = self.views.lock();
        let next = VersionedView {
            version: sender.borrow().version + 1,
            view,
        };
        if let Some(db) = self.db.get() {
            let json = serde_json::to_string(&next.view).map_err(|e| e.to_string())?;
            db.save_view(telescope_id, &json, next.version)
                .map_err(|e| format!("could not store the view: {e}"))?;
        }
        sender.send_replace(next.clone());
        Ok(next)
    }

    /// The view now, and every later one. A subscriber that falls behind
    /// skips to the newest.
    pub fn subscribe(&self, telescope_id: &str) -> watch::Receiver<VersionedView> {
        self.sender(telescope_id).subscribe()
    }
}

fn bad_request(message: String) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "error": message })),
    )
        .into_response()
}

/// The refusal for a telescope id that cannot be one, if it is.
fn bad_id(telescope_id: &str) -> Option<Response> {
    (telescope_id.is_empty() || telescope_id.chars().count() > MAX_TELESCOPE_ID_CHARS).then(|| {
        bad_request(format!(
            "a telescope id is 1 to {MAX_TELESCOPE_ID_CHARS} characters"
        ))
    })
}

pub async fn get_view_handler(
    State(state): State<Arc<AppState>>,
    Path(telescope_id): Path<String>,
) -> Response {
    if let Some(response) = bad_id(&telescope_id) {
        return response;
    }
    Json(state.views.get(&telescope_id)).into_response()
}

pub async fn put_view_handler(
    State(state): State<Arc<AppState>>,
    Path(telescope_id): Path<String>,
    body: Bytes,
) -> Response {
    if let Some(response) = bad_id(&telescope_id) {
        return response;
    }
    let view = match parse_view(&body) {
        Ok(view) => view,
        Err(message) => return bad_request(message),
    };
    let views = state.views.clone();
    // The database write blocks
    match tokio::task::spawn_blocking(move || views.put(&telescope_id, view)).await {
        Ok(Ok(stored)) => Json(stored).into_response(),
        Ok(Err(message)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": message })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub async fn view_events_handler(
    State(state): State<Arc<AppState>>,
    Path(telescope_id): Path<String>,
) -> Response {
    if let Some(response) = bad_id(&telescope_id) {
        return response;
    }
    let mut views = state.views.subscribe(&telescope_id);
    // The value at the time of connecting is sent too
    views.mark_changed();
    let stream = futures::stream::unfold(views, |mut views| async move {
        views.changed().await.ok()?;
        let current = views.borrow_and_update().clone();
        let event = Event::default()
            .event("view")
            .data(serde_json::to_string(&current).unwrap_or_default());
        Some((Ok::<_, std::convert::Infallible>(event), views))
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use futures::StreamExt;
    use http_body_util::BodyExt;
    use serde_json::{json, Value};
    use tower::ServiceExt;

    fn default_json() -> Value {
        serde_json::to_value(default_view()).unwrap()
    }

    #[test]
    fn the_default_view_is_stretchinators_default_rgb_view() {
        let expected = json!({
            "channels": [
                {"id": "R", "enabled": true, "color": [1.0, 0.0, 0.0], "auto": true,
                 "black": 0.0, "white": 1.0, "mid": 0.5, "curve": [[0.0, 0.0], [1.0, 1.0]]},
                {"id": "G", "enabled": true, "color": [0.0, 1.0, 0.0], "auto": true,
                 "black": 0.0, "white": 1.0, "mid": 0.5, "curve": [[0.0, 0.0], [1.0, 1.0]]},
                {"id": "B", "enabled": true, "color": [0.0, 0.0, 1.0], "auto": true,
                 "black": 0.0, "white": 1.0, "mid": 0.5, "curve": [[0.0, 0.0], [1.0, 1.0]]},
            ],
            "linked": false,
            "master": [[0.0, 0.0], [1.0, 1.0]],
            "saturation": 1.0,
            "greenRemoval": 0.0,
            "background": 0.2,
        });
        assert_eq!(default_json(), expected);
        assert_eq!(validate(&default_view()), Ok(()));
    }

    /// The default view with one member changed, and what the refusal must
    /// mention.
    fn invalid_cases() -> Vec<(&'static str, Value, &'static str)> {
        let with = |path: &[&str], value: Value| {
            let mut view = default_json();
            let mut at = &mut view;
            for key in &path[..path.len() - 1] {
                at = match key.parse::<usize>() {
                    Ok(i) => &mut at[i],
                    Err(_) => &mut at[*key],
                };
            }
            at[path[path.len() - 1]] = value;
            view
        };
        let channel = default_json()["channels"][0].clone();
        vec![
            (
                "too many channels",
                with(&["channels"], json!(vec![channel; 9])),
                "at most 8",
            ),
            ("empty id", with(&["channels", "0", "id"], json!("")), "id"),
            (
                "long id",
                with(&["channels", "0", "id"], json!("x".repeat(41))),
                "id",
            ),
            (
                "colour above 2",
                with(&["channels", "1", "color"], json!([0, 2.5, 0])),
                "color[1]",
            ),
            (
                "colour negative",
                with(&["channels", "1", "color"], json!([-0.1, 0, 0])),
                "color[0]",
            ),
            (
                "black above 1",
                with(&["channels", "0", "black"], json!(1.5)),
                "black",
            ),
            (
                "white negative",
                with(&["channels", "0", "white"], json!(-0.5)),
                "white",
            ),
            ("mid 0", with(&["channels", "0", "mid"], json!(0)), "mid"),
            ("mid 1", with(&["channels", "0", "mid"], json!(1)), "mid"),
            (
                "curve of one point",
                with(&["channels", "2", "curve"], json!([[0, 0]])),
                "2 to 16",
            ),
            (
                "curve of 17 points",
                with(
                    &["master"],
                    json!((0..17).map(|i| [i as f64 / 16.0, 0.5]).collect::<Vec<_>>()),
                ),
                "2 to 16",
            ),
            (
                "curve x not increasing",
                with(&["master"], json!([[0, 0], [0.5, 0.5], [0.5, 1]])),
                "increase",
            ),
            (
                "curve x going back",
                with(&["channels", "0", "curve"], json!([[0.6, 0], [0.2, 1]])),
                "increase",
            ),
            (
                "curve y above 1",
                with(&["master"], json!([[0, 0], [1, 1.2]])),
                "point 1 y",
            ),
            (
                "saturation above 3",
                with(&["saturation"], json!(3.5)),
                "saturation",
            ),
            (
                "green removal above 1",
                with(&["greenRemoval"], json!(1.1)),
                "greenRemoval",
            ),
            (
                "background too low",
                with(&["background"], json!(0.01)),
                "background",
            ),
            (
                "background too high",
                with(&["background"], json!(0.6)),
                "background",
            ),
            (
                "a member missing",
                {
                    let mut view = default_json();
                    view.as_object_mut().unwrap().remove("master");
                    view
                },
                "master",
            ),
            (
                "a wrong type",
                with(&["linked"], json!("yes")),
                "not a view",
            ),
        ]
    }

    #[test]
    fn each_bound_of_the_schema_is_checked() {
        for (name, view, mention) in invalid_cases() {
            let error = parse_view(view.to_string().as_bytes())
                .expect_err(&format!("{name} should be refused"));
            assert!(error.contains(mention), "{name}: {error}");
        }
        // and the bounds themselves are allowed
        let mut view = default_view();
        view.saturation = 3.0;
        view.green_removal = 1.0;
        view.background = 0.02;
        view.channels[0].color = [2.0, 0.0, 2.0];
        view.channels[0].mid = 0.999;
        view.master = (0..16).map(|i| (i as f64 / 15.0, 1.0)).collect();
        assert_eq!(validate(&view), Ok(()));
        view.channels.clear();
        assert_eq!(validate(&view), Ok(()));
    }

    async fn call(state: &Arc<AppState>, request: Request<Body>) -> (StatusCode, Value) {
        let response = crate::streaming::create_router()
            .with_state(state.clone())
            .oneshot(request)
            .await
            .unwrap();
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    fn put(path: &str, view: &Value) -> Request<Body> {
        Request::put(path)
            .header("content-type", "application/json")
            .body(Body::from(view.to_string()))
            .unwrap()
    }

    fn get(path: &str) -> Request<Body> {
        Request::get(path).body(Body::empty()).unwrap()
    }

    #[tokio::test]
    async fn a_telescope_nobody_set_up_has_the_default_view_at_version_0() {
        let state = Arc::new(AppState::default());
        let (status, body) = call(&state, get("/view/never-seen")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({ "version": 0, "view": default_json() }));
    }

    #[tokio::test]
    async fn put_then_get_round_trips_and_the_version_goes_up() {
        let state = Arc::new(AppState::default());
        let mut view = default_json();
        view["saturation"] = json!(1.5);
        view["channels"][0]["curve"] = json!([[0.0, 0.0], [0.25, 0.4], [1.0, 1.0]]);

        let (status, body) = call(&state, put("/view/t1", &view)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({ "version": 1, "view": view }));
        let (_, body) = call(&state, get("/view/t1")).await;
        assert_eq!(body, json!({ "version": 1, "view": view }));

        view["linked"] = json!(true);
        let (_, body) = call(&state, put("/view/t1", &view)).await;
        assert_eq!(body["version"], 2);
        let (_, body) = call(&state, get("/view/t1")).await;
        assert_eq!(body, json!({ "version": 2, "view": view }));

        // another telescope is untouched
        let (_, body) = call(&state, get("/view/t2")).await;
        assert_eq!(body["version"], 0);
    }

    #[tokio::test]
    async fn an_invalid_view_is_400_with_a_message_and_changes_nothing() {
        let state = Arc::new(AppState::default());
        for (name, view, mention) in invalid_cases() {
            let (status, body) = call(&state, put("/view/t1", &view)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{name}");
            let message = body["error"].as_str().unwrap_or_default();
            assert!(message.contains(mention), "{name}: {message}");
        }
        let request = Request::put("/view/t1")
            .body(Body::from("{not json"))
            .unwrap();
        let (status, body) = call(&state, request).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body["error"].as_str().unwrap().contains("not a view"));

        let (_, body) = call(&state, get("/view/t1")).await;
        assert_eq!(body["version"], 0);

        let long = format!("/view/{}", "x".repeat(101));
        let (status, _) = call(&state, get(&long)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn a_member_the_schema_does_not_have_is_not_stored() {
        let state = Arc::new(AppState::default());
        let mut view = default_json();
        view["somethingElse"] = json!(42);
        let (status, body) = call(&state, put("/view/t1", &view)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["view"], default_json());
    }

    /// The `view` events of a stream, one at a time.
    struct ViewEvents {
        body: axum::body::BodyDataStream,
        buffer: String,
    }

    impl ViewEvents {
        async fn open(state: &Arc<AppState>, telescope_id: &str) -> Self {
            let response = crate::streaming::create_router()
                .with_state(state.clone())
                .oneshot(get(&format!("/view/{telescope_id}/events")))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()["content-type"], "text/event-stream");
            Self {
                body: response.into_body().into_data_stream(),
                buffer: String::new(),
            }
        }

        async fn next(&mut self) -> Value {
            let read = async {
                loop {
                    if let Some(end) = self.buffer.find("\n\n") {
                        let block: String = self.buffer.drain(..end + 2).collect();
                        let mut name = "";
                        let mut data = "";
                        for line in block.lines() {
                            if let Some(v) = line.strip_prefix("event: ") {
                                name = v;
                            } else if let Some(v) = line.strip_prefix("data: ") {
                                data = v;
                            }
                        }
                        if name == "view" {
                            return serde_json::from_str::<Value>(data).unwrap();
                        }
                        continue;
                    }
                    let chunk = self.body.next().await.expect("stream ended").unwrap();
                    self.buffer.push_str(std::str::from_utf8(&chunk).unwrap());
                }
            };
            tokio::time::timeout(Duration::from_secs(1), read)
                .await
                .expect("no view event within a second")
        }
    }

    #[tokio::test]
    async fn a_subscriber_gets_the_view_on_connect_and_after_every_put() {
        let state = Arc::new(AppState::default());
        let mut first = ViewEvents::open(&state, "t1").await;
        let mut second = ViewEvents::open(&state, "t1").await;
        let mut other = ViewEvents::open(&state, "t2").await;
        assert_eq!(
            first.next().await,
            json!({ "version": 0, "view": default_json() })
        );
        assert_eq!(second.next().await["version"], 0);
        assert_eq!(other.next().await["version"], 0);

        let mut view = default_json();
        view["greenRemoval"] = json!(0.5);
        call(&state, put("/view/t1", &view)).await;
        assert_eq!(first.next().await, json!({ "version": 1, "view": view }));
        assert_eq!(second.next().await, json!({ "version": 1, "view": view }));

        // Someone who connects later starts from what is stored now
        let mut late = ViewEvents::open(&state, "t1").await;
        assert_eq!(late.next().await["version"], 1);

        // The other telescope heard nothing: its next event is its own PUT
        call(&state, put("/view/t2", &default_json())).await;
        assert_eq!(other.next().await["version"], 1);
    }

    #[tokio::test]
    async fn views_survive_a_reopened_database() {
        let dir = std::env::temp_dir().join(format!("esc-view-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("eesc.db");
        let mut view = default_json();
        view["background"] = json!(0.3);

        {
            let state = Arc::new(AppState::default());
            state.views.persist_to(Database::new(path.clone()).unwrap());
            call(&state, put("/view/t1", &view)).await;
            let (_, body) = call(&state, put("/view/t1", &view)).await;
            assert_eq!(body["version"], 2);
        }

        let state = Arc::new(AppState::default());
        state.views.persist_to(Database::new(path.clone()).unwrap());
        let (_, body) = call(&state, get("/view/t1")).await;
        assert_eq!(body, json!({ "version": 2, "view": view }));
        // and the version carries on from there
        let (_, body) = call(&state, put("/view/t1", &default_json())).await;
        assert_eq!(body["version"], 3);
        let (_, body) = call(&state, get("/view/t2")).await;
        assert_eq!(body["version"], 0);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
