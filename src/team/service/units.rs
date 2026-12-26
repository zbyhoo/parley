//! User units only. Keep manager registration explicit, never invoke a shell.
use super::*;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::DirBuilderExt;

const LABEL: &str = "org.parley.runtime";

fn render(mac: bool, exe: &str, home: &str) -> Result<String> {
    ensure!(
        exe.starts_with('/')
            && home.starts_with('/')
            && !home.contains(':')
            && !exe.chars().chain(home.chars()).any(char::is_control),
        "Niepoprawna ścieżka"
    );
    let path = format!(
        "/usr/local/bin:/opt/homebrew/bin:/usr/bin:/bin:{home}/.local/bin:{home}/.cargo/bin"
    );
    if mac {
        let escape = |s: &str| {
            s.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        };
        let exe = escape(exe);
        let path = escape(&path);
        Ok(format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>{LABEL}</string>
<key>ProgramArguments</key><array><string>{exe}</string><string>service</string><string>run</string></array>
<key>EnvironmentVariables</key><dict><key>PATH</key><string>{path}</string></dict>
<key>RunAtLoad</key><true/>
<key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
<key>ThrottleInterval</key><integer>10</integer>
<key>AbandonProcessGroup</key><true/>
<key>Umask</key><integer>63</integer>
</dict></plist>
"#
        ))
    } else {
        let quote = |s: &str| {
            s.replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('%', "%%")
        };
        let exe = quote(exe).replace('$', "$$");
        let path = quote(&path);
        Ok(format!(
            r#"[Unit]
Description=Parley user service
[Service]
Type=simple
ExecStart="{exe}" service run
Environment="PATH={path}"
UMask=0077
Restart=on-failure
RestartSec=5
KillMode=process
[Install]
WantedBy=default.target
"#
        ))
    }
}
pub fn manage(op: &str, args: &[String], dry: bool) -> Result<()> {
    let mac = match args {
        [] => cfg!(target_os = "macos"),
        [os] if dry && os == "macos" => true,
        [os] if dry && os == "linux" => false,
        _ => bail!(HELP),
    };
    let home = std::env::var("HOME")?;
    let exe = std::env::current_exe()?;
    let text = render(mac, exe.to_str().context("UTF-8")?, &home)?;
    let path = PathBuf::from(&home).join(if mac {
        "Library/LaunchAgents/org.parley.runtime.plist"
    } else {
        ".config/systemd/user/parley.service"
    });
    let target = path.display();
    let domain = format!("gui/{}", unsafe { libc::geteuid() });
    let quoted = target.to_string().replace('\'', "'\\''");
    let instructions = match (mac, op) {
        (true, "install") => format!("launchctl bootstrap {domain} '{quoted}'"),
        (true, "uninstall") => format!("launchctl bootout {domain}/{LABEL}"),
        (true, _) => format!("launchctl print {domain}/{LABEL}"),
        (false, "install") => {
            "systemctl --user daemon-reload && systemctl --user enable --now parley.service".into()
        }
        (false, "uninstall") => "systemctl --user disable --now parley.service".into(),
        (false, _) => "systemctl --user status parley.service".into(),
    };
    if dry {
        if op == "install" {
            print!("{text}");
        }
        eprintln!("{op} · {target}\n{instructions}");
        return Ok(());
    }
    if op == "install" {
        let parent = path.parent().context("path")?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(text.as_bytes())?;
        temp.as_file().sync_all()?;
        temp.persist_noclobber(&path)
            .context("Nie nadpisuję istniejącego pliku usługi")?;
        println!("Zapisano {target}. Włącz usługę poleceniem\n{instructions}");
    } else {
        let lock = store::root()?.join("daemon.lock");
        if lock.try_exists()? {
            let file = journal::open(&lock, false)?;
            file.try_lock()
                .with_context(|| format!("Najpierw wyłącz usługę\n{instructions}"))?;
        }
        let mut file = journal::open(&path, false)?;
        let mut current = String::new();
        ensure!(
            file.metadata()?.len() == text.len() as u64
                && file.read_to_string(&mut current)? == text.len()
                && current == text,
            "Plik zmieniony lub utworzony przez inną binarkę"
        );
        fs::remove_file(&path)?;
        println!("Usunięto {target}.");
        if !mac {
            println!("Odśwież jednostki poleceniem systemctl --user daemon-reload");
        }
    }
    Ok(())
}

#[test]
fn quote_paths() {
    let plist = render(true, "/a & <b>", "/home/a").unwrap();
    assert!(plist.contains("/a &amp; &lt;b&gt;"));
    let unit = render(false, "/a %X \"x\" $HOME", "/home/a").unwrap();
    assert!(unit.contains(r#"ExecStart="/a %%X \"x\" $$HOME" service run"#));
    assert!(render(false, "/a\nBad", "/home").is_err());
}
