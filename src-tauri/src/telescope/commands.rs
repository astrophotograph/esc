use crate::database::Database;
use crate::events::{emit_event, event_names};
use crate::state::AppState;
use scopinator_seestar::SeestarClient;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

/// Get the native SeestarClient for a connected telescope.
fn get_client(
    state: &AppState,
    telescope_id: &str,
) -> Result<std::sync::Arc<SeestarClient>, String> {
    let telescopes = state.telescopes.read();
    let telescope = telescopes
        .get(telescope_id)
        .ok_or_else(|| format!("Telescope {} not found", telescope_id))?;
    if !matches!(telescope.status, crate::state::ConnectionStatus::Connected) {
        return Err("Telescope not connected".to_string());
    }
    telescope
        .client
        .clone()
        .ok_or_else(|| "No native client available".to_string())
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TelescopeConfig {
    pub id: String,
    pub host: String,
    pub port: u16,
    pub protocol: Option<String>, // "seestar" or "alpaca", defaults to "seestar"
    pub name: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct GotoParams {
    pub target_name: String,
    pub ra: f64,
    pub dec: f64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ImagingParams {
    pub exposure_ms: i32,
    pub gain: i32,
    pub target_name: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct MoveParams {
    pub direction: String,         // "n", "s", "e", "w", "ne", "nw", "se", "sw"
    pub speed: Option<f32>,        // Speed multiplier (0.0-1.0)
    pub duration_sec: Option<f32>, // Duration of movement
}

#[derive(Debug, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct FocusParams {
    pub position: Option<i32>,  // Absolute position
    pub increment: Option<i32>, // Relative increment
}

/// Add a telescope manually by host and port
#[tauri::command]
pub async fn add_telescope(
    app: AppHandle,
    state: State<'_, AppState>,
    db: State<'_, Database>,
    config: TelescopeConfig,
) -> Result<String, String> {
    let protocol = config.protocol.clone().unwrap_or_else(|| "seestar".to_string());
    tracing::info!("Adding telescope: {}:{} (protocol: {})", config.host, config.port, protocol);

    // Create telescope entry in database
    // Manually added telescopes have last_seen = None so they won't be auto-removed
    let telescope = crate::database::models::Telescope {
        id: config.id.clone(),
        host: config.host.clone(),
        port: config.port,
        protocol: Some(protocol.clone()),
        serial_number: None,
        product_model: None,
        name: config.name.clone(),
        location: None,
        discovery_method: Some("manual".to_string()),
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        last_seen: None, // Manual telescopes are never auto-removed
    };

    db.save_telescope(&telescope)
        .map_err(|e| format!("Failed to save telescope: {}", e))?;

    // Add to state
    let telescope_name = config
        .name
        .clone()
        .unwrap_or_else(|| format!("{}:{}", config.host, config.port));
    {
        let mut telescopes = state.telescopes.write();
        telescopes.insert(
            config.id.clone(),
            crate::state::TelescopeConnection {
                id: config.id.clone(),
                host: config.host.clone(),
                port: config.port,
                protocol: protocol.clone(),
                name: telescope_name,
                status: crate::state::ConnectionStatus::Disconnected,
                client: None,
            },
        );
    }

    // Emit discovery event
    emit_event(
        &app,
        event_names::TELESCOPE_DISCOVERED,
        serde_json::json!({
            "id": config.id,
            "host": config.host,
            "port": config.port,
            "protocol": protocol,
            "name": config.name,
        }),
    )?;

    Ok(config.id)
}

/// Connect to a telescope
#[tauri::command]
pub async fn connect_telescope(
    app: AppHandle,
    state: State<'_, AppState>,
    telescope_id: String,
    host: Option<String>,
    port: Option<u16>,
    protocol: Option<String>,
) -> Result<String, String> {
    tracing::info!("connect_telescope: starting for telescope_id={}", telescope_id);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::TauriEvents(app),
    };
    let result = crate::core::dispatch(
        &ctx,
        "connect_telescope",
        serde_json::json!({ "telescopeId": telescope_id, "host": host, "port": port, "protocol": protocol }),
    )
    .await?;

    Ok(serde_json::to_string(&result).unwrap())
}

/// Disconnect from a telescope
#[tauri::command]
pub async fn disconnect_telescope(
    app: AppHandle,
    state: State<'_, AppState>,
    telescope_id: String,
) -> Result<String, String> {
    tracing::info!("Disconnecting from telescope: {}", telescope_id);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::TauriEvents(app),
    };
    let result = crate::core::dispatch(
        &ctx,
        "disconnect_telescope",
        serde_json::json!({ "telescopeId": telescope_id }),
    )
    .await?;

    Ok(serde_json::to_string(&result).unwrap())
}

/// Send GOTO command to telescope
#[tauri::command]
pub async fn goto_target(
    app: AppHandle,
    state: State<'_, AppState>,
    telescope_id: String,
    params: GotoParams,
    // `true` says a solar filter is fitted: the guard's Sun rule needs it
    // for a goto near the Sun
    confirmed_solar: Option<bool>,
) -> Result<String, String> {
    tracing::info!(
        "GOTO command for telescope {}: {} (RA: {}h, Dec: {}°)",
        telescope_id,
        params.target_name,
        params.ra,
        params.dec
    );

    // The command itself lives in the core, shared with the web server
    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::TauriEvents(app),
    };
    let result = crate::core::dispatch(
        &ctx,
        "goto_target",
        serde_json::json!({
            "telescopeId": telescope_id,
            "params": params,
            "confirmedSolar": confirmed_solar.unwrap_or(false),
        }),
    )
    .await?;

    Ok(serde_json::to_string(&result).unwrap())
}

