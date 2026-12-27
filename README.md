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

**[下载 v0.4.0 Windows x64 绿色版](https://github.com/EnderBull/fuck-right-click-menu/releases/download/v0.4.0/FuckRightClickMenu-v0.4.0-win64-portable.zip)** · [更新说明](https://github.com/EnderBull/fuck-right-click-menu/releases/tag/v0.4.0)

**从 v0.2.0、v0.3.0 或早期体验版首次升级**，请先将新版解压到单独目录，保留原 `data` 和守护开关，结束临时放行并完成待恢复操作。

- 已开启「登录后启动」时，从新目录双击 `FuckRightClickMenu.exe`，核对原目录、版本和规则数后确认。
- 未开启「登录后启动」时，将新版主程序改名为 `FuckRightClickMenu-update.exe`，放在旧主程序旁运行。仅在提示旧版仍在运行时，正常退出旧版并点「重试」。
- 已使用独立运行副本的用户可直接覆盖解压到原目录，再双击主程序确认。[升级步骤与恢复说明](https://github.com/EnderBull/fuck-right-click-menu/blob/v0.4.0/docs/%E9%98%B6%E6%AE%B59-%E4%BD%BF%E7%94%A8%E8%AF%B4%E6%98%8E.md#%E5%AE%89%E5%85%A8%E5%8D%87%E7%BA%A7)

### v0.4.0 · 智能整理与守护升级

- **从右键菜单反查**。在「菜单诊断」点击「粘贴菜单文字」，或在「智能整理 → 更多工具」中匹配多行名称，核对同名入口、共用开关和只读项。分别保留经典菜单、Arke 文件夹、Arke 全部的前后两次采样。经典菜单没出现只说明本次未见，缓存记录也无法证明仍可点击。Win11 现代菜单显示状态保持未知。
- **按使用习惯整理**。轻度、日常、开发者、极简四种方案均默认不选。同名建议折叠为一组并汇总适用范围，展开可见具体入口及共用关系。独立开关按可选目标去重，预览仍核对完整影响范围。
- **浏览长列表**。侧栏带图标，顶栏与主面板用底色区分。按住或轻点鼠标中键，把指针移到起点上方或下方即可持续滚动，偏移越远加速越明显，回到起点暂停。移出窗口后仍会滚动原列表。按住移动后松开即停，轻点模式再点一次或按 Esc 退出。切换到其他应用会停止。
- **原地展开软件**。多个软件可同时展开，常规窗口每行三张卡片。Shift 连选与反选只作用于已展开的可选入口。收起保留勾选，可用「展开已选」检查。搜索支持 `网盘 -同步`，更换关键词会清空选择。紧凑工具栏提供图标和悬停说明。数据管理支持快照置顶和只读归档预览。
- **规则维护**。按软件查看 7 天或 30 天守护事件。失配后先核对旧、新命令和影响范围，必要时单独禁用新入口，再逐条预览迁移。按单项、软件或全部导出规则。将待导入文件复制至备份目录并命名为 `guard-import.frcm`，点击「预览导入」。仅对符合条件的已禁用项生效，保留现有规则。规则文件含名称和标识，请按隐私数据保管。
- **原目录覆盖升级**。已使用独立运行副本时，保持托盘和守护开启，保留 `data`，将可信绿色包解压覆盖原目录，再双击 `FuckRightClickMenu.exe` 确认。仅解压不会切换版本。程序自动交接托盘、同步已注册的登录守护，失败时按备份回退。首次从 v0.2.0、v0.3.0 或早期体验版过渡，请先按[升级步骤与中断恢复](https://github.com/EnderBull/fuck-right-click-menu/blob/v0.4.0/docs/%E9%98%B6%E6%AE%B59-%E4%BD%BF%E7%94%A8%E8%AF%B4%E6%98%8E.md#%E5%AE%89%E5%85%A8%E5%8D%87%E7%BA%A7)单独解压。
- **MCP 仅建议权限**。开启本机 HTTP 服务前选择「仅建议」。客户端可调用 `submit_cleanup_proposal` 递交一份 1–64 项的清单，在「智能整理 → AI 建议」由用户逐项选择、预览并确认禁用。5 分钟过期，停服或更换令牌后失效。HTTP 只读、仅建议、标准、高级各有 22、23、30、40 个工具。stdio 只读、标准、高级各有 22、28、38 个工具。默认只读，提权时轮换令牌。详见[操作说明和权限边界](https://github.com/EnderBull/fuck-right-click-menu/blob/v0.4.0/docs/%E9%98%B6%E6%AE%B59-%E4%BD%BF%E7%94%A8%E8%AF%B4%E6%98%8E.md)。

### 延续自 v0.3.0 的功能

- **按软件管理**。按产品、应用包与本地路径线索归类。选择一项可查看文件产品信息、嵌入签名人线索或打开所在目录。签名人名称未做信任验证。归属只供筛选，操作对象仍由实际注册项决定。
- **先预览，再批量执行**。可逆开关覆盖常规静态命令和有明确编号的共享扩展。先看受影响入口和跳过项，再确认禁用、启用、禁用并守护或调整规则。启用会解除关联保护。新建菜单、发送到和特殊系统项继续单独管理。预览过期要重做。
- **最近变更**。可主动保存一份确认基线，也可与前一次不同的扫描比较。忽略仅对当前差异有效。确认基线会替换旧基线。扫描记录、手动保存的搜索词和快照备注保存在备份目录的 `management-v1.dat` 中，Windows 下按当前账户加密。
- **守护**。关注软件只提醒新入口。点击自动规则可临时放行 5、30、60 分钟或本次会话。程序运行时到期复查，退出期间到期则下次启动补查。会话放行在正常退出或异常退出后的下一次启动收回。身份发生变化仅提醒。最近 1,000 条事件可按 7 天或 30 天统计。
- **恢复与诊断**。快捷撤销跳过守护关联记录。手动回滚可能改变保护规则，请仔细确认。含规则的批处理可在最近 12 个规则批次内连同规则撤销，原规则已变时拒绝覆盖。系统配置、这次经典菜单实测和 Arke 旧记录分开查看，现代菜单可见性仍标为未知。

**降级前请注意**，旧版本可能无法读取新版数据。需要降级时请使用升级前的完整备份。

**MCP 权限变化**。每次启动默认只读。停止服务后可选择本次运行的权限。标准允许开关、规则和批量应用，高级还允许自定义命令、删除、模板、回滚和其他高影响操作，后者要求 `confirm=true`。命令行使用 `frcm mcp`、`frcm mcp --standard` 或 `frcm mcp --advanced`。请仅向可信客户端授权。单项开关影响多个入口或启用时会解除守护，也需显式确认。使用 `get_guard_health` 只读检查，`check_guard_rules` 会执行现有自动规则。分页需回传上一页的 `revision` 和 `next_offset`（作为 `offset`）。批量应用需回传原动作、ID 集合、预览令牌和确认值。

#### 恢复、升级与 MCP 客户端兼容性

- 如历史出现 **待恢复**，请先保留整个备份目录，从历史打开原批次并确认继续恢复。程序会暂停自动守护写入。恢复只处理仍与记录匹配的项目，遇到身份或数据冲突会停止。不要手动覆盖第三方更新，也不要单独删除 `pending-batch.dat`、规则文件或历史文件。文件与注册表之间没有系统级断电事务。
- 最近 12 个更改规则的批次可联合恢复。拦截次数、运行状态变化不影响恢复，策略或放行状态变化会阻止覆盖。守护事件中的「快照」打开对应记录。缺少开关身份依据的旧快照只供核对，未知来源不进入快捷撤销。
- 已登记其他数据目录时，回原目录关闭登录启动再迁移。旧规则会从仍禁用的菜单学习标记。首次启动时已复活且找不到可靠的精确快照，转为待核实，请重新核对并禁用。机器级屏蔽仍存在时不能单独恢复用户开关。临时放行期间解除规则，须选择「恢复禁用」或「保持启用」。MCP 使用 `remove_guard_rule` 时同时传 `confirm=true` 和 `pass_action=restore` 或 `keep_enabled`。
- **提升 MCP 权限会更换令牌**，请重新复制客户端配置。令牌对整个服务生效。预览和应用必须在同一会话、同一权限下完成，令牌五分钟内有效且只能使用一次。每个会话最多保留 256 份预览。stdio 客户端请保持同一进程。
- HTTP 只读、标准、高级分别提供 15、21、31 项工具，stdio 分别为 15、20、30 项。HTTP 写工具必须额外传入唯一的 `request_id`，使用 8–96 位英文字母、数字、下划线或连字符，建议使用 UUID。它与 JSON-RPC 的 `id` 不同。回复超时，可用相同编号和原参数重试，或用 `get_operation_result` 查询 `running`、`finished`、`unknown`。同一编号不同参数会被拒绝。已完成的请求还需检查 `result.isError`。
- 查询结果只保存在当前服务内存，最多 512 个写请求，超过 64 KiB 的回复仅保留核对提示。停止服务、更换端口或令牌会结束会话。未知状态不代表没有执行，请先核对菜单、规则与历史，切勿直接换号重试。

### 菜单防复活

如果某个软件更新后又把禁用的命令加了回来，可以让菜单守护自动重新禁用，也可以只接收提醒。

1. 找到想长期隐藏的菜单，例如网盘的上传命令。先禁用，再在详情中选择 **自动禁用** 或 **仅提醒**。普通禁用、旧快照和导入预设都不会自动建规则。按扩展标识禁用时，同一扩展提供的多个入口可能一起隐藏。
2. 打开 **设置与关于 → 防复活** 查看规则、最近记录，或立即检查。默认仅在图形界面启动时检查，关闭程序后不监听。开启托盘后关闭窗口会继续监听。单击托盘图标恢复主窗口，右键可选择「打开主窗口」「设置」「立即检查」或「退出」。「设置」直接进入防复活页。「退出」结束本次守护，保留下次登录启动的选择。
3. 自动模式只对身份仍匹配的项目操作，每次先备份，单条规则两次自动尝试间隔至少 5 分钟。发现相关新命令、来源或命令变化时请人工核对。软件更新是否恢复菜单取决于具体版本。主动启用或回滚对应禁用会解除保护，单独解除保护会保留菜单现状。
4. 配置与实际显示分开检查。桌面采样只读取当时打开的经典菜单。在 Arke 看见灰色行时，先重新打开一次菜单。确需清除时先从托盘退出 Arke，选择同名缓存行并二次确认。清理跨类型生效，原始缓存备份在 Arke 目录的 `menu-rows.before-frcm-*.json`。恢复时先退出 Arke，保留当前文件，再用备份副本替换 `menu-rows.json`。不会改变 Arke 的菜单设置。

**登录启动与授权**。手动打开便携版仍需确认 Windows 管理员授权（UAC）。在该管理员窗口内开启托盘和登录启动，程序会注册当前账户的可见计划任务，并将守护副本与规则写入 `Program Files` 下的受保护目录。正常登录后由 Windows 任务计划程序启动到托盘，无需再次确认。只支持当前登录的管理员账户，不保存密码，不更改系统 UAC 设置。组织策略可能限制任务注册或运行。

- 仅在可信的本地固定磁盘目录开启。任务与专用目录使用 `FuckRightClickMenu.Guard-<账户 SID>`，SID 是 Windows 账户的唯一标识。程序仍使用原数据目录保存配置和菜单快照。登录启动的会话会暂停 MCP 自动监听，需使用时从界面手动开启。
- **移动或删除便携版前**，先关闭登录启动，等当前实例完全退出。任务立即移除，规则写回原数据目录的 `backups/guard-v1.dat`。运行中的守护副本由一次性 PowerShell 清理进程在退出后移除。重新打开便携版可以再次开启。旧开发版用户若看到旧登录项提示，先关闭再开启以完成迁移。
- 若 v0.2.0-dev.2 登录守护的托盘没有响应，先将新版解压到单独目录，双击新版唤起旧窗口。必要时从任务栏切回旧窗口。在旧窗口关闭「登录后启动」，再关闭「托盘守护」并退出。保留原便携目录的 `data`，用新版替换原 EXE 后再打开并重新开启这两个选项。
- 守护记录由 Windows 当前账户保护，可能包含本机路径，不随预设导出。开启期间以专用目录中的规则为准。不要把配置或快照放在不可信的共享目录。

**字体与界面渲染**。在「设置与关于 → 外观与语言」可选择默认的平滑模式或原有 GPU 模式。两者使用相同字体、字号与配色，文字边缘的抗锯齿呈现不同。平滑模式使用软件渲染，大屏或高缩放下滚动可能更耗 CPU。完全退出（包括托盘）后重开生效。

**共享屏蔽** 表示这个位置的扩展编号异常，但能从其他位置的同名注册、实际组件和 Windows 屏蔽记录确认它共用一个开关。例如，网盘的文件夹项可能跟随文件项一起屏蔽。请在编号有效的同名项上管理。只读项计入已禁用，不单独开关、删除、建守护规则或导出为预设规则。扫描不会修复注册表。MCP 查询中此类行的 `shared_block_read_only` 为 `true`，`clsid` 保持为空。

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
  - 可将禁用项、Win11 风格、已装模板与自定义项导出为 JSON 方案，防复活规则单独保存在本机。导入时先展示逐项**差异预览**，确认后保存批量快照再应用，失败会尝试恢复并报告结果。
- **内置 MCP 协议（AI Agent 协同）**：
  - 在「设置与关于 → MCP 协议」中可一键启停仅监听本机回环（`127.0.0.1:27182/mcp`）的 **Streamable HTTP MCP Server**（默认关闭），同时配套 CLI `frcm mcp` 提供标准 `stdio` 模式。
  - 默认只读。HTTP 最多提供 40 项工具，stdio 最多提供 38 项工具。注册表和发送到修改仍走快照。只有图形界面可以设置登录启动。
- **纯净绿色便携 & 无边框 Fluent 美学**：
  - 纯原生单文件 `.exe`，不依赖 WebView2，默认不驻留、不自启。运行数据默认保存在同目录 `data/` 下，不可写时使用本地应用数据目录。v0.4.0 在本地固定盘启动标准绿色版时，会在 Program Files 下当前账户的受保护更新目录留存运行副本。每个原目录最多轮换两份，升级备份另计。
  - Windows 11 无边框原生圆角窗口、深浅色自动跟随系统、顶部居中全局搜索、单行筛选与 4 档排序下拉菜单、三档显示密度一键切换（**2–3 列角落开关小卡片 / 舒展单列卡片 / 高密度紧凑列表**）、后台扫描与过渡动画（尊重系统「减弱动态效果」），内置简体中文 / English 双语即时切换。
  - 系统来源标签和详情中的内置保护说明随界面语言切换。英文界面可搜索 `Windows System` 或原始标签 `Windows 系统`。软件名称和自定义菜单名保留原文。

### 快速使用

1. 下载 [FuckRightClickMenu-v0.4.0-win64-portable.zip](https://github.com/EnderBull/fuck-right-click-menu/releases/download/v0.4.0/FuckRightClickMenu-v0.4.0-win64-portable.zip)。绿色版无需安装，包内提供图形界面程序，不含独立命令行工具。
2. 完整解压到仅可信用户可写的文件夹，双击 `FuckRightClickMenu.exe`，按 Windows 提示确认管理员权限。
3. 配置、快照和模板脚本优先放在程序旁的 data 目录，不可写时回退到 %LOCALAPPDATA%\FuckRightClickMenu。程序通过 %LOCALAPPDATA% 下的写锁文件避免多个实例同时写入。GUI 运行时建议通过 HTTP 使用 MCP。支持只读 stdio 查询，标准或高级 stdio 和 CLI 写命令需先退出 GUI。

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

- [项目开发总档.md](https://github.com/EnderBull/fuck-right-click-menu/blob/v0.4.0/%E9%A1%B9%E7%9B%AE%E5%BC%80%E5%8F%91%E6%80%BB%E6%A1%A3.md)：全阶段里程碑与进度台账
- [docs/决策文档.md](https://github.com/EnderBull/fuck-right-click-menu/blob/v0.4.0/docs/%E5%86%B3%E7%AD%96%E6%96%87%E6%A1%A3.md)：产品定位、技术选型与架构决策记录
- [docs/项目规划.md](https://github.com/EnderBull/fuck-right-click-menu/blob/v0.4.0/docs/%E9%A1%B9%E7%9B%AE%E8%A7%84%E5%88%92.md)：总体架构、安全机制与验收标准
- [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)：全部第三方 Rust 依赖 GPL-3.0 合规声明

---

## English

### Overview

**Fuck Right-Click Menu** is a lightweight, portable Windows 10/11 context menu manager built with **Rust** and **Slint**. It gives you full, safe, and reversible control over both classic Windows context menus and Windows 11 modern context menu extensions—without injecting DLL hooks into `explorer.exe`.

**[Download v0.4.0 for Windows x64](https://github.com/EnderBull/fuck-right-click-menu/releases/download/v0.4.0/FuckRightClickMenu-v0.4.0-win64-portable.zip)** · [Release notes](https://github.com/EnderBull/fuck-right-click-menu/releases/tag/v0.4.0)

**First upgrade from v0.2.0, v0.3.0 or an early preview**. Extract the new ZIP separately. Keep the original `data` folder and guard preferences. Finish pending recovery and temporary passes first.

- With sign-in startup enabled, run the new `FuckRightClickMenu.exe` from the separate folder and confirm the original path, version and rule count.
- Otherwise, rename the new program to `FuckRightClickMenu-update.exe` and run it beside the old one. If prompted, exit the old app and select **Retry**.
- Once the independent runtime is active, extract future compatible updates over the original folder and launch the app to confirm.

### What's new in v0.4.0

- **Browse by app** with expandable groups, up to three cards per row and grouped suggestions that show scopes and separate switches. Press or click the middle mouse button and move vertically to scroll continuously.

- **Clean up** offers Light, Daily, Developer and Minimal profiles with no preselection. Paste up to 64 captions to locate ambiguous or shared actions. Compare two samples from the same source. Cached Arke captions and a single classic sample cannot establish modern menu visibility.
- **Guard maintenance** includes 7/30-day event counts, manual review of replacement registrations, and export by rule, app or all. Place a rule archive at `backups/guard-import.frcm`, then preview. Only matching, already disabled entries qualify. Keep exported IDs and names private.
- **In-place updates** with the independent runtime. Keep the tray and sign-in settings enabled. Preserve `data`, extract the trusted ZIP over the original folder, open `FuckRightClickMenu.exe` and confirm. Extraction alone never runs an update. The app hands over the tray, updates the protected sign-in copy if present, and rolls back on failure. MCP stays paused during the new session. Two protected runtime slots per original folder are kept under Program Files, separate from rollback backups.
- **HTTP Suggest** adds `submit_cleanup_proposal` to read-only tools. One list of 1–64 IDs expires after five minutes or a session change. Local review, individual selection, preview and confirmation are required. HTTP exposes 22/23/30/40 tools in Read only/Suggest/Standard/Advanced. Stdio exposes 22/28/38 in Read only/Standard/Advanced.

### Features introduced in v0.3.0

v0.3.0 introduced software grouping, shared-switch previews, reversible batch changes, accepted and previous scan comparisons, watch-only software alerts, timed or session passes, event summaries and separate diagnostic views. Product and embedded signer names are unverified hints. Only exact registrations are eligible for guard writes. Classic popup observations and Arke cache records do not establish modern menu visibility.

If the registered sign-in guard is from a different version, the app blocks changes to rules. Restore the original data copy if downgrading. Quick undo skips guard-related backups. The last 12 batches that changed rules support joint rollback if the relevant rules still match. The last 1,000 events feed 7- and 30-day reports. Timed passes expire while running or on next launch. Session passes end on exit or at the next startup after a crash.

MCP starts read-only. Stop the server before selecting Standard or Advanced for this session. CLI equivalents are `frcm mcp`, `frcm mcp --standard` and `frcm mcp --advanced`. Advanced actions require explicit confirmation. The same applies to toggling shared controls and enabling a protected item. Use `get_guard_health` for a read-only check. Use the returned revision and next offset for pagination. Reuse the exact IDs, action and preview token with confirmation when applying a batch.

#### Recovery and client compatibility

Keep the whole backup directory together. A pending batch pauses automatic changes. Resume from its original history record. A changed identity or unexpected value requires review. Storage across files and the registry is not crash-atomic. Expired rule deltas and legacy switch records without identity evidence are for inspection only. Guard counters may change without preventing joint undo.

Disable sign-in in the original profile before moving. A returned legacy entry without trustworthy marker evidence needs review. Removing a temporary pass requires an explicit outcome. Use `remove_guard_rule` with `confirm=true` and `pass_action` set to `restore` or `keep_enabled`.

Raising access rotates the shared token. Copy the new configuration. Preview and apply in the same session at the same access level, keeping the stdio process alive. Previews expire after five minutes or one use. Only the latest 256 are retained.

HTTP exposes 15, 21 or 31 tools by level. Stdio exposes 15, 20 or 30. Each HTTP write requires a unique `request_id` of 8–96 ASCII letters, digits, underscores or hyphens. Use a UUID distinct from the JSON-RPC ID. Retry with identical arguments and the same request ID or call `get_operation_result`. Check `result.isError` when finished. The service retains 512 writes in memory and replaces results over 64 KiB with a review notice. Changing ports, stopping the listener or rotating the token ends the session. For unknown results, inspect history and current state before issuing another write.

### Menu guard

Disable a menu and select **Auto-block** or **Notify** in its details. Ordinary toggles and imported presets create no rules. A shared extension may affect several menus. Open **Settings → Guard** to check now, review events or remove a rule.

The GUI checks selected entries at startup. With optional tray monitoring enabled, closing the window keeps the guard running. Click the tray icon once to restore the main window. Right-click for **Open main window**, **Settings** (opens Guard), **Check now** or **Exit**. Exiting ends this session and leaves your sign-in preference unchanged.

Automatic attempts require a matching identity, a fresh backup and a five-minute interval per rule. Review unfamiliar replacements manually. Enabling a menu or undoing its disable releases protection. Removing the rule alone leaves the menu unchanged.

**Sign-in startup** is optional. Approve the normal UAC prompt when opening the portable GUI as the signed-in administrator. Enabling startup registers a visible, account-specific scheduled task. Windows normally launches the elevated tray copy without a new prompt at sign-in. No passwords are stored. System policy can prevent this. The task and its protected folder under Program Files use the name `FuckRightClickMenu.Guard-<account SID>`. Active rules live in this folder. Use a trusted fixed drive. Settings and snapshots stay in the original data directory. The scheduled session pauses automatic MCP listening. Enable it manually when needed.

**Before moving or removing the app**, turn off sign-in startup and exit completely. This removes the task and copies rules back. When the installed copy is in use, a one-time PowerShell cleanup process removes it after exit. To migrate a previous development build's login entry, switch it off first, then re-enable it from the portable app.

If the v0.2.0-dev.2 sign-in guard's tray icon is unresponsive, extract the new build separately and run it to reopen the existing window. Select it on the taskbar if necessary. Turn off sign-in startup, then turn off the tray and close the window. Keep the original portable `data` folder. Replace the old portable EXE, launch the updated app there and re-enable both options.

**Text and interface rendering** in Settings offers Smooth (default software rendering) and the original GPU mode. The font, size and colors are unchanged. Software rendering may use more CPU at high resolutions. Exit the tray and reopen the app to apply.

The account-protected `backups/guard-v1.dat` may include local paths. Keep it private. Classic desktop capture only reports the sampled popup. Arke may show stale grey rows. Reopen the menu first. To forget an exact label across types, exit Arke and confirm twice. To restore the cache while Arke is closed, preserve the current file and copy the adjacent `menu-rows.before-frcm-*.json` backup to `menu-rows.json`.

**Blocked (shared)** means a malformed extension ID matches a blocked handler registered under the same name elsewhere. The scanner checks the component and the Windows block list. Manage the block on the item with a valid ID. The read-only row counts as disabled and cannot be toggled, deleted, guarded or exported as a separate preset rule. Scanning leaves the registry intact. MCP returns `shared_block_read_only: true` and a null `clsid` for this row.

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
  - Export disabled items, templates, custom menus and the Windows 11 menu style to JSON. Guard rules stay local. Preview changes before importing. The app saves a batch snapshot and attempts recovery on failure.
- **Built-in MCP Server (AI Agent Ready)**:
  - Opt-in loopback-only (`127.0.0.1:27182/mcp`) **Streamable HTTP MCP Server** inside Settings, plus `frcm mcp` over `stdio`. Both transports default to read-only. The app exposes 40 HTTP tools or 38 stdio tools at Advanced access. Sign-in startup is controlled in the GUI.
- **Single-File Portable & Frameless Fluent UI**:
  - Pure native Rust + Slint executable with zero WebView2 runtime or background service; portable data defaults to `./data/`.
  - Frameless Win11 rounded window, automatic light/dark sync, centered search, single-row filter + sort dropdown, three density views (**2–3 col Grid Cards / Spacious Cards / Compact Table**), smooth animations (respecting Windows reduced-motion), and instant Simplified Chinese / English switching.
  - The system source label and built-in protection messages follow the interface language. In English, search for either `Windows System` or the original label `Windows 系统`. App names and custom menu titles keep their original wording.

### Quick start

Download [FuckRightClickMenu-v0.4.0-win64-portable.zip](https://github.com/EnderBull/fuck-right-click-menu/releases/download/v0.4.0/FuckRightClickMenu-v0.4.0-win64-portable.zip). Extract the full archive to a trusted folder and run `FuckRightClickMenu.exe`. Windows will request administrator privileges. This portable package includes the GUI only. The CLI is available from source.

### Safety and recovery

Keep the executable and data in a trusted folder. If it is unwritable, data falls back to %LOCALAPPDATA%\FuckRightClickMenu. A local profile lock serializes writers. Use HTTP while the GUI is running. The CLI also allows read-only stdio queries. Exit the GUI before using writable stdio sessions or CLI write commands. Protect the plaintext token, backups and scripts. Review preset commands before applying them.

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
