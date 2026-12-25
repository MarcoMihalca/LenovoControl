use thiserror::Error;

use crate::hardware::gamezone::PowerMode;
use crate::hardware::wmi_client::{WmiClient, WmiError, WmiValue};
use crate::i18n::{is_ro, tr};

pub const CLASS_FAN_TABLE_DATA: &str = "LENOVO_FAN_TABLE_DATA";
pub const CLASS_FAN_METHOD: &str = "LENOVO_FAN_METHOD";

#[derive(Debug, Error)]
pub enum FanError {
    #[error("WMI error: {0}")]
    Wmi(#[from] WmiError),
    #[error("Fan curve validation failed: {0}")]
    Validation(String),
}

/// Encoding expected by `LENOVO_FAN_METHOD::Fan_Set_Table` on this laptop generation:
/// - `LevelIndices`: Gen 8+ ECs (`LOQ`, `Legion Gen 8/9/10`) expect 1-based level indices `1..=10`.
/// - `RpmDiv100`: Gen 6/7 ECs (`Legion 5/7 Gen 6/7`, `IdeaPad Gaming 3`) expect `RPM / 100` (e.g. `14..=52`).
/// - `Unsupported`: BIOS exposes no `LENOVO_FAN_TABLE_DATA` rows; writing is refused for safety.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FanTableEncoding {
    LevelIndices,
    RpmDiv100,
    #[default]
    Unsupported,
}

/// Detects the safe `Fan_Set_Table` byte encoding from live `LENOVO_FAN_TABLE_DATA` rows.
/// Requires BOTH the expected `(fan_id, sensor_id)` schema AND matching firmware speed units
/// so mismatched/unknown fan tables are safely refused rather than misencoded.
pub fn detect_fan_encoding(rows: &[FanTableRow]) -> FanTableEncoding {
    let valid_rows: Vec<&FanTableRow> = rows.iter().filter(|r| r.fan_speeds.len() >= 10).collect();
    if valid_rows.is_empty() {
        return FanTableEncoding::Unsupported;
    }

    // Gen 8+ schema: sensor IDs 4 (CPU) / 5 (GPU) with full-RPM ladder values (> 100..=10_000 RPM)
    let gen8_rows: Vec<&&FanTableRow> = valid_rows
        .iter()
        .filter(|r| (r.fan_id == 1 && r.sensor_id == 4) || (r.fan_id == 2 && r.sensor_id == 5))
        .collect();
    if !gen8_rows.is_empty() {
        let all_full_rpm_ladder = gen8_rows.iter().all(|r| {
            let max_v = r.fan_speeds.iter().copied().max().unwrap_or(0);
            let monotonic = r.fan_speeds.windows(2).all(|w| w[1] >= w[0]);
            max_v > 100 && max_v <= 10_000 && monotonic
        });
        return if all_full_rpm_ladder {
            FanTableEncoding::LevelIndices
        } else {
            FanTableEncoding::Unsupported
        };
    }

    // Gen 6/7 schema: sensor IDs 0 (CPU) / 1 (GPU) / 3 (IC) with RPM/100 entries (1..=100)
    let gen67_rows: Vec<&&FanTableRow> = valid_rows
        .iter()
        .filter(|r| {
            (r.fan_id == 1 && r.sensor_id == 0)
                || (r.fan_id == 2 && r.sensor_id == 1)
                || (r.fan_id == 1 && r.sensor_id == 3)
        })
        .collect();
    if !gen67_rows.is_empty() {
        let all_rpm_div100 = gen67_rows.iter().all(|r| {
            let max_v = r.fan_speeds.iter().copied().max().unwrap_or(0);
            let monotonic = r.fan_speeds.windows(2).all(|w| w[1] >= w[0]);
            (10..=100).contains(&max_v) && monotonic
        });
        return if all_rpm_div100 {
            FanTableEncoding::RpmDiv100
        } else {
            FanTableEncoding::Unsupported
        };
    }

    // Unknown fan-table schema: refuse blind writes rather than guessing level vs RPM/100 encoding
    FanTableEncoding::Unsupported
}

/// Resolves the BIOS Custom mode code (`255` or `224`) and safe `FanTableEncoding` from
/// `LENOVO_FAN_TABLE_DATA` rows. Refuses custom fan-table writes (`Unsupported`) unless the
/// BIOS explicitly advertises mode `255` or `224`.
pub fn resolve_custom_fan_config(rows: &[FanTableRow]) -> (u32, FanTableEncoding) {
    let has_255 = rows.iter().any(|t| t.mode == 255);
    let has_224 = rows.iter().any(|t| t.mode == 224);
    if has_255 {
        (255, detect_fan_encoding(rows))
    } else if has_224 {
        (224, detect_fan_encoding(rows))
    } else {
        (255, FanTableEncoding::Unsupported)
    }
}

