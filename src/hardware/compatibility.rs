use crate::hardware::fan::FanTableEncoding;
use crate::hardware::wmi_client::WmiClient;
use crate::i18n::tr;

/// Broad Lenovo gaming laptop firmware generation (mirrors Lenovo Legion Toolkit's
/// `Compatibility.cs` generation/controller split without hard-blocking unknown models).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LenovoGeneration {
    Gen6,
    Gen7,
    Gen8Plus,
    #[default]
    Unknown,
}

impl LenovoGeneration {
    pub fn label(self) -> &'static str {
        match self {
            Self::Gen6 => "Gen 6 (2021)",
            Self::Gen7 => "Gen 7 (2022)",
            Self::Gen8Plus => "Gen 8+ (2023+)",
            Self::Unknown => tr("Unknown", "Necunoscută"),
        }
    }
}

/// Compatibility classification shown in UI & `--probe` diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SupportTier {
    /// Hardware-verified model (e.g. Lenovo LOQ 15APH8 / `82XT`).
    Verified,
    /// Known Lenovo LOQ / Legion / IdeaPad Gaming BIOS prefix or product family.
    SupportedPrefix,
    /// Unknown model exposing `LENOVO_GAMEZONE_DATA` WMI — controls enabled dynamically via capability flags.
    ExperimentalWmi,
    /// Non-Lenovo system or Lenovo model without Lenovo WMI interfaces (read-only telemetry fallback).
    #[default]
    Unsupported,
}

