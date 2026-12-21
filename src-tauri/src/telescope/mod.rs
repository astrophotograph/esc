// Telescope control module
// Handles telescope connection, mount control, and status monitoring

use std::net::Ipv4Addr;

pub mod commands;
pub mod device_event;
pub mod discovery;
pub mod status;

pub use commands::*;
pub use discovery::*;
pub use status::*;

/// Resolve a user-supplied host — either an IPv4 literal (e.g. `192.168.1.50`)
/// or a DNS hostname (e.g. `seestar-proxy.local`) — to an [`Ipv4Addr`].
///
/// The Seestar client speaks IPv4 only, so any IPv6 results are skipped. This
/// lets a "direct" connection target a remote seestar-proxy by name as well as
/// by address.
pub async fn resolve_ipv4(host: &str) -> Result<Ipv4Addr, String> {
    // Fast path: already an IPv4 literal.
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return Ok(ip);
    }

    // Otherwise resolve via DNS. The port is irrelevant to resolution, so use 0.
    let mut addrs = tokio::net::lookup_host((host, 0u16))
        .await
        .map_err(|e| format!("Could not resolve host '{host}': {e}"))?;
    addrs
        .find_map(|addr| match addr {
            std::net::SocketAddr::V4(v4) => Some(*v4.ip()),
            std::net::SocketAddr::V6(_) => None,
        })
        .ok_or_else(|| format!("No IPv4 address found for host '{host}'"))
}

/// The host's local time and IANA zone, for setting a telescope's clock when
/// [`ensure_clock`] finds it wrong. A Seestar whose clock was never set accepts a
/// goto and then fails it with 501 "mount goto failed". Local time rather than
/// UTC, because the scope schedules view plans in minutes after its own local
/// midnight.
pub fn local_clock() -> scopinator_seestar::command::params::SetTimeParams {
    use chrono::{Datelike, Timelike};
    let now = chrono::Local::now();
    scopinator_seestar::command::params::SetTimeParams {
        year: now.year(),
        mon: now.month() as i32,
        day: now.day() as i32,
        hour: now.hour() as i32,
        min: now.minute() as i32,
        sec: now.second() as i32,
        time_zone: iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".to_string()),
    }
}

/// How far a telescope's clock may be off before it is set.
const CLOCK_TOLERANCE_SECS: i64 = 60;

/// Whether a `pi_get_time` result shows a clock that needs setting, given the
/// current UTC time. `None` when the result cannot be read.
///
/// The scope reports local time and a zone name. Without a zone database the
/// zone's offset is not known, but every offset is a multiple of 15 minutes,
/// so a correct clock differs from UTC by such a multiple and by no more than
/// 14 hours. A clock that is wrong by an exact multiple of 15 minutes is not
/// caught.
pub fn clock_needs_setting(time: &serde_json::Value, now_utc: chrono::NaiveDateTime) -> Option<bool> {
    let field = |name: &str| time.get(name).and_then(|v| v.as_i64());
    let date = chrono::NaiveDate::from_ymd_opt(
        field("year")? as i32,
        field("mon")? as u32,
        field("day")? as u32,
    );
    let Some(scope) = date.and_then(|d| {
        d.and_hms_opt(field("hour")? as u32, field("min")? as u32, field("sec")? as u32)
    }) else {
        // Fields present but not a real date: the clock is wrong.
        return Some(true);
    };

    let diff = (scope - now_utc).num_seconds();
    if diff.abs() > 14 * 3600 + CLOCK_TOLERANCE_SECS {
        return Some(true);
    }
    let past_quarter = diff.rem_euclid(900);
    Some(past_quarter.min(900 - past_quarter) > CLOCK_TOLERANCE_SECS)
}

