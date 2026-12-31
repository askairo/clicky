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

#[cfg(debug_assertions)]
fn hosted_smoke(reference: &str) -> bool {
    reference
        .strip_prefix("m4-native-smoke-")
        .is_some_and(|id| {
            id.len() == 36
                && uuid::Uuid::try_parse(id).is_ok_and(|uuid| uuid.get_version_num() == 4)
        })
        && std::env::var("CLICKY_NATIVE_CREDENTIAL_SMOKE").as_deref() == Ok("1")
        && std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
        && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted")
        && std::env::current_exe().is_ok_and(|exe| {
            exe.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("native_credential_smoke-"))
        })
}

struct SecurityFramework {
    // Each vault operation opens one scope and rechecks it only on item-not-found.
    #[cfg(debug_assertions)]
    smoke_checked: Option<std::cell::Cell<bool>>,
}

impl SecurityFramework {
    fn status(&self, _stage: &'static str, code: i32) -> Result<(), KeychainError> {
        #[cfg(debug_assertions)]
        if self.smoke_checked.is_some() {
            eprintln!("native credential smoke stage={_stage} OSStatus={code}");
        }
        status(code)
    }

    fn find_item(
        &self,
        scope: &OwnedRef,
        reference: &str,
        stage: &'static str,
    ) -> Result<OwnedRef, KeychainError> {
        let mut item = null_mut();
        // Item-handle lookup for update/delete does not request the password data.
        self.status(stage, unsafe {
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
        self.status("SecKeychainOpen", unsafe {
            SecKeychainOpen(path.as_ptr(), &mut keychain)
        })?;
        NonNull::new(keychain)
            .map(OwnedRef)
            .ok_or(KeychainError::Unavailable)
    }

    fn check_readable(&self, scope: &OwnedRef) -> Result<(), KeychainError> {
        let mut flags = 0;
        let code = unsafe { SecKeychainGetStatus(scope.0.as_ptr(), &mut flags) };
        #[cfg(debug_assertions)]
        if let Some(checked) = &self.smoke_checked {
            let stage = if checked.replace(true) {
                "SecKeychainGetStatus.recheck"
            } else {
                "SecKeychainGetStatus.initial"
            };
            if code == 0 {
                eprintln!("native credential smoke stage={stage} OSStatus={code} flags={flags}");
            } else {
                eprintln!("native credential smoke stage={stage} OSStatus={code}");
            }
        }
        status(code)?;
        if flags & SEC_UNLOCKED_AND_READABLE == SEC_UNLOCKED_AND_READABLE {
            Ok(())
        } else {
            Err(KeychainError::Denied)
        }
    }

    fn add(&self, scope: &OwnedRef, reference: &str, password: &str) -> Result<(), KeychainError> {
        self.status("SecKeychainAddGenericPassword", unsafe {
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
        self.status("SecKeychainFindGenericPassword.read", unsafe {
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
        let _ = self.status("SecKeychainItemFreeContent", unsafe {
            SecKeychainItemFreeContent(null_mut(), data.as_ptr())
        });
        password
    }

    fn update(
        &self,
        scope: &OwnedRef,
        reference: &str,
        password: &str,
    ) -> Result<(), KeychainError> {
        let item = self.find_item(scope, reference, "SecKeychainFindGenericPassword.update")?;
        self.status("SecKeychainItemModifyAttributesAndData", unsafe {
            SecKeychainItemModifyAttributesAndData(
                item.0.as_ptr(),
                null(),
                password.len() as u32,
                password.as_ptr(),
            )
        })
    }

    fn delete(&self, scope: &OwnedRef, reference: &str) -> Result<(), KeychainError> {
        let item = self.find_item(scope, reference, "SecKeychainFindGenericPassword.delete")?;
        match self.status("SecKeychainItemDelete", unsafe {
            SecKeychainItemDelete(item.0.as_ptr())
        }) {
            Err(KeychainError::ItemNotFound) => {
                // Only a fresh query in the opened login keychain can confirm absence.
                self.find_item(
                    scope,
                    reference,
                    "SecKeychainFindGenericPassword.delete_recheck",
                )?;
                Err(KeychainError::Denied)
            }
            result => result,
        }
    }
}

fn login_keychain(_reference: &str) -> Result<LoginKeychain<SecurityFramework>, VaultError> {
    let home = dirs::home_dir().ok_or(VaultError::Unavailable)?;
    let api = SecurityFramework {
        #[cfg(debug_assertions)]
        smoke_checked: hosted_smoke(_reference).then(|| std::cell::Cell::new(false)),
    };
    Ok(LoginKeychain::new(api, &home))
}

impl CredentialVault for SystemCredentialVault {
    fn write(&self, reference: &str, password: &str) -> Result<(), VaultError> {
        login_keychain(reference)?.write(reference, password)
    }

    fn read(&self, reference: &str) -> Result<String, VaultError> {
        login_keychain(reference)?.read(reference)
    }

    fn delete(&self, reference: &str) -> Result<(), VaultError> {
        login_keychain(reference)?.delete(reference)
    }
}
