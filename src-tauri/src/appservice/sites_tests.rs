use super::*;
use crate::domain::{ExportRequest, ImportConflictStrategy, ImportRequest, ImportTargetMode};
use crate::service::test_support::{DataDirGuard, SYSTEM};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

const ORIGINAL: &str = "p28-fixture-only-pass-16ae";
const REPLACEMENT: &str = "p28-fixture-only-pass-a792";
const TOKEN: &str = "p28-fixture-only-token-71cd";

#[derive(Default)]
struct TestVault {
    entries: RefCell<HashMap<String, String>>,
    read_error: Cell<Option<VaultError>>,
    write_error: Cell<Option<VaultError>>,
    fail_after_write: Cell<bool>,
    delete_error: Cell<Option<VaultError>>,
    reads: Cell<usize>,
    writes: Cell<usize>,
    deletes: Cell<usize>,
}

impl CredentialVault for TestVault {
    fn write(&self, reference: &str, password: &str) -> Result<(), VaultError> {
        self.writes.set(self.writes.get() + 1);
        if let Some(error) = self.write_error.get() {
            return Err(error);
        }
        self.entries
            .borrow_mut()
            .insert(reference.into(), password.into());
        if self.fail_after_write.get() {
            Err(VaultError::Denied)
        } else {
            Ok(())
        }
    }

    fn read(&self, reference: &str) -> Result<String, VaultError> {
        self.reads.set(self.reads.get() + 1);
        if let Some(error) = self.read_error.get() {
            return Err(error);
        }
        self.entries
            .borrow()
            .get(reference)
            .cloned()
            .ok_or(VaultError::Missing)
    }

    fn delete(&self, reference: &str) -> Result<(), VaultError> {
        self.deletes.set(self.deletes.get() + 1);
        if let Some(error) = self.delete_error.get() {
            return Err(error);
        }
        self.entries
            .borrow_mut()
            .remove(reference)
            .map(|_| ())
            .ok_or(VaultError::Missing)
    }
}

fn fixture() -> (DataDirGuard, Connection, TestVault) {
    let guard = DataDirGuard::new("clicky-p28-sites");
    let conn = open_db().unwrap();
    storage_service::ensure_db_schema(&conn).unwrap();
    sites::ensure_schema(&conn).unwrap();
    (guard, conn, TestVault::default())
}

fn input(id: Option<&str>, password: PasswordChange) -> SiteInput {
    SiteInput {
        id: id.map(str::to_owned),
        name: "文档站".into(),
        url: "https://docs.example.test/guide".into(),
        category: "协作平台".into(),
        account: "fixture-account-443".into(),
        password,
    }
}

fn set(value: &str) -> PasswordChange {
    PasswordChange::Set {
        value: value.into(),
    }
}

fn create(conn: &mut Connection, vault: &TestVault, password: PasswordChange) -> String {
    save(conn, vault, input(None, password)).unwrap();
    list(conn).unwrap().sites.into_iter().next().unwrap().id
}

fn reference(conn: &Connection, id: &str) -> String {
    sites::credential_ref(conn, id).unwrap().unwrap().unwrap()
}

fn expect_error<T>(result: SiteResult<T>, code: &str) {
    assert_eq!(result.err(), Some(code));
}

fn assert_password(conn: &mut Connection, vault: &TestVault, id: &str, expected: &str) {
    assert!(reveal(conn, vault, id).unwrap() == expected);
}

fn assert_clean_artifacts(path: &Path) {
    for entry in fs::read_dir(path).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            assert_clean_artifacts(&entry.path());
        } else {
            let bytes = fs::read(entry.path()).unwrap();
            for marker in [ORIGINAL, REPLACEMENT, TOKEN] {
                assert!(
                    !bytes
                        .windows(marker.len())
                        .any(|part| part == marker.as_bytes()),
                    "credential fixture found in {}",
                    entry.path().display()
                );
            }
        }
    }
}

