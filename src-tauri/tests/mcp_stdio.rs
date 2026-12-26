use rusqlite::Connection;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

struct Client {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
}

impl Client {
    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        let input = self.input.as_mut().unwrap();
        writeln!(input, "{request}").unwrap();
        input.flush().unwrap();
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn exit(&mut self) {
        if let Some(input) = self.input.as_mut() {
            writeln!(input, "{{\"jsonrpc\":\"2.0\",\"method\":\"exit\"}}").unwrap();
            input.flush().unwrap();
        }
    }

    fn finish(mut self) -> (std::process::ExitStatus, String) {
        self.input.take();
        let mut output = String::new();
        self.output.read_to_string(&mut output).unwrap();
        let status = self.child.wait().unwrap();
        (status, output)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn sandbox() -> (TempDir, Connection, Connection, Connection, String) {
    let root = tempfile::Builder::new()
        .prefix("clicky-mcp-stdio-")
        .tempdir()
        .unwrap();
    let data = root.path().join(".clicky");
    std::fs::create_dir_all(&data).unwrap();
    let conn = Connection::open(data.join("environments.db")).unwrap();
    conn.execute_batch("CREATE TABLE groups(name TEXT PRIMARY KEY, description TEXT); CREATE TABLE environments(group_name TEXT, name TEXT); CREATE TABLE variables(group_name TEXT, env_name TEXT, key TEXT, value TEXT); CREATE TABLE site_categories(name TEXT PRIMARY KEY, position INTEGER); CREATE TABLE sites(id TEXT PRIMARY KEY, name TEXT, url TEXT, category TEXT, account TEXT, credential_ref TEXT);
        INSERT INTO groups VALUES ('team-a',NULL),('team-b',NULL);
        INSERT INTO environments VALUES ('team-a','dev'),('team-a','prod'),('team-b','dev');
        INSERT INTO variables VALUES ('team-a','dev','PUBLIC_NAME','SYNTH_SECRET_A'),('team-a','prod','PRIVATE_NAME','SYNTH_SECRET_B'),('team-b','dev','OTHER_NAME','SYNTH_SECRET_C');
        INSERT INTO sites VALUES ('site-a','Docs','https://docs-a.example.test/','test','ACCOUNT_A','CRED_A'),('site-b','Docs','https://docs-b.example.test/','test','ACCOUNT_B','CRED_B');
        CREATE TABLE mcp_control (singleton INTEGER PRIMARY KEY CHECK(singleton=1), enabled INTEGER NOT NULL, authorization_version INTEGER NOT NULL);
        INSERT INTO mcp_control VALUES (1, 1, 3);
        CREATE TABLE mcp_profiles (profile_id TEXT PRIMARY KEY, name TEXT NOT NULL);
        INSERT INTO mcp_profiles VALUES ('default', 'Synthetic Agent');
        CREATE TABLE mcp_env_scopes (profile_id TEXT, group_name TEXT, env_name TEXT, PRIMARY KEY(profile_id, group_name, env_name));
        INSERT INTO mcp_env_scopes VALUES ('default', 'team-a', 'dev');
        CREATE TABLE mcp_site_scopes (profile_id TEXT, site_id TEXT, PRIMARY KEY(profile_id, site_id));
        INSERT INTO mcp_site_scopes VALUES ('default', 'site-a');").unwrap();
    let state = Connection::open(data.join("mcp-session.sqlite3")).unwrap();
    state.execute_batch("CREATE TABLE mcp_desktop_session(singleton INTEGER PRIMARY KEY CHECK(singleton = 1), generation TEXT NOT NULL); INSERT INTO mcp_desktop_session VALUES (1, 'session-A');").unwrap();
    let owner = Connection::open(data.join("mcp-session-owner.sqlite3")).unwrap();
    owner.execute_batch("BEGIN IMMEDIATE").unwrap();
    let generation_lock = Connection::open(data.join("mcp-session-session-A.sqlite3")).unwrap();
    generation_lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    (root, conn, owner, generation_lock, "session-A".into())
}

fn launch(root: &TempDir) -> Client {
    let child = Command::new(env!("CARGO_BIN_EXE_clicky"))
        .args(["--mcp-server", "--profile", "default"])
        .env("HOME", root.path())
        .env_remove("USERPROFILE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut child = child;
    let input = child.stdin.take().unwrap();
    let output = BufReader::new(child.stdout.take().unwrap());
    Client {
        child,
        input: Some(input),
        output,
    }
}

fn start_synthetic_session(root: &TempDir, generation: &str) -> (Connection, Connection) {
    let data = root.path().join(".clicky");
    let owner = Connection::open(data.join("mcp-session-owner.sqlite3")).unwrap();
    owner.execute_batch("BEGIN IMMEDIATE").unwrap();
    let generation_lock =
        Connection::open(data.join(format!("mcp-session-{generation}.sqlite3"))).unwrap();
    generation_lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    let state = Connection::open(data.join("mcp-session.sqlite3")).unwrap();
    state
        .execute(
            "UPDATE mcp_desktop_session SET generation = ?1 WHERE singleton = 1",
            [generation],
        )
        .unwrap();
    (owner, generation_lock)
}

#[test]
fn fresh_stdio_process_filters_scope_and_revokes_old_connection() {
    let (root, db, _owner, _generation_lock, _generation) = sandbox();
    let mut client = launch(&root);
    let init = client.request(1, "initialize", json!({"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"synthetic","version":"1"}}));
    assert_eq!(init["result"]["serverInfo"]["name"], "Clicky");
    let tool_list = client.request(2, "tools/list", json!({}));
    let tool_names = tool_list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        tool_names,
        vec![
            "list_environment_groups",
            "list_environments",
            "list_variable_names",
            "list_sites"
        ]
    );
    let listed = client.request(
        3,
        "tools/call",
        json!({"name":"list_variable_names","arguments":{"group":"team-a","environment":"dev"}}),
    );
    assert!(listed.to_string().contains("PUBLIC_NAME"));
    for secret in ["SYNTH_SECRET_A", "SYNTH_SECRET_B", "ACCOUNT_A", "CRED_A"] {
        assert!(!listed.to_string().contains(secret));
    }
    let denied = client.request(
        4,
        "tools/call",
        json!({"name":"list_variable_names","arguments":{"group":"team-a","environment":"prod"}}),
    );
    assert_eq!(denied["error"]["code"], -32002);
    let duplicate = client.request(
        5,
        "tools/call",
        json!({"name":"list_sites","arguments":{"name":"Docs"}}),
    );
    assert!(duplicate
        .to_string()
        .contains("https://docs-a.example.test/"));
    assert!(!duplicate
        .to_string()
        .contains("https://docs-b.example.test/"));

    db.execute("UPDATE mcp_control SET enabled = 0, authorization_version = authorization_version + 1 WHERE singleton = 1", []).unwrap();
    assert_eq!(
        client.request(6, "tools/list", json!({}))["error"]["code"],
        -32001
    );
    db.execute("UPDATE mcp_control SET enabled = 1, authorization_version = authorization_version + 1 WHERE singleton = 1", []).unwrap();
    db.execute(
        "DELETE FROM mcp_site_scopes WHERE profile_id = 'default'",
        [],
    )
    .unwrap();
    db.execute(
        "DELETE FROM mcp_env_scopes WHERE profile_id = 'default'",
        [],
    )
    .unwrap();
    db.execute("DELETE FROM mcp_profiles WHERE profile_id = 'default'", [])
        .unwrap();
    db.execute("UPDATE mcp_control SET authorization_version = authorization_version + 1 WHERE singleton = 1", []).unwrap();
    assert_eq!(
        client.request(7, "tools/list", json!({}))["error"]["code"],
        -32001
    );
    client.exit();
    assert!(client.child.wait().unwrap().success());
}

#[test]
fn app_restart_keeps_agent_config_stable_and_invalidates_old_server() {
    let (root, _db, owner, generation_lock, _) = sandbox();
    let mut old = launch(&root); // Same profile-only args as every later launch.
    assert_eq!(
        old.request(1, "initialize", json!({}))["result"]["serverInfo"]["name"],
        "Clicky"
    );
    drop(generation_lock);
    drop(owner);
    assert_eq!(
        old.request(2, "tools/list", json!({}))["error"]["code"],
        -32001
    );

    let (_next_owner, _next_generation_lock) = start_synthetic_session(&root, "session-B");
    assert_eq!(
        old.request(3, "tools/list", json!({}))["error"]["code"],
        -32001
    );
    let mut new = launch(&root); // Config remains only --mcp-server --profile default.
    assert_eq!(
        new.request(4, "initialize", json!({}))["result"]["serverInfo"]["name"],
        "Clicky"
    );
    for client in [&mut old, &mut new] {
        client.exit();
    }
    assert!(old.child.wait().unwrap().success());
    assert!(new.child.wait().unwrap().success());
}

#[test]
fn desktop_force_kill_releases_session_lock_and_old_server_fails_closed() {
    let (root, _db, owner, generation_lock, generation) = sandbox();
    drop(generation_lock);
    drop(owner);
    let session_dir = root.path().join(".clicky");
    let ready_path = root.path().join("holder-ready");
    let mut holder = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "hold_session_lock_for_test", "--nocapture"])
        .env("CLICKY_TEST_SESSION_DIR", &session_dir)
        .env("CLICKY_TEST_SESSION_GENERATION", &generation)
        .env("CLICKY_TEST_SESSION_READY", &ready_path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready_path.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    if !ready_path.exists() {
        let _ = holder.kill();
        let _ = holder.wait();
        panic!("isolated session lock holder did not start");
    }
    let mut client = launch(&root);
    assert_eq!(
        client.request(1, "initialize", json!({}))["result"]["serverInfo"]["name"],
        "Clicky"
    );
    holder.kill().unwrap();
    let _ = holder.wait();
    assert_eq!(
        client.request(2, "tools/list", json!({}))["error"]["code"],
        -32001
    );
    client.exit();
    assert!(client.child.wait().unwrap().success());
}

#[test]
fn app_down_rejects_launch_with_stable_profile_only_config() {
    let (root, _db, owner, generation_lock, _) = sandbox();
    drop(generation_lock);
    drop(owner);
    let client = launch(&root);
    let (status, stdout) = client.finish();
    assert_eq!(status.code(), Some(1));
    assert!(stdout.is_empty());
}

#[test]
fn disabled_by_default_stdio_process_refuses_initialize() {
    let (root, db, _owner, _generation_lock, _) = sandbox();
    db.execute("UPDATE mcp_control SET enabled = 0 WHERE singleton = 1", [])
        .unwrap();
    let mut client = launch(&root);
    assert_eq!(
        client.request(1, "initialize", json!({}))["error"]["code"],
        -32001
    );
}

#[test]
fn hold_session_lock_for_test() {
    let (Some(session_dir), Some(generation), Some(ready_path)) = (
        std::env::var_os("CLICKY_TEST_SESSION_DIR"),
        std::env::var("CLICKY_TEST_SESSION_GENERATION").ok(),
        std::env::var_os("CLICKY_TEST_SESSION_READY"),
    ) else {
        return;
    };
    let owner =
        Connection::open(std::path::PathBuf::from(&session_dir).join("mcp-session-owner.sqlite3"))
            .unwrap();
    owner.execute_batch("BEGIN IMMEDIATE").unwrap();
    let generation_lock = Connection::open(
        std::path::PathBuf::from(&session_dir).join(format!("mcp-session-{generation}.sqlite3")),
    )
    .unwrap();
    generation_lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    std::fs::write(ready_path, "locked").unwrap();
    loop {
        thread::sleep(Duration::from_secs(1));
    }
}
