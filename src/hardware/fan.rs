use thiserror::Error;

use crate::hardware::gamezone::PowerMode;
use crate::hardware::wmi_client::{WmiClient, WmiError, WmiValue};

pub const CLASS_FAN_TABLE_DATA: &str = "LENOVO_FAN_TABLE_DATA";
pub const CLASS_FAN_METHOD: &str = "LENOVO_FAN_METHOD";

#[derive(Debug, Error)]
pub enum FanError {
    #[error("WMI error: {0}")]
    Wmi(#[from] WmiError),
    #[error("Fan curve validation failed: {0}")]
    Validation(String),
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

        for row in source {
            if row.fan_speeds.len() >= 10 {
                for i in 0..10 {
                    curve.rpm_points[i] = row.fan_speeds[i];
                }
                curve.min_rpm = row.min_rpm;
                curve.max_rpm = row.max_rpm.max(100);
                if row.rpm_step > 0 {
                    curve.rpm_step = row.rpm_step;
                }
            }
            if row.sensor_temps.len() >= 10 {
                let mut temps = [0u16; 10];
                temps.copy_from_slice(&row.sensor_temps[..10]);
                match (row.fan_id, row.sensor_id) {
                    (1, 4) => curve.cpu_temps = temps,
                    (2, 5) => curve.gpu_temps = temps,
                    (1, 1) => curve.ic_temps = temps,
                    _ => {}
                }
            }
        }
        curve
    }

    /// Snap a raw RPM value to the BIOS step (100 RPM) and clamp within hardware bounds.
    pub fn snap_rpm(&self, raw: u16) -> u16 {
        let step = self.rpm_step.max(100);
        let rounded = ((raw + step / 2) / step) * step;
        rounded.clamp(self.min_rpm, self.max_rpm)
    }

    /// Enforce safety invariants:
    /// 1. Every point within `[min_rpm..=max_rpm]`
    /// 2. Monotonically non-decreasing across steps 0..9
    /// 3. Thermal safety floor on high-temperature steps 8 and 9
    pub fn validate(&self) -> Result<(), FanError> {
        let safe_step8_floor = (self.max_rpm as f32 * 0.65) as u16;
        let safe_step9_floor = (self.max_rpm as f32 * 0.80) as u16;

        for (i, &rpm) in self.rpm_points.iter().enumerate() {
            if rpm < self.min_rpm || rpm > self.max_rpm {
                return Err(FanError::Validation(format!(
                    "Punctul {i} ({rpm} RPM) este în afara limitelor BIOS [{}..{}]",
                    self.min_rpm, self.max_rpm
                )));
            }
            if i > 0 && rpm < self.rpm_points[i - 1] {
                return Err(FanError::Validation(format!(
                    "Curba trebuie să fie crescătoare (punctul {i}: {rpm} < {})",
                    self.rpm_points[i - 1]
                )));
            }
        }
        if self.rpm_points[8] < safe_step8_floor {
            return Err(FanError::Validation(format!(
                "Protecție termică: treapta 9 (97°C) trebuie să fie cel puțin {safe_step8_floor} RPM"
            )));
        }
        if self.rpm_points[9] < safe_step9_floor {
            return Err(FanError::Validation(format!(
                "Protecție termică: treapta 10 (100°C) trebuie să fie cel puțin {safe_step9_floor} RPM"
            )));
        }
        Ok(())
    }

    /// Enforce monotonicity and thermal safety automatically while user drags point `changed_idx`.
    pub fn sanitize_after_drag(&mut self, changed_idx: usize) {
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
        let safe8 = self.snap_rpm((self.max_rpm as f32 * 0.65) as u16);
        let safe9 = self.snap_rpm((self.max_rpm as f32 * 0.80) as u16);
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

    /// Encode the Lenovo WMI `Fan_Set_Table` 64-byte payload for Gen 8 EC 0x8227 (`LOQ 15APH8` / `LYCN`):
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

pub fn apply_fan_curve(
    wmi: &WmiClient,
    curve: &FanCurve,
    bios_ladder: &[u16; 10],
) -> Result<(), FanError> {
    curve.validate()?;
    let path = wmi.first_instance_path(CLASS_FAN_METHOD)?;
    let payload = curve.to_wmi_bytes_levels(bios_ladder);
    wmi.exec_method(
        CLASS_FAN_METHOD,
        &path,
        "Fan_Set_Table",
        &[("FanTable", WmiValue::U8Array(payload))],
    )?;
    Ok(())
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
}
