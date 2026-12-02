//! Windows default sound output and input. Listing uses the documented
//! IMMDeviceEnumerator. Windows has no documented way to change the default
//! device, so we do what SoundSwitch, EarTrumpet and friends do: the
//! undocumented IPolicyConfig interface from the Windows audio policy, which
//! has kept its shape since Windows 7. Sets the device for both the console
//! and multimedia roles (what the Sound settings page does).

use super::{Audio, AudioDevice, Flow};
use anyhow::{Result, anyhow, bail};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, EDataFlow, ERole, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture,
    eConsole, eMultimedia, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, STGM_READ,
};
use windows::core::{GUID, HRESULT, Interface, PCWSTR};

pub struct WinAudio;

/// COM has to be set up on the thread that talks to the audio APIs.
pub fn com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

fn enumerator() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .map_err(|e| anyhow!("couldn't reach the Windows audio service: {e}"))
}

fn data_flow(flow: Flow) -> EDataFlow {
    match flow {
        Flow::Output => eRender,
        Flow::Input => eCapture,
    }
}

impl Audio for WinAudio {
    fn list(&self, flow: Flow) -> Result<Vec<AudioDevice>> {
        let e = enumerator()?;
        let mut out = vec![];
        unsafe {
            let coll = e.EnumAudioEndpoints(data_flow(flow), DEVICE_STATE_ACTIVE)?;
            for i in 0..coll.GetCount()? {
                let dev = coll.Item(i)?;
                let idp = dev.GetId()?;
                let id = idp.to_string().unwrap_or_default();
                CoTaskMemFree(Some(idp.0 as *const _));
                let name = dev
                    .OpenPropertyStore(STGM_READ)
                    .and_then(|s| s.GetValue(&PKEY_Device_FriendlyName))
                    .map(|v| v.to_string())
                    .unwrap_or_default();
                out.push(AudioDevice {
                    name: if name.is_empty() { id.clone() } else { name },
                    id,
                });
            }
        }
        out.sort_by_key(|d| d.name.to_lowercase());
        Ok(out)
    }

    fn default_id(&self, flow: Flow) -> Result<Option<String>> {
        let e = enumerator()?;
        unsafe {
            match e.GetDefaultAudioEndpoint(data_flow(flow), eConsole) {
                Ok(d) => {
                    let p = d.GetId()?;
                    let s = p.to_string().ok();
                    CoTaskMemFree(Some(p.0 as *const _));
                    Ok(s)
                }
                Err(_) => Ok(None),
            }
        }
    }

    fn set_default(&self, flow: Flow, id: &str) -> Result<()> {
        if !self.list(flow)?.iter().any(|d| d.id == id) {
            bail!("that sound {} isn't connected right now", flow.word());
        }
        // CLSID_PolicyConfigClient and IID_IPolicyConfig (Windows 7 and later).
        const CLSID: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
        const IID: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
        let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let unknown: windows::core::IUnknown = CoCreateInstance(&CLSID, None, CLSCTX_ALL)
                .map_err(|e| anyhow!("the audio policy interface isn't available: {e}"))?;
            let mut raw: *mut core::ffi::c_void = std::ptr::null_mut();
            unknown.query(&IID, &mut raw).ok()?;
            if raw.is_null() {
                bail!("the audio policy interface isn't available");
            }
            // vtable: IUnknown (3), GetMixFormat, GetDeviceFormat,
            // ResetDeviceFormat, SetDeviceFormat, GetProcessingPeriod,
            // SetProcessingPeriod, GetShareMode, SetShareMode,
            // GetPropertyValue, SetPropertyValue, SetDefaultEndpoint (13).
            type SetDefault =
                unsafe extern "system" fn(*mut core::ffi::c_void, PCWSTR, ERole) -> HRESULT;
            type Release = unsafe extern "system" fn(*mut core::ffi::c_void) -> u32;
            let vtbl = *(raw as *const *const usize);
            let set: SetDefault = std::mem::transmute(*vtbl.add(13));
            let release: Release = std::mem::transmute(*vtbl.add(2));
            let mut result = Ok(());
            for role in [eConsole, eMultimedia] {
                let hr = set(raw, PCWSTR(wide.as_ptr()), role);
                if hr.is_err() {
                    result = Err(anyhow!(
                        "Windows refused to switch the sound {} ({hr:?})",
                        flow.word()
                    ));
                }
            }
            release(raw);
            result
        }
    }
}