/// Park the telescope
#[tauri::command]
pub async fn park_telescope(
    app: AppHandle,
    state: State<'_, AppState>,
    telescope_id: String,
) -> Result<String, String> {
    tracing::info!("Park command for telescope {}", telescope_id);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::TauriEvents(app),
    };
    let result = crate::core::dispatch(
        &ctx,
        "park_telescope",
        serde_json::json!({ "telescopeId": telescope_id }),
    )
    .await?;

    Ok(serde_json::to_string(&result).unwrap())
}

/// Get list of all telescopes
#[tauri::command]
pub async fn get_telescopes(db: State<'_, Database>) -> Result<String, String> {
    let telescopes = db
        .get_telescopes()
        .map_err(|e| format!("Failed to get telescopes: {}", e))?;

    Ok(serde_json::to_string(&telescopes).unwrap())
}

/// Remove a telescope
#[tauri::command]
pub async fn remove_telescope(
    state: State<'_, AppState>,
    db: State<'_, Database>,
    telescope_id: String,
) -> Result<(), String> {
    tracing::info!("Removing telescope: {}", telescope_id);

    // Remove from database
    db.delete_telescope(&telescope_id)
        .map_err(|e| format!("Failed to delete telescope: {}", e))?;

    // Remove from state
    {
        let mut telescopes = state.telescopes.write();
        telescopes.remove(&telescope_id);
    }

    Ok(())
}

/// Move telescope in a direction
#[tauri::command]
pub async fn telescope_move(
    app: AppHandle,
    state: State<'_, AppState>,
    telescope_id: String,
    params: MoveParams,
) -> Result<String, String> {
    tracing::info!(
        "Move command for telescope {}: direction={}, speed={:?}",
        telescope_id,
        params.direction,
        params.speed
    );

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::TauriEvents(app),
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_move",
        serde_json::json!({ "telescopeId": telescope_id, "params": params }),
    )
    .await?;

    Ok(serde_json::to_string(&result).unwrap())
}

/// Stop telescope movement
#[tauri::command]
pub async fn telescope_stop_move(
    app: AppHandle,
    state: State<'_, AppState>,
    telescope_id: String,
) -> Result<String, String> {
    tracing::info!("Stop move command for telescope {}", telescope_id);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::TauriEvents(app),
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_stop_move",
        serde_json::json!({ "telescopeId": telescope_id }),
    )
    .await?;

    Ok(serde_json::to_string(&result).unwrap())
}

