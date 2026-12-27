//! Local, opt-in update from a freshly launched portable program. No network,
//! shell commands, path arguments, task changes or menu mutations.
mod native;
mod recovery;
mod runtime;
mod transaction;

use super::*;
use frcm_core::upgrade;
use native::{dialog, lock_image, pin_dirs};
use std::{
    process::Command,
    thread,
    time::{Duration, Instant},
};
use transaction::{hash, Files, Journal, Plan};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const MAIN: &str = "FuckRightClickMenu.exe";
const SIDE: &str = "FuckRightClickMenu-update.exe";
const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_IMAGE: u64 = 128 << 20;
const CHILD: &str = "--frcm-update-ready";
fn bytes(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    upgrade::read(path, max).map_err(io::Error::other)
}
fn standard(path: &Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case(MAIN))
}
fn files(loc: &Location) -> Files {
    Files {
        vault: loc
            .root
            .with_file_name(format!("FuckRightClickMenu.Updates-{}", loc.sid)),
        guard: loc.root.clone(),
    }
}
fn ensure_owner(loc: &Location) -> io::Result<()> {
    if !crate::is_process_elevated() {
        return Err(invalid());
    }
    security::check_session(&loc.sid)
}
fn coordinator(files: &Files) -> io::Result<fs::File> {
    security::verify(&files.vault)?;
    let p = files.vault.join("update.lock");
    reject_links(&p)?;
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(p)?;
    f.try_lock()?;
    Ok(f)
}

pub(crate) fn ensure_idle() -> io::Result<()> {
    let f = files(&Location::resolve()?);
    if f.vault.try_exists()? {
        security::verify(&f.vault)?;
        if f.pending().try_exists()? {
            return Err(io::Error::other("请先完成更新恢复 / Pending update"));
        }
    }
    Ok(())
}

fn active_store(main: &Path, installed: bool) -> io::Result<FileSnapshotStore> {
    let backups = main.with_file_name("data").join("backups");
    security::local(&backups)?;
    if !backups.is_dir()
        || status(&backups)?
            != if installed {
                LoginState::On
            } else {
                LoginState::Off
            }
    {
        return Err(invalid());
    }
    Ok(store(backups))
}

fn validate_version(receipt: Option<&str>, old: &str) -> io::Result<()> {
    if !matches!(old, "0.2.0" | "0.3.0" | "0.4.0") && old != VERSION {
        return Err(io::Error::other(
            "不支持该版本，请勿降级 / Unsupported version or downgrade",
        ));
    }
    if let Some(record) = receipt {
        if record != old && !(record.is_empty() && old == "0.2.0") {
            return Err(invalid());
        }
    }
    Ok(())
}

/// A registered guard names exactly one profile. A tray-only installation
/// without a runtime marker needs an explicitly named sibling update.
fn destination(exe: &Path, binding: Option<&Binding>) -> io::Result<Option<PathBuf>> {
    let side = exe
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case(SIDE));
    if !standard(exe) && !side {
        return Ok(None);
    }
    let main = if let Some(b) = binding {
        let data = b.backups.parent().ok_or_else(invalid)?;
        let dir = data.parent().ok_or_else(invalid)?;
        if dir.join("data").join("backups") != b.backups {
            // A fallback profile records only the data location. Never derive
            // an executable from its parent. Keep ordinary launches possible.
            if standard(exe)
                && data.file_name().is_some_and(|n| n == "FuckRightClickMenu")
                && b.backups.file_name().is_some_and(|n| n == "backups")
            {
                return Ok(None);
            }
            return Err(invalid());
        }
        dir.join(MAIN)
    } else if side {
        exe.with_file_name(MAIN)
    } else {
        return Ok(None);
    };
    if side && main != exe.with_file_name(MAIN) {
        return Err(conflict());
    }
    Ok(Some(main))
}

