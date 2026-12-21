//! The command core: the one place a telescope command is implemented.
//!
//! The desktop app (`telescope::commands`, the `#[tauri::command]`
//! functions) and the web server (`web::dispatch_command`) both call
//! [`dispatch`]. A command is a name and a JSON payload; the payload is
//! normalized ([`normalize_payload`]), read into that command's typed
//! parameters, and handed to its handler.
//!
//! What differs between the two callers is where events go, which is the
//! [`EventSink`] in the [`Ctx`]: the web server publishes them on the event
//! bus ([`events`]), the desktop emits to its window and publishes too.

pub mod camera;
pub mod connection;
pub mod events;
pub mod imaging;
pub mod remote;
pub mod motion;
pub mod schedule;
pub mod settings;
pub mod solve;

use std::sync::Arc;

use scopinator_seestar::SeestarClient;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::events::event_names;
use crate::guard::{self, Call, GuardCtx, Rule, Verdict};
use crate::state::{AppState, ConnectionStatus};

/// Why a command did not run, or failed.
///
/// `code` is for programs, `message` for people. Codes: `invalid_params`
/// (the payload is missing something or has the wrong type),
/// `not_connected` (no such telescope, or it has no live connection),
/// `device` (the command was sent and the link failed), `unknown_command`,
/// `guard_refused` (the guard did not let it run; nothing was sent),
/// `parked` and `busy` (the telescope is in no state for it; nothing was
/// sent).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct CommandError {
    pub code: String,
    pub message: String,
}

impl CommandError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
        }
    }
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new("invalid_params", message)
    }
    pub fn not_connected(message: impl Into<String>) -> Self {
        Self::new("not_connected", message)
    }
    pub fn device(message: impl Into<String>) -> Self {
        Self::new("device", message)
    }
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CommandError {}

impl From<CommandError> for String {
    fn from(e: CommandError) -> Self {
        e.message
    }
}

/// Where a command's events go.
pub trait EventSink: Send + Sync {
    fn emit(&self, name: &str, payload: Value);
}

/// Drops every event.
pub struct NoEvents;

impl EventSink for NoEvents {
    fn emit(&self, _name: &str, _payload: Value) {}
}

/// Emits to the desktop app's window, and publishes on the event bus. A
/// failure to emit is logged, and does not fail the command: by then the
/// telescope has already acted on it.
pub struct TauriEvents(pub tauri::AppHandle);

impl EventSink for TauriEvents {
    fn emit(&self, name: &str, payload: Value) {
        use tauri::Manager;
        if let Some(state) = self.0.try_state::<AppState>() {
            events::publish(&state.bus, name, payload.clone());
        }
        if let Err(e) = crate::events::emit_event(&self.0, name, payload) {
            tracing::warn!("{e}");
        }
    }
}

/// What a handler works with.
pub struct Ctx<'a> {
    pub state: &'a AppState,
    pub events: &'a dyn EventSink,
}

/// Every command name [`dispatch`] handles.
const COMMANDS: &[&str] = &[
    "goto_target",
    "park_telescope",
    "telescope_move",
    "telescope_stop_move",
    "telescope_stop_goto",
    "telescope_move_to_horizon",
    "telescope_set_mount_mode",
    "schedule_set_view_plan",
    "telescope_focus",
    "set_focus",
    "telescope_focus_increment",
    "telescope_auto_focus",
    "telescope_get_focuser_position",
    "telescope_set_gain",
    "telescope_set_exposure",
    "imaging_start",
    "imaging_stop",
    "telescope_start_recording",
    "telescope_stop_recording",
    "telescope_plate_solve",
    "telescope_solve",
    "telescope_sync",
    "telescope_start_stack",
    "telescope_stop_stack",
    "telescope_get_stacking_status",
    "connect_telescope",
    "disconnect_telescope",
    "telescope_startup",
    "set_scope_location",
    "telescope_reboot",
    "get_scope_settings",
    "set_scope_settings",
    "telescope_set_view_mode",
];

/// Every command name [`dispatch`] handles.
pub fn command_names() -> &'static [&'static str] {
    COMMANDS
}

/// Run a command.
///
/// The payload may have any of the shapes [`normalize_payload`] accepts.
/// The guard ([`crate::guard`]) sees the command first, and may refuse it
/// or change its payload. Nothing is sent to the telescope if the guard
/// refuses, or unless the payload reads cleanly into the command's
/// parameters.
pub async fn dispatch(ctx: &Ctx<'_>, name: &str, payload: Value) -> Result<Value, CommandError> {
    dispatch_with(ctx, guard::rules(), &GuardCtx::now(), name, payload).await
}

