//! Windows audio endpoints through Core Audio, plus the undocumented `IPolicyConfig` interface that
//! the Sound control panel itself uses to change default devices and rename them (no admin needed).

#![allow(non_snake_case)]

use std::ffi::c_void;
use windows::core::{interface, IUnknown, IUnknown_Vtbl, BOOL, GUID, HRESULT, PCWSTR, PWSTR};
use windows::Win32::Devices::FunctionDiscovery::{
    PKEY_DeviceInterface_FriendlyName, PKEY_Device_DeviceDesc, PKEY_Device_FriendlyName,
};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    eCapture, eCommunications, eConsole, eMultimedia, eRender, EDataFlow, ERole, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemAlloc, CoTaskMemFree, CLSCTX_ALL,
    COINIT_APARTMENTTHREADED, STGM_READ,
};
use windows::Win32::System::Variant::VT_LPWSTR;

const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

#[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: IUnknown {
    fn GetMixFormat(&self, id: PCWSTR, format: *mut *mut c_void) -> HRESULT;
    fn GetDeviceFormat(&self, id: PCWSTR, default: BOOL, format: *mut *mut c_void) -> HRESULT;
    fn ResetDeviceFormat(&self, id: PCWSTR) -> HRESULT;
    fn SetDeviceFormat(&self, id: PCWSTR, endpoint: *mut c_void, mix: *mut c_void) -> HRESULT;
    fn GetProcessingPeriod(
        &self,
        id: PCWSTR,
        default: BOOL,
        period: *mut i64,
        min: *mut i64,
    ) -> HRESULT;
    fn SetProcessingPeriod(&self, id: PCWSTR, period: *mut i64) -> HRESULT;
    fn GetShareMode(&self, id: PCWSTR, mode: *mut c_void) -> HRESULT;
    fn SetShareMode(&self, id: PCWSTR, mode: *mut c_void) -> HRESULT;
    fn GetPropertyValue(
        &self,
        id: PCWSTR,
        fx_store: BOOL,
        key: *const PROPERTYKEY,
        value: *mut PROPVARIANT,
    ) -> HRESULT;
    fn SetPropertyValue(
        &self,
        id: PCWSTR,
        fx_store: BOOL,
        key: *const PROPERTYKEY,
        value: *const PROPVARIANT,
    ) -> HRESULT;
    fn SetDefaultEndpoint(&self, id: PCWSTR, role: ERole) -> HRESULT;
    fn SetEndpointVisibility(&self, id: PCWSTR, visible: BOOL) -> HRESULT;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Render,
    Capture,
}

