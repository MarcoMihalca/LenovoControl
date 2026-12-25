# LenovoControl

**A fast, lightweight, open-source Windows control center for Lenovo LOQ, Legion, and IdeaPad Gaming laptops — written in pure Rust.**

LenovoControl replaces heavy background vendor suites with a single lightweight executable (~5.8 MB) — available as a standard Windows installer or a standalone portable binary — that starts instantly, uses almost zero RAM/CPU, and stays out of your way in the System Tray.

![LenovoControl Dashboard](docs/screenshots/dashboard.png)
<!-- Note: docs/screenshots/*.png predate v0.1.10/v0.1.11 and await refreshed elevated capture. -->

---

## Why LenovoControl?

- **Lightweight & Native** — Single ~5.8 MB native Windows binary, available as a clean installer or a standalone portable `.exe`. No Electron, no .NET runtime, and no telemetry or background bloatware.
- **Instant Power & Thermal Control** — Switch between **Quiet**, **Balanced**, **Performance**, and **Custom** modes with real-time sync to your laptop's `Fn+Q` key and power LED color.
- **Sleep-Safe Battery Life** — Monitors your dedicated NVIDIA GPU *without* waking it from `D3Cold` sleep, so your battery drains at idle instead of getting chewed up by polling tools.
- **Private & Telemetry-Free** — Zero telemetry, analytics, or tracking. Only connects to GitHub Releases over HTTPS to check for and download optional updates (verified with SHA-256), and automatically hides your laptop's serial number from diagnostic reports and clipboard exports.

---

## Key Features

### Dashboard & Live Telemetry (`Ctrl+1`)
- **One-click Power Modes** (`Quiet`, `Balanced`, `Performance`, `Custom`) plus **Lenovo AI Engine** toggle for Balanced mode (automatically boosts performance in games when plugged in).
- **Modular Telemetry Cards** with live progress bars and history graphs for **CPU** (usage, temperature, clock, watts), **Integrated GPU** (utilization, VRAM, temperature, and live power draw in watts via AMD ADLX on supported AMD iGPUs), **Dedicated GPU** (sleep/active state, watts, VRAM, and running apps), **Fans (RPM)**, **Battery & Power**, **RAM**, and **SSD**.
- **Personalize your layout** — show/hide cards, switch between 1 or 2 graph lines per card, and drag-and-drop cards into your preferred order.
- **Quick Controls** right on the dashboard for Fan Full Speed (temporarily preserves your current mode's power limits in Custom mode and restores your previous mode when turned off), Battery Conservation, Rapid Charge, Overnight Charging (when supported), Win Key Lock, Keyboard Backlight (`Off / Low / High`), and Display Refresh Rate.

### Interactive Fan Curves & Cool Shutdown (`Ctrl+2`)
![LenovoControl Fan Curves](docs/screenshots/fans.png)

- Inspect the real BIOS fan curves for every power mode or drag the 10-point curve in **Custom Mode**.
- Built-in **thermal safety floors** prevent accidental overheating at high temperatures (`97–100°C`).
- **Cool Shutdown** — ramps fans to Full Speed for a chosen cooldown timer (1–60 min, configurable via right-click) and automatically shuts Windows down once your laptop has cooled off.

### Custom Mode Profiles & Power Limits
![LenovoControl Custom Mode Editor](docs/screenshots/custom-mode.png)

- Load your laptop's factory **Quiet**, **Balanced**, **Performance**, or **Default Custom** BIOS limits as a starting point, then fine-tune CPU/GPU wattage and temperature sliders.
- Save unlimited named profiles (e.g., *Silent Gaming*, *Max Performance*) storing power limits, fan curves, and Full Speed together, with inline **Export / Import** (`.toml`) buttons right inside the editor.

### Battery & Power (`Ctrl+3`)
- **Live Telemetry & Health** — real-time battery percentage, charge/discharge wattage with history graph, voltage, cycle count (when reported by Windows), design vs. full-charge capacity, and health percentage.
- **Battery Care & USB Power** — switch between Normal (100%), **Conservation Mode (~75–80%)**, and Rapid Charge; toggle **Overnight Charging** (when supported) and **Always-On USB** power delivery.
- Direct jump link to configure your **On Battery (DC)** automation rule.

### Hardware & Display (`Ctrl+4`)
![LenovoControl Hardware & Display](docs/screenshots/hardware.png)

- **Input Locks & Smart Fn Lock** — toggle `Fn Lock`, **Smart Fn Lock** (temporarily disables Fn Lock while holding `Ctrl`, `Shift`, or `Alt`), `Win Key Lock`, and `Touchpad Lock`.
- **Display & Keyboard Lighting** — change screen refresh rate in one click, toggle LCD **Overdrive**, and control White Keyboard Backlight (`Off / Low / High`).
- **GPU Mode (Hybrid / MUX)** — switch between **Hybrid**, **Hybrid-iGPU Only**, **Hybrid-Auto**, and **dGPU Only (MUX)**, see which apps are keeping your NVIDIA GPU awake, and stop or restart the dGPU cleanly.

### AC / Battery Automation, System Tray & Languages (`Ctrl+5`)
- Automatically switch power mode, screen refresh rate, Overdrive, and keyboard backlight whenever you plug in or unplug your charger — runs reliably even while minimized in the **System Tray**, with optional apply-on-startup and automatic fallback from AC-only modes on battery.
- Start minimized in the **System Tray** via Windows Task Scheduler (no repetitive UAC prompt at login) with a live temperature/battery/fan tooltip and full right-click quick menu.
- **Instant Bilingual UI (English & Romanian)** — Defaults to **English**, with a one-click `EN | RO` switcher in the sidebar and in the **Settings** tab (updates the interface and System Tray menu live without restarting).

### Settings, Updates & Services (`Ctrl+6`)
- **Verified In-App Self-Updater** — Check for, download, and install new releases from GitHub directly in the **Settings** tab (script-free, SHA-256-verified, and only restarts when you click **Restart & Update**).
- **Startup, Behavior & Uninstall** — Configure Task Scheduler autostart, startup power mode override, language, and (when installed via Setup) trigger the clean uninstaller directly from the app.
- **TOML Config & Profile Backup** — Export and import your full configuration or share Custom Mode profiles (fan curves and power limits) using native Windows file dialogs.
- **Lenovo Services Manager** — Disable or re-enable conflicting OEM background services (Lenovo Vantage, System Interface Foundation / `ImControllerService`, Fn & Hotkeys, and Legion Zone) without uninstalling them or touching the required `EnergyDrv` power driver.
- **Hardware & BIOS Diagnostics** — Collapsible read-only capability and `--probe` report panel with one-click clipboard copy (serial numbers and personal paths automatically stripped).

---

## Download & Quick Start

You **do not** need to install Rust or build anything yourself. Grab the latest files from the **[Latest GitHub Release](https://github.com/MarcoMihalca/LenovoControl/releases/latest)**:

### Option 1: Windows Installer (Recommended)
1. Download **`LenovoControl-Setup-v*.exe`** (and optionally `SHA256SUMS.txt`).
2. Run the installer to install LenovoControl to `C:\Program Files\LenovoControl\` with a Start Menu entry and an optional Desktop shortcut.
3. Uninstall anytime from Windows **Installed Apps** (or the Start Menu / **Settings** tab) — the clean uninstaller removes the autostart task and asks before removing saved settings, custom profiles, and logs.

### Option 2: Portable
1. Download **`lenovo-control.exe`** (and optionally `SHA256SUMS.txt`).
2. Put `lenovo-control.exe` in any folder you like (for example `C:\Tools\LenovoControl\`).
3. Double-click `lenovo-control.exe` and accept the Administrator (UAC) prompt — administrator privileges are required by Windows to talk to Lenovo's BIOS WMI and battery driver (`ACPIVPC`).

*(Upgrading from `LOQControl`? Existing saved settings and autostart tasks are migrated automatically on first launch.)*

### About Windows SmartScreen & SHA-256 Verification

Because LenovoControl is a free, independent open-source project, neither the installer nor `lenovo-control.exe` is **signed with a paid code-signing certificate**. On first launch, Windows Defender SmartScreen may show *"Windows protected your PC"* — this is normal and expected for unsigned open-source releases.

- Every official release binary is built transparently from the exact git tag inside **GitHub Actions** (you can inspect the public build workflow in [`.github/workflows/release.yml`](.github/workflows/release.yml) and verify every build log in the **Actions** tab).
- Before running the downloaded file, you can verify its **SHA-256 checksum** in PowerShell against the published `SHA256SUMS.txt`:

```powershell
(Get-FileHash .\LenovoControl-Setup-v*.exe -Algorithm SHA256).Hash.ToLower()
(Get-FileHash .\lenovo-control.exe -Algorithm SHA256).Hash.ToLower()
```

If the hash matches `SHA256SUMS.txt` on the Release page, click **More info -> Run anyway** in SmartScreen (or compile from source yourself below).

---

## Compatibility

LenovoControl automatically probes your laptop's BIOS and hardware capabilities at startup — unsupported controls are gracefully disabled rather than crashing or breaking your system.

| Family / Generation | Example Models | Support Status | Notes |
|---|---|---|---|
| **Lenovo LOQ Gen 8** | LOQ 15APH8 (`82XT`) | **Verified** | Tested directly on hardware (all features verified) |
| **Lenovo LOQ Gen 8 / 9 / 10** | LOQ 15IRH8, 15IRX9, 15ARP9, 15AHP9, 16APH8, 16IRH8, GeekPro `G5000` | **Supported (Auto-Detected)** | Shares Gen 8+ WMI, fan table, and ACPIVPC interfaces |
| **Lenovo Legion Gen 8 / 9 / 10** | Legion 5, Slim 5, Pro 5, 7, Pro 7, 9 (`R7000`/`Y7000`/`R9000`/`Y9000`) | **Supported (Auto-Detected)** | Dynamic CPU/GPU, power limits, and fan curves via BIOS capabilities |
| **Lenovo Legion & IdeaPad Gaming Gen 6 / 7** | Legion 5 / 5 Pro / 7 (2021–2022), IdeaPad Gaming 3 | **Supported (Auto-Detected)** | Automatic Gen 6/7 sensor & `RPM/100` fan table fallback |
| **Other Lenovo / Non-Lenovo PCs** | ThinkPad, IdeaPad, desktops, other brands | **Telemetry-Only Fallback** | Live CPU/GPU/RAM/SSD/Battery telemetry works; Lenovo BIOS controls stay safely disabled |

**Hardware support highlights:**
- Works with both **AMD Ryzen** and **Intel Core** CPUs and integrated GPUs.
- Works on both **NVIDIA dGPU** laptops (with or without a MUX switch) and **iGPU-only** models.

### Tested LenovoControl on your laptop? Add your model!

Help expand the **Verified** table above:

1. Open an elevated PowerShell / Command Prompt and run:
   ```powershell
   .\lenovo-control.exe --probe
   ```
   *(Or open the **Settings** tab -> **Hardware & BIOS Diagnostics** in the app and click **Copy Report**. Your serial number and personal paths are automatically omitted.)*
2. Submit a quick report using the **[Add / Verify Laptop Model](https://github.com/MarcoMihalca/LenovoControl/issues/new?template=add_model.yml)** issue template.

---

## Building from Source

If you prefer to audit the code and compile `lenovo-control.exe` yourself:

**Prerequisites:** Windows 10/11 (x64) and the stable [Rust toolchain](https://rustup.rs/).

```powershell
git clone https://github.com/MarcoMihalca/LenovoControl.git
cd LenovoControl
cargo test --lib --locked
cargo build --release --locked
```

The standalone executable will be generated at `target\release\lenovo-control.exe`.

---

## Privacy & Security

- **Zero telemetry & minimal network activity** — LenovoControl collects zero telemetry, analytics, or tracking data. It only connects to GitHub Releases over HTTPS to check for and download optional updates (verified with SHA-256).
- **No leaked serial numbers** — Device serial numbers are masked by default in the System Specs popup and automatically stripped from `--probe` and clipboard exports.
- **Hardened local operations** — Refuses symbolic-link and junction redirection for config, logs, exports/imports, and updates (while allowing Microsoft OneDrive cloud-sync tags), protects critical Windows system processes from accidental termination, and compiles official CI release binaries (`.github/workflows/release.yml`) with remapped source paths (`--remap-path-prefix`).

---

## Credits & Acknowledgements

LenovoControl would not be possible without the open-source research and reverse-engineering work of the Lenovo Linux and Windows communities:

- **[Lenovo Legion Toolkit](https://github.com/BartoszCichecki/LenovoLegionToolkit)** by Bartosz Cichecki (`GPL-3.0`) — for documenting Lenovo's WMI namespaces (`LENOVO_GAMEZONE_DATA`, `LENOVO_FAN_METHOD`, `LENOVO_OTHER_METHOD`), ACPIVPC (`EnergyDrv`) IOCTLs, AI Engine `balancemode.json` behavior, dGPU sleep/eject flows, and multi-generation model compatibility (`Compatibility.cs`).
- **[LenovoLegionLinux](https://github.com/johnfanv2/LenovoLegionLinux)** (`GPL-2.0`) — for open-source documentation of Lenovo EC/BIOS fan tables and thermal interfaces.
- Built with **[egui / eframe](https://github.com/emilk/egui)**, **[windows-rs](https://github.com/microsoft/windows-rs)**, and **[nvml-wrapper](https://github.com/Cldfire/nvml-wrapper)**.

---

## License & Disclaimer

LenovoControl is licensed under the **GNU General Public License v3.0 or later ([GPL-3.0-or-later](LICENSE))**.

> **Disclaimer:** LenovoControl is an independent open-source project and is **not** affiliated with, endorsed by, or sponsored by Lenovo. Modifying power limits and fan curves interacts directly with your laptop's firmware; use responsibly and at your own risk.
