use crate::management::History;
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
    RestoreFileHiddenAttr {
        path: String,
        was_hidden: bool,
        #[serde(default)]
        identity: Vec<u8>,
    },
    RestoreSendToFile {
        path: String,
        existed_before: bool,
        #[serde(default)]
        hidden: bool,
        bytes: Option<Vec<u8>>,
    },
    /// Safely restores or removes a portable template helper script inside `<data_dir>/scripts/`.
    /// Stores only a validated bare filename (`frcm_tpl_*.ps1`) to prevent path traversal.
    RestoreScriptFile {
        file_name: String,
        existed_before: bool,
        content: Option<Vec<u8>>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotRecord {
    pub id: String,
    pub created_unix_secs: u64,
    pub action: String,
    #[serde(default)]
    pub target_name: String,
    #[serde(default)]
    pub before_summary: String,
    #[serde(default)]
    pub after_summary: String,
    pub entry_ids: Vec<String>,
    pub operations: Vec<RevertOp>,
    pub reg_backup_file: Option<String>,
    #[serde(default)]
    pub expected: Option<Vec<RevertOp>>,
    pub rolled_back: bool,
    // None must serialize exactly like a v0.2 snapshot (including the signed bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch: Option<crate::mutation::journal::Journal>,
}

pub fn timestamp(seconds: u64, tz_offset_secs: i64) -> String {
    if seconds == 0 {
        return "-".into();
    }
    let adjusted = (seconds as i64).saturating_add(tz_offset_secs);
    let (year, month, day) = civil_from_days(adjusted.div_euclid(86400));
    let sod = adjusted.rem_euclid(86400);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        sod / 3600,
        sod / 60 % 60,
        sod % 60
    )
}

