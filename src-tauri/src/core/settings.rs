//! Commands that set up the telescope: its clock and site, its settings,
//! and a reboot.

use scopinator_seestar::command::params::{SetUserLocationParams, SettingParams};
use scopinator_seestar::command::Command;
use scopinator_seestar::SeestarClient;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::motion::TelescopeOnly;
use super::{client, response_to_json, CommandError, Ctx};

/// A place on Earth. The web API has always taken `latitude` and
/// `longitude` for these as well.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Site {
    pub telescope_id: String,
    #[serde(alias = "latitude")]
    pub lat: f64,
    #[serde(alias = "longitude")]
    pub lon: f64,
}

/// `telescope_startup`: set the telescope's clock (UTC, from this
/// machine's) and its site. Returns the telescope's `pi_is_verified`.
pub async fn telescope_startup(ctx: &Ctx<'_>, args: Site) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    let verified = client
        .startup(args.lat, args.lon)
        .await
        .map_err(|e| CommandError::device(e.to_string()))?;
    Ok(json!({ "success": true, "verified": verified }))
}

/// `set_scope_location`: the telescope's observing site.
pub async fn set_scope_location(ctx: &Ctx<'_>, args: Site) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    response_to_json(
        client
            .send_command(Command::SetUserLocation(SetUserLocationParams {
                lat: args.lat,
                lon: args.lon,
                force: true,
            }))
            .await,
    )
}

/// `telescope_reboot`: restart the telescope.
pub async fn telescope_reboot(ctx: &Ctx<'_>, args: TelescopeOnly) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    response_to_json(client.send_command(Command::PiReboot).await)
}

/// Full scope settings payload returned to the frontend.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeSettingsPayload {
    // Imaging
    pub stack_exposure_ms: Option<i64>,
    pub continuous_exposure_ms: Option<i64>,
    pub lp_filter_enabled: Option<bool>,
    pub frame_calib: Option<bool>,
    pub auto_3ppa_calib: Option<bool>,
    pub stack_cont_capt: Option<bool>,
    pub stack_drizzle2x: Option<bool>,
    pub dark_mode: Option<bool>,
    pub expert_mode: Option<bool>,
    // Dithering
    pub dither_enabled: Option<bool>,
    pub dither_pixels: Option<i64>,
    pub dither_frequency: Option<i64>,
    // Frame saving
    pub save_good_frames: Option<bool>,
    pub save_all_frames: Option<bool>,
    // Stack settings
    pub light_duration_min: Option<i64>,
    pub stack_capt_type: Option<String>,
    pub stack_capt_num: Option<i64>,
    pub stack_brightness: Option<f64>,
    pub stack_contrast: Option<f64>,
    pub stack_saturation: Option<f64>,
    pub stack_dbe_enable: Option<bool>,
    // Focus / environment
    pub focal_pos: Option<i64>,
    pub dew_heater_enabled: Option<bool>,
    pub auto_power_off: Option<bool>,
    // Plan settings
    pub plan_target_af: Option<bool>,
    pub viewplan_gohome: Option<bool>,
}

/// Scope settings the frontend wants to write back.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeSettingsUpdate {
    pub stack_exposure_ms: Option<i64>,
    pub continuous_exposure_ms: Option<i64>,
    pub lp_filter_enabled: Option<bool>,
    pub frame_calib: Option<bool>,
    pub auto_3ppa_calib: Option<bool>,
    pub stack_cont_capt: Option<bool>,
    pub stack_drizzle2x: Option<bool>,
    pub dark_mode: Option<bool>,
    pub expert_mode: Option<bool>,
    pub dither_enabled: Option<bool>,
    pub dither_pixels: Option<i64>,
    pub dither_frequency: Option<i64>,
    pub save_good_frames: Option<bool>,
    pub save_all_frames: Option<bool>,
    pub light_duration_min: Option<i64>,
    pub stack_capt_type: Option<String>,
    pub stack_capt_num: Option<i64>,
    pub stack_brightness: Option<f64>,
    pub stack_contrast: Option<f64>,
    pub stack_saturation: Option<f64>,
    pub stack_dbe_enable: Option<bool>,
    pub focal_pos: Option<i64>,
    pub dew_heater_enabled: Option<bool>,
    pub auto_power_off: Option<bool>,
    pub plan_target_af: Option<bool>,
    pub viewplan_gohome: Option<bool>,
}

/// Helper: extract a bool from a JSON value (handles 0/1 integers as well).
fn as_bool(v: &serde_json::Value) -> Option<bool> {
    if let Some(b) = v.as_bool() {
        return Some(b);
    }
    if let Some(n) = v.as_i64() {
        return Some(n != 0);
    }
    None
}

