//! The Windows side: tray icon and menu, global hotkeys, the "Keep this
//! setup?" window, and a hidden window that hears about display changes.
//! All of it lives on the main thread, which only runs the message loop;
//! the real work happens on the core thread.

use crate::audio::Flow;
use crate::brand;
use crate::core::{Cmd, HotkeyAction, Hub, lock};
use crate::logo::{self, Look};
use anyhow::{Result, anyhow};
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use serde_json::Value;
use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{TrayIcon, TrayIconBuilder};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_STATE: u32 = WM_APP + 1;
const WM_QUEUE: u32 = WM_APP + 2;
const WM_QUIT_UI: u32 = WM_APP + 3;
const TIMER_COUNTDOWN: usize = 1;

static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
/// Menu clicks, hotkeys and notices from other threads, handled on the main thread.
static QUEUE: Mutex<Vec<Queued>> = Mutex::new(Vec::new());

enum Queued {
    Menu(String),
    Hotkey(u32),
    Notice(String),
    DisplayChange,
    Quit,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn post(msg: u32) {
    let h = MAIN_HWND.load(Ordering::Relaxed);
    if h != 0 {
        unsafe { PostMessageW(h as HWND, msg, 0, 0) };
    }
}

fn push(q: Queued) {
    lock(&QUEUE).push(q);
    post(WM_QUEUE);
}

/// Shows a short message in the corner window (from any thread).
pub fn notice(text: &str) {
    push(Queued::Notice(text.to_string()));
}

// ---- registry and shell helpers ----

pub fn reg_string_exists(sub: &str, name: &str) -> bool {
    use windows_sys::Win32::System::Registry::*;
    let (s, n) = (wide(sub), wide(name));
    let mut size = 0u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            s.as_ptr(),
            n.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        ) == ERROR_SUCCESS
    }
}

pub fn reg_write_string(sub: &str, name: &str, value: &str) -> bool {
    use windows_sys::Win32::System::Registry::*;
    let (s, n, v) = (wide(sub), wide(name), wide(value));
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            s.as_ptr(),
            n.as_ptr(),
            REG_SZ,
            v.as_ptr().cast(),
            (v.len() * 2) as u32,
        ) == ERROR_SUCCESS
    }
}

pub fn reg_delete_value(sub: &str, name: &str) -> bool {
    use windows_sys::Win32::System::Registry::*;
    let (s, n) = (wide(sub), wide(name));
    unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, s.as_ptr(), n.as_ptr()) == ERROR_SUCCESS }
}

fn reg_default_string(
    root: windows_sys::Win32::System::Registry::HKEY,
    sub: &str,
) -> Option<String> {
    use windows_sys::Win32::System::Registry::*;
    let s = wide(sub);
    let mut buf = [0u16; 520];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(
            root,
            s.as_ptr(),
            std::ptr::null(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if r != ERROR_SUCCESS {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

/// A plain message box, for trouble before there's a tray icon.
pub fn message(text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MessageBoxW};
    let (t, n) = (wide(text), wide(brand::NAME));
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            t.as_ptr(),
            n.as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        )
    };
}

/// ShellExecute "open": works for programs, scripts, documents and URLs
/// like steam://open/bigpicture.
pub fn shell_open(command: &str, args: &str) -> Result<()> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let (op, c, a) = (wide("open"), wide(command), wide(args));
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            c.as_ptr(),
            if args.trim().is_empty() {
                std::ptr::null()
            } else {
                a.as_ptr()
            },
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    if r <= 32 {
        return Err(anyhow!("Windows couldn't open it (code {r})"));
    }
    Ok(())
}

fn edge_path() -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    let sub = "Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\msedge.exe";
    reg_default_string(HKEY_LOCAL_MACHINE, sub)
        .or_else(|| reg_default_string(HKEY_CURRENT_USER, sub))
        .filter(|p| std::path::Path::new(p).exists())
        .or_else(|| {
            ["ProgramFiles(x86)", "ProgramFiles"].iter().find_map(|v| {
                let p = std::path::Path::new(&std::env::var_os(v)?)
                    .join("Microsoft\\Edge\\Application\\msedge.exe");
                p.exists().then(|| p.display().to_string())
            })
        })
}

pub fn open_app_window(url: &str) {
    if let Some(edge) = edge_path() {
        let ok = std::process::Command::new(edge)
            .arg(format!("--app={url}"))
            .arg("--window-size=1180,820")
            .spawn()
            .is_ok();
        if ok {
            return;
        }
    }
    let _ = shell_open(url, "");
}

// ---- hotkeys ----

