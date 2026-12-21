//! Plate solving with the telescope's own solver, and mount sync.
//!
//! `telescope_solve` starts a solve and waits for how it ends, so one call
//! gives the position. `telescope_sync` tells the mount it is pointing at a
//! position, which is what a solve is for when the mount is off.
//!
//! What the Seestar sends (scopinator-rs `docs/protocol/hardware-observations.md`,
//! and the `s30_fw706_small` session): `PlateSolve` events with `state`
//! `start`, `working`, `solving`, then either `fail` (`error`, `code`) or
//! `complete`. A solve completes twice, a millisecond apart: the first event
//! has a `result` object with the position, the second has none when the
//! solve was asked for with `start_solve`. `get_solve_result` answers with
//! that same `result` object, with a `state` member in it.
//!
//! Positions are in hours and degrees, in the telescope's own equatorial
//! system (the equinox of date), which is also what `scope_sync` takes.

use std::time::Duration;

use scopinator_seestar::command::Command;
use scopinator_seestar::event::SeestarEvent;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::broadcast::error::RecvError;

use super::{client, CommandError, Ctx};

/// How long `telescope_solve` waits when the caller does not say. A solve
/// that fails took 31 s on the hardware; one that works, about 3 s.
pub const DEFAULT_TIMEOUT_SECS: u64 = 60;
/// The longest and shortest waits a caller may ask for.
pub const MAX_TIMEOUT_SECS: u64 = 180;
pub const MIN_TIMEOUT_SECS: u64 = 5;

/// Which solver answered. One today; the name is in every answer so a
/// second solver can be told apart.
pub const SOLVER_SEESTAR: &str = "seestar";

/// A solved field.
#[derive(Debug, Clone, PartialEq)]
pub struct Solution {
    /// Right ascension of the centre, hours.
    pub ra_hours: f64,
    /// Declination of the centre, degrees.
    pub dec_deg: f64,
    /// Field of view in degrees, the short side first.
    pub fov_deg: Option<[f64; 2]>,
    /// The frame's rotation, degrees.
    pub angle_deg: Option<f64>,
    pub focal_length_mm: Option<f64>,
    pub star_count: Option<u64>,
    pub duration_ms: Option<u64>,
}

/// What one `PlateSolve` event, or one `get_solve_result` answer, says.
#[derive(Debug, Clone, PartialEq)]
pub enum SolveUpdate {
    /// Still going.
    Running,
    Solved(Solution),
    /// Ended as complete, with no position in this message.
    CompleteWithoutPosition,
    Failed {
        error: String,
        code: Option<i64>,
        star_count: Option<u64>,
    },
    Cancelled,
}

fn position(from: &Value) -> Option<(f64, f64)> {
    let pair = from.get("ra_dec")?.as_array()?;
    let ra = pair.first()?.as_f64()?;
    let dec = pair.get(1)?.as_f64()?;
    (ra.is_finite() && dec.is_finite() && (0.0..24.0).contains(&ra) && (-90.0..=90.0).contains(&dec))
        .then_some((ra, dec))
}

/// Read a `PlateSolve` event's data, or a `get_solve_result` result.
/// `None` for a state this code does not know.
pub fn read_solve(message: &Value) -> Option<SolveUpdate> {
    // The details are in `result` on an event, at the top level of a
    // `get_solve_result` answer.
    let detail = message
        .get("result")
        .filter(|r| r.is_object())
        .unwrap_or(message);
    let star_count = detail.get("star_number").and_then(Value::as_u64);
    match message.get("state").and_then(Value::as_str)? {
        "start" | "working" | "solving" => Some(SolveUpdate::Running),
        "complete" => {
            let found = position(detail).or_else(|| position(message));
            Some(match found {
                Some((ra_hours, dec_deg)) => SolveUpdate::Solved(Solution {
                    ra_hours,
                    dec_deg,
                    fov_deg: detail.get("fov").and_then(|f| {
                        let f = f.as_array()?;
                        Some([f.first()?.as_f64()?, f.get(1)?.as_f64()?])
                    }),
                    angle_deg: detail.get("angle").and_then(Value::as_f64),
                    focal_length_mm: detail.get("focal_len").and_then(Value::as_f64),
                    star_count,
                    duration_ms: detail.get("duration_ms").and_then(Value::as_u64),
                }),
                None => SolveUpdate::CompleteWithoutPosition,
            })
        }
        "fail" => Some(SolveUpdate::Failed {
            error: message
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("solve failed")
                .to_string(),
            code: message.get("code").and_then(Value::as_i64),
            star_count,
        }),
        "cancel" => Some(SolveUpdate::Cancelled),
        _ => None,
    }
}

