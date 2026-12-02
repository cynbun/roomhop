//! Profiles and how they turn into a list of display [`Target`]s.
//!
//! A full profile describes every display: the ones it lists are set up as
//! saved, every other connected display is turned off. A partial profile
//! ("only change these displays") touches only the displays it lists, and
//! only the fields that are set; everything else stays as it is. A "144 Hz"
//! profile is a partial profile with only `refresh_mhz` set.

use crate::model::{Display, Identity, Mode, Target, clean_rotation, closest_mode};
use serde::{Deserialize, Serialize};

/// One display inside a profile. Every field is optional: `None` means
/// "leave as it is".
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProfileDisplay {
    pub id: Identity,
    /// What to call it ("Main monitor", "TV").
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub primary: Option<bool>,
    #[serde(default)]
    pub x: Option<i32>,
    #[serde(default)]
    pub y: Option<i32>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub refresh_mhz: Option<u32>,
    #[serde(default)]
    pub rotation: Option<u16>,
    #[serde(default)]
    pub hdr: Option<bool>,
    #[serde(default)]
    pub scale: Option<u32>,
}

impl ProfileDisplay {
    /// Everything about a display as it is now.
    pub fn from_display(d: &Display, label: &str) -> ProfileDisplay {
        ProfileDisplay {
            id: d.id.clone(),
            label: label.to_string(),
            enabled: Some(d.enabled),
            primary: Some(d.enabled && d.primary),
            x: Some(d.x),
            y: Some(d.y),
            width: d.mode.map(|m| m.width),
            height: d.mode.map(|m| m.height),
            refresh_mhz: d.mode.map(|m| m.refresh_mhz),
            rotation: Some(d.rotation),
            hdr: d.hdr,
            scale: d.scale,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AudioPick {
    /// What the OS calls the device, or `AUTO`.
    pub id: String,
    #[serde(default)]
    pub name: String,
}

impl AudioPick {
    /// Instead of a device: the sound output of the main display.
    pub const AUTO: &str = "auto";

    /// Text for the user.
    pub fn label(&self) -> &str {
        match (self.id.as_str(), self.name.as_str()) {
            (Self::AUTO, _) => "the main display's own sound",
            (id, "") => id,
            (_, name) => name,
        }
    }

    /// The device meant here. The id first; the name as a fallback, since ids
    /// change when a driver is reinstalled or a USB device moves to another
    /// port. `main` is the name of the main display.
    pub fn find<'a>(
        &self,
        devices: &'a [crate::audio::AudioDevice],
        main: Option<&str>,
    ) -> Option<&'a crate::audio::AudioDevice> {
        if self.id == Self::AUTO {
            let main = main
                .map(str::trim)
                .filter(|m| !m.is_empty())?
                .to_lowercase();
            return devices
                .iter()
                .find(|d| d.name.to_lowercase().starts_with(&main));
        }
        devices.iter().find(|d| d.id == self.id).or_else(|| {
            devices
                .iter()
                .find(|d| !self.name.is_empty() && d.name == self.name)
        })
    }
}

/// The sound devices to switch to; None leaves that one alone.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sound {
    #[serde(default)]
    pub output: Option<AudioPick>,
    #[serde(default)]
    pub input: Option<AudioPick>,
}

impl Sound {
    pub fn get(&self, flow: crate::audio::Flow) -> Option<&AudioPick> {
        match flow {
            crate::audio::Flow::Output => self.output.as_ref(),
            crate::audio::Flow::Input => self.input.as_ref(),
        }
    }
}

/// A program to start after switching (Steam Big Picture for the TV, say).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RunAfter {
    pub command: String,
    #[serde(default)]
    pub args: String,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    #[serde(default = "default_icon")]
    pub icon: String,
    #[serde(default = "default_color")]
    pub color: String,
    #[serde(default)]
    pub favourite: bool,
    /// Only touch the listed displays and the fields that are set.
    #[serde(default)]
    pub partial: bool,
    /// Ask "keep this setup?" after switching. Off once the user trusts it.
    #[serde(default = "yes")]
    pub ask_to_keep: bool,
    #[serde(default)]
    pub hotkey: String,
    /// Sound output to switch to.
    #[serde(default)]
    pub audio: Option<AudioPick>,
    /// Sound input (microphone) to switch to.
    #[serde(default)]
    pub audio_in: Option<AudioPick>,
    #[serde(default)]
    pub run: Option<RunAfter>,
    #[serde(default)]
    pub displays: Vec<ProfileDisplay>,
}

fn default_icon() -> String {
    "desk".into()
}

fn default_color() -> String {
    crate::brand::ACCENT.into()
}

/// Colours offered in the editor. Any `#rrggbb` works.
pub const COLORS: [&str; 10] = [
    "#ff6f91", "#ff9e6d", "#ffd36e", "#9be07a", "#5fd4b4", "#7cc4ff", "#8f9dff", "#b48cff",
    "#e58fe0", "#c8c3cf",
];