fn is_overlay(previous: &[u8], disk: &[u8], source: &[u8]) -> io::Result<bool> {
    if disk == previous {
        Ok(false)
    } else if disk == source {
        Ok(true)
    } else {
        Err(io::Error::other(
            "原程序已被其他文件替换，请核对后再试 / Unexpected portable executable",
        ))
    }
}

struct Candidate {
    main: PathBuf,
    old_main: Vec<u8>,
    guard: Option<Vec<u8>>,
    old_version: String,
    binding: Option<Binding>,
    prior: Option<runtime::Build>,
    overlay: bool,
}
impl Candidate {
    fn detect(
        loc: &Location,
        files: &Files,
        main: PathBuf,
        exe: &Path,
        image: &[u8],
    ) -> io::Result<Option<Self>> {
        let binding = loc.binding()?;
        let _pin = pin_dirs(&main)?;
        let _file = lock_image(&main)?;
        let on_disk = bytes(&main, MAX_IMAGE)?;
        let prior = runtime::active(files, &main)?;
        if prior.is_none() && binding.is_none() && on_disk == image {
            return Ok(None);
        }
        let previous = prior
            .map(|b| runtime::verified(files, &main, b))
            .transpose()?;
        let mut guard = None;
        let trusted = if let Some(b) = &binding {
            if destination(&main, Some(b))?.as_ref() != Some(&main) {
                return Err(conflict());
            }
            let path = loc.file(IMAGE);
            let installed = bytes(&path, MAX_IMAGE)?;
            if let Some(p) = prior {
                if p.digest != hash(&installed)? {
                    return Err(conflict());
                }
            }
            if installed == image && on_disk == image && b.version == VERSION {
                return Ok(None);
            }
            loc.check_task(b)?;
            guard = Some(installed);
            path
        } else {
            previous.unwrap_or_else(|| main.clone())
        };
        let old_main = bytes(&trusted, MAX_IMAGE)?;
        if old_main == image && on_disk == image && binding.is_none() {
            return Ok(None);
        }
        let overlay = is_overlay(&old_main, &on_disk, image)?;
        let old_version = native::version(&trusted)?;
        validate_version(binding.as_ref().map(|b| b.version.as_str()), &old_version)?;
        if native::version(exe)? != VERSION {
            return Err(invalid());
        }
        Ok(Some(Self {
            main,
            old_main,
            guard,
            old_version,
            binding,
            prior,
            overlay,
        }))
    }
    fn check_target(&self, files: &Files, source: &[u8]) -> io::Result<()> {
        let expected = if self.overlay { source } else { &self.old_main };
        if runtime::active(files, &self.main)? != self.prior
            || bytes(&self.main, MAX_IMAGE)? != expected
        {
            return Err(conflict());
        }
        if let Some(build) = self.prior {
            runtime::verified(files, &self.main, build)?;
        }
        if let Some(old) = &self.guard {
            if bytes(&files.guard.join(IMAGE), MAX_IMAGE)? != *old {
                return Err(conflict());
            }
        }
        Ok(())
    }
    fn preflight(
        &self,
        loc: &Location,
    ) -> io::Result<(FileSnapshotStore, frcm_core::guard::GuardBook)> {
        if loc.binding()? != self.binding {
            return Err(conflict());
        }
        let st = active_store(&self.main, self.binding.is_some())?;
        if self.binding.is_none()
            && (loc.root.try_exists()? || Scheduler::open(&loc.sid)?.read()?.is_some())
        {
            return Err(conflict());
        }
        let cfg = self.main.with_file_name("data").join("config.json");
        if cfg.try_exists()? {
            let _: frcm_core::AppConfig =
                serde_json::from_slice(&bytes(&cfg, 1 << 20)?).map_err(io::Error::other)?;
        } else if self.binding.is_some() {
            return Err(invalid());
        }
        let state = st.upgrade_status().map_err(io::Error::other)?;
        if state.sign_in != self.binding.is_some() || state.passes != 0 {
            return Err(io::Error::other(
                "请先结束临时放行 / End temporary passes first",
            ));
        }
        let book = st.guard_book().map_err(io::Error::other)?;
        upgrade::validate_rules(&book).map_err(io::Error::other)?;
        Ok((st, book))
    }
    fn confirm(&self, n: usize, zh: bool) -> bool {
        let path = self.main.display();
        let v = &self.old_version;
        let mut text = if zh {
            let scope = if self.binding.is_some() {
                "绿色版和登录守护"
            } else {
                "绿色版"
            };
            let change = if v == VERSION {
                format!("更新{scope}为 v{v} 的另一构建")
            } else {
                format!("将{scope}从 v{v} 更新到 v{VERSION}")
            };
            format!("{change}？\n\n{path}\n\n保留 {n} 条规则、托盘和登录设置。程序会自动交接托盘、备份旧版并打开新窗口。更新期间守护会短暂停顿。仅在信任此次下载时继续。")
        } else {
            let scope = if self.binding.is_some() {
                "portable app and sign-in guard"
            } else {
                "portable app"
            };
            let change = if v == VERSION {
                format!("Replace the {scope} with a different build of v{v}")
            } else {
                format!("Update the {scope} from v{v} to v{VERSION}")
            };
            format!("{change}?\n\n{path}\n\nKeep {n} rules and startup preferences. The app will switch the tray, back up and reopen automatically. Protection pauses briefly. Continue only if you trust this download.")
        };
        if self.overlay {
            text.push_str(if zh {
                "\n\n已检测到原目录覆盖。取消会保留已解压的文件，旧守护继续使用原版本。"
            } else {
                "\n\nThe app has already been extracted over the original. Cancel keeps the extracted file and leaves the existing guard unchanged."
            });
        }
        dialog(&text, MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION) == IDYES
    }
}

