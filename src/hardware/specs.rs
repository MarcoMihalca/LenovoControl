use crate::hardware::telemetry::{read_drives_space, read_nvme_temperature_c};
use crate::hardware::wmi_client::WmiClient;

#[derive(Debug, Clone, Default)]
pub struct RamModuleSpec {
    pub manufacturer: String,
    pub capacity_gb: f32,
    pub speed_mhz: u32,
    pub part_number: String,
}

#[derive(Debug, Clone, Default)]
pub struct GpuAdapterSpec {
    pub name: String,
    pub driver_version: String,
    pub vram_gb: Option<f32>,
}

#[derive(Debug, Clone, Default)]
pub struct StorageDiskSpec {
    pub model: String,
    pub size_gb: f32,
    pub interface: String,
}

#[derive(Debug, Clone, Default)]
pub struct SystemSpecs {
    pub loaded: bool,
    pub vendor: String,
    pub model_name: String,
    pub product_code: String,
    pub serial_number: String,
    pub bios_version: String,
    pub bios_date: String,
    pub os_caption: String,
    pub os_build: String,
    pub cpu_name: String,
    pub cpu_cores: u32,
    pub cpu_threads: u32,
    pub cpu_max_mhz: u32,
    pub gpus: Vec<GpuAdapterSpec>,
    pub ram_modules: Vec<RamModuleSpec>,
    pub ram_total_gb: f32,
    pub disks: Vec<StorageDiskSpec>,
    pub disk_temp_c: Option<i32>,
    pub partitions: Vec<String>,
    pub network_adapters: Vec<String>,
}

impl SystemSpecs {
    /// Returns a privacy-safe masked version of the device serial number for UI display
    /// (e.g. `"PF4XYZ99"` -> `"PF••••••"`).
    pub fn masked_serial(&self) -> String {
        let trimmed = self.serial_number.trim();
        if trimmed.is_empty() {
            return "—".to_string();
        }
        let chars: Vec<char> = trimmed.chars().collect();
        if chars.len() <= 2 {
            return "•".repeat(chars.len());
        }
        let mut out: String = chars[..2].iter().collect();
        out.push_str(&"•".repeat(chars.len() - 2));
        out
    }

    /// Formats a clean clipboard-ready summary that intentionally omits the device serial number.
    pub fn format_redacted_summary(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "Model: {} {} ({})\n",
            self.vendor, self.model_name, self.product_code
        ));
        if !self.bios_version.is_empty() {
            out.push_str(&format!(
                "BIOS: {} ({})\n",
                self.bios_version, self.bios_date
            ));
        }
        if !self.os_caption.is_empty() {
            out.push_str(&format!(
                "OS: {} (Build {})\n",
                self.os_caption, self.os_build
            ));
        }
        if !self.cpu_name.is_empty() {
            out.push_str(&format!(
                "CPU: {} ({}C/{}T, {} MHz)\n",
                self.cpu_name, self.cpu_cores, self.cpu_threads, self.cpu_max_mhz
            ));
        }
        for gpu in &self.gpus {
            out.push_str(&format!(
                "GPU: {} (Driver {})\n",
                gpu.name, gpu.driver_version
            ));
        }
        out.push_str(&format!(
            "RAM: {:.1} GB ({} module)\n",
            self.ram_total_gb,
            self.ram_modules.len()
        ));
        for disk in &self.disks {
            out.push_str(&format!(
                "Disk: {} ({:.0} GB, {})\n",
                disk.model, disk.size_gb, disk.interface
            ));
        }
        out
    }
}