/// [`dispatch`], with the guard's rules and its view of the world given.
/// For tests; everything else calls [`dispatch`].
pub async fn dispatch_with(
    ctx: &Ctx<'_>,
    rules: &[&dyn Rule],
    guard_ctx: &GuardCtx,
    name: &str,
    payload: Value,
) -> Result<Value, CommandError> {
    let payload = normalize_payload(payload);
    if !COMMANDS.contains(&name) {
        return Err(CommandError::new(
            "unknown_command",
            format!("Unknown command: {name}"),
        ));
    }
    let call = Call {
        name,
        payload: &payload,
    };
    let payload = match guard::check_with(rules, &call, guard_ctx) {
        Verdict::Allow => payload,
        Verdict::Clamp(clamped) => {
            tracing::warn!(
                "Guard changed {name} for telescope {}: {} became {}",
                telescope_id_of(&payload),
                payload,
                clamped
            );
            // What a rule returns is read the same way a caller's payload is
            normalize_payload(clamped)
        }
        Verdict::Refuse {
            rule,
            message,
            override_flag,
        } => {
            let telescope_id = telescope_id_of(&payload);
            tracing::warn!("Guard refused {name} for telescope {telescope_id}: {rule}: {message}");
            let message = match override_flag {
                Some(flag) => {
                    format!("Refused by {rule}: {message} (set {flag}: true to override)")
                }
                None => format!("Refused by {rule}: {message}"),
            };
            ctx.events.emit(
                event_names::GUARD_REFUSED,
                serde_json::json!({
                    "command": name,
                    "rule": rule,
                    "message": message,
                    "telescopeId": telescope_id,
                }),
            );
            return Err(CommandError::new("guard_refused", message));
        }
    };
    // A telescope marked remote is operated, and how it is set up is left
    // alone (see `remote`).
    if let Some(refused) = remote::refusal(ctx.state, name, telescope_id_of(&payload)) {
        return Err(refused);
    }
    run(ctx, name, &payload).await
}

/// Hand a normalized payload to the command's handler.
async fn run(ctx: &Ctx<'_>, name: &str, payload: &Value) -> Result<Value, CommandError> {
    match name {
        "goto_target" => motion::goto_target(ctx, params(name, payload)?).await,
        "park_telescope" => motion::park_telescope(ctx, params(name, payload)?).await,
        "telescope_move" => motion::telescope_move(ctx, params(name, payload)?).await,
        "telescope_stop_move" => motion::telescope_stop_move(ctx, params(name, payload)?).await,
        "telescope_stop_goto" => motion::telescope_stop_goto(ctx, params(name, payload)?).await,
        "telescope_move_to_horizon" => {
            motion::telescope_move_to_horizon(ctx, params(name, payload)?).await
        }
        "telescope_set_mount_mode" => {
            motion::telescope_set_mount_mode(ctx, params(name, payload)?).await
        }
        "schedule_set_view_plan" => schedule::set_view_plan(ctx, params(name, payload)?).await,
        "telescope_focus" => camera::telescope_focus(ctx, params(name, payload)?).await,
        "set_focus" => camera::telescope_focus(ctx, params(name, payload)?).await,
        "telescope_focus_increment" => {
            camera::telescope_focus_increment(ctx, params(name, payload)?).await
        }
        "telescope_auto_focus" => camera::telescope_auto_focus(ctx, params(name, payload)?).await,
        "telescope_get_focuser_position" => {
            camera::telescope_get_focuser_position(ctx, params(name, payload)?).await
        }
        "telescope_set_gain" => camera::telescope_set_gain(ctx, params(name, payload)?).await,
        "telescope_set_exposure" => {
            camera::telescope_set_exposure(ctx, params(name, payload)?).await
        }
        "imaging_start" => imaging::imaging_start(ctx, params(name, payload)?).await,
        "imaging_stop" => imaging::imaging_stop(ctx, params(name, payload)?).await,
        "telescope_start_recording" => {
            imaging::telescope_start_recording(ctx, params(name, payload)?).await
        }
        "telescope_stop_recording" => {
            imaging::telescope_stop_recording(ctx, params(name, payload)?).await
        }
        "telescope_plate_solve" => {
            imaging::telescope_plate_solve(ctx, params(name, payload)?).await
        }
        "telescope_solve" => solve::telescope_solve(ctx, params(name, payload)?).await,
        "telescope_sync" => solve::telescope_sync(ctx, params(name, payload)?).await,
        "telescope_start_stack" => {
            imaging::telescope_start_stack(ctx, params(name, payload)?).await
        }
        "telescope_stop_stack" => imaging::telescope_stop_stack(ctx, params(name, payload)?).await,
        "telescope_get_stacking_status" => {
            imaging::telescope_get_stacking_status(ctx, params(name, payload)?).await
        }
        "connect_telescope" => connection::connect_telescope(ctx, params(name, payload)?).await,
        "disconnect_telescope" => {
            connection::disconnect_telescope(ctx, params(name, payload)?).await
        }
        "telescope_startup" => settings::telescope_startup(ctx, params(name, payload)?).await,
        "set_scope_location" => settings::set_scope_location(ctx, params(name, payload)?).await,
        "telescope_reboot" => settings::telescope_reboot(ctx, params(name, payload)?).await,
        "get_scope_settings" => settings::get_scope_settings(ctx, params(name, payload)?).await,
        "set_scope_settings" => settings::set_scope_settings(ctx, params(name, payload)?).await,
        "telescope_set_view_mode" => imaging::telescope_set_view_mode(ctx, params(name, payload)?).await,
        _ => Err(CommandError::new(
            "unknown_command",
            format!("Unknown command: {name}"),
        )),
    }
}

