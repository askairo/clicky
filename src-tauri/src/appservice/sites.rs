use crate::domain::sites::{PasswordChange, SiteChange, SiteInput, SiteList};
use crate::service::{
    credential_vault::{CredentialVault, VaultError},
    site_storage as sites, storage_service,
};
use rusqlite::{Connection, TransactionBehavior::Immediate};
use url::{Host, Url};
use uuid::Uuid;

const STORAGE: &str = "site_storage_failed";
const NOT_FOUND: &str = "site_not_found";
const INVALID_URL: &str = "invalid_public_url";
const INVALID_PASSWORD: &str = "invalid_site_password";

type SiteResult<T> = Result<T, &'static str>;

fn db<T>(result: rusqlite::Result<T>) -> SiteResult<T> {
    result.map_err(|_| STORAGE)
}

fn vault_error(error: VaultError) -> &'static str {
    match error {
        VaultError::Unavailable => "site_vault_unavailable",
        VaultError::Denied => "site_vault_denied",
        VaultError::Missing => "site_password_missing",
    }
}

fn valid_ref(reference: &str) -> SiteResult<&str> {
    Uuid::parse_str(reference).map_err(|_| STORAGE)?;
    Ok(reference)
}

fn public_url(input: &str) -> SiteResult<String> {
    let input = input.trim();
    let (scheme, rest) = input.split_once("://").ok_or(INVALID_URL)?;
    let authority = rest.split('/').next().unwrap_or_default();
    if !(scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
        || authority.is_empty()
        || authority.contains('@')
        || input.contains(['\\', '?', '#'])
        || input.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(INVALID_URL);
    }

    let url = Url::parse(input).map_err(|_| INVALID_URL)?;
    let public_host = match url.host().ok_or(INVALID_URL)? {
        Host::Domain(host) => {
            let host = host.strip_suffix('.').unwrap_or(host);
            host.len() <= 253
                && host.contains('.')
                && host.split('.').all(|label| {
                    !label.is_empty()
                        && label.len() <= 63
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
                })
                && ![
                    ".localhost",
                    ".localdomain",
                    ".local",
                    ".internal",
                    ".lan",
                    ".corp",
                    ".home",
                    ".home.arpa",
                ]
                .iter()
                .any(|suffix| host.ends_with(suffix))
                && host != "home.arpa"
        }
        Host::Ipv4(ip) => !matches!(
            ip.octets(),
            [0 | 10 | 127, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 168, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
                | [224..=255, ..]
        ),
        Host::Ipv6(ip) => {
            matches!(ip.segments(), [0x2000..=0x3fff, ..])
                && !matches!(
                    ip.segments(),
                    [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002 | 0x3fff, ..]
                )
        }
    };
    if !public_host
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port() == Some(0)
    {
        return Err(INVALID_URL);
    }
    Ok(url.into())
}

pub fn open_db() -> SiteResult<Connection> {
    let conn = storage_service::open_db().map_err(|_| STORAGE)?;
    db(conn.pragma_update(None, "foreign_keys", true))?;
    db(conn.pragma_update(None, "synchronous", "FULL"))?;
    Ok(conn)
}

pub fn list(conn: &Connection) -> SiteResult<SiteList> {
    db(sites::list(conn))
}

pub fn retry_storage(conn: &Connection) -> SiteResult<SiteList> {
    db(sites::ensure_schema(conn))?;
    list(conn)
}

pub fn url_to_open(conn: &Connection, id: &str) -> SiteResult<String> {
    public_url(&db(sites::url(conn, id))?.ok_or(NOT_FOUND)?)
}

pub fn save(
    conn: &mut Connection,
    vault: &impl CredentialVault,
    mut site: SiteInput,
) -> SiteResult<SiteChange> {
    site.url = public_url(&site.url)?;
    if site.name.trim().is_empty() {
        return Err("site_name_required");
    }
    if !db(sites::category_exists(conn, &site.category))? {
        return Err("invalid_site_category");
    }

    let staged = match &site.password {
        PasswordChange::Set { value } => {
            if !vault.supported() {
                return Err(vault_error(VaultError::Unavailable));
            }
            // Windows generic credentials limit the blob to 2560 bytes.
            if value.is_empty() || value.len() > 2560 {
                return Err(INVALID_PASSWORD);
            }
            let reference = Uuid::new_v4().to_string();
            db(sites::reserve_reference(conn, &reference))?;
            Some((reference, value.as_str()))
        }
        _ => None,
    };

    let tx = db(conn.transaction_with_behavior(Immediate))?;
    let old = site
        .id
        .as_deref()
        .map(|id| db(sites::credential_ref(&tx, id))?.ok_or(NOT_FOUND))
        .transpose()?
        .flatten();
    let id = site
        .id
        .clone()
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let next = if let Some((reference, value)) = &staged {
        // The committed reservation survives a crash. A concurrent retry could have
        // cleared it before we got the write lock. In that case do not touch the vault.
        if !db(sites::is_unreferenced_cleanup(&tx, reference))? {
            return Err(STORAGE);
        }
        vault.write(reference, value).map_err(vault_error)?;
        db(sites::forget_cleanup(&tx, reference))?;
        Some(reference.as_str())
    } else if matches!(site.password, PasswordChange::Keep) {
        old.as_deref()
    } else {
        None
    };
    db(sites::save(&tx, &id, &site, next))?;
    let retired = old.as_deref().filter(|old| Some(*old) != next);
    if let Some(reference) = retired {
        db(sites::queue_cleanup(&tx, reference))?;
    }
    db(tx.commit())?;
    Ok(finish_change(conn, vault, retired))
}

pub fn delete(
    conn: &mut Connection,
    vault: &impl CredentialVault,
    id: &str,
) -> SiteResult<SiteChange> {
    let tx = db(conn.transaction_with_behavior(Immediate))?;
    let old = db(sites::credential_ref(&tx, id))?.ok_or(NOT_FOUND)?;
    db(sites::delete(&tx, id))?;
    if let Some(reference) = &old {
        db(sites::queue_cleanup(&tx, reference))?;
    }
    db(tx.commit())?;
    Ok(finish_change(conn, vault, old.as_deref()))
}

pub fn reveal(conn: &mut Connection, vault: &impl CredentialVault, id: &str) -> SiteResult<String> {
    // Keep concurrent replacements and cleanup out until the explicitly requested read completes.
    let tx = db(conn.transaction_with_behavior(Immediate))?;
    let reference = db(sites::credential_ref(&tx, id))?
        .ok_or(NOT_FOUND)?
        .ok_or("site_password_missing")?;
    vault.read(valid_ref(&reference)?).map_err(vault_error)
}

fn clean_one(
    conn: &mut Connection,
    vault: &impl CredentialVault,
    reference: &str,
) -> SiteResult<()> {
    let tx = db(conn.transaction_with_behavior(Immediate))?;
    if db(sites::is_unreferenced_cleanup(&tx, reference))? {
        match vault.delete(valid_ref(reference)?) {
            Ok(()) | Err(VaultError::Missing) => (),
            Err(error) => return Err(vault_error(error)),
        }
    }
    db(sites::forget_cleanup(&tx, reference))?;
    db(tx.commit())
}

fn finish_change(
    conn: &mut Connection,
    vault: &impl CredentialVault,
    retired: Option<&str>,
) -> SiteChange {
    if let Some(reference) = retired {
        let _ = clean_one(conn, vault, reference);
    }
    // After the metadata commit, failure to confirm cleanup is reported as pending.
    SiteChange {
        cleanup_pending: sites::cleanup_pending(conn).unwrap_or(true),
    }
}

pub fn retry_cleanup(
    conn: &mut Connection,
    vault: &impl CredentialVault,
) -> SiteResult<SiteChange> {
    for reference in db(sites::pending_refs(conn))? {
        let _ = clean_one(conn, vault, &reference);
    }
    Ok(SiteChange {
        cleanup_pending: db(sites::cleanup_pending(conn))?,
    })
}

#[cfg(test)]
#[path = "sites_tests.rs"]
mod tests;
