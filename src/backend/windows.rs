//! Windows backend on the CCD API.
//!
//! Reading: `QueryDisplayConfig(QDC_ALL_PATHS)` lists every possible
//! source-to-target path, active or not. Each target (a monitor on a GPU
//! output) is identified by its EDID (read from the registry through the
//! monitor device path), never by `\\.\DISPLAYn`, which Windows renumbers.
//!
//! Writing: we build a full path array (one active path per display that
//! should be on) with source modes for size and position, and hand it to
//! `SetDisplayConfig` with `SDC_USE_SUPPLIED_DISPLAY_CONFIG`. Displays left
//! out of the array are turned off. HDR and scaling are set afterwards per
//! display. If Windows rejects the one-step change we fall back to setting
//! the topology first and the modes second.

use super::{Backend, Snapshot};
use crate::edid;
use crate::model::{Display, Identity, Mode, Target, WINDOWS_SCALES, sort_modes};
use anyhow::{Result, anyhow, bail};
use std::collections::HashSet;
use windows_sys::Win32::Devices::Display::*;
use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, LUID, POINTL};
use windows_sys::Win32::Graphics::Gdi::{
    CDS_UPDATEREGISTRY, ChangeDisplaySettingsExW, DEVMODEW, DISP_CHANGE_SUCCESSFUL,
    DISPLAYCONFIG_PATH_ACTIVE, DISPLAYCONFIG_PATH_MODE_IDX_INVALID, DM_DISPLAYFREQUENCY,
    DM_PELSHEIGHT, DM_PELSWIDTH, EnumDisplaySettingsExW,
};

pub struct Ccd;

impl Ccd {
    pub fn new() -> Ccd {
        Ccd
    }
}

impl Default for Ccd {
    fn default() -> Self {
        Ccd::new()
    }
}

#[derive(Clone)]
struct Raw {
    paths: Vec<DISPLAYCONFIG_PATH_INFO>,
    modes: Vec<DISPLAYCONFIG_MODE_INFO>,
}

fn query_raw(flags: u32) -> Result<Raw> {
    for _ in 0..5 {
        let (mut np, mut nm) = (0u32, 0u32);
        let r = unsafe { GetDisplayConfigBufferSizes(flags, &mut np, &mut nm) };
        if r != ERROR_SUCCESS {
            bail!("GetDisplayConfigBufferSizes failed (error {r})");
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        let r = unsafe {
            QueryDisplayConfig(
                flags,
                &mut np,
                paths.as_mut_ptr(),
                &mut nm,
                modes.as_mut_ptr(),
                std::ptr::null_mut(),
            )
        };
        if r == ERROR_INSUFFICIENT_BUFFER {
            // Something changed between the two calls; ask again.
            continue;
        }
        if r != ERROR_SUCCESS {
            bail!("QueryDisplayConfig failed (error {r})");
        }
        paths.truncate(np as usize);
        modes.truncate(nm as usize);
        return Ok(Raw { paths, modes });
    }
    bail!("the display setup kept changing while reading it; try again")
}

fn luid_eq(a: LUID, b: LUID) -> bool {
    a.LowPart == b.LowPart && a.HighPart == b.HighPart
}

fn key_of(luid: LUID, target: u32) -> String {
    format!(
        "{:08x}{:08x}:{}",
        luid.HighPart as u32, luid.LowPart, target
    )
}

#[cfg(test)]
fn parse_key(key: &str) -> Option<(LUID, u32)> {
    let (l, t) = key.split_once(':')?;
    if l.len() != 16 {
        return None;
    }
    let high = u32::from_str_radix(&l[..8], 16).ok()? as i32;
    let low = u32::from_str_radix(&l[8..], 16).ok()?;
    Some((
        LUID {
            LowPart: low,
            HighPart: high,
        },
        t.parse().ok()?,
    ))
}

fn wide_to_string(w: &[u16]) -> String {
    let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..end])
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn header(kind: i32, size: usize, adapter: LUID, id: u32) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
    DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: kind,
        size: size as u32,
        adapterId: adapter,
        id,
    }
}

struct TargetName {
    friendly: String,
    path: String,
    make_id: u16,
    product: u16,
    tech: i32,
}

fn target_name(adapter: LUID, id: u32) -> Option<TargetName> {
    let mut n = DISPLAYCONFIG_TARGET_DEVICE_NAME {
        header: header(
            DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
            std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>(),
            adapter,
            id,
        ),
        ..Default::default()
    };
    let r = unsafe { DisplayConfigGetDeviceInfo(&mut n.header) };
    if r != 0 {
        return None;
    }
    Some(TargetName {
        friendly: wide_to_string(&n.monitorFriendlyDeviceName),
        path: wide_to_string(&n.monitorDevicePath),
        // The CCD API hands the maker id over byte-swapped.
        make_id: n.edidManufactureId.swap_bytes(),
        product: n.edidProductCodeId,
        tech: n.outputTechnology,
    })
}

fn source_gdi_name(adapter: LUID, id: u32) -> Option<String> {
    let mut n = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
        header: header(
            DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
            std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(),
            adapter,
            id,
        ),
        ..Default::default()
    };
    let r = unsafe { DisplayConfigGetDeviceInfo(&mut n.header) };
    (r == 0).then(|| wide_to_string(&n.viewGdiDeviceName))
}

