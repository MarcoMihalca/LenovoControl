# LOQControl (`LenovoControl`)

A lightweight, 100% pure-Rust native Windows desktop controller for **Lenovo LOQ 15APH8 (`82XT`, AMD Ryzen 5 7640HS + NVIDIA dGPU)**.

Built with `eframe` / `egui`, Microsoft's official `windows` COM/WMI + Win32 bindings, `tray-icon`, `sysinfo`, and `nvml-wrapper` — compiling to a single portable `.exe` with minimal memory footprint (~15–25 MB RAM) and zero background bloat.

## Features

- **Power Modes & Live `Fn + Q` Sync:** Quiet, Balanced, Performance, and Custom modes via `LENOVO_GAMEZONE_DATA`, automatically synchronized via `LENOVO_GAMEZONE_SMART_FAN_MODE_EVENT`.
- **Fan Control & Interactive 10-Point Fan Curve Editor:** Live Fan 1 / Fan 2 RPM readout, 100% Full Speed toggle, presets, and a drag-and-drop curve editor backed by `LENOVO_FAN_TABLE_DATA` and `LENOVO_FAN_METHOD` with monotonic + high-temperature thermal safety validation.
- **Custom Mode Power & Thermal Limits:** Dynamically discovered from `LENOVO_CAPABILITY_DATA_01` and controlled via `LENOVO_OTHER_METHOD`, strictly clamped to BIOS `Min`/`Max`/`Step` bounds.
- **Live Telemetry:** CPU temp/usage/frequency, RAM usage, GPU temp/power/VRAM via `nvml.dll` (sleep-aware in Hybrid-iGPU mode), Fan 1/2 RPM, and Win32 Battery IOCTL health/power/voltage with live sparklines.
- **Battery & Lenovo Hardware Controls (`ACPIVPC` / `\\.\EnergyDrv`):** Conservation Mode, Rapid Charge, Normal Mode, Always-On USB, Fn Lock, Win Key Lock, Touchpad Lock.
- **Display, GPU Mode & Lighting:** Instant refresh-rate switching (`EnumDisplaySettingsW` / `ChangeDisplaySettingsExW`), Panel Overdrive, GPU Hybrid/MUX switching (with reboot confirmation), and Lenovo Lighting zones (`LENOVO_LIGHTING_METHOD`).
- **Automations & System Tray:** Configurable AC vs. Battery rules, color-coded System Tray icon with quick-action menu, and elevated autostart via Windows Task Scheduler (`--minimized`, no UAC prompt on boot).

## Build & Test

Toolchain: `stable-x86_64-pc-windows-gnu` (self-contained MinGW linker — no Visual Studio Build Tools required).

```powershell
# Run unit tests (non-elevated)
cargo test --lib

# Static analysis
cargo clippy --all-targets

# Optimized release build (embeds UAC requireAdministrator manifest)
cargo build --release
```

## Read-Only Hardware Probe

Run from an elevated (Administrator) PowerShell prompt to dump live BIOS capabilities, fan tables, `EnergyDrv` bitmasks, lighting zones, display modes, and NVML status without writing any setting:

```powershell
.\target\release\loq-control.exe --probe
```