/// "Ctrl+Alt+Win+1" -> a HotKey. Accepts Win as another name for Super.
pub fn parse_hotkey(s: &str) -> Option<HotKey> {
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

// ---- the UI state on the main thread ----

struct Ui {
    hub: Arc<Hub>,
    admin_url: String,
    tray: Option<TrayIcon>,
    hotkeys: Option<GlobalHotKeyManager>,
    registered: Vec<(HotKey, HotkeyAction)>,
    registered_spec: Vec<(String, HotkeyAction)>,
    version: u64,
    waiting_icon: bool,
    popup: HWND,
    popup_kind: Popup,
    demo: bool,
}

#[derive(Clone)]
enum Popup {
    None,
    Confirm {
        id: u64,
        what: String,
        deadline: Instant,
        total: Duration,
    },
    Notice {
        text: String,
        until: Instant,
    },
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

fn with_ui<R>(f: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    UI.with(|u| u.borrow_mut().as_mut().map(f))
}

pub fn run_ui(hub: Arc<Hub>, admin_url: String, open_settings: bool, demo: bool) -> Result<()> {
    unsafe {
        use windows_sys::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
        };
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let hwnd = create_main_window()?;
    MAIN_HWND.store(hwnd as isize, Ordering::Relaxed);
    *lock(&hub.notify) = Some(Box::new(|| post(WM_STATE)));
    MenuEvent::set_event_handler(Some(Arc::new(|e: MenuEvent| {
        push(Queued::Menu(e.id.0.clone()))
    })));
    GlobalHotKeyEvent::set_event_handler(Some(|e: GlobalHotKeyEvent| {
        if e.state() == HotKeyState::Pressed {
            push(Queued::Hotkey(e.id()));
        }
    }));
    let hotkeys = GlobalHotKeyManager::new().ok();
    let icon = tray_icon::Icon::from_rgba(logo::rgba(32, false, Look::Normal), 32, 32)?;
    let tray = TrayIconBuilder::new()
        .with_tooltip(brand::NAME)
        .with_icon(icon)
        .with_menu_on_left_click(true)
        .build()
        .ok();
    UI.with(|u| {
        *u.borrow_mut() = Some(Ui {
            hub: hub.clone(),
            admin_url: admin_url.clone(),
            tray,
            hotkeys,
            registered: vec![],
            registered_spec: vec![],
            version: 0,
            waiting_icon: false,
            popup: std::ptr::null_mut(),
            popup_kind: Popup::None,
            demo,
        })
    });
    if open_settings {
        crate::platform::open_window(&admin_url);
    }
    on_state();
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    unsafe {
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    UI.with(|u| u.borrow_mut().take());
    Ok(())
}

fn create_main_window() -> Result<HWND> {
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        let class = wide(&format!("{}Main", brand::NAME));
        let wc = WNDCLASSW {
            lpfnWndProc: Some(main_proc),
            hInstance: inst,
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);
        let pclass = wide(&format!("{}Popup", brand::NAME));
        let wc2 = WNDCLASSW {
            lpfnWndProc: Some(popup_proc),
            hInstance: inst,
            lpszClassName: pclass.as_ptr(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc2);
        let title = wide(brand::NAME);
        // A real (never shown) top-level window: message-only windows don't
        // get WM_DISPLAYCHANGE.
        let h = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            inst,
            std::ptr::null(),
        );
        if h.is_null() {
            return Err(anyhow!("couldn't create the main window"));
        }
        Ok(h)
    }
}

unsafe extern "system" fn main_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_STATE => {
            on_state();
            0
        }
        WM_QUEUE => {
            let items: Vec<Queued> = std::mem::take(&mut *lock(&QUEUE));
            for q in items {
                match q {
                    Queued::Menu(id) => on_menu(&id),
                    Queued::Hotkey(id) => on_hotkey(id),
                    Queued::Notice(t) => show_notice(&t),
                    Queued::Quit => {
                        with_ui(|u| u.hub.send(Cmd::Quit));
                    }
                    Queued::DisplayChange => {
                        with_ui(|u| u.hub.send(Cmd::Refresh));
                    }
                }
            }
            0
        }
        WM_QUIT_UI => {
            unsafe { PostQuitMessage(0) };
            0
        }
        // An installer replacing the program, taskkill, or Windows signing
        // out. Left to Windows, only this window would go and the program
        // would live on without a tray icon.
        WM_CLOSE => {
            push(Queued::Quit);
            0
        }
        WM_ENDSESSION => {
            if w != 0 {
                push(Queued::Quit);
            }
            0
        }
        WM_DISPLAYCHANGE => {
            // Windows can send this in the middle of another call here, while
            // the UI state is borrowed. Queue it instead.
            push(Queued::DisplayChange);
            0
        }
        WM_TIMER => {
            on_timer();
            0
        }
        _ => unsafe { DefWindowProcW(h, msg, w, l) },
    }
}