pub const MAX_FAVOURITES: usize = 4;

impl Profile {
    pub fn new(id: String, name: &str) -> Profile {
        Profile {
            id,
            name: name.to_string(),
            icon: default_icon(),
            color: default_color(),
            favourite: false,
            partial: false,
            ask_to_keep: true,
            hotkey: String::new(),
            audio: None,
            audio_in: None,
            run: None,
            displays: vec![],
        }
    }

    pub fn sound(&self) -> Sound {
        Sound {
            output: self.audio.clone(),
            input: self.audio_in.clone(),
        }
    }

    /// A full profile of the current setup. `labels` gives names for known
    /// displays (by key); others use the display's own label.
    pub fn capture(id: String, name: &str, current: &[Display]) -> Profile {
        let mut p = Profile::new(id, name);
        p.displays = current
            .iter()
            .filter(|d| d.connected)
            .map(|d| ProfileDisplay::from_display(d, &d.label))
            .collect();
        p
    }

    /// Takes the current setup into this profile, keeping its name, colour,
    /// options and display labels. A partial profile keeps its shape: only
    /// the fields it already sets are refreshed.
    pub fn update_from(&mut self, current: &[Display]) {
        let connected: Vec<&Display> = current.iter().filter(|d| d.connected).collect();
        if self.partial {
            let ids: Vec<Identity> = connected.iter().map(|d| d.id.clone()).collect();
            let wants: Vec<Identity> = self.displays.iter().map(|p| p.id.clone()).collect();
            let m = assign(&wants, &ids, MIN_SCORE);
            for (pd, j) in self.displays.iter_mut().zip(m) {
                let Some(j) = j else { continue };
                let now = ProfileDisplay::from_display(connected[j], &pd.label);
                macro_rules! keep_shape {
                    ($($f:ident),*) => {$(if pd.$f.is_some() { pd.$f = now.$f; })*};
                }
                keep_shape!(
                    enabled,
                    primary,
                    x,
                    y,
                    width,
                    height,
                    refresh_mhz,
                    rotation,
                    hdr,
                    scale
                );
            }
            return;
        }
        let old = std::mem::take(&mut self.displays);
        let wants: Vec<Identity> = old.iter().map(|p| p.id.clone()).collect();
        let ids: Vec<Identity> = connected.iter().map(|d| d.id.clone()).collect();
        let m = assign(&ids, &wants, MIN_SCORE);
        self.displays = connected
            .iter()
            .zip(m)
            .map(|(d, j)| {
                let label = j.map(|j| old[j].label.clone()).unwrap_or(d.label.clone());
                ProfileDisplay::from_display(d, &label)
            })
            .collect();
        // Displays that are unplugged right now stay in the profile as they were.
        let m2 = assign(&wants, &ids, MIN_SCORE);
        for (pd, j) in old.into_iter().zip(m2) {
            if j.is_none() {
                self.displays.push(pd);
            }
        }
    }
}

// ---- matching ----

use crate::model::useful_serial;

/// How sure we are that `want` and `have` are the same physical display.
/// 0 = not at all. 30 or more counts as a match.
pub fn score(want: &Identity, have: &Identity) -> u32 {
    let same_model = !want.make.is_empty()
        && want.make == have.make
        && if want.product != 0 || have.product != 0 {
            want.product == have.product
        } else {
            !want.name.is_empty() && want.name == have.name
        };
    let serial = useful_serial(&want.serial) && want.serial == have.serial;
    let port = !want.port.is_empty() && want.port.eq_ignore_ascii_case(&have.port);
    let name = !want.name.is_empty() && want.name.eq_ignore_ascii_case(&have.name);
    match (same_model, serial, port, name) {
        (true, true, true, _) => 100,
        (true, true, false, _) => 90,
        (true, false, true, _) => 80,
        (true, false, false, _) => 50,
        (false, _, true, true) => 40,
        (false, _, false, true) => 30,
        (false, _, true, false) => 10,
        _ => 0,
    }
}

pub const MIN_SCORE: u32 = 30;

/// Pairs each wanted identity with at most one present one, best scores
/// first. Returns, for each `want`, the index into `have`.
pub fn assign(want: &[Identity], have: &[Identity], min: u32) -> Vec<Option<usize>> {
    let mut pairs = Vec::new();
    for (i, w) in want.iter().enumerate() {
        for (j, h) in have.iter().enumerate() {
            let s = score(w, h);
            if s >= min {
                pairs.push((s, i, j));
            }
        }
    }
    pairs.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut out = vec![None; want.len()];
    let mut taken = vec![false; have.len()];
    for (_, i, j) in pairs {
        if out[i].is_none() && !taken[j] {
            out[i] = Some(j);
            taken[j] = true;
        }
    }
    out
}

// ---- resolving ----

#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    /// One per connected display.
    pub targets: Vec<Target>,
    /// Things the user should know (a display missing, a mode not offered).
    pub notes: Vec<String>,
    /// What would change, one line per display. Empty when nothing would.
    pub changes: Vec<String>,
    /// Which profile display went to which connected display: (profile label, display label).
    pub matched: Vec<(String, String)>,
}