impl Flow {
    fn raw(self) -> EDataFlow {
        match self {
            Flow::Render => eRender,
            Flow::Capture => eCapture,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Endpoint {
    pub id: String,
    /// Full name as apps show it, "Name (Driver)".
    pub name: String,
    /// Driver part only; stays the same when the endpoint is renamed.
    pub driver: String,
}

fn com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

fn enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    com();
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn take(p: PWSTR) -> String {
    unsafe {
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const c_void));
        s
    }
}

fn endpoint(d: &IMMDevice) -> Option<Endpoint> {
    unsafe {
        let id = take(d.GetId().ok()?);
        let store = d.OpenPropertyStore(STGM_READ).ok()?;
        let read = |key| {
            store
                .GetValue(key)
                .map(|v| v.to_string())
                .unwrap_or_default()
        };
        Some(Endpoint {
            id,
            name: read(&PKEY_Device_FriendlyName),
            driver: read(&PKEY_DeviceInterface_FriendlyName),
        })
    }
}

pub fn list(flow: Flow) -> Vec<Endpoint> {
    let Ok(e) = enumerator() else {
        return Vec::new();
    };
    unsafe {
        let Ok(c) = e.EnumAudioEndpoints(flow.raw(), DEVICE_STATE_ACTIVE) else {
            return Vec::new();
        };
        (0..c.GetCount().unwrap_or(0))
            .filter_map(|i| c.Item(i).ok())
            .filter_map(|d| endpoint(&d))
            .collect()
    }
}

/// Default endpoint ids for (console, communications).
pub fn defaults(flow: Flow) -> (Option<String>, Option<String>) {
    let Ok(e) = enumerator() else {
        return (None, None);
    };
    let get = |role| unsafe {
        e.GetDefaultAudioEndpoint(flow.raw(), role)
            .ok()
            .and_then(|d| d.GetId().ok())
            .map(take)
    };
    (get(eConsole), get(eCommunications))
}

fn policy() -> windows::core::Result<IPolicyConfig> {
    com();
    unsafe { CoCreateInstance(&CLSID_POLICY_CONFIG, None, CLSCTX_ALL) }
}

/// Endpoint names must be VT_LPWSTR; `PROPVARIANT::from(&str)` makes a BSTR, which breaks the name.
fn lpwstr(s: &str) -> PROPVARIANT {
    let w = wide(s);
    unsafe {
        let p = CoTaskMemAlloc(w.len() * 2) as *mut u16;
        std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
        let mut v = PROPVARIANT::default();
        let inner = &mut *v.Anonymous.Anonymous;
        inner.vt = VT_LPWSTR;
        inner.Anonymous.pwszVal = PWSTR(p);
        v
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub fn set_defaults(
    console: Option<&str>,
    communications: Option<&str>,
) -> windows::core::Result<()> {
    let p = policy()?;
    unsafe {
        if let Some(id) = console {
            let w = wide(id);
            p.SetDefaultEndpoint(PCWSTR(w.as_ptr()), eConsole).ok()?;
            p.SetDefaultEndpoint(PCWSTR(w.as_ptr()), eMultimedia).ok()?;
        }
        if let Some(id) = communications {
            let w = wide(id);
            p.SetDefaultEndpoint(PCWSTR(w.as_ptr()), eCommunications)
                .ok()?;
        }
    }
    Ok(())
}

/// Sets the endpoint's own name, the part before the parentheses in "Name (Driver)".
pub fn rename(id: &str, name: &str) -> bool {
    let Ok(p) = policy() else { return false };
    let w = wide(id);
    let value = lpwstr(name);
    unsafe {
        p.SetPropertyValue(PCWSTR(w.as_ptr()), BOOL(0), &PKEY_Device_DeviceDesc, &value)
            .is_ok()
    }
}

const INTERFACE_NAME_VALUE: &str = "{b3f8fa53-0004-438e-9003-51a46e139bfc},6";

fn endpoint_key(id: &str, flow: Flow) -> Option<String> {
    let guid = id.rsplit('.').next().filter(|g| g.starts_with('{'))?;
    let kind = match flow {
        Flow::Render => "Render",
        Flow::Capture => "Capture",
    };
    Some(format!(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\{kind}\{guid}\Properties"
    ))
}

/// Sets the driver part of "Name (Driver)". Needs administrator rights.
/// `Some(false)` when the registry already held that name.
pub fn set_interface_name(id: &str, flow: Flow, name: &str) -> Option<bool> {
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE,
        KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
    };
    if let Ok(p) = policy() {
        let w = wide(id);
        let value = lpwstr(name);
        unsafe {
            let _ = p.SetPropertyValue(
                PCWSTR(w.as_ptr()),
                BOOL(0),
                &PKEY_DeviceInterface_FriendlyName,
                &value,
            );
        }
    }
    let path = endpoint_key(id, flow)?;
    let (path, value_name, data) = (wide(&path), wide(INTERFACE_NAME_VALUE), wide(name));
    let bytes: Vec<u8> = data.iter().flat_map(|c| c.to_le_bytes()).collect();
    unsafe {
        let mut key = HKEY::default();
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(path.as_ptr()),
            None,
            KEY_QUERY_VALUE | KEY_SET_VALUE,
            &mut key,
        )
        .ok()
        .ok()?;
        let mut current = vec![0u8; bytes.len() + 2];
        let mut len = current.len() as u32;
        let same = RegQueryValueExW(
            key,
            PCWSTR(value_name.as_ptr()),
            None,
            None,
            Some(current.as_mut_ptr()),
            Some(&mut len),
        )
        .is_ok()
            && current[..len as usize]
                .strip_suffix(&[0, 0])
                .unwrap_or(&current[..len as usize])
                == bytes.strip_suffix(&[0, 0]).unwrap_or(&bytes);
        let ok = same
            || RegSetValueExW(key, PCWSTR(value_name.as_ptr()), None, REG_SZ, Some(&bytes)).is_ok();
        let _ = RegCloseKey(key);
        ok.then_some(!same)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_key_from_id() {
        assert_eq!(
            endpoint_key(
                "{0.0.1.00000000}.{84a52e58-3b97-46fb-ab69-6a59317db41e}",
                Flow::Capture
            )
            .as_deref(),
            Some(
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture\{84a52e58-3b97-46fb-ab69-6a59317db41e}\Properties"
            )
        );
        assert_eq!(endpoint_key("garbage", Flow::Render), None);
    }
}
