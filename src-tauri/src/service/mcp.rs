use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::time::Duration;

pub struct McpDesktopSession {
    owner_lock: Connection,
    generation_lock: Connection,
    generation: String,
}

impl McpDesktopSession {
    pub fn generation(&self) -> &str {
        &self.generation
    }
}

impl Drop for McpDesktopSession {
    fn drop(&mut self) {
        let _ = self.generation_lock.execute_batch("ROLLBACK");
        let _ = self.owner_lock.execute_batch("ROLLBACK");
    }
}

fn session_dir() -> Result<PathBuf, String> {
    let db = super::storage_service::db_path()?;
    db.parent()
        .map(PathBuf::from)
        .ok_or_else(|| "failed to resolve Clicky data directory".to_owned())
}

fn session_state_path() -> Result<PathBuf, String> {
    Ok(session_dir()?.join("mcp-session.sqlite3"))
}

fn generation_lock_path_at(dir: &std::path::Path, generation: &str) -> Result<PathBuf, String> {
    if !generation
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err("invalid MCP session generation".to_owned());
    }
    Ok(dir.join(format!("mcp-session-{generation}.sqlite3")))
}

fn generation_lock_path(generation: &str) -> Result<PathBuf, String> {
    generation_lock_path_at(&session_dir()?, generation)
}

fn acquire_session_lock(path: PathBuf) -> Result<Connection, String> {
    let connection =
        Connection::open(path).map_err(|_| "MCP desktop session storage unavailable".to_owned())?;
    connection
        .busy_timeout(Duration::from_millis(0))
        .map_err(|_| "MCP desktop session storage unavailable".to_owned())?;
    connection
        .execute_batch("BEGIN IMMEDIATE")
        .map_err(|_| "another Clicky desktop session is active".to_owned())?;
    Ok(connection)
}

pub fn start_desktop_session() -> Result<McpDesktopSession, String> {
    start_desktop_session_at(&session_dir()?)
}

fn start_desktop_session_at(dir: &std::path::Path) -> Result<McpDesktopSession, String> {
    // The stable owner lock serializes desktop startup before generation publication.
    let owner_lock = acquire_session_lock(dir.join("mcp-session-owner.sqlite3"))?;
    let generation = uuid::Uuid::new_v4().to_string();
    let generation_lock = acquire_session_lock(generation_lock_path_at(dir, &generation)?)?;
    let state = Connection::open(dir.join("mcp-session.sqlite3"))
        .map_err(|_| "MCP desktop session storage unavailable".to_owned())?;
    state
        .execute_batch("CREATE TABLE IF NOT EXISTS mcp_desktop_session(singleton INTEGER PRIMARY KEY CHECK(singleton = 1), generation TEXT NOT NULL);")
        .map_err(|_| "MCP desktop session storage unavailable".to_owned())?;
    state
        .execute("INSERT INTO mcp_desktop_session(singleton, generation) VALUES (1, ?1) ON CONFLICT(singleton) DO UPDATE SET generation = excluded.generation", [&generation])
        .map_err(|_| "MCP desktop session storage unavailable".to_owned())?;
    Ok(McpDesktopSession {
        owner_lock,
        generation_lock,
        generation,
    })
}