/// The telescope a payload is for, for logs and events; empty when it does
/// not say.
fn telescope_id_of(payload: &Value) -> &str {
    payload
        .get("telescope_id")
        .and_then(Value::as_str)
        .unwrap_or("")
}

/// Read a normalized payload into a command's parameters. The error names
/// the member that is missing or wrong.
fn params<T: DeserializeOwned>(command: &str, payload: &Value) -> Result<T, CommandError> {
    serde_path_to_error::deserialize(payload).map_err(|e| {
        let path = e.path().to_string();
        let inner = e.into_inner();
        // A missing member is reported at the root ("."), and serde's own
        // message already names it
        if path == "." {
            CommandError::invalid_params(format!("{command}: {inner}"))
        } else {
            CommandError::invalid_params(format!("{command}: {path}: {inner}"))
        }
    })
}

/// Read a whole number that may arrive written as a float. A browser sends
/// `1500` or `1500.0` as it pleases, and the web server always took either,
/// dropping any fraction. A number that is not finite, or does not fit, is
/// refused.
pub(crate) fn whole_number<'de, D>(deserializer: D) -> Result<i32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error;
    let value = <f64 as serde::Deserialize>::deserialize(deserializer)?;
    let whole = value.trunc();
    if !whole.is_finite() || whole < i32::MIN as f64 || whole > i32::MAX as f64 {
        return Err(D::Error::custom(format!(
            "{value} is not a whole number in range"
        )));
    }
    Ok(whole as i32)
}

/// The live client of a connected telescope.
pub(crate) fn client(
    state: &AppState,
    telescope_id: &str,
) -> Result<Arc<SeestarClient>, CommandError> {
    let telescopes = state.telescopes.read();
    let telescope = telescopes.get(telescope_id).ok_or_else(|| {
        CommandError::not_connected(format!("Telescope {telescope_id} not found"))
    })?;
    if !matches!(telescope.status, ConnectionStatus::Connected) {
        return Err(CommandError::not_connected("Telescope not connected"));
    }
    telescope
        .client
        .clone()
        .ok_or_else(|| CommandError::not_connected("No native client available"))
}