fn preferred_mode(adapter: LUID, id: u32) -> Option<(Mode, DISPLAYCONFIG_RATIONAL)> {
    let mut p = DISPLAYCONFIG_TARGET_PREFERRED_MODE {
        header: header(
            DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_PREFERRED_MODE,
            std::mem::size_of::<DISPLAYCONFIG_TARGET_PREFERRED_MODE>(),
            adapter,
            id,
        ),
        ..Default::default()
    };
    let r = unsafe { DisplayConfigGetDeviceInfo(&mut p.header) };
    if r != 0 || p.width == 0 {
        return None;
    }
    let v = p.targetMode.targetVideoSignalInfo.vSyncFreq;
    Some((
        Mode {
            width: p.width,
            height: p.height,
            refresh_mhz: rational_mhz(v),
        },
        v,
    ))
}

/// HDR: None when not supported, else whether it's on.
fn hdr_state(adapter: LUID, id: u32) -> Option<bool> {
    let mut c = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO {
        header: header(
            DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
            std::mem::size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(),
            adapter,
            id,
        ),
        ..Default::default()
    };
    let r = unsafe { DisplayConfigGetDeviceInfo(&mut c.header) };
    if r != 0 {
        return None;
    }
    let bits = unsafe { c.Anonymous.value };
    let supported = bits & 1 != 0;
    let force_off = bits & 8 != 0;
    (supported && !force_off).then_some(bits & 2 != 0)
}

fn set_hdr(adapter: LUID, id: u32, on: bool) -> Result<()> {
    let mut s = DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE {
        header: header(
            DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE,
            std::mem::size_of::<DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE>(),
            adapter,
            id,
        ),
        ..Default::default()
    };
    s.Anonymous.value = on as u32;
    let r = unsafe { DisplayConfigSetDeviceInfo(&s.header) };
    if r != 0 {
        bail!("Windows refused to turn HDR {} (error {r})", onoff(on));
    }
    Ok(())
}

// Scaling. These two packet types aren't in the Windows headers; they're
// what the Settings app uses, and tools like SetDPI rely on them. Values
// are steps relative to the recommended scale.
const GET_DPI_SCALE: i32 = -3;
const SET_DPI_SCALE: i32 = -4;

#[repr(C)]
#[derive(Default)]
struct DpiGet {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    min_rel: i32,
    cur_rel: i32,
    max_rel: i32,
}

#[repr(C)]
#[derive(Default)]
struct DpiSet {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    rel: i32,
}

/// (current percent, allowed percents, recommended index) for a source.
fn dpi_state(adapter: LUID, source: u32) -> Option<(u32, Vec<u32>, i32)> {
    let mut g = DpiGet {
        header: header(
            GET_DPI_SCALE,
            std::mem::size_of::<DpiGet>(),
            adapter,
            source,
        ),
        ..Default::default()
    };
    let r = unsafe { DisplayConfigGetDeviceInfo(&mut g.header) };
    if r != 0 {
        return None;
    }
    dpi_from_rel(g.min_rel, g.cur_rel, g.max_rel)
}

/// Turns the relative steps into percents. Split out for testing.
fn dpi_from_rel(min_rel: i32, cur_rel: i32, max_rel: i32) -> Option<(u32, Vec<u32>, i32)> {
    let recommended = min_rel.checked_abs()?;
    let n = WINDOWS_SCALES.len() as i32;
    let idx = |rel: i32| (recommended + rel).clamp(0, n - 1) as usize;
    let cur = WINDOWS_SCALES[idx(cur_rel)];
    let all = (idx(min_rel)..=idx(max_rel))
        .map(|i| WINDOWS_SCALES[i])
        .collect();
    Some((cur, all, recommended))
}