fn lease_for_update(main: &Path, zh: bool) -> io::Result<Option<(fs::File, bool)>> {
    match crate::writer_lease() {
        Ok(f) => return Ok(Some((f, false))),
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
        Err(e) => return Err(e),
    }
    let tray = crate::resident::request_update_exit(main);
    if tray == Some(true) {
        let until = Instant::now() + Duration::from_secs(15);
        while Instant::now() < until {
            thread::sleep(Duration::from_millis(120));
            if let Ok(lease) = crate::writer_lease() {
                return Ok(Some((lease, true)));
            }
        }
    }
    loop {
        if let Ok(f) = crate::writer_lease() {
            return Ok(Some((f, tray.is_some())));
        }
        let prompt = if zh {
            "旧版仍在运行。请右键托盘图标点「退出」，再点「重试」。无需关闭托盘或登录启动开关。"
        } else {
            "The old app is running. Choose Exit from its tray icon, then Retry. Leave tray and sign-in enabled."
        };
        if dialog(prompt, MB_RETRYCANCEL | MB_ICONINFORMATION) != IDRETRY {
            return Ok(None);
        }
    }
}

fn stage<'a>(
    files: &'a Files,
    c: &Candidate,
    source: &[u8],
    st: &FileSnapshotStore,
    book: &frcm_core::guard::GuardBook,
) -> io::Result<Plan<'a>> {
    let plan_copy = upgrade::prepare_update(st).map_err(io::Error::other)?;
    let mut plan = Plan::new(files, &c.main, c.binding.is_some(), source)?;
    if c.overlay {
        plan.overlay(&c.old_main, c.guard.as_deref(), source)?;
    } else {
        plan.images(&c.old_main, c.guard.as_deref(), source)?;
    }
    plan.runtime(c.prior, source)?;
    let installed = c.binding.is_some();
    let active = if installed {
        files.guard.join(BOOK)
    } else {
        st.backups_dir().join(BOOK)
    };
    if active.try_exists()? {
        let raw = bytes(&active, 4 << 20)?;
        if st.guard_book().map_err(io::Error::other)? != *book {
            return Err(conflict());
        }
        // Round-trip legacy defaults in a private directory. Never source an
        // installed book from a writable portable backup, even on rollback.
        let session = files.session(&plan.j);
        let mut migrated = FileSnapshotStore::new(session.clone());
        migrated.save_guards(book).map_err(io::Error::other)?;
        if migrated.guard_book().map_err(io::Error::other)? != *book {
            return Err(invalid());
        }
        let encoded = if c.old_version == VERSION {
            raw.clone()
        } else {
            bytes(&session.join(BOOK), 4 << 20)?
        };
        plan.rules(&raw, &encoded)?;
    } else if installed || !book.rules.is_empty() {
        return Err(invalid());
    }
    if let Some(b) = &c.binding {
        let old = bytes(&files.guard.join(RECEIPT), 256 << 10)?;
        if serde_json::from_slice::<Binding>(&old).map_err(io::Error::other)? != *b {
            return Err(conflict());
        }
        let mut next = b.clone();
        next.version = VERSION.into();
        if next == *b {
            plan.receipt(&old, &old)?
        } else {
            plan.receipt(&old, &serde_json::to_vec(&next).map_err(io::Error::other)?)?;
        }
    }
    atomic_write(
        &files.session(&plan.j).join("data-copy.txt"),
        plan_copy
            .as_os_str()
            .to_str()
            .ok_or_else(invalid)?
            .as_bytes(),
        false,
    )?;
    Ok(plan)
}

