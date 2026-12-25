use frcm_core::{ItemStatus, MenuEntry, MenuKind, MenuScope, ProtectionLevel, SortMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavCategory {
    All,
    File,
    FolderAndBg,
    Desktop,
    Win11Modern,
    ShellNew,
    SendTo,
}

impl NavCategory {
    pub fn from_index(idx: i32) -> Self {
        match idx {
            1 => Self::File,
            2 => Self::FolderAndBg,
            3 => Self::Desktop,
            4 => Self::Win11Modern,
            5 => Self::ShellNew,
            6 => Self::SendTo,
            _ => Self::All,
        }
    }

    pub fn matches(self, scope: MenuScope) -> bool {
        match self {
            Self::All => true,
            Self::File => scope == MenuScope::AllFiles,
            Self::FolderAndBg => matches!(
                scope,
                MenuScope::Directory
                    | MenuScope::DirectoryBackground
                    | MenuScope::Folder
                    | MenuScope::Drive
            ),
            Self::Desktop => scope == MenuScope::DesktopBackground,
            Self::Win11Modern => scope == MenuScope::Win11Modern,
            Self::ShellNew => scope == MenuScope::ShellNew,
            Self::SendTo => scope == MenuScope::SendTo,
        }
    }

    pub fn title(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::All, true) => "全部菜单",
            (Self::All, false) => "All Items",
            (Self::File, true) => "文件右键",
            (Self::File, false) => "Files",
            (Self::FolderAndBg, true) => "文件夹与背景",
            (Self::FolderAndBg, false) => "Folders & Background",
            (Self::Desktop, true) => "桌面空白",
            (Self::Desktop, false) => "Desktop",
            (Self::Win11Modern, true) => "Win11 新版扩展",
            (Self::Win11Modern, false) => "Win11 Modern",
            (Self::ShellNew, true) => "新建菜单",
            (Self::ShellNew, false) => "New Menu",
            (Self::SendTo, true) => "发送到",
            (Self::SendTo, false) => "Send To",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickFilter {
    All,
    ThirdParty,
    Disabled,
    Dead,
    Protected,
}

impl QuickFilter {
    pub fn from_index(idx: i32) -> Self {
        match idx {
            1 => Self::ThirdParty,
            2 => Self::Disabled,
            3 => Self::Dead,
            4 => Self::Protected,
            _ => Self::All,
        }
    }

    pub fn matches(self, entry: &MenuEntry) -> bool {
        match self {
            Self::All => true,
            Self::ThirdParty => entry.protection == ProtectionLevel::ThirdParty,
            Self::Disabled => !entry.status.is_enabled(),
            Self::Dead => entry.is_dead_entry,
            Self::Protected => entry.protection == ProtectionLevel::SystemCritical,
        }
    }
}

pub fn filter_entries<'a>(
    entries: &'a [MenuEntry],
    nav: NavCategory,
    filter: QuickFilter,
    query: &str,
    sort_mode: SortMode,
) -> Vec<&'a MenuEntry> {
    let q = query.trim().to_ascii_lowercase();
    let mut list: Vec<&'a MenuEntry> = entries
        .iter()
        .filter(|e| nav.matches(e.scope))
        .filter(|e| filter.matches(e))
        .filter(|e| {
            if q.is_empty() {
                return true;
            }
            e.display_name.to_ascii_lowercase().contains(&q)
                || e.source_app.to_ascii_lowercase().contains(&q)
                || e.registry_path.to_ascii_lowercase().contains(&q)
                || e.raw_name.to_ascii_lowercase().contains(&q)
                || e.clsid
                    .as_deref()
                    .is_some_and(|c| c.to_ascii_lowercase().contains(&q))
        })
        .collect();

    match sort_mode {
        SortMode::Default => {
            // Preserve scanner canonical order: scope -> protection -> display_name
        }
        SortMode::NameAsc => {
            list.sort_by(|a, b| {
                a.display_name
                    .to_ascii_lowercase()
                    .cmp(&b.display_name.to_ascii_lowercase())
                    .then_with(|| a.scope.cmp(&b.scope))
                    .then_with(|| a.id.cmp(&b.id))
            });
        }
        SortMode::EnabledFirst => {
            list.sort_by(|a, b| {
                b.status
                    .is_enabled()
                    .cmp(&a.status.is_enabled())
                    .then_with(|| {
                        a.display_name
                            .to_ascii_lowercase()
                            .cmp(&b.display_name.to_ascii_lowercase())
                    })
                    .then_with(|| a.id.cmp(&b.id))
            });
        }
        SortMode::DisabledFirst => {
            list.sort_by(|a, b| {
                a.status
                    .is_enabled()
                    .cmp(&b.status.is_enabled())
                    .then_with(|| {
                        a.display_name
                            .to_ascii_lowercase()
                            .cmp(&b.display_name.to_ascii_lowercase())
                    })
                    .then_with(|| a.id.cmp(&b.id))
            });
        }
    }

    list
}

pub fn scope_label(scope: MenuScope, zh: bool) -> &'static str {
    if zh {
        scope.label_zh()
    } else {
        match scope {
            MenuScope::AllFiles => "All Files",
            MenuScope::Directory => "Directory",
            MenuScope::DirectoryBackground => "Dir Background",
            MenuScope::Folder => "Folder Object",
            MenuScope::Drive => "Drive",
            MenuScope::DesktopBackground => "Desktop",
            MenuScope::Win11Modern => "Win11 Modern",
            MenuScope::ShellNew => "New Menu",
            MenuScope::SendTo => "Send To",
        }
    }
}