impl SnapshotRecord {
    pub fn expired(&self, book: &GuardBook) -> bool {
        !self.rolled_back
            && !self.pending()
            && self.origin.as_deref() == Some("batch_rules")
            && !book.has_undo(&self.id)
    }
    pub fn archive_only(&self) -> bool {
        self.expected.is_none() || (self.batch.is_none() && matches!(self.origin.as_deref(),Some("batch_rules"|"batch"))) ||
        (self.identity.is_none() && self.origin.is_none() && self.operations.iter().any(|o|matches!(o,RevertOp::RestoreValue{path,name,..} if path.eq_ignore_ascii_case(crate::mutation::BLOCKED_EXTENSIONS_PATH)||matches!(name.as_str(),"LegacyDisable"|"ProgrammaticAccessOnly"))))
    }
    pub fn undoable(&self, book: &GuardBook) -> bool {
        !self.rolled_back && !self.archive_only() && !self.expired(book)
    }
    pub fn guarded(&self, book: &crate::guard::GuardBook) -> bool {
        self.pending()
            || matches!(
                self.origin.as_deref(),
                Some("guard" | "pass" | "batch_rules")
            )
            || book
                .events
                .iter()
                .any(|e| e.snapshot.as_deref() == Some(&self.id))
            || book
                .rules
                .iter()
                .any(|r| r.affected(&self.entry_ids, None, &self.operations))
    }
    pub fn quick_undo(&self, book: &crate::guard::GuardBook) -> bool {
        matches!(self.origin.as_deref(), Some("manual" | "batch"))
            && self.undoable(book)
            && !self.guarded(book)
    }
    pub fn pending(&self) -> bool {
        !self.rolled_back && self.batch.as_ref().is_some_and(|j| j.pending())
    }
    /// Returns human-readable `(before, after)` state descriptions, automatically
    /// synthesizing them from `operations` for older snapshot files created before diff fields existed.
    pub fn resolved_before_after(&self, zh: bool) -> (String, String) {
        if zh && !self.before_summary.is_empty() && !self.after_summary.is_empty() {
            return (self.before_summary.clone(), self.after_summary.clone());
        }
        let Some(first) = self.operations.first() else {
            return if zh {
                ("无前置变更记录".to_string(), self.action.clone())
            } else {
                ("No prior state recorded".to_string(), self.action.clone())
            };
        };
        match first {
            RevertOp::RestoreValue { name, previous, .. } => {
                let is_block_or_disable =
                    name.eq_ignore_ascii_case("LegacyDisable") || name.starts_with('{');
                match (previous.is_some(), is_block_or_disable, zh) {
                    (false, true, true) => (
                        "已启用（未设置禁用/屏蔽标记）".to_string(),
                        format!("已无损禁用/屏蔽（写入 {name}）"),
                    ),
                    (false, true, false) => (
                        "Enabled (no disable/block flag)".to_string(),
                        format!("Disabled / Blocked (wrote {name})"),
                    ),
                    (true, true, true) => (
                        format!("已禁用/屏蔽（存在 {name}）"),
                        "已恢复启用（移除禁用/屏蔽标记）".to_string(),
                    ),
                    (true, true, false) => (
                        format!("Disabled / Blocked ({name} set)"),
                        "Restored to Enabled (flag removed)".to_string(),
                    ),
                    (false, false, true) => {
                        (format!("原无键值 {name}"), format!("已写入键值 {name}"))
                    }
                    (false, false, false) => (
                        format!("Value {name} absent"),
                        format!("Value {name} written"),
                    ),
                    (true, false, true) => (
                        format!("原存在键值 {name}"),
                        format!("已修改/移除键值 {name}"),
                    ),
                    (true, false, false) => (
                        format!("Value {name} present"),
                        format!("Value {name} modified/removed"),
                    ),
                }
            }
            RevertOp::RestoreKeyTree { previous, path, .. } => match (previous.as_ref(), zh) {
                (Some(tree), true) => (
                    format!(
                        "原键树存在（含 {} 个键值、{} 个子键）",
                        tree.values.len(),
                        tree.subkeys.len()
                    ),
                    format!("已备份并删除键树 ({path})"),
                ),
                (Some(tree), false) => (
                    format!(
                        "Key tree existed ({} values, {} subkeys)",
                        tree.values.len(),
                        tree.subkeys.len()
                    ),
                    format!("Backed up & deleted key tree ({path})"),
                ),
                (None, true) => ("原键不存在".to_string(), format!("已创建注册表键 ({path})")),
                (None, false) => (
                    "Key did not exist".to_string(),
                    format!("Created key ({path})"),
                ),
            },
            RevertOp::RestoreFileHiddenAttr { was_hidden, .. } => match (*was_hidden, zh) {
                (false, true) => (
                    "已启用（发送到文件可见）".to_string(),
                    "已无损隐藏（设置文件隐藏属性）".to_string(),
                ),
                (false, false) => (
                    "Enabled (SendTo shortcut visible)".to_string(),
                    "Hidden (set hidden attribute)".to_string(),
                ),
                (true, true) => (
                    "已隐藏（带有隐藏属性）".to_string(),
                    "已恢复显示（移除文件隐藏属性）".to_string(),
                ),
                (true, false) => (
                    "Hidden (hidden attribute set)".to_string(),
                    "Restored visible (cleared hidden attribute)".to_string(),
                ),
            },
            RevertOp::RestoreSendToFile {
                existed_before,
                path,
                ..
            } => match (*existed_before, zh) {
                (false, true) => (
                    "原无此发送到目标".to_string(),
                    format!("已新增发送到快捷方式 ({path})"),
                ),
                (false, false) => (
                    "SendTo target absent".to_string(),
                    format!("Created SendTo shortcut ({path})"),
                ),
                (true, true) => (
                    "原发送到文件存在".to_string(),
                    format!("已备份并删除发送到项 ({path})"),
                ),
                (true, false) => (
                    "SendTo file existed".to_string(),
                    format!("Backed up & removed ({path})"),
                ),
            },
            RevertOp::RestoreScriptFile {
                existed_before,
                file_name,
                ..
            } => match (*existed_before, zh) {
                (false, true) => (
                    "尚未生成模板脚本".to_string(),
                    format!("已生成防注入模板脚本 ({file_name})"),
                ),
                (false, false) => (
                    "Template script absent".to_string(),
                    format!("Created safe template script ({file_name})"),
                ),
                (true, true) => (
                    "模板脚本存在".to_string(),
                    format!("已备份并移除模板脚本 ({file_name})"),
                ),
                (true, false) => (
                    "Template script existed".to_string(),
                    format!("Backed up & removed template script ({file_name})"),
                ),
            },
        }
    }

