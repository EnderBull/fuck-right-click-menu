pub mod com_probe;
pub mod icon_extract;
pub mod login;
pub mod menu_check;
pub mod resident;
pub mod sendto_win;
pub mod source;
pub mod work_area;

pub use com_probe::{
    collect_probe_targets, probe_com_metadata_in_current_process,
    probe_com_titles_in_current_process, ComProbeResult, ComTitleProbeTarget,
};
pub use icon_extract::{extract_icons_for_entries, IconPayload};
pub use sendto_win::{browse_file_dialog, save_file_dialog, WinSendToStore};

use frcm_core::{
    KeyTreeSnapshot, MutationError, RegistryHive, RegistryStore, RegistryValue, RegistryView,
    SendToEntryInfo, SystemEnvView,
};
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::Path;
use std::process::Command;
use winreg::enums::{RegType, KEY_READ, KEY_WRITE};
use winreg::{RegKey, RegValue, HKEY};

/// Strictly read-only Windows Registry implementation.
/// Every handle is opened exclusively with `KEY_READ`.
#[derive(Debug, Default, Clone, Copy)]
pub struct WinRegistryView;

impl WinRegistryView {
    pub fn new() -> Self {
        Self
    }

    fn root_hkey(hive: RegistryHive) -> HKEY {
        match hive {
            RegistryHive::Hkcr => winreg::enums::HKEY_CLASSES_ROOT,
            RegistryHive::Hkcu => winreg::enums::HKEY_CURRENT_USER,
            RegistryHive::Hklm => winreg::enums::HKEY_LOCAL_MACHINE,
        }
    }

    fn open_readonly(hive: RegistryHive, path: &str) -> Option<RegKey> {
        let root = RegKey::predef(Self::root_hkey(hive));
        let trimmed = path.trim_matches('\\');
        if trimmed.is_empty() {
            Some(root)
        } else {
            root.open_subkey_with_flags(trimmed, KEY_READ).ok()
        }
    }
}

impl RegistryView for WinRegistryView {
    fn key_exists(&self, hive: RegistryHive, path: &str) -> bool {
        Self::open_readonly(hive, path).is_some()
    }

    fn subkeys(&self, hive: RegistryHive, path: &str) -> Vec<String> {
        let Some(key) = Self::open_readonly(hive, path) else {
            return Vec::new();
        };
        key.enum_keys().filter_map(Result::ok).collect()
    }

    fn value_string(&self, hive: RegistryHive, path: &str, name: &str) -> Option<String> {
        let key = Self::open_readonly(hive, path)?;
        key.get_value::<String, _>(name).ok()
    }

    fn value_exists(&self, hive: RegistryHive, path: &str, name: &str) -> bool {
        let Some(key) = Self::open_readonly(hive, path) else {
            return false;
        };
        key.get_raw_value(name).is_ok()
    }

    fn value_names(&self, hive: RegistryHive, path: &str) -> Vec<String> {
        let Some(key) = Self::open_readonly(hive, path) else {
            return Vec::new();
        };
        key.enum_values()
            .filter_map(Result::ok)
            .map(|(name, _)| name)
            .collect()
    }
}

/// Mutable Windows Registry store used strictly behind `MutationEngine` snapshot guards.
#[derive(Debug, Default, Clone, Copy)]
pub struct WinRegistryStore;

impl WinRegistryStore {
    pub fn new() -> Self {
        Self
    }

    fn root_key(hive: RegistryHive) -> RegKey {
        RegKey::predef(WinRegistryView::root_hkey(hive))
    }

    fn open_write(hive: RegistryHive, path: &str) -> Result<RegKey, MutationError> {
        let trimmed = path.trim_matches('\\');
        if trimmed.is_empty() {
            return Err(MutationError::ProtectedRootKey {
                path: path.to_string(),
            });
        }
        Self::root_key(hive)
            .open_subkey_with_flags(trimmed, KEY_WRITE | KEY_READ)
            .map_err(|e| {
                MutationError::RegistryError(format!(
                    "无法打开写入句柄 {}\\{}: {e}",
                    hive.prefix(),
                    trimmed
                ))
            })
    }
}

impl RegistryView for WinRegistryStore {
    fn key_exists(&self, hive: RegistryHive, path: &str) -> bool {
        WinRegistryView.key_exists(hive, path)
    }

    fn subkeys(&self, hive: RegistryHive, path: &str) -> Vec<String> {
        WinRegistryView.subkeys(hive, path)
    }

