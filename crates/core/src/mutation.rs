use crate::model::{
    CustomMenuPosition, CustomMenuSpec, MenuEntry, MenuKind, MenuScope, ProtectionLevel,
    RegistryHive, ScanReport,
};
use crate::preset::PresetImportPlan;
use crate::protection::normalize_clsid;
use crate::registry::{KeyTreeSnapshot, RegistryStore, RegistryValue};
use crate::sendto::SendToStore;
use crate::snapshot::{new_snapshot_id, RevertOp, SnapshotRecord, SnapshotStore};
use crate::templates::{find_template, is_safe_template_script_name, MenuTemplate};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use thiserror::Error;

const SHELL_NEW_DISABLED_SUFFIX: &str = ".frcm_disabled";

pub(crate) const BLOCKED_EXTENSIONS_PATH: &str =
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

    #[error("{0}")]
    MissingTemplateDependency(&'static str),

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum RestoreOrigin {
    MenuOnly,
    Interactive,
    Compensation,
}

pub mod batch;
pub mod journal;

// Only a rule plan computed against the current scan can reach this path.
impl<R: RegistryStore, S: SnapshotStore> MutationEngine<'_, R, S> {
    pub(crate) fn save_transfer(
        mut self,
        report: &ScanReport,
        ids: Vec<String>,
        next: crate::guard::GuardBook,
    ) -> Result<MutationOutcome, MutationError> {
        self.snapshots.ensure_guard_writable()?;
        self.origin = Some("batch_rules");
        self.run_batch(
            "迁移保护规则 / Transfer rules".into(),
            report,
            ids,
            vec![],
            Some(next),
        )
    }
}

pub(crate) fn machine_block<R: RegistryStore>(
    reg: &R,
    e: &MenuEntry,
) -> Result<bool, MutationError> {
    match crate::guard::class(e) {
        Some(c) => Ok(reg
            .checked_value(RegistryHive::Hklm, BLOCKED_EXTENSIONS_PATH, &c)?
            .is_some()),
        None => Ok(false),
    }
}

/// Safe mutation coordinator enforcing:
/// 1. System-critical protection & root-key guards
/// 2. Snapshot-before-write guarantee (if snapshot fails, zero writes happen)
/// 3. Lossless reversible rollback (Registry + ShellNew + SendTo)
pub struct MutationEngine<'a, R: RegistryStore, S: SnapshotStore> {
    reg: &'a mut R,
    snapshots: &'a mut S,
    sendto: Option<&'a mut dyn SendToStore>,
    scripts_dir: Option<PathBuf>,
    origin: Option<&'static str>,
}

impl<'a, R: RegistryStore, S: SnapshotStore> MutationEngine<'a, R, S> {
    pub fn new(reg: &'a mut R, snapshots: &'a mut S) -> Self {
        Self {
            reg,
            snapshots,
            sendto: None,
            scripts_dir: None,
            origin: None,
        }
    }

    pub(crate) fn with_origin(mut self, origin: &'static str) -> Self {
        self.origin = Some(origin);
        self
    }
    pub fn with_sendto(mut self, sendto: &'a mut dyn SendToStore) -> Self {
        self.sendto = Some(sendto);
        self
    }

    pub fn with_scripts_dir(mut self, scripts_dir: PathBuf) -> Self {
        self.scripts_dir = Some(scripts_dir);
        self
    }

    /// Remove the previous development build's Run value. New installations
    /// do not create a registry startup entry.
    pub fn clear_legacy_login(&mut self) -> Result<MutationOutcome, MutationError> {
        use crate::guard::{login_command, login_enabled, RUN, RUN_NAME};
        let h = RegistryHive::Hkcu;
        let cmd = RegistryValue::Sz(login_command()?);
        if !login_enabled(self.reg)? {
            return Err(unsafe_target());
        }
        let prev = Some(cmd);
        let op = RevertOp::RestoreValue {
            hive: h,
            path: RUN.into(),
            name: RUN_NAME.into(),
            previous: prev.clone(),
            key_existed_before: self.reg.checked_exists(h, RUN)?,
        };
        let (before, after) = ("On", "Off");
        let action = String::from("已移除旧登录项 / Removed legacy sign-in entry");
        let snap = self.persist_snapshot(
            &action,
            "登录守护 / Login guard",
            before,
            after,
            vec!["guard:login".into()],
            vec![op],
        )?;
        if self.reg.checked_value(h, RUN, RUN_NAME)? != prev {
            return Err(unsafe_target());
        }
        self.transaction(&snap, |e| {
            e.reg.delete_value(h, RUN, RUN_NAME)?;
            e.complete(MutationOutcome {
                snapshot_id: snap.clone(),
                action,
                affected_count: 1,
                requires_explorer_restart: false,
            })
        })
    }