fn check_result(files: &Files, j: &Journal) -> io::Result<frcm_core::guard::GuardBook> {
    files.verify(j)?;
    let st = active_store(&j.main, j.installed)?;
    st.ensure_guard_writable().map_err(io::Error::other)?;
    st.guard_book().map_err(io::Error::other)
}
/// Only the verified child may acknowledge startup. It owns the writer
/// lease and must not run a scan, MCP, or a guard pass until commit.
pub struct Handoff {
    files: Files,
    j: Journal,
}
impl Handoff {
    pub fn has_sign_in(&self) -> bool {
        self.j.installed
    }
    pub fn ready(self) -> io::Result<()> {
        let dir = self.files.session(&self.j);
        atomic_write(&dir.join("window.ready"), b"ready", false)?;
        let until = Instant::now() + Duration::from_secs(60);
        while Instant::now() < until {
            if !self.files.pending().try_exists()? {
                return if dir.join("committed.json").try_exists()? {
                    Ok(())
                } else {
                    Err(invalid())
                };
            }
            thread::sleep(Duration::from_millis(60));
        }
        Err(invalid())
    }
}

fn start_child(files: &Files, j: &Journal, lease: fs::File) -> io::Result<()> {
    let _exe = lock_image(&j.main)?;
    if hash(&bytes(&j.main, MAX_IMAGE)?)? != j.image {
        return Err(conflict());
    }
    let folder = files.session(j);
    let run = runtime::current(files, &j.main, j.image)?;
    let _run = lock_image(&run)?;
    let mut child = Command::new(&run)
        .args([CHILD, &j.id])
        .current_dir(run.parent().ok_or_else(invalid)?)
        .spawn()?;
    drop(lease);
    let result = (|| {
        let until = Instant::now() + Duration::from_secs(30);
        while Instant::now() < until {
            if child.try_wait()?.is_some() {
                return Err(invalid());
            }
            if folder.join("window.ready").try_exists()? {
                files.verify(j)?;
                if child.try_wait()?.is_some() {
                    return Err(invalid());
                }
                return files.finish(j, true);
            }
            thread::sleep(Duration::from_millis(80));
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "新窗口启动超时 / Startup timed out",
        ))
    })();
    if result.is_err() && child.try_wait()?.is_none() {
        // Only our uncommitted, non-writing bootstrap child. Never stop an
        // existing instance, a user application or any unrelated process.
        child.kill()?;
        child.wait()?;
    }
    result
}
fn acquire_writer() -> io::Result<fs::File> {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        match crate::writer_lease_raw() {
            Ok(f) => return Ok(f),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < until => {
                thread::sleep(Duration::from_millis(50))
            }
            Err(e) => return Err(e),
        }
    }
}
fn receive(files: Files, exe: &Path, id: &str) -> io::Result<Startup> {
    security::verify(&files.vault)?;
    let j = files.load()?;
    if id != j.id || runtime::current(&files, &j.main, j.image)? != exe {
        return Err(invalid());
    }
    let lease = acquire_writer()?;
    // A stale argument cannot acknowledge a later update.
    if files.load()?.id != j.id
        || !matches!(coordinator(&files),Err(e) if e.kind()==io::ErrorKind::WouldBlock)
    {
        return Err(invalid());
    }
    check_result(&files, &j)?;
    Ok(Startup {
        lease,
        update_dir: Some(j.main.with_file_name("data")),
        handoff: Some(Handoff { files, j }),
        portable: None,
    })
}

