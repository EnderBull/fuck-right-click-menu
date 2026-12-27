use frcm_core::localized_names::known_localized_title;
use frcm_core::{
    ItemStatus, MenuEntry, MenuKind, MenuScope, ProtectionLevel, SnapshotRecord, SortMode,
};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavCategory {
    All,
    File,
    FolderAndBg,
    Desktop,
    Win11Modern,
    ShellNew,
    SendTo,
    History,
    Settings,
    TemplatesPresets,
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
            7 => Self::History,
            8 => Self::Settings,
            9 => Self::TemplatesPresets,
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
            Self::History | Self::Settings | Self::TemplatesPresets => false,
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
            (Self::History, true) => "操作与快照历史",
            (Self::History, false) => "Operation & Snapshot History",
            (Self::Settings, true) => "设置与关于",
            (Self::Settings, false) => "Settings & About",
            (Self::TemplatesPresets, true) => "实用模板与方案中心",
            (Self::TemplatesPresets, false) => "Templates & Presets",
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

/// Resolves the most authentic right-click menu caption for an entry:
/// 1. Live probed Win32 COM / IExplorerCommand caption (exact text shown by Explorer)
/// 2. Built-in Windows system localized caption dictionary
/// 3. Registry MUIVerb / ms-resource resolved display_name
pub fn effective_display_name(
    entry: &MenuEntry,
    probed_titles: &BTreeMap<String, String>,
    zh: bool,
) -> String {
    if let Some(clsid) = entry.clsid.as_deref() {
        if let Some(probed) = probed_titles.get(clsid) {
            if !probed.trim().is_empty() {
                return probed.clone();
            }
        }
    }
    if let Some(known) = known_localized_title(entry, zh) {
        return known.to_string();
    }
    entry.display_name.clone()
}

/// Only translate the scanner's built-in label, never a package or vendor name.
pub fn source_label(entry: &MenuEntry, zh: bool) -> &str {
    if !zh
        && matches!(entry.kind, MenuKind::ClassicShell | MenuKind::ClassicCom)
        && entry.protection != ProtectionLevel::ThirdParty
        && entry.source_app == frcm_core::scanner::WINDOWS_SYSTEM_SOURCE
    {
        "Windows System"
    } else {
        &entry.source_app
    }
}

pub fn filter_entries<'a>(
    entries: &'a [MenuEntry],
    probed_titles: &BTreeMap<String, String>,
    nav: NavCategory,
    filter: QuickFilter,
    query: &str,
    sort_mode: SortMode,
    zh: bool,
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
            let shown = effective_display_name(e, probed_titles, zh).to_ascii_lowercase();
            let source = source_label(e, zh);
            shown.contains(&q)
                || e.display_name.to_ascii_lowercase().contains(&q)
                || e.source_app.to_ascii_lowercase().contains(&q)
                || {
                    let a = frcm_core::management::identify(e);
                    a.name.to_lowercase().contains(&q)
                        || a.aliases.contains(&q)
                        || a.id.contains(&q)
                }
                || (source != e.source_app && source.to_ascii_lowercase().contains(&q))
                || e.registry_path.to_ascii_lowercase().contains(&q)
                || e.item_type_filter
                    .as_deref()
                    .is_some_and(|f| f.to_ascii_lowercase().contains(&q))
                || e.raw_name.to_ascii_lowercase().contains(&q)
                || e.clsid
                    .as_deref()
                    .is_some_and(|c| c.to_ascii_lowercase().contains(&q))
        })
        .collect();

    match sort_mode {
        // Per-extension system verbs (e.g. Print) are numerous on a standard
        // installation. Preserve scan order within each group.
        SortMode::Default => list.sort_by_key(|e| {
            e.protection == ProtectionLevel::SystemCritical
                && e.id.starts_with("classic_shell:file:assoc:")
        }),
        SortMode::NameAsc => {
            list.sort_by(|a, b| {
                let na = effective_display_name(a, probed_titles, zh).to_ascii_lowercase();
                let nb = effective_display_name(b, probed_titles, zh).to_ascii_lowercase();
                na.cmp(&nb)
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
                        let na = effective_display_name(a, probed_titles, zh).to_ascii_lowercase();
                        let nb = effective_display_name(b, probed_titles, zh).to_ascii_lowercase();
                        na.cmp(&nb)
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
                        let na = effective_display_name(a, probed_titles, zh).to_ascii_lowercase();
                        let nb = effective_display_name(b, probed_titles, zh).to_ascii_lowercase();
                        na.cmp(&nb)
                    })
                    .then_with(|| a.id.cmp(&b.id))
            });
        }
    }

    list
}