/// Set the telescope's clock at connect, but only if it is wrong.
///
/// A Seestar whose clock was never set fails every goto (501), so a wrong
/// clock has to be fixed. A right one is left alone: `pi_set_time` replaces
/// the scope's time zone with this computer's and runs privileged scripts on
/// the scope, which a telescope at another site should not be put through on
/// every connect.
///
/// With `may_set` false (a telescope marked remote) the clock is read and a
/// wrong one only reported.
pub async fn ensure_clock(
    client: &scopinator_seestar::SeestarClient,
    telescope_id: &str,
    may_set: bool,
) {
    use scopinator_seestar::command::Command;
    let reported = match client.send_command(Command::PiGetTime).await {
        Ok(response) => response.result,
        Err(e) => {
            tracing::warn!("{telescope_id}: could not read the scope's clock, leaving it alone: {e}");
            return;
        }
    };
    let now = chrono::Utc::now().naive_utc();
    match reported.as_ref().and_then(|t| clock_needs_setting(t, now)) {
        Some(false) => tracing::info!("{telescope_id}: scope clock is right, not setting it"),
        None => tracing::warn!(
            "{telescope_id}: could not understand the scope's clock ({reported:?}), leaving it alone"
        ),
        Some(true) if !may_set => tracing::warn!(
            "{telescope_id}: scope clock is wrong ({}) and is left alone, because the telescope \
             is marked remote; gotos may fail until it is set where the telescope is",
            reported.map(|t| t.to_string()).unwrap_or_default()
        ),
        Some(true) => {
            let time = local_clock();
            tracing::info!(
                "{telescope_id}: scope clock is wrong ({}), setting it to {time:?}",
                reported.map(|t| t.to_string()).unwrap_or_default()
            );
            if let Err(e) = client.send_command(Command::PiSetTime(time)).await {
                tracing::warn!("{telescope_id}: setting the scope's clock failed: {e}");
            }
        }
    }
}

/// What a goto's `AutoGoto` event means for the recorded goto error:
/// `Some(None)` clears it, `Some(Some(msg))` records a failure, `None` leaves
/// it alone. Code 253 ("aborted") is a cancel, not a failure.
fn goto_error_update(
    data: &scopinator_seestar::event::AutoGotoEventData,
) -> Option<Option<String>> {
    use scopinator_seestar::event::EventState;
    const ABORTED: i32 = 253;
    match data.state.as_ref()? {
        EventState::Fail if data.code == Some(ABORTED) => Some(None),
        EventState::Fail => {
            let text = data.error.as_deref().unwrap_or("goto failed");
            Some(Some(match data.code {
                Some(code) => format!("{text} (code {code})"),
                None => text.to_string(),
            }))
        }
        EventState::Start | EventState::Working | EventState::Complete | EventState::Cancel => {
            Some(None)
        }
        _ => None,
    }
}

/// Follow a client's events and keep `errors[telescope_id]` holding the reason
/// the last goto failed. Ends when the client shuts down.
pub fn spawn_goto_watcher(
    errors: crate::state::GotoErrors,
    telescope_id: String,
    client: &scopinator_seestar::SeestarClient,
) {
    use scopinator_seestar::event::SeestarEvent;
    use tokio::sync::broadcast::error::RecvError;
    let mut events = client.subscribe_events();
    errors.write().remove(&telescope_id);
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(SeestarEvent::AutoGoto(data)) => match goto_error_update(&data) {
                    Some(Some(message)) => {
                        tracing::warn!("goto failed on {}: {}", telescope_id, message);
                        errors.write().insert(telescope_id.clone(), message);
                    }
                    Some(None) => {
                        errors.write().remove(&telescope_id);
                    }
                    None => {}
                },
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            }
        }
    });
}

/// Pass a client's events on to the event bus, as `device:event` for this
/// telescope. Ends when the client shuts down. A burst the task cannot keep
/// up with loses its oldest events and goes on.
pub fn spawn_event_forwarder(
    bus: tokio::sync::broadcast::Sender<crate::core::events::BusEvent>,
    telescope_id: String,
    client: &scopinator_seestar::SeestarClient,
) {
    use crate::core::events::{BusEvent, DEVICE_EVENT};
    use tokio::sync::broadcast::error::RecvError;
    let mut events = client.subscribe_events();
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => {
                    // Nobody listening is not an error
                    let _ = bus.send(BusEvent {
                        name: DEVICE_EVENT.to_string(),
                        telescope_id: Some(telescope_id.clone()),
                        payload: device_event::device_event_json(&event),
                    });
                }
                Err(RecvError::Lagged(missed)) => {
                    tracing::warn!("{telescope_id}: {missed} device events not forwarded");
                }
                Err(RecvError::Closed) => break,
            }
        }
    });
}

/// The stage of the view that is running, from a `get_view_state` result, or
/// `None` when no view is working.
pub fn running_view_stage(view_state: &serde_json::Value) -> Option<String> {
    let view = view_state.get("View").or_else(|| view_state.get("view"))?;
    if view.get("state").and_then(|s| s.as_str()) != Some("working") {
        return None;
    }
    Some(
        view.get("stage")
            .and_then(|s| s.as_str())
            .unwrap_or("unknown")
            .to_owned(),
    )
}