fn apply(loc: &Location, files: &Files, c: Candidate, source: &[u8], zh: bool) -> io::Result<()> {
    ensure_owner(loc)?;
    let _main = pin_dirs(&c.main)?;
    let backups = c.main.with_file_name("data").join("backups");
    // A fresh tray-only profile may never have created a snapshot.
    let _data = pin_dirs(&backups)?;
    if c.binding.is_none()
        && !backups.try_exists()?
        && c.main.with_file_name("data").join("config.json").is_file()
    {
        fs::create_dir(&backups)?;
    }
    let _backups = pin_dirs(&backups.join(BOOK))?;
    let (_, preview) = c.preflight(loc)?;
    if !c.confirm(preview.rules.len(), zh) {
        return Ok(());
    }
    if !files.vault.try_exists()? {
        security::create(&files.vault)?
    }
    let _owner = coordinator(files)?;
    if files.pending().try_exists()? {
        return Err(conflict());
    }
    c.check_target(files, source)?;
    let Some((lease, running)) = lease_for_update(&c.main, zh)? else {
        return Ok(());
    };
    let resume = running && (c.binding.is_some() || c.prior.is_some());
    let result = (|| {
        c.check_target(files, source)?;
        let (st, book) = c.preflight(loc)?;
        if preview != book {
            return Err(conflict());
        }
        let mut plan = stage(files, &c, source, &st, &book)?;
        plan.j.resume = resume;
        plan.publish(|_| Ok(()))?;
        if check_result(files, &plan.j)? != book {
            return Err(invalid());
        }
        start_child(files, &plan.j, lease)
    })();
    if let Err(error) = result {
        let rollback = (|| -> io::Result<()> {
            let _lease = acquire_writer()?;
            if files.pending().try_exists()? {
                let j = files.load()?;
                if j.main != c.main || j.image != hash(source)? {
                    return Err(conflict());
                }
                files.revert(&j)?;
            } else if c.overlay {
                // Staging failed before pending.json. Only undo the exact
                // file confirmed by the user, never an intervening extraction.
                c.check_target(files, source)?;
                atomic_write(&c.main, &c.old_main, true)?;
                if bytes(&c.main, MAX_IMAGE)? != c.old_main {
                    return Err(invalid());
                }
            }
            Ok(())
        })();
        if let Err(e) = rollback {
            return Err(io::Error::other(format!("回退待完成，请从解压目录重新运行新版 / Recovery pending. Retry from the extracted download: {e} ({error})")));
        }
        if resume {
            let digest = hash(&c.old_main)?;
            let restart = if c.binding.is_some() {
                recovery::resume_guard(loc, &c.main, digest)
            } else {
                runtime::resume(files, &c.main, digest)
            };
            restart.map_err(|e|io::Error::other(format!("已回退，请手动打开原程序 / Rolled back. Reopen the original app: {e} ({error})")))?;
        }
        return Err(io::Error::other(format!("升级失败，原文件已保留或还原。请核对托盘 / Original files retained or restored. Check the tray: {error}")));
    }
    Ok(())
}

