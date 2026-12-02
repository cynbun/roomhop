#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod audio;
mod automation;
mod backend;
mod brand;
mod core;
mod edid;
mod http;
mod icons;
mod logo;
mod model;
mod pair;
mod platform;
mod profile;
mod safeapply;
mod server;
mod store;

use crate::core::{Core, Hub, Options, View};
use anyhow::{Result, bail};
use serde_json::json;
use std::sync::{Arc, Mutex};

fn help() -> String {
    format!(
        "{name} {ver}: {tag}

Usage:
  {bin}                      start in the background (tray icon, web app)
  {bin} settings             open the settings window
  {bin} switch <profile>     switch to a profile (by name)
  {bin} switch <profile> --dry-run [--validate]
                             print what would change, change nothing
  {bin} keep                 keep the change that's waiting
  {bin} back                 go back now instead of waiting
  {bin} undo                 back to the setup before the last switch
  {bin} panic                straight to the emergency profile (Desk unless you
                             picked another), no questions
  {bin} rotate <display> <0|90|180|270>
                             turn a display (by name, or main, second, tv)
  {bin} list                 the displays and what they can do
  {bin} profiles             the saved profiles
  {bin} audio                the sound outputs and inputs
  {bin} sound <output|input> <name>
                             make that the default (part of the name is enough)
  {bin} pair                 make a pairing code for a phone or tablet
  {bin} demo                 try it with pretend displays (nothing real changes)
  {bin} quit                 stop the background copy

Hotkeys while it runs: {keep} keeps a change, {panic} switches to the
emergency profile. Change them in the settings.

Settings, profiles and the log live in {dir}",
        name = brand::NAME,
        ver = env!("CARGO_PKG_VERSION"),
        tag = brand::TAGLINE,
        bin = brand::BIN,
        dir = store::data_dir().display(),
        keep = or_none(&store::Settings::load().0.confirm_hotkey),
        panic = or_none(&store::Settings::load().0.panic_hotkey),
    )
}

fn or_none(s: &str) -> String {
    if s.trim().is_empty() {
        "(none)".into()
    } else {
        s.to_string()
    }
}

fn attach_console() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let first = args.first().map(String::as_str).unwrap_or("");
    if !matches!(first, "" | "run" | "demo") {
        attach_console();
    }
    let res = match first {
        "" | "run" => run(false),
        "demo" => {
            attach_console();
            run(true)
        }
        "-h" | "--help" | "help" => {
            println!("{}", help());
            Ok(())
        }
        "-V" | "--version" => {
            println!("{} {}", brand::NAME, env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "list" => list(),
        "profiles" => profiles(),
        "audio" => audio_list(),
        "switch" | "apply" => switch(&args[1..]),
        "keep" | "confirm" => remote("POST", "/api/confirm", None),
        "back" | "revert" => remote("POST", "/api/revert", None),
        "undo" => remote("POST", "/api/undo", None),
        "panic" => remote("POST", "/api/panic", None),
        "rotate" => rotate(&args[1..]),
        "sound" => sound(&args[1..]),
        "quit" => quit(),
        "settings" => settings(),
        "pair" => pair_cli(),
        "__assets" => logo::write_assets(std::path::Path::new(
            args.get(1).map(String::as_str).unwrap_or("assets"),
        )),
        other => {
            eprintln!("Unknown command \"{other}\".\n\n{}", help());
            std::process::exit(2);
        }
    };
    if let Err(e) = res {
        eprintln!("{e:#}");
        if matches!(first, "" | "run" | "settings") {
            store::log(&format!("stopped with an error: {e:#}"));
        }
        std::process::exit(1);
    }
}

fn rotate(args: &[String]) -> Result<()> {
    let usage = format!(
        "Usage: {bin} rotate <display> <0|90|180|270>, for example: {bin} rotate second 180",
        bin = brand::BIN
    );
    let [name @ .., deg] = args else {
        bail!("{usage}");
    };
    let name = name.join(" ");
    let deg = match deg.parse::<u16>() {
        Ok(d @ (0 | 90 | 180 | 270)) if !name.is_empty() => d,
        _ => bail!("{usage}"),
    };
    let state = server::call("GET", "/api/state", None)?;
    let key = find_display(&state, &name)?;
    remote(
        "POST",
        "/api/adjust",
        Some(&json!({"display": key, "rotation": deg})),
    )
}

fn sound(args: &[String]) -> Result<()> {
    let (flow, list) = match args.first().map(String::as_str) {
        Some("output") => ("output", "devices"),
        Some("input") => ("input", "inputs"),
        _ => ("", ""),
    };
    let want = args.get(1..).unwrap_or_default().join(" ").to_lowercase();
    if flow.is_empty() || want.is_empty() {
        bail!(
            "Usage: {bin} sound <output|input> <name>. See the names with: {bin} audio",
            bin = brand::BIN
        );
    }
    let state = server::call("GET", "/api/state", None)?;
    let hits: Vec<_> = state["audio"][list]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| {
            d["name"]
                .as_str()
                .is_some_and(|n| n.to_lowercase().contains(&want))
        })
        .collect();
    let [d] = hits[..] else {
        bail!(
            "{} sound {flow}s fit \"{want}\". See the names with: {} audio",
            if hits.is_empty() { "No" } else { "Several" },
            brand::BIN
        );
    };
    remote(
        "POST",
        "/api/sound",
        Some(&json!({"flow": flow, "id": d["id"]})),
    )
}