fn set_dpi(adapter: LUID, source: u32, percent: u32) -> Result<()> {
    let (_, allowed, recommended) =
        dpi_state(adapter, source).ok_or_else(|| anyhow!("couldn't read the current scaling"))?;
    if !allowed.contains(&percent) {
        bail!(
            "{percent}% scaling isn't offered for this display (it allows {})",
            allowed
                .iter()
                .map(|p| format!("{p}%"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let idx = WINDOWS_SCALES
        .iter()
        .position(|&p| p == percent)
        .unwrap_or(0) as i32;
    let s = DpiSet {
        header: header(
            SET_DPI_SCALE,
            std::mem::size_of::<DpiSet>(),
            adapter,
            source,
        ),
        rel: idx - recommended,
    };
    let r = unsafe { DisplayConfigSetDeviceInfo(&s.header) };
    if r != 0 {
        bail!("Windows refused {percent}% scaling (error {r})");
    }
    Ok(())
}

fn rational_mhz(r: DISPLAYCONFIG_RATIONAL) -> u32 {
    if r.Denominator == 0 {
        return 0;
    }
    ((r.Numerator as u64 * 1000 + r.Denominator as u64 / 2) / r.Denominator as u64) as u32
}

fn rotation_deg(r: i32) -> u16 {
    match r {
        DISPLAYCONFIG_ROTATION_ROTATE90 => 90,
        DISPLAYCONFIG_ROTATION_ROTATE180 => 180,
        DISPLAYCONFIG_ROTATION_ROTATE270 => 270,
        _ => 0,
    }
}

fn rotation_ccd(deg: u16) -> i32 {
    match deg {
        90 => DISPLAYCONFIG_ROTATION_ROTATE90,
        180 => DISPLAYCONFIG_ROTATION_ROTATE180,
        270 => DISPLAYCONFIG_ROTATION_ROTATE270,
        _ => DISPLAYCONFIG_ROTATION_IDENTITY,
    }
}

fn tech_name(t: i32) -> &'static str {
    match t {
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI => "HDMI",
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL => "DisplayPort",
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
        | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL
        | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS => "Internal",
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DVI => "DVI",
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HD15 => "VGA",
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_USB_TUNNEL => "USB-C",
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_MIRACAST => "Wireless",
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED
        | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL => "Virtual",
        _ => "Other",
    }
}

/// `\\?\DISPLAY#GSM5B7F#5&1a2b&0&UID4352#{guid}` -> the EDID bytes stored
/// under HKLM\SYSTEM\CurrentControlSet\Enum\DISPLAY\GSM5B7F\5&1a2b&0&UID4352.
fn edid_for_path(path: &str) -> Option<Vec<u8>> {
    let parts: Vec<&str> = path.split('#').collect();
    if parts.len() < 3 {
        return None;
    }
    let sub = format!(
        "SYSTEM\\CurrentControlSet\\Enum\\DISPLAY\\{}\\{}\\Device Parameters",
        parts[1], parts[2]
    );
    read_reg_binary(&sub, "EDID")
}

fn read_reg_binary(sub: &str, value: &str) -> Option<Vec<u8>> {
    use windows_sys::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, RRF_RT_REG_BINARY, RegGetValueW,
    };
    let sub = wide(sub);
    let value = wide(value);
    let mut size = 0u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            sub.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_BINARY,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if r != ERROR_SUCCESS || size == 0 || size > 4096 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let r = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            sub.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_BINARY,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    (r == ERROR_SUCCESS).then(|| {
        buf.truncate(size as usize);
        buf
    })
}

/// Every mode GDI lists for an active display, biggest first.
fn gdi_modes(gdi: &str) -> Vec<Mode> {
    let name = wide(gdi);
    let mut out: Vec<Mode> = Vec::new();
    let mut i = 0u32;
    loop {
        let mut dm: DEVMODEW = unsafe { std::mem::zeroed() };
        dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        let ok = unsafe { EnumDisplaySettingsExW(name.as_ptr(), i, &mut dm, 0) };
        if ok == 0 {
            break;
        }
        i += 1;
        if dm.dmBitsPerPel != 32 || dm.dmDisplayFrequency <= 1 {
            continue;
        }
        let m = Mode {
            width: dm.dmPelsWidth,
            height: dm.dmPelsHeight,
            refresh_mhz: dm.dmDisplayFrequency * 1000,
        };
        if !out.contains(&m) {
            out.push(m);
        }
        if i > 4000 {
            break;
        }
    }
    sort_modes(&mut out);
    out
}

/// GDI rounds refresh rates down to whole hertz. Swap in the exact rate we
/// know for the current and preferred modes so "499" shows as "499.91".
fn refine_modes(modes: &mut Vec<Mode>, exact: &[Mode]) {
    for e in exact {
        if e.refresh_mhz == 0 {
            continue;
        }
        let mut found = false;
        for m in modes.iter_mut() {
            if m.same_size(e) && (m.refresh_mhz as i64 - e.refresh_mhz as i64).abs() < 1000 {
                m.refresh_mhz = e.refresh_mhz;
                found = true;
            }
        }
        if !found {
            modes.push(*e);
        }
    }
    sort_modes(modes);
    modes.dedup();
}

/// What we learned about one target while reading.
struct Found {
    display: Display,
    adapter: LUID,
    target: u32,
    /// The active path's index in the ALL_PATHS array, if active.
    active_path: Option<usize>,
    gdi: Option<String>,
}

fn read_all() -> Result<(Raw, Vec<Found>)> {
    let raw = query_raw(QDC_ALL_PATHS)?;
    let mut seen: HashSet<String> = HashSet::new();
    let mut found = Vec::new();
    // Active paths come first in the array, so the first path we see for a
    // target is its active one when it has one.
    for (pi, p) in raw.paths.iter().enumerate() {
        let t = &p.targetInfo;
        let key = key_of(t.adapterId, t.id);
        if seen.contains(&key) {
            continue;
        }
        let active = p.flags & DISPLAYCONFIG_PATH_ACTIVE != 0;
        let available = t.targetAvailable != 0;
        // Only targets with something plugged in, or still marked active.
        let any_available = raw.paths.iter().any(|q| {
            luid_eq(q.targetInfo.adapterId, t.adapterId)
                && q.targetInfo.id == t.id
                && q.targetInfo.targetAvailable != 0
        });
        if !active && !any_available {
            continue;
        }
        seen.insert(key.clone());
        let name = target_name(t.adapterId, t.id);
        let Some(name) = name else { continue };
        if name.path.is_empty() && !active {
            continue;
        }
        let parsed = edid_for_path(&name.path).and_then(|b| edid::parse(&b));
        let id = Identity {
            make: parsed
                .as_ref()
                .map(|e| e.make.clone())
                .unwrap_or_else(|| edid::make_from_id(name.make_id)),
            product: parsed.as_ref().map(|e| e.product).unwrap_or(name.product),
            serial: parsed
                .as_ref()
                .map(|e| e.serial.clone())
                .unwrap_or_default(),
            name: if !name.friendly.is_empty() {
                name.friendly.clone()
            } else {
                parsed.as_ref().map(|e| e.name.clone()).unwrap_or_default()
            },
            port: name.path.clone(),
        };
        let pref = preferred_mode(t.adapterId, t.id);
        let mut d = Display {
            key: key.clone(),
            label: String::new(),
            id,
            connected: available || any_available,
            enabled: active,
            primary: false,
            x: 0,
            y: 0,
            mode: None,
            rotation: 0,
            hdr: None,
            scale: None,
            scales: vec![],
            modes: vec![],
            preferred: pref.map(|p| p.0),
            tech: tech_name(name.tech).to_string(),
        };
        let mut gdi = None;
        if active {
            let si = unsafe { p.sourceInfo.Anonymous.modeInfoIdx };
            if let Some(sm) = raw.modes.get(si as usize)
                && sm.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE
            {
                let s = unsafe { sm.Anonymous.sourceMode };
                d.x = s.position.x;
                d.y = s.position.y;
                d.primary = s.position.x == 0 && s.position.y == 0;
                d.rotation = rotation_deg(t.rotation);
                // The source mode is the desktop size (after rotation); the
                // mode we store is the display's own orientation.
                let (w, h) = crate::model::rotated(s.width, s.height, d.rotation);
                d.mode = Some(Mode {
                    width: w,
                    height: h,
                    refresh_mhz: rational_mhz(t.refreshRate),
                });
            }
            d.hdr = hdr_state(t.adapterId, t.id);
            if let Some((cur, all, _)) = dpi_state(p.sourceInfo.adapterId, p.sourceInfo.id) {
                d.scale = Some(cur);
                d.scales = all;
            }
            gdi = source_gdi_name(p.sourceInfo.adapterId, p.sourceInfo.id);
            if let Some(g) = &gdi {
                d.modes = gdi_modes(g);
            }
        } else {
            d.hdr = hdr_state(t.adapterId, t.id);
        }
        let exact: Vec<Mode> = d.mode.iter().chain(d.preferred.iter()).copied().collect();
        refine_modes(&mut d.modes, &exact);
        found.push(Found {
            display: d,
            adapter: t.adapterId,
            target: t.id,
            active_path: active.then_some(pi),
            gdi,
        });
    }
    // Labels: the monitor's name, numbered when two share a name.
    let names: Vec<String> = found
        .iter()
        .map(|f| {
            if f.display.id.name.is_empty() {
                format!("{} display", f.display.tech)
            } else {
                f.display.id.name.clone()
            }
        })
        .collect();
    for (i, f) in found.iter_mut().enumerate() {
        let same = names.iter().filter(|n| **n == names[i]).count();
        f.display.label = if same > 1 {
            let nth = names[..=i].iter().filter(|n| **n == names[i]).count();
            format!("{} ({nth})", names[i])
        } else {
            names[i].clone()
        };
    }
    Ok((raw, found))
}

fn onoff(b: bool) -> &'static str {
    if b { "on" } else { "off" }
}

/// One planned active path plus what to put in its modes.
struct PlannedPath {
    path: DISPLAYCONFIG_PATH_INFO,
    target: Target,
    /// Current target mode to keep (exact timing), when size and refresh match.
    keep_target_mode: Option<DISPLAYCONFIG_MODE_INFO>,
    note: String,
}

struct Plan {
    paths: Vec<PlannedPath>,
    off: Vec<String>,
}

fn plan(targets: &[Target], raw: &Raw, found: &[Found]) -> Result<Plan> {
    let mut used_sources: Vec<(LUID, u32)> = Vec::new();
    let mut planned = Vec::new();
    let mut off = Vec::new();
    let want_on: Vec<&Target> = targets.iter().filter(|t| t.enabled).collect();
    if want_on.is_empty() {
        bail!("refusing to turn off every display");
    }
    // Displays staying on keep their source first, so they don't move around.
    let mut order: Vec<&Target> = want_on.clone();
    order.sort_by_key(|t| {
        let f = found.iter().find(|f| f.display.key == t.key);
        f.map(|f| f.active_path.is_none()).unwrap_or(true)
    });
    for t in order {
        let f = found
            .iter()
            .find(|f| f.display.key == t.key)
            .ok_or_else(|| anyhow!("{} isn't connected any more", t.label))?;
        let mode = t
            .mode
            .ok_or_else(|| anyhow!("no resolution picked for {}", t.label))?;
        let pick = f.active_path.filter(|&pi| {
            let s = &raw.paths[pi].sourceInfo;
            !used_sources
                .iter()
                .any(|(a, id)| luid_eq(*a, s.adapterId) && *id == s.id)
        });
        let pi = match pick {
            Some(pi) => pi,
            None => raw
                .paths
                .iter()
                .position(|p| {
                    luid_eq(p.targetInfo.adapterId, f.adapter)
                        && p.targetInfo.id == f.target
                        && !used_sources.iter().any(|(a, id)| {
                            luid_eq(*a, p.sourceInfo.adapterId) && *id == p.sourceInfo.id
                        })
                })
                .ok_or_else(|| {
                    anyhow!(
                        "no free graphics output for {}; the GPU may not drive this many screens at once",
                        t.label
                    )
                })?,
        };
        let mut path = raw.paths[pi];
        used_sources.push((path.sourceInfo.adapterId, path.sourceInfo.id));
        // Reuse the current target mode when it already has the right size and
        // refresh, so the exact timing stays.
        let mut keep_target_mode = None;
        let mut note = String::new();
        if f.active_path == Some(pi) {
            let ti = unsafe { path.targetInfo.Anonymous.modeInfoIdx };
            if let Some(tm) = raw.modes.get(ti as usize)
                && tm.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_TARGET
            {
                let sig = unsafe { tm.Anonymous.targetMode.targetVideoSignalInfo };
                let cur_mhz = rational_mhz(sig.vSyncFreq);
                if sig.activeSize.cx == mode.width
                    && sig.activeSize.cy == mode.height
                    && (cur_mhz as i64 - mode.refresh_mhz as i64).abs() < 500
                {
                    keep_target_mode = Some(*tm);
                    note = "current timing kept".into();
                }
            }
        }
        if keep_target_mode.is_none() {
            // Let Windows pick the timing for this size and refresh rate. Use
            // the preferred mode's exact rate when it's the one we want.
            let rate = match preferred_mode(f.adapter, f.target) {
                Some((p, r))
                    if p.same_size(&mode)
                        && (p.refresh_mhz as i64 - mode.refresh_mhz as i64).abs() < 500 =>
                {
                    r
                }
                _ => DISPLAYCONFIG_RATIONAL {
                    Numerator: mode.refresh_mhz,
                    Denominator: 1000,
                },
            };
            path.targetInfo.refreshRate = rate;
            note = format!(
                "Windows picks the timing for {} Hz ({}/{})",
                mode.hz_label(),
                rate.Numerator,
                rate.Denominator
            );
        }
        path.targetInfo.rotation = rotation_ccd(t.rotation);
        if path.targetInfo.scaling == 0 {
            path.targetInfo.scaling = DISPLAYCONFIG_SCALING_PREFERRED;
        }
        if path.targetInfo.scanLineOrdering == 0 {
            path.targetInfo.scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE;
        }
        path.flags = DISPLAYCONFIG_PATH_ACTIVE;
        planned.push(PlannedPath {
            path,
            target: t.clone(),
            keep_target_mode,
            note,
        });
    }
    for t in targets.iter().filter(|t| !t.enabled) {
        off.push(t.label.clone());
    }
    Ok(Plan {
        paths: planned,
        off,
    })
}

/// Turns a plan into the two arrays for SetDisplayConfig.
fn arrays(plan: &Plan) -> (Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>) {
    let mut paths = Vec::new();
    let mut modes: Vec<DISPLAYCONFIG_MODE_INFO> = Vec::new();
    for p in &plan.paths {
        let mut path = p.path;
        let t = &p.target;
        let m = t.mode.unwrap_or(Mode {
            width: 1920,
            height: 1080,
            refresh_mhz: 60000,
        });
        let (w, h) = crate::model::rotated(m.width, m.height, t.rotation);
        let mut sm = DISPLAYCONFIG_MODE_INFO {
            infoType: DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
            id: path.sourceInfo.id,
            adapterId: path.sourceInfo.adapterId,
            ..Default::default()
        };
        sm.Anonymous.sourceMode = DISPLAYCONFIG_SOURCE_MODE {
            width: w,
            height: h,
            pixelFormat: DISPLAYCONFIG_PIXELFORMAT_32BPP,
            position: POINTL { x: t.x, y: t.y },
        };
        path.sourceInfo.Anonymous.modeInfoIdx = modes.len() as u32;
        modes.push(sm);
        match p.keep_target_mode {
            Some(tm) => {
                path.targetInfo.Anonymous.modeInfoIdx = modes.len() as u32;
                modes.push(tm);
            }
            None => path.targetInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID,
        }
        paths.push(path);
    }
    (paths, modes)
}

/// Paths only, no modes: Windows takes the modes from its own database.
fn topology_only(plan: &Plan) -> Vec<DISPLAYCONFIG_PATH_INFO> {
    plan.paths
        .iter()
        .map(|p| {
            let mut path = p.path;
            path.sourceInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
            path.targetInfo.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
            path
        })
        .collect()
}

fn set_config(
    paths: &[DISPLAYCONFIG_PATH_INFO],
    modes: &[DISPLAYCONFIG_MODE_INFO],
    flags: u32,
) -> std::result::Result<(), i32> {
    let r = unsafe {
        SetDisplayConfig(
            paths.len() as u32,
            if paths.is_empty() {
                std::ptr::null()
            } else {
                paths.as_ptr()
            },
            modes.len() as u32,
            if modes.is_empty() {
                std::ptr::null()
            } else {
                modes.as_ptr()
            },
            flags,
        )
    };
    if r == 0 { Ok(()) } else { Err(r) }
}

const FULL: u32 = SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES | SDC_SAVE_TO_DATABASE;

fn error_text(code: i32) -> String {
    match code {
        87 => "Windows says the setup isn't valid (error 87); try a lower refresh rate or resolution, or check it with `switch <name> --dry-run --validate`".into(),
        5 => "access denied (error 5); is another program holding the display settings?".into(),
        50 => "this graphics driver doesn't support that (error 50)".into(),
        31 => "the graphics driver failed to apply it (error 31)".into(),
        1610 => "the display setup changed while applying (error 1610)".into(),
        c => format!("SetDisplayConfig error {c}"),
    }
}

fn flag_names(flags: u32) -> String {
    let names = [
        (SDC_APPLY, "APPLY"),
        (SDC_VALIDATE, "VALIDATE"),
        (
            SDC_USE_SUPPLIED_DISPLAY_CONFIG,
            "USE_SUPPLIED_DISPLAY_CONFIG",
        ),
        (SDC_TOPOLOGY_SUPPLIED, "TOPOLOGY_SUPPLIED"),
        (SDC_ALLOW_CHANGES, "ALLOW_CHANGES"),
        (SDC_SAVE_TO_DATABASE, "SAVE_TO_DATABASE"),
    ];
    names
        .iter()
        .filter(|(f, _)| flags & f == *f)
        .map(|(_, n)| *n)
        .collect::<Vec<_>>()
        .join("|")
}

/// The raw active arrays as hex, for an exact restore later.
fn encode_raw(raw: &Raw) -> String {
    fn bytes<T>(v: &[T]) -> &[u8] {
        unsafe { std::slice::from_raw_parts(v.as_ptr().cast(), std::mem::size_of_val(v)) }
    }
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    format!(
        "ccd1:{}:{}:{}",
        raw.paths.len(),
        hex(bytes(&raw.paths)),
        hex(bytes(&raw.modes))
    )
}

fn decode_raw(s: &str) -> Option<Raw> {
    let mut it = s.split(':');
    if it.next()? != "ccd1" {
        return None;
    }
    let np: usize = it.next()?.parse().ok()?;
    let pb = edid::from_hex(it.next()?);
    let mb = edid::from_hex(it.next()?);
    let ps = std::mem::size_of::<DISPLAYCONFIG_PATH_INFO>();
    let ms = std::mem::size_of::<DISPLAYCONFIG_MODE_INFO>();
    if pb.len() != np * ps || !mb.len().is_multiple_of(ms) {
        return None;
    }
    let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np];
    let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mb.len() / ms];
    unsafe {
        std::ptr::copy_nonoverlapping(pb.as_ptr(), paths.as_mut_ptr().cast::<u8>(), pb.len());
        std::ptr::copy_nonoverlapping(mb.as_ptr(), modes.as_mut_ptr().cast::<u8>(), mb.len());
    }
    Some(Raw { paths, modes })
}