#[test]
fn public_url_uses_syntax_only_and_never_echoes_rejected_input() {
    for url in [
        "https://example.test:8443/docs",
        "HTTP://EXAMPLE.TEST/",
        "https://8.8.8.8/docs",
        "https://[2606:4700:4700::1111]/",
        "https://例子.example/入口",
        "https://example.test/path@segment",
    ] {
        assert!(public_url(url).is_ok());
    }
    for url in [
        "ftp://example.test",
        "https:example.test",
        "https:///example.test",
        "//example.test",
        "https://@example.test",
        "https://user@example.test",
        "https://name:fixture@example.test",
        "https://user%40example.test",
        "https://example.test?",
        "https://example.test#",
        "https://example.test/\\unsafe",
        "https://exam\tple.test",
        "http://localhost.",
        "http://localhost.localdomain",
        "https://.example.test/",
        "https://example.test../",
        "http://host.local",
        "http://host.internal",
        "http://nas",
        "http://host.home.arpa",
        "http://127.0.0.1",
        "http://0177.1",
        "http://0x7f000001",
        "http://192.168.20.1",
        "http://172.16.1.1",
        "http://10.8.0.5",
        "http://100.100.20.20",
        "http://169.254.169.254",
        "http://[::1]",
        "http://[::ffff:127.0.0.1]",
        "http://[fc00::1]",
        "http://[fe80::1]",
        "http://1.1.1.1:65536",
        "https://example.test:0/",
    ] {
        assert_eq!(public_url(url).unwrap_err(), INVALID_URL);
    }
}

#[test]
fn additive_migration_reopens_and_preserves_tray_environment_and_import_export() {
    let guard = DataDirGuard::new("clicky-p28-legacy");
    let conn = storage_service::open_db().unwrap();
    conn.execute_batch(
        "CREATE TABLE groups (name TEXT PRIMARY KEY, description TEXT);
         CREATE TABLE environments (group_name TEXT NOT NULL, name TEXT NOT NULL, description TEXT,
           hooks_post_json TEXT, PRIMARY KEY (group_name, name),
           FOREIGN KEY(group_name) REFERENCES groups(name) ON DELETE CASCADE);
         CREATE TABLE variables (group_name TEXT NOT NULL, env_name TEXT NOT NULL, key TEXT NOT NULL,
           value TEXT NOT NULL, PRIMARY KEY (group_name, env_name, key),
           FOREIGN KEY(group_name, env_name) REFERENCES environments(group_name, name) ON DELETE CASCADE);
         INSERT INTO groups VALUES ('legacy', 'Old group');
         INSERT INTO environments VALUES ('legacy', 'dev', 'Old dev', NULL), ('legacy', 'sit', 'Old sit', NULL);
         INSERT INTO variables VALUES ('legacy', 'dev', 'P28_LABEL', 'old-dev'), ('legacy', 'sit', 'P28_LABEL', 'old-sit');",
    ).unwrap();
    let before =
        serde_json::to_value(storage_service::load_config_from_db(&conn).unwrap()).unwrap();
    drop(conn);
    let backup = guard.root.path().join("pre-upgrade.db");
    fs::copy(storage_service::db_path().unwrap(), &backup).unwrap();
    let tray = crate::AppRuntimeState::default();
    crate::remember_recent_env(&tray, "legacy", "dev");
    crate::service::log_service::init().unwrap();

    crate::init_storage().unwrap();
    crate::init_storage().unwrap();
    let mut conn = open_db().unwrap();
    assert_eq!(
        serde_json::to_value(storage_service::load_config_from_db(&conn).unwrap()).unwrap(),
        before
    );
    let vault = TestVault::default();
    let id = create(&mut conn, &vault, set(ORIGINAL));
    let mut duplicate = input(None, PasswordChange::Keep);
    duplicate.account = "second-fixture-account".into();
    save(&mut conn, &vault, duplicate).unwrap();
    let mut bad = input(None, set(REPLACEMENT));
    bad.url = format!("https://docs.example.test/guide?key={TOKEN}");
    expect_error(save(&mut conn, &vault, bad), INVALID_URL);
    drop(conn);
    crate::init_storage().unwrap();

    let mut conn = open_db().unwrap();
    let list_before = serde_json::to_value(list(&conn).unwrap()).unwrap();
    assert_eq!(
        list_before["categories"],
        serde_json::json!(["研发工具", "服务器", "协作平台"])
    );
    assert_eq!(list_before["sites"].as_array().unwrap().len(), 2);
    assert_eq!(
        list_before["sites"][0]["url"],
        list_before["sites"][1]["url"]
    );
    let serialized = list_before.to_string();
    assert!(!serialized.contains(ORIGINAL));
    assert!(!serialized.contains(&reference(&conn, &id)));
    assert_eq!(
        url_to_open(&conn, &id).unwrap(),
        "https://docs.example.test/guide"
    );
    assert_eq!(vault.reads.get(), 0);

    let restored_tray = crate::AppRuntimeState::default();
    restored_tray.load_from_disk().unwrap();
    assert_eq!(
        crate::current_recent_env(&restored_tray),
        crate::current_recent_env(&tray)
    );
    let yaml = guard.root.path().join("export.yaml").display().to_string();
    crate::appservice::export_config_flow(ExportRequest {
        output_path: yaml.clone(),
        group_names: Vec::new(),
    })
    .unwrap();
    let exported = fs::read_to_string(&yaml).unwrap();
    assert!(!exported.contains("fixture-account"));
    assert!(!exported.contains("docs.example.test"));
    let request = || ImportRequest {
        input_path: yaml.clone(),
        target_mode: ImportTargetMode::KeepGroups,
        target_group: None,
        conflict_strategy: ImportConflictStrategy::OverwriteExisting,
        dry_run: false,
    };
    crate::appservice::preview_import_config_flow(request()).unwrap();
    crate::appservice::import_config_flow(request()).unwrap();
    let apply = crate::appservice::apply_environment_flow(
        "legacy".into(),
        "sit".into(),
        "persistent".into(),
    )
    .unwrap();
    assert_eq!(apply.summary.success, 1);
    SYSTEM.with_borrow(|system| {
        assert_eq!(
            system.variables,
            HashMap::from([("P28_LABEL".into(), "old-sit".into())])
        )
    });
    assert_eq!(
        serde_json::to_value(list(&conn).unwrap()).unwrap(),
        list_before
    );
    assert_eq!(vault.reads.get(), 0);
    assert_password(&mut conn, &vault, &id, ORIGINAL);
    drop(conn);
    let original_db = Connection::open(backup).unwrap();
    assert_eq!(
        serde_json::to_value(storage_service::load_config_from_db(&original_db).unwrap()).unwrap(),
        before
    );
    assert_clean_artifacts(guard.root.path());
    assert!(
        !std::env::vars_os().any(|(_, value)| [ORIGINAL, REPLACEMENT, TOKEN]
            .iter()
            .any(|marker| value.to_string_lossy().contains(marker)))
    );
}