#[derive(Debug, Clone)]
pub struct FanTableRow {
    pub mode: u16,
    pub fan_id: u16,
    pub sensor_id: u32,
    pub min_rpm: u16,
    pub max_rpm: u16,
    pub rpm_step: u16,
    pub design_max_speed_num: u8,
    pub start_only_upward: u8,
    pub end_only_upward: u8,
    pub fan_speeds: Vec<u16>,
    pub sensor_temps: Vec<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FanCurve {
    /// Target RPM values across the 10 BIOS fan curve steps (e.g. 0..=5200).
    pub rpm_points: [u16; 10],
    /// Reference BIOS temperature thresholds for CPU (Sensor 4), GPU (Sensor 5), IC (Sensor 1).
    pub cpu_temps: [u16; 10],
    pub gpu_temps: [u16; 10],
    pub ic_temps: [u16; 10],
    pub min_rpm: u16,
    pub max_rpm: u16,
    pub rpm_step: u16,
}

impl Default for FanCurve {
    fn default() -> Self {
        // Real defaults read from Lenovo LOQ 15APH8 BIOS LYCN50WW (Mode=255)
        Self {
            rpm_points: [1400, 1700, 1900, 2500, 2700, 2900, 3100, 3500, 4500, 5200],
            cpu_temps: [60, 70, 73, 77, 79, 82, 85, 92, 97, 100],
            gpu_temps: [48, 60, 66, 70, 74, 77, 81, 85, 89, 100],
            ic_temps: [42, 63, 74, 76, 78, 80, 90, 95, 105, 120],
            min_rpm: 0,
            max_rpm: 5200,
            rpm_step: 100,
        }
    }
}

impl FanCurve {
    /// Returns the BIOS default curve for a given `PowerMode` (with LOQ 15APH8 fallbacks if WMI rows are absent).
    pub fn default_for_mode(mode: PowerMode) -> Self {
        match mode {
            PowerMode::Quiet => Self {
                rpm_points: [0, 1400, 1700, 1900, 2200, 2500, 2900, 3500, 4300, 5200],
                cpu_temps: [70, 74, 78, 82, 86, 89, 92, 95, 99, 100],
                gpu_temps: [48, 55, 58, 60, 78, 80, 83, 85, 87, 100],
                ic_temps: [42, 63, 65, 68, 76, 77, 87, 97, 105, 120],
                ..Self::default()
            },
            PowerMode::Balanced => Self {
                rpm_points: [0, 1400, 1900, 2200, 2500, 2900, 3500, 4300, 5000, 5200],
                cpu_temps: [70, 73, 77, 80, 84, 84, 92, 95, 99, 100],
                gpu_temps: [48, 55, 60, 65, 77, 82, 87, 87, 87, 100],
                ic_temps: [42, 63, 72, 78, 85, 91, 95, 100, 105, 120],
                ..Self::default()
            },
            PowerMode::Performance => Self {
                rpm_points: [1700, 1900, 2200, 2500, 2700, 2900, 3100, 3500, 4500, 5200],
                cpu_temps: [60, 64, 68, 72, 76, 80, 84, 93, 99, 100],
                gpu_temps: [56, 58, 60, 65, 70, 74, 77, 79, 89, 100],
                ic_temps: [42, 63, 72, 74, 76, 78, 80, 90, 105, 120],
                ..Self::default()
            },
            PowerMode::Custom => Self::default(),
        }
    }

    pub fn for_power_mode(rows: &[FanTableRow], mode: PowerMode, custom_code: u32) -> Self {
        let code = match mode {
            PowerMode::Quiet => 1u16,
            PowerMode::Balanced => 2u16,
            PowerMode::Performance => 3u16,
            PowerMode::Custom => custom_code as u16,
        };
        let mode_rows: Vec<&FanTableRow> = rows.iter().filter(|r| r.mode == code).collect();
        if mode_rows.is_empty() {
            return Self::default_for_mode(mode);
        }
        Self::from_bios_rows(rows, code)
    }

