use super::login_keychain::{KeychainApi, KeychainError, LoginKeychain};
use super::{CredentialVault, SystemCredentialVault, VaultError};
use std::ffi::{c_char, c_void, CString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut, NonNull};

const SERVICE: &[u8] = b"com.askairo.clicky.site-password";
const ERR_SEC_NOT_AVAILABLE: i32 = -25291;
const ERR_SEC_NO_SUCH_KEYCHAIN: i32 = -25294;
const ERR_SEC_INVALID_KEYCHAIN: i32 = -25295;
const ERR_SEC_DUPLICATE_ITEM: i32 = -25299;
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;
const SEC_UNLOCKED_AND_READABLE: u32 = 1 | 2;

#[link(name = "Security", kind = "framework")]
extern "C" {
    fn SecKeychainOpen(path: *const c_char, keychain: *mut *mut c_void) -> i32;
    fn SecKeychainGetStatus(keychain: *const c_void, status: *mut u32) -> i32;
    fn SecKeychainAddGenericPassword(
        keychain: *const c_void,
        service_len: u32,
        service: *const u8,
        account_len: u32,
        account: *const u8,
        password_len: u32,
        password: *const u8,
        item: *mut *mut c_void,
    ) -> i32;
    fn SecKeychainFindGenericPassword(
        keychain: *const c_void,
        service_len: u32,
        service: *const u8,
        account_len: u32,
        account: *const u8,
        password_len: *mut u32,
        password: *mut *mut c_void,
        item: *mut *mut c_void,
    ) -> i32;
    fn SecKeychainItemFreeContent(attributes: *mut c_void, data: *mut c_void) -> i32;
    fn SecKeychainItemModifyAttributesAndData(
        item: *mut c_void,
        attributes: *const c_void,
        length: u32,
        data: *const u8,
    ) -> i32;
    fn SecKeychainItemDelete(item: *mut c_void) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(item: *const c_void);
}

struct OwnedRef(NonNull<c_void>);

impl Drop for OwnedRef {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0.as_ptr()) };
    }
}

fn status(code: i32) -> Result<(), KeychainError> {
    match code {
        0 => Ok(()),
        ERR_SEC_NOT_AVAILABLE | ERR_SEC_NO_SUCH_KEYCHAIN | ERR_SEC_INVALID_KEYCHAIN => {
            Err(KeychainError::Unavailable)
        }
        ERR_SEC_DUPLICATE_ITEM => Err(KeychainError::DuplicateItem),
        ERR_SEC_ITEM_NOT_FOUND => Err(KeychainError::ItemNotFound),
        _ => Err(KeychainError::Denied),
    }
}

struct SecurityFramework;

impl SecurityFramework {
    fn find_item(scope: &OwnedRef, reference: &str) -> Result<OwnedRef, KeychainError> {
        let mut item = null_mut();
        // Item-handle lookup for update/delete does not request the password data.
        status(unsafe {
            SecKeychainFindGenericPassword(
                scope.0.as_ptr(),
                SERVICE.len() as u32,
                SERVICE.as_ptr(),
                reference.len() as u32,
                reference.as_ptr(),
                null_mut(),
                null_mut(),
                &mut item,
            )
        })?;
        NonNull::new(item)
            .map(OwnedRef)
            .ok_or(KeychainError::Denied)
    }
}

impl KeychainApi for SecurityFramework {
    type Scope = OwnedRef;

    fn open(&self, path: &Path) -> Result<OwnedRef, KeychainError> {
        // An exact file must exist. SecKeychainOpen can return a handle for a missing path.
        let file_type = path
            .symlink_metadata()
            .map_err(|_| KeychainError::Unavailable)?
            .file_type();
        if !file_type.is_file() {
            return Err(KeychainError::Unavailable);
        }
        let path =
            CString::new(path.as_os_str().as_bytes()).map_err(|_| KeychainError::Unavailable)?;
        let mut keychain = null_mut();
        status(unsafe { SecKeychainOpen(path.as_ptr(), &mut keychain) })?;
        NonNull::new(keychain)
            .map(OwnedRef)
            .ok_or(KeychainError::Unavailable)
    }

    fn check_readable(&self, scope: &OwnedRef) -> Result<(), KeychainError> {
        let mut flags = 0;
        status(unsafe { SecKeychainGetStatus(scope.0.as_ptr(), &mut flags) })?;
        if flags & SEC_UNLOCKED_AND_READABLE == SEC_UNLOCKED_AND_READABLE {
            Ok(())
        } else {
            Err(KeychainError::Denied)
        }
    }

    fn add(&self, scope: &OwnedRef, reference: &str, password: &str) -> Result<(), KeychainError> {
        status(unsafe {
            SecKeychainAddGenericPassword(
                scope.0.as_ptr(),
                SERVICE.len() as u32,
                SERVICE.as_ptr(),
                reference.len() as u32,
                reference.as_ptr(),
                password.len() as u32,
                password.as_ptr(),
                null_mut(),
            )
        })
    }

    fn copy(&self, scope: &OwnedRef, reference: &str) -> Result<String, KeychainError> {
        let mut length = 0;
        let mut data = null_mut();
        status(unsafe {
            SecKeychainFindGenericPassword(
                scope.0.as_ptr(),
                SERVICE.len() as u32,
                SERVICE.as_ptr(),
                reference.len() as u32,
                reference.as_ptr(),
                &mut length,
                &mut data,
                null_mut(),
            )
        })?;
        let data = NonNull::new(data).ok_or(KeychainError::Denied)?;
        let bytes =
            unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), length as usize) };
        let password = std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| KeychainError::Denied);
        unsafe { SecKeychainItemFreeContent(null_mut(), data.as_ptr()) };
        password
    }

    fn update(
        &self,
        scope: &OwnedRef,
        reference: &str,
        password: &str,
    ) -> Result<(), KeychainError> {
        let item = Self::find_item(scope, reference)?;
        status(unsafe {
            SecKeychainItemModifyAttributesAndData(
                item.0.as_ptr(),
                null(),
                password.len() as u32,
                password.as_ptr(),
            )
        })
    }

    fn delete(&self, scope: &OwnedRef, reference: &str) -> Result<(), KeychainError> {
        let item = Self::find_item(scope, reference)?;
        match status(unsafe { SecKeychainItemDelete(item.0.as_ptr()) }) {
            Err(KeychainError::ItemNotFound) => {
                // Only a fresh query in the opened login keychain can confirm absence.
                Self::find_item(scope, reference)?;
                Err(KeychainError::Denied)
            }
            result => result,
        }
    }
}

fn login_keychain() -> Result<LoginKeychain<SecurityFramework>, VaultError> {
    let home = dirs::home_dir().ok_or(VaultError::Unavailable)?;
    Ok(LoginKeychain::new(SecurityFramework, &home))
}

impl CredentialVault for SystemCredentialVault {
    fn write(&self, reference: &str, password: &str) -> Result<(), VaultError> {
        login_keychain()?.write(reference, password)
    }

    fn read(&self, reference: &str) -> Result<String, VaultError> {
        login_keychain()?.read(reference)
    }

    fn delete(&self, reference: &str) -> Result<(), VaultError> {
        login_keychain()?.delete(reference)
    }
}
