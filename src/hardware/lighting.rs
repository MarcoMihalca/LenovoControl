use crate::hardware::wmi_client::{WmiClient, WmiError, WmiValue};

pub const CLASS_LIGHTING_DATA: &str = "LENOVO_LIGHTING_DATA";
pub const CLASS_LIGHTING_METHOD: &str = "LENOVO_LIGHTING_METHOD";

#[derive(Debug, Clone)]
pub struct LightingZone {
    pub id: u8,
    pub name: String,
    pub lighting_type: u8,
    pub control_interface: u8,
    pub max_brightness: u8,
    pub current_brightness: u8,
    pub current_state: u8,
    pub state_type_num: u8,
}

pub fn describe_lighting_zone(id: u8, lighting_type: u8) -> String {
    match (id, lighting_type) {
        (0, _) => "Iluminare Tastatură".to_string(),
        (4, _) => "LED Sistem / Capac".to_string(),
        (_, 0) => format!("Tastatură (ID {id})"),
        (_, 1) => format!("LED Logo / Carcasă (ID {id})"),
        _ => format!("Zonă Iluminare (ID {id})"),
    }
}

pub fn read_lighting_zones(wmi: &WmiClient) -> Result<Vec<LightingZone>, WmiError> {
    let rows = wmi.query_class(CLASS_LIGHTING_DATA)?;
    let method_path = wmi.first_instance_path(CLASS_LIGHTING_METHOD).ok();
    let mut zones = Vec::with_capacity(rows.len());

    for r in rows {
        let id = r.get_u8("Lighting_Id").unwrap_or(0);
        let lighting_type = r.get_u8("Lighting_Type").unwrap_or(0);
        let control_interface = r.get_u8("Control_Interface").unwrap_or(0);
        let max_brightness = r.get_u8("Brightness_Level").unwrap_or(2);
        let default_brightness = r.get_u8("Default_Brightness_Level").unwrap_or(0);
        let default_state = r.get_u8("Default_State").unwrap_or(0);
        let state_type_num = r.get_u8("State_Type_Num").unwrap_or(1);

        let (current_brightness, current_state) = method_path
            .as_deref()
            .and_then(|p| get_lighting_status(wmi, p, id).ok())
            .unwrap_or((default_brightness, default_state));

        zones.push(LightingZone {
            id,
            name: describe_lighting_zone(id, lighting_type),
            lighting_type,
            control_interface,
            max_brightness,
            current_brightness,
            current_state,
            state_type_num,
        });
    }

    zones.sort_by_key(|z| z.id);
    Ok(zones)
}

pub fn get_lighting_status(
    wmi: &WmiClient,
    method_path: &str,
    lighting_id: u8,
) -> Result<(u8, u8), WmiError> {
    let out = wmi.exec_method(
        CLASS_LIGHTING_METHOD,
        method_path,
        "Get_Lighting_Current_Status",
        &[("Lighting_ID", WmiValue::U8(lighting_id))],
    )?;
    let brightness = out.get_u8("Current_Brightness_Level").unwrap_or(0);
    let state = out.get_u8("Current_State_Type").unwrap_or(0);
    Ok((brightness, state))
}

pub fn set_lighting_status(
    wmi: &WmiClient,
    lighting_id: u8,
    brightness: u8,
    state_type: u8,
) -> Result<(), WmiError> {
    let path = wmi.first_instance_path(CLASS_LIGHTING_METHOD)?;
    wmi.exec_method(
        CLASS_LIGHTING_METHOD,
        &path,
        "Set_Lighting_Current_Status",
        &[
            ("Lighting_ID", WmiValue::U8(lighting_id)),
            ("Current_State_Type", WmiValue::U8(state_type)),
            ("Current_Brightness_Level", WmiValue::U8(brightness)),
        ],
    )?;
    Ok(())
}