    fn value_string(&self, hive: RegistryHive, path: &str, name: &str) -> Option<String> {
        WinRegistryView.value_string(hive, path, name)
    }

    fn value_exists(&self, hive: RegistryHive, path: &str, name: &str) -> bool {
        WinRegistryView.value_exists(hive, path, name)
    }

    fn value_names(&self, hive: RegistryHive, path: &str) -> Vec<String> {
        WinRegistryView.value_names(hive, path)
    }
}

impl RegistryStore for WinRegistryStore {
    fn live_report(&self) -> frcm_core::ScanReport {
        frcm_core::ContextMenuScanner::new(self, &WinSystemEnv::new()).scan_all()
    }
    fn checked_exists(&self, h: RegistryHive, p: &str) -> Result<bool, MutationError> {
        match Self::root_key(h).open_subkey_with_flags(p, KEY_READ) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(MutationError::RegistryError(e.to_string())),
        }
    }
    fn checked_value(
        &self,
        h: RegistryHive,
        p: &str,
        n: &str,
    ) -> Result<Option<RegistryValue>, MutationError> {
        match Self::root_key(h)
            .open_subkey_with_flags(p, KEY_READ)
            .and_then(|k| k.get_raw_value(n))
        {
            Ok(v) => Ok(Some(raw_to_registry_value(&v))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(MutationError::RegistryError(e.to_string())),
        }
    }

    fn get_value(&self, hive: RegistryHive, path: &str, name: &str) -> Option<RegistryValue> {
        let key = WinRegistryView::open_readonly(hive, path)?;
        let raw = key.get_raw_value(name).ok()?;
        Some(raw_to_registry_value(&raw))
    }

    fn create_key(&mut self, hive: RegistryHive, path: &str) -> Result<(), MutationError> {
        let trimmed = path.trim_matches('\\');
        if trimmed.is_empty() {
            return Err(MutationError::ProtectedRootKey {
                path: path.to_string(),
            });
        }
        Self::root_key(hive).create_subkey(trimmed).map_err(|e| {
            MutationError::RegistryError(format!(
                "创建注册表键失败 {}\\{}: {e}",
                hive.prefix(),
                trimmed
            ))
        })?;
        Ok(())
    }

    fn set_value(
        &mut self,
        hive: RegistryHive,
        path: &str,
        name: &str,
        value: &RegistryValue,
    ) -> Result<(), MutationError> {
        let trimmed = path.trim_matches('\\');
        if trimmed.is_empty() {
            return Err(MutationError::ProtectedRootKey {
                path: path.to_string(),
            });
        }
        let (key, _) = Self::root_key(hive).create_subkey(trimmed).map_err(|e| {
            MutationError::RegistryError(format!(
                "创建或打开注册表键失败 {}\\{}: {e}",
                hive.prefix(),
                trimmed
            ))
        })?;
        let raw = registry_value_to_raw(value);
        key.set_raw_value(name, &raw).map_err(|e| {
            MutationError::RegistryError(format!(
                "写入键值失败 {}\\{} [{}]: {e}",
                hive.prefix(),
                trimmed,
                name
            ))
        })
    }

    fn delete_value(
        &mut self,
        hive: RegistryHive,
        path: &str,
        name: &str,
    ) -> Result<(), MutationError> {
        let key = match Self::open_write(hive, path) {
            Ok(k) => k,
            Err(_) if !self.checked_exists(hive, path)? => return Ok(()),
            Err(e) => return Err(e),
        };
        match key.delete_value(name) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(MutationError::RegistryError(format!(
                "删除键值失败 {}\\{} [{}]: {e}",
                hive.prefix(),
                path,
                name
            ))),
        }
    }

    fn delete_key_tree(&mut self, hive: RegistryHive, path: &str) -> Result<(), MutationError> {
        let trimmed = path.trim_matches('\\');
        if trimmed.is_empty() {
            return Err(MutationError::ProtectedRootKey {
                path: path.to_string(),
            });
        }
        match Self::root_key(hive).delete_subkey_all(trimmed) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(MutationError::RegistryError(format!(
                "删除键树失败 {}\\{}: {e}",
                hive.prefix(),
                trimmed
            ))),
        }
    }

    fn snapshot_key_tree(
        &self,
        hive: RegistryHive,
        path: &str,
    ) -> Result<Option<KeyTreeSnapshot>, MutationError> {
        let trimmed = path.trim_matches('\\');
        let root = Self::root_key(hive);
        let key = if trimmed.is_empty() {
            root
        } else {
            match root.open_subkey_with_flags(trimmed, KEY_READ) {
                Ok(k) => k,
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
                Err(e) => {
                    return Err(MutationError::RegistryError(format!(
                        "备份读取注册表键失败 {}\\{}: {e}",
                        hive.prefix(),
                        trimmed
                    )));
                }
            }
        };

        let mut values = BTreeMap::new();
        for item in key.enum_values() {
            let (name, raw) = item.map_err(|e| {
                MutationError::RegistryError(format!(
                    "备份枚举键值失败 {}\\{}: {e}",
                    hive.prefix(),
                    trimmed
                ))
            })?;
            values.insert(name, raw_to_registry_value(&raw));
        }

        let mut subkeys = BTreeMap::new();
        for child_res in key.enum_keys() {
            let child = child_res.map_err(|e| {
                MutationError::RegistryError(format!(
                    "备份枚举子键失败 {}\\{}: {e}",
                    hive.prefix(),
                    trimmed
                ))
            })?;
            let child_path = if trimmed.is_empty() {
                child.clone()
            } else {
                format!(r"{trimmed}\{child}")
            };
            if let Some(child_tree) = self.snapshot_key_tree(hive, &child_path)? {
                subkeys.insert(child, child_tree);
            }
        }

        Ok(Some(KeyTreeSnapshot {
            hive,
            path: trimmed.to_string(),
            values,
            subkeys,
        }))
    }

    fn restore_key_tree(&mut self, snapshot: &KeyTreeSnapshot) -> Result<(), MutationError> {
        self.create_key(snapshot.hive, &snapshot.path)?;
        for (name, val) in &snapshot.values {
            self.set_value(snapshot.hive, &snapshot.path, name, val)?;
        }
        for child in snapshot.subkeys.values() {
            self.restore_key_tree(child)?;
        }
        Ok(())
    }
}

