//! Default sound output and input (microphone) switching, so a profile can
//! send sound to the TV along with the picture.
//!
//! - Windows: IMMDeviceEnumerator to list, IPolicyConfig to switch.
//! - Linux: `pactl`, which works on PulseAudio and on PipeWire through
//!   pipewire-pulse.

use serde::{Deserialize, Serialize};

// pactl only gets called as a command, so this builds everywhere and its
// parser is tested on Windows too.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod pulse;
#[cfg(windows)]
pub mod windows;
#[cfg(windows)]
pub use windows::com_init;

/// Which way the sound goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Output,
    Input,
}

impl Flow {
    pub const BOTH: [Flow; 2] = [Flow::Output, Flow::Input];

    pub fn word(self) -> &'static str {
        match self {
            Flow::Output => "output",
            Flow::Input => "input",
        }
    }
}

/// One output or input device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDevice {
    /// What the OS uses to address it (the sink name on Linux).
    pub id: String,
    /// Text to show, like "LG TV (HDMI)".
    pub name: String,
}

pub trait Audio: Send {
    /// Every device that's connected.
    fn list(&self, flow: Flow) -> anyhow::Result<Vec<AudioDevice>>;
    /// The current default device, if there is one.
    fn default_id(&self, flow: Flow) -> anyhow::Result<Option<String>>;
    /// Make `id` the default device.
    fn set_default(&self, flow: Flow, id: &str) -> anyhow::Result<()>;
}

/// The right audio backend here, if any.
pub fn detect() -> Option<Box<dyn Audio>> {
    #[cfg(windows)]
    {
        Some(Box::new(windows::WinAudio))
    }
    #[cfg(target_os = "linux")]
    {
        Some(Box::new(pulse::Pactl::new()))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

/// A pretend audio setup for the demo.
pub struct FakeAudio {
    /// Default output and input.
    pub current: std::sync::Mutex<[String; 2]>,
}

impl Default for FakeAudio {
    fn default() -> Self {
        FakeAudio {
            current: std::sync::Mutex::new(["spk".into(), "mic".into()]),
        }
    }
}

impl Audio for FakeAudio {
    fn list(&self, flow: Flow) -> anyhow::Result<Vec<AudioDevice>> {
        let all: &[(&str, &str)] = match flow {
            Flow::Output => &[
                ("spk", "Speakers (Realtek Audio)"),
                ("hs", "Headset (Arctis Nova)"),
                ("tv", "QN90D (NVIDIA High Definition Audio)"),
            ],
            Flow::Input => &[
                ("mic", "Microphone (USB desk mic)"),
                ("hsmic", "Headset microphone (Arctis Nova)"),
            ],
        };
        Ok(all
            .iter()
            .map(|(id, name)| AudioDevice {
                id: id.to_string(),
                name: name.to_string(),
            })
            .collect())
    }
    fn default_id(&self, flow: Flow) -> anyhow::Result<Option<String>> {
        Ok(self.current.lock().ok().map(|c| c[flow as usize].clone()))
    }
    fn set_default(&self, flow: Flow, id: &str) -> anyhow::Result<()> {
        if let Ok(mut c) = self.current.lock() {
            c[flow as usize] = id.to_string();
        }
        Ok(())
    }
}