impl SupportTier {
    pub fn label(self) -> &'static str {
        match self {
            Self::Verified => tr("Verified", "Verificat"),
            Self::SupportedPrefix => tr("Supported (auto-detected)", "Suportat (detectare automată)"),
            Self::ExperimentalWmi => tr("Experimental (WMI detected)", "Experimental (WMI detectat)"),
            Self::Unsupported => tr("Telemetry only (no Lenovo WMI)", "Doar telemetrie (fără WMI Lenovo)"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SensorsBackend {
    /// Gen 8+ `LENOVO_OTHER_METHOD` (`0x05040000`/`0x05050000`/`0x04030001`/`0x04030002`).
    OtherMethodV3,
    /// Gen 6/7 `LENOVO_GAMEZONE_DATA` (`GetCPUTemp`/`GetGPUTemp`/`GetFan1Speed`/`GetFan2Speed`).
    GameZoneV2,
    #[default]
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CustomModeBackend {
    /// Full Custom Mode with `LENOVO_CAPABILITY_DATA_01` power/thermal limits + fan curve.
    CapabilityV2,
    /// Custom fan curve via `LENOVO_FAN_TABLE_DATA` + `LENOVO_FAN_METHOD` without power-limit table.
    FanTableOnly,
    #[default]
    Unsupported,
}

/// Privacy-safe machine identity cached once per process (intentionally omits serial number!).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineInfo {
    pub vendor: String,
    pub model_name: String,
    pub product_code: String,
    pub bios_version: String,
    pub bios_prefix: String,
    pub bios_number: Option<u32>,
    pub generation: LenovoGeneration,
    pub support_tier: SupportTier,
    pub cpu_brand: String,
}

impl Default for MachineInfo {
    fn default() -> Self {
        Self {
            vendor: "LENOVO".into(),
            model_name: "Lenovo Laptop".into(),
            product_code: String::new(),
            bios_version: String::new(),
            bios_prefix: String::new(),
            bios_number: None,
            generation: LenovoGeneration::Unknown,
            support_tier: SupportTier::Unsupported,
            cpu_brand: String::new(),
        }
    }
}

/// Live capability matrix derived strictly from runtime WMI / driver / PCI probes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HardwareCapabilities {
    pub sensors_backend: SensorsBackend,
    pub custom_mode_backend: CustomModeBackend,
    pub fan_encoding: FanTableEncoding,
    pub has_gamezone: bool,
    pub has_other_method: bool,
    pub has_energy_drv: bool,
    pub has_nvidia_dgpu: bool,
    pub has_igpu: bool,
}

/// Known Lenovo Gen 8 / 9 / 10 LOQ & Legion BIOS prefixes (4-letter prefix before numeric revision).
/// Sourced from public Lenovo PSREF & Lenovo Legion Toolkit `Compatibility.cs` documentation.
const GEN8_PLUS_PREFIXES: &[&str] = &[
    "KWCN", "L1CN", "L2CN", "L3CN", "LPCN", "LYCN", "LZCN", "M1CN", "M2CN", "M3CN", "M6CN",
    "M7CN", "N1CN", "N2CN", "N3CN", "N6CN", "N7CN", "NECN", "NFCN", "NGCN", "NHCN", "NMCN",
    "NPCN", "NQCN", "PQCN", "Q1CN", "Q2CN", "R1CN",
];

/// Known Lenovo Gen 7 (2022) Legion & IdeaPad Gaming BIOS prefixes.
const GEN7_PREFIXES: &[&str] = &[
    "J2CN", "JUCN", "K1CN", "K2CN", "K9CN", "KFCN", "KHCN", "KJCN", "KLCN", "KMCN", "KNCN",
];

/// Known Lenovo Gen 6 (2021) Legion & IdeaPad Gaming BIOS prefixes.
const GEN6_PREFIXES: &[&str] = &["EUCN", "FSCN", "G9CN", "GKCN", "H1CN", "HACN", "HHCN"];

/// Parses a Lenovo SMBIOS version string (e.g. `"LYCN50WW"`, `"GKCN65WW"`, `"M3CN42WW"`)
/// into `(uppercase_prefix, numeric_revision)`.
pub fn parse_bios_version(raw: &str) -> (String, Option<u32>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (String::new(), None);
    }
    let upper = trimmed.to_ascii_uppercase();
    // Standard Lenovo gaming BIOS format: 4 chars ending in "CN" + 2+ digits + "WW" (e.g. LYCN50WW, M3CN42WW)
    if let Some(cn_pos) = upper.find("CN") {
        let prefix_end = cn_pos + 2;
        let prefix = upper[..prefix_end].to_string();
        let rest = &upper[prefix_end..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        let rev = digits.parse::<u32>().ok();
        return (prefix, rev);
    }
    // Generic fallback: leading alphanumeric prefix before trailing digits
    let digits_start = upper
        .char_indices()
        .find(|(_, c)| c.is_ascii_digit())
        .map(|(i, _)| i)
        .unwrap_or(upper.len());
    let prefix = upper[..digits_start].to_string();
    let digits: String = upper[digits_start..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    (prefix, digits.parse::<u32>().ok())
}

fn is_known_gaming_family(model_name: &str) -> bool {
    let upper = model_name.to_ascii_uppercase();
    const FAMILIES: &[&str] = &[
        "LOQ",
        "LEGION",
        "IDEAPAD GAMING",
        "GEEKPRO",
        "G5000",
        "R7000",
        "Y7000",
        "R9000",
        "Y9000",
    ];
    FAMILIES.iter().any(|f| upper.contains(f))
}

/// Classifies any machine's Lenovo firmware generation and support tier from SMBIOS metadata
/// plus live WMI availability (never hard-blocking unknown Lenovo laptops that expose GameZone).
pub fn classify_machine(
    vendor: &str,
    model_name: &str,
    product_code: &str,
    bios_version: &str,
    has_gamezone: bool,
    has_other_method: bool,
) -> (LenovoGeneration, SupportTier) {
    let is_lenovo = vendor.to_ascii_uppercase().contains("LENOVO");
    let (prefix, _) = parse_bios_version(bios_version);
    let model_upper = model_name.to_ascii_uppercase();
    let prod_upper = product_code.to_ascii_uppercase();

    let gen_from_prefix = if GEN8_PLUS_PREFIXES.contains(&prefix.as_str()) {
        Some(LenovoGeneration::Gen8Plus)
    } else if GEN7_PREFIXES.contains(&prefix.as_str()) {
        Some(LenovoGeneration::Gen7)
    } else if GEN6_PREFIXES.contains(&prefix.as_str()) {
        Some(LenovoGeneration::Gen6)
    } else {
        None
    };

    let generation = gen_from_prefix.unwrap_or(if has_other_method {
        LenovoGeneration::Gen8Plus
    } else if has_gamezone {
        LenovoGeneration::Gen7
    } else {
        LenovoGeneration::Unknown
    });

    if !is_lenovo {
        return if has_gamezone {
            (generation, SupportTier::ExperimentalWmi)
        } else {
            (LenovoGeneration::Unknown, SupportTier::Unsupported)
        };
    }

    // Verified hardware baseline: Lenovo LOQ 15APH8 (MTM 82XT*, BIOS LYCN*)
    let is_verified_loq15aph8 = model_upper.contains("15APH8")
        || prod_upper.starts_with("82XT")
        || (prefix == "LYCN" && model_upper.contains("LOQ"));
    if is_verified_loq15aph8 {
        return (LenovoGeneration::Gen8Plus, SupportTier::Verified);
    }

    if (gen_from_prefix.is_some() || is_known_gaming_family(model_name))
        && (has_gamezone || gen_from_prefix.is_some())
    {
        return (generation, SupportTier::SupportedPrefix);
    }

    if has_gamezone {
        (generation, SupportTier::ExperimentalWmi)
    } else {
        (LenovoGeneration::Unknown, SupportTier::Unsupported)
    }
}

/// Builds the live capability matrix from runtime WMI, EnergyDrv, and GPU detections.
pub fn detect_capabilities(
    has_gamezone: bool,
    has_other_method: bool,
    has_power_limits: bool,
    fan_encoding: FanTableEncoding,
    has_energy_drv: bool,
    has_nvidia_dgpu: bool,
    has_igpu: bool,
) -> HardwareCapabilities {
    let sensors_backend = if has_other_method {
        SensorsBackend::OtherMethodV3
    } else if has_gamezone {
        SensorsBackend::GameZoneV2
    } else {
        SensorsBackend::None
    };

    let custom_mode_backend = if has_power_limits {
        CustomModeBackend::CapabilityV2
    } else if fan_encoding != FanTableEncoding::Unsupported {
        CustomModeBackend::FanTableOnly
    } else {
        CustomModeBackend::Unsupported
    };

    HardwareCapabilities {
        sensors_backend,
        custom_mode_backend,
        fan_encoding,
        has_gamezone,
        has_other_method,
        has_energy_drv,
        has_nvidia_dgpu,
        has_igpu,
    }
}

/// Privacy-safe CIM identity read once at startup on the WMI worker thread (never queries SerialNumber!).
#[derive(Debug, Clone, Default)]
pub struct RawMachineIdentity {
    pub vendor: String,
    pub model_name: String,
    pub product_code: String,
    pub bios_version: String,
    pub cpu_brand: String,
}

pub fn read_machine_identity_cim() -> RawMachineIdentity {
    let mut id = RawMachineIdentity {
        vendor: "LENOVO".into(),
        model_name: "Lenovo Laptop".into(),
        ..Default::default()
    };

    let Ok(cim) = WmiClient::connect(r"ROOT\CIMV2") else {
        return id;
    };

    if let Ok(rows) = cim.query_wql("SELECT Vendor, Name, Version FROM Win32_ComputerSystemProduct")
    {
        if let Some(r) = rows.first() {
            if let Ok(v) = r.get_string("Vendor") {
                if !v.trim().is_empty() {
                    id.vendor = v.trim().to_string();
                }
            }
            if let Ok(v) = r.get_string("Version") {
                if !v.trim().is_empty() {
                    id.model_name = v.trim().to_string();
                }
            }
            if let Ok(v) = r.get_string("Name") {
                id.product_code = v.trim().to_string();
            }
        }
    }

    if let Ok(rows) = cim.query_wql("SELECT SMBIOSBIOSVersion FROM Win32_BIOS") {
        if let Some(r) = rows.first() {
            id.bios_version = r
                .get_string("SMBIOSBIOSVersion")
                .unwrap_or_default()
                .trim()
                .to_string();
        }
    }

    if let Ok(rows) = cim.query_wql("SELECT Name FROM Win32_Processor") {
        if let Some(r) = rows.first() {
            id.cpu_brand = r
                .get_string("Name")
                .unwrap_or_default()
                .trim()
                .to_string();
        }
    }

    id
}

impl RawMachineIdentity {
    pub fn into_machine_info(&self, has_gamezone: bool, has_other_method: bool) -> MachineInfo {
        let (bios_prefix, bios_number) = parse_bios_version(&self.bios_version);
        let (generation, support_tier) = classify_machine(
            &self.vendor,
            &self.model_name,
            &self.product_code,
            &self.bios_version,
            has_gamezone,
            has_other_method,
        );
        MachineInfo {
            vendor: self.vendor.clone(),
            model_name: self.model_name.clone(),
            product_code: self.product_code.clone(),
            bios_version: self.bios_version.clone(),
            bios_prefix,
            bios_number,
            generation,
            support_tier,
            cpu_brand: self.cpu_brand.clone(),
        }
    }
}

/// Shortens verbose SMBIOS / CPUID processor strings into compact dashboard labels.
/// Examples:
/// - `"AMD Ryzen 5 7640HS w/ Radeon 760M Graphics"` -> `"Ryzen 5 7640HS"`
/// - `"13th Gen Intel(R) Core(TM) i7-13620H"` -> `"Core i7-13620H"`
/// - `"Intel(R) Core(TM) Ultra 9 275HX"` -> `"Core Ultra 9 275HX"`
pub fn short_cpu_label(raw: &str) -> String {
    let mut s = raw
        .replace("(R)", "")
        .replace("(TM)", "")
        .replace("(tm)", "")
        .replace("®", "")
        .replace("™", "");

    for cut in [
        " w/ ",
        " W/ ",
        " with Radeon",
        " With Radeon",
        " CPU @",
        " @ ",
    ] {
        if let Some(pos) = s.find(cut) {
            s.truncate(pos);
        }
    }

    // Strip leading generation prefix like "13th Gen " or "14th Gen "
    let trimmed = s.trim();
    let after_gen = if let Some(pos) = trimmed.find(" Gen ") {
        if pos <= 5 {
            &trimmed[pos + 5..]
        } else {
            trimmed
        }
    } else {
        trimmed
    };

    let stripped = after_gen
        .trim()
        .strip_prefix("AMD ")
        .or_else(|| after_gen.trim().strip_prefix("Intel "))
        .unwrap_or(after_gen.trim());

    // Drop trailing "8-Core Processor" / "Processor"
    let mut words: Vec<&str> = stripped.split_whitespace().collect();
    if words.last().is_some_and(|w| w.eq_ignore_ascii_case("processor")) {
        words.pop();
    }
    if words
        .last()
        .is_some_and(|w| w.to_ascii_lowercase().ends_with("-core"))
    {
        words.pop();
    }

    let out = words.join(" ");
    if out.is_empty() {
        "CPU".to_string()
    } else {
        out
    }
}

/// Shortens verbose DXGI / NVML GPU names into compact dashboard labels.
/// Examples:
/// - `"NVIDIA GeForce RTX 4060 Laptop GPU"` -> `"RTX 4060"`
/// - `"AMD Radeon(TM) 760M Graphics"` -> `"Radeon 760M"`
/// - `"Intel(R) Iris(R) Xe Graphics"` -> `"Intel Iris Xe"`
pub fn short_gpu_label(raw: &str) -> String {
    let mut s = raw
        .replace("(R)", "")
        .replace("(TM)", "")
        .replace("(tm)", "")
        .replace("®", "")
        .replace("™", "");

    for suffix in [" Laptop GPU", " Graphics", " GPU"] {
        if let Some(stripped) = s.trim_end().strip_suffix(suffix) {
            s = stripped.to_string();
        }
    }

    let trimmed = s.trim();
    let stripped = trimmed
        .strip_prefix("NVIDIA GeForce ")
        .or_else(|| trimmed.strip_prefix("NVIDIA "))
        .or_else(|| trimmed.strip_prefix("AMD "))
        .unwrap_or(trimmed);

    let out: String = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    if out.is_empty() {
        "GPU".to_string()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bios_prefix_and_revision() {
        assert_eq!(parse_bios_version("LYCN50WW"), ("LYCN".into(), Some(50)));
        assert_eq!(parse_bios_version("m3cn42ww"), ("M3CN".into(), Some(42)));
        assert_eq!(parse_bios_version("GKCN65WW"), ("GKCN".into(), Some(65)));
        assert_eq!(parse_bios_version("  "), ("".into(), None));
    }

    #[test]
    fn classifies_verified_supported_experimental_and_non_lenovo() {
        // Verified LOQ 15APH8
        assert_eq!(
            classify_machine("LENOVO", "LOQ 15APH8", "82XT", "LYCN50WW", true, true),
            (LenovoGeneration::Gen8Plus, SupportTier::Verified)
        );
        // Supported Legion Gen 8 prefix
        assert_eq!(
            classify_machine("LENOVO", "Legion Slim 5 16APH8", "82Y9", "M3CN42WW", true, true),
            (LenovoGeneration::Gen8Plus, SupportTier::SupportedPrefix)
        );
        // Supported Legion Gen 6 prefix
        assert_eq!(
            classify_machine("LENOVO", "Legion 5 15ACH6H", "82JU", "GKCN65WW", true, false),
            (LenovoGeneration::Gen6, SupportTier::SupportedPrefix)
        );
        // Supported regional model (GeekPro G5000 / R7000)
        assert_eq!(
            classify_machine("LENOVO", "GeekPro G5000 IRH8", "82XV", "LZCN36WW", true, true),
            (LenovoGeneration::Gen8Plus, SupportTier::SupportedPrefix)
        );
        // Unknown Lenovo model that still exposes LENOVO_GAMEZONE_DATA -> ExperimentalWmi (not blocked!)
        assert_eq!(
            classify_machine("LENOVO", "FutureBook 16X", "99ZZ", "ZZCN10WW", true, false),
            (LenovoGeneration::Gen7, SupportTier::ExperimentalWmi)
        );
        // Non-Lenovo PC without GameZone -> Unsupported
        assert_eq!(
            classify_machine("ASUS", "ROG Zephyrus G14", "GA402", "318", false, false),
            (LenovoGeneration::Unknown, SupportTier::Unsupported)
        );
    }

    #[test]
    fn selects_backends_from_live_capabilities() {
        let gen8 = detect_capabilities(
            true,
            true,
            true,
            FanTableEncoding::LevelIndices,
            true,
            true,
            true,
        );
        assert_eq!(gen8.sensors_backend, SensorsBackend::OtherMethodV3);
        assert_eq!(gen8.custom_mode_backend, CustomModeBackend::CapabilityV2);

        let gen6 = detect_capabilities(
            true,
            false,
            false,
            FanTableEncoding::RpmDiv100,
            true,
            true,
            true,
        );
        assert_eq!(gen6.sensors_backend, SensorsBackend::GameZoneV2);
        assert_eq!(gen6.custom_mode_backend, CustomModeBackend::FanTableOnly);

        let non_lenovo = detect_capabilities(
            false,
            false,
            false,
            FanTableEncoding::Unsupported,
            false,
            false,
            true,
        );
        assert_eq!(non_lenovo.sensors_backend, SensorsBackend::None);
        assert_eq!(non_lenovo.custom_mode_backend, CustomModeBackend::Unsupported);
    }

    #[test]
    fn shortens_amd_intel_nvidia_marketing_names() {
        assert_eq!(
            short_cpu_label("AMD Ryzen 5 7640HS w/ Radeon 760M Graphics"),
            "Ryzen 5 7640HS"
        );
        assert_eq!(
            short_cpu_label("13th Gen Intel(R) Core(TM) i7-13620H"),
            "Core i7-13620H"
        );
        assert_eq!(
            short_cpu_label("Intel(R) Core(TM) Ultra 9 275HX"),
            "Core Ultra 9 275HX"
        );
        assert_eq!(
            short_cpu_label("AMD Ryzen 7 7840HS 8-Core Processor"),
            "Ryzen 7 7840HS"
        );
        assert_eq!(
            short_gpu_label("NVIDIA GeForce RTX 4060 Laptop GPU"),
            "RTX 4060"
        );
        assert_eq!(
            short_gpu_label("AMD Radeon(TM) 760M Graphics"),
            "Radeon 760M"
        );
        assert_eq!(
            short_gpu_label("Intel(R) Iris(R) Xe Graphics"),
            "Intel Iris Xe"
        );
    }
}
