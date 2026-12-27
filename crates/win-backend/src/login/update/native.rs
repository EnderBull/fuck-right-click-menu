use super::*;
use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt};
use windows_sys::{
    w,
    Win32::{Storage::FileSystem::*, UI::WindowsAndMessaging::*},
};

pub(super) fn pin_dirs(path: &Path) -> io::Result<Vec<fs::File>> {
    security::local(path)?;
    let mut handles = vec![];
    for dir in path
        .ancestors()
        .skip(1)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        use std::os::windows::fs::MetadataExt;
        let f = fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(dir)?;
        let meta = f.metadata()?;
        if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid());
        }
        handles.push(f);
    }
    Ok(handles)
}
pub(super) fn lock_image(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

/// A compatibility check, not a signature. The only update payload is the
/// elevated, interactive process itself; never start an old or selected file.
pub(super) fn version(path: &Path) -> io::Result<String> {
    let wide = path
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    // SAFETY: wide is NUL-terminated. Version APIs borrow a bounded writable
    // buffer. Only read complete UTF-16 strings contained in that buffer.
    unsafe {
        let size = GetFileVersionInfoSizeW(wide.as_ptr(), std::ptr::null_mut());
        if size == 0 || size > 1024 * 1024 {
            return Err(invalid());
        }
        let mut buf = vec![0u32; (size as usize).div_ceil(4)];
        if GetFileVersionInfoW(wide.as_ptr(), 0, size, buf.as_mut_ptr().cast()) == 0 {
            return Err(invalid());
        }
        let string = |key| {
            let mut value = std::ptr::null_mut();
            let mut len = 0;
            if VerQueryValueW(buf.as_ptr().cast(), key, &mut value, &mut len) == 0
                || len == 0
                || len > 128
                || (value as usize) % 2 != 0
                || (value as usize) < buf.as_ptr() as usize
                || (value as usize).saturating_add(2 * len as usize)
                    > buf.as_ptr() as usize + size as usize
            {
                return Err(invalid());
            }
            let text = std::slice::from_raw_parts(value.cast::<u16>(), len as usize);
            String::from_utf16(text.strip_suffix(&[0]).ok_or_else(invalid)?).map_err(|_| invalid())
        };
        if string(w!("\\StringFileInfo\\000004b0\\ProductName"))? != "Fuck Right-Click Menu" {
            return Err(invalid());
        }
        string(w!("\\StringFileInfo\\000004b0\\FileVersion"))
    }
}

pub(super) fn dialog(text: &str, flags: u32) -> i32 {
    let wide = text.encode_utf16().chain([0]).collect::<Vec<_>>();
    // SAFETY: modal Win32 dialog consumes both terminated strings synchronously.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            wide.as_ptr(),
            w!("Fuck Right-Click Menu"),
            flags | MB_SETFOREGROUND,
        )
    }
}