    /// Formats `created_unix_secs` as readable `YYYY-MM-DD HH:MM:SS` (UTC+8 friendly fallback
    /// or UTC when offset unavailable).
    pub fn format_timestamp(&self, tz_offset_secs: i64) -> String {
        timestamp(self.created_unix_secs, tz_offset_secs)
    }

    pub fn touched_paths_summary(&self) -> String {
        let mut lines = Vec::new();
        for op in &self.operations {
            match op {
                RevertOp::RestoreValue {
                    hive, path, name, ..
                } => {
                    lines.push(format!("{}\\{} [{}]", hive.prefix(), path, name));
                }
                RevertOp::RestoreKeyTree { hive, path, .. } => {
                    lines.push(format!("{}\\{}", hive.prefix(), path));
                }
                RevertOp::RestoreFileHiddenAttr { path, .. }
                | RevertOp::RestoreSendToFile { path, .. } => {
                    lines.push(path.clone());
                }
                RevertOp::RestoreScriptFile { file_name, .. } => {
                    lines.push(format!("data\\scripts\\{file_name}"));
                }
            }
        }
        lines.join("\n")
    }
}

/// Howard Hinnant's civil-from-days algorithm (days since 1970-01-01).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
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
    if reject_links(dir).is_err() || std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".frcm_write_probe_{}", std::process::id()));
    match atomic_write(&probe, b"ok", false) {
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
    (
        format!(
            "snap-{secs}-{millis:03}-{seq:03}-{}-{}",
            std::process::id(),
            now.subsec_nanos()
        ),
        secs,
    )
}

use crate::guard::GuardBook;
pub trait SnapshotStore {
    fn upgrade_status(&self) -> Result<crate::upgrade::Readiness, MutationError> {
        self.check_pending(None)?;
        self.ensure_guard_writable()?;
        let b = self.guard_book()?;
        Ok(crate::upgrade::Readiness::new(
            &b,
            self.list()?.len(),
            false,
        ))
    }
    fn track_pending(&mut self, _id: &str) -> Result<(), MutationError> {
        Ok(())
    }
    fn check_pending(&self, except: Option<&str>) -> Result<(), MutationError> {
        if let Some(r) = self
            .list()?
            .iter()
            .find(|r| r.pending() && Some(r.id.as_str()) != except)
        {
            return Err(MutationError::RegistryError(format!(
                "请先从历史恢复未完成批次 / Recover pending batch first: {}",
                r.id
            )));
        }
        Ok(())
    }
    fn ensure_guard_writable(&self) -> Result<(), MutationError> {
        Ok(())
    }
    fn history(&self) -> Result<History, MutationError> {
        Ok(History::default())
    }
    fn save_history(&mut self, _: &History) -> Result<(), MutationError> {
        Err(MutationError::SnapshotFailed("History unsupported".into()))
    }
    fn guard_book(&self) -> Result<GuardBook, MutationError> {
        Ok(GuardBook::default())
    }
    fn save_guards(&mut self, _: &GuardBook) -> Result<(), MutationError> {
        Err(MutationError::SnapshotFailed(
            "Guard store unavailable".into(),
        ))
    }
    fn save(&mut self, record: &mut SnapshotRecord) -> Result<(), MutationError>;
    fn list(&self) -> Result<Vec<SnapshotRecord>, MutationError>;
    fn load(&self, id: &str) -> Result<SnapshotRecord, MutationError>;
    fn update(&mut self, record: SnapshotRecord) -> Result<(), MutationError>;
    fn mark_rolled_back(&mut self, id: &str) -> Result<(), MutationError> {
        let mut rec = self.load(id)?;
        rec.rolled_back = true;
        self.update(rec)
    }
}

