# LenovoControl Design System (`DESIGN.md`)

## Surface Mode
**Operate** — Precision native Windows 11 hardware utility for Lenovo LOQ, Legion, and IdeaPad Gaming laptops.
Design prioritizes instant scanability, earned familiarity, tabular numerical clarity, and restrained semantic color over visual noise.

## Palette (Restrained Dark Slate)
| Token | Hex | Role |
|---|---|---|
| `BG_CANVAS` | `#0C0F14` | Primary content backdrop |
| `BG_SIDEBAR` | `#10141C` | Secondary neutral layer for navigation rail |
| `BG_CARD` | `#141923` | Panel / card container |
| `BG_WELL` | `#0E1219` | Recessed tracks (segmented control, plot canvas, progress well) |
| `BG_HOVER` | `#1C2331` | Interactive hover surface |
| `BG_ACTIVE` | `#232C3D` | Selected / pressed interactive surface |
| `BORDER_SUBTLE` | `#222A38` | Default 1px structural divider & panel stroke |
| `BORDER_STRONG` | `#323E52` | Hovered control border |
| `TEXT_PRIMARY` | `#EDF2F7` | Primary foreground (>= 12:1 contrast on surface) |
| `TEXT_MUTED` | `#96A3B8` | Supporting labels & subtitles (>= 6:1 contrast) |
| `TEXT_DISABLED` | `#5B677B` | Disabled / AC-gated controls |

### Semantic & Hardware Mode Accents
Used exclusively for active state, primary action, and hardware telemetry meaning (all WCAG AA compliant on `BG_CARD`, badges, and buttons):
- `ACCENT_QUIET` (`#38BDF8`) — Quiet power mode (matches physical blue power LED)
- `ACCENT_BALANCED` (`#E2E8F0`) — Balanced power mode (matches physical white power LED)
- `ACCENT_PERFORMANCE` (`#FB7185`) — Performance power mode / critical thermal state (red LED)
- `ACCENT_CUSTOM` (`#C084FC`) — Custom / God Mode (violet LED)
- `ACCENT_OK` (`#22C55E`) — Healthy / connected / valid state
- `ACCENT_WARN` (`#F59E0B`) — Elevated temperature / AC required / caution state

## Typography
- **UI Sans:** Native Windows `Segoe UI` + `Segoe UI Semibold` (`%WINDIR%\Fonts\segoeui.ttf`, `seguisb.ttf`) with full Romanian diacritics and true weight hierarchy (`theme::strong_text`).
- **Data Monospace:** Native Windows `Consolas` + `Consolas Bold` (`%WINDIR%\Fonts\consola.ttf`, `consolab.ttf`) strictly for live measurements (`°C`, `RPM`, `W`, `MHz`, `%`, hex IDs) so tabular digits stay optically locked during updates (`theme::mono_strong`).
- **Fixed Scale (ratio ~1.15–1.2):** Page Title `19px`, Section Heading `13.5px`, Body `13px`, Control `12.5px`, Caption `11.5px`, Hero Metric Readout `20px` mono bold.

## Iconography
100% custom vector icons drawn via `egui::Painter` (`src/ui/icons.rs`) at a uniform `1.5px` stroke weight — zero Unicode emoji glyphs.

## Component Vocabulary
- **Card (`card_frame`):** 1px hairline border, `8px` radius, `14px` inner margin; never nested.
- **Segmented Control (`segmented_button`):** Recessed `well_frame()` track with crisp active pill; used uniformly for Battery Mode, Refresh Rate, GPU Mode, Keyboard Backlight (`Off | Low | High`), and Always-On USB.
- **Toggle Switch (`toggle_switch` / `labeled_toggle`):** Compact `34x18px` Windows-style pill switch with clear disabled/hover/focus states.
- **Power Mode Strip:** Directly clickable tiles with LED status dot; switches to 2×2 below `680px` panel width; no redundant inner "Activate" buttons.
- **Sidebar Navigation:** 6-tab vertical rail ending with the dedicated `Settings` tab (`Ctrl+6`) — flat `32px` items, gliding active accent indicator, and a static `6px` `ACCENT_OK` dot on `Settings` when an update is available or ready to install (zero idle repaints).
