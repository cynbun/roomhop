//! The web app and its API.
//!
//! Two listeners share one handler:
//! - 127.0.0.1: the PC's own settings window. Needs the admin token, which
//!   is made fresh at every start and handed to the window in the URL
//!   fragment (and to the command line through a file in the data folder).
//! - The LAN address (never 0.0.0.0): phones, tablets, laptops. Needs a
//!   paired device token. Requests from outside private address ranges are
//!   refused even if they get here.
//!
//! Plain HTTP: on a home network that's the usual trade-off (no certificate
//! warnings, works on every browser). Anyone who can watch the Wi-Fi traffic
//! could see a device token; they could then switch displays, but never run
//! programs or change settings, which only the PC's own window can do.

use crate::audio::Flow;
use crate::brand;
use crate::core::{Adjust, Cmd, Hub, Roles3, lock};
use crate::http::{Body, Request, Response, serve};
use crate::pair;
use crate::profile::Profile;
use crate::store::{ProfileFile, data_dir, write_atomic};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const INDEX: &str = include_str!("../web/index.html");
const APP_JS: &str = include_str!("../web/app.js");
const APP_CSS: &str = include_str!("../web/app.css");

const WAIT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Who {
    Admin,
    Device,
}

pub struct Ctx {
    pub hub: Arc<Hub>,
    pub admin_token: String,
    /// Port of the LAN listener.
    port: AtomicU16,
    pairs_this_minute: Mutex<(Instant, u32)>,
    lan: Mutex<Option<LanServer>>,
    /// Held while the LAN listener is started, stopped or checked, so the
    /// watcher and a settings change don't cross.
    lan_change: Mutex<()>,
    /// Phone access is wanted, with this pinned address (or empty).
    want_lan: Mutex<Option<String>>,
}

struct LanServer {
    stop: Arc<AtomicBool>,
    addr: SocketAddr,
}

/// The connection file the command line uses to reach the running copy.
pub fn conn_file() -> std::path::PathBuf {
    data_dir().join("running.json")
}

/// Starts the local listener (and the LAN one when enabled). Returns the
/// context and the local port.
pub fn start(
    hub: Arc<Hub>,
    port: u16,
    phone: bool,
    lan_ip: &str,
) -> anyhow::Result<(Arc<Ctx>, u16)> {
    let admin_token = pair::new_token();
    let local = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .or_else(|_| TcpListener::bind((Ipv4Addr::LOCALHOST, 0)))?;
    let local_port = local.local_addr()?.port();
    let ctx = Arc::new(Ctx {
        hub,
        admin_token: admin_token.clone(),
        port: AtomicU16::new(port),
        pairs_this_minute: Mutex::new((Instant::now(), 0)),
        lan: Mutex::new(None),
        lan_change: Mutex::new(()),
        want_lan: Mutex::new(None),
    });
    write_atomic(
        &conn_file(),
        &json!({"port": local_port, "token": admin_token, "pid": std::process::id()}).to_string(),
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(conn_file(), std::fs::Permissions::from_mode(0o600));
    }
    let c2 = ctx.clone();
    let handler = Arc::new(move |r: Request| handle(&c2, r, true));
    std::thread::Builder::new()
        .name("web-local".into())
        .spawn(move || serve(local, handler, Arc::new(AtomicBool::new(false))))?;
    if phone {
        ctx.start_lan(lan_ip);
    } else {
        *lock(&ctx.hub.lan) = (
            String::new(),
            String::new(),
            false,
            Some("Phone access is off in the settings.".into()),
        );
    }
    let c3 = ctx.clone();
    std::thread::Builder::new()
        .name("web-watch".into())
        .spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(10));
                c3.check_lan();
            }
        })?;
    Ok((ctx, local_port))
}

pub fn stop_file() {
    let _ = std::fs::remove_file(conn_file());
}

