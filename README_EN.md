[简体中文](README.md) | [English](README_EN.md)

# CountingMomo

Clothing collection data export tool for *Infinity Nikki*. Scan the in-game **Compendium**, **Sketches**, and **Glow Up** screens with one click to export your wardrobe collection and progression.

## About

- **Fully Automated**: Automatically switches categories and scrolls pages across Compendium, Sketches, and Glow Up modes.

- **Vision-Based**: Pure screen capture and visual detection - no reading game memory; supports selecting a custom target window.

- **Lightweight & Native**: Built entirely in Rust with GPU-accelerated frame capture and zero external CV dependencies.

## Getting Started

> **System Requirements**: Windows 10 (version 2004 or later).

1. Open the corresponding screen in the game:
   - **Compendium**: Pear-Pal → Compendium → Search
   - **Sketches**: Pear-Pal → Sketches (Miracle and Legendary Outfits are not supported; enter them manually)
   - **Glow Up**: Pear-Pal → Glow Up (with no filters enabled)
2. Launch CountingMomo, choose the matching mode, and click **Start scan** (default stop key: **F10**). Use **Window** in the header if you want to target a custom window such as a remote stream.
3. Once scanning completes, click **Copy result** or **Save JSON** (can be pasted or imported directly into [NUAN5.PRO](https://nuan5.pro/data)).

> Sketches and Glow Up modes use the icon catalog at `resources/scan/catalog.bin` (bundled in releases; for local builds or manual updates, download [counting-momo-catalog.bin](https://nuan5.pro/assets/data/counting-momo-catalog.bin) to `resources/scan/catalog.bin` or `data/catalog.bin`).

## Output Format

- **Compendium**: Category keys mapped to `[0, 1]` arrays (`1` owned, `0` unowned), ordered as they appear in-game:

```json
{
  "type": "compendium",
  "version": 1,
  "categories": {
    "hair": [0, 1, 0, 1],
    "dresses": [1, 0, 0, 1]
  }
}
```

- **Sketches**: List of owned sketch IDs:

```json
{
  "type": "sketches",
  "version": 1,
  "sketches": [123456, 234567]
}
```

- **Glow Up**: Map of clothing IDs to Glow Up levels (`0`–`11`):

```json
{
  "type": "levels",
  "version": 1,
  "clothes": { "123456": 11, "234567": 5 }
}
```

## Build & Development

For architecture and development guidelines, see [AGENTS.md](AGENTS.md).

```powershell
pnpm run build --release     # Build Release and sync resources
pnpm run package             # Package portable zip
cargo test                   # Run unit tests
```

## Tech Stack

Rust 2024 · windows-rs · serde · Win32 · Direct2D · DirectWrite · DirectComposition · Direct3D 11 · Windows.Graphics.Capture · WIC

## License

This project is licensed under the [MIT License](LICENSE). The project logo and all game-related assets remain the property of the developers of *Infinity Nikki*.