/// Asks the core on a helper thread, so the tray never freezes; failures
/// show up in the corner window.
fn ask_async(hub: &Arc<Hub>, cmd: Cmd) {
    let hub = hub.clone();
    std::thread::spawn(move || {
        if let Err(e) = hub.ask(cmd, Duration::from_secs(40)) {
            notice(&e);
        }
    });
}

fn on_hotkey(id: u32) {
    with_ui(|u| {
        let Some((_, action)) = u.registered.iter().find(|(k, _)| k.id() == id) else {
            return;
        };
        let cmd = match action {
            HotkeyAction::Profile(p) => Cmd::Apply(p.clone()),
            HotkeyAction::Confirm => Cmd::Confirm(None),
            HotkeyAction::Panic => Cmd::Panic,
        };
        ask_async(&u.hub, cmd);
    });
}

fn on_menu(id: &str) {
    let Some((hub, admin_url)) = with_ui(|u| (u.hub.clone(), u.admin_url.clone())) else {
        return;
    };
    let mut parts = id.splitn(3, ':');
    match (parts.next(), parts.next(), parts.next()) {
        (Some("keep"), _, _) => ask_async(&hub, Cmd::Confirm(None)),
        (Some("goback"), _, _) => ask_async(&hub, Cmd::Revert(None)),
        (Some("undo"), _, _) => ask_async(&hub, Cmd::Undo),
        (Some("panic"), _, _) => ask_async(&hub, Cmd::Panic),
        (Some("p"), Some(pid), _) => ask_async(&hub, Cmd::Apply(pid.to_string())),
        (Some("d"), Some(key), Some(rest)) => {
            let mut a = crate::core::Adjust {
                display: key.replace('|', ":"),
                ..Default::default()
            };
            if let Some(size) = rest.strip_prefix("res=") {
                if let Some((w, h)) = size.split_once('x') {
                    a.width = w.parse().ok();
                    a.height = h.parse().ok();
                }
            } else if let Some(hz) = rest.strip_prefix("hz=") {
                a.refresh_mhz = hz.parse().ok();
            } else if let Some(deg) = rest.strip_prefix("rot=") {
                a.rotation = deg.parse().ok();
            } else if rest == "on" {
                a.enabled = Some(true);
            } else if rest == "off" {
                a.enabled = Some(false);
            } else if rest == "primary" {
                a.primary = Some(true);
            }
            ask_async(&hub, Cmd::Adjust(a));
        }
        (Some("s"), Some(flow), Some(dev)) => {
            let flow = if flow == "in" {
                Flow::Input
            } else {
                Flow::Output
            };
            ask_async(&hub, Cmd::SetSound(flow, dev.to_string()));
        }
        (Some("save"), _, _) => crate::platform::open_window(&format!("{admin_url}&new")),
        (Some("open"), _, _) => crate::platform::open_window(&admin_url),
        (Some("autostart"), _, _) => {
            let on = !crate::platform::autostart_enabled();
            ask_async(&hub, Cmd::Autostart(on));
        }
        (Some("quit"), _, _) => {
            let _ = hub.ask(Cmd::Quit, Duration::from_secs(20));
            unsafe { PostQuitMessage(0) };
        }
        _ => {}
    }
}

fn hz(mhz: u64) -> String {
    crate::model::hz_label(mhz as u32)
}

/// Rebuilds the tray menu, tooltip, icon, hotkeys and popup from the view.
fn on_state() {
    with_ui(|u| {
        // state_for locks the view itself, so read it before taking the lock.
        let state = u.hub.state_for(false, None);
        let (pending, hotkeys, version) = {
            let v = lock(&u.hub.view);
            (v.pending.clone(), v.hotkeys.clone(), v.version)
        };
        if version == u.version && version != 0 {
            return;
        }
        u.version = version;
        if hotkeys != u.registered_spec {
            register_hotkeys(u, &hotkeys);
        }
        if let Some(tray) = &u.tray {
            match build_menu(&state, pending.is_some(), &u.registered_spec) {
                Ok(menu) => tray.set_menu(Some(Box::new(menu))),
                Err(e) => eprintln!("menu: {e}"),
            }
            let tip = tooltip(&state, &pending);
            let _ = tray.set_tooltip(Some(tip));
            let waiting = pending.is_some();
            if waiting != u.waiting_icon {
                u.waiting_icon = waiting;
                let look = if waiting { Look::Waiting } else { Look::Normal };
                if let Ok(i) = tray_icon::Icon::from_rgba(logo::rgba(32, false, look), 32, 32) {
                    let _ = tray.set_icon(Some(i));
                }
            }
        }
        match pending {
            Some((id, what, deadline)) => {
                let total = state["pending"]["timeout_ms"].as_u64().unwrap_or(15000);
                u.popup_kind = Popup::Confirm {
                    id,
                    what,
                    deadline,
                    total: Duration::from_millis(total),
                };
                show_popup(u);
            }
            None => {
                if matches!(u.popup_kind, Popup::Confirm { .. }) {
                    u.popup_kind = Popup::None;
                    close_popup(u);
                }
            }
        }
    });
}

