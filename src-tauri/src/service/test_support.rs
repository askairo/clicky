use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use tempfile::TempDir;

#[derive(Default)]
pub(crate) struct TestSystem {
    pub variables: HashMap<String, String>,
    pub notifications: usize,
    hooks: Arc<Mutex<Vec<String>>>,
    pub hook_workers: Vec<JoinHandle<()>>,
    pub hook_release: Option<mpsc::Receiver<()>>,
}

thread_local! {
    // No fallback to a real profile, including on an unexpected worker thread.
    static DATA_DIR: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    pub(crate) static SYSTEM: RefCell<TestSystem> = RefCell::default();
}

// Capture this test's recorder before starting the background worker.
pub(crate) fn hook_dispatcher() -> impl FnMut(&str) -> Result<(), String> {
    let (hooks, mut release) =
        SYSTEM.with_borrow_mut(|system| (Arc::clone(&system.hooks), system.hook_release.take()));
    move |command| {
        if let Some(receiver) = release.take() {
            // The channel proves ordering. The timeout bounds a deadlock on regression.
            receiver
                .recv_timeout(Duration::from_secs(30))
                .expect("apply must return before hook completion");
        }
        hooks.lock().unwrap().push(command.to_owned());
        Ok(())
    }
}

pub(crate) fn recorded_hooks() -> Vec<String> {
    SYSTEM.with_borrow_mut(|system| {
        for worker in system.hook_workers.drain(..) {
            worker.join().expect("hook worker panicked");
        }
        system.hooks.lock().unwrap().clone()
    })
}

pub(crate) struct DataDirGuard {
    pub root: TempDir,
}

impl DataDirGuard {
    pub fn new(prefix: &str) -> Self {
        let dir = tempfile::Builder::new().prefix(prefix).tempdir().unwrap();
        DATA_DIR.with_borrow_mut(|path| {
            assert!(path.is_none());
            *path = Some(dir.path().join(".clicky"));
        });
        SYSTEM.set(TestSystem::default());
        Self { root: dir }
    }
}

impl Drop for DataDirGuard {
    fn drop(&mut self) {
        SYSTEM.with_borrow_mut(|system| {
            for worker in system.hook_workers.drain(..) {
                let _ = worker.join();
            }
        });
        DATA_DIR.set(None);
        SYSTEM.set(TestSystem::default());
    }
}

pub(crate) fn clicky_data_dir() -> Result<PathBuf, String> {
    DATA_DIR.with_borrow(|path| {
        path.clone()
            .ok_or_else(|| "missing test data directory".into())
    })
}

#[test]
fn data_dir_guard_requires_an_isolated_root_and_cleans_up() {
    assert!(super::storage_service::db_path().is_err());
    let guard = DataDirGuard::new("clicky-test-sandbox");
    let root = guard.root.path().to_path_buf();
    assert_eq!(
        super::storage_service::db_path().unwrap(),
        root.join(".clicky/environments.db")
    );
    drop(guard);
    assert!(!root.exists());
    assert!(super::storage_service::db_path().is_err());
}
