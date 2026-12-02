//! The brain. One worker thread owns the backend, the profiles and the safe
//! apply; the tray, hotkeys and web server send it [`Cmd`]s and read the
//! state it publishes to the [`Hub`]. Display changes can take a second or
//! two, so doing them here keeps the tray and the web server responsive.

use crate::audio::{Audio, AudioDevice, Flow};
use crate::automation::{Event, Watcher, profile_for};
use crate::backend::{Backend, Snapshot};
use crate::brand;
use crate::model::{Display, Identity};
use crate::pair::Pairing;
use crate::profile::{self, AudioPick, MAX_FAVOURITES, Profile, ProfileDisplay, Sound, resolve};
use crate::safeapply::SafeApply;
use crate::store::{self, History, ProfileFile, Profiles, Roles, Settings, unix_now};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub type Reply = Result<Value, String>;

#[derive(Debug, Default, Clone, serde::Deserialize)]
pub struct Adjust {
    pub display: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub refresh_mhz: Option<u32>,
    pub enabled: Option<bool>,
    pub primary: Option<bool>,
    pub hdr: Option<bool>,
    pub scale: Option<u32>,
    pub rotation: Option<u16>,
}

#[derive(Debug, Clone)]
pub enum Cmd {
    Apply(String),
    Preview(String),
    Adjust(Adjust),
    Arrange(Vec<(String, i32, i32)>),
    Confirm(Option<u64>),
    Revert(Option<u64>),
    Undo,
    Panic,
    /// The OS said displays changed (Windows; Linux polls).
    #[cfg_attr(not(windows), allow(dead_code))]
    Refresh,
    /// Make this device (by id) the default right now.
    SetSound(Flow, String),
    CreateProfile {
        name: String,
        from_current: bool,
        plan: Option<Box<profile::Plan>>,
    },
    /// The bool says whether it came from the PC itself (only the PC may
    /// set the program to run, since that runs code here).
    UpdateProfile(Box<Profile>, bool),
    DeleteProfile(String),
    DuplicateProfile(String),
    UpdateFromCurrent(String),
    Reorder(Vec<String>),
    Export,
    ImportCheck(Box<ProfileFile>),
    Import(Box<ProfileFile>, HashMap<String, Option<String>>, bool),
    Setup(Roles3),
    Rescan,
    Settings(Value),
    Autostart(bool),
    HotkeyProblems(Vec<String>),
    /// Something outside changed (paired devices); publish again.
    Republish,
    Quit,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct Roles3 {
    pub main: Option<String>,
    pub second: Option<String>,
    pub tv: Option<String>,
}

pub struct Msg {
    pub cmd: Cmd,
    pub reply: Option<Sender<Reply>>,
}

/// What the hotkey layer should listen for.
#[derive(Clone, Debug, PartialEq)]
pub enum HotkeyAction {
    Profile(String),
    Confirm,
    Panic,
}

/// Shared, read-mostly view of the state for the UI and the web server.
#[derive(Default)]
pub struct View {
    /// State every paired device sees.
    pub public: Value,
    /// Extra fields only the PC's own settings page gets.
    pub admin: Value,
    /// Waiting change: (id, what, deadline).
    pub pending: Option<(u64, String, Instant)>,
    pub hotkeys: Vec<(String, HotkeyAction)>,
    pub version: u64,
}

/// A live web stream: (sender, admin?, device id).
pub type Stream = (Sender<String>, bool, Option<String>);

pub struct Hub {
    pub view: Mutex<View>,
    /// Live web streams: (sender, admin?, device id).
    pub streams: Mutex<Vec<Stream>>,
    /// Wakes the platform UI (tray) after a change.
    pub notify: Mutex<Option<Box<dyn Fn() + Send>>>,
    pub tx: Sender<Msg>,
    pub pairing: Arc<Mutex<Pairing>>,
    /// The LAN web address, once known: (url, ip, listening, error).
    pub lan: Mutex<(String, String, bool, Option<String>)>,
    /// The same page under the PC's name, which survives a new IP address.
    /// None while phone access is off or the port changes at every start.
    pub name_url: Mutex<Option<String>>,
}

impl Hub {
    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(Msg { cmd, reply: None });
    }

    /// Sends a command and waits for the answer.
    pub fn ask(&self, cmd: Cmd, wait: Duration) -> Reply {
        let (tx, rx) = std::sync::mpsc::channel();
        self.tx
            .send(Msg {
                cmd,
                reply: Some(tx),
            })
            .map_err(|_| format!("{} is shutting down.", brand::NAME))?;
        rx.recv_timeout(wait)
            .map_err(|_| "That took too long; check the PC.".to_string())?
    }

    /// The state as one device should see it.
    pub fn state_for(&self, admin: bool, device: Option<&str>) -> Value {
        let v = lock(&self.view);
        let mut s = v.public.clone();
        // The view was made when something last changed; the countdown runs on.
        if let (Some((_, _, deadline)), Some(p)) = (&v.pending, s["pending"].as_object_mut()) {
            let left = deadline.saturating_duration_since(Instant::now());
            p.insert("remaining_ms".into(), json!(left.as_millis() as u64));
        }
        if admin && let (Some(o), Some(extra)) = (s.as_object_mut(), v.admin.as_object()) {
            for (k, val) in extra {
                o.insert(k.clone(), val.clone());
            }
        }
        drop(v);
        let name = device.and_then(|id| {
            lock(&self.pairing)
                .devices
                .iter()
                .find(|d| d.id == id)
                .map(|d| d.name.clone())
        });
        if !admin && let Some(ps) = s["profiles"].as_array_mut() {
            // Programs to run are the PC's business; devices can't change
            // them and don't need to see them.
            for p in ps {
                if p["run"].is_object() {
                    p["run"] = json!({"command": "", "args": "", "enabled": p["run"]["enabled"], "hidden": true});
                }
            }
        }
        if let Some(o) = s.as_object_mut() {
            o.insert(
                "you".into(),
                json!({"admin": admin, "device_id": device, "device_name": name}),
            );
            if admin {
                let l = lock(&self.lan);
                o.insert(
                    "lan".into(),
                    json!({"url": l.0, "ip": l.1, "listening": l.2, "error": l.3}),
                );
            }
            o.insert("name_url".into(), json!(*lock(&self.name_url)));
        }
        s
    }

    fn broadcast(&self) {
        let mut streams = lock(&self.streams);
        // Removed devices stop getting updates right away.
        let paired: Vec<String> = lock(&self.pairing)
            .devices
            .iter()
            .map(|d| d.id.clone())
            .collect();
        streams
            .retain(|(_, admin, dev)| *admin || dev.as_ref().is_some_and(|d| paired.contains(d)));
        streams.retain(|(tx, admin, dev)| {
            let s = self.state_for(*admin, dev.as_deref());
            tx.send(s.to_string()).is_ok()
        });
    }
}

pub fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What to put back if a change isn't kept.
#[derive(Clone)]
struct Before {
    snap: Snapshot,
    sound: Sound,
    hist: u64,
}

/// A sound switch in progress. A TV's sound device only exists once its
/// picture is on, and Windows may pick another default by itself while
/// displays come and go. So this keeps checking for a few seconds, from the
/// tick, without holding up the countdown.
struct SoundJob {
    want: Sound,
    started: Instant,
    error: Option<String>,
}

/// Time between checks. On Linux each one runs pactl a few times.
const SOUND_STEP: Duration = Duration::from_millis(if cfg!(windows) { 240 } else { 1000 });
/// Keep the choice in place for at least this long.
const SOUND_SETTLE: Duration = Duration::from_secs(4);
/// Give up on a device that hasn't shown up by then.
const SOUND_GIVE_UP: Duration = Duration::from_secs(12);

struct Last {
    ok: bool,
    message: String,
    notes: Vec<String>,
    at: u64,
}

pub struct Core {
    backend: Box<dyn Backend>,
    audio: Option<Box<dyn Audio>>,
    settings: Settings,
    profiles: Profiles,
    history: History,
    safe: SafeApply<Before>,
    watcher: Watcher,
    displays: Vec<Display>,
    /// Outputs and inputs, and the default of each (indexed by `Flow`).
    audio_devices: [Vec<AudioDevice>; 2],
    audio_default: [Option<String>; 2],
    sound_job: Option<SoundJob>,
    last_audio_read: Instant,
    last: Option<Last>,
    problems: Vec<String>,
    hub: Arc<Hub>,
    demo: bool,
    autostart: fn() -> bool,
    set_autostart: fn(bool) -> anyhow::Result<()>,
    last_poll: Instant,
    /// Monitors this PC has seen before but that aren't plugged in (Windows).
    known_offline: Vec<(Identity, Option<crate::model::Mode>)>,
    /// The profile waiting to be kept, remembered as "last" once it is.
    pending_profile: Option<String>,
}

/// Written while a change waits to be kept, so a crash, logoff or reboot
/// during the countdown still ends with the old setup back at next start.
#[derive(serde::Serialize, serde::Deserialize)]
struct PendingFile {
    what: String,
    snap: Snapshot,
    #[serde(default)]
    sound: Sound,
    hist: u64,
}

fn pending_path() -> std::path::PathBuf {
    store::data_dir().join("pending.json")
}

fn clear_pending_file() {
    let _ = std::fs::remove_file(pending_path());
}

pub struct Options {
    pub demo: bool,
    pub autostart: fn() -> bool,
    pub set_autostart: fn(bool) -> anyhow::Result<()>,
}

impl Core {
    pub fn new(
        backend: Box<dyn Backend>,
        audio: Option<Box<dyn Audio>>,
        hub: Arc<Hub>,
        opts: Options,
    ) -> Core {
        let (settings, e1) = Settings::load();
        let (profiles, e2) = Profiles::load();
        let mut problems: Vec<String> = [e1, e2].into_iter().flatten().collect();
        let displays = match backend.query() {
            Ok(d) => d,
            Err(e) => {
                problems.push(format!("Couldn't read the displays: {e:#}"));
                vec![]
            }
        };
        #[cfg(windows)]
        let known_offline = if opts.demo {
            vec![]
        } else {
            crate::backend::windows::known_offline()
        };
        #[cfg(not(windows))]
        let known_offline = vec![];
        let mut core = Core {
            backend,
            audio,
            settings,
            profiles,
            history: History::load(),
            safe: SafeApply::default(),
            watcher: Watcher::new(Duration::from_secs(4)),
            displays,
            audio_devices: [vec![], vec![]],
            audio_default: [None, None],
            sound_job: None,
            last_audio_read: Instant::now(),
            last: None,
            problems,
            hub,
            demo: opts.demo,
            autostart: opts.autostart,
            set_autostart: opts.set_autostart,
            last_poll: Instant::now(),
            known_offline,
            pending_profile: None,
        };
        core.read_audio();
        let ids = core.connected_ids();
        core.watcher.observe(&ids, Instant::now());
        core
    }

