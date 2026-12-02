//! Everything kept on disk: settings (config.toml), profiles (profiles.json,
//! the same format as an export), paired devices (devices.json) and the last
//! switches (history.json). All in the OS's own config folder.

use crate::automation::{Rule, Startup};
use crate::brand;
use crate::model::{Display, Identity};
use crate::profile::{COLORS, MAX_FAVOURITES, Profile, ProfileDisplay, assign, score};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub fn dirs() -> Option<directories::ProjectDirs> {
    directories::ProjectDirs::from(brand::QUALIFIER, brand::ORG, brand::BIN)
}

/// Portable mode: with a file named `portable.txt` next to the program, the
/// settings live in a folder there instead of the user profile.
fn portable_dir() -> Option<PathBuf> {
    portable_in(std::env::current_exe().ok()?.parent()?)
}

fn portable_in(dir: &Path) -> Option<PathBuf> {
    dir.join("portable.txt")
        .exists()
        .then(|| dir.join(format!("{}-data", brand::BIN)))
}

/// Where everything lives. `ROOMHOP_HOME`-style override for the demo and tests.
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os(format!("{}_HOME", brand::BIN.to_uppercase())) {
        return PathBuf::from(d);
    }
    if let Some(d) = portable_dir() {
        return d;
    }
    dirs()
        .map(|d| d.config_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from(format!(".{}", brand::BIN)))
}

/// "2026-12-02 09:41:24 UTC" from unix seconds.
fn utc(secs: u64) -> String {
    // Days to a date, counting years from March (the "civil from days" way).
    let days = (secs / 86400) as i64 + 719_468;
    let era = days / 146_097;
    let doe = days % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let t = secs % 86400;
    format!(
        "{year}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        t / 3600,
        t / 60 % 60,
        t % 60
    )
}

pub fn log_file() -> PathBuf {
    data_dir().join(format!("{}.log", crate::brand::BIN))
}

/// Adds a line to the log: starts, stops and errors, so a start that fails
/// before there is a tray icon leaves a trace. Starts over past 200 KB.
pub fn log(text: &str) {
    use std::io::Write;
    let path = log_file();
    let _ = std::fs::create_dir_all(data_dir());
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 200_000) {
        let _ = std::fs::remove_file(&path);
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path);
    if let Ok(mut f) = file {
        let _ = writeln!(f, "{} [{}] {text}", utc(unix_now()), std::process::id());
    }
}