    pub fn disable_entry(&mut self, entry: &MenuEntry) -> Result<MutationOutcome, MutationError> {
        ensure_not_critical(entry)?;

        match entry.kind {
            MenuKind::ClassicShell => {
                let (hive, path) = resolve_backing_key(self.reg, entry)?;
                ensure_not_protected_root(&path)?;

                let key_existed = self.reg.checked_exists(hive, &path)?;
                let prev = self.reg.checked_value(hive, &path, "LegacyDisable")?;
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
                self.transaction(&snap_id, |engine| {
                    engine.reg.set_value(
                        hive,
                        &path,
                        "LegacyDisable",
                        &RegistryValue::Sz(String::new()),
                    )?;

                    engine.complete(MutationOutcome {
                        snapshot_id: snap_id.clone(),
                        action,
                        affected_count: 1,
                        requires_explorer_restart: false,
                    })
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
                let key_existed = self.reg.checked_exists(hive, BLOCKED_EXTENSIONS_PATH)?;
                let prev = self
                    .reg
                    .checked_value(hive, BLOCKED_EXTENSIONS_PATH, &clsid)?;
                let ops = vec![RevertOp::RestoreValue {
                    hive,
                    path: BLOCKED_EXTENSIONS_PATH.to_string(),
                    name: clsid.clone(),
                    previous: prev,
                    key_existed_before: key_existed,
                }];

                let action = format!("无损屏蔽扩展: {} ({clsid})", entry.display_name);
                let before_summary = format!("已启用（CLSID {clsid} 未被屏蔽）");
                let after_summary =
                    format!("已无损屏蔽（已将 {clsid} 写入 Shell Extensions\\Blocked）");
                let snap_id = self.persist_snapshot(
                    &action,
                    &entry.display_name,
                    &before_summary,
                    &after_summary,
                    vec![entry.id.clone()],
                    ops,
                )?;
                self.transaction(&snap_id, |engine| {
                    engine.reg.set_value(
                        hive,
                        BLOCKED_EXTENSIONS_PATH,
                        &clsid,
                        &RegistryValue::Sz(String::new()),
                    )?;

                    engine.complete(MutationOutcome {
                        snapshot_id: snap_id.clone(),
                        action,
                        affected_count: 1,
                        requires_explorer_restart: true,
                    })
                })
            }
            MenuKind::ShellNew => {
                let (hive, active_path) = resolve_backing_key(self.reg, entry)?;
                ensure_not_protected_root(&active_path)?;
                if active_path
                    .to_ascii_lowercase()
                    .ends_with(SHELL_NEW_DISABLED_SUFFIX)
                {
                    return Err(MutationError::UnsupportedAction {
                        reason: "该新建菜单项已经处于隐藏状态".to_string(),
                    });
                }
                let disabled_path = format!("{active_path}{SHELL_NEW_DISABLED_SUFFIX}");
                let active_tree =
                    self.reg
                        .snapshot_key_tree(hive, &active_path)?
                        .ok_or_else(|| {
                            MutationError::RegistryError(format!("未找到新建菜单键: {active_path}"))
                        })?;
                let prev_disabled = self.reg.snapshot_key_tree(hive, &disabled_path)?;

                let ops = vec![
                    RevertOp::RestoreKeyTree {
                        hive,
                        path: disabled_path.clone(),
                        previous: prev_disabled,
                    },
                    RevertOp::RestoreKeyTree {
                        hive,
                        path: active_path.clone(),
                        previous: Some(active_tree.clone()),
                    },
                ];

                let action = format!("无损隐藏新建菜单项: {}", entry.display_name);
                let before_summary = format!("已启用（存在 {}）", active_path);
                let after_summary = format!("已无损隐藏（备份迁移至 {}）", disabled_path);
                let snap_id = self.persist_snapshot(
                    &action,
                    &entry.display_name,
                    &before_summary,
                    &after_summary,
                    vec![entry.id.clone()],
                    ops,
                )?;
                self.transaction(&snap_id, |engine| {
                    let relocated = rekey_tree(&active_tree, &active_path, &disabled_path);
                    if engine.reg.checked_exists(hive, &disabled_path)? {
                        engine.reg.delete_key_tree(hive, &disabled_path)?;
                    }
                    engine.reg.restore_key_tree(&relocated)?;
                    engine.reg.delete_key_tree(hive, &active_path)?;

                    engine.complete(MutationOutcome {
                        snapshot_id: snap_id.clone(),
                        action,
                        affected_count: 1,
                        requires_explorer_restart: false,
                    })
                })
            }
            MenuKind::SendTo => {
                let file_path = entry
                    .target_path
                    .as_deref()
                    .unwrap_or(entry.registry_path.as_str());
                let p = Path::new(file_path);
                let was_hidden = {
                    let store =
                        self.sendto
                            .as_deref()
                            .ok_or_else(|| MutationError::UnsupportedAction {
                                reason: "未注入 SendTo 存储后端".to_string(),
                            })?;
                    store.is_hidden(p)?
                };
                let ops = vec![RevertOp::RestoreFileHiddenAttr {
                    path: file_path.to_string(),
                    was_hidden,
                    identity: self
                        .sendto
                        .as_deref()
                        .ok_or_else(unsafe_target)?
                        .read_file(Path::new(file_path))?
                        .ok_or_else(unsafe_target)?,
                }];

                let action = format!("无损隐藏「发送到」项: {}", entry.display_name);
                let before_summary = "已启用（发送到快捷方式可见）".to_string();
                let after_summary = "已无损隐藏（设置文件隐藏属性）".to_string();
                let snap_id = self.persist_snapshot(
                    &action,
                    &entry.display_name,
                    &before_summary,
                    &after_summary,
                    vec![entry.id.clone()],
                    ops,
                )?;
                self.transaction(&snap_id, |engine| {
                    let store = engine.sendto.as_deref_mut().ok_or_else(|| {
                        MutationError::UnsupportedAction {
                            reason: "未注入 SendTo 存储后端".to_string(),
                        }
                    })?;
                    store.set_hidden(p, true)?;

                    engine.complete(MutationOutcome {
                        snapshot_id: snap_id.clone(),
                        action,
                        affected_count: 1,
                        requires_explorer_restart: false,
                    })
                })
            }
        }
    }

    /// The built-in Library Location handler can ignore Blocked. Only a new
    /// user shadow over this exact, known system leaf is allowed.
    pub fn hide_library(&mut self, entry: &MenuEntry) -> Result<MutationOutcome, MutationError> {
        use crate::scanner::{LIBRARY_CLSID, LIBRARY_PATH};
        ensure_not_critical(entry)?;
        let path = format!(r"Software\Classes\{LIBRARY_PATH}");
        let hive = RegistryHive::Hkcu;
        if entry.kind != MenuKind::ClassicCom
            || entry.clsid.as_deref() != Some(LIBRARY_CLSID)
            || !entry
                .registry_path
                .eq_ignore_ascii_case(&format!(r"HKCR\{LIBRARY_PATH}"))
            || self.reg.checked_exists(hive, &path)?
            || self
                .reg
                .checked_value(RegistryHive::Hklm, &path, "")?
                .and_then(|v| v.as_string_lossy())
                .and_then(|v| normalize_clsid(&v))
                .as_deref()
                != Some(LIBRARY_CLSID)
        {
            return Err(unsafe_target());
        }
        let action = "兼容隐藏库菜单 / Hide Library Location".to_owned();
        let snap = self.persist_snapshot(
            &action,
            &entry.display_name,
            "System registration",
            "User override",
            vec![entry.id.clone()],
            vec![RevertOp::RestoreKeyTree {
                hive,
                path: path.clone(),
                previous: None,
            }],
        )?;
        self.transaction(&snap, |engine| {
            engine
                .reg
                .set_value(hive, &path, "", &RegistryValue::Sz(String::new()))?;
            engine.complete(MutationOutcome {
                snapshot_id: snap.clone(),
                action,
                affected_count: 1,
                requires_explorer_restart: true,
            })
        })
    }

    pub fn enable_entry(&mut self, entry: &MenuEntry) -> Result<MutationOutcome, MutationError> {
        ensure_not_critical(entry)?;
        if machine_block(self.reg, entry)? {
            return Err(unsafe_target());
        }
        self.snapshots.check_pending(None)?;
        let shared = matches!(entry.kind, MenuKind::ClassicCom | MenuKind::Win11ModernCom)
            .then_some(entry.clsid.as_deref())
            .flatten();
        let before = self.snapshots.guard_book()?;
        crate::guard::disarm(self.snapshots, std::slice::from_ref(&entry.id), shared, &[])?;
        let result = self.enable_without_guard(entry);
        if result.is_err() && self.snapshots.guard_book()? != before {
            self.snapshots.save_guards(&before)?;
        }
        result
    }

    pub(crate) fn enable_without_guard(
        &mut self,
        entry: &MenuEntry,
    ) -> Result<MutationOutcome, MutationError> {
        ensure_not_critical(entry)?;
        match entry.kind {
            MenuKind::ClassicShell => {
                let (hive, path) = resolve_backing_key(self.reg, entry)?;
                ensure_not_protected_root(&path)?;

                let mut ops = Vec::new();
                let mut to_remove = Vec::new();
                for flag in ["LegacyDisable", "ProgrammaticAccessOnly"] {
                    if let Some(prev) = self.reg.checked_value(hive, &path, flag)? {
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
                let before_summary =
                    "已禁用（存在 LegacyDisable / ProgrammaticAccessOnly 标记）".to_string();
                let after_summary = "已恢复启用（移除禁用标记）".to_string();
                let snap_id = self.persist_snapshot(
                    &action,
                    &entry.display_name,
                    &before_summary,
                    &after_summary,
                    vec![entry.id.clone()],
                    ops,
                )?;
                self.transaction(&snap_id, |engine| {
                    for flag in to_remove {
                        engine.reg.delete_value(hive, &path, flag)?;
                    }

                    engine.complete(MutationOutcome {
                        snapshot_id: snap_id.clone(),
                        action,
                        affected_count: 1,
                        requires_explorer_restart: false,
                    })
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
                {
                    let hive = RegistryHive::Hkcu;
                    if let Some(prev) =
                        self.reg
                            .checked_value(hive, BLOCKED_EXTENSIONS_PATH, &clsid)?
                    {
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

                let mut shadow = None;
                if clsid == crate::scanner::LIBRARY_CLSID {
                    let hive = RegistryHive::Hkcu;
                    let path = format!(r"Software\Classes\{}", crate::scanner::LIBRARY_PATH);
                    if let Some(tree) = self.reg.snapshot_key_tree(hive, &path)? {
                        let op = RevertOp::RestoreKeyTree {
                            hive,
                            path: path.clone(),
                            previous: Some(tree.clone()),
                        };
                        if tree.values.len()!=1 || !tree.subkeys.is_empty() || tree.values.get("")!=Some(&RegistryValue::Sz(String::new()))
                            || !self.snapshots.list()?.iter().any(|r|!r.rolled_back && r.expected.as_deref()==Some(std::slice::from_ref(&op))
                                && matches!(r.operations.as_slice(),[RevertOp::RestoreKeyTree{hive:RegistryHive::Hkcu,path:p,previous:None}] if p==&path)){
                            return Err(unsafe_target())
                        }
                        ops.push(op);
                        shadow = Some(path);
                    }
                }
                if targets.is_empty() && shadow.is_none() {
                    return Err(unsafe_target());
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
                self.transaction(&snap_id, |engine| {
                    if let Some(ref p) = shadow {
                        engine.reg.delete_key_tree(RegistryHive::Hkcu, p)?;
                    }
                    for hive in targets {
                        engine
                            .reg
                            .delete_value(hive, BLOCKED_EXTENSIONS_PATH, &clsid)?;
                    }
                    if machine_block(engine.reg, entry)?
                        || engine
                            .reg
                            .checked_value(RegistryHive::Hkcu, BLOCKED_EXTENSIONS_PATH, &clsid)?
                            .is_some()
                    {
                        return Err(unsafe_target());
                    }

                    engine.complete(MutationOutcome {
                        snapshot_id: snap_id.clone(),
                        action,
                        affected_count: 1,
                        requires_explorer_restart: true,
                    })
                })
            }
            MenuKind::ShellNew => {
                let (hive, disabled_path) = resolve_backing_key(self.reg, entry)?;
                ensure_not_protected_root(&disabled_path)?;
                let lower = disabled_path.to_ascii_lowercase();
                let Some(stripped_len) =
                    lower.strip_suffix(SHELL_NEW_DISABLED_SUFFIX).map(str::len)
                else {
                    return Err(MutationError::UnsupportedAction {
                        reason: "该新建菜单项已处于启用状态".to_string(),
                    });
                };
                let active_path = disabled_path[..stripped_len].to_string();
                let disabled_tree = self
                    .reg
                    .snapshot_key_tree(hive, &disabled_path)?
                    .ok_or_else(|| {
                        MutationError::RegistryError(format!(
                            "未找到已隐藏的新建菜单备份键: {disabled_path}"
                        ))
                    })?;
                let prev_active = self.reg.snapshot_key_tree(hive, &active_path)?;

                let ops = vec![
                    RevertOp::RestoreKeyTree {
                        hive,
                        path: active_path.clone(),
                        previous: prev_active,
                    },
                    RevertOp::RestoreKeyTree {
                        hive,
                        path: disabled_path.clone(),
                        previous: Some(disabled_tree.clone()),
                    },
                ];

                let action = format!("恢复显示新建菜单项: {}", entry.display_name);
                let before_summary = format!("已隐藏（备份位于 {}）", disabled_path);
                let after_summary = format!("已恢复启用（还原至 {}）", active_path);
                let snap_id = self.persist_snapshot(
                    &action,
                    &entry.display_name,
                    &before_summary,
                    &after_summary,
                    vec![entry.id.clone()],
                    ops,
                )?;
                self.transaction(&snap_id, |engine| {
                    let restored = rekey_tree(&disabled_tree, &disabled_path, &active_path);
                    if engine.reg.checked_exists(hive, &active_path)? {
                        engine.reg.delete_key_tree(hive, &active_path)?;
                    }
                    engine.reg.restore_key_tree(&restored)?;
                    engine.reg.delete_key_tree(hive, &disabled_path)?;

                    engine.complete(MutationOutcome {
                        snapshot_id: snap_id.clone(),
                        action,
                        affected_count: 1,
                        requires_explorer_restart: false,
                    })
                })
            }
            MenuKind::SendTo => {
                let file_path = entry
                    .target_path
                    .as_deref()
                    .unwrap_or(entry.registry_path.as_str());
                let p = Path::new(file_path);
                let was_hidden = {
                    let store =
                        self.sendto
                            .as_deref()
                            .ok_or_else(|| MutationError::UnsupportedAction {
                                reason: "未注入 SendTo 存储后端".to_string(),
                            })?;
                    store.is_hidden(p)?
                };
                let ops = vec![RevertOp::RestoreFileHiddenAttr {
                    path: file_path.to_string(),
                    was_hidden,
                    identity: self
                        .sendto
                        .as_deref()
                        .ok_or_else(unsafe_target)?
                        .read_file(Path::new(file_path))?
                        .ok_or_else(unsafe_target)?,
                }];

                let action = format!("恢复显示「发送到」项: {}", entry.display_name);
                let before_summary = "已隐藏（带有隐藏文件属性）".to_string();
                let after_summary = "已恢复显示（移除文件隐藏属性）".to_string();
                let snap_id = self.persist_snapshot(
                    &action,
                    &entry.display_name,
                    &before_summary,
                    &after_summary,
                    vec![entry.id.clone()],
                    ops,
                )?;
                self.transaction(&snap_id, |engine| {
                    let store = engine.sendto.as_deref_mut().ok_or_else(|| {
                        MutationError::UnsupportedAction {
                            reason: "未注入 SendTo 存储后端".to_string(),
                        }
                    })?;
                    store.set_hidden(p, false)?;

                    engine.complete(MutationOutcome {
                        snapshot_id: snap_id.clone(),
                        action,
                        affected_count: 1,
                        requires_explorer_restart: false,
                    })
                })
            }
        }
    }

    /// Creates a brand-new user-scoped custom classic shell context menu entry under
    /// `HKCU\Software\Classes\<scope>\shell\<generated_key>` with automatic rollback snapshot.
    pub fn create_custom_shell_entry(
        &mut self,
        spec: &CustomMenuSpec,
    ) -> Result<MutationOutcome, MutationError> {
        let display_name = spec.display_name.trim();
        let command = spec.command.trim();
        if display_name.is_empty() {
            return Err(MutationError::UnsupportedAction {
                reason: "菜单显示名称不能为空".to_string(),
            });
        }
        if command.is_empty()
            || command.contains('\0')
            || display_name.contains('\0')
            || spec
                .icon_location
                .as_ref()
                .is_some_and(|s| s.contains('\0'))
        {
            return Err(MutationError::UnsupportedAction {
                reason: "执行命令不能为空".to_string(),
            });
        }
        let scope_base =
            custom_scope_reg_base(spec.scope).ok_or_else(|| MutationError::UnsupportedAction {
                reason: "仅支持在文件、文件夹、目录空白或桌面空白位置新建自定义菜单".to_string(),
            })?;

        let hive = RegistryHive::Hkcu;
        let key_name = generate_unique_custom_key(self.reg, scope_base, display_name)?;
        let item_path = format!(r"Software\Classes\{scope_base}\shell\{key_name}");
        let cmd_path = format!(r"{item_path}\command");
        ensure_not_protected_root(&item_path)?;

        let ops = vec![RevertOp::RestoreKeyTree {
            hive,
            path: item_path.clone(),
            previous: self.reg.snapshot_key_tree(hive, &item_path)?,
        }];
        let action = format!("新增自定义右键项: {display_name}");
        let before_summary = format!("未存在（生效位置：{}）", spec.scope.label_zh());
        let after_summary = format!("已创建自定义命令：{} -> {}", display_name, command);
        let entry_id = format!(
            "classic_shell:{}:{}",
            spec.scope.as_str(),
            key_name.to_ascii_lowercase()
        );

        let snap_id = self.persist_snapshot(
            &action,
            display_name,
            &before_summary,
            &after_summary,
            vec![entry_id],
            ops,
        )?;
        self.transaction(&snap_id, |engine| {
            engine.reg.create_key(hive, &cmd_path)?;
            engine.reg.set_value(
                hive,
                &item_path,
                "",
                &RegistryValue::Sz(display_name.to_string()),
            )?;
            engine.reg.set_value(
                hive,
                &item_path,
                "MUIVerb",
                &RegistryValue::Sz(display_name.to_string()),
            )?;
            engine.reg.set_value(
                hive,
                &cmd_path,
                "",
                &string_value_preserving_expand(None, command),
            )?;

            if let Some(icon) = spec
                .icon_location
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                engine.reg.set_value(
                    hive,
                    &item_path,
                    "Icon",
                    &string_value_preserving_expand(None, icon),
                )?;
            }
            if spec.extended_shift_only {
                engine.reg.set_value(
                    hive,
                    &item_path,
                    "Extended",
                    &RegistryValue::Sz(String::new()),
                )?;
            }
            if let Some(pos) = spec.position.to_reg_value() {
                engine.reg.set_value(
                    hive,
                    &item_path,
                    "Position",
                    &RegistryValue::Sz(pos.to_string()),
                )?;
            }

            engine.complete(MutationOutcome {
                snapshot_id: snap_id.clone(),
                action,
                affected_count: 1,
                requires_explorer_restart: false,
            })
        })
    }

    /// Updates an existing non-critical classic shell menu item in place after saving
    /// a full key-tree backup snapshot & `.reg`.
    pub fn update_custom_shell_entry(
        &mut self,
        entry: &MenuEntry,
        spec: &CustomMenuSpec,
    ) -> Result<MutationOutcome, MutationError> {
        ensure_not_critical(entry)?;
        if entry.kind != MenuKind::ClassicShell {
            return Err(MutationError::UnsupportedAction {
                reason: "仅经典命令类型的右键项支持可视化编辑".to_string(),
            });
        }
        let display_name = spec.display_name.trim();
        let command = spec.command.trim();
        if display_name.is_empty() {
            return Err(MutationError::UnsupportedAction {
                reason: "菜单显示名称不能为空".to_string(),
            });
        }
        if command.is_empty()
            || command.contains('\0')
            || display_name.contains('\0')
            || spec
                .icon_location
                .as_ref()
                .is_some_and(|s| s.contains('\0'))
        {
            return Err(MutationError::UnsupportedAction {
                reason: "执行命令不能为空".to_string(),
            });
        }

        let (hive, item_path) = resolve_backing_key(self.reg, entry)?;
        ensure_not_protected_root(&item_path)?;
        let before_tree = self.reg.snapshot_key_tree(hive, &item_path)?;
        let ops = vec![RevertOp::RestoreKeyTree {
            hive,
            path: item_path.clone(),
            previous: before_tree,
        }];

        let action = format!("编辑右键菜单项: {display_name}");
        let before_summary = format!(
            "名称「{}」 | 命令：{}",
            entry.display_name,
            entry.command.as_deref().unwrap_or("-")
        );
        let after_summary = format!("名称「{display_name}」 | 命令：{command}");
        let snap_id = self.persist_snapshot(
            &action,
            display_name,
            &before_summary,
            &after_summary,
            vec![entry.id.clone()],
            ops,
        )?;
        self.transaction(&snap_id, |engine| {
            write_shell_item_values(
                engine.reg,
                hive,
                &item_path,
                &ShellItemFields {
                    display_name,
                    command,
                    icon_location: spec.icon_location.as_deref(),
                    extended_shift_only: spec.extended_shift_only,
                    position: spec.position,
                },
            )?;

            engine.complete(MutationOutcome {
                snapshot_id: snap_id.clone(),
                action,
                affected_count: 1,
                requires_explorer_restart: false,
            })
        })
    }

    /// Adds a new `.lnk` shortcut target into the user's `SendTo` folder with full rollback support.
    pub fn add_sendto_shortcut(
        &mut self,
        display_name: &str,
        target_path: &str,
        arguments: &str,
    ) -> Result<MutationOutcome, MutationError> {
        let name = sanitize_windows_filename(display_name);
        let target = target_path.trim();
        if name.is_empty()
            || name.chars().any(char::is_control)
            || target.contains('\0')
            || arguments.contains('\0')
        {
            return Err(MutationError::UnsupportedAction {
                reason: "「发送到」显示名称不能为空".to_string(),
            });
        }
        if target.is_empty() {
            return Err(MutationError::UnsupportedAction {
                reason: "目标程序或文件夹路径不能为空".to_string(),
            });
        }

        let (lnk_path, prev_bytes) = {
            let store = self
                .sendto
                .as_deref()
                .ok_or_else(|| MutationError::UnsupportedAction {
                    reason: "未注入 SendTo 存储后端".to_string(),
                })?;
            let dir = store.sendto_dir()?;
            let file_name = if name.to_ascii_lowercase().ends_with(".lnk") {
                name.clone()
            } else {
                format!("{name}.lnk")
            };
            let full = dir.join(file_name);
            let prev = store.read_file(&full)?;
            if prev.is_some() {
                return Err(MutationError::UnsupportedAction {
                    reason: "同名快捷方式已存在 / Shortcut already exists".into(),
                });
            }
            (full, prev)
        };

        let path_str = lnk_path.to_string_lossy().to_string();
        let existed = prev_bytes.is_some();
        let ops = vec![RevertOp::RestoreSendToFile {
            path: path_str.clone(),
            existed_before: existed,
            hidden: if existed {
                self.sendto.as_deref().unwrap().is_hidden(&lnk_path)?
            } else {
                false
            },
            bytes: prev_bytes,
        }];

        let action = format!("新增「发送到」目标: {name}");
        let before_summary = if existed {
            format!("原存在同名快捷方式 ({path_str})")
        } else {
            "「发送到」目录中尚未包含此目标".to_string()
        };
        let after_summary = format!("已创建快捷方式「{name}」 -> {target}");
        let snap_id = self.persist_snapshot(
            &action,
            &name,
            &before_summary,
            &after_summary,
            vec![format!("send_to:{}.lnk", name.to_ascii_lowercase())],
            ops,
        )?;
        self.transaction(&snap_id, |engine| {
            let store =
                engine
                    .sendto
                    .as_deref_mut()
                    .ok_or_else(|| MutationError::UnsupportedAction {
                        reason: "未注入 SendTo 存储后端".to_string(),
                    })?;
            store.create_shortcut(&lnk_path, target, arguments.trim())?;

            engine.complete(MutationOutcome {
                snapshot_id: snap_id.clone(),
                action,
                affected_count: 1,
                requires_explorer_restart: false,
            })
        })
    }

    /// Permanently removes a classic shell, classic COM, or SendTo entry after taking a full
    /// backup snapshot (recursive key-tree + `.reg` for registry, full file bytes for SendTo).
    pub fn delete_entry(&mut self, entry: &MenuEntry) -> Result<MutationOutcome, MutationError> {
        ensure_not_critical(entry)?;
        if entry.kind == MenuKind::SendTo {
            let file_path = entry
                .target_path
                .as_deref()
                .unwrap_or(entry.registry_path.as_str());
            let p = Path::new(file_path);
            let prev_bytes = {
                let store =
                    self.sendto
                        .as_deref()
                        .ok_or_else(|| MutationError::UnsupportedAction {
                            reason: "未注入 SendTo 存储后端".to_string(),
                        })?;
                store.read_file(p)?
            };
            let ops = vec![RevertOp::RestoreSendToFile {
                path: file_path.to_string(),
                existed_before: prev_bytes.is_some(),
                hidden: prev_bytes.is_some() && self.sendto.as_deref().unwrap().is_hidden(p)?,
                bytes: prev_bytes,
            }];
            let action = format!("备份并删除「发送到」项: {}", entry.display_name);
            let before_summary = format!("发送到文件存在 ({file_path})");
            let after_summary = "已完整备份文件内容并移除该发送到项（可一键还原）".to_string();
            let snap_id = self.persist_snapshot(
                &action,
                &entry.display_name,
                &before_summary,
                &after_summary,
                vec![entry.id.clone()],
                ops,
            )?;
            return self.transaction(&snap_id, |engine| {
                let store = engine.sendto.as_deref_mut().ok_or_else(|| {
                    MutationError::UnsupportedAction {
                        reason: "未注入 SendTo 存储后端".to_string(),
                    }
                })?;
                store.remove_file(p)?;
                engine.complete(MutationOutcome {
                    snapshot_id: snap_id.clone(),
                    action,
                    affected_count: 1,
                    requires_explorer_restart: false,
                })
            });
        }
        if !matches!(entry.kind, MenuKind::ClassicShell | MenuKind::ClassicCom) {
            return Err(MutationError::UnsupportedAction {
                reason: "为保护系统打包完整度，Win11 现代扩展与新建菜单仅支持无损屏蔽而非物理删除注册表键"
                    .to_string(),
            });
        }

        let (hive, path) = resolve_backing_key(self.reg, entry)?;
        ensure_not_protected_root(&path)?;

        let before_tree = self.reg.snapshot_key_tree(hive, &path)?;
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
        self.transaction(&snap_id, |engine| {
            engine.reg.delete_key_tree(hive, &path)?;

            engine.complete(MutationOutcome {
                snapshot_id: snap_id.clone(),
                action,
                affected_count: 1,
                requires_explorer_restart: entry.kind == MenuKind::ClassicCom,
            })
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
            if !entry.is_dead_entry || entry.protection != ProtectionLevel::ThirdParty {
                continue;
            }
            if !matches!(entry.kind, MenuKind::ClassicShell | MenuKind::ClassicCom)
                || (!self.reg.merged_fallback()
                    && !entry
                        .target_path
                        .as_deref()
                        .is_some_and(crate::scanner::confirmed_missing))
            {
                continue;
            }
            let (hive, path) = resolve_backing_key(self.reg, entry)?;
            if is_protected_root_path(&path) {
                continue;
            }
            let before_tree = self.reg.snapshot_key_tree(hive, &path)?;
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
        self.transaction(&snap_id, |engine| {
            for (hive, path) in targets {
                engine.reg.delete_key_tree(hive, &path)?;
            }

            engine.complete(MutationOutcome {
                snapshot_id: snap_id.clone(),
                action,
                affected_count: count,
                requires_explorer_restart: true,
            })
        })
    }

    /// Switches Windows 11 Explorer context menu between Classic and Modern styles.
    pub fn set_win11_classic_menu(
        &mut self,
        enable_classic: bool,
    ) -> Result<MutationOutcome, MutationError> {
        let hive = RegistryHive::Hkcu;
        let before_tree = self.reg.snapshot_key_tree(hive, WIN11_CLASSIC_CLSID_ROOT)?;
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
        self.transaction(&snap_id, |engine| {
            if enable_classic {
                engine.reg.create_key(hive, WIN11_CLASSIC_INPROC_PATH)?;
                engine.reg.set_value(
                    hive,
                    WIN11_CLASSIC_INPROC_PATH,
                    "",
                    &RegistryValue::Sz(String::new()),
                )?;
            } else if engine.reg.checked_exists(hive, WIN11_CLASSIC_CLSID_ROOT)? {
                engine.reg.delete_key_tree(hive, WIN11_CLASSIC_CLSID_ROOT)?;
            }

            engine.complete(MutationOutcome {
                snapshot_id: snap_id.clone(),
                action,
                affected_count: 1,
                requires_explorer_restart: true,
            })
        })
    }

    /// Installs a built-in practical menu template across all of its target scopes in a single
    /// atomic snapshot under `HKCU\Software\Classes\<scope>\shell\frcm_tpl_<id>`.
    pub fn install_template(
        &mut self,
        template: &MenuTemplate,
        env: &dyn crate::SystemEnvView,
        zh: bool,
    ) -> Result<MutationOutcome, MutationError> {
        check_template_dependency(template, env, zh)?;
        if template.entries.is_empty()
            || (template.helper_script.is_some()
                && self.scripts_dir.is_none()
                && !self.reg.merged_fallback())
        {
            return Err(MutationError::UnsupportedAction {
                reason: "模板不含任何可安装的右键条目".to_string(),
            });
        }
        let hive = RegistryHive::Hkcu;
        let key_name = template.registry_key_name();
        let display_name = template.display_name(zh);

        let mut ops = Vec::new();
        let mut writes = Vec::new();
        let mut entry_ids = Vec::new();

        for spec in &template.entries {
            let scope_base = custom_scope_reg_base(spec.scope).ok_or_else(|| {
                MutationError::UnsupportedAction {
                    reason: format!("模板包含不支持的生效位置: {}", spec.scope.as_str()),
                }
            })?;
            let item_path = format!(r"Software\Classes\{scope_base}\shell\{key_name}");
            ensure_not_protected_root(&item_path)?;
            let prev_tree = self.reg.snapshot_key_tree(hive, &item_path)?;
            ops.push(RevertOp::RestoreKeyTree {
                hive,
                path: item_path.clone(),
                previous: prev_tree,
            });
            entry_ids.push(format!(
                "classic_shell:{}:{}",
                spec.scope.as_str(),
                key_name.to_ascii_lowercase()
            ));
            writes.push((item_path, spec));
        }

        // Snapshot portable PowerShell helper script if template requires one
        let script_to_write = if let (Some(ref script_body), Some(script_name)) =
            (&template.helper_script, template.script_file_name())
        {
            if let Some(ref dir) = self.scripts_dir {
                let full_path = dir.join(&script_name);
                if full_path.to_string_lossy().contains('%') {
                    return Err(unsafe_target());
                }
                crate::snapshot::reject_links(&full_path).map_err(io_error)?;
                let prev_script = if full_path.try_exists().map_err(io_error)? {
                    Some(std::fs::read(&full_path).map_err(|e| {
                        MutationError::RegistryError(format!("读取已有模板脚本失败: {e}"))
                    })?)
                } else {
                    None
                };
                ops.push(RevertOp::RestoreScriptFile {
                    file_name: script_name.clone(),
                    existed_before: prev_script.is_some(),
                    content: prev_script,
                });
                Some((full_path, script_body.clone()))
            } else {
                None
            }
        } else {
            None
        };

        let count = writes.len();
        let action = format!("安装实用模板: {display_name}");
        let before_summary = format!("未安装模板「{display_name}」");
        let after_summary = format!(
            "已安装至 {}（共 {count} 处入口）",
            template.scopes_summary(true)
        );
        let snap_id = self.persist_snapshot(
            &action,
            display_name,
            &before_summary,
            &after_summary,
            entry_ids,
            ops,
        )?;
        self.transaction(&snap_id, |engine| {
            if let Some((script_path, body)) = script_to_write {
                if let Some(parent) = script_path.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| {
                        MutationError::RegistryError(format!("创建模板脚本目录失败: {e}"))
                    })?;
                }
                // Write UTF-8 with BOM so Windows PowerShell 5.1 parses Chinese prompts cleanly
                let mut bytes = Vec::with_capacity(3 + body.len());
                bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
                bytes.extend_from_slice(body.as_bytes());
                crate::snapshot::atomic_write(&script_path, &bytes, true)
                    .map_err(|e| MutationError::RegistryError(format!("写入模板脚本失败: {e}")))?;
            }

            let scripts_dir_opt = engine.scripts_dir.as_deref();
            for (item_path, spec) in writes {
                let resolved_cmd = template.resolve_command(&spec.command, scripts_dir_opt);
                if let Err(err) = write_shell_item_values(
                    engine.reg,
                    hive,
                    &item_path,
                    &ShellItemFields {
                        display_name,
                        command: &resolved_cmd,
                        icon_location: spec.icon_location.as_deref(),
                        extended_shift_only: spec.extended_shift_only,
                        position: spec.position,
                    },
                ) {
                    engine.restore(&snap_id, RestoreOrigin::Compensation)?;
                    return Err(err);
                }
            }

            engine.complete(MutationOutcome {
                snapshot_id: snap_id.clone(),
                action,
                affected_count: count,
                requires_explorer_restart: false,
            })
        })
    }

    /// Completely removes a built-in practical menu template across all of its target scopes
    /// in a single atomic snapshot (leaving zero leftover keys).
    pub fn uninstall_template(
        &mut self,
        template: &MenuTemplate,
        zh: bool,
    ) -> Result<MutationOutcome, MutationError> {
        let hive = RegistryHive::Hkcu;
        let key_name = template.registry_key_name();
        let display_name = template.display_name(zh);

        let mut ops = Vec::new();
        let mut to_delete = Vec::new();
        let mut entry_ids = Vec::new();

        for spec in &template.entries {
            let Some(scope_base) = custom_scope_reg_base(spec.scope) else {
                continue;
            };
            let item_path = format!(r"Software\Classes\{scope_base}\shell\{key_name}");
            ensure_not_protected_root(&item_path)?;
            if let Some(prev_tree) = self.reg.snapshot_key_tree(hive, &item_path)? {
                ops.push(RevertOp::RestoreKeyTree {
                    hive,
                    path: item_path.clone(),
                    previous: Some(prev_tree),
                });
                to_delete.push(item_path);
                entry_ids.push(format!(
                    "classic_shell:{}:{}",
                    spec.scope.as_str(),
                    key_name.to_ascii_lowercase()
                ));
            }
        }

        let script_to_remove = if let (Some(script_name), Some(ref dir)) =
            (template.script_file_name(), &self.scripts_dir)
        {
            let full_path = dir.join(&script_name);
            if full_path.to_string_lossy().contains('%') {
                return Err(unsafe_target());
            }
            crate::snapshot::reject_links(&full_path).map_err(io_error)?;
            if full_path.try_exists().map_err(io_error)? {
                let prev = Some(std::fs::read(&full_path).map_err(io_error)?);
                ops.push(RevertOp::RestoreScriptFile {
                    file_name: script_name,
                    existed_before: true,
                    content: prev,
                });
                Some(full_path)
            } else {
                None
            }
        } else {
            None
        };

        if to_delete.is_empty() && script_to_remove.is_none() {
            return Err(MutationError::UnsupportedAction {
                reason: format!("模板「{display_name}」当前未安装"),
            });
        }

        let count = to_delete.len();
        let action = format!("卸载实用模板: {display_name}");
        let before_summary = format!("已安装模板「{display_name}」（{count} 处入口）");
        let after_summary = "已备份并彻底移除全部模板注册表项（无残留）".to_string();
        let snap_id = self.persist_snapshot(
            &action,
            display_name,
            &before_summary,
            &after_summary,
            entry_ids,
            ops,
        )?;
        self.transaction(&snap_id, |engine| {
            for item_path in to_delete {
                engine.reg.delete_key_tree(hive, &item_path)?;
            }
            if let Some(script_path) = script_to_remove {
                std::fs::remove_file(script_path).map_err(io_error)?;
            }

            engine.complete(MutationOutcome {
                snapshot_id: snap_id.clone(),
                action,
                affected_count: count,
                requires_explorer_restart: false,
            })
        })
    }

    /// Applies a pre-computed JSON preset import plan inside ONE atomic batch snapshot so
    /// a single rollback restores the entire machine state to before the import.
    pub fn apply_preset_plan(
        &mut self,
        plan: &PresetImportPlan,
        report: &ScanReport,
        env: &dyn crate::SystemEnvView,
        zh: bool,
    ) -> Result<MutationOutcome, MutationError> {
        enum PlannedOp {
            SetWin11Style(bool),
            DisableClassicShell(RegistryHive, String),
            BlockClsid(String),
            HideShellNew {
                hive: RegistryHive,
                active_path: String,
                disabled_path: String,
                tree: KeyTreeSnapshot,
            },
            HideSendTo(String),
            WriteScriptFile {
                path: PathBuf,
                content: String,
            },
            WriteShellItem {
                path: String,
                display_name: String,
                command: String,
                icon_location: Option<String>,
                extended_shift_only: bool,
                position: CustomMenuPosition,
            },
        }

        if plan.schema_version != crate::PRESET_SCHEMA_VERSION {
            return Err(unsafe_target());
        }
        let mut revert_ops = Vec::new();
        let mut planned = Vec::new();
        let mut entry_ids = Vec::new();
        let mut requires_restart = false;
        let mut seen_blocked_clsids = BTreeSet::new();
        let mut seen_shell_paths = BTreeSet::new();

        // 1. Win11 menu style change
        if let Some(enable_classic) = plan.win11_style_change {
            let before_tree = self
                .reg
                .snapshot_key_tree(RegistryHive::Hkcu, WIN11_CLASSIC_CLSID_ROOT)?;
            revert_ops.push(RevertOp::RestoreKeyTree {
                hive: RegistryHive::Hkcu,
                path: WIN11_CLASSIC_CLSID_ROOT.to_string(),
                previous: before_tree,
            });
            planned.push(PlannedOp::SetWin11Style(enable_classic));
            entry_ids.push("system:win11_menu_style".to_string());
            requires_restart = true;
        }

        // 2. Disable rules
        let mut disabled_count = 0usize;
        for item in &plan.to_disable {
            let Some(ref id) = item.entry_id else {
                continue;
            };
            let Some(entry) = report.entries.iter().find(|e| &e.id == id) else {
                continue;
            };
            if entry.protection == ProtectionLevel::SystemCritical || !entry.status.is_enabled() {
                continue;
            }
            match entry.kind {
                MenuKind::ClassicShell => {
                    let (hive, path) = resolve_backing_key(self.reg, entry)?;
                    if is_protected_root_path(&path)
                        || !seen_shell_paths.insert(format!("{}:{path}", hive.prefix()))
                    {
                        continue;
                    }
                    let prev = self.reg.checked_value(hive, &path, "LegacyDisable")?;
                    revert_ops.push(RevertOp::RestoreValue {
                        hive,
                        path: path.clone(),
                        name: "LegacyDisable".to_string(),
                        previous: prev,
                        key_existed_before: true,
                    });
                    planned.push(PlannedOp::DisableClassicShell(hive, path));
                    entry_ids.push(entry.id.clone());
                    disabled_count += 1;
                }
                MenuKind::ClassicCom | MenuKind::Win11ModernCom => {
                    let Some(clsid) = entry.clsid.as_deref().and_then(normalize_clsid) else {
                        continue;
                    };
                    if !seen_blocked_clsids.insert(clsid.clone()) {
                        continue;
                    }
                    let hive = RegistryHive::Hkcu;
                    let key_existed = self.reg.checked_exists(hive, BLOCKED_EXTENSIONS_PATH)?;
                    let prev = self
                        .reg
                        .checked_value(hive, BLOCKED_EXTENSIONS_PATH, &clsid)?;
                    revert_ops.push(RevertOp::RestoreValue {
                        hive,
                        path: BLOCKED_EXTENSIONS_PATH.to_string(),
                        name: clsid.clone(),
                        previous: prev,
                        key_existed_before: key_existed,
                    });
                    planned.push(PlannedOp::BlockClsid(clsid));
                    entry_ids.push(entry.id.clone());
                    requires_restart = true;
                    disabled_count += 1;
                }
                MenuKind::ShellNew => {
                    let (hive, active_path) = resolve_backing_key(self.reg, entry)?;
                    if is_protected_root_path(&active_path)
                        || active_path
                            .to_ascii_lowercase()
                            .ends_with(SHELL_NEW_DISABLED_SUFFIX)
                    {
                        continue;
                    }
                    let Some(active_tree) = self.reg.snapshot_key_tree(hive, &active_path)? else {
                        continue;
                    };
                    let disabled_path = format!("{active_path}{SHELL_NEW_DISABLED_SUFFIX}");
                    let prev_disabled = self.reg.snapshot_key_tree(hive, &disabled_path)?;
                    revert_ops.push(RevertOp::RestoreKeyTree {
                        hive,
                        path: disabled_path.clone(),
                        previous: prev_disabled,
                    });
                    revert_ops.push(RevertOp::RestoreKeyTree {
                        hive,
                        path: active_path.clone(),
                        previous: Some(active_tree.clone()),
                    });
                    planned.push(PlannedOp::HideShellNew {
                        hive,
                        active_path,
                        disabled_path,
                        tree: active_tree,
                    });
                    entry_ids.push(entry.id.clone());
                    disabled_count += 1;
                }
                MenuKind::SendTo => {
                    let file_path = entry
                        .target_path
                        .as_deref()
                        .unwrap_or(entry.registry_path.as_str());
                    let store = self.sendto.as_deref().ok_or_else(unsafe_target)?;
                    let was_hidden = store.is_hidden(Path::new(file_path))?;
                    revert_ops.push(RevertOp::RestoreFileHiddenAttr {
                        path: file_path.to_string(),
                        was_hidden,
                        identity: self
                            .sendto
                            .as_deref()
                            .ok_or_else(unsafe_target)?
                            .read_file(Path::new(file_path))?
                            .ok_or_else(unsafe_target)?,
                    });
                    planned.push(PlannedOp::HideSendTo(file_path.to_string()));
                    entry_ids.push(entry.id.clone());
                    disabled_count += 1;
                }
            }
        }

        // 3. Install templates
        let mut tpl_count = 0usize;
        let scripts_dir_clone = self.scripts_dir.clone();
        for tpl_id in &plan.to_install_templates {
            let Some(tpl) = find_template(tpl_id) else {
                continue;
            };
            check_template_dependency(&tpl, env, zh)?;
            if tpl.helper_script.is_some()
                && self.scripts_dir.is_none()
                && !self.reg.merged_fallback()
            {
                return Err(unsafe_target());
            }
            let key_name = tpl.registry_key_name();
            let display_name = tpl.display_name(zh).to_string();
            let mut added_any = false;

            if let (Some(ref script_body), Some(script_name), Some(ref dir)) = (
                &tpl.helper_script,
                tpl.script_file_name(),
                &scripts_dir_clone,
            ) {
                let full_path = dir.join(&script_name);
                if full_path.to_string_lossy().contains('%') {
                    return Err(unsafe_target());
                }
                crate::snapshot::reject_links(&full_path).map_err(io_error)?;
                let prev = if full_path.try_exists().map_err(io_error)? {
                    Some(std::fs::read(&full_path).map_err(|e| {
                        MutationError::RegistryError(format!("读取已有模板脚本失败: {e}"))
                    })?)
                } else {
                    None
                };
                revert_ops.push(RevertOp::RestoreScriptFile {
                    file_name: script_name,
                    existed_before: prev.is_some(),
                    content: prev,
                });
                planned.push(PlannedOp::WriteScriptFile {
                    path: full_path,
                    content: script_body.clone(),
                });
            }

            for spec in &tpl.entries {
                let Some(scope_base) = custom_scope_reg_base(spec.scope) else {
                    continue;
                };
                let item_path = format!(r"Software\Classes\{scope_base}\shell\{key_name}");
                if is_protected_root_path(&item_path) {
                    continue;
                }
                let prev_tree = self.reg.snapshot_key_tree(RegistryHive::Hkcu, &item_path)?;
                revert_ops.push(RevertOp::RestoreKeyTree {
                    hive: RegistryHive::Hkcu,
                    path: item_path.clone(),
                    previous: prev_tree,
                });
                let resolved_cmd = tpl.resolve_command(&spec.command, scripts_dir_clone.as_deref());
                planned.push(PlannedOp::WriteShellItem {
                    path: item_path,
                    display_name: display_name.clone(),
                    command: resolved_cmd,
                    icon_location: spec.icon_location.clone(),
                    extended_shift_only: spec.extended_shift_only,
                    position: spec.position,
                });
                entry_ids.push(format!(
                    "classic_shell:{}:{}",
                    spec.scope.as_str(),
                    key_name.to_ascii_lowercase()
                ));
                added_any = true;
            }
            if added_any {
                tpl_count += 1;
            }
        }

        // 4. Create custom menus (collision-free against BOTH existing registry keys and batch keys)
        let mut custom_count = 0usize;
        let mut reserved_custom_keys = BTreeSet::new();
        for spec in &plan.to_create_custom {
            let display_name = spec.display_name.trim();
            let command = spec.command.trim();
            if display_name.is_empty() || command.is_empty() {
                continue;
            }
            let Some(scope_base) = custom_scope_reg_base(spec.scope) else {
                continue;
            };
            let key_name = generate_unique_custom_key_excluding(
                self.reg,
                scope_base,
                display_name,
                &reserved_custom_keys,
            )?;
            reserved_custom_keys.insert(format!("{scope_base}:{}", key_name.to_ascii_lowercase()));
            let item_path = format!(r"Software\Classes\{scope_base}\shell\{key_name}");
            if is_protected_root_path(&item_path) {
                continue;
            }
            let prev_tree = self.reg.snapshot_key_tree(RegistryHive::Hkcu, &item_path)?;
            revert_ops.push(RevertOp::RestoreKeyTree {
                hive: RegistryHive::Hkcu,
                path: item_path.clone(),
                previous: prev_tree,
            });
            planned.push(PlannedOp::WriteShellItem {
                path: item_path,
                display_name: display_name.to_string(),
                command: command.to_string(),
                icon_location: spec.icon_location.clone(),
                extended_shift_only: spec.extended_shift_only,
                position: spec.position,
            });
            entry_ids.push(format!(
                "classic_shell:{}:{}",
                spec.scope.as_str(),
                key_name.to_ascii_lowercase()
            ));
            custom_count += 1;
        }

        if planned.is_empty() {
            return Err(MutationError::UnsupportedAction {
                reason: "当前系统已与导入方案一致，无需执行任何更改".to_string(),
            });
        }

        let affected_count = planned.len();
        let mut parts = Vec::new();
        if let Some(classic) = plan.win11_style_change {
            parts.push(if classic {
                "切换 Win11 经典菜单".to_string()
            } else {
                "恢复 Win11 现代菜单".to_string()
            });
        }
        if disabled_count > 0 {
            parts.push(format!("禁用 {disabled_count} 项"));
        }
        if tpl_count > 0 {
            parts.push(format!("安装 {tpl_count} 个模板"));
        }
        if custom_count > 0 {
            parts.push(format!("新增 {custom_count} 项自定义菜单"));
        }
        let summary_text = parts.join("、");
        let action = format!("应用导入方案（{summary_text}）");
        let before_summary = format!("导入方案前状态（涉及 {affected_count} 项底层变更）");
        let after_summary = format!("已原子应用方案：{summary_text}（支持一键整体撤销）");

        let snap_id = self.persist_snapshot(
            &action,
            "JSON 预设方案",
            &before_summary,
            &after_summary,
            entry_ids,
            revert_ops,
        )?;
        self.transaction(&snap_id, |engine| {
            for op in planned {
                match op {
                    PlannedOp::SetWin11Style(enable_classic) => {
                        if enable_classic {
                            engine
                                .reg
                                .create_key(RegistryHive::Hkcu, WIN11_CLASSIC_INPROC_PATH)?;
                            engine.reg.set_value(
                                RegistryHive::Hkcu,
                                WIN11_CLASSIC_INPROC_PATH,
                                "",
                                &RegistryValue::Sz(String::new()),
                            )?;
                        } else if engine
                            .reg
                            .checked_exists(RegistryHive::Hkcu, WIN11_CLASSIC_CLSID_ROOT)?
                        {
                            engine
                                .reg
                                .delete_key_tree(RegistryHive::Hkcu, WIN11_CLASSIC_CLSID_ROOT)?;
                        }
                    }
                    PlannedOp::DisableClassicShell(hive, path) => {
                        engine.reg.set_value(
                            hive,
                            &path,
                            "LegacyDisable",
                            &RegistryValue::Sz(String::new()),
                        )?;
                    }
                    PlannedOp::BlockClsid(clsid) => {
                        engine
                            .reg
                            .create_key(RegistryHive::Hkcu, BLOCKED_EXTENSIONS_PATH)?;
                        engine.reg.set_value(
                            RegistryHive::Hkcu,
                            BLOCKED_EXTENSIONS_PATH,
                            &clsid,
                            &RegistryValue::Sz(String::new()),
                        )?;
                    }
                    PlannedOp::HideShellNew {
                        hive,
                        active_path,
                        disabled_path,
                        tree,
                    } => {
                        if engine.reg.checked_exists(hive, &disabled_path)? {
                            engine.reg.delete_key_tree(hive, &disabled_path)?;
                        }
                        let relocated = rekey_tree(&tree, &active_path, &disabled_path);
                        engine.reg.restore_key_tree(&relocated)?;
                        engine.reg.delete_key_tree(hive, &active_path)?;
                    }
                    PlannedOp::HideSendTo(path) => {
                        if let Some(store) = engine.sendto.as_deref_mut() {
                            store.set_hidden(Path::new(&path), true)?;
                        }
                    }
                    PlannedOp::WriteScriptFile { path, content } => {
                        if let Some(parent) = path.parent() {
                            std::fs::create_dir_all(parent).map_err(|e| {
                                MutationError::RegistryError(format!("创建模板脚本目录失败: {e}"))
                            })?;
                        }
                        let mut bytes = Vec::with_capacity(3 + content.len());
                        bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
                        bytes.extend_from_slice(content.as_bytes());
                        crate::snapshot::atomic_write(&path, &bytes, true).map_err(|e| {
                            MutationError::RegistryError(format!("写入模板脚本失败: {e}"))
                        })?;
                    }
                    PlannedOp::WriteShellItem {
                        path,
                        display_name,
                        command,
                        icon_location,
                        extended_shift_only,
                        position,
                    } => {
                        write_shell_item_values(
                            engine.reg,
                            RegistryHive::Hkcu,
                            &path,
                            &ShellItemFields {
                                display_name: &display_name,
                                command: &command,
                                icon_location: icon_location.as_deref(),
                                extended_shift_only,
                                position,
                            },
                        )?;
                    }
                }
            }
            engine.complete(MutationOutcome {
                snapshot_id: snap_id.clone(),
                action,
                affected_count,
                requires_explorer_restart: requires_restart,
            })
        })
    }

    /// Rolls back a specific snapshot record by replaying its inverse operations.
    /// Enforces:
    /// 1. Idempotency guard (already rolled-back snapshots cannot be replayed)
    /// 2. Protected root-key & SendTo directory boundary re-validation (prevents tampered snapshot abuse)
    pub fn rollback_snapshot(
        &mut self,
        snapshot_id: &str,
    ) -> Result<SnapshotRecord, MutationError> {
        self.restore(snapshot_id, RestoreOrigin::MenuOnly)
    }

    /// Explicit interactive undo may also restore this executable's sign-in setting.
    /// CLI and MCP must use rollback_snapshot, including their "latest" shortcut.
    pub fn rollback_from_gui(
        &mut self,
        snapshot_id: &str,
    ) -> Result<SnapshotRecord, MutationError> {
        self.restore(snapshot_id, RestoreOrigin::Interactive)
    }
    // All mutation paths enter here only after both backup files have been saved.
    fn transaction(
        &mut self,
        id: &str,
        apply: impl FnOnce(&mut Self) -> Result<MutationOutcome, MutationError>,
    ) -> Result<MutationOutcome, MutationError> {
        match apply(self) {
            Ok(out) => Ok(out),
            Err(error) => match self.restore(id, RestoreOrigin::Compensation) {
                Ok(_) => Err(MutationError::RegistryError(format!(
                    "操作失败，已自动回滚 / Rolled back: {error}"
                ))),
                Err(undo) => Err(MutationError::RegistryError(format!(
                    "操作失败 {error}，恢复也失败 {undo}，请检查快照 / Recovery failed: {id}"
                ))),
            },
        }
    }

    fn complete(&mut self, out: MutationOutcome) -> Result<MutationOutcome, MutationError> {
        let mut r = self.snapshots.load(&out.snapshot_id)?;
        r.expected = Some(self.capture(&r.operations)?);
        self.snapshots.update(r)?;
        Ok(out)
    }
    fn capture(&self, ops: &[RevertOp]) -> Result<Vec<RevertOp>, MutationError> {
        let mut result = ops.to_vec();
        for op in &mut result {
            match op {
                RevertOp::RestoreValue {
                    hive,
                    path,
                    name,
                    previous,
                    key_existed_before,
                } => {
                    *previous = self.reg.checked_value(*hive, path, name)?;
                    *key_existed_before = self.reg.checked_exists(*hive, path)?;
                }
                RevertOp::RestoreKeyTree {
                    hive,
                    path,
                    previous,
                } => *previous = self.reg.snapshot_key_tree(*hive, path)?,
                RevertOp::RestoreFileHiddenAttr {
                    path,
                    was_hidden,
                    identity,
                } => {
                    let store = self.sendto.as_deref().ok_or_else(unsafe_target)?;
                    let p = Path::new(path);
                    if let Some(bytes) = store.read_file(p)? {
                        *identity = bytes;
                        *was_hidden = store.is_hidden(p)?
                    }
                }
                RevertOp::RestoreSendToFile {
                    path,
                    existed_before,
                    bytes,
                    hidden,
                } => {
                    let store = self.sendto.as_deref().ok_or_else(unsafe_target)?;
                    let p = Path::new(path);
                    *bytes = store.read_file(p)?;
                    *existed_before = bytes.is_some();
                    *hidden = *existed_before && store.is_hidden(p)?;
                }
                RevertOp::RestoreScriptFile {
                    file_name,
                    existed_before,
                    content,
                } => {
                    let p = self
                        .scripts_dir
                        .as_ref()
                        .ok_or_else(unsafe_target)?
                        .join(file_name);
                    crate::snapshot::reject_links(&p).map_err(io_error)?;
                    *content = if p.try_exists().map_err(io_error)? {
                        Some(std::fs::read(p).map_err(io_error)?)
                    } else {
                        None
                    };
                    *existed_before = content.is_some();
                }
            }
        }
        Ok(result)
    }
    fn restore(
        &mut self,
        snapshot_id: &str,
        origin: RestoreOrigin,
    ) -> Result<SnapshotRecord, MutationError> {
        let compensate = origin == RestoreOrigin::Compensation;
        let record = self.snapshots.load(snapshot_id)?;
        if record.rolled_back {
            return Err(MutationError::UnsupportedAction {
                reason: format!("快照 {snapshot_id} 已经回滚过，不能重复执行"),
            });
        }

        // Pre-validate every operation in the snapshot before touching the registry or disk
        for op in &record.operations {
            validate_registry_op(op, self.reg.merged_fallback())?;
            match op {
                RevertOp::RestoreValue { path, .. } => {
                    if origin == RestoreOrigin::MenuOnly
                        && path.eq_ignore_ascii_case(crate::guard::RUN)
                    {
                        return Err(MutationError::UnsupportedAction {
                            reason:
                                "请在图形界面回滚登录启动 / Restore sign-in settings in the GUI"
                                    .into(),
                        });
                    }
                    if !path
                        .trim_matches('\\')
                        .eq_ignore_ascii_case(BLOCKED_EXTENSIONS_PATH)
                    {
                        ensure_not_protected_root(path)?;
                    }
                }
                RevertOp::RestoreKeyTree { path, previous, .. } => {
                    ensure_not_protected_root(path)?;
                    if let Some(tree) = previous {
                        ensure_not_protected_root(&tree.path)?;
                    }
                }
                RevertOp::RestoreFileHiddenAttr { path, .. }
                | RevertOp::RestoreSendToFile { path, .. } => {
                    let store =
                        self.sendto
                            .as_deref()
                            .ok_or_else(|| MutationError::UnsupportedAction {
                                reason: "回滚 SendTo 快照需要注入 SendTo 存储后端".to_string(),
                            })?;
                    let sendto_root = store.sendto_dir()?;
                    ensure_path_within_dir(Path::new(path), &sendto_root)?;
                }
                RevertOp::RestoreScriptFile { file_name, .. } => {
                    if !is_safe_template_script_name(file_name)
                        || !crate::templates::builtin_templates()
                            .iter()
                            .any(|t| t.script_file_name().as_ref() == Some(file_name))
                    {
                        return Err(MutationError::UnsupportedAction {
                            reason: format!("拒绝回滚非法模板脚本名: {file_name}"),
                        });
                    }
                }
            }
        }

        if !compensate {
            self.snapshots.check_pending(Some(snapshot_id))?;
            if record.archive_only() {
                return Err(unsafe_target());
            }
            self.verify_identity(&record)?;
            if record.batch.is_some() {
                return self.undo_batch(record);
            }
            if matches!(record.origin.as_deref(), Some("batch_rules" | "batch")) {
                return Err(unsafe_target());
            }
        }
        let current = self.capture(&record.operations)?;
        if !compensate && (current != record.operations || record.expected.is_none()) {
            let expected = record.expected.as_ref().ok_or_else(unsafe_target)?;
            if expected.len() != current.len() {
                return Err(unsafe_target());
            }
            for (actual, expected) in current.iter().zip(expected) {
                if actual != expected {
                    if let RevertOp::RestoreFileHiddenAttr { path, .. } = actual {
                        if self
                            .sendto
                            .as_deref()
                            .ok_or_else(unsafe_target)?
                            .read_file(Path::new(path))?
                            .is_none()
                        {
                            continue;
                        }
                    }
                    return Err(MutationError::UnsupportedAction {
                        reason: "状态冲突，目标已改变 / Target changed since snapshot".into(),
                    });
                }
            }
        }
        let backup = self.persist_snapshot(
            "回滚前保护副本 / Recovery copy",
            snapshot_id,
            "Before undo",
            "Recovery only",
            vec![],
            current,
        )?;
        self.snapshots.mark_rolled_back(&backup)?;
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
                        let is_shared = path.eq_ignore_ascii_case(crate::guard::RUN)
                            || path
                                .trim_matches('\\')
                                .eq_ignore_ascii_case(BLOCKED_EXTENSIONS_PATH);
                        if !key_existed_before
                            && !is_shared
                            && self.reg.value_names(*hive, path).is_empty()
                            && self.reg.subkeys(*hive, path).is_empty()
                        {
                            self.reg.delete_key_tree(*hive, path)?;
                        }
                    }
                },
                RevertOp::RestoreKeyTree {
                    hive,
                    path,
                    previous,
                } => {
                    if previous.is_none() && self.reg.checked_exists(*hive, path)? {
                        self.reg.delete_key_tree(*hive, path)?;
                    }
                    if let Some(tree) = previous {
                        restore_exact(self.reg, tree)?;
                    }
                }
                RevertOp::RestoreFileHiddenAttr {
                    path, was_hidden, ..
                } => {
                    let store = self.sendto.as_deref_mut().ok_or_else(|| {
                        MutationError::UnsupportedAction {
                            reason: "回滚 SendTo 快照需要注入 SendTo 存储后端".to_string(),
                        }
                    })?;
                    let p = Path::new(path);
                    // Gracefully skip attribute restore if the user manually deleted the shortcut
                    if store.read_file(p)?.is_some() {
                        store.set_hidden(p, *was_hidden)?;
                    }
                }
                RevertOp::RestoreSendToFile {
                    path,
                    existed_before,
                    bytes,
                    hidden,
                } => {
                    let store = self.sendto.as_deref_mut().ok_or_else(|| {
                        MutationError::UnsupportedAction {
                            reason: "回滚 SendTo 文件快照需要注入 SendTo 存储后端".to_string(),
                        }
                    })?;
                    let p = Path::new(path);
                    if *existed_before {
                        if let Some(data) = bytes {
                            store.write_file(p, data)?;
                            store.set_hidden(p, *hidden)?;
                        }
                    } else {
                        store.remove_file(p)?;
                    }
                }
                RevertOp::RestoreScriptFile {
                    file_name,
                    existed_before,
                    content,
                } => {
                    if let Some(ref dir) = self.scripts_dir {
                        let p = dir.join(file_name);
                        if *existed_before {
                            if let Some(text) = content {
                                std::fs::create_dir_all(dir).map_err(io_error)?;
                                crate::snapshot::atomic_write(&p, text, true).map_err(io_error)?;
                            }
                        } else if p.try_exists().map_err(io_error)? {
                            std::fs::remove_file(&p).map_err(io_error)?;
                        }
                    }
                }
            }
        }
        let check = self.capture(&record.operations)?;
        for (actual, original) in check.iter().zip(&record.operations) {
            if actual != original
                && !matches!((actual,original),(RevertOp::RestoreValue{path,previous:None,..},RevertOp::RestoreValue{previous:None,..}) if path.eq_ignore_ascii_case(BLOCKED_EXTENSIONS_PATH)||path.eq_ignore_ascii_case(crate::guard::RUN))
            {
                return Err(unsafe_target());
            }
        }
        if !compensate {
            crate::guard::disarm(self.snapshots, &record.entry_ids, None, &record.operations)?;
        }
        self.snapshots.mark_rolled_back(snapshot_id)?;
        self.snapshots.load(snapshot_id)
    }

    /// Rolls back the most recent snapshot that has not yet been rolled back.
    pub fn rollback_latest(&mut self) -> Result<SnapshotRecord, MutationError> {
        let book = self.snapshots.guard_book()?;
        let records = self.snapshots.list()?;
        let latest = records
            .into_iter()
            .find(|r| r.quick_undo(&book))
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
        if !entry_ids.is_empty() {
            self.snapshots.check_pending(None)?;
        }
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
            expected: None,
            rolled_back: false,
            origin: Some(self.origin.unwrap_or("manual").to_owned()),
            identity: None,
            batch: None,
        };
        for op in &record.operations {
            validate_registry_op(op, self.reg.merged_fallback())?;
        }
        self.bind_identity(&mut record)?;
        self.snapshots.save(&mut record)?;
        Ok(id)
    }
}

fn unsafe_target() -> MutationError {
    MutationError::UnsupportedAction {
        reason: "无法验证目标或快照 / Unsafe or unverifiable target".into(),
    }
}
fn io_error(e: std::io::Error) -> MutationError {
    MutationError::RegistryError(e.to_string())
}

// Only installation needs a working executable. Removal and recovery must
// remain available if the user later uninstalls Notepad.
fn check_template_dependency(
    template: &MenuTemplate,
    env: &dyn crate::SystemEnvView,
    zh: bool,
) -> Result<(), MutationError> {
    if template.id == "open_in_notepad"
        && !env.is_file(&env.expand_env_vars(r"%SystemRoot%\System32\notepad.exe"))
    {
        return Err(MutationError::MissingTemplateDependency(if zh {
            "找不到系统记事本，未安装模板。请先安装 Windows 记事本。"
        } else {
            "Notepad was not found. Install Windows Notepad before applying this template."
        }));
    }
    Ok(())
}

fn restore_exact<R: RegistryStore>(reg: &mut R, t: &KeyTreeSnapshot) -> Result<(), MutationError> {
    let old = reg.snapshot_key_tree(t.hive, &t.path)?;
    reg.create_key(t.hive, &t.path)?;
    for (n, v) in &t.values {
        reg.set_value(t.hive, &t.path, n, v)?;
    }
    for child in t.subkeys.values() {
        restore_exact(reg, child)?;
    }
    if let Some(old) = old {
        for n in old.values.keys() {
            if !t.values.keys().any(|v| v.eq_ignore_ascii_case(n)) {
                reg.delete_value(t.hive, &t.path, n)?;
            }
        }
        for (n, ch) in old.subkeys {
            if !t.subkeys.keys().any(|v| v.eq_ignore_ascii_case(&n)) {
                reg.delete_key_tree(t.hive, &ch.path)?;
            }
        }
    }
    Ok(())
}
fn validate_registry_op(op: &RevertOp, mock: bool) -> Result<(), MutationError> {
    use crate::protection::classify_protection;
    let critical = |kind, name: &str, id: Option<&str>| {
        classify_protection(kind, name, id, None, None).0 == ProtectionLevel::SystemCritical
    };
    fn check(t: &KeyTreeSnapshot, h: RegistryHive, p: &str) -> Result<(), MutationError> {
        if t.hive != h
            || !t.path.eq_ignore_ascii_case(p)
            || t.values.keys().any(|n| n.contains(['\0', '\r', '\n']))
        {
            return Err(unsafe_target());
        }
        for (n, ch) in &t.subkeys {
            if n.is_empty() || n.contains(['\\', '\0', '\n', '\r']) {
                return Err(unsafe_target());
            }
            check(ch, h, &format!(r"{p}\{n}"))?;
        }
        Ok(())
    }
    let (h, p, value) = match op {
        RevertOp::RestoreKeyTree {
            hive,
            path,
            previous,
        } => {
            if let Some(t) = previous {
                check(t, *hive, path)?;
                if path.to_ascii_lowercase().contains("contextmenuhandlers")
                    && t.values
                        .get("")
                        .and_then(|v| v.as_string_lossy())
                        .is_some_and(|id| critical(MenuKind::ClassicCom, "", Some(&id)))
                {
                    return Err(unsafe_target());
                }
            }
            (*hive, path, None)
        }
        RevertOp::RestoreValue {
            hive, path, name, ..
        } => (*hive, path, Some(name.as_str())),
        _ => return Ok(()),
    };
    if p.contains(['\0', '\r', '\n', '/'])
        || p.split('\\').any(str::is_empty)
        || h == RegistryHive::Hkcr && !mock
    {
        return Err(unsafe_target());
    }
    if p.eq_ignore_ascii_case(crate::guard::RUN) {
        return match op {
            RevertOp::RestoreValue {
                hive: RegistryHive::Hkcu,
                name,
                previous,
                ..
            } if name == crate::guard::RUN_NAME
                && (previous.is_none()
                    || *previous == Some(RegistryValue::Sz(crate::guard::login_command()?))) =>
            {
                Ok(())
            }
            _ => Err(unsafe_target()),
        };
    }
    if p.eq_ignore_ascii_case(BLOCKED_EXTENSIONS_PATH) {
        let id = value.and_then(normalize_clsid).ok_or_else(unsafe_target)?;
        return if h == RegistryHive::Hkcu && !critical(MenuKind::ClassicCom, "", Some(&id)) {
            Ok(())
        } else {
            Err(unsafe_target())
        };
    }
    ensure_not_protected_root(p)?;
    if h == RegistryHive::Hkcu
        && p.eq_ignore_ascii_case(WIN11_CLASSIC_CLSID_ROOT)
        && value.is_none()
    {
        return Ok(());
    }
    let lower = p.to_ascii_lowercase();
    let path = if h == RegistryHive::Hkcr {
        lower.as_str()
    } else {
        lower
            .strip_prefix(r"software\classes\")
            .ok_or_else(unsafe_target)?
    };
    let parts: Vec<_> = path.split('\\').collect();
    let (leaf, base) = parts.split_last().ok_or_else(unsafe_target)?;
    if path.starts_with('.')
        && matches!(*leaf, "shellnew" | "shellnew.frcm_disabled")
        && value.is_none()
        && matches!(base.len(), 1 | 2)
    {
        return Ok(());
    }
    let scope = match base {
        [scope @ .., "shell"]
            if !critical(MenuKind::ClassicShell, leaf, None)
                && value
                    .is_none_or(|n| matches!(n, "LegacyDisable" | "ProgrammaticAccessOnly")) =>
        {
            scope
        }
        [scope @ .., "shellex", "contextmenuhandlers"]
            if value.is_none() && !critical(MenuKind::ClassicCom, leaf, Some(leaf)) =>
        {
            scope
        }
        _ => return Err(unsafe_target()),
    };
    if matches!(scope, ["allfilesystemobjects"])
        || matches!(scope, ["systemfileassociations", name] if crate::scanner::association(name))
        || matches!(
            scope,
            ["*" | "directory" | "folder" | "drive" | "desktopbackground"]
                | ["directory", "background"]
        )
    {
        Ok(())
    } else {
        Err(unsafe_target())
    }
}
fn rekey_tree(tree: &KeyTreeSnapshot, old_prefix: &str, new_prefix: &str) -> KeyTreeSnapshot {
    let new_path = if tree.path.eq_ignore_ascii_case(old_prefix) {
        new_prefix.to_string()
    } else if tree.path.len() > old_prefix.len()
        && tree.path[..old_prefix.len()].eq_ignore_ascii_case(old_prefix)
    {
        format!("{new_prefix}{}", &tree.path[old_prefix.len()..])
    } else {
        tree.path.clone()
    };
    let subkeys = tree
        .subkeys
        .iter()
        .map(|(k, v)| (k.clone(), rekey_tree(v, old_prefix, new_prefix)))
        .collect();
    KeyTreeSnapshot {
        hive: tree.hive,
        path: new_path,
        values: tree.values.clone(),
        subkeys,
    }
}

fn custom_scope_reg_base(scope: MenuScope) -> Option<&'static str> {
    match scope {
        MenuScope::AllFiles => Some("*"),
        MenuScope::Directory => Some("Directory"),
        MenuScope::DirectoryBackground => Some(r"Directory\Background"),
        MenuScope::DesktopBackground => Some("DesktopBackground"),
        _ => None,
    }
}

fn generate_unique_custom_key_excluding<R: RegistryStore>(
    reg: &R,
    scope_base: &str,
    display_name: &str,
    reserved: &BTreeSet<String>,
) -> Result<String, MutationError> {
    let slug: String = display_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(28)
        .collect();
    let base = if slug.is_empty() {
        "frcm_custom_item".to_string()
    } else {
        format!("frcm_custom_{slug}")
    };
    let mut candidate = base.clone();
    let mut idx = 2u32;
    while reg.checked_exists(
        RegistryHive::Hkcu,
        &format!(r"Software\Classes\{scope_base}\shell\{candidate}"),
    )? || reserved.contains(&format!("{scope_base}:{}", candidate.to_ascii_lowercase()))
    {
        candidate = format!("{base}_{idx}");
        idx += 1;
    }
    Ok(candidate)
}

fn generate_unique_custom_key<R: RegistryStore>(
    reg: &R,
    scope_base: &str,
    display_name: &str,
) -> Result<String, MutationError> {
    generate_unique_custom_key_excluding(reg, scope_base, display_name, &BTreeSet::new())
}

/// Ensures `target` is strictly a direct or nested child inside `allowed_dir` with no `..` traversal.
fn ensure_path_within_dir(target: &Path, allowed_dir: &Path) -> Result<(), MutationError> {
    use std::path::Component;
    if target
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(MutationError::UnsupportedAction {
            reason: format!("拒绝回滚包含路径穿越的目标路径: {}", target.display()),
        });
    }
    if target.parent() != Some(allowed_dir)
        || target.file_name().and_then(|n| n.to_str()).is_none_or(|n| {
            n.contains([':', '\0'])
                || n.ends_with(['.', ' '])
                || n.eq_ignore_ascii_case("desktop.ini")
        })
    {
        return Err(unsafe_target());
    }
    let norm = |p: &Path| {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    };
    let dir_str = norm(allowed_dir);
    let tgt_str = norm(target);
    let prefix = format!("{dir_str}\\");
    if !tgt_str.starts_with(&prefix) || tgt_str.len() <= prefix.len() {
        return Err(MutationError::UnsupportedAction {
            reason: format!("拒绝修改 SendTo 目录之外的文件路径: {}", target.display()),
        });
    }
    Ok(())
}

/// Detects Windows `%ENV_VAR%` references (at least 1 char inside `%...%`, excluding
/// shell placeholders like `%1`, `%V`, `%L`).
fn contains_env_var_reference(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if let Some(rel_end) = bytes[i + 1..].iter().position(|&b| b == b'%') {
                let inner = &bytes[i + 1..i + 1 + rel_end];
                if !inner.is_empty()
                    && !matches!(inner, b"1" | b"V" | b"v" | b"L" | b"l")
                    && inner.iter().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'(' | b')' | b' ')
                    })
                {
                    return true;
                }
                i += 1 + rel_end;
                continue;
            }
        }
        i += 1;
    }
    false
}

