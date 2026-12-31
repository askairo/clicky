use crate::domain::sites::{Site, SiteInput, SiteList};
use rusqlite::{params, Connection, OptionalExtension, Result};

pub(crate) fn ensure_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "SAVEPOINT website_schema;
        CREATE TABLE IF NOT EXISTS site_categories (
            name TEXT PRIMARY KEY NOT NULL,
            position INTEGER NOT NULL
        );
        INSERT OR IGNORE INTO site_categories(name, position) VALUES
            ('研发工具', 1), ('服务器', 2), ('协作平台', 3);
        CREATE TABLE IF NOT EXISTS sites (
            id TEXT PRIMARY KEY NOT NULL,
            name TEXT NOT NULL,
            url TEXT NOT NULL,
            category TEXT NOT NULL REFERENCES site_categories(name),
            account TEXT NOT NULL,
            credential_ref TEXT UNIQUE
        );
        CREATE TABLE IF NOT EXISTS site_credential_cleanup (
            credential_ref TEXT PRIMARY KEY NOT NULL
        );
        RELEASE website_schema;",
    )
    .inspect_err(|_| {
        let _ = conn.execute_batch("ROLLBACK TO website_schema; RELEASE website_schema;");
    })
}

pub fn list(conn: &Connection) -> Result<SiteList> {
    let mut categories = conn.prepare("SELECT name FROM site_categories ORDER BY position")?;
    let categories = categories
        .query_map([], |row| row.get(0))?
        .collect::<Result<_>>()?;
    let mut sites = conn.prepare(
        "SELECT id, name, url, category, account, credential_ref IS NOT NULL
        FROM sites ORDER BY name COLLATE NOCASE, id",
    )?;
    let sites = sites
        .query_map([], |row| {
            Ok(Site {
                id: row.get(0)?,
                name: row.get(1)?,
                url: row.get(2)?,
                category: row.get(3)?,
                account: row.get(4)?,
                has_password: row.get(5)?,
            })
        })?
        .collect::<Result<_>>()?;
    Ok(SiteList {
        categories,
        sites,
        cleanup_pending: cleanup_pending(conn)?,
    })
}

pub fn category_exists(conn: &Connection, category: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM site_categories WHERE name = ?1)",
        [category],
        |row| row.get(0),
    )
}

pub fn url(conn: &Connection, id: &str) -> Result<Option<String>> {
    conn.query_row("SELECT url FROM sites WHERE id = ?1", [id], |row| {
        row.get(0)
    })
    .optional()
}

pub fn credential_ref(conn: &Connection, id: &str) -> Result<Option<Option<String>>> {
    conn.query_row(
        "SELECT credential_ref FROM sites WHERE id = ?1",
        [id],
        |row| row.get(0),
    )
    .optional()
}

pub fn save(
    conn: &Connection,
    id: &str,
    site: &SiteInput,
    credential_ref: Option<&str>,
) -> Result<()> {
    let values = params![
        id,
        site.name.trim(),
        site.url,
        site.category,
        site.account.trim(),
        credential_ref
    ];
    if site.id.is_some() {
        conn.execute(
            "UPDATE sites SET name = ?2, url = ?3, category = ?4, account = ?5, credential_ref = ?6
            WHERE id = ?1",
            values,
        )?;
    } else {
        conn.execute(
            "INSERT INTO sites (id, name, url, category, account, credential_ref)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            values,
        )?;
    }
    Ok(())
}

pub fn delete(conn: &Connection, id: &str) -> Result<()> {
    conn.execute("DELETE FROM sites WHERE id = ?1", [id])?;
    Ok(())
}

pub fn reserve_reference(conn: &Connection, reference: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO site_credential_cleanup (credential_ref) VALUES (?1)",
        [reference],
    )?;
    Ok(())
}

pub fn queue_cleanup(conn: &Connection, reference: &str) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO site_credential_cleanup (credential_ref) VALUES (?1)",
        [reference],
    )?;
    Ok(())
}

pub fn forget_cleanup(conn: &Connection, reference: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM site_credential_cleanup WHERE credential_ref = ?1",
        [reference],
    )?;
    Ok(())
}

// Callers hold the SQLite write lock from this check through the vault operation.
pub fn is_unreferenced_cleanup(conn: &Connection, reference: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM site_credential_cleanup WHERE credential_ref = ?1)
         AND NOT EXISTS(SELECT 1 FROM sites WHERE credential_ref = ?1)",
        [reference],
        |row| row.get(0),
    )
}

pub fn cleanup_pending(conn: &Connection) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM site_credential_cleanup)",
        [],
        |row| row.get(0),
    )
}

pub fn pending_refs(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt =
        conn.prepare("SELECT credential_ref FROM site_credential_cleanup ORDER BY credential_ref")?;
    let refs = stmt.query_map([], |row| row.get(0))?.collect();
    refs
}
