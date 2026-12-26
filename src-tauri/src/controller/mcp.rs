use crate::service::{mcp, storage_service};
use tauri::State;

#[tauri::command]
pub fn get_mcp_settings(
    state: State<'_, crate::AppRuntimeState>,
) -> Result<mcp::McpSettings, String> {
    let conn = storage_service::open_db()?;
    let mut settings = mcp::settings(&conn).map_err(|_| "mcp_storage_failed".to_owned())?;
    if state.mcp_session_generation().is_err() {
        settings.enabled = false;
    }
    Ok(settings)
}

#[tauri::command]
pub fn set_mcp_enabled(
    enabled: bool,
    state: State<'_, crate::AppRuntimeState>,
) -> Result<mcp::McpSettings, String> {
    if enabled && state.mcp_session_generation().is_err() {
        return Err("mcp_desktop_session_unavailable".to_owned());
    }
    let mut conn = storage_service::open_db()?;
    mcp::set_enabled(&mut conn, enabled).map_err(|_| "mcp_storage_failed".to_owned())
}

#[tauri::command]
pub fn save_mcp_profile(profile: mcp::McpProfile) -> Result<mcp::McpSettings, String> {
    let mut conn = storage_service::open_db()?;
    mcp::save_profile(&mut conn, profile).map_err(|_| "mcp_storage_failed".to_owned())
}

#[tauri::command]
pub fn revoke_mcp_profile() -> Result<mcp::McpSettings, String> {
    let mut conn = storage_service::open_db()?;
    mcp::revoke_profile(&mut conn).map_err(|_| "mcp_storage_failed".to_owned())
}

#[tauri::command]
pub fn get_mcp_launch_config(
    state: State<'_, crate::AppRuntimeState>,
) -> Result<serde_json::Value, String> {
    let executable =
        std::env::current_exe().map_err(|_| "failed_to_resolve_clicky_executable".to_owned())?;
    state.mcp_session_generation()?;
    let settings =
        mcp::settings(&storage_service::open_db()?).map_err(|_| "mcp_storage_failed".to_owned())?;
    if !settings.enabled || settings.profile.is_none() {
        return Err("mcp_profile_not_configured".to_owned());
    }
    Ok(serde_json::json!({
        "mcpServers": {
            "clicky": {
                "command": executable,
                "args": ["--mcp-server", "--profile", "default"]
            }
        }
    }))
}