#[test]
fn explicit_reveal_is_the_only_read_and_native_vault_is_disabled_in_tests() {
    let (_guard, mut conn, vault) = fixture();
    let id = create(&mut conn, &vault, set(ORIGINAL));
    let invalid_request = serde_json::json!({"password": {"action": TOKEN}});
    expect_error(
        crate::controller::sites::save_site(invalid_request),
        "invalid_site_input",
    );
    let mut metadata = input(Some(&id), PasswordChange::Keep);
    metadata.account = "new-fixture-account".into();
    save(&mut conn, &vault, metadata).unwrap();
    list(&conn).unwrap();
    url_to_open(&conn, &id).unwrap();
    retry_cleanup(&mut conn, &vault).unwrap();
    assert_eq!(
        (vault.writes.get(), vault.reads.get(), vault.deletes.get()),
        (1, 0, 0)
    );
    expect_error(
        crate::controller::sites::reveal_site_password(id.clone()),
        "site_vault_unavailable",
    );
    expect_error(
        save(
            &mut conn,
            &crate::service::credential_vault::SystemCredentialVault,
            input(Some(&id), set(REPLACEMENT)),
        ),
        "site_vault_unavailable",
    );
    assert!(!list(&conn).unwrap().cleanup_pending);
    vault.read_error.set(Some(VaultError::Denied));
    expect_error(reveal(&mut conn, &vault, &id), "site_vault_denied");
    vault.read_error.set(None);
    assert_password(&mut conn, &vault, &id, ORIGINAL);
    assert_eq!(vault.reads.get(), 2);
}

