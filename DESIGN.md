# LOQControl Design System (`DESIGN.md`)

## Surface Mode
**Operate** — Precision native Windows 11 hardware utility for Lenovo LOQ 15APH8.
Design prioritizes instant scanability, earned familiarity, tabular numerical clarity, and restrained semantic color over visual noise.

## Palette (Restrained Dark Slate)
| Token | Hex | Role |
|---|---|---|
| `BG_CANVAS` | `#0C0F14` | Primary content backdrop |
| `BG_SIDEBAR` | `#10141C` | Secondary neutral layer for navigation rail |
| `BG_SURFACE` | `#141923` | Panel / group container |
| `BG_WELL` | `#0E1219` | Recessed tracks (segmented control, plot canvas, progress well) |
| `BG_HOVER` | `#1C2331` | Interactive hover surface |
| `BORDER_HAIRLINE` | `#222A38` | Default 1px structural divider & panel stroke |
| `BORDER_STRONG` | `#323E52` | Hovered control border |
| `TEXT_PRIMARY` | `#EDF2F7` | Primary foreground (>= 12:1 contrast on surface) |
| `TEXT_SECONDARY` | `#96A3B8` | Supporting labels & subtitles (>= 6:1 contrast) |
| `TEXT_DISABLED` | `#5B677B` | Disabled / AC-gated controls |

### Semantic & Hardware Mode Accents
Used exclusively for active state, primary action, and hardware telemetry meaning:
- `ACCENT_QUIET` (`#38BDF8`) — Quiet power mode (matches physical blue power LED)
- `ACCENT_BALANCED` (`#E2E8F0`) — Balanced power mode (matches physical white power LED)
- `ACCENT_PERFORMANCE` (`#F43F5E`) — Performance power mode / critical thermal state (red LED)
- `ACCENT_CUSTOM` (`#A855F7`) — Custom / God Mode (violet LED)
- `ACCENT_OK` (`#22C55E`) — Healthy / connected / valid state
- `ACCENT_WARN` (`#F59E0B`) — Elevated temperature / AC required / caution state

## Typography
- **UI Sans:** Native Windows `Segoe UI` (`C:\Windows\Fonts\segoeui.ttf`, fallback built-in proportional) with full Romanian diacritics.
- **Data Monospace:** Native Windows `Consolas` (`C:\Windows\Fonts\consola.ttf`) strictly for live measurements (`°C`, `RPM`, `W`, `MHz`, `%`, hex IDs) so tabular digits stay optically locked during updates.
- **Fixed Scale (ratio ~1.15–1.2):** Page Title `19px`, Section Heading `13.5px`, Body/Control `12.5px`, Caption `11px`, Metric Readout `22px` mono.

## Iconography
100% custom vector icons drawn via `egui::Painter` (`src/ui/icons.rs`) at a uniform `1.5px` stroke weight — zero Unicode emoji glyphs.

## Component Vocabulary
- **Panel (`panel_frame`):** 1px hairline border, `8px` radius, `14px` inner margin; never nested.
- **Segmented Control (`segmented_option`):** Recessed `BG_WELL` track with crisp active pill; used uniformly for Battery Mode, Refresh Rate, GPU Mode, Keyboard Backlight (`Off | Low | High`), and Always-On USB.
- **Toggle Switch (`toggle_switch`):** Compact `34x18px` Windows-style pill switch with clear disabled/hover states.
- **Power Mode Strip:** Directly clickable tiles with LED status dot; no redundant inner "Activate" buttons.
