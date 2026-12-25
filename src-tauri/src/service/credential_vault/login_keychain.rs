use super::{CredentialVault, VaultError};
use std::path::{Path, PathBuf};

const LOGIN_KEYCHAIN: &str = "Library/Keychains/login.keychain-db";

#[derive(Debug, PartialEq, Eq)]
pub(super) enum KeychainError {
    Unavailable,
    Denied,
    ItemNotFound,
    DuplicateItem,
}

pub(super) trait KeychainApi {
    type Scope;

    fn open(&self, path: &Path) -> Result<Self::Scope, KeychainError>;
    fn check_readable(&self, scope: &Self::Scope) -> Result<(), KeychainError>;
    fn add(
        &self,
        scope: &Self::Scope,
        reference: &str,
        password: &str,
    ) -> Result<(), KeychainError>;
    fn copy(&self, scope: &Self::Scope, reference: &str) -> Result<String, KeychainError>;
    fn update(
        &self,
        scope: &Self::Scope,
        reference: &str,
        password: &str,
    ) -> Result<(), KeychainError>;
    fn delete(&self, scope: &Self::Scope, reference: &str) -> Result<(), KeychainError>;
}

pub(super) struct LoginKeychain<A> {
    api: A,
    path: PathBuf,
}

impl<A: KeychainApi> LoginKeychain<A> {
    pub(super) fn new(api: A, home: &Path) -> Self {
        Self {
            api,
            path: home.join(LOGIN_KEYCHAIN),
        }
    }

    fn with_scope<T>(
        &self,
        operation: impl FnOnce(&A::Scope) -> Result<T, KeychainError>,
    ) -> Result<T, VaultError> {
        let scope = self.api.open(&self.path).map_err(scope_error)?;
        self.api.check_readable(&scope).map_err(scope_error)?;
        match operation(&scope) {
            Ok(value) => Ok(value),
            Err(KeychainError::ItemNotFound) => {
                // A store that was locked or became inaccessible cannot confirm absence.
                self.api.check_readable(&scope).map_err(scope_error)?;
                Err(VaultError::Missing)
            }
            Err(error) => Err(scope_error(error)),
        }
    }
}

fn scope_error(error: KeychainError) -> VaultError {
    match error {
        KeychainError::Unavailable | KeychainError::ItemNotFound => VaultError::Unavailable,
        KeychainError::Denied | KeychainError::DuplicateItem => VaultError::Denied,
    }
}

impl<A: KeychainApi> CredentialVault for LoginKeychain<A> {
    fn write(&self, reference: &str, password: &str) -> Result<(), VaultError> {
        let result = self.with_scope(|scope| match self.api.add(scope, reference, password) {
            Err(KeychainError::DuplicateItem) => self.api.update(scope, reference, password),
            result => result,
        });
        // A failed write is never evidence that a cleanup candidate is absent.
        result.map_err(|error| {
            if error == VaultError::Missing {
                VaultError::Denied
            } else {
                error
            }
        })
    }

    fn read(&self, reference: &str) -> Result<String, VaultError> {
        self.with_scope(|scope| self.api.copy(scope, reference))
    }

    fn delete(&self, reference: &str) -> Result<(), VaultError> {
        self.with_scope(|scope| self.api.delete(scope, reference))
    }
}

#[cfg(test)]
#[path = "login_keychain_tests.rs"]
mod tests;