#[test]
fn replacement_keeps_the_old_password_after_denial_uncertain_write_and_sql_failure() {
    let (guard, mut conn, vault) = fixture();
    let id = create(&mut conn, &vault, set(ORIGINAL));
    let old = reference(&conn, &id);
    let update = || input(Some(&id), set(REPLACEMENT));
    vault.write_error.set(Some(VaultError::Denied));
    expect_error(save(&mut conn, &vault, update()), "site_vault_denied");
    vault.write_error.set(None);
    vault.fail_after_write.set(true);
    expect_error(save(&mut conn, &vault, update()), "site_vault_denied");
    vault.fail_after_write.set(false);
    conn.execute_batch("CREATE TRIGGER abort_update BEFORE UPDATE ON sites BEGIN SELECT RAISE(ABORT, 'fixture'); END;").unwrap();
    expect_error(save(&mut conn, &vault, update()), STORAGE);
    conn.execute_batch("DROP TRIGGER abort_update;").unwrap();
    assert_eq!(reference(&conn, &id), old);
    assert_eq!(vault.deletes.get(), 0);
    assert_password(&mut conn, &vault, &id, ORIGINAL);
    drop(conn);

    let mut conn = open_db().unwrap();
    assert!(list(&conn).unwrap().cleanup_pending);
    assert_eq!(sites::pending_refs(&conn).unwrap().len(), 3);
    assert!(!retry_cleanup(&mut conn, &vault).unwrap().cleanup_pending);
    assert_eq!(vault.entries.borrow().len(), 1);
    assert_password(&mut conn, &vault, &id, ORIGINAL);
    vault.delete_error.set(Some(VaultError::Denied));
    assert!(save(&mut conn, &vault, update()).unwrap().cleanup_pending);
    assert_ne!(reference(&conn, &id), old);
    assert_password(&mut conn, &vault, &id, REPLACEMENT);
    assert!(vault.entries.borrow().contains_key(&old));
    vault.delete_error.set(None);
    assert!(!retry_cleanup(&mut conn, &vault).unwrap().cleanup_pending);
    assert_eq!(vault.entries.borrow().len(), 1);
    assert!(!vault.entries.borrow().contains_key(&old));
    assert_clean_artifacts(guard.root.path());
}

#[test]
fn removal_and_delete_keep_old_credentials_on_sql_failure_then_retry_after_reopen() {
    let (_guard, mut conn, vault) = fixture();
    let id = create(&mut conn, &vault, set(ORIGINAL));
    let remove = || input(Some(&id), PasswordChange::Remove);
    conn.execute_batch("CREATE TRIGGER abort_queue BEFORE INSERT ON site_credential_cleanup BEGIN SELECT RAISE(ABORT, 'fixture'); END;").unwrap();
    expect_error(save(&mut conn, &vault, remove()), STORAGE);
    expect_error(delete(&mut conn, &vault, &id), STORAGE);
    assert_eq!(vault.deletes.get(), 0);
    assert_password(&mut conn, &vault, &id, ORIGINAL);
    conn.execute_batch("DROP TRIGGER abort_queue;").unwrap();

    vault.delete_error.set(Some(VaultError::Denied));
    assert!(save(&mut conn, &vault, remove()).unwrap().cleanup_pending);
    assert!(!list(&conn).unwrap().sites[0].has_password);
    expect_error(reveal(&mut conn, &vault, &id), "site_password_missing");
    assert_eq!(vault.reads.get(), 1);
    drop(conn);
    let mut conn = open_db().unwrap();
    assert!(retry_cleanup(&mut conn, &vault).unwrap().cleanup_pending);
    vault.delete_error.set(None);
    assert!(!retry_cleanup(&mut conn, &vault).unwrap().cleanup_pending);
    save(&mut conn, &vault, input(Some(&id), set(REPLACEMENT))).unwrap();

    // Force a rollback after the vault was deleted and before the queue is cleared.
    conn.execute_batch("CREATE TRIGGER abort_ack BEFORE DELETE ON site_credential_cleanup BEGIN SELECT RAISE(ABORT, 'fixture'); END;").unwrap();
    assert!(delete(&mut conn, &vault, &id).unwrap().cleanup_pending);
    assert!(list(&conn).unwrap().sites.is_empty());
    assert!(vault.entries.borrow().is_empty());
    drop(conn);
    let mut conn = open_db().unwrap();
    conn.execute_batch("DROP TRIGGER abort_ack;").unwrap();
    assert!(!retry_cleanup(&mut conn, &vault).unwrap().cleanup_pending);
    let deletes = vault.deletes.get();
    assert!(!retry_cleanup(&mut conn, &vault).unwrap().cleanup_pending);
    assert_eq!(vault.deletes.get(), deletes);
}

