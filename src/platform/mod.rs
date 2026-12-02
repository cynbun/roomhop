//! OS bits that aren't displays: starting programs, autostart, opening the
//! settings window, and the UI loop (tray on Windows, hotkeys only on Linux).

use crate::brand;
use anyhow::Result;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(windows)]
pub mod windows;

#[cfg_attr(windows, allow(dead_code))]
/// Splits "a \"b c\" d" into ["a", "b c", "d"].
pub fn split_args(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut quoted = false;
    let mut any = false;
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Starts a program, script, file or URL (steam://...) after a switch.
pub fn run_program(command: &str, args: &str) -> Result<()> {
    let command = command.trim();
    if command.is_empty() {
        return Ok(());
    }
    #[cfg(windows)]
    {
        windows::shell_open(command, args)
    }
    #[cfg(not(windows))]
    {
        let mut c = if command.contains("://") && args.trim().is_empty() {
            let mut c = std::process::Command::new("xdg-open");
            c.arg(command);
            c
        } else {
            let mut c = std::process::Command::new(command);
            c.args(split_args(args));
            c
        };
        let mut child = c
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        // Reap it when it ends, so no zombie stays behind.
        std::thread::spawn(move || child.wait());
        Ok(())
    }
}

pub fn hotkeys_supported() -> bool {
    if cfg!(windows) {
        return true;
    }
    std::env::var_os("WAYLAND_DISPLAY").is_none() && std::env::var_os("DISPLAY").is_some()
}

#[cfg(windows)]
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

pub fn autostart_enabled() -> bool {
    #[cfg(windows)]
    {
        windows::reg_string_exists(RUN_KEY, brand::NAME)
    }
    #[cfg(not(windows))]
    {
        autostart_file().is_some_and(|p| p.exists())
    }
}

#[cfg(not(windows))]
fn autostart_file() -> Option<std::path::PathBuf> {
    directories::BaseDirs::new().map(|b| {
        b.config_dir()
            .join("autostart")
            .join(format!("{}.desktop", brand::BIN))
    })
}

pub fn set_autostart(on: bool) -> Result<()> {
    let exe = std::env::current_exe()?;
    #[cfg(windows)]
    {
        let ok = if on {
            windows::reg_write_string(RUN_KEY, brand::NAME, &format!("\"{}\"", exe.display()))
        } else {
            windows::reg_delete_value(RUN_KEY, brand::NAME) || !autostart_enabled()
        };
        if !ok {
            anyhow::bail!("couldn't change the startup entry in the registry");
        }
    }
    #[cfg(not(windows))]
    {
        let path = autostart_file().ok_or_else(|| anyhow::anyhow!("no config folder"))?;
        if on {
            if let Some(d) = path.parent() {
                std::fs::create_dir_all(d)?;
            }
            std::fs::write(
                &path,
                format!(
                    "[Desktop Entry]\nType=Application\nName={}\nComment={}\nExec=\"{}\"\nIcon={}\nX-GNOME-Autostart-enabled=true\n",
                    brand::NAME,
                    brand::TAGLINE,
                    exe.display(),
                    brand::BIN
                ),
            )?;
        } else if path.exists() {
            std::fs::remove_file(path)?;
        }
    }
    Ok(())
}

/// Opens the settings page as an app-style window: Edge `--app` on Windows
/// (always installed), a Chromium-family browser `--app` on Linux, else the
/// default browser.
pub fn open_window(url: &str) {
    #[cfg(windows)]
    windows::open_app_window(url);
    #[cfg(not(windows))]
    {
        for b in [
            "chromium",
            "chromium-browser",
            "google-chrome",
            "google-chrome-stable",
            "brave",
            "microsoft-edge",
        ] {
            let ok = std::process::Command::new(b)
                .arg(format!("--app={url}"))
                .arg("--window-size=1180,820")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .is_ok();
            if ok {
                return;
            }
        }
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_split_like_a_shell() {
        assert_eq!(
            split_args(r#"-applaunch 123 "C:\My Games\x" "" end"#),
            vec!["-applaunch", "123", r"C:\My Games\x", "", "end"]
        );
        assert!(split_args("   ").is_empty());
    }
}
