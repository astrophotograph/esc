//! Commands about the plan the telescope works through by itself.

use scopinator_seestar::command::params::ViewPlan;
use scopinator_seestar::command::Command;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{client, CommandError, Ctx};

/// `schedule_set_view_plan`: replace the plan the telescope holds, and
/// start it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetViewPlan {
    pub telescope_id: String,
    /// The plan as the device takes it: `{plan_name, list: [{target_ra_dec:
    /// [ra hours, dec degrees], start_min, duration_min, ...}]}`.
    pub plan: Value,
}

pub async fn set_view_plan(ctx: &Ctx<'_>, args: SetViewPlan) -> Result<Value, CommandError> {
    let targets = args.plan.get("list").and_then(Value::as_array);
    let Some(targets) = targets.filter(|list| !list.is_empty()) else {
        return Err(CommandError::invalid_params("Plan has no targets"));
    };
    // A target without coordinates is one nobody has looked at: neither
    // the guard nor the person who made the plan knows where it points
    for (index, target) in targets.iter().enumerate() {
        if target_ra_dec(target).is_none() {
            return Err(CommandError::invalid_params(format!(
                "Invalid plan: target {} has no target_ra_dec [ra hours, dec degrees]",
                index + 1
            )));
        }
    }

    let plan: ViewPlan = serde_json::from_value(args.plan)
        .map_err(|e| CommandError::invalid_params(format!("Invalid plan: {e}")))?;

    let client = client(ctx.state, &args.telescope_id)?;
    let resp = client
        .send_command(Command::SetViewPlan(Box::new(plan)))
        .await
        .map_err(|e| CommandError::device(format!("Command failed: {e}")))?;

    let code = resp.code;
    let message = crate::telescope::view_plan_message(code);

    Ok(json!({
        "success": code == 0,
        "code": code,
        "message": message,
    }))
}

/// The coordinates of one target of a plan: RA in hours, Dec in degrees.
/// `None` unless both are there and are numbers.
pub fn target_ra_dec(target: &Value) -> Option<(f64, f64)> {
    let pair = target.get("target_ra_dec")?.as_array()?;
    match pair.as_slice() {
        [ra, dec] => Some((ra.as_f64()?, dec.as_f64()?)),
        _ => None,
    }
}
