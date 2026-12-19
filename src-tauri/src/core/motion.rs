//! Commands that move the mount.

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
