//! Commands that start and stop a view, a stack, the frame stream, and a
//! plate solve.

use scopinator_seestar::command::params::{
    StartStackParams, StartViewParams, StopStage, StopViewParams, ViewMode,
};
use scopinator_seestar::command::{Command, ImagingCommand};
use serde::Deserialize;
use serde_json::{json, Value};

use super::motion::TelescopeOnly;
use super::{client, response_to_json, CommandError, Ctx};
use crate::events::event_names;

/// `imaging_start`: start a star view and the live frame stream.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImagingStart {
    pub telescope_id: String,
    pub target_name: Option<String>,
    /// Not sent to the telescope (the exposure and gain have their own
    /// commands); kept for the `imaging:started` event the desktop emits.
    pub exposure_ms: Option<Value>,
    /// As `exposure_ms`.
    pub gain: Option<Value>,
}

pub async fn imaging_start(ctx: &Ctx<'_>, args: ImagingStart) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;

    // Refuse to start imaging if the mount is parked — IscopeStartView on a
    // parked scope either errors or starts slewing unexpectedly.
    let view_state = client
        .send_command(Command::GetViewState)
        .await
        .ok()
        .and_then(|r| r.result)
        .and_then(|v| {
            v.get("View")
                .or_else(|| v.get("view"))
                .and_then(|view| view.get("state"))
                .and_then(|s| s.as_str())
                .map(str::to_owned)
        });
    if matches!(view_state.as_deref(), Some("Parked") | Some("Parking")) {
        return Err(CommandError::new(
            "parked",
            "Cannot start imaging: telescope is parked",
        ));
    }

    // A view that is already running (a stack, most importantly) is left
    // alone: starting a view again would end it. Only the stream is armed.
    if let Some(stage) = crate::telescope::fetch_running_view_stage(&client).await {
        if let Err(e) = client.begin_streaming().await {
            tracing::warn!(
                "imaging_start: begin_streaming failed for running view: {}",
                e
            );
        }
        return Ok(json!({ "success": true, "already_running": stage }));
    }

    let result = response_to_json(
        client
            .send_command(Command::IscopeStartView(StartViewParams {
                mode: Some(ViewMode::Star),
                target_name: args.target_name.clone(),
                target_ra_dec: None,
                target_type: None,
                lp_filter: None,
            }))
            .await,
    )?;

    // Arm the live frame stream on the imaging port (4800). In star mode the
    // scope only pushes preview frames once begin_streaming has been sent.
    if let Err(e) = client.begin_streaming().await {
        tracing::warn!(
            "imaging_start: begin_streaming failed after start view: {}",
            e
        );
    }

    ctx.events.emit(
        event_names::IMAGING_STARTED,
        json!({
            "telescope_id": args.telescope_id,
            "params": {
                "exposure_ms": args.exposure_ms,
                "gain": args.gain,
                "target_name": args.target_name,
            },
            "result": result,
        }),
    );

    Ok(result)
}

/// `imaging_stop`: stop the whole view.
pub async fn imaging_stop(ctx: &Ctx<'_>, args: TelescopeOnly) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    let result = response_to_json(
        client
            // No stage = stop the whole view. Stopping only the Stack stage
            // leaves the view working, and the scope then refuses a view plan
            // with 268.
            .send_command(Command::IscopeStopView(None))
            .await,
    )?;

    ctx.events.emit(
        event_names::IMAGING_STOPPED,
        json!({
            "telescope_id": args.telescope_id,
            "result": result,
        }),
    );

    Ok(result)
}

/// `telescope_start_recording`: arm the frame stream.
pub async fn telescope_start_recording(
    ctx: &Ctx<'_>,
    args: TelescopeOnly,
) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    client
        .begin_streaming()
        .await
        .map_err(|e| CommandError::device(e.to_string()))?;
    Ok(json!({ "success": true }))
}

/// `telescope_stop_recording`: stop the frame stream.
pub async fn telescope_stop_recording(
    ctx: &Ctx<'_>,
    args: TelescopeOnly,
) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    client
        .send_imaging(ImagingCommand::StopStreaming)
        .await
        .map_err(|e| CommandError::device(e.to_string()))?;
    Ok(json!({ "success": true }))
}

/// `telescope_plate_solve`: solve the current frame.
pub async fn telescope_plate_solve(
    ctx: &Ctx<'_>,
    args: TelescopeOnly,
) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    response_to_json(client.send_command(Command::StartSolve).await)
}

/// `telescope_start_stack`: start stacking in the running view.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartStack {
    pub telescope_id: String,
    /// `true` discards the stack so far. Absent: the telescope decides.
    pub restart: Option<bool>,
}

pub async fn telescope_start_stack(ctx: &Ctx<'_>, args: StartStack) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    let result = response_to_json(
        client
            .send_command(Command::IscopeStartStack(
                args.restart.map(|r| StartStackParams { restart: Some(r) }),
            ))
            .await,
    )?;

    ctx.events.emit(
        event_names::IMAGING_STARTED,
        json!({
            "telescope_id": args.telescope_id,
            "type": "stacking",
            "result": result,
        }),
    );

    Ok(result)
}

/// `telescope_stop_stack`: stop stacking; the view goes on.
pub async fn telescope_stop_stack(
    ctx: &Ctx<'_>,
    args: TelescopeOnly,
) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    let result = response_to_json(
        client
            .send_command(Command::IscopeStopView(Some(StopViewParams {
                stage: StopStage::Stack,
            })))
            .await,
    )?;

    ctx.events.emit(
        event_names::IMAGING_STOPPED,
        json!({
            "telescope_id": args.telescope_id,
            "type": "stacking",
            "result": result,
        }),
    );

    Ok(result)
}

/// `telescope_get_stacking_status`: how the stack is coming along.
pub async fn telescope_get_stacking_status(
    ctx: &Ctx<'_>,
    args: TelescopeOnly,
) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    response_to_json(client.send_command(Command::GetStackInfo).await)
}
