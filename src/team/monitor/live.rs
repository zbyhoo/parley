//! One request per publisher tick, no worker thread or stored transcript.
//! Only the same local Parley executable can request a selected job.
use super::{
    Job,
    trace::{Operation, clean},
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(target_os = "macos")]
fn executable(pid: i32) -> Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut buf = [0u8; 4096];
    let len = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as _) };
    ensure!(len > 0, "peer");
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(
        &buf[..len as usize],
    )))
}

#[cfg(target_os = "linux")]
fn executable(pid: i32) -> Result<PathBuf> {
    Ok(fs::read_link(format!("/proc/{pid}/exe"))?)
}

fn verify(stream: &UnixStream, expected: Option<u32>) -> Result<()> {
    use std::os::fd::AsRawFd;
    let fd = stream.as_raw_fd();
    #[cfg(target_os = "macos")]
    let (uid, pid) = unsafe {
        let (mut uid, mut gid, mut pid) = (0, 0, 0i32);
        let mut len = std::mem::size_of_val(&pid) as libc::socklen_t;
        ensure!(
            libc::getpeereid(fd, &mut uid, &mut gid) == 0
                && libc::getsockopt(
                    fd,
                    libc::SOL_LOCAL,
                    libc::LOCAL_PEERPID,
                    (&raw mut pid).cast(),
                    &mut len
                ) == 0,
            "peer"
        );
        (uid, pid)
    };
    #[cfg(target_os = "linux")]
    let (uid, pid) = unsafe {
        let mut cred: libc::ucred = std::mem::zeroed();
        let mut len = std::mem::size_of_val(&cred) as libc::socklen_t;
        ensure!(
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&raw mut cred).cast(),
                &mut len
            ) == 0,
            "peer"
        );
        (cred.uid, cred.pid)
    };
    ensure!(
        uid == unsafe { libc::geteuid() }
            && pid > 0
            && expected.is_none_or(|p| p == pid as u32)
            && executable(pid)? == executable(std::process::id() as i32)?,
        "peer"
    );
    let timeout = Some(Duration::from_millis(if expected.is_some() {
        350
    } else {
        20
    }));
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    Ok(())
}

#[derive(Default, Deserialize)]
pub(super) struct Detail {
    pub task: String,
    pub result: String,
    pub ops: Vec<Operation>,
    pub clipped: bool,
}

pub(super) struct Server(UnixListener, PathBuf);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.1);
    }
}

impl Server {
    pub fn bind(board: &Path, start: u64) -> Result<Self> {
        let path = board.with_extension(format!("{start}.sock"));
        let sock = Self(UnixListener::bind(&path)?, path);
        fs::set_permissions(&sock.1, fs::Permissions::from_mode(0o600))?;
        sock.0.set_nonblocking(true)?;
        Ok(sock)
    }

    pub fn serve(&self, jobs: &[Job], team: &str, start: u64) -> Result<()> {
        let (mut client, _) = self.0.accept()?;
        client.set_nonblocking(false)?;
        verify(&client, None)?;
        let mut data = Vec::new();
        (&client).take(1024).read_to_end(&mut data)?;
        let (key, id, birth, name, generation): (String, String, u64, String, u64) =
            serde_json::from_slice(&data)?;
        ensure!(
            id == team && birth == start && key == super::project_key()?,
            "team"
        );
        let j = jobs
            .iter()
            .find(|j| j.profile.name == name && j.generation == generation)
            .context("job")?;
        let t = &j.activity.trace;
        let reply = serde_json::to_vec(&(
            clean(
                j.monitor_task()
                    .unwrap_or(if j.activity.preview_task.is_empty() {
                        &j.activity.task
                    } else {
                        &j.activity.preview_task
                    }),
            ),
            clean(&j.result),
            &t.ops,
            t.clipped,
        ))?;
        client.write_all(&reply)?;
        Ok(())
    }
}

pub(super) fn fetch(
    key: &str,
    id: &str,
    (start, pid): (u64, u32),
    name: &str,
    generation: u64,
) -> Result<Detail> {
    let dir = super::runtime(key);
    ensure!(super::global::private_dir(&dir)?, "directory");
    let path = dir.join(format!("{pid}.{start}.sock"));
    let m = fs::symlink_metadata(&path)?;
    ensure!(
        m.file_type().is_socket() && m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o077 == 0,
        "socket"
    );
    let mut client = UnixStream::connect(path)?;
    verify(&client, Some(pid))?;
    client.write_all(&serde_json::to_vec(&(key, id, start, name, generation))?)?;
    client.shutdown(std::net::Shutdown::Write)?;
    let mut data = Vec::new();
    client.take(1024 * 1024).read_to_end(&mut data)?;
    Ok(serde_json::from_slice(&data)?)
}