fn onoff(b: bool) -> &'static str {
    if b { "on" } else { "off" }
}

/// Works out what every connected display should look like for `p`.
/// Errors (as plain text for the user) when nothing could be shown.
pub fn resolve(p: &Profile, current: &[Display]) -> Result<Resolved, String> {
    let connected: Vec<&Display> = current.iter().filter(|d| d.connected).collect();
    if connected.is_empty() {
        return Err("No displays are connected.".into());
    }
    let mut targets: Vec<Target> = connected.iter().map(|d| Target::from_display(d)).collect();
    let mut notes = Vec::new();
    let mut matched = Vec::new();
    let ids: Vec<Identity> = connected.iter().map(|d| d.id.clone()).collect();
    let wants: Vec<Identity> = p.displays.iter().map(|d| d.id.clone()).collect();
    let m = assign(&wants, &ids, MIN_SCORE);
    let mut used = vec![false; connected.len()];
    let mut missing_on = Vec::new();
    let mut want_primary: Option<usize> = None;
    let mut placed = vec![true; connected.len()];

    for (pd, j) in p.displays.iter().zip(&m) {
        let name = if pd.label.is_empty() {
            pd.id.short()
        } else {
            pd.label.clone()
        };
        let Some(j) = *j else {
            if pd.enabled != Some(false) {
                missing_on.push(name.clone());
            }
            continue;
        };
        used[j] = true;
        matched.push((name.clone(), connected[j].label.clone()));
        let d = connected[j];
        let t = &mut targets[j];
        let was_on = t.enabled;
        if let Some(on) = pd.enabled {
            t.enabled = on;
        }
        if t.enabled && !was_on && (pd.x.is_none() || pd.y.is_none()) {
            placed[j] = false;
        }
        if let Some(x) = pd.x {
            t.x = x;
        }
        if let Some(y) = pd.y {
            t.y = y;
        }
        if let Some(r) = pd.rotation {
            t.rotation = clean_rotation(r);
        }
        if pd.width.is_some() || pd.height.is_some() || pd.refresh_mhz.is_some() {
            let cur = d.mode.or(d.preferred).unwrap_or(Mode {
                width: 1920,
                height: 1080,
                refresh_mhz: 60000,
            });
            let w = pd.width.unwrap_or(cur.width);
            let h = pd.height.unwrap_or(cur.height);
            let r = pd.refresh_mhz.unwrap_or(cur.refresh_mhz);
            // Windows only lists modes for displays that are on; for one
            // that's off we know at most its preferred mode, so ask for what
            // the profile wants and let the backend find the timing.
            let modes_unknown = d.modes.len() <= 1 && !d.enabled;
            t.mode = if d.modes.is_empty() || modes_unknown {
                Some(Mode {
                    width: w,
                    height: h,
                    refresh_mhz: r,
                })
            } else {
                match closest_mode(&d.modes, w, h, r) {
                    Some(found) => {
                        if (found.refresh_mhz as i64 - r as i64).abs() >= 1500 {
                            notes.push(format!(
                                "{} has no {} Hz at {w}x{h}; using {} Hz.",
                                name,
                                crate::model::hz_label(r),
                                found.hz_label()
                            ));
                        }
                        Some(found)
                    }
                    None => {
                        notes.push(format!(
                            "{} doesn't offer {w}x{h}; it stays at its current resolution.",
                            name
                        ));
                        t.mode
                    }
                }
            };
        }
        if let Some(h) = pd.hdr {
            if d.hdr.is_some() {
                t.hdr = Some(h);
            } else if h {
                notes.push(format!("{name} can't do HDR here."));
            }
        }
        if let Some(s) = pd.scale {
            if d.scales.is_empty() || d.scales.contains(&s) {
                t.scale = Some(s);
            } else {
                notes.push(format!("{name} doesn't offer {s}% scaling."));
            }
        }
        if pd.primary == Some(true) && t.enabled {
            want_primary = Some(j);
        }
    }

    if !p.partial {
        for (j, t) in targets.iter_mut().enumerate() {
            if !used[j] {
                t.enabled = false;
            }
        }
    }
    for (j, t) in targets.iter_mut().enumerate() {
        if !t.enabled {
            t.primary = false;
            placed[j] = true;
        }
    }

    if !targets.iter().any(|t| t.enabled) {
        return Err(if missing_on.is_empty() {
            "That would turn every screen off, so nothing was changed.".into()
        } else {
            format!(
                "{} isn't connected or is asleep, and nothing else would stay on. Nothing was changed.",
                missing_on.join(" and ")
            )
        });
    }
    for name in &missing_on {
        notes.push(format!("{name} isn't connected or is asleep; skipped it."));
    }

    // Exactly one primary among the displays that are on.
    let primary = match want_primary {
        Some(j) => j,
        None => match targets.iter().position(|t| t.enabled && t.primary) {
            Some(j) => j,
            None => {
                let j = (0..targets.len())
                    .filter(|&j| targets[j].enabled)
                    .min_by_key(|&j| (targets[j].x, targets[j].y))
                    .unwrap_or(0);
                if !p.partial || current.iter().any(|d| d.enabled && d.primary) {
                    notes.push(format!("{} is the main display now.", targets[j].label));
                }
                j
            }
        },
    };
    for (j, t) in targets.iter_mut().enumerate() {
        t.primary = j == primary;
    }

    if p.partial {
        let moved: Vec<bool> = (0..targets.len())
            .map(|j| {
                p.displays
                    .iter()
                    .zip(&m)
                    .any(|(pd, k)| *k == Some(j) && (pd.x.is_some() || pd.y.is_some()))
            })
            .collect();
        keep_sides(&connected, &mut targets, &moved);
    }

    // Displays switched on without a saved position go to the right.
    for j in 0..targets.len() {
        if placed[j] {
            continue;
        }
        let right = targets
            .iter()
            .enumerate()
            .filter(|(k, t)| *k != j && t.enabled && placed[*k])
            .map(|(_, t)| t.x + t.size().0 as i32)
            .max()
            .unwrap_or(0);
        targets[j].x = right;
        targets[j].y = 0;
        placed[j] = true;
    }

    arrange(&mut targets, primary);

    let changes = describe_changes(&connected, &targets);
    Ok(Resolved {
        targets,
        notes,
        changes,
        matched,
    })
}

