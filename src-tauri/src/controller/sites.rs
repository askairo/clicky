use crate::appservice::sites;
use crate::domain::sites::{SiteChange, SiteInput, SiteList};
use crate::service::credential_vault::SystemCredentialVault;
use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;

#[tauri::command(async)]
pub fn list_sites() -> Result<SiteList, &'static str> {
    sites::list(&sites::open_db()?)
}

#[tauri::command(async)]
pub fn retry_site_storage() -> Result<SiteList, &'static str> {
    sites::retry_storage(&sites::open_db()?)
}

#[tauri::command(async)]
pub fn save_site(site: serde_json::Value) -> Result<SiteChange, &'static str> {
    let site: SiteInput = serde_json::from_value(site).map_err(|_| "invalid_site_input")?;
    sites::save(&mut sites::open_db()?, &SystemCredentialVault, site)
}

#[tauri::command(async)]
pub fn delete_site(id: String) -> Result<SiteChange, &'static str> {
    sites::delete(&mut sites::open_db()?, &SystemCredentialVault, &id)
}

#[tauri::command(async)]
pub fn reveal_site_password(id: String) -> Result<String, &'static str> {
    sites::reveal(&mut sites::open_db()?, &SystemCredentialVault, &id)
}

#[tauri::command(async)]
pub fn retry_site_credential_cleanup() -> Result<SiteChange, &'static str> {
    sites::retry_cleanup(&mut sites::open_db()?, &SystemCredentialVault)
}

#[tauri::command(async)]
pub fn open_site(id: String, app: AppHandle) -> Result<(), &'static str> {
    let url = sites::url_to_open(&sites::open_db()?, &id)?;
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|_| "site_open_failed")
}
