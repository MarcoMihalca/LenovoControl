use std::collections::{BTreeMap, HashMap};
use std::mem::size_of;
use std::time::{Duration, Instant};

use nvml_wrapper::enums::device::UsedGpuMemory;
use nvml_wrapper::{Device, Nvml};
use crate::hardware::gamezone::{GameZone, GpuWorkingMode};
use crate::hardware::wmi_client::WmiClient;
use crate::i18n::{is_ro, tr};
use windows::core::{GUID, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Disable_DevNode, CM_Enable_DevNode, CM_Get_DevNode_PropertyW, CM_Get_DevNode_Status,
    SetupDiCallClassInstaller, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo,
    SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW,
    SetupDiGetDeviceInterfaceDetailW, SetupDiSetClassInstallParamsW, CM_DEVNODE_STATUS_FLAGS,
    CM_DISABLE_UI_NOT_OK, CM_PROB, CR_SUCCESS, DICS_DISABLE, DICS_ENABLE, DICS_FLAG_GLOBAL,
    DIF_PROPERTYCHANGE, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, DIGCF_PROFILE, DN_HAS_PROBLEM,
    DN_STARTED, GUID_DEVCLASS_DISPLAY, SP_CLASSINSTALL_HEADER, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA, SP_PROPCHANGE_PARAMS,
};

/// Standard Windows WDK `GUID_DISPLAY_DEVICE_ARRIVAL` (`{1CA05180-A699-450A-9A0C-DE4FBE3DDD89}`),
/// matching Lenovo Legion Toolkit's `AbstractDGPUNotify.IsDGPUAvailable` & `NativeWindowsMessageListener`.
pub const GUID_DISPLAY_DEVICE_ARRIVAL: GUID =
    GUID::from_u128(0x1ca0_5180_a699_450a_9a0c_de4f_be3d_dd89);
use windows::Win32::Devices::Properties::{DEVPKEY_Device_PowerData, DEVPROPTYPE};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, TerminateProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};

/// High-level live power & workload state of the NVIDIA discrete GPU (dGPU).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DgpuPowerState {
    /// Powered off (`Hybrid-iGPU Only` / PCIe absent / device disabled) or deep D3Cold sleep (0 W).
    #[default]
    PoweredOff,
    /// Awake in D0, but zero apps and zero external monitors are using it (idle / ready to sleep).
    Inactive,
    /// Awake in D0 with one or more active graphics/compute processes running on it.
    Active,
    /// Awake in D0 driving an external monitor connected directly to the dGPU output.
    MonitorConnected,
}

impl DgpuPowerState {
    pub fn label(self) -> &'static str {
        match self {
            Self::PoweredOff => tr("Powered Off (D3 / Sleep)", "Oprit (D3 / Sleep)"),
            Self::Inactive => tr("Inactive (Idle)", "Inactiv (Idle)"),
            Self::Active => tr("Active", "Activ"),
            Self::MonitorConnected => tr("External monitor", "Monitor extern"),
        }
    }
}

/// Passive PnP/ACPI power state read without waking a sleeping GPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DgpuPnpPower {
    /// Device is present in Device Manager but disabled / not started.
    Disabled,
    /// Device is started and currently in D3 (D3Hot/D3Cold) or another low-power sleep state.
    SleepingD3,
    /// Device is started and currently awake in PowerDeviceD0.
    AwakeD0,
}

#[derive(Debug, Clone)]
pub struct DgpuPnpInfo {
    pub instance_id: String,
    pub dev_inst: u32,
    pub power: DgpuPnpPower,
}

/// Process currently holding a graphics or compute context on the NVIDIA dGPU.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DgpuProcess {
    pub pid: u32,
    pub name: String,
    pub vram_mb: Option<u64>,
    pub killable: bool,
}

