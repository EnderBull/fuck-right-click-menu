use frcm_core::{MutationError, SendToStore};
use std::path::{Path, PathBuf};

/// Real Windows implementation of `SendToStore` operating on
/// `%APPDATA%\Microsoft\Windows\SendTo`.
#[derive(Debug, Default, Clone, Copy)]
pub struct WinSendToStore;

impl WinSendToStore {
    fn verify(&self, p: &Path) -> Result<(), MutationError> {
        let dir = self.sendto_dir()?;
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let base = name
            .split('.')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_uppercase();
        if p.parent() != Some(dir.as_path())
            || name.is_empty()
            || name.contains(['\0', ':'])
            || name.ends_with(['.', ' '])
            || name.eq_ignore_ascii_case("desktop.ini")
            || matches!(base.as_str(), "AUX" | "CON" | "NUL" | "PRN")
            || ((base.starts_with("COM") || base.starts_with("LPT")) && base.len() == 4)
        {
            return Err(MutationError::RegistryError("Unsafe SendTo target".into()));
        }
        frcm_core::snapshot::reject_links(p)
            .map_err(|e| MutationError::RegistryError(e.to_string()))?;
        let err = |e: std::io::Error| MutationError::RegistryError(e.to_string());
        if p.try_exists().map_err(err)?
            && p.canonicalize().map_err(err)?.parent()
                != Some(dir.canonicalize().map_err(err)?.as_path())
        {
            return Err(MutationError::RegistryError("SendTo path mismatch".into()));
        }
        Ok(())
    }

    pub fn new() -> Self {
        Self
    }
}

impl SendToStore for WinSendToStore {
    fn sendto_dir(&self) -> Result<PathBuf, MutationError> {
        #[link(name = "shell32")]
        extern "system" {
            fn SHGetFolderPathW(
                hwnd: isize,
                csidl: i32,
                token: isize,
                flags: u32,
                path: *mut u16,
            ) -> i32;
        }
        let mut buf = [0u16; 260];
        // SAFETY: MAX_PATH output buffer, current user, CSIDL_SENDTO without CREATE.
        if unsafe { SHGetFolderPathW(0, 9, 0, 0, buf.as_mut_ptr()) } != 0 {
            return Err(MutationError::RegistryError("SendTo unavailable".into()));
        }
        let n = buf.iter().position(|&x| x == 0).unwrap_or(buf.len());
        let dir = PathBuf::from(
            String::from_utf16(&buf[..n])
                .map_err(|e| MutationError::RegistryError(e.to_string()))?,
        );
        if !dir.is_absolute() || !dir.is_dir() {
            return Err(MutationError::RegistryError("SendTo unavailable".into()));
        }
        frcm_core::snapshot::reject_links(&dir)
            .map_err(|e| MutationError::RegistryError(e.to_string()))?;
        Ok(dir)
    }

    fn is_hidden(&self, path: &Path) -> Result<bool, MutationError> {
        self.verify(path)?;
        #[cfg(windows)]
        {
            win_impl::get_file_hidden(path)
        }
        #[cfg(not(windows))]
        {
            let _ = path;
            Ok(false)
        }
    }

    fn set_hidden(&mut self, path: &Path, hidden: bool) -> Result<(), MutationError> {
        self.verify(path)?;
        #[cfg(windows)]
        {
            win_impl::set_file_hidden(path, hidden)
        }
        #[cfg(not(windows))]
        {
            let _ = (path, hidden);
            Ok(())
        }
    }

    fn read_file(&self, path: &Path) -> Result<Option<Vec<u8>>, MutationError> {
        self.verify(path)?;
        if !path
            .try_exists()
            .map_err(|e| MutationError::RegistryError(e.to_string()))?
        {
            return Ok(None);
        }
        std::fs::read(path)
            .map(Some)
            .map_err(|e| MutationError::RegistryError(format!("读取 SendTo 文件失败: {e}")))
    }

