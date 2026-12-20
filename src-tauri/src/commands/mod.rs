// Tauri commands module
// This module contains all the commands that can be invoked from the frontend

#[tauri::command]
pub fn greet(name: &str) -> String {
    format!("Hello, {}! Welcome to EESC.", name)
}

/// Roughly where this computer is, from its public IP address. The
/// frontend falls back to it when geolocation fails; the web server has
/// answered it all along, the desktop app had not registered it.
#[tauri::command]
pub async fn get_ip_location() -> Result<serde_json::Value, String> {
    crate::web::cmd_get_ip_location().await
}
