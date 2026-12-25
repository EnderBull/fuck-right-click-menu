use frcm_core::{RegistryHive, RegistryView, SendToEntryInfo, SystemEnvView};
use std::path::Path;
use winreg::enums::KEY_READ;
use winreg::{HKEY, RegKey};

/// Strictly read-only Windows Registry implementation for Phase 1.
/// Every registry handle is opened exclusively with `KEY_READ`.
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

/// Strictly read-only Windows system environment adapter.
#[derive(Debug, Default, Clone, Copy)]
pub struct WinSystemEnv;

impl WinSystemEnv {
    pub fn new() -> Self {
        Self
    }
}

impl SystemEnvView for WinSystemEnv {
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
            let needed = unsafe { ExpandEnvironmentStringsW(wide_in.as_ptr(), std::ptr::null_mut(), 0) };
            if needed == 0 {
                return input.to_string();
            }
            let mut buffer = vec![0u16; needed as usize];
            // SAFETY: `buffer` has at least `needed` UTF-16 code units.
            let written = unsafe {
                ExpandEnvironmentStringsW(wide_in.as_ptr(), buffer.as_mut_ptr(), needed)
            };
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

    fn path_exists(&self, path: &str) -> bool {
        Path::new(path).exists()
    }

    fn read_text_file(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    fn list_sendto_entries(&self) -> Vec<SendToEntryInfo> {
        let Ok(appdata) = std::env::var("APPDATA") else {
            return Vec::new();
        };
        let sendto_dir = Path::new(&appdata)
            .join("Microsoft")
            .join("Windows")
            .join("SendTo");
        let Ok(read_dir) = std::fs::read_dir(sendto_dir) else {
            return Vec::new();
        };

        let mut out = Vec::new();
        for entry in read_dir.flatten() {
            let path = entry.path();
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