/// The key of the display called `name`: its role (main, second, tv), its
/// full name, or a part of the name that fits only one display.
fn find_display(state: &serde_json::Value, name: &str) -> Result<String> {
    let want = name.to_lowercase();
    let empty = vec![];
    let all = state["displays"].as_array().unwrap_or(&empty);
    let text = |d: &serde_json::Value, k: &str| d[k].as_str().unwrap_or("").to_lowercase();
    let mut hits: Vec<_> = all
        .iter()
        .filter(|d| text(d, "role") == want || text(d, "label") == want)
        .collect();
    if hits.is_empty() {
        hits = all
            .iter()
            .filter(|d| text(d, "label").contains(&want))
            .collect();
    }
    if let [d] = hits[..] {
        return Ok(d["key"].as_str().unwrap_or("").to_string());
    }
    let names: Vec<&str> = all.iter().filter_map(|d| d["label"].as_str()).collect();
    bail!(
        "{} \"{name}\". The displays are: {}.",
        if hits.is_empty() {
            "No display is called"
        } else {
            "More than one display fits"
        },
        names.join(", ")
    )
}

fn remote(method: &str, path: &str, body: Option<&serde_json::Value>) -> Result<()> {
    let v = server::call(method, path, body)?;
    if let Some(m) = v["message"].as_str() {
        println!("{m}");
    } else {
        println!("Done.");
    }
    Ok(())
}

fn quit() -> Result<()> {
    match server::call("POST", "/api/quit", None) {
        Ok(_) => {
            println!("Stopped.");
            Ok(())
        }
        Err(e) => bail!("{e}"),
    }
}

fn settings() -> Result<()> {
    if server::running() {
        let info: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(server::conn_file())?)?;
        platform::open_window(&format!(
            "http://127.0.0.1:{}/#a={}",
            info["port"],
            info["token"].as_str().unwrap_or("")
        ));
        return Ok(());
    }
    // Not running yet: start it, with the settings window open.
    unsafe { std::env::set_var("ROOMHOP_OPEN_SETTINGS", "1") };
    run(false)
}

