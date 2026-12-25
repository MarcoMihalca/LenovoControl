use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

use thiserror::Error;
use windows::core::{BSTR, PCWSTR, VARIANT};
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoInitializeSecurity, CoSetProxyBlanket, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED, EOAC_NONE, RPC_C_AUTHN_LEVEL_PKT_PRIVACY, RPC_C_IMP_LEVEL_IMPERSONATE,
    SAFEARRAY,
};

const RPC_C_AUTHN_WINNT: u32 = 10;
const RPC_C_AUTHZ_NONE: u32 = 0;
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayCreateVector, SafeArrayDestroy, SafeArrayGetLBound,
    SafeArrayGetUBound, SafeArrayUnaccessData,
};
use windows::Win32::System::Variant::{
    VARENUM, VT_ARRAY, VT_BOOL, VT_BSTR, VT_EMPTY, VT_I2, VT_I4, VT_I8, VT_NULL, VT_UI1, VT_UI2,
    VT_UI4, VT_UI8,
};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WbemLocator, WBEM_FLAG_FORWARD_ONLY,
    WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_GENERIC_FLAG_TYPE,
};

const WQL_NEXT_TIMEOUT_MS: i32 = 10_000;
const WBEM_S_TIMEDOUT_I32: i32 = 0x0004_0004;

/// Returns `true` when an HRESULT indicates a dead/stale WMI or COM RPC transport.
pub fn is_transport_hresult(code: u32) -> bool {
    matches!(
        code,
        0x8001_0108 // RPC_E_DISCONNECTED
            | 0x8004_01FD // CO_E_OBJNOTCONNECTED
            | 0x8004_100E // WBEM_E_INVALID_NAMESPACE
            | 0x8004_1015 // WBEM_E_TRANSPORT_FAILURE
            | 0x8004_1032 // WBEM_E_CALL_CANCELLED
            | 0x8004_1033 // WBEM_E_SHUTTING_DOWN
            | 0x8007_06BA // RPC_S_SERVER_UNAVAILABLE
            | 0x8007_06BE // RPC_S_CALL_FAILED
            | 0x8007_06BF // RPC_S_CALL_FAILED_DNE
    )
}

/// Validates a boolean-like WMI `u32` flag, rejecting `0` and the `-1` (`u32::MAX`) error sentinel.
#[inline]
pub fn filter_wmi_flag(raw: u32) -> bool {
    raw != 0 && raw != u32::MAX
}

/// Validates a WMI temperature reading in °C, rejecting `0`, `u32::MAX`, and implausible values.
#[inline]
pub fn filter_wmi_temp_c(raw: u32) -> Option<u32> {
    (1..150).contains(&raw).then_some(raw)
}

/// Validates a direct WMI fan RPM reading (`0` = stopped, `> 15_000` or `u32::MAX` = error sentinel).
#[inline]
pub fn filter_wmi_fan_rpm(raw: u32) -> Option<u32> {
    (raw <= 15_000).then_some(raw)
}

