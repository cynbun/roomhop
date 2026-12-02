//! X11 backend on the `xrandr` command.
//!
//! Reading: `xrandr --query --prop` lists every output with its state, its
//! modes and its properties. Identity (make, product code, serial, model
//! name) comes from the EDID property, parsed with [`crate::edid`]. The
//! output name ("DP-1", "HDMI-A-0") is the key and the port.
//!
//! Writing: one `xrandr` call with an `--output` block per display, so the
//! whole change happens at once.
//!
//! What works and what doesn't:
//! - Rotation names map to clockwise degrees: normal = 0, right = 90,
//!   inverted = 180, left = 270 (xrandr's "left" turns the picture a quarter
//!   turn counter-clockwise). Reflections (`--reflect`) aren't read or kept.
//! - No HDR: X11 has no HDR output path.
//! - No scaling: X11 has one DPI for the whole screen. `xrandr --scale`
//!   stretches the framebuffer instead, which blurs, so we don't use it.
//!   `scale` is always None and `scales` empty.
//! - X11 can't place a screen left of or above 0,0. When a profile has
//!   negative positions (for example one made on Windows), everything is
//!   shifted so the top-left screen sits at 0,0.
//! - Only outputs xrandr calls "connected" are listed. Interlaced and custom
//!   named modes ("1920x1080i", "1920x1080_75.00") are skipped.

use super::Backend;
use crate::edid;
use crate::model::{Display, Identity, Mode, Target, clean_rotation, closest_mode, sort_modes};
use anyhow::{Context, Result, anyhow, bail};
use std::io::ErrorKind;
use std::process::Command;

pub struct Xrandr;

impl Xrandr {
    pub fn new() -> Xrandr {
        Xrandr
    }
}

impl Default for Xrandr {
    fn default() -> Self {
        Self::new()
    }
}

fn run(args: &[String]) -> Result<String> {
    let out = Command::new("xrandr").args(args).output().map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            anyhow!(
                "xrandr wasn't found; install it (the package is usually xrandr, xorg-xrandr or x11-xserver-utils)"
            )
        } else {
            anyhow!("couldn't run xrandr: {e}")
        }
    })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let msg = stderr.trim();
        if msg.contains("Can't open display") {
            bail!("xrandr can't reach the X server ({msg}); is DISPLAY set?");
        }
        bail!("xrandr {} failed: {msg}", args.join(" "));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn read_outputs() -> Result<Vec<Display>> {
    let args = ["--query".to_string(), "--prop".to_string()];
    let text = run(&args)?;
    Ok(parse(&text))
}

/// One output while we read its block.
#[derive(Default)]
struct Output {
    name: String,
    connected: bool,
    primary: bool,
    /// x, y, width, height as placed on the screen (after rotation).
    geometry: Option<(i32, i32, u32, u32)>,
    rotation: u16,
    modes: Vec<Mode>,
    current: Option<Mode>,
    preferred: Option<Mode>,
    edid_hex: String,
}

/// "2560x1440+0+0" to (x, y, width, height).
fn parse_geometry(s: &str) -> Option<(i32, i32, u32, u32)> {
    let split = s.find(['+', '-'])?;
    let (size, pos) = s.split_at(split);
    let (w, h) = size.split_once('x')?;
    // pos looks like "+0+0" or "+2560-100": two signed numbers.
    let second = pos[1..].find(['+', '-'])? + 1;
    let (x, y) = pos.split_at(second);
    Some((
        x.parse().ok()?,
        y.parse().ok()?,
        w.parse().ok()?,
        h.parse().ok()?,
    ))
}

fn rotation_from_word(w: &str) -> Option<u16> {
    match w {
        "normal" => Some(0),
        "right" => Some(90),
        "inverted" => Some(180),
        "left" => Some(270),
        _ => None,
    }
}

fn rotation_word(deg: u16) -> &'static str {
    match clean_rotation(deg) {
        90 => "right",
        180 => "inverted",
        270 => "left",
        _ => "normal",
    }
}

