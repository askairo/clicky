mod appservice;
mod controller;
mod domain;
mod service;

#[doc(hidden)]
#[cfg(all(not(test), any(target_os = "macos", target_os = "windows")))]
pub mod native_credential_smoke {
    use crate::service::credential_vault::{CredentialVault, SystemCredentialVault, VaultError};

    fn error_name(error: VaultError) -> &'static str {
        match error {
            VaultError::Unavailable => "native credential store unavailable",
            VaultError::Denied => "native credential store operation denied",
            VaultError::Missing => "native credential missing",
        }
    }

    pub fn write(reference: &str, value: &str) -> Result<(), &'static str> {
        SystemCredentialVault
            .write(reference, value)
            .map_err(error_name)
    }

    pub fn read(reference: &str) -> Result<Option<String>, &'static str> {
        match SystemCredentialVault.read(reference) {
            Ok(value) => Ok(Some(value)),
            Err(VaultError::Missing) => Ok(None),
            Err(error) => Err(error_name(error)),
        }
    }

    pub fn delete(reference: &str) -> Result<(), &'static str> {
        SystemCredentialVault.delete(reference).map_err(error_name)
    }
}

use crate::service::storage_service;
use log::{error, info, warn};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{Manager, RunEvent, WindowEvent};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct EnvSelection {
    pub group: String,
    pub env: String,
}

/// Keeps a short most-recently-used list for tray quick actions.
#[derive(Default)]
pub struct AppRuntimeState {
    recent: Mutex<VecDeque<EnvSelection>>,
    mcp_session: Mutex<Option<service::mcp::McpDesktopSession>>,
}

impl AppRuntimeState {
    pub(crate) fn set_mcp_session(
        &self,
        session: service::mcp::McpDesktopSession,
    ) -> Result<(), String> {
        let mut current = self
            .mcp_session
            .lock()
            .map_err(|_| "MCP session state unavailable".to_owned())?;
        *current = Some(session);
        Ok(())
    }

    pub(crate) fn mcp_session_generation(&self) -> Result<String, String> {
        self.mcp_session
            .lock()
            .map_err(|_| "MCP session state unavailable".to_owned())?
            .as_ref()
            .map(|session| session.generation().to_owned())
            .ok_or_else(|| "MCP desktop session unavailable".to_owned())
    }

    /// Stores the recent-env cache beside the local SQLite database.
    fn recent_file_path() -> Result<PathBuf, String> {
        let db = storage_service::db_path()?;
        let base = db
            .parent()
            .ok_or_else(|| "failed to resolve clicky data directory".to_string())?;
        Ok(base.join("recent_envs.json"))
    }

    /// Reloads the recent-env cache on startup.
    pub(crate) fn load_from_disk(&self) -> Result<(), String> {
        let path = Self::recent_file_path()?;
        if !path.exists() {
            return Ok(());
        }
        let content = fs::read_to_string(&path)
            .map_err(|e| format!("failed to read recent env file {}: {}", path.display(), e))?;
        let list = serde_json::from_str::<Vec<EnvSelection>>(&content)
            .map_err(|e| format!("failed to parse recent env file {}: {}", path.display(), e))?;

        let mut recent = self.recent.lock().expect("recent selections lock poisoned");
        recent.clear();
        for item in list.into_iter().take(2) {
            recent.push_back(item);
        }
        Ok(())
    }

    /// Best-effort persistence for tray history updates.
    fn save_to_disk(&self) -> Result<(), String> {
        let path = Self::recent_file_path()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "failed to create recent env directory {}: {}",
                    parent.display(),
                    e
                )
            })?;
        }
        let recent = self.recent.lock().expect("recent selections lock poisoned");
        let snapshot = recent.iter().take(2).cloned().collect::<Vec<_>>();
        let content = serde_json::to_string_pretty(&snapshot)
            .map_err(|e| format!("failed to serialize recent envs: {}", e))?;
        fs::write(&path, content)
            .map_err(|e| format!("failed to write recent env file {}: {}", path.display(), e))
    }

    /// Moves the selected environment to the front of the recent list.
    fn remember(&self, group: &str, env: &str) {
        let mut recent = self.recent.lock().expect("recent selections lock poisoned");
        recent.retain(|item| !(item.group == group && item.env == env));
        recent.push_front(EnvSelection {
            group: group.to_string(),
            env: env.to_string(),
        });
        while recent.len() > 2 {
            recent.pop_back();
        }
        drop(recent);
        let _ = self.save_to_disk();
    }

    /// Returns the Nth recent environment, if available.
    pub(crate) fn recent_at(&self, index: usize) -> Option<EnvSelection> {
        let recent = self.recent.lock().expect("recent selections lock poisoned");
        recent.get(index).cloned()
    }

    /// Returns the subset used to render the tray menu.
    pub(crate) fn recent_snapshot(&self) -> Vec<EnvSelection> {
        let recent = self.recent.lock().expect("recent selections lock poisoned");
        recent.iter().take(2).cloned().collect()
    }
}