#[derive(Debug, Error)]
pub enum WmiError {
    #[error("Windows COM/WMI error: {0}")]
    Win(#[from] windows::core::Error),
    #[error("WMI object not found: {0}")]
    NotFound(String),
    #[error("Missing WMI property/parameter '{0}'")]
    MissingField(String),
    #[error("Unexpected WMI value type for '{0}'")]
    TypeMismatch(String),
}

impl WmiError {
    /// Returns `true` if this error likely reflects a broken COM/WMI transport or restarted `winmgmt`.
    pub fn is_transport_error(&self) -> bool {
        match self {
            WmiError::Win(err) => is_transport_hresult(err.code().0 as u32),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum WmiValue {
    Empty,
    Bool(bool),
    U8(u8),
    U16(u16),
    U32(u32),
    I32(i32),
    U64(u64),
    String(String),
    U8Array(Vec<u8>),
    U16Array(Vec<u16>),
    U32Array(Vec<u32>),
}

impl WmiValue {
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            WmiValue::U8(v) => Some(*v as u64),
            WmiValue::U16(v) => Some(*v as u64),
            WmiValue::U32(v) => Some(*v as u64),
            // WMI COM frequently marshals uint32 properties (e.g. capability bitmasks, AdapterRAM) as VT_I4;
            // preserve all 32 unsigned bits rather than failing when bit 31 is set.
            WmiValue::I32(v) => Some((*v as u32) as u64),
            WmiValue::U64(v) => Some(*v),
            // WMI CIM uint64 fields (Capacity, Size, etc.) arrive as VT_BSTR decimal strings
            WmiValue::String(s) => s.trim().parse::<u64>().ok(),
            _ => None,
        }
    }

    pub fn as_u32(&self) -> Option<u32> {
        match self {
            WmiValue::U8(v) => Some(*v as u32),
            WmiValue::U16(v) => Some(*v as u32),
            WmiValue::U32(v) => Some(*v),
            WmiValue::I32(v) => Some(*v as u32),
            WmiValue::U64(v) => u32::try_from(*v).ok(),
            WmiValue::Bool(v) => Some(u32::from(*v)),
            // Some Lenovo WMI tables (e.g. LENOVO_INTELLIGENT_OP_LIST.mode) encode integers as VT_BSTR.
            WmiValue::String(s) => s.trim().parse::<u32>().ok(),
            _ => None,
        }
    }

    pub fn as_u16(&self) -> Option<u16> {
        self.as_u32().and_then(|v| u16::try_from(v).ok())
    }

    pub fn as_u8(&self) -> Option<u8> {
        self.as_u32().and_then(|v| u8::try_from(v).ok())
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            WmiValue::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_u16_vec(&self) -> Option<Vec<u16>> {
        match self {
            WmiValue::U16Array(v) => Some(v.clone()),
            WmiValue::U32Array(v) => v.iter().map(|&x| u16::try_from(x).ok()).collect(),
            WmiValue::U8Array(v) => Some(v.iter().map(|&x| x as u16).collect()),
            _ => None,
        }
    }

    pub fn as_u32_vec(&self) -> Option<Vec<u32>> {
        match self {
            WmiValue::U32Array(v) => Some(v.clone()),
            WmiValue::U16Array(v) => Some(v.iter().map(|&x| x as u32).collect()),
            WmiValue::U8Array(v) => Some(v.iter().map(|&x| x as u32).collect()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct WmiRow {
    pub relpath: String,
    pub fields: BTreeMap<String, WmiValue>,
}

impl WmiRow {
    pub fn get_u64(&self, name: &str) -> Result<u64, WmiError> {
        self.fields
            .get(name)
            .ok_or_else(|| WmiError::MissingField(name.to_string()))?
            .as_u64()
            .ok_or_else(|| WmiError::TypeMismatch(name.to_string()))
    }

    pub fn get_u32(&self, name: &str) -> Result<u32, WmiError> {
        self.fields
            .get(name)
            .ok_or_else(|| WmiError::MissingField(name.to_string()))?
            .as_u32()
            .ok_or_else(|| WmiError::TypeMismatch(name.to_string()))
    }

    pub fn get_u16(&self, name: &str) -> Result<u16, WmiError> {
        self.fields
            .get(name)
            .ok_or_else(|| WmiError::MissingField(name.to_string()))?
            .as_u16()
            .ok_or_else(|| WmiError::TypeMismatch(name.to_string()))
    }

    pub fn get_u8(&self, name: &str) -> Result<u8, WmiError> {
        self.fields
            .get(name)
            .ok_or_else(|| WmiError::MissingField(name.to_string()))?
            .as_u8()
            .ok_or_else(|| WmiError::TypeMismatch(name.to_string()))
    }

    pub fn get_string(&self, name: &str) -> Result<String, WmiError> {
        self.fields
            .get(name)
            .ok_or_else(|| WmiError::MissingField(name.to_string()))?
            .as_str()
            .map(ToOwned::to_owned)
            .ok_or_else(|| WmiError::TypeMismatch(name.to_string()))
    }

    pub fn get_u16_vec(&self, name: &str) -> Result<Vec<u16>, WmiError> {
        self.fields
            .get(name)
            .ok_or_else(|| WmiError::MissingField(name.to_string()))?
            .as_u16_vec()
            .ok_or_else(|| WmiError::TypeMismatch(name.to_string()))
    }

    pub fn get_u32_vec(&self, name: &str) -> Result<Vec<u32>, WmiError> {
        self.fields
            .get(name)
            .ok_or_else(|| WmiError::MissingField(name.to_string()))?
            .as_u32_vec()
            .ok_or_else(|| WmiError::TypeMismatch(name.to_string()))
    }
}

pub struct WmiClient {
    services: IWbemServices,
}

impl WmiClient {
    pub fn connect_root_wmi() -> Result<Self, WmiError> {
        Self::connect(r"ROOT\WMI")
    }

    pub fn connect(namespace: &str) -> Result<Self, WmiError> {
        init_com_once()?;
        unsafe {
            let locator: IWbemLocator =
                CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
            let services = locator.ConnectServer(
                &BSTR::from(namespace),
                &BSTR::new(),
                &BSTR::new(),
                &BSTR::new(),
                0,
                &BSTR::new(),
                None,
            )?;

            CoSetProxyBlanket(
                &services,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                None,
                RPC_C_AUTHN_LEVEL_PKT_PRIVACY,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            )?;

            Ok(Self { services })
        }
    }

    pub fn query_class(&self, class_name: &str) -> Result<Vec<WmiRow>, WmiError> {
        self.query_wql(&format!("SELECT * FROM {class_name}"))
    }

    pub fn query_wql(&self, wql: &str) -> Result<Vec<WmiRow>, WmiError> {
        unsafe {
            let enumerator = self.services.ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from(wql),
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            )?;

            let _ = CoSetProxyBlanket(
                &enumerator,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                None,
                RPC_C_AUTHN_LEVEL_PKT_PRIVACY,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            );

            let mut rows = Vec::new();
            loop {
                let mut objs = [None; 1];
                let mut returned = 0u32;
                let hr = enumerator.Next(WQL_NEXT_TIMEOUT_MS, &mut objs, &mut returned);
                if hr.is_err() {
                    return Err(WmiError::Win(hr.into()));
                }
                if hr.0 == WBEM_S_TIMEDOUT_I32 {
                    return Err(WmiError::Win(hr.into()));
                }
                if returned > 0 {
                    if let Some(obj) = objs[0].take() {
                        rows.push(extract_row(&obj)?);
                    }
                }
                if returned == 0 || hr == S_FALSE {
                    break;
                }
            }
            Ok(rows)
        }
    }

    pub fn first_instance_path(&self, class_name: &str) -> Result<String, WmiError> {
        let rows = self.query_class(class_name)?;
        rows.into_iter()
            .next()
            .map(|r| r.relpath)
            .filter(|p| !p.is_empty())
            .ok_or_else(|| WmiError::NotFound(class_name.to_string()))
    }

    pub fn exec_method(
        &self,
        class_name: &str,
        instance_path: &str,
        method_name: &str,
        in_args: &[(&str, WmiValue)],
    ) -> Result<WmiRow, WmiError> {
        unsafe {
            let mut class_obj: Option<IWbemClassObject> = None;
            self.services.GetObject(
                &BSTR::from(class_name),
                WBEM_GENERIC_FLAG_TYPE(0),
                None,
                Some(&mut class_obj),
                None,
            )?;
            let class_obj =
                class_obj.ok_or_else(|| WmiError::NotFound(class_name.to_string()))?;

            let method_wide = to_wide_null(method_name);
            let mut in_sig: Option<IWbemClassObject> = None;
            class_obj.GetMethod(
                PCWSTR(method_wide.as_ptr()),
                0,
                &mut in_sig,
                std::ptr::null_mut(),
            )?;

            let in_instance = if let Some(sig) = in_sig {
                if in_args.is_empty() {
                    None
                } else {
                    let inst = sig.SpawnInstance(0)?;
                    for (name, val) in in_args {
                        let name_w = to_wide_null(name);
                        let variant = wmi_value_to_variant(val)?;
                        inst.Put(PCWSTR(name_w.as_ptr()), 0, &variant, 0)?;
                    }
                    Some(inst)
                }
            } else {
                None
            };

            let mut out_params: Option<IWbemClassObject> = None;
            self.services.ExecMethod(
                &BSTR::from(instance_path),
                &BSTR::from(method_name),
                WBEM_GENERIC_FLAG_TYPE(0),
                None,
                in_instance.as_ref(),
                Some(&mut out_params),
                None,
            )?;

            match out_params {
                Some(out_obj) => extract_row(&out_obj),
                None => Ok(WmiRow::default()),
            }
        }
    }

    pub fn subscribe_events<F>(
        &self,
        wql: &str,
        stop: &AtomicBool,
        mut on_event: F,
    ) -> Result<(), WmiError>
    where
        F: FnMut(WmiRow),
    {
        unsafe {
            let enumerator = self.services.ExecNotificationQuery(
                &BSTR::from("WQL"),
                &BSTR::from(wql),
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            )?;

            let _ = CoSetProxyBlanket(
                &enumerator,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                None,
                RPC_C_AUTHN_LEVEL_PKT_PRIVACY,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            );

            let mut empty_ok_count = 0u32;
            while !stop.load(Ordering::Relaxed) {
                let mut objs = [None; 1];
                let mut returned = 0u32;
                let hr = enumerator.Next(1000, &mut objs, &mut returned);
                if returned > 0 {
                    empty_ok_count = 0;
                    if let Some(obj) = objs[0].take() {
                        if let Ok(row) = extract_row(&obj) {
                            on_event(row);
                        }
                    }
                } else if hr == S_FALSE {
                    // Enumerator reached end cleanly (e.g. unsupported event provider); avoid spinning.
                    break;
                } else if hr.0 == WBEM_S_TIMEDOUT_I32 {
                    empty_ok_count = 0;
                    continue;
                } else if hr.0 == 0 {
                    // Provider returned S_OK with 0 events; back off and break if persistent to avoid spinning.
                    empty_ok_count = empty_ok_count.saturating_add(1);
                    if empty_ok_count >= 3 {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(200));
                } else if hr.is_err() {
                    return Err(WmiError::Win(hr.into()));
                }
            }
            Ok(())
        }
    }
}

fn init_com_once() -> Result<(), WmiError> {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        if hr.is_err() && hr != RPC_E_CHANGED_MODE {
            hr.ok()?;
        }
        // CoInitializeSecurity returns RPC_E_TOO_LATE if already called in process; ignore that.
        let _ = CoInitializeSecurity(
            None,
            -1,
            None,
            None,
            RPC_C_AUTHN_LEVEL_PKT_PRIVACY,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
            None,
        );
    }
    Ok(())
}

struct SafeArrayGuard {
    psa: *mut SAFEARRAY,
    accessed: bool,
    owned: bool,
}

impl SafeArrayGuard {
    fn owned(psa: *mut SAFEARRAY) -> Self {
        Self {
            psa,
            accessed: false,
            owned: true,
        }
    }

    fn borrowed(psa: *mut SAFEARRAY) -> Self {
        Self {
            psa,
            accessed: false,
            owned: false,
        }
    }

    unsafe fn access(&mut self) -> Result<*mut std::ffi::c_void, WmiError> {
        let mut ptr = std::ptr::null_mut();
        SafeArrayAccessData(self.psa, &mut ptr)?;
        self.accessed = true;
        Ok(ptr)
    }

    unsafe fn unaccess(&mut self) -> Result<(), WmiError> {
        if self.accessed {
            self.accessed = false;
            SafeArrayUnaccessData(self.psa)?;
        }
        Ok(())
    }

    fn release_ownership(mut self) -> *mut SAFEARRAY {
        self.owned = false;
        self.psa
    }
}

impl Drop for SafeArrayGuard {
    fn drop(&mut self) {
        if !self.psa.is_null() {
            unsafe {
                if self.accessed {
                    let _ = SafeArrayUnaccessData(self.psa);
                }
                if self.owned {
                    let _ = SafeArrayDestroy(self.psa);
                }
            }
        }
    }
}

fn safe_array_len(lbound: i32, ubound: i32) -> usize {
    ubound
        .checked_sub(lbound)
        .and_then(|d| d.checked_add(1))
        .filter(|&n| n > 0)
        .map(|n| n as usize)
        .unwrap_or(0)
}

unsafe fn extract_row(obj: &IWbemClassObject) -> Result<WmiRow, WmiError> {
    let mut row = WmiRow::default();

    // Extract __RELPATH if present
    let rel_name = to_wide_null("__RELPATH");
    let mut rel_var = VARIANT::default();
    if obj
        .Get(PCWSTR(rel_name.as_ptr()), 0, &mut rel_var, None, None)
        .is_ok()
    {
        if let WmiValue::String(s) = variant_to_wmi_value(&rel_var) {
            row.relpath = s;
        }
    }

    // Enumerate non-system properties
    let names_sa = obj.GetNames(
        PCWSTR::null(),
        windows::Win32::System::Wmi::WBEM_FLAG_NONSYSTEM_ONLY,
        std::ptr::null(),
    )?;

    if !names_sa.is_null() {
        let mut guard = SafeArrayGuard::owned(names_sa);
        let lbound = SafeArrayGetLBound(names_sa, 1)?;
        let ubound = SafeArrayGetUBound(names_sa, 1)?;
        let count = safe_array_len(lbound, ubound);
        if count > 0 {
            let data_ptr = guard.access()?;
            if !data_ptr.is_null() {
                let slice = std::slice::from_raw_parts(data_ptr as *const BSTR, count);
                for bstr_name in slice {
                    let prop_name = bstr_name.to_string();
                    let wide = to_wide_null(&prop_name);
                    let mut val = VARIANT::default();
                    if obj
                        .Get(PCWSTR(wide.as_ptr()), 0, &mut val, None, None)
                        .is_ok()
                    {
                        row.fields.insert(prop_name, variant_to_wmi_value(&val));
                    }
                }
            }
        }
    }

    Ok(row)
}

unsafe fn variant_to_wmi_value(var: &VARIANT) -> WmiValue {
    let raw = var.as_raw();
    let vt = VARENUM(raw.Anonymous.Anonymous.vt);

    if vt == VT_EMPTY || vt == VT_NULL {
        return WmiValue::Empty;
    }

    // Handle SAFEARRAY variants
    if (vt.0 & VT_ARRAY.0) != 0 {
        let base_vt = VARENUM(vt.0 & !VT_ARRAY.0);
        let psa = raw.Anonymous.Anonymous.Anonymous.parray.cast::<SAFEARRAY>();
        if psa.is_null() {
            return WmiValue::Empty;
        }
        let Ok(lbound) = SafeArrayGetLBound(psa, 1) else {
            return WmiValue::Empty;
        };
        let Ok(ubound) = SafeArrayGetUBound(psa, 1) else {
            return WmiValue::Empty;
        };
        let count = safe_array_len(lbound, ubound);
        if count == 0 {
            return if base_vt == VT_UI1 {
                WmiValue::U8Array(Vec::new())
            } else if base_vt == VT_UI2 || base_vt == VT_I2 {
                WmiValue::U16Array(Vec::new())
            } else if base_vt == VT_UI4 || base_vt == VT_I4 {
                WmiValue::U32Array(Vec::new())
            } else {
                WmiValue::Empty
            };
        }
        let mut guard = SafeArrayGuard::borrowed(psa);
        let Ok(ptr) = guard.access() else {
            return WmiValue::Empty;
        };
        if ptr.is_null() {
            return WmiValue::Empty;
        }
        return if base_vt == VT_UI1 {
            let slice = std::slice::from_raw_parts(ptr as *const u8, count);
            WmiValue::U8Array(slice.to_vec())
        } else if base_vt == VT_UI2 || base_vt == VT_I2 {
            let slice = std::slice::from_raw_parts(ptr as *const u16, count);
            WmiValue::U16Array(slice.to_vec())
        } else if base_vt == VT_UI4 || base_vt == VT_I4 {
            let slice = std::slice::from_raw_parts(ptr as *const u32, count);
            WmiValue::U32Array(slice.to_vec())
        } else {
            WmiValue::Empty
        };
    }

    if vt == VT_BOOL {
        return WmiValue::Bool(raw.Anonymous.Anonymous.Anonymous.boolVal != 0);
    }
    if vt == VT_UI1 {
        return WmiValue::U8(raw.Anonymous.Anonymous.Anonymous.bVal);
    }
    if vt == VT_UI2 {
        return WmiValue::U16(raw.Anonymous.Anonymous.Anonymous.uiVal);
    }
    if vt == VT_I2 {
        return WmiValue::U16(raw.Anonymous.Anonymous.Anonymous.iVal as u16);
    }
    if vt == VT_UI4 {
        return WmiValue::U32(raw.Anonymous.Anonymous.Anonymous.ulVal);
    }
    if vt == VT_I4 {
        return WmiValue::I32(raw.Anonymous.Anonymous.Anonymous.lVal);
    }
    if vt == VT_UI8 {
        return WmiValue::U64(raw.Anonymous.Anonymous.Anonymous.ullVal);
    }
    if vt == VT_I8 {
        return WmiValue::U64(raw.Anonymous.Anonymous.Anonymous.llVal as u64);
    }
    if vt == VT_BSTR {
        let s = BSTR::try_from(var).map(|b| b.to_string()).unwrap_or_default();
        return WmiValue::String(s);
    }

    // Fallback string extraction (WMI occasionally encodes uint64/uint32 as BSTR)
    if let Ok(b) = BSTR::try_from(var) {
        return WmiValue::String(b.to_string());
    }
    WmiValue::Empty
}

unsafe fn wmi_value_to_variant(val: &WmiValue) -> Result<VARIANT, WmiError> {
    match val {
        WmiValue::Empty => Ok(VARIANT::default()),
        WmiValue::Bool(b) => Ok(VARIANT::from(*b)),
        WmiValue::U8(v) => Ok(VARIANT::from(*v)),
        WmiValue::U16(v) => Ok(VARIANT::from(*v)),
        // Note: WMI COM methods expect VT_I4 for uint32 scalar inputs in many ACPI providers,
        // while VARIANT::from(u32) uses VT_UI4; VT_I4 is universally accepted by Lenovo ACPI WMI.
        WmiValue::U32(v) => Ok(VARIANT::from(*v as i32)),
        WmiValue::I32(v) => Ok(VARIANT::from(*v)),
        WmiValue::U64(v) => Ok(VARIANT::from(*v)),
        WmiValue::String(s) => Ok(VARIANT::from(BSTR::from(s.as_str()))),
        WmiValue::U8Array(bytes) => {
            let psa = SafeArrayCreateVector(VT_UI1, 0, bytes.len() as u32);
            if psa.is_null() {
                return Err(WmiError::TypeMismatch("SafeArrayCreateVector(VT_UI1)".into()));
            }
            let mut guard = SafeArrayGuard::owned(psa);
            if !bytes.is_empty() {
                let ptr = guard.access()?;
                if ptr.is_null() {
                    return Err(WmiError::TypeMismatch("SafeArrayAccessData null ptr".into()));
                }
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
                guard.unaccess()?;
            }

            let raw_psa = guard.release_ownership();
            let mut raw: windows::core::imp::VARIANT = std::mem::zeroed();
            raw.Anonymous.Anonymous.vt = VT_ARRAY.0 | VT_UI1.0;
            raw.Anonymous.Anonymous.Anonymous.parray = raw_psa.cast();
            Ok(VARIANT::from_raw(raw))
        }
        WmiValue::U16Array(_) | WmiValue::U32Array(_) => Err(WmiError::TypeMismatch(
            "Unsupported array input type".into(),
        )),
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wmi_value_as_u32_parses_numeric_strings() {
        assert_eq!(WmiValue::String("4".into()).as_u32(), Some(4));
        assert_eq!(WmiValue::String(" 2 ".into()).as_u32(), Some(2));
        assert_eq!(WmiValue::String("0".into()).as_u32(), Some(0));
        assert_eq!(WmiValue::String("".into()).as_u32(), None);
        assert_eq!(WmiValue::String("abc".into()).as_u32(), None);
        assert_eq!(WmiValue::String("-1".into()).as_u32(), None);
        assert_eq!(WmiValue::String("4294967296".into()).as_u32(), None);
    }

    #[test]
    fn wmi_value_i32_bit31_preserves_unsigned_bits() {
        assert_eq!(WmiValue::I32(-1).as_u32(), Some(u32::MAX));
        assert_eq!(WmiValue::I32(i32::MIN).as_u32(), Some(0x8000_0000));
        assert_eq!(WmiValue::I32(i32::MIN).as_u64(), Some(0x8000_0000));
        assert_eq!(WmiValue::I32(-1).as_u64(), Some(u32::MAX as u64));
        assert_eq!(safe_array_len(0, -1), 0);
        assert_eq!(safe_array_len(0, 3), 4);
    }

    #[test]
    fn wmi_as_u16_vec_rejects_narrowing_overflow() {
        assert_eq!(
            WmiValue::U32Array(vec![0, 1400, 65_535]).as_u16_vec(),
            Some(vec![0, 1400, 65_535])
        );
        assert_eq!(WmiValue::U32Array(vec![1400, 65_536]).as_u16_vec(), None);
        assert_eq!(WmiValue::U32Array(vec![u32::MAX]).as_u16_vec(), None);
        assert_eq!(
            WmiValue::U8Array(vec![1, 2, 3]).as_u16_vec(),
            Some(vec![1, 2, 3])
        );
    }

    #[test]
    fn wmi_sentinel_and_transport_error_filters() {
        assert!(!filter_wmi_flag(0));
        assert!(!filter_wmi_flag(u32::MAX));
        assert!(filter_wmi_flag(1));
        assert!(filter_wmi_flag(2));

        assert_eq!(filter_wmi_temp_c(0), None);
        assert_eq!(filter_wmi_temp_c(65), Some(65));
        assert_eq!(filter_wmi_temp_c(150), None);
        assert_eq!(filter_wmi_temp_c(u32::MAX), None);

        assert_eq!(filter_wmi_fan_rpm(0), Some(0));
        assert_eq!(filter_wmi_fan_rpm(3200), Some(3200));
        assert_eq!(filter_wmi_fan_rpm(15_000), Some(15_000));
        assert_eq!(filter_wmi_fan_rpm(15_001), None);
        assert_eq!(filter_wmi_fan_rpm(0xFFFF), None);
        assert_eq!(filter_wmi_fan_rpm(u32::MAX), None);

        assert!(is_transport_hresult(0x8001_0108));
        assert!(is_transport_hresult(0x8004_1015));
        assert!(is_transport_hresult(0x8007_06BA));
        assert!(is_transport_hresult(0x8004_1033));
        assert!(!is_transport_hresult(0x8004_1002));
        assert!(!is_transport_hresult(0));
    }

    #[test]
    fn queries_win32_computersystem_via_com_wmi() {
        let Ok(client) = WmiClient::connect(r"ROOT\CIMV2") else {
            return;
        };
        let rows = client
            .query_class("Win32_ComputerSystem")
            .expect("query Win32_ComputerSystem");
        assert!(!rows.is_empty(), "expected at least one Win32_ComputerSystem row");
        let manufacturer = rows[0].get_string("Manufacturer").unwrap_or_default();
        assert!(!manufacturer.is_empty(), "expected non-empty Manufacturer");
    }
}
