//! Default audio output and input on Linux through `pactl`. Works on PulseAudio and on
//! PipeWire with pipewire-pulse (the default on most current distros).
//!
//! - Lists sinks with `pactl list sinks` (Name and Description). pactl
//!   translates its output, so it runs with `LC_ALL=C` to keep the English
//!   field names.
//! - Reads the default with `pactl get-default-sink`, falling back to the
//!   "Default Sink" line of `pactl info` on pactl older than 15.
//! - Sets it with `pactl set-default-sink`, then moves playing streams over
//!   with `pactl move-sink-input`, since changing the default alone leaves
//!   them on the old device. A stream that refuses to move is skipped.
//! - Inputs are the same with "source" for "sink". The ".monitor" sources
//!   (a recording of an output) are left out.

use super::{Audio, AudioDevice, Flow};
use anyhow::{Result, anyhow, bail};
use std::io::ErrorKind;
use std::process::Command;

pub struct Pactl;

impl Pactl {
    pub fn new() -> Pactl {
        Pactl
    }
}

impl Default for Pactl {
    fn default() -> Self {
        Self::new()
    }
}

fn run(args: &[&str]) -> Result<String> {
    // On a helper thread with a time limit: a hung sound server must not hold
    // up the "keep this?" countdown.
    let mut cmd = Command::new("pactl");
    cmd.args(args).env("LC_ALL", "C");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(cmd.output()));
    let out = rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .map_err(|_| anyhow!("the sound server doesn't answer"))?
        .map_err(|e| {
            if e.kind() == ErrorKind::NotFound {
                anyhow!(
                    "pactl wasn't found; install it (the package is usually pulseaudio-utils or libpulse)"
                )
            } else {
                anyhow!("couldn't run pactl: {e}")
            }
        })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let msg = stderr.trim();
        if msg.contains("Connection refused") || msg.contains("Connection failure") {
            bail!("pactl can't reach the sound server ({msg}); is PulseAudio or PipeWire running?");
        }
        bail!("pactl {} failed: {msg}", args.join(" "));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// What pactl calls the devices: in its commands and in its output.
fn words(flow: Flow) -> (&'static str, &'static str) {
    match flow {
        Flow::Output => ("sink", "Sink"),
        Flow::Input => ("source", "Source"),
    }
}

/// Parses `pactl list sinks` or `sources`: one block per "Sink #N", with
/// "Name:" and "Description:" one tab in.
fn parse_devices(text: &str, flow: Flow) -> Vec<AudioDevice> {
    let head = format!("{} #", words(flow).1);
    let mut out: Vec<AudioDevice> = Vec::new();
    let mut in_sink = false;
    for line in text.lines() {
        if !line.starts_with([' ', '\t']) {
            in_sink = line.starts_with(&head);
            if in_sink {
                out.push(AudioDevice {
                    id: String::new(),
                    name: String::new(),
                });
            }
            continue;
        }
        // Only top-level fields; properties two tabs in also have names.
        if !in_sink || line.starts_with("\t\t") || line.starts_with("\t ") {
            continue;
        }
        let Some(dev) = out.last_mut() else {
            continue;
        };
        let field = line.trim();
        if let Some(v) = field.strip_prefix("Name:") {
            dev.id = v.trim().to_string();
        } else if let Some(v) = field.strip_prefix("Description:") {
            dev.name = v.trim().to_string();
        }
    }
    out.retain(|d| !d.id.is_empty() && !(flow == Flow::Input && d.id.ends_with(".monitor")));
    for d in &mut out {
        if d.name.is_empty() {
            d.name = d.id.clone();
        }
    }
    out
}

/// The "Default Sink:" or "Default Source:" line of `pactl info`.
fn default_from_info(text: &str, flow: Flow) -> Option<String> {
    let field = format!("Default {}:", words(flow).1);
    text.lines()
        .find_map(|l| l.trim().strip_prefix(&field))
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty() && !v.starts_with('@'))
}

/// Stream ids from `pactl list short sink-inputs` or `source-outputs`
/// (first column).
fn stream_ids(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|id| id.bytes().all(|b| b.is_ascii_digit()))
        .map(str::to_string)
        .collect()
}

impl Audio for Pactl {
    fn list(&self, flow: Flow) -> Result<Vec<AudioDevice>> {
        let what = format!("{}s", words(flow).0);
        Ok(parse_devices(&run(&["list", &what])?, flow))
    }

    fn default_id(&self, flow: Flow) -> Result<Option<String>> {
        match run(&[&format!("get-default-{}", words(flow).0)]) {
            Ok(text) => {
                let name = text.trim();
                Ok((!name.is_empty() && !name.starts_with('@')).then(|| name.to_string()))
            }
            // pactl before 15 doesn't have get-default-sink.
            Err(_) => Ok(default_from_info(&run(&["info"])?, flow)),
        }
    }

