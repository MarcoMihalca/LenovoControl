use std::collections::HashMap;
use std::mem::size_of;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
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
    pub temp_c: Option<u32>,
}

#[derive(Debug, Clone)]
struct IgpuAdapterInfo {
    name: String,
    luid_str: String,
    dedicated_total_mb: u64,
    shared_total_mb: u64,
}

/// Persistent Win32 PDH query handle for low-overhead (<1ms) live iGPU utilization & VRAM polling.
pub struct IgpuMonitor {
    adapter: Option<IgpuAdapterInfo>,
    query: isize,
    engine_counter: isize,
    dedicated_counter: isize,
    shared_counter: isize,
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

            let _ = PdhAddEnglishCounterW(query, PCWSTR(eng_path.as_ptr()), 0, &mut eng_c);
            let _ = PdhAddEnglishCounterW(query, PCWSTR(ded_path.as_ptr()), 0, &mut ded_c);
            let _ = PdhAddEnglishCounterW(query, PCWSTR(shr_path.as_ptr()), 0, &mut shr_c);
            let _ = PdhCollectQueryData(query);

            self.adapter = Some(info);
            self.query = query;
            self.engine_counter = eng_c;
            self.dedicated_counter = ded_c;
            self.shared_counter = shr_c;
        }
    }

    pub fn sample(&mut self, igpu_temp_c: Option<u32>) -> IgpuTelemetry {
        if self.adapter.is_none()
            && self
                .last_init_attempt
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(10))
        {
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
                }
            }
        }

        IgpuTelemetry {
            available: true,
            name: Some(info.name.clone()),
            utilization_pct: util_pct,
            dedicated_used_mb: ded_used_mb,
            dedicated_total_mb: Some(info.dedicated_total_mb),
            shared_used_mb: shr_used_mb,
            shared_total_mb: Some(info.shared_total_mb),
            temp_c: igpu_temp_c,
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
}