/// Portable filesystem snapshot store saving `<id>.json` and `<id>.reg` inside `data/backups/`.
#[derive(Debug, Clone)]
pub struct FileSnapshotStore {
    backups_dir: PathBuf,
    guard_dir: Result<Option<PathBuf>, String>,
    outdated: bool,
}

impl FileSnapshotStore {
    pub fn new(backups_dir: PathBuf) -> Self {
        Self {
            backups_dir,
            guard_dir: Ok(None),
            outdated: false,
        }
    }

    /// A sign-in guard must not trust the portable copy of a rule book.
    pub fn with_guard_dir(mut self, dir: Result<Option<PathBuf>, String>) -> Self {
        self.guard_dir = dir;
        self
    }
    pub fn with_outdated_guard(mut self, old: bool) -> Self {
        self.outdated = old;
        self
    }
    pub fn needs_upgrade(&self) -> bool {
        self.outdated
    }
    fn book_path(&self) -> Result<PathBuf, MutationError> {
        match &self.guard_dir {
            Ok(None) => self.safe_snapshot_path("guard-v1", "dat"),
            Ok(Some(dir)) => Self::new(dir.clone()).safe_snapshot_path("guard-v1", "dat"),
            Err(reason) => Err(MutationError::SnapshotFailed(reason.clone())),
        }
    }

    pub fn backups_dir(&self) -> &Path {
        &self.backups_dir
    }
}

/// Validates that a snapshot identifier contains only safe filename characters
/// (`[A-Za-z0-9_-]`) so caller-supplied IDs (e.g., via MCP) can never traverse
/// outside the backups directory.
pub fn validate_snapshot_id(id: &str) -> Result<(), MutationError> {
    let upper = id.to_ascii_uppercase();
    if matches!(upper.as_str(), "CON" | "NUL" | "AUX" | "PRN")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.as_bytes()[3].is_ascii_digit())
        || id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(MutationError::SnapshotNotFound(format!(
            "非法快照 ID（仅允许字母、数字、连字符与下划线）: {id}"
        )));
    }
    Ok(())
}

impl FileSnapshotStore {
    fn safe_snapshot_path(&self, id: &str, ext: &str) -> Result<PathBuf, MutationError> {
        validate_snapshot_id(id)?;
        let candidate = self.backups_dir.join(format!("{id}.{ext}"));
        reject_links(&candidate).map_err(|e| MutationError::SnapshotFailed(e.to_string()))?;
        if self.backups_dir.exists() && candidate.exists() {
            let base = std::fs::canonicalize(&self.backups_dir)
                .map_err(|e| MutationError::SnapshotFailed(format!("校验备份目录失败: {e}")))?;
            let resolved = std::fs::canonicalize(&candidate)
                .map_err(|_| MutationError::SnapshotNotFound(id.to_string()))?;
            if !resolved.starts_with(&base) {
                return Err(MutationError::SnapshotNotFound(format!(
                    "拒绝访问备份目录之外的快照路径: {id}"
                )));
            }
        }
        Ok(candidate)
    }
}

// The JSON stays readable. The seal binds its semantic contents to the Windows
// account. This cannot distinguish malicious code running as the same account.
#[cfg(windows)]
#[derive(serde::Serialize, serde::Deserialize)]
struct SignedRecord {
    #[serde(flatten)]
    record: SnapshotRecord,
    seal: Vec<u8>,
}

#[cfg(windows)]
fn record_digest(rec: &SnapshotRecord) -> Result<[u8; 32], MutationError> {
    digest(rec)
}

#[cfg(windows)]
pub(crate) fn digest<T: Serialize>(rec: &T) -> Result<[u8; 32], MutationError> {
    let raw = serde_json::to_vec(rec).map_err(|e| MutationError::SnapshotFailed(e.to_string()))?;
    digest_bytes(&raw)
}

