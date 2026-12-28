//! Ends an agent's process group when its MCP server disappears.
//!
//! The CLI follows SIGTERM with SIGKILL, so the server cannot promise to
//! finish stopping a slow agent. A small shell waits for the end of a pipe
//! that only the server holds open. It belongs to the agent's own group:
//! while it lives, the kernel cannot give the group's number to anyone else,
//! and `kill 0` reaches nothing but that group. It ends with the group.
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::Command;

// $1 is the leader. Codex gets the chance to stop its own MCP servers, which
// have separate groups, just like in Worker::stop_all.
const SCRIPT: &std::ffi::CStr = c"read -r _
if test \"$2\" = interrupt; then
    kill -INT \"$1\"
    n=0
    while test $n -lt 10 && kill -0 \"$1\"; do
        /bin/sleep 0.05
        n=$((n+1))
    done
fi
kill -KILL 0";

/// The agent is guarded until this is dropped or its owner dies.
pub(super) struct Guard {
    _server: OwnedFd,
}

/// Prepare a command that starts its own process group. Drop `Ready` after
/// the spawn: its end of the pipe belongs to the guard alone.
pub(super) struct Ready {
    guard: Guard,
    _reader: OwnedFd,
}

impl Ready {
    pub(super) fn spawned(self) -> Guard {
        self.guard
    }
}

pub(super) fn attach(cmd: &mut Command, interrupt: bool) -> io::Result<Ready> {
    // Both ends are close-on-exec, so no other child keeps the pipe open.
    let (reader, writer) = io::pipe()?;
    let (reader, writer) = (OwnedFd::from(reader), OwnedFd::from(writer));
    let null = std::fs::OpenOptions::new().write(true).open("/dev/null")?;
    let (input, output) = (reader.as_raw_fd(), null.as_raw_fd());
    let mode = if interrupt { c"interrupt" } else { c"kill" };
    unsafe {
        cmd.pre_exec(move || {
            // Keep the file open for as long as the command.
            let _ = &null;
            start(input, output, mode)
        });
    }
    Ok(Ready {
        guard: Guard { _server: writer },
        _reader: reader,
    })
}

// Runs between fork and exec: only async-signal-safe calls, no allocation.
// The guard exists before the agent does, whenever the server is killed.
fn start(input: i32, output: i32, mode: &std::ffi::CStr) -> io::Result<()> {
    unsafe {
        if libc::setpgid(0, 0) == -1 {
            return Err(io::Error::last_os_error());
        }
        let mut leader = [0u8; 12];
        decimal(libc::getpid(), &mut leader);
        let child = libc::fork();
        if child == -1 {
            return Err(io::Error::last_os_error());
        }
        if child > 0 {
            // Fork twice: the agent must not find a child it did not start.
            while libc::waitpid(child, std::ptr::null_mut(), 0) == -1
                && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
            {}
            return Ok(());
        }
        match libc::fork() {
            0 => {}
            -1 => libc::_exit(1),
            _ => libc::_exit(0),
        }
        // Signals meant for the agent must not remove its guard.
        for signal in [
            libc::SIGHUP,
            libc::SIGINT,
            libc::SIGQUIT,
            libc::SIGTERM,
            libc::SIGTSTP,
        ] {
            libc::signal(signal, libc::SIG_IGN);
        }
        if libc::dup2(input, 0) == -1 || libc::dup2(output, 1) == -1 || libc::dup2(output, 2) == -1
        {
            libc::_exit(1);
        }
        let args = [
            c"sh".as_ptr(),
            c"-c".as_ptr(),
            SCRIPT.as_ptr(),
            c"parley-guard".as_ptr(),
            leader.as_ptr().cast(),
            mode.as_ptr(),
            std::ptr::null(),
        ];
        // An empty environment: the agent's can hold secrets.
        let env = [std::ptr::null()];
        libc::execve(c"/bin/sh".as_ptr(), args.as_ptr(), env.as_ptr());
        libc::_exit(1)
    }
}

/// Write a positive number followed by NUL.
fn decimal(mut n: i32, out: &mut [u8; 12]) {
    let mut digits = [0u8; 11];
    let mut len = 0;
    loop {
        digits[len] = b'0' + (n % 10) as u8;
        len += 1;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    for i in 0..len {
        out[i] = digits[len - 1 - i];
    }
    out[len] = 0;
}

#[test]
fn numbers_for_the_guard_are_terminated() {
    for (n, text) in [(1, c"1"), (90210, c"90210"), (i32::MAX, c"2147483647")] {
        let mut out = [b'x'; 12];
        decimal(n, &mut out);
        assert_eq!(std::ffi::CStr::from_bytes_until_nul(&out).unwrap(), text);
    }
}
