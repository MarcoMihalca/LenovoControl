use std::collections::VecDeque;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use nvml_wrapper::enum_wrappers::device::TemperatureSensor;
use nvml_wrapper::Nvml;
use parking_lot::RwLock;
use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};
use windows::core::{GUID, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
};
use windows::Win32::Foundation::{CloseHandle, FILETIME};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Power::{
    BatteryInformation, GetSystemPowerStatus, BATTERY_INFORMATION, BATTERY_QUERY_INFORMATION,
    BATTERY_STATUS, BATTERY_WAIT_STATUS, IOCTL_BATTERY_QUERY_INFORMATION,
    IOCTL_BATTERY_QUERY_STATUS, IOCTL_BATTERY_QUERY_TAG, SYSTEM_POWER_STATUS,
};
use windows::Win32::System::Threading::GetSystemTimes;

use crate::hardware::dgpu::{self, DgpuPnpMonitor, DgpuPnpPower, DgpuPowerState, DgpuProcess};
use crate::hardware::gamezone::GameZone;
use crate::hardware::igpu::{IgpuMonitor, IgpuTelemetry};
use crate::hardware::power_limits::{self, CLASS_OTHER_METHOD};
use crate::hardware::wmi_client::WmiClient;

const MAX_HISTORY: usize = 180;

/// Standard Windows GUID_DEVICE_BATTERY: {72631E54-78A4-11D0-BCF7-00AA00B7B32A}
const GUID_DEVICE_BATTERY: GUID = GUID::from_u128(0x7263_1e54_78a4_11d0_bcf7_00aa_00b7_b32a);
/// Standard Windows GUID_DEVICE_ENERGY_METER: {45BD8344-7ED6-49CF-A440-C276C933B053}
const GUID_DEVICE_ENERGY_METER: GUID = GUID::from_u128(0x45bd_8344_7ed6_49cf_a440_c276_c933_b053);
const IOCTL_EMI_GET_VERSION: u32 = 0x0022_4000;
const IOCTL_EMI_GET_METADATA_SIZE: u32 = 0x0022_4004;
const IOCTL_EMI_GET_METADATA: u32 = 0x0022_4008;
const IOCTL_EMI_GET_MEASUREMENT: u32 = 0x0022_400C;
const IOCTL_DISK_PERFORMANCE: u32 = 0x0007_0020;
const IOCTL_STORAGE_GET_DEVICE_NUMBER: u32 = 0x002D_1080;
const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
const STORAGE_DEVICE_TEMPERATURE_PROPERTY: u32 = 51;
const DRIVE_FIXED: u32 = 3;

#[derive(Debug, Clone, Default)]
pub struct DriveSpaceInfo {
    pub letter: String,
    pub used_gb: f32,
    pub total_gb: f32,
}

