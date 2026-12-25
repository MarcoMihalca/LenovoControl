use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::time::{Duration, Instant};

use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhGetFormattedCounterValue, PdhOpenQueryW, PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W,
    PDH_FMT_DOUBLE, PDH_FMT_LARGE,
};

const ERROR_SUCCESS_U32: u32 = 0;
const PDH_MORE_DATA_U32: u32 = 0x8000_07D2;

/// Live integrated GPU telemetry (e.g. AMD Radeon 760M on Ryzen 5 7640HS), read natively via
/// DXGI adapter LUID discovery + Windows PDH WDDM GPU Performance Counters (exact Task Manager source).
#[derive(Debug, Clone, Default)]
pub struct IgpuTelemetry {
    pub available: bool,
    pub name: Option<String>,
    pub utilization_pct: Option<f32>,
    pub dedicated_used_mb: Option<u64>,
    pub dedicated_total_mb: Option<u64>,
    pub shared_used_mb: Option<u64>,
    pub shared_total_mb: Option<u64>,
    pub power_watts: Option<f32>,
    pub temp_c: Option<u32>,
}

#[derive(Debug, Clone)]
struct IgpuAdapterInfo {
    name: String,
    vendor_id: u32,
    luid_str: String,
    dedicated_total_mb: u64,
    shared_total_mb: u64,
}

/// Persistent Win32 PDH query handle for low-overhead (<1ms) live iGPU utilization & VRAM polling,
/// paired with optional AMD ADLX (`amdadlx64.dll`) power/temperature telemetry on AMD iGPUs.
pub struct IgpuMonitor {
    adapter: Option<IgpuAdapterInfo>,
    query: isize,
    engine_counter: isize,
    dedicated_counter: isize,
    shared_counter: isize,
    adlx: Option<AdlxIgpuMonitor>,
    last_init_attempt: Option<Instant>,
}

impl IgpuMonitor {
    pub fn new() -> Self {
        let mut mon = Self {
            adapter: None,
            query: 0,
            engine_counter: 0,
            dedicated_counter: 0,
            shared_counter: 0,
            adlx: None,
            last_init_attempt: None,
        };
        mon.try_init();
        mon
    }

    fn try_init(&mut self) {
        self.last_init_attempt = Some(Instant::now());
        let Some(info) = discover_igpu_dxgi() else {
            return;
        };

        unsafe {
            let mut query: isize = 0;
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != ERROR_SUCCESS_U32 {
                self.adapter = Some(info);
                return;
            }

            let eng_path = to_wide_null(&format!(
                r"\GPU Engine(*{}_*)\Utilization Percentage",
                info.luid_str
            ));
            let ded_path = to_wide_null(&format!(
                r"\GPU Adapter Memory({}_phys_0)\Dedicated Usage",
                info.luid_str
            ));
            let shr_path = to_wide_null(&format!(
                r"\GPU Adapter Memory({}_phys_0)\Shared Usage",
                info.luid_str
            ));

            let mut eng_c: isize = 0;
            let mut ded_c: isize = 0;
            let mut shr_c: isize = 0;

            let eng_ok =
                PdhAddEnglishCounterW(query, PCWSTR(eng_path.as_ptr()), 0, &mut eng_c)
                    == ERROR_SUCCESS_U32;
            let ded_ok =
                PdhAddEnglishCounterW(query, PCWSTR(ded_path.as_ptr()), 0, &mut ded_c)
                    == ERROR_SUCCESS_U32;
            let shr_ok =
                PdhAddEnglishCounterW(query, PCWSTR(shr_path.as_ptr()), 0, &mut shr_c)
                    == ERROR_SUCCESS_U32;
            if !eng_ok && !ded_ok && !shr_ok {
                let _ = PdhCloseQuery(query);
                query = 0;
            } else {
                let _ = PdhCollectQueryData(query);
            }

            if info.vendor_id == 0x1002 && self.adlx.is_none() {
                self.adlx = AdlxIgpuMonitor::try_open();
            }
            self.adapter = Some(info);
            self.query = query;
            self.engine_counter = if eng_ok { eng_c } else { 0 };
            self.dedicated_counter = if ded_ok { ded_c } else { 0 };
            self.shared_counter = if shr_ok { shr_c } else { 0 };
        }
    }

