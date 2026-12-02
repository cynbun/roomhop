//! A pretend set of displays kept in memory. Used by the unit tests and by
//! `roomhop demo`, so the whole app (tray, web app, safe apply) can be tried
//! without touching the real screens.

use super::{Backend, Snapshot};
use crate::model::{Display, Identity, Mode, Target};
use anyhow::{Result, bail};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct Fake {
    pub state: Arc<Mutex<Vec<Display>>>,
    /// Every apply/restore/rescue call, for tests to look at.
    pub log: Arc<Mutex<Vec<String>>>,
    /// When set, the next apply fails with this message.
    pub fail_next: Arc<Mutex<Option<String>>>,
}

fn modes(list: &[(u32, u32, f64)]) -> Vec<Mode> {
    list.iter().map(|&(w, h, hz)| Mode::new(w, h, hz)).collect()
}

/// A desk with two 1440p monitors (500 Hz main, 120 Hz second) and a 4K TV
/// in the living room, like the setup this tool was made for.
pub fn desk_and_tv() -> Vec<Display> {
    let main = Display {
        key: "fake:1".into(),
        id: Identity {
            make: "AUS".into(),
            product: 0x27f1,
            serial: "R9LMQS046789".into(),
            name: "ROG PG27AQDP".into(),
            port: "fake-dp-1".into(),
        },
        label: "ROG PG27AQDP".into(),
        connected: true,
        enabled: true,
        primary: true,
        x: 0,
        y: 0,
        mode: Some(Mode::new(2560, 1440, 499.91)),
        rotation: 0,
        hdr: Some(false),
        scale: Some(100),
        scales: vec![100, 125, 150, 175],
        modes: modes(&[
            (2560, 1440, 499.91),
            (2560, 1440, 360.0),
            (2560, 1440, 240.0),
            (2560, 1440, 144.0),
            (2560, 1440, 120.0),
            (2560, 1440, 60.0),
            (1920, 1080, 499.91),
            (1920, 1080, 240.0),
            (1920, 1080, 60.0),
        ]),
        preferred: Some(Mode::new(2560, 1440, 499.91)),
        tech: "DisplayPort".into(),
    };
    let second = Display {
        key: "fake:2".into(),
        id: Identity {
            make: "GSM".into(),
            product: 0x5b7f,
            serial: "309NTAB1C234".into(),
            name: "LG ULTRAGEAR".into(),
            port: "fake-dp-2".into(),
        },
        label: "LG ULTRAGEAR".into(),
        connected: true,
        enabled: true,
        primary: false,
        x: 0,
        y: -1440,
        mode: Some(Mode::new(2560, 1440, 120.0)),
        rotation: 0,
        hdr: None,
        scale: Some(100),
        scales: vec![100, 125, 150, 175],
        modes: modes(&[
            (2560, 1440, 165.0),
            (2560, 1440, 144.0),
            (2560, 1440, 120.0),
            (2560, 1440, 60.0),
            (1920, 1080, 120.0),
            (1920, 1080, 60.0),
        ]),
        preferred: Some(Mode::new(2560, 1440, 165.0)),
        tech: "DisplayPort".into(),
    };
    let tv = Display {
        key: "fake:3".into(),
        id: Identity {
            make: "SAM".into(),
            product: 0x7333,
            serial: String::new(),
            name: "QN90D".into(),
            port: "fake-hdmi-1".into(),
        },
        label: "QN90D".into(),
        connected: true,
        enabled: false,
        primary: false,
        x: 2560,
        y: 0,
        mode: Some(Mode::new(3840, 2160, 119.88)),
        rotation: 0,
        hdr: Some(false),
        scale: Some(300),
        scales: vec![100, 125, 150, 175, 200, 225, 250, 300],
        modes: modes(&[
            (3840, 2160, 119.88),
            (3840, 2160, 60.0),
            (3840, 2160, 59.94),
            (2560, 1440, 119.88),
            (1920, 1080, 119.88),
            (1920, 1080, 60.0),
        ]),
        preferred: Some(Mode::new(3840, 2160, 60.0)),
        tech: "HDMI".into(),
    };
    vec![main, second, tv]
}

