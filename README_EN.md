[简体中文](README.md) | [English](README_EN.md)

# CountingMomo

Collection status scanner for *Infinity Nikki*. Supports all 12 in-game UI languages and scans **Compendium**, **Readables**, **Glow Up**, **Sketches**, **Courses**, and **Records** into a single unified export.

## About

- **Automated Multi-Mode Scanning**: Automatically switches categories and scrolls pages across all 6 collection modes.

- **12-Language Vision Recognition**: Pure screen capture and visual detection across all 12 game UI languages - no reading game memory.

- **One-Click Unified Export**: Completed collection scans in the current session are staged in memory and combined into one JSON bundle for instant import.

- **Lightweight & Native**: Built entirely in Rust with GPU-accelerated frame capture and zero external CV or runtime OCR dependencies.

## Getting Started

> **System Requirements**: Windows 10 (version 2004 or later).

1. Open the corresponding screen in the game:
   - **Compendium**: Pear-Pal → Compendium → Search
   - **Readables**: Pear-Pal → Compendium → Search → Readables
   - **Glow Up**: Pear-Pal → Glow Up (with no filters enabled)
   - **Sketches**: Pear-Pal → Sketches (Miracle and Legendary Outfits are not supported; enter them manually)
   - **Courses**: Pear-Pal → Courses (claim all course rewards in-game before scanning)
   - **Records**: Home → Gramophone
2. Launch CountingMomo, choose the matching mode, and click **Start scan** (default stop key: **F10**).
3. Each collection scan completed in the current session is staged automatically. Click **Copy** or **Save** to export all ready modules as a single JSON bundle (paste or import directly into [NUAN5.PRO](https://nuan5.pro/data)).

> Modes other than Clothing Compendium use the recognition catalog at `data/catalog.bin`, which is automatically downloaded and hot-updated from [NUAN5.PRO](https://nuan5.pro/assets/data/counting-momo-catalog.bin) on startup or before scanning (and can be refreshed manually in Settings).

## Output Format

Staged collection modes export together as a unified `counting-momo` (`v1`) JSON bundle containing all currently ready modules:

```json
{
  "type": "counting-momo",
  "version": 1,
  "game_version": "3.0.2",
  "exported_at": 1798215015,
  "compendium": {
    "categories": {
      "hair": [0, 1, 0, 1],
      "dresses": [1, 0, 0, 1]
    }
  },
  "sketches": [123456, 234567],
  "levels": { "123456": 11, "234567": 5 },
  "courses": { "345678": 1 },
  "readable": ["101-1", "102-1"],
  "records": [456789]
}
```

- **`compendium`**: Clothing category keys mapped to `[0, 1]` arrays (`1` owned, `0` unowned), ordered as they appear in-game
- **`sketches`**: List of owned sketch IDs
- **`levels`**: Map of clothing IDs to Glow Up levels (`0`-`11`)
- **`courses`**: Map of Stylist Course task IDs to completed stage counts (`> 0`)
- **`readable`**: List of collected Readable edition IDs
- **`records`**: List of owned Gramophone record track IDs

## Build & Development

For architecture and development guidelines, see [AGENTS.md](AGENTS.md).

```powershell
cargo build --release        # Build Release
./scripts/package.ps1        # Package portable zip
cargo test                   # Run unit tests
```

## Tech Stack

Rust 2024 ・ windows-rs ・ serde ・ Win32 ・ Direct2D ・ DirectWrite ・ DirectComposition ・ Direct3D 11 ・ Windows.Graphics.Capture ・ WIC

## License

This project is licensed under the [MIT License](LICENSE). The project logo and all game-related assets remain the property of the developers of *Infinity Nikki*.