fn solved(solution: &Solution) -> Value {
    json!({
        "success": true,
        "status": "success",
        "solver": SOLVER_SEESTAR,
        "raHours": solution.ra_hours,
        "ra": solution.ra_hours * 15.0,
        "dec": solution.dec_deg,
        "fovDeg": solution.fov_deg,
        "orientation": solution.angle_deg,
        "focalLengthMm": solution.focal_length_mm,
        "starCount": solution.star_count,
        "durationMs": solution.duration_ms,
    })
}

fn not_solved(status: &str, error: impl Into<String>, code: Option<i64>, stars: Option<u64>) -> Value {
    json!({
        "success": false,
        "status": status,
        "solver": SOLVER_SEESTAR,
        "error": error.into(),
        "code": code,
        "starCount": stars,
    })
}

/// `telescope_solve`: solve the current frame and wait for the answer.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Solve {
    pub telescope_id: String,
    /// Seconds to wait for the telescope. Absent: [`DEFAULT_TIMEOUT_SECS`].
    pub timeout_secs: Option<u64>,
}

/// The answer always has `success`, `status` (`success`, `failed` or
/// `timeout`) and `solver`. On success: `ra` (degrees), `raHours`, `dec`
/// (degrees), and what else the telescope reported. Otherwise `error`.
pub async fn telescope_solve(ctx: &Ctx<'_>, args: Solve) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    let wait = args
        .timeout_secs
        .unwrap_or(DEFAULT_TIMEOUT_SECS)
        .clamp(MIN_TIMEOUT_SECS, MAX_TIMEOUT_SECS);

    // Listen before asking, so the answer cannot arrive unheard.
    let mut events = client.subscribe_events();
    let started = client
        .send_command(Command::StartSolve)
        .await
        .map_err(|e| CommandError::device(format!("Command failed: {e}")))?;
    if !started.is_success() {
        let error = started
            .error
            .unwrap_or_else(|| format!("Error code {}", started.code));
        return Ok(not_solved("failed", error, Some(i64::from(started.code)), None));
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(wait);
    loop {
        let event = match tokio::time::timeout_at(deadline, events.recv()).await {
            Err(_) => {
                return Ok(not_solved(
                    "timeout",
                    format!("The telescope did not finish the solve in {wait} s"),
                    None,
                    None,
                ));
            }
            Ok(Err(RecvError::Lagged(_))) => continue,
            Ok(Err(RecvError::Closed)) => {
                return Err(CommandError::device(
                    "The connection closed during the solve",
                ));
            }
            Ok(Ok(event)) => event,
        };
        let SeestarEvent::PlateSolve(data) = event else {
            continue;
        };
        match read_solve(&data) {
            Some(SolveUpdate::Solved(solution)) => return Ok(solved(&solution)),
            Some(SolveUpdate::Failed {
                error,
                code,
                star_count,
            }) => return Ok(not_solved("failed", error, code, star_count)),
            Some(SolveUpdate::Cancelled) => {
                return Ok(not_solved("failed", "The solve was cancelled", None, None));
            }
            Some(SolveUpdate::CompleteWithoutPosition) => {
                // The event with the position was missed; the telescope
                // still has it.
                return Ok(last_result(&client).await);
            }
            Some(SolveUpdate::Running) | None => {}
        }
    }
}

/// Ask the telescope for the solve it last finished.
async fn last_result(client: &scopinator_seestar::SeestarClient) -> Value {
    const NO_POSITION: &str = "The telescope finished the solve without a position";
    match client.send_command(Command::GetSolveResult).await {
        Ok(resp) if resp.is_success() => {
            match resp.result.as_ref().and_then(read_solve) {
                Some(SolveUpdate::Solved(solution)) => solved(&solution),
                Some(SolveUpdate::Failed {
                    error,
                    code,
                    star_count,
                }) => not_solved("failed", error, code, star_count),
                _ => not_solved("failed", NO_POSITION, None, None),
            }
        }
        _ => not_solved("failed", NO_POSITION, None, None),
    }
}

/// `telescope_sync`: tell the mount it is pointing at this position.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sync {
    pub telescope_id: String,
    /// Right ascension, hours, as `goto_target` takes it. Required.
    pub ra: f64,
    /// Declination, degrees. Required.
    pub dec: f64,
}