/// Returns `true` if terminating this process would destabilize Windows, the desktop shell, or LenovoControl.
pub fn is_protected_system_process(pid: u32, name: &str) -> bool {
    if pid <= 4 || pid == std::process::id() {
        return true;
    }
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() || lower.starts_with("pid ") {
        return true;
    }
    matches!(
        lower.as_str(),
        "system"
            | "registry"
            | "smss.exe"
            | "csrss.exe"
            | "wininit.exe"
            | "winlogon.exe"
            | "services.exe"
            | "lsass.exe"
            | "lsaiso.exe"
            | "svchost.exe"
            | "dwm.exe"
            | "explorer.exe"
            | "sihost.exe"
            | "taskhostw.exe"
            | "fontdrvhost.exe"
            | "audiodg.exe"
            | "conhost.exe"
            | "runtimebroker.exe"
            | "msmpeng.exe"
            | "securityhealthservice.exe"
            | "wudfhost.exe"
            | "amdrsserv.exe"
            | "shellexperiencehost.exe"
            | "startmenuexperiencehost.exe"
            | "searchhost.exe"
            | "textinputhost.exe"
            | "nvcontainer.exe"
            | "nvdisplay.container.exe"
            | "loq-control.exe"
            | "lenovo-control.exe"
    )
}

/// Decodes Windows `CM_POWER_DATA.PD_MostRecentPowerState` (byte offset 4 of `DEVPKEY_Device_PowerData`).
/// Win32 `DEVICE_POWER_STATE`: `1 = PowerDeviceD0`, `2 = D1`, `3 = D2`, `4 = PowerDeviceD3`.
pub fn decode_cm_power_data_state(raw: &[u8]) -> Option<DgpuPnpPower> {
    if raw.len() < 8 {
        return None;
    }
    let most_recent = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
    match most_recent {
        1 => Some(DgpuPnpPower::AwakeD0),
        2..=5 => Some(DgpuPnpPower::SleepingD3),
        _ => None,
    }
}

/// Reads `DEVPKEY_Device_PowerData` + `CM_Get_DevNode_Status` directly on an already-known
/// Win32 PnP `dev_inst` handle. Returns `None` if the devnode vanished (e.g. PCIe hot-eject).
fn probe_dev_inst_power(dev_inst: u32) -> Option<DgpuPnpPower> {
    unsafe {
        let mut status = CM_DEVNODE_STATUS_FLAGS(0);
        let mut problem = CM_PROB(0);
        let cr = CM_Get_DevNode_Status(&mut status, &mut problem, dev_inst, 0);
        if cr != CR_SUCCESS {
            return None;
        }
        if (status.0 & DN_STARTED.0) == 0 {
            return Some(DgpuPnpPower::Disabled);
        }

        let mut prop_type = DEVPROPTYPE(0);
        let mut buf = [0u8; 128];
        let mut buf_size = buf.len() as u32;
        let p_cr = CM_Get_DevNode_PropertyW(
            dev_inst,
            &DEVPKEY_Device_PowerData,
            &mut prop_type,
            Some(buf.as_mut_ptr()),
            &mut buf_size,
            0,
        );
        if p_cr == CR_SUCCESS {
            Some(
                decode_cm_power_data_state(&buf[..(buf_size as usize).min(buf.len())])
                    .unwrap_or(DgpuPnpPower::AwakeD0),
            )
        } else {
            Some(DgpuPnpPower::AwakeD0)
        }
    }
}

/// Cached zero-wake PnP power-state reader for the NVIDIA discrete GPU.
/// Avoids calling `SetupDiGetClassDevsW` every second during steady-state polling: once the
/// `dev_inst` handle is discovered, steady ticks only issue `CM_Get_DevNode_Status` +
/// `CM_Get_DevNode_PropertyW(DEVPKEY_Device_PowerData)` (<0.1ms, proven 100% passive).
#[derive(Debug, Default)]
pub struct DgpuPnpMonitor {
    cached: Option<(String, u32)>,
    last_miss: Option<Instant>,
}

impl DgpuPnpMonitor {
    pub fn new() -> Self {
        Self {
            cached: None,
            last_miss: None,
        }
    }

