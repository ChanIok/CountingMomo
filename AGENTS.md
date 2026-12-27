# AGENTS.md

This file provides guidance to AI when working with code in this repository.

## 第一性原理

请使用第一性原理思考。你不能总是假设我非常清楚自己想要什么和该怎么得到。请保持审慎，从原始需求和问题出发，如果动机和目标不清晰，停下来和我讨论。

## 方案规范

当需要你给出修改或重构方案时必须符合以下规范：
- 不允许给出兼容性或补丁性的方案
- 不允许过度设计，保持最短路径实现且不能违反第一条要求

## Project Overview

CountingMomo (盘点吧大喵) is a Windows-only collection status scanner for the game "Infinity Nikki" (无限暖暖). It automates six collection scan modes via screen capture and computer vision without reading game memory, staging completed scans in memory during the current session and exporting them as a single unified `counting-momo` JSON bundle:
- **Compendium** (美鸭梨 → 博物图鉴 → 检索): scans 28 clothing categories and exports ordered `[0, 1]` ownership arrays.
- **Readables** (美鸭梨 → 博物图鉴 → 检索 → 阅读物图鉴): scans owned Lore/Readables entries.
- **Glow Up** (美鸭梨 → 服装焕新): scans 23 clothing categories and reads per-item Glow Up levels (`0..=11`), exporting an item-to-level map.
- **Sketches** (美鸭梨 → 设计图): scans Ability/Stylish outfit sketches and single-item sketches (Rare Pieces, Whim Fragrance, Momo's Cloaks), exporting owned sketch IDs. Miracle and Legendary Outfits are skipped.
- **Courses** (美鸭梨 → 搭配师课题): scans Stylist Courses progress and exports completed course stages.
- **Records** (家园 → 留声机): scans owned Gramophone vinyl records.

Technology Stack: Pure Rust (edition 2024) native Win32 desktop application with `windows-rs` (Direct2D, DirectWrite, DirectComposition, Windows.Graphics.Capture, Direct3D 11, WIC), `serde`/`serde_json`, `miniz_oxide`, and a self-contained pure-Rust computer vision module (`src/vision/`).

## Domain Invariants

- **Compendium Slots**: Slot positions are fixed per version. Unowned items appear as question mark cards (recorded as `0`) and preserve their slot positions.
- **Catalog Matching**: Non-Compendium scan modes load icon/template metadata from `data/catalog.bin` (`N5CM` v3 with inclusive exe version compatibility range; auto-downloaded and hot-updated at runtime from `https://nuan5.pro/assets/data/counting-momo-catalog.bin` via conditional HTTP GET with 24-hour local cache in `data/catalog.meta.json`), and resolve cards 1-to-1 per category using global maximum-weight bipartite matching (Hungarian algorithm) with multi-frame verification on anomalies.
- **Output Format**:
  - Unified collection bundle (`counting-momo-data.json`): `{"type":"counting-momo","version":1,"game_version":"...","exported_at":...,"compendium":{"categories":{...}},"sketches":[...],"levels":{...},"courses":{...},"readable":[...],"records":[...]}` - includes every collection mode completed in the current session.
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
- `core::*` - foundational application infrastructure:
  - `core::app_state`: root `AppState` holding per-subsystem `RefCell` states on the UI thread (reentrant Win32 calls drop borrows before invoking Win32)
  - `core::initializer` & `core::shutdown`: explicit application lifecycle orchestration
  - `core::startup`: single-instance `Local\CountingMomo.SingleInstance` mutex check and UAC elevation (`runas`)
  - `core::version`: `AppVersion` semantic version parsing, serialization, and comparison
  - `core::message` & `core::i18n`: structured error model and build-time validated bilingual localization
- `vision::*` - self-contained pure-Rust image & CV primitives:
  - `vision::image`: `BgrImage`, `GrayImage`, `FloatImage`, `Point`, `Rect`, BT.601 grayscale conversion, population mean/stddev, reductions
  - `vision::ops`: separable `f32` Gaussian blur (`BORDER_REFLECT_101`), integral-image `TM_CCOEFF_NORMED` template matching, area-box BGR-to-RGB downsampling, and `zncc_u8`
- `features::*` - business logic and hardware integration:
  - `features::catalog`: independent catalog domain (`mod`: `N5CM` v3 binary loader, version negotiation, metadata inspection; `update`: WinHTTP hot-updater using `ETag`/`Last-Modified` conditional requests, 24-hour cache in `data/catalog.meta.json`, automatic download when missing/invalid, force refresh from Settings, and executable update prompts)
  - `features::app_update`: self-updater for the CountingMomo executable (version check, download, SHA-256 verification, atomic swap and restart)
  - `features::scan`: mode-agnostic scan host and isolated scan modes:
    - Host: `job` (worker thread lifecycle, unwind/cleanup, sanity warnings), `context` (`ScanContext`, window/capture/catalog setup, frame settling), `state` (`ScanControl`, UI-thread `State`), `types` (`ScanMode`, `Phase`, `Stage`, `Progress`, `Outcome`), `control` (global stop hotkey & `window::CancelSignal` impl), `diagnostics` (`DiagnosticTrace` & UID-redacted report writer), `usecase` (UI orchestration)
    - `features::scan::capture`: WGC capture session, D3D11 device/staging textures, and HLSL `cs_5_0` GPU stability compute shader (`mod`, `comparison`)
    - `features::scan::shared`: shared scan-domain CV and scrolling primitives (`ui_transform`, `matcher` with Hungarian 1-to-1 matching & exact assignment margins, `visual` with scrollbar/shift/pill/phase helpers, `grid` with scroll/stall/row-alignment helpers)
    - `features::scan::modes`: equal, self-contained mode implementations dispatched by `modes::run`:
      - `modes::compendium`: Compendium mode (`layout`, `menu`, `menu_vision`, `pages`, `pages_vision`)
      - `modes::sketches`: Sketches mode (`mod`, `vision`, `suit_grid`, `suit_detail`, `item_grid`)
      - `modes::rejuvenate`: Glow Up mode (`mod`, `vision`, `grid`)
      - `modes::courses`: Stylist Courses mode
      - `modes::readables`: Readables Compendium mode
      - `modes::records`: Gramophone Records mode
  - `features::window`: game window detection, temporary borderless resize, on-demand panning, input dispatch, and window restore (decoupled from `features::scan` via `CancelSignal`)
  - `features::result`: in-memory per-mode scan result storage and session collection staging, unified bundle JSON export (`counting-momo-data.json`), and clipboard/file export
  - `features::settings`: persistent user settings in `data/settings.json` (theme, language, stop key, debug trace, active scan mode)
- `ui::*` - native Win32 / Direct2D / DirectComposition presentation:
  - `main_window`: layout, Direct2D painter, Win32 window procedure, keyboard navigation, stop-key recording
  - `status_window`: non-activating bottom-right overlay on the game monitor with pulsing status indicator
  - `theme`, `composition`, `backdrop`, `button`, `drawing`, `shared_render_resources`: custom D2D/DComp controls, light/dark/high-contrast themes, Mica/Acrylic backdrop effects
- `utils::*` - shared utilities: `apartment` (WinRT/COM RAII apartment guard), `crypto`, `http`, `file`, `image` (WIC PNG), `string` (UTF-16 helpers), `clipboard`, `timer` (high-resolution waitable timer)

### Key Patterns & Invariants
- **GPU Stability Verification**: After input, the scan thread compares the WGC texture against a GPU reference texture via a D3D11 compute shader over the configured comparison rectangle (with optional channel-tolerance thresholds for dynamic backgrounds). A frame is declared stable after remaining unchanged for `0.25s`, and only the stable frame is staged and read back to CPU. Compendium, Sketches, and Glow Up run at 960x3840 (1:4) borderless vertical, Courses and Readables run at 1920x7680 (1:4) borderless vertical, and Records runs at 1920x1080 (16:9); when an interactive target lies outside the primary monitor work area (or is obscured), `features::window` pans the game window on demand to bring it into view and leaves it there until another interaction requires panning.
- **Embedded Static Templates**: Compendium templates (`resources/compendium/categories/*.png`, `resources/compendium/search.png`, and `resources/compendium/hidden_question.png`) are compiled into the executable via `include_bytes!` and decoded through WIC in memory; only `data/catalog.bin` is fetched externally at runtime so game updates can hot-swap it without rebuilding.
- **Win32 Reentrancy Safety**: UI state subsystems use separate `RefCell`s inside `AppState`. Window procedures and helpers drop borrows before invoking reentrant Win32 calls (`CreateWindowExW`, `DestroyWindow`, `ShowWindow`, `SetWindowPos`, `SetCapture`/`ReleaseCapture`, `MessageBoxW`, `GetSaveFileNameW`).
- **Portable Data Storage**: Runtime data resides strictly in `data/` adjacent to the executable (`data/catalog.bin`, `data/catalog.meta.json`, `data/settings.json`, `data/diagnostics/`). AppData is not used.

## Naming & Code Conventions
- Standard Rust conventions (`snake_case` modules/functions/variables, `PascalCase` types/enums, `SCREAMING_SNAKE_CASE` constants).
- Comments describe intent and constraints (why), never narrate implementation steps or past changelogs.