pub async fn telescope_sync(ctx: &Ctx<'_>, args: Sync) -> Result<Value, CommandError> {
    // A sync to a position that is not on the sky would leave every later
    // goto pointing somewhere else than asked; nothing is sent.
    if !args.ra.is_finite() || !(0.0..24.0).contains(&args.ra) {
        return Err(CommandError::invalid_params(format!(
            "ra must be hours from 0 up to 24, got {}",
            args.ra
        )));
    }
    if !args.dec.is_finite() || !(-90.0..=90.0).contains(&args.dec) {
        return Err(CommandError::invalid_params(format!(
            "dec must be degrees from -90 to 90, got {}",
            args.dec
        )));
    }
    let client = client(ctx.state, &args.telescope_id)?;
    super::response_to_json(
        client
            .send_command(Command::ScopeSync(args.ra, args.dec))
            .await,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // Shapes from the `s30_fw706_small` session and the hardware notes.

    #[test]
    fn the_first_complete_event_gives_the_whole_solution() {
        let event = json!({"page": "focus", "state": "complete", "result": {
            "ra_dec": [8.69067, 19.502521], "fov": [1.19709, 2.12837],
            "focal_len": 149.890717, "angle": 42.802002, "image_id": 524,
            "star_number": 711, "duration_ms": 2730}});
        assert_eq!(
            read_solve(&event),
            Some(SolveUpdate::Solved(Solution {
                ra_hours: 8.69067,
                dec_deg: 19.502521,
                fov_deg: Some([1.19709, 2.12837]),
                angle_deg: Some(42.802002),
                focal_length_mm: Some(149.890717),
                star_count: Some(711),
                duration_ms: Some(2730),
            }))
        );
    }

    #[test]
    fn the_second_complete_event_of_a_goto_has_the_position_at_the_top() {
        let event = json!({"state": "complete", "lapse_ms": 2733,
            "ra_dec": [8.69067, 19.502521], "route": ["View", "AutoGoto"]});
        match read_solve(&event) {
            Some(SolveUpdate::Solved(s)) => {
                assert_eq!((s.ra_hours, s.dec_deg), (8.69067, 19.502521));
                assert_eq!(s.fov_deg, None);
            }
            other => panic!("got {other:?}"),
        }
    }

    #[test]
    fn the_second_complete_event_of_a_start_solve_has_no_position() {
        let event = json!({"state": "complete", "lapse_ms": 2733, "route": []});
        assert_eq!(read_solve(&event), Some(SolveUpdate::CompleteWithoutPosition));
    }

    #[test]
    fn a_get_solve_result_answer_reads_the_same_way() {
        let answer = json!({"state": "complete", "ra_dec": [0.164201, 29.244796],
            "fov": [1.1987, 2.12953], "angle": 0.779999, "star_number": 817,
            "duration_ms": 2768, "focal_len": 149.809067, "image_id": 65535});
        match read_solve(&answer) {
            Some(SolveUpdate::Solved(s)) => {
                assert_eq!(s.ra_hours, 0.164201);
                assert_eq!(s.star_count, Some(817));
            }
            other => panic!("got {other:?}"),
        }
        let failed = json!({"duration_ms": 30998, "star_number": 723, "state": "fail"});
        assert_eq!(
            read_solve(&failed),
            Some(SolveUpdate::Failed {
                error: "solve failed".into(),
                code: None,
                star_count: Some(723)
            })
        );
    }

    #[test]
    fn running_failed_cancelled_and_unknown_states() {
        for state in ["start", "working", "solving"] {
            assert_eq!(
                read_solve(&json!({"state": state, "star_number": 711})),
                Some(SolveUpdate::Running),
                "{state}"
            );
        }
        assert_eq!(
            read_solve(&json!({"state": "fail", "error": "solve failed", "code": 251})),
            Some(SolveUpdate::Failed {
                error: "solve failed".into(),
                code: Some(251),
                star_count: None
            })
        );
        assert_eq!(read_solve(&json!({"state": "cancel"})), Some(SolveUpdate::Cancelled));
        assert_eq!(read_solve(&json!({"state": "idle"})), None);
        assert_eq!(read_solve(&json!({})), None);
    }

    #[test]
    fn a_position_off_the_sky_is_not_a_solution() {
        for bad in [json!([24.0, 0.0]), json!([-0.1, 0.0]), json!([1.0, 90.5]), json!([1.0]), json!("x")] {
            assert_eq!(
                read_solve(&json!({"state": "complete", "result": {"ra_dec": bad}})),
                Some(SolveUpdate::CompleteWithoutPosition),
            );
        }
    }

    #[test]
    fn the_answer_gives_right_ascension_in_degrees_and_hours() {
        let answer = solved(&Solution {
            ra_hours: 8.0,
            dec_deg: 19.5,
            fov_deg: None,
            angle_deg: None,
            focal_length_mm: None,
            star_count: None,
            duration_ms: None,
        });
        assert_eq!(answer["ra"], 120.0);
        assert_eq!(answer["raHours"], 8.0);
        assert_eq!(answer["status"], "success");
        assert_eq!(answer["solver"], "seestar");
    }
}