fn private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_private() || v.is_loopback() || v.is_link_local(),
        IpAddr::V6(v) => {
            v.is_loopback()
                || (v.segments()[0] & 0xfe00) == 0xfc00
                || (v.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

/// "my-pc.local": the name Windows, macOS and Avahi answer to on the home
/// network (mDNS). Phones and browsers look it up by themselves.
fn local_name() -> Option<String> {
    let raw = std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())?;
    local_name_from(&raw)
}

fn local_name_from(raw: &str) -> Option<String> {
    let name = raw.trim().split('.').next()?.to_ascii_lowercase();
    let ok = !name.is_empty()
        && name != "localhost"
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    ok.then(|| format!("{name}.local"))
}

/// The address of this PC on the home network. Asks the OS which interface
/// it would use to reach a private address (no packet is sent).
pub fn lan_ip(pinned: &str) -> Option<Ipv4Addr> {
    if let Ok(ip) = pinned.trim().parse::<Ipv4Addr>() {
        return Some(ip);
    }
    for target in ["192.168.0.1:9", "10.0.0.1:9", "172.16.0.1:9"] {
        let Ok(s) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) else {
            continue;
        };
        if s.connect(target).is_err() {
            continue;
        }
        if let Ok(SocketAddr::V4(a)) = s.local_addr()
            && a.ip().is_private()
        {
            return Some(*a.ip());
        }
    }
    None
}

impl Ctx {
    /// The network may not be up yet right after login, the router may hand
    /// out another address, or the port may have been busy for a moment:
    /// start listening again when that's the case.
    fn check_lan(self: &Arc<Self>) {
        let _busy = lock(&self.lan_change);
        let Some(pinned) = lock(&self.want_lan).clone() else {
            return;
        };
        let now = lock(&self.lan).as_ref().map(|l| l.addr.ip());
        let Some(ip) = lan_ip(&pinned) else {
            return;
        };
        if now == Some(IpAddr::V4(ip)) {
            return;
        }
        let before = lock(&self.hub.lan).clone();
        self.start_lan(&pinned);
        if before != *lock(&self.hub.lan) {
            self.hub.send(Cmd::Republish);
        }
    }

    /// Call with `lan_change` held (or before the watcher runs).
    fn start_lan(self: &Arc<Self>, pinned: &str) {
        self.stop_lan();
        *lock(&self.want_lan) = Some(pinned.to_string());
        let port = self.port.load(Ordering::Relaxed);
        let Some(ip) = lan_ip(pinned) else {
            *lock(&self.hub.lan) = (
                String::new(),
                String::new(),
                false,
                Some("No home network address found (is the PC on Wi-Fi or Ethernet?). Phones can't connect until it has one.".into()),
            );
            return;
        };
        // Right after a stop the old socket can take a moment to let go.
        let mut bound = TcpListener::bind((ip, port));
        for _ in 0..10 {
            if bound.is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
            bound = TcpListener::bind((ip, port));
        }
        match bound {
            Ok(l) => {
                let stop = Arc::new(AtomicBool::new(false));
                let addr = SocketAddr::from((ip, port));
                let c2 = self.clone();
                let handler = Arc::new(move |r: Request| handle(&c2, r, false));
                let s2 = stop.clone();
                let _ = std::thread::Builder::new()
                    .name("web-lan".into())
                    .spawn(move || serve(l, handler, s2));
                *lock(&self.lan) = Some(LanServer { stop, addr });
                *lock(&self.hub.lan) = (format!("http://{ip}:{port}/"), ip.to_string(), true, None);
                let fixed_port = !crate::store::Settings::load().0.new_port_each_start;
                *lock(&self.hub.name_url) = local_name()
                    .filter(|_| fixed_port)
                    .map(|n| format!("http://{n}:{port}/"));
            }
            Err(e) => {
                if crate::store::Settings::load().0.new_port_each_start {
                    // Another draw for the next try.
                    self.port.store(pair::random_port(), Ordering::Relaxed);
                }
                *lock(&self.hub.lan) = (
                    String::new(),
                    ip.to_string(),
                    false,
                    Some(format!(
                        "Couldn't listen on {ip}:{port} ({e}). Another program may be using the port. It's tried again every 10 seconds; you can also set another port."
                    )),
                );
            }
        }
    }

