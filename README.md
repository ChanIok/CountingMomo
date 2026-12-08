[English](README_EN.md) | [简体中文](README.md)

# CountingMomo

《无限暖暖》服装数据导出工具。支持一键扫描游戏内 **博物图鉴**、**设计图** 与 **服装焕新**，快速导出你的衣橱收集与养成进度。

## 简介

- **全自动**：自动切换分类并逐页滚动扫描，支持图鉴、设计图、服装焕新三种模式

- **纯视觉识别**：纯屏幕捕获与视觉检测，不读写游戏内存；支持自定义选择目标窗口

- **轻量原生**：纯 Rust 构建，GPU 加速画面捕获，无外部 CV 依赖，打包体积小巧

## 使用方法

> **运行环境**：Windows 10 2004 或更高版本。

1. 在游戏内打开对应界面：
   - **图鉴**：美鸭梨 → 博物图鉴 → 检索
   - **设计图**：美鸭梨 → 设计图（不支持奇迹套装与传说套装，需手动录入）
   - **服装焕新**：美鸭梨 → 服装焕新（无需筛选）
2. 打开程序，选择对应模式并点击 **开始扫描**（默认按 **F10** 停止）；如需扫描串流等自定义窗口，可点击顶栏 **选择窗口**。
3. 扫描完成后，点击 **复制结果** 或 **另存 JSON**（可直接粘贴或导入到 [NUAN5.PRO](https://nuan5.pro/data)）。

> 设计图与服装焕新模式依赖识别索引文件 `resources/scan/catalog.bin`（发行版已内置，本地构建或更新索引可从 [counting-momo-catalog.bin](https://nuan5.pro/assets/data/counting-momo-catalog.bin) 下载并放入 `resources/scan/catalog.bin` 或 `data/catalog.bin`）。

## 结果说明

- **图鉴**：各分类的拥有状态（`1` 为已拥有，`0` 为未拥有），严格按游戏内图鉴顺序排列：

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

- **设计图**：已拥有设计图的物品 ID 列表：

```json
{
  "type": "sketches",
  "version": 1,
  "sketches": [123456, 234567]
}
```

- **服装焕新**：各服装的当前焕新等级（`0`–`11`）：

```json
{
  "type": "levels",
  "version": 1,
  "clothes": { "123456": 11, "234567": 5 }
}
```

## 构建与开发

开发规范与架构说明见 [AGENTS.md](AGENTS.md)。

```powershell
pnpm run build --release     # 构建 Release 并同步资源
pnpm run package             # 打包便携 zip
cargo test                   # 运行单元测试
```

## 技术栈

Rust 2024 · windows-rs · serde · Win32 · Direct2D · DirectWrite · DirectComposition · Direct3D 11 · Windows.Graphics.Capture · WIC

## 许可证

本项目基于 [MIT License](LICENSE) 开源。项目 Logo 和游戏相关素材版权归《无限暖暖》开发商所有。