fn decode_utf16le_nul_trimmed(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .collect();
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

fn encode_utf16le_nul(s: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity((s.len() + 1) * 2);
    for unit in s.encode_utf16().chain(std::iter::once(0u16)) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

fn reg_type_to_u32(t: &RegType) -> u32 {
    match t {
        RegType::REG_NONE => 0,
        RegType::REG_SZ => 1,
        RegType::REG_EXPAND_SZ => 2,
        RegType::REG_BINARY => 3,
        RegType::REG_DWORD => 4,
        RegType::REG_DWORD_BIG_ENDIAN => 5,
        RegType::REG_LINK => 6,
        RegType::REG_MULTI_SZ => 7,
        RegType::REG_RESOURCE_LIST => 8,
        RegType::REG_FULL_RESOURCE_DESCRIPTOR => 9,
        RegType::REG_RESOURCE_REQUIREMENTS_LIST => 10,
        RegType::REG_QWORD => 11,
    }
}

fn u32_to_reg_type(code: u32) -> RegType {
    match code {
        0 => RegType::REG_NONE,
        1 => RegType::REG_SZ,
        2 => RegType::REG_EXPAND_SZ,
        3 => RegType::REG_BINARY,
        4 => RegType::REG_DWORD,
        5 => RegType::REG_DWORD_BIG_ENDIAN,
        6 => RegType::REG_LINK,
        7 => RegType::REG_MULTI_SZ,
        8 => RegType::REG_RESOURCE_LIST,
        9 => RegType::REG_FULL_RESOURCE_DESCRIPTOR,
        10 => RegType::REG_RESOURCE_REQUIREMENTS_LIST,
        11 => RegType::REG_QWORD,
        _ => RegType::REG_BINARY,
    }
}

fn raw_to_registry_value(raw: &RegValue) -> RegistryValue {
    let v = decode_raw(raw);
    if registry_value_to_raw(&v).bytes == raw.bytes {
        v
    } else {
        RegistryValue::Binary {
            reg_type: reg_type_to_u32(&raw.vtype),
            bytes: raw.bytes.clone(),
        }
    }
}
fn decode_raw(raw: &RegValue) -> RegistryValue {
    match &raw.vtype {
        RegType::REG_SZ => RegistryValue::Sz(decode_utf16le_nul_trimmed(&raw.bytes)),
        RegType::REG_EXPAND_SZ => RegistryValue::ExpandSz(decode_utf16le_nul_trimmed(&raw.bytes)),
        RegType::REG_DWORD if raw.bytes.len() == 4 => RegistryValue::Dword(u32::from_le_bytes([
            raw.bytes[0],
            raw.bytes[1],
            raw.bytes[2],
            raw.bytes[3],
        ])),
        RegType::REG_QWORD if raw.bytes.len() == 8 => RegistryValue::Qword(u64::from_le_bytes([
            raw.bytes[0],
            raw.bytes[1],
            raw.bytes[2],
            raw.bytes[3],
            raw.bytes[4],
            raw.bytes[5],
            raw.bytes[6],
            raw.bytes[7],
        ])),
        RegType::REG_MULTI_SZ => {
            let units: Vec<u16> = raw
                .bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| u16::from_le_bytes(c))
                .collect();
            let mut lines = Vec::new();
            let mut start = 0usize;
            for (idx, &u) in units.iter().enumerate() {
                if u == 0 {
                    if idx == start {
                        break;
                    }
                    lines.push(String::from_utf16_lossy(&units[start..idx]));
                    start = idx + 1;
                }
            }
            RegistryValue::MultiSz(lines)
        }
        other => RegistryValue::Binary {
            reg_type: reg_type_to_u32(other),
            bytes: raw.bytes.clone(),
        },
    }
}

fn registry_value_to_raw(val: &RegistryValue) -> RegValue {
    match val {
        RegistryValue::Sz(s) => RegValue {
            bytes: encode_utf16le_nul(s),
            vtype: RegType::REG_SZ,
        },
        RegistryValue::ExpandSz(s) => RegValue {
            bytes: encode_utf16le_nul(s),
            vtype: RegType::REG_EXPAND_SZ,
        },
        RegistryValue::Dword(n) => RegValue {
            bytes: n.to_le_bytes().to_vec(),
            vtype: RegType::REG_DWORD,
        },
        RegistryValue::Qword(n) => RegValue {
            bytes: n.to_le_bytes().to_vec(),
            vtype: RegType::REG_QWORD,
        },
        RegistryValue::MultiSz(lines) => {
            let mut bytes = Vec::new();
            if lines.is_empty() {
                bytes.extend_from_slice(&[0, 0]);
            }
            for line in lines {
                bytes.extend_from_slice(&encode_utf16le_nul(line));
            }
            bytes.extend_from_slice(&0u16.to_le_bytes());
            RegValue {
                bytes,
                vtype: RegType::REG_MULTI_SZ,
            }
        }
        RegistryValue::Binary { reg_type, bytes } => RegValue {
            bytes: bytes.clone(),
            vtype: u32_to_reg_type(*reg_type),
        },
    }
}

/// Broadcasts lightweight `SHCNE_ASSOCCHANGED` to Windows Shell so static context menu
/// updates take effect immediately without restarting `explorer.exe`.
pub fn notify_shell_assoc_changed() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
        // SAFETY: Passing NULL pointers for SHCNE_ASSOCCHANGED + SHCNF_IDLIST is documented by Win32.
        unsafe {
            SHChangeNotify(
                SHCNE_ASSOCCHANGED as i32,
                SHCNF_IDLIST,
                std::ptr::null(),
                std::ptr::null(),
            );
        }
    }
}

