//! Local upgrade check. Never execute scripts, restore an old token, follow links or copy arbitrary paths.
use crate::{
    guard::GuardBook,
    snapshot::{atomic_write, reject_links},
    FileSnapshotStore, MutationError, SnapshotStore,
};
use serde::Serialize;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};
type Result<T> = std::result::Result<T, MutationError>;
fn error(e: impl ToString) -> MutationError {
    MutationError::SnapshotFailed(e.to_string())
}
#[derive(Serialize, Debug)]
pub struct Readiness {
    pub version: &'static str,
    pub rules: usize,
    pub snapshots: usize,
    pub sign_in: bool,
    pub passes: usize,
    pub ready: bool,
}
impl Readiness {
    pub(crate) fn new(b: &GuardBook, snapshots: usize, sign_in: bool) -> Self {
        let passes = b.rules.iter().filter(|r| r.until.is_some()).count();
        Self {
            version: env!("CARGO_PKG_VERSION"),
            rules: b.rules.len(),
            sign_in,
            passes,
            snapshots,
            ready: passes == 0 && validate_rules(b).is_ok(),
        }
    }
}
/// Read a single bounded, non-linked file without sharing it for changes.
pub fn read(path: &Path, max: u64) -> Result<Vec<u8>> {
    reject_links(path).map_err(error)?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        options
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ);
    }
    let f = options.open(path).map_err(error)?;
    let m = f.metadata().map_err(error)?;
    if !m.is_file() || m.len() > max {
        return Err(error("Invalid file or size"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        // SAFETY: the file owns this handle for the entire call. Output is used only on success.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) } == 0
            || info.nNumberOfLinks != 1
            || info.dwFileAttributes
                & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                != 0
        {
            return Err(error("Linked file"));
        }
    }
    let mut data = vec![];
    f.take(max.saturating_add(1))
        .read_to_end(&mut data)
        .map_err(error)?;
    if data.len() as u64 != m.len() {
        return Err(error("File changed"));
    }
    Ok(data)
}
pub fn import_file(s: &FileSnapshotStore) -> Result<crate::guard::transfer::Intent> {
    let p = s.backups_dir().join("guard-import.frcm");
    crate::guard::transfer::parse(&read(&p, 1024 * 1024)?)
}
pub fn export_file(s: &FileSnapshotStore, selection: &[String]) -> Result<String> {
    let raw = crate::guard::transfer::export(&s.guard_book()?, selection)?;
    let n = format!("rules-{}.frcm", crate::snapshot::new_snapshot_id().0);
    atomic_write(&s.backups_dir().join(&n), &raw, false).map_err(error)?;
    Ok(n)
}
pub(crate) fn verify_pairs(s: &FileSnapshotStore) -> Result<usize> {
    let dir = s.backups_dir();
    reject_links(dir).map_err(error)?;
    if !dir.try_exists().map_err(error)? {
        return Ok(0);
    }
    let mut count = 0;
    let mut reg = 0;
    let mut total = 0u64;
    for f in fs::read_dir(dir).map_err(error)? {
        let p = f.map_err(error)?.path();
        if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("reg")) {
            reg += 1;
            continue;
        }
        if !p
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("json"))
        {
            continue;
        }
        let id = p
            .file_stem()
            .and_then(|x| x.to_str())
            .ok_or_else(|| error("Invalid backup id"))?;
        crate::snapshot::validate_snapshot_id(id)?;
        let json = read(&p, 64 << 20)?;
        let r = crate::snapshot::decode_record(std::str::from_utf8(&json).map_err(error)?)?;
        if r.id != id || r.reg_backup_file.as_deref() != Some(format!("{id}.reg").as_str()) {
            return Err(error("Backup identity mismatch"));
        }
        if r.pending() {
            return Err(error("请先继续恢复 / Resume pending recovery first"));
        }
        let expected = crate::reg_export::render_revert_reg_script(&r.action, &r.operations);
        let data = read(&dir.join(format!("{id}.reg")), 64 << 20)?;
        total += json.len() as u64 + data.len() as u64;
        if total > 512 << 20 {
            return Err(error("备份超过 512 MiB / Backup exceeds 512 MiB"));
        }
        if !data.iter().copied().eq([255, 254]
            .into_iter()
            .chain(expected.encode_utf16().flat_map(u16::to_le_bytes)))
        {
            return Err(error(format!("备份不匹配 / Backup mismatch: {id}")));
        }
        count += 1;
    }
    if count != reg {
        return Err(error("存在孤立注册表备份 / Unpaired registry backup"));
    }
    Ok(count)
}
/// A unique, opt-in copy of application data. Write the completion receipt last.
pub fn prepare(s: &FileSnapshotStore) -> Result<PathBuf> {
    prepare_update(s)
}

