use crate::model::{MenuKind, ProtectionLevel};

const CORE_HANDLER: &str = "Windows 系统核心右键组件，默认锁定防止破坏基础操作";
const CORE_VERB: &str = "Windows 系统核心文件命令，默认锁定防止误操作";
const OPTIONAL_VERB: &str = "Windows 系统自带可选命令";
const OPTIONAL_HANDLER: &str = "Windows 系统自带可选右键功能，可谨慎禁用";
const INBOX_EXTENSION: &str = "Windows 预装应用提供的现代右键扩展";
const CORE_COMMAND: &str = "系统核心命令";
const SYSTEM_PATH: &str = "目标位于 Windows 系统目录，属于系统内置组件";
pub(crate) const SHELL_NEW_REASON: &str = "常见系统默认新建文件类型";
pub(crate) const SHARED_BLOCK_REASON: &str =
    "此处的扩展编号不完整。请在编号有效的同名菜单项中管理共享屏蔽。";

/// Translate only built-in explanations. Reports keep their original strings.
pub fn localized_protection_reason(reason: &str, zh: bool) -> &str {
    if zh {
        return reason;
    }
    match reason {
        CORE_HANDLER => "Locked to protect essential Windows context menu functions.",
        CORE_VERB => "Locked to protect essential Windows file operations.",
        OPTIONAL_VERB => "Optional Windows command.",
        OPTIONAL_HANDLER => "Optional Windows menu item. Disable with care.",
        INBOX_EXTENSION => "Modern menu extension from a preinstalled Windows app.",
        CORE_COMMAND => "Essential Windows command.",
        SYSTEM_PATH => "Built-in component in a Windows system directory.",
        SHELL_NEW_REASON => "Standard file type in the Windows New menu.",
        SHARED_BLOCK_REASON => "Invalid extension ID here. Manage the shared block on the same-named item with a valid ID.",
        _ => reason,
    }
}

const CRITICAL_SHELL_VERBS: &[&str] = &[
    "open",
    "openas",
    "opennewprocess",
    "opennewwindow",
    "explore",
    "find",
    "copy",
    "cut",
    "paste",
    "delete",
    "rename",
    "properties",
    "modernproperties",
    "windows.modernproperties",
    "runas",
    "runasuser",
    "print",
    "printto",
];

const CRITICAL_CLSIDS: &[&str] = &[
    // Open With / SendTo / CopyAsPath / Properties / New / Basic Shell Handlers
    "{09799AFB-AD67-11D1-ABCD-00C04FC30936}", // Open With
    "{7BA4C740-9E81-11CF-99D3-00AA004AE837}", // Send To
    "{F3D06E7C-1E45-4A26-847E-F9FCDEE59BE0}", // Copy as path
    "{D969A300-E7FF-11D0-A93B-00A0C90F2719}", // New menu handler
    "{86CA1AA0-34AA-4E8B-A509-50C905BAE2A2}", // Win11 Classic/Modern switch CLSID
    "{474C98EE-CF3D-41F5-80E3-4AAB0AB04301}", // Encryption / EFS core
];

const SYSTEM_OPTIONAL_VERBS: &[&str] = &[
    "pintohome",
    "pintostartscreen",
    "powershell",
    "cmd",
    "windows.share",
    "windows.modernshare",
    "setdesktopwallpaper",
    "rotateleft",
    "rotateright",
    "slideshow",
    "play",
    "addtoplaylistv8",
    "enqueue",
    "encrypt-bde",
    "encrypt-bde-elev",
    "manage-bde",
    "troubleshoot",
    "updateencryptionSettings",
];

const SYSTEM_OPTIONAL_CLSIDS: &[&str] = &[
    crate::scanner::LIBRARY_CLSID,
    "{FFE2A43C-56B9-4BF5-9A79-CC6D4285608A}", // Image rotation
    "{F81E9010-6EA4-11CE-A7FF-00AA003CA9F6}", // Give access to / Sharing
    "{596AB062-B4D2-4215-9F74-E9109B0A8153}", // Restore previous versions
    "{7AD84985-87B4-4A16-BE58-8B72A5B390F7}", // Cast to Device
    "{E2BF9676-5F8F-435C-97EB-11607A5BEDF7}", // Modern Sharing
    "{90AA3A4E-1CBA-4233-B8BB-535773D48449}", // Pin to Taskbar
    "{A2A9545D-A0C2-42B4-9708-A0B2BADD77C8}", // Pin to Start
    "{09A47860-11B0-4DA5-AFA5-26D86198A780}", // Windows Defender Scan
    "{40DD6E20-7C17-11CE-A804-00AA003CA9F6}", // Shell extensions for sharing
];

pub fn normalize_clsid(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let inner = trimmed.trim_start_matches('{').trim_end_matches('}');
    if inner.len() != 36 {
        return None;
    }
    let bytes = inner.as_bytes();
    for (idx, b) in bytes.iter().enumerate() {
        let is_dash = matches!(idx, 8 | 13 | 18 | 23);
        if is_dash {
            if *b != b'-' {
                return None;
            }
        } else if !b.is_ascii_hexdigit() {
            return None;
        }
    }
    Some(format!("{{{}}}", inner.to_ascii_uppercase()))
}

pub fn is_windows_system_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase().replace('/', "\\");
    lower.contains("\\windows\\system32\\")
        || lower.contains("\\windows\\syswow64\\")
        || lower.contains("\\windows\\explorer.exe")
        || lower.starts_with("%systemroot%\\")
        || lower.starts_with("%windir%\\")
        || lower.contains("\\windows\\immersivecontrolpanel\\")
        || lower.contains("\\windows\\systemapps\\")
}