fn system_windows_dir() -> Result<std::path::PathBuf, MutationError> {
    let mut buf = [0u16; 32768];
    let n = unsafe {
        windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW(
            buf.as_mut_ptr(),
            buf.len() as u32,
        )
    } as usize;
    if n == 0 || n >= buf.len() {
        return Err(MutationError::RegistryError(
            "Windows directory unavailable".into(),
        ));
    }
    Ok(std::path::PathBuf::from(String::from_utf16_lossy(
        &buf[..n],
    )))
}

/// Force restart only the current desktop's shell, after explicit confirmation.
pub fn restart_explorer() -> Result<(), MutationError> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(GetShellWindow(), &mut pid);
    }
    if pid == 0 {
        return Err(MutationError::RegistryError("Shell unavailable".into()));
    }
    let kill_status = Command::new(system_windows_dir()?.join(r"System32\taskkill.exe"))
        .args(["/F", "/PID", &pid.to_string()])
        .status()
        .map_err(|e| MutationError::RegistryError(format!("无法结束 explorer.exe: {e}")))?;

    if !kill_status.success() {
        return Err(MutationError::RegistryError(
            "结束 explorer.exe 返回非零状态".to_string(),
        ));
    }

    Command::new(system_windows_dir()?.join("explorer.exe"))
        .spawn()
        .map_err(|e| MutationError::RegistryError(format!("重新启动 explorer.exe 失败: {e}")))?;

    Ok(())
}