fn list() -> Result<()> {
    let b = backend::detect()?;
    for d in b.query()? {
        let state = if !d.connected {
            "not connected".to_string()
        } else if !d.enabled {
            "off".to_string()
        } else {
            format!(
                "on, {} at {},{}{}{}",
                d.mode.map(|m| m.to_string()).unwrap_or_default(),
                d.x,
                d.y,
                if d.primary { ", main display" } else { "" },
                if d.rotation != 0 {
                    format!(", rotated {}°", d.rotation)
                } else {
                    String::new()
                }
            )
        };
        println!("{} ({}, {}): {state}", d.label, d.tech, d.id.short());
        println!(
            "  maker {} product {:04X}  port {}",
            d.id.make, d.id.product, d.id.port
        );
        if let Some(p) = d.preferred {
            println!("  native: {p}");
        }
        if let Some(h) = d.hdr {
            println!("  HDR: {}", if h { "on" } else { "off" });
        }
        if let Some(s) = d.scale {
            println!(
                "  scaling: {s}% (offers {})",
                d.scales
                    .iter()
                    .map(|s| format!("{s}%"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        let mut sizes: Vec<(u32, u32)> = vec![];
        for m in &d.modes {
            if !sizes.contains(&(m.width, m.height)) {
                sizes.push((m.width, m.height));
            }
        }
        for (w, h) in sizes.iter().take(6) {
            let rates: Vec<String> = d
                .modes
                .iter()
                .filter(|m| m.width == *w && m.height == *h)
                .map(|m| m.hz_label())
                .collect();
            println!("  {w}x{h}: {} Hz", rates.join(", "));
        }
        if sizes.len() > 6 {
            println!("  ...and {} more sizes", sizes.len() - 6);
        }
    }
    Ok(())
}

fn profiles() -> Result<()> {
    let (p, err) = store::Profiles::load();
    if let Some(e) = err {
        eprintln!("{e}");
    }
    if p.list.is_empty() {
        println!(
            "No profiles yet. Start {} and check the displays in the settings window.",
            brand::BIN
        );
    }
    for pr in &p.list {
        println!(
            "{}{}{}{}",
            pr.name,
            if pr.favourite { "  (favourite)" } else { "" },
            if pr.partial {
                "  (only some displays)"
            } else {
                ""
            },
            if pr.hotkey.is_empty() {
                String::new()
            } else {
                format!("  {}", pr.hotkey)
            }
        );
    }
    Ok(())
}

fn audio_list() -> Result<()> {
    #[cfg(windows)]
    audio::com_init();
    let Some(a) = audio::detect() else {
        bail!("Sound switching isn't supported here.");
    };
    for flow in audio::Flow::BOTH {
        let def = a.default_id(flow)?;
        println!("Sound {}s:", flow.word());
        for d in a.list(flow)? {
            println!(
                "{}{}\n  {}",
                d.name,
                if Some(&d.id) == def.as_ref() {
                    "  (default)"
                } else {
                    ""
                },
                d.id
            );
        }
    }
    Ok(())
}

fn pair_cli() -> Result<()> {
    let v = server::call("POST", "/api/pairing", None)?;
    println!(
        "On the phone, open {} and type the code {} (good for {} minutes).",
        v["url"].as_str().unwrap_or("?"),
        v["code"].as_str().unwrap_or("?"),
        v["expires_in"].as_u64().unwrap_or(600) / 60
    );
    println!("Or open settings on the PC and scan the QR code.");
    Ok(())
}

/// `switch <name>`: through the running copy (safe apply), or `--dry-run`
/// locally without changing anything.
fn switch(args: &[String]) -> Result<()> {
    let dry = args.iter().any(|a| a == "--dry-run" || a == "-n");
    let validate = args.iter().any(|a| a == "--validate");
    let name: Vec<&str> = args
        .iter()
        .filter(|a| !a.starts_with('-'))
        .map(String::as_str)
        .collect();
    let name = name.join(" ");
    if !dry {
        if name.is_empty() {
            bail!("Which profile? Try `{} profiles`.", brand::BIN);
        }
        return remote("POST", "/api/apply", Some(&json!({"profile": name})));
    }
    let b = backend::detect()?;
    let displays = b.query()?;
    let (saved, _) = store::Profiles::load();
    let (settings, _) = store::Settings::load();
    let mut list = saved.list.clone();
    if list.is_empty() || !settings.setup_done {
        // Nothing confirmed yet: show the defaults the setup card would make.
        let g = core::guess_roles(&displays, &settings.roles);
        println!("Display roles (guessed; confirm them in the settings window):");
        for (role, x) in [
            ("Main monitor", &g.main),
            ("Second monitor", &g.second),
            ("TV", &g.tv),
        ] {
            match x {
                Some((_, name, why)) => println!("  {role}: {name} ({why})"),
                None => println!("  {role}: none found"),
            }
        }
        let key = |k: &Option<(String, String, String)>| {
            k.as_ref()
                .and_then(|k| displays.iter().find(|d| d.key == k.0))
                .map(|d| d.id.clone())
        };
        let roles = store::Roles {
            main: key(&g.main),
            second: key(&g.second),
            tv: key(&g.tv),
        };
        list = core::default_profiles(&displays, &roles);
        if roles.tv.is_none() {
            println!("  (no TV right now, so there's no TV profile to show)");
        }
        println!();
    }
    let picked: Vec<&profile::Profile> = if name.is_empty() {
        list.iter().collect()
    } else {
        list.iter()
            .filter(|p| p.name.eq_ignore_ascii_case(&name) || p.id == name)
            .collect()
    };
    if picked.is_empty() {
        bail!("There's no profile called \"{name}\".");
    }
    for p in picked {
        for l in core::dry_run_lines(p, &displays, b.as_ref(), validate) {
            println!("{l}");
        }
        println!();
    }
    println!("Dry run: nothing was changed.");
    Ok(())
}

/// The background app: core thread, web server, tray or hotkeys.
fn run(demo: bool) -> Result<()> {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        store::log(&format!("crash: {info}"));
        default_hook(info);
    }));
    if demo {
        // The demo keeps its files apart and never touches real displays.
        let dir = std::env::temp_dir().join(format!("{}-demo", brand::BIN));
        unsafe { std::env::set_var(format!("{}_HOME", brand::BIN.to_uppercase()), &dir) };
    } else {
        #[cfg(windows)]
        if !platform::windows::single_instance() {
            if server::running() {
                return settings();
            }
            let text = format!(
                "Another copy of {} is already running (installed or portable). Quit it from the tray first.",
                brand::NAME
            );
            platform::windows::message(&text);
            bail!("{text}");
        }
        if server::running() {
            return settings();
        }
    }
    let (backend, audio): (Box<dyn backend::Backend>, Option<Box<dyn audio::Audio>>) = if demo {
        (
            Box::new(backend::fake::Fake::new(backend::fake::desk_and_tv())),
            Some(Box::new(audio::FakeAudio::default())),
        )
    } else {
        (backend::detect()?, audio::detect())
    };
    let (settings, _) = store::Settings::load();
    store::log(&format!("started, version {}", env!("CARGO_PKG_VERSION")));
    let (tx, rx) = std::sync::mpsc::channel();
    let hub = Arc::new(Hub {
        view: Mutex::new(View::default()),
        streams: Mutex::new(vec![]),
        notify: Mutex::new(None),
        tx,
        pairing: Arc::new(Mutex::new(pair::Pairing::load())),
        lan: Mutex::new(Default::default()),
        name_url: Mutex::new(None),
    });
    let core = Core::new(
        backend,
        audio,
        hub.clone(),
        Options {
            demo,
            autostart: platform::autostart_enabled,
            set_autostart: platform::set_autostart,
        },
    );
    let first_run = core.first_run();
    // The demo stays on this PC only unless asked otherwise.
    let phone = settings.phone_enabled && (!demo || std::env::var_os("ROOMHOP_DEMO_LAN").is_some());
    let port = if demo {
        settings.port.wrapping_add(1)
    } else if settings.new_port_each_start {
        pair::random_port()
    } else {
        settings.port
    };
    let (_ctx, local_port) = server::start(hub.clone(), port, phone, &settings.lan_ip)?;
    let admin_url = format!(
        "http://127.0.0.1:{local_port}/#a={}",
        serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(server::conn_file())?)?
            ["token"]
            .as_str()
            .unwrap_or("")
    );
    if demo {
        println!("Demo running with pretend displays. Open {admin_url}");
        // The demo stays off the network, so "pairing" happens on this PC.
        *crate::core::lock(&hub.lan) = (
            format!("http://127.0.0.1:{local_port}/"),
            "127.0.0.1".into(),
            true,
            None,
        );
        let mut p = crate::core::lock(&hub.pairing);
        p.devices.retain(|d| d.name != "Demo phone");
        let code = p.start(std::time::Instant::now()).code.clone();
        if let Ok((_, tok)) = p.pair(&code, "Demo phone", std::time::Instant::now()) {
            println!("As a paired phone: http://127.0.0.1:{local_port}/#t={tok}");
        }
    }
    let core_thread = std::thread::Builder::new()
        .name("core".into())
        .spawn(move || core.run(rx))?;
    let open = !demo && (first_run || std::env::var_os("ROOMHOP_OPEN_SETTINGS").is_some());
    let ui_hub = hub.clone();
    #[cfg(windows)]
    {
        let h2 = hub.clone();
        std::thread::spawn(move || {
            let _ = core_thread.join();
            server::stop_file();
            let _ = h2;
            platform::windows::quit_ui();
            // The tray should be gone in a moment. Never hang around without it.
            std::thread::sleep(std::time::Duration::from_secs(5));
            store::log("stopped, but the tray didn't close by itself");
            std::process::exit(0);
        });
        platform::windows::run_ui(ui_hub, admin_url, open, demo)?;
        server::stop_file();
        store::log("stopped");
    }
    #[cfg(not(windows))]
    {
        std::thread::spawn(move || {
            let _ = core_thread.join();
            server::stop_file();
            store::log("stopped");
            std::process::exit(0);
        });
        platform::linux::run_ui(ui_hub, admin_url, open, demo)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_names() {
        let s = json!({"displays": [
            {"key": "a", "label": "Alpha 27Q", "role": "main"},
            {"key": "b", "label": "Beta 27Q", "role": "second"},
            {"key": "c", "label": "Big TV", "role": "tv"},
        ]});
        assert_eq!(find_display(&s, "second").unwrap(), "b");
        assert_eq!(find_display(&s, "big tv").unwrap(), "c");
        assert_eq!(find_display(&s, "alpha").unwrap(), "a");
        assert!(find_display(&s, "27q").is_err());
        assert!(find_display(&s, "nope").is_err());
    }
}
