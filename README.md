# LOQControl

**A fast, lightweight, open-source Windows control center for Lenovo LOQ, Legion, and IdeaPad Gaming laptops — written in pure Rust.**

LOQControl replaces heavy background vendor suites with a single portable executable (~5 MB) that starts instantly, uses almost zero RAM/CPU, and stays out of your way in the System Tray.

![LOQControl Dashboard](docs/screenshots/dashboard.png)

---

## Why LOQControl?

- **Lightweight & Portable** — Single ~5 MB native Windows binary. No Electron, no .NET runtime, no installer, and no telemetry or background bloatware.
- **Instant Power & Thermal Control** — Switch between **Quiet**, **Balanced**, **Performance**, and **Custom** modes with real-time sync to your laptop's `Fn+Q` key and power LED color.
- **Sleep-Safe Battery Life** — Monitors your dedicated NVIDIA GPU *without* waking it from `D3Cold` sleep, so your battery drains at idle instead of getting chewed up by polling tools.
- **100% Local & Private** — Never connects to the internet, never phones home, and automatically hides your laptop's serial number from diagnostic reports and clipboard exports.

---

## Key Features

### Dashboard & Live Telemetry
- **One-click Power Modes** (`Quiet`, `Balanced`, `Performance`, `Custom`) plus **Lenovo AI Engine** toggle for Balanced mode (automatically boosts performance in games when plugged in).
- **Modular Telemetry Cards** with live progress bars and history graphs for **CPU** (usage, temperature, clock, watts), **Integrated GPU**, **Dedicated GPU** (sleep/active state & running apps), **Fans (RPM)**, **Battery & Power**, **RAM**, and **SSD**.
- **Personalize your layout** — show/hide cards, switch between 1 or 2 graph lines per card, and drag-and-drop cards into your preferred order.
- **Quick Switches** right on the dashboard for Fan Full Speed, Battery Conservation, Rapid Charge, Overnight Charging, Win Key Lock, Keyboard Backlight, and Display Refresh Rate.

### Interactive Fan Curves & Cool Shutdown
![LOQControl Fan Curves](docs/screenshots/fans.png)

- Inspect the real BIOS fan curves for every power mode or drag the 10-point curve in **Custom Mode**.
- Built-in **thermal safety floors** prevent accidental overheating at high temperatures (`97–100°C`).
- **Cool Shutdown** — ramps fans to Full Speed for a chosen cooldown timer (e.g., 3–10 minutes) and automatically shuts Windows down once your laptop has cooled off.

### Custom Mode Profiles & Power Limits
![LOQControl Custom Mode Editor](docs/screenshots/custom-mode.png)

- Load your laptop's factory **Quiet**, **Balanced**, or **Performance** BIOS limits as a starting point, then fine-tune CPU/GPU wattage and temperature sliders.
- Save unlimited named profiles (e.g., *Silent Gaming*, *Max Performance*) storing both power limits and fan curves together.

### Hardware, Battery & Display Controls
![LOQControl Hardware & Display](docs/screenshots/hardware.png)

- **Battery Care** — Switch between Normal (100%), **Conservation Mode (~75–80%)**, Rapid Charge, and Overnight Charging.
- **Hardware Switches** — Toggle `Fn Lock`, `Win Key Lock`, `Touchpad Lock`, `Always-On USB`, LCD **Overdrive**, and White Keyboard Backlight (`Off / Low / High`).
- **Display & GPU Mode** — Change screen refresh rate in one click, switch between **Hybrid**, **Hybrid-iGPU Only**, **Hybrid-Auto**, and **dGPU Only (MUX)**, see which apps are keeping your NVIDIA GPU awake, and stop or restart the dGPU cleanly.

### AC / Battery Automation, System Tray & Languages
- Automatically switch power mode, screen refresh rate, Overdrive, and keyboard backlight whenever you plug in or unplug your charger (and optionally on startup).
- Start minimized in the **System Tray** via Windows Task Scheduler (no repetitive UAC prompt at login) with a live temperature/battery/fan tooltip and full right-click quick menu.
- **Instant Bilingual UI (English & Romanian)** — Defaults to **English**, with a one-click `EN | RO` switcher in the sidebar and in **Automation** settings (updates the interface and System Tray menu live without restarting).

---

## Download & Quick Start

You **do not** need to install Rust or build anything yourself.