    pub fn first_run(&self) -> bool {
        !self.settings.setup_done
    }

    fn connected_ids(&self) -> Vec<Identity> {
        self.displays
            .iter()
            .filter(|d| d.connected)
            .map(|d| d.id.clone())
            .collect()
    }

    fn read_audio(&mut self) {
        self.last_audio_read = Instant::now();
        if let Some(a) = &self.audio {
            for f in Flow::BOTH {
                self.audio_devices[f as usize] = a.list(f).unwrap_or_default();
                self.audio_default[f as usize] = a.default_id(f).ok().flatten();
            }
        }
    }

    /// The current defaults, to go back to.
    fn current_sound(&self) -> Sound {
        let pick = |f: Flow| {
            let id = self.audio_default[f as usize].clone()?;
            let name = self.audio_devices[f as usize]
                .iter()
                .find(|d| d.id == id)
                .map(|d| d.name.clone())
                .unwrap_or_default();
            Some(AudioPick { id, name })
        };
        Sound {
            output: pick(Flow::Output),
            input: pick(Flow::Input),
        }
    }

    /// The device `want` means right now, if it's connected.
    fn find_sound(&self, want: &Sound, f: Flow) -> Option<String> {
        let main = self
            .displays
            .iter()
            .find(|d| d.enabled && d.primary)
            .map(|d| d.id.name.as_str());
        want.get(f)?
            .find(&self.audio_devices[f as usize], main)
            .map(|d| d.id.clone())
    }

    /// Starts switching to `want`. With nothing in it (a display adjustment,
    /// say), a switch that's still going on keeps going, with fresh time.
    fn start_sound(&mut self, want: Sound, now: Instant) {
        if want == Sound::default() {
            if let Some(job) = &mut self.sound_job {
                job.started = now;
            }
            return;
        }
        self.sound_job = None;
        if self.audio.is_some() {
            self.sound_job = Some(SoundJob {
                want,
                started: now,
                error: None,
            });
            self.step_sound(now);
        }
    }

    /// The user picks a device by hand. That wins over a sound switch that's
    /// still going on.
    fn set_sound(&mut self, f: Flow, id: &str) -> Reply {
        self.read_audio();
        let Some(d) = self.audio_devices[f as usize].iter().find(|d| d.id == id) else {
            return Err(format!("That sound {} isn't connected any more.", f.word()));
        };
        let name = d.name.clone();
        if let Some(job) = &mut self.sound_job {
            match f {
                Flow::Output => job.want.output = None,
                Flow::Input => job.want.input = None,
            }
        }
        if let Some(a) = &self.audio {
            a.set_default(f, id)
                .map_err(|e| format!("Couldn't switch the sound {}: {e:#}", f.word()))?;
        }
        self.read_audio();
        Ok(json!({"ok": true, "message": format!("Sound {}: {name}.", f.word())}))
    }

    /// One round of the sound switch. Returns true when something changed.
    fn step_sound(&mut self, now: Instant) -> bool {
        let Some(mut job) = self.sound_job.take() else {
            return false;
        };
        self.read_audio();
        job.error = None;
        let mut changed = false;
        let mut missing = vec![];
        for f in Flow::BOTH {
            let Some(pick) = job.want.get(f) else {
                continue;
            };
            let Some(id) = self.find_sound(&job.want, f) else {
                missing.push(format!(
                    "The sound {} wasn't switched: {} isn't connected.",
                    f.word(),
                    pick.label()
                ));
                continue;
            };
            if self.audio_default[f as usize].as_ref() == Some(&id) {
                continue;
            }
            let set = self.audio.as_ref().map(|a| a.set_default(f, &id));
            match set {
                Some(Ok(())) => {
                    self.audio_default[f as usize] = Some(id);
                    changed = true;
                }
                Some(Err(e)) => {
                    job.error = Some(format!("Couldn't switch the sound {}: {e:#}", f.word()));
                }
                None => {}
            }
        }
        let age = now.saturating_duration_since(job.started);
        let fine = missing.is_empty() && job.error.is_none();
        if age >= SOUND_GIVE_UP {
            for n in missing.into_iter().chain(job.error.take()) {
                self.last_note(n);
                changed = true;
            }
        } else if !fine || age < SOUND_SETTLE {
            self.sound_job = Some(job);
        }
        changed
    }

    fn refresh(&mut self) {
        match self.backend.query() {
            Ok(d) => self.displays = d,
            Err(e) => self.problems_once(format!("Couldn't read the displays: {e:#}")),
        }
    }

    fn problems_once(&mut self, p: String) {
        if !self.problems.contains(&p) {
            self.problems.push(p);
        }
    }

