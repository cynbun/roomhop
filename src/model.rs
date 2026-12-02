//! The data every backend speaks: what a display is, which modes it has, and
//! what state it's in. Backends turn their OS's view into these types and back.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Who a display is, stable across reboots and port changes as far as the OS
/// lets us know. Matching uses these fields, never names like `\\.\DISPLAY1`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Identity {
    /// Three-letter EDID manufacturer code, like "GSM" (LG) or "SAM". Empty when unknown.
    #[serde(default)]
    pub make: String,
    /// EDID product code.
    #[serde(default)]
    pub product: u16,
    /// EDID serial number or serial string. Empty when the display reports none.
    #[serde(default)]
    pub serial: String,
    /// The display's own model name from EDID, like "LG ULTRAGEAR".
    #[serde(default)]
    pub name: String,
    /// Where it's plugged in: the Windows monitor device path or the Linux
    /// connector name ("DP-1"). Used to tell two identical models apart.
    #[serde(default)]
    pub port: String,
}

impl Identity {
    /// Short text for logs and the dry run.
    pub fn short(&self) -> String {
        let mut s = if self.name.is_empty() {
            format!("{}{:04X}", self.make, self.product)
        } else {
            self.name.clone()
        };
        if useful_serial(&self.serial) {
            s.push_str(&format!(" #{}", self.serial));
        }
        s
    }
}

/// Placeholder serials some makers put in every unit (MSI uses 0x01010101),
/// so they can't tell two displays apart.
pub fn useful_serial(s: &str) -> bool {
    !matches!(
        s,
        "" | "0" | "1" | "16843009" | "4294967295" | "0000000000000"
    )
}

/// A resolution plus refresh rate. Refresh is in millihertz so 119.88 Hz and
/// 120 Hz stay apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    pub refresh_mhz: u32,
}

impl Mode {
    pub fn new(width: u32, height: u32, hz: f64) -> Mode {
        Mode {
            width,
            height,
            refresh_mhz: (hz * 1000.0).round() as u32,
        }
    }

    #[cfg(test)]
    pub fn hz(&self) -> f64 {
        self.refresh_mhz as f64 / 1000.0
    }

    /// Refresh rate as people write it: "120", "119.88", "499.91".
    pub fn hz_label(&self) -> String {
        hz_label(self.refresh_mhz)
    }

    pub fn same_size(&self, other: &Mode) -> bool {
        self.width == other.width && self.height == other.height
    }
}

pub fn hz_label(mhz: u32) -> String {
    let hz = mhz as f64 / 1000.0;
    if mhz.is_multiple_of(1000) {
        format!("{}", mhz / 1000)
    } else {
        let s = format!("{hz:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

impl fmt::Display for Mode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}x{} @ {} Hz", self.width, self.height, self.hz_label())
    }
}

/// From a list of modes, the one with the given size whose refresh rate is
/// closest to `want_mhz`. None when no mode has that size.
pub fn closest_mode(modes: &[Mode], width: u32, height: u32, want_mhz: u32) -> Option<Mode> {
    modes
        .iter()
        .filter(|m| m.width == width && m.height == height)
        .min_by_key(|m| (m.refresh_mhz as i64 - want_mhz as i64).unsigned_abs())
        .copied()
}

/// Biggest first (by pixel count, then width), fastest refresh first within a size.
pub fn sort_modes(modes: &mut [Mode]) {
    modes.sort_by(|a, b| {
        (b.width as u64 * b.height as u64, b.width, b.refresh_mhz).cmp(&(
            a.width as u64 * a.height as u64,
            a.width,
            a.refresh_mhz,
        ))
    });
}

/// One display as the OS sees it right now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Display {
    /// The backend's handle for this display during this session (adapter and
    /// target on Windows, the connector on Linux). Not stable across reboots.
    pub key: String,
    pub id: Identity,
    /// Text to show: the monitor's name, or a fallback like "Display 2".
    pub label: String,
    /// Plugged in and answering. A TV in deep standby can drop to false.
    pub connected: bool,
    /// Part of the desktop.
    pub enabled: bool,
    pub primary: bool,
    pub x: i32,
    pub y: i32,
    /// Current mode. For a display that's off, the last mode we know of.
    pub mode: Option<Mode>,
    /// Degrees clockwise: 0, 90, 180 or 270.
    pub rotation: u16,
    /// HDR on/off. None when the display can't do HDR.
    pub hdr: Option<bool>,
    /// Scaling in percent. None when it can't be read here.
    pub scale: Option<u32>,
    /// Scaling steps the OS offers for this display, in percent.
    #[serde(default)]
    pub scales: Vec<u32>,
    /// Modes the display reports, biggest first. Can be empty for a display
    /// that's off (Windows only lists modes for active displays).
    #[serde(default)]
    pub modes: Vec<Mode>,
    /// The display's preferred (native) mode, if known.
    pub preferred: Option<Mode>,
    /// "HDMI", "DisplayPort", "Internal"...
    #[serde(default)]
    pub tech: String,
}

