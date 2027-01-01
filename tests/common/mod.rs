//! Integration tests run the normal binary, including children started with
//! a cleared environment. Put the guard in their temporary HOME so it survives
//! server restarts and CLI environment filtering, without touching notify.
mod runtime;
pub use runtime::root as runtime_root;
use std::path::{Path, PathBuf};

pub fn env(dir: &Path) -> [(&'static str, PathBuf); 2] {
    [
        ("HOME", home(dir).to_owned()),
        ("TEST_PARLEY_RUNTIME", runtime_root()),
    ]
}

#[allow(dead_code)]
pub fn monitor_dir(key: &str) -> PathBuf {
    let uid = unsafe { libc::geteuid() };
    runtime_root().join(format!("parley-team-{uid}-{key}"))
}

pub fn home(dir: &Path) -> &Path {
    assert!(dir.is_absolute());
    assert_ne!(std::env::var_os("HOME").as_deref(), Some(dir.as_os_str()));
    std::fs::create_dir_all(dir.join(".parley-test-no-notifications")).unwrap();
    dir
}