    fn set_default(&self, flow: Flow, id: &str) -> Result<()> {
        let dev = words(flow).0;
        if id.trim().is_empty() {
            bail!("no audio {} given", flow.word());
        }
        run(&[&format!("set-default-{dev}"), id])
            .map_err(|e| anyhow!("couldn't make {id} the default audio {}: {e}", flow.word()))?;
        // Not fatal: some streams are pinned to their device and refuse to move.
        let stream = match flow {
            Flow::Output => "sink-input",
            Flow::Input => "source-output",
        };
        if let Ok(text) = run(&["list", "short", &format!("{stream}s")]) {
            for s in stream_ids(&text) {
                let _ = run(&[&format!("move-{stream}"), &s, id]);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `LC_ALL=C pactl list sinks` on PipeWire 1.2, trimmed: onboard audio,
    /// a TV over HDMI, and a sink with no description.
    const SINKS: &str = "Sink #47
\tState: SUSPENDED
\tName: alsa_output.pci-0000_0c_00.4.analog-stereo
\tDescription: Starship/Matisse HD Audio Controller Analog Stereo
\tDriver: PipeWire
\tSample Specification: s32le 2ch 48000Hz
\tChannel Map: front-left,front-right
\tOwner Module: 4294967295
\tMute: no
\tVolume: front-left: 32768 /  50% / -18.06 dB,   front-right: 32768 /  50% / -18.06 dB
\t        balance 0.00
\tBase Volume: 65536 / 100% / 0.00 dB
\tMonitor Source: alsa_output.pci-0000_0c_00.4.analog-stereo.monitor
\tLatency: 0 usec, configured 0 usec
\tFlags: HARDWARE HW_MUTE_CTRL HW_VOLUME_CTRL DECIBEL_VOLUME LATENCY
\tProperties:
\t\talsa.card = \"2\"
\t\tdevice.description = \"Starship/Matisse HD Audio Controller Analog Stereo\"
\t\tnode.name = \"alsa_output.pci-0000_0c_00.4.analog-stereo\"
\tPorts:
\t\tanalog-output-lineout: Line Out (type: Line, priority: 9000, availability unknown)
\tActive Port: analog-output-lineout
\tFormats:
\t\tpcm

Sink #63
\tState: RUNNING
\tName: alsa_output.pci-0000_0a_00.1.hdmi-stereo
\tDescription: Navi 31 HDMI/DP Audio Digital Stereo (HDMI)
\tDriver: PipeWire
\tProperties:
\t\tdevice.description = \"Navi 31 HDMI/DP Audio\"
\t\tName: not a field
\tActive Port: hdmi-output-0

Sink #70
\tState: IDLE
\tName: bluez_output.AC_80_0A_12_34_56.1
\tDriver: PipeWire
";

    #[test]
    fn reads_sinks() {
        let s = parse_devices(SINKS, Flow::Output);
        assert_eq!(
            s,
            vec![
                AudioDevice {
                    id: "alsa_output.pci-0000_0c_00.4.analog-stereo".into(),
                    name: "Starship/Matisse HD Audio Controller Analog Stereo".into(),
                },
                AudioDevice {
                    id: "alsa_output.pci-0000_0a_00.1.hdmi-stereo".into(),
                    name: "Navi 31 HDMI/DP Audio Digital Stereo (HDMI)".into(),
                },
                AudioDevice {
                    id: "bluez_output.AC_80_0A_12_34_56.1".into(),
                    name: "bluez_output.AC_80_0A_12_34_56.1".into(),
                },
            ]
        );
    }

    #[test]
    fn reads_sources_without_monitors() {
        let text = "Source #47
\tName: alsa_output.pci-0000_0c_00.4.analog-stereo.monitor
\tDescription: Monitor of Starship/Matisse
Source #51
\tName: alsa_input.usb-fifine.mono
\tDescription: fifine Microphone Mono
";
        let s = parse_devices(text, Flow::Input);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].name, "fifine Microphone Mono");
    }

    #[test]
    fn empty_and_odd_input() {
        assert!(parse_devices("", Flow::Output).is_empty());
        assert!(parse_devices("Source #1\n\tName: mic\n", Flow::Output).is_empty());
        assert!(parse_devices("Sink #1\n\tState: IDLE\n", Flow::Output).is_empty());
    }

    #[test]
    fn default_sink_from_info() {
        let info = "Server String: /run/user/1000/pulse/native
Library Protocol Version: 35
Server Name: PulseAudio (on PipeWire 1.2.7)
Default Sink: alsa_output.pci-0000_0a_00.1.hdmi-stereo
Default Source: alsa_input.usb-mic.analog-stereo
";
        assert_eq!(
            default_from_info(info, Flow::Output).as_deref(),
            Some("alsa_output.pci-0000_0a_00.1.hdmi-stereo")
        );
        assert_eq!(
            default_from_info(info, Flow::Input).as_deref(),
            Some("alsa_input.usb-mic.analog-stereo")
        );
        assert_eq!(default_from_info("Server Name: x\n", Flow::Output), None);
    }

    #[test]
    fn stream_list() {
        let short = "112\t63\t111\tPipeWire\tfloat32le 2ch 48000Hz
130\t47\t129\tPipeWire\ts16le 2ch 44100Hz

";
        assert_eq!(stream_ids(short), vec!["112", "130"]);
        assert!(stream_ids("").is_empty());
        assert!(stream_ids("Failure: x").is_empty());
    }
}