/// "DP-1 connected primary 2560x1440+0+0 left (normal left ...) 597mm x 336mm"
fn parse_header(line: &str) -> Option<Output> {
    let mut words = line.split_whitespace().peekable();
    let name = words.next()?.to_string();
    let status = words.next()?;
    if !matches!(status, "connected" | "disconnected" | "unknown") {
        return None;
    }
    if status == "unknown" {
        // "unknown connection"
        words.next();
    }
    let mut out = Output {
        name,
        ..Output::default()
    };
    if words.peek() == Some(&"primary") {
        out.primary = true;
        words.next();
    }
    if let Some(g) = words.peek().and_then(|w| parse_geometry(w)) {
        out.geometry = Some(g);
        words.next();
    }
    if let Some(r) = words.peek().and_then(|w| rotation_from_word(w)) {
        out.rotation = r;
    }
    // Some drivers can't tell; count it as connected when it's showing a picture.
    out.connected = status == "connected" || (status == "unknown" && out.geometry.is_some());
    Some(out)
}

/// "   2560x1440     59.95*+ 143.97   120.00  " into the output's modes.
fn parse_mode_line(line: &str, out: &mut Output) {
    let mut words = line.split_whitespace();
    let Some(name) = words.next() else {
        return;
    };
    let Some((w, h)) = name.split_once('x') else {
        return;
    };
    // Plain "WxH" only: skips "1920x1080i" and custom names like "1920x1080_75.00".
    let (Ok(w), Ok(h)) = (w.parse::<u32>(), h.parse::<u32>()) else {
        return;
    };
    if w == 0 || h == 0 {
        return;
    }
    let mut last: Option<Mode> = None;
    for word in words {
        let flags: String = word.chars().filter(|c| *c == '*' || *c == '+').collect();
        let number = word.trim_end_matches(['*', '+']);
        let mode = if number.is_empty() {
            // A flag on its own after the rate: "60.00 +".
            last
        } else {
            match number.parse::<f64>() {
                Ok(hz) if hz.is_finite() && hz > 0.0 => {
                    let m = Mode::new(w, h, hz);
                    out.modes.push(m);
                    last = Some(m);
                    Some(m)
                }
                _ => None,
            }
        };
        if let Some(m) = mode {
            if flags.contains('*') {
                out.current = Some(m);
            }
            if flags.contains('+') && out.preferred.is_none() {
                out.preferred = Some(m);
            }
        }
    }
}

fn is_hex(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn tech_from_connector(name: &str) -> &'static str {
    let n = name.to_ascii_uppercase();
    if n.starts_with("EDP") || n.starts_with("LVDS") || n.starts_with("DSI") {
        "Internal"
    } else if n.starts_with("DP") || n.starts_with("DISPLAYPORT") {
        "DisplayPort"
    } else if n.starts_with("HDMI") {
        "HDMI"
    } else if n.starts_with("DVI") {
        "DVI"
    } else if n.starts_with("VGA") {
        "VGA"
    } else if n.starts_with("VIRTUAL") {
        "Virtual"
    } else {
        ""
    }
}

/// Parses all of `xrandr --query --prop`. Outputs that aren't connected are
/// left out.
fn parse(text: &str) -> Vec<Display> {
    let mut outputs: Vec<Output> = Vec::new();
    let mut in_edid = false;
    for line in text.lines() {
        if line.starts_with("Screen ") {
            continue;
        }
        if !line.starts_with([' ', '\t']) {
            in_edid = false;
            if let Some(o) = parse_header(line) {
                outputs.push(o);
            }
            continue;
        }
        let Some(out) = outputs.last_mut() else {
            continue;
        };
        let trimmed = line.trim();
        if line.starts_with('\t') {
            if in_edid && line.starts_with("\t\t") && is_hex(trimmed) {
                out.edid_hex.push_str(trimmed);
                continue;
            }
            in_edid = trimmed == "EDID:";
            continue;
        }
        in_edid = false;
        parse_mode_line(line, out);
    }
    outputs
        .into_iter()
        .filter(|o| o.connected)
        .map(to_display)
        .collect()
}

