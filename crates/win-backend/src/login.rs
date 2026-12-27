//! User-authorized local sign-in guard. All paths and task actions are fixed by the application.
mod scheduler;
mod security;
pub mod update;

use frcm_core::{
    snapshot::{atomic_write, reject_links},
    FileSnapshotStore, SnapshotStore,
};
use scheduler::Scheduler;
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub(crate) fn local_binary_path(path: &Path) -> io::Result<()> {
    security::local(path)
}
const IMAGE: &str = "MenuGuard.exe";
const BOOK: &str = "guard-v1.dat";
const RECEIPT: &str = "registration.json";
fn invalid() -> io::Error {
    io::Error::other("未能核实登录守护，请检查任务与目录 / Cannot verify the sign-in guard")
}
fn conflict() -> io::Error {
    io::Error::other("存在其他同名任务或守护目录 / Task or folder already in use")
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Binding {
    #[serde(default)]
    version: String,
    backups: PathBuf,
    task: String,
}
struct Location {
    root: PathBuf,
    sid: String,
}
impl Location {
    fn resolve() -> io::Result<Self> {
        let sid = security::current()?;
        let root = security::base()?.join(format!("FuckRightClickMenu.Guard-{sid}"));
        Ok(Self { root, sid })
    }
    fn file(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
    fn binding(&self) -> io::Result<Option<Binding>> {
        reject_links(&self.root)?;
        if !self.root.try_exists()? {
            return Ok(None);
        }
        security::verify(&self.root)?;
        let path = self.file(RECEIPT);
        reject_links(&path)?;
        if !path.try_exists()? {
            return Ok(None);
        }
        if path.metadata()?.len() > 256 * 1024 {
            return Err(invalid());
        }
        let binding: Binding =
            serde_json::from_slice(&fs::read(path)?).map_err(io::Error::other)?;
        Ok(Some(binding))
    }
    fn check_task(&self, receipt: &Binding) -> io::Result<()> {
        let task = Scheduler::open(&self.sid)?.read()?;
        if task.as_ref() != Some(&receipt.task) {
            return Err(invalid());
        }
        Ok(())
    }
    fn prepare(&self, backups: &Path) -> io::Result<()> {
        if !crate::is_process_elevated() {
            return Err(invalid());
        }
        security::check_session(&self.sid)?;
        security::local(backups)?;
        let source = std::env::current_exe()?;
        if source == self.file(IMAGE) {
            return Err(io::Error::other(
                "请从便携版重新开启 / Enable from the portable app",
            ));
        }
        let scheduler = Scheduler::open(&self.sid)?;
        if scheduler.read()?.is_some() || self.root.try_exists()? {
            return Err(conflict());
        }
        let rules = FileSnapshotStore::new(backups.to_owned())
            .guard_book()
            .map_err(io::Error::other)?;
        fs::create_dir_all(backups)?;
        security::local(backups)?;
        let bytes = fs::read(source)?;
        security::create(&self.root)?;
        let result = (|| {
            let exe = self.file(IMAGE);
            // New files inherit the restricted ACL. Never copy a source file's ACL.
            atomic_write(&exe, &bytes, false)?;
            if fs::read(&exe)? != bytes {
                return Err(invalid());
            }
            FileSnapshotStore::new(self.root.clone())
                .save_guards(&rules)
                .map_err(io::Error::other)?;
            let task = scheduler.create(&self.sid, &exe)?;
            let binding = Binding {
                version: env!("CARGO_PKG_VERSION").into(),
                backups: backups.to_owned(),
                task,
            };
            let save = serde_json::to_vec(&binding)
                .map_err(io::Error::other)
                .and_then(|bytes| atomic_write(&self.file(RECEIPT), &bytes, false))
                .and_then(|()| self.check_task(&binding));
            if let Err(err) = save {
                scheduler.remove(&binding.task)?;
                return Err(err);
            }
            Ok(())
        })();
        if result.is_err() {
            // Only these specific files inside the newly created directory are ours.
            for name in [RECEIPT, BOOK, IMAGE] {
                let _ = fs::remove_file(self.file(name));
            }
            let _ = fs::remove_dir(&self.root);
        }
        result
    }
    fn uninstall(&self, backups: &Path, binding: &Binding) -> io::Result<()> {
        if binding.backups != backups || !crate::is_process_elevated() {
            return Err(invalid());
        }
        security::check_session(&self.sid)?;
        security::local(backups)?;
        for name in [BOOK, IMAGE] {
            reject_links(&self.file(name))?;
        }
        if !self.file(BOOK).is_file() {
            return Err(invalid());
        }
        let rules = FileSnapshotStore::new(self.root.clone())
            .guard_book()
            .map_err(io::Error::other)?;
        let scheduler = Scheduler::open(&self.sid)?;
        if scheduler
            .read()?
            .as_ref()
            .is_some_and(|xml| xml != &binding.task)
        {
            return Err(conflict());
        }
        // Preserve all changes made by the installed copy before removing the task.
        FileSnapshotStore::new(backups.to_owned())
            .save_guards(&rules)
            .map_err(io::Error::other)?;
        scheduler.remove(&binding.task)?;
        let exe = self.file(IMAGE);
        let running = std::env::current_exe()? == exe;
        if running {
            cleanup_at_exit(&self.root)?;
        } else if exe.try_exists()? {
            fs::remove_file(&exe)?;
        }
        fs::remove_file(self.file(RECEIPT))?;
        fs::remove_file(self.file(BOOK))?;
        if !running {
            fs::remove_dir(&self.root)?;
        }
        Ok(())
    }
}

// A mapped executable can be locked until process exit. No shell input, user
// filenames or credentials. This one-shot child inherits the GUI's existing
// consent and only retires the fixed installation if it wasn't re-enabled.
fn cleanup_at_exit(root: &Path) -> io::Result<()> {
    use std::{
        os::windows::process::CommandExt,
        process::{Command, Stdio},
    };
    let system = crate::system_windows_dir()
        .map_err(io::Error::other)?
        .join("System32");
    let script = r#"$ErrorActionPreference='Stop'
$r=$env:FRCM_RETIRING_DIR
$f=[IO.Path]::Combine($r,'MenuGuard.exe')
try {
    $p=[Diagnostics.Process]::GetProcessById([int]$env:FRCM_RETIRING_PID)
    if(!$p.HasExited -and $p.MainModule.FileName -ine $f){exit 1}
    $p.WaitForExit()
} catch [System.ArgumentException] { }
if(([IO.File]::GetAttributes($r) -band [IO.FileAttributes]::ReparsePoint) -or [IO.File]::Exists([IO.Path]::Combine($r,'registration.json'))){exit 1}
[IO.File]::Delete($f)
[IO.Directory]::Delete($r,$false)"#;
    Command::new(system.join(r"WindowsPowerShell\v1.0\powershell.exe"))
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .current_dir(system)
        .env("FRCM_RETIRING_DIR", root)
        .env("FRCM_RETIRING_PID", std::process::id().to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .spawn()?;
    Ok(())
}

fn same_profile(registered: &Path, requested: &Path) -> io::Result<()> {
    if registered != requested {
        return Err(io::Error::other("已为另一数据目录开启登录守护，请从原目录关闭 / Another profile is registered. Disable sign-in from the original profile first."));
    }
    Ok(())
}

#[test]
fn registered_profile_never_falls_back_to_moved_copy() {
    let profile = Path::new("portable/data/backups");
    assert!(same_profile(profile, profile).is_ok());
    assert!(same_profile(profile, Path::new("copy/data/backups")).is_err());
}

/// All GUI and CLI writers resolve the same rule book. Deny ambiguous storage,
/// including an unreadable installed profile, rather than editing stale rules.
pub fn store(backups: PathBuf) -> FileSnapshotStore {
    let mut old = false;
    let dir = (|| -> io::Result<_> {
        let loc = Location::resolve()?;
        if let Some(b) = loc.binding()? {
            same_profile(&b.backups, &backups)?;
            if !loc.file(BOOK).is_file() {
                return Err(invalid());
            }
            old = b.version != env!("CARGO_PKG_VERSION");
            return Ok(Some(loc.root));
        }
        Ok(None)
    })();
    FileSnapshotStore::new(backups)
        .with_guard_dir(dir.map_err(|e| e.to_string()))
        .with_outdated_guard(old)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginState {
    Off,
    On,
    Legacy,
    Incomplete,
}
pub fn status(backups: &Path) -> io::Result<LoginState> {
    let loc = Location::resolve()?;
    if let Some(binding) = loc.binding()? {
        same_profile(&binding.backups, backups)?;
        let task = Scheduler::open(&loc.sid)?.read()?;
        if task.as_ref().is_some_and(|value| value != &binding.task) {
            return Err(conflict());
        }
        // A missing task can still be cleaned up with the off switch.
        return Ok(if task.is_some() && loc.file(IMAGE).is_file() {
            LoginState::On
        } else {
            LoginState::Incomplete
        });
    }
    let legacy = frcm_core::guard::login_enabled(&crate::WinRegistryStore::new())
        .map_err(io::Error::other)?;
    Ok(if legacy {
        LoginState::Legacy
    } else {
        LoginState::Off
    })
}

pub fn set(backups: &Path, on: bool) -> io::Result<()> {
    store(backups.to_owned())
        .check_pending(None)
        .map_err(io::Error::other)?;
    let loc = Location::resolve()?;
    if let Some(binding) = loc.binding()? {
        if on {
            return Err(conflict());
        }
        return loc.uninstall(backups, &binding);
    }
    let mut reg = crate::WinRegistryStore::new();
    if frcm_core::guard::login_enabled(&reg).map_err(io::Error::other)? {
        if on {
            return Err(conflict());
        }
        // Only remove the exact old development build's Run value, with backup.
        let mut snaps = FileSnapshotStore::new(backups.to_owned());
        frcm_core::MutationEngine::new(&mut reg, &mut snaps)
            .clear_legacy_login()
            .map_err(io::Error::other)?;
        return Ok(());
    }
    if !on {
        return Err(invalid());
    }
    loc.prepare(backups)
}

pub(crate) fn is_guard_image(path: &Path) -> bool {
    Location::resolve().is_ok_and(|loc| loc.file(IMAGE) == path)
}

/// An argument alone never authorizes a background run.
pub fn startup_profile() -> io::Result<Option<PathBuf>> {
    let loc = Location::resolve()?;
    let installed = std::env::current_exe()? == loc.file(IMAGE);
    let requested = std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == "--guard-login");
    if !installed {
        if requested
            && !frcm_core::guard::login_enabled(&crate::WinRegistryStore::new())
                .map_err(io::Error::other)?
        {
            return Err(invalid());
        }
        return Ok(None);
    }
    let binding = loc.binding()?.ok_or_else(invalid)?;
    loc.check_task(&binding)?;
    security::local(&binding.backups)?;
    if !binding.backups.is_dir() || !loc.file(BOOK).is_file() {
        return Err(invalid());
    }
    Ok(Some(
        binding.backups.parent().ok_or_else(invalid)?.to_owned(),
    ))
}
