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

### 核心特性（规划）

- **经典 + Win11 新版双层管控**：完整覆盖文件、文件夹、目录背景、桌面空白、COM 扩展、「新建（ShellNew）」、「发送到（SendTo）」，同时支持管控 Windows 11 新版现代扩展及一键切换 Win11 经典/新版菜单风格。
- **零注入、安全优先**：全程基于 Windows 原生注册表机制（`LegacyDisable`、`Shell Extensions\Blocked` 等），**不向 `explorer.exe` 注入 DLL 钩子**；修改前自动生成可一键回滚的快照，并默认保护系统核心命令。
- **纯净绿色便携**：Rust 后端 + Slint 原生声明式界面，无 WebView2 子进程、无多余运行缓存残留；配置与快照默认存放在程序同目录 `data/` 下，U 盘拷走即用。
- **现代美学与多档密度**：Windows 11 Fluent 卡片风基底（深/浅色跟随系统）、克制顺滑的过渡动画（尊重系统「减弱动态效果」），支持一键切换 **多列角落开关小卡片 / 舒展单列卡片 / 高密度紧凑列表** 三种视图密度。
- **清理 + 定制 + 迁移**：自动扫描已卸载软件留下的失效僵尸项、图形化新增/编辑自定义右键命令、内置常用实用模板库、支持配置方案 JSON 导入导出，并内置简体中文 / English 双语切换。

### 项目文档与进度

- [项目开发总档.md](项目开发总档.md)：当前阶段进度与里程碑台账
- [docs/决策文档.md](docs/决策文档.md)：产品定位、技术选型与架构决策记录
- [docs/项目规划.md](docs/项目规划.md)：总体架构、安全机制、阶段划分与验收标准

> 当前状态：**已完成架构规划与建仓，即将进入阶段 1（Rust 扫描引擎与工程基座开发）。**

---

## English

### Overview

**Fuck Right-Click Menu** is a lightweight, portable Windows context menu manager written in **Rust** with a native **Slint** UI. It helps you clean up bloated right-click menus across both classic Windows context menus and Windows 11 modern context menu extensions—cleanly, reversibly, and without injecting DLL hooks into `explorer.exe`.

### Planned Highlights

- **Classic + Windows 11 Modern Coverage**: Manage file, folder, directory background, desktop, COM handlers, `New` (`ShellNew`), `SendTo`, and Windows 11 modern (`IExplorerCommand`) items, plus one-click switching between classic and Windows 11 modern styles.
- **Safety First, No Explorer Injection**: Prefers native reversible disabling (`LegacyDisable`, `Shell Extensions\Blocked`), protects core system verbs, and automatically creates one-click rollback snapshots before every write.
- **Truly Portable Native Binary**: Single native Rust + Slint executable with no WebView2 dependency or background service. Portable runtime data (`config.json`, `backups/`, `logs/`) lives cleanly in `./data/` beside the executable.
- **Clean Fluent UI & Adjustable Density**: Light/dark system sync, restrained smooth transitions (respecting Windows reduced-motion settings), slide-out detail drawer, and three density presets: multi-column compact cards with corner toggles, spacious single-column cards, and high-density list view.
- **Custom Actions, Templates & Presets**: Dead-entry scanner, visual custom entry editor, built-in handy templates, JSON preset import/export, and built-in Simplified Chinese / English switching.

### Roadmap & Docs

See [项目开发总档.md](项目开发总档.md), [docs/决策文档.md](docs/决策文档.md), and [docs/项目规划.md](docs/项目规划.md) for architecture details and phase milestones.

---

## License

This project is licensed under the **GNU General Public License v3.0** (`GPL-3.0`). See [LICENSE](LICENSE) for details.
