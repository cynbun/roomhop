//! Optional automation, off until the user adds a rule: switch profile when
//! a display is plugged in or unplugged (a TV waking up counts), and what to
//! do at startup.
//!
//! The watcher only reports a change once it has held for a few seconds, so
//! a TV flickering in and out of standby doesn't fire twice, and it stays
//! quiet while we're switching displays ourselves.

use crate::model::Identity;
use crate::profile::{MIN_SCORE, score};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Event {
    Connected,
    Disconnected,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    #[serde(default)]
    pub id: String,
    pub display: Identity,
    #[serde(default)]
    pub display_label: String,
    pub event: Event,
    pub profile: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StartupMode {
    #[default]
    Nothing,
    Last,
    Profile,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Startup {
    #[serde(default)]
    pub mode: StartupMode,
    #[serde(default)]
    pub profile: String,
}

impl Startup {
    /// The profile to switch to at startup, if any.
    pub fn pick(&self, last: &str) -> Option<String> {
        let id = match self.mode {
            StartupMode::Nothing => return None,
            StartupMode::Last => last,
            StartupMode::Profile => &self.profile,
        };
        (!id.is_empty()).then(|| id.to_string())
    }
}

/// Watches which displays are connected.
pub struct Watcher {
    stable: Option<Vec<Identity>>,
    candidate: Option<(Vec<Identity>, Instant)>,
    quiet_until: Option<Instant>,
    settle: Duration,
}

fn same_set(a: &[Identity], b: &[Identity]) -> bool {
    a.len() == b.len() && a.iter().all(|x| b.contains(x))
}

impl Watcher {
    pub fn new(settle: Duration) -> Watcher {
        Watcher {
            stable: None,
            candidate: None,
            quiet_until: None,
            settle,
        }
    }

    /// Ignore changes until `until` (while we switch displays ourselves).
    pub fn quiet(&mut self, until: Instant) {
        self.quiet_until = Some(until);
        self.candidate = None;
    }

    /// Feed the displays connected right now. Returns changes that have held
    /// for the settle time.
    pub fn observe(&mut self, connected: &[Identity], now: Instant) -> Vec<(Event, Identity)> {
        let Some(stable) = &self.stable else {
            self.stable = Some(connected.to_vec());
            return vec![];
        };
        if self.quiet_until.is_some_and(|q| now < q) {
            // Take whatever we see as the new normal, without firing.
            self.stable = Some(connected.to_vec());
            self.candidate = None;
            return vec![];
        }
        if same_set(stable, connected) {
            self.candidate = None;
            return vec![];
        }
        match &self.candidate {
            Some((c, since)) if same_set(c, connected) => {
                if now.duration_since(*since) < self.settle {
                    return vec![];
                }
            }
            _ => {
                self.candidate = Some((connected.to_vec(), now));
                return vec![];
            }
        }
        let mut out = Vec::new();
        for id in connected.iter().filter(|i| !stable.contains(i)) {
            out.push((Event::Connected, id.clone()));
        }
        for id in stable.iter().filter(|i| !connected.contains(i)) {
            out.push((Event::Disconnected, id.clone()));
        }
        self.stable = Some(connected.to_vec());
        self.candidate = None;
        out
    }
}

/// The profile to switch to for these events: the first rule that matches.
pub fn profile_for(rules: &[Rule], events: &[(Event, Identity)]) -> Option<String> {
    events.iter().find_map(|(ev, id)| {
        rules
            .iter()
            .find(|r| r.event == *ev && score(&r.display, id) >= MIN_SCORE)
            .map(|r| r.profile.clone())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(name: &str) -> Identity {
        Identity {
            make: "SAM".into(),
            product: 1,
            name: name.into(),
            ..Default::default()
        }
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn tv_waking_up_fires_once_after_settling() {
        let t0 = Instant::now();
        let mut w = Watcher::new(secs(3));
        let desk = vec![id("Main"), id("Second")];
        let mut all = desk.clone();
        all.push(Identity {
            make: "LGE".into(),
            product: 2,
            name: "TV".into(),
            ..Default::default()
        });
        assert!(w.observe(&desk, t0).is_empty());
        assert!(w.observe(&all, t0 + secs(1)).is_empty());
        assert!(w.observe(&all, t0 + secs(2)).is_empty());
        let ev = w.observe(&all, t0 + secs(4));
        assert_eq!(ev, vec![(Event::Connected, all[2].clone())]);
        assert!(w.observe(&all, t0 + secs(10)).is_empty());
        let rules = vec![Rule {
            id: "r1".into(),
            display: all[2].clone(),
            display_label: "TV".into(),
            event: Event::Connected,
            profile: "tv".into(),
        }];
        assert_eq!(profile_for(&rules, &ev), Some("tv".into()));
        assert_eq!(
            profile_for(&rules, &[(Event::Disconnected, all[2].clone())]),
            None
        );
    }

    #[test]
    fn flicker_does_not_fire() {
        let t0 = Instant::now();
        let mut w = Watcher::new(secs(3));
        let a = vec![id("A")];
        let ab = vec![id("A"), id("B")];
        w.observe(&a, t0);
        w.observe(&ab, t0 + secs(1));
        w.observe(&a, t0 + secs(2));
        w.observe(&ab, t0 + secs(3));
        assert!(w.observe(&a, t0 + secs(5)).is_empty());
        assert!(w.observe(&a, t0 + secs(9)).is_empty());
    }

    #[test]
    fn quiet_while_switching() {
        let t0 = Instant::now();
        let mut w = Watcher::new(secs(1));
        let a = vec![id("A")];
        let ab = vec![id("A"), id("B")];
        w.observe(&a, t0);
        w.quiet(t0 + secs(10));
        assert!(w.observe(&ab, t0 + secs(2)).is_empty());
        assert!(w.observe(&ab, t0 + secs(12)).is_empty());
        assert!(w.observe(&ab, t0 + secs(14)).is_empty());
        // After the quiet time a real unplug still fires.
        w.observe(&a, t0 + secs(15));
        assert_eq!(
            w.observe(&a, t0 + secs(17)),
            vec![(Event::Disconnected, id("B"))]
        );
    }

    #[test]
    fn startup_choice() {
        let mut s = Startup::default();
        assert_eq!(s.pick("desk"), None);
        s.mode = StartupMode::Last;
        assert_eq!(s.pick("desk"), Some("desk".into()));
        assert_eq!(s.pick(""), None);
        s.mode = StartupMode::Profile;
        s.profile = "tv".into();
        assert_eq!(s.pick("desk"), Some("tv".into()));
    }
}