fn to_display(o: Output) -> Display {
    let edid = edid::parse(&edid::from_hex(&o.edid_hex)).unwrap_or_default();
    let mut modes = o.modes.clone();
    sort_modes(&mut modes);
    modes.dedup();
    let preferred = o.preferred.or(edid.preferred);
    let current = match (o.current, o.geometry) {
        (Some(m), Some(_)) => Some(m),
        // On, but the current mode isn't in the list: go by the geometry.
        (None, Some((_, _, w, h))) => {
            let (w, h) = if o.rotation == 90 || o.rotation == 270 {
                (h, w)
            } else {
                (w, h)
            };
            modes
                .iter()
                .find(|m| m.width == w && m.height == h)
                .copied()
        }
        _ => None,
    };
    let enabled = o.geometry.is_some();
    let (x, y) = o.geometry.map(|(x, y, _, _)| (x, y)).unwrap_or((0, 0));
    let label = if edid.name.is_empty() {
        o.name.clone()
    } else {
        edid.name.clone()
    };
    Display {
        key: o.name.clone(),
        id: Identity {
            make: edid.make,
            product: edid.product,
            serial: edid.serial,
            name: edid.name,
            port: o.name.clone(),
        },
        label,
        connected: true,
        enabled,
        primary: enabled && o.primary,
        x,
        y,
        mode: current.or(preferred).or_else(|| modes.first().copied()),
        rotation: if enabled { o.rotation } else { 0 },
        hdr: None,
        scale: None,
        scales: Vec::new(),
        modes,
        preferred,
        tech: tech_from_connector(&o.name).to_string(),
    }
}

