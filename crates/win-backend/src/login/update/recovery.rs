//! Interrupted publication may leave the running executable itself to be
//! restored. Use only the matching, verified build from this transaction.
//! Never execute a backup from a portable directory or a path from arguments.
use super::*;

pub(super) const RESUME: &str = "--frcm-update-recover";
pub(super) const BACKGROUND: &str = "--frcm-update-recover-login";
const HELPER: &str = "Recovery.exe";

pub(super) fn resume_guard(loc: &Location, main: &Path, digest: [u8; 32]) -> io::Result<()> {
    let guard = loc.file(IMAGE);
    let _locked = lock_image(&guard)?;
    if hash(&bytes(&guard, MAX_IMAGE)?)? != digest {
        return Err(conflict());
    }
    let b = loc.binding()?.ok_or_else(invalid)?;
    same_profile(&b.backups, &main.with_file_name("data").join("backups"))?;
    loc.check_task(&b)?;
    if !loc.file(BOOK).is_file() {
        return Err(invalid());
    }
    Command::new(guard)
        .arg("--guard-login")
        .current_dir(&loc.root)
        .spawn()?;
    Ok(())
}

fn launch(files: &Files, j: &Journal, exe: &Path, scheduled: bool) -> io::Result<()> {
    let dir = files.session(j);
    let helper = dir.join(HELPER);
    let image = bytes(exe, MAX_IMAGE)?;
    if hash(&image)? != j.image {
        return Err(invalid());
    }
    if !helper.try_exists()? {
        atomic_write(&helper, &image, false)?
    }
    let _locked = lock_image(&helper)?;
    if bytes(&helper, MAX_IMAGE)? != image {
        return Err(invalid());
    }
    Command::new(helper)
        .args([if scheduled { BACKGROUND } else { RESUME }, &j.id])
        .current_dir(dir)
        .spawn()?;
    Ok(())
}

pub(super) fn run(
    loc: &Location,
    files: &Files,
    exe: &Path,
    helper: Option<&str>,
    scheduled: bool,
) -> io::Result<()> {
    ensure_owner(loc)?;
    // The parent releases both locks when it exits to unmap the program.
    let until = Instant::now() + Duration::from_secs(8);
    let _owner = loop {
        match coordinator(files) {
            Ok(f) => break f,
            Err(e)
                if helper.is_some()
                    && e.kind() == io::ErrorKind::WouldBlock
                    && Instant::now() < until =>
            {
                thread::sleep(Duration::from_millis(80))
            }
            Err(e) => return Err(e),
        }
    };
    let lease = acquire_writer()?;
    let j = files.load()?;
    let _session = pin_dirs(&files.session(&j).join(HELPER))?;
    let _pin = pin_dirs(&j.main)?;
    let _data = pin_dirs(&j.main.with_file_name("data").join("backups").join(BOOK))?;
    if j.installed {
        let b = loc.binding()?.ok_or_else(invalid)?;
        same_profile(&b.backups, &j.main.with_file_name("data").join("backups"))?;
        loc.check_task(&b)?;
    } else if loc.binding()?.is_some() {
        return Err(conflict());
    }
    if let Some(id) = helper {
        if id != j.id
            || exe != files.session(&j).join(HELPER)
            || hash(&bytes(exe, MAX_IMAGE)?)? != j.image
        {
            return Err(invalid());
        }
    } else if files.mapped(&j, exe) && hash(&bytes(exe, MAX_IMAGE)?)? == j.image {
        return launch(files, &j, exe, scheduled);
    }
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        match files.revert(&j) {
            Ok(()) => break,
            Err(e) if matches!(e.raw_os_error(), Some(5 | 32 | 33)) && Instant::now() < until => {
                thread::sleep(Duration::from_millis(120))
            }
            Err(e) => return Err(e),
        }
    }
    drop(lease);
    if j.installed && (j.resume || scheduled) {
        resume_guard(loc, &j.main, files.prior_guard(&j))?;
    } else if j.resume {
        runtime::resume(files, &j.main, files.prior_main(&j)?)?;
    }
    if !scheduled {
        dialog("已还原中断更新前的文件。请核对托盘并按需重新打开程序。\nFiles restored after an interrupted update. Check the tray or reopen the app.",MB_OK|MB_ICONINFORMATION);
    }
    Ok(())
}