#[test]
fn concurrent_cleanup_cannot_delete_a_staged_or_still_referenced_credential() {
    let (_guard, mut writer, vault) = fixture();
    let id = create(&mut writer, &vault, set(ORIGINAL));
    let old = reference(&writer, &id);
    let mut cleanup = open_db().unwrap();
    cleanup.busy_timeout(Duration::ZERO).unwrap();

    // Simulate a crash-recovery entry still visible to a concurrent connection while
    // an update holds the write lock and has written to the external vault.
    let staged = Uuid::new_v4().to_string();
    sites::queue_cleanup(&writer, &staged).unwrap();
    let tx = writer.transaction_with_behavior(Immediate).unwrap();
    vault.write(&staged, REPLACEMENT).unwrap();
    assert!(retry_cleanup(&mut cleanup, &vault).unwrap().cleanup_pending);
    assert_eq!(vault.deletes.get(), 0);
    db(sites::save(
        &tx,
        &id,
        &input(Some(&id), PasswordChange::Keep),
        Some(&staged),
    ))
    .unwrap();
    sites::forget_cleanup(&tx, &staged).unwrap();
    sites::queue_cleanup(&tx, &old).unwrap();
    // A stale marker for a now-live credential must also be harmless.
    sites::queue_cleanup(&tx, &staged).unwrap();
    tx.commit().unwrap();

    assert!(!retry_cleanup(&mut cleanup, &vault).unwrap().cleanup_pending);
    assert_eq!(vault.deletes.get(), 1);
    assert_password(&mut cleanup, &vault, &id, REPLACEMENT);
    assert_eq!(vault.entries.borrow().len(), 1);
    assert!(!vault.entries.borrow().contains_key(&old));
}

#[test]
fn process_restart_recovers_interrupted_credential_operations() {
    use std::io::Write;
    use std::process::{self, Command};

    struct InterruptVault;

    impl InterruptVault {
        fn interrupt(operation: &str, reference: &str) -> ! {
            // The parent models the external vault in memory; only an opaque ref crosses the pipe.
            let mut stdout = std::io::stdout().lock();
            writeln!(stdout, "P28_VAULT_{operation}={reference}").unwrap();
            stdout.flush().unwrap();
            process::exit(73);
        }
    }

    impl CredentialVault for InterruptVault {
        fn write(&self, reference: &str, _password: &str) -> Result<(), VaultError> {
            Self::interrupt("WRITE", reference)
        }

        fn read(&self, _reference: &str) -> Result<String, VaultError> {
            panic!("recovery must not read a password")
        }

        fn delete(&self, reference: &str) -> Result<(), VaultError> {
            Self::interrupt("DELETE", reference)
        }
    }

    if let Some(path) = std::env::var_os("P28_CRASH_FIXTURE_DATABASE") {
        let path = fs::canonicalize(path).unwrap();
        let sandbox = fs::canonicalize(std::env::temp_dir()).unwrap();
        let mut parts = path.strip_prefix(sandbox).unwrap().iter();
        assert!(parts
            .next()
            .unwrap()
            .to_string_lossy()
            .starts_with("clicky-p28-sites"));
        assert_eq!(parts.next(), Some(std::ffi::OsStr::new(".clicky")));
        assert_eq!(parts.next(), Some(std::ffi::OsStr::new("environments.db")));
        assert!(parts.next().is_none());
        let mut conn = Connection::open(path).unwrap();
        let id = list(&conn).unwrap().sites.remove(0).id;
        match std::env::var("P28_CRASH_FIXTURE_STAGE").unwrap().as_str() {
            "WRITE" => {
                save(
                    &mut conn,
                    &InterruptVault,
                    input(Some(&id), set(REPLACEMENT)),
                )
                .unwrap();
            }
            "DELETE" => {
                delete(&mut conn, &InterruptVault, &id).unwrap();
            }
            _ => panic!("unexpected fixture stage"),
        }
        panic!("fixture did not reach the interruption point");
    }

    let (guard, mut conn, vault) = fixture();
    let id = create(&mut conn, &vault, set(ORIGINAL));
    let live = reference(&conn, &id);
    let launch = |stage| {
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "appservice::sites::tests::process_restart_recovers_interrupted_credential_operations", "--test-threads=1"])
            .env("P28_CRASH_FIXTURE_DATABASE", storage_service::db_path().unwrap())
            .env("P28_CRASH_FIXTURE_STAGE", stage)
            .output().unwrap();
        assert_eq!(child.status.code(), Some(73));
        let stdout = std::str::from_utf8(&child.stdout).unwrap();
        let prefix = format!("P28_VAULT_{stage}=");
        let reference = stdout
            .lines()
            .find_map(|line| line.split_once(&prefix).map(|(_, reference)| reference))
            .unwrap();
        assert!(Uuid::parse_str(reference).is_ok());
        reference.to_owned()
    };
    drop(conn);

    let candidate = launch("WRITE");
    vault.write(&candidate, REPLACEMENT).unwrap();
    let mut conn = open_db().unwrap();
    assert_eq!(reference(&conn, &id), live);
    assert!(list(&conn).unwrap().cleanup_pending);
    assert!(!retry_cleanup(&mut conn, &vault).unwrap().cleanup_pending);
    assert_password(&mut conn, &vault, &id, ORIGINAL);
    drop(conn);

    let deleted = launch("DELETE");
    assert_eq!(deleted, live);
    vault.delete(&deleted).unwrap();
    let mut conn = open_db().unwrap();
    assert!(list(&conn).unwrap().sites.is_empty());
    assert!(list(&conn).unwrap().cleanup_pending);
    assert!(!retry_cleanup(&mut conn, &vault).unwrap().cleanup_pending);
    assert_clean_artifacts(guard.root.path());
}