/// When a display turns or changes size, the others keep their side: a
/// monitor above the main one stays above it, and rows and columns stay
/// attached. Works outward from the main display, placing each display
/// against the one it touched before. `moved` marks displays that were given
/// a position.
fn keep_sides(current: &[&Display], targets: &mut [Target], moved: &[bool]) {
    let Some(anchor) = current.iter().position(|d| d.enabled && d.primary) else {
        return;
    };
    // (x, y, width, height)
    let rect = |t: &Target| (t.x, t.y, t.size().0 as i32, t.size().1 as i32);
    let old: Vec<_> = current
        .iter()
        .map(|d| rect(&Target::from_display(d)))
        .collect();
    let on = |j: usize, targets: &[Target]| current[j].enabled && targets[j].enabled;
    let resized = (0..targets.len()).any(|j| {
        let n = rect(&targets[j]);
        on(j, targets) && (n.2, n.3) != (old[j].2, old[j].3)
    });
    if !resized {
        return;
    }
    // Where `len` goes next to a parent, along the edge they share: the same
    // offset, pulled in if they'd no longer touch.
    let along = |offset: i32, len: i32, parent: i32| offset.clamp(1 - len, parent - 1);
    let mut seen = vec![false; targets.len()];
    seen[anchor] = true;
    let mut queue = std::collections::VecDeque::from([anchor]);
    while let Some(k) = queue.pop_front() {
        let (ox, oy, ow, oh) = old[k];
        let (nx, ny, nw, nh) = rect(&targets[k]);
        for j in 0..targets.len() {
            if seen[j] || !on(j, targets) {
                continue;
            }
            let (x, y, w, h) = old[j];
            let (_, _, w2, h2) = rect(&targets[j]);
            let same_row = y < oy + oh && oy < y + h;
            let same_column = x < ox + ow && ox < x + w;
            let place = if same_row && x + w == ox {
                (nx - w2, ny + along(y - oy, h2, nh))
            } else if same_row && x == ox + ow {
                (nx + nw, ny + along(y - oy, h2, nh))
            } else if same_column && y + h == oy {
                (nx + along(x - ox, w2, nw), ny - h2)
            } else if same_column && y == oy + oh {
                (nx + along(x - ox, w2, nw), ny + nh)
            } else {
                continue;
            };
            if !moved[j] {
                (targets[j].x, targets[j].y) = place;
            }
            seen[j] = true;
            queue.push_back(j);
        }
    }
}

/// How the screens of a new profile sit, seen from the main one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    /// Where they are now.
    #[default]
    Now,
    Right,
    Left,
    Above,
    Below,
}

/// What "New profile" asks for: which screens are on and how they sit.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Plan {
    /// Keys of the displays that are on. The others go off.
    pub on: Vec<String>,
    /// Key of the main one; the first of `on` when missing.
    #[serde(default)]
    pub main: Option<String>,
    #[serde(default)]
    pub layout: Layout,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub color: String,
}