impl DriveSpaceInfo {
    pub fn used_pct(&self) -> f32 {
        if self.total_gb > 0.0 {
            ((self.used_gb / self.total_gb) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct DiskTelemetry {
    pub utilization_pct: f32,
    pub read_mb_s: f32,
    pub write_mb_s: f32,
    pub temp_c: Option<i32>,
    pub total_used_gb: f32,
    pub total_capacity_gb: f32,
    pub drives: Vec<DriveSpaceInfo>,
}

#[derive(Debug, Clone, Default)]
pub struct BatteryTelemetry {
    pub on_ac: bool,
    pub percent: u8,
    pub charging: bool,
    pub power_watts: Option<f32>,
    pub voltage_v: Option<f32>,
    pub design_capacity_mwh: Option<u32>,
    pub full_charge_capacity_mwh: Option<u32>,
    pub remaining_capacity_mwh: Option<u32>,
    pub health_percent: Option<f32>,
    pub cycle_count: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct GpuTelemetry {
    pub active: bool,
    pub state: DgpuPowerState,
    pub pnp_present: bool,
    pub name: Option<String>,
    pub temp_c: Option<u32>,
    pub power_watts: Option<f32>,
    pub power_limit_watts: Option<f32>,
    pub utilization_pct: Option<u32>,
    pub vram_used_mb: Option<u64>,
    pub vram_total_mb: Option<u64>,
    pub processes: Vec<DgpuProcess>,
}

#[derive(Debug, Clone, Default)]
pub struct TelemetrySnapshot {
    pub cpu_temp_c: u32,
    pub gpu_temp_c: u32,
    pub fan1_rpm: u32,
    pub fan2_rpm: u32,
    pub cpu_usage_pct: f32,
    pub cpu_freq_mhz: u64,
    pub cpu_power_watts: Option<f32>,
    pub ram_used_gb: f32,
    pub ram_total_gb: f32,
    pub ram_available_gb: f32,
    pub swap_used_gb: f32,
    pub swap_total_gb: f32,
    pub disk: DiskTelemetry,
    pub battery: BatteryTelemetry,
    pub igpu: IgpuTelemetry,
    pub dgpu: GpuTelemetry,
}

#[derive(Clone, Copy)]
struct NvmlSyncState {
    busy: bool,
    handle_open: bool,
    drop_requested: bool,
}

static NVML_IDLE: (std::sync::Mutex<NvmlSyncState>, std::sync::Condvar) = (
    std::sync::Mutex::new(NvmlSyncState {
        busy: false,
        handle_open: false,
        drop_requested: false,
    }),
    std::sync::Condvar::new(),
);

struct NvmlBusyGuard;

impl NvmlBusyGuard {
    fn acquire() -> Self {
        let mut st = NVML_IDLE.0.lock().unwrap_or_else(|e| e.into_inner());
        st.busy = true;
        Self
    }
}

impl Drop for NvmlBusyGuard {
    fn drop(&mut self) {
        let mut st = NVML_IDLE.0.lock().unwrap_or_else(|e| e.into_inner());
        st.busy = false;
        NVML_IDLE.1.notify_all();
    }
}

fn set_nvml_handle_open(open: bool) {
    let mut st = NVML_IDLE.0.lock().unwrap_or_else(|e| e.into_inner());
    st.handle_open = open;
    if !open {
        st.drop_requested = false;
    }
    NVML_IDLE.1.notify_all();
}

fn is_nvml_drop_requested() -> bool {
    NVML_IDLE
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drop_requested
}

/// Waits deterministically until no `QueryNvml` call is executing AND any cached `Nvml` handle
/// held by the telemetry thread has been dropped. Returns `true` if idle before `timeout`.
pub fn wait_for_nvml_idle(timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    let mut guard = NVML_IDLE.0.lock().unwrap_or_else(|e| e.into_inner());
    if !guard.busy && !guard.handle_open {
        return true;
    }
    guard.drop_requested = true;
    NVML_IDLE.1.notify_all();
    while guard.busy || guard.handle_open {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        if remaining.is_zero() {
            return false;
        }
        let (g, timed_out) = NVML_IDLE
            .1
            .wait_timeout(guard, remaining)
            .unwrap_or_else(|e| e.into_inner());
        guard = g;
        if !guard.busy && !guard.handle_open {
            return true;
        }
        if timed_out.timed_out() && Instant::now() >= deadline {
            return false;
        }
    }
    true
}

#[derive(Debug, Clone, Default)]
pub struct TelemetryStore {
    pub latest: TelemetrySnapshot,
    pub history: VecDeque<TelemetrySnapshot>,
    pub generation: u64,
}

impl TelemetryStore {
    pub fn push(&mut self, snap: TelemetrySnapshot) {
        self.latest = snap.clone();
        if self.history.len() >= MAX_HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(snap);
        self.generation = self.generation.wrapping_add(1);
    }
}

pub fn read_ac_online() -> bool {
    let mut status = SYSTEM_POWER_STATUS::default();
    unsafe {
        if GetSystemPowerStatus(&mut status).is_ok() {
            return status.ACLineStatus == 1;
        }
    }
    // Fail closed so AC-only modes / automations are never enabled on API failure.
    false
}

pub fn read_battery_telemetry() -> BatteryTelemetry {
    let mut tel = BatteryTelemetry::default();
    let mut status = SYSTEM_POWER_STATUS::default();
    unsafe {
        if GetSystemPowerStatus(&mut status).is_ok() {
            tel.on_ac = status.ACLineStatus == 1;
            tel.percent = if status.BatteryLifePercent <= 100 {
                status.BatteryLifePercent
            } else {
                0
            };
            tel.charging = (status.BatteryFlag & 8) != 0;
        }
    }

    if let Some((info, bst)) = query_win32_battery_ioctl() {
        tel.design_capacity_mwh = Some(info.DesignedCapacity);
        tel.full_charge_capacity_mwh = Some(info.FullChargedCapacity);
        if info.DesignedCapacity > 0 && info.FullChargedCapacity > 0 {
            tel.health_percent =
                Some((info.FullChargedCapacity as f32 / info.DesignedCapacity as f32) * 100.0);
        }
        if info.CycleCount > 0 {
            tel.cycle_count = Some(info.CycleCount);
        }
        if bst.Capacity != u32::MAX {
            tel.remaining_capacity_mwh = Some(bst.Capacity);
        }
        if bst.Voltage != 0 && bst.Voltage != u32::MAX {
            tel.voltage_v = Some(bst.Voltage as f32 / 1000.0);
        }
        // Rate is signed i32 in mW; 0x80000000 means unknown
        if bst.Rate != i32::MIN {
            tel.power_watts = Some(bst.Rate as f32 / 1000.0);
        }
    }

    tel
}

fn query_win32_battery_ioctl() -> Option<(BATTERY_INFORMATION, BATTERY_STATUS)> {
    unsafe {
        let hdev = SetupDiGetClassDevsW(
            Some(&GUID_DEVICE_BATTERY),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
        .ok()?;

        struct DevInfoGuard(windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO);
        impl Drop for DevInfoGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = SetupDiDestroyDeviceInfoList(self.0);
                }
            }
        }
        let _guard = DevInfoGuard(hdev);

        let mut iface = SP_DEVICE_INTERFACE_DATA {
            cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        SetupDiEnumDeviceInterfaces(hdev, None, &GUID_DEVICE_BATTERY, 0, &mut iface).ok()?;

        let mut needed = 0u32;
        let _ = SetupDiGetDeviceInterfaceDetailW(hdev, &iface, None, 0, Some(&mut needed), None);
        if needed < size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32 {
            return None;
        }

        let mut buf = vec![0u32; (needed as usize).div_ceil(size_of::<u32>())];
        let detail_ptr = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
        (*detail_ptr).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;

        SetupDiGetDeviceInterfaceDetailW(
            hdev,
            &iface,
            Some(detail_ptr),
            needed,
            None,
            None,
        )
        .ok()?;

        let path_ptr = &(*detail_ptr).DevicePath as *const u16;
        let handle = CreateFileW(
            PCWSTR(path_ptr),
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
        .ok()?;

        struct HandleGuard(windows::Win32::Foundation::HANDLE);
        impl Drop for HandleGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
        let _hguard = HandleGuard(handle);

        let mut tag = 0u32;
        let wait_timeout = 0u32;
        let mut returned = 0u32;
        DeviceIoControl(
            handle,
            IOCTL_BATTERY_QUERY_TAG,
            Some(&wait_timeout as *const u32 as *const _),
            size_of::<u32>() as u32,
            Some(&mut tag as *mut u32 as *mut _),
            size_of::<u32>() as u32,
            Some(&mut returned),
            None,
        )
        .ok()?;
        if tag == 0 {
            return None;
        }

        let bqi = BATTERY_QUERY_INFORMATION {
            BatteryTag: tag,
            InformationLevel: BatteryInformation,
            AtRate: 0,
        };
        let mut bi = BATTERY_INFORMATION::default();
        DeviceIoControl(
            handle,
            IOCTL_BATTERY_QUERY_INFORMATION,
            Some(&bqi as *const _ as *const _),
            size_of::<BATTERY_QUERY_INFORMATION>() as u32,
            Some(&mut bi as *mut _ as *mut _),
            size_of::<BATTERY_INFORMATION>() as u32,
            Some(&mut returned),
            None,
        )
        .ok()?;

        let bws = BATTERY_WAIT_STATUS {
            BatteryTag: tag,
            ..Default::default()
        };
        let mut bs = BATTERY_STATUS::default();
        DeviceIoControl(
            handle,
            IOCTL_BATTERY_QUERY_STATUS,
            Some(&bws as *const _ as *const _),
            size_of::<BATTERY_WAIT_STATUS>() as u32,
            Some(&mut bs as *mut _ as *mut _),
            size_of::<BATTERY_STATUS>() as u32,
            Some(&mut returned),
            None,
        )
        .ok()?;

        Some((bi, bs))
    }
}

pub fn probe_nvml_once() -> GpuTelemetry {
    let pnp = dgpu::probe_nvidia_pnp();
    let Some(info) = pnp else {
        return GpuTelemetry {
            state: DgpuPowerState::PoweredOff,
            pnp_present: false,
            ..Default::default()
        };
    };
    if info.power != DgpuPnpPower::AwakeD0 {
        return GpuTelemetry {
            state: DgpuPowerState::PoweredOff,
            pnp_present: true,
            ..Default::default()
        };
    }
    let _nvml_busy = NvmlBusyGuard::acquire();
    let Ok(nvml) = Nvml::init() else {
        return GpuTelemetry {
            state: DgpuPowerState::Inactive,
            pnp_present: true,
            ..Default::default()
        };
    };
    query_nvml_snapshot(&nvml, true)
}

fn query_nvml_snapshot(nvml: &Nvml, pnp_present: bool) -> GpuTelemetry {
    let Ok(dev) = nvml.device_by_index(0) else {
        return GpuTelemetry {
            state: DgpuPowerState::PoweredOff,
            pnp_present,
            ..Default::default()
        };
    };
    let processes = dgpu::collect_nvml_processes(&dev);
    let display_active = dev.is_display_active().unwrap_or(false);
    let state = if !processes.is_empty() {
        DgpuPowerState::Active
    } else if display_active {
        DgpuPowerState::MonitorConnected
    } else {
        DgpuPowerState::Inactive
    };
    let mut tel = GpuTelemetry {
        active: true,
        state,
        pnp_present,
        name: dev.name().ok(),
        temp_c: dev.temperature(TemperatureSensor::Gpu).ok(),
        power_watts: dev.power_usage().ok().map(|mw| mw as f32 / 1000.0),
        power_limit_watts: dev
            .enforced_power_limit()
            .ok()
            .map(|mw| mw as f32 / 1000.0),
        utilization_pct: dev.utilization_rates().ok().map(|u| u.gpu),
        vram_used_mb: None,
        vram_total_mb: None,
        processes,
    };
    if let Ok(mem) = dev.memory_info() {
        tel.vram_used_mb = Some(mem.used / (1024 * 1024));
        tel.vram_total_mb = Some(mem.total / (1024 * 1024));
    }
    tel
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

fn read_system_times() -> Option<(u64, u64, u64)> {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    unsafe {
        GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).ok()?;
    }
    Some((
        filetime_to_u64(idle),
        filetime_to_u64(kernel),
        filetime_to_u64(user),
    ))
}

fn compute_cpu_usage_pct(prev: (u64, u64, u64), curr: (u64, u64, u64)) -> f32 {
    let d_idle = curr.0.saturating_sub(prev.0);
    let d_kernel = curr.1.saturating_sub(prev.1); // kernel time includes idle time on Win32
    let d_user = curr.2.saturating_sub(prev.2);
    let total = d_kernel.saturating_add(d_user);
    if total == 0 {
        return 0.0;
    }
    let busy = total.saturating_sub(d_idle);
    ((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
}

/// Parses a Windows `EMI_METADATA_V2` buffer (returned by `IOCTL_EMI_GET_METADATA` on
/// `GUID_DEVICE_ENERGY_METER`, e.g. inbox Microsoft `amdppm.sys` / `intelppm.sys` RAPL)
/// and returns `(channel_count, package_channel_index)` for the CPU package energy counter
/// (`RAPL_Package0_PKG` or equivalent `*PKG*` picowatt-hour channel).
pub fn parse_emi_v2_package_channel(meta: &[u8]) -> Option<(usize, usize)> {
    // EMI_METADATA_V2 header: HardwareOEM[16] (32B) + HardwareModel[16] (32B) +
    // HardwareRevision (2B) + ChannelCount (2B) = 68 bytes.
    if meta.len() < 68 {
        return None;
    }
    let channel_count = u16::from_le_bytes([meta[66], meta[67]]) as usize;
    if channel_count == 0 || channel_count > 64 {
        return None;
    }

    let mut off = 68usize;
    let mut fallback: Option<usize> = None;

    for idx in 0..channel_count {
        if off + 6 > meta.len() {
            break;
        }
        let unit = u32::from_le_bytes([meta[off], meta[off + 1], meta[off + 2], meta[off + 3]]);
        let name_size = u16::from_le_bytes([meta[off + 4], meta[off + 5]]) as usize;
        let name_start = off + 6;
        let name_end = name_start.saturating_add(name_size);
        if name_end > meta.len() {
            break;
        }

        // EmiMeasurementUnitPicowattHours == 0
        if unit == 0 && name_size >= 2 {
            let utf16: Vec<u16> = meta[name_start..name_end]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&u| u != 0)
                .collect();
            let name = String::from_utf16_lossy(&utf16);
            let upper = name.to_ascii_uppercase();
            if upper.ends_with("_PKG") || upper == "PKG" || upper == "PACKAGE" {
                return Some((channel_count, idx));
            }
            if fallback.is_none()
                && (upper.contains("PKG")
                    || upper.contains("PACKAGE")
                    || upper.ends_with("_PP0")
                    || upper == "PP0")
                && !upper.contains("CORE")
            {
                fallback = Some(idx);
            }
        }
        off = name_end;
    }

    fallback.map(|idx| (channel_count, idx))
}

/// Converts two consecutive Windows EMI `AbsoluteEnergy` (picowatt-hours) and `AbsoluteTime`
/// (100-nanosecond ticks) samples into average CPU package power draw in Watts.
pub fn compute_emi_watts(
    prev_pwh: u64,
    prev_time_100ns: u64,
    curr_pwh: u64,
    curr_time_100ns: u64,
) -> Option<f32> {
    let d_energy = curr_pwh.checked_sub(prev_pwh)?;
    let d_time_100ns = curr_time_100ns.checked_sub(prev_time_100ns)?;
    let dt_sec = d_time_100ns as f64 / 10_000_000.0;
    if dt_sec < 0.05 {
        return None;
    }
    // 1 W = 1 J/s = (1 / 3600) Wh = (1e12 / 3600) pWh/s
    let watts = (d_energy as f64 * 3_600.0 / 1_000_000_000_000.0) / dt_sec;
    if !watts.is_finite() || !(0.0..=300.0).contains(&watts) {
        return None;
    }
    Some(watts as f32)
}

/// Pure-Win32 zero-driver CPU package power monitor backed by Microsoft's inbox
/// Energy Meter Interface (`GUID_DEVICE_ENERGY_METER` / `amdppm.sys` hardware RAPL).
struct CpuPowerMonitor {
    handle: Option<windows::Win32::Foundation::HANDLE>,
    channel_count: usize,
    pkg_channel: usize,
    prev_sample: Option<(u64, u64)>,
    last_watts: Option<f32>,
    last_probe_attempt: Option<Instant>,
}

impl Drop for CpuPowerMonitor {
    fn drop(&mut self) {
        self.close();
    }
}

impl CpuPowerMonitor {
    fn new() -> Self {
        let mut mon = Self {
            handle: None,
            channel_count: 0,
            pkg_channel: 0,
            prev_sample: None,
            last_watts: None,
            last_probe_attempt: None,
        };
        mon.try_open();
        mon
    }

    fn close(&mut self) {
        if let Some(h) = self.handle.take() {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
        self.channel_count = 0;
        self.pkg_channel = 0;
        self.prev_sample = None;
    }

    fn try_open(&mut self) {
        self.last_probe_attempt = Some(Instant::now());
        if let Some((handle, channel_count, pkg_channel)) = open_emi_package_device() {
            self.handle = Some(handle);
            self.channel_count = channel_count;
            self.pkg_channel = pkg_channel;
            self.prev_sample = read_emi_channel_raw(handle, channel_count, pkg_channel);
        }
    }

    fn sample(&mut self) -> Option<f32> {
        if self.handle.is_none() {
            let can_retry = self
                .last_probe_attempt
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(10));
            if can_retry {
                self.try_open();
            }
            return None;
        }

        let handle = self.handle?;
        let Some((curr_e, curr_t)) =
            read_emi_channel_raw(handle, self.channel_count, self.pkg_channel)
        else {
            self.close();
            self.last_watts = None;
            return None;
        };

        let Some((prev_e, prev_t)) = self.prev_sample else {
            self.prev_sample = Some((curr_e, curr_t));
            return self.last_watts;
        };

        // Wait until at least 50 ms of hardware EMI ticks elapsed before updating baseline
        let dt_100ns = curr_t.saturating_sub(prev_t);
        if curr_t >= prev_t && dt_100ns < 500_000 {
            return self.last_watts;
        }

        self.prev_sample = Some((curr_e, curr_t));
        match compute_emi_watts(prev_e, prev_t, curr_e, curr_t) {
            Some(w) => {
                self.last_watts = Some(w);
                Some(w)
            }
            None => {
                self.last_watts = None;
                None
            }
        }
    }
}

fn open_emi_package_device() -> Option<(windows::Win32::Foundation::HANDLE, usize, usize)> {
    unsafe {
        let hdev = SetupDiGetClassDevsW(
            Some(&GUID_DEVICE_ENERGY_METER),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
        .ok()?;

        struct DevInfoGuard(windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO);
        impl Drop for DevInfoGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = SetupDiDestroyDeviceInfoList(self.0);
                }
            }
        }
        let _guard = DevInfoGuard(hdev);

        for idx in 0..64u32 {
            let mut iface = SP_DEVICE_INTERFACE_DATA {
                cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInterfaces(
                hdev,
                None,
                &GUID_DEVICE_ENERGY_METER,
                idx,
                &mut iface,
            )
            .is_err()
            {
                break;
            }

            let mut needed = 0u32;
            let _ =
                SetupDiGetDeviceInterfaceDetailW(hdev, &iface, None, 0, Some(&mut needed), None);
            if needed < size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32 {
                continue;
            }

            let mut buf = vec![0u32; (needed as usize).div_ceil(size_of::<u32>())];
            let detail_ptr = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail_ptr).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(
                hdev,
                &iface,
                Some(detail_ptr),
                needed,
                None,
                None,
            )
            .is_err()
            {
                continue;
            }

            let path_ptr = &(*detail_ptr).DevicePath as *const u16;
            let Ok(handle) = CreateFileW(
                PCWSTR(path_ptr),
                FILE_GENERIC_READ.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            ) else {
                continue;
            };

            let mut ver = 0u16;
            let mut returned = 0u32;
            let ver_ok = DeviceIoControl(
                handle,
                IOCTL_EMI_GET_VERSION,
                None,
                0,
                Some(&mut ver as *mut u16 as *mut _),
                size_of::<u16>() as u32,
                Some(&mut returned),
                None,
            )
            .is_ok();
            if !ver_ok || ver != 2 {
                let _ = CloseHandle(handle);
                continue;
            }

            let mut meta_size = 0u32;
            let sz_ok = DeviceIoControl(
                handle,
                IOCTL_EMI_GET_METADATA_SIZE,
                None,
                0,
                Some(&mut meta_size as *mut u32 as *mut _),
                size_of::<u32>() as u32,
                Some(&mut returned),
                None,
            )
            .is_ok();
            if !sz_ok || !(68..=65_536).contains(&meta_size) {
                let _ = CloseHandle(handle);
                continue;
            }

            let mut meta = vec![0u8; meta_size as usize];
            let meta_ok = DeviceIoControl(
                handle,
                IOCTL_EMI_GET_METADATA,
                None,
                0,
                Some(meta.as_mut_ptr() as *mut _),
                meta_size,
                Some(&mut returned),
                None,
            )
            .is_ok();
            if meta_ok {
                let valid_len = (returned as usize).min(meta.len());
                if let Some((ch_count, pkg_ch)) =
                    parse_emi_v2_package_channel(&meta[..valid_len])
                {
                    return Some((handle, ch_count, pkg_ch));
                }
            }
            let _ = CloseHandle(handle);
        }
        None
    }
}

fn read_emi_channel_raw(
    handle: windows::Win32::Foundation::HANDLE,
    channel_count: usize,
    pkg_channel: usize,
) -> Option<(u64, u64)> {
    let mut buf = vec![0u8; channel_count * 16];
    let mut returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_EMI_GET_MEASUREMENT,
            None,
            0,
            Some(buf.as_mut_ptr() as *mut _),
            buf.len() as u32,
            Some(&mut returned),
            None,
        )
        .is_ok()
    };
    let off = pkg_channel * 16;
    if !ok || (returned as usize) < off + 16 {
        return None;
    }
    let energy = u64::from_le_bytes(buf[off..off + 8].try_into().ok()?);
    let abs_time = u64::from_le_bytes(buf[off + 8..off + 16].try_into().ok()?);
    Some((energy, abs_time))
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DiskPerfRaw {
    bytes_read: i64,
    bytes_written: i64,
    read_time: i64,
    write_time: i64,
    idle_time: i64,
    read_count: u32,
    write_count: u32,
    queue_depth: u32,
    split_count: u32,
    query_time: i64,
    storage_device_number: u32,
    storage_manager_name: [u16; 8],
}

#[repr(C)]
struct StoragePropertyQuery {
    property_id: u32,
    query_type: u32,
    additional_parameters: [u8; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct StorageTemperatureInfo {
    index: u16,
    temperature: i16,
    over_threshold: i16,
    under_threshold: i16,
    over_threshold_changeable: u8,
    under_threshold_changeable: u8,
    event_generated: u8,
    reserved0: u8,
    reserved1: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct StorageTemperatureDataDescriptor {
    version: u32,
    size: u32,
    critical_temperature: i16,
    warning_temperature: i16,
    info_count: u16,
    reserved0: [u8; 2],
    reserved1: [u32; 2],
    temperature_info: [StorageTemperatureInfo; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct StorageDeviceNumber {
    device_type: u32,
    device_number: u32,
    partition_number: u32,
}

/// Resolves the physical drive index backing the Windows OS volume (`%SystemDrive%`, e.g. `C:`)
/// so laptops whose OS NVMe is on `PhysicalDrive1` still report accurate disk activity.
fn resolve_os_physical_drive_index() -> u32 {
    let sys_drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let vol_path = format!(r"\\.\{}", sys_drive.trim_end_matches('\\'));
    let wide: Vec<u16> = vol_path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let Ok(handle) = CreateFileW(
            PCWSTR(wide.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        ) else {
            return 0;
        };
        let mut dev_num = StorageDeviceNumber::default();
        let mut returned = 0u32;
        let ok = DeviceIoControl(
            handle,
            IOCTL_STORAGE_GET_DEVICE_NUMBER,
            None,
            0,
            Some(&mut dev_num as *mut _ as *mut _),
            size_of::<StorageDeviceNumber>() as u32,
            Some(&mut returned),
            None,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if ok && returned as usize >= size_of::<StorageDeviceNumber>() {
            dev_num.device_number
        } else {
            0
        }
    }
}

fn read_disk_perf_raw(drive_index: u32) -> Option<DiskPerfRaw> {
    let path: Vec<u16> = format!(r"\\.\PhysicalDrive{drive_index}")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let handle = CreateFileW(
            PCWSTR(path.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
        .ok()?;
        let mut perf = DiskPerfRaw::default();
        let mut returned = 0u32;
        let res = DeviceIoControl(
            handle,
            IOCTL_DISK_PERFORMANCE,
            None,
            0,
            Some(&mut perf as *mut _ as *mut _),
            size_of::<DiskPerfRaw>() as u32,
            Some(&mut returned),
            None,
        );
        let _ = CloseHandle(handle);
        res.ok()?;
        Some(perf)
    }
}

/// Reads NVMe / SSD temperature (°C) directly via native Win32 `IOCTL_STORAGE_QUERY_PROPERTY`
/// (`StorageDeviceTemperatureProperty = 51`), requiring zero external drivers.
pub fn read_nvme_temperature_c() -> Option<i32> {
    for drive_idx in 0..3u32 {
        let path: Vec<u16> = format!(r"\\.\PhysicalDrive{drive_idx}")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let Ok(handle) = CreateFileW(
                PCWSTR(path.as_ptr()),
                FILE_GENERIC_READ.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            ) else {
                continue;
            };
            let query = StoragePropertyQuery {
                property_id: STORAGE_DEVICE_TEMPERATURE_PROPERTY,
                query_type: 0,
                additional_parameters: [0; 4],
            };
            let mut desc = StorageTemperatureDataDescriptor::default();
            let mut returned = 0u32;
            let ok = DeviceIoControl(
                handle,
                IOCTL_STORAGE_QUERY_PROPERTY,
                Some(&query as *const _ as *const _),
                size_of::<StoragePropertyQuery>() as u32,
                Some(&mut desc as *mut _ as *mut _),
                size_of::<StorageTemperatureDataDescriptor>() as u32,
                Some(&mut returned),
                None,
            )
            .is_ok();
            let _ = CloseHandle(handle);
            if ok && desc.info_count > 0 {
                let temp = desc.temperature_info[0].temperature as i32;
                if (1..125).contains(&temp) {
                    return Some(temp);
                }
            }
        }
    }
    None
}

/// Reads used / total storage space for all fixed Windows drives (`C:\`, `D:\`, ...).
pub fn read_drives_space() -> Vec<DriveSpaceInfo> {
    let mut drives = Vec::new();
    let mask = unsafe { GetLogicalDrives() };
    for bit in 0..26u32 {
        if (mask & (1 << bit)) == 0 {
            continue;
        }
        let letter_char = (b'A' + bit as u8) as char;
        let root = format!("{letter_char}:\\");
        let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
        let dtype = unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) };
        if dtype != DRIVE_FIXED {
            continue;
        }
        let mut free_avail = 0u64;
        let mut total_bytes = 0u64;
        let mut total_free = 0u64;
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                PCWSTR(wide.as_ptr()),
                Some(&mut free_avail),
                Some(&mut total_bytes),
                Some(&mut total_free),
            )
            .is_ok()
        };
        if ok && total_bytes > 0 {
            let gb = 1024.0 * 1024.0 * 1024.0;
            let total_gb = total_bytes as f32 / gb;
            let used_gb = total_bytes.saturating_sub(total_free) as f32 / gb;
            drives.push(DriveSpaceInfo {
                letter: format!("{letter_char}:"),
                used_gb,
                total_gb,
            });
        }
    }
    drives
}

fn compute_disk_delta(prev: DiskPerfRaw, curr: DiskPerfRaw) -> (f32, f32, f32) {
    if curr.query_time <= prev.query_time {
        return (0.0, 0.0, 0.0);
    }
    let dt_100ns = (curr.query_time as i128)
        .saturating_sub(prev.query_time as i128)
        .max(1) as u64;
    let dt_sec = (dt_100ns as f64 / 10_000_000.0).max(0.05);

    // Derive busy time from `dt - d_idle` when idle_time is populated so overlapping NVMe
    // read/write queues are never double-counted above actual wall-clock utilization.
    let busy_100ns = if (curr.idle_time > 0 || prev.idle_time > 0)
        && curr.idle_time >= prev.idle_time
    {
        let d_idle = (curr.idle_time as i128).saturating_sub(prev.idle_time as i128) as u64;
        dt_100ns.saturating_sub(d_idle)
    } else {
        let d_read = if curr.read_time >= prev.read_time {
            (curr.read_time as i128).saturating_sub(prev.read_time as i128) as u64
        } else {
            0
        };
        let d_write = if curr.write_time >= prev.write_time {
            (curr.write_time as i128).saturating_sub(prev.write_time as i128) as u64
        } else {
            0
        };
        d_read.saturating_add(d_write)
    };

    let d_read_bytes = if curr.bytes_read >= prev.bytes_read {
        (curr.bytes_read as i128).saturating_sub(prev.bytes_read as i128) as u64
    } else {
        0
    };
    let d_write_bytes = if curr.bytes_written >= prev.bytes_written {
        (curr.bytes_written as i128).saturating_sub(prev.bytes_written as i128) as u64
    } else {
        0
    };

    let util_pct = ((busy_100ns as f64 / dt_100ns as f64) * 100.0).clamp(0.0, 100.0) as f32;
    let read_mb_s = (d_read_bytes as f64 / (1024.0 * 1024.0) / dt_sec) as f32;
    let write_mb_s = (d_write_bytes as f64 / (1024.0 * 1024.0) / dt_sec) as f32;
    (util_pct, read_mb_s, write_mb_s)
}

/// Decision returned by `decide_nvml_poll_action` to guarantee zero unwanted dGPU wakes
/// while still delivering responsive live metrics whenever the RTX 4060 is genuinely active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NvmlPollAction {
    /// Drop any open `Nvml` handle and report `PoweredOff` (PCIe absent or `D3Cold`/`Disabled`).
    DropAndPoweredOff { pnp_present: bool },
    /// Drop any open `Nvml` handle and report passive `Inactive` (NVML paused for mode switch /
    /// restart, app hidden in Tray, or inside the 6-second Optimus sleep-grace cooldown).
    DropAndPassiveInactive,
    /// Query NVML now for live temperature, wattage, VRAM, utilization, and active process list.
    QueryNvml,
}

/// Pure sleep-safe decision logic for NVML polling:
/// - Never holds an open `Nvml` session while the dGPU is sleeping (`SleepingD3`), disabled,
///   disconnected (`None`), or during a GPU mode switch / restart (`nvml_paused`), so Windows
///   ACPI PCIe hot-eject (`Hybrid-iGPU Only`) is never vetoed by LenovoControl.
/// - While hidden in System Tray (`!window_visible`), never touches NVML on idle ticks.
/// - While visible and `AwakeD0`, enforces a 6-second quiet cooldown (`in_inactive_cooldown`)
///   after seeing `Inactive (0 apps)` so NVIDIA Optimus completes its ~3s idle D3Cold transition.
pub fn decide_nvml_poll_action(
    pnp_power: Option<DgpuPnpPower>,
    nvml_paused: bool,
    window_visible: bool,
    force_reinit: bool,
    in_inactive_cooldown: bool,
) -> NvmlPollAction {
    let Some(power) = pnp_power else {
        return NvmlPollAction::DropAndPoweredOff { pnp_present: false };
    };
    if power != DgpuPnpPower::AwakeD0 {
        return NvmlPollAction::DropAndPoweredOff { pnp_present: true };
    }
    if nvml_paused {
        return NvmlPollAction::DropAndPassiveInactive;
    }
    if !window_visible && !force_reinit {
        return NvmlPollAction::DropAndPassiveInactive;
    }
    if in_inactive_cooldown && !force_reinit {
        return NvmlPollAction::DropAndPassiveInactive;
    }
    NvmlPollAction::QueryNvml
}

/// Returns `true` only when the UI window is shown, displays are on (or dimmed), and the system
/// is not suspended — gating NVML, GPU-temp WMI, ADLX/PDH, and live control polling.
#[inline]
pub fn is_ui_actively_viewed(
    window_visible: bool,
    display_on: bool,
    system_suspended: bool,
) -> bool {
    window_visible && display_on && !system_suspended
}

/// Computes the telemetry polling interval, slowing to at least 5 seconds whenever displays are
/// off or the system is suspended so background tracing stays light without losing wakeup history.
#[inline]
pub fn effective_telemetry_interval_ms(
    base_ms: u64,
    display_on: bool,
    system_suspended: bool,
) -> u64 {
    let clamped = base_ms.clamp(500, 15_000);
    if !display_on || system_suspended {
        clamped.max(5_000)
    } else {
        clamped
    }
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_telemetry_thread(
    store: Arc<RwLock<TelemetryStore>>,
    interval_ms: Arc<AtomicU64>,
    window_visible: Arc<AtomicBool>,
    display_on: Arc<AtomicBool>,
    system_suspended: Arc<AtomicBool>,
    dgpu_force_refresh: Arc<AtomicBool>,
    dgpu_nvml_paused: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("lenovo-telemetry".into())
        .spawn(move || {
            let mut sys = System::new_with_specifics(
                RefreshKind::nothing()
                    .with_cpu(CpuRefreshKind::nothing().with_frequency())
                    .with_memory(MemoryRefreshKind::everything()),
            );
            let mut prev_times = read_system_times();
            let os_drive_idx = resolve_os_physical_drive_index();
            let mut prev_disk = read_disk_perf_raw(os_drive_idx);
            let mut last_slow_disk_check = Instant::now() - Duration::from_secs(60);
            let mut cached_drives = read_drives_space();
            let mut cached_disk_temp = if display_on.load(Ordering::Relaxed) {
                read_nvme_temperature_c()
            } else {
                None
            };
            let mut wmi = WmiClient::connect_root_wmi().ok();
            let mut wmi_backoff = Duration::from_secs(2);
            let mut next_wmi_retry: Option<Instant> = if wmi.is_none() {
                Some(Instant::now() + wmi_backoff)
            } else {
                None
            };
            // Cache LENOVO_OTHER_METHOD & GameZone handles once with 30s backoff when absent
            // so Gen 6/7 or non-Lenovo machines never hammer WMI class enumeration every second.
            let mut cached_other_path = wmi
                .as_ref()
                .and_then(|c| c.first_instance_path(CLASS_OTHER_METHOD).ok());
            let mut last_other_probe = Instant::now();
            let mut cached_gz = if cached_other_path.is_none() {
                wmi.as_ref().and_then(|c| GameZone::open(c).ok())
            } else {
                None
            };
            let mut last_gz_probe = Instant::now();
            let mut igpu_monitor = IgpuMonitor::new();
            let mut cpu_power_monitor = CpuPowerMonitor::new();
            let mut pnp_monitor = DgpuPnpMonitor::new();
            let mut nvml: Option<Nvml> = None;
            let mut nvml_init_backoff = Duration::from_secs(10);
            let mut nvml_next_init_at: Option<Instant> = None;
            let mut cached_dgpu_name: Option<String> = None;
            let mut cached_igpu_name: Option<String> = None;
            let mut nvml_inactive_cooldown_until: Option<Instant> = None;

            struct NvmlStateResetGuard;
            impl Drop for NvmlStateResetGuard {
                fn drop(&mut self) {
                    set_nvml_handle_open(false);
                }
            }
            let _nvml_exit_guard = NvmlStateResetGuard;

            while !stop.load(Ordering::Relaxed) {
                if system_suspended.load(Ordering::Relaxed) {
                    // Drop NVML while suspended so nothing blocks sleep / D3Cold transitions.
                    nvml = None;
                    set_nvml_handle_open(false);
                    nvml_inactive_cooldown_until = None;
                    std::thread::sleep(Duration::from_millis(250));
                    continue;
                }

                let is_display_on = display_on.load(Ordering::Relaxed);
                let is_visible = window_visible.load(Ordering::Relaxed);
                let actively_viewed = is_ui_actively_viewed(is_visible, is_display_on, false);

                sys.refresh_cpu_frequency();
                sys.refresh_memory();

                // Accurate Windows Task Manager-compatible CPU % via Win32 GetSystemTimes delta
                let curr_times = read_system_times();
                let cpu_usage = match (prev_times, curr_times) {
                    (Some(prev), Some(curr)) => compute_cpu_usage_pct(prev, curr),
                    _ => 0.0,
                };
                if curr_times.is_some() {
                    prev_times = curr_times;
                }

                let cpu_freq = sys
                    .cpus()
                    .iter()
                    .map(|c| c.frequency())
                    .max()
                    .unwrap_or(0);
                let gib = 1024.0 * 1024.0 * 1024.0;
                let ram_used_gb = sys.used_memory() as f32 / gib;
                let ram_total_gb = sys.total_memory() as f32 / gib;
                let ram_available_gb = sys.available_memory() as f32 / gib;
                let swap_used_gb = sys.used_swap() as f32 / gib;
                let swap_total_gb = sys.total_swap() as f32 / gib;

                // Disk activity % and throughput via Win32 IOCTL_DISK_PERFORMANCE
                let curr_disk = read_disk_perf_raw(os_drive_idx);
                let (disk_util, disk_r, disk_w) = match (prev_disk, curr_disk) {
                    (Some(p), Some(c)) => compute_disk_delta(p, c),
                    _ => (0.0, 0.0, 0.0),
                };
                if curr_disk.is_some() {
                    prev_disk = curr_disk;
                }

                // Refresh drive free space & NVMe temperature every 5s (skip NVMe probe while display is off)
                if last_slow_disk_check.elapsed() >= Duration::from_secs(5) {
                    last_slow_disk_check = Instant::now();
                    cached_drives = read_drives_space();
                    if is_display_on {
                        if let Some(t) = read_nvme_temperature_c() {
                            cached_disk_temp = Some(t);
                        }
                    }
                }
                let total_used_gb: f32 = cached_drives.iter().map(|d| d.used_gb).sum();
                let total_capacity_gb: f32 = cached_drives.iter().map(|d| d.total_gb).sum();
                let disk_tel = DiskTelemetry {
                    utilization_pct: disk_util,
                    read_mb_s: disk_r,
                    write_mb_s: disk_w,
                    temp_c: cached_disk_temp,
                    total_used_gb,
                    total_capacity_gb,
                    drives: cached_drives.clone(),
                };

                // 1. Check passive cached Win32 PnP power state FIRST (CM_Get_DevNode_PropertyW,
                //    0 SetupDi scans, 0 NVML, 0 WMI) BEFORE reading any thermal sensor!
                let force_reinit = dgpu_force_refresh.swap(false, Ordering::AcqRel);
                if force_reinit {
                    nvml = None;
                    set_nvml_handle_open(false);
                    nvml_inactive_cooldown_until = None;
                    nvml_init_backoff = Duration::from_secs(10);
                    nvml_next_init_at = None;
                }
                let pnp_info = pnp_monitor.probe(force_reinit);
                let pnp_power = pnp_info.as_ref().map(|i| i.power);
                let dgpu_awake_d0 = pnp_power == Some(DgpuPnpPower::AwakeD0);
                // Only read WMI GPU temp when the UI is actively viewed so display-off / tray idle
                // never pokes a transitioning or D3Cold dGPU.
                let poll_gpu_temp = dgpu_awake_d0 && actively_viewed;

                // 2. Reconnect WMI client with bounded backoff if disconnected or winmgmt restarted.
                if wmi.is_none() && next_wmi_retry.is_none_or(|t| Instant::now() >= t) {
                    match WmiClient::connect_root_wmi() {
                        Ok(client) => {
                            tracing::info!("Telemetry thread reconnected to root\\WMI");
                            wmi = Some(client);
                            wmi_backoff = Duration::from_secs(2);
                            next_wmi_retry = None;
                            cached_other_path = None;
                            cached_gz = None;
                            last_other_probe = Instant::now() - Duration::from_secs(60);
                            last_gz_probe = Instant::now() - Duration::from_secs(60);
                        }
                        Err(_) => {
                            wmi_backoff = (wmi_backoff * 2).min(Duration::from_secs(30));
                            next_wmi_retry = Some(Instant::now() + wmi_backoff);
                        }
                    }
                }

                // Read live Lenovo sensors: prefer cached LENOVO_OTHER_METHOD (Gen 8+), fall back
                // to cached LENOVO_GAMEZONE_DATA (Gen 6/7), skipping GPU temp when dGPU sleeps!
                if wmi.is_some()
                    && cached_other_path.is_none()
                    && last_other_probe.elapsed() >= Duration::from_secs(30)
                {
                    last_other_probe = Instant::now();
                    cached_other_path = wmi
                        .as_ref()
                        .and_then(|c| c.first_instance_path(CLASS_OTHER_METHOD).ok());
                }
                let mut drop_wmi_client = false;
                let (cpu_temp, mut gpu_temp, fan1, fan2) = match (wmi.as_ref(), cached_other_path.as_deref()) {
                    (Some(c), Some(path)) => match power_limits::read_gen8_sensors_cached(c, path, poll_gpu_temp) {
                        Ok(s) => (
                            s.cpu_temp_c.unwrap_or(0),
                            s.gpu_temp_c.unwrap_or(0),
                            s.fan1_rpm.unwrap_or(0),
                            s.fan2_rpm.unwrap_or(0),
                        ),
                        Err(err) => {
                            tracing::debug!("read_gen8_sensors_cached failed (invalidating cache): {err}");
                            cached_other_path = None;
                            last_other_probe = Instant::now();
                            if err.is_transport_error() {
                                drop_wmi_client = true;
                            }
                            (0, 0, 0, 0)
                        }
                    },
                    (Some(c), None) => {
                        if cached_gz.is_none() && last_gz_probe.elapsed() >= Duration::from_secs(30) {
                            last_gz_probe = Instant::now();
                            cached_gz = GameZone::open(c).ok();
                        }
                        match cached_gz.as_ref() {
                            Some(gz) => match gz.try_get_telemetry_fast(poll_gpu_temp) {
                                Ok(vals) => vals,
                                Err(err) => {
                                    tracing::debug!("GameZone telemetry failed (invalidating cache): {err}");
                                    cached_gz = None;
                                    last_gz_probe = Instant::now();
                                    if err.is_transport_error() {
                                        drop_wmi_client = true;
                                    }
                                    (0, 0, 0, 0)
                                }
                            },
                            None => (0, 0, 0, 0),
                        }
                    }
                    _ => (0, 0, 0, 0),
                };
                if drop_wmi_client {
                    wmi = None;
                    cached_other_path = None;
                    cached_gz = None;
                    next_wmi_retry = Some(Instant::now() + wmi_backoff);
                }

                // 3. Sleep-safe dGPU NVML sampling with RAII busy guard, deterministic handle release
                //    & 6s Optimus sleep grace.
                let nvml_paused = dgpu_nvml_paused.load(Ordering::Acquire) > 0 || is_nvml_drop_requested();
                let in_cooldown = nvml_inactive_cooldown_until
                    .is_some_and(|until| Instant::now() < until);

                let dgpu_tel = match decide_nvml_poll_action(
                    pnp_power,
                    nvml_paused,
                    actively_viewed,
                    force_reinit && is_display_on,
                    in_cooldown,
                ) {
                    NvmlPollAction::DropAndPoweredOff { pnp_present } => {
                        nvml = None;
                        set_nvml_handle_open(false);
                        nvml_inactive_cooldown_until = None;
                        nvml_init_backoff = Duration::from_secs(10);
                        nvml_next_init_at = None;
                        GpuTelemetry {
                            active: false,
                            state: DgpuPowerState::PoweredOff,
                            pnp_present,
                            name: cached_dgpu_name.clone(),
                            ..Default::default()
                        }
                    }
                    NvmlPollAction::DropAndPassiveInactive => {
                        nvml = None;
                        set_nvml_handle_open(false);
                        GpuTelemetry {
                            active: false,
                            state: DgpuPowerState::Inactive,
                            pnp_present: true,
                            name: cached_dgpu_name.clone(),
                            temp_c: (gpu_temp > 0).then_some(gpu_temp),
                            ..Default::default()
                        }
                    }
                    NvmlPollAction::QueryNvml => {
                        let _nvml_busy = NvmlBusyGuard::acquire();
                        if dgpu_nvml_paused.load(Ordering::Acquire) > 0 || is_nvml_drop_requested() {
                            nvml = None;
                            set_nvml_handle_open(false);
                            GpuTelemetry {
                                active: false,
                                state: DgpuPowerState::Inactive,
                                pnp_present: true,
                                name: cached_dgpu_name.clone(),
                                temp_c: (gpu_temp > 0).then_some(gpu_temp),
                                ..Default::default()
                            }
                        } else {
                            if nvml.is_none()
                                && nvml_next_init_at.is_none_or(|t| Instant::now() >= t)
                            {
                                match Nvml::init() {
                                    Ok(handle) => {
                                        nvml = Some(handle);
                                        set_nvml_handle_open(true);
                                        nvml_init_backoff = Duration::from_secs(10);
                                        nvml_next_init_at = None;
                                    }
                                    Err(err) => {
                                        tracing::debug!(
                                            "Nvml::init() failed (backing off {:?}): {err}",
                                            nvml_init_backoff
                                        );
                                        nvml_next_init_at = Some(Instant::now() + nvml_init_backoff);
                                        nvml_init_backoff =
                                            (nvml_init_backoff + Duration::from_secs(10))
                                                .min(Duration::from_secs(30));
                                    }
                                }
                            }
                            if let Some(ref nvml_ctx) = nvml {
                                let mut g = query_nvml_snapshot(nvml_ctx, true);
                                if g.name.is_some() {
                                    cached_dgpu_name = g.name.clone();
                                } else {
                                    g.name = cached_dgpu_name.clone();
                                }
                                if gpu_temp == 0 {
                                    if let Some(t) = g.temp_c {
                                        gpu_temp = t;
                                    }
                                }
                                // If dGPU is awake with ZERO apps and NO external monitor, OR a pause
                                // arrived while querying, drop NVML immediately before releasing _nvml_busy!
                                if g.state == DgpuPowerState::Inactive
                                    || dgpu_nvml_paused.load(Ordering::Acquire) > 0
                                    || is_nvml_drop_requested()
                                {
                                    nvml = None;
                                    set_nvml_handle_open(false);
                                    if g.state == DgpuPowerState::Inactive {
                                        nvml_inactive_cooldown_until =
                                            Some(Instant::now() + Duration::from_secs(6));
                                    }
                                } else {
                                    nvml_inactive_cooldown_until = None;
                                }
                                g
                            } else {
                                GpuTelemetry {
                                    active: false,
                                    state: DgpuPowerState::Inactive,
                                    pnp_present: true,
                                    name: cached_dgpu_name.clone(),
                                    ..Default::default()
                                }
                            }
                        }
                    }
                };

                // Integrated GPU live utilization & VRAM via passive DXGI + PDH (skipped while displays are off)
                let igpu_tel = if is_display_on {
                    let t = igpu_monitor.sample(None);
                    if t.name.is_some() {
                        cached_igpu_name = t.name.clone();
                    }
                    t
                } else {
                    IgpuTelemetry {
                        available: cached_igpu_name.is_some(),
                        name: cached_igpu_name.clone(),
                        ..Default::default()
                    }
                };
                // Native CPU Package power draw (W) via Windows inbox EMI / RAPL (`amdppm.sys`)
                let cpu_power_watts = cpu_power_monitor.sample();

                let snap = TelemetrySnapshot {
                    cpu_temp_c: cpu_temp,
                    gpu_temp_c: gpu_temp,
                    fan1_rpm: fan1,
                    fan2_rpm: fan2,
                    cpu_usage_pct: cpu_usage,
                    cpu_freq_mhz: cpu_freq,
                    cpu_power_watts,
                    ram_used_gb,
                    ram_total_gb,
                    ram_available_gb,
                    swap_used_gb,
                    swap_total_gb,
                    disk: disk_tel,
                    battery: read_battery_telemetry(),
                    igpu: igpu_tel,
                    dgpu: dgpu_tel,
                };

                store.write().push(snap);

                let sleep_ms = effective_telemetry_interval_ms(
                    interval_ms.load(Ordering::Relaxed),
                    is_display_on,
                    system_suspended.load(Ordering::Relaxed),
                );
                let mut elapsed = 0u64;
                while elapsed < sleep_ms
                    && !stop.load(Ordering::Relaxed)
                    && !dgpu_force_refresh.load(Ordering::Acquire)
                {
                    if display_on.load(Ordering::Relaxed) != is_display_on
                        || system_suspended.load(Ordering::Relaxed)
                        || (!is_visible && window_visible.load(Ordering::Relaxed))
                    {
                        break;
                    }
                    let chunk = 200.min(sleep_ms - elapsed);
                    let guard = NVML_IDLE.0.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.drop_requested || dgpu_nvml_paused.load(Ordering::Acquire) > 0 {
                        drop(guard);
                        nvml = None;
                        set_nvml_handle_open(false);
                        break;
                    }
                    let _ = NVML_IDLE
                        .1
                        .wait_timeout(guard, Duration::from_millis(chunk));
                    elapsed += chunk;
                }
            }
            drop(nvml);
            set_nvml_handle_open(false);
        })
        .expect("spawn telemetry thread")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_usage_from_system_times_delta() {
        // kernel includes idle: delta_idle=750, delta_kernel=850 (100 busy kernel), delta_user=150 => total=1000, busy=250 => 25%
        let pct = compute_cpu_usage_pct((1000, 2000, 500), (1750, 2850, 650));
        assert!((pct - 25.0).abs() < 0.01, "expected ~25%, got {pct}");
    }

    #[test]
    fn emi_v2_metadata_parses_amd_rapl_package_channel_and_watts() {
        // Exact EMI_METADATA_V2 structure captured from AMD Ryzen 5 7640HS (amdppm.sys)
        let mut meta = vec![0u8; 68];
        meta[64..66].copy_from_slice(&1u16.to_le_bytes()); // HardwareRevision = 1
        meta[66..68].copy_from_slice(&2u16.to_le_bytes()); // ChannelCount = 2

        for name in ["RAPL_Package0_Core0_CORE", "RAPL_Package0_PKG"] {
            meta.extend_from_slice(&0u32.to_le_bytes()); // EmiMeasurementUnitPicowattHours
            let mut utf16 = Vec::with_capacity(100);
            for u in name.encode_utf16() {
                utf16.extend_from_slice(&u.to_le_bytes());
            }
            utf16.resize(100, 0);
            meta.extend_from_slice(&(utf16.len() as u16).to_le_bytes());
            meta.extend_from_slice(&utf16);
        }

        // Must pick index 1 (`RAPL_Package0_PKG`), never index 0 (`Core0_CORE`)
        assert_eq!(parse_emi_v2_package_channel(&meta), Some((2, 1)));

        // 1 second elapsed (10_000_000 ticks), 25 W => 25 * 1e12 / 3600 = 6_944_444_444 pWh
        let w = compute_emi_watts(1_000_000, 5_000_000, 1_000_000 + 6_944_444_444, 15_000_000)
            .expect("valid watts");
        assert!((w - 25.0).abs() < 0.01, "expected 25.0 W, got {w}");
        // Counter wrap / backwards time must safely return None
        assert_eq!(compute_emi_watts(200, 10_000_000, 100, 20_000_000), None);
        assert_eq!(compute_emi_watts(100, 10_000_000, 200, 10_100_000), None); // <50ms
    }

    #[test]
    fn nvml_poll_policy_never_holds_handle_when_sleeping_hidden_or_paused() {
        // Disconnected (Hybrid-iGPU Only)
        assert_eq!(
            decide_nvml_poll_action(None, false, true, false, false),
            NvmlPollAction::DropAndPoweredOff { pnp_present: false }
        );
        // Sleeping D3Cold -> MUST drop NVML handle immediately
        assert_eq!(
            decide_nvml_poll_action(Some(DgpuPnpPower::SleepingD3), false, true, true, false),
            NvmlPollAction::DropAndPoweredOff { pnp_present: true }
        );
        // Paused during GPU mode switch or Restart dGPU -> MUST drop NVML handle
        assert_eq!(
            decide_nvml_poll_action(Some(DgpuPnpPower::AwakeD0), true, true, true, false),
            NvmlPollAction::DropAndPassiveInactive
        );
        // Hidden in System Tray -> zero NVML traffic on normal ticks
        assert_eq!(
            decide_nvml_poll_action(Some(DgpuPnpPower::AwakeD0), false, false, false, false),
            NvmlPollAction::DropAndPassiveInactive
        );
        // Visible & AwakeD0 inside 6s Optimus sleep-grace cooldown -> stays quiet
        assert_eq!(
            decide_nvml_poll_action(Some(DgpuPnpPower::AwakeD0), false, true, false, true),
            NvmlPollAction::DropAndPassiveInactive
        );
        // Visible & AwakeD0 outside cooldown -> queries NVML
        assert_eq!(
            decide_nvml_poll_action(Some(DgpuPnpPower::AwakeD0), false, true, false, false),
            NvmlPollAction::QueryNvml
        );
        // Explicit force refresh overrides cooldown while visible
        assert_eq!(
            decide_nvml_poll_action(Some(DgpuPnpPower::AwakeD0), false, true, true, true),
            NvmlPollAction::QueryNvml
        );
    }

    #[test]
    fn emi_v2_parses_intel_ppm_and_malformed_metadata() {
        // Too short or zero channel count -> None
        assert_eq!(parse_emi_v2_package_channel(&[0u8; 32]), None);
        let empty_ch = vec![0u8; 68];
        assert_eq!(parse_emi_v2_package_channel(&empty_ch), None);

        // Intel PPM exposing PP0 without PKG
        let mut meta = vec![0u8; 68];
        meta[66..68].copy_from_slice(&1u16.to_le_bytes());
        meta.extend_from_slice(&0u32.to_le_bytes());
        let name = "RAPL_Package0_PP0";
        let mut utf16 = Vec::new();
        for u in name.encode_utf16() {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        utf16.extend_from_slice(&0u16.to_le_bytes());
        meta.extend_from_slice(&(utf16.len() as u16).to_le_bytes());
        meta.extend_from_slice(&utf16);
        assert_eq!(parse_emi_v2_package_channel(&meta), Some((1, 0)));

        // Truncated name_size past buffer end -> safely returns None
        let mut bad = vec![0u8; 68];
        bad[66..68].copy_from_slice(&1u16.to_le_bytes());
        bad.extend_from_slice(&0u32.to_le_bytes());
        bad.extend_from_slice(&5000u16.to_le_bytes());
        assert_eq!(parse_emi_v2_package_channel(&bad), None);
    }

    #[test]
    fn compute_disk_delta_handles_wrap_and_zero_dt() {
        let prev = DiskPerfRaw {
            bytes_read: 500,
            bytes_written: 500,
            read_time: 100,
            write_time: 100,
            query_time: 10_000_000,
            ..Default::default()
        };
        // Zero dt & backwards counters must not panic or produce NaN/negative
        let wrapped = DiskPerfRaw {
            bytes_read: 100,
            bytes_written: 100,
            read_time: 50,
            write_time: 50,
            query_time: 10_000_000,
            ..Default::default()
        };
        let (util, r, w) = compute_disk_delta(prev, wrapped);
        assert_eq!(util, 0.0);
        assert_eq!(r, 0.0);
        assert_eq!(w, 0.0);

        // Extreme i64 values must saturate cleanly without debug-build overflow panics
        let extreme_prev = DiskPerfRaw {
            query_time: i64::MIN,
            read_time: i64::MIN,
            write_time: i64::MIN,
            bytes_read: i64::MIN,
            bytes_written: i64::MIN,
            ..Default::default()
        };
        let extreme_curr = DiskPerfRaw {
            query_time: i64::MAX,
            read_time: i64::MAX,
            write_time: i64::MAX,
            bytes_read: i64::MAX,
            bytes_written: i64::MAX,
            ..Default::default()
        };
        let (u_ext, r_ext, w_ext) = compute_disk_delta(extreme_prev, extreme_curr);
        assert!(u_ext.is_finite() && (0.0..=100.0).contains(&u_ext));
        assert!(r_ext.is_finite() && r_ext >= 0.0);
        assert!(w_ext.is_finite() && w_ext >= 0.0);

        // Overlapping NVMe read+write uses `dt - d_idle` instead of double-counting > 100%
        let nvme_prev = DiskPerfRaw {
            query_time: 10_000_000,
            idle_time: 10_000_000,
            read_time: 0,
            write_time: 0,
            bytes_read: 0,
            bytes_written: 0,
            ..Default::default()
        };
        let nvme_curr = DiskPerfRaw {
            query_time: 20_000_000, // 1.0s
            idle_time: 16_000_000,  // 0.6s idle -> 40% busy
            read_time: 7_000_000,   // overlapping 0.7s
            write_time: 7_000_000,  // overlapping 0.7s
            bytes_read: 10 * 1024 * 1024,
            bytes_written: 5 * 1024 * 1024,
            ..Default::default()
        };
        let (nvme_util, nvme_r, nvme_w) = compute_disk_delta(nvme_prev, nvme_curr);
        assert!((nvme_util - 40.0).abs() < 0.01, "expected 40%, got {nvme_util}");
        assert!((nvme_r - 10.0).abs() < 0.01);
        assert!((nvme_w - 5.0).abs() < 0.01);
    }

    #[test]
    fn wait_for_nvml_idle_returns_true_when_idle_and_generation_increments() {
        assert!(wait_for_nvml_idle(Duration::from_millis(100)));
        let mut store = TelemetryStore::default();
        assert_eq!(store.generation, 0);
        store.push(TelemetrySnapshot::default());
        assert_eq!(store.generation, 1);
    }

    #[test]
    fn ui_active_view_and_telemetry_interval_gate_display_off_and_sleep() {
        assert!(is_ui_actively_viewed(true, true, false));
        assert!(!is_ui_actively_viewed(false, true, false));
        assert!(!is_ui_actively_viewed(true, false, false));
        assert!(!is_ui_actively_viewed(true, true, true));

        assert_eq!(effective_telemetry_interval_ms(1_000, true, false), 1_000);
        assert_eq!(effective_telemetry_interval_ms(100, true, false), 500);
        assert_eq!(effective_telemetry_interval_ms(1_000, false, false), 5_000);
        assert_eq!(effective_telemetry_interval_ms(1_000, true, true), 5_000);
        assert_eq!(effective_telemetry_interval_ms(8_000, false, false), 8_000);
    }

    #[test]
    fn telemetry_store_evicts_at_max_history() {
        let mut store = TelemetryStore::default();
        for i in 0..(MAX_HISTORY + 15) {
            store.push(TelemetrySnapshot {
                cpu_temp_c: i as u32,
                ..Default::default()
            });
        }
        assert_eq!(store.history.len(), MAX_HISTORY);
        assert_eq!(store.latest.cpu_temp_c, (MAX_HISTORY + 14) as u32);
        assert_eq!(store.history.front().unwrap().cpu_temp_c, 15);
    }
}