/// Ask the scope which view stage is running, if any.
///
/// `iscope_start_view` restarts the view, which ends a stack in progress, so
/// "start live view" asks first and leaves a running view alone.
pub async fn fetch_running_view_stage(client: &scopinator_seestar::SeestarClient) -> Option<String> {
    let response = client
        .send_command(scopinator_seestar::command::Command::GetViewState)
        .await
        .ok()?;
    running_view_stage(&response.result?)
}

/// The message shown for a `set_view_plan` response code.
pub fn view_plan_message(code: i32) -> String {
    match code {
        0 => "Plan sent successfully".to_string(),
        268 => "Stop the current view before sending a plan".to_string(),
        536 => "A plan is already running — stop it first".to_string(),
        _ => format!("Device returned error code {code}"),
    }
}

#[derive(Default)]
#[allow(dead_code)]
pub struct TelescopeController {
    // Telescope state will be managed here
}

impl TelescopeController {
    #[allow(dead_code)]
    pub fn new() -> Self {
        Self::default()
    }
}

/// Every telescope command the desktop app registers with Tauri, by name.
/// `main.rs` has a test that this is what its `generate_handler!` lists.
#[allow(dead_code)] // read by tests only
pub const TELESCOPE_COMMANDS: &[&str] = &[
    "add_telescope",
    "connect_telescope",
    "disconnect_telescope",
    "goto_target",
    "park_telescope",
    "get_telescopes",
    "remove_telescope",
    "discover_telescopes",
    "get_telescope_status",
    "telescope_move",
    "telescope_stop_move",
    "telescope_focus",
    "telescope_focus_increment",
    "telescope_auto_focus",
    "telescope_startup",
    "imaging_start",
    "imaging_stop",
    "telescope_set_gain",
    "telescope_set_exposure",
    "telescope_stop_goto",
    "telescope_get_focuser_position",
    "telescope_start_recording",
    "telescope_stop_recording",
    "telescope_plate_solve",
    "telescope_solve",
    "telescope_sync",
    "telescope_reboot",
    "telescope_start_stack",
    "telescope_stop_stack",
    "telescope_get_stacking_status",
    "telescope_save_image",
    "get_scope_settings",
    "set_scope_settings",
    "set_scope_location",
    "telescope_set_mount_mode",
    "telescope_move_to_horizon",
    "schedule_set_view_plan",
    "telescope_set_view_mode",
];