/// Builds a full profile from a plan. `known` are the profiles so far: a
/// display that's off now gets the mode it has in one of those (Windows tells
/// little about a display that's off).
pub fn plan(
    name: &str,
    plan: &Plan,
    current: &[Display],
    known: &[Profile],
) -> Result<Profile, String> {
    let mut p = Profile::capture(String::new(), name, current);
    let mut order: Vec<usize> = Vec::new();
    for (i, d) in current.iter().filter(|d| d.connected).enumerate() {
        let e = &mut p.displays[i];
        e.enabled = Some(plan.on.contains(&d.key));
        e.primary = Some(false);
        if e.enabled == Some(false) {
            continue;
        }
        if !d.enabled {
            let saved = known.iter().flat_map(|q| &q.displays).find(|q| {
                q.enabled == Some(true)
                    && q.width.is_some()
                    && q.height.is_some()
                    && score(&q.id, &d.id) >= 50
            });
            if let Some(q) = saved {
                (e.width, e.height, e.refresh_mhz) = (q.width, q.height, q.refresh_mhz);
                (e.rotation, e.hdr, e.scale) = (q.rotation, q.hdr, q.scale);
            } else if let Some(m) = d.preferred {
                (e.width, e.height) = (Some(m.width), Some(m.height));
                e.refresh_mhz = Some(m.refresh_mhz);
            }
            // No place of its own yet: next to the others.
            (e.x, e.y) = (None, None);
        }
        if plan.main.as_ref() == Some(&d.key) {
            order.insert(0, i);
        } else {
            order.push(i);
        }
    }
    let Some(&main) = order.first() else {
        return Err("Pick at least one screen that stays on.".into());
    };
    p.displays[main].primary = Some(true);
    if plan.layout != Layout::Now || order.len() == 1 {
        let size = |e: &ProfileDisplay| {
            let (w, h) = (e.width.unwrap_or(1920), e.height.unwrap_or(1080));
            let turned = matches!(e.rotation, Some(90 | 270));
            let (w, h) = if turned { (h, w) } else { (w, h) };
            (w as i32, h as i32)
        };
        let (mut x, mut y) = (0, 0);
        let (mut prev_w, mut prev_h) = (0, 0);
        for (n, &i) in order.iter().enumerate() {
            let (w, h) = size(&p.displays[i]);
            if n > 0 {
                match plan.layout {
                    Layout::Right | Layout::Now => x += prev_w,
                    Layout::Left => x -= w,
                    Layout::Above => y -= h,
                    Layout::Below => y += prev_h,
                }
            }
            (p.displays[i].x, p.displays[i].y) = (Some(x), Some(y));
            (prev_w, prev_h) = (w, h);
        }
    }
    if !plan.icon.is_empty() {
        p.icon = plan.icon.clone();
    }
    if !plan.color.is_empty() {
        p.color = plan.color.clone();
    }
    Ok(p)
}

/// Puts the primary display at 0,0 (Windows needs that) and nudges any
/// display that overlaps another to the right.
pub fn arrange(targets: &mut [Target], primary: usize) {
    let (px, py) = (targets[primary].x, targets[primary].y);
    for t in targets.iter_mut().filter(|t| t.enabled) {
        t.x -= px;
        t.y -= py;
    }
    let mut order: Vec<usize> = (0..targets.len()).filter(|&j| targets[j].enabled).collect();
    // The primary keeps its spot; the rest settle around it.
    order.sort_by_key(|&j| (j != primary, targets[j].x, targets[j].y));
    let mut done: Vec<usize> = Vec::new();
    for j in order {
        for _ in 0..16 {
            let (w, h) = targets[j].size();
            let (x, y) = (targets[j].x, targets[j].y);
            let hit = done.iter().find(|&&k| {
                let (kw, kh) = targets[k].size();
                let (kx, ky) = (targets[k].x, targets[k].y);
                x < kx + kw as i32 && kx < x + w as i32 && y < ky + kh as i32 && ky < y + h as i32
            });
            match hit {
                Some(&k) => targets[j].x = targets[k].x + targets[k].size().0 as i32,
                None => break,
            }
        }
        done.push(j);
    }
}

fn same_mode(a: Option<Mode>, b: Option<Mode>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            a.same_size(&b) && (a.refresh_mhz as i64 - b.refresh_mhz as i64).abs() < 500
        }
        (None, None) => true,
        _ => false,
    }
}

fn describe_changes(current: &[&Display], targets: &[Target]) -> Vec<String> {
    let mut out = Vec::new();
    for (d, t) in current.iter().zip(targets) {
        let mut parts = Vec::new();
        if d.enabled != t.enabled {
            parts.push(format!("turn {}", onoff(t.enabled)));
        }
        if t.enabled {
            if (!d.enabled || !same_mode(d.mode, t.mode))
                && let Some(m) = t.mode
            {
                parts.push(m.to_string());
            }
            if !d.enabled || (d.x, d.y) != (t.x, t.y) {
                parts.push(format!("at {},{}", t.x, t.y));
            }
            if t.primary && (!d.primary || !d.enabled) {
                parts.push("make it the main display".into());
            }
            if t.rotation != d.rotation {
                parts.push(format!("rotate to {}°", t.rotation));
            }
            if t.hdr.is_some() && t.hdr != d.hdr {
                parts.push(format!("HDR {}", onoff(t.hdr == Some(true))));
            }
            if t.scale.is_some() && t.scale != d.scale {
                parts.push(format!("scaling {}%", t.scale.unwrap_or(100)));
            }
        }
        if !parts.is_empty() {
            out.push(format!("{}: {}", t.label, parts.join(", ")));
        }
    }
    out
}

