#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VaultError {
    Unavailable,
    Denied,
    Missing,
}

pub trait CredentialVault {
    fn supported(&self) -> bool {
        true
    }

    fn write(&self, reference: &str, password: &str) -> Result<(), VaultError>;
    fn read(&self, reference: &str) -> Result<String, VaultError>;
    fn delete(&self, reference: &str) -> Result<(), VaultError>;
}

pub struct SystemCredentialVault;

#[cfg(any(test, target_os = "macos"))]
#[path = "credential_vault/login_keychain.rs"]
mod login_keychain;

#[cfg(all(not(test), target_os = "macos"))]
#[path = "credential_vault/macos.rs"]
mod platform;

#[cfg(all(not(test), target_os = "windows"))]
#[path = "credential_vault/windows.rs"]
mod platform;

// The unit-test binary cannot reach a native vault, even through a production command.
#[cfg(any(test, not(any(target_os = "macos", target_os = "windows"))))]
impl CredentialVault for SystemCredentialVault {
    fn supported(&self) -> bool {
        false
    }

    fn write(&self, _reference: &str, _password: &str) -> Result<(), VaultError> {
        Err(VaultError::Unavailable)
    }

    fn read(&self, _reference: &str) -> Result<String, VaultError> {
        Err(VaultError::Unavailable)
    }

    fn delete(&self, _reference: &str) -> Result<(), VaultError> {
        Err(VaultError::Unavailable)
    }
}