#[test]
fn public_url_limits_idna_ascii_hostname_to_253_bytes_excluding_one_root_dot() {
    let ascii_label = "a".repeat(63);
    let unicode_label = "é".repeat(57);
    let canonical = Url::parse(&format!("https://{unicode_label}.test/")).unwrap();
    assert_eq!(
        canonical
            .host_str()
            .unwrap()
            .split('.')
            .next()
            .unwrap()
            .len(),
        63
    );
    for first in [&ascii_label, &unicode_label] {
        let longest = format!("{first}.{ascii_label}.{ascii_label}.{}", "b".repeat(61));
        let overlong = format!("{longest}b");
        for root in ["", "."] {
            let valid = public_url(&format!("https://{longest}{root}/docs")).unwrap();
            let valid = Url::parse(&valid).unwrap();
            assert_eq!(valid.host_str().unwrap().trim_end_matches('.').len(), 253);
            assert_eq!(
                public_url(&format!("https://{overlong}{root}/docs")),
                Err(INVALID_URL)
            );
        }
    }
}

#[test]
fn failed_startup_site_migration_can_be_retried_without_restart() {
    let _guard = DataDirGuard::new("clicky-p28-migration-retry");
    let conn = open_db().unwrap();
    storage_service::ensure_db_schema(&conn).unwrap();
    conn.execute_batch(
        "INSERT INTO groups VALUES ('pre-p28', 'keep');
         INSERT INTO environments VALUES ('pre-p28', 'dev', NULL, NULL);
         INSERT INTO variables VALUES ('pre-p28', 'dev', 'P28_MIGRATION_SAMPLE', 'preserved');
         CREATE TABLE site_categories (name TEXT PRIMARY KEY NOT NULL, position INTEGER NOT NULL);
         CREATE TRIGGER block_category_migration BEFORE INSERT ON site_categories
             BEGIN SELECT RAISE(ABORT, 'migration fixture'); END;",
    )
    .unwrap();
    let previous =
        serde_json::to_value(storage_service::load_config_from_db(&conn).unwrap()).unwrap();
    assert_eq!(
        crate::init_storage().err().as_deref(),
        Some("failed to initialize website storage")
    );
    expect_error(crate::controller::sites::list_sites(), STORAGE);
    expect_error(crate::controller::sites::retry_site_storage(), STORAGE);
    let site_tables: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name IN ('sites', 'site_credential_cleanup')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(site_tables, 0);
    conn.execute_batch("DROP TRIGGER block_category_migration;")
        .unwrap();
    assert_eq!(
        crate::controller::sites::retry_site_storage()
            .unwrap()
            .categories
            .len(),
        3
    );
    crate::controller::sites::save_site(serde_json::json!({
        "id": null, "name": "Migration fixture", "category": "协作平台", "url": "https://example.test/",
        "account": "fixture", "password": { "action": "keep" },
    })).unwrap();
    for _ in 0..2 {
        let recovered = crate::controller::sites::retry_site_storage().unwrap();
        assert_eq!(recovered.sites.len(), 1);
        assert_eq!(recovered.categories, ["研发工具", "服务器", "协作平台"]);
        assert_eq!(
            serde_json::to_value(storage_service::load_config_from_db(&conn).unwrap()).unwrap(),
            previous
        );
    }
}
