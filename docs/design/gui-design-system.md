# DESIGN.md — FGA · 愚人节四格漫画风 (Riyo Manga Edition)

> Authoritative design tokens, layout rules, and anti-slop guardrails for `rust/crates/fgo-gui`.
> Every aesthetic correction from the user is recorded here so it never has to be repeated.

## 1. Brand & Identity
- **App Name**: `FGA` (Window title: `FGA`, macOS bundle: `FGA.app`, subtitle badge: `APRIL EDITION`)
- **App Icon**: Official FGO April Fools Riyo Chibi Saber (`100100`, bright temple background direct square crop inside native macOS squircle — `rust/crates/fgo-gui/assets/app_icon.png`). Used in `ViewportBuilder::with_icon`, `AppIcon.icns`, the `32×32` sidebar comic sticker brand card, and the idle viewport Q-Saber speech bubble.
- **Visual Direction**: **FGO April Fools / Riyo Manga Edition** — warm bright comic-paper canvas (`#F9F3E6`) with ultra-faint manga halftone dots ONLY in the canvas gutter, spotless `#FFFDF8` comic panel cards with crisp `1.8px` espresso-ink borders (`#362620`) and `3px` hard offset shadows, two-tone Riyo ink-outlined vector icons, and Q-Saber's exact color triad (Saber Royal Blue `#2654A6`, Ahoge Butter Gold `#FCDC80`, Emerald Eye Green `#2C8A6A`, Riyo Crimson `#D64248`).

## 2. Color Tokens (`theme.rs`)
Every color is derived directly from the official Riyo Q-Saber April Fools sprite so the entire desktop UI feels cohesive, crisp, and joyful without rainbow clutter.

| Role | Token | Hex | Usage |
| :--- | :--- | :--- | :--- |
| Comic Paper Canvas | `BG_CANVAS` | `#F9F3E6` | Main window backdrop with subtle halftone dots (~5% alpha) |
| Cinema Stage | `BG_VIEWPORT` | `#1C212C` | Dark 16:9 stage framing the live emulator stream (prevents glare) |
| Warm Cream Rail | `BG_CHROME` | `#F3EAD6` | Left navigation rail backdrop |
| Comic Panel Card | `BG_SURFACE` | `#FFFDF8` | Clean spotless card interiors, top bar, dialog surfaces |
| Recessed Well | `BG_ELEVATED` | `#F4EDDE` | Inputs, segmented wells, subtle chips, inactive buttons |
| Hover Wash | `BG_HOVER` | `#EFE3CA` | Tactile warm hover fill |
| Active Wash | `BG_ACTIVE` | `#E6D5B4` | Pressed control wash |
| Ink Outline & Primary | `INK_OUTLINE` / `TEXT_PRIMARY` | `#362620` | Comic panel outlines (`1.6–2.0px`), titles, primary text (>12:1 contrast) |
| Hard Offset Shadow | `SHADOW_HARD` | `#36262033` | Crisp 2–3.5px bottom-right hard comic shadow (zero blur) |
| Soft Divider | `BORDER_DIVIDER` | `#E2D5BE` | Hairline inner list & table dividers |
| Text Secondary | `TEXT_SECONDARY` | `#6E5C52` | Descriptions, table headers, secondary metadata |
| Text Muted | `TEXT_MUTED` | `#948276` | Group captions, empty placeholders, inactive counters |
| Saber Royal Blue | `ACCENT_BLUE` | `#2654A6` | Primary CTA (`启动`), active progress bars, links (`#E2EDFF` soft band) |
| Ahoge Butter Gold | `ACCENT_GOLD_FILL` | `#FCDC80` | Active nav comic pill, active segmented switch, NP 100% (`#FEF4CE` header band, `#9C580A` text) |
| Emerald Eye Green | `ACCENT_GREEN` | `#2C8A6A` | Running/ready/connected badge, buyable materials (`#DCF4E8` tint) |
| Riyo Crimson | `ACCENT_RED` | `#D64248` | `停止运行`, `REC`, abnormal stop alert, error logs (`#FDE8E8` tint) |