/// Records the latest environment selection for tray reuse.
pub fn remember_recent_env(state: &AppRuntimeState, group: &str, env: &str) {
    state.remember(group, env);
}

/// Returns the most recent environment selection, if one exists.
pub fn current_recent_env(state: &AppRuntimeState) -> Option<EnvSelection> {
    state.recent_at(0)
}

#[tauri::command]
fn updater_configured(app: tauri::AppHandle) -> bool {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        app.config()
            .plugins
            .0
            .get("updater")
            .and_then(|config| {
                serde_json::from_value::<tauri_plugin_updater::Config>(config.clone()).ok()
            })
            .is_some_and(|config| !config.pubkey.trim().is_empty() && !config.endpoints.is_empty())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = app;
        false
    }
}

/// Creates local storage on first launch and imports legacy YAML when available.
fn init_storage() -> Result<(), String> {
    let path = storage_service::db_path()?;
    let db_exists = path.exists();

    let mut conn = storage_service::open_db()?;
    storage_service::ensure_db_schema(&conn)?;

    if !db_exists {
        if let Ok(yaml_cfg) = storage_service::load_config_from_yaml() {
            storage_service::save_config_to_db(&mut conn, &yaml_cfg)?;
        }
    }

    service::site_storage::ensure_schema(&conn)
        .map_err(|_| "failed to initialize website storage".to_owned())?;
    service::mcp::ensure_schema(&conn).map_err(|_| "failed to initialize MCP storage".to_owned())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
/// Starts the Tauri application and wires the tray, plugins, and commands.
pub fn run() {
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    if arguments.first().map(String::as_str) == Some("--mcp-server") {
        if arguments.len() != 3 || arguments[1] != "--profile" {
            eprintln!("usage: clicky --mcp-server --profile <profile-id>");
            std::process::exit(2);
        }
        if let Err(error) = service::mcp::run_stdio(&arguments[2]) {
            eprintln!("MCP server stopped: {}", error);
            std::process::exit(1);
        }
        return;
    }

    if let Err(e) = service::log_service::init() {
        eprintln!("failed to initialize logger: {}", e);
    } else {
        info!("logger initialized");
    }

    if let Err(e) = init_storage() {
        error!("storage initialization failed: {}", e);
    }

    let builder = tauri::Builder::default()
        .manage(AppRuntimeState::default())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init());
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let builder = builder
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build());

    builder
        .setup(|app| {
            let state = app.state::<AppRuntimeState>();
            let _ = state.load_from_disk();
            match service::mcp::start_desktop_session() {
                Ok(session) => {
                    if state.set_mcp_session(session).is_err() {
                        warn!("MCP session state unavailable; MCP remains disabled");
                    }
                }
                Err(_) => warn!("MCP desktop session unavailable; MCP remains disabled"),
            }
            service::tray_service::setup_tray(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            match event {
                WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    service::tray_service::hide_main_window(window.app_handle());
                }
                WindowEvent::Focused(false)
                    if window.is_minimized().unwrap_or(false)
                        || !window.is_visible().unwrap_or(true) =>
                {
                    service::tray_service::clear_hidden_window_secrets(window.app_handle());
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            updater_configured,
            controller::commands::list_groups,
            controller::commands::create_group,
            controller::commands::rename_group,
            controller::commands::delete_group,
            controller::commands::rename_environment,
            controller::commands::delete_environment,
            controller::commands::export_config,
            controller::commands::preview_import_config,
            controller::commands::import_config,
            controller::commands::list_environments,
            controller::commands::get_environment_variables,
            controller::commands::detect_active_environments,
            controller::commands::save_environment_variables,
            controller::commands::apply_environment,
            controller::commands::get_current_env_selection,
            controller::commands::get_runtime_capabilities,
            controller::mcp::get_mcp_settings,
            controller::mcp::set_mcp_enabled,
            controller::mcp::save_mcp_profile,
            controller::mcp::revoke_mcp_profile,
            controller::mcp::get_mcp_launch_config,
            controller::sites::list_sites,
            controller::sites::retry_site_storage,
            controller::sites::save_site,
            controller::sites::delete_site,
            controller::sites::reveal_site_password,
            controller::sites::retry_site_credential_cleanup,
            controller::sites::open_site
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            if matches!(event, RunEvent::Exit) {
                if let Ok(mut conn) = storage_service::open_db() {
                    let _ = service::mcp::set_enabled(&mut conn, false);
                }
            }
            #[cfg(target_os = "macos")]
            if let RunEvent::Reopen {
                has_visible_windows,
                ..
            } = event
            {
                if !has_visible_windows {
                    service::tray_service::show_main_window(app);
                }
            }
        });
}
