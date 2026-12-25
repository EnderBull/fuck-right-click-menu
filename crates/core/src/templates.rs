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
/// strictly bound as literal strings (`param([string]$TargetPath)`) with zero code injection risk.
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
                "param([string]$TargetPath)\r\n\
                 if ($TargetPath) {\r\n\
                 \t$clean = $TargetPath.TrimEnd('\"')\r\n\
                 \tSet-Clipboard -Value $clean\r\n\
                 }\r\n"
                    .to_string(),
            ),
            entries: vec![
                TemplateEntrySpec {
                    scope: MenuScope::AllFiles,
                    command: r#"powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{{SCRIPT_PATH}}" "%1""#.to_string(),
                    icon_location: Some(r"imageres.dll,-5302".to_string()),
                    extended_shift_only: false,
                    position: CustomMenuPosition::Default,
                },
                TemplateEntrySpec {
                    scope: MenuScope::Directory,
                    command: r#"powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{{SCRIPT_PATH}}" "%1""#.to_string(),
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
                "param([string]$TargetPath)\r\n\
                 if ($TargetPath) {\r\n\
                 \t$clean = $TargetPath.TrimEnd('\"')\r\n\
                 \t$name = Split-Path -Leaf -- $clean\r\n\
                 \tif ($name) { Set-Clipboard -Value $name }\r\n\
                 }\r\n"
                    .to_string(),
            ),
            entries: vec![
                TemplateEntrySpec {
                    scope: MenuScope::AllFiles,
                    command: r#"powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{{SCRIPT_PATH}}" "%1""#.to_string(),
                    icon_location: Some(r"shell32.dll,-16763".to_string()),
                    extended_shift_only: false,
                    position: CustomMenuPosition::Default,
                },
                TemplateEntrySpec {
                    scope: MenuScope::Directory,
                    command: r#"powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{{SCRIPT_PATH}}" "%1""#.to_string(),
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
                command: r#"notepad.exe "%1""#.to_string(),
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
                "param([string]$TargetDir)\r\n\
                 if (-not $TargetDir) { exit 0 }\r\n\
                 $dir = $TargetDir.TrimEnd('\"')\r\n\
                 if (Get-Command wt.exe -ErrorAction SilentlyContinue) {\r\n\
                 \tStart-Process wt.exe -WorkingDirectory $dir -ArgumentList '-d', '.'\r\n\
                 } else {\r\n\
                 \tStart-Process powershell.exe -WorkingDirectory $dir\r\n\
                 }\r\n"
                    .to_string(),
            ),
            entries: vec![
                TemplateEntrySpec {
                    scope: MenuScope::Directory,
                    command: r#"powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{{SCRIPT_PATH}}" "%V""#.to_string(),
                    icon_location: Some(r"powershell.exe,0".to_string()),
                    extended_shift_only: false,
                    position: CustomMenuPosition::Default,
                },
                TemplateEntrySpec {
                    scope: MenuScope::DirectoryBackground,
                    command: r#"powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{{SCRIPT_PATH}}" "%V""#.to_string(),
                    icon_location: Some(r"powershell.exe,0".to_string()),
                    extended_shift_only: false,
                    position: CustomMenuPosition::Default,
                },
                TemplateEntrySpec {
                    scope: MenuScope::DesktopBackground,
                    command: r#"powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{{SCRIPT_PATH}}" "%V""#.to_string(),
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
            desc_zh: "在当前目录空白或桌面空白处一键拉起管理员权限的 Windows Terminal / PowerShell。".to_string(),
            desc_en: "Launch an elevated Administrator terminal at the current folder or desktop.".to_string(),
            category: TemplateCategory::Terminal,
            shift_only_by_default: false,
            helper_script: Some(
                "param([string]$TargetDir)\r\n\
                 if (-not $TargetDir) { exit 0 }\r\n\
                 $dir = $TargetDir.TrimEnd('\"')\r\n\
                 $escaped = $dir.Replace(\"'\", \"''\")\r\n\
                 $cmd = \"Set-Location -LiteralPath '$escaped'\"\r\n\
                 $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($cmd))\r\n\
                 if (Get-Command wt.exe -ErrorAction SilentlyContinue) {\r\n\
                 \tStart-Process wt.exe -Verb RunAs -ArgumentList @('powershell.exe', '-NoExit', '-EncodedCommand', $encoded)\r\n\
                 } else {\r\n\
                 \tStart-Process powershell.exe -Verb RunAs -ArgumentList @('-NoExit', '-EncodedCommand', $encoded)\r\n\
                 }\r\n"
                    .to_string(),
            ),
            entries: vec![
                TemplateEntrySpec {
                    scope: MenuScope::DirectoryBackground,
                    command: r#"powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{{SCRIPT_PATH}}" "%V""#.to_string(),
                    icon_location: Some(r"imageres.dll,-78".to_string()),
                    extended_shift_only: false,
                    position: CustomMenuPosition::Default,
                },
                TemplateEntrySpec {
                    scope: MenuScope::DesktopBackground,
                    command: r#"powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{{SCRIPT_PATH}}" "%V""#.to_string(),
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
            helper_script: None,
            entries: vec![
                TemplateEntrySpec {
                    scope: MenuScope::Directory,
                    command: r#"cmd.exe /s /k "pushd "%V"""#.to_string(),
                    icon_location: Some(r"cmd.exe,0".to_string()),
                    extended_shift_only: false,
                    position: CustomMenuPosition::Default,
                },
                TemplateEntrySpec {
                    scope: MenuScope::DirectoryBackground,
                    command: r#"cmd.exe /s /k "pushd "%V"""#.to_string(),
                    icon_location: Some(r"cmd.exe,0".to_string()),
                    extended_shift_only: false,
                    position: CustomMenuPosition::Default,
                },
                TemplateEntrySpec {
                    scope: MenuScope::DesktopBackground,
                    command: r#"cmd.exe /s /k "pushd "%V"""#.to_string(),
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
                "param([string]$TargetPath)\r\n\
                 if (-not $TargetPath) { exit 0 }\r\n\
                 $clean = $TargetPath.TrimEnd('\"')\r\n\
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
                command: r#"powershell.exe -NoProfile -ExecutionPolicy Bypass -File "{{SCRIPT_PATH}}" "%1""#.to_string(),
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
                "param([string]$TargetDir)\r\n\
                 if (-not $TargetDir) { exit 0 }\r\n\
                 $dir = $TargetDir.TrimEnd('\"')\r\n\
                 if (-not (Test-Path -LiteralPath $dir -PathType Container)) { exit 0 }\r\n\
                 Write-Host ('Target / 目标目录: ' + $dir) -ForegroundColor Yellow\r\n\
                 $ans = Read-Host 'Type Y to permanently empty all items inside / 输入 Y 确认清空'\r\n\
                 if ($ans -eq 'Y' -or $ans -eq 'y') {\r\n\
                 \tGet-ChildItem -LiteralPath $dir -Force | Remove-Item -Recurse -Force\r\n\
                 \tWrite-Host 'Done / 已清空' -ForegroundColor Green\r\n\
                 \tStart-Sleep -Seconds 1\r\n\
                 }\r\n"
                    .to_string(),
            ),
            entries: vec![TemplateEntrySpec {
                scope: MenuScope::Directory,
                command: r#"powershell.exe -NoProfile -ExecutionPolicy Bypass -File "{{SCRIPT_PATH}}" "%1""#.to_string(),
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
pub fn template_install_state(template: &MenuTemplate, report: &ScanReport) -> TemplateInstallState {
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
