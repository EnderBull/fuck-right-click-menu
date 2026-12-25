# Fuck Right-Click Menu

> **轻量化、绿色免安装、可安全回滚的 Windows 右键菜单管理工具（Rust + Slint）**  
> **A lightweight, portable, and safe-to-rollback Windows context menu manager built with Rust & Slint.**

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)
![Platform: Windows 10/11](https://img.shields.io/badge/Platform-Windows%2010%20%2F%2011%20x64-0078D6)
![Tech: Rust + Slint](https://img.shields.io/badge/Built%20with-Rust%20%2B%20Slint-orange)

---

## 简体中文

### 项目简介

**Fuck Right-Click Menu** 致力于解决 Windows 右键菜单日益臃肿、第三方软件残留难清理、Windows 11 新旧两套右键菜单割裂的问题。软件坚持**纯原生 Rust + Slint 编译、单文件绿色免安装、绝不注入资源管理器、先备份再修改**的设计理念，提供简洁美观且带有适度过渡动画的操作体验。

### 核心特性

- **经典 + Win11 新版双层管控**：完整扫描并管理文件、文件夹、目录背景、桌面空白、经典 `shell` / `shellex` COM 扩展、Windows 11 新版现代扩展（MSIX / Sparse Package `IExplorerCommand`），支持一键切换 Win11 经典/现代菜单风格与安全重启资源管理器；「新建（ShellNew）」与「发送到（SendTo）」已支持扫描展示与图标识别（专项管理与自定义编辑器将在阶段 4 开放）。
- **真实菜单文字 + 软件真实图标**：通过单 `.exe` 内置隔离探测子进程安全读取 `IExplorerCommand` / `IContextMenu` 实际右键文字与图标，结合 `ms-resource:` 解析与本地化映射，并异步提取 `.exe` / `.dll` / MSIX Logo / 快捷方式 / 文件类型关联的真实软件图标，告别晦涩英文注册表键名。
- **零注入、安全优先、可追溯回滚**：全程基于 Windows 原生注册表机制（`LegacyDisable`、`Shell Extensions\Blocked` 等），**不向 `explorer.exe` 注入 DLL 钩子**；修改前自动生成 JSON + UTF-16LE `.reg` 双重快照，内置系统核心项锁定保护，并提供完整的「操作与快照历史」页面查看修改前后对比与单条/一键回滚。
- **纯净绿色便携（~12.5 MB 单文件 `.exe`）**：Rust 后端 + Slint `1.19.1` 原生声明式界面，无 WebView2 子进程、无运行缓存残留；配置与快照默认存放在程序同目录 `data/` 下，U 盘拷走即用。
- **无边框 Win11 Fluent 美学与多档密度**：Windows 11 无边框原生圆角窗口、深浅色自动跟随系统、顶部居中全局搜索、单行筛选与 4 档排序下拉菜单、0 阻塞异步丝滑开关动画（尊重系统「减弱动态效果」），支持 **2–3 列角落开关小卡片 / 舒展单列卡片 / 高密度紧凑列表** 一键切换，内置简体中文 / English 双语零重启切换。

### 从源码构建（Windows x64）

```powershell
# 运行核心领域层单元测试（纯内存抽象，不触碰真实注册表）
cargo test -p frcm-core

# 构建绿色单文件 GUI（产出 target/release/fuck-right-click-menu.exe）
cargo build --release --bin fuck-right-click-menu
```

### 项目文档与进度

- [项目开发总档.md](项目开发总档.md)：当前阶段进度与里程碑台账
- [docs/决策文档.md](docs/决策文档.md)：产品定位、技术选型与架构决策记录
- [docs/项目规划.md](docs/项目规划.md)：总体架构、安全机制、阶段划分与验收标准

> 当前状态：**阶段 1–3 已全部完成并通过真机实测验收，即将进入阶段 4（「新建 ShellNew」与「发送到 SendTo」专项管理 + 可视化自定义菜单编辑器）。**

---

## English

### Overview

**Fuck Right-Click Menu** is a lightweight, portable Windows context menu manager written in **Rust** with a native **Slint** UI. It helps you clean up bloated right-click menus across both classic Windows context menus and Windows 11 modern context menu extensions—cleanly, reversibly, and without injecting DLL hooks into `explorer.exe`.

### Highlights

- **Classic + Windows 11 Modern Coverage**: Scan and manage file, folder, directory background, desktop, classic `shell` / `shellex` COM handlers, and Windows 11 modern (`IExplorerCommand` / MSIX / Sparse Package) items, plus one-click switching between classic and Windows 11 modern menu styles. (`ShellNew` / `SendTo` editing and custom menu creation arrive in Phase 4.)
- **Authentic Menu Captions & App Icons**: Safely probes live `IExplorerCommand` / `IContextMenu` captions & icons in an isolated child process, resolves `ms-resource:` strings, and asynchronously extracts real `.exe` / `.dll` / MSIX / shortcut / file-association icons.
- **Safety First, No Explorer Injection**: Prefers native reversible disabling (`LegacyDisable`, `Shell Extensions\Blocked`), locks critical system verbs, automatically creates dual JSON + `.reg` snapshots before every write, and provides a full Operation & Snapshot History view with before/after diffs and one-click rollback.
- **Truly Portable Native Binary (~12.5 MB Single `.exe`)**: Pure Rust + Slint executable with zero WebView2 dependency or background service. Portable runtime data (`config.json`, `backups/`) lives cleanly in `./data/` beside the executable.
- **Frameless Win11 Fluent UI & Adjustable Density**: Frameless Win11 rounded window with custom titlebar controls, light/dark system sync, centered search bar, single-row filters + sort dropdown, zero-jank optimistic toggle animations (respecting Windows reduced-motion settings), slide-out detail drawer, three density presets (`Grid` / `Cards` / `List`), and instant Simplified Chinese / English switching.

### Build from Source (Windows x64)

```powershell
cargo test -p frcm-core
cargo build --release --bin fuck-right-click-menu
```

### Roadmap & Docs

See [项目开发总档.md](项目开发总档.md), [docs/决策文档.md](docs/决策文档.md), and [docs/项目规划.md](docs/项目规划.md) for architecture details and phase milestones.

> Current status: **Phases 1–3 completed and verified on Windows 11; moving into Phase 4 (`ShellNew` / `SendTo` management & visual custom entry editor).**

---

## License

This project is licensed under the **GNU General Public License v3.0** (`GPL-3.0`). See [LICENSE](LICENSE) for details.