    pub fn sample(&mut self, igpu_temp_c: Option<u32>) -> IgpuTelemetry {
        let should_retry_init = (self.adapter.is_none() || self.query == 0)
            && self
                .last_init_attempt
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(10));
        if should_retry_init {
            if self.query != 0 {
                unsafe {
                    let _ = PdhCloseQuery(self.query);
                }
                self.query = 0;
                self.engine_counter = 0;
                self.dedicated_counter = 0;
                self.shared_counter = 0;
            }
            self.try_init();
        }
        let Some(ref info) = self.adapter else {
            return IgpuTelemetry::default();
        };

        let mut util_pct = None;
        let mut ded_used_mb = None;
        let mut shr_used_mb = None;

        if self.query != 0 {
            unsafe {
                if PdhCollectQueryData(self.query) == ERROR_SUCCESS_U32 {
                    if self.engine_counter != 0 {
                        util_pct = read_engine_utilization_pct(self.engine_counter);
                    }
                    if self.dedicated_counter != 0 {
                        ded_used_mb = read_counter_large_mb(self.dedicated_counter);
                    }
                    if self.shared_counter != 0 {
                        shr_used_mb = read_counter_large_mb(self.shared_counter);
                    }
                } else {
                    // Query handle was invalidated (e.g. GPU driver reset); drop so backoff re-creates it.
                    let _ = PdhCloseQuery(self.query);
                    self.query = 0;
                    self.engine_counter = 0;
                    self.dedicated_counter = 0;
                    self.shared_counter = 0;
                    self.last_init_attempt = Some(Instant::now());
                }
            }
        }

        let (power_watts, adlx_temp) = self
            .adlx
            .as_ref()
            .map(AdlxIgpuMonitor::sample)
            .unwrap_or((None, None));

        IgpuTelemetry {
            available: true,
            name: Some(info.name.clone()),
            utilization_pct: util_pct,
            dedicated_used_mb: ded_used_mb,
            dedicated_total_mb: Some(info.dedicated_total_mb),
            shared_used_mb: shr_used_mb,
            shared_total_mb: Some(info.shared_total_mb),
            power_watts,
            temp_c: igpu_temp_c.or(adlx_temp),
        }
    }
}

impl Default for IgpuMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for IgpuMonitor {
    fn drop(&mut self) {
        if self.query != 0 {
            unsafe {
                let _ = PdhCloseQuery(self.query);
            }
            self.query = 0;
        }
    }
}

/// Discovers the integrated GPU (AMD `0x1002` or Intel `0x8086`) via DXGI without waking NVIDIA dGPU.
/// Skips software/WARP adapters and picks the smallest-dedicated-VRAM hardware candidate so dual
/// AMD or Intel discrete+integrated systems still select the integrated GPU.
pub(crate) fn discover_igpu_present() -> bool {
    discover_igpu_dxgi().is_some()
}

fn discover_igpu_dxgi() -> Option<IgpuAdapterInfo> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut idx = 0u32;
        let mut best: Option<IgpuAdapterInfo> = None;
        while let Ok(adapter) = factory.EnumAdapters1(idx) {
            idx += 1;
            let Ok(desc) = adapter.GetDesc1() else {
                continue;
            };
            // Skip software/WARP adapters (e.g. Microsoft Basic Render Driver) and NVIDIA dGPUs (0x10DE)
            if (desc.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32)) != 0 {
                continue;
            }
            if desc.VendorId != 0x1002 && desc.VendorId != 0x8086 {
                continue;
            }
            let nul = desc
                .Description
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(desc.Description.len());
            let name = String::from_utf16_lossy(&desc.Description[..nul])
                .trim()
                .to_string();
            let luid_str = format!(
                "luid_0x{:08X}_0x{:08X}",
                desc.AdapterLuid.HighPart as u32, desc.AdapterLuid.LowPart
            );
            let candidate = IgpuAdapterInfo {
                name: if name.is_empty() {
                    "Integrated GPU".to_string()
                } else {
                    name
                },
                vendor_id: desc.VendorId,
                luid_str,
                dedicated_total_mb: (desc.DedicatedVideoMemory as u64) / (1024 * 1024),
                shared_total_mb: (desc.SharedSystemMemory as u64) / (1024 * 1024),
            };
            let is_better = match best {
                None => true,
                Some(ref cur) => candidate.dedicated_total_mb < cur.dedicated_total_mb,
            };
            if is_better {
                best = Some(candidate);
            }
        }
        best
    }
}