pub fn kind_label(kind: MenuKind, is_dead: bool, zh: bool) -> &'static str {
    if is_dead {
        return if zh { "失效残余" } else { "Dead Entry" };
    }
    match (kind, zh) {
        (MenuKind::ClassicShell, true) => "经典命令",
        (MenuKind::ClassicShell, false) => "Classic Shell",
        (MenuKind::ClassicCom, true) => "COM 扩展",
        (MenuKind::ClassicCom, false) => "COM Handler",
        (MenuKind::Win11ModernCom, true) => "Win11 现代项",
        (MenuKind::Win11ModernCom, false) => "Win11 Modern",
        (MenuKind::ShellNew, true) => "新建项",
        (MenuKind::ShellNew, false) => "ShellNew",
        (MenuKind::SendTo, true) => "发送到",
        (MenuKind::SendTo, false) => "SendTo",
    }
}

pub fn status_label(status: ItemStatus, protection: ProtectionLevel, zh: bool) -> &'static str {
    if protection == ProtectionLevel::SystemCritical {
        return if zh { "系统锁定" } else { "Protected" };
    }
    match (status, zh) {
        (ItemStatus::Enabled, true) => "已启用",
        (ItemStatus::Enabled, false) => "Enabled",
        (ItemStatus::DisabledByLegacyFlag, true) => "已无损禁用",
        (ItemStatus::DisabledByLegacyFlag, false) => "Disabled (Legacy)",
        (ItemStatus::DisabledByBlockedClsid, true) => "已无损屏蔽",
        (ItemStatus::DisabledByBlockedClsid, false) => "Blocked (CLSID)",
        (ItemStatus::DisabledByProgrammaticOnly, true) => "已隐藏",
        (ItemStatus::DisabledByProgrammaticOnly, false) => "Hidden",
        (ItemStatus::DisabledHidden, true) => "已隐藏",
        (ItemStatus::DisabledHidden, false) => "Hidden",
        (ItemStatus::InvalidTarget, true) => "目标失效",
        (ItemStatus::InvalidTarget, false) => "Missing Target",
    }
}

pub fn badge_initials(entry: &MenuEntry) -> String {
    if entry.is_dead_entry {
        return "!".to_string();
    }
    if entry.protection == ProtectionLevel::SystemCritical {
        return "OS".to_string();
    }
    let name = entry.display_name.trim();
    let mut chars = name.chars().filter(|c| c.is_alphanumeric());
    let first = chars.next();
    let second = chars.next();
    match (first, second) {
        (Some(a), Some(b)) if a.is_ascii() && b.is_ascii() => {
            format!("{}{}", a.to_ascii_uppercase(), b.to_ascii_lowercase())
        }
        (Some(a), _) => a.to_string(),
        _ => "M".to_string(),
    }
}

/// Deterministic pleasant Fluent palette color (R, G, B) for an entry badge.
pub fn badge_rgb(entry: &MenuEntry) -> (u8, u8, u8) {
    if entry.is_dead_entry {
        return (217, 45, 32);
    }
    if entry.protection == ProtectionLevel::SystemCritical {
        return (14, 138, 198);
    }
    const PALETTE: &[(u8, u8, u8)] = &[
        (0, 103, 192),  // Fluent Blue
        (15, 118, 110), // Teal
        (79, 70, 229),  // Indigo
        (124, 58, 237), // Violet
        (194, 65, 12),  // Warm Orange
        (21, 128, 61),  // Emerald
        (190, 24, 93),  // Rose
        (71, 85, 105),  // Slate
    ];
    let mut hash: usize = 5381;
    for b in entry.source_app.as_bytes() {
        hash = hash.wrapping_mul(33).wrapping_add(usize::from(*b));
    }
    PALETTE[hash % PALETTE.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use frcm_core::RegistryHive;

    fn mock_entry(name: &str, scope: MenuScope, dead: bool) -> MenuEntry {
        MenuEntry {
            id: format!("id:{name}"),
            display_name: name.to_string(),
            raw_name: name.to_string(),
            source_app: "DemoApp".to_string(),
            scope,
            kind: MenuKind::ClassicShell,
            status: if dead {
                ItemStatus::InvalidTarget
            } else {
                ItemStatus::Enabled
            },
            protection: ProtectionLevel::ThirdParty,
            protection_reason: None,
            registry_hive: Some(RegistryHive::Hkcr),
            registry_path: format!(r"HKCR\*\shell\{name}"),
            command: None,
            icon_location: None,
            clsid: None,
            package_full_name: None,
            item_type_filter: None,
            extended_shift_only: false,
            target_path: None,
            target_exists: Some(!dead),
            is_dead_entry: dead,
        }
    }

    #[test]
    fn filters_by_nav_quick_filter_and_query() {
        let items = vec![
            mock_entry("VSCode", MenuScope::DirectoryBackground, false),
            mock_entry("Ghost", MenuScope::AllFiles, true),
            mock_entry("Terminal", MenuScope::Win11Modern, false),
        ];

        assert_eq!(
            filter_entries(&items, NavCategory::FolderAndBg, QuickFilter::All, "", SortMode::Default).len(),
            1
        );
        assert_eq!(
            filter_entries(&items, NavCategory::All, QuickFilter::Dead, "", SortMode::Default).len(),
            1
        );
        assert_eq!(
            filter_entries(&items, NavCategory::All, QuickFilter::All, "code", SortMode::Default).len(),
            1
        );
        let by_name = filter_entries(&items, NavCategory::All, QuickFilter::All, "", SortMode::NameAsc);
        assert_eq!(by_name[0].display_name, "Ghost");
        assert_eq!(by_name[2].display_name, "VSCode");
    }
}