/// Set focus position
#[tauri::command]
pub async fn telescope_focus(
    app: AppHandle,
    state: State<'_, AppState>,
    telescope_id: String,
    position: i32,
) -> Result<String, String> {
    tracing::info!(
        "Focus command for telescope {}: position={}",
        telescope_id,
        position
    );

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::TauriEvents(app),
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_focus",
        serde_json::json!({ "telescopeId": telescope_id, "position": position }),
    )
    .await?;

    Ok(serde_json::to_string(&result).unwrap())
}

/// Adjust focus by increment
#[tauri::command]
pub async fn telescope_focus_increment(
    app: AppHandle,
    state: State<'_, AppState>,
    telescope_id: String,
    increment: i32,
) -> Result<String, String> {
    tracing::info!(
        "Focus increment command for telescope {}: increment={}",
        telescope_id,
        increment
    );

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::TauriEvents(app),
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_focus_increment",
        serde_json::json!({ "telescopeId": telescope_id, "increment": increment }),
    )
    .await?;

    Ok(serde_json::to_string(&result).unwrap())
}

/// Start auto-focus routine
#[tauri::command]
pub async fn telescope_auto_focus(
    app: AppHandle,
    state: State<'_, AppState>,
    telescope_id: String,
) -> Result<String, String> {
    tracing::info!("Auto-focus command for telescope {}", telescope_id);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::TauriEvents(app),
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_auto_focus",
        serde_json::json!({ "telescopeId": telescope_id }),
    )
    .await?;

    Ok(serde_json::to_string(&result).unwrap())
}

/// Send the startup sequence: set the scope clock (UTC, from system time) and
/// observing location. Returns the scope's `pi_is_verified` status.
#[tauri::command]
pub async fn telescope_startup(
    state: State<'_, AppState>,
    telescope_id: String,
    lat: f64,
    lon: f64,
) -> Result<serde_json::Value, String> {
    tracing::info!(
        "Startup (time+location) for telescope {}: lat={}, lon={}",
        telescope_id, lat, lon
    );

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::NoEvents,
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_startup",
        serde_json::json!({ "telescopeId": telescope_id, "lat": lat, "lon": lon }),
    )
    .await?;

    Ok(result)
}

/// Start imaging session
#[tauri::command]
pub async fn imaging_start(
    app: AppHandle,
    state: State<'_, AppState>,
    telescope_id: String,
    params: ImagingParams,
) -> Result<String, String> {
    tracing::info!(
        "Start imaging for telescope {}: exposure={}ms, gain={}",
        telescope_id,
        params.exposure_ms,
        params.gain
    );

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::TauriEvents(app),
    };
    let result = crate::core::dispatch(
        &ctx,
        "imaging_start",
        serde_json::json!({ "telescopeId": telescope_id, "params": params }),
    )
    .await?;

    Ok(serde_json::to_string(&result).unwrap())
}

/// Stop imaging session
#[tauri::command]
pub async fn imaging_stop(
    app: AppHandle,
    state: State<'_, AppState>,
    telescope_id: String,
) -> Result<String, String> {
    tracing::info!("Stop imaging for telescope {}", telescope_id);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::TauriEvents(app),
    };
    let result = crate::core::dispatch(
        &ctx,
        "imaging_stop",
        serde_json::json!({ "telescopeId": telescope_id }),
    )
    .await?;

    Ok(serde_json::to_string(&result).unwrap())
}

/// Set camera gain
#[tauri::command]
pub async fn telescope_set_gain(
    app: AppHandle,
    state: State<'_, AppState>,
    telescope_id: String,
    gain: i32,
) -> Result<String, String> {
    tracing::info!("Set gain for telescope {}: gain={}", telescope_id, gain);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::TauriEvents(app),
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_set_gain",
        serde_json::json!({ "telescopeId": telescope_id, "gain": gain }),
    )
    .await?;

    Ok(serde_json::to_string(&result).unwrap())
}

