use windows::{
    core::{IUnknown, IUnknown_Vtbl, GUID, PCWSTR},
    Win32::{
        Foundation::PROPERTYKEY,
        Media::Audio::{
            eCapture, eConsole, eRender, EDataFlow, IMMDevice, IMMDeviceEnumerator,
            MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
        },
        System::Com::{
            CoCreateInstance, CoTaskMemFree,
            StructuredStorage::{PropVariantClear, PropVariantToStringAlloc},
            CLSCTX_ALL, STGM_READ,
        },
    },
};
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub selected: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Output,
    Input,
}
impl Flow {
    fn native(self) -> EDataFlow {
        match self {
            Self::Output => eRender,
            Self::Input => eCapture,
        }
    }
}
unsafe fn device_id(device: &IMMDevice) -> Option<String> {
    let raw = device.GetId().ok()?;
    let id = raw.to_string().ok();
    CoTaskMemFree(Some(raw.0.cast()));
    id
}
pub fn enumerate(flow: Flow) -> Option<Vec<Device>> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let default = enumerator
            .GetDefaultAudioEndpoint(flow.native(), eConsole)
            .ok()
            .and_then(|device| device_id(&device));
        let list = enumerator
            .EnumAudioEndpoints(flow.native(), DEVICE_STATE_ACTIVE)
            .ok()?;
        let key = PROPERTYKEY {
            fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
            pid: 14,
        };
        let mut result = Vec::new();
        for i in 0..list.GetCount().ok()? {
            let Ok(device) = list.Item(i) else {
                continue;
            };
            let Some(id) = device_id(&device) else {
                continue;
            };
            let name = device
                .OpenPropertyStore(STGM_READ)
                .ok()
                .and_then(|store| {
                    let mut value = store.GetValue(&key).ok()?;
                    let text = PropVariantToStringAlloc(&value).ok().and_then(|raw| {
                        let name = raw.to_string().ok();
                        CoTaskMemFree(Some(raw.0.cast()));
                        name
                    });
                    let _ = PropVariantClear(&mut value);
                    text
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Аудиоустройство".into());
            result.push(Device {
                selected: default.as_ref() == Some(&id),
                name,
                id,
            });
        }
        result.sort_by(|a, b| {
            b.selected
                .cmp(&a.selected)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.id.cmp(&b.id))
        });
        Some(result)
    }
}
// Private Windows COM interface: failures must be surfaced to the user.
#[windows::core::interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: IUnknown {
    unsafe fn get_mix_format(&self) -> windows::core::HRESULT;
    unsafe fn get_device_format(&self) -> windows::core::HRESULT;
    unsafe fn reset_device_format(&self) -> windows::core::HRESULT;
    unsafe fn set_device_format(&self) -> windows::core::HRESULT;
    unsafe fn get_processing_period(&self) -> windows::core::HRESULT;
    unsafe fn set_processing_period(&self) -> windows::core::HRESULT;
    unsafe fn get_share_mode(&self) -> windows::core::HRESULT;
    unsafe fn set_share_mode(&self) -> windows::core::HRESULT;
    unsafe fn get_property_value(&self) -> windows::core::HRESULT;
    unsafe fn set_property_value(&self) -> windows::core::HRESULT;
    unsafe fn set_default_endpoint(&self, id: PCWSTR, role: i32) -> windows::core::HRESULT;
    unsafe fn set_endpoint_visibility(&self) -> windows::core::HRESULT;
}
pub fn set_default(id: &str) -> Result<(), String> {
    unsafe {
        let class = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
        let policy: IPolicyConfig = CoCreateInstance(&class, None, CLSCTX_ALL)
            .map_err(|_| "Windows не поддерживает переключение".to_owned())?;
        let id: Vec<u16> = id.encode_utf16().chain(Some(0)).collect();
        for role in 0..=2 {
            if policy
                .set_default_endpoint(PCWSTR(id.as_ptr()), role)
                .is_err()
            {
                return Err(if role == 0 {
                    "Не удалось переключить устройство"
                } else {
                    "Переключены не все роли Windows"
                }
                .to_owned());
            }
        }
        Ok(())
    }
}
fn key_active(key: &winreg::RegKey) -> bool {
    let start = key.get_value::<u64, _>("LastUsedTimeStart").unwrap_or(0);
    let stop = key.get_value::<u64, _>("LastUsedTimeStop").unwrap_or(0);
    start > 0 && (stop == 0 || start > stop)
}
pub fn capability_active(capability: &str) -> Option<bool> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let root = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(format!(
            r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\{}",
            capability
        ))
        .ok()?;
    for name in root.enum_keys().flatten() {
        let Ok(key) = root.open_subkey(&name) else {
            continue;
        };
        if key_active(&key) {
            return Some(true);
        }
        if name.eq_ignore_ascii_case("NonPackaged") {
            for child in key.enum_keys().flatten() {
                if key
                    .open_subkey(child)
                    .map(|entry| key_active(&entry))
                    .unwrap_or(false)
                {
                    return Some(true);
                }
            }
        }
    }
    Some(false)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn privacy_key_requires_a_real_start() {
        let root = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
        assert!(!key_active(&root));
    }
    #[test]
    fn policy_interface_is_available_without_changing_defaults() {
        let _com = wmi::COMLibrary::new().unwrap();
        let class = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
        let policy: windows::core::Result<IPolicyConfig> =
            unsafe { CoCreateInstance(&class, None, CLSCTX_ALL) };
        assert!(
            policy.is_ok(),
            "default-device switching is unavailable on this Windows installation"
        );
    }

    #[test]
    fn audio_endpoints_can_be_enumerated() {
        let _com = wmi::COMLibrary::new().unwrap();
        for flow in [Flow::Output, Flow::Input] {
            let devices = enumerate(flow).expect("endpoint enumeration should succeed");
            assert!(devices
                .iter()
                .all(|d| !d.id.is_empty() && !d.name.is_empty()));
            assert!(devices.iter().filter(|d| d.selected).count() <= 1);
        }
    }
}
