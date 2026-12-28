//! Integration tests run the normal binary, including children started with
//! a cleared environment. Put the guard in their temporary HOME so it survives
//! service restarts and CLI environment filtering, without touching notify.
use std::path::Path;

pub fn home(dir: &Path) -> &Path {
    assert!(dir.is_absolute());
    assert_ne!(std::env::var_os("HOME").as_deref(), Some(dir.as_os_str()));
    std::fs::create_dir_all(dir.join(".parley-test-no-notifications")).unwrap();
    dir
}
