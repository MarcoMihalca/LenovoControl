use std::mem::size_of;
use std::time::Duration;

use windows::core::{Error, PCWSTR};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_DEPENDENT_SERVICES_RUNNING, ERROR_INSUFFICIENT_BUFFER,
    ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_NOT_ACTIVE,
    WIN32_ERROR,
};
use windows::Win32::System::Services::{
    ChangeServiceConfigW, CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW,
    QueryServiceConfigW, QueryServiceStatusEx, StartServiceW, ENUM_SERVICE_TYPE,
    QUERY_SERVICE_CONFIGW, SC_HANDLE, SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO,
    SERVICE_AUTO_START, SERVICE_CHANGE_CONFIG, SERVICE_CONTINUE_PENDING, SERVICE_CONTROL_STOP,
    SERVICE_DISABLED, SERVICE_ERROR, SERVICE_NO_CHANGE, SERVICE_QUERY_CONFIG,
    SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START, SERVICE_START_PENDING,
    SERVICE_START_TYPE, SERVICE_STATUS, SERVICE_STATUS_PROCESS, SERVICE_STOP, SERVICE_STOPPED,
    SERVICE_STOP_PENDING,
};

use crate::i18n::tr;

/// Upper bound for `QueryServiceConfigW` buffers (Windows documents an 8 KiB maximum).
const MAX_SERVICE_CONFIG_BYTES: u32 = 64 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(200);
const POLL_MAX_ATTEMPTS: usize = 25;

/// Strict allowlist of user-space Lenovo services that can conflict with LenovoControl.
///
/// Kernel drivers such as `EnergyDrv` and `ACPIVPC` are permanently excluded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ManagedServiceId {
    LenovoVantage,
    ImController,
    FnAndFunctionKeys,
    LegionZone,
}

impl ManagedServiceId {
    pub const ALL: [Self; 4] = [
        Self::LenovoVantage,
        Self::ImController,
        Self::FnAndFunctionKeys,
        Self::LegionZone,
    ];