fn string_value_preserving_expand(existing: Option<&RegistryValue>, text: &str) -> RegistryValue {
    if matches!(existing, Some(RegistryValue::ExpandSz(_))) || contains_env_var_reference(text) {
        RegistryValue::ExpandSz(text.to_string())
    } else {
        RegistryValue::Sz(text.to_string())
    }
}

fn sanitize_windows_filename(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| !matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .collect::<String>()
        .trim()
        .to_string()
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
    if entry.shared_block_read_only() {
        return Err(MutationError::UnsupportedAction {
            reason: "共享屏蔽项只读 / Shared block is read-only".into(),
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
    if reg.checked_exists(RegistryHive::Hkcu, &hkcu_path)? {
        if reg.checked_exists(RegistryHive::Hklm, &hkcu_path)? {
            return Err(unsafe_target());
        }
        return Ok((RegistryHive::Hkcu, hkcu_path));
    }

    let hklm_path = format!(r"SOFTWARE\Classes\{stripped}");
    if reg.checked_exists(RegistryHive::Hklm, &hklm_path)? {
        return Ok((RegistryHive::Hklm, hklm_path));
    }

    if !reg.merged_fallback() {
        return Err(unsafe_target());
    }
    Ok((RegistryHive::Hkcr, stripped.to_string()))
}

pub fn is_protected_root_path(path: &str) -> bool {
    let lower = path.trim_matches('\\').to_ascii_lowercase();
    let stripped = lower
        .strip_prefix(r"software\classes\")
        .unwrap_or(lower.as_str());
    let parts: Vec<_> = stripped.split('\\').collect();
    if matches!(
        parts.as_slice(),
        ["systemfileassociations"]
            | ["systemfileassociations", _]
            | ["allfilesystemobjects"]
            | ["systemfileassociations", _, "shell" | "shellex"]
            | ["allfilesystemobjects", "shell" | "shellex"]
            | [
                "systemfileassociations",
                _,
                "shellex",
                "contextmenuhandlers"
            ]
            | ["allfilesystemobjects", "shellex", "contextmenuhandlers"]
    ) {
        return true;
    }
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

struct ShellItemFields<'a> {
    display_name: &'a str,
    command: &'a str,
    icon_location: Option<&'a str>,
    extended_shift_only: bool,
    position: CustomMenuPosition,
}

fn write_shell_item_values<R: RegistryStore>(
    reg: &mut R,
    hive: RegistryHive,
    item_path: &str,
    fields: &ShellItemFields<'_>,
) -> Result<(), MutationError> {
    let cmd_path = format!(r"{item_path}\command");
    let prev_cmd = reg.checked_value(hive, &cmd_path, "")?;
    let prev_icon = reg.checked_value(hive, item_path, "Icon")?;

    reg.create_key(hive, &cmd_path)?;
    reg.set_value(
        hive,
        item_path,
        "",
        &RegistryValue::Sz(fields.display_name.to_string()),
    )?;
    reg.set_value(
        hive,
        item_path,
        "MUIVerb",
        &RegistryValue::Sz(fields.display_name.to_string()),
    )?;
    reg.set_value(
        hive,
        &cmd_path,
        "",
        &string_value_preserving_expand(prev_cmd.as_ref(), fields.command),
    )?;

    match fields
        .icon_location
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(icon) => {
            reg.set_value(
                hive,
                item_path,
                "Icon",
                &string_value_preserving_expand(prev_icon.as_ref(), icon),
            )?;
        }
        None => {
            reg.delete_value(hive, item_path, "Icon")?;
        }
    }
    if fields.extended_shift_only {
        reg.set_value(
            hive,
            item_path,
            "Extended",
            &RegistryValue::Sz(String::new()),
        )?;
    } else {
        reg.delete_value(hive, item_path, "Extended")?;
    }
    match fields.position.to_reg_value() {
        Some(pos) => {
            reg.set_value(
                hive,
                item_path,
                "Position",
                &RegistryValue::Sz(pos.to_string()),
            )?;
        }
        None => {
            reg.delete_value(hive, item_path, "Position")?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ItemStatus, MenuScope};
    use crate::registry::{MemoryRegistry, RegistryView};
    use crate::snapshot::MemorySnapshotStore;

    fn test_env() -> crate::MemoryEnv {
        let mut env = crate::MemoryEnv::new();
        env.env_vars
            .insert("SystemRoot".into(), r"C:\Windows".into());
        env.add_existing_path(r"C:\Windows\System32\notepad.exe");
        env
    }

    #[test]
    fn missing_notepad_rejects_direct_and_batch_install_before_backup() {
        let mut reg = MemoryRegistry::new();
        let mut snaps = MemorySnapshotStore::new();
        let env = crate::MemoryEnv::new();
        let template = find_template("open_in_notepad").unwrap();
        let report = ScanReport::default();
        let mut bundle = crate::export_preset(&report, "test");
        bundle.installed_templates.push(template.id.clone());
        bundle.win11_classic_menu = Some(true);
        let plan = crate::preview_preset_import(&bundle, &report);
        let mut engine = MutationEngine::new(&mut reg, &mut snaps);
        assert!(engine
            .install_template(&template, &env, true)
            .unwrap_err()
            .to_string()
            .contains("记事本"));
        assert!(engine
            .apply_preset_plan(&plan, &report, &env, false)
            .unwrap_err()
            .to_string()
            .starts_with("Notepad"));
        assert!(snaps.records.is_empty());
        assert!(!reg.key_exists(RegistryHive::Hkcu, WIN11_CLASSIC_CLSID_ROOT));
    }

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
            position: None,
            target_path: Some(r"C:\Test\app.exe".to_string()),
            reference_class: None,
            target_exists: Some(true),
            is_dead_entry: false,
        }
    }

    #[test]
    fn blocks_critical_items_and_root_keys() {
        let mut reg = MemoryRegistry::new();
        let mut snaps = MemorySnapshotStore::new();
        let critical = sample_shell_entry(
            "open",
            r"HKCR\*\shell\open",
            ProtectionLevel::SystemCritical,
        );

        let mut engine = MutationEngine::new(&mut reg, &mut snaps);
        assert!(matches!(
            engine.enable_entry(&critical),
            Err(MutationError::ProtectedSystemItem { .. })
        ));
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
        let entry = sample_shell_entry(
            "MyTool",
            r"HKCR\*\shell\MyTool",
            ProtectionLevel::ThirdParty,
        );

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
        let shell_entry = sample_shell_entry(
            "MyTool",
            r"HKCR\*\shell\MyTool",
            ProtectionLevel::ThirdParty,
        );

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
            registry_path:
                r"HKCR\PackagedCom\Package\Demo\Class\{0002DEAD-9BF7-4CFA-8A5C-DE8679340001}"
                    .to_string(),
            command: None,
            icon_location: None,
            clsid: Some("{0002DEAD-9BF7-4CFA-8A5C-DE8679340001}".to_string()),
            package_full_name: Some("Demo".to_string()),
            item_type_filter: Some("*".to_string()),
            extended_shift_only: false,
            position: None,
            target_path: None,
            reference_class: None,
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
            .expect("before tree ok")
            .expect("before tree");

        let mut entry = sample_shell_entry(
            "GhostApp",
            r"HKCR\*\shell\GhostApp",
            ProtectionLevel::ThirdParty,
        );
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
            .expect("after tree ok")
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

    #[test]
    fn shell_new_lossless_hide_restore_and_rollback_roundtrip() {
        let mut reg = MemoryRegistry::new();
        reg.set_string(
            RegistryHive::Hklm,
            r"SOFTWARE\Classes\.md\ShellNew",
            "NullFile",
            "",
        );
        reg.set_string(
            RegistryHive::Hklm,
            r"SOFTWARE\Classes\.md\ShellNew",
            "ItemName",
            "Markdown 文档",
        );
        let mut snaps = MemorySnapshotStore::new();

        let entry = MenuEntry {
            id: "shell_new:.md".to_string(),
            display_name: "Markdown 文档 (.md)".to_string(),
            raw_name: ".md".to_string(),
            source_app: "Markdown".to_string(),
            scope: MenuScope::ShellNew,
            kind: MenuKind::ShellNew,
            status: ItemStatus::Enabled,
            protection: ProtectionLevel::ThirdParty,
            protection_reason: None,
            registry_hive: Some(RegistryHive::Hkcr),
            registry_path: r"HKCR\.md\ShellNew".to_string(),
            command: None,
            icon_location: None,
            clsid: None,
            package_full_name: None,
            item_type_filter: Some(".md".to_string()),
            extended_shift_only: false,
            position: None,
            target_path: None,
            reference_class: None,
            target_exists: None,
            is_dead_entry: false,
        };

        let out = MutationEngine::new(&mut reg, &mut snaps)
            .disable_entry(&entry)
            .expect("disable ShellNew ok");
        assert!(!reg.key_exists(RegistryHive::Hklm, r"SOFTWARE\Classes\.md\ShellNew"));
        assert_eq!(
            reg.value_string(
                RegistryHive::Hklm,
                r"SOFTWARE\Classes\.md\ShellNew.frcm_disabled",
                "ItemName"
            )
            .as_deref(),
            Some("Markdown 文档")
        );

        let mut disabled_entry = entry.clone();
        disabled_entry.status = ItemStatus::DisabledHidden;
        disabled_entry.registry_path = r"HKCR\.md\ShellNew.frcm_disabled".to_string();

        MutationEngine::new(&mut reg, &mut snaps)
            .enable_entry(&disabled_entry)
            .expect("enable ShellNew ok");
        assert!(reg.key_exists(RegistryHive::Hklm, r"SOFTWARE\Classes\.md\ShellNew"));
        assert!(!reg.key_exists(
            RegistryHive::Hklm,
            r"SOFTWARE\Classes\.md\ShellNew.frcm_disabled"
        ));

        // Rollback first snapshot should also leave active key cleanly present
        MutationEngine::new(&mut reg, &mut snaps)
            .rollback_snapshot(&out.snapshot_id)
            .expect("rollback ShellNew ok");
        assert!(reg.key_exists(RegistryHive::Hklm, r"SOFTWARE\Classes\.md\ShellNew"));
    }

    #[test]
    fn sendto_hide_add_delete_and_rollback_roundtrip() {
        use crate::sendto::MemorySendToStore;

        let mut reg = MemoryRegistry::new();
        let mut snaps = MemorySnapshotStore::new();
        let mut sendto = MemorySendToStore::default();
        let existing_path = sendto.add_mock_file("Notepad.lnk", b"ORIG_BYTES".to_vec(), false);

        let entry = MenuEntry {
            id: "send_to:notepad.lnk".to_string(),
            display_name: "Notepad".to_string(),
            raw_name: "Notepad.lnk".to_string(),
            source_app: "SendTo".to_string(),
            scope: MenuScope::SendTo,
            kind: MenuKind::SendTo,
            status: ItemStatus::Enabled,
            protection: ProtectionLevel::ThirdParty,
            protection_reason: None,
            registry_hive: None,
            registry_path: existing_path.to_string_lossy().to_string(),
            command: None,
            icon_location: None,
            clsid: None,
            package_full_name: None,
            item_type_filter: None,
            extended_shift_only: false,
            position: None,
            target_path: Some(existing_path.to_string_lossy().to_string()),
            reference_class: None,
            target_exists: Some(true),
            is_dead_entry: false,
        };

        let hide_out = MutationEngine::new(&mut reg, &mut snaps)
            .with_sendto(&mut sendto)
            .disable_entry(&entry)
            .expect("hide sendto ok");
        sendto.write_file(&existing_path, b"changed").unwrap();
        assert!(MutationEngine::new(&mut reg, &mut snaps)
            .with_sendto(&mut sendto)
            .rollback_snapshot(&hide_out.snapshot_id)
            .is_err());
        sendto.write_file(&existing_path, b"ORIG_BYTES").unwrap();
        assert!(sendto.is_hidden(&existing_path).unwrap());

        MutationEngine::new(&mut reg, &mut snaps)
            .with_sendto(&mut sendto)
            .rollback_snapshot(&hide_out.snapshot_id)
            .expect("rollback hide ok");
        assert!(!sendto.is_hidden(&existing_path).unwrap());

        let add_out = MutationEngine::new(&mut reg, &mut snaps)
            .with_sendto(&mut sendto)
            .add_sendto_shortcut("用 VSCode 打开", r"C:\Apps\Code.exe", "")
            .expect("add sendto ok");
        let added_path = sendto.dir.join("用 VSCode 打开.lnk");
        assert!(sendto.read_file(&added_path).unwrap().is_some());

        MutationEngine::new(&mut reg, &mut snaps)
            .with_sendto(&mut sendto)
            .rollback_snapshot(&add_out.snapshot_id)
            .expect("rollback add sendto ok");
        assert!(sendto.read_file(&added_path).unwrap().is_none());

        sendto.set_hidden(&existing_path, true).unwrap();
        let del_out = MutationEngine::new(&mut reg, &mut snaps)
            .with_sendto(&mut sendto)
            .delete_entry(&entry)
            .expect("delete sendto ok");
        assert!(sendto.read_file(&existing_path).unwrap().is_none());

        MutationEngine::new(&mut reg, &mut snaps)
            .with_sendto(&mut sendto)
            .rollback_snapshot(&del_out.snapshot_id)
            .expect("rollback delete sendto ok");
        assert!(sendto.is_hidden(&existing_path).unwrap());
        assert_eq!(
            sendto.read_file(&existing_path).unwrap().as_deref(),
            Some(b"ORIG_BYTES".as_slice())
        );
    }

    #[test]
    fn custom_shell_menu_create_edit_and_rollback_roundtrip() {
        use crate::model::CustomMenuPosition;

        let mut reg = MemoryRegistry::new();
        let mut snaps = MemorySnapshotStore::new();

        let create_spec = CustomMenuSpec {
            scope: MenuScope::AllFiles,
            display_name: "用记事本快速查看".to_string(),
            command: r#""C:\Windows\notepad.exe" "%1""#.to_string(),
            icon_location: Some(r"C:\Windows\notepad.exe,0".to_string()),
            extended_shift_only: true,
            position: CustomMenuPosition::Top,
        };
        let created = MutationEngine::new(&mut reg, &mut snaps)
            .create_custom_shell_entry(&create_spec)
            .expect("create custom ok");

        let subkeys = reg.subkeys(RegistryHive::Hkcu, r"Software\Classes\*\shell");
        assert_eq!(subkeys.len(), 1);
        let key_path = format!(r"Software\Classes\*\shell\{}", subkeys[0]);
        assert_eq!(
            reg.value_string(RegistryHive::Hkcu, &key_path, "MUIVerb")
                .as_deref(),
            Some("用记事本快速查看")
        );
        assert!(reg.value_exists(RegistryHive::Hkcu, &key_path, "Extended"));
        assert_eq!(
            reg.value_string(RegistryHive::Hkcu, &key_path, "Position")
                .as_deref(),
            Some("Top")
        );

        let existing = MenuEntry {
            id: format!("classic_shell:file:{}", subkeys[0].to_ascii_lowercase()),
            display_name: "用记事本快速查看".to_string(),
            raw_name: subkeys[0].clone(),
            source_app: "notepad.exe".to_string(),
            scope: MenuScope::AllFiles,
            kind: MenuKind::ClassicShell,
            status: ItemStatus::Enabled,
            protection: ProtectionLevel::ThirdParty,
            protection_reason: None,
            registry_hive: Some(RegistryHive::Hkcr),
            registry_path: format!(r"HKCR\*\shell\{}", subkeys[0]),
            command: Some(create_spec.command.clone()),
            icon_location: create_spec.icon_location.clone(),
            clsid: None,
            package_full_name: None,
            item_type_filter: Some("*".to_string()),
            extended_shift_only: true,
            position: Some("Top".to_string()),
            target_path: Some(r"C:\Windows\notepad.exe".to_string()),
            reference_class: None,
            target_exists: Some(true),
            is_dead_entry: false,
        };

        let edit_spec = CustomMenuSpec {
            scope: MenuScope::AllFiles,
            display_name: "用 VSCode 编辑".to_string(),
            command: r#""C:\Apps\Code.exe" "%1""#.to_string(),
            icon_location: None,
            extended_shift_only: false,
            position: CustomMenuPosition::Bottom,
        };
        let edited = MutationEngine::new(&mut reg, &mut snaps)
            .update_custom_shell_entry(&existing, &edit_spec)
            .expect("edit custom ok");
        assert_eq!(
            reg.value_string(RegistryHive::Hkcu, &key_path, "MUIVerb")
                .as_deref(),
            Some("用 VSCode 编辑")
        );
        assert!(!reg.value_exists(RegistryHive::Hkcu, &key_path, "Extended"));
        assert!(!reg.value_exists(RegistryHive::Hkcu, &key_path, "Icon"));
        assert_eq!(
            reg.value_string(RegistryHive::Hkcu, &key_path, "Position")
                .as_deref(),
            Some("Bottom")
        );

        // Rollback edit -> restores original title & Extended flag
        MutationEngine::new(&mut reg, &mut snaps)
            .rollback_snapshot(&edited.snapshot_id)
            .expect("rollback edit ok");
        assert_eq!(
            reg.value_string(RegistryHive::Hkcu, &key_path, "MUIVerb")
                .as_deref(),
            Some("用记事本快速查看")
        );
        assert!(reg.value_exists(RegistryHive::Hkcu, &key_path, "Extended"));

        // Rollback creation -> completely removes key tree
        MutationEngine::new(&mut reg, &mut snaps)
            .rollback_snapshot(&created.snapshot_id)
            .expect("rollback create ok");
        assert!(!reg.key_exists(RegistryHive::Hkcu, &key_path));
    }

    #[test]
    fn template_install_uninstall_and_rollback_roundtrip() {
        let mut reg = MemoryRegistry::default();
        let env = crate::registry::MemoryEnv::default();
        let mut snaps = MemorySnapshotStore::default();

        let tpl = crate::templates::find_template("copy_full_path").expect("template exists");
        let installed = MutationEngine::new(&mut reg, &mut snaps)
            .install_template(&tpl, &test_env(), true)
            .expect("install template ok");
        assert_eq!(installed.affected_count, 2);

        let key_file = r"Software\Classes\*\shell\frcm_tpl_copy_full_path";
        let key_dir = r"Software\Classes\Directory\shell\frcm_tpl_copy_full_path";
        assert!(reg.key_exists(RegistryHive::Hkcu, key_file));
        assert!(reg.key_exists(RegistryHive::Hkcu, key_dir));

        // Simulate HKCR mirror for scanner detection
        reg.set_string(
            RegistryHive::Hkcr,
            r"*\shell\frcm_tpl_copy_full_path",
            "MUIVerb",
            "复制完整路径",
        );
        reg.set_string(
            RegistryHive::Hkcr,
            r"*\shell\frcm_tpl_copy_full_path\command",
            "",
            &tpl.entries[0].command,
        );
        reg.set_string(
            RegistryHive::Hkcr,
            r"Directory\shell\frcm_tpl_copy_full_path",
            "MUIVerb",
            "复制完整路径",
        );
        reg.set_string(
            RegistryHive::Hkcr,
            r"Directory\shell\frcm_tpl_copy_full_path\command",
            "",
            &tpl.entries[1].command,
        );

        let report = crate::scanner::ContextMenuScanner::new(&reg, &env).scan_all();
        assert_eq!(
            crate::templates::template_install_state(&tpl, &report),
            crate::templates::TemplateInstallState::Installed
        );

        // Uninstall template -> removes both HKCU keys cleanly in one snapshot
        let uninstalled = MutationEngine::new(&mut reg, &mut snaps)
            .uninstall_template(&tpl, true)
            .expect("uninstall template ok");
        assert_eq!(uninstalled.affected_count, 2);
        assert!(!reg.key_exists(RegistryHive::Hkcu, key_file));
        assert!(!reg.key_exists(RegistryHive::Hkcu, key_dir));

        // Rollback uninstall -> restores both keys
        MutationEngine::new(&mut reg, &mut snaps)
            .rollback_snapshot(&uninstalled.snapshot_id)
            .expect("rollback uninstall ok");
        assert!(reg.key_exists(RegistryHive::Hkcu, key_file));
        assert!(reg.key_exists(RegistryHive::Hkcu, key_dir));

        // Rollback install -> completely clean again
        MutationEngine::new(&mut reg, &mut snaps)
            .rollback_snapshot(&installed.snapshot_id)
            .expect("rollback install ok");
        assert!(!reg.key_exists(RegistryHive::Hkcu, key_file));
        assert!(!reg.key_exists(RegistryHive::Hkcu, key_dir));
    }

    #[test]
    fn preset_export_preview_apply_and_atomic_rollback_roundtrip() {
        let mut reg = MemoryRegistry::default();
        let mut env = crate::registry::MemoryEnv::default();
        env.existing_paths.insert(r"c:\apps\demo.exe".to_string());
        env.existing_paths
            .insert(r"c:\windows\notepad.exe".to_string());
        let mut snaps = MemorySnapshotStore::default();

        // Populate a sample machine with a third-party shell item + COM handler + system critical item
        reg.set_string(
            RegistryHive::Hkcr,
            r"*\shell\DemoApp",
            "MUIVerb",
            "Demo Action",
        );
        reg.set_string(
            RegistryHive::Hkcr,
            r"*\shell\DemoApp\command",
            "",
            r#""C:\Apps\demo.exe" "%1""#,
        );
        reg.set_string(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\DemoApp",
            "MUIVerb",
            "Demo Action",
        );
        reg.set_string(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\DemoApp\command",
            "",
            r#""C:\Apps\demo.exe" "%1""#,
        );

        let clsid = "{11112222-3333-4444-5555-666677778888}";
        reg.set_string(
            RegistryHive::Hkcr,
            r"*\shellex\ContextMenuHandlers\DemoCom",
            "",
            clsid,
        );
        reg.set_string(
            RegistryHive::Hkcr,
            &format!(r"CLSID\{clsid}\InprocServer32"),
            "",
            r"C:\Apps\demo.exe",
        );

        // System critical Open With
        reg.set_string(
            RegistryHive::Hkcr,
            r"*\shellex\ContextMenuHandlers\Open With",
            "",
            "{09799afb-ad67-11d1-abcd-00c04fc30936}",
        );

        let report_before = crate::scanner::ContextMenuScanner::new(&reg, &env).scan_all();

        // Construct a preset targeting DemoApp disable, DemoCom disable, Open With (should be blocked!),
        // a missing app (should be skipped!), Win11 classic style, 1 template, and 1 custom menu
        let bundle = crate::preset::PresetBundle {
            schema_version: crate::preset::PRESET_SCHEMA_VERSION,
            app_version: "0.1.0-dev".to_string(),
            exported_at_unix: 1_700_000_000,
            win11_classic_menu: Some(true),
            disabled_rules: vec![
                crate::preset::PresetDisableRule {
                    id: "classic_shell:file:demoapp".to_string(),
                    kind: MenuKind::ClassicShell,
                    scope: MenuScope::AllFiles,
                    display_name: "Demo Action".to_string(),
                    source_app: "DemoApp".to_string(),
                    clsid: None,
                    raw_name: "DemoApp".to_string(),
                },
                crate::preset::PresetDisableRule {
                    id: format!("classic_com:file:{clsid}"),
                    kind: MenuKind::ClassicCom,
                    scope: MenuScope::AllFiles,
                    display_name: "DemoCom".to_string(),
                    source_app: "DemoApp".to_string(),
                    clsid: Some(clsid.to_string()),
                    raw_name: "DemoCom".to_string(),
                },
                crate::preset::PresetDisableRule {
                    id: "classic_com:file:{09799afb-ad67-11d1-abcd-00c04fc30936}".to_string(),
                    kind: MenuKind::ClassicCom,
                    scope: MenuScope::AllFiles,
                    display_name: "Open With".to_string(),
                    source_app: "Windows".to_string(),
                    clsid: Some("{09799afb-ad67-11d1-abcd-00c04fc30936}".to_string()),
                    raw_name: "Open With".to_string(),
                },
                crate::preset::PresetDisableRule {
                    id: "classic_shell:file:nonexistent".to_string(),
                    kind: MenuKind::ClassicShell,
                    scope: MenuScope::AllFiles,
                    display_name: "Ghost App".to_string(),
                    source_app: "Ghost".to_string(),
                    clsid: None,
                    raw_name: "nonexistent".to_string(),
                },
            ],
            installed_templates: vec!["open_in_notepad".to_string()],
            custom_menus: vec![CustomMenuSpec {
                scope: MenuScope::DesktopBackground,
                display_name: "Quick Note".to_string(),
                command: r#"notepad.exe"#.to_string(),
                icon_location: None,
                extended_shift_only: false,
                position: CustomMenuPosition::Top,
            }],
        };

        let plan = crate::preset::preview_preset_import(&bundle, &report_before);
        assert_eq!(plan.win11_style_change, Some(true));
        assert_eq!(plan.to_disable.len(), 2);
        assert_eq!(plan.blocked_critical.len(), 1);
        assert_eq!(plan.skipped_missing.len(), 1);
        assert_eq!(
            plan.to_install_templates,
            vec!["open_in_notepad".to_string()]
        );
        assert_eq!(plan.to_create_custom.len(), 1);

        let applied = MutationEngine::new(&mut reg, &mut snaps)
            .apply_preset_plan(&plan, &report_before, &test_env(), true)
            .expect("apply preset ok");
        assert_eq!(applied.affected_count, 5);
        assert!(reg.key_exists(RegistryHive::Hkcu, WIN11_CLASSIC_INPROC_PATH));
        assert!(reg.value_exists(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\DemoApp",
            "LegacyDisable"
        ));
        assert!(reg.value_exists(RegistryHive::Hkcu, BLOCKED_EXTENSIONS_PATH, clsid));
        assert!(!reg.value_exists(
            RegistryHive::Hkcu,
            BLOCKED_EXTENSIONS_PATH,
            "{09799afb-ad67-11d1-abcd-00c04fc30936}"
        ));
        assert!(reg.key_exists(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\frcm_tpl_open_in_notepad"
        ));

        // Single atomic rollback restores EVERYTHING
        MutationEngine::new(&mut reg, &mut snaps)
            .rollback_latest()
            .expect("atomic rollback ok");
        assert!(!reg.key_exists(RegistryHive::Hkcu, WIN11_CLASSIC_CLSID_ROOT));
        assert!(!reg.value_exists(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\DemoApp",
            "LegacyDisable"
        ));
        assert!(!reg.value_exists(RegistryHive::Hkcu, BLOCKED_EXTENSIONS_PATH, clsid));
        assert!(!reg.key_exists(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\frcm_tpl_open_in_notepad"
        ));
        assert!(reg
            .subkeys(
                RegistryHive::Hkcu,
                r"Software\Classes\DesktopBackground\shell"
            )
            .is_empty());

        // Export preset roundtrip smoke check
        let exported = crate::preset::export_preset(&report_before, "0.1.0");
        assert_eq!(
            exported.schema_version,
            crate::preset::PRESET_SCHEMA_VERSION
        );
        assert_eq!(exported.win11_classic_menu, Some(false));
    }

    #[test]
    fn rejects_snapshot_id_path_traversal_and_out_of_dir_sendto_rollback() {
        // P0 #3: snapshot ID traversal must be rejected before touching disk
        let tmp = std::env::temp_dir().join("frcm_test_traversal_guard");
        let store = crate::snapshot::FileSnapshotStore::new(tmp);
        assert!(store.load("../evil").is_err());
        assert!(store.load(r"..\..\Windows\System32\evil").is_err());
        assert!(store.load("good/nested").is_err());
        assert!(store.load("").is_err());

        // P0 #3: tampered snapshot targeting outside SendTo dir must be rejected
        let mut reg = MemoryRegistry::new();
        let mut snaps = MemorySnapshotStore::new();
        let mut sendto = crate::sendto::MemorySendToStore::new(PathBuf::from(
            r"C:\Users\Test\AppData\Roaming\Microsoft\Windows\SendTo",
        ));
        let mut malicious = SnapshotRecord {
            id: "snap-tampered-1".to_string(),
            created_unix_secs: 1,
            action: "tampered".to_string(),
            target_name: "tampered".to_string(),
            before_summary: String::new(),
            after_summary: String::new(),
            entry_ids: vec![],
            operations: vec![RevertOp::RestoreSendToFile {
                path: r"C:\Windows\System32\evil.dll".to_string(),
                existed_before: true,
                hidden: false,
                bytes: Some(b"MZ".to_vec()),
            }],
            reg_backup_file: None,
            expected: None,
            rolled_back: false,
            origin: None,
            identity: None,
            batch: None,
        };
        snaps.save(&mut malicious).unwrap();
        let err = MutationEngine::new(&mut reg, &mut snaps)
            .with_sendto(&mut sendto)
            .rollback_snapshot("snap-tampered-1")
            .unwrap_err();
        assert!(matches!(err, MutationError::UnsupportedAction { .. }));
        assert!(!sendto.files.contains_key(r"c:\windows\system32\evil.dll"));
    }

    #[test]
    fn rejects_duplicate_rollback_and_tolerates_deleted_sendto_file() {
        let mut reg = MemoryRegistry::new();
        let mut snaps = MemorySnapshotStore::new();
        let sendto_dir = PathBuf::from(r"C:\Users\Test\AppData\Roaming\Microsoft\Windows\SendTo");
        let mut sendto = crate::sendto::MemorySendToStore::new(sendto_dir);
        let lnk_path = sendto.add_mock_file("Demo.lnk", b"LNK".to_vec(), false);

        let entry = MenuEntry {
            id: "send_to:demo.lnk".to_string(),
            display_name: "Demo".to_string(),
            raw_name: "Demo.lnk".to_string(),
            source_app: "SendTo".to_string(),
            scope: MenuScope::SendTo,
            kind: MenuKind::SendTo,
            status: ItemStatus::Enabled,
            protection: ProtectionLevel::ThirdParty,
            protection_reason: None,
            registry_hive: None,
            registry_path: lnk_path.to_string_lossy().to_string(),
            command: None,
            icon_location: None,
            clsid: None,
            package_full_name: None,
            item_type_filter: None,
            extended_shift_only: false,
            position: None,
            target_path: Some(lnk_path.to_string_lossy().to_string()),
            reference_class: None,
            target_exists: Some(true),
            is_dead_entry: false,
        };

        let out = MutationEngine::new(&mut reg, &mut snaps)
            .with_sendto(&mut sendto)
            .disable_entry(&entry)
            .expect("hide sendto");

        // User manually deletes the file before rolling back
        sendto.remove_file(&lnk_path).unwrap();

        // Rollback should still succeed gracefully (P1 #2)
        MutationEngine::new(&mut reg, &mut snaps)
            .with_sendto(&mut sendto)
            .rollback_snapshot(&out.snapshot_id)
            .expect("rollback tolerates missing file");

        // Re-running the same rollback must be rejected (P1 #2)
        let dup = MutationEngine::new(&mut reg, &mut snaps)
            .with_sendto(&mut sendto)
            .rollback_snapshot(&out.snapshot_id);
        assert!(dup.is_err());
    }

    #[test]
    fn preset_duplicate_custom_names_avoid_existing_keys_and_rollback_on_partial_failure() {
        let mut reg = MemoryRegistry::new();
        let env = crate::registry::MemoryEnv::default();
        let mut snaps = MemorySnapshotStore::new();

        // Pre-existing user menu that occupies the `_2` suffix slot (P0 #4 regression)
        reg.set_string(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\frcm_custom_OpenTool_2",
            "MUIVerb",
            "Existing User Tool",
        );
        reg.set_string(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\frcm_custom_OpenTool_2\command",
            "",
            r#"existing.exe "%1""#,
        );

        let report = crate::scanner::ContextMenuScanner::new(&reg, &env).scan_all();
        let plan = crate::preset::PresetImportPlan {
            schema_version: 1,
            win11_style_change: None,
            to_disable: vec![],
            to_install_templates: vec![],
            to_create_custom: vec![
                CustomMenuSpec {
                    scope: MenuScope::AllFiles,
                    display_name: "OpenTool".to_string(),
                    command: r#"tool1.exe "%1""#.to_string(),
                    icon_location: None,
                    extended_shift_only: false,
                    position: CustomMenuPosition::Default,
                },
                CustomMenuSpec {
                    scope: MenuScope::AllFiles,
                    display_name: "OpenTool".to_string(),
                    command: r#"tool2.exe "%1""#.to_string(),
                    icon_location: None,
                    extended_shift_only: false,
                    position: CustomMenuPosition::Default,
                },
            ],
            already_satisfied: vec![],
            skipped_missing: vec![],
            blocked_critical: vec![],
        };

        let out = MutationEngine::new(&mut reg, &mut snaps)
            .apply_preset_plan(&plan, &report, &test_env(), true)
            .expect("apply without collision");
        // Existing `_2` key MUST remain untouched; second item takes `_3`
        assert_eq!(
            reg.value_string(
                RegistryHive::Hkcu,
                r"Software\Classes\*\shell\frcm_custom_OpenTool_2",
                "MUIVerb"
            )
            .as_deref(),
            Some("Existing User Tool")
        );
        assert!(reg.key_exists(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\frcm_custom_OpenTool"
        ));
        assert!(reg.key_exists(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\frcm_custom_OpenTool_3"
        ));

        // Rollback removes only the newly created items, keeping user's `_2` intact
        MutationEngine::new(&mut reg, &mut snaps)
            .rollback_snapshot(&out.snapshot_id)
            .expect("rollback ok");
        assert!(reg.key_exists(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\frcm_custom_OpenTool_2"
        ));
        assert!(!reg.key_exists(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\frcm_custom_OpenTool"
        ));
        assert!(!reg.key_exists(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\frcm_custom_OpenTool_3"
        ));

        // P1 #1: simulate mid-batch failure on the second item -> first item must auto-rollback
        reg.fail_write_paths
            .insert(r"software\classes\*\shell\frcm_custom_opentool_3\command".to_string());
        let failed = MutationEngine::new(&mut reg, &mut snaps).apply_preset_plan(
            &plan,
            &report,
            &test_env(),
            true,
        );
        assert!(failed.is_err());
        assert!(!reg.key_exists(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\frcm_custom_OpenTool"
        ));
    }

    #[test]
    fn aborts_delete_when_snapshot_read_fails() {
        let mut reg = MemoryRegistry::new();
        let mut snaps = MemorySnapshotStore::new();
        reg.set_string(
            RegistryHive::Hkcu,
            r"Software\Classes\*\shell\LockedApp",
            "MUIVerb",
            "Locked",
        );
        reg.fail_snapshot_paths
            .insert(r"software\classes\*\shell\lockedapp".to_string());

        let entry = sample_shell_entry(
            "LockedApp",
            r"HKCR\*\shell\LockedApp",
            ProtectionLevel::ThirdParty,
        );
        let err = MutationEngine::new(&mut reg, &mut snaps)
            .delete_entry(&entry)
            .unwrap_err();
        assert!(matches!(err, MutationError::RegistryError(_)));
        // Key MUST still exist because backup failed (P1 #3)
        assert!(reg.key_exists(RegistryHive::Hkcu, r"Software\Classes\*\shell\LockedApp"));
    }

    #[test]
    fn reg_export_never_deletes_shared_blocked_key_and_neutralizes_newlines() {
        let ops = vec![
            RevertOp::RestoreValue {
                hive: RegistryHive::Hkcu,
                path: BLOCKED_EXTENSIONS_PATH.to_string(),
                name: "{11111111-2222-3333-4444-555555555555}".to_string(),
                previous: None,
                key_existed_before: false,
            },
            RevertOp::RestoreValue {
                hive: RegistryHive::Hkcu,
                path: r"Software\Classes\*\shell\Demo".to_string(),
                name: "MUIVerb".to_string(),
                previous: Some(RegistryValue::Sz(
                    "Line1\r\n[HKEY_CURRENT_USER\\Evil]".to_string(),
                )),
                key_existed_before: true,
            },
        ];
        let script = crate::reg_export::render_revert_reg_script(
            "Test\r\n[HKEY_CURRENT_USER\\Injected]",
            &ops,
        );
        assert!(!script.contains("[-HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Shell Extensions\\Blocked]"));
        assert!(script.contains("\"{11111111-2222-3333-4444-555555555555}\"=-"));
        assert!(!script.contains("\r\n[HKEY_CURRENT_USER\\Injected]"));
        assert!(!script.contains("\r\n[HKEY_CURRENT_USER\\Evil]"));
        assert!(script.contains("\"MUIVerb\"=hex(1):"));
    }

    #[test]
    fn editing_shell_entry_preserves_expand_sz_for_env_vars() {
        let mut reg = MemoryRegistry::new();
        let mut snaps = MemorySnapshotStore::new();
        let key_path = r"Software\Classes\*\shell\EnvTool";
        let cmd_path = r"Software\Classes\*\shell\EnvTool\command";
        reg.set_string(RegistryHive::Hkcu, key_path, "MUIVerb", "EnvTool");
        reg.set_named_value(
            RegistryHive::Hkcu,
            cmd_path,
            "",
            RegistryValue::ExpandSz(r#""%ProgramFiles%\EnvTool\app.exe" "%1""#.to_string()),
        );

        let entry = sample_shell_entry(
            "EnvTool",
            r"HKCR\*\shell\EnvTool",
            ProtectionLevel::ThirdParty,
        );
        let spec = CustomMenuSpec {
            scope: MenuScope::AllFiles,
            display_name: "EnvTool Renamed".to_string(),
            command: r#""%ProgramFiles%\EnvTool\app2.exe" "%1""#.to_string(),
            icon_location: Some(r"%SystemRoot%\System32\shell32.dll,0".to_string()),
            extended_shift_only: false,
            position: CustomMenuPosition::Default,
        };
        MutationEngine::new(&mut reg, &mut snaps)
            .update_custom_shell_entry(&entry, &spec)
            .expect("edit ok");

        assert!(matches!(
            reg.get_value(RegistryHive::Hkcu, cmd_path, ""),
            Some(RegistryValue::ExpandSz(_))
        ));
        assert!(matches!(
            reg.get_value(RegistryHive::Hkcu, key_path, "Icon"),
            Some(RegistryValue::ExpandSz(_))
        ));
    }

    #[test]
    fn templates_use_injection_safe_file_scripts_without_command_concat() {
        for tpl in crate::templates::builtin_templates() {
            for spec in &tpl.entries {
                assert!(
                    !spec.command.contains("-Command"),
                    "template {} must not use unsafe PowerShell -Command argument concat",
                    tpl.id
                );
                if spec.command.contains("powershell.exe") {
                    assert!(
                        spec.command.contains("-File"),
                        "PowerShell template {} must invoke -File",
                        tpl.id
                    );
                    assert!(
                        tpl.helper_script.is_some(),
                        "PowerShell template {} must define helper_script",
                        tpl.id
                    );
                }
            }
        }
    }

    #[test]
    fn ambiguous_hkcr_and_nested_hive_fail_closed() {
        let mut r = MemoryRegistry::new();
        let p = r"Software\Classes\*\shell\Example";
        for h in [RegistryHive::Hkcu, RegistryHive::Hklm] {
            r.create_key(h, p).unwrap();
        }
        let mut e = sample_shell_entry(
            "Example",
            r"HKCR\*\shell\Example",
            ProtectionLevel::ThirdParty,
        );
        e.registry_hive = Some(RegistryHive::Hkcr);
        assert!(resolve_backing_key(&r, &e).is_err());
        r.create_key(RegistryHive::Hkcu, &format!(r"{p}\command"))
            .unwrap();
        let mut t = r.snapshot_key_tree(RegistryHive::Hkcu, p).unwrap().unwrap();
        t.subkeys.values_mut().next().unwrap().hive = RegistryHive::Hklm;
        let op = RevertOp::RestoreKeyTree {
            hive: RegistryHive::Hkcu,
            path: p.into(),
            previous: Some(t),
        };
        assert!(validate_registry_op(&op, false).is_err());
        for path in [
            r"Software\Classes\*",
            r"Software\Classes\Directory\shell\delete",
            r"Software\Classes\Folder",
            r"Software\Classes\DesktopBackground",
            r"Software\Other",
        ] {
            assert!(validate_registry_op(
                &RevertOp::RestoreKeyTree {
                    hive: RegistryHive::Hkcu,
                    path: path.into(),
                    previous: None
                },
                false
            )
            .is_err());
        }
    }
    #[test]
    fn conflict_and_expand() {
        let (mut reg, mut snaps) = (MemoryRegistry::new(), MemorySnapshotStore::new());
        let spec = CustomMenuSpec {
            scope: MenuScope::AllFiles,
            display_name: "Demo".into(),
            command: r#"demo.exe "%1" "%TEMP%""#.into(),
            icon_location: Some("%SystemRoot%\\demo.ico".into()),
            extended_shift_only: false,
            position: CustomMenuPosition::Default,
        };
        let out = MutationEngine::new(&mut reg, &mut snaps)
            .create_custom_shell_entry(&spec)
            .unwrap();
        let key = r"Software\Classes\*\shell\frcm_custom_Demo";
        let h = RegistryHive::Hkcu;
        assert!(matches!(
            reg.get_value(h, key, "Icon"),
            Some(RegistryValue::ExpandSz(_))
        ));
        assert!(matches!(
            reg.get_value(h, &format!(r"{key}\command"), ""),
            Some(RegistryValue::ExpandSz(_))
        ));
        reg.set_string(h, key, "newer", "value");
        assert!(MutationEngine::new(&mut reg, &mut snaps)
            .rollback_snapshot(&out.snapshot_id)
            .is_err());
        assert_eq!(reg.value_string(h, key, "newer").as_deref(), Some("value"));
    }
    #[test]
    fn compensation_failure_is_visible() {
        let (mut r, mut s, e) = (
            MemoryRegistry::new(),
            MemorySnapshotStore::new(),
            crate::MemoryEnv::new(),
        );
        let key = r"Software\Classes\*\shell\frcm_tpl_open_in_notepad";
        r.set_string(RegistryHive::Hkcu, key, "MUIVerb", "previous");
        r.fail_write_paths.insert(key.to_ascii_lowercase());
        let report = crate::ContextMenuScanner::new(&r, &e).scan_all();
        let mut b = crate::export_preset(&report, "test");
        b.installed_templates = vec!["open_in_notepad".into()];
        let plan = crate::preview_preset_import(&b, &report);
        let err = MutationEngine::new(&mut r, &mut s)
            .apply_preset_plan(&plan, &report, &test_env(), true)
            .unwrap_err();
        assert!(err.to_string().contains("恢复也失败"));
        assert!(!s.records[0].rolled_back);
        assert_eq!(
            r.value_string(RegistryHive::Hkcu, key, "MUIVerb")
                .as_deref(),
            Some("previous")
        );
    }
    #[test]
    fn scripts_and_file_snapshots() {
        let dir = std::env::temp_dir().join(new_snapshot_id().0);
        std::fs::create_dir(&dir).unwrap();
        let (mut r, mut s) = (
            MemoryRegistry::new(),
            crate::FileSnapshotStore::new(dir.join("snap")),
        );
        for t in crate::builtin_templates() {
            if let Some(name) = t.script_file_name() {
                let p = dir.join(name);
                let out = MutationEngine::new(&mut r, &mut s)
                    .with_scripts_dir(dir.clone())
                    .install_template(&t, &test_env(), true)
                    .unwrap();
                let bytes = std::fs::read(&p).unwrap();
                assert!(bytes.starts_with(&[239, 187, 191]));
                assert!(!t.helper_script.as_ref().unwrap().contains("EncodedCommand"));
                assert!(MutationEngine::new(&mut r, &mut s)
                    .rollback_snapshot(&out.snapshot_id)
                    .is_err());
                MutationEngine::new(&mut r, &mut s)
                    .with_scripts_dir(dir.clone())
                    .rollback_snapshot(&out.snapshot_id)
                    .unwrap();
                assert!(!p.exists());
                #[cfg(windows)]
                {
                    let path = s.backups_dir().join(format!("{}.json", out.snapshot_id));
                    let mut value: serde_json::Value =
                        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                    value["rolled_back"] = false.into();
                    std::fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
                    assert!(s.load(&out.snapshot_id).is_err());
                }
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