/// True when applying `p` would change nothing.
pub fn is_active(p: &Profile, current: &[Display]) -> bool {
    if p.displays.is_empty() {
        return false;
    }
    // Every display the profile wants on has to be here and on. (Without
    // this, a "144 Hz" profile would count as active while its display is off.)
    let connected: Vec<&Display> = current.iter().filter(|d| d.connected).collect();
    let ids: Vec<Identity> = connected.iter().map(|d| d.id.clone()).collect();
    let wants: Vec<Identity> = p.displays.iter().map(|d| d.id.clone()).collect();
    let m = assign(&wants, &ids, MIN_SCORE);
    for (pd, j) in p.displays.iter().zip(&m) {
        if pd.enabled == Some(false) {
            continue;
        }
        match j {
            Some(j) if connected[*j].enabled => {}
            _ => return false,
        }
    }
    resolve(p, current).is_ok_and(|r| r.changes.is_empty())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::backend::fake::desk_and_tv;

    pub fn desk(displays: &[Display]) -> Profile {
        let mut p = Profile::new("desk".into(), "Desk");
        p.displays = vec![
            ProfileDisplay {
                label: "Main monitor".into(),
                ..ProfileDisplay::from_display(&displays[0], "")
            },
            ProfileDisplay {
                label: "Second monitor".into(),
                refresh_mhz: Some(120_000),
                ..ProfileDisplay::from_display(&displays[1], "")
            },
            ProfileDisplay {
                label: "TV".into(),
                enabled: Some(false),
                primary: Some(false),
                ..ProfileDisplay::from_display(&displays[2], "")
            },
        ];
        p
    }

    pub fn tv(displays: &[Display]) -> Profile {
        let mut p = Profile::new("tv".into(), "TV");
        p.displays = vec![ProfileDisplay {
            label: "TV".into(),
            enabled: Some(true),
            primary: Some(true),
            x: Some(0),
            y: Some(0),
            width: Some(3840),
            height: Some(2160),
            refresh_mhz: Some(120_000),
            ..ProfileDisplay::from_display(&displays[2], "")
        }];
        p
    }

    /// Turns one display of a desk whose second monitor sits at `pos`.
    fn turned(pos: (i32, i32), which: usize, rotation: u16) -> Vec<Target> {
        let mut ds = desk_and_tv();
        for d in ds.iter_mut().take(2) {
            d.mode = Some(Mode::new(2560, 1440, 60.0));
        }
        (ds[1].x, ds[1].y) = pos;
        let mut p = Profile::new("adjust".into(), "adjust");
        p.partial = true;
        p.displays = vec![ProfileDisplay {
            id: ds[which].id.clone(),
            rotation: Some(rotation),
            ..Default::default()
        }];
        resolve(&p, &ds).unwrap().targets
    }

    #[test]
    fn turning_keeps_the_side() {
        let at = |t: &Target| (t.x, t.y);
        // Above: turned to portrait it grows upwards.
        assert_eq!(at(&turned((0, -1440), 1, 90)[1]), (0, -2560));
        assert_eq!(at(&turned((0, -1440), 1, 180)[1]), (0, -1440));
        // Left of the main display: it gets narrower and stays attached.
        assert_eq!(at(&turned((-2560, 0), 1, 270)[1]), (-1440, 0));
        // Right and below: the main display turns, the neighbour follows.
        assert_eq!(at(&turned((2560, 0), 0, 90)[1]), (1440, 0));
        assert_eq!(at(&turned((0, 1440), 0, 90)[1]), (0, 2560));
    }

    #[test]
    fn new_profile_from_a_plan() {
        let ds = desk_and_tv();
        let key = |i: usize| ds[i].key.clone();
        let mut want = Plan {
            on: vec![key(0), key(1)],
            main: Some(key(1)),
            layout: Layout::Above,
            icon: "stacked".into(),
            ..Default::default()
        };
        let p = plan("Stack", &want, &ds, &[]).unwrap();
        assert_eq!(p.icon, "stacked");
        assert_eq!(p.displays[2].enabled, Some(false));
        assert_eq!(p.displays[1].primary, Some(true));
        let r = resolve(&p, &ds).unwrap();
        assert_eq!((r.targets[1].x, r.targets[1].y), (0, 0));
        let (_, h) = r.targets[0].size();
        assert_eq!((r.targets[0].x, r.targets[0].y), (0, -(h as i32)));

        // The TV is off: its mode comes from the TV profile.
        want.on = vec![key(2)];
        want.main = None;
        let p = plan("Bedroom", &want, &ds, &[tv(&ds)]).unwrap();
        assert_eq!(p.displays[2].refresh_mhz, Some(120_000));
        assert_eq!((p.displays[2].x, p.displays[2].y), (Some(0), Some(0)));
        assert!(resolve(&p, &ds).is_ok());

        // Desk as it is, TV joining.
        want.on = vec![key(0), key(1), key(2)];
        want.main = Some(key(0));
        want.layout = Layout::Now;
        let p = plan("All", &want, &ds, &[tv(&ds)]).unwrap();
        let r = resolve(&p, &ds).unwrap();
        assert!(r.targets.iter().all(|t| t.enabled));
        assert_eq!((r.targets[1].x, r.targets[1].y), (ds[1].x, ds[1].y));

        want.on.clear();
        assert!(plan("None", &want, &ds, &[]).is_err());
    }

    /// Three displays, all 2560x1440 panels, at the given places.
    fn three(at: [(i32, i32, u16); 3]) -> Vec<Display> {
        let mut ds = desk_and_tv();
        for (d, (x, y, rotation)) in ds.iter_mut().zip(at) {
            d.enabled = true;
            d.mode = Some(Mode::new(2560, 1440, 60.0));
            (d.x, d.y, d.rotation) = (x, y, rotation);
        }
        ds
    }

    fn turn(ds: &[Display], which: usize, rotation: u16) -> Vec<(i32, i32)> {
        let mut p = Profile::new("adjust".into(), "adjust");
        p.partial = true;
        p.displays = vec![ProfileDisplay {
            id: ds[which].id.clone(),
            rotation: Some(rotation),
            ..Default::default()
        }];
        let r = resolve(&p, ds).unwrap();
        r.targets.iter().map(|t| (t.x, t.y)).collect()
    }

    #[test]
    fn turning_one_of_three_keeps_them_attached() {
        // A row to the right.
        let ds = three([(0, 0, 0), (2560, 0, 0), (5120, 0, 0)]);
        assert_eq!(turn(&ds, 1, 90), [(0, 0), (2560, 0), (4000, 0)]);
        // A row to the left, the middle one in portrait.
        let ds = three([(0, 0, 0), (-1440, 0, 90), (-4000, 0, 0)]);
        assert_eq!(turn(&ds, 1, 0), [(0, 0), (-2560, 0), (-5120, 0)]);
        // One above and one to the right: the right one doesn't move.
        let ds = three([(0, 0, 0), (0, -1440, 0), (2560, -700, 0)]);
        assert_eq!(turn(&ds, 1, 90), [(0, 0), (0, -2560), (2560, -700)]);
    }

    #[test]
    fn tv_profile_turns_desk_off() {
        let ds = desk_and_tv();
        let r = resolve(&tv(&ds), &ds).unwrap();
        let on: Vec<&Target> = r.targets.iter().filter(|t| t.enabled).collect();
        assert_eq!(on.len(), 1);
        assert_eq!(on[0].key, "fake:3");
        assert!(on[0].primary);
        assert_eq!((on[0].x, on[0].y), (0, 0));
        // 120 Hz asked, 119.88 is what the TV has.
        assert_eq!(on[0].mode, Some(Mode::new(3840, 2160, 119.88)));
        assert!(r.notes.is_empty(), "{:?}", r.notes);
        assert_eq!(r.changes.len(), 3, "{:?}", r.changes);
    }

    #[test]
    fn off_tv_without_mode_list_gets_the_asked_mode() {
        // What Windows reports for a TV that's plugged in but off: no mode
        // list, only its preferred mode.
        let mut ds = desk_and_tv();
        ds[2].modes = vec![Mode::new(3840, 2160, 60.0)];
        ds[2].mode = None;
        let r = resolve(&tv(&ds), &ds).unwrap();
        assert_eq!(r.targets[2].mode, Some(Mode::new(3840, 2160, 120.0)));
        assert!(r.notes.is_empty(), "{:?}", r.notes);
    }

    #[test]
    fn refuses_when_tv_is_missing() {
        let mut ds = desk_and_tv();
        ds[2].connected = false;
        let err = resolve(&tv(&ds), &ds).unwrap_err();
        assert!(err.contains("TV isn't connected"), "{err}");
    }

    #[test]
    fn refuses_all_off() {
        let ds = desk_and_tv();
        let mut p = desk(&ds);
        for d in &mut p.displays {
            d.enabled = Some(false);
        }
        let err = resolve(&p, &ds).unwrap_err();
        assert!(err.contains("every screen off"), "{err}");
    }

    #[test]
    fn active_detection_follows_switches() {
        let mut ds = desk_and_tv();
        assert!(is_active(&desk(&ds), &ds));
        assert!(!is_active(&tv(&ds), &ds));
        let r = resolve(&tv(&ds), &ds).unwrap();
        for (d, t) in ds.iter_mut().zip(&r.targets) {
            d.enabled = t.enabled;
            d.mode = t.mode;
            d.x = t.x;
            d.y = t.y;
            d.primary = t.primary;
        }
        assert!(
            is_active(&tv(&ds), &ds),
            "{:?}",
            resolve(&tv(&ds), &ds).unwrap().changes
        );
        assert!(!is_active(&desk(&ds), &ds));
    }

    #[test]
    fn partial_refresh_only() {
        let ds = desk_and_tv();
        let mut p = Profile::new("hz".into(), "144 Hz");
        p.partial = true;
        p.displays = vec![ProfileDisplay {
            id: ds[0].id.clone(),
            label: "Main".into(),
            refresh_mhz: Some(144_000),
            ..Default::default()
        }];
        let r = resolve(&p, &ds).unwrap();
        // Main goes to 144 Hz at the same size; second untouched; TV stays off.
        assert_eq!(r.targets[0].mode, Some(Mode::new(2560, 1440, 144.0)));
        assert_eq!(r.targets[1], Target::from_display(&ds[1]));
        assert!(!r.targets[2].enabled);
        assert_eq!(r.changes.len(), 1, "{:?}", r.changes);
        // Not "active" while its display is off, even though nothing would change.
        let mut off = ds.clone();
        off[0].enabled = false;
        p.displays[0].refresh_mhz = Some(499_910);
        assert!(!is_active(&p, &off));
        assert!(is_active(&p, &ds));
    }

    #[test]
    fn partial_turn_on_places_to_the_right() {
        let ds = desk_and_tv();
        let mut p = Profile::new("x".into(), "TV too");
        p.partial = true;
        p.displays = vec![ProfileDisplay {
            id: ds[2].id.clone(),
            enabled: Some(true),
            ..Default::default()
        }];
        let r = resolve(&p, &ds).unwrap();
        let tv = &r.targets[2];
        assert!(tv.enabled && !tv.primary);
        assert_eq!((tv.x, tv.y), (2560, 0));
        assert!(r.targets[0].primary);
    }

    #[test]
    fn overlapping_displays_get_moved() {
        let ds = desk_and_tv();
        let mut p = desk(&ds);
        // TV on as well, saved at the main monitor's spot.
        p.displays[2].enabled = Some(true);
        p.displays[2].x = Some(0);
        p.displays[2].y = Some(0);
        let r = resolve(&p, &ds).unwrap();
        assert_eq!((r.targets[2].x, r.targets[2].y), (2560, 0));
    }

    #[test]
    fn primary_moves_to_origin() {
        let ds = desk_and_tv();
        let mut p = desk(&ds);
        p.displays[0].primary = Some(false);
        p.displays[1].primary = Some(true);
        let r = resolve(&p, &ds).unwrap();
        assert!(r.targets[1].primary);
        assert_eq!((r.targets[1].x, r.targets[1].y), (0, 0));
        assert_eq!((r.targets[0].x, r.targets[0].y), (0, 1440));
    }

    #[test]
    fn identical_models_told_apart_by_port() {
        let mut a = desk_and_tv()[0].id.clone();
        a.serial = "16843009".into(); // MSI's dummy serial on both
        let mut b = a.clone();
        a.port = "UID1001".into();
        b.port = "UID1002".into();
        let m = assign(&[b.clone(), a.clone()], &[a, b], MIN_SCORE);
        assert_eq!(m, vec![Some(1), Some(0)]);
    }

    #[test]
    fn serial_beats_port_when_cables_swap() {
        let mut a = desk_and_tv()[1].id.clone();
        let mut b = a.clone();
        a.serial = "AAA111".into();
        b.serial = "BBB222".into();
        a.port = "p1".into();
        b.port = "p2".into();
        let mut a_now = a.clone();
        a_now.port = "p2".into();
        let mut b_now = b.clone();
        b_now.port = "p1".into();
        let m = assign(&[a, b], &[b_now, a_now], MIN_SCORE);
        assert_eq!(m, vec![Some(1), Some(0)]);
    }

    #[test]
    fn update_from_current_keeps_labels_and_partial_shape() {
        let mut ds = desk_and_tv();
        let mut p = desk(&ds);
        ds[1].mode = Some(Mode::new(2560, 1440, 144.0));
        p.update_from(&ds);
        assert_eq!(p.displays[1].label, "Second monitor");
        assert_eq!(p.displays[1].refresh_mhz, Some(144_000));

        let mut part = Profile::new("hz".into(), "Hz");
        part.partial = true;
        part.displays = vec![ProfileDisplay {
            id: ds[0].id.clone(),
            refresh_mhz: Some(1),
            ..Default::default()
        }];
        part.update_from(&ds);
        assert_eq!(part.displays[0].refresh_mhz, Some(499_910));
        assert_eq!(part.displays[0].width, None);
    }

    #[test]
    fn missing_mode_is_noted() {
        let ds = desk_and_tv();
        let mut p = desk(&ds);
        p.displays[0].width = Some(5120);
        let r = resolve(&p, &ds).unwrap();
        assert!(
            r.notes.iter().any(|n| n.contains("5120x1440")),
            "{:?}",
            r.notes
        );
        assert_eq!(r.targets[0].mode, ds[0].mode);
    }
}
