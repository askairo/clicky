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
        fn SecKeychainCreate(
            path: *const c_char,
            len: u32,
            data: *const u8,
            prompt: u8,
            access: *const c_void,
            out: *mut *mut c_void,
        ) -> i32;
        fn SecKeychainAddGenericPassword(
            handle: *const c_void,
            service_len: u32,
            service: *const c_char,
            account_len: u32,
            account: *const c_char,
            data_len: u32,
            data: *const c_void,
            item: *mut *mut c_void,
        ) -> i32;
        fn SecKeychainFindGenericPassword(
            handle: *const c_void,
            service_len: u32,
            service: *const c_char,
            account_len: u32,
            account: *const c_char,
            data_len: *mut u32,
            data: *mut *mut c_void,
            item: *mut *mut c_void,
        ) -> i32;
        fn SecKeychainItemFreeContent(attrs: *mut c_void, data: *mut c_void) -> i32;
        fn SecKeychainDelete(handle: *const c_void) -> i32;
        fn SecKeychainGetStatus(handle: *const c_void, flags: *mut u32) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(handle: *const c_void);
    }

    struct Handle(NonNull<c_void>);

    impl Drop for Handle {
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
            if !meta.is_dir() || meta.uid() != unsafe { getuid() } || meta.mode() & 0o7777 != 0o700
            {
                return None;
            }
        }
        let login = keys.join("login.keychain-db");
        let meta = login.symlink_metadata().ok()?;
        (meta.is_file()
            && meta.uid() == unsafe { getuid() }
            && meta.nlink() == 1
            && pin == format!("{}:{}", meta.dev(), meta.ino()))
        .then_some(login)
    }

    fn check(stage: &str, code: i32) {
        eprintln!("native credential fixture stage={stage} OSStatus={code}");
        assert_eq!(code, 0, "fixture {stage} failed");
    }

    extern "C" {
        fn getuid() -> u32;
        fn geteuid() -> u32;
        fn getgroups(count: i32, groups: *mut u32) -> i32;
        fn getaudit_addr(info: *mut Audit, size: i32) -> i32;
    }

    // Darwin <bsm/audit.h>, auditinfo_addr.
    #[repr(C)]
    #[derive(Default)]
    struct Audit {
        uid: u32,
        mask: [u32; 2],
        terminal: [u32; 6],
        session: u32,
        flags: u64,
    }

    fn number(key: &str) -> u32 {
        std::env::var(key)
            .expect("missing login identity")
            .parse()
            .unwrap()
    }

    fn session_ok() -> bool {
        let uid = number("CLICKY_TEST_UID");
        let mut audit = Audit::default();
        let mut groups = [0u32; 64];
        let count = unsafe { getgroups(groups.len() as i32, groups.as_mut_ptr()) };
        (100000..1000000).contains(&uid)
            && uid != number("CLICKY_RUNNER_UID")
            && unsafe { getuid() == uid && geteuid() == uid }
            && count > 0
            && count <= groups.len() as i32
            && !groups[..count as usize].iter().any(|g| matches!(g, 0 | 80))
            && unsafe { getaudit_addr(&mut audit, std::mem::size_of::<Audit>() as i32) == 0 }
            && audit.uid == uid
            && !matches!(audit.session, 0 | u32::MAX)
            && audit.session == number("CLICKY_AUDIT_SESSION")
            && audit.session != number("CLICKY_RUNNER_SESSION")
            && audit.flags & 0x1000 == 0 // no remote session
    }

    fn file_id(path: &Path) -> Option<String> {
        let meta = path.symlink_metadata().ok()?;
        Some(format!("{}:{}", meta.dev(), meta.ino()))
    }

    fn directories_ok(home: &Path) -> bool {
        let library = home.join("Library");
        let keys = library.join("Keychains");
        [
            (home, "CLICKY_HOME_PIN"),
            (&library, "CLICKY_LIBRARY_PIN"),
            (&keys, "CLICKY_KEYS_PIN"),
        ]
        .iter()
        .all(|(dir, key)| {
            dir.symlink_metadata().is_ok_and(|m| {
                m.is_dir() && m.uid() == unsafe { getuid() } && m.mode() & 0o7777 == 0o700
            }) && file_id(dir).is_some_and(|id| std::env::var(key).ok() == Some(id))
        })
    }

    fn pinned_file(path: &Path, uid: u32, pin: &str) -> Option<std::fs::File> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(0x100 | 0x4) // Darwin O_NOFOLLOW | O_NONBLOCK
            .open(path)
            .ok()?;
        let m = file.metadata().ok()?;
        (m.is_file()
            && m.uid() == uid
            && m.nlink() == 1
            && pin == format!("{}:{}", m.dev(), m.ino()))
        .then_some(file)
    }

    // Keep the previous descriptor open until the candidate has survived both
    // filesystem checks and a fresh process's exact, random marker lookup.
    fn candidate(
        old: &std::fs::File,
        path: &Path,
        uid: u32,
        verify: impl FnOnce(&str) -> bool,
    ) -> Option<(String, std::fs::File)> {
        let old_meta = old.metadata().ok()?;
        let meta = path.symlink_metadata().ok()?;
        if old_meta.nlink() != 0
            || old_meta.uid() != uid
            || !meta.is_file()
            || meta.uid() != uid
            || meta.nlink() != 1
            || meta.dev() != old_meta.dev()
        {
            return None;
        }
        let pin = format!("{}:{}", meta.dev(), meta.ino());
        let next = pinned_file(path, uid, &pin)?;
        if !verify(&pin) {
            return None;
        }
        let current = path.symlink_metadata().ok()?;
        (old.metadata().ok()?.nlink() == 0
            && current.is_file()
            && current.nlink() == 1
            && current.uid() == uid
            && current.dev() == meta.dev()
            && current.ino() == meta.ino()
            && next.metadata().ok()?.nlink() == 1)
            .then_some((pin, next))
    }

    pub(super) struct Login {
        home: PathBuf,
        path: PathBuf,
        marker: [u8; 108],
        pin: String,
        held: std::fs::File,
        created: Handle,
        opened: Option<Handle>,
        deleted: bool,
    }

    impl Login {
        pub(super) fn valid(&self) -> bool {
            session_ok()
                && directories_ok(&self.home)
                && self
                    .held
                    .metadata()
                    .is_ok_and(|m| m.nlink() == 1 && self.pin == format!("{}:{}", m.dev(), m.ino()))
                && dirs::home_dir().as_ref() == Some(&self.home)
                && verified_path(self.home.parent().unwrap(), &self.home, &self.pin).as_ref()
                    == Some(&self.path)
        }

        fn matches_handle(&self, handle: &Handle) -> bool {
            self.valid() && self.handle_at_path(handle) && self.valid()
        }

        fn handle_at_path(&self, handle: &Handle) -> bool {
            let mut actual = [0u8; 1024];
            let mut len = actual.len() as u32;
            let code = unsafe {
                SecKeychainGetPath(handle.0.as_ptr(), &mut len, actual.as_mut_ptr().cast())
            };
            eprintln!("native credential fixture stage=path OSStatus={code}");
            let path = self.path.as_os_str().as_bytes();
            code == 0
                && len as usize == path.len()
                && CStr::from_bytes_until_nul(&actual).is_ok_and(|p| p.to_bytes() == path)
        }

        fn check_handle(&self, handle: &Handle) {
            assert!(self.matches_handle(handle), "fixture handle path mismatch");
            let mut flags = 0;
            check("status", unsafe {
                SecKeychainGetStatus(handle.0.as_ptr(), &mut flags)
            });
            require_ready(flags);
            assert!(self.valid(), "fixture identity changed");
        }

        fn verify_marker(&self, pin: &str) -> bool {
            use std::io::Write;
            use std::process::{Command, Stdio};
            let Ok(exe) = std::env::current_exe() else {
                return false;
            };
            let Ok(mut child) = Command::new(exe)
                .args([
                    "--ignored",
                    "--exact",
                    "mac_fixture::verify_commit_marker",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env("CLICKY_CANDIDATE_PIN", pin)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
            else {
                return false;
            };
            let sent = child
                .stdin
                .take()
                .is_some_and(|mut input| input.write_all(&self.marker).is_ok());
            let result = child.wait_with_output();
            sent && result.is_ok_and(|r| {
                r.status.success()
                    && r.stdout
                        .split(|b| *b == b'\n')
                        .filter(|line| *line == b"marker verified")
                        .count()
                        == 1
            })
        }

        // Only the seed and successful vault write/delete call sites may adopt
        // a replacement. Reads and final whole-store removal never do.
        pub(super) fn confirm_commit(&mut self, seed: bool) -> bool {
            if self.valid() {
                return !seed || (self.verify_marker(&self.pin) && self.valid());
            }
            if !session_ok()
                || !directories_ok(&self.home)
                || dirs::home_dir().as_ref() != Some(&self.home)
            {
                return false;
            }
            let Some((pin, held)) = candidate(&self.held, &self.path, unsafe { getuid() }, |id| {
                self.verify_marker(id)
                    && self.handle_at_path(&self.created)
                    && self.opened.as_ref().is_some_and(|h| self.handle_at_path(h))
            }) else {
                return false;
            };
            if !session_ok() || !directories_ok(&self.home) {
                return false;
            }
            self.pin = pin;
            self.held = held;
            self.valid()
        }

        fn remove(&mut self) -> bool {
            self.opened.take();
            if !self.matches_handle(&self.created) {
                return false;
            }
            let code = unsafe { SecKeychainDelete(self.created.0.as_ptr()) };
            eprintln!("native credential fixture stage=delete OSStatus={code}");
            self.deleted = true;
            code == 0
                && self
                    .path
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        }

        pub(super) fn finish(mut self) {
            assert!(self.remove(), "login removal unconfirmed");
        }
    }

    impl Drop for Login {
        fn drop(&mut self) {
            if !self.deleted && !self.remove() {
                eprintln!("native credential fixture cleanup unconfirmed");
            }
        }
    }

    fn hosted_home() -> (PathBuf, PathBuf) {
        assert!(
            std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
                && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted")
                && session_ok(),
            "requires isolated hosted login"
        );
        let temp = PathBuf::from(std::env::var_os("RUNNER_TEMP").expect("missing runner temp"));
        let home = PathBuf::from(std::env::var_os("HOME").expect("missing fixture HOME"));
        assert!(
            home.parent() == Some(temp.as_path())
                && temp.parent() == Some(Path::new("/private/tmp"))
                && temp
                    .file_name()
                    .unwrap()
                    .as_encoded_bytes()
                    .starts_with(b"clicky-session.")
                && home
                    .file_name()
                    .unwrap()
                    .as_encoded_bytes()
                    .starts_with(b"clicky-native-home.clicky")
                && home.canonicalize().as_ref().ok() == Some(&home)
                && dirs::home_dir().as_ref() == Some(&home)
                && directories_ok(&home),
            "unverified private HOME"
        );
        (temp, home)
    }

    pub(super) fn create() -> Login {
        let (temp, home) = hosted_home();
        let keys = home.join("Library/Keychains");
        let path = keys.join("login.keychain-db");
        let name = CString::new(path.as_os_str().as_bytes()).unwrap();
        let secret = uuid::Uuid::new_v4().to_string();
        assert!(keys.read_dir().unwrap().next().is_none(), "nonempty store");
        check("disable-interaction", unsafe {
            SecKeychainSetUserInteractionAllowed(0)
        });
        assert!(
            directories_ok(&home) && keys.read_dir().unwrap().next().is_none(),
            "unexpected store"
        );
        let mut handle = std::ptr::null_mut();
        check("create", unsafe {
            SecKeychainCreate(
                name.as_ptr(),
                secret.len() as u32,
                secret.as_ptr(),
                0,
                std::ptr::null(),
                &mut handle,
            )
        });
        let created = Handle(NonNull::new(handle).expect("missing create handle"));
        let pin = file_id(&path).expect("missing created login");
        assert!(
            verified_path(&temp, &home, &pin).as_ref() == Some(&path),
            "unexpected created file"
        );
        let held =
            pinned_file(&path, unsafe { getuid() }, &pin).expect("unverified created descriptor");
        let mut marker = [0; 108];
        for chunk in marker.chunks_mut(36) {
            chunk.copy_from_slice(uuid::Uuid::new_v4().to_string().as_bytes());
        }
        let mut login = Login {
            marker,
            held,
            home,
            path,
            pin,
            created,
            opened: None,
            deleted: false,
        };
        login.check_handle(&login.created);
        let mut reopened = std::ptr::null_mut();
        check("open", unsafe {
            SecKeychainOpen(name.as_ptr(), &mut reopened)
        });
        let opened = Handle(NonNull::new(reopened).expect("missing independent open handle"));
        login.check_handle(&opened);
        login.opened = Some(opened);
        assert!(login.valid());
        check("seed-marker", unsafe {
            SecKeychainAddGenericPassword(
                login.created.0.as_ptr(),
                36,
                marker.as_ptr().cast(),
                36,
                marker[36..].as_ptr().cast(),
                36,
                marker[72..].as_ptr().cast(),
                std::ptr::null_mut(),
            )
        });
        assert!(login.confirm_commit(true), "unverified marker seed");
        login
    }

    // Separate process avoids accepting a cached handle for the old inode.
    // The marker is delivered via an anonymous pipe, never argv or environment.
    #[test]
    #[ignore = "invoked only by the isolated writer after an authorized commit"]
    fn verify_commit_marker() {
        use std::io::Read;
        assert_eq!(
            std::env::var("CLICKY_NATIVE_CREDENTIAL_SMOKE").as_deref(),
            Ok("1")
        );
        let (temp, home) = hosted_home();
        let pin = std::env::var("CLICKY_CANDIDATE_PIN").unwrap();
        let mut marker = [0u8; 108];
        std::io::stdin().read_exact(&mut marker).unwrap();
        let verify = || {
            assert!(session_ok() && directories_ok(&home));
            verified_path(&temp, &home, &pin).expect("unverified candidate")
        };
        let path = CString::new(verify().as_os_str().as_bytes()).unwrap();
        check("marker-disable-interaction", unsafe {
            SecKeychainSetUserInteractionAllowed(0)
        });
        verify();
        let mut handle = std::ptr::null_mut();
        check("marker-open", unsafe {
            SecKeychainOpen(path.as_ptr(), &mut handle)
        });
        let guard = Handle(NonNull::new(handle).unwrap());
        let mut actual = [0u8; 1024];
        let mut len = actual.len() as u32;
        check("marker-path", unsafe {
            SecKeychainGetPath(guard.0.as_ptr(), &mut len, actual.as_mut_ptr().cast())
        });
        assert!(
            len as usize == path.as_bytes().len()
                && CStr::from_bytes_until_nul(&actual).ok() == Some(path.as_c_str())
        );
        verify();
        let mut flags = 0;
        check("marker-status", unsafe {
            SecKeychainGetStatus(handle, &mut flags)
        });
        require_ready(flags);
        verify();
        let mut data = std::ptr::null_mut();
        let mut size = 0;
        check("find-marker", unsafe {
            SecKeychainFindGenericPassword(
                handle,
                36,
                marker.as_ptr().cast(),
                36,
                marker[36..].as_ptr().cast(),
                &mut size,
                &mut data,
                std::ptr::null_mut(),
            )
        });
        assert!(!data.is_null());
        let matches = size == 36
            && unsafe { std::slice::from_raw_parts(data.cast::<u8>(), 36) } == &marker[72..];
        check("free-marker", unsafe {
            SecKeychainItemFreeContent(std::ptr::null_mut(), data)
        });
        assert!(matches, "marker mismatch");
        verify();
        println!("\nmarker verified");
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
    fn commit_requires_unlinked_old_file_and_stable_verified_replacement() {
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("store");
        let temp = root.path().join("next");
        let backup = root.path().join("linked");
        let uid = unsafe { getuid() };
        let replace = |data| {
            fs::write(&temp, data).unwrap();
            fs::rename(&temp, &path).unwrap();
        };
        replace("initial");
        let old = fs::File::open(&path).unwrap();
        fs::hard_link(&path, &backup).unwrap();
        replace("verified");
        assert!(candidate(&old, &path, uid, |_| panic!("old still linked")).is_none());
        fs::remove_file(backup).unwrap();
        let marker = |_: &str| fs::read_to_string(&path).unwrap() == "verified";
        let (id, current) = candidate(&old, &path, uid, marker).unwrap();
        assert_eq!(file_id(&path), Some(id));
        replace("foreign");
        assert!(candidate(&current, &path, uid, marker).is_none());
        assert_eq!(fs::read_to_string(&path).unwrap(), "foreign");
        replace("verified");
        assert!(candidate(&current, &path, uid, |_| {
            replace("swapped");
            true
        })
        .is_none());
        assert_eq!(fs::read_to_string(&path).unwrap(), "swapped");
        replace("verified");
        let (_, adopted) = candidate(&current, &path, uid, marker).unwrap();
        assert_eq!(
            adopted.metadata().unwrap().ino(),
            path.metadata().unwrap().ino()
        );
        fs::remove_file(path).unwrap();
        assert_eq!(adopted.metadata().unwrap().nlink(), 0);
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

struct Cleanup<'a> {
    valid: &'a dyn Fn() -> bool,
    committed: &'a dyn Fn() -> bool,
    reference: String,
    armed: bool,
}

impl Cleanup<'_> {
    fn checked(&mut self) -> Result<(), &'static str> {
        if !(self.valid)() {
            return Err("fixture identity changed");
        }
        if vault::delete(&self.reference).is_ok() && !(self.committed)() {
            return Err("unverified cleanup commit");
        }
        if !(self.valid)() {
            return Err("fixture identity changed");
        }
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

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }

        if self.checked().is_err() {
            eprintln!("native credential smoke fallback cleanup could not be verified");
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
    let login = std::cell::RefCell::new(mac_fixture::create());
    #[cfg(target_os = "macos")]
    let valid = || login.borrow().valid();
    #[cfg(target_os = "macos")]
    let committed = || login.borrow_mut().confirm_commit(false);
    #[cfg(target_os = "windows")]
    let committed = || true;
    #[cfg(target_os = "windows")]
    let valid = || true;
    assert!(valid(), "fixture identity changed");

    let reference = format!("m4-native-smoke-{}", Uuid::new_v4());
    match vault::read(&reference) {
        Ok(None) => {}
        Ok(Some(_)) => panic!("generated native credential reference already exists"),
        Err(error) => panic!("generated native credential absence could not be confirmed: {error}"),
    }

    let mut cleanup = Cleanup {
        valid: &valid,
        committed: &committed,
        reference: reference.clone(),
        armed: true,
    };
    let first_value = format!("synthetic-first-{}", Uuid::new_v4());
    let updated_value = format!("synthetic-updated-{}", Uuid::new_v4());

    let operation = (|| -> Result<(), &'static str> {
        assert!(valid(), "fixture identity changed");
        vault::write(&reference, &first_value).map_err(|_| "native credential write failed")?;
        assert!(committed(), "unverified database commit");
        assert!(valid(), "fixture identity changed");
        let read_back = vault::read(&reference).map_err(|_| "native credential read failed")?;
        if read_back.as_deref() != Some(first_value.as_str()) {
            return Err("written credential did not round-trip");
        }

        assert!(valid(), "fixture identity changed");
        vault::write(&reference, &updated_value).map_err(|_| "native credential update failed")?;
        assert!(committed(), "unverified database commit");
        assert!(valid(), "fixture identity changed");
        let read_back =
            vault::read(&reference).map_err(|_| "updated native credential read failed")?;
        if read_back.as_deref() != Some(updated_value.as_str()) {
            return Err("updated credential did not round-trip");
        }

        assert!(valid(), "fixture identity changed");
        vault::delete(&reference).map_err(|_| "native credential delete failed")?;
        assert!(committed(), "unverified database commit");
        assert!(valid(), "fixture identity changed");
        if !matches!(vault::read(&reference), Ok(None)) {
            return Err("deleted credential was not confirmed absent");
        }
        Ok(())
    })();

    let cleanup_result = cleanup.checked();
    drop(cleanup);
    match (operation, cleanup_result) {
        (Ok(()), Ok(())) => {}
        (Err(operation_error), Ok(())) => panic!("{operation_error}"),
        (Ok(()), Err(cleanup_error)) => panic!("{cleanup_error}"),
        (Err(operation_error), Err(cleanup_error)) => {
            panic!("{operation_error}; {cleanup_error}");
        }
    }
    #[cfg(target_os = "macos")]
    {
        login.into_inner().finish();
        println!("clicky: verified native CRUD and deletion");
    }
}
