//! Pairing phones and other browsers.
//!
//! The PC's settings page asks for a pairing code: six characters, good for
//! ten minutes and five wrong guesses. The QR code carries it in the URL
//! fragment (`http://<lan ip>:<port>/#pair=CODE`), so it never shows up in a
//! request line. The browser trades the code for a long random device token,
//! which it sends with every request afterwards. We only keep a SHA-256 of
//! each token, so the devices file is no use to someone who copies it.

use crate::store::{data_dir, unix_now, write_atomic};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};

pub const CODE_LIFETIME: Duration = Duration::from_secs(600);
pub const CODE_TRIES: u32 = 5;
/// No 0/O, 1/I/L: easy to read off a screen and type on a phone.
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub token_hash: String,
    pub created: u64,
    #[serde(default)]
    pub last_seen: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct DeviceFile {
    devices: Vec<Device>,
}

pub struct PairCode {
    pub code: String,
    pub expires: Instant,
    pub tries_left: u32,
}

#[derive(Default)]
pub struct Pairing {
    pub devices: Vec<Device>,
    pub code: Option<PairCode>,
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    if getrandom::fill(&mut b).is_err() {
        // The OS random source failing is near impossible; still, never hand
        // out a predictable token. Mix time and address bits as a last resort.
        let seed = unix_now() ^ (&b as *const _ as u64) ^ std::process::id() as u64;
        let mut h = Sha256::new();
        h.update(seed.to_le_bytes());
        h.update(format!("{:?}", Instant::now()).as_bytes());
        let d = h.finalize();
        for (i, x) in b.iter_mut().enumerate() {
            *x = d[i % d.len()];
        }
    }
    b
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A port from the range set aside for changing ports.
pub fn random_port() -> u16 {
    let mut b = [0u8; 2];
    if getrandom::fill(&mut b).is_err() {
        return crate::brand::DEFAULT_PORT;
    }
    49152 + u16::from_le_bytes(b) % 16384
}

pub fn new_token() -> String {
    hex(&random_bytes::<32>())
}

pub fn hash_token(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

/// Compares without stopping at the first difference.
pub fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

pub fn new_code() -> String {
    random_bytes::<6>()
        .iter()
        .map(|b| CODE_ALPHABET[*b as usize % CODE_ALPHABET.len()] as char)
        .collect()
}

/// "abc 123" -> "ABC123".
pub fn normalize_code(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

impl Pairing {
    fn path() -> std::path::PathBuf {
        data_dir().join("devices.json")
    }

    pub fn load() -> Pairing {
        let path = Pairing::path();
        let devices = match std::fs::read_to_string(&path) {
            Err(_) => vec![],
            Ok(t) => match serde_json::from_str::<DeviceFile>(t.trim_start_matches('\u{feff}')) {
                Ok(f) => f.devices,
                Err(e) => {
                    // Keep the broken file for a look; phones pair again.
                    let _ = std::fs::rename(&path, path.with_extension("json.broken"));
                    eprintln!(
                        "devices.json couldn't be read ({e}); renamed to devices.json.broken"
                    );
                    vec![]
                }
            },
        };
        Pairing {
            devices,
            code: None,
        }
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let f = DeviceFile {
            devices: self.devices.clone(),
        };
        write_atomic(
            &Pairing::path(),
            &serde_json::to_string_pretty(&f).unwrap_or_default(),
        )
    }

    /// A fresh code, replacing any older one.
    pub fn start(&mut self, now: Instant) -> &PairCode {
        self.code.insert(PairCode {
            code: new_code(),
            expires: now + CODE_LIFETIME,
            tries_left: CODE_TRIES,
        })
    }

    /// Trades a pairing code for a device token. Returns (device id, token).
    pub fn pair(
        &mut self,
        code: &str,
        name: &str,
        now: Instant,
    ) -> Result<(String, String), String> {
        let Some(pc) = &mut self.code else {
            return Err("No pairing code is active. Open the settings on the PC and pick \"Pair a device\".".into());
        };
        if now >= pc.expires {
            self.code = None;
            return Err("That pairing code has expired. Make a new one on the PC.".into());
        }
        if !same(&normalize_code(code), &pc.code) {
            pc.tries_left = pc.tries_left.saturating_sub(1);
            if pc.tries_left == 0 {
                self.code = None;
                return Err(
                    "Too many wrong codes; that one is cancelled. Make a new one on the PC.".into(),
                );
            }
            return Err("That code doesn't match. Check the code on the PC.".into());
        }
        self.code = None;
        let token = new_token();
        let id = crate::store::new_id("d");
        let mut name: String = name.trim().chars().take(40).collect();
        if name.is_empty() {
            name = "Browser".into();
        }
        self.devices.push(Device {
            id: id.clone(),
            name,
            token_hash: hash_token(&token),
            created: unix_now(),
            last_seen: unix_now(),
        });
        Ok((id, token))
    }

    /// The device a token belongs to.
    pub fn check(&self, token: &str) -> Option<&Device> {
        if token.len() < 32 {
            return None;
        }
        let h = hash_token(token);
        self.devices.iter().find(|d| same(&d.token_hash, &h))
    }

    pub fn touch(&mut self, id: &str) -> bool {
        let now = unix_now();
        match self.devices.iter_mut().find(|d| d.id == id) {
            // Only worth a disk write once a minute.
            Some(d) if now >= d.last_seen + 60 => {
                d.last_seen = now;
                true
            }
            _ => false,
        }
    }

    pub fn rename(&mut self, id: &str, name: &str) -> Result<(), String> {
        let name: String = name.trim().chars().take(40).collect();
        if name.is_empty() {
            return Err("Give the device a name.".into());
        }
        let d = self
            .devices
            .iter_mut()
            .find(|d| d.id == id)
            .ok_or("That device isn't paired any more.")?;
        d.name = name;
        Ok(())
    }

    pub fn revoke(&mut self, id: &str) -> Result<(), String> {
        let before = self.devices.len();
        self.devices.retain(|d| d.id != id);
        if self.devices.len() == before {
            return Err("That device isn't paired any more.".into());
        }
        Ok(())
    }
}

/// The QR code as a small SVG (black on white, quiet zone included).
pub fn qr_svg(text: &str) -> Result<String, String> {
    let code = qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::M)
        .map_err(|e| format!("couldn't make the QR code: {e}"))?;
    let w = code.width();
    let colors = code.to_colors();
    let q = 4;
    let size = w + 2 * q;
    let mut path = String::new();
    for y in 0..w {
        for x in 0..w {
            if colors[y * w + x] == qrcode::Color::Dark {
                path.push_str(&format!("M{} {}h1v1h-1z", x + q, y + q));
            }
        }
    }
    Ok(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {size} {size}" shape-rendering="crispEdges" role="img" aria-label="QR code"><rect width="{size}" height="{size}" fill="#fff"/><path d="{path}" fill="#000"/></svg>"##
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pair_once_then_token_works() {
        let now = Instant::now();
        let mut p = Pairing::default();
        let code = p.start(now).code.clone();
        assert_eq!(code.len(), 6);
        let (id, token) = p
            .pair(&code.to_lowercase(), "iPhone · Safari", now)
            .unwrap();
        assert_eq!(token.len(), 64);
        assert_eq!(p.check(&token).unwrap().id, id);
        assert!(p.check("x".repeat(64).as_str()).is_none());
        assert!(p.check("").is_none());
        // The code is used up.
        assert!(p.pair(&code, "again", now).is_err());
        // Only the hash is stored.
        assert!(!p.devices[0].token_hash.contains(&token));
    }

    #[test]
    fn wrong_codes_cancel_and_codes_expire() {
        let now = Instant::now();
        let mut p = Pairing::default();
        p.start(now);
        for i in 0..CODE_TRIES {
            let e = p.pair("ZZZZZZ", "x", now).unwrap_err();
            if i + 1 < CODE_TRIES {
                assert!(e.contains("doesn't match"), "{e}");
            } else {
                assert!(e.contains("cancelled"), "{e}");
            }
        }
        assert!(p.code.is_none());
        let code = p.start(now).code.clone();
        let e = p.pair(&code, "x", now + CODE_LIFETIME).unwrap_err();
        assert!(e.contains("expired"), "{e}");
    }

    #[test]
    fn revoke_and_rename() {
        let now = Instant::now();
        let mut p = Pairing::default();
        let code = p.start(now).code.clone();
        let (id, token) = p.pair(&code, "  ", now).unwrap();
        assert_eq!(p.devices[0].name, "Browser");
        p.rename(&id, "Kitchen iPad").unwrap();
        assert!(p.rename(&id, "").is_err());
        p.revoke(&id).unwrap();
        assert!(p.check(&token).is_none());
        assert!(p.revoke(&id).is_err());
    }

    #[test]
    fn codes_and_qr() {
        assert_eq!(normalize_code(" ab-c 2x3 "), "ABC2X3");
        let c = new_code();
        assert!(c.bytes().all(|b| CODE_ALPHABET.contains(&b)));
        let svg = qr_svg("http://192.168.1.20:47821/#pair=ABC234").unwrap();
        assert!(svg.starts_with("<svg") && svg.contains("<path"));
        assert!(same("abc", "abc") && !same("abc", "abd") && !same("abc", "ab"));
    }
}
