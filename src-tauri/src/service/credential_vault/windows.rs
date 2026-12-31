use super::{CredentialVault, SystemCredentialVault, VaultError};
use std::ffi::c_void;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{GetLastError, ERROR_NOT_FOUND, ERROR_NO_SUCH_LOGON_SESSION};
use windows_sys::Win32::Security::Credentials::{
    CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
    CRED_TYPE_GENERIC,
};

fn target(reference: &str) -> Vec<u16> {
    format!("com.askairo.clicky.site-password/{reference}")
        .encode_utf16()
        .chain([0])
        .collect()
}

fn status(success: i32) -> Result<(), VaultError> {
    if success != 0 {
        return Ok(());
    }
    match unsafe { GetLastError() } {
        ERROR_NO_SUCH_LOGON_SESSION => Err(VaultError::Unavailable),
        ERROR_NOT_FOUND => Err(VaultError::Missing),
        _ => Err(VaultError::Denied),
    }
}

impl CredentialVault for SystemCredentialVault {
    fn write(&self, reference: &str, password: &str) -> Result<(), VaultError> {
        let mut name = target(reference);
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: name.as_mut_ptr(),
            CredentialBlobSize: password.len() as u32,
            // CredWriteW takes a const CREDENTIALW and only reads the blob.
            CredentialBlob: password.as_ptr().cast_mut(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        status(unsafe { CredWriteW(&credential, 0) })
    }

    fn read(&self, reference: &str) -> Result<String, VaultError> {
        let name = target(reference);
        let mut credential = null_mut();
        status(unsafe { CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) })?;
        if credential.is_null() {
            return Err(VaultError::Missing);
        }
        // The blob is part of the CredReadW allocation and lives until CredFree.
        let password = unsafe {
            let entry = &*credential;
            if entry.CredentialBlob.is_null() {
                Err(VaultError::Missing)
            } else {
                let blob = std::slice::from_raw_parts(
                    entry.CredentialBlob,
                    entry.CredentialBlobSize as usize,
                );
                std::str::from_utf8(blob)
                    .map(str::to_owned)
                    .map_err(|_| VaultError::Denied)
            }
        };
        unsafe { CredFree(credential.cast::<c_void>()) };
        password
    }

    fn delete(&self, reference: &str) -> Result<(), VaultError> {
        let name = target(reference);
        status(unsafe { CredDeleteW(name.as_ptr(), CRED_TYPE_GENERIC, 0) })
    }
}