    pub fn from_bios_rows(rows: &[FanTableRow], preferred_mode: u16) -> Self {
        let mut curve = Self::default();
        let mode_rows: Vec<&FanTableRow> = rows
            .iter()
            .filter(|r| r.mode == preferred_mode)
            .collect();
        let source = if mode_rows.is_empty() {
            rows.iter().filter(|r| r.mode == 255 || r.mode == 224).collect::<Vec<_>>()
        } else {
            mode_rows
        };

        // Choose the primary fan row (1,4)/(1,0) over secondary (2,5)/(2,1), skipping all-zero rows
        // so unused/IC rows never trigger bogus 100x scaling or overwrite the RPM ladder.
        let speed_row = source
            .iter()
            .copied()
            .filter(|r| {
                r.fan_speeds.len() >= 10
                    && r.fan_speeds.iter().copied().max().unwrap_or(0) > 0
            })
            .min_by_key(|r| match (r.fan_id, r.sensor_id) {
                (1, 4) | (1, 0) => 0u8,
                (2, 5) | (2, 1) => 1u8,
                _ => 2u8,
            });

        if let Some(row) = speed_row {
            let max_speed = row.fan_speeds.iter().copied().max().unwrap_or(0);
            // Gen 6/7 BIOSes sometimes store speeds in RPM/100 (e.g. 14..48); require non-zero
            // max speed <= 100 AND matching max_rpm <= 100 (when non-zero) before multiplying by 100.
            let scale: u16 = if max_speed > 0
                && max_speed <= 100
                && (row.max_rpm == 0 || row.max_rpm <= 100)
            {
                100
            } else {
                1
            };
            for i in 0..10 {
                curve.rpm_points[i] = row.fan_speeds[i].saturating_mul(scale);
            }
            curve.min_rpm = row.min_rpm.saturating_mul(scale);
            let scaled_max = row.max_rpm.saturating_mul(scale);
            let data_max = curve.rpm_points.iter().copied().max().unwrap_or(100);
            curve.max_rpm = scaled_max.max(data_max).max(curve.min_rpm).max(100);
            if row.rpm_step > 0 {
                curve.rpm_step = row.rpm_step.saturating_mul(scale).max(100);
            }
        }

        for row in source {
            if row.sensor_temps.len() >= 10 {
                let mut temps = [0u16; 10];
                temps.copy_from_slice(&row.sensor_temps[..10]);
                match (row.fan_id, row.sensor_id) {
                    // Gen 8+ (1,4) / Gen 6-7 (1,0) = CPU
                    (1, 4) | (1, 0) => curve.cpu_temps = temps,
                    // Gen 8+ (2,5) / Gen 6-7 (2,1) = GPU
                    (2, 5) | (2, 1) => curve.gpu_temps = temps,
                    // Gen 8+ (1,1) / Gen 6-7 (1,3) = IC
                    (1, 1) | (1, 3) => curve.ic_temps = temps,
                    _ => {}
                }
            }
        }
        curve
    }

    fn bounds_u32(&self) -> (u32, u32) {
        let lo = self.min_rpm as u32;
        let hi = (self.max_rpm as u32).max(lo);
        (lo, hi)
    }

    fn thermal_safety_floors(&self) -> (u16, u16) {
        let (_, hi) = self.bounds_u32();
        let floor8 = ((hi * 65) / 100) as u16;
        let floor9 = ((hi * 80) / 100) as u16;
        (floor8, floor9)
    }

    /// Snap a raw RPM value to the nearest BIOS step (e.g. 100 RPM) and clamp within hardware bounds.
    pub fn snap_rpm(&self, raw: u16) -> u16 {
        let (lo, hi) = self.bounds_u32();
        let step = self.rpm_step.max(100) as u32;
        let rounded = ((raw as u32 + step / 2) / step) * step;
        rounded.clamp(lo, hi) as u16
    }

    /// Snap a raw RPM floor **up** to the next BIOS step so safety floors never round below `validate()`.
    pub fn snap_rpm_ceil(&self, raw: u16) -> u16 {
        let (lo, hi) = self.bounds_u32();
        let step = self.rpm_step.max(100) as u32;
        let rounded = (raw as u32).div_ceil(step) * step;
        rounded.clamp(lo, hi) as u16
    }