pub fn report_error(e: &io::Error) {
    dialog(
        &format!("无法完成更新或启动 / Update or startup failed\n\n{e}"),
        MB_OK | MB_ICONERROR,
    );
}
pub struct Startup {
    pub lease: fs::File,
    pub handoff: Option<Handoff>,
    pub portable: Option<PathBuf>,
    /// Handoff and automatic rollback both start with MCP paused.
    pub update_dir: Option<PathBuf>,
}

pub(crate) fn is_runtime(main: &Path, exe: &Path) -> bool {
    let check = || -> io::Result<bool> {
        let files = files(&Location::resolve()?);
        security::verify(&files.vault)?;
        runtime::is_running(&files, main, exe)
    };
    check().unwrap_or(false)
}

/// The retired Run entry can only be recognized and removed by the exact
/// original executable. Never let a Run value bypass an accepted runtime.
fn legacy_entry<R: frcm_core::RegistryStore>(
    reg: &R,
    files: &Files,
    main: &Path,
) -> io::Result<bool> {
    if !matches!(frcm_core::guard::login_enabled(reg), Ok(true)) {
        return Ok(false);
    }
    Ok(runtime::active(files, main)?.is_none())
}

pub fn interactive() -> bool {
    let mut args = std::env::args_os().skip(1);
    match args.next() {
        None => true,
        Some(arg) => arg == runtime::RUN && args.next().is_none(),
    }
}
pub fn begin(zh: bool) -> io::Result<Option<Startup>> {
    let loc = Location::resolve()?;
    let files = files(&loc);
    let exe = std::env::current_exe()?;
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.first().is_some_and(|arg| arg == CHILD) {
        ensure_owner(&loc)?;
        if args.len() != 2 {
            return Err(invalid());
        }
        return receive(files, &exe, args[1].to_str().ok_or_else(invalid)?).map(Some);
    }
    if args
        .first()
        .is_some_and(|arg| arg == recovery::RESUME || arg == recovery::BACKGROUND)
    {
        if args.len() != 2 {
            return Err(invalid());
        }
        let result = recovery::run(
            &loc,
            &files,
            &exe,
            Some(args[1].to_str().ok_or_else(invalid)?),
            args[0] == recovery::BACKGROUND,
        );
        if let Err(err) = result {
            if args[0] == recovery::RESUME {
                report_error(&err);
            }
            return Err(err);
        }
        return Ok(None);
    }
    if files.vault.try_exists()? {
        security::verify(&files.vault)?;
        if files.pending().try_exists()? {
            recovery::run(&loc, &files, &exe, None, exe == loc.file(IMAGE))?;
            return Ok(None);
        }
    }
    // Only the standard elevated entry point may stage its own image.
    // Internal launches never receive a user-supplied directory.
    let mut portable = None;
    let restored = args.first().is_some_and(|a| a == runtime::RESTORE);
    if restored || args.first().is_some_and(|a| a == runtime::RUN) {
        ensure_owner(&loc)?;
        security::verify(&files.vault)?;
        if args.len() != 1 {
            return Err(invalid());
        }
        let main = runtime::identify(&files, &exe)?;
        // Automatic rollback may only resume the already accepted build.
        // Never upgrade or initiate a network listener on this path.
        if restored && (loc.binding()?.is_some() || !runtime::is_running(&files, &main, &exe)?) {
            return Err(conflict());
        }
        portable = Some(main);
    } else if exe.starts_with(&files.vault) {
        return Err(invalid());
    }

    if interactive() && exe != loc.file(IMAGE) && crate::is_process_elevated() {
        let binding = loc.binding()?;
        let entry = portable.as_deref().unwrap_or(&exe);
        let target = destination(entry, binding.as_ref())?;
        if standard(entry)
            && target.is_none()
            && binding.is_some()
            && bytes(&loc.file(IMAGE), MAX_IMAGE)? != bytes(&exe, MAX_IMAGE)?
        {
            return Err(io::Error::other("数据不在原程序旁，无法确认升级位置。请从原程序管理登录启动。 / Cannot locate the portable app from a fallback data directory. Manage sign-in in the original app."));
        }
        if portable.is_none()
            && standard(&exe)
            && (target.as_ref() == Some(&exe) || binding.is_none())
            && security::local(&exe).is_ok()
            && (binding.is_some() || !legacy_entry(&crate::WinRegistryStore::new(), &files, &exe)?)
        {
            ensure_owner(&loc)?;
            runtime::launch(&files, &exe)?;
            return Ok(None);
        }
        if let Some(main) = target.or_else(|| portable.clone()) {
            let _pins = pin_dirs(&exe)?;
            let _running = lock_image(&exe)?;
            let image = bytes(&exe, MAX_IMAGE)?;
            if let Some(candidate) = Candidate::detect(&loc, &files, main.clone(), &exe, &image)? {
                apply(&loc, &files, candidate, &image, zh)?;
                return Ok(None);
            }
            if main != entry {
                dialog("该版本已安装，请打开原目录中的程序。 / Already installed. Open the original application.",MB_OK|MB_ICONINFORMATION);
                return Ok(None);
            }
        }
    }
    match crate::writer_lease() {
        Ok(lease) => {
            if let Some(main) = &portable {
                runtime::accept_first(&files, main, &exe)?;
            }
            Ok(Some(Startup {
                lease,
                handoff: None,
                update_dir: portable
                    .as_ref()
                    .filter(|_| restored)
                    .map(|p| p.with_file_name("data")),
                portable,
            }))
        }
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
            if interactive() {
                crate::resident::reopen_existing()
            }
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_exact_preextracted_source_or_unchanged_old_file_is_supported() {
        assert!(is_overlay(b"old", b"new", b"new").unwrap());
        assert!(!is_overlay(b"old", b"old", b"new").unwrap());
        assert!(!is_overlay(b"old", b"old", b"old").unwrap());
        assert!(is_overlay(b"old", b"third", b"new").is_err());
    }

    #[test]
    fn allows_missing_version_only_for_legacy_receipt() {
        assert!(validate_version(Some(""), "0.2.0").is_ok());
        assert!(validate_version(Some("0.3.0"), "0.3.0").is_ok());
        assert!(validate_version(Some(VERSION), VERSION).is_ok());
        for (record, file) in [
            ("", "0.3.0"),
            ("0.3.0", "0.2.0"),
            ("0.5.0", "0.5.0"),
            ("", ""),
            ("0.2.0", "0.2.0-dev"),
        ] {
            assert!(validate_version(Some(record), file).is_err());
        }
    }

    #[test]
    fn only_registered_profile_or_named_sibling_can_be_updated() {
        let app = PathBuf::from("original").join(MAIN);
        let new = PathBuf::from("unpacked").join(MAIN);
        let mut binding = Binding {
            version: String::new(),
            task: String::new(),
            backups: app.with_file_name("data").join("backups"),
        };
        assert_eq!(
            destination(&new, Some(&binding)).unwrap(),
            Some(app.clone())
        );
        assert_eq!(destination(&new, None).unwrap(), None);
        assert_eq!(
            destination(&app.with_file_name(SIDE), None).unwrap(),
            Some(app.clone())
        );
        assert_eq!(
            destination(&app.with_file_name(IMAGE), Some(&binding)).unwrap(),
            None
        );
        assert!(destination(&new.with_file_name(SIDE), Some(&binding)).is_err());
        binding.backups = app.with_file_name("FuckRightClickMenu").join("backups");
        assert_eq!(destination(&new, Some(&binding)).unwrap(), None);
        assert!(destination(&new.with_file_name(SIDE), Some(&binding)).is_err());
        binding.backups = app.with_file_name("another").join("backups");
        assert!(destination(&new, Some(&binding)).is_err());
    }
}
