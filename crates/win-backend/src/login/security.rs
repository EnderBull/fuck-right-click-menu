use super::invalid;
use std::{
    ffi::c_void,
    io,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, LocalFree, HANDLE},
    Security::{Authorization::*, *},
    Storage::FileSystem::{CreateDirectoryW, GetDriveTypeW},
    System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    },
    UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId},
};

const ACL: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}
struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: only OS-allocated SID and security descriptor conversions.
        unsafe {
            LocalFree(self.0);
        }
    }
}
fn sid(process: HANDLE) -> io::Result<String> {
    // SAFETY: information is queried into a pointer-aligned buffer. The SID remains
    // live during conversion. Windows owns the length of the NUL-terminated result.
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut data = [0usize; 128];
        let mut used = 0;
        let ok = GetTokenInformation(
            token,
            TokenUser,
            data.as_mut_ptr().cast(),
            std::mem::size_of_val(&data) as u32,
            &mut used,
        );
        let error = io::Error::last_os_error();
        CloseHandle(token);
        if ok == 0 {
            return Err(error);
        }
        let mut value = null_mut();
        if ConvertSidToStringSidW((*(data.as_ptr() as *const TOKEN_USER)).User.Sid, &mut value) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let _memory = Local(value.cast());
        let n = windows_sys::Win32::Globalization::lstrlenW(value);
        String::from_utf16(std::slice::from_raw_parts(value, n as usize)).map_err(|_| invalid())
    }
}
pub(super) fn current() -> io::Result<String> {
    // SAFETY: current-process pseudo handle never needs to be closed.
    sid(unsafe { GetCurrentProcess() })
}
pub(super) fn check_session(expected: &str) -> io::Result<()> {
    // SAFETY: look up the shell owner, without changing the process. Reject
    // alternate administrator credentials for a different interactive account.
    unsafe {
        let mut pid = 0;
        let shell = GetShellWindow();
        if shell.is_null() || GetWindowThreadProcessId(shell, &mut pid) == 0 {
            return Err(invalid());
        }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return Err(io::Error::last_os_error());
        }
        let owner = sid(h);
        CloseHandle(h);
        if owner? != expected {
            return Err(io::Error::other(
                "请使用当前登录的管理员账户 / Sign in as this administrator",
            ));
        }
    }
    Ok(())
}

pub(super) fn local(path: &Path) -> io::Result<()> {
    let s = path.to_str().ok_or_else(invalid)?;
    if !path.is_absolute()
        || s.as_bytes().get(1..3) != Some(b":\\")
        || !s.as_bytes()[0].is_ascii_alphabetic()
        || s[2..].contains(':')
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(invalid());
    }
    let root = wide(Path::new(&s[..3]));
    // SAFETY: NUL-terminated drive root. Enroll a fixed local drive only.
    if unsafe { GetDriveTypeW(root.as_ptr()) } != 3 {
        return Err(invalid());
    }
    frcm_core::snapshot::reject_links(path)
}
pub(super) fn base() -> io::Result<PathBuf> {
    // Use the native machine setting. Never accept a per-user environment override.
    let key = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(r"SOFTWARE\Microsoft\Windows\CurrentVersion")?;
    let folder = PathBuf::from(key.get_value::<String, _>("ProgramFilesDir")?);
    local(&folder)?;
    Ok(folder)
}
pub(super) fn create(dir: &Path) -> io::Result<()> {
    local(dir)?;
    // SAFETY: create exclusively with a protected ACL from the very first
    // open. Only SYSTEM and Administrators have access. No inherited ACEs.
    unsafe {
        let mut sd = null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide(Path::new(ACL)).as_ptr(),
            1,
            &mut sd,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let _sd = Local(sd);
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        if CreateDirectoryW(wide(dir).as_ptr(), &sa) == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    if let Err(e) = verify(dir) {
        let _ = std::fs::remove_dir(dir);
        return Err(e);
    }
    Ok(())
}
pub(super) fn verify(dir: &Path) -> io::Result<()> {
    local(dir)?;
    if !dir.is_dir() {
        return Err(invalid());
    }
    // SAFETY: aligned security descriptor storage. Fail closed if oversized
    // or if the expected owner or the protected DACL changed.
    unsafe {
        let info = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
        let mut buf = [0usize; 512];
        let mut used = 0;
        let sd = buf.as_mut_ptr().cast();
        if GetFileSecurityW(
            wide(dir).as_ptr(),
            info,
            sd,
            std::mem::size_of_val(&buf) as u32,
            &mut used,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut s = null_mut();
        if ConvertSecurityDescriptorToStringSecurityDescriptorW(sd, 1, info, &mut s, null_mut())
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        let _memory = Local(s.cast());
        let n = windows_sys::Win32::Globalization::lstrlenW(s);
        let got =
            String::from_utf16(std::slice::from_raw_parts(s, n as usize)).map_err(|_| invalid())?;
        if got != ACL {
            return Err(io::Error::other(
                "守护目录权限异常 / Check guard folder permissions",
            ));
        }
    }
    Ok(())
}
