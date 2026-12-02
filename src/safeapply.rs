//! "Keep these display settings?" as a small state machine, with time passed
//! in so it can be tested. After a change, a confirmation has to arrive
//! (from the tray, a hotkey, the confirm window or any paired device) before
//! the deadline, or the caller gets the old setup back to restore.
//!
//! Changes made while one is still waiting stack up: the restore point stays
//! the last setup the user actually kept.

use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct Pending<T> {
    pub id: u64,
    /// What changed, for the banner: "TV", "Refresh rate on the main monitor".
    pub what: String,
    /// The setup to go back to.
    pub previous: T,
    pub deadline: Instant,
    pub timeout: Duration,
}

#[derive(Debug)]
pub struct SafeApply<T> {
    pending: Option<Pending<T>>,
    next_id: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ConfirmError {
    NothingWaiting,
    /// A newer change is waiting; the confirm was for an older one.
    Stale {
        waiting: u64,
    },
}

impl std::fmt::Display for ConfirmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfirmError::NothingWaiting => write!(f, "There's no change waiting to be kept."),
            ConfirmError::Stale { .. } => write!(
                f,
                "A newer change is waiting; look at it before keeping it."
            ),
        }
    }
}

impl<T: Clone> Default for SafeApply<T> {
    fn default() -> Self {
        SafeApply {
            pending: None,
            next_id: 1,
        }
    }
}

impl<T: Clone> SafeApply<T> {
    /// Call right before applying a change that needs confirming. `current`
    /// is the setup now; if another change is already waiting, its restore
    /// point is kept instead. Returns the id the confirmation must carry.
    pub fn begin(&mut self, what: &str, current: T, timeout: Duration, now: Instant) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let previous = match self.pending.take() {
            Some(p) => p.previous,
            None => current,
        };
        self.pending = Some(Pending {
            id,
            what: what.to_string(),
            previous,
            deadline: now + timeout,
            timeout,
        });
        id
    }

    /// The change was applied and doesn't need confirming (the profile says
    /// "don't ask"). Clears anything waiting, since the user moved on.
    pub fn settle(&mut self) {
        self.pending = None;
    }

    /// Keep the change. `id` None keeps whatever is waiting (hotkey, tray).
    pub fn confirm(&mut self, id: Option<u64>) -> Result<String, ConfirmError> {
        match &self.pending {
            None => Err(ConfirmError::NothingWaiting),
            Some(p) if id.is_some_and(|i| i != p.id) => Err(ConfirmError::Stale { waiting: p.id }),
            Some(_) => Ok(self.pending.take().map(|p| p.what).unwrap_or_default()),
        }
    }

    /// The user wants the old setup back now, or applying failed halfway.
    /// Returns what to restore.
    pub fn revert(&mut self, id: Option<u64>) -> Result<Pending<T>, ConfirmError> {
        match &self.pending {
            None => Err(ConfirmError::NothingWaiting),
            Some(p) if id.is_some_and(|i| i != p.id) => Err(ConfirmError::Stale { waiting: p.id }),
            Some(_) => self.pending.take().ok_or(ConfirmError::NothingWaiting),
        }
    }

    /// Call regularly. When time is up, returns the setup to restore.
    pub fn tick(&mut self, now: Instant) -> Option<Pending<T>> {
        if self.pending.as_ref().is_some_and(|p| now >= p.deadline) {
            return self.pending.take();
        }
        None
    }

    pub fn pending(&self) -> Option<&Pending<T>> {
        self.pending.as_ref()
    }

    #[cfg(test)]
    pub fn remaining(&self, now: Instant) -> Option<Duration> {
        self.pending
            .as_ref()
            .map(|p| p.deadline.saturating_duration_since(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: Duration = Duration::from_secs(15);

    #[test]
    fn times_out_to_previous() {
        let now = Instant::now();
        let mut s = SafeApply::default();
        s.begin("TV", "desk", T, now);
        assert!(s.tick(now + Duration::from_secs(14)).is_none());
        let p = s.tick(now + T).unwrap();
        assert_eq!(p.previous, "desk");
        assert!(s.pending().is_none());
        assert!(s.tick(now + T * 2).is_none());
    }

    #[test]
    fn confirm_keeps() {
        let now = Instant::now();
        let mut s = SafeApply::default();
        let id = s.begin("TV", "desk", T, now);
        assert_eq!(s.confirm(Some(id)), Ok("TV".into()));
        assert!(s.tick(now + T).is_none());
        assert_eq!(s.confirm(None), Err(ConfirmError::NothingWaiting));
    }

    #[test]
    fn stacked_changes_keep_first_restore_point() {
        let now = Instant::now();
        let mut s = SafeApply::default();
        let a = s.begin("TV", "desk", T, now);
        let b = s.begin("TV 60 Hz", "tv", T, now + Duration::from_secs(5));
        assert_ne!(a, b);
        // A phone still showing the first change can't keep the second.
        assert_eq!(s.confirm(Some(a)), Err(ConfirmError::Stale { waiting: b }));
        // The timer restarted with the second change.
        assert!(s.tick(now + Duration::from_secs(16)).is_none());
        let p = s.tick(now + Duration::from_secs(20)).unwrap();
        assert_eq!(p.previous, "desk");
    }

    #[test]
    fn revert_now_and_settle() {
        let now = Instant::now();
        let mut s = SafeApply::default();
        let id = s.begin("TV", "desk", T, now);
        assert_eq!(s.revert(Some(id)).unwrap().previous, "desk");
        s.begin("TV", "desk", T, now);
        s.settle();
        assert!(s.pending().is_none());
        assert_eq!(s.remaining(now), None);
    }
}