/// Interactive updates use the active (possibly protected) rule book. A stale
/// portable rule file must never become authoritative during migration.
pub fn prepare_update(s: &FileSnapshotStore) -> Result<PathBuf> {
    let state = s.upgrade_status()?;
    if state.passes != 0 {
        return Err(error("请先结束临时放行 / End temporary passes first"));
    }
    validate_rules(&s.guard_book()?)?;
    copy(s, state)
}

/// v0.2 omits marks, temporary passes, watches and undo. The serde defaults
/// are deliberately empty: an upgrade never guesses a new target or policy.
pub fn validate_rules(book: &GuardBook) -> Result<()> {
    let mut ids = std::collections::BTreeSet::new();
    if book.rules.iter().any(|rule| {
        rule.id.trim().is_empty()
            || !ids.insert(rule.id.to_ascii_lowercase())
            || rule.until.is_some()
    }) {
        return Err(error(
            "规则重复、格式异常或存在临时放行 / Check duplicate rules and temporary passes",
        ));
    }
    Ok(())
}

fn copy(s: &FileSnapshotStore, state: Readiness) -> Result<PathBuf> {
    let book = s.guard_book()?;
    let source = s
        .backups_dir()
        .parent()
        .ok_or_else(|| error("Data directory"))?;
    let dest = source.join(format!("upgrade-{}", crate::snapshot::new_snapshot_id().0));
    reject_links(&dest).map_err(error)?;
    fs::create_dir(&dest).map_err(error)?;
    let mut total = 0u64;
    for sub in ["backups", "scripts"] {
        let input = source.join(sub);
        let out = dest.join(sub);
        reject_links(&input).map_err(error)?;
        fs::create_dir(&out).map_err(error)?;
        if !input.try_exists().map_err(error)? {
            continue;
        }
        for item in fs::read_dir(&input).map_err(error)? {
            let item = item.map_err(error)?;
            let p = item.path();
            let name = item
                .file_name()
                .into_string()
                .map_err(|_| error("Invalid name"))?;
            let allowed = if sub == "scripts" {
                crate::builtin_templates()
                    .iter()
                    .any(|t| t.script_file_name().as_ref() == Some(&name))
            } else {
                matches!(
                    name.as_str(),
                    "guard-v1.dat" | "pending-batch.dat" | "management-v1.dat"
                ) || (matches!(p.extension().and_then(|x| x.to_str()), Some("reg" | "json"))
                    && p.file_stem()
                        .and_then(|x| x.to_str())
                        .is_some_and(|x| crate::snapshot::validate_snapshot_id(x).is_ok()))
            };
            if !allowed || (state.sign_in && name == "guard-v1.dat") {
                continue;
            }
            let bytes = read(&p, 64 << 20)?;
            total += bytes.len() as u64;
            if total > 512 << 20 {
                return Err(error("备份超过 512 MiB / Backup exceeds 512 MiB"));
            }
            atomic_write(&out.join(name), &bytes, false).map_err(error)?;
        }
    }
    let config = source.join("config.json");
    if config.try_exists().map_err(error)? {
        let mut c: crate::AppConfig =
            serde_json::from_slice(&read(&config, 1024 * 1024)?).map_err(error)?;
        c.mcp_auth_token.clear();
        c.mcp_enabled = false;
        c.guard_tray = false;
        c.save(&dest).map_err(error)?;
    }
    let mut copied = FileSnapshotStore::new(dest.join("backups"));
    if state.sign_in {
        copied.save_guards(&book)?;
    }
    if copied.upgrade_status()?.snapshots != state.snapshots
        || copied.guard_book()? != book
        || s.guard_book()? != book
        || copied.history()? != s.history()?
    {
        return Err(error("Data changed"));
    }
    atomic_write(
        &dest.join("complete.json"),
        &serde_json::to_vec_pretty(&state).map_err(error)?,
        false,
    )
    .map_err(error)?;
    Ok(dest)
}