/// A device reply as the JSON both front ends have always returned: the
/// scope's own refusal is `success: false`, not an error; a failed link is.
pub(crate) fn response_to_json(
    resp: Result<
        scopinator_seestar::response::CommandResponse,
        scopinator_seestar::error::SeestarError,
    >,
) -> Result<Value, CommandError> {
    let resp = resp.map_err(|e| CommandError::device(format!("Command failed: {e}")))?;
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

/// Make a request body look the way the handlers read it.
///
/// The frontend calls every command with the argument shape of the Tauri
/// command of the same name, and Tauri is forgiving in two ways a plain JSON
/// reader is not: a struct argument arrives nested (`{telescopeId, params:
/// {direction, ...}}`), and top-level names are camelCase on the wire but
/// snake_case in Rust (`exposureMs` / `exposure_ms`). A handler that read
/// the other spelling used to fall back to a default silently: every jog
/// button sent "n", and set-focus sent position 0.
///
/// So: the members of an object-valued `params` are also made available at
/// the top level, and every top-level member is reachable under both
/// spellings. A member that is already present is never overwritten.
pub fn normalize_payload(payload: Value) -> Value {
    let Value::Object(mut map) = payload else {
        return payload;
    };
    if let Some(Value::Object(inner)) = map.get("params").cloned() {
        for (key, value) in inner {
            map.entry(key).or_insert(value);
        }
    }
    let aliases: Vec<(String, Value)> = map
        .iter()
        .flat_map(|(key, value)| {
            [to_snake_case(key), to_camel_case(key)]
                .into_iter()
                .filter(move |alias| alias != key)
                .map(move |alias| (alias, value.clone()))
        })
        .collect();
    for (alias, value) in aliases {
        map.entry(alias).or_insert(value);
    }
    Value::Object(map)
}

fn to_snake_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            out.push('_');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn to_camel_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut upper = false;
    for c in name.chars() {
        if c == '_' {
            upper = true;
        } else if upper {
            out.push(c.to_ascii_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn nested_params_are_readable_at_the_top_level() {
        // What the jog buttons send (TelescopeControlsOverlay).
        let p = normalize_payload(json!({
            "telescopeId": "t1",
            "params": { "direction": "w", "speed": 1.0, "duration_sec": 5.0 }
        }));
        assert_eq!(p["direction"], "w");
        assert_eq!(p["duration_sec"], 5.0);
        assert_eq!(p["params"]["direction"], "w");
    }

    #[test]
    fn top_level_names_are_readable_in_both_spellings() {
        let p = normalize_payload(json!({ "telescopeId": "t1", "exposureMs": 2000 }));
        assert_eq!(p["exposure_ms"], 2000);
        assert_eq!(p["telescope_id"], "t1");

        let p = normalize_payload(json!({ "target_name": "M31" }));
        assert_eq!(p["targetName"], "M31");
    }

    #[test]
    fn an_existing_member_is_never_overwritten() {
        let p = normalize_payload(json!({
            "direction": "n",
            "params": { "direction": "s" },
            "exposure_ms": 1, "exposureMs": 2
        }));
        assert_eq!(p["direction"], "n");
        assert_eq!(p["exposure_ms"], 1);
        assert_eq!(p["exposureMs"], 2);
    }

    #[test]
    fn non_object_payloads_pass_through() {
        assert_eq!(normalize_payload(json!(null)), json!(null));
        assert_eq!(normalize_payload(json!({ "params": "x" }))["params"], "x");
    }

    /// The name list and the `match` in `dispatch` are two lists; this keeps
    /// them the same. A listed name given an empty payload must get as far
    /// as reading its parameters.
    #[tokio::test]
    async fn every_listed_command_is_dispatched() {
        let state = AppState::default();
        let ctx = Ctx {
            state: &state,
            events: &NoEvents,
        };
        for name in command_names() {
            let err = dispatch(&ctx, name, json!({})).await.unwrap_err();
            assert_ne!(err.code, "unknown_command", "{name}");
        }
        let err = dispatch(&ctx, "no_such_command", json!({}))
            .await
            .unwrap_err();
        assert_eq!(err.code, "unknown_command");
    }

    #[tokio::test]
    async fn a_bad_payload_names_what_is_wrong() {
        let state = AppState::default();
        let ctx = Ctx {
            state: &state,
            events: &NoEvents,
        };
        let err = dispatch(
            &ctx,
            "goto_target",
            json!({ "telescopeId": "t1", "ra": 5.5 }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, "invalid_params");
        assert!(err.message.contains("dec"), "{}", err.message);

        let err = dispatch(
            &ctx,
            "goto_target",
            json!({ "telescopeId": "t1", "ra": "five", "dec": 1.0 }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, "invalid_params");
        assert!(err.message.contains("ra"), "{}", err.message);

        // A complete payload gets past the parameters, to the lookup
        let err = dispatch(
            &ctx,
            "goto_target",
            json!({ "telescopeId": "t1", "ra": 5.5, "dec": 1.0 }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, "not_connected");
    }
}