1. Download **`loq-control.exe`** (and optionally `SHA256SUMS.txt`) from the **[Latest GitHub Release](https://github.com/MarcoMihalca/LenovoControl/releases/latest)**.
2. Put `loq-control.exe` in any folder you like (for example `C:\Tools\LOQControl\`).
3. Double-click `loq-control.exe` and accept the Administrator (UAC) prompt — administrator privileges are required by Windows to talk to Lenovo's BIOS WMI and battery driver (`ACPIVPC`).

### About Windows SmartScreen & SHA-256 Verification

Because LOQControl is a free, independent open-source project, `loq-control.exe` is **not signed with a paid code-signing certificate**. On first launch, Windows Defender SmartScreen may show *"Windows protected your PC"* — this is normal and expected for unsigned open-source releases.

- Every official release binary is built transparently from the exact git tag inside **GitHub Actions** (you can inspect the public build workflow in [`.github/workflows/release.yml`](.github/workflows/release.yml) and verify every build log in the **Actions** tab).
- Before running the binary, you can verify its **SHA-256 checksum** in PowerShell against the published `SHA256SUMS.txt`:

```powershell
(Get-FileHash .\loq-control.exe -Algorithm SHA256).Hash.ToLower()
```

If the hash matches `SHA256SUMS.txt` on the Release page, click **More info -> Run anyway** in SmartScreen (or compile from source yourself below).

---

## Compatibility

LOQControl automatically probes your laptop's BIOS and hardware capabilities at startup — unsupported controls are gracefully disabled rather than crashing or breaking your system.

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

### Tested LOQControl on your laptop? Add your model!

Help expand the **Verified** table above:

1. Open an elevated PowerShell / Command Prompt and run:
   ```powershell
   .\loq-control.exe --probe
   ```
   *(Or open the **Automation** tab in the app and click **Copy Report**. Your serial number and personal paths are automatically omitted.)*
2. Submit a quick report using the **[Add / Verify Laptop Model](https://github.com/MarcoMihalca/LenovoControl/issues/new?template=add_model.yml)** issue template.

---

## Building from Source

If you prefer to audit the code and compile `loq-control.exe` yourself:

**Prerequisites:** Windows 10/11 (x64) and the stable [Rust toolchain](https://rustup.rs/).

```powershell
git clone https://github.com/MarcoMihalca/LenovoControl.git
cd LenovoControl
cargo test --lib --locked
cargo build --release --locked
```

The standalone executable will be generated at `target\release\loq-control.exe`.

---

## Privacy & Security

- **Zero network activity** — LOQControl makes no outbound network requests and collects zero analytics.
- **No leaked serial numbers** — Device serial numbers are masked by default in the System Specs popup and automatically stripped from `--probe` and clipboard exports.
- **Hardened local operations** — Refuses symlink/reparse-point redirection for config/logs, protects critical Windows system processes from accidental termination, and compiles release binaries with remapped source paths (`--remap-path-prefix`).

---

## Credits & Acknowledgements

LOQControl would not be possible without the open-source research and reverse-engineering work of the Lenovo Linux and Windows communities:

- **[Lenovo Legion Toolkit](https://github.com/BartoszCichecki/LenovoLegionToolkit)** by Bartosz Cichecki (`GPL-3.0`) — for documenting Lenovo's WMI namespaces (`LENOVO_GAMEZONE_DATA`, `LENOVO_FAN_METHOD`, `LENOVO_OTHER_METHOD`), ACPIVPC (`EnergyDrv`) IOCTLs, AI Engine `balancemode.json` behavior, dGPU sleep/eject flows, and multi-generation model compatibility (`Compatibility.cs`).
- **[LenovoLegionLinux](https://github.com/johnfanv2/LenovoLegionLinux)** (`GPL-2.0`) — for open-source documentation of Lenovo EC/BIOS fan tables and thermal interfaces.
- Built with **[egui / eframe](https://github.com/emilk/egui)**, **[windows-rs](https://github.com/microsoft/windows-rs)**, and **[nvml-wrapper](https://github.com/Cldfire/nvml-wrapper)**.

---

## License & Disclaimer

LOQControl is licensed under the **GNU General Public License v3.0 or later ([GPL-3.0-or-later](LICENSE))**.

> **Disclaimer:** LOQControl is an independent community project and is **not** affiliated with, endorsed by, or sponsored by Lenovo. Modifying power limits and fan curves interacts directly with your laptop's firmware; use responsibly and at your own risk.