/// Write via a temp file so a crash never leaves half a file.
pub fn write_atomic(path: &Path, text: &str) -> Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("couldn't create {}", d.display()))?;
    }
    // A unique temp name, so two saves at once can't trip over each other.
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("{}-{n}.tmp", std::process::id()));
    std::fs::write(&tmp, text).with_context(|| format!("couldn't write {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("couldn't replace {}", path.display()))?;
    Ok(())
}

fn read_text(path: &Path) -> Option<String> {
    let t = std::fs::read_to_string(path).ok()?;
    Some(t.trim_start_matches('\u{feff}').to_string())
}

// ---- settings ----

fn d_revert() -> u32 {
    15
}
fn d_confirm_key() -> String {
    "Ctrl+Alt+Shift+K".into()
}
fn d_panic_key() -> String {
    "Ctrl+Alt+Shift+D".into()
}
fn d_port() -> u16 {
    brand::DEFAULT_PORT
}
fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// Seconds to wait for "keep" before going back.
    #[serde(default = "d_revert")]
    pub revert_seconds: u32,
    /// Keeps a waiting change. Empty = none.
    #[serde(default = "d_confirm_key")]
    pub confirm_hotkey: String,
    /// Always switches to the panic profile (Desk), no questions.
    #[serde(default = "d_panic_key")]
    pub panic_hotkey: String,
    #[serde(default)]
    pub panic_profile: String,
    #[serde(default)]
    pub startup: Startup,
    #[serde(default)]
    pub rules: Vec<Rule>,
    /// Serve the web app on the local network for phones and tablets.
    #[serde(default = "yes")]
    pub phone_enabled: bool,
    /// Port of the web app. Stays the same, so paired devices and bookmarks
    /// keep working.
    #[serde(default = "d_port")]
    pub port: u16,
    /// For the careful: another port at every start instead.
    #[serde(default)]
    pub new_port_each_start: bool,
    /// Pin the LAN address to use. Empty = pick it automatically.
    #[serde(default)]
    pub lan_ip: String,
    /// The profile switched to last (for "restore at startup").
    #[serde(default)]
    pub last_profile: String,
    /// Which display is which, once the user has checked the setup card.
    #[serde(default)]
    pub roles: Roles,
    #[serde(default)]
    pub setup_done: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Roles {
    pub main: Option<Identity>,
    pub second: Option<Identity>,
    pub tv: Option<Identity>,
}

impl Default for Settings {
    fn default() -> Self {
        toml::from_str("").unwrap_or(Settings {
            revert_seconds: 15,
            confirm_hotkey: d_confirm_key(),
            panic_hotkey: d_panic_key(),
            panic_profile: String::new(),
            startup: Startup::default(),
            rules: vec![],
            phone_enabled: true,
            port: d_port(),
            new_port_each_start: false,
            lan_ip: String::new(),
            last_profile: String::new(),
            roles: Roles::default(),
            setup_done: false,
        })
    }
}

impl Settings {
    pub fn path() -> PathBuf {
        data_dir().join("config.toml")
    }

    /// Reads the settings. A broken file is kept aside and defaults are used,
    /// with the reason returned so it can be shown.
    pub fn load() -> (Settings, Option<String>) {
        let path = Settings::path();
        let Some(text) = read_text(&path) else {
            return (Settings::default(), None);
        };
        match toml::from_str::<Settings>(&text) {
            Ok(mut s) => {
                s.revert_seconds = s.revert_seconds.clamp(5, 120);
                (s, None)
            }
            Err(e) => {
                let _ = std::fs::rename(&path, path.with_extension("toml.broken"));
                (
                    Settings::default(),
                    Some(format!(
                        "config.toml couldn't be read ({}); it was renamed to config.toml.broken and defaults are used.",
                        e.message()
                    )),
                )
            }
        }
    }

    pub fn save(&self) -> Result<()> {
        let text = toml::to_string_pretty(self).context("couldn't write the settings")?;
        write_atomic(&Settings::path(), &text)
    }
}

// ---- profiles ----

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ProfileFile {
    #[serde(default = "format_name")]
    pub format: String,
    #[serde(default = "one")]
    pub version: u32,
    #[serde(default)]
    pub profiles: Vec<Profile>,
}

fn format_name() -> String {
    format!("{}-profiles", brand::BIN)
}
fn one() -> u32 {
    1
}

pub fn new_id(prefix: &str) -> String {
    let mut b = [0u8; 6];
    if getrandom::fill(&mut b).is_err() {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        b.copy_from_slice(&t.to_le_bytes()[..6]);
    }
    format!(
        "{prefix}{}",
        b.iter().map(|x| format!("{x:02x}")).collect::<String>()
    )
}

/// The list of profiles, in the order the user put them.
#[derive(Clone, Debug, Default)]
pub struct Profiles {
    pub list: Vec<Profile>,
}

impl Profiles {
    pub fn path() -> PathBuf {
        data_dir().join("profiles.json")
    }

    pub fn load() -> (Profiles, Option<String>) {
        let path = Profiles::path();
        let Some(text) = read_text(&path) else {
            return (Profiles::default(), None);
        };
        match serde_json::from_str::<ProfileFile>(&text) {
            Ok(f) => {
                let mut p = Profiles { list: f.profiles };
                p.tidy();
                (p, None)
            }
            Err(e) => {
                let _ = std::fs::rename(&path, path.with_extension("json.broken"));
                (
                    Profiles::default(),
                    Some(format!(
                        "profiles.json couldn't be read ({e}); it was renamed to profiles.json.broken."
                    )),
                )
            }
        }
    }

    pub fn save(&self) -> Result<()> {
        write_atomic(&Profiles::path(), &self.export())
    }

    pub fn export(&self) -> String {
        let f = ProfileFile {
            format: format_name(),
            version: 1,
            profiles: self.list.clone(),
        };
        serde_json::to_string_pretty(&f).unwrap_or_default()
    }

    pub fn get(&self, id: &str) -> Option<&Profile> {
        self.list.iter().find(|p| p.id == id)
    }

    /// By id, or by name ignoring case (for the command line and hotkeys).
    pub fn find(&self, id_or_name: &str) -> Option<&Profile> {
        self.get(id_or_name).or_else(|| {
            self.list
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(id_or_name.trim()))
        })
    }

    /// Fixes whatever a hand-edited or imported file got wrong.
    fn tidy(&mut self) {
        let mut seen = std::collections::HashSet::new();
        let mut favs = 0;
        for p in &mut self.list {
            if p.id.is_empty() || !seen.insert(p.id.clone()) {
                p.id = new_id("p");
                seen.insert(p.id.clone());
            }
            clean(p);
            if p.favourite {
                favs += 1;
                if favs > MAX_FAVOURITES {
                    p.favourite = false;
                }
            }
        }
    }

    pub fn add(&mut self, mut p: Profile) -> Result<String, String> {
        validate(&p)?;
        if p.favourite && self.favourites() >= MAX_FAVOURITES {
            p.favourite = false;
        }
        if p.id.is_empty() || self.get(&p.id).is_some() {
            p.id = new_id("p");
        }
        clean(&mut p);
        let id = p.id.clone();
        self.list.push(p);
        Ok(id)
    }

    pub fn favourites(&self) -> usize {
        self.list.iter().filter(|p| p.favourite).count()
    }

    /// Replaces a profile with an edited copy (same id).
    pub fn update(&mut self, mut p: Profile) -> Result<(), String> {
        validate(&p)?;
        let favs_elsewhere = self
            .list
            .iter()
            .filter(|o| o.id != p.id && o.favourite)
            .count();
        if p.favourite && favs_elsewhere >= MAX_FAVOURITES {
            return Err(format!(
                "You can pin up to {MAX_FAVOURITES} favourites. Unpin one first."
            ));
        }
        clean(&mut p);
        let slot = self
            .list
            .iter_mut()
            .find(|o| o.id == p.id)
            .ok_or("That profile doesn't exist any more.")?;
        *slot = p;
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> Result<Profile, String> {
        let i = self
            .list
            .iter()
            .position(|p| p.id == id)
            .ok_or("That profile doesn't exist any more.")?;
        Ok(self.list.remove(i))
    }

    /// A copy placed right after the original, never a favourite, no hotkey.
    pub fn duplicate(&mut self, id: &str) -> Result<String, String> {
        let i = self
            .list
            .iter()
            .position(|p| p.id == id)
            .ok_or("That profile doesn't exist any more.")?;
        let mut copy = self.list[i].clone();
        copy.id = new_id("p");
        copy.name = self.unique_name(&format!("{} copy", copy.name));
        copy.favourite = false;
        copy.hotkey.clear();
        let nid = copy.id.clone();
        self.list.insert(i + 1, copy);
        Ok(nid)
    }

    pub fn unique_name(&self, base: &str) -> String {
        let taken = |n: &str| self.list.iter().any(|p| p.name.eq_ignore_ascii_case(n));
        if !taken(base) {
            return base.to_string();
        }
        (2..)
            .map(|i| format!("{base} {i}"))
            .find(|n| !taken(n))
            .unwrap_or_else(|| base.to_string())
    }

    /// Puts profiles in the order of `ids`. Ids not listed keep their
    /// relative order at the end; unknown ids are ignored.
    pub fn reorder(&mut self, ids: &[String]) {
        let mut old = std::mem::take(&mut self.list);
        let mut out = Vec::with_capacity(old.len());
        for id in ids {
            if let Some(i) = old.iter().position(|p| &p.id == id) {
                out.push(old.remove(i));
            }
        }
        out.append(&mut old);
        self.list = out;
    }

    /// Favourites first (in list order), up to the limit.
    #[cfg(test)]
    pub fn favourite_list(&self) -> Vec<&Profile> {
        self.list
            .iter()
            .filter(|p| p.favourite)
            .take(MAX_FAVOURITES)
            .collect()
    }
}

fn validate(p: &Profile) -> Result<(), String> {
    let name = p.name.trim();
    if name.is_empty() {
        return Err("Give the profile a name.".into());
    }
    if name.chars().count() > 40 {
        return Err("Keep the name under 40 characters.".into());
    }
    if p.displays.is_empty() && !p.partial {
        return Err("This profile has no displays in it.".into());
    }
    if !p.partial && !p.displays.iter().any(|d| d.enabled != Some(false)) {
        return Err("At least one display has to stay on.".into());
    }
    Ok(())
}

fn clean(p: &mut Profile) {
    p.name = p.name.trim().to_string();
    let ok_color = p.color.len() == 7
        && p.color.starts_with('#')
        && p.color[1..].chars().all(|c| c.is_ascii_hexdigit());
    if !ok_color {
        p.color = COLORS[0].to_string();
    }
    if !crate::icons::exists(&p.icon) {
        p.icon = "desk".into();
    }
    if let Some(r) = &p.run
        && r.command.trim().is_empty()
    {
        p.run = None;
    }
    p.audio.take_if(|a| a.id.trim().is_empty());
    // "The main display's sound" only exists for outputs.
    p.audio_in
        .take_if(|a| a.id.trim().is_empty() || a.id == crate::profile::AudioPick::AUTO);
}

// ---- import with display remapping ----

/// A display mentioned in an imported file that isn't clearly one of ours.
#[derive(Clone, Debug, Serialize)]
pub struct Unknown {
    /// Reference for the answer ("d0", "d1", ...).
    #[serde(rename = "ref")]
    pub reference: String,
    pub label: String,
    pub id: Identity,
    /// Key of the connected display we think it is.
    pub suggest: Option<String>,
}

/// Every distinct display identity in a profile file, with a label.
fn identities(file: &ProfileFile) -> Vec<(Identity, String)> {
    let mut out: Vec<(Identity, String)> = Vec::new();
    for p in &file.profiles {
        for d in &p.displays {
            if !out.iter().any(|(i, _)| i == &d.id) {
                let label = if d.label.is_empty() {
                    d.id.short()
                } else {
                    d.label.clone()
                };
                out.push((d.id.clone(), label));
            }
        }
    }
    out
}

/// Looks at an import and lists the displays that need a "which one is
/// this?" answer. Displays that are the same model (or same model and
/// serial) as one here are mapped without asking.
pub fn import_check(file: &ProfileFile, current: &[Display]) -> Vec<Unknown> {
    let connected: Vec<&Display> = current.iter().filter(|d| d.connected).collect();
    let have: Vec<Identity> = connected.iter().map(|d| d.id.clone()).collect();
    let ids = identities(file);
    let wants: Vec<Identity> = ids.iter().map(|(i, _)| i.clone()).collect();
    let sure = assign(&wants, &have, 50);
    let loose = assign(&wants, &have, 1);
    let mut out = Vec::new();
    for (n, ((id, label), s)) in ids.iter().zip(&sure).enumerate() {
        if s.is_some() {
            continue;
        }
        // Best guess: a loose match (same name or port), else the display in
        // the same position in the list.
        let suggest = loose[n]
            .or_else(|| (n < connected.len()).then_some(n))
            .map(|j| connected[j].key.clone());
        out.push(Unknown {
            reference: format!("d{n}"),
            label: label.clone(),
            id: id.clone(),
            suggest,
        });
    }
    out
}

/// Adds the profiles from `file`, replacing display identities per `map`
/// (reference -> connected display key, or None to drop that display).
/// Returns how many profiles were added.
pub fn import(
    profiles: &mut Profiles,
    file: &ProfileFile,
    map: &std::collections::HashMap<String, Option<String>>,
    current: &[Display],
) -> Result<usize, String> {
    if file.profiles.is_empty() {
        return Err("That file has no profiles in it.".into());
    }
    let ids = identities(file);
    let have: Vec<Identity> = current
        .iter()
        .filter(|d| d.connected)
        .map(|d| d.id.clone())
        .collect();
    let wants: Vec<Identity> = ids.iter().map(|(i, _)| i.clone()).collect();
    let sure = assign(&wants, &have, 50);
    // Old identity -> new identity (None = drop).
    let mut rename: Vec<(Identity, Option<Identity>)> = Vec::new();
    for (n, (id, _)) in ids.iter().enumerate() {
        let target = match map.get(&format!("d{n}")) {
            Some(Some(key)) => current.iter().find(|d| &d.key == key).map(|d| d.id.clone()),
            Some(None) => None,
            None => match sure[n] {
                Some(_) => Some(id.clone()),
                // Not asked about and not ours: keep it, it may be plugged in later.
                None => Some(id.clone()),
            },
        };
        rename.push((id.clone(), target));
    }
    let mut added = 0;
    for p in &file.profiles {
        let mut p = p.clone();
        p.id = String::new();
        p.hotkey.clear();
        p.displays = p
            .displays
            .into_iter()
            .filter_map(|mut d| {
                let new = rename.iter().find(|(o, _)| o == &d.id)?.1.clone()?;
                d.id = new;
                Some(d)
            })
            .collect();
        // Two imported displays mapped onto the same one: keep the first.
        let mut seen: Vec<Identity> = Vec::new();
        p.displays.retain(|d| {
            if seen.iter().any(|s| score(s, &d.id) >= 90 || s == &d.id) {
                false
            } else {
                seen.push(d.id.clone());
                true
            }
        });
        if profiles
            .list
            .iter()
            .any(|o| o.name.eq_ignore_ascii_case(&p.name))
        {
            p.name = profiles.unique_name(&format!("{} (imported)", p.name));
        }
        if p.favourite && profiles.favourites() >= MAX_FAVOURITES {
            p.favourite = false;
        }
        if profiles.add(p).is_ok() {
            added += 1;
        }
    }
    if added == 0 {
        return Err("None of the profiles could be added (no displays left after mapping).".into());
    }
    Ok(added)
}

// ---- history ----

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: u64,
    /// Unix seconds.
    pub at: u64,
    pub what: String,
    /// "applied", "kept", "reverted", "failed", "undone".
    pub result: String,
    /// The setup before this switch, for "Back to previous setup".
    #[serde(default)]
    pub before: Vec<ProfileDisplay>,
    /// The sound devices before this switch.
    #[serde(default)]
    pub sound: crate::profile::Sound,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct History {
    pub entries: Vec<HistoryEntry>,
}

pub const HISTORY_LEN: usize = 10;

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl History {
    pub fn path() -> PathBuf {
        data_dir().join("history.json")
    }

    pub fn load() -> History {
        read_text(&History::path())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        write_atomic(
            &History::path(),
            &serde_json::to_string_pretty(self).unwrap_or_default(),
        )
    }

    /// Newest first, at most ten.
    pub fn push(&mut self, what: &str, result: &str, before: Vec<ProfileDisplay>) -> u64 {
        let id = self.entries.iter().map(|e| e.id).max().unwrap_or(0) + 1;
        self.entries.insert(
            0,
            HistoryEntry {
                id,
                at: unix_now(),
                what: what.to_string(),
                result: result.to_string(),
                before,
                sound: Default::default(),
            },
        );
        self.entries.truncate(HISTORY_LEN);
        id
    }

    pub fn set_result(&mut self, id: u64, result: &str) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
            e.result = result.to_string();
        }
    }

    /// The setup to go back to: from the newest switch that's still in place.
    pub fn undo_target(&self) -> Option<&HistoryEntry> {
        self.entries
            .iter()
            .find(|e| matches!(e.result.as_str(), "kept" | "applied" | "undone"))
            .filter(|e| !e.before.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::fake::desk_and_tv;
    use crate::profile::tests::{desk, tv};

    fn sample() -> Profiles {
        let ds = desk_and_tv();
        let mut p = Profiles::default();
        for (n, mut pr) in [desk(&ds), tv(&ds)].into_iter().enumerate() {
            pr.favourite = n == 0;
            p.add(pr).unwrap();
        }
        for name in ["144 Hz", "60 Hz", "Movie"] {
            let mut x = Profile::capture(String::new(), name, &ds);
            x.favourite = true;
            p.add(x).unwrap();
        }
        p
    }

    #[test]
    fn portable_folder() {
        let dir = std::env::temp_dir().join(new_id("roomhop-portable-"));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(portable_in(&dir), None);
        std::fs::write(dir.join("portable.txt"), "").unwrap();
        assert_eq!(portable_in(&dir), Some(dir.join("roomhop-data")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn log_times() {
        assert_eq!(utc(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(utc(951_782_400), "2000-02-29 00:00:00 UTC");
        assert_eq!(utc(1_796_204_484), "2026-12-02 09:41:24 UTC");
    }

    #[test]
    fn favourites_capped_at_four() {
        let mut p = sample();
        assert_eq!(p.favourites(), 4);
        let mut extra = Profile::capture(String::new(), "Fifth", &desk_and_tv());
        extra.favourite = true;
        let id = p.add(extra).unwrap();
        assert!(!p.get(&id).unwrap().favourite);
        let mut edited = p.get(&id).unwrap().clone();
        edited.favourite = true;
        assert!(p.update(edited).unwrap_err().contains("up to 4"));
        assert_eq!(p.favourite_list().len(), 4);
    }

    #[test]
    fn reorder_keeps_unlisted_and_ignores_unknown() {
        let mut p = sample();
        let ids: Vec<String> = p.list.iter().map(|x| x.id.clone()).collect();
        p.reorder(&[ids[3].clone(), "nope".into(), ids[0].clone()]);
        let now: Vec<&str> = p.list.iter().map(|x| x.id.as_str()).collect();
        assert_eq!(now, vec![&ids[3], &ids[0], &ids[1], &ids[2], &ids[4]]);
        // Favourites follow the list order.
        assert_eq!(p.favourite_list()[0].id, ids[3]);
    }

    #[test]
    fn duplicate_rename_delete() {
        let mut p = sample();
        let first = p.list[0].id.clone();
        let copy = p.duplicate(&first).unwrap();
        assert_eq!(p.list[1].id, copy);
        assert_eq!(p.list[1].name, "Desk copy");
        assert!(!p.list[1].favourite);
        let copy2 = p.duplicate(&first).unwrap();
        assert_eq!(p.get(&copy2).unwrap().name, "Desk copy 2");
        let mut r = p.get(&copy).unwrap().clone();
        r.name = "  Late night ".into();
        p.update(r).unwrap();
        assert_eq!(p.get(&copy).unwrap().name, "Late night");
        p.remove(&copy).unwrap();
        assert!(p.get(&copy).is_none());
        assert!(p.remove(&copy).is_err());
    }

    #[test]
    fn validation() {
        let mut p = sample();
        let mut bad = p.list[0].clone();
        bad.name = " ".into();
        assert!(p.update(bad).is_err());
        let mut off = p.list[0].clone();
        for d in &mut off.displays {
            d.enabled = Some(false);
        }
        assert!(p.update(off).unwrap_err().contains("stay on"));
        let mut c = p.list[0].clone();
        c.color = "pink".into();
        c.icon = "nonsense".into();
        p.update(c).unwrap();
        assert_eq!(p.list[0].color, COLORS[0]);
        assert_eq!(p.list[0].icon, "desk");
    }

    #[test]
    fn export_import_same_pc_maps_silently() {
        let ds = desk_and_tv();
        let p = sample();
        let file: ProfileFile = serde_json::from_str(&p.export()).unwrap();
        assert!(import_check(&file, &ds).is_empty());
        let mut into = Profiles::default();
        let n = import(&mut into, &file, &Default::default(), &ds).unwrap();
        assert_eq!(n, 5);
        assert_eq!(into.list[1].displays.len(), 1);
    }

    #[test]
    fn import_from_other_pc_asks_and_remaps() {
        let ds = desk_and_tv();
        let p = sample();
        let mut file: ProfileFile = serde_json::from_str(&p.export()).unwrap();
        // On the other PC the TV was an LG.
        for pr in &mut file.profiles {
            for d in &mut pr.displays {
                if d.id.make == "SAM" {
                    d.id = Identity {
                        make: "GSM".into(),
                        product: 0x9999,
                        name: "LG TV".into(),
                        port: "other".into(),
                        serial: String::new(),
                    };
                    d.label = "TV".into();
                }
            }
        }
        let unknown = import_check(&file, &ds);
        assert_eq!(unknown.len(), 1);
        assert_eq!(unknown[0].label, "TV");
        let mut map = std::collections::HashMap::new();
        map.insert(unknown[0].reference.clone(), Some("fake:3".to_string()));
        let mut into = sample();
        let before = into.list.len();
        import(&mut into, &file, &map, &ds).unwrap();
        let tvp = &into.list[before + 1];
        assert_eq!(tvp.name, "TV (imported)");
        assert_eq!(tvp.displays[0].id, ds[2].id);
        // Skipping the TV drops it from the profiles; the TV-only one can't stay.
        map.insert(unknown[0].reference.clone(), None);
        let mut into2 = Profiles::default();
        let n = import(&mut into2, &file, &map, &ds).unwrap();
        assert_eq!(n, 4);
        assert!(into2.list.iter().all(|p| p.name != "TV"));
    }

    #[test]
    fn history_keeps_ten_and_finds_undo() {
        let ds = desk_and_tv();
        let mut h = History::default();
        for i in 0..12 {
            h.push(
                &format!("switch {i}"),
                "kept",
                vec![ProfileDisplay::from_display(&ds[0], "")],
            );
        }
        assert_eq!(h.entries.len(), 10);
        assert_eq!(h.entries[0].what, "switch 11");
        let id = h.push("bad", "failed", vec![]);
        assert_eq!(h.undo_target().unwrap().what, "switch 11");
        h.set_result(id, "reverted");
        assert_eq!(h.entries[0].result, "reverted");
    }

    #[test]
    fn settings_defaults_and_round_trip() {
        let s = Settings::default();
        assert_eq!(s.revert_seconds, 15);
        assert_eq!(s.panic_hotkey, "Ctrl+Alt+Shift+D");
        assert!(s.rules.is_empty());
        let t = toml::to_string_pretty(&s).unwrap();
        let back: Settings = toml::from_str(&t).unwrap();
        assert_eq!(back, s);
    }
}
