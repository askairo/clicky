#![cfg(any(target_os = "macos", target_os = "windows"))]

use clicky_lib::native_credential_smoke as vault;
use uuid::Uuid;

#[cfg(target_os = "macos")]
mod mac_fixture {
    use std::ffi::{c_char, c_void, CStr, CString};
    use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
    use std::path::{Path, PathBuf};
    use std::ptr::NonNull;

    #[link(name = "Security", kind = "framework")]
    extern "C" {
        fn SecKeychainSetUserInteractionAllowed(allowed: u8) -> i32;
        fn SecKeychainOpen(path: *const c_char, out: *mut *mut c_void) -> i32;
        fn SecKeychainGetPath(handle: *const c_void, len: *mut u32, path: *mut c_char) -> i32;
        fn SecKeychainUnlock(handle: *const c_void, len: u32, data: *const u8, use_data: u8)
            -> i32;
        fn SecKeychainGetStatus(handle: *const c_void, flags: *mut u32) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(handle: *const c_void);
    }

    pub(super) struct Login(NonNull<c_void>);

    impl Drop for Login {
        fn drop(&mut self) {
            unsafe { CFRelease(self.0.as_ptr()) };
        }
    }

    fn verified_path(temp: &Path, home: &Path, pin: &str) -> Option<PathBuf> {
        let suffix = home
            .file_name()?
            .to_str()?
            .strip_prefix("clicky-native-home.")?;
        if !temp.is_absolute()
            || home.parent()? != temp
            || suffix.is_empty()
            || !suffix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return None;
        }
        let library = home.join("Library");
        let keys = library.join("Keychains");
        for dir in [home, &library, &keys] {
            let meta = dir.symlink_metadata().ok()?;
            if !meta.is_dir() || meta.mode() & 0o077 != 0 {
                return None;
            }
        }
        let login = keys.join("login.keychain-db");
        let meta = login.symlink_metadata().ok()?;
        (meta.is_file() && meta.nlink() == 1 && pin == format!("{}:{}", meta.dev(), meta.ino()))
            .then_some(login)
    }

    fn check(stage: &str, code: i32) {
        eprintln!("native credential fixture stage={stage} OSStatus={code}");
        assert_eq!(code, 0, "fixture {stage} failed");
    }

    pub(super) fn unlock() -> Login {
        assert!(
            std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
                && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted"),
            "requires GitHub-hosted runner"
        );
        let temp = PathBuf::from(std::env::var_os("RUNNER_TEMP").expect("missing runner temp"));
        let home = PathBuf::from(std::env::var_os("HOME").expect("missing fixture HOME"));
        assert!(
            dirs::home_dir().as_ref() == Some(&home),
            "vault HOME mismatch"
        );
        let pin = std::env::var("CLICKY_LOGIN_IDENTITY").expect("missing fixture pin");
        let verify = || verified_path(&temp, &home, &pin).expect("unverified login fixture");
        let path = CString::new(verify().as_os_str().as_bytes()).unwrap();
        // This integration-test process never needs interactive UI, including during cleanup.
        check("disable-interaction", unsafe {
            SecKeychainSetUserInteractionAllowed(0)
        });
        let mut handle = std::ptr::null_mut();
        check("open", unsafe {
            SecKeychainOpen(path.as_ptr(), &mut handle)
        });
        let login = Login(NonNull::new(handle).expect("missing fixture handle"));
        let mut actual = [0u8; 1024];
        let mut len = actual.len() as u32;
        check("path", unsafe {
            SecKeychainGetPath(handle, &mut len, actual.as_mut_ptr().cast())
        });
        assert!(
            len as usize == path.as_bytes().len()
                && CStr::from_bytes_until_nul(&actual).ok() == Some(path.as_c_str()),
            "fixture handle path mismatch"
        );
        verify();
        // Explicit non-null empty password. Never pass a null (default) handle.
        check("unlock", unsafe {
            SecKeychainUnlock(handle, 0, b"\0".as_ptr(), 1)
        });
        let mut flags = 0;
        check("status", unsafe {
            SecKeychainGetStatus(handle, &mut flags)
        });
        require_ready(flags);
        verify();
        login
    }

    fn require_ready(flags: u32) {
        const UNLOCKED_AND_READABLE: u32 = 1 | 2;
        assert_eq!(
            flags & UNLOCKED_AND_READABLE,
            UNLOCKED_AND_READABLE,
            "fixture not unlocked and readable, flags={flags}"
        );
    }

    #[test]
    #[should_panic(expected = "fixture not unlocked and readable, flags=2")]
    fn rejects_readable_but_locked_login() {
        require_ready(2);
    }

    #[test]
    fn only_accepts_pinned_private_login() {
        use std::fs::{self, Permissions};
        use std::os::unix::fs::{symlink, PermissionsExt};
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("clicky-native-home.abcdefgh");
        let library = home.join("Library");
        let keys = library.join("Keychains");
        fs::create_dir_all(&keys).unwrap();
        for dir in [&home, &library, &keys] {
            fs::set_permissions(dir, Permissions::from_mode(0o700)).unwrap();
        }
        let path = keys.join("login.keychain-db");
        fs::write(&path, b"synthetic").unwrap();
        let meta = path.metadata().unwrap();
        let pin = format!("{}:{}", meta.dev(), meta.ino());
        let verify = || verified_path(root.path(), &home, &pin);
        assert_eq!(verify().as_ref(), Some(&path));
        assert!(verified_path(&home, &home, &pin).is_none());
        assert!(verified_path(root.path(), &home, "").is_none());
        fs::set_permissions(&library, Permissions::from_mode(0o755)).unwrap();
        assert!(verify().is_none());
        fs::set_permissions(&library, Permissions::from_mode(0o700)).unwrap();
        let other = keys.join("other");
        fs::hard_link(&path, &other).unwrap();
        assert!(verify().is_none());
        fs::remove_file(&path).unwrap();
        symlink(&other, &path).unwrap();
        assert!(verify().is_none());
        fs::remove_file(&path).unwrap();
        fs::write(&path, b"replacement").unwrap();
        assert!(verify().is_none());
    }
}

