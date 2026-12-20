//! Commands that move the mount.

use scopinator_seestar::command::params::{Direction, SpeedMoveParams, StopStage, StopViewParams};
use scopinator_seestar::command::Command;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{client, response_to_json, CommandError, Ctx};
use crate::events::event_names;

/// `goto_target`: slew to a position and start viewing it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GotoTarget {
    pub telescope_id: String,
    #[serde(default = "unknown_target")]
    pub target_name: String,
    /// Right ascension, hours. Required: a missing coordinate is never
    /// defaulted, because the default would be a slew to RA 0h / Dec 0°.
    pub ra: f64,
    /// Declination, degrees. Required, as `ra` is.
    pub dec: f64,
}

fn unknown_target() -> String {
    "Unknown".to_string()
}

pub async fn goto_target(ctx: &Ctx<'_>, args: GotoTarget) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    // scopinator 0.6.0: a goto is `iscope_start_view` in star mode; RA is in hours.
    let result = response_to_json(client.goto(&args.target_name, args.ra, args.dec).await)?;

    ctx.events.emit(
        event_names::COMMAND_RESPONSE,
        json!({
            "telescope_id": args.telescope_id,
            "command": "goto",
            "params": {
                "target_name": args.target_name,
                "ra": args.ra,
                "dec": args.dec,
            },
            "result": result,
        }),
    );

    Ok(result)
}

/// The parameters of a command that needs only to know which telescope.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelescopeOnly {
    pub telescope_id: String,
}

/// Tell the desktop window a command was answered: `command:response`
/// without parameters.
fn emit_response(ctx: &Ctx<'_>, telescope_id: &str, command: &str, result: &Value) {
    ctx.events.emit(
        event_names::COMMAND_RESPONSE,
        json!({
            "telescope_id": telescope_id,
            "command": command,
            "result": result,
        }),
    );
}

/// `park_telescope`: fold the arm.
pub async fn park_telescope(ctx: &Ctx<'_>, args: TelescopeOnly) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    let result = response_to_json(client.send_command(Command::ScopePark).await)?;
    emit_response(ctx, &args.telescope_id, "park", &result);
    Ok(result)
}

/// `telescope_move`: jog the mount in a direction for a while.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelescopeMove {
    pub telescope_id: String,
    /// "n", "s", "e", "w", or a diagonal: "ne", "nw", "se", "sw".
    pub direction: String,
    /// Fraction of full speed. 1.0 when absent.
    pub speed: Option<f32>,
    /// Seconds. 5.0 when absent.
    pub duration_sec: Option<f32>,
}

pub async fn telescope_move(ctx: &Ctx<'_>, args: TelescopeMove) -> Result<Value, CommandError> {
    // Neither number is limited here: that is the guard's job
    let speed = args.speed.unwrap_or(1.0);
    let duration = args.duration_sec.unwrap_or(5.0);
    let percent = (speed * 100.0) as i32;
    let dur_sec = duration as i32;

    let client = client(ctx.state, &args.telescope_id)?;
    // Cardinal jogs use scopinator's verified EQ-mode Direction→angle mapping
    // (W=0, N=90, E=180, S=270). Diagonals — which the current UI doesn't emit —
    // fall back to the interpolated heading consistent with that mapping.
    let resp = match args.direction.as_str() {
        "n" => client.jog(Direction::North, 1, percent, dur_sec).await,
        "s" => client.jog(Direction::South, 1, percent, dur_sec).await,
        "e" => client.jog(Direction::East, 1, percent, dur_sec).await,
        "w" => client.jog(Direction::West, 1, percent, dur_sec).await,
        diag => {
            let angle = match diag {
                "nw" => 45,
                "ne" => 135,
                "se" => 225,
                "sw" => 315,
                _ => {
                    return Err(CommandError::invalid_params(format!(
                        "Unknown direction: {}",
                        args.direction
                    )))
                }
            };
            client
                .send_command(Command::ScopeSpeedMove(SpeedMoveParams {
                    angle,
                    level: 1,
                    dur_sec,
                    percent,
                }))
                .await
        }
    };
    let result = response_to_json(resp)?;

    ctx.events.emit(
        event_names::COMMAND_RESPONSE,
        json!({
            "telescope_id": args.telescope_id,
            "command": "move",
            "params": {
                "direction": args.direction,
                "speed": args.speed,
                "duration_sec": args.duration_sec,
            },
            "result": result,
        }),
    );

    Ok(result)
}

/// `telescope_stop_move`: stop a jog.
pub async fn telescope_stop_move(
    ctx: &Ctx<'_>,
    args: TelescopeOnly,
) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    let result = response_to_json(client.stop_jog().await)?;
    emit_response(ctx, &args.telescope_id, "stop_move", &result);
    Ok(result)
}

/// `telescope_stop_goto`: stop a slew that is under way.
pub async fn telescope_stop_goto(
    ctx: &Ctx<'_>,
    args: TelescopeOnly,
) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    let result = response_to_json(
        client
            .send_command(Command::IscopeStopView(Some(StopViewParams {
                stage: StopStage::AutoGoto,
            })))
            .await,
    )?;
    emit_response(ctx, &args.telescope_id, "stop_goto", &result);
    Ok(result)
}

/// `telescope_move_to_horizon`: the stow position.
pub async fn telescope_move_to_horizon(
    ctx: &Ctx<'_>,
    args: TelescopeOnly,
) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    response_to_json(client.send_command(Command::ScopeMoveToHorizon).await)
}

/// `telescope_set_mount_mode`: equatorial or alt-az. The scope takes this as
/// a park with a mode, so it parks the mount as a side effect.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetMountMode {
    pub telescope_id: String,
    pub eq_mode: bool,
}

pub async fn telescope_set_mount_mode(
    ctx: &Ctx<'_>,
    args: SetMountMode,
) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    response_to_json(
        client
            .send_command(Command::ScopeParkMode(args.eq_mode))
            .await,
    )
}