    /// Enforce safety invariants:
    /// 1. Every point within `[min_rpm..=max_rpm]`
    /// 2. Monotonically non-decreasing across steps 0..9
    /// 3. Thermal safety floor on high-temperature steps 8 and 9
    pub fn validate(&self) -> Result<(), FanError> {
        if self.max_rpm < self.min_rpm {
            return Err(FanError::Validation(if is_ro() {
                format!(
                    "Limite BIOS invalide: min {} > max {}",
                    self.min_rpm, self.max_rpm
                )
            } else {
                format!(
                    "Invalid BIOS bounds: min {} > max {}",
                    self.min_rpm, self.max_rpm
                )
            }));
        }
        let (safe_step8_floor, safe_step9_floor) = self.thermal_safety_floors();

        for (i, &rpm) in self.rpm_points.iter().enumerate() {
            let point_num = i + 1;
            if rpm < self.min_rpm || rpm > self.max_rpm {
                return Err(FanError::Validation(if is_ro() {
                    format!(
                        "Punctul {point_num} ({rpm} RPM) este în afara limitelor BIOS [{}..{}]",
                        self.min_rpm, self.max_rpm
                    )
                } else {
                    format!(
                        "Point {point_num} ({rpm} RPM) is outside BIOS bounds [{}..{}]",
                        self.min_rpm, self.max_rpm
                    )
                }));
            }
            if i > 0 && rpm < self.rpm_points[i - 1] {
                return Err(FanError::Validation(if is_ro() {
                    format!(
                        "Curba trebuie să fie crescătoare (punctul {point_num}: {rpm} < {})",
                        self.rpm_points[i - 1]
                    )
                } else {
                    format!(
                        "Fan curve must be monotonic (point {point_num}: {rpm} < {})",
                        self.rpm_points[i - 1]
                    )
                }));
            }
        }
        if self.rpm_points[8] < safe_step8_floor {
            return Err(FanError::Validation(if is_ro() {
                format!(
                    "Protecție termică: treapta 9 ({}°C) trebuie să fie cel puțin {safe_step8_floor} RPM",
                    self.cpu_temps[8]
                )
            } else {
                format!(
                    "Thermal safety: step 9 ({}°C) must be at least {safe_step8_floor} RPM",
                    self.cpu_temps[8]
                )
            }));
        }
        if self.rpm_points[9] < safe_step9_floor {
            return Err(FanError::Validation(if is_ro() {
                format!(
                    "Protecție termică: treapta 10 ({}°C) trebuie să fie cel puțin {safe_step9_floor} RPM",
                    self.cpu_temps[9]
                )
            } else {
                format!(
                    "Thermal safety: step 10 ({}°C) must be at least {safe_step9_floor} RPM",
                    self.cpu_temps[9]
                )
            }));
        }
        Ok(())
    }

    fn enforce_thermal_floors(&mut self) {
        let (floor8, floor9) = self.thermal_safety_floors();
        let safe8 = self.snap_rpm_ceil(floor8);
        let safe9 = self.snap_rpm_ceil(floor9);
        if self.rpm_points[8] < safe8 {
            self.rpm_points[8] = safe8;
        }
        if self.rpm_points[9] < safe9 {
            self.rpm_points[9] = safe9;
        }
        if self.rpm_points[9] < self.rpm_points[8] {
            self.rpm_points[9] = self.rpm_points[8];
        }
    }

    /// Sanitizes all 10 points (bounds, monotonicity `0..10`, and thermal safety floors).
    /// Safe to call after loading presets or external config curves on any max-RPM laptop.
    pub fn sanitize_all(&mut self) {
        if self.max_rpm < self.min_rpm {
            self.max_rpm = self.min_rpm;
        }
        for i in 0..self.rpm_points.len() {
            self.rpm_points[i] = self.snap_rpm(self.rpm_points[i]);
            if i > 0 && self.rpm_points[i] < self.rpm_points[i - 1] {
                self.rpm_points[i] = self.rpm_points[i - 1];
            }
        }
        self.enforce_thermal_floors();
    }

    /// Enforce monotonicity and thermal safety automatically while user drags point `changed_idx`.
    pub fn sanitize_after_drag(&mut self, changed_idx: usize) {
        if self.max_rpm < self.min_rpm {
            self.max_rpm = self.min_rpm;
        }
        if changed_idx >= self.rpm_points.len() {
            self.sanitize_all();
            return;
        }
        self.rpm_points[changed_idx] = self.snap_rpm(self.rpm_points[changed_idx]);
        let val = self.rpm_points[changed_idx];
        for rpm in self.rpm_points.iter_mut().take(changed_idx) {
            if *rpm > val {
                *rpm = val;
            }
        }
        for rpm in self.rpm_points.iter_mut().skip(changed_idx + 1) {
            if *rpm < val {
                *rpm = val;
            }
        }
        self.enforce_thermal_floors();
    }