fn tooltip(state: &Value, pending: &Option<(u64, String, Instant)>) -> String {
    if let Some((_, what, deadline)) = pending {
        let s = deadline.saturating_duration_since(Instant::now()).as_secs();
        return format!("{}: keep \"{what}\"? Going back in {s} s", brand::NAME);
    }
    let active: Vec<String> = state["active"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|id| {
                    state["profiles"]
                        .as_array()?
                        .iter()
                        .find(|p| p["id"] == *id)
                        .and_then(|p| p["name"].as_str().map(String::from))
                })
                .collect()
        })
        .unwrap_or_default();
    if active.is_empty() {
        brand::NAME.to_string()
    } else {
        format!("{}: {}", brand::NAME, active.join(", "))
    }
}

fn register_hotkeys(u: &mut Ui, spec: &[(String, HotkeyAction)]) {
    let mut problems = vec![];
    if let Some(m) = &u.hotkeys {
        for (k, _) in u.registered.drain(..) {
            let _ = m.unregister(k);
        }
        for (text, action) in spec {
            let Some(hk) = parse_hotkey(text) else {
                problems.push(format!(
                    "Hotkey {text} isn't a key combination this app understands."
                ));
                continue;
            };
            match m.register(hk) {
                Ok(()) => u.registered.push((hk, action.clone())),
                Err(_) => problems.push(format!(
                    "Hotkey {text} is taken by another program, so it does nothing here."
                )),
            }
        }
    } else if !spec.is_empty() {
        problems.push("Hotkeys aren't available on this PC.".into());
    }
    u.registered_spec = spec.to_vec();
    u.hub.send(Cmd::HotkeyProblems(problems));
}

fn build_menu(state: &Value, waiting: bool, keys: &[(String, HotkeyAction)]) -> Result<Menu> {
    let menu = Menu::new();
    let key_for = |a: &HotkeyAction| keys.iter().find(|(_, x)| x == a).map(|(k, _)| k.clone());
    let label = |text: &str, a: Option<HotkeyAction>| match a.and_then(|a| key_for(&a)) {
        Some(k) => format!("{text}\t{k}"),
        None => text.to_string(),
    };
    if waiting {
        let what = state["pending"]["what"].as_str().unwrap_or("");
        menu.append(&MenuItem::with_id(
            "keep",
            label(&format!("Keep \"{what}\""), Some(HotkeyAction::Confirm)),
            true,
            None,
        ))?;
        menu.append(&MenuItem::with_id("goback", "Go back now", true, None))?;
        menu.append(&PredefinedMenuItem::separator())?;
    }
    let empty = vec![];
    let profiles = state["profiles"].as_array().unwrap_or(&empty);
    let active: Vec<&str> = state["active"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
        .unwrap_or_default();
    let item = |p: &Value| {
        let id = p["id"].as_str().unwrap_or("");
        let name = p["name"].as_str().unwrap_or("?");
        let missing = p["missing"].as_array().is_some_and(|m| !m.is_empty());
        let text = label(
            &format!("{name}{}", if missing { " (display missing)" } else { "" }),
            Some(HotkeyAction::Profile(id.to_string())),
        );
        CheckMenuItem::with_id(format!("p:{id}"), text, true, active.contains(&id), None)
    };
    let favs: Vec<&Value> = profiles.iter().filter(|p| p["favourite"] == true).collect();
    if profiles.is_empty() {
        menu.append(&MenuItem::with_id("open", "Set up profiles...", true, None))?;
    } else if favs.is_empty() {
        for p in profiles {
            menu.append(&item(p))?;
        }
    } else {
        for p in &favs {
            menu.append(&item(p))?;
        }
        let rest: Vec<&Value> = profiles.iter().filter(|p| p["favourite"] != true).collect();
        if !rest.is_empty() {
            let sub = Submenu::new("More profiles", true);
            for p in rest {
                sub.append(&item(p))?;
            }
            menu.append(&sub)?;
        }
    }
    menu.append(&PredefinedMenuItem::separator())?;
    if let Some(ds) = state["displays"].as_array() {
        for d in ds {
            menu.append(&display_menu(d)?)?;
        }
    }
    for (title, kind, list, default) in [
        ("Sound output", "out", "devices", "default"),
        ("Microphone", "in", "inputs", "default_input"),
    ] {
        let a = &state["audio"];
        let Some(devices) = a[list].as_array().filter(|l| !l.is_empty()) else {
            continue;
        };
        let sub = Submenu::new(title, true);
        for d in devices {
            // A lone & would underline the next letter.
            sub.append(&CheckMenuItem::with_id(
                format!("s:{kind}:{}", d["id"].as_str().unwrap_or("")),
                d["name"].as_str().unwrap_or("?").replace('&', "&&"),
                true,
                d["id"] == a[default],
                None,
            ))?;
        }
        menu.append(&sub)?;
    }
    menu.append(&PredefinedMenuItem::separator())?;
    let can_undo = state["history"]
        .as_array()
        .is_some_and(|h| h.iter().any(|e| e["can_undo"] == true));
    menu.append(&MenuItem::with_id(
        "undo",
        "Back to previous setup",
        can_undo,
        None,
    ))?;
    if let Some(name) = state["panic_name"].as_str() {
        menu.append(&MenuItem::with_id(
            "panic",
            label(&format!("Back to {name} now"), Some(HotkeyAction::Panic)),
            true,
            None,
        ))?;
    }
    menu.append(&MenuItem::with_id("save", "Save current as...", true, None))?;
    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&MenuItem::with_id(
        "open",
        "Settings and phone...",
        true,
        None,
    ))?;
    menu.append(&CheckMenuItem::with_id(
        "autostart",
        "Start with Windows",
        true,
        crate::platform::autostart_enabled(),
        None,
    ))?;
    menu.append(&MenuItem::with_id(
        "quit",
        format!("Quit {}", brand::NAME),
        true,
        None,
    ))?;
    Ok(menu)
}

