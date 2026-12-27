[English](README_EN.md) | [简体中文](README.md)

# CountingMomo

《无限暖暖》收集盘点工具。支持 12 种游戏界面语言，一键扫描 **服装图鉴**、**阅读物图鉴**、**服装焕新**、**设计图**、**搭配师课题** 与 **唱片**，并合并导出为单个 JSON。

## 简介

- **全自动多模式**：自动切换分类并逐页滚动扫描，覆盖 6 项收集盘点

- **全语种纯视觉识别**：纯屏幕捕获与视觉检测，原生支持游戏全部 12 种界面语言，不读写游戏内存

- **一键合并导出**：当前会话内各收集模块扫描结果自动暂存，一键合并为单个 JSON 导入网站，无需逐个文件上传

- **轻量原生**：纯 Rust 构建，GPU 加速画面捕获，无外部 CV 或运行时 OCR 依赖，打包体积小巧

## 使用方法

> **运行环境**：Windows 10 2004 或更高版本。

1. 在游戏内打开对应界面：
   - **服装图鉴**：美鸭梨 → 博物图鉴 → 检索
   - **阅读物图鉴**：美鸭梨 → 博物图鉴 → 检索 → 阅读物图鉴
   - **服装焕新**：美鸭梨 → 服装焕新（无需筛选）
   - **设计图**：美鸭梨 → 设计图（不支持奇迹套装与传说套装，需手动录入）
   - **搭配师课题**：美鸭梨 → 搭配师课题（扫描前请先领取所有课题奖励）
   - **唱片**：家园 → 留声机
2. 打开程序，选择对应模式并点击 **开始扫描**（默认按 **F10** 停止）。
3. 当前运行期间每个模块扫描完成后自动暂存，点击界面上的 **复制** 或 **保存** 即可将所有已就绪模块合并导出为单个 JSON（可直接粘贴或导入到 [NUAN5.PRO](https://nuan5.pro/data)）。

> 除服装图鉴外的模式依赖识别索引文件 `data/catalog.bin`，程序会在启动或开始扫描时自动从 [NUAN5.PRO](https://nuan5.pro/assets/data/counting-momo-catalog.bin) 下载并热更新（也可在设置中手动检查更新）。

## 结果说明

6 项收集模式合并导出为统一的 `counting-momo`（`v1`）JSON 对象，仅包含当前已扫描暂存的模块：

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

- **`compendium`**：各服装分类的拥有状态（`1` 为已拥有，`0` 为未拥有），严格按游戏内图鉴顺序排列
- **`sketches`**：已拥有设计图的物品 ID 列表
- **`levels`**：各服装的当前焕新等级（`0`-`11`）
- **`courses`**：已完成阶段大于 `0` 的搭配师课题 ID 与完成阶段映射
- **`readable`**：已收集阅读物的版本 ID 列表
- **`records`**：已拥有留声机唱片的曲目物品 ID 列表

## 构建与开发

开发规范与架构说明见 [AGENTS.md](AGENTS.md)。

```powershell
cargo build --release        # 构建 Release
./scripts/package.ps1        # 打包便携 zip
cargo test                   # 运行单元测试
```

## 技术栈

Rust 2024 ・ windows-rs ・ serde ・ Win32 ・ Direct2D ・ DirectWrite ・ DirectComposition ・ Direct3D 11 ・ Windows.Graphics.Capture ・ WIC

## 许可证

本项目基于 [MIT License](LICENSE) 开源。项目 Logo 和游戏相关素材版权归《无限暖暖》开发商所有。