/// SHA-256 of exact file bytes for the local updater.
#[cfg(windows)]
pub fn digest_bytes(raw: &[u8]) -> Result<[u8; 32], MutationError> {
    use windows_sys::Win32::Security::Cryptography::{
        CryptHashCertificate2, BCRYPT_SHA256_ALGORITHM,
    };
    let mut digest = [0u8; 32];
    let mut len = 32;
    let count = raw
        .len()
        .try_into()
        .map_err(|_| MutationError::SnapshotFailed("Snapshot too large".into()))?;
    // SAFETY: both buffers remain valid for the lengths passed to CNG.
    if unsafe {
        CryptHashCertificate2(
            BCRYPT_SHA256_ALGORITHM,
            0,
            std::ptr::null(),
            raw.as_ptr(),
            count,
            digest.as_mut_ptr(),
            &mut len,
        )
    } == 0
        || len != 32
    {
        return Err(MutationError::SnapshotFailed("Digest failed".into()));
    }
    Ok(digest)
}

#[cfg(windows)]
fn protect_bytes(bytes: &mut [u8], seal: bool) -> Result<Vec<u8>, MutationError> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};
    let error = || MutationError::SnapshotFailed("Windows snapshot integrity check failed".into());
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into().map_err(|_| error())?,
        pbData: bytes.as_mut_ptr(),
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // SAFETY: DPAPI retains no pointers. Successful output belongs to LocalFree.
    unsafe {
        let ok = if seal {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 || out.pbData.is_null() {
            return Err(error());
        }
        let result = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        Ok(result)
    }
}

fn encode_record(record: &SnapshotRecord) -> Result<Vec<u8>, MutationError> {
    #[cfg(windows)]
    let record = SignedRecord {
        seal: protect_bytes(&mut record_digest(record)?, true)?,
        record: record.clone(),
    };
    serde_json::to_vec_pretty(&record).map_err(|e| MutationError::SnapshotFailed(e.to_string()))
}

pub(crate) fn decode_record(content: &str) -> Result<SnapshotRecord, MutationError> {
    #[cfg(windows)]
    {
        let mut signed: SignedRecord = serde_json::from_str(content)
            .map_err(|e| MutationError::SnapshotFailed(e.to_string()))?;
        if signed.seal.len() > 4096
            || protect_bytes(&mut signed.seal, false)? != record_digest(&signed.record)?
        {
            return Err(MutationError::SnapshotFailed("Snapshot changed".into()));
        }
        Ok(signed.record)
    }
    #[cfg(not(windows))]
    serde_json::from_str(content).map_err(|e| MutationError::SnapshotFailed(e.to_string()))
}