    /// Runs the loop until Quit. Ticks every 250 ms while a change waits,
    /// otherwise polls displays every few seconds (cheap) for automation and
    /// for changes made outside the app.
    pub fn run(mut self, rx: Receiver<Msg>) {
        #[cfg(windows)]
        crate::audio::com_init();
        self.read_audio();
        self.recover_pending();
        if let Some(id) = self
            .settings
            .startup
            .pick(&self.settings.last_profile.clone())
            && self.settings.setup_done
            && self.profiles.find(&id).is_some()
            && !self.demo
        {
            // A profile without sound leaves a sound restore from above alone.
            let recovering = self.sound_job.take();
            let r = self.apply_profile(&id, "at startup");
            self.sound_job = self.sound_job.take().or(recovering);
            if let Err(e) = r {
                self.set_last(false, e, vec![]);
            }
        }
        self.publish();
        loop {
            let wait = if self.sound_job.is_some() || self.safe.pending().is_some() {
                Duration::from_millis(250)
            } else {
                Duration::from_secs(3)
            };
            match rx.recv_timeout(wait) {
                Ok(Msg {
                    cmd: Cmd::Quit,
                    reply,
                }) => {
                    // Quitting with a change still waiting: put it back first,
                    // the user hasn't said it works.
                    if let Some(p) = self.safe.tick(Instant::now() + Duration::from_secs(3600)) {
                        self.restore(p.value(), "Went back before quitting.");
                        // Give the old sound device a moment to come back.
                        let end = Instant::now() + Duration::from_secs(5);
                        while self.sound_job.is_some() && Instant::now() < end {
                            std::thread::sleep(Duration::from_millis(250));
                            self.step_sound(Instant::now());
                        }
                    }
                    if let Some(r) = reply {
                        let _ = r.send(Ok(json!({"ok": true})));
                    }
                    return;
                }
                Ok(msg) => {
                    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        self.handle(msg.cmd)
                    }))
                    .unwrap_or_else(|_| {
                        Err("Something went wrong inside the app; nothing more was changed.".into())
                    });
                    if let Some(r) = msg.reply {
                        let _ = r.send(res);
                    }
                    // A steady stream of requests mustn't hold off the revert.
                    self.tick();
                    self.publish();
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if self.tick() {
                        self.publish();
                    }
                }
                Err(_) => return,
            }
        }
    }

    /// Timer work. Returns true when the state changed.
    fn tick(&mut self) -> bool {
        let now = Instant::now();
        if let Some(p) = self.safe.tick(now) {
            let what = p.what.clone();
            self.restore(
                p.value(),
                &format!("\"{what}\" wasn't kept in time, so the previous setup is back."),
            );
            return true;
        }
        let sound = now.duration_since(self.last_audio_read) >= SOUND_STEP && self.step_sound(now);
        if self.safe.pending().is_some() {
            // Clients count down on their own; nothing to publish.
            return sound;
        }
        if now.duration_since(self.last_poll) < Duration::from_secs(3) {
            return sound;
        }
        self.last_poll = now;
        let before = self.displays.clone();
        self.refresh();
        let mut changed = sound || before != self.displays;
        // Plugged-in headsets and changes made in the OS's own settings.
        if changed || now.duration_since(self.last_audio_read) >= Duration::from_secs(30) {
            let old = (self.audio_devices.clone(), self.audio_default.clone());
            self.read_audio();
            changed |= old != (self.audio_devices.clone(), self.audio_default.clone());
        }
        let ids = self.connected_ids();
        let events = self.watcher.observe(&ids, now);
        if !events.is_empty() {
            self.on_display_events(&events);
            return true;
        }
        changed
    }

    fn on_display_events(&mut self, events: &[(Event, Identity)]) {
        // A display we haven't placed yet showed up, and there's no TV yet:
        // show the setup card again ("is this your TV?").
        if self.settings.setup_done
            && self.settings.roles.tv.is_none()
            && events
                .iter()
                .any(|(e, id)| *e == Event::Connected && !self.is_known_role(id) && !self.demo)
        {
            self.settings.setup_done = false;
            let _ = self.settings.save();
        }
        if let Some(pid) = profile_for(&self.settings.rules, events)
            && let Some(p) = self.profiles.get(&pid).cloned()
        {
            let what = events
                .iter()
                .map(|(e, id)| {
                    format!(
                        "{} {}",
                        self.label_for(id),
                        match e {
                            Event::Connected => "connected",
                            Event::Disconnected => "disconnected",
                        }
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            if let Err(e) = self.apply_profile(&p.id, &format!("because {what}")) {
                self.set_last(false, e, vec![]);
            }
        }
    }

    fn is_known_role(&self, id: &Identity) -> bool {
        let r = &self.settings.roles;
        [&r.main, &r.second, &r.tv]
            .iter()
            .any(|x| x.as_ref().is_some_and(|k| profile::score(k, id) >= 50))
    }

    fn label_for(&self, id: &Identity) -> String {
        self.displays
            .iter()
            .find(|d| &d.id == id)
            .map(|d| d.label.clone())
            .unwrap_or_else(|| id.short())
    }

    fn set_last(&mut self, ok: bool, message: String, notes: Vec<String>) {
        self.last = Some(Last {
            ok,
            message,
            notes,
            at: unix_now(),
        });
    }

    fn handle(&mut self, cmd: Cmd) -> Reply {
        match cmd {
            Cmd::Apply(id) => self.apply_profile(&id, ""),
            Cmd::Preview(id) => self.preview(&id),
            Cmd::Adjust(a) => self.adjust(a),
            Cmd::Arrange(pos) => self.arrange(pos),
            Cmd::Confirm(id) => match self.safe.confirm(id) {
                Ok(what) => {
                    clear_pending_file();
                    if let Some(pid) = self.pending_profile.take() {
                        self.settings.last_profile = pid;
                        let _ = self.settings.save();
                    }
                    if let Some(h) = self
                        .history
                        .entries
                        .iter_mut()
                        .find(|e| e.result == "waiting")
                    {
                        h.result = "kept".into();
                    }
                    let _ = self.history.save();
                    self.set_last(true, format!("Kept \"{what}\"."), vec![]);
                    Ok(json!({"ok": true, "message": format!("Kept \"{what}\".")}))
                }
                Err(e) => Err(e.to_string()),
            },
            Cmd::Revert(id) => match self.safe.revert(id) {
                Ok(p) => {
                    self.restore(p.value(), "Went back to the previous setup.");
                    Ok(json!({"ok": true}))
                }
                Err(e) => Err(e.to_string()),
            },
            Cmd::Undo => self.undo(),
            Cmd::Panic => self.panic(),
            Cmd::SetSound(f, id) => self.set_sound(f, &id),
            Cmd::Refresh => {
                self.refresh();
                self.read_audio();
                Ok(json!({"ok": true}))
            }
            Cmd::CreateProfile {
                name,
                from_current,
                plan,
            } => {
                self.refresh();
                let name = name.trim();
                let name = if name.is_empty() {
                    self.profiles.unique_name("New profile")
                } else {
                    // `switch <name>` needs one answer.
                    self.profiles.unique_name(name)
                };
                let mut p = if let Some(want) = &plan {
                    profile::plan(&name, want, &self.displays, &self.profiles.list)?
                } else if from_current {
                    Profile::capture(String::new(), &name, &self.displays)
                } else {
                    let mut p = Profile::new(String::new(), &name);
                    p.partial = true;
                    p
                };
                if plan.as_ref().is_none_or(|w| w.color.is_empty()) {
                    p.color =
                        profile::COLORS[self.profiles.list.len() % profile::COLORS.len()].into();
                }
                self.label_profile_displays(&mut p);
                let id = self.profiles.add(p)?;
                self.save_profiles()?;
                Ok(json!({"ok": true, "id": id, "message": format!("Saved \"{name}\".")}))
            }
            Cmd::UpdateProfile(p, admin) => {
                let mut p = *p;
                if !admin {
                    let old = self
                        .profiles
                        .get(&p.id)
                        .ok_or("That profile doesn't exist any more.")?;
                    p.run = old.run.clone();
                    p.hotkey = old.hotkey.clone();
                }
                if p.hotkey.trim().is_empty() || self.hotkey_free(&p.hotkey, Some(&p.id)) {
                    self.profiles.update(p)?;
                    self.save_profiles()?;
                    Ok(json!({"ok": true}))
                } else {
                    Err(format!(
                        "{} is already used by another hotkey here.",
                        p.hotkey
                    ))
                }
            }
            Cmd::DeleteProfile(id) => {
                let p = self.profiles.remove(&id)?;
                self.settings.rules.retain(|r| r.profile != id);
                let _ = self.settings.save();
                self.save_profiles()?;
                Ok(json!({"ok": true, "message": format!("Deleted \"{}\".", p.name)}))
            }
            Cmd::DuplicateProfile(id) => {
                let nid = self.profiles.duplicate(&id)?;
                self.save_profiles()?;
                Ok(json!({"ok": true, "id": nid}))
            }
            Cmd::UpdateFromCurrent(id) => {
                self.refresh();
                let mut p = self
                    .profiles
                    .get(&id)
                    .cloned()
                    .ok_or("That profile doesn't exist any more.")?;
                p.update_from(&self.displays);
                self.profiles.update(p)?;
                self.save_profiles()?;
                Ok(json!({"ok": true}))
            }
            Cmd::Reorder(ids) => {
                self.profiles.reorder(&ids);
                self.save_profiles()?;
                Ok(json!({"ok": true}))
            }
            Cmd::Export => serde_json::from_str(&self.profiles.export()).map_err(|e| e.to_string()),
            Cmd::ImportCheck(f) => {
                self.refresh();
                let unknown = store::import_check(&f, &self.displays);
                Ok(json!({
                    "ok": true,
                    "profiles": f.profiles.iter().map(|p| json!({"name": p.name})).collect::<Vec<_>>(),
                    "unknown": unknown,
                    "displays": self.displays.iter().filter(|d| d.connected)
                        .map(|d| json!({"key": d.key, "label": d.label})).collect::<Vec<_>>(),
                }))
            }
            Cmd::Import(f, map, admin) => {
                self.refresh();
                let mut f = *f;
                if !admin {
                    for p in &mut f.profiles {
                        p.run = None;
                    }
                }
                let n = store::import(&mut self.profiles, &f, &map, &self.displays)?;
                self.save_profiles()?;
                Ok(json!({"ok": true, "added": n, "message": format!("Added {n} profile(s).")}))
            }
            Cmd::Setup(r) => self.setup(r),
            Cmd::Rescan => {
                self.refresh();
                #[cfg(windows)]
                if !self.demo {
                    self.known_offline = crate::backend::windows::known_offline();
                }
                self.settings.setup_done = false;
                let _ = self.settings.save();
                Ok(json!({"ok": true}))
            }
            Cmd::Settings(v) => self.change_settings(v),
            Cmd::Autostart(on) => {
                if self.demo {
                    return Err("The demo doesn't change startup settings.".into());
                }
                (self.set_autostart)(on).map_err(|e| format!("{e:#}"))?;
                Ok(json!({"ok": true}))
            }
            Cmd::HotkeyProblems(p) => {
                self.problems.retain(|x| !x.starts_with("Hotkey"));
                self.problems.extend(p);
                Ok(json!({"ok": true}))
            }
            Cmd::Republish => Ok(json!({"ok": true})),
            Cmd::Quit => Ok(json!({"ok": true})),
        }
    }

    fn save_profiles(&self) -> Result<(), String> {
        self.profiles
            .save()
            .map_err(|e| format!("Couldn't save the profiles: {e:#}"))
    }

    /// Gives each display in a new profile its role name if it has one.
    fn label_profile_displays(&self, p: &mut Profile) {
        let r = &self.settings.roles;
        for d in &mut p.displays {
            for (role, name) in [
                (&r.main, "Main monitor"),
                (&r.second, "Second monitor"),
                (&r.tv, "TV"),
            ] {
                if role
                    .as_ref()
                    .is_some_and(|k| profile::score(k, &d.id) >= 50)
                {
                    d.label = name.into();
                }
            }
        }
    }

    fn hotkey_free(&self, key: &str, except_profile: Option<&str>) -> bool {
        let k = key.trim().to_ascii_lowercase();
        let s = &self.settings;
        if s.confirm_hotkey.to_ascii_lowercase() == k || s.panic_hotkey.to_ascii_lowercase() == k {
            return false;
        }
        !self.profiles.list.iter().any(|p| {
            Some(p.id.as_str()) != except_profile && p.hotkey.trim().to_ascii_lowercase() == k
        })
    }

    fn change_settings(&mut self, v: Value) -> Reply {
        let mut cur = serde_json::to_value(&self.settings).map_err(|e| e.to_string())?;
        let Some(patch) = v.as_object() else {
            return Err("Expected settings as an object.".into());
        };
        // Only these can be changed from the page.
        const ALLOWED: [&str; 10] = [
            "revert_seconds",
            "confirm_hotkey",
            "panic_hotkey",
            "panic_profile",
            "startup",
            "rules",
            "phone_enabled",
            "lan_ip",
            "port",
            "new_port_each_start",
        ];
        for (k, val) in patch {
            if !ALLOWED.contains(&k.as_str()) {
                return Err(format!("\"{k}\" can't be changed here."));
            }
            cur[k] = val.clone();
        }
        let mut s: Settings =
            serde_json::from_value(cur).map_err(|e| format!("That setting isn't valid: {e}"))?;
        s.revert_seconds = s.revert_seconds.clamp(5, 120);
        if !s.lan_ip.trim().is_empty() {
            let ok = s
                .lan_ip
                .trim()
                .parse::<std::net::Ipv4Addr>()
                .is_ok_and(|ip| ip.is_private());
            if !ok {
                return Err(
                    "The network address has to be this PC's home network address, like 192.168.1.20 (or empty to pick it automatically)."
                        .into(),
                );
            }
        }
        if s.port < 1024 {
            return Err("The port has to be a number from 1024 to 65535.".into());
        }
        for r in &mut s.rules {
            if r.id.is_empty() {
                r.id = store::new_id("r");
            }
            if self.profiles.get(&r.profile).is_none() {
                return Err("A rule points at a profile that doesn't exist.".into());
            }
        }
        if !s.confirm_hotkey.is_empty() && s.confirm_hotkey.eq_ignore_ascii_case(&s.panic_hotkey) {
            return Err("The keep and panic hotkeys need to be different.".into());
        }
        let restart_web = s.phone_enabled != self.settings.phone_enabled
            || s.lan_ip != self.settings.lan_ip
            || s.port != self.settings.port
            || s.new_port_each_start != self.settings.new_port_each_start;
        self.settings = s;
        self.settings
            .save()
            .map_err(|e| format!("Couldn't save the settings: {e:#}"))?;
        Ok(json!({"ok": true, "restart_web": restart_web}))
    }

    // ---- switching ----

    fn find_profile(&self, id_or_name: &str) -> Result<Profile, String> {
        self.profiles
            .find(id_or_name)
            .cloned()
            .ok_or_else(|| format!("There's no profile called \"{id_or_name}\"."))
    }

    fn apply_profile(&mut self, id: &str, why: &str) -> Reply {
        let p = self.find_profile(id)?;
        self.refresh();
        let r = resolve(&p, &self.displays)?;
        let what = if why.is_empty() {
            p.name.clone()
        } else {
            format!("{} ({why})", p.name)
        };
        // This profile decides now; an older one may not change the sound later.
        self.sound_job = None;
        let res = self.switch(&what, r, p.ask_to_keep, p.sound());
        if res.is_ok() {
            if p.ask_to_keep {
                // Remembered as "last" once it's kept.
                self.pending_profile = Some(p.id.clone());
            } else {
                self.settings.last_profile = p.id.clone();
                let _ = self.settings.save();
            }
            if let Some(run) = p.run.as_ref().filter(|r| r.enabled) {
                if self.demo {
                    self.last_note(format!("(demo) would start: {} {}", run.command, run.args));
                } else if let Err(e) = crate::platform::run_program(&run.command, &run.args) {
                    self.last_note(format!("Couldn't start {}: {e:#}", run.command));
                }
            }
        }
        res
    }

    /// A change was waiting when the app stopped last time (crash, logoff,
    /// reboot): put the setup from before it back.
    fn recover_pending(&mut self) {
        let Ok(text) = std::fs::read_to_string(pending_path()) else {
            return;
        };
        clear_pending_file();
        let Ok(f) = serde_json::from_str::<PendingFile>(&text) else {
            return;
        };
        if self.demo {
            return;
        }
        let b = Before {
            snap: f.snap,
            sound: f.sound,
            hist: f.hist,
        };
        self.restore(
            b,
            &format!(
                "{} stopped while \"{}\" was waiting to be kept, so the setup from before it is back.",
                brand::NAME,
                f.what
            ),
        );
    }

    fn last_note(&mut self, n: String) {
        if let Some(l) = &mut self.last {
            l.notes.push(n);
        }
    }

    fn preview(&mut self, id: &str) -> Reply {
        let p = self.find_profile(id)?;
        self.refresh();
        let lines = dry_run_lines(&p, &self.displays, self.backend.as_ref(), false);
        Ok(json!({"ok": true, "lines": lines}))
    }

    /// The common path for every change: snapshot, apply, check, then wait
    /// for "keep" (or not, for profiles marked "don't ask").
    fn switch(&mut self, what: &str, r: profile::Resolved, ask: bool, sound: Sound) -> Reply {
        self.read_audio();
        // A device that isn't there can't be switched to, so it doesn't count.
        let sound_in_place = Flow::BOTH.iter().all(|&f| {
            let found = self.find_sound(&sound, f);
            found.is_none() || found == self.audio_default[f as usize]
        });
        if r.changes.is_empty() && sound_in_place {
            let msg = format!("\"{what}\" is already in place.");
            self.set_last(true, msg.clone(), r.notes.clone());
            self.start_sound(sound, Instant::now());
            return Ok(json!({"ok": true, "message": msg}));
        }
        let snap = match self.backend.snapshot() {
            Ok(s) => s,
            Err(e) => {
                return Err(format!(
                    "Couldn't read the current setup, so nothing was changed: {e:#}"
                ));
            }
        };
        let before_profile: Vec<ProfileDisplay> = snap
            .displays
            .iter()
            .filter(|d| d.connected)
            .map(|d| ProfileDisplay::from_display(d, &d.label))
            .collect();
        let now = Instant::now();
        self.watcher.quiet(now + Duration::from_secs(12));
        let hist = self.history.push(
            what,
            if ask { "waiting" } else { "applied" },
            before_profile,
        );
        let before = Before {
            snap: snap.clone(),
            sound: self.current_sound(),
            hist,
        };
        // "Back to previous setup" only touches the sound if this switch does.
        self.history.entries[0].sound = Sound {
            output: before
                .sound
                .output
                .clone()
                .filter(|_| sound.output.is_some()),
            input: before.sound.input.clone().filter(|_| sound.input.is_some()),
        };
        // Older waiting entries are superseded by this one.
        for e in self.history.entries.iter_mut().skip(1) {
            if e.result == "waiting" {
                e.result = "replaced".into();
            }
        }
        let applied = if r.changes.is_empty() {
            Ok(())
        } else {
            self.backend.apply(&r.targets)
        };
        self.refresh();
        let mut notes = r.notes.clone();
        if let Err(e) = applied {
            // Did the main part land anyway (only HDR or scaling failed)?
            let landed = r.targets.iter().all(|t| {
                self.displays
                    .iter()
                    .find(|d| d.key == t.key)
                    .is_some_and(|d| d.enabled == t.enabled)
            });
            if !landed {
                self.history.set_result(hist, "failed");
                let _ = self.history.save();
                let back = self.put_back(&snap);
                let msg = format!("Couldn't switch to \"{what}\": {e:#}. {back}");
                self.set_last(false, msg.clone(), notes);
                return Err(msg);
            }
            notes.push(format!("{e:#}"));
        }
        if !self.displays.iter().any(|d| d.enabled) {
            let _ = self.backend.rescue();
            self.refresh();
            self.history.set_result(hist, "failed");
            let msg = "No screen was on after switching, so every display was turned back on."
                .to_string();
            self.set_last(false, msg.clone(), notes);
            return Err(msg);
        }
        let _ = self.history.save();
        if ask {
            let timeout = Duration::from_secs(self.settings.revert_seconds as u64);
            // Keep the oldest restore point when changes stack up.
            let keep_file = self.safe.pending().is_some() && pending_path().exists();
            if !keep_file {
                let f = PendingFile {
                    what: what.to_string(),
                    snap: before.snap.clone(),
                    sound: before.sound.clone(),
                    hist: before.hist,
                };
                let _ = store::write_atomic(
                    &pending_path(),
                    &serde_json::to_string(&f).unwrap_or_default(),
                );
            }
            let id = self.safe.begin(what, before, timeout, now);
            let msg = format!("Switched to \"{what}\". Keep it?");
            self.set_last(true, msg.clone(), notes);
            self.start_sound(sound, Instant::now());
            Ok(json!({"ok": true, "message": msg, "pending": id}))
        } else {
            self.safe.settle();
            self.pending_profile = None;
            clear_pending_file();
            let msg = format!("Switched to \"{what}\".");
            self.set_last(true, msg.clone(), notes);
            self.start_sound(sound, Instant::now());
            Ok(json!({"ok": true, "message": msg}))
        }
    }

    /// After a failed apply: restore the snapshot if anything changed, with
    /// the rescue as the last resort. Returns a sentence about what happened.
    fn put_back(&mut self, snap: &Snapshot) -> String {
        let same = snap.displays.iter().all(|o| {
            self.displays
                .iter()
                .find(|d| d.key == o.key)
                .is_some_and(|d| {
                    d.enabled == o.enabled && d.mode == o.mode && (d.x, d.y) == (o.x, o.y)
                })
        });
        if same {
            return "Nothing was changed.".into();
        }
        let r = match self.go_back(snap) {
            Ok(None) => "The previous setup is back.".into(),
            Ok(Some(note)) => format!("The previous setup is back, but {note}."),
            Err(e) => match self.backend.rescue() {
                Ok(()) => format!("Going back failed too ({e}), so every display was turned on."),
                Err(e2) => {
                    format!("Going back failed ({e}) and so did turning every display on ({e2:#}).")
                }
            },
        };
        self.refresh();
        r
    }

    /// True when the displays that were on in `snap` are on now (and only
    /// those), matched by identity, not by the session keys.
    fn looks_like(&self, snap: &Snapshot) -> bool {
        snap.displays.iter().filter(|o| o.connected).all(|o| {
            self.displays
                .iter()
                .find(|d| d.connected && profile::score(&o.id, &d.id) >= 50)
                .is_some_and(|d| d.enabled == o.enabled)
        })
    }

    /// Puts a snapshot back: the exact way first, then by display identity
    /// (works after a reboot or driver reset, when the OS's ids changed).
    /// Ok(Some(text)) when the layout is back but a detail (HDR, scaling)
    /// isn't.
    fn go_back(&mut self, snap: &Snapshot) -> Result<Option<String>, String> {
        let first = self.backend.restore(snap);
        self.refresh();
        let Err(e) = first else { return Ok(None) };
        if self.looks_like(snap) {
            return Ok(Some(format!("{e:#}")));
        }
        let mut p = Profile::new("back".into(), "previous setup");
        p.displays = snap
            .displays
            .iter()
            .filter(|d| d.connected)
            .map(|d| ProfileDisplay::from_display(d, &d.label))
            .collect();
        let r = resolve(&p, &self.displays).map_err(|e2| format!("{e:#}; {e2}"))?;
        let second = self.backend.apply(&r.targets);
        self.refresh();
        match second {
            Ok(()) => Ok(None),
            Err(_) if self.looks_like(snap) => Ok(Some(format!("{e:#}"))),
            Err(e2) => Err(format!("{e:#}; then {e2:#}")),
        }
    }

    fn restore(&mut self, b: Before, msg: &str) {
        self.watcher.quiet(Instant::now() + Duration::from_secs(12));
        let mut notes = vec![];
        let ok = match self.go_back(&b.snap) {
            Ok(None) => true,
            Ok(Some(n)) => {
                notes.push(format!("Back, but {n}."));
                true
            }
            Err(e) => {
                notes.push(e);
                // Going back didn't work: turn every display on, so the desk
                // monitors light up even if the TV was the only one on.
                let _ = self.backend.rescue();
                self.refresh();
                notes.push("Every display was turned on as a last resort.".into());
                false
            }
        };
        self.pending_profile = None;
        clear_pending_file();
        self.history.set_result(b.hist, "reverted");
        let _ = self.history.save();
        self.set_last(ok, msg.to_string(), notes);
        self.start_sound(b.sound, Instant::now());
    }

    fn adjust(&mut self, a: Adjust) -> Reply {
        self.refresh();
        let d = self
            .displays
            .iter()
            .find(|d| d.key == a.display && d.connected)
            .cloned()
            .ok_or("That display isn't connected any more.")?;
        if !d.enabled && a.enabled.is_none() {
            return Err(format!("{} is off. Turn it on first.", d.label));
        }
        let mut p = Profile::new("adjust".into(), "adjust");
        p.partial = true;
        let mut pd = ProfileDisplay {
            id: d.id.clone(),
            label: d.label.clone(),
            enabled: a.enabled,
            primary: a.primary,
            width: a.width,
            height: a.height,
            refresh_mhz: a.refresh_mhz,
            rotation: a.rotation,
            hdr: a.hdr,
            scale: a.scale,
            ..Default::default()
        };
        // Changing only the size: keep the refresh rate as close as possible.
        if (a.width.is_some() || a.height.is_some()) && a.refresh_mhz.is_none() {
            pd.refresh_mhz = d.mode.map(|m| m.refresh_mhz);
        }
        p.displays.push(pd);
        let mut parts = vec![];
        if let Some(on) = a.enabled {
            parts.push(if on { "turn on" } else { "turn off" }.to_string());
        }
        if let (Some(w), Some(h)) = (a.width, a.height) {
            parts.push(format!("{w}x{h}"));
        }
        if let Some(r) = a.refresh_mhz {
            parts.push(format!("{} Hz", crate::model::hz_label(r)));
        }
        if a.primary == Some(true) {
            parts.push("main display".into());
        }
        if let Some(h) = a.hdr {
            parts.push(format!("HDR {}", if h { "on" } else { "off" }));
        }
        if let Some(s) = a.scale {
            parts.push(format!("{s}%"));
        }
        if let Some(r) = a.rotation {
            parts.push(format!("{r}°"));
        }
        let what = format!("{}: {}", d.label, parts.join(", "));
        let r = resolve(&p, &self.displays)?;
        self.switch(&what, r, true, Sound::default())
    }

    fn arrange(&mut self, pos: Vec<(String, i32, i32)>) -> Reply {
        self.refresh();
        let mut p = Profile::new("arrange".into(), "arrange");
        p.partial = true;
        for (key, x, y) in pos {
            if let Some(d) = self.displays.iter().find(|d| d.key == key && d.enabled) {
                p.displays.push(ProfileDisplay {
                    id: d.id.clone(),
                    label: d.label.clone(),
                    x: Some(x),
                    y: Some(y),
                    ..Default::default()
                });
            }
        }
        if p.displays.is_empty() {
            return Err("None of those displays are on.".into());
        }
        let r = resolve(&p, &self.displays)?;
        self.switch("New arrangement", r, true, Sound::default())
    }

    fn undo(&mut self) -> Reply {
        let e = self
            .history
            .undo_target()
            .cloned()
            .ok_or("There's no earlier setup to go back to.")?;
        if self.safe.pending().is_some() {
            // Same as "go back now".
            return self.handle(Cmd::Revert(None));
        }
        let mut p = Profile::new("undo".into(), "Back to previous setup");
        p.displays = e.before.clone();
        self.refresh();
        let r = resolve(&p, &self.displays)?;
        let res = self.switch("Back to previous setup", r, true, e.sound.clone());
        if res.is_ok() {
            self.history.set_result(e.id, "undone");
            let _ = self.history.save();
        }
        res
    }

    fn panic_profile(&self) -> Option<Profile> {
        let s = &self.settings.panic_profile;
        (!s.is_empty())
            .then(|| self.profiles.get(s))
            .flatten()
            // No "first in the list": that could be a TV in another room.
            // Without a profile, panic turns every display on.
            .or_else(|| self.profiles.find("Desk"))
            .cloned()
    }

    fn panic(&mut self) -> Reply {
        self.sound_job = None;
        // Whatever was waiting is dropped; panic is the user taking over.
        self.safe.settle();
        self.pending_profile = None;
        clear_pending_file();
        self.refresh();
        let Some(p) = self.panic_profile() else {
            self.backend.rescue().map_err(|e| format!("{e:#}"))?;
            self.set_last(true, "Turned every display on.".into(), vec![]);
            return Ok(json!({"ok": true}));
        };
        match resolve(&p, &self.displays) {
            Ok(r) => match self.switch(&p.name, r, false, p.sound()) {
                Ok(v) => Ok(v),
                Err(_) => {
                    self.backend.rescue().map_err(|e| format!("{e:#}"))?;
                    self.refresh();
                    self.set_last(
                        false,
                        format!(
                            "\"{}\" didn't work, so every display was turned on.",
                            p.name
                        ),
                        vec![],
                    );
                    Ok(json!({"ok": true}))
                }
            },
            Err(_) => {
                self.backend.rescue().map_err(|e| format!("{e:#}"))?;
                self.refresh();
                self.set_last(
                    false,
                    format!(
                        "\"{}\" can't be shown right now, so every display was turned on.",
                        p.name
                    ),
                    vec![],
                );
                Ok(json!({"ok": true}))
            }
        }
    }

    // ---- first run ----

    fn setup(&mut self, r: Roles3) -> Reply {
        self.refresh();
        let find = |k: &Option<String>| {
            k.as_ref()
                .and_then(|k| self.displays.iter().find(|d| &d.key == k && d.connected))
                .cloned()
        };
        let main = find(&r.main).ok_or("Pick your main monitor.")?;
        let second = find(&r.second);
        let tv = find(&r.tv);
        if second.as_ref().is_some_and(|s| s.key == main.key)
            || tv.as_ref().is_some_and(|t| t.key == main.key)
        {
            return Err("Each display can only have one role.".into());
        }
        if let (Some(s), Some(t)) = (&second, &tv)
            && s.key == t.key
        {
            return Err("Each display can only have one role.".into());
        }
        // No TV plugged in: use one this PC has seen before, from its EDID.
        let offline_tv = if tv.is_none() && r.tv.is_none() {
            self.offline_tv()
        } else {
            None
        };
        self.settings.roles = Roles {
            main: Some(main.id.clone()),
            second: second.as_ref().map(|d| d.id.clone()),
            tv: tv
                .as_ref()
                .map(|d| d.id.clone())
                .or(offline_tv.as_ref().map(|d| d.id.clone()))
                .or(self.settings.roles.tv.clone()),
        };
        // A new install starts without profiles: people know their own setup
        // best. Only the demo fills some in.
        let made = if self.demo {
            let mut known = self.displays.clone();
            known.extend(offline_tv.clone());
            default_profiles(&known, &self.settings.roles)
        } else {
            vec![]
        };
        let mut names = vec![];
        for p in made {
            names.push(p.name.clone());
            if let Some(old) = self.profiles.get(&p.id).cloned() {
                // Keep what the user set; replace only the displays.
                let mut n = old;
                n.displays = p.displays;
                let _ = self.profiles.update(n);
            } else {
                let mut p = p;
                p.favourite = self.profiles.favourites() < MAX_FAVOURITES;
                let _ = self.profiles.add(p);
            }
        }
        if self.settings.panic_profile.is_empty() && self.profiles.get("desk").is_some() {
            self.settings.panic_profile = "desk".into();
        }
        self.settings.setup_done = true;
        self.settings
            .save()
            .map_err(|e| format!("Couldn't save the settings: {e:#}"))?;
        self.save_profiles()?;
        let mut msg = if !names.is_empty() {
            format!("Made {}.", names.join(" and "))
        } else if self.profiles.list.is_empty() {
            "Saved. Set your displays up the way you like, then press New profile to keep that setup."
                .to_string()
        } else {
            "Saved. Your profiles stay as they are.".to_string()
        };
        if let Some(t) = offline_tv.as_ref().filter(|_| self.demo) {
            msg.push_str(&format!(
                " The TV profile uses {}, which this PC has seen before; it works once the TV is on and plugged in.",
                t.label
            ));
        }
        if self.settings.roles.tv.is_none() {
            msg.push_str(
                " No TV yet: turn it on and plug it in, and this card comes back to set it up.",
            );
        }
        self.set_last(true, msg.clone(), vec![]);
        Ok(json!({"ok": true, "message": msg}))
    }

    /// A TV this PC has seen before but that isn't plugged in, as a display
    /// that counts as connected only for building its profile.
    fn offline_tv(&self) -> Option<Display> {
        self.known_offline
            .iter()
            .filter(|(id, _)| {
                !self
                    .displays
                    .iter()
                    .any(|d| d.connected && profile::score(id, &d.id) >= 50)
            })
            .map(|(id, pref)| Display {
                key: "offline-tv".into(),
                id: id.clone(),
                label: if id.name.is_empty() {
                    "TV".into()
                } else {
                    id.name.clone()
                },
                connected: true,
                enabled: false,
                primary: false,
                x: 0,
                y: 0,
                mode: *pref,
                rotation: 0,
                hdr: None,
                scale: None,
                scales: vec![],
                modes: vec![],
                preferred: *pref,
                tech: "HDMI".into(),
            })
            .filter(|d| tv_score(d) >= 3)
            .max_by_key(tv_score)
    }

    fn setup_card(&self) -> Value {
        if self.settings.setup_done {
            return Value::Null;
        }
        let g = guess_roles(&self.displays, &self.settings.roles);
        let row = |role: &str, title: &str, d: &Option<(String, String, String)>, none: &str| {
            json!({
                "role": role, "title": title,
                "display_key": d.as_ref().map(|x| &x.0),
                "name": d.as_ref().map(|x| &x.1),
                "reason": d.as_ref().map(|x| x.2.clone()).unwrap_or_else(|| none.to_string()),
            })
        };
        json!({"roles": [
            row("main", "Main monitor", &g.main, "No display found."),
            row("second", "Second monitor", &g.second, "Only one monitor found."),
            row("tv", "TV", &g.tv, &match self.offline_tv() {
                Some(t) => format!("Not plugged in now, but this PC has seen {} before.", t.label),
                None => "No TV found. It has to be on and plugged in; then press Look again.".into(),
            }),
        ]})
    }

    // ---- publishing ----

    fn publish(&mut self) {
        let now = Instant::now();
        let public = self.public_state(now);
        let admin = self.admin_state();
        let hotkeys = self.hotkey_list();
        {
            let mut v = lock(&self.hub.view);
            v.public = public;
            v.admin = admin;
            v.pending = self
                .safe
                .pending()
                .map(|p| (p.id, p.what.clone(), p.deadline));
            v.hotkeys = hotkeys;
            v.version += 1;
        }
        self.hub.broadcast();
        if let Some(n) = lock(&self.hub.notify).as_ref() {
            n();
        }
    }

    fn hotkey_list(&self) -> Vec<(String, HotkeyAction)> {
        let mut out = vec![];
        if !self.settings.panic_hotkey.trim().is_empty() {
            out.push((self.settings.panic_hotkey.clone(), HotkeyAction::Panic));
        }
        if self.safe.pending().is_some() && !self.settings.confirm_hotkey.trim().is_empty() {
            out.push((self.settings.confirm_hotkey.clone(), HotkeyAction::Confirm));
        }
        for p in &self.profiles.list {
            if !p.hotkey.trim().is_empty() {
                out.push((p.hotkey.clone(), HotkeyAction::Profile(p.id.clone())));
            }
        }
        out
    }

    fn public_state(&self, now: Instant) -> Value {
        let roles = &self.settings.roles;
        let role_of = |id: &Identity| -> Option<&str> {
            [
                (&roles.main, "main"),
                (&roles.second, "second"),
                (&roles.tv, "tv"),
            ]
            .iter()
            .find(|(r, _)| r.as_ref().is_some_and(|k| profile::score(k, id) >= 50))
            .map(|(_, n)| *n)
        };
        let displays: Vec<Value> = self
            .displays
            .iter()
            .filter(|d| d.connected)
            .map(|d| {
                let mut v = serde_json::to_value(d).unwrap_or(Value::Null);
                v["role"] = json!(role_of(&d.id));
                v
            })
            .collect();
        let connected: Vec<&Display> = self.displays.iter().filter(|d| d.connected).collect();
        let ids: Vec<Identity> = connected.iter().map(|d| d.id.clone()).collect();
        let profiles: Vec<Value> = self
            .profiles
            .list
            .iter()
            .map(|p| {
                let mut v = serde_json::to_value(p).unwrap_or(Value::Null);
                let wants: Vec<Identity> = p.displays.iter().map(|d| d.id.clone()).collect();
                let m = profile::assign(&wants, &ids, profile::MIN_SCORE);
                let mut missing = vec![];
                if let Some(arr) = v["displays"].as_array_mut() {
                    for ((pd, j), entry) in p.displays.iter().zip(&m).zip(arr.iter_mut()) {
                        match j {
                            Some(j) => entry["key"] = json!(connected[*j].key),
                            None => missing.push(if pd.label.is_empty() {
                                pd.id.short()
                            } else {
                                pd.label.clone()
                            }),
                        }
                    }
                }
                v["missing"] = json!(missing);
                v
            })
            .collect();
        let active: Vec<&str> = self
            .profiles
            .list
            .iter()
            .filter(|p| profile::is_active(p, &self.displays))
            .map(|p| p.id.as_str())
            .collect();
        let pending = self.safe.pending().map(|p| {
            json!({
                "id": p.id, "what": p.what,
                "remaining_ms": p.deadline.saturating_duration_since(now).as_millis() as u64,
                "timeout_ms": p.timeout.as_millis() as u64,
            })
        });
        let last = self
            .last
            .as_ref()
            .map(|l| json!({"ok": l.ok, "message": l.message, "notes": l.notes, "at": l.at}));
        let undo_id = self.history.undo_target().map(|e| e.id);
        let history: Vec<Value> = self
            .history
            .entries
            .iter()
            .map(|e| json!({"id": e.id, "at": e.at, "what": e.what, "result": e.result, "can_undo": Some(e.id) == undo_id}))
            .collect();
        let icons: serde_json::Map<String, Value> = crate::icons::ICONS
            .iter()
            .map(|(n, g)| (n.to_string(), json!(g)))
            .collect();
        json!({
            "app": {"name": brand::NAME, "version": env!("CARGO_PKG_VERSION"), "backend": self.backend.name(), "demo": self.demo, "tagline": brand::TAGLINE},
            "displays": displays,
            "profiles": profiles,
            "active": active,
            "pending": pending,
            "last": last,
            "history": history,
            "audio": {"available": self.audio.is_some() && !self.audio_devices[0].is_empty(), "devices": self.audio_devices[0], "default": self.audio_default[0], "inputs": self.audio_devices[1], "default_input": self.audio_default[1], "can_follow": cfg!(windows) || self.demo},
            "setup": self.setup_card(),
            "icons": icons,
            "colors": profile::COLORS,
            "limits": {"favourites": MAX_FAVOURITES},
            "panic_name": self.panic_profile().map(|p| p.name),
            "problems": self.problems,
        })
    }

    fn admin_state(&self) -> Value {
        let s = &self.settings;
        let devices: Vec<Value> = lock(&self.hub.pairing)
            .devices
            .iter()
            .map(|d| json!({"id": d.id, "name": d.name, "created": d.created, "last_seen": d.last_seen}))
            .collect();
        json!({
            "settings": {
                "revert_seconds": s.revert_seconds,
                "confirm_hotkey": s.confirm_hotkey,
                "panic_hotkey": s.panic_hotkey,
                "panic_profile": s.panic_profile,
                "startup": s.startup,
                "rules": s.rules,
                "phone_enabled": s.phone_enabled,
                "lan_ip": s.lan_ip,
                "port": s.port,
                "new_port_each_start": s.new_port_each_start,
                "autostart": (self.autostart)(),
                "hotkeys_supported": crate::platform::hotkeys_supported(),
            },
            "devices": devices,
        })
    }
}

impl crate::safeapply::Pending<Before> {
    fn value(self) -> Before {
        self.previous
    }
}

/// The guessed role of each display, with the reason in words:
/// (key, name, reason).
#[derive(Default, Debug)]
pub struct Guess {
    pub main: Option<(String, String, String)>,
    pub second: Option<(String, String, String)>,
    pub tv: Option<(String, String, String)>,
}

/// How TV-like a display looks: its name, a known TV maker, a 4K native
/// mode, HDMI. 3 or more counts as a TV.
fn tv_score(d: &Display) -> u32 {
    let name = d.id.name.to_ascii_uppercase();
    let mut s = 0;
    if name.contains("TV")
        || name.starts_with("QN")
        || name.starts_with("OLED")
        || name.contains("BRAVIA")
    {
        s += 3;
    }
    const TV_MAKERS: [&str; 9] = [
        "SAM", "SNY", "LGE", "TCL", "HSN", "VIZ", "PHL", "HEC", "MEI",
    ];
    if TV_MAKERS.contains(&d.id.make.as_str()) {
        s += 1;
    }
    if d.preferred.is_some_and(|m| m.width >= 3840) {
        s += 2;
    }
    if d.tech == "HDMI" {
        s += 1;
    }
    s
}

pub fn guess_roles(displays: &[Display], known: &Roles) -> Guess {
    let connected: Vec<&Display> = displays.iter().filter(|d| d.connected).collect();
    let by_role = |r: &Option<Identity>| {
        r.as_ref().and_then(|k| {
            connected
                .iter()
                .find(|d| profile::score(k, &d.id) >= 50)
                .copied()
        })
    };
    let entry = |d: &Display, why: String| (d.key.clone(), d.label.clone(), why);
    let mut g = Guess::default();
    let mut taken: Vec<String> = vec![];
    // Main: the one the user picked before, else the fastest.
    let main = by_role(&known.main)
        .map(|d| (d, "you picked it before".to_string()))
        .or_else(|| {
            connected
                .iter()
                .filter(|d| tv_score(d) < 3)
                .max_by_key(|d| (d.max_refresh(), d.primary))
                .map(|d| {
                    (
                        *d,
                        format!(
                            "fastest refresh rate: {} Hz",
                            crate::model::hz_label(d.max_refresh())
                        ),
                    )
                })
        });
    if let Some((d, why)) = main {
        taken.push(d.key.clone());
        g.main = Some(entry(d, why));
    }
    let tv = by_role(&known.tv)
        .map(|d| (d, "you picked it before".to_string()))
        .or_else(|| {
            connected
                .iter()
                .filter(|d| !taken.contains(&d.key) && tv_score(d) >= 3)
                .max_by_key(|d| tv_score(d))
                .map(|d| {
                    let native = d
                        .preferred
                        .map(|m| format!(", {}x{} native", m.width, m.height))
                        .unwrap_or_default();
                    (*d, format!("looks like a TV: {}{native}", d.tech))
                })
        });
    if let Some((d, why)) = tv {
        taken.push(d.key.clone());
        g.tv = Some(entry(d, why));
    }
    let second = by_role(&known.second)
        .map(|d| (d, "you picked it before".to_string()))
        .or_else(|| {
            connected
                .iter()
                .filter(|d| !taken.contains(&d.key))
                .max_by_key(|d| (d.enabled, d.max_refresh()))
                .map(|d| {
                    let m = d.mode.map(|m| m.to_string()).unwrap_or_default();
                    (*d, format!("the other monitor, now {m}"))
                })
        });
    if let Some((d, why)) = second {
        g.second = Some(entry(d, why));
    }
    g
}

/// Desk and TV for the demo: main 1440p at its fastest
/// rate (500 Hz) and primary, second monitor at 120 Hz where it sits now,
/// TV off; and TV alone at 4K 120 Hz.
pub fn default_profiles(displays: &[Display], roles: &Roles) -> Vec<Profile> {
    let find = |r: &Option<Identity>| {
        r.as_ref().and_then(|k| {
            displays
                .iter()
                .filter(|d| d.connected)
                .find(|d| profile::score(k, &d.id) >= 50)
        })
    };
    let main = find(&roles.main);
    let second = find(&roles.second);
    let tv = find(&roles.tv);
    let mut out = vec![];
    let best = |d: &Display, w: u32, h: u32, mhz: u32| {
        // An off display may list no modes (Windows); then trust the wish
        // when its native size is at least that big.
        if d.modes.len() <= 1 && !d.enabled {
            let big = d.preferred.is_none_or(|p| p.width >= w && p.height >= h);
            if big {
                return Some(crate::model::Mode {
                    width: w,
                    height: h,
                    refresh_mhz: mhz,
                });
            }
        }
        crate::model::closest_mode(&d.modes, w, h, mhz)
            .or(d.preferred)
            .or(d.mode)
    };
    if let Some(m) = main {
        let mut p = Profile::new("desk".into(), "Desk");
        p.icon = "desk".into();
        p.color = "#ff6f91".into();
        let mm = best(m, 2560, 1440, 500_000);
        p.displays.push(ProfileDisplay {
            label: "Main monitor".into(),
            enabled: Some(true),
            primary: Some(true),
            x: Some(0),
            y: Some(0),
            width: mm.map(|x| x.width),
            height: mm.map(|x| x.height),
            refresh_mhz: mm.map(|x| x.refresh_mhz),
            ..ProfileDisplay::from_display(m, "Main monitor")
        });
        if let Some(s) = second {
            let sm = best(s, 2560, 1440, 120_000);
            // Keep it where it sits relative to the main monitor now.
            let (x, y) = if s.enabled && m.enabled {
                (s.x - m.x, s.y - m.y)
            } else {
                (mm.map(|x| x.width as i32).unwrap_or(2560), 0)
            };
            p.displays.push(ProfileDisplay {
                label: "Second monitor".into(),
                enabled: Some(true),
                primary: Some(false),
                x: Some(x),
                y: Some(y),
                width: sm.map(|x| x.width),
                height: sm.map(|x| x.height),
                refresh_mhz: sm.map(|x| x.refresh_mhz),
                ..ProfileDisplay::from_display(s, "Second monitor")
            });
        }
        if let Some(t) = tv {
            p.displays.push(ProfileDisplay {
                label: "TV".into(),
                enabled: Some(false),
                primary: Some(false),
                ..ProfileDisplay::from_display(t, "TV")
            });
        }
        out.push(p);
    }
    if let Some(t) = tv {
        let mut p = Profile::new("tv".into(), "TV");
        p.icon = "tv".into();
        p.color = "#7cc4ff".into();
        let tm = best(t, 3840, 2160, 120_000);
        p.displays.push(ProfileDisplay {
            label: "TV".into(),
            enabled: Some(true),
            primary: Some(true),
            x: Some(0),
            y: Some(0),
            width: tm.map(|x| x.width),
            height: tm.map(|x| x.height),
            refresh_mhz: tm.map(|x| x.refresh_mhz),
            ..ProfileDisplay::from_display(t, "TV")
        });
        for (d, label) in [(main, "Main monitor"), (second, "Second monitor")] {
            if let Some(d) = d {
                p.displays.push(ProfileDisplay {
                    label: label.into(),
                    enabled: Some(false),
                    primary: Some(false),
                    ..ProfileDisplay::from_display(d, label)
                });
            }
        }
        out.push(p);
    }
    out
}

/// Text for `--dry-run` and the web app's Preview.
pub fn dry_run_lines(
    p: &Profile,
    displays: &[Display],
    backend: &dyn Backend,
    validate: bool,
) -> Vec<String> {
    let mut out = vec![format!(
        "Profile \"{}\"{}",
        p.name,
        if p.partial {
            " (only changes the displays it lists)"
        } else {
            ""
        }
    )];
    match resolve(p, displays) {
        Err(e) => out.push(format!("Would refuse: {e}")),
        Ok(r) => {
            for (want, got) in &r.matched {
                out.push(format!("Matched: {want} -> {got}"));
            }
            for n in &r.notes {
                out.push(format!("Note: {n}"));
            }
            if r.changes.is_empty() {
                out.push("Nothing would change; this setup is already in place.".into());
            } else {
                out.push("Changes:".into());
                out.extend(r.changes.iter().map(|c| format!("  {c}")));
                match backend.describe(&r.targets) {
                    Ok(lines) => {
                        out.push(format!("What the {} backend would do:", backend.name()));
                        out.extend(lines);
                    }
                    Err(e) => out.push(format!("The backend couldn't plan this: {e:#}")),
                }
                if validate {
                    match backend.validate(&r.targets) {
                        Ok(Some(v)) => out.push(v),
                        Ok(None) => {}
                        Err(e) => out.push(format!("Check failed: {e:#}")),
                    }
                }
            }
            out.push(if p.ask_to_keep {
                "Afterwards it asks \"Keep this setup?\" and goes back if nobody answers.".into()
            } else {
                "It doesn't ask to keep it (\"don't ask\" is on for this profile).".into()
            });
            for f in Flow::BOTH {
                if let Some(a) = p.sound().get(f) {
                    out.push(format!("Sound {}: {}", f.word(), a.label()));
                }
            }
            if let Some(r) = p.run.as_ref().filter(|r| r.enabled) {
                out.push(format!("Then starts: {} {}", r.command, r.args));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::fake::{Fake, desk_and_tv};

    fn core_with(fake: &Fake) -> (Core, Arc<Hub>) {
        // Keep test files out of the real config folder. Set once, before
        // any test reads it.
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let dir = std::env::temp_dir().join(format!("roomhop-test-{}", store::new_id("")));
            unsafe { std::env::set_var("ROOMHOP_HOME", &dir) };
        });
        let (tx, _rx) = std::sync::mpsc::channel();
        let hub = Arc::new(Hub {
            view: Mutex::new(View::default()),
            streams: Mutex::new(vec![]),
            notify: Mutex::new(None),
            tx,
            pairing: Arc::new(Mutex::new(Pairing::default())),
            lan: Mutex::new(Default::default()),
            name_url: Mutex::new(None),
        });
        let mut c = Core::new(
            Box::new(fake.clone()),
            None,
            hub.clone(),
            Options {
                demo: true,
                autostart: || false,
                set_autostart: |_| Ok(()),
            },
        );
        c.settings = Settings::default();
        c.profiles = Profiles::default();
        c.history = History::default();
        (c, hub)
    }

    fn setup(c: &mut Core) {
        let ds = desk_and_tv();
        c.handle(Cmd::Setup(Roles3 {
            main: Some(ds[0].key.clone()),
            second: Some(ds[1].key.clone()),
            tv: Some(ds[2].key.clone()),
        }))
        .unwrap();
    }

    #[test]
    fn guesses_roles_like_the_users_desk() {
        let g = guess_roles(&desk_and_tv(), &Roles::default());
        assert_eq!(g.main.unwrap().0, "fake:1");
        assert_eq!(g.second.unwrap().0, "fake:2");
        assert_eq!(g.tv.unwrap().0, "fake:3");
    }

    #[test]
    fn second_monitor_with_4k_vsr_modes_is_not_a_tv() {
        let mut ds = desk_and_tv();
        ds.truncate(2);
        ds[1]
            .modes
            .insert(0, crate::model::Mode::new(3840, 2160, 60.0));
        ds[1].tech = "HDMI".into();
        let g = guess_roles(&ds, &Roles::default());
        assert!(g.tv.is_none());
        assert_eq!(g.second.unwrap().0, "fake:2");
    }

    #[test]
    fn default_profiles_use_closest_modes() {
        let ds = desk_and_tv();
        let roles = Roles {
            main: Some(ds[0].id.clone()),
            second: Some(ds[1].id.clone()),
            tv: Some(ds[2].id.clone()),
        };
        let ps = default_profiles(&ds, &roles);
        assert_eq!(ps.len(), 2);
        assert_eq!(ps[0].displays[0].refresh_mhz, Some(499_910));
        assert_eq!(ps[0].displays[1].refresh_mhz, Some(120_000));
        assert_eq!(
            (ps[0].displays[1].x, ps[0].displays[1].y),
            (Some(0), Some(-1440))
        );
        assert_eq!(ps[1].displays[0].refresh_mhz, Some(119_880));
        assert_eq!(ps[1].displays[0].width, Some(3840));
    }

    #[test]
    fn switch_waits_and_reverts_on_timeout() {
        let fake = Fake::new(desk_and_tv());
        let (mut c, _hub) = core_with(&fake);
        setup(&mut c);
        let r = c.handle(Cmd::Apply("TV".into())).unwrap();
        assert!(r["pending"].as_u64().is_some());
        assert!(!fake.query().unwrap()[0].enabled);
        // Time runs out.
        let p = c
            .safe
            .tick(Instant::now() + Duration::from_secs(60))
            .unwrap();
        c.restore(p.value(), "back");
        let now = fake.query().unwrap();
        assert!(now[0].enabled && now[1].enabled && !now[2].enabled);
        assert_eq!(c.history.entries[0].result, "reverted");
    }

    #[test]
    fn keep_and_undo() {
        let fake = Fake::new(desk_and_tv());
        let (mut c, _hub) = core_with(&fake);
        setup(&mut c);
        let r = c.handle(Cmd::Apply("tv".into())).unwrap();
        let id = r["pending"].as_u64();
        c.handle(Cmd::Confirm(id)).unwrap();
        assert_eq!(c.history.entries[0].result, "kept");
        assert!(c.safe.pending().is_none());
        c.handle(Cmd::Undo).unwrap();
        c.handle(Cmd::Confirm(None)).unwrap();
        let now = fake.query().unwrap();
        assert!(now[0].enabled && !now[2].enabled);
    }

    #[test]
    fn failed_apply_puts_things_back() {
        let fake = Fake::new(desk_and_tv());
        let (mut c, _hub) = core_with(&fake);
        setup(&mut c);
        *fake.fail_next.lock().unwrap() = Some("driver said no".into());
        let e = c.handle(Cmd::Apply("TV".into())).unwrap_err();
        assert!(
            e.contains("driver said no") && e.contains("Nothing was changed"),
            "{e}"
        );
        assert!(c.safe.pending().is_none());
    }

    #[test]
    fn tv_asleep_is_refused_and_panic_restores_desk() {
        let fake = Fake::new(desk_and_tv());
        let (mut c, _hub) = core_with(&fake);
        setup(&mut c);
        fake.set_connected("fake:3", false);
        let e = c.handle(Cmd::Apply("TV".into())).unwrap_err();
        assert!(e.contains("isn't connected or is asleep"), "{e}");
        fake.set_connected("fake:3", true);
        c.handle(Cmd::Apply("TV".into())).unwrap();
        c.handle(Cmd::Panic).unwrap();
        assert!(c.safe.pending().is_none());
        let now = fake.query().unwrap();
        assert!(now[0].enabled && now[0].primary && !now[2].enabled);
    }

    #[test]
    fn adjust_refresh_and_turning_last_display_off() {
        let fake = Fake::new(desk_and_tv());
        let (mut c, _hub) = core_with(&fake);
        setup(&mut c);
        c.handle(Cmd::Adjust(Adjust {
            display: "fake:1".into(),
            refresh_mhz: Some(240_000),
            ..Default::default()
        }))
        .unwrap();
        assert_eq!(fake.query().unwrap()[0].mode.unwrap().refresh_mhz, 240_000);
        c.handle(Cmd::Confirm(None)).unwrap();
        c.handle(Cmd::Adjust(Adjust {
            display: "fake:2".into(),
            enabled: Some(false),
            ..Default::default()
        }))
        .unwrap();
        c.handle(Cmd::Confirm(None)).unwrap();
        let e = c
            .handle(Cmd::Adjust(Adjust {
                display: "fake:1".into(),
                enabled: Some(false),
                ..Default::default()
            }))
            .unwrap_err();
        assert!(e.contains("every screen off"), "{e}");
    }

    #[test]
    fn automation_switches_when_tv_connects() {
        let fake = Fake::new(desk_and_tv());
        fake.set_connected("fake:3", false);
        let (mut c, _hub) = core_with(&fake);
        fake.set_connected("fake:3", true);
        setup(&mut c);
        fake.set_connected("fake:3", false);
        c.refresh();
        let tv = desk_and_tv()[2].id.clone();
        c.settings.rules.push(crate::automation::Rule {
            id: "r".into(),
            display: tv.clone(),
            display_label: "TV".into(),
            event: Event::Connected,
            profile: "tv".into(),
        });
        let t0 = Instant::now() + Duration::from_secs(30);
        let ids = c.connected_ids();
        c.watcher.observe(&ids, t0);
        fake.set_connected("fake:3", true);
        c.refresh();
        let ids = c.connected_ids();
        assert!(
            c.watcher
                .observe(&ids, t0 + Duration::from_secs(1))
                .is_empty()
        );
        let ev = c.watcher.observe(&ids, t0 + Duration::from_secs(6));
        assert_eq!(ev.len(), 1);
        c.on_display_events(&ev);
        assert!(c.safe.pending().is_some());
        assert!(fake.query().unwrap()[2].primary);
    }

    #[test]
    fn state_json_has_what_the_web_app_needs() {
        let fake = Fake::new(desk_and_tv());
        let (mut c, hub) = core_with(&fake);
        setup(&mut c);
        c.handle(Cmd::Apply("TV".into())).unwrap();
        c.publish();
        let s = hub.state_for(false, None);
        assert_eq!(s["profiles"].as_array().unwrap().len(), 2);
        assert!(s["pending"]["remaining_ms"].as_u64().unwrap() > 0);
        assert!(s["settings"].is_null(), "admin fields leak to devices");
        assert_eq!(s["profiles"][0]["displays"][0]["key"], "fake:1");
        let a = hub.state_for(true, None);
        assert_eq!(a["settings"]["revert_seconds"], 15);
        assert_eq!(s["panic_name"], "Desk");
    }

    type Outputs = Arc<Mutex<(Vec<(&'static str, &'static str)>, [String; 2])>>;

    /// Outputs that come and go, like a TV's.
    struct LateAudio(Outputs);

    impl Audio for LateAudio {
        fn list(&self, f: Flow) -> anyhow::Result<Vec<AudioDevice>> {
            let l = self.0.lock().unwrap();
            let all = match f {
                Flow::Output => l.0.clone(),
                Flow::Input => vec![("mic", "Desk mic"), ("pad", "Controller mic")],
            };
            Ok(all
                .iter()
                .map(|(id, name)| AudioDevice {
                    id: id.to_string(),
                    name: name.to_string(),
                })
                .collect())
        }
        fn default_id(&self, f: Flow) -> anyhow::Result<Option<String>> {
            Ok(Some(self.0.lock().unwrap().1[f as usize].clone()))
        }
        fn set_default(&self, f: Flow, id: &str) -> anyhow::Result<()> {
            self.0.lock().unwrap().1[f as usize] = id.into();
            Ok(())
        }
    }

    #[test]
    fn sound_follows_the_tv_and_comes_back() {
        let fake = Fake::new(desk_and_tv());
        let (mut c, _hub) = core_with(&fake);
        setup(&mut c);
        let tv_name = fake.query().unwrap()[2].id.name.clone();
        let tv_out: &'static str = Box::leak(format!("{tv_name} (HDMI audio)").into_boxed_str());
        let dev: Outputs = Arc::new(Mutex::new((
            vec![("phones", "Headphones")],
            ["phones".into(), "mic".into()],
        )));
        c.audio = Some(Box::new(LateAudio(dev.clone())));
        c.read_audio();
        let mut p = c.find_profile("TV").unwrap();
        p.audio = Some(AudioPick {
            id: AudioPick::AUTO.into(),
            name: String::new(),
        });
        // Known by name only, as after a driver reinstall.
        p.audio_in = Some(AudioPick {
            id: "gone".into(),
            name: "Controller mic".into(),
        });
        c.profiles.update(p).unwrap();

        let now = || dev.lock().unwrap().1.clone();
        c.handle(Cmd::Apply("TV".into())).unwrap();
        // The TV's output isn't there yet; the microphone is.
        assert_eq!(now(), ["phones", "pad"]);
        dev.lock().unwrap().0.push(("tvout", tv_out));
        c.step_sound(Instant::now());
        assert_eq!(now(), ["tvout", "pad"]);
        // The OS changes its mind while things settle: put right again.
        dev.lock().unwrap().1[0] = "phones".into();
        c.step_sound(Instant::now());
        assert_eq!(now(), ["tvout", "pad"]);
        assert!(c.sound_job.is_some());
        c.step_sound(Instant::now() + SOUND_SETTLE);
        assert!(c.sound_job.is_none());

        c.handle(Cmd::Confirm(None)).unwrap();
        c.handle(Cmd::Undo).unwrap();
        assert_eq!(now(), ["phones", "mic"]);
        // Not kept: the TV sound is back as well.
        c.handle(Cmd::Revert(None)).unwrap();
        assert_eq!(now(), ["tvout", "pad"]);
    }

    #[test]
    fn missing_sound_device_is_a_note() {
        let fake = Fake::new(desk_and_tv());
        let (mut c, _hub) = core_with(&fake);
        setup(&mut c);
        let dev: Outputs = Arc::new(Mutex::new((
            vec![("phones", "Headphones")],
            ["phones".into(), "mic".into()],
        )));
        c.audio = Some(Box::new(LateAudio(dev.clone())));
        let mut p = c.find_profile("TV").unwrap();
        p.audio = Some(AudioPick {
            id: "x".into(),
            name: "Soundbar".into(),
        });
        c.profiles.update(p).unwrap();
        c.handle(Cmd::Apply("TV".into())).unwrap();
        c.step_sound(Instant::now() + SOUND_GIVE_UP);
        assert!(c.sound_job.is_none());
        let notes = c.last.as_ref().unwrap().notes.join(" ");
        assert!(notes.contains("Soundbar isn't connected"), "{notes}");
        assert_eq!(dev.lock().unwrap().1[0], "phones");
    }

    #[test]
    fn sound_jobs_dont_outlive_their_profile() {
        let fake = Fake::new(desk_and_tv());
        let (mut c, _hub) = core_with(&fake);
        setup(&mut c);
        let dev: Outputs = Arc::new(Mutex::new((
            vec![("phones", "Headphones")],
            ["phones".into(), "mic".into()],
        )));
        c.audio = Some(Box::new(LateAudio(dev.clone())));
        let mut p = c.find_profile("TV").unwrap();
        p.audio = Some(AudioPick {
            id: "tvout".into(),
            name: "TV".into(),
        });
        c.profiles.update(p).unwrap();
        c.handle(Cmd::Apply("TV".into())).unwrap();
        assert!(c.sound_job.is_some());
        // Adjusting the TV meanwhile doesn't lose the sound switch...
        c.handle(Cmd::Adjust(Adjust {
            display: "fake:3".into(),
            rotation: Some(180),
            ..Default::default()
        }))
        .unwrap();
        assert!(c.sound_job.is_some());
        c.handle(Cmd::Confirm(None)).unwrap();
        // ...but another profile does end it.
        c.handle(Cmd::Apply("Desk".into())).unwrap();
        assert!(c.sound_job.is_none());
        c.handle(Cmd::Confirm(None)).unwrap();

        // Undoing a plain display change leaves newer sound choices alone.
        c.handle(Cmd::Adjust(Adjust {
            display: "fake:2".into(),
            rotation: Some(90),
            ..Default::default()
        }))
        .unwrap();
        c.handle(Cmd::Confirm(None)).unwrap();
        dev.lock().unwrap().0.push(("spk", "Speakers"));
        dev.lock().unwrap().1[0] = "spk".into();
        c.handle(Cmd::Undo).unwrap();
        assert_eq!(dev.lock().unwrap().1[0], "spk");
        // And going back restores what was in use, not an old reading.
        c.handle(Cmd::Revert(None)).unwrap();
        assert_eq!(dev.lock().unwrap().1[0], "spk");
    }

    #[test]
    fn adjusting_a_display_that_is_off_says_so() {
        let fake = Fake::new(desk_and_tv());
        let (mut c, _hub) = core_with(&fake);
        setup(&mut c);
        let e = c
            .handle(Cmd::Adjust(Adjust {
                display: "fake:3".into(),
                rotation: Some(90),
                ..Default::default()
            }))
            .unwrap_err();
        assert!(e.contains("is off"), "{e}");
    }

    #[test]
    fn a_new_install_starts_without_profiles() {
        let fake = Fake::new(desk_and_tv());
        let (mut c, _hub) = core_with(&fake);
        c.demo = false;
        setup(&mut c);
        assert!(c.profiles.list.is_empty());
        assert!(c.settings.setup_done && c.settings.roles.tv.is_some());
        // Panic still works with no profile to go to.
        c.handle(Cmd::Panic).unwrap();
    }

    #[test]
    fn port_setting() {
        let fake = Fake::new(desk_and_tv());
        let (mut c, _hub) = core_with(&fake);
        assert_eq!(c.settings.port, brand::DEFAULT_PORT);
        assert!(!c.settings.new_port_each_start);
        assert!(c.handle(Cmd::Settings(json!({"port": 80}))).is_err());
        assert!(c.handle(Cmd::Settings(json!({"port": 70000}))).is_err());
        let r = c.handle(Cmd::Settings(json!({"port": 50123}))).unwrap();
        assert_eq!(r["restart_web"], true);
        assert_eq!(c.settings.port, 50123);
    }

    #[test]
    fn picking_sound_by_hand_wins() {
        let fake = Fake::new(desk_and_tv());
        let (mut c, _hub) = core_with(&fake);
        setup(&mut c);
        let dev: Outputs = Arc::new(Mutex::new((
            vec![("phones", "Headphones"), ("spk", "Speakers")],
            ["phones".into(), "mic".into()],
        )));
        c.audio = Some(Box::new(LateAudio(dev.clone())));
        let mut p = c.find_profile("TV").unwrap();
        p.audio = Some(AudioPick {
            id: "spk".into(),
            name: "Speakers".into(),
        });
        c.profiles.update(p).unwrap();
        c.handle(Cmd::Apply("TV".into())).unwrap();
        assert_eq!(dev.lock().unwrap().1[0], "spk");
        c.handle(Cmd::SetSound(Flow::Output, "phones".into()))
            .unwrap();
        c.step_sound(Instant::now());
        assert_eq!(dev.lock().unwrap().1[0], "phones");
        c.handle(Cmd::SetSound(Flow::Input, "pad".into())).unwrap();
        assert_eq!(dev.lock().unwrap().1[1], "pad");
        assert!(
            c.handle(Cmd::SetSound(Flow::Output, "gone".into()))
                .is_err()
        );
    }

    #[test]
    fn late_pages_get_the_time_that_is_left() {
        let fake = Fake::new(desk_and_tv());
        let (mut c, hub) = core_with(&fake);
        setup(&mut c);
        c.handle(Cmd::Apply("TV".into())).unwrap();
        c.publish();
        std::thread::sleep(Duration::from_millis(60));
        let left = hub.state_for(false, None)["pending"]["remaining_ms"]
            .as_u64()
            .unwrap();
        assert!(left <= 14_950, "{left}");
    }
}