    fn stop_lan(&self) {
        *lock(&self.want_lan) = None;
        *lock(&self.hub.name_url) = None;
        // Devices lose their live view along with the listener.
        lock(&self.hub.streams).retain(|(_, admin, _)| *admin);
        if let Some(s) = lock(&self.lan).take() {
            s.stop.store(true, Ordering::Relaxed);
            // Wake the accept loop so it sees the flag.
            let _ = std::net::TcpStream::connect_timeout(&s.addr, Duration::from_millis(300));
        }
    }

    fn who(&self, r: &Request, local: bool) -> Option<(Who, Option<String>)> {
        let tok = r.bearer()?;
        if local && pair::same(tok, &self.admin_token) {
            return Some((Who::Admin, None));
        }
        let mut p = lock(&self.hub.pairing);
        let id = p.check(tok)?.id.clone();
        if p.touch(&id) {
            let _ = p.save();
        }
        Some((Who::Device, Some(id)))
    }
}

fn icon_png(size: u32) -> &'static [u8] {
    static CACHE: OnceLock<Mutex<HashMap<u32, &'static [u8]>>> = OnceLock::new();
    let m = CACHE.get_or_init(Default::default);
    let mut m = lock(m);
    m.entry(size).or_insert_with(|| {
        let png = crate::logo::png(size, size, &crate::logo::rgba_opaque(size)).unwrap_or_default();
        Box::leak(png.into_boxed_slice())
    })
}

fn manifest(start_url: &str) -> Value {
    json!({
        "name": brand::NAME,
        "short_name": brand::NAME,
        "description": brand::TAGLINE,
        "start_url": start_url,
        "scope": "/",
        "display": "standalone",
        "background_color": "#17121b",
        "theme_color": "#17121b",
        "icons": [
            {"src": "/icon-192.png", "sizes": "192x192", "type": "image/png"},
            {"src": "/icon-512.png", "sizes": "512x512", "type": "image/png"},
            {"src": "/icon-512.png", "sizes": "512x512", "type": "image/png", "purpose": "maskable"}
        ]
    })
}

fn ok_or_err(r: Result<Value, String>) -> Response {
    match r {
        Ok(v) => Response::json(200, &v),
        Err(e) => {
            let status = if e.contains("newer change") { 409 } else { 400 };
            Response::error(status, &e)
        }
    }
}