    /// Encode the Lenovo WMI `Fan_Set_Table` 64-byte payload for Gen 8+ EC (`LOQ` / `Legion Gen 8+`):
    /// - Byte 0: `FSTM` = 1 (enable custom table)
    /// - Byte 1: `FSID` = 0 (all fans / table selector)
    /// - Bytes 2..5: `FSTL` (u32 LE = 0)
    /// - Bytes 6..25: 10 x `u16 LE` 1-based fan **level indices** (`1..=10`) mapped to the BIOS Custom RPM ladder
    ///   (matches `LenovoLegionToolkit` `FanTable([1..10])` & `LenovoLegionLinux` `FAN_SPEED_UNIT_LEVEL`)
    /// - Bytes 26..63: zero-padded to 64 bytes as expected by Lenovo Gen 8 ACPI firmware
    pub fn to_wmi_bytes_levels(&self, bios_ladder: &[u16; 10]) -> Vec<u8> {
        let mut buf = Vec::with_capacity(64);
        buf.push(1u8); // FSTM
        buf.push(0u8); // FSID
        buf.extend_from_slice(&0u32.to_le_bytes()); // FSTL
        for &rpm in &self.rpm_points {
            let level = nearest_level_index(rpm, bios_ladder);
            buf.extend_from_slice(&level.to_le_bytes());
        }
        buf.resize(64, 0);
        buf
    }

    /// Encode the Lenovo WMI `Fan_Set_Table` 64-byte payload for Gen 6/7 ECs expecting `RPM / 100`.
    pub fn to_wmi_bytes_rpm_div100(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(64);
        buf.push(1u8); // FSTM
        buf.push(0u8); // FSID
        buf.extend_from_slice(&0u32.to_le_bytes()); // FSTL
        for &rpm in &self.rpm_points {
            let scaled = rpm / 100;
            buf.extend_from_slice(&scaled.to_le_bytes());
        }
        buf.resize(64, 0);
        buf
    }

    /// Encodes the curve using the laptop's detected `FanTableEncoding`, refusing unsupported ECs.
    pub fn to_wmi_bytes(
        &self,
        encoding: FanTableEncoding,
        bios_ladder: &[u16; 10],
    ) -> Result<Vec<u8>, FanError> {
        match encoding {
            FanTableEncoding::LevelIndices => Ok(self.to_wmi_bytes_levels(bios_ladder)),
            FanTableEncoding::RpmDiv100 => Ok(self.to_wmi_bytes_rpm_div100()),
            FanTableEncoding::Unsupported => Err(FanError::Validation(
                tr(
                    "BIOS does not expose supported fan tables (LENOVO_FAN_TABLE_DATA missing or unsupported).",
                    "BIOS-ul nu expune tabelele de ventilatoare (LENOVO_FAN_TABLE_DATA lipsă sau nesuportată).",
                )
                .to_string(),
            )),
        }
    }
}

/// Maps a target RPM to the closest 1-based BIOS fan ladder level (`1..=10`).
pub fn nearest_level_index(rpm: u16, ladder: &[u16; 10]) -> u16 {
    let mut best_idx = 0usize;
    let mut best_diff = u16::MAX;
    for (i, &step_rpm) in ladder.iter().enumerate() {
        let diff = rpm.abs_diff(step_rpm);
        if diff < best_diff {
            best_diff = diff;
            best_idx = i;
        }
    }
    (best_idx + 1) as u16
}

pub fn read_fan_table_data(wmi: &WmiClient) -> Result<Vec<FanTableRow>, WmiError> {
    let rows = wmi.query_class(CLASS_FAN_TABLE_DATA)?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        out.push(FanTableRow {
            mode: r.get_u16("Mode").unwrap_or(0),
            fan_id: r.get_u16("Fan_Id").unwrap_or(0),
            sensor_id: r.get_u32("Sensor_ID").unwrap_or(0),
            min_rpm: r.get_u16("CurrentFanMinSpeed").unwrap_or(0),
            max_rpm: r.get_u16("CurrentFanMaxSpeed").unwrap_or(5200),
            rpm_step: r.get_u16("FanSpeedStep").unwrap_or(100),
            design_max_speed_num: r.get_u8("DesignMaxFanSpeedNumber").unwrap_or(10),
            start_only_upward: r.get_u8("StartOnlyUpwardAdjustNumber").unwrap_or(0),
            end_only_upward: r.get_u8("EndOnlyUpwardAdjustNumber").unwrap_or(0),
            fan_speeds: r.get_u16_vec("FanTable_Data").unwrap_or_default(),
            sensor_temps: r.get_u16_vec("SensorTable_Data").unwrap_or_default(),
        });
    }
    Ok(out)
}

pub fn get_current_fan_table(
    wmi: &WmiClient,
    fan_id: u8,
    sensor_id: u8,
) -> Result<(Vec<u32>, Vec<u32>), WmiError> {
    let path = wmi.first_instance_path(CLASS_FAN_METHOD)?;
    let out = wmi.exec_method(
        CLASS_FAN_METHOD,
        &path,
        "Fan_Get_Table",
        &[
            ("FanID", WmiValue::U8(fan_id)),
            ("SensorID", WmiValue::U8(sensor_id)),
        ],
    )?;
    let fans = out.get_u32_vec("FanTable").unwrap_or_default();
    let sensors = out.get_u32_vec("SensorTable").unwrap_or_default();
    Ok((fans, sensors))
}