    pub fn service_name(self) -> &'static str {
        match self {
            Self::LenovoVantage => "LenovoVantageService",
            Self::ImController => "ImControllerService",
            Self::FnAndFunctionKeys => "LenovoFnAndFunctionKeys",
            Self::LegionZone => "LZService",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::LenovoVantage => "Lenovo Vantage Service",
            Self::ImController => "System Interface Foundation",
            Self::FnAndFunctionKeys => "Lenovo Fn and Function Keys",
            Self::LegionZone => "Legion Zone Service",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::LenovoVantage => tr(
                "Vantage background service (can conflict with power modes)",
                "Serviciu Vantage în fundal (poate intra în conflict cu modurile de alimentare)",
            ),
            Self::ImController => tr(
                "System Interface Foundation plugin host used by Vantage",
                "Gazdă de pluginuri System Interface Foundation folosită de Vantage",
            ),
            Self::FnAndFunctionKeys => tr(
                "Hotkeys & Lenovo's built-in OSD (disabling hides Lenovo OSD)",
                "Taste rapide și OSD-ul Lenovo (dezactivarea ascunde OSD-ul Lenovo)",
            ),
            Self::LegionZone => tr(
                "Legion Zone service (can conflict with power/RGB controls)",
                "Serviciu Legion Zone (poate intra în conflict cu controlul de alimentare/RGB)",
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceState {
    NotInstalled,
    Running,
    Stopped,
    Disabled,
    Unavailable,
}

impl ServiceState {
    pub fn label(self) -> &'static str {
        match self {
            Self::NotInstalled => tr("Not Installed", "Neinstalat"),
            Self::Running => tr("Running", "Rulează"),
            Self::Stopped => tr("Stopped", "Oprit"),
            Self::Disabled => tr("Disabled", "Dezactivat"),
            Self::Unavailable => tr("Unavailable", "Indisponibil"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceStatus {
    pub id: ManagedServiceId,
    pub state: ServiceState,
    pub detail: Option<String>,
}

/// Maps raw Win32 SCM existence, startup type, and current runtime state to [`ServiceState`].
pub fn classify_service_state(exists: bool, start_type: u32, current_state: u32) -> ServiceState {
    if !exists {
        return ServiceState::NotInstalled;
    }
    if current_state == SERVICE_RUNNING.0
        || current_state == SERVICE_START_PENDING.0
        || current_state == SERVICE_CONTINUE_PENDING.0
    {
        return ServiceState::Running;
    }
    if start_type == SERVICE_DISABLED.0 {
        return ServiceState::Disabled;
    }
    ServiceState::Stopped
}

/// Queries the current installation and runtime status for all allowlisted Lenovo services.
///
/// Returns `Err` if the Windows Service Control Manager itself cannot be opened. Per-service
/// access or query failures are reported as [`ServiceState::Unavailable`] with a short detail.
pub fn query_all_services() -> Result<Vec<ServiceStatus>, String> {
    let scm = open_scm().map_err(|err| format_scm_open_error(&err))?;
    Ok(ManagedServiceId::ALL
        .into_iter()
        .map(|id| query_single_service(&scm, id))
        .collect())
}

/// Chooses the startup type to apply when enabling a managed service:
/// - `SERVICE_DISABLED` -> `SERVICE_AUTO_START`
/// - Any non-disabled startup type (e.g. `SERVICE_DEMAND_START`) -> preserved unchanged.
pub fn target_enable_start_type(current_start_type: u32) -> u32 {
    if current_start_type == SERVICE_DISABLED.0 {
        SERVICE_AUTO_START.0
    } else {
        current_start_type
    }
}

/// Sets a managed service to `SERVICE_DISABLED` and stops it if it is not already stopped.
/// Saves the original `dwStartType` beforehand and rolls it back if stopping fails or times out.
pub fn disable_and_stop(id: ManagedServiceId) -> Result<ServiceStatus, String> {
    let scm = open_scm().map_err(|err| format_scm_open_error(&err))?;
    let access =
        SERVICE_CHANGE_CONFIG | SERVICE_STOP | SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG;
    let service = open_service(&scm, id, access)
        .map_err(|err| format_service_action_error(id, ServiceAction::Disable, &err))?;

    let original_start_type = query_start_type(&service)
        .map_err(|err| format_service_action_error(id, ServiceAction::Disable, &err))?;
    let mutated_start_type = original_start_type != SERVICE_DISABLED;

    if mutated_start_type {
        set_start_type(&service, SERVICE_DISABLED)
            .map_err(|err| format_service_action_error(id, ServiceAction::Disable, &err))?;
    }

    let rollback = |service: &ScHandleGuard| -> &'static str {
        if !mutated_start_type {
            return "";
        }
        match set_start_type(service, original_start_type) {
            Ok(()) => tr(
                " (original startup type restored)",
                " (tipul original de pornire a fost restaurat)",
            ),
            Err(err) => {
                tracing::warn!(
                    "Failed to roll back startup type for {}: {err}",
                    id.service_name()
                );
                tr(
                    " (WARNING: could not restore original startup type)",
                    " (ATENȚIE: nu s-a putut restaura tipul original de pornire)",
                )
            }
        }
    };

    let current_state = match query_current_state(&service) {
        Ok(st) => st,
        Err(err) => {
            let suffix = rollback(&service);
            return Err(format!(
                "{}{suffix}",
                format_service_action_error(id, ServiceAction::StopAfterDisable, &err)
            ));
        }
    };

    if current_state != SERVICE_STOPPED.0 {
        let should_poll = if current_state == SERVICE_STOP_PENDING.0 {
            true
        } else {
            let mut control_status = SERVICE_STATUS::default();
            match unsafe {
                ControlService(service.raw(), SERVICE_CONTROL_STOP, &mut control_status)
            } {
                Ok(()) => control_status.dwCurrentState != SERVICE_STOPPED,
                Err(err) if WIN32_ERROR::from_error(&err) == Some(ERROR_SERVICE_NOT_ACTIVE) => {
                    false
                }
                Err(err) => {
                    let suffix = rollback(&service);
                    return Err(format!(
                        "{}{suffix}",
                        format_service_action_error(id, ServiceAction::StopAfterDisable, &err)
                    ));
                }
            }
        };

        if should_poll {
            let stopped = match wait_for_state(&service, SERVICE_STOPPED.0) {
                Ok(v) => v,
                Err(err) => {
                    let suffix = rollback(&service);
                    return Err(format!(
                        "{}{suffix}",
                        format_service_action_error(id, ServiceAction::StopAfterDisable, &err)
                    ));
                }
            };
            if !stopped {
                let suffix = rollback(&service);
                let name = id.display_name();
                let msg = tr(
                    "service did not stop within 5 seconds",
                    "serviciul nu s-a oprit în 5 secunde",
                );
                return Err(format!("{name}: {msg}.{suffix}"));
            }
        }
    }

    query_service_handle(id, &service)
        .map_err(|err| format_service_action_error(id, ServiceAction::Query, &err))
}

/// Re-enables a managed service (restoring its saved non-disabled startup type, or using
/// `SERVICE_AUTO_START` when originally `SERVICE_DISABLED`) and starts it.
/// Rolls back `dwStartType` if starting fails or times out.
pub fn enable_and_start(id: ManagedServiceId) -> Result<ServiceStatus, String> {
    let scm = open_scm().map_err(|err| format_scm_open_error(&err))?;
    let access =
        SERVICE_CHANGE_CONFIG | SERVICE_START | SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG;
    let service = open_service(&scm, id, access)
        .map_err(|err| format_service_action_error(id, ServiceAction::Enable, &err))?;

    let original_start_type = query_start_type(&service)
        .map_err(|err| format_service_action_error(id, ServiceAction::Enable, &err))?;
    let desired_start_type = SERVICE_START_TYPE(target_enable_start_type(original_start_type.0));
    let mutated_start_type = desired_start_type != original_start_type;

    if mutated_start_type {
        set_start_type(&service, desired_start_type)
            .map_err(|err| format_service_action_error(id, ServiceAction::Enable, &err))?;
    }

    let rollback = |service: &ScHandleGuard| -> &'static str {
        if !mutated_start_type {
            return "";
        }
        match set_start_type(service, original_start_type) {
            Ok(()) => tr(
                " (original startup type restored)",
                " (tipul original de pornire a fost restaurat)",
            ),
            Err(err) => {
                tracing::warn!(
                    "Failed to roll back startup type for {}: {err}",
                    id.service_name()
                );
                tr(
                    " (WARNING: could not restore original startup type)",
                    " (ATENȚIE: nu s-a putut restaura tipul original de pornire)",
                )
            }
        }
    };

    let should_poll = match unsafe { StartServiceW(service.raw(), None) } {
        Ok(()) => true,
        Err(err) if WIN32_ERROR::from_error(&err) == Some(ERROR_SERVICE_ALREADY_RUNNING) => false,
        Err(err) => {
            let suffix = rollback(&service);
            return Err(format!(
                "{}{suffix}",
                format_service_action_error(id, ServiceAction::StartAfterEnable, &err)
            ));
        }
    };

    if should_poll {
        let running = match wait_for_state(&service, SERVICE_RUNNING.0) {
            Ok(v) => v,
            Err(err) => {
                let suffix = rollback(&service);
                return Err(format!(
                    "{}{suffix}",
                    format_service_action_error(id, ServiceAction::StartAfterEnable, &err)
                ));
            }
        };
        if !running {
            let suffix = rollback(&service);
            let name = id.display_name();
            let msg = tr(
                "service did not start within 5 seconds",
                "serviciul nu a pornit în 5 secunde",
            );
            return Err(format!("{name}: {msg}.{suffix}"));
        }
    }

    query_service_handle(id, &service)
        .map_err(|err| format_service_action_error(id, ServiceAction::Query, &err))
}

struct ScHandleGuard(SC_HANDLE);

impl ScHandleGuard {
    fn raw(&self) -> SC_HANDLE {
        self.0
    }
}

impl Drop for ScHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseServiceHandle(self.0);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum ServiceAction {
    Disable,
    StopAfterDisable,
    Enable,
    StartAfterEnable,
    Query,
}

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn open_scm() -> windows::core::Result<ScHandleGuard> {
    unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }.map(ScHandleGuard)
}

fn open_service(
    scm: &ScHandleGuard,
    id: ManagedServiceId,
    access: u32,
) -> windows::core::Result<ScHandleGuard> {
    let name = wide_null(id.service_name());
    unsafe { OpenServiceW(scm.raw(), PCWSTR(name.as_ptr()), access) }.map(ScHandleGuard)
}

fn query_start_type(service: &ScHandleGuard) -> windows::core::Result<SERVICE_START_TYPE> {
    let mut bytes_needed = 0u32;
    match unsafe { QueryServiceConfigW(service.raw(), None, 0, &mut bytes_needed) } {
        Ok(()) => return Err(Error::from(ERROR_INSUFFICIENT_BUFFER)),
        Err(err) if WIN32_ERROR::from_error(&err) == Some(ERROR_INSUFFICIENT_BUFFER) => {}
        Err(err) => return Err(err),
    }

    if bytes_needed == 0 || bytes_needed > MAX_SERVICE_CONFIG_BYTES {
        return Err(Error::from(ERROR_INSUFFICIENT_BUFFER));
    }

    let elem_size = size_of::<QUERY_SERVICE_CONFIGW>();
    let count = (bytes_needed as usize).div_ceil(elem_size).max(1);
    let buf_bytes = u32::try_from(count.saturating_mul(elem_size))
        .map_err(|_| Error::from(ERROR_INSUFFICIENT_BUFFER))?;
    let mut buf = vec![QUERY_SERVICE_CONFIGW::default(); count];

    unsafe {
        QueryServiceConfigW(
            service.raw(),
            Some(buf.as_mut_ptr()),
            buf_bytes,
            &mut bytes_needed,
        )?;
    }

    Ok(buf[0].dwStartType)
}

fn query_current_state(service: &ScHandleGuard) -> windows::core::Result<u32> {
    let mut status = SERVICE_STATUS_PROCESS::default();
    let mut bytes_needed = 0u32;
    let buf_len = size_of::<SERVICE_STATUS_PROCESS>();

    unsafe {
        let buf = std::slice::from_raw_parts_mut(
            std::ptr::from_mut(&mut status).cast::<u8>(),
            buf_len,
        );
        QueryServiceStatusEx(
            service.raw(),
            SC_STATUS_PROCESS_INFO,
            Some(buf),
            &mut bytes_needed,
        )?;
    }

    Ok(status.dwCurrentState.0)
}

fn query_service_handle(
    id: ManagedServiceId,
    service: &ScHandleGuard,
) -> windows::core::Result<ServiceStatus> {
    let start_type = query_start_type(service)?;
    let current_state = query_current_state(service)?;
    Ok(ServiceStatus {
        id,
        state: classify_service_state(true, start_type.0, current_state),
        detail: None,
    })
}

fn query_single_service(scm: &ScHandleGuard, id: ManagedServiceId) -> ServiceStatus {
    let service = match open_service(scm, id, SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG) {
        Ok(handle) => handle,
        Err(err) if WIN32_ERROR::from_error(&err) == Some(ERROR_SERVICE_DOES_NOT_EXIST) => {
            return ServiceStatus {
                id,
                state: ServiceState::NotInstalled,
                detail: None,
            };
        }
        Err(err) => return unavailable_status(id, &err),
    };

    match query_service_handle(id, &service) {
        Ok(status) => status,
        Err(err) if WIN32_ERROR::from_error(&err) == Some(ERROR_SERVICE_DOES_NOT_EXIST) => {
            ServiceStatus {
                id,
                state: ServiceState::NotInstalled,
                detail: None,
            }
        }
        Err(err) => unavailable_status(id, &err),
    }
}

fn set_start_type(
    service: &ScHandleGuard,
    start_type: SERVICE_START_TYPE,
) -> windows::core::Result<()> {
    unsafe {
        ChangeServiceConfigW(
            service.raw(),
            ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
            start_type,
            SERVICE_ERROR(SERVICE_NO_CHANGE),
            PCWSTR::null(),
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
        )
    }
}

fn wait_for_state(service: &ScHandleGuard, desired_state: u32) -> windows::core::Result<bool> {
    for _ in 0..POLL_MAX_ATTEMPTS {
        if query_current_state(service)? == desired_state {
            return Ok(true);
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    Ok(query_current_state(service)? == desired_state)
}

fn format_win32_code(err: &Error) -> String {
    match WIN32_ERROR::from_error(err) {
        Some(WIN32_ERROR(code)) => format!("Win32 {code}"),
        None => format!("0x{:08X}", err.code().0 as u32),
    }
}

fn format_scm_open_error(err: &Error) -> String {
    if WIN32_ERROR::from_error(err) == Some(ERROR_ACCESS_DENIED) {
        tr(
            "Could not open Windows Service Control Manager (access denied). Run as Administrator.",
            "Nu s-a putut deschide Windows Service Control Manager (acces refuzat). Rulați ca Administrator.",
        )
        .to_string()
    } else {
        let code = format_win32_code(err);
        let msg = tr(
            "Could not open Windows Service Control Manager",
            "Nu s-a putut deschide Windows Service Control Manager",
        );
        format!("{msg} ({code}).")
    }
}

fn unavailable_status(id: ManagedServiceId, err: &Error) -> ServiceStatus {
    let detail = if WIN32_ERROR::from_error(err) == Some(ERROR_ACCESS_DENIED) {
        tr(
            "Access denied while querying this service. Run as Administrator.",
            "Acces refuzat la interogarea acestui serviciu. Rulați ca Administrator.",
        )
        .to_string()
    } else {
        let code = format_win32_code(err);
        let msg = tr(
            "Could not query service status",
            "Nu s-a putut interoga starea serviciului",
        );
        format!("{msg} ({code}).")
    };
    ServiceStatus {
        id,
        state: ServiceState::Unavailable,
        detail: Some(detail),
    }
}

fn format_service_action_error(id: ManagedServiceId, action: ServiceAction, err: &Error) -> String {
    let name = id.display_name();
    let code = WIN32_ERROR::from_error(err);
    let reason = if code == Some(ERROR_ACCESS_DENIED) {
        tr(
            "access denied (run as Administrator)",
            "acces refuzat (rulați ca Administrator)",
        )
        .to_string()
    } else if code == Some(ERROR_SERVICE_DOES_NOT_EXIST) {
        tr("service is not installed", "serviciul nu este instalat").to_string()
    } else if code == Some(ERROR_DEPENDENT_SERVICES_RUNNING) {
        tr(
            "other dependent services are still running",
            "alte servicii dependente rulează încă",
        )
        .to_string()
    } else {
        format_win32_code(err)
    };

    let prefix = match action {
        ServiceAction::Disable => tr("Could not disable", "Nu s-a putut dezactiva"),
        ServiceAction::StopAfterDisable => tr(
            "Disabled startup, but could not stop",
            "Pornirea a fost dezactivată, dar nu s-a putut opri",
        ),
        ServiceAction::Enable => tr("Could not enable", "Nu s-a putut activa"),
        ServiceAction::StartAfterEnable => tr(
            "Enabled startup, but could not start",
            "Pornirea a fost activată, dar nu s-a putut porni",
        ),
        ServiceAction::Query => tr(
            "Updated service, but could not refresh status for",
            "Serviciul a fost actualizat, dar nu s-a putut reîmprospăta starea pentru",
        ),
    };

    format!("{prefix} {name}: {reason}.")
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use windows::Win32::System::Services::SERVICE_DEMAND_START;

    use super::*;

    #[test]
    fn managed_service_allowlist_matches_expected_and_excludes_drivers() {
        let names: Vec<&str> = ManagedServiceId::ALL
            .into_iter()
            .map(ManagedServiceId::service_name)
            .collect();
        assert_eq!(
            names.as_slice(),
            &[
                "LenovoVantageService",
                "ImControllerService",
                "LenovoFnAndFunctionKeys",
                "LZService",
            ]
        );

        let unique: HashSet<ManagedServiceId> = ManagedServiceId::ALL.into_iter().collect();
        assert_eq!(unique.len(), ManagedServiceId::ALL.len());

        for name in &names {
            let lower = name.to_ascii_lowercase();
            assert!(!lower.contains("energydrv"));
            assert!(!lower.contains("acpivpc"));
        }
    }

    #[test]
    fn classify_service_state_covers_all_cases() {
        assert_eq!(
            classify_service_state(false, SERVICE_AUTO_START.0, SERVICE_STOPPED.0),
            ServiceState::NotInstalled
        );
        assert_eq!(
            classify_service_state(false, SERVICE_AUTO_START.0, SERVICE_RUNNING.0),
            ServiceState::NotInstalled
        );
        assert_eq!(
            classify_service_state(false, SERVICE_DISABLED.0, SERVICE_STOPPED.0),
            ServiceState::NotInstalled
        );

        assert_eq!(
            classify_service_state(true, SERVICE_AUTO_START.0, SERVICE_RUNNING.0),
            ServiceState::Running
        );
        assert_eq!(
            classify_service_state(true, SERVICE_DEMAND_START.0, SERVICE_RUNNING.0),
            ServiceState::Running
        );
        assert_eq!(
            classify_service_state(true, SERVICE_AUTO_START.0, SERVICE_START_PENDING.0),
            ServiceState::Running
        );
        assert_eq!(
            classify_service_state(true, SERVICE_AUTO_START.0, SERVICE_CONTINUE_PENDING.0),
            ServiceState::Running
        );

        // A service whose startup type is disabled but whose process is still active remains Running.
        assert_eq!(
            classify_service_state(true, SERVICE_DISABLED.0, SERVICE_RUNNING.0),
            ServiceState::Running
        );
        assert_eq!(
            classify_service_state(true, SERVICE_DISABLED.0, SERVICE_START_PENDING.0),
            ServiceState::Running
        );
        assert_eq!(
            classify_service_state(true, SERVICE_DISABLED.0, SERVICE_CONTINUE_PENDING.0),
            ServiceState::Running
        );

        assert_eq!(
            classify_service_state(true, SERVICE_DISABLED.0, SERVICE_STOPPED.0),
            ServiceState::Disabled
        );
        assert_eq!(
            classify_service_state(true, SERVICE_DISABLED.0, SERVICE_STOP_PENDING.0),
            ServiceState::Disabled
        );

        assert_eq!(
            classify_service_state(true, SERVICE_AUTO_START.0, SERVICE_STOPPED.0),
            ServiceState::Stopped
        );
        assert_eq!(
            classify_service_state(true, SERVICE_DEMAND_START.0, SERVICE_STOPPED.0),
            ServiceState::Stopped
        );
    }

    #[test]
    fn service_metadata_and_labels_are_non_empty() {
        for id in ManagedServiceId::ALL {
            assert!(!id.display_name().trim().is_empty());
            assert!(!id.hint().trim().is_empty());
        }
        for state in [
            ServiceState::NotInstalled,
            ServiceState::Running,
            ServiceState::Stopped,
            ServiceState::Disabled,
            ServiceState::Unavailable,
        ] {
            assert!(!state.label().trim().is_empty());
        }
    }

    #[test]
    fn target_enable_start_type_preserves_non_disabled_modes() {
        assert_eq!(
            target_enable_start_type(SERVICE_DISABLED.0),
            SERVICE_AUTO_START.0
        );
        assert_eq!(
            target_enable_start_type(SERVICE_DEMAND_START.0),
            SERVICE_DEMAND_START.0
        );
        assert_eq!(
            target_enable_start_type(SERVICE_AUTO_START.0),
            SERVICE_AUTO_START.0
        );
    }
}