/// Queries full device hardware specifications via COM WMI (`ROOT\CIMV2`).
/// Must be called on the MTA WMI worker thread (never the main STA GUI thread).
pub fn read_system_specs() -> SystemSpecs {
    let mut specs = SystemSpecs {
        loaded: true,
        vendor: "LENOVO".into(),
        model_name: "Lenovo Laptop".into(),
        ..Default::default()
    };

    if let Ok(cim) = WmiClient::connect(r"ROOT\CIMV2") {
        if let Ok(rows) = cim.query_wql(
            "SELECT Vendor, Name, Version, IdentifyingNumber FROM Win32_ComputerSystemProduct",
        ) {
            if let Some(r) = rows.first() {
                if let Ok(v) = r.get_string("Vendor") {
                    if !v.trim().is_empty() {
                        specs.vendor = v.trim().to_string();
                    }
                }
                if let Ok(v) = r.get_string("Version") {
                    if !v.trim().is_empty() {
                        specs.model_name = v.trim().to_string();
                    }
                }
                if let Ok(v) = r.get_string("Name") {
                    specs.product_code = v.trim().to_string();
                }
                if let Ok(v) = r.get_string("IdentifyingNumber") {
                    specs.serial_number = v.trim().to_string();
                }
            }
        }

        if let Ok(rows) =
            cim.query_wql("SELECT SMBIOSBIOSVersion, ReleaseDate FROM Win32_BIOS")
        {
            if let Some(r) = rows.first() {
                specs.bios_version = r
                    .get_string("SMBIOSBIOSVersion")
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                let raw_date = r.get_string("ReleaseDate").unwrap_or_default();
                if raw_date.len() >= 8 && raw_date.is_ascii() {
                    specs.bios_date = format!(
                        "{}-{}-{}",
                        &raw_date[0..4],
                        &raw_date[4..6],
                        &raw_date[6..8]
                    );
                }
            }
        }

        if let Ok(rows) = cim.query_wql("SELECT Caption, BuildNumber FROM Win32_OperatingSystem") {
            if let Some(r) = rows.first() {
                specs.os_caption = r
                    .get_string("Caption")
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                specs.os_build = r
                    .get_string("BuildNumber")
                    .unwrap_or_default()
                    .trim()
                    .to_string();
            }
        }

        if let Ok(rows) = cim.query_wql(
            "SELECT Name, NumberOfCores, NumberOfLogicalProcessors, MaxClockSpeed FROM Win32_Processor",
        ) {
            if let Some(r) = rows.first() {
                specs.cpu_name = r
                    .get_string("Name")
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                specs.cpu_cores = r.get_u32("NumberOfCores").unwrap_or(0);
                specs.cpu_threads = r.get_u32("NumberOfLogicalProcessors").unwrap_or(0);
                specs.cpu_max_mhz = r.get_u32("MaxClockSpeed").unwrap_or(0);
            }
        }

        if let Ok(rows) =
            cim.query_wql("SELECT Name, DriverVersion, AdapterRAM FROM Win32_VideoController")
        {
            for r in rows {
                let name = r.get_string("Name").unwrap_or_default().trim().to_string();
                if name.is_empty() || name.contains("Virtual Desktop") {
                    continue;
                }
                let driver = r
                    .get_string("DriverVersion")
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                // Win32_VideoController.AdapterRAM overflows at 4 GB (u32), so omit if >= 4 GiB cap
                let vram_gb = r
                    .get_u64("AdapterRAM")
                    .ok()
                    .filter(|&b| b > 0 && b < 0xFFFF_F000)
                    .map(|b| b as f32 / (1024.0 * 1024.0 * 1024.0));
                specs.gpus.push(GpuAdapterSpec {
                    name,
                    driver_version: driver,
                    vram_gb,
                });
            }
        }

        if let Ok(rows) = cim.query_wql(
            "SELECT Manufacturer, Capacity, ConfiguredClockSpeed, Speed, PartNumber FROM Win32_PhysicalMemory",
        ) {
            for r in rows {
                let cap_bytes = r.get_u64("Capacity").unwrap_or(0);
                let cap_gb = cap_bytes as f32 / (1024.0 * 1024.0 * 1024.0);
                specs.ram_total_gb += cap_gb;
                let speed = r
                    .get_u32("ConfiguredClockSpeed")
                    .ok()
                    .filter(|&s| s > 0)
                    .or_else(|| r.get_u32("Speed").ok())
                    .unwrap_or(0);
                specs.ram_modules.push(RamModuleSpec {
                    manufacturer: r
                        .get_string("Manufacturer")
                        .unwrap_or_default()
                        .trim()
                        .to_string(),
                    capacity_gb: cap_gb,
                    speed_mhz: speed,
                    part_number: r
                        .get_string("PartNumber")
                        .unwrap_or_default()
                        .trim()
                        .to_string(),
                });
            }
        }

        if let Ok(rows) =
            cim.query_wql("SELECT Model, Size, InterfaceType FROM Win32_DiskDrive")
        {
            for r in rows {
                let model = r
                    .get_string("Model")
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                let size_gb =
                    r.get_u64("Size").unwrap_or(0) as f32 / (1024.0 * 1024.0 * 1024.0);
                let interface = r
                    .get_string("InterfaceType")
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if !model.is_empty() {
                    specs.disks.push(StorageDiskSpec {
                        model,
                        size_gb,
                        interface,
                    });
                }
            }
        }

        if let Ok(rows) = cim.query_wql(
            "SELECT Name, NetEnabled, PhysicalAdapter FROM Win32_NetworkAdapter WHERE PhysicalAdapter = TRUE",
        ) {
            for r in rows {
                let name = r.get_string("Name").unwrap_or_default().trim().to_string();
                if !name.is_empty() && !name.contains("Miniport") && !name.contains("Bluetooth") {
                    specs.network_adapters.push(name);
                }
            }
        }
    }

    specs.disk_temp_c = read_nvme_temperature_c();
    specs.partitions = read_drives_space()
        .into_iter()
        .map(|d| format!("{}  {:.1} / {:.1} GB ({:.0}%)", d.letter, d.used_gb, d.total_gb, d.used_pct()))
        .collect();

    specs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacted_summary_omits_serial_and_masks_display() {
        let specs = SystemSpecs {
            loaded: true,
            vendor: "LENOVO".into(),
            model_name: "Legion Slim 5 16APH8".into(),
            product_code: "82Y9".into(),
            serial_number: "PF4XYZ99".into(),
            bios_version: "M3CN42WW".into(),
            bios_date: "2024-06-15".into(),
            cpu_name: "AMD Ryzen 7 7840HS".into(),
            cpu_cores: 8,
            cpu_threads: 16,
            cpu_max_mhz: 3801,
            ram_total_gb: 32.0,
            ..Default::default()
        };

        assert_eq!(specs.masked_serial(), "PF••••••");
        let summary = specs.format_redacted_summary();
        assert!(summary.contains("Legion Slim 5 16APH8"));
        assert!(summary.contains("M3CN42WW"));
        assert!(!summary.contains("PF4XYZ99"), "serial leaked in summary: {summary}");
        assert!(!summary.contains("Serial"), "serial header leaked in summary: {summary}");
    }
}