fn display_menu(d: &Value) -> Result<Submenu> {
    // Menu ids use ':' as separator, so keys swap theirs for '|'.
    let key = d["key"].as_str().unwrap_or("").replace(':', "|");
    let name = d["label"].as_str().unwrap_or("Display");
    let on = d["enabled"] == true;
    let cur = &d["mode"];
    let (cw, ch, cr) = (
        cur["width"].as_u64().unwrap_or(0),
        cur["height"].as_u64().unwrap_or(0),
        cur["refresh_mhz"].as_u64().unwrap_or(0),
    );
    let title = if on {
        format!(
            "{name}: {cw}x{ch}, {} Hz{}",
            hz(cr),
            if d["primary"] == true { ", main" } else { "" }
        )
    } else {
        format!("{name}: off")
    };
    let sub = Submenu::new(title, true);
    let empty = vec![];
    let modes = d["modes"].as_array().unwrap_or(&empty);
    if on {
        let res = Submenu::new("Resolution", true);
        let mut sizes: Vec<(u64, u64)> = vec![];
        for m in modes {
            let s = (
                m["width"].as_u64().unwrap_or(0),
                m["height"].as_u64().unwrap_or(0),
            );
            if !sizes.contains(&s) {
                sizes.push(s);
            }
        }
        for (w, h) in sizes.iter().take(16) {
            res.append(&CheckMenuItem::with_id(
                format!("d:{key}:res={w}x{h}"),
                format!("{w} x {h}"),
                true,
                (*w, *h) == (cw, ch),
                None,
            ))?;
        }
        sub.append(&res)?;
        let rates = Submenu::new("Refresh rate", true);
        for m in modes
            .iter()
            .filter(|m| m["width"].as_u64() == Some(cw) && m["height"].as_u64() == Some(ch))
        {
            let r = m["refresh_mhz"].as_u64().unwrap_or(0);
            rates.append(&CheckMenuItem::with_id(
                format!("d:{key}:hz={r}"),
                format!("{} Hz", hz(r)),
                true,
                r.abs_diff(cr) < 500,
                None,
            ))?;
        }
        sub.append(&rates)?;
        let turn = Submenu::new("Rotation", true);
        let cur_rot = d["rotation"].as_u64().unwrap_or(0);
        for (deg, text) in crate::model::ROTATIONS {
            turn.append(&CheckMenuItem::with_id(
                format!("d:{key}:rot={deg}"),
                text,
                true,
                u64::from(deg) == cur_rot,
                None,
            ))?;
        }
        sub.append(&turn)?;
        if d["primary"] != true {
            sub.append(&MenuItem::with_id(
                format!("d:{key}:primary"),
                "Make main display",
                true,
                None,
            ))?;
        }
        sub.append(&MenuItem::with_id(
            format!("d:{key}:off"),
            "Turn off",
            true,
            None,
        ))?;
    } else {
        sub.append(&MenuItem::with_id(
            format!("d:{key}:on"),
            "Turn on",
            true,
            None,
        ))?;
    }
    Ok(sub)
}