fn current_generation() -> Option<String> {
    let state = Connection::open(session_state_path().ok()?).ok()?;
    state
        .query_row(
            "SELECT generation FROM mcp_desktop_session WHERE singleton = 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten()
}

fn desktop_session_active(expected_generation: &str) -> bool {
    if current_generation().as_deref() != Some(expected_generation) {
        return false;
    }
    let Ok(path) = generation_lock_path(expected_generation) else {
        return false;
    };
    let Ok(connection) = Connection::open(path) else {
        return false;
    };
    if connection.busy_timeout(Duration::from_millis(0)).is_err() {
        return false;
    }
    match connection.execute_batch("BEGIN IMMEDIATE") {
        Ok(()) => {
            let _ = connection.execute_batch("ROLLBACK");
            false
        }
        Err(rusqlite::Error::SqliteFailure(error, _))
            if matches!(
                error.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            ) =>
        {
            true
        }
        Err(_) => false,
    }
}

fn capture_active_generation() -> Result<String, String> {
    let generation =
        current_generation().ok_or_else(|| "Clicky desktop session is unavailable".to_owned())?;
    if desktop_session_active(&generation) {
        Ok(generation)
    } else {
        Err("Clicky desktop session is unavailable".to_owned())
    }
}

const PROFILE_ID: &str = "default";
const PROTOCOL_VERSION: &str = "2024-11-05";
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;
const UNAUTHORIZED: i64 = -32001;
const SCOPE_DENIED: i64 = -32002;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpProfile {
    pub id: String,
    pub name: String,
    pub environments: Vec<EnvScope>,
    pub sites: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct EnvScope {
    pub group: String,
    pub environment: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpSettings {
    pub enabled: bool,
    pub authorization_version: i64,
    pub profile: Option<McpProfile>,
}

pub fn ensure_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS mcp_control (
            singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
            enabled INTEGER NOT NULL DEFAULT 0,
            authorization_version INTEGER NOT NULL DEFAULT 1
        );
        INSERT OR IGNORE INTO mcp_control(singleton, enabled, authorization_version) VALUES (1, 0, 1);
        CREATE TABLE IF NOT EXISTS mcp_profiles (
            profile_id TEXT PRIMARY KEY NOT NULL,
            name TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS mcp_env_scopes (
            profile_id TEXT NOT NULL REFERENCES mcp_profiles(profile_id) ON DELETE CASCADE,
            group_name TEXT NOT NULL,
            env_name TEXT NOT NULL,
            PRIMARY KEY(profile_id, group_name, env_name)
        );
        CREATE TABLE IF NOT EXISTS mcp_site_scopes (
            profile_id TEXT NOT NULL REFERENCES mcp_profiles(profile_id) ON DELETE CASCADE,
            site_id TEXT NOT NULL,
            PRIMARY KEY(profile_id, site_id)
        );"
    )
}

pub fn settings(conn: &Connection) -> rusqlite::Result<McpSettings> {
    ensure_schema(conn)?;
    let (enabled, authorization_version) = conn.query_row(
        "SELECT enabled, authorization_version FROM mcp_control WHERE singleton = 1",
        [],
        |row| Ok((row.get::<_, bool>(0)?, row.get(1)?)),
    )?;
    let profile_name: Option<String> = conn
        .query_row(
            "SELECT name FROM mcp_profiles WHERE profile_id = ?1",
            [PROFILE_ID],
            |row| row.get(0),
        )
        .optional()?;
    let profile = if let Some(name) = profile_name {
        let mut env_stmt = conn.prepare("SELECT group_name, env_name FROM mcp_env_scopes WHERE profile_id = ?1 ORDER BY group_name, env_name")?;
        let environments = env_stmt
            .query_map([PROFILE_ID], |row| {
                Ok(EnvScope {
                    group: row.get(0)?,
                    environment: row.get(1)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut site_stmt = conn.prepare(
            "SELECT site_id FROM mcp_site_scopes WHERE profile_id = ?1 ORDER BY site_id",
        )?;
        let sites = site_stmt
            .query_map([PROFILE_ID], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Some(McpProfile {
            id: PROFILE_ID.to_owned(),
            name,
            environments,
            sites,
        })
    } else {
        None
    };
    Ok(McpSettings {
        enabled,
        authorization_version,
        profile,
    })
}

pub fn set_enabled(conn: &mut Connection, enabled: bool) -> rusqlite::Result<McpSettings> {
    ensure_schema(conn)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if enabled {
        let has_scope: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM mcp_profiles p WHERE p.profile_id = ?1 AND (EXISTS(SELECT 1 FROM mcp_env_scopes a JOIN environments e ON e.group_name = a.group_name AND e.name = a.env_name WHERE a.profile_id = p.profile_id) OR EXISTS(SELECT 1 FROM mcp_site_scopes s JOIN sites ON sites.id = s.site_id WHERE s.profile_id = p.profile_id)))",
            [PROFILE_ID],
            |row| row.get(0),
        )?;
        if !has_scope {
            return Err(rusqlite::Error::InvalidQuery);
        }
    }
    tx.execute("UPDATE mcp_control SET enabled = ?1, authorization_version = authorization_version + 1 WHERE singleton = 1 AND enabled != ?1", [enabled])?;
    tx.commit()?;
    settings(conn)
}

pub fn save_profile(conn: &mut Connection, profile: McpProfile) -> rusqlite::Result<McpSettings> {
    ensure_schema(conn)?;
    if profile.id != PROFILE_ID || profile.name.trim().is_empty() || profile.name.trim().len() > 80
    {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute("INSERT INTO mcp_profiles(profile_id, name) VALUES (?1, ?2) ON CONFLICT(profile_id) DO UPDATE SET name = excluded.name", params![PROFILE_ID, profile.name.trim()])?;
    tx.execute(
        "DELETE FROM mcp_env_scopes WHERE profile_id = ?1",
        [PROFILE_ID],
    )?;
    tx.execute(
        "DELETE FROM mcp_site_scopes WHERE profile_id = ?1",
        [PROFILE_ID],
    )?;
    for env in profile.environments {
        tx.execute("INSERT OR IGNORE INTO mcp_env_scopes(profile_id, group_name, env_name) SELECT ?1, ?2, ?3 WHERE EXISTS (SELECT 1 FROM environments WHERE group_name = ?2 AND name = ?3)", params![PROFILE_ID, env.group, env.environment])?;
    }
    for site_id in profile.sites {
        tx.execute("INSERT OR IGNORE INTO mcp_site_scopes(profile_id, site_id) SELECT ?1, ?2 WHERE EXISTS (SELECT 1 FROM sites WHERE id = ?2)", params![PROFILE_ID, site_id])?;
    }
    tx.execute("UPDATE mcp_control SET authorization_version = authorization_version + 1 WHERE singleton = 1", [])?;
    tx.commit()?;
    settings(conn)
}

pub fn revoke_profile(conn: &mut Connection) -> rusqlite::Result<McpSettings> {
    ensure_schema(conn)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "DELETE FROM mcp_env_scopes WHERE profile_id = ?1",
        [PROFILE_ID],
    )?;
    tx.execute(
        "DELETE FROM mcp_site_scopes WHERE profile_id = ?1",
        [PROFILE_ID],
    )?;
    tx.execute(
        "DELETE FROM mcp_profiles WHERE profile_id = ?1",
        [PROFILE_ID],
    )?;
    tx.execute("UPDATE mcp_control SET enabled = 0, authorization_version = authorization_version + 1 WHERE singleton = 1", [])?;
    tx.commit()?;
    settings(conn)
}

pub fn run_stdio(profile_id: &str) -> Result<(), String> {
    if profile_id != PROFILE_ID {
        return Err("unknown MCP profile".into());
    }
    let session_generation = capture_active_generation()?;
    let mut conn = super::storage_service::open_db()?;
    super::storage_service::ensure_db_schema(&conn)?;
    super::site_storage::ensure_schema(&conn)
        .map_err(|_| "failed to initialize local site storage".to_owned())?;
    ensure_schema(&conn).map_err(|_| "failed to initialize MCP storage".to_owned())?;
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    serve(&mut conn, stdin.lock(), stdout.lock(), profile_id, || {
        desktop_session_active(&session_generation)
    })
}

fn serve<R: Read, W: Write, F: FnMut() -> bool>(
    conn: &mut Connection,
    input: R,
    mut output: W,
    profile_id: &str,
    mut session_active: F,
) -> Result<(), String> {
    let mut reader = BufReader::new(input);
    let mut line = String::new();
    loop {
        line.clear();
        let read = reader
            .read_line(&mut line)
            .map_err(|_| "stdio read failed".to_owned())?;
        if read == 0 {
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        let parsed = serde_json::from_str::<Value>(&line);
        if parsed
            .as_ref()
            .ok()
            .and_then(|request| request.get("method"))
            .and_then(Value::as_str)
            == Some("exit")
        {
            return Ok(());
        }
        let response = match parsed {
            Ok(request) => {
                handle_request(conn, profile_id, &request, &mut output, &mut session_active)?
            }
            Err(_) => Some(error_response(
                Value::Null,
                INVALID_REQUEST,
                "invalid JSON-RPC request",
            )),
        };
        if let Some(response) = response {
            serde_json::to_writer(&mut output, &response)
                .map_err(|_| "stdio write failed".to_owned())?;
            output
                .write_all(b"\n")
                .and_then(|_| output.flush())
                .map_err(|_| "stdio write failed".to_owned())?;
        }
    }
    Ok(())
}

fn handle_request<W: Write, F: FnMut() -> bool>(
    conn: &mut Connection,
    profile_id: &str,
    request: &Value,
    output: &mut W,
    session_active: &mut F,
) -> Result<Option<Value>, String> {
    let id = request.get("id").cloned();
    let Some(method) = request.get("method").and_then(Value::as_str) else {
        return Ok(Some(error_response(
            id.unwrap_or(Value::Null),
            INVALID_REQUEST,
            "method is required",
        )));
    };
    if method.starts_with("notifications/") {
        return Ok(None);
    }
    let Some(id) = id else {
        return Ok(None);
    };
    if method == "exit" {
        return Ok(None);
    }

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Deferred)
        .map_err(|_| "local authorization storage unavailable".to_owned())?;
    let authorization_version = auth_version(&tx, profile_id)
        .map_err(|_| "local authorization storage unavailable".to_owned())?;
    let response = if !session_active() || authorization_version.is_none() {
        error_response(id, UNAUTHORIZED, "MCP profile is disabled or revoked")
    } else {
        match method {
            "initialize" => {
                json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":PROTOCOL_VERSION,"capabilities":{"tools":{"listChanged":false}},"serverInfo":{"name":"Clicky","version":env!("CARGO_PKG_VERSION")}}})
            }
            "ping" => json!({"jsonrpc":"2.0","id":id,"result":{}}),
            "tools/list" => json!({"jsonrpc":"2.0","id":id,"result":{"tools":tool_definitions()}}),
            "tools/call" => call_tool(
                &tx,
                profile_id,
                id,
                request.get("params").unwrap_or(&Value::Null),
            ),
            _ => error_response(id, METHOD_NOT_FOUND, "method not found"),
        }
    };
    tx.commit()
        .map_err(|_| "local authorization storage unavailable".to_owned())?;
    let current_version = auth_version(conn, profile_id)
        .map_err(|_| "local authorization storage unavailable".to_owned())?;
    let response = if !session_active() || current_version != authorization_version {
        error_response(
            request.get("id").cloned().unwrap_or(Value::Null),
            UNAUTHORIZED,
            "MCP authorization changed during request",
        )
    } else {
        response
    };
    // Recheck persisted authorization and desktop liveness immediately before output.
    serde_json::to_writer(&mut *output, &response).map_err(|_| "stdio write failed".to_owned())?;
    output
        .write_all(b"\n")
        .and_then(|_| output.flush())
        .map_err(|_| "stdio write failed".to_owned())?;
    Ok(None)
}

fn auth_version(conn: &Connection, profile_id: &str) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT authorization_version FROM mcp_control
         WHERE singleton = 1 AND enabled = 1
           AND EXISTS(SELECT 1 FROM mcp_profiles WHERE profile_id = ?1)",
        [profile_id],
        |row| row.get(0),
    )
    .optional()
}

fn tool_definitions() -> Value {
    json!([
        {"name":"list_environment_groups","description":"List groups containing environments authorized for this profile.","inputSchema":{"type":"object","properties":{},"additionalProperties":false}},
        {"name":"list_environments","description":"List environments authorized for a group.","inputSchema":{"type":"object","properties":{"group":{"type":"string"}},"required":["group"],"additionalProperties":false}},
        {"name":"list_variable_names","description":"List variable names in an authorized environment. Values are never returned.","inputSchema":{"type":"object","properties":{"group":{"type":"string"},"environment":{"type":"string"}},"required":["group","environment"],"additionalProperties":false}},
        {"name":"list_sites","description":"List authorized public website names and URLs, optionally filtered by name.","inputSchema":{"type":"object","properties":{"name":{"type":"string"}},"additionalProperties":false}}
    ])
}

fn call_tool(tx: &Transaction<'_>, profile_id: &str, id: Value, params: &Value) -> Value {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return error_response(id, INVALID_PARAMS, "tool name is required");
    };
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let result = match name {
        "list_environment_groups" => list_groups(tx, profile_id),
        "list_environments" => {
            let Some(group) = args.get("group").and_then(Value::as_str) else {
                return error_response(id, INVALID_PARAMS, "group is required");
            };
            list_environments(tx, profile_id, group)
        }
        "list_variable_names" => {
            let (Some(group), Some(env)) = (
                args.get("group").and_then(Value::as_str),
                args.get("environment").and_then(Value::as_str),
            ) else {
                return error_response(id, INVALID_PARAMS, "group and environment are required");
            };
            variable_names(tx, profile_id, group, env)
        }
        "list_sites" => list_sites(tx, profile_id, args.get("name").and_then(Value::as_str)),
        _ => return error_response(id, METHOD_NOT_FOUND, "tool not found"),
    };
    match result {
        Ok(data) => {
            json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":data.to_string()}],"isError":false}})
        }
        Err(code) => error_response(
            id,
            code,
            if code == SCOPE_DENIED {
                "requested resource is outside this profile's scope"
            } else {
                "local resource query failed"
            },
        ),
    }
}

fn list_groups(tx: &Transaction<'_>, profile_id: &str) -> Result<Value, i64> {
    let mut stmt = tx.prepare("SELECT DISTINCT a.group_name FROM mcp_env_scopes a JOIN environments e ON e.group_name = a.group_name AND e.name = a.env_name WHERE a.profile_id = ?1 ORDER BY a.group_name").map_err(|_| INTERNAL_ERROR)?;
    let rows = stmt
        .query_map([profile_id], |row| row.get::<_, String>(0))
        .map_err(|_| INTERNAL_ERROR)?;
    let groups = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|_| INTERNAL_ERROR)?;
    Ok(json!({"groups":groups}))
}

fn list_environments(tx: &Transaction<'_>, profile_id: &str, group: &str) -> Result<Value, i64> {
    let mut stmt = tx.prepare("SELECT a.env_name FROM mcp_env_scopes a JOIN environments e ON e.group_name = a.group_name AND e.name = a.env_name WHERE a.profile_id = ?1 AND a.group_name = ?2 ORDER BY a.env_name").map_err(|_| INTERNAL_ERROR)?;
    let rows = stmt
        .query_map(params![profile_id, group], |row| row.get::<_, String>(0))
        .map_err(|_| INTERNAL_ERROR)?;
    let environments = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|_| INTERNAL_ERROR)?;
    if environments.is_empty() {
        return Err(SCOPE_DENIED);
    }
    Ok(json!({"group":group,"environments":environments}))
}