/// Set exposure time
#[tauri::command]
pub async fn telescope_set_exposure(
    app: AppHandle,
    state: State<'_, AppState>,
    telescope_id: String,
    exposure_ms: i32,
) -> Result<String, String> {
    tracing::info!(
        "Set exposure for telescope {}: exposure={}ms",
        telescope_id,
        exposure_ms
    );

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::TauriEvents(app),
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_set_exposure",
        serde_json::json!({ "telescopeId": telescope_id, "exposureMs": exposure_ms }),
    )
    .await?;

    Ok(serde_json::to_string(&result).unwrap())
}

/// Stop GOTO operation
#[tauri::command]
pub async fn telescope_stop_goto(
    app: AppHandle,
    state: State<'_, AppState>,
    telescope_id: String,
) -> Result<String, String> {
    tracing::info!("Stop GOTO for telescope {}", telescope_id);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::TauriEvents(app),
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_stop_goto",
        serde_json::json!({ "telescopeId": telescope_id }),
    )
    .await?;

    Ok(serde_json::to_string(&result).unwrap())
}

/// Get focuser position
#[tauri::command]
pub async fn telescope_get_focuser_position(
    state: State<'_, AppState>,
    telescope_id: String,
) -> Result<String, String> {
    tracing::info!("Get focuser position for telescope {}", telescope_id);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::NoEvents,
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_get_focuser_position",
        serde_json::json!({ "telescopeId": telescope_id }),
    )
    .await?;

    Ok(serde_json::to_string(&result).unwrap())
}

/// Start recording video
#[tauri::command]
pub async fn telescope_start_recording(
    state: State<'_, AppState>,
    telescope_id: String,
) -> Result<serde_json::Value, String> {
    tracing::info!("Start recording for telescope {}", telescope_id);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::NoEvents,
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_start_recording",
        serde_json::json!({ "telescopeId": telescope_id }),
    )
    .await?;

    Ok(result)
}

/// Stop recording video
#[tauri::command]
pub async fn telescope_stop_recording(
    state: State<'_, AppState>,
    telescope_id: String,
) -> Result<serde_json::Value, String> {
    tracing::info!("Stop recording for telescope {}", telescope_id);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::NoEvents,
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_stop_recording",
        serde_json::json!({ "telescopeId": telescope_id }),
    )
    .await?;

    Ok(result)
}

/// Solve the current frame with the telescope's solver and wait for the
/// position.
#[tauri::command]
pub async fn telescope_solve(
    state: State<'_, AppState>,
    telescope_id: String,
    timeout_secs: Option<u64>,
) -> Result<serde_json::Value, String> {
    tracing::info!("Solve and wait for telescope {}", telescope_id);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::NoEvents,
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_solve",
        serde_json::json!({ "telescopeId": telescope_id, "timeoutSecs": timeout_secs }),
    )
    .await?;

    Ok(result)
}

/// Tell the mount it is pointing at this position (hours, degrees).
#[tauri::command]
pub async fn telescope_sync(
    state: State<'_, AppState>,
    telescope_id: String,
    ra: f64,
    dec: f64,
) -> Result<serde_json::Value, String> {
    tracing::info!("Sync telescope {} to RA {} h, Dec {}", telescope_id, ra, dec);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::NoEvents,
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_sync",
        serde_json::json!({ "telescopeId": telescope_id, "ra": ra, "dec": dec }),
    )
    .await?;

    Ok(result)
}

/// Run plate solving on current image
#[tauri::command]
pub async fn telescope_plate_solve(
    state: State<'_, AppState>,
    telescope_id: String,
) -> Result<serde_json::Value, String> {
    tracing::info!("Plate solve for telescope {}", telescope_id);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::NoEvents,
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_plate_solve",
        serde_json::json!({ "telescopeId": telescope_id }),
    )
    .await?;

    Ok(result)
}

/// Reboot telescope system
#[tauri::command]
pub async fn telescope_reboot(
    state: State<'_, AppState>,
    telescope_id: String,
) -> Result<serde_json::Value, String> {
    tracing::info!("Reboot telescope {}", telescope_id);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::NoEvents,
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_reboot",
        serde_json::json!({ "telescopeId": telescope_id }),
    )
    .await?;

    Ok(result)
}

