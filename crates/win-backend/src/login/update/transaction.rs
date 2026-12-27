//! Write-ahead rollback record. Only a protected directory owned by the
//! current administrator account can supply the record and its saved bytes.
use super::*;
use frcm_core::snapshot::digest_bytes;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
enum Slot {
    Guard,
    Portable,
    Rules,
    Receipt,
    Runtime,
}

impl Slot {
    fn backup(self) -> &'static str {
        match self {
            Self::Guard => "guard.exe.bak",
            Self::Portable => "portable.exe.bak",
            Self::Rules => "rules.bak",
            Self::Receipt => "registration.bak",
            Self::Runtime => "active.bak",
        }
    }
    fn limit(self) -> u64 {
        match self {
            Self::Guard | Self::Portable => MAX_IMAGE,
            Self::Rules => 4 << 20,
            Self::Receipt => 256 << 10,
            Self::Runtime => 512,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    slot: Slot,
    before: [u8; 32],
    after: [u8; 32],
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Journal {
    pub id: String,
    pub main: PathBuf,
    pub installed: bool,
    pub resume: bool,
    pub image: [u8; 32],
    changes: Vec<Change>,
}

pub(super) struct Files {
    pub vault: PathBuf,
    pub guard: PathBuf,
}

pub(super) fn hash(bytes: &[u8]) -> io::Result<[u8; 32]> {
    digest_bytes(bytes).map_err(io::Error::other)
}

impl Files {
    pub fn pending(&self) -> PathBuf {
        self.vault.join("pending.json")
    }
    pub fn session(&self, j: &Journal) -> PathBuf {
        self.vault.join(&j.id)
    }
    pub fn load(&self) -> io::Result<Journal> {
        let record: Journal =
            serde_json::from_slice(&bytes(&self.pending(), 64 << 10)?).map_err(io::Error::other)?;
        if record.id.len() != 64
            || !record.id.bytes().all(|c| c.is_ascii_hexdigit())
            || !standard(&record.main)
            || !record.main.is_absolute()
            || record
                .main
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir))
            || (record.resume
                && !record.installed
                && !record.changes.iter().any(|c| c.slot == Slot::Runtime))
            || record.changes.is_empty()
        {
            return Err(invalid());
        }
        let mut seen = Vec::new();
        for change in &record.changes {
            if seen.contains(&change.slot)
                || change.before == change.after
                || (matches!(change.slot, Slot::Guard | Slot::Portable)
                    && change.after != record.image)
                || (!record.installed && matches!(change.slot, Slot::Guard | Slot::Receipt))
            {
                return Err(invalid());
            }
            seen.push(change.slot);
        }
        if !seen
            .iter()
            .any(|s| matches!(s, Slot::Guard | Slot::Portable))
        {
            return Err(invalid());
        }
        Ok(record)
    }
    pub fn mapped(&self, j: &Journal, exe: &Path) -> bool {
        j.changes.iter().any(|c| {
            matches!(c.slot, Slot::Guard | Slot::Portable)
                && self.path(j, c.slot).is_ok_and(|p| p == exe)
        })
    }
    pub fn prior_guard(&self, j: &Journal) -> [u8; 32] {
        j.changes
            .iter()
            .find(|c| c.slot == Slot::Guard)
            .map_or(j.image, |c| c.before)
    }
    pub fn prior_main(&self, j: &Journal) -> io::Result<[u8; 32]> {
        j.changes
            .iter()
            .find(|c| c.slot == Slot::Portable)
            .map(|c| c.before)
            .ok_or_else(invalid)
    }
    fn path(&self, j: &Journal, slot: Slot) -> io::Result<PathBuf> {
        Ok(match slot {
            Slot::Guard => self.guard.join(IMAGE),
            Slot::Portable => j.main.clone(),
            Slot::Rules if !j.installed => j.main.with_file_name("data").join("backups").join(BOOK),
            Slot::Rules => self.guard.join(BOOK),
            Slot::Receipt => self.guard.join(RECEIPT),
            Slot::Runtime => runtime::marker(self, &j.main)?,
        })
    }
    pub fn finish(&self, j: &Journal, ok: bool) -> io::Result<()> {
        let name = if ok {
            "committed.json"
        } else {
            "reverted.json"
        };
        let dest = self.session(j).join(name);
        if dest.try_exists()? {
            return Err(conflict());
        }
        fs::rename(self.pending(), dest)
    }
    pub fn verify(&self, j: &Journal) -> io::Result<()> {
        for c in &j.changes {
            if hash(&bytes(&self.path(j, c.slot)?, c.slot.limit())?)? != c.after {
                return Err(invalid());
            }
        }
        if hash(&bytes(&j.main, MAX_IMAGE)?)? != j.image {
            return Err(invalid());
        }
        if j.installed && hash(&bytes(&self.guard.join(IMAGE), MAX_IMAGE)?)? != j.image {
            return Err(invalid());
        }
        Ok(())
    }
    // Restore in reverse publication order. A retry accepts an already restored
    // file. Never overwrite an unrelated edit or trust an unverified backup.
    pub fn revert(&self, j: &Journal) -> io::Result<()> {
        let mut restore = vec![];
        for c in j.changes.iter().rev() {
            let dst = self.path(j, c.slot)?;
            let now = hash(&bytes(&dst, c.slot.limit())?)?;
            if now == c.before {
                continue;
            }
            let old = bytes(&self.session(j).join(c.slot.backup()), c.slot.limit())?;
            if now != c.after || hash(&old)? != c.before {
                return Err(conflict());
            }
            restore.push((c, dst, old));
        }
        for (c, dst, old) in restore {
            if hash(&bytes(&dst, c.slot.limit())?)? != c.after {
                return Err(conflict());
            }
            atomic_write(&dst, &old, true)?;
            if hash(&bytes(&dst, c.slot.limit())?)? != c.before {
                return Err(invalid());
            }
        }
        self.finish(j, false)
    }
}