// ---- the popup: "Keep this setup?" and short notices ----

fn show_notice(text: &str) {
    with_ui(|u| {
        // A waiting change is more important than a notice.
        if matches!(u.popup_kind, Popup::Confirm { .. }) {
            return;
        }
        u.popup_kind = Popup::Notice {
            text: text.to_string(),
            until: Instant::now() + Duration::from_secs(8),
        };
        show_popup(u);
    });
}

fn on_timer() {
    let close = with_ui(|u| {
        let now = Instant::now();
        let done = match &u.popup_kind {
            Popup::Notice { until, .. } => now >= *until,
            Popup::Confirm { .. } => false,
            Popup::None => true,
        };
        if !u.popup.is_null() {
            unsafe { InvalidateRect(u.popup, std::ptr::null(), 0) };
        }
        if let (Some(tray), Popup::Confirm { what, deadline, .. }) = (&u.tray, &u.popup_kind) {
            let s = deadline.saturating_duration_since(now).as_secs();
            let _ = tray.set_tooltip(Some(format!(
                "{}: keep \"{what}\"? Going back in {s} s",
                brand::NAME
            )));
        }
        done
    });
    if close == Some(true) {
        with_ui(|u| {
            u.popup_kind = Popup::None;
            close_popup(u);
        });
    }
}

fn close_popup(u: &mut Ui) {
    if !u.popup.is_null() {
        unsafe { DestroyWindow(u.popup) };
        u.popup = std::ptr::null_mut();
    }
    let h = MAIN_HWND.load(Ordering::Relaxed) as HWND;
    unsafe { KillTimer(h, TIMER_COUNTDOWN) };
}

/// Monitor rect to show the popup on: the main display, or in the demo a
/// non-main one so testing never covers the screen in use.
fn target_rect(demo: bool) -> RECT {
    unsafe {
        let mut rects: Vec<(RECT, bool)> = vec![];
        unsafe extern "system" fn each(
            m: HMONITOR,
            _: HDC,
            _: *mut RECT,
            data: LPARAM,
        ) -> windows_sys::core::BOOL {
            let v = unsafe { &mut *(data as *mut Vec<(RECT, bool)>) };
            let mut mi: MONITORINFO = unsafe { std::mem::zeroed() };
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if unsafe { GetMonitorInfoW(m, &mut mi) } != 0 {
                v.push((mi.rcWork, mi.dwFlags & MONITORINFOF_PRIMARY != 0));
            }
            1
        }
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(each),
            &mut rects as *mut _ as LPARAM,
        );
        let pick = if demo {
            rects.iter().find(|(_, p)| !p).or(rects.first())
        } else {
            rects.iter().find(|(_, p)| *p).or(rects.first())
        };
        pick.map(|r| r.0).unwrap_or(RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        })
    }
}

fn show_popup(u: &mut Ui) {
    let main = MAIN_HWND.load(Ordering::Relaxed) as HWND;
    unsafe { SetTimer(main, TIMER_COUNTDOWN, 250, None) };
    if !u.popup.is_null() {
        unsafe { InvalidateRect(u.popup, std::ptr::null(), 0) };
        return;
    }
    let r = target_rect(u.demo);
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        let class = wide(&format!("{}Popup", brand::NAME));
        let title = wide(brand::NAME);
        let h = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            r.left,
            r.top,
            10,
            10,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            inst,
            std::ptr::null(),
        );
        if h.is_null() {
            return;
        }
        let dpi = GetDpiForWindow(h).max(96) as i32;
        let (w, ht) = (440 * dpi / 96, 180 * dpi / 96);
        let x = r.left + (r.right - r.left - w) / 2;
        let y = r.top + (r.bottom - r.top - ht) / 2;
        SetWindowPos(h, HWND_TOPMOST, x, y, w, ht, SWP_NOACTIVATE);
        let confirm = matches!(u.popup_kind, Popup::Confirm { .. });
        if confirm && !u.demo {
            // The user just asked for this change; let Enter and Esc work.
            ShowWindow(h, SW_SHOW);
            SetForegroundWindow(h);
        } else {
            ShowWindow(h, SW_SHOWNOACTIVATE);
        }
        u.popup = h;
    }
}

