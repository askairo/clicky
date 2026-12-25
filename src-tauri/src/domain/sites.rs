use serde::{Deserialize, Serialize};

#[derive(Serialize)]
pub struct Site {
    pub id: String,
    pub name: String,
    pub url: String,
    pub category: String,
    pub account: String,
    pub has_password: bool,
}

#[derive(Serialize)]
pub struct SiteList {
    pub categories: Vec<String>,
    pub sites: Vec<Site>,
    pub cleanup_pending: bool,
}

#[derive(Deserialize)]
pub struct SiteInput {
    pub id: Option<String>,
    pub name: String,
    pub url: String,
    pub category: String,
    pub account: String,
    pub password: PasswordChange,
}

// Input only. The credential text must never be formatted or serialized by the backend.
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum PasswordChange {
    Keep,
    Set { value: String },
    Remove,
}

#[derive(Serialize)]
pub struct SiteChange {
    pub cleanup_pending: bool,
}