## 3. Typography
- **UI Sans (Proportional)**: macOS native `PingFang SC` / `.SF NS` (modern clean sans-serif; zero archaic serif).
- **Tabular Mono (`numeric` / `Monospace`)**: `.SF NS Mono` / `Menlo` for telemetry (`FSM`, `FPS`, `ms`), IDs, HP/NP/QP/PRISM numbers, and logs.
- **Strict 4-Size Scale (minimum `12px`)**:
  - `16.0px` — Page titles, brand mark, primary hero stats
  - `13.5px` — Card/section titles, navigation items
  - `12.5px` — Body copy, form labels, buttons, table rows
  - `12.0px` — Metadata badges, captions, monospace logs

## 4. Geometry, Icons & Comic Craft
- **Canvas Halftone Guardrail**: Halftone dot pattern (`#A08666` at ~14% alpha, 15px spacing) is rendered **exclusively** on the background canvas layer behind panels — never inside card interiors or behind text/tables.
- **Comic Panel Cards**: Single-level `#FFFDF8` panels with `1.8px #362620` ink outline, `8–10px` radius, and `3px` hard offset shadow. Major dashboard cards feature a clean tinted top header band (`#FEF4CE` or `#E2EDFF`) separated by a `1.4px` ink rule.
- **Riyo Two-Tone Vector Icons**: Crisp `16×16` ink-outlined icons (`ComicIcon`) on all 6 sidebar nav items and major card headers.
- **Tactile Press Feedback**: Primary & secondary comic buttons draw a crisp `2.5px` hard offset shadow and physically translate `(+1.5px, +1.5px)` when pressed.
- **Idle Viewport Stage**: When disconnected, the dark stage displays Q-Saber in a gold comic frame with an auto-sized speech bubble (`「御主，尚未连接模拟器画面！」`); when streaming, it turns into pure unobstructed 16:9 gameplay.

## 5. Information Architecture (IA)
Strict separation between **Live Operations** and **Low-Frequency Configuration**:
- **Left Navigation Rail (`196px`)**:
  - Brand sticker card: `32×32` Q-Saber icon + `FGA` + `APRIL EDITION`
  - Group `核心作业`: `控制台` / `一条龙` / `自动养成` / `战斗复盘` (each with `ComicIcon`)
  - Group `配置与诊断`: `编队与配置` / `运行日志` (each with `ComicIcon`)
  - Bottom clickable comic device card (`account · serial · transport`) → jumps to `编队与配置 → 设备与引擎`
- **Unified Single-Row Top Header (`54px`)**:
  - Page title | Status sticker pill | Inline key telemetry (`FSM / 界面 / 回合 / 耗时 · FPS`) | Right contextual actions (`录制手打` + Primary CTA `启动` / `停止运行`)
- **Dashboard (`控制台`) — Live Cockpit**:
  - Center: Double-framed comic viewport panel (`1280×720`, `画面透传`, `校准 OCR`, `单帧截屏`, `抓取回归样本`) + dark 16:9 stage + collapsible bottom log panel (`实时动态`).
  - Right Tactical Sidebar (`318px`): `当前作业` (gold header band) + conditional `异常停机` (crimson header band) + `战斗视觉 HUD` (sky-blue header band).
- **Unified Config Center (`编队与配置`)**:
  - 3 segmented comic sub-tabs: `助战策略` | `账号资产` | `设备与引擎`.

## 6. User Aesthetic Decisions Log
- 2026-12-08: Renamed app to **`FGA`**; chose **Official FGO April Fools Riyo Chibi Saber (Option C, bright original background direct crop)** as app icon and approved IA refactoring separating Dashboard from `编队与配置`.
- 2026-12-08: Rejected dark theme in favor of a bright **FGO April Fools / Riyo Manga Light Edition (Option B enriched)**: warm comic paper + faint canvas halftone dots + espresso-ink panel borders & hard shadows + two-tone Riyo icons + Q-Saber color triad (Saber Blue / Ahoge Gold / Emerald Green / Crimson) + Q-Saber idle speech bubble.
