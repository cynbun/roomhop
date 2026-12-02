//! Just enough EDID parsing to identify a display: maker, product code,
//! serial, model name and its preferred mode. Shared by the Windows backend
//! (EDID from the registry) and the xrandr backend (EDID from `--prop`).

use crate::model::Mode;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Edid {
    pub make: String,
    pub product: u16,
    /// Serial string if the display has one, else the serial number, else empty.
    pub serial: String,
    pub name: String,
    pub preferred: Option<Mode>,
}

/// Three letters packed into a big-endian u16, five bits each ("GSM", "SAM").
pub fn make_from_id(id: u16) -> String {
    let letter = |v: u16| {
        let v = (v & 0x1f) as u8;
        if (1..=26).contains(&v) {
            (b'A' + v - 1) as char
        } else {
            '?'
        }
    };
    [letter(id >> 10), letter(id >> 5), letter(id)]
        .iter()
        .collect()
}

pub fn parse(bytes: &[u8]) -> Option<Edid> {
    const HEADER: [u8; 8] = [0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0];
    if bytes.len() < 128 || bytes[0..8] != HEADER {
        return None;
    }
    let make = make_from_id(u16::from_be_bytes([bytes[8], bytes[9]]));
    let product = u16::from_le_bytes([bytes[10], bytes[11]]);
    let serial_num = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
    let mut name = String::new();
    let mut serial_text = String::new();
    let mut preferred = None;
    for i in 0..4 {
        let d = &bytes[54 + i * 18..54 + (i + 1) * 18];
        let clock = u16::from_le_bytes([d[0], d[1]]) as u64;
        if clock != 0 {
            if preferred.is_none() {
                preferred = timing(d, clock);
            }
            continue;
        }
        let text = || descriptor_text(&d[5..18]);
        match d[3] {
            0xfc => name = text(),
            0xff => serial_text = text(),
            _ => {}
        }
    }
    let serial = if !serial_text.is_empty() {
        serial_text
    } else if serial_num != 0 {
        serial_num.to_string()
    } else {
        String::new()
    };
    Some(Edid {
        make,
        product,
        serial,
        name,
        preferred,
    })
}

fn descriptor_text(raw: &[u8]) -> String {
    let end = raw.iter().position(|&b| b == 0x0a).unwrap_or(raw.len());
    raw[..end]
        .iter()
        .filter(|b| b.is_ascii_graphic() || **b == b' ')
        .map(|&b| b as char)
        .collect::<String>()
        .trim()
        .to_string()
}

fn timing(d: &[u8], clock_10khz: u64) -> Option<Mode> {
    let h_active = d[2] as u64 | ((d[4] as u64 & 0xf0) << 4);
    let h_blank = d[3] as u64 | ((d[4] as u64 & 0x0f) << 8);
    let v_active = d[5] as u64 | ((d[7] as u64 & 0xf0) << 4);
    let v_blank = d[6] as u64 | ((d[7] as u64 & 0x0f) << 8);
    let total = (h_active + h_blank) * (v_active + v_blank);
    if h_active == 0 || v_active == 0 || total == 0 {
        return None;
    }
    let mhz = clock_10khz * 10_000 * 1000 / total;
    Some(Mode {
        width: h_active as u32,
        height: v_active as u32,
        refresh_mhz: mhz as u32,
    })
}

/// Hex text (as xrandr prints it, possibly over several lines) to bytes.
pub fn from_hex(text: &str) -> Vec<u8> {
    let digits: Vec<u8> = text
        .bytes()
        .filter(|b| b.is_ascii_hexdigit())
        .map(|b| (b as char).to_digit(16).unwrap_or(0) as u8)
        .collect();
    digits
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| (p[0] << 4) | p[1])
        .collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A made-up but well-formed EDID: maker "GSM", product 0x5B7F, serial
    /// number 16843009, name "LG ULTRAGEAR", serial string "309NTAB1C234",
    /// preferred 2560x1440 at about 59.95 Hz.
    pub fn sample() -> Vec<u8> {
        let mut e = vec![0u8; 128];
        e[0..8].copy_from_slice(&[0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0]);
        // G=7, S=19, M=13 -> 00111 10011 01101
        let id: u16 = (7 << 10) | (19 << 5) | 13;
        e[8..10].copy_from_slice(&id.to_be_bytes());
        e[10..12].copy_from_slice(&0x5b7fu16.to_le_bytes());
        e[12..16].copy_from_slice(&0x0101_0101u32.to_le_bytes());
        // Detailed timing: 241.5 MHz, 2560+160 x 1440+41 (CVT-RB 2560x1440@60).
        let d = &mut e[54..72];
        d[0..2].copy_from_slice(&24150u16.to_le_bytes());
        d[2] = (2560 & 0xff) as u8;
        d[3] = (160 & 0xff) as u8;
        d[4] = (((2560 >> 8) as u8) << 4) | ((160 >> 8) as u8);
        d[5] = (1440 & 0xff) as u8;
        d[6] = 41;
        d[7] = ((1440 >> 8) as u8) << 4;
        let mut text = |at: usize, kind: u8, s: &str| {
            let d = &mut e[at..at + 18];
            d[3] = kind;
            let mut t = s.as_bytes().to_vec();
            t.push(0x0a);
            t.resize(13, b' ');
            d[5..18].copy_from_slice(&t);
        };
        text(72, 0xfc, "LG ULTRAGEAR");
        text(90, 0xff, "309NTAB1C234");
        e
    }

    #[test]
    fn parses_sample() {
        let e = parse(&sample()).unwrap();
        assert_eq!(e.make, "GSM");
        assert_eq!(e.product, 0x5b7f);
        assert_eq!(e.name, "LG ULTRAGEAR");
        assert_eq!(e.serial, "309NTAB1C234");
        let m = e.preferred.unwrap();
        assert_eq!((m.width, m.height), (2560, 1440));
        assert!((m.hz() - 59.95).abs() < 0.05, "{}", m.hz());
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse(&[0u8; 128]).is_none());
        assert!(parse(&[1, 2, 3]).is_none());
    }

    #[test]
    fn hex_round_trip() {
        let hex = "00ffffff\n\t\tffffff00";
        assert_eq!(
            from_hex(hex),
            vec![0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0]
        );
    }

    #[test]
    fn make_letters() {
        assert_eq!(make_from_id((19 << 10) | (1 << 5) | 13), "SAM");
    }
}
