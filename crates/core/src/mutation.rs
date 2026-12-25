use crate::model::{MenuEntry, MenuKind, ProtectionLevel, RegistryHive};
use crate::protection::normalize_clsid;
use crate::registry::{RegistryStore, RegistryValue};
use crate::snapshot::{new_snapshot_id, RevertOp, SnapshotRecord, SnapshotStore};
use thiserror::Error;

const BLOCKED_EXTENSIONS_PATH: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Shell Extensions\Blocked";
const WIN11_CLASSIC_CLSID_ROOT: &str =
    r"Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}";
const WIN11_CLASSIC_INPROC_PATH: &str =
    r"Software\Classes\CLSID\{86ca1aa0-34aa-4e8b-a509-50c905bae2a2}\InprocServer32";

const PROTECTED_ROOT_SUFFIXES: &[&str] = &[
    "",
    "*",
    r"*\shell",
    r"*\shellex",
    r"*\shellex\contextmenuhandlers",
    "directory",
    r"directory\shell",
    r"directory\shellex",
    r"directory\shellex\contextmenuhandlers",
    r"directory\background",
    r"directory\background\shell",
    r"directory\background\shellex",
    r"directory\background\shellex\contextmenuhandlers",
    "folder",
    r"folder\shell",
    r"folder\shellex",
    r"folder\shellex\contextmenuhandlers",
    "drive",
    r"drive\shell",
    r"drive\shellex",
    r"drive\shellex\contextmenuhandlers",
    "desktopbackground",
    r"desktopbackground\shell",
    r"desktopbackground\shellex",
    r"desktopbackground\shellex\contextmenuhandlers",
    "clsid",
    "packagedcom",
    r"software\classes",
    r"software\microsoft\windows\currentversion\shell extensions\blocked",
];

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum MutationError {
    #[error("系统核心保护项禁止禁用或删除: {name}（{reason}）")]
    ProtectedSystemItem { name: String, reason: String },

    #[error("禁止修改或删除系统核心根键: {path}")]
    ProtectedRootKey { path: String },

    #[error("当前类型不支持该操作: {reason}")]
    UnsupportedAction { reason: String },

    #[error("自动备份快照失败，已中止注册表修改: {0}")]
    SnapshotFailed(String),

    #[error("注册表读写失败: {0}")]
    RegistryError(String),

    #[error("未找到指定快照: {0}")]
    SnapshotNotFound(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutationOutcome {
    pub snapshot_id: String,
    pub action: String,
    pub affected_count: usize,
    pub requires_explorer_restart: bool,
}

/// Safe mutation coordinator enforcing:
/// 1. System-critical protection & root-key guards
/// 2. Snapshot-before-write guarantee (if snapshot fails, zero writes happen)
/// 3. Lossless reversible rollback
pub struct MutationEngine<'a, R: RegistryStore, S: SnapshotStore> {
    reg: &'a mut R,
    snapshots: &'a mut S,
}

impl<'a, R: RegistryStore, S: SnapshotStore> MutationEngine<'a, R, S> {
    pub fn new(reg: &'a mut R, snapshots: &'a mut S) -> Self {
        Self { reg, snapshots }
    }

    pub fn disable_entry(&mut self, entry: &MenuEntry) -> Result<MutationOutcome, MutationError> {
        ensure_not_critical(entry)?;

        match entry.kind {
            MenuKind::ClassicShell => {
                let (hive, path) = resolve_backing_key(self.reg, entry)?;
                ensure_not_protected_root(&path)?;

                let key_existed = self.reg.key_exists(hive, &path);
                let prev = self.reg.get_value(hive, &path, "LegacyDisable");
                let ops = vec![RevertOp::RestoreValue {
                    hive,
                    path: path.clone(),
                    name: "LegacyDisable".to_string(),
                    previous: prev,
                    key_existed_before: key_existed,
                }];

                let action = format!("无损禁用经典命令: {}", entry.display_name);
                let before_summary = "已启用（未设置 LegacyDisable 标记）".to_string();
                let after_summary = "已无损禁用（写入 LegacyDisable 空值）".to_string();
                let snap_id = self.persist_snapshot(
                    &action,
                    &entry.display_name,
                    &before_summary,
                    &after_summary,
                    vec![entry.id.clone()],
                    ops,
                )?;
                self.reg
                    .set_value(hive, &path, "LegacyDisable", &RegistryValue::Sz(String::new()))?;

                Ok(MutationOutcome {
                    snapshot_id: snap_id,
                    action,
                    affected_count: 1,
                    requires_explorer_restart: false,
                })
            }
            MenuKind::ClassicCom | MenuKind::Win11ModernCom => {
                let clsid = entry
                    .clsid
                    .as_deref()
                    .and_then(normalize_clsid)
                    .ok_or_else(|| MutationError::UnsupportedAction {
                        reason: "该扩展缺少有效 CLSID，无法通过 Blocked 机制禁用".to_string(),
                    })?;

                let hive = RegistryHive::Hkcu;
                let key_existed = self.reg.key_exists(hive, BLOCKED_EXTENSIONS_PATH);
                let prev = self.reg.get_value(hive, BLOCKED_EXTENSIONS_PATH, &clsid);
                let ops = vec![RevertOp::RestoreValue {
                    hive,
                    path: BLOCKED_EXTENSIONS_PATH.to_string(),
                    name: clsid.clone(),
                    previous: prev,
                    key_existed_before: key_existed,
                }];

                let action = format!("无损屏蔽扩展: {} ({clsid})", entry.display_name);
                let before_summary = format!("已启用（CLSID {clsid} 未被屏蔽）");
                let after_summary = format!("已无损屏蔽（已将 {clsid} 写入 Shell Extensions\\Blocked）");
                let snap_id = self.persist_snapshot(
                    &action,
                    &entry.display_name,
                    &before_summary,
                    &after_summary,
                    vec![entry.id.clone()],
                    ops,
                )?;
                self.reg.set_value(
                    hive,
                    BLOCKED_EXTENSIONS_PATH,
                    &clsid,
                    &RegistryValue::Sz(String::new()),
                )?;

                Ok(MutationOutcome {
                    snapshot_id: snap_id,
                    action,
                    affected_count: 1,
                    requires_explorer_restart: true,
                })
            }
            MenuKind::ShellNew | MenuKind::SendTo => Err(MutationError::UnsupportedAction {
                reason: "新建菜单与发送到管理将在阶段 4 专项交付".to_string(),
            }),
        }
    }

    pub fn enable_entry(&mut self, entry: &MenuEntry) -> Result<MutationOutcome, MutationError> {
        match entry.kind {
            MenuKind::ClassicShell => {
                let (hive, path) = resolve_backing_key(self.reg, entry)?;
                ensure_not_protected_root(&path)?;

                let mut ops = Vec::new();
                let mut to_remove = Vec::new();
                for flag in ["LegacyDisable", "ProgrammaticAccessOnly"] {
                    if let Some(prev) = self.reg.get_value(hive, &path, flag) {
                        ops.push(RevertOp::RestoreValue {
                            hive,
                            path: path.clone(),
                            name: flag.to_string(),
                            previous: Some(prev),
                            key_existed_before: true,
                        });
                        to_remove.push(flag);
                    }
                }

                let action = format!("恢复启用经典命令: {}", entry.display_name);
                let before_summary = "已禁用（存在 LegacyDisable / ProgrammaticAccessOnly 标记）".to_string();
                let after_summary = "已恢复启用（移除禁用标记）".to_string();
                let snap_id = self.persist_snapshot(
                    &action,
                    &entry.display_name,
                    &before_summary,
                    &after_summary,
                    vec![entry.id.clone()],
                    ops,
                )?;
                for flag in to_remove {
                    self.reg.delete_value(hive, &path, flag)?;
                }

                Ok(MutationOutcome {
                    snapshot_id: snap_id,
                    action,
                    affected_count: 1,
                    requires_explorer_restart: false,
                })
            }
            MenuKind::ClassicCom | MenuKind::Win11ModernCom => {
                let clsid = entry
                    .clsid
                    .as_deref()
                    .and_then(normalize_clsid)
                    .ok_or_else(|| MutationError::UnsupportedAction {
                        reason: "该扩展缺少有效 CLSID，无法恢复".to_string(),
                    })?;

                let mut ops = Vec::new();
                let mut targets = Vec::new();
                for hive in [RegistryHive::Hkcu, RegistryHive::Hklm] {
                    if let Some(prev) = self.reg.get_value(hive, BLOCKED_EXTENSIONS_PATH, &clsid) {
                        ops.push(RevertOp::RestoreValue {
                            hive,
                            path: BLOCKED_EXTENSIONS_PATH.to_string(),
                            name: clsid.clone(),
                            previous: Some(prev),
                            key_existed_before: true,
                        });
                        targets.push(hive);
                    }
                }

                let action = format!("恢复启用扩展: {} ({clsid})", entry.display_name);
                let before_summary = format!("已无损屏蔽（CLSID {clsid} 位于 Blocked 列表）");
                let after_summary = format!("已恢复启用（已将 {clsid} 移出 Blocked 列表）");
                let snap_id = self.persist_snapshot(
                    &action,
                    &entry.display_name,
                    &before_summary,
                    &after_summary,
                    vec![entry.id.clone()],
                    ops,
                )?;
                for hive in targets {
                    self.reg
                        .delete_value(hive, BLOCKED_EXTENSIONS_PATH, &clsid)?;
                }

                Ok(MutationOutcome {
                    snapshot_id: snap_id,
                    action,
                    affected_count: 1,
                    requires_explorer_restart: true,
                })
            }
            MenuKind::ShellNew | MenuKind::SendTo => Err(MutationError::UnsupportedAction {
                reason: "新建菜单与发送到管理将在阶段 4 专项交付".to_string(),
            }),
        }
    }

    /// Permanently removes a classic shell or classic COM registration after taking a full
    /// recursive key-tree snapshot (JSON + standalone `.reg`).
    pub fn delete_entry(&mut self, entry: &MenuEntry) -> Result<MutationOutcome, MutationError> {
        ensure_not_critical(entry)?;
        if !matches!(entry.kind, MenuKind::ClassicShell | MenuKind::ClassicCom) {
            return Err(MutationError::UnsupportedAction {
                reason: "为保护系统打包完整度，Win11 现代扩展/专项菜单仅支持无损屏蔽而非物理删除注册表键"
                    .to_string(),
            });
        }

        let (hive, path) = resolve_backing_key(self.reg, entry)?;
        ensure_not_protected_root(&path)?;

        let before_tree = self.reg.snapshot_key_tree(hive, &path);
        let before_summary = match before_tree.as_ref() {
            Some(t) => format!(
                "注册表键树存在（含 {} 个键值、{} 个子键）",
                t.values.len(),
                t.subkeys.len()
            ),
            None => "原键不存在".to_string(),
        };
        let after_summary = format!("已导出 .reg 备份并物理删除 {}\\{}", hive.prefix(), path);
        let ops = vec![RevertOp::RestoreKeyTree {
            hive,
            path: path.clone(),
            previous: before_tree,
        }];

        let action = format!("备份并物理删除右键项: {}", entry.display_name);
        let snap_id = self.persist_snapshot(
            &action,
            &entry.display_name,
            &before_summary,
            &after_summary,
            vec![entry.id.clone()],
            ops,
        )?;
        self.reg.delete_key_tree(hive, &path)?;

        Ok(MutationOutcome {
            snapshot_id: snap_id,
            action,
            affected_count: 1,
            requires_explorer_restart: entry.kind == MenuKind::ClassicCom,
        })
    }

    /// Safely cleans all detected dead/orphaned classic entries in one atomic snapshot.
    pub fn clean_dead_entries(
        &mut self,
        entries: &[MenuEntry],
    ) -> Result<MutationOutcome, MutationError> {
        let mut ops = Vec::new();
        let mut targets = Vec::new();
        let mut ids = Vec::new();

        for entry in entries {
            if !entry.is_dead_entry || entry.protection == ProtectionLevel::SystemCritical {
                continue;
            }
            if !matches!(entry.kind, MenuKind::ClassicShell | MenuKind::ClassicCom) {
                continue;
            }
            let (hive, path) = resolve_backing_key(self.reg, entry)?;
            if is_protected_root_path(&path) {
                continue;
            }
            let before_tree = self.reg.snapshot_key_tree(hive, &path);
            if before_tree.is_none() {
                continue;
            }
            ops.push(RevertOp::RestoreKeyTree {
                hive,
                path: path.clone(),
                previous: before_tree,
            });
            targets.push((hive, path));
            ids.push(entry.id.clone());
        }

        if targets.is_empty() {
            return Err(MutationError::UnsupportedAction {
                reason: "当前没有可安全清理的失效残余项".to_string(),
            });
        }

        let count = targets.len();
        let action = format!("批量清理 {count} 个失效残余右键项");
        let before_summary = format!("存在 {count} 个指向已卸载程序的失效注册表项");
        let after_summary = format!("已全部备份 .reg 并安全清理（共 {count} 项）");
        let snap_id = self.persist_snapshot(
            &action,
            &format!("{count} 个失效残余项"),
            &before_summary,
            &after_summary,
            ids,
            ops,
        )?;
        for (hive, path) in targets {
            self.reg.delete_key_tree(hive, &path)?;
        }

        Ok(MutationOutcome {
            snapshot_id: snap_id,
            action,
            affected_count: count,
            requires_explorer_restart: true,
        })
    }

    /// Switches Windows 11 Explorer context menu between Classic and Modern styles.
    pub fn set_win11_classic_menu(
        &mut self,
        enable_classic: bool,
    ) -> Result<MutationOutcome, MutationError> {
        let hive = RegistryHive::Hkcu;
        let before_tree = self.reg.snapshot_key_tree(hive, WIN11_CLASSIC_CLSID_ROOT);
        let was_classic = before_tree.is_some();
        let ops = vec![RevertOp::RestoreKeyTree {
            hive,
            path: WIN11_CLASSIC_CLSID_ROOT.to_string(),
            previous: before_tree,
        }];

        let (action, before_summary, after_summary) = if enable_classic {
            (
                "切换 Windows 11 右键菜单为经典风格".to_string(),
                if was_classic {
                    "已处于经典右键菜单风格".to_string()
                } else {
                    "Windows 11 默认新版现代菜单风格".to_string()
                },
                "已启用 Windows 11 经典右键菜单风格".to_string(),
            )
        } else {
            (
                "恢复 Windows 11 右键菜单为新版现代风格".to_string(),
                if was_classic {
                    "已启用经典右键菜单覆盖键".to_string()
                } else {
                    "已处于默认新版现代风格".to_string()
                },
                "已恢复 Windows 11 默认新版现代菜单风格".to_string(),
            )
        };

        let snap_id = self.persist_snapshot(
            &action,
            "Windows 11 右键菜单风格",
            &before_summary,
            &after_summary,
            vec!["system:win11_menu_style".to_string()],
            ops,
        )?;

        if enable_classic {
            self.reg.create_key(hive, WIN11_CLASSIC_INPROC_PATH)?;
            self.reg.set_value(
                hive,
                WIN11_CLASSIC_INPROC_PATH,
                "",
                &RegistryValue::Sz(String::new()),
            )?;
        } else if self.reg.key_exists(hive, WIN11_CLASSIC_CLSID_ROOT) {
            self.reg.delete_key_tree(hive, WIN11_CLASSIC_CLSID_ROOT)?;
        }

        Ok(MutationOutcome {
            snapshot_id: snap_id,
            action,
            affected_count: 1,
            requires_explorer_restart: true,
        })
    }

    /// Rolls back a specific snapshot record by replaying its inverse operations.
    pub fn rollback_snapshot(&mut self, snapshot_id: &str) -> Result<SnapshotRecord, MutationError> {
        let record = self.snapshots.load(snapshot_id)?;
        for op in record.operations.iter().rev() {
            match op {
                RevertOp::RestoreValue {
                    hive,
                    path,
                    name,
                    previous,
                    key_existed_before,
                } => match previous {
                    Some(val) => {
                        self.reg.set_value(*hive, path, name, val)?;
                    }
                    None => {
                        self.reg.delete_value(*hive, path, name)?;
                        if !key_existed_before
                            && self.reg.value_names(*hive, path).is_empty()
                            && self.reg.subkeys(*hive, path).is_empty()
                        {
                            let _ = self.reg.delete_key_tree(*hive, path);
                        }
                    }
                },
                RevertOp::RestoreKeyTree {
                    hive,
                    path,
                    previous,
                } => {
                    if self.reg.key_exists(*hive, path) {
                        self.reg.delete_key_tree(*hive, path)?;
                    }
                    if let Some(tree) = previous {
                        self.reg.restore_key_tree(tree)?;
                    }
                }
            }
        }
        self.snapshots.mark_rolled_back(snapshot_id)?;
        self.snapshots.load(snapshot_id)
    }

    /// Rolls back the most recent snapshot that has not yet been rolled back.
    pub fn rollback_latest(&mut self) -> Result<SnapshotRecord, MutationError> {
        let records = self.snapshots.list()?;
        let latest = records
            .into_iter()
            .find(|r| !r.rolled_back)
            .ok_or_else(|| MutationError::SnapshotNotFound("没有可回滚的历史快照".to_string()))?;
        self.rollback_snapshot(&latest.id)
    }

    fn persist_snapshot(
        &mut self,
        action: &str,
        target_name: &str,
        before_summary: &str,
        after_summary: &str,
        entry_ids: Vec<String>,
        operations: Vec<RevertOp>,
    ) -> Result<String, MutationError> {
        let (id, created_unix_secs) = new_snapshot_id();
        let mut record = SnapshotRecord {
            id: id.clone(),
            created_unix_secs,
            action: action.to_string(),
            target_name: target_name.to_string(),
            before_summary: before_summary.to_string(),
            after_summary: after_summary.to_string(),
            entry_ids,
            operations,
            reg_backup_file: None,
            rolled_back: false,
        };
        self.snapshots.save(&mut record)?;
        Ok(id)
    }
}

fn ensure_not_critical(entry: &MenuEntry) -> Result<(), MutationError> {
    if entry.protection == ProtectionLevel::SystemCritical {
        return Err(MutationError::ProtectedSystemItem {
            name: entry.display_name.clone(),
            reason: entry
                .protection_reason
                .clone()
                .unwrap_or_else(|| "Windows 系统核心功能".to_string()),
        });
    }
    Ok(())
}

/// Resolves an `HKCR\<subpath>` entry to its actual writable backing hive
/// (`HKCU\Software\Classes\<subpath>` or `HKLM\SOFTWARE\Classes\<subpath>`).
pub fn resolve_backing_key<R: RegistryStore>(
    reg: &R,
    entry: &MenuEntry,
) -> Result<(RegistryHive, String), MutationError> {
    let hive = entry
        .registry_hive
        .ok_or_else(|| MutationError::UnsupportedAction {
            reason: "该条目没有对应的注册表路径".to_string(),
        })?;
    let stripped = entry
        .registry_path
        .strip_prefix(&format!("{}\\", hive.prefix()))
        .unwrap_or(&entry.registry_path)
        .trim_matches('\\');

    if hive != RegistryHive::Hkcr {
        return Ok((hive, stripped.to_string()));
    }

    let hkcu_path = format!(r"Software\Classes\{stripped}");
    if reg.key_exists(RegistryHive::Hkcu, &hkcu_path) {
        return Ok((RegistryHive::Hkcu, hkcu_path));
    }

    let hklm_path = format!(r"SOFTWARE\Classes\{stripped}");
    if reg.key_exists(RegistryHive::Hklm, &hklm_path) {
        return Ok((RegistryHive::Hklm, hklm_path));
    }

    Ok((RegistryHive::Hkcr, stripped.to_string()))
}

pub fn is_protected_root_path(path: &str) -> bool {
    let lower = path.trim_matches('\\').to_ascii_lowercase();
    let stripped = lower
        .strip_prefix(r"software\classes\")
        .unwrap_or(lower.as_str());
    PROTECTED_ROOT_SUFFIXES
        .iter()
        .any(|root| *root == lower || *root == stripped)
}

fn ensure_not_protected_root(path: &str) -> Result<(), MutationError> {
    if is_protected_root_path(path) {
        return Err(MutationError::ProtectedRootKey {
            path: path.to_string(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ItemStatus, MenuScope};
    use crate::registry::{MemoryRegistry, RegistryView};
    use crate::snapshot::MemorySnapshotStore;

    fn sample_shell_entry(name: &str, path: &str, protection: ProtectionLevel) -> MenuEntry {
        MenuEntry {
            id: format!("classic_shell:file:{}", name.to_ascii_lowercase()),
            display_name: name.to_string(),
            raw_name: name.to_string(),
            source_app: "TestApp".to_string(),
            scope: MenuScope::AllFiles,
            kind: MenuKind::ClassicShell,
            status: ItemStatus::Enabled,
            protection,
            protection_reason: if protection == ProtectionLevel::SystemCritical {
                Some("核心命令".to_string())
            } else {
                None
            },
            registry_hive: Some(RegistryHive::Hkcr),
            registry_path: path.to_string(),
            command: Some(r#""C:\Test\app.exe" "%1""#.to_string()),
            icon_location: None,
            clsid: None,
            package_full_name: None,
            item_type_filter: Some("*".to_string()),
            extended_shift_only: false,
            target_path: Some(r"C:\Test\app.exe".to_string()),
            target_exists: Some(true),
            is_dead_entry: false,
        }
    }

    #[test]
    fn blocks_critical_items_and_root_keys() {
        let mut reg = MemoryRegistry::new();
        let mut snaps = MemorySnapshotStore::new();
        let critical = sample_shell_entry("open", r"HKCR\*\shell\open", ProtectionLevel::SystemCritical);

        let mut engine = MutationEngine::new(&mut reg, &mut snaps);
        assert!(matches!(
            engine.disable_entry(&critical),
            Err(MutationError::ProtectedSystemItem { .. })
        ));
        assert!(matches!(
            engine.delete_entry(&critical),
            Err(MutationError::ProtectedSystemItem { .. })
        ));

        let bad_root = sample_shell_entry("root", r"HKCR\*\shell", ProtectionLevel::ThirdParty);
        assert!(matches!(
            engine.delete_entry(&bad_root),
            Err(MutationError::ProtectedRootKey { .. })
        ));
        assert!(snaps.records.is_empty());
    }

    #[test]
    fn aborts_mutation_if_snapshot_persistence_fails() {
        let mut reg = MemoryRegistry::new();
        reg.set_string(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\MyTool\command",
            "",
            r#""C:\Test\app.exe" "%1""#,
        );
        let mut snaps = MemorySnapshotStore {
            fail_on_save: true,
            ..Default::default()
        };
        let entry = sample_shell_entry("MyTool", r"HKCR\*\shell\MyTool", ProtectionLevel::ThirdParty);

        let mut engine = MutationEngine::new(&mut reg, &mut snaps);
        assert!(matches!(
            engine.disable_entry(&entry),
            Err(MutationError::SnapshotFailed(_))
        ));
        assert!(!reg.value_exists(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\MyTool",
            "LegacyDisable"
        ));
    }

    #[test]
    fn lossless_disable_and_rollback_roundtrip_for_classic_shell_and_com() {
        let mut reg = MemoryRegistry::new();
        reg.set_string(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\MyTool\command",
            "",
            r#""C:\Test\app.exe" "%1""#,
        );
        let mut snaps = MemorySnapshotStore::new();
        let shell_entry =
            sample_shell_entry("MyTool", r"HKCR\*\shell\MyTool", ProtectionLevel::ThirdParty);

        let out = MutationEngine::new(&mut reg, &mut snaps)
            .disable_entry(&shell_entry)
            .expect("disable ok");
        assert!(reg.value_exists(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\MyTool",
            "LegacyDisable"
        ));

        MutationEngine::new(&mut reg, &mut snaps)
            .rollback_snapshot(&out.snapshot_id)
            .expect("rollback ok");
        assert!(!reg.value_exists(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\MyTool",
            "LegacyDisable"
        ));

        // Now test Win11 Modern COM block & rollback
        let com_entry = MenuEntry {
            id: "win11_modern:{0002dead-9bf7-4cfa-8a5c-de8679340001}".to_string(),
            display_name: "ShellBandiView".to_string(),
            raw_name: "BandiView".to_string(),
            source_app: "ShellBandiView".to_string(),
            scope: MenuScope::Win11Modern,
            kind: MenuKind::Win11ModernCom,
            status: ItemStatus::Enabled,
            protection: ProtectionLevel::ThirdParty,
            protection_reason: None,
            registry_hive: Some(RegistryHive::Hkcr),
            registry_path: r"HKCR\PackagedCom\Package\Demo\Class\{0002DEAD-9BF7-4CFA-8A5C-DE8679340001}"
                .to_string(),
            command: None,
            icon_location: None,
            clsid: Some("{0002DEAD-9BF7-4CFA-8A5C-DE8679340001}".to_string()),
            package_full_name: Some("Demo".to_string()),
            item_type_filter: Some("*".to_string()),
            extended_shift_only: false,
            target_path: None,
            target_exists: None,
            is_dead_entry: false,
        };

        let out = MutationEngine::new(&mut reg, &mut snaps)
            .disable_entry(&com_entry)
            .expect("block com ok");
        assert!(reg.value_exists(
            RegistryHive::Hkcu,
            BLOCKED_EXTENSIONS_PATH,
            "{0002DEAD-9BF7-4CFA-8A5C-DE8679340001}"
        ));
        MutationEngine::new(&mut reg, &mut snaps)
            .rollback_snapshot(&out.snapshot_id)
            .expect("rollback com ok");
        assert!(!reg.value_exists(
            RegistryHive::Hkcu,
            BLOCKED_EXTENSIONS_PATH,
            "{0002DEAD-9BF7-4CFA-8A5C-DE8679340001}"
        ));
    }

    #[test]
    fn delete_and_rollback_restores_entire_key_tree_and_typed_values() {
        let mut reg = MemoryRegistry::new();
        reg.set_named_value(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\GhostApp",
            "MUIVerb",
            RegistryValue::Sz("幽灵软件".to_string()),
        );
        reg.set_named_value(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\GhostApp",
            "Flags",
            RegistryValue::Dword(42),
        );
        reg.set_named_value(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\GhostApp\command",
            "",
            RegistryValue::ExpandSz(r"%ProgramFiles%\Ghost\ghost.exe %1".to_string()),
        );

        let before = reg
            .snapshot_key_tree(RegistryHive::Hkcu, r"Software\Classes\*\shell\GhostApp")
            .expect("before tree");

        let mut entry =
            sample_shell_entry("GhostApp", r"HKCR\*\shell\GhostApp", ProtectionLevel::ThirdParty);
        entry.is_dead_entry = true;

        let mut snaps = MemorySnapshotStore::new();
        let out = MutationEngine::new(&mut reg, &mut snaps)
            .clean_dead_entries(&[entry])
            .expect("clean dead entries ok");
        assert_eq!(out.affected_count, 1);
        assert!(!reg.key_exists(RegistryHive::Hkcu, r"Software\Classes\*\shell\GhostApp"));
        assert_eq!(snaps.reg_scripts.len(), 1);
        assert!(snaps.reg_scripts[0]
            .1
            .contains("Windows Registry Editor Version 5.00"));

        MutationEngine::new(&mut reg, &mut snaps)
            .rollback_latest()
            .expect("rollback latest ok");
        let after = reg
            .snapshot_key_tree(RegistryHive::Hkcu, r"Software\Classes\*\shell\GhostApp")
            .expect("after tree restored");
        assert_eq!(before, after);
    }

    #[test]
    fn switches_win11_classic_menu_and_rolls_back_cleanly() {
        let mut reg = MemoryRegistry::new();
        let mut snaps = MemorySnapshotStore::new();

        let out = MutationEngine::new(&mut reg, &mut snaps)
            .set_win11_classic_menu(true)
            .expect("enable win11 classic ok");
        assert_eq!(
            reg.value_string(RegistryHive::Hkcu, WIN11_CLASSIC_INPROC_PATH, "")
                .as_deref(),
            Some("")
        );

        MutationEngine::new(&mut reg, &mut snaps)
            .rollback_snapshot(&out.snapshot_id)
            .expect("rollback win11 classic ok");
        assert!(!reg.key_exists(RegistryHive::Hkcu, WIN11_CLASSIC_CLSID_ROOT));
    }
}