/// Button rectangles in client pixels: (keep, go back) for a confirm,
/// (ok, none) for a notice.
fn buttons(client: &RECT, dpi: i32, confirm: bool) -> (RECT, Option<RECT>) {
    let s = |v: i32| v * dpi / 96;
    let bw = s(130);
    let bh = s(38);
    let y = client.bottom - s(20) - bh;
    let right = client.right - s(20);
    let first = RECT {
        left: right - bw,
        top: y,
        right,
        bottom: y + bh,
    };
    if confirm {
        let second = RECT {
            left: first.left - s(12) - bw,
            top: y,
            right: first.left - s(12),
            bottom: y + bh,
        };
        (first, Some(second))
    } else {
        (first, None)
    }
}

fn inside(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

unsafe extern "system" fn popup_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint_popup(h);
            0
        }
        WM_ERASEBKGND => 1,
        WM_LBUTTONUP => {
            let x = (l & 0xffff) as i16 as i32;
            let y = ((l >> 16) & 0xffff) as i16 as i32;
            popup_click(h, x, y);
            0
        }
        WM_KEYDOWN => {
            let key = w as u16;
            if key == VK_RETURN {
                popup_action(true);
            } else if key == VK_ESCAPE {
                popup_action(false);
            }
            0
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        _ => unsafe { DefWindowProcW(h, msg, w, l) },
    }
}

fn popup_click(h: HWND, x: i32, y: i32) {
    let mut c: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(h, &mut c) };
    let dpi = unsafe { GetDpiForWindow(h) }.max(96) as i32;
    let confirm = with_ui(|u| matches!(u.popup_kind, Popup::Confirm { .. })).unwrap_or(false);
    let (first, second) = buttons(&c, dpi, confirm);
    if inside(&first, x, y) {
        popup_action(true);
    } else if second.is_some_and(|s| inside(&s, x, y)) {
        popup_action(false);
    }
}

/// Keep (or OK on a notice) when `yes`, else go back.
fn popup_action(yes: bool) {
    with_ui(|u| match u.popup_kind.clone() {
        Popup::Confirm { id, .. } => {
            let cmd = if yes {
                Cmd::Confirm(Some(id))
            } else {
                Cmd::Revert(Some(id))
            };
            ask_async(&u.hub, cmd);
        }
        Popup::Notice { .. } => {
            u.popup_kind = Popup::None;
            close_popup(u);
        }
        Popup::None => {}
    });
}

fn rgb(hex: u32) -> COLORREF {
    ((hex & 0xff) << 16) | (hex & 0xff00) | ((hex >> 16) & 0xff)
}

