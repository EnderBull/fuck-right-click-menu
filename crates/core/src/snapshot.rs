use crate::model::RegistryHive;
use crate::mutation::MutationError;
use crate::reg_export::render_revert_reg_script;
use crate::registry::{KeyTreeSnapshot, RegistryValue};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static SNAPSHOT_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RevertOp {
    RestoreValue {
        hive: RegistryHive,
        path: String,
        name: String,
        previous: Option<RegistryValue>,
        key_existed_before: bool,
    },
    RestoreKeyTree {
        hive: RegistryHive,
        path: String,
        previous: Option<KeyTreeSnapshot>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotRecord {
    pub id: String,
    pub created_unix_secs: u64,
    pub action: String,
    pub entry_ids: Vec<String>,
    pub operations: Vec<RevertOp>,
    pub reg_backup_file: Option<String>,
    pub rolled_back: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDirResolution {
    pub data_dir: PathBuf,
    pub is_portable: bool,
}

/// Resolves portable runtime data directory:
/// 1. `<exe_dir>/data` when writable (true portable mode)
/// 2. Falls back to `<LOCALAPPDATA>/FuckRightClickMenu` when `exe_dir` is read-only.
pub fn resolve_portable_data_dir(
    exe_dir: &Path,
    local_appdata: Option<&Path>,
) -> DataDirResolution {
    let portable = exe_dir.join("data");
    if is_dir_writable(&portable) {
        return DataDirResolution {
            data_dir: portable,
            is_portable: true,
        };
    }
    if let Some(app_data) = local_appdata {
        let fallback = app_data.join("FuckRightClickMenu");
        let _ = std::fs::create_dir_all(&fallback);
        return DataDirResolution {
            data_dir: fallback,
            is_portable: false,
        };
    }
    DataDirResolution {
        data_dir: portable,
        is_portable: true,
    }
}

fn is_dir_writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".frcm_write_probe_{}", std::process::id()));
    match std::fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

pub fn new_snapshot_id() -> (String, u64) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs();
    let millis = now.subsec_millis();
    let seq = SNAPSHOT_SEQ.fetch_add(1, Ordering::Relaxed);
    (format!("snap-{secs}-{millis:03}-{seq:03}"), secs)
}

pub trait SnapshotStore {
    fn save(&mut self, record: &mut SnapshotRecord) -> Result<(), MutationError>;
    fn list(&self) -> Result<Vec<SnapshotRecord>, MutationError>;
    fn load(&self, id: &str) -> Result<SnapshotRecord, MutationError>;
    fn mark_rolled_back(&mut self, id: &str) -> Result<(), MutationError>;
}

/// Portable filesystem snapshot store saving `<id>.json` and `<id>.reg` inside `data/backups/`.
#[derive(Debug, Clone)]
pub struct FileSnapshotStore {
    backups_dir: PathBuf,
}

impl FileSnapshotStore {
    pub fn new(backups_dir: PathBuf) -> Self {
        Self { backups_dir }
    }

    pub fn backups_dir(&self) -> &Path {
        &self.backups_dir
    }
}

impl SnapshotStore for FileSnapshotStore {
    fn save(&mut self, record: &mut SnapshotRecord) -> Result<(), MutationError> {
        std::fs::create_dir_all(&self.backups_dir)
            .map_err(|e| MutationError::SnapshotFailed(format!("无法创建备份目录: {e}")))?;

        let reg_file_name = format!("{}.reg", record.id);
        let reg_path = self.backups_dir.join(&reg_file_name);
        let reg_script = render_revert_reg_script(&record.action, &record.operations);
        // Write UTF-16LE with BOM so Windows Registry Editor handles Chinese characters natively.
        let mut utf16_bytes = Vec::with_capacity(2 + reg_script.len() * 2);
        utf16_bytes.extend_from_slice(&[0xFF, 0xFE]);
        for unit in reg_script.encode_utf16() {
            utf16_bytes.extend_from_slice(&unit.to_le_bytes());
        }
        std::fs::write(&reg_path, utf16_bytes)
            .map_err(|e| MutationError::SnapshotFailed(format!("写入 .reg 备份失败: {e}")))?;

        record.reg_backup_file = Some(reg_file_name);
        let json_path = self.backups_dir.join(format!("{}.json", record.id));
        let json = serde_json::to_string_pretty(record)
            .map_err(|e| MutationError::SnapshotFailed(format!("序列化快照失败: {e}")))?;
        std::fs::write(&json_path, json)
            .map_err(|e| MutationError::SnapshotFailed(format!("写入快照 JSON 失败: {e}")))?;

        Ok(())
    }