pub(super) struct Plan<'a> {
    pub files: &'a Files,
    pub j: Journal,
    changes: Vec<Option<Vec<u8>>>,
}
impl<'a> Plan<'a> {
    pub fn new(files: &'a Files, main: &Path, installed: bool, source: &[u8]) -> io::Result<Self> {
        let id = crate::generate_secure_token_hex();
        if id.len() != 64 || !id.bytes().all(|x| x.is_ascii_hexdigit()) {
            return Err(invalid());
        }
        let j = Journal {
            id,
            main: main.to_owned(),
            installed,
            resume: false,
            image: hash(source)?,
            changes: vec![],
        };
        fs::create_dir(files.session(&j))?;
        Ok(Self {
            files,
            j,
            changes: vec![],
        })
    }
    fn stage(&mut self, slot: Slot, expected: &[u8], next: &[u8]) -> io::Result<()> {
        self.stage_observed(slot, expected, expected, next)
    }
    fn stage_observed(
        &mut self,
        slot: Slot,
        expected: &[u8],
        observed: &[u8],
        next: &[u8],
    ) -> io::Result<()> {
        let path = self.files.path(&self.j, slot)?;
        if bytes(&path, slot.limit())? != observed || next.len() as u64 > slot.limit() {
            return Err(conflict());
        }
        let backup = self.files.session(&self.j).join(slot.backup());
        atomic_write(&backup, expected, false)?;
        if bytes(&backup, slot.limit())? != expected {
            return Err(invalid());
        }
        if expected != next {
            self.j.changes.push(Change {
                slot,
                before: hash(expected)?,
                after: hash(next)?,
            });
            self.changes.push((observed != next).then(|| next.to_vec()));
        }
        Ok(())
    }
    pub fn images(
        &mut self,
        old_main: &[u8],
        old_guard: Option<&[u8]>,
        image: &[u8],
    ) -> io::Result<()> {
        // Install the recovery-aware guard first; restore it last.
        if let Some(guard) = old_guard {
            self.stage(Slot::Guard, guard, image)?
        }
        self.stage(Slot::Portable, old_main, image)
    }
    // The user already extracted the new executable. Journal the protected
    // previous bytes even though publication only needs to verify the target.
    pub fn overlay(&mut self, old: &[u8], guard: Option<&[u8]>, image: &[u8]) -> io::Result<()> {
        if old == image {
            return Err(invalid());
        }
        if let Some(g) = guard {
            self.stage(Slot::Guard, g, image)?;
        }
        self.stage_observed(Slot::Portable, old, image, image)
    }
    pub fn runtime(&mut self, prior: Option<runtime::Build>, image: &[u8]) -> io::Result<()> {
        let next = runtime::prepare(self.files, &self.j.main, image)?;
        let before = serde_json::to_vec(&prior).map_err(io::Error::other)?;
        self.stage(Slot::Runtime, &before, &next.encode()?)
    }
    pub fn rules(&mut self, old: &[u8], new: &[u8]) -> io::Result<()> {
        self.stage(Slot::Rules, old, new)
    }
    pub fn receipt(&mut self, old: &[u8], new: &[u8]) -> io::Result<()> {
        self.stage(Slot::Receipt, old, new)
    }
    pub fn publish(&self, mut checkpoint: impl FnMut(usize) -> io::Result<()>) -> io::Result<()> {
        let raw = serde_json::to_vec(&self.j).map_err(io::Error::other)?;
        atomic_write(&self.files.pending(), &raw, false)?;
        if bytes(&self.files.pending(), 64 << 10)? != raw {
            return Err(invalid());
        }
        checkpoint(0)?;
        for (i, (c, new)) in self.j.changes.iter().zip(&self.changes).enumerate() {
            let dst = self.files.path(&self.j, c.slot)?;
            if let Some(new) = new {
                if hash(&bytes(&dst, c.slot.limit())?)? != c.before {
                    return Err(conflict());
                }
                atomic_write(&dst, new, true)?;
            }
            if hash(&bytes(&dst, c.slot.limit())?)? != c.after {
                return Err(invalid());
            }
            checkpoint(i + 1)?;
        }
        self.files.verify(&self.j)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn layout() -> (Files, PathBuf) {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("target")
            .join(frcm_core::snapshot::new_snapshot_id().0);
        let files = Files {
            guard: dir.join("installed"),
            vault: dir.join("vault"),
        };
        fs::create_dir_all(&files.guard).unwrap();
        fs::create_dir(&files.vault).unwrap();
        let main = dir.join(MAIN);
        for (path, value) in [
            (main.clone(), "portable"),
            (files.guard.join(IMAGE), "guard"),
            (files.guard.join(BOOK), "rules"),
            (files.guard.join(RECEIPT), "receipt"),
        ] {
            fs::write(path, value).unwrap();
        }
        (files, main)
    }
    fn staged<'a>(files: &'a Files, main: &Path) -> Plan<'a> {
        let mut plan = Plan::new(files, main, true, b"new").unwrap();
        plan.images(b"portable", Some(b"guard"), b"new").unwrap();
        plan.rules(b"rules", b"migrated").unwrap();
        plan.receipt(b"receipt", b"current").unwrap();
        plan
    }
    fn overlaid(f: &Files, main: &Path) -> runtime::Build {
        let first = runtime::prepare(f, main, b"portable").unwrap();
        let exe = runtime::verified(f, main, first).unwrap();
        runtime::accept_first(f, main, &exe).unwrap();
        fs::write(main, b"new").unwrap();
        first
    }

    #[test]
    fn overlaid_both_programs_and_runtime_revert_even_before_first_write() {
        for n in 0..=5 {
            let (f, main) = layout();
            let first = overlaid(&f, &main);
            let mut p = Plan::new(&f, &main, true, b"new").unwrap();
            p.overlay(b"portable", Some(b"guard"), b"new").unwrap();
            p.runtime(Some(first), b"new").unwrap();
            p.rules(b"rules", b"converted").unwrap();
            p.receipt(b"receipt", b"changed").unwrap();
            assert!(p
                .publish(|i| if i == n { Err(invalid()) } else { Ok(()) })
                .is_err());
            let j = f.load().unwrap();
            assert_eq!(f.prior_main(&j).unwrap(), first.digest);
            f.revert(&j).unwrap();
            assert_eq!(fs::read(&main).unwrap(), b"portable");
            assert_eq!(runtime::active(&f, &main).unwrap(), Some(first));
            assert_eq!(fs::read(f.guard.join(IMAGE)).unwrap(), b"guard");
            assert_eq!(fs::read(f.guard.join(BOOK)).unwrap(), b"rules");
            assert_eq!(fs::read(f.guard.join(RECEIPT)).unwrap(), b"receipt");
        }
    }

    #[test]
    fn tray_only_overlay_rollback_keeps_active_image_and_refuses_another_download() {
        let (f, main) = layout();
        let prior = overlaid(&f, &main);
        let mut plan = Plan::new(&f, &main, false, b"new").unwrap();
        plan.j.resume = true;
        plan.overlay(b"portable", None, b"new").unwrap();
        plan.runtime(Some(prior), b"new").unwrap();
        plan.publish(|_| Ok(())).unwrap();
        let j = f.load().unwrap();
        assert!(j.resume && !j.installed);
        assert!(runtime::current(&f, &main, j.image).is_ok());
        fs::write(&main, b"third").unwrap();
        assert!(f.revert(&j).is_err());
        assert_eq!(fs::read(&main).unwrap(), b"third");
        assert!(f.pending().exists());
        fs::write(&main, b"new").unwrap();
        f.revert(&j).unwrap();
        assert!(runtime::current(&f, &main, prior.digest).is_ok());
        assert_eq!(fs::read(&main).unwrap(), b"portable");
    }

    #[test]
    fn first_transition_and_second_overlay_commit_keep_only_two_live_slots() {
        let (f, main) = layout();
        let mut p = Plan::new(&f, &main, false, b"one").unwrap();
        p.images(b"portable", None, b"one").unwrap();
        p.runtime(None, b"one").unwrap();
        p.publish(|_| Ok(())).unwrap();
        f.finish(&p.j, true).unwrap();
        let first = runtime::current(&f, &main, p.j.image).unwrap();
        for data in [b"two", b"tri"] {
            let old = fs::read(&main).unwrap();
            fs::write(&main, data).unwrap();
            let mut p = Plan::new(&f, &main, false, data).unwrap();
            p.overlay(&old, None, data).unwrap();
            p.runtime(runtime::active(&f, &main).unwrap(), data)
                .unwrap();
            p.publish(|_| Ok(())).unwrap();
            f.finish(&p.j, true).unwrap();
            assert_eq!(
                runtime::current(&f, &main, p.j.image).unwrap() == first,
                data == b"tri"
            );
        }
        assert_eq!(fs::read(first).unwrap(), b"tri");
        assert_eq!(fs::read(f.guard.join(IMAGE)).unwrap(), b"guard");
    }
    #[test]
    fn all_interruption_points_reopen_journal_and_restore_original_bytes() {
        for fail in 0..=4 {
            let (f, main) = layout();
            let p = staged(&f, &main);
            assert!(p
                .publish(|n| if n == fail { Err(invalid()) } else { Ok(()) })
                .is_err());
            drop(p);
            let j = f.load().unwrap();
            f.revert(&j).unwrap();
            assert_eq!(fs::read(main).unwrap(), b"portable");
            assert_eq!(fs::read(f.guard.join(IMAGE)).unwrap(), b"guard");
            assert_eq!(fs::read(f.guard.join(BOOK)).unwrap(), b"rules");
            assert_eq!(fs::read(f.guard.join(RECEIPT)).unwrap(), b"receipt");
            assert!(!f.pending().exists());
            assert!(f.session(&j).join("reverted.json").exists());
        }
    }
    #[test]
    fn launch_failure_reverts_even_with_an_already_restored_file() {
        let (f, main) = layout();
        let p = staged(&f, &main);
        p.publish(|_| Ok(())).unwrap();
        assert_eq!(fs::read(&main).unwrap(), b"new");
        fs::write(f.guard.join(RECEIPT), b"receipt").unwrap();
        f.revert(&p.j).unwrap();
        assert_eq!(fs::read(&main).unwrap(), b"portable");
    }
    #[test]
    fn independent_edits_and_corrupt_recovery_files_keep_pending_record() {
        let (f, main) = layout();
        let p = staged(&f, &main);
        p.publish(|_| Ok(())).unwrap();
        fs::write(&main, b"unrelated").unwrap();
        assert!(f.revert(&p.j).is_err());
        assert_eq!(fs::read(&main).unwrap(), b"unrelated");
        fs::write(&main, b"new").unwrap();
        fs::write(f.session(&p.j).join("rules.bak"), b"corrupt").unwrap();
        assert!(f.revert(&p.j).is_err());
        assert!(f.pending().exists());
        assert_eq!(fs::read(f.guard.join(RECEIPT)).unwrap(), b"current");
    }
    #[test]
    fn no_login_updates_only_main_and_optional_portable_book() {
        let (f, main) = layout();
        let p = main.with_file_name("data").join("backups");
        fs::create_dir_all(&p).unwrap();
        fs::write(p.join(BOOK), b"local").unwrap();
        let mut plan = Plan::new(&f, &main, false, b"new").unwrap();
        plan.images(b"portable", None, b"new").unwrap();
        plan.rules(b"local", b"migrated").unwrap();
        plan.publish(|_| Ok(())).unwrap();
        let j = f.load().unwrap();
        f.finish(&j, true).unwrap();
        assert_eq!(fs::read(p.join(BOOK)).unwrap(), b"migrated");
        assert_eq!(fs::read(f.guard.join(BOOK)).unwrap(), b"rules");
        assert_eq!(fs::read(f.guard.join(IMAGE)).unwrap(), b"guard");
        assert!(!f.pending().exists());
    }
    #[test]
    fn only_images_in_the_transaction_can_require_a_recovery_helper() {
        let (f, main) = layout();
        let p = staged(&f, &main);
        assert_eq!(f.prior_guard(&p.j), hash(b"guard").unwrap());
        assert!(f.mapped(&p.j, &main));
        assert!(f.mapped(&p.j, &f.guard.join(IMAGE)));
        assert!(!f.mapped(&p.j, &f.guard.join(BOOK)));
        assert!(!f.mapped(&p.j, &main.with_file_name(SIDE)));
    }
    #[test]
    fn same_version_keeps_rule_bytes_and_receipt_out_of_the_write_set() {
        let (f, main) = layout();
        let mut p = Plan::new(&f, &main, true, b"new").unwrap();
        p.images(b"portable", Some(b"guard"), b"new").unwrap();
        p.rules(b"rules", b"rules").unwrap();
        p.receipt(b"receipt", b"receipt").unwrap();
        p.publish(|_| Ok(())).unwrap();
        assert_eq!(f.load().unwrap().changes.len(), 2);
        assert_eq!(
            fs::read(f.session(&p.j).join("rules.bak")).unwrap(),
            b"rules"
        );
        f.revert(&p.j).unwrap();
        assert_eq!(fs::read(f.guard.join(BOOK)).unwrap(), b"rules");
    }
    #[test]
    fn refuses_changed_sources_before_publication_and_inconsistent_records() {
        let (f, main) = layout();
        let mut p = Plan::new(&f, &main, true, b"new").unwrap();
        assert!(p.images(b"old", Some(b"wrong"), b"new").is_err());
        assert!(!f.pending().exists());
        let mut p = staged(&f, &main);
        p.j.installed = false;
        fs::write(f.pending(), serde_json::to_vec(&p.j).unwrap()).unwrap();
        assert!(f.load().is_err());
        p.j.installed = true;
        p.j.image = [0; 32];
        fs::write(f.pending(), serde_json::to_vec(&p.j).unwrap()).unwrap();
        assert!(f.load().is_err());
    }
    #[test]
    fn malformed_journal_cannot_select_backup_or_other_paths() {
        let (f, main) = layout();
        let mut plan = staged(&f, &main);
        plan.j.id = r"..\other".into();
        fs::write(f.pending(), serde_json::to_vec(&plan.j).unwrap()).unwrap();
        assert!(f.load().is_err());
        plan.j.id = "0".repeat(64);
        plan.j.main = main.with_file_name("unrelated.exe");
        fs::write(f.pending(), serde_json::to_vec(&plan.j).unwrap()).unwrap();
        assert!(f.load().is_err());
    }
}