pub fn apply_fan_curve_with_encoding(
    wmi: &WmiClient,
    curve: &FanCurve,
    bios_ladder: &[u16; 10],
    encoding: FanTableEncoding,
) -> Result<(), FanError> {
    curve.validate()?;
    let payload = curve.to_wmi_bytes(encoding, bios_ladder)?;
    let path = wmi.first_instance_path(CLASS_FAN_METHOD)?;
    wmi.exec_method(
        CLASS_FAN_METHOD,
        &path,
        "Fan_Set_Table",
        &[("FanTable", WmiValue::U8Array(payload))],
    )?;
    Ok(())
}

pub fn apply_fan_curve(
    wmi: &WmiClient,
    curve: &FanCurve,
    bios_ladder: &[u16; 10],
) -> Result<(), FanError> {
    apply_fan_curve_with_encoding(wmi, curve, bios_ladder, FanTableEncoding::LevelIndices)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_curve_validates_and_serializes() {
        let curve = FanCurve::default();
        assert!(curve.validate().is_ok());
        let bytes = curve.to_wmi_bytes_levels(&curve.rpm_points);
        assert_eq!(bytes.len(), 64);
        assert_eq!(bytes[0], 1); // FSTM
        assert_eq!(bytes[1], 0); // FSID
        // Default BIOS ladder maps 1-to-1 to levels 1..=10
        assert_eq!(u16::from_le_bytes([bytes[6], bytes[7]]), 1);
        assert_eq!(u16::from_le_bytes([bytes[24], bytes[25]]), 10);
    }

    #[test]
    fn rejects_non_monotonic_and_unsafe_high_temp_curves() {
        let mut curve = FanCurve::default();
        curve.rpm_points[3] = 1000;
        assert!(curve.validate().is_err());

        let unsafe_curve = FanCurve {
            rpm_points: [0, 0, 0, 0, 0, 0, 0, 0, 1000, 1500],
            ..Default::default()
        };
        assert!(unsafe_curve.validate().is_err());
    }

    #[test]
    fn sanitize_after_drag_keeps_curve_safe_and_monotonic() {
        let mut curve = FanCurve::default();
        curve.rpm_points[4] = 4035;
        curve.sanitize_after_drag(4);
        assert_eq!(curve.rpm_points[4], 4000);
        assert!(curve.validate().is_ok());
    }

    #[test]
    fn selects_distinct_bios_curves_per_power_mode() {
        let quiet_row = FanTableRow {
            mode: 1,
            fan_id: 1,
            sensor_id: 4,
            min_rpm: 0,
            max_rpm: 5200,
            rpm_step: 100,
            design_max_speed_num: 10,
            start_only_upward: 0,
            end_only_upward: 0,
            fan_speeds: vec![0, 1400, 1700, 1900, 2200, 2500, 2900, 3500, 4300, 5200],
            sensor_temps: vec![70, 74, 78, 82, 86, 89, 92, 95, 99, 100],
        };
        let balanced_row = FanTableRow {
            mode: 2,
            fan_speeds: vec![0, 1400, 1900, 2200, 2500, 2900, 3500, 4300, 5000, 5200],
            sensor_temps: vec![70, 73, 77, 80, 84, 84, 92, 95, 99, 100],
            ..quiet_row.clone()
        };
        let rows = vec![quiet_row, balanced_row];
        let q = FanCurve::for_power_mode(&rows, PowerMode::Quiet, 255);
        let b = FanCurve::for_power_mode(&rows, PowerMode::Balanced, 255);
        assert_ne!(q.rpm_points, b.rpm_points);
        assert_eq!(q.rpm_points[2], 1700);
        assert_eq!(b.rpm_points[2], 1900);
        assert_eq!(q.rpm_points[8], 4300);
        assert_eq!(b.rpm_points[8], 5000);
    }

    #[test]
    fn sanitize_passes_validate_across_common_max_rpms() {
        for max_rpm in [4400u16, 4800, 4900, 5100, 5200, 5400, 6000] {
            let mut curve = FanCurve {
                rpm_points: [0; 10],
                min_rpm: 0,
                max_rpm,
                rpm_step: 100,
                ..Default::default()
            };
            curve.sanitize_after_drag(8);
            curve.sanitize_after_drag(9);
            assert!(
                curve.validate().is_ok(),
                "max_rpm={max_rpm} failed validate after drag: {:?}",
                curve.validate()
            );
        }
    }

    #[test]
    fn sanitize_handles_inverted_bounds_oob_index_and_non_monotonic_presets() {
        let mut inverted = FanCurve {
            rpm_points: [3000, 1000, 2500, 500, 4000, 2000, 3500, 1000, 500, 100],
            min_rpm: 5000,
            max_rpm: 2000,
            rpm_step: 100,
            ..Default::default()
        };
        inverted.sanitize_after_drag(99);
        assert!(inverted.max_rpm >= inverted.min_rpm);
        assert!(inverted.validate().is_ok());

        let mut scrambled = FanCurve {
            rpm_points: [3000, 1000, 2500, 500, 4000, 2000, 3500, 1000, 500, 100],
            min_rpm: 0,
            max_rpm: 5200,
            rpm_step: 100,
            ..Default::default()
        };
        scrambled.sanitize_all();
        assert!(scrambled.validate().is_ok());
        assert!(scrambled.rpm_points.windows(2).all(|w| w[0] <= w[1]));
    }

    #[test]
    fn parses_gen6_gen7_and_gen8_sensor_ids_and_detects_encoding() {
        assert_eq!(detect_fan_encoding(&[]), FanTableEncoding::Unsupported);

        let gen6_rows = vec![
            FanTableRow {
                mode: 255,
                fan_id: 1,
                sensor_id: 0,
                min_rpm: 0,
                max_rpm: 48,
                rpm_step: 1,
                design_max_speed_num: 10,
                start_only_upward: 0,
                end_only_upward: 0,
                fan_speeds: vec![16, 18, 20, 24, 28, 32, 36, 40, 44, 48],
                sensor_temps: vec![55, 62, 68, 72, 76, 80, 84, 88, 93, 98],
            },
            FanTableRow {
                mode: 255,
                fan_id: 2,
                sensor_id: 1,
                min_rpm: 0,
                max_rpm: 48,
                rpm_step: 1,
                design_max_speed_num: 10,
                start_only_upward: 0,
                end_only_upward: 0,
                fan_speeds: vec![16, 18, 20, 24, 28, 32, 36, 40, 44, 48],
                sensor_temps: vec![45, 52, 58, 64, 68, 72, 76, 80, 85, 92],
            },
            FanTableRow {
                mode: 255,
                fan_id: 1,
                sensor_id: 3,
                min_rpm: 0,
                max_rpm: 48,
                rpm_step: 1,
                design_max_speed_num: 10,
                start_only_upward: 0,
                end_only_upward: 0,
                fan_speeds: vec![16, 18, 20, 24, 28, 32, 36, 40, 44, 48],
                sensor_temps: vec![40, 50, 58, 64, 70, 75, 80, 86, 95, 110],
            },
        ];
        assert_eq!(detect_fan_encoding(&gen6_rows), FanTableEncoding::RpmDiv100);
        let c6 = FanCurve::from_bios_rows(&gen6_rows, 255);
        assert_eq!(c6.max_rpm, 4800);
        assert_eq!(c6.rpm_points[0], 1600);
        assert_eq!(c6.cpu_temps[0], 55);
        assert_eq!(c6.gpu_temps[0], 45);
        assert_eq!(c6.ic_temps[0], 40);
        let b6 = c6
            .to_wmi_bytes(FanTableEncoding::RpmDiv100, &c6.rpm_points)
            .expect("encode gen6");
        // Payload layout: 6-byte header (FSTM:u8, FSID:u8, FSTL:u32) + 10 x u16 points (offsets 6..26)
        assert_eq!(u16::from_le_bytes([b6[6], b6[7]]), 16);
        assert_eq!(u16::from_le_bytes([b6[24], b6[25]]), 48);

        let gen8_rows = vec![FanTableRow {
            mode: 255,
            fan_id: 1,
            sensor_id: 4,
            min_rpm: 0,
            max_rpm: 5200,
            rpm_step: 100,
            design_max_speed_num: 10,
            start_only_upward: 0,
            end_only_upward: 0,
            fan_speeds: vec![1400, 1700, 1900, 2500, 2700, 2900, 3100, 3500, 4500, 5200],
            sensor_temps: vec![60, 70, 73, 77, 79, 82, 85, 92, 97, 100],
        }];
        assert_eq!(detect_fan_encoding(&gen8_rows), FanTableEncoding::LevelIndices);

        // Unrecognized sensor schema or mismatched speed units must be rejected instead of guessing
        let unknown_rows = vec![FanTableRow {
            mode: 255,
            fan_id: 9,
            sensor_id: 99,
            min_rpm: 0,
            max_rpm: 5000,
            rpm_step: 100,
            design_max_speed_num: 10,
            start_only_upward: 0,
            end_only_upward: 0,
            fan_speeds: vec![1200, 1500, 1800, 2100, 2400, 2700, 3000, 3500, 4200, 5000],
            sensor_temps: vec![55, 60, 65, 70, 75, 80, 85, 90, 95, 100],
        }];
        assert_eq!(detect_fan_encoding(&unknown_rows), FanTableEncoding::Unsupported);

        let mismatched_gen8_units = vec![FanTableRow {
            mode: 255,
            fan_id: 1,
            sensor_id: 4,
            min_rpm: 0,
            max_rpm: 100,
            rpm_step: 10,
            design_max_speed_num: 10,
            start_only_upward: 0,
            end_only_upward: 0,
            fan_speeds: vec![10, 20, 30, 40, 50, 60, 70, 80, 90, 100],
            sensor_temps: vec![55, 60, 65, 70, 75, 80, 85, 90, 95, 100],
        }];
        assert_eq!(
            detect_fan_encoding(&mismatched_gen8_units),
            FanTableEncoding::Unsupported
        );
        assert!(c6
            .to_wmi_bytes(FanTableEncoding::Unsupported, &c6.rpm_points)
            .is_err());
    }

    #[test]
    fn from_bios_rows_skips_zero_rows_prefers_primary_and_guards_scale() {
        let primary = FanTableRow {
            mode: 255,
            fan_id: 1,
            sensor_id: 4,
            min_rpm: 0,
            max_rpm: 5200,
            rpm_step: 100,
            design_max_speed_num: 10,
            start_only_upward: 0,
            end_only_upward: 0,
            fan_speeds: vec![1400, 1700, 1900, 2200, 2600, 2900, 3200, 3600, 4400, 5200],
            sensor_temps: vec![60, 68, 72, 76, 80, 84, 88, 92, 97, 100],
        };
        let secondary = FanTableRow {
            fan_id: 2,
            sensor_id: 5,
            fan_speeds: vec![1500, 1800, 2000, 2300, 2700, 3000, 3300, 3700, 4500, 5000],
            sensor_temps: vec![50, 55, 60, 65, 70, 75, 80, 85, 90, 95],
            ..primary.clone()
        };
        let all_zero_ic = FanTableRow {
            fan_id: 1,
            sensor_id: 1,
            max_rpm: 5200,
            fan_speeds: vec![0; 10],
            sensor_temps: vec![40, 50, 60, 65, 70, 75, 80, 85, 90, 100],
            ..primary.clone()
        };
        // Even with secondary and all-zero IC rows after primary, primary CPU row wins cleanly
        let curve = FanCurve::from_bios_rows(&[all_zero_ic.clone(), secondary, primary.clone()], 255);
        assert_eq!(curve.rpm_points[0], 1400);
        assert_eq!(curve.rpm_points[9], 5200);
        assert_eq!(curve.max_rpm, 5200);
        assert_eq!(curve.rpm_step, 100);

        // Low speed values with max_rpm > 100 must NOT trigger bogus 100x scaling
        let odd_low = FanTableRow {
            max_rpm: 5200,
            rpm_step: 100,
            fan_speeds: vec![10, 20, 30, 40, 50, 60, 70, 80, 90, 100],
            ..primary.clone()
        };
        let odd_curve = FanCurve::from_bios_rows(&[odd_low], 255);
        assert_eq!(odd_curve.rpm_points[0], 10);
        assert_eq!(odd_curve.rpm_step, 100);

        // resolve_custom_fan_config refuses BIOSes without mode 255 or 224
        let balanced_only = FanTableRow { mode: 2, ..primary.clone() };
        assert_eq!(
            resolve_custom_fan_config(&[balanced_only]),
            (255, FanTableEncoding::Unsupported)
        );
        let custom_224 = FanTableRow { mode: 224, ..primary.clone() };
        assert_eq!(
            resolve_custom_fan_config(&[custom_224]),
            (224, FanTableEncoding::LevelIndices)
        );
        assert_eq!(
            resolve_custom_fan_config(&[primary]),
            (255, FanTableEncoding::LevelIndices)
        );
    }

    #[test]
    fn validation_error_uses_one_based_point_numbers() {
        let mut curve = FanCurve::default();
        curve.rpm_points[3] = 1000;
        let msg = curve.validate().unwrap_err().to_string();
        assert!(
            msg.contains("point 4") || msg.contains("punctul 4"),
            "expected 1-based point 4 in '{msg}'"
        );
    }
}