/// `get_scope_settings`: the telescope's settings, as the settings panel
/// shows them (a [`ScopeSettingsPayload`]).
pub async fn get_scope_settings(ctx: &Ctx<'_>, args: TelescopeOnly) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    let settings = read_scope_settings(&client)
        .await
        .map_err(CommandError::device)?;
    serde_json::to_value(settings).map_err(|e| CommandError::device(e.to_string()))
}

async fn read_scope_settings(client: &SeestarClient) -> Result<ScopeSettingsPayload, String> {
    // Fetch primary settings
    let resp = client
        .send_command(Command::GetSetting)
        .await
        .map_err(|e| format!("get_setting failed: {e}"))?;
    if !resp.is_success() {
        return Err(resp
            .error
            .unwrap_or_else(|| "get_setting command failed".to_string()));
    }
    let s = resp.result.unwrap_or_default();

    // Stack settings live under `stack` in `get_setting`. There is no
    // `get_stack_setting` method: an S50 (fw 6.70) and an S30 (fw 9.75) both
    // answer it with 103 "method not found".
    let stack_obj = s
        .get("stack")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();

    let get_stack_field = |key: &str| -> Option<&serde_json::Value> { stack_obj.get(key) };

    // Continuous capture: firmware stores it in multiple places
    let stack_cont_capt = s
        .get("stack")
        .and_then(|v| v.get("cont_capt"))
        .or_else(|| s.get("stack_cont_capt"))
        .or_else(|| s.get("cont_capt"))
        .and_then(as_bool);

    // plan_target_af: try both top-level and nested
    let plan_target_af = s
        .get("plan_target_af")
        .or_else(|| s.get("plan").and_then(|p| p.get("target_af")))
        .and_then(as_bool);

    // viewplan_gohome: try several variants
    let viewplan_gohome = s
        .get("viewplan_gohome")
        .or_else(|| s.get("viewplan_go_home"))
        .or_else(|| s.get("viewplan").and_then(|p| p.get("go_home")))
        .and_then(as_bool);

    Ok(ScopeSettingsPayload {
        // Imaging
        stack_exposure_ms: s
            .get("exp_ms")
            .and_then(|v| v.get("stack_l"))
            .and_then(|v| v.as_i64()),
        continuous_exposure_ms: s
            .get("exp_ms")
            .and_then(|v| v.get("continuous"))
            .and_then(|v| v.as_i64()),
        lp_filter_enabled: s.get("stack_lenhance").and_then(as_bool),
        frame_calib: s.get("frame_calib").and_then(as_bool),
        auto_3ppa_calib: s.get("auto_3ppa_calib").and_then(as_bool),
        stack_cont_capt,
        stack_drizzle2x: s
            .get("stack")
            .and_then(|v| v.get("drizzle2x"))
            .and_then(as_bool),
        dark_mode: s.get("dark_mode").and_then(as_bool),
        expert_mode: s.get("expert_mode").and_then(as_bool),
        // Dithering
        dither_enabled: s
            .get("stack_dither")
            .and_then(|v| v.get("enable"))
            .and_then(as_bool),
        dither_pixels: s
            .get("stack_dither")
            .and_then(|v| v.get("pix"))
            .and_then(|v| v.as_i64()),
        dither_frequency: s
            .get("stack_dither")
            .and_then(|v| v.get("interval"))
            .and_then(|v| v.as_i64()),
        // Frame saving — from stack.* in get_setting
        save_good_frames: get_stack_field("save_discrete_ok_frame")
            .or_else(|| s.get("save_discrete_ok_frame"))
            .and_then(as_bool),
        save_all_frames: get_stack_field("save_discrete_frame")
            .or_else(|| s.get("save_discrete_frame"))
            .and_then(as_bool),
        // Stack settings
        light_duration_min: get_stack_field("light_duration_min")
            .or_else(|| s.get("stack").and_then(|v| v.get("light_duration_min")))
            .and_then(|v| v.as_i64()),
        stack_capt_type: get_stack_field("capt_type")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        stack_capt_num: get_stack_field("capt_num").and_then(|v| v.as_i64()),
        stack_brightness: get_stack_field("brightness").and_then(|v| v.as_f64()),
        stack_contrast: get_stack_field("contrast").and_then(|v| v.as_f64()),
        stack_saturation: get_stack_field("saturation").and_then(|v| v.as_f64()),
        stack_dbe_enable: get_stack_field("dbe_enable").and_then(as_bool),
        // Focus / environment
        focal_pos: s.get("focal_pos").and_then(|v| v.as_i64()),
        dew_heater_enabled: s.get("heater_enable").and_then(as_bool),
        auto_power_off: s.get("auto_power_off").and_then(as_bool),
        // Plan
        plan_target_af,
        viewplan_gohome,
    })
}