impl Fake {
    pub fn new(displays: Vec<Display>) -> Fake {
        Fake {
            state: Arc::new(Mutex::new(displays)),
            log: Arc::new(Mutex::new(Vec::new())),
            fail_next: Arc::new(Mutex::new(None)),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Display>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn note(&self, s: String) {
        self.log.lock().unwrap_or_else(|e| e.into_inner()).push(s);
    }

    #[cfg(test)]
    /// Plug a display in or pull it out, like a TV going to deep standby.
    pub fn set_connected(&self, key: &str, connected: bool) {
        let mut st = self.lock();
        if let Some(d) = st.iter_mut().find(|d| d.key == key) {
            d.connected = connected;
            if !connected {
                d.enabled = false;
                d.primary = false;
            }
        }
    }
}

impl Backend for Fake {
    fn name(&self) -> &'static str {
        "demo"
    }

    fn query(&self) -> Result<Vec<Display>> {
        Ok(self.lock().clone())
    }

    fn snapshot(&self) -> Result<Snapshot> {
        Ok(Snapshot {
            displays: self.query()?,
            raw: Some("fake".into()),
        })
    }

    fn apply(&self, targets: &[Target]) -> Result<()> {
        if let Some(msg) = self
            .fail_next
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            self.note(format!("apply failed: {msg}"));
            bail!("{msg}");
        }
        if !targets.iter().any(|t| t.enabled) {
            bail!("refusing to turn off every display");
        }
        let mut st = self.lock();
        for t in targets {
            let Some(d) = st.iter_mut().find(|d| d.key == t.key) else {
                bail!("{} isn't connected any more", t.label);
            };
            if !d.connected {
                bail!("{} isn't connected", t.label);
            }
            d.enabled = t.enabled;
            if t.enabled {
                d.primary = t.primary;
                d.x = t.x;
                d.y = t.y;
                if let Some(m) = t.mode {
                    d.mode = Some(m);
                }
                d.rotation = t.rotation;
                if d.hdr.is_some() && t.hdr.is_some() {
                    d.hdr = t.hdr;
                }
                if t.scale.is_some() {
                    d.scale = t.scale;
                }
            } else {
                d.primary = false;
            }
        }
        let summary: Vec<String> = targets
            .iter()
            .map(|t| {
                if t.enabled {
                    format!(
                        "{}={}",
                        t.key,
                        t.mode.map(|m| m.to_string()).unwrap_or_default()
                    )
                } else {
                    format!("{}=off", t.key)
                }
            })
            .collect();
        drop(st);
        self.note(format!("apply {}", summary.join(" ")));
        Ok(())
    }

    fn restore(&self, snap: &Snapshot) -> Result<()> {
        self.note("restore".into());
        let mut st = self.lock();
        for d in st.iter_mut() {
            if let Some(old) = snap.displays.iter().find(|o| o.key == d.key)
                && d.connected
            {
                let connected = d.connected;
                *d = old.clone();
                d.connected = connected;
            }
        }
        Ok(())
    }

    fn rescue(&self) -> Result<()> {
        self.note("rescue".into());
        let mut st = self.lock();
        for d in st.iter_mut().filter(|d| d.connected) {
            d.enabled = true;
        }
        Ok(())
    }

    fn validate(&self, targets: &[Target]) -> Result<Option<String>> {
        Ok(Some(if targets.iter().any(|t| t.enabled) {
            "demo backend: looks fine".into()
        } else {
            "demo backend: no display would be on".into()
        }))
    }

    fn describe(&self, targets: &[Target]) -> Result<Vec<String>> {
        Ok(targets
            .iter()
            .map(|t| {
                if t.enabled {
                    format!(
                        "  on:  {} {} at {},{}",
                        t.label,
                        t.mode.map(|m| m.to_string()).unwrap_or_default(),
                        t.x,
                        t.y
                    )
                } else {
                    format!("  off: {}", t.label)
                }
            })
            .collect())
    }
}
