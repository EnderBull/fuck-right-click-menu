//! The portable EXE is a short-lived, elevated launcher. Two fixed slots
//! per original path let a candidate run without mapping the extracted file
//! or overwriting the last accepted build. Only the protected marker chooses
//! the active slot. Neither command-line paths nor portable data choose code.
use super::*;

pub(super) const RUN: &str = "--frcm-runtime";
pub(super) const RESTORE: &str = "--frcm-restored-tray";
const PROFILE: &str = "portable.path";
const ACTIVE: &str = "active.json";
const LIMIT: u64 = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Bank {
    A,
    B,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Build {
    bank: Bank,
    pub digest: [u8; 32],
}

impl Build {
    fn select(previous: Option<Self>, digest: [u8; 32]) -> Self {
        let bank = match previous {
            Some(old) if old.digest == digest => return old,
            Some(old) if old.bank == Bank::A => Bank::B,
            _ => Bank::A,
        };
        Self { bank, digest }
    }
    fn path(self, root: &Path) -> PathBuf {
        root.join(match self.bank {
            Bank::A => "FrcmRuntimeA.exe",
            Bank::B => "FrcmRuntimeB.exe",
        })
    }
    pub fn encode(self) -> io::Result<Vec<u8>> {
        serde_json::to_vec(&self).map_err(io::Error::other)
    }
}

fn root(files: &Files, main: &Path) -> io::Result<PathBuf> {
    use std::fmt::Write;
    if !standard(main)
        || !main.is_absolute()
        || main.starts_with(&files.vault)
        || main.starts_with(&files.guard)
    {
        return Err(invalid());
    }
    let mut name = String::from("run-");
    for byte in hash(
        main.to_str()
            .ok_or_else(invalid)?
            .to_ascii_lowercase()
            .as_bytes(),
    )? {
        write!(name, "{byte:02x}").map_err(io::Error::other)?;
    }
    Ok(files.vault.join(name))
}

pub(super) fn marker(files: &Files, main: &Path) -> io::Result<PathBuf> {
    Ok(root(files, main)?.join(ACTIVE))
}

fn profile(files: &Files, dir: &Path) -> io::Result<PathBuf> {
    let main = PathBuf::from(
        String::from_utf8(bytes(&dir.join(PROFILE), 128 << 10)?).map_err(io::Error::other)?,
    );
    if root(files, &main)? != dir {
        return Err(invalid());
    }
    security::local(&main)?;
    Ok(main)
}

pub(super) fn active(files: &Files, main: &Path) -> io::Result<Option<Build>> {
    let dir = root(files, main)?;
    if !dir.try_exists()? {
        return Ok(None);
    }
    if profile(files, &dir)? != main {
        return Err(conflict());
    }
    serde_json::from_slice(&bytes(&dir.join(ACTIVE), LIMIT)?).map_err(io::Error::other)
}

pub(super) fn verified(files: &Files, main: &Path, build: Build) -> io::Result<PathBuf> {
    let exe = build.path(&root(files, main)?);
    if hash(&bytes(&exe, MAX_IMAGE)?)? != build.digest {
        return Err(conflict());
    }
    Ok(exe)
}

pub(super) fn current(files: &Files, main: &Path, digest: [u8; 32]) -> io::Result<PathBuf> {
    let build = active(files, main)?
        .filter(|b| b.digest == digest)
        .ok_or_else(invalid)?;
    verified(files, main, build)
}

/// Called with the coordinator held. Never repair or replace the active
/// image from a file that might already have been overwritten.
pub(super) fn prepare(files: &Files, main: &Path, image: &[u8]) -> io::Result<Build> {
    let dir = root(files, main)?;
    if !dir.try_exists()? {
        fs::create_dir(&dir)?;
    }
    let path = dir.join(PROFILE);
    let marker = dir.join(ACTIVE);
    if !marker.try_exists()?
        && (dir.join("FrcmRuntimeA.exe").try_exists()?
            || dir.join("FrcmRuntimeB.exe").try_exists()?)
    {
        // A lost receipt must not reset the identity of a previous build.
        return Err(conflict());
    }
    if !path.try_exists()? && !marker.try_exists()? {
        atomic_write(&path, main.to_str().ok_or_else(invalid)?.as_bytes(), false)?;
    }
    if profile(files, &dir)? != main {
        return Err(conflict());
    }
    if !marker.try_exists()? {
        atomic_write(&marker, b"null", false)?;
    }
    let prior = active(files, main)?;
    let next = Build::select(prior, hash(image)?);
    if let Some(b) = prior {
        verified(files, main, b)?;
        if b == next {
            return Ok(b);
        }
    }
    let exe = next.path(&dir);
    if !exe.try_exists()? || bytes(&exe, MAX_IMAGE)? != image {
        atomic_write(&exe, image, true)?;
    }
    verified(files, main, next)?;
    Ok(next)
}

pub(super) fn launch(files: &Files, main: &Path) -> io::Result<()> {
    let _dirs = pin_dirs(main)?;
    let _source = lock_image(main)?;
    let image = bytes(main, MAX_IMAGE)?;
    if !files.vault.try_exists()? {
        security::create(&files.vault)?;
    }
    let _owner = coordinator(files)?;
    if files.pending().try_exists()? {
        return Err(conflict());
    }
    let build = prepare(files, main, &image)?;
    spawn(files, main, build, RUN)
}

fn spawn(files: &Files, main: &Path, build: Build, mode: &str) -> io::Result<()> {
    let dir = root(files, main)?;
    let _lock = lock_image(&build.path(&dir))?;
    let exe = verified(files, main, build)?;
    Command::new(exe).arg(mode).current_dir(dir).spawn()?;
    Ok(())
}

pub(super) fn resume(files: &Files, main: &Path, digest: [u8; 32]) -> io::Result<()> {
    let prior = active(files, main)?
        .filter(|b| b.digest == digest)
        .ok_or_else(invalid)?;
    if hash(&bytes(main, MAX_IMAGE)?)? != digest {
        return Err(conflict());
    }
    spawn(files, main, prior, RESTORE)
}

/// A copied runtime or a fabricated flag must never redirect data or code.
pub(super) fn identify(files: &Files, exe: &Path) -> io::Result<PathBuf> {
    let dir = exe
        .parent()
        .filter(|d| d.parent() == Some(files.vault.as_path()))
        .ok_or_else(invalid)?;
    let main = profile(files, dir)?;
    let _dirs = pin_dirs(&main)?;
    let image = bytes(&main, MAX_IMAGE)?;
    let build = Build::select(active(files, &main)?, hash(&image)?);
    if build.path(dir) != exe || bytes(exe, MAX_IMAGE)? != image {
        return Err(conflict());
    }
    Ok(main)
}

/// The initial manual launch has no earlier version. A changed build can
/// only become active through the rollback journal, never by opening it.
pub(super) fn accept_first(files: &Files, main: &Path, exe: &Path) -> io::Result<()> {
    let digest = hash(&bytes(exe, MAX_IMAGE)?)?;
    let current = active(files, main)?;
    let build = Build::select(current, digest);
    if build.path(&root(files, main)?) != exe || hash(&bytes(main, MAX_IMAGE)?)? != digest {
        return Err(conflict());
    }
    match current {
        None => atomic_write(&marker(files, main)?, &build.encode()?, true),
        Some(old) if old == build => Ok(()),
        _ => Err(conflict()),
    }
}

pub(super) fn is_running(files: &Files, main: &Path, exe: &Path) -> io::Result<bool> {
    let Some(build) = active(files, main)? else {
        return Ok(false);
    };
    Ok(verified(files, main, build)? == exe)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (Files, PathBuf) {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("target")
            .join(frcm_core::snapshot::new_snapshot_id().0);
        let files = Files {
            vault: dir.join("vault"),
            guard: dir.join("guard"),
        };
        fs::create_dir_all(&files.vault).unwrap();
        let main = dir.join(MAIN);
        fs::write(&main, b"first").unwrap();
        (files, main)
    }

    #[test]
    fn bank_rotation_never_selects_a_third_slot_or_replaces_active() {
        let a = Build::select(None, [1; 32]);
        let b = Build::select(Some(a), [2; 32]);
        let c = Build::select(Some(b), [3; 32]);
        assert_eq!(a.bank, c.bank);
        assert_ne!(a.bank, b.bank);
        assert_eq!(Build::select(Some(a), a.digest), a);
        assert_eq!(Build::select(Some(b), b.digest), b);
    }

    #[test]
    fn foreground_entry_can_be_overwritten_while_active_image_is_locked() {
        let (f, main) = setup();
        let first = prepare(&f, &main, b"first").unwrap();
        let exe = verified(&f, &main, first).unwrap();
        assert_eq!(identify(&f, &exe).unwrap(), main);
        assert_eq!(active(&f, &main).unwrap(), None);
        accept_first(&f, &main, &exe).unwrap();
        let _live = lock_image(&exe).unwrap();
        assert_eq!(prepare(&f, &main, b"first").unwrap(), first);
        fs::write(&main, b"second").unwrap();
        let second = prepare(&f, &main, b"second").unwrap();
        let new = verified(&f, &main, second).unwrap();
        assert_ne!(exe, new);
        assert!(is_running(&f, &main, &exe).unwrap());
        assert!(!is_running(&f, &main, &new).unwrap());
        assert!(identify(&f, &exe).is_err());
        assert_eq!(identify(&f, &new).unwrap(), main);
        assert!(accept_first(&f, &main, &new).is_err());
        assert_eq!(current(&f, &main, first.digest).unwrap(), exe);
        assert_eq!(fs::read(exe).unwrap(), b"first");
        assert!(current(&f, &main, second.digest).is_err());
    }

    #[test]
    fn copied_runtime_wrong_profile_or_corrupt_marker_cannot_redirect_launch() {
        let (f, main) = setup();
        let build = prepare(&f, &main, b"first").unwrap();
        let exe = verified(&f, &main, build).unwrap();
        let other = main.parent().unwrap().join("other").join(MAIN);
        assert_ne!(root(&f, &other).unwrap(), root(&f, &main).unwrap());
        assert!(root(&f, &main.with_file_name(SIDE)).is_err());
        assert!(root(&f, &f.guard.join(MAIN)).is_err());
        assert!(root(&f, &f.vault.join(MAIN)).is_err());
        assert!(identify(&f, &main).is_err());
        fs::write(marker(&f, &main).unwrap(), b"{}").unwrap();
        assert!(prepare(&f, &main, b"second").is_err());
        fs::write(exe.with_file_name(PROFILE), other.to_str().unwrap()).unwrap();
        assert!(identify(&f, &exe).is_err());
        assert!(prepare(&f, &main, b"second").is_err());
    }

    #[test]
    fn only_exact_legacy_login_before_enrollment_keeps_the_original_entry() {
        use frcm_core::{MemoryRegistry, RegistryHive::Hkcu};
        let (files, main) = setup();
        let mut reg = MemoryRegistry::default();
        let key = r"Software\Microsoft\Windows\CurrentVersion\Run";
        let name = "FuckRightClickMenu.Guard";
        assert!(!legacy_entry(&reg, &files, &main).unwrap());
        reg.set_string(Hkcu, key, name, "unrelated");
        assert!(!legacy_entry(&reg, &files, &main).unwrap());
        reg.set_string(Hkcu, key, name, &frcm_core::guard::login_command().unwrap());
        assert!(legacy_entry(&reg, &files, &main).unwrap());
        let b = prepare(&files, &main, b"first").unwrap();
        accept_first(&files, &main, &verified(&files, &main, b).unwrap()).unwrap();
        assert!(!legacy_entry(&reg, &files, &main).unwrap());
    }

    #[test]
    fn missing_receipt_does_not_allow_overwriting_the_previous_build() {
        let (f, main) = setup();
        let first = prepare(&f, &main, b"first").unwrap();
        let exe = verified(&f, &main, first).unwrap();
        accept_first(&f, &main, &exe).unwrap();
        let active = marker(&f, &main).unwrap();
        fs::rename(&active, active.with_file_name("damaged")).unwrap();
        assert!(prepare(&f, &main, b"second").is_err());
        assert_eq!(fs::read(exe).unwrap(), b"first");
    }

    #[test]
    fn corrupted_active_image_is_not_silently_replaced_with_download() {
        let (f, main) = setup();
        let build = prepare(&f, &main, b"first").unwrap();
        let exe = verified(&f, &main, build).unwrap();
        accept_first(&f, &main, &exe).unwrap();
        fs::write(&exe, b"unexpected").unwrap();
        assert!(prepare(&f, &main, b"second").is_err());
        assert!(verified(&f, &main, build).is_err());
        assert_eq!(fs::read(exe).unwrap(), b"unexpected");
    }
}
