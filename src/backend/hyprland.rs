//! Hyprland backend on `hyprctl`.
//!
//! Reading: `hyprctl monitors all -j` lists every connected monitor, including
//! ones that are turned off (`"disabled": true`). Identity comes from the
//! make, model and serial Hyprland reads from EDID; Hyprland doesn't report
//! the EDID product code, so `product` stays 0.
//!
//! Writing: one `hyprctl --batch` call with a `keyword monitor` rule per
//! display, matched by `desc:<description>` so the rule follows the monitor
//! to another port. When the description is empty, shared by two monitors or
//! has characters that would break the rule, the connector name is used.
//!
//! What works and what doesn't:
//! - Changes are runtime-only. `keyword monitor` rules last until Hyprland
//!   reloads its config (`hyprctl reload`, or saving hyprland.conf with
//!   auto-reload on), and then the config's own monitor lines win again.
//! - Hyprland has no primary display. We call the one at 0,0 primary (or the
//!   focused one when nothing is at 0,0), and applying a primary only moves
//!   focus there with `hyprctl dispatch focusmonitor`.
//! - Flipped transforms (4 to 7) read as their plain rotation, and applying
//!   a profile drops the flip.
//! - HDR is read from `colorManagementPreset` on Hyprland versions that have
//!   it. Turning HDR on adds `bitdepth,10,cm,hdr` to the rule. A monitor rule
//!   replaces the whole previous rule, so a display that's in HDR now keeps
//!   those options unless the target says HDR off.
//! - VRR, mirroring and per-monitor extras from the config aren't carried
//!   over into the rules we write.

use super::Backend;
use crate::model::{Display, Identity, Mode, Target, clean_rotation, closest_mode, sort_modes};
use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use std::io::ErrorKind;
use std::process::Command;

/// Scaling steps offered for every monitor, in percent. Hyprland takes any
/// value but snaps it to one that divides the resolution cleanly.
pub const HYPRLAND_SCALES: [u32; 8] = [100, 125, 150, 175, 200, 225, 250, 300];

pub struct Hyprland;

impl Hyprland {
    pub fn new() -> Hyprland {
        Hyprland
    }
}

impl Default for Hyprland {
    fn default() -> Self {
        Self::new()
    }
}

/// One entry of `hyprctl monitors all -j`. Only the fields we use; every one
/// has a default so older and newer Hyprland versions both parse.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Monitor {
    name: String,
    description: String,
    make: String,
    model: String,
    serial: String,
    width: u32,
    height: u32,
    refresh_rate: f64,
    x: i32,
    y: i32,
    scale: f64,
    transform: u8,
    focused: bool,
    disabled: bool,
    available_modes: Vec<String>,
    color_management_preset: Option<String>,
}

/// Runs a command and returns its stdout. A missing hyprctl gets a message
/// that says what's probably wrong.
fn run(args: &[&str]) -> Result<String> {
    let out = Command::new("hyprctl").args(args).output().map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            anyhow!("hyprctl wasn't found; is Hyprland running?")
        } else {
            anyhow!("couldn't run hyprctl: {e}")
        }
    })?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let msg = if stderr.trim().is_empty() {
            stdout.trim()
        } else {
            stderr.trim()
        };
        bail!("hyprctl {} failed: {msg}", args.join(" "));
    }
    Ok(stdout)
}

/// hyprctl answers "ok" for every command that worked. Anything else is an
/// error message from Hyprland.
fn check_ok(output: &str) -> Result<()> {
    let problems: Vec<&str> = output
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && *l != "ok")
        .collect();
    if problems.is_empty() {
        Ok(())
    } else {
        bail!("Hyprland said: {}", problems.join("; "))
    }
}

fn read_monitors() -> Result<Vec<Monitor>> {
    let text = run(&["monitors", "all", "-j"])?;
    parse_monitors(&text)
}

fn parse_monitors(text: &str) -> Result<Vec<Monitor>> {
    serde_json::from_str(text).with_context(|| {
        let first = text.lines().next().unwrap_or("").trim();
        format!("hyprctl didn't return the monitor list (it said: {first:?})")
    })
}