struct Cleanup {
    reference: String,
    armed: bool,
}

impl Cleanup {
    fn checked(&mut self) -> Result<(), &'static str> {
        let _ = vault::delete(&self.reference);
        match vault::read(&self.reference) {
            Ok(None) => {
                self.armed = false;
                Ok(())
            }
            Ok(Some(_)) => Err("native credential remained after cleanup"),
            Err(_) => Err("native credential cleanup could not be verified"),
        }
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }

        let _ = vault::delete(&self.reference);
        match vault::read(&self.reference) {
            Ok(None) => self.armed = false,
            Ok(Some(_)) | Err(_) => {
                eprintln!("native credential smoke fallback cleanup could not be verified");
            }
        }
    }
}

#[test]
fn native_credential_store_write_read_update_delete() {
    if std::env::var("CLICKY_NATIVE_CREDENTIAL_SMOKE").as_deref() != Ok("1") {
        eprintln!("native credential smoke skipped; opt in only on an isolated CI store");
        return;
    }

    #[cfg(target_os = "macos")]
    let _login = mac_fixture::unlock();

    let reference = format!("m4-native-smoke-{}", Uuid::new_v4());
    match vault::read(&reference) {
        Ok(None) => {}
        Ok(Some(_)) => panic!("generated native credential reference already exists"),
        Err(error) => panic!("generated native credential absence could not be confirmed: {error}"),
    }

    let mut cleanup = Cleanup {
        reference: reference.clone(),
        armed: true,
    };
    let first_value = format!("synthetic-first-{}", Uuid::new_v4());
    let updated_value = format!("synthetic-updated-{}", Uuid::new_v4());

    let operation = (|| -> Result<(), &'static str> {
        vault::write(&reference, &first_value).map_err(|_| "native credential write failed")?;
        let read_back = vault::read(&reference).map_err(|_| "native credential read failed")?;
        if read_back.as_deref() != Some(first_value.as_str()) {
            return Err("written credential did not round-trip");
        }

        vault::write(&reference, &updated_value).map_err(|_| "native credential update failed")?;
        let read_back =
            vault::read(&reference).map_err(|_| "updated native credential read failed")?;
        if read_back.as_deref() != Some(updated_value.as_str()) {
            return Err("updated credential did not round-trip");
        }

        vault::delete(&reference).map_err(|_| "native credential delete failed")?;
        if !matches!(vault::read(&reference), Ok(None)) {
            return Err("deleted credential was not confirmed absent");
        }
        Ok(())
    })();

    let cleanup_result = cleanup.checked();
    match (operation, cleanup_result) {
        (Ok(()), Ok(())) => {}
        (Err(operation_error), Ok(())) => panic!("{operation_error}"),
        (Ok(()), Err(cleanup_error)) => panic!("{cleanup_error}"),
        (Err(operation_error), Err(cleanup_error)) => {
            panic!("{operation_error}; {cleanup_error}");
        }
    }
}