/// Refresh rate for `--rate` with up to three decimals: 60, 59.94, 143.973.
fn rate_text(mhz: u32) -> String {
    let s = format!("{}.{:03}", mhz / 1000, mhz % 1000);
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// The arguments for one `xrandr` call that makes the displays look like
/// `targets`. Pure, so it's tested without an X server.
fn build_args(targets: &[Target], current: &[Display]) -> Result<Vec<String>> {
    let untouched: Vec<&Display> = current
        .iter()
        .filter(|d| d.enabled && !targets.iter().any(|t| t.key == d.key))
        .collect();
    if untouched.is_empty() && !targets.iter().any(|t| t.enabled) {
        bail!("refusing to turn off every display");
    }
    for t in targets {
        if !current.iter().any(|d| d.key == t.key) {
            bail!("{} isn't connected any more", t.label);
        }
    }
    // X11 needs the top-left corner at 0,0 or above; shift if anything is
    // left of or above it.
    let positions = targets
        .iter()
        .filter(|t| t.enabled)
        .map(|t| (t.x, t.y))
        .chain(untouched.iter().map(|d| (d.x, d.y)));
    let (min_x, min_y) = positions.fold((0, 0), |(mx, my), (x, y)| (mx.min(x), my.min(y)));
    let (dx, dy) = (-min_x, -min_y);

    let mut args: Vec<String> = Vec::new();
    let mut primary_done = false;
    for t in targets.iter().filter(|t| t.enabled) {
        let Some(d) = current.iter().find(|d| d.key == t.key) else {
            continue;
        };
        args.extend(["--output".to_string(), t.key.clone()]);
        match t.mode {
            None => args.push("--auto".into()),
            Some(want) => {
                let m = if d.modes.is_empty() {
                    want
                } else {
                    closest_mode(&d.modes, want.width, want.height, want.refresh_mhz).ok_or_else(
                        || anyhow!("{} has no {}x{} mode", t.label, want.width, want.height),
                    )?
                };
                args.extend([
                    "--mode".to_string(),
                    format!("{}x{}", m.width, m.height),
                    "--rate".to_string(),
                    rate_text(m.refresh_mhz),
                ]);
            }
        }
        args.extend([
            "--pos".to_string(),
            format!("{}x{}", t.x + dx, t.y + dy),
            "--rotate".to_string(),
            rotation_word(t.rotation).to_string(),
        ]);
        if t.primary && !primary_done {
            args.push("--primary".into());
            primary_done = true;
        }
    }
    if dx != 0 || dy != 0 {
        for d in &untouched {
            args.extend([
                "--output".to_string(),
                d.key.clone(),
                "--pos".to_string(),
                format!("{}x{}", d.x + dx, d.y + dy),
            ]);
        }
    }
    for t in targets.iter().filter(|t| !t.enabled) {
        args.extend(["--output".to_string(), t.key.clone(), "--off".to_string()]);
    }
    Ok(args)
}

fn rescue_args(current: &[Display]) -> Vec<String> {
    if current.is_empty() {
        return vec!["--auto".into()];
    }
    current
        .iter()
        .flat_map(|d| ["--output".to_string(), d.key.clone(), "--auto".to_string()])
        .collect()
}

impl Backend for Xrandr {
    fn name(&self) -> &'static str {
        "X11"
    }

    fn query(&self) -> Result<Vec<Display>> {
        read_outputs()
    }

    fn apply(&self, targets: &[Target]) -> Result<()> {
        let current = read_outputs()?;
        let args = build_args(targets, &current)?;
        if args.is_empty() {
            return Ok(());
        }
        run(&args).map(|_| ())
    }

    fn rescue(&self) -> Result<()> {
        // If reading fails, plain `xrandr --auto` still turns on what's connected.
        let current = read_outputs().unwrap_or_default();
        run(&rescue_args(&current))
            .map(|_| ())
            .context("couldn't turn the displays back on")
    }

    fn describe(&self, targets: &[Target]) -> Result<Vec<String>> {
        let current = read_outputs()?;
        let args = build_args(targets, &current)?;
        Ok(vec![format!("xrandr {}", args.join(" "))])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// xrandr indents EDID hex in lines of 32 digits under two tabs.
    fn edid_block(bytes: &[u8]) -> String {
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let mut s = String::from("\tEDID: \n");
        for chunk in hex.as_bytes().chunks(32) {
            s.push_str("\t\t");
            s.push_str(&String::from_utf8_lossy(chunk));
            s.push('\n');
        }
        s
    }

    /// Output of `xrandr --query --prop` on an AMD card, trimmed: a primary
    /// 1440p screen, a second one rotated to portrait, an HDMI TV that's
    /// connected but off, and an empty port.
    fn sample() -> String {
        let edid = edid_block(&crate::edid::tests::sample());
        let lines = [
            "Screen 0: minimum 320 x 200, current 4000 x 2560, maximum 16384 x 16384",
            "DisplayPort-0 connected primary 2560x1440+0+560 (normal left inverted right x axis y axis) 597mm x 336mm",
            edid.trim_end(),
            "\tvrr_capable: 1 ",
            "\t\trange: (0, 1)",
            "\tmax bpc: 8 ",
            "\t\trange: (8, 16)",
            "\tsubconnector: Native ",
            "\t\tsupported: Unknown, VGA, DVI-D, HDMI, DP, Wireless, Native",
            "\tnon-desktop: 0 ",
            "\t\trange: (0, 1)",
            "   2560x1440     59.95 +  165.00*  143.97   120.00  ",
            "   1920x1080     60.00    59.94    50.00  ",
            "   1920x1080i    60.00    50.00  ",
            "   1280x720      60.00    59.94  ",
            "DisplayPort-1 connected 1440x2560+2560+0 left (normal left inverted right x axis y axis) 597mm x 336mm",
            "\tnon-desktop: 0 ",
            "\t\trange: (0, 1)",
            "   2560x1440     59.95*+ 143.97  ",
            "   1920x1080     60.00  ",
            "HDMI-A-0 connected (normal left inverted right x axis y axis)",
            "\tEDID: ",
            "\t\t00ffffffffffff00",
            "\tnon-desktop: 0 ",
            "   3840x2160     60.00 +  119.88    59.94    30.00  ",
            "   1920x1080_75.00  74.91  ",
            "   1920x1080    119.88    60.00  ",
            "DisplayPort-2 disconnected (normal left inverted right x axis y axis)",
            "\tnon-desktop: 0 ",
            "\t\trange: (0, 1)",
        ];
        let mut s = lines.join("\n");
        s.push('\n');
        s
    }

    #[test]
    fn reads_outputs() {
        let d = parse(&sample());
        assert_eq!(d.len(), 3, "the disconnected port is left out");

        let main = &d[0];
        assert_eq!(main.key, "DisplayPort-0");
        assert_eq!(main.id.make, "GSM");
        assert_eq!(main.id.product, 0x5b7f);
        assert_eq!(main.id.serial, "309NTAB1C234");
        assert_eq!(main.id.name, "LG ULTRAGEAR");
        assert_eq!(main.id.port, "DisplayPort-0");
        assert_eq!(main.label, "LG ULTRAGEAR");
        assert!(main.connected && main.enabled && main.primary);
        assert_eq!((main.x, main.y), (0, 560));
        assert_eq!(main.mode, Some(Mode::new(2560, 1440, 165.0)));
        assert_eq!(main.preferred, Some(Mode::new(2560, 1440, 59.95)));
        assert_eq!(main.rotation, 0);
        assert_eq!(main.hdr, None);
        assert_eq!(main.scale, None);
        assert!(main.scales.is_empty());
        assert_eq!(main.tech, "DisplayPort");
        // 4 + 3 + 2 progressive modes; the interlaced line is skipped.
        assert_eq!(main.modes.len(), 9);
        assert_eq!(main.modes[0], Mode::new(2560, 1440, 165.0));

        let side = &d[1];
        assert_eq!(side.rotation, 270);
        assert!(!side.primary);
        assert_eq!((side.x, side.y), (2560, 0));
        assert_eq!(side.mode, Some(Mode::new(2560, 1440, 59.95)));
        assert_eq!(side.label, "DisplayPort-1", "no EDID: output name");
        assert_eq!(side.id.make, "");
        assert_eq!(side.desktop_size(), (1440, 2560));

        let tv = &d[2];
        assert!(tv.connected && !tv.enabled && !tv.primary);
        assert_eq!(tv.tech, "HDMI");
        assert_eq!(tv.mode, Some(Mode::new(3840, 2160, 60.0)), "off: preferred");
        assert_eq!(tv.id.make, "", "a cut-off EDID gives no identity");
        assert!(
            !tv.modes.iter().any(|m| m.refresh_mhz == 74910),
            "custom mode names are skipped"
        );
    }

    #[test]
    fn header_lines() {
        let o = parse_header(
            "DP-1 connected primary 2560x1440+0+0 (normal left inverted right x axis y axis) 597mm x 336mm",
        )
        .expect("header");
        assert!(o.connected && o.primary);
        assert_eq!(o.geometry, Some((0, 0, 2560, 1440)));

        let o = parse_header(
            "DP-2 connected 1080x1920+2560+0 right X axis (normal left inverted right x axis y axis) 0mm x 0mm",
        )
        .expect("header");
        assert_eq!(o.rotation, 90);
        assert_eq!(o.geometry, Some((2560, 0, 1080, 1920)));

        let o = parse_header("VIRTUAL1 unknown connection 1024x768+0+0 (normal) 0mm x 0mm")
            .expect("header");
        assert!(o.connected);

        assert!(parse_header("Screen 0: minimum 8 x 8").is_none());
    }

    #[test]
    fn geometry() {
        assert_eq!(parse_geometry("2560x1440+0+0"), Some((0, 0, 2560, 1440)));
        assert_eq!(
            parse_geometry("1920x1080+2560-100"),
            Some((2560, -100, 1920, 1080))
        );
        assert_eq!(parse_geometry("(normal"), None);
        assert_eq!(parse_geometry("2560x1440"), None);
    }

    #[test]
    fn mode_line_flags() {
        let mut o = Output::default();
        parse_mode_line("   3840x2160     60.00 +  119.88*   59.94  ", &mut o);
        assert_eq!(o.modes.len(), 3);
        assert_eq!(o.preferred, Some(Mode::new(3840, 2160, 60.0)));
        assert_eq!(o.current, Some(Mode::new(3840, 2160, 119.88)));

        let mut o = Output::default();
        parse_mode_line("   1920x1080i    60.00  ", &mut o);
        parse_mode_line("   nonsense here", &mut o);
        assert!(o.modes.is_empty());
    }

    #[test]
    fn builds_one_call() {
        let d = parse(&sample());
        let mut main = Target::from_display(&d[0]);
        main.primary = false;
        let mut side = Target::from_display(&d[1]);
        side.enabled = false;
        let mut tv = Target::from_display(&d[2]);
        tv.enabled = true;
        tv.primary = true;
        tv.x = 2560;
        tv.y = 0;
        tv.mode = Some(Mode::new(3840, 2160, 119.9));
        let args = build_args(&[main, side, tv], &d).expect("args");
        assert_eq!(
            args.join(" "),
            "--output DisplayPort-0 --mode 2560x1440 --rate 165 --pos 0x560 --rotate normal \
             --output HDMI-A-0 --mode 3840x2160 --rate 119.88 --pos 2560x0 --rotate normal --primary \
             --output DisplayPort-1 --off"
        );
    }

    #[test]
    fn shifts_negative_positions() {
        let d = parse(&sample());
        // A profile from Windows: second screen above the main one.
        let mut main = Target::from_display(&d[0]);
        main.x = 0;
        main.y = 0;
        main.rotation = 180;
        let mut tv = Target::from_display(&d[2]);
        tv.enabled = true;
        tv.x = -3840;
        tv.y = -1440;
        tv.mode = None;
        // DisplayPort-1 isn't in the targets and stays on, so it moves too.
        let args = build_args(&[main, tv], &d).expect("args");
        assert_eq!(
            args.join(" "),
            "--output DisplayPort-0 --mode 2560x1440 --rate 165 --pos 3840x1440 --rotate inverted --primary \
             --output HDMI-A-0 --auto --pos 0x0 --rotate normal \
             --output DisplayPort-1 --pos 6400x1440"
        );
    }

    #[test]
    fn refuses_bad_plans() {
        let d = parse(&sample());
        let all_off: Vec<Target> = d
            .iter()
            .map(|x| Target {
                enabled: false,
                ..Target::from_display(x)
            })
            .collect();
        let err = build_args(&all_off, &d).expect_err("all off");
        assert!(err.to_string().contains("every display"));

        let mut gone = Target::from_display(&d[0]);
        gone.key = "DP-7".into();
        gone.label = "Old TV".into();
        let err = build_args(&[gone], &d).expect_err("unknown");
        assert!(err.to_string().contains("Old TV isn't connected"));

        let mut big = Target::from_display(&d[1]);
        big.mode = Some(Mode::new(5120, 1440, 60.0));
        let err = build_args(&[big], &d).expect_err("no such size");
        assert!(err.to_string().contains("no 5120x1440 mode"));
    }

    #[test]
    fn rescue_turns_everything_on() {
        let d = parse(&sample());
        assert_eq!(
            rescue_args(&d).join(" "),
            "--output DisplayPort-0 --auto --output DisplayPort-1 --auto --output HDMI-A-0 --auto"
        );
        assert_eq!(rescue_args(&[]), vec!["--auto".to_string()]);
    }

    #[test]
    fn rotation_round_trip() {
        for deg in [0, 90, 180, 270] {
            assert_eq!(rotation_from_word(rotation_word(deg)), Some(deg));
        }
        assert_eq!(rate_text(59950), "59.95");
        assert_eq!(rate_text(165000), "165");
    }
}