/// Detects whether Windows currently uses Dark mode for apps (`AppsUseLightTheme == 0`).
pub fn detect_windows_dark_theme() -> bool {
    let hkcu = RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    let Ok(key) = hkcu.open_subkey_with_flags(
        r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
        KEY_READ,
    ) else {
        return false;
    };
    let val: u32 = key.get_value("AppsUseLightTheme").unwrap_or(1);
    val == 0
}

/// Detects whether Windows "Animation effects" / client-area animations are disabled.
pub fn detect_windows_reduced_motion() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION,
        };
        let mut enabled: i32 = 1;
        // SAFETY: `enabled` is a valid aligned 32-bit BOOL out-parameter for SPI_GETCLIENTAREAANIMATION.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                (&mut enabled as *mut i32).cast(),
                0,
            )
        };
        if ok != 0 {
            return enabled == 0;
        }
        false
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Detects whether the active Windows UI language is Simplified/Traditional Chinese.
pub fn detect_windows_prefers_chinese() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;
        // Primary language ID 0x04 = LANG_CHINESE (0x0804 zh-CN, 0x0404 zh-TW, etc.)
        // SAFETY: Win32 query with no pointer arguments.
        let lang_id = unsafe { GetUserDefaultUILanguage() };
        (lang_id & 0x03FF) == 0x04
    }
    #[cfg(not(windows))]
    {
        true
    }
}

/// Fail closed for COM probing when token inspection fails.
pub fn is_process_elevated() -> bool {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY},
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return true;
        }
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut size = 0;
        let result = GetTokenInformation(
            token,
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        );
        CloseHandle(token);
        result == 0 || elevation.TokenIsElevated != 0
    }
}

/// Do not write Regedit's LastKey preference.
pub fn open_in_regedit(reg_path: &str) -> Result<(), MutationError> {
    let _ = reg_path;
    Command::new(system_windows_dir()?.join("regedit.exe"))
        .arg("-m")
        .spawn()
        .map_err(|e| MutationError::RegistryError(format!("启动 regedit.exe 失败: {e}")))?;
    Ok(())
}

/// Opens a local folder in Windows Explorer (or default file manager).
pub fn open_folder_in_explorer(path: &Path) -> Result<(), MutationError> {
    let _ = std::fs::create_dir_all(path);
    Command::new(system_windows_dir()?.join("explorer.exe"))
        .arg(path)
        .spawn()
        .map_err(|e| MutationError::RegistryError(format!("打开目录失败: {e}")))?;
    Ok(())
}

/// Opens an HTTPS/HTTP URL in the user's default web browser via Win32 `ShellExecuteW`
/// without flashing a console window.
pub fn open_url_in_browser(url: &str) -> Result<(), MutationError> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let op: Vec<u16> = "open\0".encode_utf16().collect();
        let target: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
        let rc = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        } as isize;
        if rc <= 32 {
            return Err(MutationError::RegistryError(format!(
                "无法打开浏览器链接 (ShellExecuteW rc={rc})"
            )));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = url;
        Ok(())
    }
}

