use crate::model::{CustomMenuPosition, MenuKind, MenuScope, ScanReport};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Prefix used for all registry subkeys created by built-in practical templates
/// under `HKCU\Software\Classes\<scope>\shell\frcm_tpl_<id>`.
pub const TEMPLATE_KEY_PREFIX: &str = "frcm_tpl_";

/// Placeholder replaced with the resolved portable `.ps1` script path when installing
/// PowerShell `-File` templates. Using `-File` guarantees PowerShell treats target file
/// paths strictly as literal string parameters with zero command-injection risk.
pub const SCRIPT_PATH_PLACEHOLDER: &str = "{{SCRIPT_PATH}}";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemplateCategory {
    Clipboard,
    Terminal,
    Utility,
}

impl TemplateCategory {
    pub fn label(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::Clipboard, true) => "剪贴板效率",
            (Self::Clipboard, false) => "Clipboard",
            (Self::Terminal, true) => "终端与命令行",
            (Self::Terminal, false) => "Terminal & Shell",
            (Self::Utility, true) => "文件与工具",
            (Self::Utility, false) => "File Utilities",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemplateInstallState {
    NotInstalled,
    Partial,
    Installed,
}

impl TemplateInstallState {
    pub fn is_installed(self) -> bool {
        self == Self::Installed
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TemplateEntrySpec {
    pub scope: MenuScope,
    pub command: String,
    pub icon_location: Option<String>,
    pub extended_shift_only: bool,
    pub position: CustomMenuPosition,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MenuTemplate {
    pub id: String,
    pub name_zh: String,
    pub name_en: String,
    pub desc_zh: String,
    pub desc_en: String,
    pub category: TemplateCategory,
    pub shift_only_by_default: bool,
    /// Optional PowerShell helper script written into `<data_dir>/scripts/frcm_tpl_<id>.ps1`
    /// and invoked via `powershell.exe -File <script> "%1"` so arbitrary filenames (including
    /// `;`, `$()`, quotes, and spaces) are strictly passed as literal strings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_script: Option<String>,
    pub entries: Vec<TemplateEntrySpec>,
}

impl MenuTemplate {
    pub fn registry_key_name(&self) -> String {
        format!("{TEMPLATE_KEY_PREFIX}{}", self.id)
    }

    pub fn script_file_name(&self) -> Option<String> {
        self.helper_script
            .as_ref()
            .map(|_| format!("{TEMPLATE_KEY_PREFIX}{}.ps1", self.id))
    }

    /// Resolves `{{SCRIPT_PATH}}` inside an entry's command template using `scripts_dir`.
    pub fn resolve_command(&self, raw_cmd: &str, scripts_dir: Option<&Path>) -> String {
        if !raw_cmd.contains(SCRIPT_PATH_PLACEHOLDER) {
            return raw_cmd.to_string();
        }
        let file_name = self
            .script_file_name()
            .unwrap_or_else(|| format!("{TEMPLATE_KEY_PREFIX}{}.ps1", self.id));
        let full = match scripts_dir {
            Some(dir) => dir.join(&file_name).to_string_lossy().to_string(),
            None => format!(r"scripts\{file_name}"),
        };
        raw_cmd.replace(SCRIPT_PATH_PLACEHOLDER, &full)
    }

    pub fn display_name(&self, zh: bool) -> &str {
        if zh {
            &self.name_zh
        } else {
            &self.name_en
        }
    }

    pub fn description(&self, zh: bool) -> &str {
        if zh {
            &self.desc_zh
        } else {
            &self.desc_en
        }
    }

    pub fn scopes_summary(&self, zh: bool) -> String {
        self.entries
            .iter()
            .map(|e| {
                if zh {
                    e.scope.label_zh()
                } else {
                    match e.scope {
                        MenuScope::AllFiles => "All Files",
                        MenuScope::Directory => "Folders",
                        MenuScope::DirectoryBackground => "Folder Bg",
                        MenuScope::DesktopBackground => "Desktop",
                        other => other.as_str(),
                    }
                }
            })
            .collect::<Vec<_>>()
            .join(" / ")
    }
}

/// Validates that a helper script filename is strictly a safe bare filename (`frcm_tpl_*.ps1`)
/// with no path separators or traversal segments.
pub fn is_safe_template_script_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".ps1") else {
        return false;
    };
    stem.starts_with(TEMPLATE_KEY_PREFIX)
        && stem.len() > TEMPLATE_KEY_PREFIX.len()
        && stem.len() <= 96
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Extracts the template ID if a classic shell subkey name belongs to a built-in template.
pub fn template_id_from_key_name(raw_name: &str) -> Option<String> {
    let lower = raw_name.trim().to_ascii_lowercase();
    lower
        .strip_prefix(TEMPLATE_KEY_PREFIX)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Returns the curated library of zero-dependency, Windows-native practical context menu templates.
/// Every PowerShell-based template invokes a dedicated `-File` script so Explorer arguments are
/// strictly bound as literal strings (`param([string]$TargetPath)`) without interpolating Explorer arguments into source.
pub fn builtin_templates() -> Vec<MenuTemplate> {
    vec![
        MenuTemplate {
            id: "copy_full_path".to_string(),
            name_zh: "复制完整路径".to_string(),
            name_en: "Copy Full Path".to_string(),
            desc_zh: "无需按住 Shift，右键文件或文件夹即可直接复制完整路径到剪贴板（完整支持中文、空格与特殊符号）。".to_string(),
            desc_en: "Copy the full file or folder path straight to the clipboard without holding Shift (safe for spaces and special characters).".to_string(),
            category: TemplateCategory::Clipboard,
            shift_only_by_default: false,
            helper_script: Some(
                "param([string]$TargetPath)\r\n$ErrorActionPreference = 'Stop'\r\nif (-not $TargetPath.EndsWith('|')) { exit 1 }\r\n\
                 if ($TargetPath) {\r\n\
                 \t$clean = $TargetPath.Substring(0,$TargetPath.Length-1)\r\n\
                 \tSet-Clipboard -Value $clean\r\n\
                 }\r\n"
                    .to_string(),
            ),
            entries: vec![
                TemplateEntrySpec {
                    scope: MenuScope::AllFiles,
                    command: r#""%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{{SCRIPT_PATH}}" "%1|""#.to_string(),
                    icon_location: Some(r"imageres.dll,-5302".to_string()),
                    extended_shift_only: false,
                    position: CustomMenuPosition::Default,
                },
                TemplateEntrySpec {
                    scope: MenuScope::Directory,
                    command: r#""%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{{SCRIPT_PATH}}" "%1|""#.to_string(),
                    icon_location: Some(r"imageres.dll,-5302".to_string()),
                    extended_shift_only: false,
                    position: CustomMenuPosition::Default,
                },
            ],
        },
        MenuTemplate {
            id: "copy_file_name".to_string(),
            name_zh: "复制文件名".to_string(),
            name_en: "Copy File Name".to_string(),
            desc_zh: "仅提取并复制当前文件或文件夹的名称（不含上级目录路径），便于快速整理文档与写代码引用。".to_string(),
            desc_en: "Copy only the file or folder name (without parent path) to the clipboard.".to_string(),
            category: TemplateCategory::Clipboard,
            shift_only_by_default: false,
            helper_script: Some(
                "param([string]$TargetPath)\r\n$ErrorActionPreference = 'Stop'\r\nif (-not $TargetPath.EndsWith('|')) { exit 1 }\r\n\
                 if ($TargetPath) {\r\n\
                 \t$clean = $TargetPath.Substring(0,$TargetPath.Length-1)\r\n\
                 \t$name = Split-Path -Leaf -- $clean\r\n\
                 \tif ($name) { Set-Clipboard -Value $name }\r\n\
                 }\r\n"
                    .to_string(),
            ),
            entries: vec![
                TemplateEntrySpec {
                    scope: MenuScope::AllFiles,
                    command: r#""%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{{SCRIPT_PATH}}" "%1|""#.to_string(),
                    icon_location: Some(r"shell32.dll,-16763".to_string()),
                    extended_shift_only: false,
                    position: CustomMenuPosition::Default,
                },
                TemplateEntrySpec {
                    scope: MenuScope::Directory,
                    command: r#""%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{{SCRIPT_PATH}}" "%1|""#.to_string(),
                    icon_location: Some(r"shell32.dll,-16763".to_string()),
                    extended_shift_only: false,
                    position: CustomMenuPosition::Default,
                },
            ],
        },
        MenuTemplate {
            id: "open_in_notepad".to_string(),
            name_zh: "用记事本打开".to_string(),
            name_en: "Open with Notepad".to_string(),
            desc_zh: "为任意类型文件（含无后缀配置文件、日志、脚本）添加直达记事本的右键入口，省去反复选打开方式。".to_string(),
            desc_en: "Open any file directly in Windows Notepad without going through Open With.".to_string(),
            category: TemplateCategory::Utility,
            shift_only_by_default: false,
            helper_script: None,
            entries: vec![TemplateEntrySpec {
                scope: MenuScope::AllFiles,
                command: r#""%SystemRoot%\System32\notepad.exe" "%1""#.to_string(),
                icon_location: Some(r"notepad.exe,0".to_string()),
                extended_shift_only: false,
                position: CustomMenuPosition::Default,
            }],
        },
        MenuTemplate {
            id: "open_terminal_here".to_string(),
            name_zh: "在此处打开终端".to_string(),
            name_en: "Open Terminal Here".to_string(),
            desc_zh: "在文件夹、目录空白或桌面空白处右键直接打开终端；自动优先使用 Windows Terminal，未安装时回退至 PowerShell。".to_string(),
            desc_en: "Open Windows Terminal (or PowerShell fallback) directly in the target directory.".to_string(),
            category: TemplateCategory::Terminal,
            shift_only_by_default: false,
            helper_script: Some(
                "param([string]$TargetDir)\r\n$ErrorActionPreference = 'Stop'\r\nif (-not $TargetDir.EndsWith('|')) { exit 1 }\r\n\
                 if (-not $TargetDir) { exit 0 }\r\n\
                 $dir = $TargetDir.Substring(0,$TargetDir.Length-1)\r\n\
                 $start=New-Object System.Diagnostics.ProcessStartInfo\r\n\
                 $start.WorkingDirectory=$dir\r\n\
                 $start.UseShellExecute=$true\r\n\
                 $wt=Join-Path $env:LOCALAPPDATA 'Microsoft\\WindowsApps\\wt.exe'\r\n\
                 $ps=Join-Path $PSHOME 'powershell.exe'\r\n\
                 $psArgs='-NoProfile -NoExit -Command \"Set-Location -LiteralPath ([Environment]::CurrentDirectory)\"'\r\n\
                 if ([IO.File]::Exists($wt)) {\r\n\
                     $start.FileName=$wt\r\n\
                     $start.Arguments='-d .'\r\n\
                     if ($dir.Contains('[') -or $dir.Contains(']')) {\r\n\
                         $start.Arguments += ' \"' + $ps + '\" ' + $psArgs\r\n\
                     }\r\n\
                     # The wrapper may itself own the last tab. Keep it alive for the wt.exe handoff.\r\n\
                     $launcher=$null\r\n\
                     try {\r\n\
                         $launcher=[Diagnostics.Process]::Start($start)\r\n\
                         if (!$launcher -or !$launcher.WaitForExit(2500) -or $launcher.ExitCode -eq 0) { return }\r\n\
                     } catch [System.ComponentModel.Win32Exception] {\r\n\
                         if ($_.Exception.NativeErrorCode -notin 2,3) { throw }\r\n\
                     } finally {\r\n\
                         if ($launcher) { $launcher.Dispose() }\r\n\
                     }\r\n\
                 }\r\n\
                 $start.FileName=$ps\r\n\
                 $start.Arguments=$psArgs\r\n\
                 [void][Diagnostics.Process]::Start($start)\r\n"
                    .to_string(),
            ),
            entries: vec![
                TemplateEntrySpec {
                    scope: MenuScope::Directory,
                    command: r#""%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{{SCRIPT_PATH}}" "%V|""#.to_string(),
                    icon_location: Some(r"powershell.exe,0".to_string()),
                    extended_shift_only: false,
                    position: CustomMenuPosition::Default,
                },
                TemplateEntrySpec {
                    scope: MenuScope::DirectoryBackground,
                    command: r#""%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{{SCRIPT_PATH}}" "%V|""#.to_string(),
                    icon_location: Some(r"powershell.exe,0".to_string()),
                    extended_shift_only: false,
                    position: CustomMenuPosition::Default,
                },
                TemplateEntrySpec {
                    scope: MenuScope::DesktopBackground,
                    command: r#""%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{{SCRIPT_PATH}}" "%V|""#.to_string(),
                    icon_location: Some(r"powershell.exe,0".to_string()),
                    extended_shift_only: false,
                    position: CustomMenuPosition::Default,
                },
            ],
        },
        MenuTemplate {
            id: "open_admin_terminal".to_string(),
            name_zh: "以管理员身份打开终端".to_string(),
            name_en: "Open Admin Terminal Here".to_string(),
            desc_zh: "在当前目录空白或桌面空白处一键拉起管理员权限的 PowerShell。".to_string(),
            desc_en: "Launch an elevated Administrator terminal at the current folder or desktop.".to_string(),
            category: TemplateCategory::Terminal,
            shift_only_by_default: false,
            helper_script: Some(
                "param([string]$TargetDir)\r\n$ErrorActionPreference = 'Stop'\r\nif (-not $TargetDir.EndsWith('|')) { exit 1 }\r\n\
                 if (-not $TargetDir) { exit 0 }\r\n\
                 $dir = $TargetDir.Substring(0,$TargetDir.Length-1)\r\n\
                 $ps = Join-Path $PSHOME 'powershell.exe'\r\n\
                 $start=New-Object System.Diagnostics.ProcessStartInfo\r\n\
                 $start.WorkingDirectory=$dir\r\n\
                 $start.UseShellExecute=$true\r\n\
                 $start.FileName=$ps; $start.Verb='runas'; $start.Arguments='-NoProfile -NoExit -Command \"Set-Location -LiteralPath ([Environment]::CurrentDirectory)\"'\r\n\
                 [void][Diagnostics.Process]::Start($start)\r\n"
                    .to_string(),
            ),
            entries: vec![
                TemplateEntrySpec {
                    scope: MenuScope::DirectoryBackground,
                    command: r#""%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{{SCRIPT_PATH}}" "%V|""#.to_string(),
                    icon_location: Some(r"imageres.dll,-78".to_string()),
                    extended_shift_only: false,
                    position: CustomMenuPosition::Default,
                },
                TemplateEntrySpec {
                    scope: MenuScope::DesktopBackground,
                    command: r#""%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{{SCRIPT_PATH}}" "%V|""#.to_string(),
                    icon_location: Some(r"imageres.dll,-78".to_string()),
                    extended_shift_only: false,
                    position: CustomMenuPosition::Default,
                },
            ],
        },
        MenuTemplate {
            id: "open_cmd_here".to_string(),
            name_zh: "在此处打开命令提示符 (CMD)".to_string(),
            name_en: "Open Command Prompt (CMD) Here".to_string(),
            desc_zh: "在文件夹、目录空白或桌面空白处右键快速启动经典 CMD 并自动切换至目标路径。".to_string(),
            desc_en: "Open classic Command Prompt (cmd.exe) directly inside the selected folder.".to_string(),
            category: TemplateCategory::Terminal,
            shift_only_by_default: false,
            helper_script: Some("param([string]$TargetDir)\r\n$ErrorActionPreference='Stop'\r\n\
                 if (-not $TargetDir.EndsWith('|')) { exit 1 }\r\n\
                 $dir=$TargetDir.Substring(0,$TargetDir.Length-1)\r\n\
                 $start=New-Object System.Diagnostics.ProcessStartInfo\r\n\
                 $start.WorkingDirectory=$dir\r\n\
                 $start.UseShellExecute=$true\r\n\
                 $start.FileName=Join-Path ([Environment]::SystemDirectory) 'cmd.exe'; $start.Arguments='/d /k'\r\n\
                 [void][Diagnostics.Process]::Start($start)\r\n".to_string()),
            entries: vec![
                TemplateEntrySpec {
                    scope: MenuScope::Directory,
                    command: r#""%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{{SCRIPT_PATH}}" "%V|""#.to_string(),
                    icon_location: Some(r"cmd.exe,0".to_string()),
                    extended_shift_only: false,
                    position: CustomMenuPosition::Default,
                },
                TemplateEntrySpec {
                    scope: MenuScope::DirectoryBackground,
                    command: r#""%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{{SCRIPT_PATH}}" "%V|""#.to_string(),
                    icon_location: Some(r"cmd.exe,0".to_string()),
                    extended_shift_only: false,
                    position: CustomMenuPosition::Default,
                },
                TemplateEntrySpec {
                    scope: MenuScope::DesktopBackground,
                    command: r#""%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{{SCRIPT_PATH}}" "%V|""#.to_string(),
                    icon_location: Some(r"cmd.exe,0".to_string()),
                    extended_shift_only: false,
                    position: CustomMenuPosition::Default,
                },
            ],
        },
        MenuTemplate {
            id: "compute_sha256".to_string(),
            name_zh: "计算 SHA-256 校验值".to_string(),
            name_en: "Compute SHA-256 Hash".to_string(),
            desc_zh: "右键任意文件立即计算 SHA-256 哈希值，自动复制到剪贴板并在窗口展示结果便于核对下载包。".to_string(),
            desc_en: "Calculate a file's SHA-256 hash, copy it to the clipboard, and display it in a console window.".to_string(),
            category: TemplateCategory::Utility,
            shift_only_by_default: false,
            helper_script: Some(
                "param([string]$TargetPath)\r\n$ErrorActionPreference = 'Stop'\r\nif (-not $TargetPath.EndsWith('|')) { exit 1 }\r\n\
                 if (-not $TargetPath) { exit 0 }\r\n\
                 $clean = $TargetPath.Substring(0,$TargetPath.Length-1)\r\n\
                 $h = (Get-FileHash -LiteralPath $clean -Algorithm SHA256).Hash\r\n\
                 Set-Clipboard -Value $h\r\n\
                 Write-Host ('File:   ' + $clean)\r\n\
                 Write-Host ('SHA256: ' + $h) -ForegroundColor Cyan\r\n\
                 Write-Host '(Copied to clipboard / 已自动复制到剪贴板)' -ForegroundColor Green\r\n\
                 Read-Host 'Press Enter to close / 按回车键关闭窗口' | Out-Null\r\n"
                    .to_string(),
            ),
            entries: vec![TemplateEntrySpec {
                scope: MenuScope::AllFiles,
                command: r#""%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "{{SCRIPT_PATH}}" "%1|""#.to_string(),
                icon_location: Some(r"imageres.dll,-5356".to_string()),
                extended_shift_only: false,
                position: CustomMenuPosition::Default,
            }],
        },
        MenuTemplate {
            id: "empty_folder_contents".to_string(),
            name_zh: "清空文件夹内容（需确认）".to_string(),
            name_en: "Empty Folder Contents (Confirm)".to_string(),
            desc_zh: "保留文件夹本身并清空内部全部子项；默认仅按住 Shift 右键时显示，且执行前须手动输入 Y 确认以防误删。".to_string(),
            desc_en: "Delete all contents inside a folder while keeping the folder itself. Shift-only by default with explicit Y confirmation.".to_string(),
            category: TemplateCategory::Utility,
            shift_only_by_default: true,
            helper_script: Some(
                "param([string]$TargetDir)\r\n$ErrorActionPreference = 'Stop'\r\nif (-not $TargetDir.EndsWith('|')) { exit 1 }\r\n\
                 if (-not $TargetDir) { exit 0 }\r\n\
                 $dir = $TargetDir.Substring(0,$TargetDir.Length-1)\r\n\
                 function Check-Local([string]$p) {\r\n\
                   $x = Get-Item -LiteralPath $p -Force\r\n\
                   if (!$x.PSIsContainer -or !$x.Parent -or $x.FullName.StartsWith('\\\\')) { throw 'Unsafe directory' }\r\n\
                   $full = $x.FullName\r\n\
                   foreach ($sys in @($env:windir,${env:ProgramFiles(x86)},$env:ProgramFiles,$env:ProgramData,$env:USERPROFILE,$env:PUBLIC)) {\r\n\
                     if ($sys -and ($full -eq $sys -or $sys.StartsWith($full+'\\',[StringComparison]::OrdinalIgnoreCase) -or ($sys -ne $env:USERPROFILE -and $full.StartsWith($sys+'\\',[StringComparison]::OrdinalIgnoreCase)))) { throw 'Protected directory' }\r\n\
                   }\r\n\
                   while ($x) { if ($x.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Link refused' }; $x=$x.Parent }\r\n\
                   return $full\r\n\
                 }\r\n\
                 function List-Safe([string]$p) {\r\n\
                   foreach ($child in (Get-ChildItem -Force -LiteralPath (Check-Local $p))) {\r\n\
                     if ($child.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Link refused' }\r\n\
                     if ($child.PSIsContainer) { List-Safe $child.FullName }\r\n\
                     $child\r\n\
                   }\r\n\
                 }\r\n\
                 $dir=Check-Local $dir\r\n\
                 $items=@(List-Safe $dir)\r\n\
                 Write-Host $dir $items.Count\r\n\
                 if ((Read-Host 'Permanently remove listed contents? Type Y') -ne 'Y') { exit }\r\n\
                 foreach ($item in $items) {\r\n\
                   $null=Check-Local ([IO.Path]::GetDirectoryName($item.FullName))\r\n\
                   if ([IO.File]::GetAttributes($item.FullName) -band [IO.FileAttributes]::ReparsePoint) { throw 'Link refused' }\r\n\
                   if ($item.PSIsContainer) { [IO.Directory]::Delete($item.FullName,$false) } else { [IO.File]::Delete($item.FullName) }\r\n\
                 }\r\n\
                 Write-Host 'Done / 已清空'\r\n"
                    .to_string(),
            ),
            entries: vec![TemplateEntrySpec {
                scope: MenuScope::Directory,
                command: r#""%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "{{SCRIPT_PATH}}" "%1|""#.to_string(),
                icon_location: Some(r"imageres.dll,-55".to_string()),
                extended_shift_only: true,
                position: CustomMenuPosition::Bottom,
            }],
        },
    ]
}

pub fn find_template(id: &str) -> Option<MenuTemplate> {
    let needle = id.trim().to_ascii_lowercase();
    builtin_templates()
        .into_iter()
        .find(|t| t.id.eq_ignore_ascii_case(&needle))
}

/// Inspects a scan report and determines whether a built-in template is installed across its scopes.
pub fn template_install_state(
    template: &MenuTemplate,
    report: &ScanReport,
) -> TemplateInstallState {
    let key_name = template.registry_key_name();
    let total = template.entries.len();
    if total == 0 {
        return TemplateInstallState::NotInstalled;
    }
    let mut matched = 0usize;
    for spec in &template.entries {
        let found = report.entries.iter().any(|e| {
            e.kind == MenuKind::ClassicShell
                && e.scope == spec.scope
                && e.raw_name.eq_ignore_ascii_case(&key_name)
                && e.status.is_enabled()
        });
        if found {
            matched += 1;
        }
    }
    if matched == 0 {
        TemplateInstallState::NotInstalled
    } else if matched == total {
        TemplateInstallState::Installed
    } else {
        TemplateInstallState::Partial
    }
}

/// Lists all built-in template IDs currently installed in the given scan report.
pub fn installed_template_ids(report: &ScanReport) -> Vec<String> {
    builtin_templates()
        .into_iter()
        .filter(|t| template_install_state(t, report) != TemplateInstallState::NotInstalled)
        .map(|t| t.id)
        .collect()
}

#[test]
fn explorer_paths_are_data() {
    let templates = builtin_templates();
    assert_eq!(
        templates
            .iter()
            .filter(|t| t.helper_script.is_some())
            .count(),
        7
    );
    for t in templates {
        if let Some(body) = t.helper_script {
            assert!(body.contains(".EndsWith('|')"));
            assert!(!body.contains("Invoke-Expression"));
            assert!(!body.contains("TrimEnd"));
            for entry in t.entries {
                assert!(entry.command.ends_with("\"%V|\"") || entry.command.ends_with("\"%1|\""));
            }
            if t.id == "empty_folder_contents" {
                assert!(body.contains("ReparsePoint") && body.contains("!$x.Parent"));
                assert!(!body.contains("Remove-Item"));
            }
        }
    }
}

#[test]
fn terminals_launch_visible_sessions_without_interpolating_paths() {
    for id in ["open_cmd_here", "open_terminal_here", "open_admin_terminal"] {
        let template = find_template(id).unwrap();
        let script = template.helper_script.unwrap();
        // The wrapper runs hidden. Inheriting its console leaves CMD and
        // the PowerShell fallback alive without an interactive window.
        assert!(script.contains("$start.UseShellExecute=$true"));
        assert!(script.contains("$start.WorkingDirectory=$dir"));
        if id != "open_cmd_here" {
            // Windows PowerShell 5.1 can resolve a startup directory containing
            // brackets as a wildcard. The process directory is still literal.
            assert!(script.contains("Set-Location -LiteralPath ([Environment]::CurrentDirectory)"));
        }
        for line in script
            .lines()
            .filter(|line| line.contains("$start.Arguments"))
        {
            assert!(!line.contains("$dir") && !line.contains("$TargetDir"));
        }
        assert!(template
            .entries
            .iter()
            .all(|e| e.command.ends_with("\"%V|\"")));
    }
}

#[test]
fn windows_terminal_preserves_default_profile_except_for_bracket_paths() {
    let script = find_template("open_terminal_here")
        .unwrap()
        .helper_script
        .unwrap();
    let (terminal, fallback) = script.split_once("$start.FileName=$ps").unwrap();
    let (default, brackets) = terminal
        .split_once("if ($dir.Contains('[') -or $dir.Contains(']')) {")
        .unwrap();
    assert!(default.contains("$start.Arguments='-d .'\r\n"));
    assert!(!default.contains("$start.Arguments +="));
    assert!(brackets.contains(r#"$start.Arguments += ' "' + $ps + '" ' + $psArgs"#));
    assert!(fallback.contains("$start.Arguments=$psArgs"));
    assert!(script.contains(
        r#"$psArgs='-NoProfile -NoExit -Command "Set-Location -LiteralPath ([Environment]::CurrentDirectory)"'"#
    ));
}

#[test]
fn terminal_handoff_waits_only_for_the_alias_and_never_retries_an_inflight_launch() {
    let script = find_template("open_terminal_here")
        .unwrap()
        .helper_script
        .unwrap();
    let (wt, fallback) = script.split_once("$start.FileName=$ps").unwrap();
    assert_eq!(wt.matches("::Start($start)").count(), 1);
    assert!(wt.contains(
        "if (!$launcher -or !$launcher.WaitForExit(2500) -or $launcher.ExitCode -eq 0) { return }"
    ));
    assert!(wt.contains("$launcher.Dispose()"));
    assert!(!fallback.contains("WaitForExit"));
    assert_eq!(fallback.matches("::Start($start)").count(), 1);
    assert!(!script.contains(".Kill("));
}
