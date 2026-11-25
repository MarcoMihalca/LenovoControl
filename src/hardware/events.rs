use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::Sender;

use crate::hardware::gamezone::PowerMode;
use crate::hardware::telemetry::read_ac_online;
use crate::hardware::wmi_client::WmiClient;

#[derive(Debug, Clone)]
pub enum HardwareEvent {
    PowerModeChanged(PowerMode),
    PowerSourceChanged { on_ac: bool },
}

pub fn spawn_event_watchers(
    tx: Sender<HardwareEvent>,
    stop: Arc<AtomicBool>,
) -> Vec<std::thread::JoinHandle<()>> {
    let mut handles = Vec::new();

    // 1. WMI Fn+Q Smart Fan Mode event listener
    let tx_wmi = tx.clone();
    let stop_wmi = Arc::clone(&stop);
    if let Ok(h) = std::thread::Builder::new()
        .name("loq-wmi-events".into())
        .spawn(move || {
            let Ok(wmi) = WmiClient::connect_root_wmi() else {
                tracing::warn!("WMI event listener could not connect to root\\WMI");
                return;
            };
            let wql = "SELECT * FROM LENOVO_GAMEZONE_SMART_FAN_MODE_EVENT";
            if let Err(err) = wmi.subscribe_events(wql, &stop_wmi, |row| {
                if let Ok(mode_raw) = row.get_u32("mode") {
                    if let Some(mode) = PowerMode::from_wmi(mode_raw) {
                        tracing::info!("Fn+Q / WMI event: PowerMode -> {:?}", mode);
                        let _ = tx_wmi.send(HardwareEvent::PowerModeChanged(mode));
                    }
                }
            }) {
                tracing::warn!("WMI event watcher exited: {err}");
            }
        })
    {
        handles.push(h);
    }

    // 2. AC / Battery power source transition watcher (with 2s debounce)
    let tx_ac = tx;
    let stop_ac = stop;
    if let Ok(h) = std::thread::Builder::new()
        .name("loq-ac-watcher".into())
        .spawn(move || {
            let mut last_ac = read_ac_online();
            while !stop_ac.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(800));
                let now_ac = read_ac_online();
                if now_ac != last_ac {
                    // Debounce 1.5s to avoid glitches while plugging in the charger
                    std::thread::sleep(Duration::from_millis(1500));
                    let confirmed_ac = read_ac_online();
                    if confirmed_ac != last_ac {
                        last_ac = confirmed_ac;
                        tracing::info!(
                            "Power source changed: {}",
                            if confirmed_ac { "AC" } else { "Battery" }
                        );
                        let _ = tx_ac.send(HardwareEvent::PowerSourceChanged {
                            on_ac: confirmed_ac,
                        });
                    }
                }
            }
        })
    {
        handles.push(h);
    }

    handles
}
