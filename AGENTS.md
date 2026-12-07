# AGENTS.md

This file provides guidance to AI when working with code in this repository.

## 第一性原理

请使用第一性原理思考。你不能总是假设我非常清楚自己想要什么和该怎么得到。请保持审慎，从原始需求和问题出发，如果动机和目标不清晰，停下来和我讨论。

## 方案规范

当需要你给出修改或重构方案时必须符合以下规范：
- 不允许给出兼容性或补丁性的方案
- 不允许过度设计，保持最短路径实现且不能违反第一条要求

## Project Overview

CountingMomo (盘点吧大喵) is a Windows-only collection status scanner for the game "Infinity Nikki" (无限暖暖). It automates compendium scanning (美鸭梨 → 博物图鉴 → 检索) across 28 categories by switching categories, scrolling pages, and detecting card ownership states to export structured boolean (0/1) arrays paired with game item database IDs.

Technology Stack: Pure Rust (edition 2024) native Win32 desktop application with `windows-rs` (Direct2D, DirectWrite, DirectComposition, Windows.Graphics.Capture, Direct3D 11, WIC), `serde`/`serde_json`, and a self-contained pure-Rust computer vision module (`src/vision/`).

## Domain Invariants

- **Compendium Slots**: Slot positions are fixed per version. Unowned items appear as question mark cards (recorded as `0`) and preserve their slot positions.
- **Output Format**: JSON mapping English category keys to `[0, 1]` arrays ordered row-by-row, left-to-right from the first item.
- **Sequence Integrity**: Scanning must maintain complete sequence without skipping unrecognized items. Question marks count as 0; overlapping rows between page scrolls are deduplicated.
- **Atomic Publishing**: The GUI only publishes completely successful scans across all categories. Aborted or partial scans are discarded, never saved or mixed into formal results.
- **Minimal Diagnostics**: Diagnostics (`data/diagnostics/<timestamp>/report.json` and `failure.png`) are written only when a scan task fails or terminates with cleanup warnings. Clean success and normal user stop create no diagnostic files.

## Build & Development

Build Policy: Do not run builds, tests, or launch the game/app automatically. Let the user confirm or run manually. Never send inputs to the game window without authorization.

Common commands:
```powershell
# Debug build (syncs resources/scan and resources/categories next to the binary)
pnpm run build

# Release build
pnpm run build --release

# Package release zip (dist/CountingMomo-<version>-x64.zip)
pnpm run package

# Run unit tests
cargo test

# Format Rust code
cargo fmt
```

`build.rs` automatically validates and compiles `src/locales/*.json` into `$OUT_DIR/texts.rs`, validates the version in `resources/app.manifest`, and compiles/embeds `resources/app.rc` (manifest, icon, and version info).

Pre-commit hooks are managed by husky and run `rustfmt --edition 2024` on staged `.rs` files.

## Architecture

### Single-Process Native Model
The application runs as a single native Win32 process with clear thread responsibilities:
- **Main UI Thread**: Runs the Win32 message loop (STA COM), renders native Direct2D/DirectComposition UI (main panel and transparent status overlay), and handles user interactions.
- **Scan Task Thread**: A single synchronous worker thread (MTA COM) owning its isolated `WorkerContext` (capture session, menu/pages session, window restoration state).
- **WGC Frame Callback**: Frame-arrived events only signal an auto-reset Win32 event handle; they never fetch frames or invoke Direct3D directly.

### Module Architecture
- `core::*` — foundational application infrastructure:
  - `core::app_state`: root `AppState` holding per-subsystem `RefCell` states on the UI thread (reentrant Win32 calls drop borrows before invoking Win32)
  - `core::initializer` & `core::shutdown`: explicit application lifecycle orchestration
  - `core::startup`: single-instance `Local\CountingMomo.SingleInstance` mutex check and UAC elevation (`runas`)
  - `core::message` & `core::i18n`: structured error model and build-time validated bilingual localization
- `vision::*` — self-contained pure-Rust image & CV primitives:
  - `vision::image`: `BgrImage`, `GrayImage`, `FloatImage`, `Point`, `Rect`, BT.601 grayscale conversion, population mean/stddev, reductions
  - `vision::ops`: separable `f32` Gaussian blur (`BORDER_REFLECT_101`), integral-image `TM_CCOEFF_NORMED` template matching
- `features::*` — business logic and hardware integration:
  - `features::scan`: synchronous worker script in `job`/`runtime`, shared `Arc<ScanControl>` channel (`AtomicBool` + `Mutex` + `PostMessageW`), layout geometry (`layout`), hotkey/cancellation (`control`), diagnostics (`diagnostics`), progress (`progress`), and UI orchestration (`usecase`)
    - `features::scan::menu`: category menu domain (`mod`, `vision`, `constants`)
    - `features::scan::pages`: page scan domain (`mod`, `vision`)
    - `features::scan::capture`: WGC capture session, D3D11 device/staging textures, and HLSL `cs_5_0` GPU stability compute shader (`mod`, `comparison`)
  - `features::window`: game window detection, temporary 960x3840 borderless resize, and window restore
  - `features::result`: completed scan result storage, JSON serialization, and clipboard/file export
  - `features::settings`: persistent user settings in `data/settings.json`
- `ui::*` — native Win32 / Direct2D / DirectComposition presentation:
  - `main_window`: layout, Direct2D painter, Win32 window procedure, keyboard navigation, stop-key recording
  - `status_window`: non-activating bottom-right overlay on the game monitor with pulsing status indicator
  - `theme`, `composition`, `backdrop`, `button`, `drawing`, `shared_render_resources`: custom D2D/DComp controls, light/dark/high-contrast themes, Mica/Acrylic backdrop effects
- `utils::*` — shared utilities: `file`, `image` (WIC PNG), `string` (UTF-16 helpers), `clipboard`, `timer` (high-resolution waitable timer)

### Key Patterns & Invariants
- **GPU Stability Verification**: Scanning automates the game at 960x3840 borderless vertical. After input, the scan thread compares the WGC texture against a GPU reference texture via a D3D11 compute shader over `stability_rect`. A frame is declared stable after remaining unchanged for `0.25s` measured by QPC source time, and only the stable frame is staged and read back to CPU.
- **Win32 Reentrancy Safety**: UI state subsystems use separate `RefCell`s inside `AppState`. Window procedures and helpers drop borrows before invoking reentrant Win32 calls (`CreateWindowExW`, `DestroyWindow`, `ShowWindow`, `SetWindowPos`, `SetCapture`/`ReleaseCapture`, `MessageBoxW`, `GetSaveFileNameW`).
- **Portable Data Storage**: User data resides strictly in `data/` adjacent to the executable (`data/settings.json`, `data/diagnostics/`). AppData is not used.

## Naming & Code Conventions
- Standard Rust conventions (`snake_case` modules/functions/variables, `PascalCase` types/enums, `SCREAMING_SNAKE_CASE` constants).
- Comments describe intent and constraints (why), never narrate implementation steps or past changelogs.