unsafe fn read_counter_large_mb(counter: isize) -> Option<u64> {
    let mut val = PDH_FMT_COUNTERVALUE::default();
    let status = PdhGetFormattedCounterValue(counter, PDH_FMT_LARGE, None, &mut val);
    if status == ERROR_SUCCESS_U32 && val.CStatus <= 1 {
        let bytes = val.Anonymous.largeValue.max(0) as u64;
        Some(bytes / (1024 * 1024))
    } else {
        None
    }
}

unsafe fn read_engine_utilization_pct(counter: isize) -> Option<f32> {
    let mut buf_size = 0u32;
    let mut item_count = 0u32;
    let st1 =
        PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut buf_size, &mut item_count, None);
    if st1 != PDH_MORE_DATA_U32 || buf_size == 0 || item_count == 0 {
        return Some(0.0);
    }

    let words = (buf_size as usize).div_ceil(size_of::<u64>());
    let mut raw = vec![0u64; words];
    let byte_cap = raw.len() * size_of::<u64>();
    let items_ptr = raw.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
    let st2 = PdhGetFormattedCounterArrayW(
        counter,
        PDH_FMT_DOUBLE,
        &mut buf_size,
        &mut item_count,
        Some(items_ptr),
    );
    if st2 != ERROR_SUCCESS_U32 {
        return None;
    }

    let max_items = byte_cap / size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
    let safe_count = (item_count as usize).min(max_items);
    let slice = std::slice::from_raw_parts(items_ptr, safe_count);
    let mut entries = Vec::with_capacity(slice.len());
    for item in slice {
        if item.FmtValue.CStatus > 1 || item.szName.is_null() {
            continue;
        }
        let name = item.szName.to_string().unwrap_or_default();
        let val = item.FmtValue.Anonymous.doubleValue;
        if val.is_finite() && val >= 0.0 {
            entries.push((name, val));
        }
    }
    Some(aggregate_gpu_engine_utilization(&entries))
}