/// `set_scope_settings`: write settings back. Only the ones given are sent.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetScopeSettings {
    pub telescope_id: String,
    pub settings: ScopeSettingsUpdate,
}

pub async fn set_scope_settings(
    ctx: &Ctx<'_>,
    args: SetScopeSettings,
) -> Result<Value, CommandError> {
    let client = client(ctx.state, &args.telescope_id)?;
    let settings = args.settings;

    // ── Main set_setting call ─────────────────────────────────────────────────
    let exp_ms = match (settings.stack_exposure_ms, settings.continuous_exposure_ms) {
        (None, None) => None,
        (stack, cont) => {
            let mut m = serde_json::Map::new();
            if let Some(v) = stack {
                m.insert("stack_l".into(), serde_json::json!(v));
            }
            if let Some(v) = cont {
                m.insert("continuous".into(), serde_json::json!(v));
            }
            Some(serde_json::Value::Object(m))
        }
    };

    let stack_dither = match (
        settings.dither_enabled,
        settings.dither_pixels,
        settings.dither_frequency,
    ) {
        (None, None, None) => None,
        (en, pix, freq) => {
            let mut m = serde_json::Map::new();
            if let Some(v) = en {
                m.insert("enable".into(), serde_json::json!(v));
            }
            if let Some(v) = pix {
                m.insert("pix".into(), serde_json::json!(v));
            }
            if let Some(v) = freq {
                m.insert("interval".into(), serde_json::json!(v));
            }
            Some(serde_json::Value::Object(m))
        }
    };

    // Build the nested `stack` object. Every stack setting goes through
    // `set_setting {"stack": {...}}`; the firmware has no `set_stack_setting`
    // (103 on an S50 fw 6.70 and an S30 fw 9.75).
    let stack_obj = {
        let mut m = serde_json::Map::new();
        if let Some(v) = settings.stack_cont_capt {
            m.insert("cont_capt".into(), serde_json::json!(v));
        }
        if let Some(v) = settings.stack_drizzle2x {
            m.insert("drizzle2x".into(), serde_json::json!(v));
        }
        if let Some(v) = settings.save_good_frames {
            m.insert("save_discrete_ok_frame".into(), serde_json::json!(v));
        }
        if let Some(v) = settings.save_all_frames {
            m.insert("save_discrete_frame".into(), serde_json::json!(v));
        }
        if let Some(v) = settings.light_duration_min {
            m.insert("light_duration_min".into(), serde_json::json!(v));
        }
        if let Some(v) = settings.stack_capt_type {
            m.insert("capt_type".into(), serde_json::json!(v));
        }
        if let Some(v) = settings.stack_capt_num {
            m.insert("capt_num".into(), serde_json::json!(v));
        }
        if let Some(v) = settings.stack_brightness {
            m.insert("brightness".into(), serde_json::json!(v));
        }
        if let Some(v) = settings.stack_contrast {
            m.insert("contrast".into(), serde_json::json!(v));
        }
        if let Some(v) = settings.stack_saturation {
            m.insert("saturation".into(), serde_json::json!(v));
        }
        if let Some(v) = settings.stack_dbe_enable {
            m.insert("dbe_enable".into(), serde_json::json!(v));
        }
        if m.is_empty() {
            None
        } else {
            Some(serde_json::Value::Object(m))
        }
    };

    // dark_mode must be sent as integer 0/1 per ZWO firmware quirk
    let dark_mode = settings
        .dark_mode
        .map(|b| serde_json::json!(if b { 1 } else { 0 }));

    let main_params = SettingParams {
        exp_ms,
        stack_dither,
        stack_lenhance: settings.lp_filter_enabled,
        auto_3ppa_calib: settings.auto_3ppa_calib,
        frame_calib: settings.frame_calib,
        focal_pos: settings.focal_pos,
        auto_power_off: settings.auto_power_off,
        dark_mode,
        stack: stack_obj,
        expert_mode: settings.expert_mode,
        plan_target_af: settings.plan_target_af,
        viewplan_gohome: settings.viewplan_gohome,
        ..Default::default()
    };

    let result = response_to_json(client.send_command(Command::SetSetting(main_params)).await)?;

    // ── Dew heater via pi_output_set2 ────────────────────────────────────────
    if let Some(heater_on) = settings.dew_heater_enabled {
        let heater_params = serde_json::json!({
            "heater": { "state": heater_on, "value": if heater_on { 90 } else { 0 } }
        });
        if let Err(e) = client
            .send_command(Command::PiOutputSet2(heater_params))
            .await
        {
            tracing::warn!("pi_output_set2 (heater) failed: {}", e);
        }
    }

    Ok(result)
}