fn paint_popup(h: HWND) {
    let Some(kind) = with_ui(|u| u.popup_kind.clone()) else {
        return;
    };
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = BeginPaint(h, &mut ps);
        let mut c: RECT = std::mem::zeroed();
        GetClientRect(h, &mut c);
        let dpi = GetDpiForWindow(h).max(96) as i32;
        let s = |v: i32| v * dpi / 96;
        // Paint into a memory bitmap first so the countdown doesn't flicker.
        let mem = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, c.right, c.bottom);
        let old_bmp = SelectObject(mem, bmp);
        let fill = |r: &RECT, color: u32| {
            let b = CreateSolidBrush(rgb(color));
            FillRect(mem, r, b);
            DeleteObject(b);
        };
        fill(&c, 0x221a27);
        // Accent strip on the left.
        fill(
            &RECT {
                left: 0,
                top: 0,
                right: s(5),
                bottom: c.bottom,
            },
            0xff6f91,
        );
        let font = |px: i32, weight: i32| {
            let face = wide("Segoe UI");
            CreateFontW(
                -s(px),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                face.as_ptr(),
            )
        };
        let big = font(20, 600);
        let small = font(15, 400);
        let btn = font(15, 600);
        SetBkMode(mem, TRANSPARENT as i32);
        let text = |f: HFONT, color: u32, r: &mut RECT, t: &str, flags: u32| {
            let old = SelectObject(mem, f);
            SetTextColor(mem, rgb(color));
            let w: Vec<u16> = t.encode_utf16().collect();
            DrawTextW(mem, w.as_ptr(), w.len() as i32, r, flags);
            SelectObject(mem, old);
        };
        let (title, body, confirm, progress) = match &kind {
            Popup::Confirm {
                what,
                deadline,
                total,
                ..
            } => {
                let left = deadline.saturating_duration_since(Instant::now());
                let secs = left.as_secs_f32().ceil() as u64;
                (
                    "Keep this display setup?".to_string(),
                    format!("\"{what}\" is on. Going back in {secs} s unless you keep it."),
                    true,
                    Some(left.as_secs_f32() / total.as_secs_f32().max(0.1)),
                )
            }
            Popup::Notice { text: t, .. } => (brand::NAME.to_string(), t.clone(), false, None),
            Popup::None => (String::new(), String::new(), false, None),
        };
        let mut r = RECT {
            left: s(24),
            top: s(18),
            right: c.right - s(20),
            bottom: s(50),
        };
        text(
            big,
            0xfff6f8,
            &mut r,
            &title,
            DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        let mut r = RECT {
            left: s(24),
            top: s(54),
            right: c.right - s(20),
            bottom: c.bottom - s(70),
        };
        text(
            small,
            0xd9cfdd,
            &mut r,
            &body,
            DT_WORDBREAK | DT_END_ELLIPSIS,
        );
        if let Some(p) = progress {
            let track = RECT {
                left: s(24),
                top: c.bottom - s(76),
                right: c.right - s(20),
                bottom: c.bottom - s(72),
            };
            fill(&track, 0x3a2f40);
            let w = ((track.right - track.left) as f32 * p.clamp(0.0, 1.0)) as i32;
            fill(
                &RECT {
                    right: track.left + w,
                    ..track
                },
                0xff6f91,
            );
        }
        let (first, second) = buttons(&c, dpi, confirm);
        let button = |r: &RECT, bg: u32, fg: u32, label: &str| {
            let b = CreateSolidBrush(rgb(bg));
            let pen = CreatePen(PS_NULL, 0, 0);
            let ob = SelectObject(mem, b);
            let op = SelectObject(mem, pen);
            RoundRect(mem, r.left, r.top, r.right, r.bottom, s(10), s(10));
            SelectObject(mem, ob);
            SelectObject(mem, op);
            DeleteObject(b);
            DeleteObject(pen);
            let mut rr = *r;
            text(
                btn,
                fg,
                &mut rr,
                label,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        };
        if confirm {
            button(&first, 0xff6f91, 0x2a2233, "Keep (Enter)");
            if let Some(sr) = second {
                button(&sr, 0x3a2f40, 0xfff6f8, "Go back (Esc)");
            }
        } else {
            button(&first, 0x3a2f40, 0xfff6f8, "OK");
        }
        BitBlt(hdc, 0, 0, c.right, c.bottom, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old_bmp);
        DeleteObject(bmp);
        DeleteDC(mem);
        DeleteObject(big);
        DeleteObject(small);
        DeleteObject(btn);
        EndPaint(h, &ps);
        // Screenshots for the README, only when asked for.
        if let Some(dir) = std::env::var_os("ROOMHOP_SHOT_DIR") {
            shot(
                h,
                &std::path::Path::new(&dir).join(if confirm {
                    "confirm.png"
                } else {
                    "notice.png"
                }),
            );
        }
    }
}

/// Saves the window's pixels to a PNG (PrintWindow, so nothing on screen
/// gets read but this window).
fn shot(h: HWND, path: &std::path::Path) {
    use windows_sys::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
    unsafe {
        let mut c: RECT = std::mem::zeroed();
        GetClientRect(h, &mut c);
        let (w, ht) = (c.right, c.bottom);
        let hdc = GetDC(h);
        let mem = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, w, ht);
        let old = SelectObject(mem, bmp);
        PrintWindow(h, mem, 2 as PRINT_WINDOW_FLAGS);
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w;
        bi.bmiHeader.biHeight = -ht;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        let mut px = vec![0u8; (w * ht * 4) as usize];
        GetDIBits(
            mem,
            bmp,
            0,
            ht as u32,
            px.as_mut_ptr().cast(),
            &mut bi,
            DIB_RGB_COLORS,
        );
        for p in px.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
            p[3] = 255;
        }
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
        ReleaseDC(h, hdc);
        if let Ok(png) = logo::png(w as u32, ht as u32, &px) {
            let _ = std::fs::write(path, png);
        }
    }
}

/// One copy per user: a named mutex. Returns false if another copy holds it.
pub fn single_instance() -> bool {
    use windows_sys::Win32::System::Threading::CreateMutexW;
    let name = wide(&format!("Local\\{}-running", brand::BIN));
    unsafe {
        let h = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        // Leaked on purpose: held until the process ends.
        !h.is_null() && GetLastError() != ERROR_ALREADY_EXISTS
    }
}

/// Ends the message loop (from any thread), e.g. after `roomhop quit`.
pub fn quit_ui() {
    post(WM_QUIT_UI);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_names() {
        assert!(parse_hotkey("Ctrl+Alt+Shift+D").is_some());
        assert!(parse_hotkey("Ctrl+Win+F9").is_some());
        assert!(parse_hotkey("Ctrl+Alt+Num1").is_some());
        assert!(parse_hotkey("nonsense+++").is_none());
    }

    #[test]
    fn colorref_order() {
        assert_eq!(rgb(0xff6f91), 0x916fff);
    }
}