fn handle(ctx: &Arc<Ctx>, r: Request, local: bool) -> Response {
    if !private(r.peer.ip()) {
        return Response::error(403, "Only devices on the home network can connect.");
    }
    if local {
        // The settings window only ever talks to 127.0.0.1 or localhost;
        // anything else is a web page trying DNS tricks.
        let host = r.header("host").unwrap_or("");
        let name = host.rsplit_once(':').map(|(h, _)| h).unwrap_or(host);
        if !matches!(name, "127.0.0.1" | "localhost" | "[::1]") {
            return Response::error(403, "Wrong host.");
        }
    }
    let path = r.path.clone();
    let method = r.method.clone();
    // Static files: no token needed (there's nothing secret in them).
    if method == "GET" {
        let file = match path.as_str() {
            "/" | "/index.html" => Some(("text/html; charset=utf-8", INDEX.as_bytes())),
            "/app.js" => Some(("text/javascript; charset=utf-8", APP_JS.as_bytes())),
            "/app.css" => Some(("text/css; charset=utf-8", APP_CSS.as_bytes())),
            "/icon-180.png" => Some(("image/png", icon_png(180))),
            "/icon-192.png" | "/favicon.png" | "/favicon.ico" => Some(("image/png", icon_png(192))),
            "/icon-512.png" => Some(("image/png", icon_png(512))),
            _ => None,
        };
        if let Some((ct, body)) = file {
            return Response::new(200, ct, body.to_vec()).with_header("Cache-Control", "no-cache");
        }
        if path == "/manifest.webmanifest" {
            return Response::new(
                200,
                "application/manifest+json",
                manifest("/").to_string().into_bytes(),
            );
        }
        // Per-device manifest: iOS home-screen apps don't share storage with
        // Safari, so the start URL carries the device token in the fragment.
        if let Some(tok) = path
            .strip_prefix("/m/")
            .and_then(|t| t.strip_suffix(".webmanifest"))
        {
            if lock(&ctx.hub.pairing).check(tok).is_none() {
                return Response::error(404, "Unknown device.");
            }
            return Response::new(
                200,
                "application/manifest+json",
                manifest(&format!("/#t={tok}")).to_string().into_bytes(),
            );
        }
    }
    if !path.starts_with("/api/") {
        return Response::error(404, "Not found.");
    }
    if method == "POST" && path == "/api/pair" {
        return pair_device(ctx, &r);
    }
    let Some((who, device)) = ctx.who(&r, local) else {
        return Response::error(
            401,
            "This device isn't paired. Pair it from the PC's settings.",
        );
    };
    let admin = who == Who::Admin;
    let hub = &ctx.hub;
    let seg: Vec<&str> = path.trim_start_matches("/api/").split('/').collect();
    let need_admin = || Response::error(403, "Only the PC's own settings window can change this.");
    let body = |r: &Request| r.json::<Value>();
    match (method.as_str(), seg.as_slice()) {
        ("GET", ["state"]) => Response::json(200, &hub.state_for(admin, device.as_deref())),
        ("GET", ["events"]) => events(ctx, admin, device),
        ("POST", ["apply"]) => match body(&r) {
            Ok(v) => ok_or_err(hub.ask(Cmd::Apply(str_field(&v, "profile")), WAIT)),
            Err(e) => Response::error(400, &e),
        },
        ("POST", ["preview"]) => match body(&r) {
            Ok(v) => ok_or_err(hub.ask(Cmd::Preview(str_field(&v, "profile")), WAIT)),
            Err(e) => Response::error(400, &e),
        },
        ("POST", ["adjust"]) => match r.json::<Adjust>() {
            Ok(a) => ok_or_err(hub.ask(Cmd::Adjust(a), WAIT)),
            Err(e) => Response::error(400, &e),
        },
        ("POST", ["arrange"]) => match body(&r) {
            Ok(v) => {
                let pos = v["positions"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|p| {
                                Some((
                                    p["display"].as_str()?.to_string(),
                                    p["x"].as_i64()? as i32,
                                    p["y"].as_i64()? as i32,
                                ))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                ok_or_err(hub.ask(Cmd::Arrange(pos), WAIT))
            }
            Err(e) => Response::error(400, &e),
        },
        ("POST", ["confirm"]) => {
            let id = body(&r).ok().and_then(|v| v["id"].as_u64());
            ok_or_err(hub.ask(Cmd::Confirm(id), WAIT))
        }
        ("POST", ["revert"]) => {
            let id = body(&r).ok().and_then(|v| v["id"].as_u64());
            ok_or_err(hub.ask(Cmd::Revert(id), WAIT))
        }
        ("POST", ["sound"]) => match body(&r) {
            Ok(v) => {
                let flow = match v["flow"].as_str() {
                    Some("input") => Flow::Input,
                    Some("output") => Flow::Output,
                    _ => return Response::error(400, "flow has to be output or input."),
                };
                ok_or_err(hub.ask(Cmd::SetSound(flow, str_field(&v, "id")), WAIT))
            }
            Err(e) => Response::error(400, &e),
        },
        ("POST", ["undo"]) => ok_or_err(hub.ask(Cmd::Undo, WAIT)),
        ("POST", ["panic"]) => ok_or_err(hub.ask(Cmd::Panic, WAIT)),
        ("POST", ["profiles"]) => match body(&r) {
            Ok(v) => {
                let plan = match &v["plan"] {
                    Value::Null => None,
                    p => match serde_json::from_value(p.clone()) {
                        Ok(p) => Some(p),
                        Err(e) => {
                            return Response::error(400, &format!("That plan isn't valid: {e}"));
                        }
                    },
                };
                ok_or_err(hub.ask(
                    Cmd::CreateProfile {
                        name: str_field(&v, "name"),
                        from_current: v["from_current"].as_bool().unwrap_or(true),
                        plan,
                    },
                    WAIT,
                ))
            }
            Err(e) => Response::error(400, &e),
        },
        ("POST", ["profiles", "order"]) => match body(&r) {
            Ok(v) => {
                let ids = v["ids"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                ok_or_err(hub.ask(Cmd::Reorder(ids), WAIT))
            }
            Err(e) => Response::error(400, &e),
        },
        ("PUT", ["profiles", id]) => match r.json::<Profile>() {
            Ok(mut p) => {
                p.id = id.to_string();
                ok_or_err(hub.ask(Cmd::UpdateProfile(Box::new(p), admin), WAIT))
            }
            Err(e) => Response::error(400, &e),
        },
        ("DELETE", ["profiles", id]) => {
            ok_or_err(hub.ask(Cmd::DeleteProfile(id.to_string()), WAIT))
        }
        ("POST", ["profiles", id, "duplicate"]) => {
            ok_or_err(hub.ask(Cmd::DuplicateProfile(id.to_string()), WAIT))
        }
        ("POST", ["profiles", id, "update-from-current"]) => {
            ok_or_err(hub.ask(Cmd::UpdateFromCurrent(id.to_string()), WAIT))
        }
        ("GET", ["export"]) => ok_or_err(hub.ask(Cmd::Export, WAIT)),
        ("POST", ["import", "check"]) => match import_file(&r) {
            Ok((f, _)) => ok_or_err(hub.ask(Cmd::ImportCheck(Box::new(f)), WAIT)),
            Err(e) => Response::error(400, &e),
        },
        ("POST", ["import"]) => match import_file(&r) {
            Ok((f, map)) => ok_or_err(hub.ask(Cmd::Import(Box::new(f), map, admin), WAIT)),
            Err(e) => Response::error(400, &e),
        },
        ("POST", ["setup"]) => match body(&r) {
            Ok(v) => match serde_json::from_value::<Roles3>(v["roles"].clone()) {
                Ok(roles) => ok_or_err(hub.ask(Cmd::Setup(roles), WAIT)),
                Err(e) => Response::error(400, &format!("That request wasn't valid: {e}")),
            },
            Err(e) => Response::error(400, &e),
        },
        ("POST", ["setup", "rescan"]) => ok_or_err(hub.ask(Cmd::Rescan, WAIT)),
        ("PUT", ["devices", "me"]) => {
            let Some(id) = device else {
                return Response::error(400, "This window isn't a paired device.");
            };
            let name = body(&r).map(|v| str_field(&v, "name")).unwrap_or_default();
            device_change(ctx, |p| p.rename(&id, &name))
        }
        ("DELETE", ["devices", "me"]) => {
            let Some(id) = device else {
                return Response::error(400, "This window isn't a paired device.");
            };
            device_change(ctx, |p| p.revoke(&id))
        }
        // Everything below is for the PC's own window only.
        (_, ["settings"] | ["pairing"] | ["autostart"] | ["quit"] | ["devices", _]) if !admin => {
            need_admin()
        }
        ("POST", ["quit"]) => {
            hub.send(Cmd::Quit);
            Response::json(200, &json!({"ok": true, "message": "Stopping."}))
        }
        ("PUT", ["settings"]) => match body(&r) {
            Ok(v) => {
                let res = hub.ask(Cmd::Settings(v), WAIT);
                if let Ok(out) = &res
                    && out["restart_web"].as_bool() == Some(true)
                {
                    restart_lan(ctx);
                }
                ok_or_err(res)
            }
            Err(e) => Response::error(400, &e),
        },
        ("POST", ["pairing"]) => start_pairing(ctx),
        ("POST", ["autostart"]) => {
            let on = body(&r)
                .ok()
                .and_then(|v| v["on"].as_bool())
                .unwrap_or(false);
            ok_or_err(hub.ask(Cmd::Autostart(on), WAIT))
        }
        ("PUT", ["devices", id]) => {
            let name = body(&r).map(|v| str_field(&v, "name")).unwrap_or_default();
            let id = id.to_string();
            device_change(ctx, |p| p.rename(&id, &name))
        }
        ("DELETE", ["devices", id]) => {
            let id = id.to_string();
            device_change(ctx, |p| p.revoke(&id))
        }
        _ => Response::error(404, "Unknown request."),
    }
}

fn restart_lan(ctx: &Arc<Ctx>) {
    // The demo stays on this PC unless asked otherwise.
    let demo = lock(&ctx.hub.view).public["app"]["demo"] == true;
    if demo && std::env::var_os("ROOMHOP_DEMO_LAN").is_none() {
        return;
    }
    let _busy = lock(&ctx.lan_change);
    // The view is published after the reply; read the saved file instead.
    let (s, _) = crate::store::Settings::load();
    if !s.new_port_each_start {
        ctx.port.store(s.port, Ordering::Relaxed);
    }
    if s.phone_enabled {
        ctx.start_lan(&s.lan_ip);
    } else {
        ctx.stop_lan();
        *lock(&ctx.hub.lan) = (
            String::new(),
            String::new(),
            false,
            Some("Phone access is off in the settings.".into()),
        );
    }
    ctx.hub.send(Cmd::Republish);
}

fn str_field(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}

type ImportArgs = (ProfileFile, HashMap<String, Option<String>>);

fn import_file(r: &Request) -> Result<ImportArgs, String> {
    let v: Value = r.json()?;
    let f: ProfileFile = serde_json::from_value(v["file"].clone())
        .map_err(|e| format!("That file isn't a profile export: {e}"))?;
    let map = v["map"]
        .as_object()
        .map(|m| {
            m.iter()
                .map(|(k, v)| (k.clone(), v.as_str().map(String::from)))
                .collect()
        })
        .unwrap_or_default();
    Ok((f, map))
}

fn device_change(
    ctx: &Arc<Ctx>,
    f: impl FnOnce(&mut pair::Pairing) -> Result<(), String>,
) -> Response {
    let res = {
        let mut p = lock(&ctx.hub.pairing);
        f(&mut p).and_then(|_| {
            p.save()
                .map_err(|e| format!("Couldn't save the device list: {e:#}"))
        })
    };
    ctx.hub.send(Cmd::Republish);
    ok_or_err(res.map(|_| json!({"ok": true})))
}

fn pair_device(ctx: &Arc<Ctx>, r: &Request) -> Response {
    {
        // Ten tries a minute across everyone, on top of the per-code limit.
        let mut g = lock(&ctx.pairs_this_minute);
        if g.0.elapsed() > Duration::from_secs(60) {
            *g = (Instant::now(), 0);
        }
        g.1 += 1;
        if g.1 > 10 {
            return Response::error(429, "Too many pairing tries. Wait a minute.");
        }
    }
    let v: Value = match r.json() {
        Ok(v) => v,
        Err(e) => return Response::error(400, &e),
    };
    let res = {
        let mut p = lock(&ctx.hub.pairing);
        let out = p.pair(
            &str_field(&v, "code"),
            &str_field(&v, "name"),
            Instant::now(),
        );
        if out.is_ok() {
            let _ = p.save();
        }
        out
    };
    ctx.hub.send(Cmd::Republish);
    match res {
        Ok((id, token)) => {
            Response::json(200, &json!({"ok": true, "token": token, "device_id": id}))
        }
        Err(e) => Response::error(400, &e),
    }
}

fn start_pairing(ctx: &Arc<Ctx>) -> Response {
    let (url, listening, err) = {
        let l = lock(&ctx.hub.lan);
        (l.0.clone(), l.2, l.3.clone())
    };
    let demo = lock(&ctx.hub.view).public["app"]["demo"] == true;
    let url = if !listening && demo {
        // The demo stays off the network; pair on this PC instead.
        format!("http://127.0.0.1:{}/", ctx.port.load(Ordering::Relaxed))
    } else {
        url
    };
    if !listening && !demo {
        return Response::error(
            400,
            &err.unwrap_or_else(|| "Phone access isn't running.".into()),
        );
    }
    let code = lock(&ctx.hub.pairing).start(Instant::now()).code.clone();
    let link = format!("{url}#pair={code}");
    match pair::qr_svg(&link) {
        Ok(svg) => Response::json(
            200,
            &json!({"ok": true, "code": code, "url": url, "qr_svg": svg,
                    "expires_in": pair::CODE_LIFETIME.as_secs()}),
        ),
        Err(e) => Response::error(500, &e),
    }
}

/// Server-sent events over a plain response. The web app reads it with
/// fetch() so it can send its token in a header.
fn events(ctx: &Arc<Ctx>, admin: bool, device: Option<String>) -> Response {
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let first = ctx.hub.state_for(admin, device.as_deref()).to_string();
    lock(&ctx.hub.streams).push((tx, admin, device));
    Response {
        status: 200,
        content_type: "text/event-stream; charset=utf-8".into(),
        headers: vec![("X-Accel-Buffering".into(), "no".into())],
        body: Body::Stream(Box::new(move |s| {
            use std::io::Write;
            if write!(s, "event: state\ndata: {first}\n\n").is_err() {
                return;
            }
            let _ = s.flush();
            loop {
                let msg = match rx.recv_timeout(Duration::from_secs(15)) {
                    Ok(state) => format!("event: state\ndata: {state}\n\n"),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => ": ping\n\n".to_string(),
                    Err(_) => return,
                };
                if s.write_all(msg.as_bytes()).is_err() || s.flush().is_err() {
                    return;
                }
            }
        })),
    }
}

/// For the command line: send a request to the running copy.
pub fn call(method: &str, path: &str, body: Option<&Value>) -> anyhow::Result<Value> {
    use std::io::{Read, Write};
    let info: Value = serde_json::from_str(
        &std::fs::read_to_string(conn_file())
            .map_err(|_| anyhow::anyhow!("{} isn't running.", brand::NAME))?,
    )?;
    let port = info["port"].as_u64().unwrap_or(0) as u16;
    let token = info["token"].as_str().unwrap_or("");
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut s = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(800))
        .map_err(|_| anyhow::anyhow!("{} isn't running.", brand::NAME))?;
    s.set_read_timeout(Some(Duration::from_secs(40)))?;
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )?;
    let mut out = String::new();
    s.read_to_string(&mut out)?;
    let (_, json_body) = out.split_once("\r\n\r\n").unwrap_or(("", ""));
    let v: Value = serde_json::from_str(json_body).unwrap_or(Value::Null);
    if v["ok"] == Value::Bool(false) {
        anyhow::bail!("{}", v["error"].as_str().unwrap_or("it didn't work"));
    }
    Ok(v)
}

/// Is a copy already running (and answering)?
pub fn running() -> bool {
    call("GET", "/api/state", None).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_ranges() {
        assert!(private("192.168.1.5".parse().unwrap()));
        assert!(private("10.1.2.3".parse().unwrap()));
        assert!(private("127.0.0.1".parse().unwrap()));
        assert!(private("fe80::1".parse().unwrap()));
        assert!(!private("8.8.8.8".parse().unwrap()));
        assert!(!private("2001:db8::1".parse().unwrap()));
    }

    #[test]
    fn local_names() {
        assert_eq!(
            local_name_from("DESKTOP-AB12\n").as_deref(),
            Some("desktop-ab12.local")
        );
        assert_eq!(local_name_from("box.lan").as_deref(), Some("box.local"));
        assert_eq!(local_name_from("my pc"), None);
        assert_eq!(local_name_from("localhost"), None);
        assert_eq!(local_name_from(""), None);
    }

    #[test]
    fn pinned_ip_wins() {
        assert_eq!(lan_ip("192.168.7.7"), Some(Ipv4Addr::new(192, 168, 7, 7)));
    }

    #[test]
    fn manifest_carries_token_in_fragment() {
        let m = manifest("/#t=abc");
        assert_eq!(m["start_url"], "/#t=abc");
        assert_eq!(m["display"], "standalone");
    }
}
