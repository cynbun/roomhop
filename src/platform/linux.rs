//! The Linux side. No tray icon: the usual tray libraries pull in GTK, which
//! would cost more than the whole app. Control is through the web app, the
//! command line (`roomhop switch TV`, `roomhop keep`, `roomhop panic`) and,
//! on X11, global hotkeys. On Wayland, apps can't grab global hotkeys, so
//! bind keys in the compositor instead (see the README for Hyprland binds).
//! "Keep this setup?" shows as a desktop notification (notify-send, or
//! `hyprctl notify` on Hyprland).

use crate::core::{Cmd, HotkeyAction, Hub, lock};
use anyhow::Result;
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::sync::Arc;
use std::time::Duration;

fn parse_hotkey(s: &str) -> Option<HotKey> {
    let fixed: Vec<String> = s
        .split('+')
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .map(|p| match p.to_ascii_lowercase().as_str() {
            "win" | "windows" => "Super".to_string(),
            _ => p.to_string(),
        })
        .collect();
    fixed.join("+").parse::<HotKey>().ok()
}

fn notify(text: &str, seconds: u64) {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        let _ = std::process::Command::new("hyprctl")
            .args(["notify", "1", &(seconds * 1000).to_string(), "0", text])
            .output();
        return;
    }
    let mut c = std::process::Command::new("notify-send");
    c.args([
        "-a",
        crate::brand::NAME,
        "-t",
        &(seconds * 1000).to_string(),
        crate::brand::NAME,
        text,
    ]);
    // Wait on it in the background so it doesn't linger as a zombie.
    if let Ok(mut child) = c.spawn() {
        std::thread::spawn(move || child.wait());
    }
}

pub fn run_ui(hub: Arc<Hub>, admin_url: String, open_settings: bool, _demo: bool) -> Result<()> {
    if open_settings {
        crate::platform::open_window(&admin_url);
    }
    let manager = if crate::platform::hotkeys_supported() {
        GlobalHotKeyManager::new().ok()
    } else {
        None
    };
    let mut registered: Vec<(HotKey, HotkeyAction)> = vec![];
    let mut spec: Vec<(String, HotkeyAction)> = vec![];
    let mut last_pending: Option<u64> = None;
    let rx = GlobalHotKeyEvent::receiver();
    loop {
        // Hotkeys, then a look at the state, about five times a second.
        while let Ok(e) = rx.try_recv() {
            if e.state() != HotKeyState::Pressed {
                continue;
            }
            if let Some((_, a)) = registered.iter().find(|(k, _)| k.id() == e.id()) {
                let cmd = match a {
                    HotkeyAction::Profile(p) => Cmd::Apply(p.clone()),
                    HotkeyAction::Confirm => Cmd::Confirm(None),
                    HotkeyAction::Panic => Cmd::Panic,
                };
                let h = hub.clone();
                std::thread::spawn(move || {
                    if let Err(e) = h.ask(cmd, Duration::from_secs(40)) {
                        notify(&e, 8);
                    }
                });
            }
        }
        let (pending, hotkeys) = {
            let v = lock(&hub.view);
            (v.pending.clone(), v.hotkeys.clone())
        };
        if let Some(m) = &manager
            && hotkeys != spec
        {
            for (k, _) in registered.drain(..) {
                let _ = m.unregister(k);
            }
            let mut problems = vec![];
            for (text, a) in &hotkeys {
                match parse_hotkey(text).map(|k| (m.register(k), k)) {
                    Some((Ok(()), k)) => registered.push((k, a.clone())),
                    _ => problems.push(format!("Hotkey {text} couldn't be registered.")),
                }
            }
            spec = hotkeys;
            hub.send(Cmd::HotkeyProblems(problems));
        }
        let id = pending.as_ref().map(|p| p.0);
        if id != last_pending {
            if let Some((_, what, deadline)) = &pending {
                let secs = deadline
                    .saturating_duration_since(std::time::Instant::now())
                    .as_secs();
                notify(
                    &format!(
                        "Keep \"{what}\"? Going back in {secs} s. Keep it from the web app or with `{} keep`.",
                        crate::brand::BIN
                    ),
                    secs,
                );
            }
            last_pending = id;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}
