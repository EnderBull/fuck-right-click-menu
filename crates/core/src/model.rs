use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum RegistryHive {
    Hkcr,
    Hkcu,
    Hklm,
}

impl RegistryHive {
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Hkcr => "HKCR",
            Self::Hkcu => "HKCU",
            Self::Hklm => "HKLM",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum MenuScope {
    AllFiles,
    Directory,
    DirectoryBackground,
    Folder,
    Drive,
    DesktopBackground,
    Win11Modern,
    ShellNew,
    SendTo,
}

impl MenuScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AllFiles => "file",
            Self::Directory => "directory",
            Self::DirectoryBackground => "directory_bg",
            Self::Folder => "folder",
            Self::Drive => "drive",
            Self::DesktopBackground => "desktop_bg",
            Self::Win11Modern => "win11_modern",
            Self::ShellNew => "shell_new",
            Self::SendTo => "send_to",
        }
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            Self::AllFiles => "所有文件",
            Self::Directory => "文件夹",
            Self::DirectoryBackground => "目录空白处",
            Self::Folder => "通用目录对象",
            Self::Drive => "磁盘驱动器",
            Self::DesktopBackground => "桌面空白处",
            Self::Win11Modern => "Win11 新版现代菜单",
            Self::ShellNew => "新建菜单",
            Self::SendTo => "发送到",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum MenuKind {
    ClassicShell,
    ClassicCom,
    Win11ModernCom,
    ShellNew,
    SendTo,
}

impl MenuKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClassicShell => "classic_shell",
            Self::ClassicCom => "classic_com",
            Self::Win11ModernCom => "win11_modern_com",
            Self::ShellNew => "shell_new",
            Self::SendTo => "send_to",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ItemStatus {
    Enabled,
    DisabledByLegacyFlag,
    DisabledByBlockedClsid,
    DisabledByProgrammaticOnly,
    DisabledHidden,
    InvalidTarget,
}

impl ItemStatus {
    pub fn is_enabled(self) -> bool {
        matches!(self, Self::Enabled | Self::InvalidTarget)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Enabled => "enabled",
            Self::DisabledByLegacyFlag => "disabled_legacy",
            Self::DisabledByBlockedClsid => "disabled_blocked",
            Self::DisabledByProgrammaticOnly => "disabled_programmatic",
            Self::DisabledHidden => "disabled_hidden",
            Self::InvalidTarget => "invalid_target",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ProtectionLevel {
    SystemCritical,
    SystemOptional,
    ThirdParty,
}

impl ProtectionLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SystemCritical => "system_critical",
            Self::SystemOptional => "system_optional",
            Self::ThirdParty => "third_party",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendToEntryInfo {
    pub file_name: String,
    pub full_path: String,
    pub is_hidden: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CustomMenuPosition {
    #[default]
    Default,
    Top,
    Bottom,
}

impl CustomMenuPosition {
    pub fn as_index(self) -> i32 {
        match self {
            Self::Default => 0,
            Self::Top => 1,
            Self::Bottom => 2,
        }
    }

    pub fn from_index(idx: i32) -> Self {
        match idx {
            1 => Self::Top,
            2 => Self::Bottom,
            _ => Self::Default,
        }
    }

    pub fn from_reg_value(val: Option<&str>) -> Self {
        match val.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("top") => Self::Top,
            Some("bottom") => Self::Bottom,
            _ => Self::Default,
        }
    }

    pub fn to_reg_value(self) -> Option<&'static str> {
        match self {
            Self::Default => None,
            Self::Top => Some("Top"),
            Self::Bottom => Some("Bottom"),
        }
    }
}

/// User-authored specification for creating or editing a classic shell context menu entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomMenuSpec {
    pub scope: MenuScope,
    pub display_name: String,
    pub command: String,
    pub icon_location: Option<String>,
    pub extended_shift_only: bool,
    pub position: CustomMenuPosition,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuEntry {
    pub id: String,
    pub display_name: String,
    pub raw_name: String,
    pub source_app: String,
    pub scope: MenuScope,
    pub kind: MenuKind,
    pub status: ItemStatus,
    pub protection: ProtectionLevel,
    pub protection_reason: Option<String>,
    pub registry_hive: Option<RegistryHive>,
    pub registry_path: String,
    pub command: Option<String>,
    pub icon_location: Option<String>,
    pub clsid: Option<String>,
    pub package_full_name: Option<String>,
    pub item_type_filter: Option<String>,
    pub extended_shift_only: bool,
    #[serde(default)]
    pub position: Option<String>,
    pub target_path: Option<String>,
    /// Corroborated read-only alias, never substitute this for a writable CLSID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_class: Option<String>,
    pub target_exists: Option<bool>,
    pub is_dead_entry: bool,
}

impl MenuEntry {
    /// A blocked sibling explains this registration, but it has no writable class.
    pub fn shared_block_read_only(&self) -> bool {
        self.kind == MenuKind::ClassicCom
            && self.clsid.is_none()
            && self.status == ItemStatus::DisabledByBlockedClsid
    }

    pub fn can_toggle(&self) -> bool {
        self.protection != ProtectionLevel::SystemCritical
            && match self.kind {
                MenuKind::ClassicCom | MenuKind::Win11ModernCom => self.clsid.is_some(),
                MenuKind::ClassicShell | MenuKind::ShellNew | MenuKind::SendTo => true,
            }
    }
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanSummary {
    pub total: usize,
    pub enabled: usize,
    pub disabled: usize,
    pub dead_entries: usize,
    pub system_critical: usize,
    pub system_optional: usize,
    pub third_party: usize,
    pub blocked_clsid_count: usize,
    pub win11_classic_menu_enabled: bool,
    pub by_scope: BTreeMap<String, usize>,
    pub by_kind: BTreeMap<String, usize>,
}

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanReport {
    pub summary: ScanSummary,
    pub entries: Vec<MenuEntry>,
}
