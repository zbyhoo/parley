//! Pi needs the launcher to keep its extension alive for the whole session.
use crate::team::quota::{ChildGroup, interrupted};
use anyhow::{Context, Result, ensure};
use std::io;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::{Duration, Instant};

// Both parties change foreground ownership while in the background. Block
// SIGTTOU only on the calling thread, and never leak the mask into Pi.
fn foreground(group: libc::pid_t, restore: Option<&libc::termios>) -> io::Result<()> {
    unsafe {
        let mut mask = std::mem::zeroed();
        let mut previous = std::mem::zeroed();
        libc::sigemptyset(&mut mask);
        libc::sigaddset(&mut mask, libc::SIGTTOU);
        if libc::sigprocmask(libc::SIG_BLOCK, &mask, &mut previous) == -1 {
            return Err(io::Error::last_os_error());
        }
        let error =
            (libc::tcsetpgrp(libc::STDIN_FILENO, group) == -1).then(io::Error::last_os_error);
        if let Some(settings) = restore {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, settings);
        }
        libc::sigprocmask(libc::SIG_SETMASK, &previous, std::ptr::null_mut());
        error.map_or(Ok(()), Err)
    }
}

// Do not take a terminal from the shell on a background start or 'bg'.
// Without job control the shell can share our group, so only stop ourselves.
fn stop_until_foreground() -> io::Result<()> {
    unsafe {
        let group = libc::getpgrp();
        let target = if group == libc::getpid() {
            -group
        } else {
            libc::getpid()
        };
        while !interrupted() {
            if libc::kill(target, libc::SIGSTOP) == -1 {
                return Err(io::Error::last_os_error());
            }
            let owner = libc::tcgetpgrp(libc::STDIN_FILENO);
            if owner == -1 {
                return Err(io::Error::last_os_error());
            }
            if owner == group {
                break;
            }
        }
        Ok(())
    }
}

struct Terminal {
    original: libc::termios,
    handed_off: bool,
}

impl Terminal {
    fn suspend(&mut self, child: &ChildGroup) -> io::Result<()> {
        unsafe {
            let mut pi = std::mem::zeroed();
            if libc::tcgetattr(libc::STDIN_FILENO, &mut pi) == -1 {
                return Err(io::Error::last_os_error());
            }
            foreground(libc::getpgrp(), Some(&self.original))?;
            self.handed_off = false;
            stop_until_foreground()?;
            if !interrupted() {
                foreground(child.group(), Some(&pi))?;
                self.handed_off = true;
                child.signal(libc::SIGCONT);
            }
            Ok(())
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if self.handed_off {
            let _ = foreground(unsafe { libc::getpgrp() }, Some(&self.original));
        }
    }
}

fn shutdown(cmd: &Command, child: &ChildGroup, grace: Duration) {
    // A stopped MCP server cannot handle TERM before CONT. Give the
    // whole group time to save even if Pi itself exits immediately.
    child.signal(libc::SIGTERM);
    child.signal(libc::SIGCONT);
    std::thread::sleep(grace);
    // Agents have their own process groups. Only their server can stop them,
    // so never kill it halfway.
    let deadline = Instant::now() + Duration::from_secs(5);
    while crate::team::route::serving(cmd) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    // ChildGroup kills survivors before reaping the leader.
}

const GRACE: Duration = Duration::from_millis(300);

pub(super) fn run(
    cmd: &mut Command,
    startup: Option<crate::team::wake::StartupMail>,
) -> Result<()> {
    let mut terminal = unsafe {
        let owner = libc::tcgetpgrp(libc::STDIN_FILENO);
        if owner != -1 {
            if owner != libc::getpgrp() {
                stop_until_foreground()?;
                if interrupted() {
                    return Ok(());
                }
            }
            let mut settings = std::mem::zeroed();
            if libc::tcgetattr(libc::STDIN_FILENO, &mut settings) == -1 {
                return Err(io::Error::last_os_error().into());
            }
            // After setpgid and before the first read, otherwise Pi can
            // stop on SIGTTIN. Only async-signal-safe calls after fork.
            cmd.pre_exec(|| foreground(libc::getpid(), None));
            Some(Terminal {
                original: settings,
                handed_off: true,
            })
        } else {
            None
        }
    };
    if interrupted() {
        return Ok(());
    }
    let child = ChildGroup::spawn(cmd).context("starting Pi")?;
    if let Some(mail) = startup {
        mail.started();
    }
    crate::team::route::pi_child(cmd, child.group() as u32)?;
    loop {
        if interrupted() {
            shutdown(cmd, &child, GRACE);
            return Ok(());
        }
        if let Some(info) = child.terminal_status()? {
            if info.si_code == libc::CLD_STOPPED {
                let result = terminal
                    .as_mut()
                    .context("pi stopped without a terminal")
                    .and_then(|tty| Ok(tty.suspend(&child)?));
                if result.is_err() {
                    shutdown(cmd, &child, GRACE);
                }
                result?;
                continue;
            }
            shutdown(cmd, &child, Duration::ZERO);
            let status = unsafe { info.si_status() };
            ensure!(
                info.si_code == libc::CLD_EXITED && status == 0,
                "pi: {status}"
            );
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
