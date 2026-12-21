//! Commands for the focuser and the camera's settings.

use scopinator_seestar::command::params::{MoveFocuserParams, SettingParams};
use scopinator_seestar::command::Command;
use serde::Deserialize;
use serde_json::{json, Value};

use super::motion::TelescopeOnly;
use super::{client, response_to_json, CommandError, Ctx};
use crate::events::event_names;

/// `telescope_focus` (also `set_focus`): move the focuser to a position.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Focus {
    pub telescope_id: String,
    /// Focuser steps. Required: there is no position to default to.
    #[serde(deserialize_with = "super::whole_number")]
    pub position: i32,
}

pub async fn telescope_focus(ctx: &Ctx<'_>, args: Focus) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    let result = response_to_json(
        client
            .send_command(Command::MoveFocuser(MoveFocuserParams {
                step: args.position,
                ret_step: true,
            }))
            .await,
    )?;

    ctx.events.emit(
        event_names::COMMAND_RESPONSE,
        json!({
            "telescope_id": args.telescope_id,
            "command": "focus",
            "position": args.position,
            "result": result,
        }),
    );

    Ok(result)
}

/// The position in a `get_focuser_position` result. The telescope answers
/// with the bare number (`"result": 1517`); `{"step": 1517}` is read too.
fn focuser_step(result: &Value) -> Option<i32> {
    let step = result.as_i64().or_else(|| result.get("step")?.as_i64())?;
    i32::try_from(step).ok()
}

/// `telescope_focus_increment`: move the focuser by a number of steps.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FocusIncrement {
    pub telescope_id: String,
    #[serde(deserialize_with = "super::whole_number")]
    pub increment: i32,
}

pub async fn telescope_focus_increment(
    ctx: &Ctx<'_>,
    args: FocusIncrement,
) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;

    // Read the position, then write position + increment, one step at a
    // time for a telescope: two at once would both start from the same
    // position and one would be lost.
    let turn = ctx
        .state
        .focus_steps
        .lock()
        .entry(args.telescope_id.clone())
        .or_default()
        .clone();
    let _turn = turn.lock().await;

    let current_resp = client
        .send_command(Command::GetFocuserPosition)
        .await
        .map_err(|e| CommandError::device(format!("Failed to get focuser position: {e}")))?;
    // A position that cannot be read is not zero: moving to "0 + increment"
    // would run the focuser to the end of its travel
    let current_pos = current_resp
        .result
        .as_ref()
        .and_then(focuser_step)
        .ok_or_else(|| CommandError::device("Focuser position unknown; not moving"))?;
    let new_pos = current_pos + args.increment;

    let result = response_to_json(
        client
            .send_command(Command::MoveFocuser(MoveFocuserParams {
                step: new_pos,
                ret_step: true,
            }))
            .await,
    )?;

    ctx.events.emit(
        event_names::COMMAND_RESPONSE,
        json!({
            "telescope_id": args.telescope_id,
            "command": "focus_increment",
            "increment": args.increment,
            "result": result,
        }),
    );

    Ok(result)
}

/// `telescope_auto_focus`: start the telescope's own focus routine.
pub async fn telescope_auto_focus(
    ctx: &Ctx<'_>,
    args: TelescopeOnly,
) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    let result = response_to_json(client.start_auto_focus().await)?;

    ctx.events.emit(
        event_names::COMMAND_RESPONSE,
        json!({
            "telescope_id": args.telescope_id,
            "command": "auto_focus",
            "result": result,
        }),
    );

    Ok(result)
}

/// `telescope_get_focuser_position`: where the focuser is.
pub async fn telescope_get_focuser_position(
    ctx: &Ctx<'_>,
    args: TelescopeOnly,
) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    let resp = client.send_command(Command::GetFocuserPosition).await;
    // `position` is the number itself, whichever way the telescope gave it
    let position = resp
        .as_ref()
        .ok()
        .and_then(|r| r.result.as_ref())
        .and_then(focuser_step);
    let mut answer = response_to_json(resp)?;
    if let (Some(position), Some(answer)) = (position, answer.as_object_mut()) {
        answer.insert("position".to_string(), json!(position));
    }
    Ok(answer)
}

/// `telescope_set_gain`: the camera's gain.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetGain {
    pub telescope_id: String,
    #[serde(deserialize_with = "super::whole_number")]
    pub gain: i32,
}

pub async fn telescope_set_gain(ctx: &Ctx<'_>, args: SetGain) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    let result = response_to_json(
        client
            .send_command(Command::SetControlValue("gain".to_string(), args.gain))
            .await,
    )?;

    ctx.events.emit(
        event_names::COMMAND_RESPONSE,
        json!({
            "telescope_id": args.telescope_id,
            "command": "set_gain",
            "gain": args.gain,
            "result": result,
        }),
    );

    Ok(result)
}

/// `telescope_set_exposure`: the stacking sub-exposure, in milliseconds.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetExposure {
    pub telescope_id: String,
    #[serde(deserialize_with = "super::whole_number")]
    pub exposure_ms: i32,
}

pub async fn telescope_set_exposure(
    ctx: &Ctx<'_>,
    args: SetExposure,
) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    let result = response_to_json(
        client
            .send_command(Command::SetSetting(SettingParams {
                // `exp_ms` is an object on the wire; a bare number is refused
                // ("expected object param"). This is the stacking sub-exposure.
                exp_ms: Some(json!({ "stack_l": args.exposure_ms })),
                ..Default::default()
            }))
            .await,
    )?;

    ctx.events.emit(
        event_names::COMMAND_RESPONSE,
        json!({
            "telescope_id": args.telescope_id,
            "command": "set_exposure",
            "exposure_ms": args.exposure_ms,
            "result": result,
        }),
    );

    Ok(result)
}