impl SnapshotStore for FileSnapshotStore {
    fn upgrade_status(&self) -> Result<crate::upgrade::Readiness, MutationError> {
        let n = crate::upgrade::verify_pairs(self)?;
        // The bounded pass has already checked every journal, including those without a pointer.
        if self
            .safe_snapshot_path("pending-batch", "dat")?
            .try_exists()
            .map_err(|e| MutationError::SnapshotFailed(e.to_string()))?
        {
            self.check_pending(None)?;
        }
        let b = self.guard_book()?;
        let _ = self.history()?;
        Ok(crate::upgrade::Readiness::new(
            &b,
            n,
            self.guard_dir.as_ref().is_ok_and(|x| x.is_some()) || self.outdated,
        ))
    }
    // Every transaction registers the ID before the signed snapshot enters an
    // in-progress stage. A stale pointer to a completed record is harmless.
    fn track_pending(&mut self, id: &str) -> Result<(), MutationError> {
        validate_snapshot_id(id)?;
        self.check_pending(Some(id))?;
        let p = self.safe_snapshot_path("pending-batch", "dat")?;
        let bytes = id.as_bytes().to_vec();
        #[cfg(windows)]
        let bytes = protect_bytes(&mut bytes.to_vec(), true)?;
        atomic_write(&p, &bytes, true).map_err(|e| MutationError::SnapshotFailed(e.to_string()))
    }
    fn check_pending(&self, except: Option<&str>) -> Result<(), MutationError> {
        let p = self.safe_snapshot_path("pending-batch", "dat")?;
        let fail = |e: std::io::Error| MutationError::SnapshotFailed(e.to_string());
        if !p.try_exists().map_err(fail)? {
            if let Some(r) = self
                .list()?
                .iter()
                .find(|r| r.pending() && Some(r.id.as_str()) != except)
            {
                return Err(MutationError::RegistryError(format!(
                    "请先从历史恢复未完成批次 / Recover pending batch first: {}",
                    r.id
                )));
            }
            return Ok(());
        }
        if p.metadata().map_err(fail)?.len() > 4096 {
            return Err(MutationError::SnapshotFailed(
                "Invalid recovery index".into(),
            ));
        }
        let bytes = std::fs::read(p).map_err(fail)?;
        #[cfg(windows)]
        let bytes = protect_bytes(&mut bytes.to_vec(), false)?;
        let id = std::str::from_utf8(&bytes)
            .map_err(|e| MutationError::SnapshotFailed(e.to_string()))?;
        if id != "idle" && Some(id) != except && self.load(id)?.pending() {
            return Err(MutationError::RegistryError(format!(
                "请先从历史恢复未完成批次 / Recover pending batch first: {id}"
            )));
        }
        Ok(())
    }
    fn ensure_guard_writable(&self) -> Result<(), MutationError> {
        if self.outdated {
            return Err(MutationError::SnapshotFailed(
                "登录守护需升级 / Sign-in guard update required".into(),
            ));
        }
        self.book_path().map(|_| ())
    }
    fn history(&self) -> Result<History, MutationError> {
        let p = self.safe_snapshot_path("management-v1", "dat")?;
        let fail = |e: std::io::Error| MutationError::SnapshotFailed(e.to_string());
        if !p.try_exists().map_err(fail)? {
            return Ok(History::default());
        }
        if p.metadata().map_err(fail)?.len() > 16 * 1024 * 1024 {
            return Err(MutationError::SnapshotFailed("History too large".into()));
        }
        let raw = std::fs::read(p).map_err(fail)?;
        #[cfg(windows)]
        let raw = protect_bytes(&mut raw.to_vec(), false)?;
        serde_json::from_slice(&raw).map_err(|e| MutationError::SnapshotFailed(e.to_string()))
    }
    fn save_history(&mut self, h: &History) -> Result<(), MutationError> {
        let p = self.safe_snapshot_path("management-v1", "dat")?;
        let fail = |e: std::io::Error| MutationError::SnapshotFailed(e.to_string());
        std::fs::create_dir_all(&self.backups_dir).map_err(fail)?;
        let raw =
            serde_json::to_vec(h).map_err(|e| MutationError::SnapshotFailed(e.to_string()))?;
        #[cfg(windows)]
        let raw = protect_bytes(&mut raw.to_vec(), true)?;
        if raw.len() > 16 * 1024 * 1024 {
            return Err(MutationError::SnapshotFailed("History too large".into()));
        }
        atomic_write(&p, &raw, true).map_err(fail)
    }
    fn guard_book(&self) -> Result<GuardBook, MutationError> {
        let path = self.book_path()?;
        let fail = |e: std::io::Error| MutationError::SnapshotFailed(e.to_string());
        if !path.try_exists().map_err(fail)? {
            return Ok(GuardBook::default());
        }
        if path.metadata().map_err(fail)?.len() > 4 * 1024 * 1024 {
            return Err(MutationError::SnapshotFailed("Guard file too large".into()));
        }
        let raw = std::fs::read(&path).map_err(fail)?;
        #[cfg(windows)]
        let raw = protect_bytes(&mut raw.to_vec(), false)?;
        serde_json::from_slice(&raw)
            .map_err(|e| MutationError::SnapshotFailed(format!("Guard: {e}")))
    }