impl Ccd {
    /// Sets HDR, scaling and any refresh rate Windows didn't honour, after
    /// the topology is in place. Returns problems as text.
    fn finish(&self, targets: &[Target]) -> Vec<String> {
        let mut problems = Vec::new();
        let Ok((raw, found)) = read_all() else {
            return vec!["couldn't read the displays back after switching".into()];
        };
        for t in targets.iter().filter(|t| t.enabled) {
            let Some(f) = found.iter().find(|f| f.display.key == t.key) else {
                continue;
            };
            let d = &f.display;
            if let (Some(want), Some(have)) = (t.hdr, d.hdr)
                && want != have
                && let Err(e) = set_hdr(f.adapter, f.target, want)
            {
                problems.push(format!("{}: {e}", t.label));
            }
            if let (Some(want), Some(have), Some(pi)) = (t.scale, d.scale, f.active_path)
                && want != have
            {
                let s = &raw.paths[pi].sourceInfo;
                if let Err(e) = set_dpi(s.adapterId, s.id, want) {
                    problems.push(format!("{}: {e}", t.label));
                }
            }
            if let (Some(want), Some(have), Some(gdi)) = (t.mode, d.mode, &f.gdi)
                && want.same_size(&have)
                && (want.refresh_mhz as i64 - have.refresh_mhz as i64).abs() >= 500
            {
                // Windows kept another refresh rate; ask GDI for the right one.
                let mut dm: DEVMODEW = unsafe { std::mem::zeroed() };
                dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
                dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
                // GDI wants the desktop size, which is turned on its side for
                // a portrait display.
                let (w, h) = crate::model::rotated(want.width, want.height, t.rotation);
                dm.dmPelsWidth = w;
                dm.dmPelsHeight = h;
                dm.dmDisplayFrequency = (want.refresh_mhz + 500) / 1000;
                let name = wide(gdi);
                let r = unsafe {
                    ChangeDisplaySettingsExW(
                        name.as_ptr(),
                        &dm,
                        std::ptr::null_mut(),
                        CDS_UPDATEREGISTRY,
                        std::ptr::null(),
                    )
                };
                if r != DISP_CHANGE_SUCCESSFUL {
                    problems.push(format!(
                        "{}: couldn't set {} Hz (it stayed at {} Hz)",
                        t.label,
                        want.hz_label(),
                        have.hz_label()
                    ));
                }
            }
        }
        problems
    }
}