/// Start stacking
#[tauri::command]
pub async fn telescope_start_stack(
    app: AppHandle,
    state: State<'_, AppState>,
    telescope_id: String,
    restart: Option<bool>,
) -> Result<serde_json::Value, String> {
    tracing::info!("Start stacking for telescope {}", telescope_id);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::TauriEvents(app),
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_start_stack",
        serde_json::json!({ "telescopeId": telescope_id, "restart": restart }),
    )
    .await?;

    Ok(result)
}

/// Stop stacking
#[tauri::command]
pub async fn telescope_stop_stack(
    app: AppHandle,
    state: State<'_, AppState>,
    telescope_id: String,
) -> Result<serde_json::Value, String> {
    tracing::info!("Stop stacking for telescope {}", telescope_id);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::TauriEvents(app),
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_stop_stack",
        serde_json::json!({ "telescopeId": telescope_id }),
    )
    .await?;

    Ok(result)
}

/// Get stacking status
#[tauri::command]
pub async fn telescope_get_stacking_status(
    state: State<'_, AppState>,
    telescope_id: String,
) -> Result<serde_json::Value, String> {

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::NoEvents,
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_get_stacking_status",
        serde_json::json!({ "telescopeId": telescope_id }),
    )
    .await?;

    Ok(result)
}

/// Save the stacked image (or, when nothing is stacked, the current preview
/// frame) to a file. PNG and JPEG are stretched for viewing; FITS holds the
/// telescope's linear 16-bit data.
///
/// `file_path` supplies the file name. An absolute path is used as given
/// (its directory must exist); a bare name goes to `Pictures/ESC` (created on
/// demand), or the home directory when there is no Pictures folder.
#[tauri::command]
pub async fn telescope_save_image(
    state: State<'_, AppState>,
    telescope_id: String,
    file_path: String,
    format: Option<String>,
) -> Result<serde_json::Value, String> {
    use crate::imaging::save::{fetch_and_encode, safe_file_name, SaveFormat};

    let requested = std::path::Path::new(&file_path);
    let format = match format.as_deref() {
        Some(name) => SaveFormat::parse(name)?,
        None => SaveFormat::parse(
            requested.extension().and_then(|e| e.to_str()).unwrap_or("png"),
        )?,
    };
    let dir = match requested.parent() {
        Some(parent) if requested.is_absolute() => parent.to_path_buf(),
        _ => dirs::picture_dir()
            .map(|p| p.join("ESC"))
            .or_else(dirs::home_dir)
            .ok_or_else(|| "No Pictures or home directory to save into".to_string())?,
    };
    let path = dir.join(safe_file_name(&file_path, format));
    tracing::info!("Save image for telescope {} to {:?}", telescope_id, path);

    let client = get_client(&state, &telescope_id)?;
    let image = match fetch_and_encode(&client, format).await {
        Ok(image) => image,
        Err(e) => return Ok(serde_json::json!({ "success": false, "error": e })),
    };
    if !requested.is_absolute() {
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    }
    tokio::fs::write(&path, &image.bytes)
        .await
        .map_err(|e| format!("Could not write {}: {e}", path.display()))?;

    Ok(serde_json::json!({
        "success": true,
        "path": path.to_string_lossy(),
        "source": image.source,
        "width": image.width,
        "height": image.height,
        "bytes": image.bytes.len(),
    }))
}

pub use crate::core::settings::{ScopeSettingsPayload, ScopeSettingsUpdate};

/// Read all live scope settings from the telescope.
/// Calls both `get_setting` and `get_stack_setting` and merges the results.
#[tauri::command]
pub async fn get_scope_settings(
    state: State<'_, AppState>,
    telescope_id: String,
) -> Result<ScopeSettingsPayload, String> {
    tracing::info!("Get scope settings for telescope {}", telescope_id);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::NoEvents,
    };
    let result = crate::core::dispatch(
        &ctx,
        "get_scope_settings",
        serde_json::json!({ "telescopeId": telescope_id }),
    )
    .await?;

    serde_json::from_value(result).map_err(|e| e.to_string())
}