/// Aggregates WDDM GPU Engine instance percentages identically to Windows Task Manager:
/// sums across all PIDs sharing each engine (e.g. `eng_0_engtype_3D`, `eng_2_engtype_VideoDecode`),
/// then returns the peak engine utilization clamped to `0.0..=100.0`.
pub fn aggregate_gpu_engine_utilization(entries: &[(String, f64)]) -> f32 {
    let mut by_engine: HashMap<&str, f64> = HashMap::new();
    for (name, pct) in entries {
        let key = name
            .find("eng_")
            .map(|i| &name[i..])
            .unwrap_or(name.as_str());
        *by_engine.entry(key).or_insert(0.0) += *pct;
    }
    let peak = by_engine.values().copied().fold(0.0_f64, f64::max);
    peak.clamp(0.0, 100.0) as f32
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// ---------------------------------------------------------------------------
// AMD ADLX (amdadlx64.dll) minimal C ABI bindings for integrated GPU power/temp
// Official SDK headers: GPUOpen-LibrariesAndSDKs/ADLX (ADLX.h, ISystem.h, IPerformanceMonitoring.h)
// ---------------------------------------------------------------------------

const ADLX_OK: i32 = 0;
const ADLX_ALREADY_INITIALIZED: i32 = 1;
const ADLX_GPUTYPE_INTEGRATED: i32 = 1;

type AdlxQueryFullVersionFn = unsafe extern "C" fn(*mut u64) -> i32;
type AdlxInitializeFn = unsafe extern "C" fn(u64, *mut *mut AdlxSystem) -> i32;
type AdlxTerminateFn = unsafe extern "C" fn() -> i32;

#[repr(C)]
struct AdlxSystem {
    vtbl: *const AdlxSystemVtbl,
}

#[repr(C)]
struct AdlxSystemVtbl {
    _get_hybrid_graphics_type: *const c_void, // 0
    get_gpus: unsafe extern "system" fn(*mut AdlxSystem, *mut *mut AdlxGpuList) -> i32, // 1
    _query_interface: *const c_void,          // 2
    _get_displays_services: *const c_void,    // 3
    _get_desktops_services: *const c_void,    // 4
    _get_gpus_changed_handling: *const c_void, // 5
    _enable_log: *const c_void,               // 6
    _get_3d_settings_services: *const c_void, // 7
    _get_gpu_tuning_services: *const c_void,  // 8
    get_performance_monitoring_services:
        unsafe extern "system" fn(*mut AdlxSystem, *mut *mut AdlxPerfServices) -> i32, // 9
}

#[repr(C)]
struct AdlxGpuList {
    vtbl: *const AdlxGpuListVtbl,
}

#[repr(C)]
struct AdlxGpuListVtbl {
    _acquire: *const c_void,                                              // 0
    release: unsafe extern "system" fn(*mut AdlxGpuList) -> i32,          // 1
    _query_interface: *const c_void,                                      // 2
    size: unsafe extern "system" fn(*mut AdlxGpuList) -> u32,             // 3
    _empty: *const c_void,                                                // 4
    _begin: *const c_void,                                                // 5
    _end: *const c_void,                                                  // 6
    _at: *const c_void,                                                   // 7
    _clear: *const c_void,                                                // 8
    _remove_back: *const c_void,                                          // 9
    _add_back: *const c_void,                                             // 10
    at_gpu_list: unsafe extern "system" fn(*mut AdlxGpuList, u32, *mut *mut AdlxGpu) -> i32, // 11
}

#[repr(C)]
struct AdlxGpu {
    vtbl: *const AdlxGpuVtbl,
}

#[repr(C)]
struct AdlxGpuVtbl {
    _acquire: *const c_void,                                     // 0
    release: unsafe extern "system" fn(*mut AdlxGpu) -> i32,     // 1
    _query_interface: *const c_void,                             // 2
    _vendor_id: *const c_void,                                   // 3
    _asic_family_type: *const c_void,                            // 4
    gpu_type: unsafe extern "system" fn(*mut AdlxGpu, *mut i32) -> i32, // 5
}

#[repr(C)]
struct AdlxPerfServices {
    vtbl: *const AdlxPerfServicesVtbl,
}

#[repr(C)]
struct AdlxPerfServicesVtbl {
    _acquire: *const c_void,                                           // 0
    release: unsafe extern "system" fn(*mut AdlxPerfServices) -> i32,  // 1
    _query_interface: *const c_void,                                   // 2
    _reserved_3_to_17: [*const c_void; 15],                            // 3..=17
    get_current_gpu_metrics: unsafe extern "system" fn(
        *mut AdlxPerfServices,
        *mut AdlxGpu,
        *mut *mut AdlxGpuMetrics,
    ) -> i32, // 18
}

#[repr(C)]
struct AdlxGpuMetrics {
    vtbl: *const AdlxGpuMetricsVtbl,
}

#[repr(C)]
struct AdlxGpuMetricsVtbl {
    _acquire: *const c_void,                                            // 0
    release: unsafe extern "system" fn(*mut AdlxGpuMetrics) -> i32,     // 1
    _query_interface: *const c_void,                                    // 2
    _timestamp: *const c_void,                                          // 3
    _gpu_usage: *const c_void,                                          // 4
    _gpu_clock_speed: *const c_void,                                    // 5
    _gpu_vram_clock_speed: *const c_void,                               // 6
    gpu_temperature: unsafe extern "system" fn(*mut AdlxGpuMetrics, *mut f64) -> i32, // 7
    _gpu_hotspot_temperature: *const c_void,                            // 8
    gpu_power: unsafe extern "system" fn(*mut AdlxGpuMetrics, *mut f64) -> i32, // 9
    gpu_total_board_power: unsafe extern "system" fn(*mut AdlxGpuMetrics, *mut f64) -> i32, // 10
}

struct AdlxIgpuMonitor {
    hmod: HMODULE,
    terminate_fn: AdlxTerminateFn,
    adlx_initialized_by_us: bool,
    perf: *mut AdlxPerfServices,
    gpu: *mut AdlxGpu,
}

// SAFETY: AdlxIgpuMonitor is owned exclusively by IgpuMonitor on the single telemetry polling thread.
unsafe impl Send for AdlxIgpuMonitor {}

impl AdlxIgpuMonitor {
    fn try_open() -> Option<Self> {
        unsafe {
            let dll_w = to_wide_null("amdadlx64.dll");
            let hmod = LoadLibraryExW(PCWSTR(dll_w.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
                .ok()?;
            if hmod.is_invalid() {
                return None;
            }

            let query_ver: AdlxQueryFullVersionFn = std::mem::transmute(
                GetProcAddress(hmod, PCSTR(c"ADLXQueryFullVersion".as_ptr() as *const u8))
                    .or_else(|| {
                        let _ = FreeLibrary(hmod);
                        None
                    })?,
            );
            let init_fn: AdlxInitializeFn = std::mem::transmute(
                GetProcAddress(hmod, PCSTR(c"ADLXInitialize".as_ptr() as *const u8)).or_else(
                    || {
                        let _ = FreeLibrary(hmod);
                        None
                    },
                )?,
            );
            let terminate_fn: AdlxTerminateFn = std::mem::transmute(
                GetProcAddress(hmod, PCSTR(c"ADLXTerminate".as_ptr() as *const u8)).or_else(
                    || {
                        let _ = FreeLibrary(hmod);
                        None
                    },
                )?,
            );

            let mut full_ver: u64 = 0;
            let qrc = query_ver(&mut full_ver);
            if qrc != ADLX_OK || full_ver == 0 {
                tracing::debug!("ADLXQueryFullVersion failed: rc={qrc}, ver={full_ver}");
                let _ = FreeLibrary(hmod);
                return None;
            }

            let mut sys: *mut AdlxSystem = ptr::null_mut();
            let mut init_rc = init_fn(full_ver, &mut sys);
            if (init_rc != ADLX_OK && init_rc != ADLX_ALREADY_INITIALIZED) || sys.is_null() {
                if let Some(compat_ptr) = GetProcAddress(
                    hmod,
                    PCSTR(c"ADLXInitializeWithIncompatibleDriver".as_ptr() as *const u8),
                ) {
                    let compat_fn: AdlxInitializeFn = std::mem::transmute(compat_ptr);
                    init_rc = compat_fn(full_ver, &mut sys);
                }
            }
            if (init_rc != ADLX_OK && init_rc != ADLX_ALREADY_INITIALIZED) || sys.is_null() {
                tracing::debug!("ADLXInitialize failed: rc={init_rc}, ver=0x{full_ver:X}");
                let _ = FreeLibrary(hmod);
                return None;
            }
            let adlx_initialized_by_us = init_rc == ADLX_OK;

            let mut gpu_list: *mut AdlxGpuList = ptr::null_mut();
            if ((*(*sys).vtbl).get_gpus)(sys, &mut gpu_list) != ADLX_OK || gpu_list.is_null() {
                if adlx_initialized_by_us {
                    let _ = terminate_fn();
                }
                let _ = FreeLibrary(hmod);
                return None;
            }

            let count = ((*(*gpu_list).vtbl).size)(gpu_list);
            let mut chosen: *mut AdlxGpu = ptr::null_mut();
            let mut fallback: *mut AdlxGpu = ptr::null_mut();
            for i in 0..count {
                let mut item: *mut AdlxGpu = ptr::null_mut();
                let at_rc = ((*(*gpu_list).vtbl).at_gpu_list)(gpu_list, i, &mut item);
                if at_rc == ADLX_OK && !item.is_null() {
                    let mut gtype: i32 = 0;
                    let gt_rc = ((*(*item).vtbl).gpu_type)(item, &mut gtype);
                    if gt_rc == ADLX_OK && gtype == ADLX_GPUTYPE_INTEGRATED {
                        chosen = item;
                        break;
                    }
                    if fallback.is_null() && count == 1 {
                        fallback = item;
                    } else {
                        ((*(*item).vtbl).release)(item);
                    }
                }
            }
            ((*(*gpu_list).vtbl).release)(gpu_list);

            if chosen.is_null() {
                chosen = fallback;
            } else if !fallback.is_null() {
                ((*(*fallback).vtbl).release)(fallback);
            }

            if chosen.is_null() {
                if adlx_initialized_by_us {
                    let _ = terminate_fn();
                }
                let _ = FreeLibrary(hmod);
                return None;
            }

            let mut perf: *mut AdlxPerfServices = ptr::null_mut();
            let perf_rc = ((*(*sys).vtbl).get_performance_monitoring_services)(sys, &mut perf);
            if perf_rc != ADLX_OK || perf.is_null() {
                ((*(*chosen).vtbl).release)(chosen);
                if adlx_initialized_by_us {
                    let _ = terminate_fn();
                }
                let _ = FreeLibrary(hmod);
                return None;
            }

            Some(Self {
                hmod,
                terminate_fn,
                adlx_initialized_by_us,
                perf,
                gpu: chosen,
            })
        }
    }

    fn sample(&self) -> (Option<f32>, Option<u32>) {
        unsafe {
            let mut metrics: *mut AdlxGpuMetrics = ptr::null_mut();
            let rc = ((*(*self.perf).vtbl).get_current_gpu_metrics)(
                self.perf,
                self.gpu,
                &mut metrics,
            );
            if rc != ADLX_OK || metrics.is_null() {
                return (None, None);
            }

            let mut watts: Option<f32> = None;
            let mut pwr = 0.0_f64;
            if ((*(*metrics).vtbl).gpu_power)(metrics, &mut pwr) == ADLX_OK
                && pwr.is_finite()
                && (0.0..=500.0).contains(&pwr)
            {
                watts = Some(pwr as f32);
            }
            if watts.is_none_or(|w| w <= 0.0) {
                let mut tbp = 0.0_f64;
                if ((*(*metrics).vtbl).gpu_total_board_power)(metrics, &mut tbp) == ADLX_OK
                    && tbp.is_finite()
                    && (0.0..=500.0).contains(&tbp)
                    && tbp > 0.0
                {
                    watts = Some(tbp as f32);
                }
            }

            let mut temp_c = None;
            let mut t = 0.0_f64;
            if ((*(*metrics).vtbl).gpu_temperature)(metrics, &mut t) == ADLX_OK
                && t.is_finite()
                && (1.0..=150.0).contains(&t)
            {
                temp_c = Some(t.round() as u32);
            }

            ((*(*metrics).vtbl).release)(metrics);
            (watts, temp_c)
        }
    }
}

impl Drop for AdlxIgpuMonitor {
    fn drop(&mut self) {
        unsafe {
            if !self.gpu.is_null() {
                ((*(*self.gpu).vtbl).release)(self.gpu);
                self.gpu = ptr::null_mut();
            }
            if !self.perf.is_null() {
                ((*(*self.perf).vtbl).release)(self.perf);
                self.perf = ptr::null_mut();
            }
            if self.adlx_initialized_by_us {
                let _ = (self.terminate_fn)();
                self.adlx_initialized_by_us = false;
            }
            if !self.hmod.is_invalid() {
                let _ = FreeLibrary(self.hmod);
                self.hmod = HMODULE::default();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aggregate_gpu_engine_utilization_matches_task_manager() {
        let samples = vec![
            (
                "pid_100_luid_0x00000000_0x00011F6C_phys_0_eng_0_engtype_3D".into(),
                12.5,
            ),
            (
                "pid_200_luid_0x00000000_0x00011F6C_phys_0_eng_0_engtype_3D".into(),
                7.5,
            ),
            (
                "pid_300_luid_0x00000000_0x00011F6C_phys_0_eng_2_engtype_VideoDecode".into(),
                31.0,
            ),
        ];
        // 3D sum = 20.0, VideoDecode = 31.0 -> max = 31.0
        assert!((aggregate_gpu_engine_utilization(&samples) - 31.0).abs() < 0.01);
        assert_eq!(aggregate_gpu_engine_utilization(&[]), 0.0);
    }

    #[test]
    fn adlx_probe_is_safe_and_non_crashing() {
        if let Some(adlx) = AdlxIgpuMonitor::try_open() {
            let (watts, temp) = adlx.sample();
            if let Some(w) = watts {
                assert!((0.0..=500.0).contains(&w));
            }
            if let Some(t) = temp {
                assert!((1..=150).contains(&t));
            }
        }
    }
}