/// "2560x1440@165.00Hz" to a mode.
fn parse_mode(s: &str) -> Option<Mode> {
    let (size, rate) = s.trim().split_once('@')?;
    let (w, h) = size.split_once('x')?;
    let hz: f64 = rate.trim_end_matches("Hz").parse().ok()?;
    let (w, h) = (w.parse().ok()?, h.parse().ok()?);
    if w == 0 || h == 0 || !hz.is_finite() || hz <= 0.0 {
        return None;
    }
    Some(Mode::new(w, h, hz))
}

fn tech_from_connector(name: &str) -> &'static str {
    let n = name.to_ascii_uppercase();
    if n.starts_with("EDP") || n.starts_with("LVDS") || n.starts_with("DSI") {
        "Internal"
    } else if n.starts_with("DP") {
        "DisplayPort"
    } else if n.starts_with("HDMI") {
        "HDMI"
    } else if n.starts_with("DVI") {
        "DVI"
    } else if n.starts_with("VGA") {
        "VGA"
    } else if n.starts_with("HEADLESS") || n.starts_with("WL-") || n.starts_with("X11-") {
        "Virtual"
    } else {
        ""
    }
}

/// Older Hyprland versions put the connector in the description:
/// "LG Electronics LG ULTRAGEAR 309NTAB1C234 (DP-2)". Rules match without it.
fn clean_description(desc: &str, name: &str) -> String {
    let suffix = format!(" ({name})");
    desc.strip_suffix(&suffix)
        .unwrap_or(desc)
        .trim()
        .to_string()
}

fn to_displays(monitors: Vec<Monitor>) -> Vec<Display> {
    let primary_name = monitors
        .iter()
        .find(|m| !m.disabled && m.x == 0 && m.y == 0)
        .or_else(|| monitors.iter().find(|m| !m.disabled && m.focused))
        .map(|m| m.name.clone());
    let mut out = Vec::new();
    for m in monitors {
        let mut modes: Vec<Mode> = m
            .available_modes
            .iter()
            .filter_map(|s| parse_mode(s))
            .collect();
        sort_modes(&mut modes);
        modes.dedup();
        let current = if m.width > 0 && m.height > 0 && m.refresh_rate > 0.0 {
            Some(Mode::new(m.width, m.height, m.refresh_rate))
        } else {
            None
        };
        // Hyprland lists the preferred mode first in availableModes.
        let preferred = m.available_modes.iter().find_map(|s| parse_mode(s));
        let mode = current.or(preferred).or_else(|| modes.first().copied());
        let scale = if m.scale > 0.0 {
            Some((m.scale * 100.0).round() as u32)
        } else {
            None
        };
        let hdr = m
            .color_management_preset
            .as_deref()
            .filter(|p| p.to_ascii_lowercase().contains("hdr"))
            .map(|_| true);
        let label = if !m.model.is_empty() {
            m.model.clone()
        } else if !m.description.is_empty() {
            clean_description(&m.description, &m.name)
        } else {
            m.name.clone()
        };
        out.push(Display {
            key: m.name.clone(),
            id: Identity {
                make: m.make.clone(),
                product: 0,
                serial: m.serial.clone(),
                name: m.model.clone(),
                port: m.name.clone(),
            },
            label,
            connected: true,
            enabled: !m.disabled,
            primary: primary_name.as_deref() == Some(m.name.as_str()),
            x: m.x,
            y: m.y,
            mode,
            rotation: clean_rotation(u16::from(m.transform & 3) * 90),
            hdr,
            scale,
            scales: HYPRLAND_SCALES.to_vec(),
            modes,
            preferred,
            tech: tech_from_connector(&m.name).to_string(),
        });
    }
    out
}

/// Connector name to Hyprland description, for matching rules by `desc:`.
/// `Display` has no field for it, so apply reads it next to the displays.
fn descriptions(monitors: &[Monitor]) -> Vec<(String, String)> {
    monitors
        .iter()
        .map(|m| (m.name.clone(), clean_description(&m.description, &m.name)))
        .collect()
}

/// The monitor selector for a rule: `desc:<description>` when that picks
/// exactly this monitor, otherwise the connector name.
fn selector(name: &str, descs: &[(String, String)]) -> String {
    let desc = descs
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, d)| d.as_str())
        .unwrap_or("");
    let unique = descs.iter().filter(|(_, d)| d == desc).count() == 1;
    if !desc.is_empty() && unique && !desc.contains([',', ';', '\n']) {
        format!("desc:{desc}")
    } else {
        name.to_string()
    }
}