/// The telescope commands that are not in the command core, and why. Any
/// other is implemented in `crate::core` and passes through the guard.
#[allow(dead_code)] // read by tests only
pub const OUTSIDE_CORE: &[(&str, &str)] = &[
    (
        "add_telescope",
        "writes the app's database, which the web server does not have",
    ),
    (
        "get_telescopes",
        "reads the app's database; the web server lists what is in memory",
    ),
    (
        "remove_telescope",
        "writes the app's database, which the web server does not have",
    ),
    (
        "discover_telescopes",
        "a network scan that talks to no connected telescope",
    ),
    (
        "get_telescope_status",
        "polled every few seconds; only reads, through one shared mapper",
    ),
    (
        "telescope_save_image",
        "writes a file on the desktop; the web server offers a download",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_telescope_command_is_in_the_core_or_excused() {
        let core = crate::core::command_names();
        for name in TELESCOPE_COMMANDS {
            let excused = OUTSIDE_CORE.iter().any(|(n, _)| n == name);
            assert!(
                core.contains(name) != excused,
                "{name}: in the core = {}, in OUTSIDE_CORE = {excused}; \
                 a telescope command is one or the other",
                core.contains(name)
            );
        }
        for (name, reason) in OUTSIDE_CORE {
            assert!(TELESCOPE_COMMANDS.contains(name), "{name} is not a command");
            assert!(!reason.is_empty(), "{name} needs a reason");
        }
    }

    #[test]
    fn a_working_view_reports_its_stage() {
        // As an S30 (fw 9.75) answers get_view_state in live view and in a stack.
        let live = serde_json::json!({ "View": { "state": "working", "stage": "ContinuousExposure" } });
        assert_eq!(running_view_stage(&live).as_deref(), Some("ContinuousExposure"));
        let stack = serde_json::json!({ "View": { "state": "working", "stage": "Stack" } });
        assert_eq!(running_view_stage(&stack).as_deref(), Some("Stack"));
    }

    #[test]
    fn a_stopped_view_is_not_running() {
        // A cancelled view keeps its last stage.
        let cancelled = serde_json::json!({ "View": { "state": "cancel", "stage": "Stack" } });
        assert_eq!(running_view_stage(&cancelled), None);
        assert_eq!(running_view_stage(&serde_json::json!({})), None);
    }

    fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> chrono::NaiveDateTime {
        chrono::NaiveDate::from_ymd_opt(y, mo, d).unwrap().and_hms_opt(h, mi, s).unwrap()
    }

    fn scope_time(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> serde_json::Value {
        serde_json::json!({ "year": y, "mon": mo, "day": d, "hour": h, "min": mi, "sec": s,
                            "time_zone": "America/Chicago" })
    }

    #[test]
    fn a_right_clock_in_any_zone_is_left_alone() {
        let now = at(2026, 11, 18, 4, 30, 10);
        // UTC-6, a few seconds off.
        assert_eq!(clock_needs_setting(&scope_time(2026, 11, 17, 22, 30, 14), now), Some(false));
        // UTC+5:45.
        assert_eq!(clock_needs_setting(&scope_time(2026, 11, 18, 10, 15, 5), now), Some(false));
        // UTC itself.
        assert_eq!(clock_needs_setting(&scope_time(2026, 11, 18, 4, 30, 10), now), Some(false));
    }

    #[test]
    fn a_wrong_clock_is_set() {
        let now = at(2026, 11, 18, 4, 30, 10);
        // Never set: an S30 on firmware 9.75 read 2020.
        assert_eq!(clock_needs_setting(&scope_time(2020, 1, 1, 0, 3, 0), now), Some(true));
        // Five minutes fast.
        assert_eq!(clock_needs_setting(&scope_time(2026, 11, 17, 22, 35, 10), now), Some(true));
        // Not a date at all.
        assert_eq!(clock_needs_setting(&scope_time(2026, 13, 40, 0, 0, 0), now), Some(true));
    }

    #[test]
    fn an_unreadable_clock_is_not_judged() {
        let now = at(2026, 11, 18, 4, 30, 10);
        assert_eq!(clock_needs_setting(&serde_json::json!({ "year": 2026 }), now), None);
        assert_eq!(clock_needs_setting(&serde_json::json!("done"), now), None);
    }

    fn auto_goto(json: serde_json::Value) -> scopinator_seestar::event::AutoGotoEventData {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn goto_failure_is_recorded_with_its_code() {
        // As sent by an S30 (fw 9.75) whose clock was not set.
        let data = auto_goto(serde_json::json!({
            "state": "fail", "error": "mount goto failed", "code": 501
        }));
        assert_eq!(
            goto_error_update(&data),
            Some(Some("mount goto failed (code 501)".to_string()))
        );
    }

    #[test]
    fn aborted_goto_and_a_new_goto_clear_the_error() {
        let aborted = auto_goto(serde_json::json!({
            "state": "fail", "error": "aborted", "code": 253
        }));
        assert_eq!(goto_error_update(&aborted), Some(None));
        let working = auto_goto(serde_json::json!({ "state": "working" }));
        assert_eq!(goto_error_update(&working), Some(None));
    }

    #[test]
    fn view_plan_codes_have_actionable_messages() {
        assert_eq!(view_plan_message(0), "Plan sent successfully");
        assert!(view_plan_message(268).contains("Stop the current view"));
        assert!(view_plan_message(999).contains("999"));
    }

    #[test]
    fn local_clock_is_a_plausible_wall_clock_time() {
        let t = local_clock();
        assert!(t.year >= 2026 && (1..=12).contains(&t.mon) && (0..24).contains(&t.hour));
        assert!(!t.time_zone.is_empty());
    }

    #[tokio::test]
    async fn ipv4_literal_passes_through() {
        assert_eq!(
            resolve_ipv4("192.168.1.50").await.unwrap(),
            Ipv4Addr::new(192, 168, 1, 50)
        );
        assert_eq!(resolve_ipv4("127.0.0.1").await.unwrap(), Ipv4Addr::LOCALHOST);
    }

    #[tokio::test]
    async fn unresolvable_host_errors() {
        // The `.invalid` TLD (RFC 6761) is guaranteed never to resolve.
        assert!(resolve_ipv4("nonexistent.invalid").await.is_err());
    }
}