pub fn filter_history<'a>(
    records: &'a [SnapshotRecord],
    filter: QuickFilter,
    query: &str,
    sort_mode: SortMode,
    zh: bool,
) -> Vec<&'a SnapshotRecord> {
    let q = query.trim().to_ascii_lowercase();
    let mut list: Vec<&'a SnapshotRecord> = records
        .iter()
        .filter(|r| match filter {
            QuickFilter::Disabled => r.rolled_back,
            _ => true,
        })
        .filter(|r| {
            if q.is_empty() {
                return true;
            }
            let (before, after) = r.resolved_before_after(zh);
            r.action.to_ascii_lowercase().contains(&q)
                || r.target_name.to_ascii_lowercase().contains(&q)
                || r.id.to_ascii_lowercase().contains(&q)
                || before.to_ascii_lowercase().contains(&q)
                || after.to_ascii_lowercase().contains(&q)
                || r.touched_paths_summary().to_ascii_lowercase().contains(&q)
        })
        .collect();

    match sort_mode {
        SortMode::Default => {
            // Newest first (already sorted by FileSnapshotStore::list)
            list.sort_by(|a, b| {
                b.created_unix_secs
                    .cmp(&a.created_unix_secs)
                    .then_with(|| b.id.cmp(&a.id))
            });
        }
        SortMode::NameAsc => {
            list.sort_by(|a, b| {
                a.action
                    .to_ascii_lowercase()
                    .cmp(&b.action.to_ascii_lowercase())
                    .then_with(|| b.created_unix_secs.cmp(&a.created_unix_secs))
            });
        }
        SortMode::EnabledFirst => {
            // Undoable (active) snapshots first
            list.sort_by(|a, b| {
                a.rolled_back
                    .cmp(&b.rolled_back)
                    .then_with(|| b.created_unix_secs.cmp(&a.created_unix_secs))
            });
        }
        SortMode::DisabledFirst => {
            // Rolled-back snapshots first
            list.sort_by(|a, b| {
                b.rolled_back
                    .cmp(&a.rolled_back)
                    .then_with(|| b.created_unix_secs.cmp(&a.created_unix_secs))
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

pub fn status_label(entry: &MenuEntry, zh: bool) -> &'static str {
    if entry.protection == ProtectionLevel::SystemCritical {
        return if zh { "系统锁定" } else { "Protected" };
    }
    if entry.shared_block_read_only() {
        return if zh {
            "共享屏蔽"
        } else {
            "Blocked (shared)"
        };
    }
    match (entry.status, zh) {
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

pub fn badge_initials_from_text(text: &str, is_dead: bool, is_critical: bool) -> String {
    if is_dead {
        return "!".to_string();
    }
    if is_critical {
        return "OS".to_string();
    }
    let trimmed = text.trim();
    let mut chars = trimmed.chars().filter(|c| c.is_alphanumeric());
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

pub fn event_target(event: &frcm_core::guard::Event) -> &str {
    event.snapshot.as_deref().unwrap_or(&event.id)
}

#[test]
fn guard_event_opens_the_exact_snapshot() {
    let mut event = frcm_core::guard::Event {
        time: 0,
        id: "menu".into(),
        state: "protected".into(),
        snapshot: Some("snapshot-1".into()),
    };
    assert_eq!(event_target(&event), "snapshot-1");
    event.snapshot = None;
    assert_eq!(event_target(&event), "menu");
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
            position: None,
            target_path: None,
            reference_class: None,
            target_exists: Some(!dead),
            is_dead_entry: dead,
        }
    }

    #[test]
    fn association_filters_are_searchable_and_locked_verbs_do_not_crowd_the_grid() {
        let mut locked = mock_entry("Print", MenuScope::AllFiles, false);
        locked.id = "classic_shell:file:assoc:image:print".into();
        locked.protection = ProtectionLevel::SystemCritical;
        let mut entry = mock_entry("Photo", MenuScope::AllFiles, false);
        entry.item_type_filter = Some(r"*, SystemFileAssociations\.png".into());
        let entries = [locked, entry];
        for query in ["", ".PNG"] {
            let rows = filter_entries(
                &entries,
                &BTreeMap::new(),
                NavCategory::All,
                QuickFilter::All,
                query,
                SortMode::Default,
                true,
            );
            assert_eq!(rows[0].raw_name, "Photo");
            assert_eq!(rows.len(), if query.is_empty() { 2 } else { 1 });
        }
    }

    #[test]
    fn shared_block_is_disabled_and_read_only_in_both_languages() {
        let mut item = mock_entry("DriveMenu", MenuScope::Directory, false);
        item.kind = MenuKind::ClassicCom;
        item.status = ItemStatus::DisabledByBlockedClsid;
        assert!(QuickFilter::Disabled.matches(&item));
        assert!(!item.can_toggle());
        assert_eq!(status_label(&item, true), "共享屏蔽");
        assert_eq!(status_label(&item, false), "Blocked (shared)");
        item.clsid = Some("{00000001-0222-3333-4444-000000000001}".into());
        assert!(item.can_toggle());
        assert_eq!(status_label(&item, true), "已无损屏蔽");
        assert_eq!(status_label(&item, false), "Blocked (CLSID)");
    }

    #[test]
    fn system_source_follows_language_without_changing_scan_data() {
        let mut item = mock_entry("原始名称", MenuScope::AllFiles, false);
        item.source_app = "Windows 系统".into();
        for kind in [MenuKind::ClassicShell, MenuKind::ClassicCom] {
            item.kind = kind;
            for protection in [
                ProtectionLevel::SystemCritical,
                ProtectionLevel::SystemOptional,
            ] {
                item.protection = protection;
                assert_eq!(source_label(&item, false), "Windows System");
                assert_eq!(source_label(&item, true), "Windows 系统");
            }
        }
        assert_eq!(item.source_app, "Windows 系统");
        assert_eq!(item.display_name, "原始名称");
    }

    #[test]
    fn source_label_preserves_vendor_and_package_names_even_on_collision() {
        let mut item = mock_entry("Example", MenuScope::AllFiles, false);
        item.source_app = "Windows 系统".into();
        assert_eq!(source_label(&item, false), "Windows 系统");
        item.protection = ProtectionLevel::SystemOptional;
        item.kind = MenuKind::Win11ModernCom;
        assert_eq!(source_label(&item, false), "Windows 系统");
        item.kind = MenuKind::ClassicCom;
        item.source_app = "示例软件".into();
        assert_eq!(source_label(&item, false), "示例软件");
    }

    #[test]
    fn source_search_matches_visible_and_raw_labels() {
        let mut system = mock_entry("Example", MenuScope::AllFiles, false);
        system.protection = ProtectionLevel::SystemOptional;
        system.source_app = "Windows 系统".into();
        let entries = [system, mock_entry("Other", MenuScope::AllFiles, false)];
        let search = |query: &str, zh| {
            filter_entries(
                &entries,
                &BTreeMap::new(),
                NavCategory::All,
                QuickFilter::All,
                query,
                SortMode::Default,
                zh,
            )
        };
        for (query, zh) in [
            ("  wInDoWs SYSTEM ", false),
            ("Windows 系统", true),
            ("Windows 系统", false),
        ] {
            let hits = search(query, zh);
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].id, entries[0].id);
        }
        assert!(search("Windows System", true).is_empty());
        assert_eq!(search("demoapp", false)[0].id, entries[1].id);
    }

    #[test]
    fn filters_and_sorts_entries_with_probed_titles() {
        let items = vec![
            mock_entry("VSCode", MenuScope::DirectoryBackground, false),
            mock_entry("Ghost", MenuScope::AllFiles, true),
            mock_entry("Terminal", MenuScope::Win11Modern, false),
        ];
        let probed = BTreeMap::new();

        assert_eq!(
            filter_entries(
                &items,
                &probed,
                NavCategory::FolderAndBg,
                QuickFilter::All,
                "",
                SortMode::Default,
                true
            )
            .len(),
            1
        );
        assert_eq!(
            filter_entries(
                &items,
                &probed,
                NavCategory::All,
                QuickFilter::Dead,
                "",
                SortMode::Default,
                true
            )
            .len(),
            1
        );
        let by_name = filter_entries(
            &items,
            &probed,
            NavCategory::All,
            QuickFilter::All,
            "",
            SortMode::NameAsc,
            true,
        );
        assert_eq!(by_name[0].display_name, "Ghost");
        assert_eq!(by_name[2].display_name, "VSCode");
    }
}