impl Backend for Ccd {
    fn name(&self) -> &'static str {
        "Windows"
    }

    fn query(&self) -> Result<Vec<Display>> {
        Ok(read_all()?.1.into_iter().map(|f| f.display).collect())
    }

    fn snapshot(&self) -> Result<Snapshot> {
        let active = query_raw(QDC_ONLY_ACTIVE_PATHS)?;
        Ok(Snapshot {
            displays: self.query()?,
            raw: Some(encode_raw(&active)),
        })
    }

    fn apply(&self, targets: &[Target]) -> Result<()> {
        let (raw, found) = read_all()?;
        let plan = plan(targets, &raw, &found)?;
        let (paths, modes) = arrays(&plan);
        // 1. Everything in one go.
        let first = set_config(&paths, &modes, SDC_VALIDATE | FULL)
            .and_then(|_| set_config(&paths, &modes, SDC_APPLY | FULL));
        if let Err(code) = first {
            // 2. Topology first (Windows fills in modes), then sizes and positions.
            let topo = topology_only(&plan);
            set_config(
                &topo,
                &[],
                SDC_APPLY | SDC_TOPOLOGY_SUPPLIED | SDC_ALLOW_PATH_ORDER_CHANGES,
            )
            .or_else(|_| {
                set_config(
                    &topo,
                    &[],
                    SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES,
                )
            })
            .map_err(|c2| {
                anyhow!(
                    "{} (and the fallback: {})",
                    error_text(code),
                    error_text(c2)
                )
            })?;
            let (raw2, found2) = read_all()?;
            let plan2 = self::plan(targets, &raw2, &found2)?;
            let (p2, m2) = arrays(&plan2);
            set_config(&p2, &m2, SDC_APPLY | FULL).map_err(|c| {
                anyhow!(
                    "the displays are switched, but sizes and positions didn't apply: {}",
                    error_text(c)
                )
            })?;
        }
        let problems = self.finish(targets);
        if !problems.is_empty() {
            bail!("{}", problems.join("; "));
        }
        Ok(())
    }

    fn restore(&self, snap: &Snapshot) -> Result<()> {
        if let Some(raw) = snap.raw.as_deref().and_then(decode_raw) {
            // Only valid while the adapter ids are the same (no reboot or
            // driver reset since).
            let now = query_raw(QDC_ALL_PATHS)?;
            let same_adapters = raw.paths.iter().all(|p| {
                now.paths
                    .iter()
                    .any(|q| luid_eq(q.targetInfo.adapterId, p.targetInfo.adapterId))
            });
            if same_adapters && set_config(&raw.paths, &raw.modes, SDC_APPLY | FULL).is_ok() {
                let targets: Vec<Target> = snap
                    .displays
                    .iter()
                    .filter(|d| d.connected)
                    .map(Target::from_display)
                    .collect();
                let problems = self.finish(&targets);
                if !problems.is_empty() {
                    bail!("{}", problems.join("; "));
                }
                return Ok(());
            }
        }
        let targets: Vec<Target> = snap
            .displays
            .iter()
            .filter(|d| d.connected)
            .map(Target::from_display)
            .collect();
        self.apply(&targets)
    }

    fn rescue(&self) -> Result<()> {
        set_config(&[], &[], SDC_APPLY | SDC_TOPOLOGY_EXTEND)
            .map_err(|c| anyhow!("couldn't turn the displays back on: {}", error_text(c)))
    }

    fn validate(&self, targets: &[Target]) -> Result<Option<String>> {
        let (raw, found) = read_all()?;
        let plan = plan(targets, &raw, &found)?;
        let (paths, modes) = arrays(&plan);
        // SDC_VALIDATE only checks; nothing on screen changes.
        Ok(Some(
            match set_config(&paths, &modes, SDC_VALIDATE | FULL) {
                Ok(()) => "Windows checked this setup (SDC_VALIDATE) and accepts it.".into(),
                Err(c) => format!(
                    "Windows would not take this in one step ({}); it would switch the displays first and set the modes second.",
                    error_text(c)
                ),
            },
        ))
    }

    fn describe(&self, targets: &[Target]) -> Result<Vec<String>> {
        let (raw, found) = read_all()?;
        let plan = plan(targets, &raw, &found)?;
        let (paths, modes) = arrays(&plan);
        let mut out = vec![format!(
            "SetDisplayConfig: {} path(s), {} mode(s), flags {}",
            paths.len(),
            modes.len(),
            flag_names(SDC_APPLY | FULL)
        )];
        for (p, path) in plan.paths.iter().zip(&paths) {
            let t = &p.target;
            let m = t.mode.map(|m| m.to_string()).unwrap_or_default();
            out.push(format!(
                "  on:  {} -> source {} / target {} on adapter {:08x}{:08x}: {m}, at {},{}{}, rotation {}°; {}",
                t.label,
                path.sourceInfo.id,
                path.targetInfo.id,
                path.targetInfo.adapterId.HighPart as u32,
                path.targetInfo.adapterId.LowPart,
                t.x,
                t.y,
                if t.x == 0 && t.y == 0 { " (primary)" } else { "" },
                t.rotation,
                p.note
            ));
        }
        for label in &plan.off {
            out.push(format!("  off: {label} (left out of the path array)"));
        }
        for t in targets.iter().filter(|t| t.enabled) {
            let Some(f) = found.iter().find(|f| f.display.key == t.key) else {
                continue;
            };
            if let (Some(w), Some(h)) = (t.hdr, f.display.hdr)
                && w != h
            {
                out.push(format!("  then: HDR {} on {}", onoff(w), t.label));
            }
            if let (Some(w), Some(h)) = (t.scale, f.display.scale)
                && w != h
            {
                out.push(format!("  then: scaling {w}% on {}", t.label));
            }
        }
        Ok(out)
    }
}

