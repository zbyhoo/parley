use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

// The test thread owns the directory even if a child is killed. Keep Unix
// socket paths short on macOS, where TMPDIR can already take 50 bytes.
pub fn root() -> PathBuf {
    thread_local! {
        static ROOT: tempfile::TempDir = tempfile::Builder::new()
            .prefix("pt-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")
            .unwrap();
    }
    ROOT.with(|dir| dir.path().to_owned())
}
