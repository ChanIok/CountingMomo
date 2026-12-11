# AGENTS.md

This file provides guidance to AI when working with code in this repository.

## 第一性原理

请使用第一性原理思考。你不能总是假设我非常清楚自己想要什么和该怎么得到。请保持审慎，从原始需求和问题出发，如果动机和目标不清晰，停下来和我讨论。

## 方案规范

当需要你给出修改或重构方案时必须符合以下规范：
- 不允许给出兼容性或补丁性的方案
- 不允许过度设计，保持最短路径实现且不能违反第一条要求

## Project Overview

CountingMomo (盘点吧大喵) is a Windows-only collection status scanner for the game "Infinity Nikki" (无限暖暖). It automates three scan modes via screen capture and computer vision without reading game memory:
- **Compendium** (美鸭梨 → 博物图鉴 → 检索): scans 28 categories and exports ordered `[0, 1]` ownership arrays.
- **Sketches** (美鸭梨 → 设计图): scans Ability/Stylish outfit sketches and single-item sketches (Rare Pieces, Whim Fragrance, Momo's Cloaks), exporting owned sketch IDs (`type: "sketches"`). Miracle and Legendary Outfits are skipped.
- **Glow Up** (美鸭梨 → 服装焕新): scans 23 clothing categories and reads per-item Glow Up levels (`0..=11`), exporting an item-to-level map (`type: "levels"`).

Technology Stack: Pure Rust (edition 2024) native Win32 desktop application with `windows-rs` (Direct2D, DirectWrite, DirectComposition, Windows.Graphics.Capture, Direct3D 11, WIC), `serde`/`serde_json`, `miniz_oxide`, and a self-contained pure-Rust computer vision module (`src/vision/`).

## Domain Invariants

- **Compendium Slots**: Slot positions are fixed per version. Unowned items appear as question mark cards (recorded as `0`) and preserve their slot positions.
- **Catalog Matching**: Sketches and Glow Up load icon/template metadata from `data/catalog.bin` (`N5CM` v2 with inclusive exe version compatibility range; auto-downloaded and hot-updated at runtime from `https://nuan5.pro/assets/data/counting-momo-catalog.bin` via conditional HTTP GET with 24-hour local cache in `data/catalog.meta.json`), and resolve cards 1-to-1 per category using global maximum-weight bipartite matching (Hungarian algorithm) with multi-frame verification on anomalies.
- **Output Formats**:
  - Compendium: `{"type":"compendium","version":1,"categories":{"<key>":[0,1,...]}}` ordered row-by-row, left-to-right.
  - Sketches: `{"type":"sketches","version":1,"sketches":[...]}`.
  - Glow Up: `{"type":"levels","version":1,"clothes":{"<id>":<level>}}`.
- **Sequence Integrity**: Scanning must maintain complete sequence without skipping unrecognized items. Overlapping rows between page scrolls are deduplicated and cross-checked.
- **Atomic Publishing**: The GUI publishes results per scan mode only after a full scan completes, preserving each mode's last state/result independently across tab switches. Aborted or partial scans are discarded.
- **Diagnostics & Privacy**: Diagnostics (`data/diagnostics/<timestamp>/report.json`, `trace.log`, and redacted PNGs) are written when a scan fails, completes with warnings/anomalies, or when debug trace is enabled in Settings. All saved diagnostic screenshots mask the bottom-left UID region.

## Build & Development

Build Policy: Do not run builds, tests, or launch the game/app automatically. Let the user confirm or run manually. Never send inputs to the game window without authorization.

Common commands:
```powershell
# Debug build
cargo build

# Release build
cargo build --release

# Package release zip (dist/CountingMomo-<version>-x64.zip)
./scripts/package.ps1

# Run unit tests
cargo test

# Format Rust code
cargo fmt
```

`build.rs` automatically validates and compiles `src/locales/*.json` into `$OUT_DIR/texts.rs`, validates the version in `resources/app.manifest`, compiles/embeds `resources/app.rc` (manifest, icon, and version info), and configures Hybrid CRT linkage on MSVC (statically linked VC runtime + dynamically linked OS Universal CRT, paired with `.cargo/config.toml`).

CI verifies Rust formatting with `cargo fmt --check`.

## Architecture

### Single-Process Native Model
The application runs as a single native Win32 process with clear thread responsibilities:
- **Main UI Thread**: Runs the Win32 message loop (STA COM), renders native Direct2D/DirectComposition UI (main panel and transparent status overlay), and handles user interactions.
- **Scan Task Thread**: A single synchronous worker thread (MTA COM) owning its isolated `ScanContext` (capture session, window restoration state, progress, diagnostic trace).
- **WGC Frame Callback**: Frame-arrived events only signal an auto-reset Win32 event handle; they never fetch frames or invoke Direct3D directly.

### Module Architecture
- `core::*` — foundational application infrastructure:
  - `core::app_state`: root `AppState` holding per-subsystem `RefCell` states on the UI thread (reentrant Win32 calls drop borrows before invoking Win32)
  - `core::initializer` & `core::shutdown`: explicit application lifecycle orchestration
  - `core::startup`: single-instance `Local\CountingMomo.SingleInstance` mutex check and UAC elevation (`runas`)
  - `core::version`: `AppVersion` semantic version parsing, serialization, and comparison
  - `core::message` & `core::i18n`: structured error model and build-time validated bilingual localization
- `vision::*` — self-contained pure-Rust image & CV primitives:
  - `vision::image`: `BgrImage`, `GrayImage`, `FloatImage`, `Point`, `Rect`, BT.601 grayscale conversion, population mean/stddev, reductions
  - `vision::ops`: separable `f32` Gaussian blur (`BORDER_REFLECT_101`), integral-image `TM_CCOEFF_NORMED` template matching, area-box BGR-to-RGB downsampling, and `zncc_u8`
- `features::*` — business logic and hardware integration:
  - `features::catalog`: independent catalog domain (`mod`: `N5CM` v2 binary loader, version negotiation, metadata inspection; `update`: WinHTTP hot-updater using `ETag`/`Last-Modified` conditional requests, 24-hour cache in `data/catalog.meta.json`, automatic download when missing/invalid, force refresh from Settings, and executable update prompts)
  - `features::app_update`: self-updater for the CountingMomo executable (version check, download, SHA-256 verification, atomic swap and restart)
  - `features::scan`: mode-agnostic scan host and isolated scan modes:
    - Host: `job` (worker thread lifecycle, unwind/cleanup, sanity warnings), `context` (`ScanContext`, window/capture/catalog setup, frame settling), `state` (`ScanControl`, UI-thread `State`), `types` (`ScanMode`, `Phase`, `Stage`, `Progress`, `Outcome`), `control` (global stop hotkey & `window::CancelSignal` impl), `diagnostics` (`DiagnosticTrace` & UID-redacted report writer), `usecase` (UI orchestration)
    - `features::scan::capture`: WGC capture session, D3D11 device/staging textures, and HLSL `cs_5_0` GPU stability compute shader (`mod`, `comparison`)
    - `features::scan::shared`: shared scan-domain CV and scrolling primitives (`ui_transform`, `matcher` with Hungarian 1-to-1 matching & exact assignment margins, `visual` with scrollbar/shift/pill/phase helpers, `grid` with scroll/stall/row-alignment helpers)
    - `features::scan::modes`: equal, self-contained mode implementations dispatched by `modes::run`:
      - `modes::compendium`: Compendium mode (`layout`, `menu`, `menu_vision`, `pages`, `pages_vision`)
      - `modes::sketches`: Sketches mode (`mod`, `vision`, `suit_grid`, `suit_detail`, `item_grid`)
      - `modes::rejuvenate`: Glow Up mode (`mod`, `vision`, `grid`)
  - `features::window`: game window detection, temporary vertical borderless resize, on-demand panning, input dispatch, and window restore (decoupled from `features::scan` via `CancelSignal`)
  - `features::result`: per-mode scan result storage, JSON serialization, and clipboard/file export
  - `features::settings`: persistent user settings in `data/settings.json` (theme, language, stop key, debug trace, active scan mode)
- `ui::*` — native Win32 / Direct2D / DirectComposition presentation:
  - `main_window`: layout, Direct2D painter, Win32 window procedure, keyboard navigation, stop-key recording
  - `status_window`: non-activating bottom-right overlay on the game monitor with pulsing status indicator
  - `theme`, `composition`, `backdrop`, `button`, `drawing`, `shared_render_resources`: custom D2D/DComp controls, light/dark/high-contrast themes, Mica/Acrylic backdrop effects
- `utils::*` — shared utilities: `apartment` (WinRT/COM RAII apartment guard), `crypto`, `http`, `file`, `image` (WIC PNG), `string` (UTF-16 helpers), `clipboard`, `timer` (high-resolution waitable timer)

### Key Patterns & Invariants
- **GPU Stability Verification**: After input, the scan thread compares the WGC texture against a GPU reference texture via a D3D11 compute shader over the configured comparison rectangle (with optional channel-tolerance thresholds for dynamic backgrounds). A frame is declared stable after remaining unchanged for `0.25s`, and only the stable frame is staged and read back to CPU. All three scan modes run at 960x3840 (1:4) borderless vertical; when an interactive target lies outside the primary monitor work area (or is obscured), `features::window` pans the game window on demand to bring it into view and leaves it there until another interaction requires panning.
- **Embedded Static Templates**: Compendium templates (`resources/compendium/categories/*.png`, `resources/compendium/search.png`, and `resources/compendium/hidden_question.png`) are compiled into the executable via `include_bytes!` and decoded through WIC in memory; only `data/catalog.bin` is fetched externally at runtime so game updates can hot-swap it without rebuilding.
- **Win32 Reentrancy Safety**: UI state subsystems use separate `RefCell`s inside `AppState`. Window procedures and helpers drop borrows before invoking reentrant Win32 calls (`CreateWindowExW`, `DestroyWindow`, `ShowWindow`, `SetWindowPos`, `SetCapture`/`ReleaseCapture`, `MessageBoxW`, `GetSaveFileNameW`).
- **Portable Data Storage**: Runtime data resides strictly in `data/` adjacent to the executable (`data/catalog.bin`, `data/catalog.meta.json`, `data/settings.json`, `data/diagnostics/`). AppData is not used.

## Naming & Code Conventions
- Standard Rust conventions (`snake_case` modules/functions/variables, `PascalCase` types/enums, `SCREAMING_SNAKE_CASE` constants).
- Comments describe intent and constraints (why), never narrate implementation steps or past changelogs.