    fn list(&self) -> Result<Vec<SnapshotRecord>, MutationError> {
        if !self.backups_dir.exists() {
            return Ok(Vec::new());
        }
        let entries = std::fs::read_dir(&self.backups_dir)
            .map_err(|e| MutationError::SnapshotFailed(format!("读取备份目录失败: {e}")))?;
        let mut records = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            if let Ok(content) = std::fs::read_to_string(&path) {
                if let Ok(rec) = serde_json::from_str::<SnapshotRecord>(&content) {
                    records.push(rec);
                }
            }
        }
        records.sort_by(|a, b| {
            b.created_unix_secs
                .cmp(&a.created_unix_secs)
                .then_with(|| b.id.cmp(&a.id))
        });
        Ok(records)
    }

    fn load(&self, id: &str) -> Result<SnapshotRecord, MutationError> {
        let json_path = self.backups_dir.join(format!("{id}.json"));
        let content = std::fs::read_to_string(&json_path)
            .map_err(|_| MutationError::SnapshotNotFound(id.to_string()))?;
        serde_json::from_str(&content)
            .map_err(|e| MutationError::SnapshotFailed(format!("解析快照失败: {e}")))
    }

    fn mark_rolled_back(&mut self, id: &str) -> Result<(), MutationError> {
        let mut rec = self.load(id)?;
        rec.rolled_back = true;
        let json_path = self.backups_dir.join(format!("{id}.json"));
        let json = serde_json::to_string_pretty(&rec)
            .map_err(|e| MutationError::SnapshotFailed(format!("序列化快照失败: {e}")))?;
        std::fs::write(&json_path, json)
            .map_err(|e| MutationError::SnapshotFailed(format!("更新快照状态失败: {e}")))?;
        Ok(())
    }
}

/// In-memory snapshot store for fast deterministic unit tests.
#[derive(Debug, Default, Clone)]
pub struct MemorySnapshotStore {
    pub records: Vec<SnapshotRecord>,
    pub reg_scripts: Vec<(String, String)>,
    pub fail_on_save: bool,
}

impl MemorySnapshotStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl SnapshotStore for MemorySnapshotStore {
    fn save(&mut self, record: &mut SnapshotRecord) -> Result<(), MutationError> {
        if self.fail_on_save {
            return Err(MutationError::SnapshotFailed(
                "simulated snapshot persistence error".to_string(),
            ));
        }
        let script = render_revert_reg_script(&record.action, &record.operations);
        let reg_name = format!("{}.reg", record.id);
        record.reg_backup_file = Some(reg_name.clone());
        self.reg_scripts.push((reg_name, script));
        self.records.push(record.clone());
        Ok(())
    }

    fn list(&self) -> Result<Vec<SnapshotRecord>, MutationError> {
        let mut out = self.records.clone();
        out.reverse();
        Ok(out)
    }

    fn load(&self, id: &str) -> Result<SnapshotRecord, MutationError> {
        self.records
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .ok_or_else(|| MutationError::SnapshotNotFound(id.to_string()))
    }

    fn mark_rolled_back(&mut self, id: &str) -> Result<(), MutationError> {
        let rec = self
            .records
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or_else(|| MutationError::SnapshotNotFound(id.to_string()))?;
        rec.rolled_back = true;
        Ok(())
    }
}