    fn write_file(&mut self, path: &Path, bytes: &[u8]) -> Result<(), MutationError> {
        self.verify(path)?;
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        frcm_core::snapshot::atomic_write(path, bytes, true)
            .map_err(|e| MutationError::RegistryError(format!("写入 SendTo 文件失败: {e}")))
    }

    fn remove_file(&mut self, path: &Path) -> Result<(), MutationError> {
        self.verify(path)?;
        if path
            .try_exists()
            .map_err(|e| MutationError::RegistryError(e.to_string()))?
        {
            std::fs::remove_file(path)
                .map_err(|e| MutationError::RegistryError(format!("删除 SendTo 文件失败: {e}")))?;
        }
        Ok(())
    }

    fn create_shortcut(
        &mut self,
        lnk_path: &Path,
        target_path: &str,
        arguments: &str,
    ) -> Result<(), MutationError> {
        self.verify(lnk_path)?;
        #[cfg(windows)]
        {
            win_impl::create_shell_link(lnk_path, target_path, arguments)
        }
        #[cfg(not(windows))]
        {
            let _ = (lnk_path, target_path, arguments);
            Err(MutationError::UnsupportedAction {
                reason: "仅支持在 Windows 上创建 .lnk 快捷方式".to_string(),
            })
        }
    }
}

/// Opens a native Windows file picker (`GetOpenFileNameW`) with `OFN_NOCHANGEDIR`.
pub fn browse_file_dialog(title: &str, filter_pairs: &[(&str, &str)]) -> Option<String> {
    #[cfg(windows)]
    {
        win_impl::open_file_dialog(title, filter_pairs)
    }
    #[cfg(not(windows))]
    {
        let _ = (title, filter_pairs);
        None
    }
}

/// Opens a native Windows file save dialog (`GetSaveFileNameW`) with `OFN_OVERWRITEPROMPT | OFN_NOCHANGEDIR`.
pub fn save_file_dialog(
    title: &str,
    default_name: &str,
    default_ext: &str,
    filter_pairs: &[(&str, &str)],
) -> Option<String> {
    #[cfg(windows)]
    {
        win_impl::save_file_dialog_impl(title, default_name, default_ext, filter_pairs)
    }
    #[cfg(not(windows))]
    {
        let _ = (title, default_name, default_ext, filter_pairs);
        None
    }
}