/// Applies Windows 11 native rounded corners and subtle DWM drop shadow to the
/// current thread's frameless Slint window (safe no-op on Windows 10 or non-Windows).
pub fn apply_win11_frameless_style() {
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
        use windows_sys::Win32::UI::WindowsAndMessaging::{EnumThreadWindows, IsWindowVisible};

        #[repr(C)]
        struct Margins {
            cx_left_width: i32,
            cx_right_width: i32,
            cy_top_height: i32,
            cy_bottom_height: i32,
        }

        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentThreadId() -> u32;
        }
        #[link(name = "dwmapi")]
        extern "system" {
            fn DwmSetWindowAttribute(
                hwnd: HWND,
                dw_attribute: u32,
                pv_attribute: *const c_void,
                cb_attribute: u32,
            ) -> i32;
            fn DwmExtendFrameIntoClientArea(hwnd: HWND, p_mar_inset: *const Margins) -> i32;
        }

        unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            if IsWindowVisible(hwnd) != 0 {
                let target = lparam as *mut HWND;
                if !target.is_null() && (*target).is_null() {
                    *target = hwnd;
                    return 0;
                }
            }
            1
        }

        unsafe {
            let mut found: HWND = std::ptr::null_mut();
            let tid = GetCurrentThreadId();
            EnumThreadWindows(tid, Some(enum_cb), (&mut found as *mut HWND) as LPARAM);
            if !found.is_null() {
                // DWMWA_WINDOW_CORNER_PREFERENCE = 33, DWMWCP_ROUND = 2
                let pref: u32 = 2;
                let _ = DwmSetWindowAttribute(
                    found,
                    33,
                    (&pref as *const u32).cast::<c_void>(),
                    std::mem::size_of::<u32>() as u32,
                );
                // Subtle 1px DWM shadow without re-enabling the native title bar
                let margins = Margins {
                    cx_left_width: 0,
                    cx_right_width: 0,
                    cy_top_height: 0,
                    cy_bottom_height: 1,
                };
                let _ = DwmExtendFrameIntoClientArea(found, &margins);
            }
        }
    }
}

/// Copies UTF-8 text to the Windows clipboard via Win32 `CF_UNICODETEXT`.
pub fn copy_text_to_clipboard(text: &str) -> Result<(), MutationError> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::DataExchange::{
            CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
        };
        use windows_sys::Win32::System::Memory::{
            GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
        };
        use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let byte_len = wide.len() * std::mem::size_of::<u16>();

        // SAFETY: Standard Win32 clipboard sequence; GlobalAlloc memory ownership transfers to OS on SetClipboardData success.
        unsafe {
            #[link(name = "user32")]
            extern "system" {
                fn GetActiveWindow() -> *mut std::ffi::c_void;
            }
            #[link(name = "kernel32")]
            extern "system" {
                fn GlobalFree(mem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
            }
            let owner = GetActiveWindow();
            if owner.is_null() || OpenClipboard(owner) == 0 {
                return Err(MutationError::RegistryError(
                    "无法打开系统剪贴板".to_string(),
                ));
            }

            let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
            if hmem.is_null() {
                let _ = CloseClipboard();
                return Err(MutationError::RegistryError(
                    "剪贴板内存分配失败".to_string(),
                ));
            }
            let ptr = GlobalLock(hmem);
            if ptr.is_null() {
                GlobalFree(hmem);
                let _ = CloseClipboard();
                return Err(MutationError::RegistryError("剪贴板锁定失败".to_string()));
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr.cast::<u16>(), wide.len());
            GlobalUnlock(hmem);
            if EmptyClipboard() == 0 || SetClipboardData(CF_UNICODETEXT as u32, hmem).is_null() {
                GlobalFree(hmem);
                let _ = CloseClipboard();
                return Err(MutationError::RegistryError("写入剪贴板失败".to_string()));
            }
            let _ = CloseClipboard();
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = text;
        Ok(())
    }
}

/// Strictly read-only Windows system environment adapter.
#[derive(Debug, Default, Clone, Copy)]
pub struct WinSystemEnv;

impl WinSystemEnv {
    pub fn new() -> Self {
        Self
    }
}

impl SystemEnvView for WinSystemEnv {
    fn menu_labels(&self, sample: &str) -> Result<Vec<String>, String> {
        menu_check::labels(sample)
    }
    fn forget_arke_label(&self, label: &str) -> Result<String, String> {
        menu_check::forget(label)
    }
    fn resolve_indirect_string(&self, input: &str) -> Option<String> {
        #[cfg(windows)]
        {
            use windows_sys::Win32::UI::Shell::SHLoadIndirectString;

            let wide_in: Vec<u16> = input.encode_utf16().chain(std::iter::once(0)).collect();
            let mut buffer = vec![0u16; 512];
            // SAFETY: `wide_in` is NUL-terminated UTF-16 and `buffer` has valid writable length.
            let hr = unsafe {
                SHLoadIndirectString(
                    wide_in.as_ptr(),
                    buffer.as_mut_ptr(),
                    buffer.len() as u32,
                    std::ptr::null_mut(),
                )
            };
            if hr == 0 {
                let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
                let resolved = String::from_utf16_lossy(&buffer[..len]);
                if !resolved.trim().is_empty() {
                    return Some(resolved);
                }
            }
            None
        }
        #[cfg(not(windows))]
        {
            let _ = input;
            None
        }
    }