pub fn classify_protection(
    kind: MenuKind,
    raw_name: &str,
    clsid: Option<&str>,
    target_path: Option<&str>,
    package_full_name: Option<&str>,
) -> (ProtectionLevel, Option<String>) {
    let verb_lower = raw_name.trim().to_ascii_lowercase();

    if let Some(id) = clsid.and_then(normalize_clsid) {
        if CRITICAL_CLSIDS.iter().any(|c| *c == id) {
            return (
                ProtectionLevel::SystemCritical,
                Some(CORE_HANDLER.to_string()),
            );
        }
    }

    if kind == MenuKind::ClassicShell {
        if CRITICAL_SHELL_VERBS.iter().any(|v| *v == verb_lower) {
            return (ProtectionLevel::SystemCritical, Some(CORE_VERB.to_string()));
        }
        if SYSTEM_OPTIONAL_VERBS
            .iter()
            .any(|v| v.eq_ignore_ascii_case(&verb_lower))
        {
            return (
                ProtectionLevel::SystemOptional,
                Some(OPTIONAL_VERB.to_string()),
            );
        }
    }

    if let Some(id) = clsid.and_then(normalize_clsid) {
        if SYSTEM_OPTIONAL_CLSIDS.iter().any(|c| *c == id) {
            return (
                ProtectionLevel::SystemOptional,
                Some(OPTIONAL_HANDLER.to_string()),
            );
        }
    }
    if let Some(pkg) = package_full_name {
        let lower = pkg.to_ascii_lowercase();
        if lower.starts_with("microsoft.windows.")
            || lower.starts_with("microsoft.windowsterminal")
            || lower.starts_with("microsoft.windowsnotepad")
            || lower.starts_with("microsoft.paint")
            || lower.starts_with("microsoft.screensketch")
            || lower.starts_with("microsoft.photos")
            || lower.starts_with("microsoft.sechealthui")
        {
            return (
                ProtectionLevel::SystemOptional,
                Some(INBOX_EXTENSION.to_string()),
            );
        }
    }

    if let Some(path) = target_path {
        if is_windows_system_path(path) {
            if kind == MenuKind::ClassicShell && matches!(verb_lower.as_str(), "open" | "explore") {
                return (
                    ProtectionLevel::SystemCritical,
                    Some(CORE_COMMAND.to_string()),
                );
            }
            return (
                ProtectionLevel::SystemOptional,
                Some(SYSTEM_PATH.to_string()),
            );
        }
    }

    (ProtectionLevel::ThirdParty, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_only_known_reasons_and_preserves_the_original_text() {
        for reason in [
            CORE_HANDLER,
            CORE_VERB,
            OPTIONAL_VERB,
            OPTIONAL_HANDLER,
            INBOX_EXTENSION,
            CORE_COMMAND,
            SYSTEM_PATH,
            SHELL_NEW_REASON,
            SHARED_BLOCK_REASON,
        ] {
            assert_eq!(localized_protection_reason(reason, true), reason);
            let english = localized_protection_reason(reason, false);
            assert!(!english.is_empty() && english.is_ascii());
        }
        let (_, reason) = classify_protection(MenuKind::ClassicShell, "open", None, None, None);
        let reason = reason.unwrap();
        assert_eq!(reason, "Windows 系统核心文件命令，默认锁定防止误操作");
        assert!(localized_protection_reason(&reason, false).starts_with("Locked"));
        assert_eq!(localized_protection_reason("其他说明", false), "其他说明");
        assert_eq!(localized_protection_reason("", false), "");
    }

    #[test]
    fn normalizes_valid_clsids_and_rejects_invalid_ones() {
        assert_eq!(
            normalize_clsid("23170f69-40c1-278a-1000-000100020000").as_deref(),
            Some("{23170F69-40C1-278A-1000-000100020000}")
        );
        assert_eq!(
            normalize_clsid(" {23170f69-40c1-278a-1000-000100020000} ").as_deref(),
            Some("{23170F69-40C1-278A-1000-000100020000}")
        );
        assert_eq!(normalize_clsid("not-a-guid"), None);
        assert_eq!(
            normalize_clsid("{23170F69-40C1-278A-1000-00010002000Z}"),
            None
        );
    }

    #[test]
    fn classifies_system_critical_optional_and_third_party() {
        let (lvl, _) = classify_protection(
            MenuKind::ClassicShell,
            "delete",
            None,
            Some(r"C:\Windows\explorer.exe"),
            None,
        );
        assert_eq!(lvl, ProtectionLevel::SystemCritical);

        let (lvl, _) = classify_protection(
            MenuKind::ClassicCom,
            "OpenWith",
            Some("{09799afb-ad67-11d1-abcd-00c04fc30936}"),
            Some(r"C:\Windows\System32\shell32.dll"),
            None,
        );
        assert_eq!(lvl, ProtectionLevel::SystemCritical);

        let (lvl, _) = classify_protection(
            MenuKind::Win11ModernCom,
            "OpenTerminalHere",
            Some("{9F156763-7844-4DC4-B2B1-901F640F5155}"),
            None,
            Some("Microsoft.WindowsTerminal_1.22.0_x64__8wekyb3d8bbwe"),
        );
        assert_eq!(lvl, ProtectionLevel::SystemOptional);

        let (lvl, _) = classify_protection(
            MenuKind::ClassicCom,
            "7-Zip",
            Some("{23170F69-40C1-278A-1000-000100020000}"),
            Some(r"C:\Program Files\7-Zip\7-zip.dll"),
            None,
        );
        assert_eq!(lvl, ProtectionLevel::ThirdParty);
    }
}
