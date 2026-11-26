use std::collections::{BTreeMap, HashMap};
use std::mem::size_of;
use std::time::Duration;

use nvml_wrapper::enums::device::UsedGpuMemory;
use nvml_wrapper::Device;
use windows::core::PCWSTR;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Disable_DevNode, CM_Enable_DevNode, CM_Get_DevNode_PropertyW, CM_Get_DevNode_Status,
    SetupDiCallClassInstaller, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo,
    SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW, SetupDiSetClassInstallParamsW,
    CM_DEVNODE_STATUS_FLAGS, CM_DISABLE_UI_NOT_OK, CM_PROB, CR_SUCCESS, DICS_DISABLE, DICS_ENABLE,
    DICS_FLAG_GLOBAL, DIF_PROPERTYCHANGE, DIGCF_PRESENT, DN_STARTED, GUID_DEVCLASS_DISPLAY,
    SP_CLASSINSTALL_HEADER, SP_DEVINFO_DATA, SP_PROPCHANGE_PARAMS,
};
use windows::Win32::Devices::Properties::{DEVPKEY_Device_PowerData, DEVPROPTYPE};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};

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
            Self::PoweredOff => "Oprit (D3 / Sleep)",
            Self::Inactive => "Inactiv (Idle)",
            Self::Active => "Activ",
            Self::MonitorConnected => "Monitor extern",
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

/// Returns `true` if terminating this process would destabilize Windows, the desktop shell, or LOQControl.
pub fn is_protected_system_process(pid: u32, name: &str) -> bool {
    if pid <= 4 || pid == std::process::id() {
        return true;
    }
    let lower = name.trim().to_ascii_lowercase();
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
            | "svchost.exe"
            | "dwm.exe"
            | "explorer.exe"
            | "sihost.exe"
            | "taskhostw.exe"
            | "fontdrvhost.exe"
            | "audiodg.exe"
            | "shellexperiencehost.exe"
            | "startmenuexperiencehost.exe"
            | "searchhost.exe"
            | "textinputhost.exe"
            | "nvcontainer.exe"
            | "nvdisplay.container.exe"
            | "loq-control.exe"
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

            let mut status = CM_DEVNODE_STATUS_FLAGS(0);
            let mut problem = CM_PROB(0);
            let cr = CM_Get_DevNode_Status(&mut status, &mut problem, dev_info.DevInst, 0);
            let started = cr == CR_SUCCESS && (status.0 & DN_STARTED.0) != 0;
            if !started {
                found = Some(DgpuPnpInfo {
                    instance_id: inst_id,
                    dev_inst: dev_info.DevInst,
                    power: DgpuPnpPower::Disabled,
                });
                break;
            }

            let mut prop_type = DEVPROPTYPE(0);
            let mut buf = [0u8; 128];
            let mut buf_size = buf.len() as u32;
            let p_cr = CM_Get_DevNode_PropertyW(
                dev_info.DevInst,
                &DEVPKEY_Device_PowerData,
                &mut prop_type,
                Some(buf.as_mut_ptr()),
                &mut buf_size,
                0,
            );
            let power = if p_cr == CR_SUCCESS {
                decode_cm_power_data_state(&buf[..(buf_size as usize).min(buf.len())])
                    .unwrap_or(DgpuPnpPower::AwakeD0)
            } else {
                DgpuPnpPower::AwakeD0
            };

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

/// Terminates a single user process holding the dGPU.
pub fn kill_process_by_pid(pid: u32, name: &str) -> Result<(), String> {
    if is_protected_system_process(pid, name) {
        return Err(format!(
            "Procesul de sistem '{name}' (PID {pid}) este protejat și nu poate fi oprit."
        ));
    }
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, false, pid)
            .map_err(|e| format!("Nu am putut deschide '{name}' (PID {pid}): {e}"))?;
        let res = TerminateProcess(handle, 1);
        let _ = CloseHandle(handle);
        res.map_err(|e| format!("Nu am putut opri '{name}' (PID {pid}): {e}"))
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

/// Restarts the NVIDIA discrete GPU (`PCI\VEN_10DE...`) cleanly via Windows SetupAPI
/// (`DIF_PROPERTYCHANGE` `DICS_DISABLE` -> 1.2s -> `DICS_ENABLE`, matching Lenovo Legion Toolkit
/// `GPUController.RestartGPUAsync`), releasing stuck processes and letting Optimus enter D3 sleep.
pub fn restart_nvidia_dgpu() -> Result<String, String> {
    unsafe {
        let hdev = SetupDiGetClassDevsW(
            Some(&GUID_DEVCLASS_DISPLAY),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT,
        )
        .map_err(|e| format!("SetupDiGetClassDevsW a eșuat: {e}"))?;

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
            let _ = SetupDiDestroyDeviceInfoList(hdev);
            return Err(
                "dGPU NVIDIA este deja oprit / deconectat de pe PCIe (ex. Hybrid-iGPU Only)."
                    .into(),
            );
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
            } else {
                Err(format!(
                    "Nu s-a putut {} dGPU ({inst_id}) — CONFIGRET=0x{:X} (verifică permisiuni Administrator).",
                    if enable { "reactiva" } else { "dezactiva" },
                    cr.0
                ))
            }
        };

        let disable_res = apply_state(false);
        if let Err(err) = disable_res {
            let _ = SetupDiDestroyDeviceInfoList(hdev);
            return Err(err);
        }

        std::thread::sleep(Duration::from_millis(1200));
        let enable_res = apply_state(true);
        let _ = SetupDiDestroyDeviceInfoList(hdev);

        enable_res?;
        Ok("dGPU NVIDIA a fost repornit cu succes.".into())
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
}
