# LenovoControl Design System

**Mode:** Operate — Windows 11 Lenovo hardware utility (LOQ, Legion, IdeaPad Gaming).

## Colors
- Surfaces: `BG_CANVAS` `#0C0F14`, `BG_SIDEBAR` `#10141C`, `BG_CARD` `#141923`, `BG_WELL` `#0E1219`, `BG_HOVER` `#1C2331`, `BG_ACTIVE` `#232C3D`
- Borders: `BORDER_SUBTLE` `#2A3445`, `BORDER_STRONG` `#38455B`
- Text: `TEXT_PRIMARY` `#EDF2F7` (>=12:1), `TEXT_MUTED` `#96A3B8` (>=6:1), `TEXT_DISABLED` `#5B677B`
- Accents (AA on `BG_CARD`): `ACCENT_QUIET` `#38BDF8`, `ACCENT_BALANCED` `#E2E8F0`, `ACCENT_PERFORMANCE` `#FB7185`, `ACCENT_CUSTOM` `#C084FC`, `ACCENT_OK` `#22C55E`, `ACCENT_WARN` `#F59E0B`

## Typography
- Sans: `Segoe UI` / `Segoe UI Semibold` (RO diacritics, `theme::strong_text`)
- Mono: `Consolas` / `Consolas Bold` (tabular metrics, `theme::mono_strong`)
- Scale: Title `19px`, Section `13.5px`, Body `13px`, Control `12.5px`, Caption `11.5px`, Hero `20px`

## Iconography
Custom `egui::Painter` vectors (`src/ui/icons.rs`), `1.5px` stroke, zero Unicode emoji.

## Components
- `card_frame`: 1px border, `8px` radius, `14px` padding; never nested.
- `segmented_button`: `well_frame()` track, active pill, `1.5px` focus ring.
- `toggle_switch` / `labeled_toggle`: `34x18px` pill, AccessKit `widget_info`.
- Power Mode Strip: LED-dot tiles, 2×2 below `860px`.
- Sidebar: 6 tabs (`Custom Mode` = `Ctrl+2` with `Limits | Fan Curve | Profiles`, `Settings` = `Ctrl+6`), `32px` rows, `"Update"`/`"Nou"` pill.