    fn save_guards(&mut self, book: &GuardBook) -> Result<(), MutationError> {
        if self.outdated {
            return Err(MutationError::SnapshotFailed("请运行新版绿色版同步登录守护 / Run the new portable app to update the sign-in guard".into()));
        }
        let path = self.book_path()?;
        let fail = |e: std::io::Error| MutationError::SnapshotFailed(e.to_string());
        std::fs::create_dir_all(&self.backups_dir).map_err(fail)?;
        let bytes =
            serde_json::to_vec(book).map_err(|e| MutationError::SnapshotFailed(e.to_string()))?;
        #[cfg(windows)]
        let bytes = protect_bytes(&mut bytes.to_vec(), true)?;
        if bytes.len() > 4 * 1024 * 1024 {
            return Err(MutationError::SnapshotFailed("Guard file too large".into()));
        }
        atomic_write(&path, &bytes, true).map_err(fail)
    }
    fn save(&mut self, record: &mut SnapshotRecord) -> Result<(), MutationError> {
        validate_snapshot_id(&record.id)?;
        reject_links(&self.backups_dir)
            .map_err(|e| MutationError::SnapshotFailed(e.to_string()))?;
        std::fs::create_dir_all(&self.backups_dir)
            .map_err(|e| MutationError::SnapshotFailed(format!("无法创建备份目录: {e}")))?;

        let reg_file_name = format!("{}.reg", record.id);
        let reg_path = self.safe_snapshot_path(&record.id, "reg")?;
        let reg_script = render_revert_reg_script(&record.action, &record.operations);
        // Write UTF-16LE with BOM so Windows Registry Editor handles Chinese characters natively.
        let mut utf16_bytes = Vec::with_capacity(2 + reg_script.len() * 2);
        utf16_bytes.extend_from_slice(&[0xFF, 0xFE]);
        for unit in reg_script.encode_utf16() {
            utf16_bytes.extend_from_slice(&unit.to_le_bytes());
        }
        atomic_write(&reg_path, &utf16_bytes, false)
            .map_err(|e| MutationError::SnapshotFailed(format!("写入 .reg 备份失败: {e}")))?;

        record.reg_backup_file = Some(reg_file_name);
        let json_path = self.safe_snapshot_path(&record.id, "json")?;
        let json = encode_record(record)?;
        atomic_write(&json_path, &json, false)
            .map_err(|e| MutationError::SnapshotFailed(format!("写入快照 JSON 失败: {e}")))?;

        Ok(())
    }