    fn expand_env_vars(&self, input: &str) -> String {
        if !input.contains('%') {
            return input.to_string();
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Environment::ExpandEnvironmentStringsW;

            let wide_in: Vec<u16> = input.encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: Querying required length with null output buffer is documented by Win32 API.
            let needed =
                unsafe { ExpandEnvironmentStringsW(wide_in.as_ptr(), std::ptr::null_mut(), 0) };
            if needed == 0 {
                return input.to_string();
            }
            let mut buffer = vec![0u16; needed as usize];
            // SAFETY: `buffer` has at least `needed` UTF-16 code units.
            let written =
                unsafe { ExpandEnvironmentStringsW(wide_in.as_ptr(), buffer.as_mut_ptr(), needed) };
            if written == 0 || written > needed {
                return input.to_string();
            }
            let len = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
            String::from_utf16_lossy(&buffer[..len])
        }
        #[cfg(not(windows))]
        {
            input.to_string()
        }
    }

    fn is_file(&self, path: &str) -> bool {
        Path::new(path).is_file()
    }
    fn path_exists(&self, path: &str) -> bool {
        Path::new(path).try_exists().unwrap_or(true)
    }

    fn read_text_file(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    fn list_sendto_entries(&self) -> Vec<SendToEntryInfo> {
        let Ok(sendto_dir) = frcm_core::SendToStore::sendto_dir(&WinSendToStore::new()) else {
            return Vec::new();
        };
        let Ok(read_dir) = std::fs::read_dir(sendto_dir) else {
            return Vec::new();
        };

        let mut out = Vec::new();
        for entry in read_dir.flatten() {
            let path = entry.path();
            if !path.is_file() || frcm_core::snapshot::reject_links(&path).is_err() {
                continue;
            }
            let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            #[cfg(windows)]
            let is_hidden = {
                use std::os::windows::fs::MetadataExt;
                const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
                entry
                    .metadata()
                    .map(|m| (m.file_attributes() & FILE_ATTRIBUTE_HIDDEN) != 0)
                    .unwrap_or(false)
            };
            #[cfg(not(windows))]
            let is_hidden = false;

            out.push(SendToEntryInfo {
                file_name: file_name.to_string(),
                full_path: path.to_string_lossy().into_owned(),
                is_hidden,
            });
        }
        out
    }
}

/// Generates a cryptographically strong 256-bit (64 hex chars) Bearer token using
/// Windows native `BCryptGenRandom` (`BCRYPT_USE_SYSTEM_PREFERRED_RNG`).
pub fn generate_secure_token_hex() -> String {
    let mut buf = [0u8; 32];
    #[cfg(windows)]
    {
        #[link(name = "bcrypt")]
        extern "system" {
            fn BCryptGenRandom(
                h_algorithm: *mut std::ffi::c_void,
                pb_buffer: *mut u8,
                cb_buffer: u32,
                dw_flags: u32,
            ) -> i32;
        }
        const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status != 0 {
            return String::new();
        }
    }
    #[cfg(not(windows))]
    {
        return String::new();
    }
    let mut hex = String::with_capacity(64);
    for b in buf {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use frcm_core::{FileSnapshotStore, RevertOp, SnapshotRecord, SnapshotStore};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempRegKeyGuard {
        path: String,
    }

    impl Drop for TempRegKeyGuard {
        fn drop(&mut self) {
            let mut store = WinRegistryStore::new();
            let _ = store.delete_key_tree(RegistryHive::Hkcu, &self.path);
        }
    }

    #[test]
    #[ignore = "writes HKCU; disposable VM only"]
    fn isolated_real_win32_registry_snapshot_delete_and_restore_roundtrip() {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let root_path = format!(
            r"Software\FuckRightClickMenu_Test_Isolated\run_{}_{}",
            std::process::id(),
            ts
        );
        let _guard = TempRegKeyGuard {
            path: root_path.clone(),
        };

        let item_path = format!(r"{root_path}\DemoVerb");
        let cmd_path = format!(r"{item_path}\command");

        let mut store = WinRegistryStore::new();
        store
            .set_value(
                RegistryHive::Hkcu,
                &item_path,
                "MUIVerb",
                &RegistryValue::Sz("隔离测试菜单".to_string()),
            )
            .expect("write sz");
        store
            .set_value(
                RegistryHive::Hkcu,
                &item_path,
                "Flags",
                &RegistryValue::Dword(0x1234),
            )
            .expect("write dword");
        store
            .set_value(
                RegistryHive::Hkcu,
                &item_path,
                "RawBytes",
                &RegistryValue::Binary {
                    reg_type: 3,
                    bytes: vec![0xDE, 0xAD, 0xBE, 0xEF],
                },
            )
            .expect("write binary");
        store
            .set_value(
                RegistryHive::Hkcu,
                &cmd_path,
                "",
                &RegistryValue::ExpandSz(r"%SystemRoot%\notepad.exe %1".to_string()),
            )
            .expect("write expand_sz");

        let before = store
            .snapshot_key_tree(RegistryHive::Hkcu, &item_path)
            .expect("snapshot key tree ok")
            .expect("snapshot key tree exists");

        // Persist real JSON + UTF-16LE .reg into temp dir
        let backup_dir = std::env::temp_dir().join(format!("frcm_test_backups_{ts}"));
        let mut snap_store = FileSnapshotStore::new(backup_dir.clone());
        let mut rec = SnapshotRecord {
            id: format!("test-{ts}"),
            created_unix_secs: 0,
            action: "隔离注册表往返测试".to_string(),
            target_name: "DemoVerb".to_string(),
            before_summary: "存在".to_string(),
            after_summary: "已删除".to_string(),
            entry_ids: vec!["isolated_test".to_string()],
            operations: vec![RevertOp::RestoreKeyTree {
                hive: RegistryHive::Hkcu,
                path: item_path.clone(),
                previous: Some(before.clone()),
            }],
            reg_backup_file: None,
            expected: None,
            rolled_back: false,
            origin: None,
            identity: None,
            batch: None,
        };
        snap_store.save(&mut rec).expect("save snapshot files");
        assert!(backup_dir.join(format!("test-{ts}.reg")).exists());
        assert!(backup_dir.join(format!("test-{ts}.json")).exists());

        // Delete real temp key tree and verify removal
        store
            .delete_key_tree(RegistryHive::Hkcu, &item_path)
            .expect("delete isolated key tree");
        assert!(!store.key_exists(RegistryHive::Hkcu, &item_path));

        // Restore from serialized JSON snapshot
        let loaded = snap_store.load(&rec.id).expect("load snapshot");
        if let RevertOp::RestoreKeyTree {
            previous: Some(tree),
            ..
        } = &loaded.operations[0]
        {
            store.restore_key_tree(tree).expect("restore key tree");
        } else {
            panic!("unexpected revert op");
        }

        let after = store
            .snapshot_key_tree(RegistryHive::Hkcu, &item_path)
            .expect("after snapshot ok")
            .expect("after snapshot exists");
        assert_eq!(before, after);

        let _ = std::fs::remove_dir_all(&backup_dir);
    }
}

/// Cross-process exclusion for the lifetime of an interactive writer.
pub fn writer_lease() -> std::io::Result<std::fs::File> {
    let lease = writer_lease_raw()?;
    // Check after acquiring the lease. The updater intentionally releases it
    // to the new process while the protected journal is still pending.
    login::update::ensure_idle()?;
    Ok(lease)
}

fn writer_lease_raw() -> std::io::Result<std::fs::File> {
    let path = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| std::io::Error::other("Missing profile"))?
        .join("FuckRightClickMenu.writer.lock");
    frcm_core::snapshot::reject_links(&path)?;
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    f.try_lock()?;
    Ok(f)
}

#[test]
fn raw_registry_values_preserve_type_and_bytes() {
    for (vtype, bytes) in [
        (RegType::REG_SZ, vec![]),
        (RegType::REG_SZ, vec![0xff]),
        (RegType::REG_EXPAND_SZ, vec![65, 0, 0, 0, 0, 0]),
        (RegType::REG_MULTI_SZ, vec![65, 0, 0, 0, 66, 0, 0, 0, 0, 0]),
        (RegType::REG_MULTI_SZ, vec![0, 0, 0, 0]),
        (RegType::REG_BINARY, vec![0, 255, 3]),
        (RegType::REG_QWORD, u64::MAX.to_le_bytes().to_vec()),
    ] {
        let raw = RegValue { vtype, bytes };
        let restored = registry_value_to_raw(&raw_to_registry_value(&raw));
        assert_eq!(
            reg_type_to_u32(&restored.vtype),
            reg_type_to_u32(&raw.vtype)
        );
        assert_eq!(restored.bytes, raw.bytes);
    }
}