/// Monitors Windows has seen before but that aren't plugged in now, from the
/// registry. Used on first run when the TV is off: we can still build its
/// profile from its EDID.
pub fn known_offline() -> Vec<(Identity, Option<Mode>)> {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegEnumKeyExW, RegOpenKeyExW,
    };
    fn subkeys(root: HKEY, path: &str) -> Vec<String> {
        let mut out = Vec::new();
        let p = wide(path);
        let mut h: HKEY = std::ptr::null_mut();
        if unsafe { RegOpenKeyExW(root, p.as_ptr(), 0, KEY_READ, &mut h) } != ERROR_SUCCESS {
            return out;
        }
        for i in 0..512u32 {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            let r = unsafe {
                RegEnumKeyExW(
                    h,
                    i,
                    buf.as_mut_ptr(),
                    &mut len,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if r != ERROR_SUCCESS {
                break;
            }
            out.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        unsafe { RegCloseKey(h) };
        out
    }
    let base = "SYSTEM\\CurrentControlSet\\Enum\\DISPLAY";
    let mut out: Vec<(Identity, Option<Mode>)> = Vec::new();
    for model in subkeys(HKEY_LOCAL_MACHINE, base) {
        for inst in subkeys(HKEY_LOCAL_MACHINE, &format!("{base}\\{model}")) {
            let sub = format!("{base}\\{model}\\{inst}\\Device Parameters");
            let Some(e) = read_reg_binary(&sub, "EDID").and_then(|b| edid::parse(&b)) else {
                continue;
            };
            let id = Identity {
                make: e.make,
                product: e.product,
                serial: e.serial,
                name: e.name,
                port: String::new(),
            };
            if !out.iter().any(|(o, _)| o == &id) {
                out.push((id, e.preferred));
            }
        }
    }
    out
}

#[allow(dead_code)]
fn _assert_send() {
    fn is_send<T: Send>() {}
    is_send::<Ccd>();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_round_trip() {
        let l = LUID {
            LowPart: 0x1234abcd,
            HighPart: -2,
        };
        let k = key_of(l, 4352);
        let (l2, t) = parse_key(&k).unwrap();
        assert!(luid_eq(l, l2));
        assert_eq!(t, 4352);
        assert!(parse_key("nope").is_none());
    }

    #[test]
    fn dpi_steps() {
        // Recommended 150% (index 2), current one step below, range 100..=225.
        let (cur, all, rec) = dpi_from_rel(-2, -1, 3).unwrap();
        assert_eq!(cur, 125);
        assert_eq!(rec, 2);
        assert_eq!(all, vec![100, 125, 150, 175, 200, 225]);
    }

    #[test]
    fn exact_rates_replace_rounded() {
        let mut modes = vec![
            Mode::new(2560, 1440, 499.0),
            Mode::new(2560, 1440, 240.0),
            Mode::new(1920, 1080, 60.0),
        ];
        refine_modes(&mut modes, &[Mode::new(2560, 1440, 499.91)]);
        assert_eq!(modes[0], Mode::new(2560, 1440, 499.91));
        assert_eq!(modes.len(), 3);
    }

    #[test]
    fn rational() {
        assert_eq!(
            rational_mhz(DISPLAYCONFIG_RATIONAL {
                Numerator: 120000,
                Denominator: 1001
            }),
            119880
        );
        assert_eq!(
            rational_mhz(DISPLAYCONFIG_RATIONAL {
                Numerator: 0,
                Denominator: 0
            }),
            0
        );
    }

    #[test]
    fn raw_round_trip() {
        let mut p = DISPLAYCONFIG_PATH_INFO::default();
        p.targetInfo.id = 77;
        p.flags = 1;
        let m = DISPLAYCONFIG_MODE_INFO {
            id: 5,
            ..Default::default()
        };
        let raw = Raw {
            paths: vec![p],
            modes: vec![m],
        };
        let back = decode_raw(&encode_raw(&raw)).unwrap();
        assert_eq!(back.paths[0].targetInfo.id, 77);
        assert_eq!(back.modes[0].id, 5);
        assert!(decode_raw("ccd1:2:00:00").is_none());
    }
}