fn variable_names(
    tx: &Transaction<'_>,
    profile_id: &str,
    group: &str,
    env: &str,
) -> Result<Value, i64> {
    let allowed: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM mcp_env_scopes a JOIN environments e ON e.group_name = a.group_name AND e.name = a.env_name WHERE a.profile_id = ?1 AND a.group_name = ?2 AND a.env_name = ?3)", params![profile_id, group, env], |row| row.get(0)).map_err(|_| INTERNAL_ERROR)?;
    if !allowed {
        return Err(SCOPE_DENIED);
    }
    let mut stmt = tx
        .prepare("SELECT key FROM variables WHERE group_name = ?1 AND env_name = ?2 ORDER BY key")
        .map_err(|_| INTERNAL_ERROR)?;
    let rows = stmt
        .query_map(params![group, env], |row| row.get::<_, String>(0))
        .map_err(|_| INTERNAL_ERROR)?;
    let variables = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|_| INTERNAL_ERROR)?;
    Ok(json!({"group":group,"environment":env,"variable_names":variables}))
}

fn list_sites(tx: &Transaction<'_>, profile_id: &str, filter: Option<&str>) -> Result<Value, i64> {
    let mut stmt = tx.prepare("SELECT s.id, s.name, s.url FROM mcp_site_scopes a JOIN sites s ON s.id = a.site_id WHERE a.profile_id = ?1 ORDER BY s.name COLLATE NOCASE, s.id").map_err(|_| INTERNAL_ERROR)?;
    let rows = stmt
        .query_map([profile_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(|_| INTERNAL_ERROR)?;
    let mut sites = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|_| INTERNAL_ERROR)?;
    if let Some(filter) = filter {
        sites.retain(|(_, name, _)| name.to_lowercase().contains(&filter.to_lowercase()));
    }
    Ok(
        json!({"sites":sites.into_iter().map(|(id,name,url)| json!({"id":id,"name":name,"url":url})).collect::<Vec<_>>() }),
    )
}

fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE groups(name TEXT PRIMARY KEY); CREATE TABLE environments(group_name TEXT, name TEXT); CREATE TABLE variables(group_name TEXT, env_name TEXT, key TEXT, value TEXT); CREATE TABLE sites(id TEXT PRIMARY KEY, name TEXT, url TEXT, account TEXT, credential_ref TEXT);").unwrap();
        ensure_schema(&conn).unwrap();
        conn.execute_batch("INSERT INTO groups VALUES ('g1'),('g2'); INSERT INTO environments VALUES ('g1','dev'),('g1','prod'),('g2','dev'); INSERT INTO variables VALUES ('g1','dev','TOKEN','PRIVATE_VALUE'),('g1','prod','LIVE_KEY','PROD_VALUE'),('g2','dev','OTHER','OTHER_VALUE'); INSERT INTO sites VALUES ('s1','Docs','https://docs.example.test/','ACCOUNT_SECRET','CREDENTIAL_REF'),('s2','Docs','https://docs-two.example.test/','ACCOUNT_SECRET_2','CREDENTIAL_REF_2');").unwrap();
        conn
    }

    fn activate(conn: &mut Connection) {
        save_profile(
            conn,
            McpProfile {
                id: PROFILE_ID.into(),
                name: "test-agent".into(),
                environments: vec![EnvScope {
                    group: "g1".into(),
                    environment: "dev".into(),
                }],
                sites: vec!["s1".into(), "s2".into()],
            },
        )
        .unwrap();
        set_enabled(conn, true).unwrap();
    }

    #[test]
    fn stdio_protocol_filters_scope_and_never_returns_secret_fields() {
        let mut conn = db();
        activate(&mut conn);
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"list_variable_names\",\"arguments\":{\"group\":\"g1\",\"environment\":\"dev\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"list_variable_names\",\"arguments\":{\"group\":\"g1\",\"environment\":\"prod\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"tools/call\",\"params\":{\"name\":\"list_sites\",\"arguments\":{\"name\":\"Docs\"}}}\n"
        );
        let mut output = Vec::new();
        serve(&mut conn, input.as_bytes(), &mut output, PROFILE_ID, || {
            true
        })
        .unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("TOKEN"));
        assert!(output.contains("https://docs.example.test/"));
        assert!(output.contains("https://docs-two.example.test/"));
        for secret in [
            "PRIVATE_VALUE",
            "PROD_VALUE",
            "OTHER_VALUE",
            "ACCOUNT_SECRET",
            "CREDENTIAL_REF",
        ] {
            assert!(!output.contains(secret));
        }
        assert!(output.contains("requested resource is outside this profile's scope"));
        let lines = output.lines().collect::<Vec<_>>();
        assert_eq!(lines.len(), 5);
    }

    #[test]
    fn disabled_and_revoked_profiles_reject_old_stdio_process_requests() {
        let mut conn = db();
        activate(&mut conn);
        let first = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\n";
        let mut out = Vec::new();
        serve(&mut conn, first.as_bytes(), &mut out, PROFILE_ID, || true).unwrap();
        set_enabled(&mut conn, false).unwrap();
        let mut out = Vec::new();
        serve(&mut conn, first.as_bytes(), &mut out, PROFILE_ID, || true).unwrap();
        assert!(String::from_utf8(out)
            .unwrap()
            .contains("disabled or revoked"));
        set_enabled(&mut conn, true).unwrap();
        revoke_profile(&mut conn).unwrap();
        let mut out = Vec::new();
        serve(&mut conn, first.as_bytes(), &mut out, PROFILE_ID, || true).unwrap();
        assert!(String::from_utf8(out)
            .unwrap()
            .contains("disabled or revoked"));
    }

    #[test]
    fn in_flight_result_is_discarded_when_session_changes_before_response() {
        let mut conn = db();
        activate(&mut conn);
        let input = "{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"tools/call\",\"params\":{\"name\":\"list_variable_names\",\"arguments\":{\"group\":\"g1\",\"environment\":\"dev\"}}}\n";
        let mut checks = 0;
        let mut output = Vec::new();
        serve(&mut conn, input.as_bytes(), &mut output, PROFILE_ID, || {
            checks += 1;
            checks == 1
        })
        .unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("authorization changed during request"));
        assert!(!output.contains("TOKEN"));
        assert!(!output.contains("PRIVATE_VALUE"));
    }

    #[test]
    fn concurrent_desktop_starts_publish_only_the_lock_owner_generation() {
        let temp = tempfile::Builder::new()
            .prefix("mcp-concurrent-starts")
            .tempdir()
            .unwrap();
        let dir = temp.path().join(".clicky");
        std::fs::create_dir_all(&dir).unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let start = |barrier: std::sync::Arc<std::sync::Barrier>| {
            let dir = dir.clone();
            std::thread::spawn(move || {
                barrier.wait();
                start_desktop_session_at(&dir)
            })
        };
        let first = start(std::sync::Arc::clone(&barrier));
        let second = start(barrier);
        let first = first.join().unwrap();
        let second = second.join().unwrap();
        assert_ne!(first.is_ok(), second.is_ok());
        let session = first.ok().or_else(|| second.ok()).unwrap();
        let stored = Connection::open(dir.join("mcp-session.sqlite3"))
            .unwrap()
            .query_row(
                "SELECT generation FROM mcp_desktop_session WHERE singleton = 1",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap();
        assert_eq!(stored, session.generation());
    }

    #[test]
    fn desktop_session_lock_is_live_until_drop_and_generation_rejects_stale_children() {
        let guard = crate::service::test_support::DataDirGuard::new("mcp-session-liveness");
        std::fs::create_dir_all(guard.root.path().join(".clicky")).unwrap();
        let first = start_desktop_session().unwrap();
        let old_generation = first.generation().to_owned();
        assert!(desktop_session_active(&old_generation));
        assert!(start_desktop_session().is_err());
        assert_eq!(
            current_generation().as_deref(),
            Some(old_generation.as_str())
        );
        drop(first);
        assert!(!desktop_session_active(&old_generation));
        let next = start_desktop_session().unwrap();
        assert_ne!(old_generation, next.generation());
        assert!(!desktop_session_active(&old_generation));
        assert!(desktop_session_active(next.generation()));
    }

    #[test]
    fn settings_default_to_disabled_and_scope_changes_increment_version() {
        let mut conn = db();
        let default = settings(&conn).unwrap();
        assert!(!default.enabled);
        assert_eq!(default.authorization_version, 1);
        assert_eq!(
            set_enabled(&mut conn, false).unwrap().authorization_version,
            1
        );
        activate(&mut conn);
        let active = settings(&conn).unwrap();
        assert!(active.enabled);
        assert_eq!(
            set_enabled(&mut conn, true).unwrap().authorization_version,
            active.authorization_version
        );
    }
}