    fn list(&self) -> Result<Vec<SnapshotRecord>, MutationError> {
        reject_links(&self.backups_dir)
            .map_err(|e| MutationError::SnapshotFailed(e.to_string()))?;
        if !self
            .backups_dir
            .try_exists()
            .map_err(|e| MutationError::SnapshotFailed(e.to_string()))?
        {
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
            if let Some(id) = path.file_stem().and_then(|n| n.to_str()) {
                if let Ok(rec) = self.load(id) {
                    records.push(rec)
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
        let json_path = self.safe_snapshot_path(id, "json")?;
        let content = std::fs::read_to_string(&json_path)
            .map_err(|_| MutationError::SnapshotNotFound(id.to_string()))?;
        decode_record(&content).and_then(|r| {
            if r.id == id {
                Ok(r)
            } else {
                Err(MutationError::SnapshotFailed("ID mismatch".into()))
            }
        })
    }

    fn update(&mut self, rec: SnapshotRecord) -> Result<(), MutationError> {
        let path = self.safe_snapshot_path(&rec.id, "json")?;
        atomic_write(&path, &encode_record(&rec)?, true)
            .map_err(|e| MutationError::SnapshotFailed(e.to_string()))?;
        if rec.batch.is_some() && !rec.pending() {
            // No outstanding mutation. A crash before clearing is safe because
            // check_pending verifies the final state of the signed record.
            let _ = self.track_pending("idle");
        }
        Ok(())
    }
}

/// In-memory snapshot store for fast deterministic unit tests.
#[derive(Debug, Default, Clone)]
pub struct MemorySnapshotStore {
    pub history: History,
    pub guard: GuardBook,
    pub records: Vec<SnapshotRecord>,
    pub reg_scripts: Vec<(String, String)>,
    pub fail_on_save: bool,
    pub fail_rules: bool,
    pub fail_final_mark: bool,
}

impl MemorySnapshotStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl SnapshotStore for MemorySnapshotStore {
    fn history(&self) -> Result<History, MutationError> {
        Ok(self.history.clone())
    }
    fn save_history(&mut self, h: &History) -> Result<(), MutationError> {
        self.history = h.clone();
        Ok(())
    }
    fn guard_book(&self) -> Result<GuardBook, MutationError> {
        Ok(self.guard.clone())
    }
    fn save_guards(&mut self, book: &GuardBook) -> Result<(), MutationError> {
        if self.fail_rules {
            return Err(MutationError::SnapshotFailed(
                "simulated guard save failure".into(),
            ));
        }
        self.guard = book.clone();
        Ok(())
    }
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

    fn update(&mut self, rec: SnapshotRecord) -> Result<(), MutationError> {
        if self.fail_final_mark && rec.rolled_back {
            return Err(MutationError::SnapshotFailed(
                "simulated mark failure".into(),
            ));
        }
        let pos = self
            .records
            .iter()
            .position(|r| r.id == rec.id)
            .ok_or_else(|| MutationError::SnapshotNotFound(rec.id.clone()))?;
        self.records[pos] = rec;
        Ok(())
    }
}

pub fn atomic_write(path: &Path, data: &[u8], replace: bool) -> std::io::Result<()> {
    use std::io::Write;
    reject_links(path)?;
    let tmp = path.with_extension(format!("{}.tmp", new_snapshot_id().0));
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp)?;
    file.write_all(data)?;
    file.sync_all()?;
    drop(file);
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn MoveFileExW(src: *const u16, dst: *const u16, flags: u32) -> i32;
        }
        let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
        let (src, dst) = (wide(&tmp), wide(path));
        // SAFETY: both buffers are valid for the call, NUL terminated.
        if unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), 8 | u32::from(replace)) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    if replace {
        std::fs::rename(tmp, path)
    } else {
        std::fs::hard_link(&tmp, path)?;
        std::fs::remove_file(tmp)
    }
}
pub fn reject_links(path: &Path) -> std::io::Result<()> {
    for part in path.ancestors().filter(|p| !p.as_os_str().is_empty()) {
        match std::fs::symlink_metadata(part) {
            Ok(m) => {
                #[cfg(windows)]
                let linked = {
                    use std::os::windows::fs::MetadataExt;
                    m.file_attributes() & 0x400 != 0
                };
                #[cfg(not(windows))]
                let linked = m.is_symlink();
                if linked {
                    return Err(std::io::Error::other("unsafe reparse point"));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(windows)]
pub fn local_offset(secs: u64) -> i64 {
    #[link(name = "kernel32")]
    extern "system" {
        fn FileTimeToSystemTime(file: *const u64, time: *mut [u16; 8]) -> i32;
        fn SystemTimeToTzSpecificLocalTime(
            zone: *const std::ffi::c_void,
            time: *const [u16; 8],
            local: *mut [u16; 8],
        ) -> i32;
        fn SystemTimeToFileTime(time: *const [u16; 8], file: *mut u64) -> i32;
    }
    let utc = secs.saturating_add(11644473600).saturating_mul(10000000);
    let (mut t, mut l, mut local) = ([0; 8], [0; 8], 0u64);
    // SAFETY: FILETIME is two DWORDs and SYSTEMTIME is eight WORDs.
    unsafe {
        if FileTimeToSystemTime(&utc, &mut t) != 0
            && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &t, &mut l) != 0
            && SystemTimeToFileTime(&l, &mut local) != 0
        {
            return (local / 10000000) as i64 - (utc / 10000000) as i64;
        }
    }
    0
}
#[cfg(not(windows))]
pub fn local_offset(_: u64) -> i64 {
    0
}
