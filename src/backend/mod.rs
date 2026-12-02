//! Display backends. Each one reads the current displays and applies a list of
//! [`Target`]s. Everything above this layer (profiles, safe apply, the web app)
//! is the same on every OS.
//!
//! - Windows: the CCD API (`QueryDisplayConfig` / `SetDisplayConfig`).
//! - Linux on Hyprland: `hyprctl`.
//! - Linux on X11: `xrandr`.
//! - Demo: a fake set of displays in memory, for tests and `roomhop demo`.

use crate::model::{Display, Target};
use anyhow::Result;
use serde::{Deserialize, Serialize};

pub mod fake;
// The Linux backends only shell out to hyprctl / xrandr, so they build on
// every OS; that way their parsers are tested on Windows too.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod hyprland;
#[cfg(windows)]
pub mod windows;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod xrandr;

/// Everything needed to put a setup back the way it was.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub displays: Vec<Display>,
    /// Backend-specific exact copy (on Windows the raw CCD path and mode
    /// arrays as hex). Restoring from it is the most exact way back, but it's
    /// only valid until the next reboot or driver reset; `displays` is the
    /// fallback.
    #[serde(default)]
    pub raw: Option<String>,
}

pub trait Backend: Send {
    /// Short name for logs and the about box: "Windows", "Hyprland", "X11", "demo".
    fn name(&self) -> &'static str;

    /// Every display the OS knows about right now, connected or not.
    fn query(&self) -> Result<Vec<Display>>;

    /// The current setup, for going back to later.
    fn snapshot(&self) -> Result<Snapshot> {
        Ok(Snapshot {
            displays: self.query()?,
            raw: None,
        })
    }

    /// Make the displays look like `targets`. Pass every connected display:
    /// on Windows a display missing from the list is turned off.
    fn apply(&self, targets: &[Target]) -> Result<()>;

    /// Put a snapshot back.
    fn restore(&self, snap: &Snapshot) -> Result<()> {
        let targets: Vec<Target> = snap
            .displays
            .iter()
            .filter(|d| d.connected)
            .map(Target::from_display)
            .collect();
        self.apply(&targets)
    }

    /// Last resort when a restore fails: turn on every connected display.
    fn rescue(&self) -> Result<()>;

    /// Ask the OS whether `targets` would work, without changing anything.
    /// `Ok(None)` when this backend has no way to check.
    fn validate(&self, _targets: &[Target]) -> Result<Option<String>> {
        Ok(None)
    }

    /// The exact steps `apply` would take, for `--dry-run`.
    fn describe(&self, targets: &[Target]) -> Result<Vec<String>>;
}

/// The right backend for this machine.
pub fn detect() -> Result<Box<dyn Backend>> {
    #[cfg(windows)]
    {
        Ok(Box::new(windows::Ccd::new()))
    }
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
            return Ok(Box::new(hyprland::Hyprland::new()));
        }
        if std::env::var_os("DISPLAY").is_some() {
            return Ok(Box::new(xrandr::Xrandr::new()));
        }
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            anyhow::bail!(
                "This Wayland compositor isn't supported yet. Hyprland and X11 (xrandr) are."
            );
        }
        anyhow::bail!("No display server found (neither Hyprland nor X11).")
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        anyhow::bail!("This OS isn't supported yet.")
    }
}
