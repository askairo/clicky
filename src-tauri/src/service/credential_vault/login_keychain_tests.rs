use super::*;
use crate::appservice::sites;
use crate::domain::sites::{PasswordChange, SiteInput};
use crate::service::{site_storage, test_support::DataDirGuard};
use std::cell::{Cell, RefCell};
use std::collections::{hash_map::Entry, HashMap};

const ORIGINAL: &str = "p28-r2-memory-original";
const REPLACEMENT: &str = "p28-r2-memory-replacement";

#[derive(Default)]
struct MemoryKeychain {
    operations: RefCell<Vec<(&'static str, PathBuf)>>,
    entries: RefCell<HashMap<(PathBuf, String), String>>,
    open_error: Cell<Option<KeychainError>>,
    locked: Cell<bool>,
    lock_during_miss: Cell<bool>,
}

impl MemoryKeychain {
    fn record(&self, operation: &'static str, scope: &Path) {
        self.operations
            .borrow_mut()
            .push((operation, scope.to_owned()));
    }
}

impl KeychainApi for MemoryKeychain {
    type Scope = PathBuf;

    fn open(&self, path: &Path) -> Result<Self::Scope, KeychainError> {
        self.record("open", path);
        self.open_error
            .take()
            .map_or_else(|| Ok(path.to_owned()), Err)
    }

    fn check_readable(&self, _: &Self::Scope) -> Result<(), KeychainError> {
        if self.locked.get() {
            Err(KeychainError::Denied)
        } else {
            Ok(())
        }
    }

    fn add(
        &self,
        scope: &Self::Scope,
        reference: &str,
        password: &str,
    ) -> Result<(), KeychainError> {
        self.record("add", scope);
        match self
            .entries
            .borrow_mut()
            .entry((scope.clone(), reference.into()))
        {
            Entry::Occupied(_) => Err(KeychainError::DuplicateItem),
            Entry::Vacant(entry) => {
                entry.insert(password.into());
                Ok(())
            }
        }
    }

    fn copy(&self, scope: &Self::Scope, reference: &str) -> Result<String, KeychainError> {
        self.record("copy", scope);
        self.entries
            .borrow()
            .get(&(scope.clone(), reference.into()))
            .cloned()
            .ok_or(KeychainError::ItemNotFound)
    }

    fn update(
        &self,
        scope: &Self::Scope,
        reference: &str,
        password: &str,
    ) -> Result<(), KeychainError> {
        self.record("update", scope);
        let mut entries = self.entries.borrow_mut();
        *entries
            .get_mut(&(scope.clone(), reference.into()))
            .ok_or(KeychainError::ItemNotFound)? = password.into();
        Ok(())
    }

    fn delete(&self, scope: &Self::Scope, reference: &str) -> Result<(), KeychainError> {
        self.record("delete", scope);
        if self
            .entries
            .borrow_mut()
            .remove(&(scope.clone(), reference.into()))
            .is_some()
        {
            return Ok(());
        }
        if self.lock_during_miss.get() {
            self.locked.set(true);
        }
        Err(KeychainError::ItemNotFound)
    }
}

#[test]
fn fixed_login_scope_for_add_copy_update_and_delete() {
    let temp = tempfile::tempdir().unwrap();
    let vault = LoginKeychain::new(MemoryKeychain::default(), temp.path());
    let login = temp.path().join("Library/Keychains/login.keychain-db");
    let other = temp.path().join("unrelated.keychain-db");
    vault
        .api
        .entries
        .borrow_mut()
        .insert((other.clone(), "entry".into()), ORIGINAL.into());
    assert_eq!(vault.read("entry"), Err(VaultError::Missing));
    vault.write("entry", ORIGINAL).unwrap();
    vault.write("entry", REPLACEMENT).unwrap();
    assert!(vault.read("entry").unwrap() == REPLACEMENT);
    vault.delete("entry").unwrap();
    assert_eq!(vault.delete("entry"), Err(VaultError::Missing));
    assert!(vault
        .api
        .entries
        .borrow()
        .contains_key(&(other, "entry".into())));
    let calls = vault.api.operations.borrow();
    assert!(calls.iter().all(|(_, path)| path == &login));
    assert_eq!(
        calls
            .iter()
            .map(|(operation, _)| *operation)
            .collect::<Vec<_>>(),
        [
            "open", "copy", "open", "add", "open", "add", "update", "open", "copy", "open",
            "delete", "open", "delete",
        ]
    );
}

#[test]
fn cleanup_persists_until_missing_is_confirmed_in_the_readable_scope() {
    let temp = DataDirGuard::new("clicky-p28-login-keychain");
    let vault = LoginKeychain::new(MemoryKeychain::default(), temp.root.path());
    let mut conn = sites::open_db().unwrap();
    site_storage::ensure_schema(&conn).unwrap();
    sites::save(
        &mut conn,
        &vault,
        SiteInput {
            id: None,
            name: "Login fixture".into(),
            url: "https://example.test/".into(),
            category: "研发工具".into(),
            account: "fixture".into(),
            password: PasswordChange::Set {
                value: ORIGINAL.into(),
            },
        },
    )
    .unwrap();
    let id = sites::list(&conn).unwrap().sites.remove(0).id;
    let live_ref = site_storage::credential_ref(&conn, &id)
        .unwrap()
        .unwrap()
        .unwrap();

    vault.api.open_error.set(Some(KeychainError::ItemNotFound));
    assert_eq!(
        sites::reveal(&mut conn, &vault, &id),
        Err("site_vault_unavailable")
    );
    assert_eq!(
        site_storage::credential_ref(&conn, &id).unwrap().flatten(),
        Some(live_ref.clone())
    );
    vault.api.locked.set(true);
    assert!(
        sites::delete(&mut conn, &vault, &id)
            .unwrap()
            .cleanup_pending
    );
    assert!(vault
        .api
        .entries
        .borrow()
        .keys()
        .any(|(_, key)| key == &live_ref));
    drop(conn);

    let mut conn = sites::open_db().unwrap();
    vault.api.open_error.set(Some(KeychainError::Unavailable));
    assert!(
        sites::retry_cleanup(&mut conn, &vault)
            .unwrap()
            .cleanup_pending
    );
    vault.api.locked.set(false);
    // The item disappeared independently, but the scope locks between the query and confirmation.
    vault.api.entries.borrow_mut().clear();
    vault.api.lock_during_miss.set(true);
    assert!(
        sites::retry_cleanup(&mut conn, &vault)
            .unwrap()
            .cleanup_pending
    );
    vault.api.locked.set(false);
    vault.api.lock_during_miss.set(false);
    assert!(
        !sites::retry_cleanup(&mut conn, &vault)
            .unwrap()
            .cleanup_pending
    );
}
