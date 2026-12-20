//! Terminal agenta. Jedynym źródłem wejścia PTY jest stdin użytkownika.
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};

/// Write end of the self-pipe. The SIGWINCH handler writes one byte (async-signal-safe),
/// waking the resize thread blocked on the read end. -1 until the pipe is set up.
static WINCH_PIPE_W: AtomicI32 = AtomicI32::new(-1);

#[cfg(unix)]
extern "C" fn handle_winch(_sig: libc::c_int) {
    let fd = WINCH_PIPE_W.load(Ordering::SeqCst);
    if fd >= 0 {
        let b = 1u8;
        unsafe {
            libc::write(fd, &b as *const u8 as *const libc::c_void, 1);
        }
    }
}

/// Owned half: holds the child process, master PTY (shared via Arc), and original termios.
/// Call `wait(self)` on the main thread to wait for child exit.
pub struct ProxyChild {
    child: Box<dyn Child + Send + Sync>,
    /// Shared with the SIGWINCH thread so it can resize the PTY on terminal resize.
    master: Arc<Mutex<Box<dyn MasterPty + Send>>>,
    orig_termios: Option<libc::termios>,
    output_done: mpsc::Receiver<()>,
}

impl ProxyChild {
    /// Wait for the child process to exit, restore terminal, return exit code.
    pub fn wait(mut self) -> i32 {
        let code = self.child.wait().map(|s| s.exit_code() as i32).unwrap_or(1);
        // Flush the agent's own farewell before the wrapper prints its hint.
        // A descendant can keep the PTY open even after the agent has exited.
        let _ = self.output_done.recv_timeout(Duration::from_millis(200));
        if let Some(orig) = self.orig_termios.take() {
            restore_raw(&orig);
        }
        code
    }

    pub fn resize_to_current(&self) {
        let (rows, cols) = term_size();
        if let Ok(m) = self.master.lock() {
            let _ = m.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
        }
    }
}

/// Spawns the interactive child with its own PTY.
pub struct Proxy;

impl Proxy {
    pub fn spawn(
        command: &[String],
        cwd: &Path,
        env: &[(String, String)],
    ) -> Result<ProxyChild> {
        let (rows, cols) = term_size();
        let (program, args) = command.split_first().context("empty command")?;
        let pty = native_pty_system();
        let pair = pty
            .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
            .map_err(|e| anyhow::anyhow!("openpty: {e}"))?;
        let mut cmd = CommandBuilder::new(program);
        cmd.args(args);
        cmd.cwd(cwd);
        // Podpowiedź dla herdr dotyczy tylko procesu wrappera, nie agenta i jego dzieci.
        cmd.env_remove("HERDR_AGENT");
        for (k, v) in env {
            cmd.env(k, v);
        }
        let child = pair.slave.spawn_command(cmd).map_err(|e| anyhow::anyhow!("spawn: {e}"))?;
        drop(pair.slave);

        #[cfg(unix)]
        let winch_read_fd: libc::c_int = unsafe {
            let mut fds = [0 as libc::c_int; 2];
            if libc::pipe(fds.as_mut_ptr()) == 0 {
                WINCH_PIPE_W.store(fds[1], Ordering::SeqCst);
                let mut sa: libc::sigaction = std::mem::zeroed();
                sa.sa_sigaction = handle_winch as *const () as usize;
                libc::sigemptyset(&mut sa.sa_mask);
                sa.sa_flags = libc::SA_RESTART;
                libc::sigaction(libc::SIGWINCH, &sa, std::ptr::null_mut());
            }
            fds[0]
        };

        let master_arc: Arc<Mutex<Box<dyn MasterPty + Send>>> =
            Arc::new(Mutex::new(pair.master));

        let mut reader = {
            let m = master_arc.lock().unwrap();
            m.try_clone_reader().map_err(|e| anyhow::anyhow!("reader: {e}"))?
        };
        let mut writer = master_arc.lock().unwrap().take_writer()
            .map_err(|e| anyhow::anyhow!("writer: {e}"))?;
        let (done, output_done) = mpsc::channel();
        std::thread::spawn(move || {
            let mut output = std::io::stdout();
            let mut buf = [0; 8192];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 || output.write_all(&buf[..n]).is_err() || output.flush().is_err() {
                    break;
                }
            }
            let _ = done.send(());
        });

        let orig_termios = enter_raw();
        std::thread::spawn(move || {
            let mut input = std::io::stdin();
            let mut buf = [0; 4096];
            while let Ok(n) = input.read(&mut buf) {
                if n == 0 || writer.write_all(&buf[..n]).is_err() || writer.flush().is_err() {
                    break;
                }
            }
        });

        // SIGWINCH resize thread
        #[cfg(unix)]
        {
            let master_arc = Arc::clone(&master_arc);
            std::thread::spawn(move || {
                let mut buf = [0u8; 64];
                loop {
                    let n = unsafe {
                        libc::read(
                            winch_read_fd,
                            buf.as_mut_ptr() as *mut libc::c_void,
                            buf.len(),
                        )
                    };
                    if n <= 0 {
                        break;
                    }
                    let (rows, cols) = term_size();
                    if let Ok(m) = master_arc.lock() {
                        let _ = m.resize(PtySize {
                            rows,
                            cols,
                            pixel_width: 0,
                            pixel_height: 0,
                        });
                    }
                }
            });
        }

        let child_part = ProxyChild { child, master: master_arc, orig_termios, output_done };
        Ok(child_part)
    }
}

fn term_size() -> (u16, u16) {
    #[cfg(unix)]
    unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        if libc::ioctl(0, libc::TIOCGWINSZ, &mut ws) == 0 && ws.ws_row > 0 {
            return (ws.ws_row, ws.ws_col);
        }
    }
    (24, 80)
}

fn enter_raw() -> Option<libc::termios> {
    #[cfg(unix)]
    unsafe {
        let mut t: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(0, &mut t) != 0 {
            return None;
        }
        let orig = t;
        libc::cfmakeraw(&mut t);
        libc::tcsetattr(0, libc::TCSANOW, &t);
        return Some(orig);
    }
    #[allow(unreachable_code)]
    None
}

fn restore_raw(orig: &libc::termios) {
    #[cfg(unix)]
    unsafe {
        libc::tcsetattr(0, libc::TCSANOW, orig);
    }
}
