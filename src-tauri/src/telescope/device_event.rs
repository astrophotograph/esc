//! A telescope's own events, as JSON for the event bus.
//!
//! The client library hands events over typed, and keeps the device's JSON
//! only for the events it does not model. So for a modeled event this is a
//! rebuilding from the typed members: what the library reads is here, under
//! the device's member names, and anything else the device sent is not.

use scopinator_seestar::event::SeestarEvent;
use serde_json::{Map, Value};

/// `{ "Event": <the device's name for it>, ...members }`. Members the device
/// did not send (or sent as null) are left out.
pub fn device_event_json(event: &SeestarEvent) -> Value {
    let mut out = Map::new();
    out.insert("Event".to_string(), Value::String(event.name().to_string()));

    /// The named members of a typed event.
    macro_rules! members {
        ($data:expr; $($field:ident),* $(,)?) => {{
            $(
                match serde_json::to_value(&$data.$field) {
                    Ok(Value::Null) | Err(_) => {}
                    Ok(value) => {
                        out.insert(stringify!($field).to_string(), value);
                    }
                }
            )*
        }};
    }

    use SeestarEvent as E;
    match event {
        // Kept as the device sent them
        E::ContinuousExposure(v)
        | E::DarkLibrary(v)
        | E::RTSP(v)
        | E::ScopeMoveToHorizon(v)
        | E::Annotate(v)
        | E::AutoGotoStep(v)
        | E::BatchStack(v)
        | E::Client(v)
        | E::EqModePA(v)
        | E::GoPixel(v)
        | E::PlateSolve(v)
        | E::ScanSun(v)
        | E::SelectCamera(v)
        | E::Setting(v)
        | E::ThreePPA(v)
        | E::Unknown { payload: v, .. } => {
            if let Some(members) = v.as_object() {
                for (key, value) in members {
                    out.entry(key.clone()).or_insert_with(|| value.clone());
                }
            }
        }

        E::Alert(d) => members!(d; state, error, code),
        E::AutoFocus(d) => members!(d; state, lapse_ms, error, code),
        E::AutoGoto(d) => members!(d; state, lapse_ms, count, hint, error, code),
        E::DiskSpace(d) => members!(d; used_percent),
        E::Exposure(d) => members!(d; state, lapse_ms, exp_ms),
        E::FocuserMove(d) => members!(d; state, lapse_ms, position),
        E::Initialise(d) => members!(d; state, lapse_ms),
        E::PiStatus(d) => members!(d; temp, charger_status, charge_online, battery_capacity),
        E::SaveImage(d) => members!(d; state, filename, fullname),
        E::ScopeGoto(d) => members!(d; state, lapse_ms, cur_ra_dec, dist_deg, error, code),
        E::ScopeHome(d) => members!(d; state, lapse_ms, close),
        E::ScopeTrack(d) => members!(d; state, tracking, manual, error, code, route),
        E::Stack(d) => members!(d;
            state, lapse_ms, frame_errcode, stacked_frame, dropped_frame, can_annotate,
            frame_type, total_frame, error, code,
        ),
        E::View(d) | E::SecondView(d) => {
            members!(d; state, lapse_ms, mode, cam_id, lp_filter, gain)
        }
        E::WheelMove(d) => members!(d; state, position),
        E::ViewPlan(d) => members!(d; state, stage, lapse_ms, error, code, plan),
        E::Version(d) => members!(d;
            name, firmware_ver_int, firmware_ver_string, is_verified, main_version, modules,
        ),
        E::Target(d) => members!(d;
            state, stage, lapse_ms, error, code, target_id, camera_mode, wide_state, wide_code,
            wide_error, stack_total_sec, wide_stack_total_sec, progress, output_file,
            wide_output_file,
        ),
        E::Sequence(d) => members!(d;
            state, id, frame, total_lapse_frame, total_frame, progress, error, code,
        ),
        E::MeridianFlip(d) => members!(d; state, error, code, count),
        E::Settle(d) | E::MountSettle(d) | E::Dither(d) => members!(d; state, error, code),
        E::FindStar(d) => members!(d; state, error, code, result),
        E::BalanceSensor(d) => members!(d; code, data),
        E::AutoExp(d) => members!(d; state, stage, lapse_ms, error, code, exp_us),
        E::Station(d) => members!(d; state, station, code, error),
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn round_trip(device: Value) -> Value {
        device_event_json(&SeestarEvent::from_value(device).unwrap())
    }

    #[test]
    fn a_modeled_event_keeps_the_members_the_library_reads() {
        let sent = json!({
            "Event": "AutoGoto", "Timestamp": "1234.5", "state": "fail",
            "lapse_ms": 4200, "count": 1, "hint": false,
            "error": "below horizon", "code": 207
        });
        assert_eq!(
            round_trip(sent),
            json!({
                "Event": "AutoGoto", "state": "fail", "lapse_ms": 4200, "count": 1,
                "hint": false, "error": "below horizon", "code": 207
            })
        );
        // What the device left out is left out, not sent on as null
        let event = round_trip(json!({ "Event": "PiStatus", "battery_capacity": 81 }));
        assert_eq!(
            event,
            json!({ "Event": "PiStatus", "battery_capacity": 81 })
        );
    }

    #[test]
    fn an_event_the_library_does_not_model_is_passed_on_whole() {
        let sent = json!({ "Event": "Comet", "Timestamp": "9.5", "tail": { "deg": 3 } });
        assert_eq!(round_trip(sent.clone()), sent);
        let sent = json!({ "Event": "PlateSolve", "state": "complete", "ra_dec": [1.5, 20.0] });
        assert_eq!(round_trip(sent.clone()), sent);
    }
}