/// Write scope settings back to the telescope.
/// Sends multiple focused `set_setting` calls to match firmware expectations.
#[tauri::command]
pub async fn set_scope_settings(
    state: State<'_, AppState>,
    telescope_id: String,
    settings: ScopeSettingsUpdate,
) -> Result<serde_json::Value, String> {
    tracing::info!("Set scope settings for telescope {}", telescope_id);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::NoEvents,
    };
    let result = crate::core::dispatch(
        &ctx,
        "set_scope_settings",
        serde_json::json!({ "telescopeId": telescope_id, "settings": settings }),
    )
    .await?;

    Ok(result)
}

/// Move telescope to the horizon (stow position).
#[tauri::command]
pub async fn telescope_move_to_horizon(
    state: State<'_, AppState>,
    telescope_id: String,
) -> Result<serde_json::Value, String> {
    tracing::info!("Move to horizon for telescope {}", telescope_id);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::NoEvents,
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_move_to_horizon",
        serde_json::json!({ "telescopeId": telescope_id }),
    )
    .await?;

    Ok(result)
}

/// Switch mount between Equatorial and Alt-Az modes.
/// Sends `scope_park` with `equ_mode` param — this parks the mount as a side-effect.
#[tauri::command]
pub async fn telescope_set_mount_mode(
    state: State<'_, AppState>,
    telescope_id: String,
    eq_mode: bool,
) -> Result<serde_json::Value, String> {
    tracing::info!(
        "Set mount mode for telescope {}: eq_mode={}",
        telescope_id,
        eq_mode
    );

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::NoEvents,
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_set_mount_mode",
        serde_json::json!({ "telescopeId": telescope_id, "eqMode": eq_mode }),
    )
    .await?;

    Ok(result)
}

/// Set telescope location (lat/lon).
#[tauri::command]
pub async fn set_scope_location(
    state: State<'_, AppState>,
    telescope_id: String,
    lat: f64,
    lon: f64,
) -> Result<serde_json::Value, String> {
    tracing::info!(
        "Set location for telescope {}: lat={}, lon={}",
        telescope_id,
        lat,
        lon
    );

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::NoEvents,
    };
    let result = crate::core::dispatch(
        &ctx,
        "set_scope_location",
        serde_json::json!({ "telescopeId": telescope_id, "lat": lat, "lon": lon }),
    )
    .await?;

    Ok(result)
}

/// Send a view plan (schedule) to the telescope.
#[tauri::command]
pub async fn schedule_set_view_plan(
    state: State<'_, AppState>,
    telescope_id: String,
    plan: serde_json::Value,
    // `true` says a solar filter is fitted, for a plan with a target near
    // the Sun
    confirmed_solar: Option<bool>,
) -> Result<serde_json::Value, String> {
    tracing::info!("schedule_set_view_plan for telescope {}", telescope_id);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::NoEvents,
    };
    let result = crate::core::dispatch(
        &ctx,
        "schedule_set_view_plan",
        serde_json::json!({
            "telescopeId": telescope_id,
            "plan": plan,
            "confirmedSolar": confirmed_solar.unwrap_or(false),
        }),
    )
    .await?;
    Ok(result)
}

/// Switch the view between the sky ("star") and scenery
#[tauri::command]
pub async fn telescope_set_view_mode(
    state: State<'_, AppState>,
    telescope_id: String,
    mode: String,
) -> Result<serde_json::Value, String> {
    tracing::info!("Set view mode for telescope {}: {}", telescope_id, mode);

    let ctx = crate::core::Ctx {
        state: state.inner(),
        events: &crate::core::NoEvents,
    };
    let result = crate::core::dispatch(
        &ctx,
        "telescope_set_view_mode",
        serde_json::json!({ "telescopeId": telescope_id, "mode": mode }),
    )
    .await?;

    Ok(result)
}