    pub fn probe(&mut self, force_rescan: bool) -> Option<DgpuPnpInfo> {
        if !force_rescan {
            if let Some((ref inst_id, dev_inst)) = self.cached {
                if let Some(power) = probe_dev_inst_power(dev_inst) {
                    return Some(DgpuPnpInfo {
                        instance_id: inst_id.clone(),
                        dev_inst,
                        power,
                    });
                }
                self.cached = None;
            } else if self
                .last_miss
                .is_some_and(|t| t.elapsed() < Duration::from_secs(10))
            {
                // Back off SetupDi enumeration when no NVIDIA dGPU is present (iGPU-only / Hybrid-iGPU Only)
                return None;
            }
        } else {
            self.cached = None;
            self.last_miss = None;
        }

        let info = probe_nvidia_pnp();
        if let Some(ref i) = info {
            self.cached = Some((i.instance_id.clone(), i.dev_inst));
            self.last_miss = None;
        } else {
            self.last_miss = Some(Instant::now());
        }
        info
    }
}

/// Exact native Rust port of Lenovo Legion Toolkit's `AbstractDGPUNotify.IsDGPUAvailable`:
/// passively checks `GUID_DISPLAY_DEVICE_ARRIVAL` device interfaces for a healthy, started NVIDIA
/// display adapter (`pci#ven_10de`) without `DN_HAS_PROBLEM`. Used for Lenovo BIOS
/// `NotifyDGPUStatus(0|1)` handshakes in `Hybrid-iGPU Only` and `Hybrid-Auto`.
pub fn is_dgpu_display_interface_available() -> bool {
    unsafe {
        let Ok(hdev) = SetupDiGetClassDevsW(
            Some(&GUID_DISPLAY_DEVICE_ARRIVAL),
            PCWSTR::null(),
            None,
            DIGCF_DEVICEINTERFACE | DIGCF_PRESENT | DIGCF_PROFILE,
        ) else {
            return probe_nvidia_pnp().is_some();
        };

        let mut index = 0u32;
        let mut available = false;

        loop {
            let mut iface = SP_DEVICE_INTERFACE_DATA {
                cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInterfaces(
                hdev,
                None,
                &GUID_DISPLAY_DEVICE_ARRIVAL,
                index,
                &mut iface,
            )
            .is_err()
            {
                break;
            }
            index += 1;

            let mut needed = 0u32;
            let _ = SetupDiGetDeviceInterfaceDetailW(hdev, &iface, None, 0, Some(&mut needed), None);
            if needed < size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32 {
                continue;
            }

            let mut buf = vec![0u32; (needed as usize).div_ceil(size_of::<u32>())];
            let byte_len = buf.len() * size_of::<u32>();
            let detail_ptr = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail_ptr).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            // Always fetch the matching SP_DEVINFO_DATA directly from this interface so an errored
            // virtual display adapter (e.g. ROOT\DISPLAY\0000) can never desynchronize devnodes.
            let mut dev_info = SP_DEVINFO_DATA {
                cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiGetDeviceInterfaceDetailW(
                hdev,
                &iface,
                Some(detail_ptr),
                needed,
                None,
                Some(&mut dev_info),
            )
            .is_err()
            {
                continue;
            }

            let path_ptr = &(*detail_ptr).DevicePath as *const u16;
            let max_chars = byte_len.saturating_sub(4) / 2;
            let mut len = 0usize;
            while len < max_chars && *path_ptr.add(len) != 0 {
                len += 1;
            }
            let dev_path = String::from_utf16_lossy(std::slice::from_raw_parts(path_ptr, len));
            if !dev_path.to_ascii_lowercase().contains("pci#ven_10de") {
                continue;
            }

            let mut status = CM_DEVNODE_STATUS_FLAGS(0);
            let mut problem = CM_PROB(0);
            if CM_Get_DevNode_Status(&mut status, &mut problem, dev_info.DevInst, 0) != CR_SUCCESS {
                continue;
            }
            if (status.0 & DN_STARTED.0) == 0 || (status.0 & DN_HAS_PROBLEM.0) != 0 {
                continue;
            }

            available = true;
            break;
        }

        let _ = SetupDiDestroyDeviceInfoList(hdev);
        available
    }
}

/// Passively probes Windows PnP Manager for the NVIDIA display adapter (`PCI\VEN_10DE...`)
/// and its current D-state (`D0` vs `D3`). Never touches NVML or wakes a sleeping GPU!
/// Returns `None` when the dGPU is disconnected from the PCIe bus (e.g. `Hybrid-iGPU Only`).
pub fn probe_nvidia_pnp() -> Option<DgpuPnpInfo> {
    unsafe {
        let hdev = SetupDiGetClassDevsW(
            Some(&GUID_DEVCLASS_DISPLAY),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT,
        )
        .ok()?;

        let mut index = 0u32;
        let mut found = None;

        loop {
            let mut dev_info = SP_DEVINFO_DATA {
                cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInfo(hdev, index, &mut dev_info).is_err() {
                break;
            }
            index += 1;

            let mut id_buf = [0u16; 260];
            if SetupDiGetDeviceInstanceIdW(hdev, &dev_info, Some(&mut id_buf), None).is_err() {
                continue;
            }
            let nul = id_buf.iter().position(|&c| c == 0).unwrap_or(id_buf.len());
            let inst_id = String::from_utf16_lossy(&id_buf[..nul]);
            if !inst_id.to_ascii_uppercase().starts_with("PCI\\VEN_10DE") {
                continue;
            }

            let power = probe_dev_inst_power(dev_info.DevInst).unwrap_or(DgpuPnpPower::Disabled);
            found = Some(DgpuPnpInfo {
                instance_id: inst_id,
                dev_inst: dev_info.DevInst,
                power,
            });
            break;
        }

        let _ = SetupDiDestroyDeviceInfoList(hdev);
        found
    }
}

/// Fast Win32 ToolHelp map of `PID -> executable filename` (works even for elevated / protected processes).
pub fn snapshot_pid_names() -> HashMap<u32, String> {
    let mut map = HashMap::with_capacity(256);
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return map;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let nul = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..nul]);
                if !name.is_empty() {
                    map.insert(entry.th32ProcessID, name);
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    map
}

/// Queries all active graphics & compute processes running on an already-awake NVML device.
pub fn collect_nvml_processes(dev: &Device<'_>) -> Vec<DgpuProcess> {
    let mut merged: BTreeMap<u32, Option<u64>> = BTreeMap::new();

    let mut ingest = |list: Vec<nvml_wrapper::struct_wrappers::device::ProcessInfo>| {
        for p in list {
            let mb = match p.used_gpu_memory {
                UsedGpuMemory::Used(bytes) => Some(bytes / (1024 * 1024)),
                UsedGpuMemory::Unavailable => None,
            };
            merged
                .entry(p.pid)
                .and_modify(|existing| {
                    *existing = match (*existing, mb) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (None, Some(b)) => Some(b),
                        (a, None) => a,
                    };
                })
                .or_insert(mb);
        }
    };

    if let Ok(gfx) = dev.running_graphics_processes() {
        ingest(gfx);
    }
    if let Ok(comp) = dev.running_compute_processes() {
        ingest(comp);
    }

    if merged.is_empty() {
        return Vec::new();
    }

    let pid_names = snapshot_pid_names();
    let mut out: Vec<DgpuProcess> = merged
        .into_iter()
        .map(|(pid, vram_mb)| {
            let name = pid_names
                .get(&pid)
                .cloned()
                .unwrap_or_else(|| format!("PID {pid}"));
            let killable = !is_protected_system_process(pid, &name);
            DgpuProcess {
                pid,
                name,
                vram_mb,
                killable,
            }
        })
        .collect();

    // Sort: killable user apps first, then highest VRAM first, then alphabetical
    out.sort_by(|a, b| {
        b.killable
            .cmp(&a.killable)
            .then_with(|| b.vram_mb.unwrap_or(0).cmp(&a.vram_mb.unwrap_or(0)))
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    out
}

/// Terminates a single user process holding the dGPU after verifying that the live process image
/// basename for `pid` still matches `name` (prevents PID-reuse TOCTOU kills when elevated).
pub fn kill_process_by_pid(pid: u32, name: &str) -> Result<(), String> {
    if is_protected_system_process(pid, name) {
        return Err(if crate::i18n::is_ro() {
            format!("Procesul de sistem '{name}' (PID {pid}) este protejat și nu poate fi oprit.")
        } else {
            format!("System process '{name}' (PID {pid}) is protected and cannot be terminated.")
        });
    }
    unsafe {
        let handle = OpenProcess(
            PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            pid,
        )
        .map_err(|e| {
            if crate::i18n::is_ro() {
                format!("Nu am putut deschide '{name}' (PID {pid}): {e}")
            } else {
                format!("Could not open '{name}' (PID {pid}): {e}")
            }
        })?;

        let mut img_buf = [0u16; 520];
        let mut img_len = img_buf.len() as u32;
        let query_ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(img_buf.as_mut_ptr()),
            &mut img_len,
        )
        .is_ok();
        if !query_ok || img_len == 0 {
            let _ = CloseHandle(handle);
            return Err(if crate::i18n::is_ro() {
                format!(
                    "Nu s-a putut verifica identitatea procesului '{name}' (PID {pid}) înainte de oprire."
                )
            } else {
                format!("Could not verify process identity for '{name}' (PID {pid}) before termination.")
            });
        }

        let full_path = String::from_utf16_lossy(&img_buf[..img_len as usize]);
        let live_basename = full_path
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(&full_path)
            .trim();
        if !live_basename.eq_ignore_ascii_case(name.trim())
            || is_protected_system_process(pid, live_basename)
        {
            let _ = CloseHandle(handle);
            return Err(if crate::i18n::is_ro() {
                format!("PID {pid} aparține acum altui proces ('{live_basename}'), oprirea a fost anulată.")
            } else {
                format!("PID {pid} now belongs to another process ('{live_basename}'), termination cancelled.")
            });
        }

        let res = TerminateProcess(handle, 1);
        let _ = CloseHandle(handle);
        res.map_err(|e| {
            if crate::i18n::is_ro() {
                format!("Nu am putut opri '{name}' (PID {pid}): {e}")
            } else {
                format!("Could not terminate '{name}' (PID {pid}): {e}")
            }
        })
    }
}

/// Terminates every killable user process currently running on the dGPU.
/// Returns `(killed_count, skipped_protected_count, errors)`.
pub fn kill_all_dgpu_processes(procs: &[DgpuProcess]) -> (usize, usize, Vec<String>) {
    let mut killed = 0usize;
    let mut skipped_protected = 0usize;
    let mut errors = Vec::new();

    for p in procs {
        if !p.killable {
            skipped_protected += 1;
            continue;
        }
        match kill_process_by_pid(p.pid, &p.name) {
            Ok(()) => killed += 1,
            Err(e) => errors.push(e),
        }
    }
    (killed, skipped_protected, errors)
}

/// Retry delays (ms) after disabling the NVIDIA dGPU when re-enabling via SetupAPI / CfgMgr32.
const ENABLE_RETRY_BACKOFF_MS: [u64; 4] = [500, 1000, 2000, 3000];

/// Restarts the NVIDIA discrete GPU (`PCI\VEN_10DE...`) cleanly via Windows SetupAPI
/// (`DIF_PROPERTYCHANGE` `DICS_DISABLE` -> 1.2s -> `DICS_ENABLE` with backoff retries, matching
/// Lenovo Legion Toolkit `GPUController.RestartGPUAsync`), releasing stuck processes and letting
/// Optimus enter D3 sleep.
pub fn restart_nvidia_dgpu() -> Result<String, String> {
    // Re-check live MUX mode before disabling so a stale UI snapshot cannot black out the panel.
    if let Ok(wmi) = WmiClient::connect_root_wmi() {
        if let Ok(gz) = GameZone::open(&wmi) {
            if gz.get_gpu_mode() == Some(GpuWorkingMode::DGpuOnly) {
                return Err(tr(
                    "dGPU restart blocked: MUX is currently set to dGPU Only. Switch to Hybrid Mode first.",
                    "Repornirea dGPU a fost blocată: modul MUX este setat pe dGPU Only. Comută mai întâi pe Hybrid Mode.",
                )
                .into());
            }
        }
    }
    // Check if an external monitor is actively driven by the dGPU (only when already AwakeD0 so
    // we don't wake a sleeping D3Cold GPU just to inspect it), dropping NVML immediately.
    let display_active = matches!(
        probe_nvidia_pnp(),
        Some(info) if info.power == DgpuPnpPower::AwakeD0
    ) && Nvml::init()
        .ok()
        .and_then(|nvml| nvml.device_by_index(0).ok().and_then(|d| d.is_display_active().ok()))
        .unwrap_or(false);
    if display_active {
        return Err(tr(
            "dGPU restart blocked: an active display is currently connected directly to the NVIDIA dGPU.",
            "Repornirea dGPU a fost blocată: un monitor activ este conectat direct la placa video NVIDIA dGPU.",
        )
        .into());
    }

    unsafe {
        let hdev = SetupDiGetClassDevsW(
            Some(&GUID_DEVCLASS_DISPLAY),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT,
        )
        .map_err(|e| {
            if is_ro() {
                format!("SetupDiGetClassDevsW a eșuat: {e}")
            } else {
                format!("SetupDiGetClassDevsW failed: {e}")
            }
        })?;

        struct DevInfoGuard(windows::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO);
        impl Drop for DevInfoGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = SetupDiDestroyDeviceInfoList(self.0);
                }
            }
        }
        let _guard = DevInfoGuard(hdev);

        let mut index = 0u32;
        let mut target: Option<(SP_DEVINFO_DATA, String)> = None;

        loop {
            let mut dev_info = SP_DEVINFO_DATA {
                cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInfo(hdev, index, &mut dev_info).is_err() {
                break;
            }
            index += 1;

            let mut id_buf = [0u16; 260];
            if SetupDiGetDeviceInstanceIdW(hdev, &dev_info, Some(&mut id_buf), None).is_err() {
                continue;
            }
            let nul = id_buf.iter().position(|&c| c == 0).unwrap_or(id_buf.len());
            let inst_id = String::from_utf16_lossy(&id_buf[..nul]);
            if inst_id.to_ascii_uppercase().starts_with("PCI\\VEN_10DE") {
                target = Some((dev_info, inst_id));
                break;
            }
        }

        let Some((dev_info, inst_id)) = target else {
            return Err(tr(
                "NVIDIA dGPU is already powered off / disconnected from PCIe (e.g. Hybrid-iGPU Only).",
                "dGPU NVIDIA este deja oprit / deconectat de pe PCIe (ex. Hybrid-iGPU Only).",
            )
            .into());
        };

        let apply_state = |enable: bool| -> Result<(), String> {
            let params = SP_PROPCHANGE_PARAMS {
                ClassInstallHeader: SP_CLASSINSTALL_HEADER {
                    cbSize: size_of::<SP_CLASSINSTALL_HEADER>() as u32,
                    InstallFunction: DIF_PROPERTYCHANGE,
                },
                StateChange: if enable { DICS_ENABLE } else { DICS_DISABLE },
                Scope: DICS_FLAG_GLOBAL,
                HwProfile: 0,
            };

            let set_res = SetupDiSetClassInstallParamsW(
                hdev,
                Some(&dev_info),
                Some(&params.ClassInstallHeader),
                size_of::<SP_PROPCHANGE_PARAMS>() as u32,
            );
            if set_res.is_ok()
                && SetupDiCallClassInstaller(DIF_PROPERTYCHANGE, hdev, Some(&dev_info)).is_ok()
            {
                return Ok(());
            }

            // Fallback to CfgMgr32 DevNode disable/enable
            let cr = if enable {
                CM_Enable_DevNode(dev_info.DevInst, 0)
            } else {
                CM_Disable_DevNode(dev_info.DevInst, CM_DISABLE_UI_NOT_OK)
            };
            if cr == CR_SUCCESS {
                Ok(())
            } else if is_ro() {
                Err(format!(
                    "Nu s-a putut {} dGPU ({inst_id}) — CONFIGRET=0x{:X} (verifică permisiuni Administrator).",
                    if enable { "reactiva" } else { "dezactiva" },
                    cr.0
                ))
            } else {
                Err(format!(
                    "Could not {} dGPU ({inst_id}) — CONFIGRET=0x{:X} (check Administrator permissions).",
                    if enable { "re-enable" } else { "disable" },
                    cr.0
                ))
            }
        };

        apply_state(false)?;

        std::thread::sleep(Duration::from_millis(1200));
        let mut last_err = match apply_state(true) {
            Ok(()) => {
                return Ok(tr(
                    "NVIDIA dGPU restarted successfully.",
                    "dGPU NVIDIA a fost repornit cu succes.",
                )
                .into());
            }
            Err(err) => err,
        };

        for delay_ms in ENABLE_RETRY_BACKOFF_MS {
            tracing::warn!(
                "dGPU re-enable failed ({last_err}); retrying in {delay_ms}ms"
            );
            std::thread::sleep(Duration::from_millis(delay_ms));
            match apply_state(true) {
                Ok(()) => {
                    return Ok(tr(
                        "NVIDIA dGPU restarted successfully.",
                        "dGPU NVIDIA a fost repornit cu succes.",
                    )
                    .into());
                }
                Err(err) => last_err = err,
            }
        }

        Err(if is_ro() {
            format!(
                "Nu s-a putut reactiva dGPU NVIDIA ({inst_id}) după mai multe încercări: {last_err}. Verifică Device Manager (Enable device) sau repornește laptopul."
            )
        } else {
            format!(
                "Failed to re-enable NVIDIA dGPU ({inst_id}) after multiple attempts: {last_err}. Check Device Manager (Enable device) or reboot."
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_cm_power_data_states() {
        // PD_Size=56, PD_MostRecentPowerState=1 (PowerDeviceD0)
        let mut d0 = [0u8; 56];
        d0[0..4].copy_from_slice(&56u32.to_le_bytes());
        d0[4..8].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(decode_cm_power_data_state(&d0), Some(DgpuPnpPower::AwakeD0));

        // PD_MostRecentPowerState=4 (PowerDeviceD3)
        let mut d3 = [0u8; 56];
        d3[0..4].copy_from_slice(&56u32.to_le_bytes());
        d3[4..8].copy_from_slice(&4u32.to_le_bytes());
        assert_eq!(
            decode_cm_power_data_state(&d3),
            Some(DgpuPnpPower::SleepingD3)
        );

        assert_eq!(decode_cm_power_data_state(&[0u8; 4]), None);
    }

    #[test]
    fn protects_critical_windows_processes() {
        assert!(is_protected_system_process(4, "System"));
        assert!(is_protected_system_process(1200, "dwm.exe"));
        assert!(is_protected_system_process(2200, "explorer.exe"));
        assert!(is_protected_system_process(
            std::process::id(),
            "anything.exe"
        ));
        assert!(!is_protected_system_process(99999, "Discord.exe"));
        assert!(!is_protected_system_process(99998, "Cyberpunk2077.exe"));
    }

    #[test]
    fn unresolved_pid_and_system_services_are_not_killable() {
        assert!(is_protected_system_process(1234, "PID 1234"));
        assert!(is_protected_system_process(1235, ""));
        assert!(is_protected_system_process(1236, "lsaiso.exe"));
        assert!(is_protected_system_process(1237, "MsMpEng.exe"));
        assert!(is_protected_system_process(1238, "SecurityHealthService.exe"));
        assert!(is_protected_system_process(1239, "RuntimeBroker.exe"));
        assert!(is_protected_system_process(1240, "conhost.exe"));
        assert!(is_protected_system_process(1241, "AMDRSServ.exe"));
        assert!(is_protected_system_process(1242, "WUDFHost.exe"));
    }

    #[test]
    fn dgpu_labels_and_enable_backoff_are_valid() {
        for state in [
            DgpuPowerState::PoweredOff,
            DgpuPowerState::Inactive,
            DgpuPowerState::Active,
            DgpuPowerState::MonitorConnected,
        ] {
            assert!(!state.label().trim().is_empty());
        }
        assert_eq!(ENABLE_RETRY_BACKOFF_MS, [500, 1000, 2000, 3000]);
    }
}