/// Refresh rate with up to three decimals: 60, 59.94, 143.973.
fn rate_text(mhz: u32) -> String {
    let s = format!("{}.{:03}", mhz / 1000, mhz % 1000);
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Percent to Hyprland's scale factor: 125 -> "1.25", 100 -> "1".
fn scale_text(percent: u32) -> String {
    let s = format!("{}.{:02}", percent / 100, percent % 100);
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn transform_of(rotation: u16) -> u8 {
    match clean_rotation(rotation) {
        90 => 1,
        180 => 2,
        270 => 3,
        _ => 0,
    }
}

/// What apply will do: the `keyword monitor ...` lines for one batch, and
/// the monitor to focus afterwards (our stand-in for "primary").
#[derive(Debug, PartialEq)]
struct Plan {
    keywords: Vec<String>,
    focus: Option<String>,
}

/// Turns targets into monitor rules. Pure, so it's tested without Hyprland.
/// `descs` maps connector names to Hyprland descriptions.
fn plan(targets: &[Target], current: &[Display], descs: &[(String, String)]) -> Result<Plan> {
    let stays_on = current
        .iter()
        .any(|d| d.enabled && !targets.iter().any(|t| t.key == d.key));
    if !stays_on && !targets.iter().any(|t| t.enabled) {
        bail!("refusing to turn off every display");
    }
    let mut on = Vec::new();
    let mut off = Vec::new();
    let mut focus = None;
    for t in targets {
        let d = current
            .iter()
            .find(|d| d.key == t.key)
            .ok_or_else(|| anyhow!("{} isn't connected any more", t.label))?;
        let sel = selector(&d.key, descs);
        if !t.enabled {
            off.push(format!("keyword monitor {sel},disable"));
            continue;
        }
        let mode = match t.mode {
            None => "preferred".to_string(),
            Some(want) => {
                let m = if d.modes.is_empty() {
                    want
                } else {
                    closest_mode(&d.modes, want.width, want.height, want.refresh_mhz).ok_or_else(
                        || anyhow!("{} has no {}x{} mode", t.label, want.width, want.height),
                    )?
                };
                format!("{}x{}@{}", m.width, m.height, rate_text(m.refresh_mhz))
            }
        };
        let scale = t.scale.or(d.scale).filter(|&s| s > 0).unwrap_or(100);
        let mut rule = format!(
            "keyword monitor {sel},{mode},{}x{},{},transform,{}",
            t.x,
            t.y,
            scale_text(scale),
            transform_of(t.rotation)
        );
        // A new rule replaces the old one whole, so "leave HDR alone" means
        // writing the HDR options again when it's on now.
        let hdr = match t.hdr {
            Some(v) => v,
            None => d.hdr == Some(true),
        };
        if hdr {
            rule.push_str(",bitdepth,10,cm,hdr");
        }
        on.push(rule);
        if t.primary && focus.is_none() {
            focus = Some(d.key.clone());
        }
    }
    // Turn displays on before turning others off, so there's always a screen.
    on.extend(off);
    Ok(Plan {
        keywords: on,
        focus,
    })
}

fn batch_arg(keywords: &[String]) -> String {
    keywords.join(" ; ")
}

impl Backend for Hyprland {
    fn name(&self) -> &'static str {
        "Hyprland"
    }

    fn query(&self) -> Result<Vec<Display>> {
        Ok(to_displays(read_monitors()?))
    }

    /// Applies the rules for this session only; see the top of this file.
    fn apply(&self, targets: &[Target]) -> Result<()> {
        let monitors = read_monitors()?;
        let descs = descriptions(&monitors);
        let current = to_displays(monitors);
        let plan = plan(targets, &current, &descs)?;
        if !plan.keywords.is_empty() {
            let out = run(&["--batch", &batch_arg(&plan.keywords)])?;
            check_ok(&out)?;
        }
        if let Some(name) = plan.focus {
            let out = run(&["dispatch", "focusmonitor", &name])?;
            check_ok(&out).with_context(|| format!("couldn't focus {name}"))?;
        }
        Ok(())
    }

    fn rescue(&self) -> Result<()> {
        let mut keywords = vec!["keyword monitor ,preferred,auto,1".to_string()];
        // If reading fails we still send the catch-all rule.
        if let Ok(monitors) = read_monitors() {
            let descs = descriptions(&monitors);
            for m in &monitors {
                let sel = selector(&m.name, &descs);
                if sel != m.name {
                    keywords.push(format!("keyword monitor {sel},preferred,auto,1"));
                }
                keywords.push(format!("keyword monitor {},preferred,auto,1", m.name));
            }
        }
        let out = run(&["--batch", &batch_arg(&keywords)])?;
        check_ok(&out).context("couldn't turn the monitors back on")
    }

    fn describe(&self, targets: &[Target]) -> Result<Vec<String>> {
        let monitors = read_monitors()?;
        let descs = descriptions(&monitors);
        let current = to_displays(monitors);
        let plan = plan(targets, &current, &descs)?;
        let mut out = Vec::new();
        if !plan.keywords.is_empty() {
            out.push(format!("hyprctl --batch \"{}\"", batch_arg(&plan.keywords)));
        }
        if let Some(name) = plan.focus {
            out.push(format!("hyprctl dispatch focusmonitor {name}"));
        }
        out.push("(runtime only: lasts until Hyprland reloads its config)".into());
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trimmed output of `hyprctl monitors all -j` on Hyprland 0.49: a 500 Hz
    /// main screen, a second monitor above it rotated to portrait, and a TV
    /// that's turned off.
    const SAMPLE: &str = r#"[{
    "id": 0,
    "name": "DP-1",
    "description": "ASUSTek COMPUTER INC ROG PG27AQDP R9LMQS046789",
    "make": "ASUSTek COMPUTER INC",
    "model": "ROG PG27AQDP",
    "serial": "R9LMQS046789",
    "width": 2560,
    "height": 1440,
    "physicalWidth": 600,
    "physicalHeight": 340,
    "refreshRate": 499.91000,
    "x": 0,
    "y": 0,
    "activeWorkspace": {"id": 1, "name": "1"},
    "specialWorkspace": {"id": 0, "name": ""},
    "reserved": [0, 0, 0, 0],
    "scale": 1.25,
    "transform": 0,
    "focused": false,
    "dpmsStatus": true,
    "vrr": false,
    "solitary": "0",
    "activelyTearing": false,
    "directScanoutTo": "0",
    "disabled": false,
    "currentFormat": "XRGB2101010",
    "mirrorOf": "none",
    "colorManagementPreset": "hdr",
    "availableModes": ["2560x1440@499.91Hz", "2560x1440@360.00Hz", "2560x1440@240.00Hz", "2560x1440@59.95Hz", "1920x1080@240.00Hz", "1920x1080@60.00Hz"]
},{
    "id": 1,
    "name": "DP-2",
    "description": "LG Electronics LG ULTRAGEAR 309NTAB1C234",
    "make": "LG Electronics",
    "model": "LG ULTRAGEAR",
    "serial": "309NTAB1C234",
    "width": 2560,
    "height": 1440,
    "refreshRate": 143.97300,
    "x": 2560,
    "y": -560,
    "scale": 1.00,
    "transform": 5,
    "focused": true,
    "dpmsStatus": true,
    "vrr": true,
    "disabled": false,
    "currentFormat": "XRGB8888",
    "colorManagementPreset": "srgb",
    "availableModes": ["2560x1440@165.00Hz", "2560x1440@143.97Hz", "2560x1440@59.95Hz", "1920x1080i@60.00Hz", "1920x1080@60.00Hz"]
},{
    "id": -1,
    "name": "HDMI-A-1",
    "description": "Samsung Electric Company QN90D",
    "make": "Samsung Electric Company",
    "model": "QN90D",
    "serial": "",
    "width": 0,
    "height": 0,
    "refreshRate": 0.00000,
    "x": 0,
    "y": 0,
    "scale": 1.00,
    "transform": 0,
    "focused": false,
    "dpmsStatus": true,
    "vrr": false,
    "disabled": true,
    "currentFormat": "Invalid",
    "availableModes": ["3840x2160@60.00Hz", "3840x2160@119.88Hz", "3840x2160@59.94Hz", "1920x1080@60.00Hz"]
}]"#;

    fn sample() -> (Vec<Display>, Vec<(String, String)>) {
        let monitors = parse_monitors(SAMPLE).expect("sample parses");
        let descs = descriptions(&monitors);
        (to_displays(monitors), descs)
    }

    #[test]
    fn reads_monitors() {
        let (d, _) = sample();
        assert_eq!(d.len(), 3);

        let main = &d[0];
        assert_eq!(main.key, "DP-1");
        assert_eq!(main.id.make, "ASUSTek COMPUTER INC");
        assert_eq!(main.id.name, "ROG PG27AQDP");
        assert_eq!(main.id.serial, "R9LMQS046789");
        assert_eq!(main.id.port, "DP-1");
        assert_eq!(main.id.product, 0);
        assert_eq!(main.label, "ROG PG27AQDP");
        assert!(main.enabled && main.connected && main.primary);
        assert_eq!(main.mode, Some(Mode::new(2560, 1440, 499.91)));
        assert_eq!(main.preferred, Some(Mode::new(2560, 1440, 499.91)));
        assert_eq!(main.scale, Some(125));
        assert_eq!(main.hdr, Some(true));
        assert_eq!(main.tech, "DisplayPort");
        assert_eq!(main.scales, HYPRLAND_SCALES.to_vec());
        assert_eq!(main.modes.len(), 6);
        assert_eq!(main.modes[0], Mode::new(2560, 1440, 499.91));

        let second = &d[1];
        assert!(
            !second.primary,
            "the monitor at 0,0 wins over the focused one"
        );
        assert_eq!(second.rotation, 90, "flipped transform 5 reads as 90");
        assert_eq!(second.mode, Some(Mode::new(2560, 1440, 143.973)));
        assert_eq!((second.x, second.y), (2560, -560));
        assert_eq!(second.hdr, None);
        // The interlaced mode is skipped.
        assert_eq!(second.modes.len(), 4);

        let tv = &d[2];
        assert!(tv.connected && !tv.enabled && !tv.primary);
        assert_eq!(tv.id.serial, "");
        assert_eq!(tv.tech, "HDMI");
        // Off: the mode falls back to the preferred one.
        assert_eq!(tv.mode, Some(Mode::new(3840, 2160, 60.0)));
        assert_eq!(tv.modes[0], Mode::new(3840, 2160, 119.88));
    }

    #[test]
    fn focused_is_primary_when_nothing_at_origin() {
        let json = r#"[
            {"name": "DP-1", "x": 100, "y": 0, "width": 1920, "height": 1080, "refreshRate": 60.0, "focused": false},
            {"name": "DP-2", "x": 2020, "y": 0, "width": 1920, "height": 1080, "refreshRate": 60.0, "focused": true}
        ]"#;
        let d = to_displays(parse_monitors(json).expect("parses"));
        assert!(!d[0].primary);
        assert!(d[1].primary);
        assert_eq!(
            d[0].label, "DP-1",
            "no model or description: connector name"
        );
    }

    #[test]
    fn bad_json_says_what_hyprctl_said() {
        let err = parse_monitors("HYPRLAND_INSTANCE_SIGNATURE not set! (is hyprland running?)")
            .expect_err("not JSON");
        assert!(format!("{err:#}").contains("HYPRLAND_INSTANCE_SIGNATURE"));
    }

    #[test]
    fn mode_strings() {
        assert_eq!(
            parse_mode("2560x1440@165.00Hz"),
            Some(Mode::new(2560, 1440, 165.0))
        );
        assert_eq!(
            parse_mode("3840x2160@119.88Hz"),
            Some(Mode::new(3840, 2160, 119.88))
        );
        assert_eq!(parse_mode("1920x1080i@60.00Hz"), None);
        assert_eq!(parse_mode("garbage"), None);
        assert_eq!(parse_mode("0x0@60Hz"), None);
    }

    #[test]
    fn number_formatting() {
        assert_eq!(rate_text(60000), "60");
        assert_eq!(rate_text(59940), "59.94");
        assert_eq!(rate_text(143973), "143.973");
        assert_eq!(rate_text(499910), "499.91");
        assert_eq!(scale_text(100), "1");
        assert_eq!(scale_text(125), "1.25");
        assert_eq!(scale_text(150), "1.5");
        assert_eq!(scale_text(300), "3");
    }

    #[test]
    fn builds_rules() {
        let (d, descs) = sample();
        let mut main = Target::from_display(&d[0]);
        main.hdr = Some(false);
        main.scale = Some(100);
        main.primary = false;
        let mut second = Target::from_display(&d[1]);
        second.rotation = 270;
        second.primary = true;
        let mut tv = Target::from_display(&d[2]);
        tv.enabled = false;
        let plan = plan(&[main, second, tv], &d, &descs).expect("plan");
        assert_eq!(
            plan.keywords,
            vec![
                "keyword monitor desc:ASUSTek COMPUTER INC ROG PG27AQDP R9LMQS046789,2560x1440@499.91,0x0,1,transform,0",
                "keyword monitor desc:LG Electronics LG ULTRAGEAR 309NTAB1C234,2560x1440@143.97,2560x-560,1,transform,3",
                "keyword monitor desc:Samsung Electric Company QN90D,disable",
            ]
        );
        assert_eq!(plan.focus.as_deref(), Some("DP-2"));
    }

    #[test]
    fn hdr_on_and_left_alone() {
        let (d, descs) = sample();
        // Main is in HDR now; hdr None keeps it on.
        let mut main = Target::from_display(&d[0]);
        main.hdr = None;
        // The TV comes on in HDR at a slightly different rate than it lists.
        let mut tv = Target::from_display(&d[2]);
        tv.enabled = true;
        tv.x = 2560;
        tv.mode = Some(Mode::new(3840, 2160, 119.9));
        tv.hdr = Some(true);
        tv.scale = Some(300);
        let plan = plan(&[main, tv], &d, &descs).expect("plan");
        assert_eq!(
            plan.keywords,
            vec![
                "keyword monitor desc:ASUSTek COMPUTER INC ROG PG27AQDP R9LMQS046789,2560x1440@499.91,0x0,1.25,transform,0,bitdepth,10,cm,hdr",
                "keyword monitor desc:Samsung Electric Company QN90D,3840x2160@119.88,2560x0,3,transform,0,bitdepth,10,cm,hdr",
            ]
        );
        assert_eq!(plan.focus.as_deref(), Some("DP-1"));
    }

    #[test]
    fn falls_back_to_connector_name() {
        let (mut d, mut descs) = sample();
        // Two identical monitors without serials share a description.
        descs[1].1 = descs[0].1.clone();
        // And one with no mode picked gets "preferred".
        d[0].modes.clear();
        let mut a = Target::from_display(&d[0]);
        a.mode = None;
        let b = Target::from_display(&d[1]);
        let plan = plan(&[a, b], &d, &descs).expect("plan");
        assert!(
            plan.keywords[0].starts_with("keyword monitor DP-1,preferred,0x0,"),
            "{}",
            plan.keywords[0]
        );
        assert!(plan.keywords[1].starts_with("keyword monitor DP-2,"));

        let descs = vec![("DP-1".to_string(), "Odd, Name".to_string())];
        assert_eq!(selector("DP-1", &descs), "DP-1");
        let descs = vec![("DP-1".to_string(), String::new())];
        assert_eq!(selector("DP-1", &descs), "DP-1");
    }

    #[test]
    fn refuses_bad_plans() {
        let (d, descs) = sample();
        let mut off: Vec<Target> = d.iter().map(Target::from_display).collect();
        for t in &mut off {
            t.enabled = false;
        }
        let err = plan(&off, &d, &descs).expect_err("all off");
        assert!(err.to_string().contains("every display"));

        let mut gone = Target::from_display(&d[0]);
        gone.key = "DP-9".into();
        gone.label = "Old monitor".into();
        let err = plan(&[gone], &d, &descs).expect_err("unknown");
        assert!(err.to_string().contains("Old monitor isn't connected"));

        let mut big = Target::from_display(&d[1]);
        big.mode = Some(Mode::new(3840, 2160, 60.0));
        let err = plan(&[big], &d, &descs).expect_err("no such size");
        assert!(err.to_string().contains("no 3840x2160 mode"));

        // Turning one off is fine while another display stays on untouched.
        let mut tv_off = Target::from_display(&d[1]);
        tv_off.enabled = false;
        assert!(plan(&[tv_off], &d, &descs).is_ok());
    }

    #[test]
    fn checks_hyprctl_answers() {
        assert!(check_ok("ok\n\nok\n").is_ok());
        assert!(check_ok("").is_ok());
        let err = check_ok("ok\ninvalid monitor rule\n").expect_err("error line");
        assert!(err.to_string().contains("invalid monitor rule"));
    }

    #[test]
    fn strips_connector_from_old_descriptions() {
        assert_eq!(
            clean_description("LG Electronics LG ULTRAGEAR 309NTAB1C234 (DP-2)", "DP-2"),
            "LG Electronics LG ULTRAGEAR 309NTAB1C234"
        );
        assert_eq!(clean_description("Foo Bar", "DP-2"), "Foo Bar");
    }
}