impl Display {
    /// Size on the desktop, after rotation.
    #[cfg(test)]
    pub fn desktop_size(&self) -> (u32, u32) {
        let m = self.mode.unwrap_or(Mode {
            width: 1920,
            height: 1080,
            refresh_mhz: 60000,
        });
        rotated(m.width, m.height, self.rotation)
    }

    /// The fastest refresh rate it reports, for guessing which screen is the main one.
    pub fn max_refresh(&self) -> u32 {
        self.modes
            .iter()
            .map(|m| m.refresh_mhz)
            .chain(self.mode.map(|m| m.refresh_mhz))
            .max()
            .unwrap_or(0)
    }
}

pub fn rotated(w: u32, h: u32, rotation: u16) -> (u32, u32) {
    if rotation == 90 || rotation == 270 {
        (h, w)
    } else {
        (w, h)
    }
}

/// What a backend should make a display look like. One per connected display.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub key: String,
    pub label: String,
    pub enabled: bool,
    pub primary: bool,
    pub x: i32,
    pub y: i32,
    pub mode: Option<Mode>,
    pub rotation: u16,
    /// None: leave HDR alone.
    pub hdr: Option<bool>,
    /// None: leave scaling alone.
    pub scale: Option<u32>,
}

impl Target {
    pub fn from_display(d: &Display) -> Target {
        Target {
            key: d.key.clone(),
            label: d.label.clone(),
            enabled: d.enabled,
            primary: d.primary,
            x: d.x,
            y: d.y,
            mode: d.mode,
            rotation: d.rotation,
            hdr: d.hdr,
            scale: d.scale,
        }
    }

    pub fn size(&self) -> (u32, u32) {
        let m = self.mode.unwrap_or(Mode {
            width: 1920,
            height: 1080,
            refresh_mhz: 60000,
        });
        rotated(m.width, m.height, self.rotation)
    }
}

/// The four ways up, named like Windows names them.
#[cfg_attr(not(windows), allow(dead_code))]
pub const ROTATIONS: [(u16, &str); 4] = [
    (0, "Landscape"),
    (90, "Portrait (90°)"),
    (180, "Landscape, flipped (180°)"),
    (270, "Portrait, flipped (270°)"),
];

/// Rotation values we accept; anything else becomes 0.
pub fn clean_rotation(r: u16) -> u16 {
    match r {
        90 | 180 | 270 => r,
        _ => 0,
    }
}

/// Scaling steps Windows uses, in percent.
#[cfg_attr(not(windows), allow(dead_code))]
pub const WINDOWS_SCALES: [u32; 12] = [100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hz_labels() {
        assert_eq!(hz_label(120000), "120");
        assert_eq!(hz_label(119880), "119.88");
        assert_eq!(hz_label(59940), "59.94");
        assert_eq!(hz_label(499910), "499.91");
        assert_eq!(hz_label(143970), "143.97");
        assert_eq!(hz_label(60500), "60.5");
    }

    #[test]
    fn closest_refresh() {
        let modes = [
            Mode::new(2560, 1440, 499.91),
            Mode::new(2560, 1440, 240.0),
            Mode::new(2560, 1440, 59.95),
            Mode::new(1920, 1080, 500.0),
        ];
        assert_eq!(
            closest_mode(&modes, 2560, 1440, 500_000),
            Some(Mode::new(2560, 1440, 499.91))
        );
        assert_eq!(
            closest_mode(&modes, 2560, 1440, 60_000),
            Some(Mode::new(2560, 1440, 59.95))
        );
        assert_eq!(closest_mode(&modes, 3840, 2160, 60_000), None);
    }

    #[test]
    fn rotation_swaps_size() {
        assert_eq!(rotated(2560, 1440, 90), (1440, 2560));
        assert_eq!(rotated(2560, 1440, 180), (2560, 1440));
    }
}
