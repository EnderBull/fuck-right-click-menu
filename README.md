# Fuck Right-Click Menu

> **轻量化、绿色免安装、可安全回滚的 Windows 10/11 右键菜单管理工具（Rust + Slint）**  
> **A lightweight, portable, and safe-to-rollback Windows 10/11 context menu manager built with Rust & Slint.**

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)
![Platform: Windows 10/11 x64](https://img.shields.io/badge/Platform-Windows%2010%20%2F%2011%20x64-0078D6)
![Tech: Rust + Slint](https://img.shields.io/badge/Built%20with-Rust%20%2B%20Slint-orange)
![MCP: Ready](https://img.shields.io/badge/MCP-Streamable%20HTTP%20%2B%20stdio-22C55E)

---

## 简体中文

### 项目简介

**Fuck Right-Click Menu** 致力于解决 Windows 右键菜单日益臃肿、卸载软件残留难以清理、Windows 11 新旧两套右键菜单割裂的问题。软件坚持**纯原生 Rust + Slint 编译、单文件绿色免安装、绝不注入资源管理器、先备份再修改**的设计理念，提供简洁美观、带适度过渡动画、且支持 AI Agent（MCP 协议）协同的完整右键菜单管理体验。

### 核心特性

- **经典 + Windows 11 新版双层全覆盖**：
  - 统一管理文件右键、文件夹与目录背景、桌面空白、经典 `shell` 命令、`shellex` COM 扩展、Windows 11 现代扩展（MSIX / Sparse Package `IExplorerCommand`）、「新建菜单（`ShellNew`）」以及「发送到（`SendTo`）」。
  - 支持一键切换 **Windows 11 经典完整右键菜单 / 新版现代菜单** 及二次确认后强制重启当前桌面的资源管理器；同步兼容第三方资源管理器（如 [Arke](https://github.com/Koimsurai/Arke)）的 Shell 扩展屏蔽与静态菜单层。
- **真实菜单文字 + 真实软件图标**：
  - 通过单 `.exe` 内置隔离探测子进程安全读取 `IExplorerCommand` / `IContextMenu` 实际右键文案与图标，结合 `ms-resource:` 解析与本地化词典，并异步提取 `.exe` / `.dll` / MSIX Logo / 快捷方式 / 文件关联真实图标，告别晦涩英文注册表键名。
- **零注入、先备份再修改、可追溯回滚**：
  - 全程采用 Windows 原生可逆机制（`LegacyDisable`、`Shell Extensions\Blocked`、`ShellNew.frcm_disabled`、`SendTo` 隐藏属性），**绝不向 `explorer.exe` 注入 DLL 钩子**。
  - 任何禁用、编辑、清理、新增或批量导入之前自动生成 **JSON + UTF-16LE `.reg`** 双重快照；内置系统核心命令硬保护锁定；提供完整的「操作历史」页面查看修改前后对比与单条/一键回滚。
- **可视化自定义编辑器 + 内置实用模板库 + 方案导入导出**：
  - 图形化新建/编辑自定义右键命令与「发送到」快捷方式（原生文件选择器、自动拼接 `"%1"` / `"%V"`、自定义图标、置顶/置底、仅按住 `Shift` 显示）。
  - 内置 8 项零第三方依赖的 Windows 原生实用快捷模板（复制完整路径、复制文件名、用记事本打开、在此处打开终端/管理员终端/CMD、计算 SHA-256 校验值、清空文件夹内容），通过快照安装或卸载。
  - “用记事本打开”需要系统记事本。若找不到系统目录中的 notepad.exe，单独安装或包含该新增模板的整批导入都会在写入前停止。旧版已安装的终端模板需卸载后重新安装，才能更新落盘脚本。
  - 窗口启动时会根据所在显示器的可用区域调整大小和位置，避开任务栏。窗口较矮时，可在左侧导航和编辑器内滚动查看底部操作。
  - “在此处打开终端”优先使用 Windows Terminal 的默认配置。路径含左或右方括号时，模板会在 Windows Terminal 中明确启动 Windows PowerShell 并按字面路径定位。未安装 Windows Terminal 时回退到 Windows PowerShell。启动脚本最多等待 wt.exe 交接 2.5 秒。超时不会重复启动，也不会结束终端。
  - 支持将当前禁用规则、Win11 风格、已装模板与自定义项导出为轻量 JSON 方案；导入时先展示逐项**差异预览**，确认后保存一份批量快照再应用，失败会尝试恢复并报告结果。
- **内置 MCP 协议（AI Agent 协同）**：
  - 在「设置与关于 → MCP 协议」中可一键启停仅监听本机回环（`127.0.0.1:27182/mcp`）的 **Streamable HTTP MCP Server**（默认关闭），同时配套 CLI `frcm mcp` 提供标准 `stdio` 模式。
  - 开放 14 项安全工具，供 Antigravity、Cursor、Claude、Codex 等 AI Agent 通过自然语言代为查询、定制、装模板或回滚右键菜单；所有 AI 写入强制生成快照、锁定系统核心项并实时刷新 GUI。
- **纯净绿色便携 & 无边框 Fluent 美学**：
  - 纯原生单文件 `.exe`（零 WebView2、零浏览器子进程、零开机自启），运行数据默认保存在同目录 `data/` 下，不可写时使用本地应用数据目录。
  - Windows 11 无边框原生圆角窗口、深浅色自动跟随系统、顶部居中全局搜索、单行筛选与 4 档排序下拉菜单、三档显示密度一键切换（**2–3 列角落开关小卡片 / 舒展单列卡片 / 高密度紧凑列表**）、后台扫描与过渡动画（尊重系统「减弱动态效果」），内置简体中文 / English 双语即时切换。
  - 系统来源标签和详情中的内置保护说明随界面语言切换。英文界面可搜索 `Windows System` 或原始标签 `Windows 系统`。软件名称和自定义菜单名保留原文。

### 快速使用

1. 前往 Releases 下载绿色单文件 `FuckRightClickMenu.exe` 或便携压缩包 `FuckRightClickMenu-v*-win64-portable.zip`。
2. 放在仅可信用户可写的文件夹直接双击运行（启动时请求一次 Windows 管理员权限 UAC，以便完整管控 `HKLM` 与 `HKCU`）。
3. 配置、快照和模板脚本优先放在程序旁的 data 目录，不可写时回退到 %LOCALAPPDATA%\FuckRightClickMenu。程序通过 %LOCALAPPDATA% 下的写锁文件避免多个实例同时写入。GUI 运行时请通过 HTTP 使用 MCP，独立 stdio 服务和 CLI 写命令需先关闭 GUI。

### 安全与恢复

- 保存好整个数据目录。JSON 包含文件内容、命令和路径，配置含明文令牌。不要公开或提交这些文件。只导入可信预设，应用前检查所有自定义命令。已安装模板依赖 scripts 目录，移动程序前请先卸载。
- Windows 使用当前账户的数据保护 API（DPAPI）校验快照。旧版无校验信息、内容已变更或无法验证的快照不能自动回放。原文件保留，可人工核对。目标状态有冲突时停止撤销。恢复失败请保留相关快照，先核对当前状态。独立 .reg 只用于人工复核后的注册表恢复，不包含 SendTo 和脚本文件，也不检查状态冲突。
- 清空文件夹为永久删除，菜单快照不能找回删除的文件。请先独立备份。批量清理会显示候选项，确认后仅删除复查通过的第三方失效项。强制重启 Explorer 前请先结束文件传输。
- 管理员模式仅使用静态 COM 信息。需要动态标题时可使用非提权 CLI 的 probe-titles 命令。打开注册表编辑器后请手动粘贴路径。只将 MCP 令牌提供给可信客户端，轮换后更新客户端配置。
- 分发时请附带 LICENSE、THIRD_PARTY_LICENSES.md，并提供与二进制对应的完整源码和构建脚本。

### MCP 客户端接入示例

在软件内打开「设置与关于 → MCP 协议」并启用本地 MCP 服务后，直接点击「复制配置 JSON」即可获取带随机 Bearer 安全令牌的完整配置（服务端默认拒绝浏览器 `Origin`、校验 `Host` 与 `Authorization: Bearer`）：

```json
{
  "mcpServers": {
    "fuck-right-click-menu": {
      "url": "http://127.0.0.1:27182/mcp",
      "headers": {
        "Authorization": "Bearer <在软件设置页自动生成并复制>"
      }
    }
  }
}
```

### 从源码构建与打包（Windows x64）

```powershell
# 1. 运行核心领域层单元测试（纯内存抽象，绝不触碰宿主机真实注册表）
cargo test -p frcm-core

# 2. 静态检查（零警告门禁）
cargo clippy --workspace --all-targets -- -D warnings

# 3. 一键构建并打包绿色便携版（输出至 dist/，含单文件 exe、便携 zip 与 SHA256SUMS.txt）
.\scripts\package-portable.ps1
```

### 项目文档

- [项目开发总档.md](项目开发总档.md)：全阶段里程碑与进度台账
- [docs/决策文档.md](docs/决策文档.md)：产品定位、技术选型与架构决策记录
- [docs/项目规划.md](docs/项目规划.md)：总体架构、安全机制与验收标准
- [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)：全部第三方 Rust 依赖 GPL-3.0 合规声明

---

## English

### Overview

**Fuck Right-Click Menu** is a lightweight, portable Windows 10/11 context menu manager built with **Rust** and **Slint**. It gives you full, safe, and reversible control over both classic Windows context menus and Windows 11 modern context menu extensions—without injecting DLL hooks into `explorer.exe`.

### Highlights

- **Full Classic + Windows 11 Modern Coverage**:
  - Manage files, folders, directory backgrounds, desktop background, classic `shell` verbs, `shellex` COM handlers, Windows 11 modern extensions (MSIX / Sparse Package `IExplorerCommand`), **New (`ShellNew`)**, and **Send To (`SendTo`)**.
  - One-click switching between **Windows 11 Classic / Modern** context menu styles with a separately confirmed forced Explorer restart, plus compatibility with third-party file managers such as [Arke](https://github.com/Koimsurai/Arke).
- **Authentic Menu Captions & Real App Icons**:
  - Probes live `IExplorerCommand` / `IContextMenu` titles & icons inside an isolated child process, resolves `ms-resource:` strings, and extracts real `.exe` / `.dll` / MSIX / shortcut / file-association icons asynchronously.
- **Zero Injection & Automatic Reversible Snapshots**:
  - Uses native reversible Windows mechanisms (`LegacyDisable`, `Shell Extensions\Blocked`, `ShellNew.frcm_disabled`, hidden attribute for `SendTo`) — **no DLL injection into `explorer.exe`**.
  - Every mutation writes dual **JSON + UTF-16LE `.reg`** snapshots beforehand, locks critical system commands, and provides a full **Operation History** view with before/after diffs and one-click rollback.
- **Visual Custom Editor, Built-in Template Library & Portable JSON Presets**:
  - Create or edit custom context menus and `SendTo` shortcuts with native file dialogs, icon pickers, Top/Bottom placement, and Shift-only (`Extended`) toggles.
  - Includes 8 zero-dependency native Windows quick templates (Copy Full Path, Copy File Name, Open with Notepad, Open Terminal / Admin Terminal / CMD Here, Compute SHA-256 Hash, Empty Folder Contents).
  - Open with Notepad requires notepad.exe in the Windows system directory. If it is missing, installation and any preset that would add this template stop before making changes. To update terminal scripts installed by an earlier version, uninstall and reinstall those templates.
  - The initial window fits the monitor work area above or beside the taskbar. Scroll the sidebar and editor to reach their lower actions on short displays.
  - Open Terminal Here uses your default Windows Terminal profile. Paths containing either square bracket open Windows PowerShell inside Terminal to preserve the literal directory. Without Windows Terminal, the template starts Windows PowerShell directly. The helper waits up to 2.5 seconds for the wt.exe handoff. A timeout neither launches a second shell nor terminates the first.
  - Export your rules, templates, custom menus, and Win11 style to portable JSON; import with a side-effect-free **diff preview** and save a batch snapshot before applying changes. Failures trigger a recovery attempt.
- **Built-in MCP Server (AI Agent Ready)**:
  - Opt-in loopback-only (`127.0.0.1:27182/mcp`) **Streamable HTTP MCP Server** inside the Settings panel (plus `frcm mcp` over `stdio`), exposing 14 guarded tools so AI Agents can inspect, create, edit, apply templates, or roll back menus safely while updating the GUI live.
- **Single-File Portable & Frameless Fluent UI**:
  - Pure native Rust + Slint executable with zero WebView2 runtime or background service; portable data defaults to `./data/`.
  - Frameless Win11 rounded window, automatic light/dark sync, centered search, single-row filter + sort dropdown, three density views (**2–3 col Grid Cards / Spacious Cards / Compact Table**), smooth animations (respecting Windows reduced-motion), and instant Simplified Chinese / English switching.
  - The system source label and built-in protection messages follow the interface language. In English, search for either `Windows System` or the original label `Windows 系统`. App names and custom menu titles keep their original wording.

### Safety and recovery

Keep the executable and data in a trusted folder. If it is unwritable, data falls back to %LOCALAPPDATA%\FuckRightClickMenu. A local profile lock serializes writers. Use HTTP while the GUI is running and close it before using stdio or CLI write commands. Protect the plaintext token, backups and scripts. Review preset commands before applying them.

Windows checks JSON snapshot integrity with the current account's DPAPI. Legacy or unverifiable backups remain on disk for manual review. Automatic undo checks target state first. A .reg file covers registry data only and cannot check conflicts. Empty Folder permanently removes files outside the scope of menu backups. Finish transfers before restarting Explorer. Elevated mode uses static COM metadata only. Distribute the license, notices and matching complete source with builds.

### Build & Package (Windows x64)

```powershell
cargo test -p frcm-core
cargo clippy --workspace --all-targets -- -D warnings
.\scripts\package-portable.ps1
```

---

## License

Licensed under the **GNU General Public License v3.0 (`GPL-3.0-only`)**. See [LICENSE](LICENSE) and [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md) for full details.