#[cfg(windows)]
mod win_impl {
    use super::*;
    use std::ffi::c_void;
    use windows_sys::core::{GUID, HRESULT, PCWSTR};
    use windows_sys::Win32::Foundation::{BOOL, HWND};
    use windows_sys::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };

    const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x0000_0002;
    const OFN_OVERWRITEPROMPT: u32 = 0x0000_0002;
    const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
    const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
    const OFN_NOCHANGEDIR: u32 = 0x0000_0008;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileAttributesW(lp_file_name: PCWSTR) -> u32;
        fn SetFileAttributesW(lp_file_name: PCWSTR, dw_file_attributes: u32) -> BOOL;
    }

    #[repr(C)]
    struct OpenFileNameW {
        l_struct_size: u32,
        hwnd_owner: HWND,
        h_instance: *mut c_void,
        lpstr_filter: PCWSTR,
        lpstr_custom_filter: *mut u16,
        n_max_cust_filter: u32,
        n_filter_index: u32,
        lpstr_file: *mut u16,
        n_max_file: u32,
        lpstr_file_title: *mut u16,
        n_max_file_title: u32,
        lpstr_initial_dir: PCWSTR,
        lpstr_title: PCWSTR,
        flags: u32,
        n_file_offset: u16,
        n_file_extension: u16,
        lpstr_def_ext: PCWSTR,
        l_cust_data: isize,
        lpfn_hook: *const c_void,
        lp_template_name: PCWSTR,
        pv_reserved: *mut c_void,
        dw_reserved: u32,
        flags_ex: u32,
    }

    #[link(name = "comdlg32")]
    extern "system" {
        fn GetOpenFileNameW(lpofn: *mut OpenFileNameW) -> BOOL;
        fn GetSaveFileNameW(lpofn: *mut OpenFileNameW) -> BOOL;
    }

    // CLSID_ShellLink = {00021401-0000-0000-C000-000000000046}
    const CLSID_SHELL_LINK: GUID = GUID {
        data1: 0x0002_1401,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
    };

    // IID_IShellLinkW = {000214F9-0000-0000-C000-000000000046}
    const IID_ISHELL_LINK_W: GUID = GUID {
        data1: 0x0002_14F9,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
    };

    // IID_IPersistFile = {0000010B-0000-0000-C000-000000000046}
    const IID_IPERSIST_FILE: GUID = GUID {
        data1: 0x0000_010B,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
    };

    #[repr(C)]
    struct IUnknownVtbl {
        query_interface:
            unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
    }

    #[repr(C)]
    struct IShellLinkWVtbl {
        base: IUnknownVtbl,
        get_path: *const c_void,
        get_id_list: *const c_void,
        set_id_list: *const c_void,
        get_description: *const c_void,
        set_description: unsafe extern "system" fn(*mut c_void, PCWSTR) -> HRESULT,
        get_working_directory: *const c_void,
        set_working_directory: unsafe extern "system" fn(*mut c_void, PCWSTR) -> HRESULT,
        get_arguments: *const c_void,
        set_arguments: unsafe extern "system" fn(*mut c_void, PCWSTR) -> HRESULT,
        get_hotkey: *const c_void,
        set_hotkey: *const c_void,
        get_show_cmd: *const c_void,
        set_show_cmd: *const c_void,
        get_icon_location: *const c_void,
        set_icon_location: *const c_void,
        set_relative_path: *const c_void,
        resolve: *const c_void,
        set_path: unsafe extern "system" fn(*mut c_void, PCWSTR) -> HRESULT,
    }

    #[repr(C)]
    struct IPersistFileVtbl {
        base: IUnknownVtbl,
        get_class_id: *const c_void,
        is_dirty: *const c_void,
        load: *const c_void,
        save: unsafe extern "system" fn(*mut c_void, PCWSTR, BOOL) -> HRESULT,
        save_completed: *const c_void,
        get_cur_file: *const c_void,
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn release_com(ptr: *mut c_void) {
        if !ptr.is_null() {
            let vtbl = *(ptr as *const *const IUnknownVtbl);
            ((*vtbl).release)(ptr);
        }
    }

    pub fn get_file_hidden(path: &Path) -> Result<bool, MutationError> {
        let wide = to_wide(&path.to_string_lossy());
        let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
        if attrs == INVALID_FILE_ATTRIBUTES {
            return Err(MutationError::RegistryError(format!(
                "无法读取文件属性: {}",
                path.display()
            )));
        }
        Ok((attrs & FILE_ATTRIBUTE_HIDDEN) != 0)
    }

    pub fn set_file_hidden(path: &Path, hidden: bool) -> Result<(), MutationError> {
        let wide = to_wide(&path.to_string_lossy());
        let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
        if attrs == INVALID_FILE_ATTRIBUTES {
            return Err(MutationError::RegistryError(format!(
                "找不到目标文件: {}",
                path.display()
            )));
        }
        let next = if hidden {
            attrs | FILE_ATTRIBUTE_HIDDEN
        } else {
            attrs & !FILE_ATTRIBUTE_HIDDEN
        };
        let ok = unsafe { SetFileAttributesW(wide.as_ptr(), next) };
        if ok == 0 {
            return Err(MutationError::RegistryError(format!(
                "设置文件隐藏属性失败: {}",
                path.display()
            )));
        }
        Ok(())
    }

    pub fn create_shell_link(
        lnk_path: &Path,
        target_path: &str,
        arguments: &str,
    ) -> Result<(), MutationError> {
        if let Some(parent) = lnk_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let hr_init = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        if hr_init < 0 {
            return Err(MutationError::RegistryError(
                "COM initialization failed".into(),
            ));
        }
        let need_uninit = hr_init >= 0;

        let res = (|| -> Result<(), MutationError> {
            let mut link_ptr: *mut c_void = std::ptr::null_mut();
            let hr = unsafe {
                CoCreateInstance(
                    &CLSID_SHELL_LINK,
                    std::ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &IID_ISHELL_LINK_W,
                    &mut link_ptr,
                )
            };
            if hr < 0 || link_ptr.is_null() {
                return Err(MutationError::RegistryError(format!(
                    "创建 IShellLinkW 实例失败 (HRESULT 0x{hr:08X})"
                )));
            }

            let target_w = to_wide(target_path.trim().trim_matches('"'));
            let hr_path = unsafe {
                let vtbl = *(link_ptr as *const *const IShellLinkWVtbl);
                ((*vtbl).set_path)(link_ptr, target_w.as_ptr())
            };
            if hr_path < 0 {
                unsafe { release_com(link_ptr) };
                return Err(MutationError::RegistryError(format!(
                    "设置快捷方式目标路径失败 (HRESULT 0x{hr_path:08X})"
                )));
            }

            if !arguments.trim().is_empty() {
                let args_w = to_wide(arguments.trim());
                let hr = unsafe {
                    let vtbl = *(link_ptr as *const *const IShellLinkWVtbl);
                    ((*vtbl).set_arguments)(link_ptr, args_w.as_ptr())
                };
                if hr < 0 {
                    unsafe { release_com(link_ptr) };
                    return Err(MutationError::RegistryError(format!(
                        "ShellLink set_arguments failed (0x{hr:08X})"
                    )));
                }
            }

            if let Some(parent_dir) = Path::new(target_path.trim().trim_matches('"')).parent() {
                if parent_dir.is_dir() {
                    let wd_w = to_wide(&parent_dir.to_string_lossy());
                    let hr = unsafe {
                        let vtbl = *(link_ptr as *const *const IShellLinkWVtbl);
                        ((*vtbl).set_working_directory)(link_ptr, wd_w.as_ptr())
                    };
                    if hr < 0 {
                        unsafe { release_com(link_ptr) };
                        return Err(MutationError::RegistryError(format!(
                            "ShellLink set_working_directory failed (0x{hr:08X})"
                        )));
                    }
                }
            }

            let mut pf_ptr: *mut c_void = std::ptr::null_mut();
            let hr_qi = unsafe {
                let vtbl = *(link_ptr as *const *const IUnknownVtbl);
                ((*vtbl).query_interface)(link_ptr, &IID_IPERSIST_FILE, &mut pf_ptr)
            };
            if hr_qi < 0 || pf_ptr.is_null() {
                unsafe { release_com(link_ptr) };
                return Err(MutationError::RegistryError(format!(
                    "获取 IPersistFile 失败 (HRESULT 0x{hr_qi:08X})"
                )));
            }

            let lnk_w = to_wide(&lnk_path.to_string_lossy());
            let hr_save = unsafe {
                let vtbl = *(pf_ptr as *const *const IPersistFileVtbl);
                ((*vtbl).save)(pf_ptr, lnk_w.as_ptr(), 1)
            };
            unsafe {
                release_com(pf_ptr);
                release_com(link_ptr);
            }
            if hr_save < 0 {
                return Err(MutationError::RegistryError(format!(
                    "保存 .lnk 快捷方式失败 (HRESULT 0x{hr_save:08X})"
                )));
            }
            Ok(())
        })();

        if need_uninit {
            unsafe { CoUninitialize() };
        }
        res
    }

    pub fn open_file_dialog(title: &str, filter_pairs: &[(&str, &str)]) -> Option<String> {
        let mut filter_w: Vec<u16> = Vec::new();
        for (label, pattern) in filter_pairs {
            filter_w.extend(label.encode_utf16());
            filter_w.push(0);
            filter_w.extend(pattern.encode_utf16());
            filter_w.push(0);
        }
        filter_w.push(0);

        let title_w = to_wide(title);
        let mut file_buf = vec![0u16; 1024];

        let mut ofn = OpenFileNameW {
            l_struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
            hwnd_owner: std::ptr::null_mut(),
            h_instance: std::ptr::null_mut(),
            lpstr_filter: filter_w.as_ptr(),
            lpstr_custom_filter: std::ptr::null_mut(),
            n_max_cust_filter: 0,
            n_filter_index: 1,
            lpstr_file: file_buf.as_mut_ptr(),
            n_max_file: file_buf.len() as u32,
            lpstr_file_title: std::ptr::null_mut(),
            n_max_file_title: 0,
            lpstr_initial_dir: std::ptr::null(),
            lpstr_title: title_w.as_ptr(),
            flags: OFN_PATHMUSTEXIST | OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR,
            n_file_offset: 0,
            n_file_extension: 0,
            lpstr_def_ext: std::ptr::null(),
            l_cust_data: 0,
            lpfn_hook: std::ptr::null(),
            lp_template_name: std::ptr::null(),
            pv_reserved: std::ptr::null_mut(),
            dw_reserved: 0,
            flags_ex: 0,
        };

        let ok = unsafe { GetOpenFileNameW(&mut ofn) };
        if ok != 0 {
            let len = file_buf
                .iter()
                .position(|&u| u == 0)
                .unwrap_or(file_buf.len());
            let selected = String::from_utf16_lossy(&file_buf[..len]);
            (!selected.trim().is_empty()).then_some(selected)
        } else {
            None
        }
    }

    pub fn save_file_dialog_impl(
        title: &str,
        default_name: &str,
        default_ext: &str,
        filter_pairs: &[(&str, &str)],
    ) -> Option<String> {
        let mut filter_w: Vec<u16> = Vec::new();
        for (label, pattern) in filter_pairs {
            filter_w.extend(label.encode_utf16());
            filter_w.push(0);
            filter_w.extend(pattern.encode_utf16());
            filter_w.push(0);
        }
        filter_w.push(0);

        let title_w = to_wide(title);
        let def_ext_w = to_wide(default_ext);
        let mut file_buf = vec![0u16; 1024];
        for (i, u) in default_name
            .encode_utf16()
            .take(file_buf.len() - 1)
            .enumerate()
        {
            file_buf[i] = u;
        }

        let mut ofn = OpenFileNameW {
            l_struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
            hwnd_owner: std::ptr::null_mut(),
            h_instance: std::ptr::null_mut(),
            lpstr_filter: filter_w.as_ptr(),
            lpstr_custom_filter: std::ptr::null_mut(),
            n_max_cust_filter: 0,
            n_filter_index: 1,
            lpstr_file: file_buf.as_mut_ptr(),
            n_max_file: file_buf.len() as u32,
            lpstr_file_title: std::ptr::null_mut(),
            n_max_file_title: 0,
            lpstr_initial_dir: std::ptr::null(),
            lpstr_title: title_w.as_ptr(),
            flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
            n_file_offset: 0,
            n_file_extension: 0,
            lpstr_def_ext: def_ext_w.as_ptr(),
            l_cust_data: 0,
            lpfn_hook: std::ptr::null(),
            lp_template_name: std::ptr::null(),
            pv_reserved: std::ptr::null_mut(),
            dw_reserved: 0,
            flags_ex: 0,
        };

        let ok = unsafe { GetSaveFileNameW(&mut ofn) };
        if ok != 0 {
            let len = file_buf
                .iter()
                .position(|&u| u == 0)
                .unwrap_or(file_buf.len());
            let selected = String::from_utf16_lossy(&file_buf[..len]);
            (!selected.trim().is_empty()).then_some(selected)
        } else {
            None
        }
    }
}
