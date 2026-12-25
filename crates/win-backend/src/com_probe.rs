use frcm_core::{MenuEntry, MenuKind, MenuScope};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;

/// Request item passed to the isolated child-process COM title prober.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComTitleProbeTarget {
    pub clsid: String,
    pub kind: MenuKind,
    pub scope: MenuScope,
    pub sample_ext: Option<String>,
}

/// Builds deduplicated probe requests for Classic COM and Win11 Modern extensions.
pub fn collect_probe_targets(entries: &[MenuEntry]) -> Vec<ComTitleProbeTarget> {
    let mut seen = BTreeSet::new();
    let mut targets = Vec::new();
    for e in entries {
        if !matches!(e.kind, MenuKind::ClassicCom | MenuKind::Win11ModernCom) {
            continue;
        }
        let Some(ref clsid) = e.clsid else {
            continue;
        };
        if !seen.insert(clsid.clone()) {
            continue;
        }
        let sample_ext = e.item_type_filter.as_deref().and_then(|f| {
            f.split(',')
                .map(str::trim)
                .find(|part| part.starts_with('.') && !part.contains(' '))
                .map(str::to_string)
        });
        targets.push(ComTitleProbeTarget {
            clsid: clsid.clone(),
            kind: e.kind,
            scope: e.scope,
            sample_ext,
        });
    }
    targets
}

/// Executes live Win32 COM title probing (`IExplorerCommand::GetTitle` and
/// `IContextMenu::QueryContextMenu`) inside the current process.
/// IMPORTANT: Call this ONLY from an isolated short-lived child process (`--probe-titles`)
/// so a misbehaving third-party shell extension DLL can never crash the main GUI.
pub fn probe_com_titles_in_current_process(
    targets: &[ComTitleProbeTarget],
) -> BTreeMap<String, String> {
    #[cfg(windows)]
    {
        win_impl::probe_all(targets)
    }
    #[cfg(not(windows))]
    {
        let _ = targets;
        BTreeMap::new()
    }
}

#[cfg(windows)]
mod win_impl {
    use super::*;
    use std::path::{Path, PathBuf};
    use windows_sys::core::{GUID, HRESULT, PCWSTR, PWSTR};
    use windows_sys::Win32::System::Com::{
        CLSIDFromString, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
        CLSCTX_ALL, COINIT_APARTMENTTHREADED,
    };
    use windows_sys::Win32::UI::Shell::{
        ILFree, SHCreateDataObject, SHCreateItemFromParsingName,
        SHCreateShellItemArrayFromShellItem, SHParseDisplayName,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreatePopupMenu, DestroyMenu, GetMenuItemCount, GetMenuItemInfoW, MENUITEMINFOW,
        MIIM_FTYPE, MIIM_STRING, MFT_SEPARATOR,
    };

    // IID_IExplorerCommand = {A08CE4D0-FA25-44AB-B57C-C7B1C323E0B9}
    const IID_IEXPLORER_COMMAND: GUID = GUID {
        data1: 0xA08C_E4D0,
        data2: 0xFA25,
        data3: 0x44AB,
        data4: [0xB5, 0x7C, 0xC7, 0xB1, 0xC3, 0x23, 0xE0, 0xB9],
    };

    // IID_IContextMenu = {000214E4-0000-0000-C000-000000000046}
    const IID_ICONTEXT_MENU: GUID = GUID {
        data1: 0x0002_14E4,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
    };

    // IID_IShellExtInit = {000214E8-0000-0000-C000-000000000046}
    const IID_ISHELL_EXT_INIT: GUID = GUID {
        data1: 0x0002_14E8,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
    };

    // IID_IShellItem = {43826D1E-E718-42EE-BC55-A1E261C37BFE}
    const IID_ISHELL_ITEM: GUID = GUID {
        data1: 0x4382_6D1E,
        data2: 0xE718,
        data3: 0x42EE,
        data4: [0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE],
    };

    // IID_IShellItemArray = {B63EA76D-1F85-456F-A19C-48159EFA858B}
    const IID_ISHELL_ITEM_ARRAY: GUID = GUID {
        data1: 0xB63E_A76D,
        data2: 0x1F85,
        data3: 0x456F,
        data4: [0xA1, 0x9C, 0x48, 0x15, 0x9E, 0xFA, 0x85, 0x8B],
    };

    // IID_IDataObject = {0000010E-0000-0000-C000-000000000046}
    const IID_IDATA_OBJECT: GUID = GUID {
        data1: 0x0000_010E,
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
    struct IExplorerCommandVtbl {
        base: IUnknownVtbl,
        get_title:
            unsafe extern "system" fn(*mut c_void, *mut c_void, *mut PWSTR) -> HRESULT,
    }

    #[repr(C)]
    struct IContextMenuVtbl {
        base: IUnknownVtbl,
        query_context_menu:
            unsafe extern "system" fn(*mut c_void, *mut c_void, u32, u32, u32, u32) -> HRESULT,
    }

    #[repr(C)]
    struct IShellExtInitVtbl {
        base: IUnknownVtbl,
        initialize: unsafe extern "system" fn(
            *mut c_void,
            *const c_void,
            *mut c_void,
            *mut c_void,
        ) -> HRESULT,
    }

    unsafe fn release_com(ptr: *mut c_void) {
        if !ptr.is_null() {
            let vtbl = *(ptr as *const *const IUnknownVtbl);
            ((*vtbl).release)(ptr);
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn parse_guid(clsid: &str) -> Option<GUID> {
        let wide = to_wide(clsid);
        let mut guid = GUID {
            data1: 0,
            data2: 0,
            data3: 0,
            data4: [0; 8],
        };
        // SAFETY: `wide` is NUL-terminated UTF-16.
        let hr = unsafe { CLSIDFromString(wide.as_ptr(), &mut guid) };
        (hr == 0).then_some(guid)
    }

    fn create_shell_item_array_for_path(path: &Path) -> *mut c_void {
        let wide = to_wide(&path.to_string_lossy());
        let mut shell_item: *mut c_void = std::ptr::null_mut();
        // SAFETY: Standard Win32 Shell item creation on an existing temp path.
        let hr = unsafe {
            SHCreateItemFromParsingName(
                wide.as_ptr(),
                std::ptr::null_mut(),
                &IID_ISHELL_ITEM,
                &mut shell_item,
            )
        };
        if hr != 0 || shell_item.is_null() {
            return std::ptr::null_mut();
        }
        let mut array: *mut c_void = std::ptr::null_mut();
        let hr2 = unsafe {
            SHCreateShellItemArrayFromShellItem(shell_item, &IID_ISHELL_ITEM_ARRAY, &mut array)
        };
        unsafe { release_com(shell_item) };
        if hr2 == 0 {
            array
        } else {
            std::ptr::null_mut()
        }
    }

    fn create_data_object_for_path(path: &Path) -> (*mut c_void, *mut c_void) {
        let wide = to_wide(&path.to_string_lossy());
        let mut pidl = std::ptr::null_mut();
        // SAFETY: `wide` is a valid NUL-terminated filesystem path.
        let hr = unsafe {
            SHParseDisplayName(wide.as_ptr(), std::ptr::null_mut(), &mut pidl, 0, std::ptr::null_mut())
        };
        if hr != 0 || pidl.is_null() {
            return (std::ptr::null_mut(), std::ptr::null_mut());
        }
        let mut data_obj: *mut c_void = std::ptr::null_mut();
        let child_pidls = [pidl as *const _];
        let hr2 = unsafe {
            SHCreateDataObject(
                std::ptr::null(),
                1,
                child_pidls.as_ptr(),
                std::ptr::null_mut(),
                &IID_IDATA_OBJECT,
                &mut data_obj,
            )
        };
        if hr2 == 0 && !data_obj.is_null() {
            (pidl.cast(), data_obj)
        } else {
            unsafe { ILFree(pidl) };
            (std::ptr::null_mut(), std::ptr::null_mut())
        }
    }

    fn clean_caption(raw: &str) -> Option<String> {
        let trimmed = frcm_core::scanner::clean_menu_label(raw);
        let cleaned = trimmed.trim().trim_end_matches("...").trim().to_string();
        if cleaned.is_empty() || cleaned.len() > 80 {
            None
        } else {
            Some(cleaned)
        }
    }

    fn probe_explorer_command(guid: &GUID, item_array: *mut c_void) -> Option<String> {
        let mut cmd_ptr: *mut c_void = std::ptr::null_mut();
        // SAFETY: Querying IExplorerCommand via CoCreateInstance on a valid CLSID.
        let hr = unsafe {
            CoCreateInstance(
                guid,
                std::ptr::null_mut(),
                CLSCTX_ALL,
                &IID_IEXPLORER_COMMAND,
                &mut cmd_ptr,
            )
        };
        if hr != 0 || cmd_ptr.is_null() {
            return None;
        }

        let mut title_ptr: PWSTR = std::ptr::null_mut();
        let mut hr_title = unsafe {
            let vtbl = *(cmd_ptr as *const *const IExplorerCommandVtbl);
            ((*vtbl).get_title)(cmd_ptr, item_array, &mut title_ptr)
        };
        if (hr_title != 0 || title_ptr.is_null()) && !item_array.is_null() {
            // Some handlers accept NULL IShellItemArray cleanly
            hr_title = unsafe {
                let vtbl = *(cmd_ptr as *const *const IExplorerCommandVtbl);
                ((*vtbl).get_title)(cmd_ptr, std::ptr::null_mut(), &mut title_ptr)
            };
        }

        let result = if hr_title == 0 && !title_ptr.is_null() {
            let text = unsafe {
                let mut len = 0usize;
                while *title_ptr.add(len) != 0 && len < 256 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(title_ptr as PCWSTR, len);
                let s = String::from_utf16_lossy(slice);
                CoTaskMemFree(title_ptr.cast());
                s
            };
            clean_caption(&text)
        } else {
            None
        };

        unsafe { release_com(cmd_ptr) };
        result
    }

    fn probe_context_menu(guid: &GUID, pidl: *const c_void, data_obj: *mut c_void) -> Option<String> {
        let mut cm_ptr: *mut c_void = std::ptr::null_mut();
        // SAFETY: Instantiating IContextMenu handler in isolated child process.
        let hr = unsafe {
            CoCreateInstance(
                guid,
                std::ptr::null_mut(),
                CLSCTX_ALL,
                &IID_ICONTEXT_MENU,
                &mut cm_ptr,
            )
        };
        if hr != 0 || cm_ptr.is_null() {
            return None;
        }

        // Initialize via IShellExtInit if implemented
        let mut init_ptr: *mut c_void = std::ptr::null_mut();
        let hr_qi = unsafe {
            let vtbl = *(cm_ptr as *const *const IUnknownVtbl);
            ((*vtbl).query_interface)(cm_ptr, &IID_ISHELL_EXT_INIT, &mut init_ptr)
        };
        if hr_qi == 0 && !init_ptr.is_null() {
            let _ = unsafe {
                let vtbl = *(init_ptr as *const *const IShellExtInitVtbl);
                ((*vtbl).initialize)(init_ptr, pidl, data_obj, std::ptr::null_mut())
            };
            unsafe { release_com(init_ptr) };
        }

        let hmenu = unsafe { CreatePopupMenu() };
        if hmenu.is_null() {
            unsafe { release_com(cm_ptr) };
            return None;
        }

        let hr_qcm = unsafe {
            let vtbl = *(cm_ptr as *const *const IContextMenuVtbl);
            ((*vtbl).query_context_menu)(cm_ptr, hmenu, 0, 1, 0x7FFF, 0)
        };

        let mut captions = Vec::new();
        if hr_qcm >= 0 {
            let count = unsafe { GetMenuItemCount(hmenu) };
            for idx in 0..count.clamp(0, 6) {
                let mut buf = [0u16; 256];
                let mut mii: MENUITEMINFOW = unsafe { std::mem::zeroed() };
                mii.cbSize = std::mem::size_of::<MENUITEMINFOW>() as u32;
                mii.fMask = MIIM_STRING | MIIM_FTYPE;
                mii.dwTypeData = buf.as_mut_ptr();
                mii.cch = (buf.len() - 1) as u32;
                let ok = unsafe { GetMenuItemInfoW(hmenu, idx as u32, 1, &mut mii) };
                if ok != 0 && (mii.fType & MFT_SEPARATOR) == 0 && mii.cch > 0 {
                    let raw = String::from_utf16_lossy(&buf[..mii.cch as usize]);
                    if let Some(c) = clean_caption(&raw) {
                        if !captions.contains(&c) {
                            captions.push(c);
                        }
                    }
                }
            }
        }

        unsafe {
            DestroyMenu(hmenu);
            release_com(cm_ptr);
        }

        if captions.is_empty() {
            None
        } else if captions.len() == 1 {
            Some(captions.remove(0))
        } else {
            Some(format!("{} / {}", captions[0], captions[1]))
        }
    }

    pub fn probe_all(targets: &[ComTitleProbeTarget]) -> BTreeMap<String, String> {
        let mut results = BTreeMap::new();
        let hr_init = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        if hr_init < 0 {
            return results;
        }

        let temp_dir = std::env::temp_dir().join(format!("frcm_probe_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&temp_dir);
        let sample_file = temp_dir.join("sample.txt");
        let _ = std::fs::write(&sample_file, b"probe");

        let file_array = create_shell_item_array_for_path(&sample_file);
        let dir_array = create_shell_item_array_for_path(&temp_dir);
        let (file_pidl, file_data) = create_data_object_for_path(&sample_file);
        let (dir_pidl, dir_data) = create_data_object_for_path(&temp_dir);

        let mut ext_cache: BTreeMap<String, (PathBuf, *mut c_void)> = BTreeMap::new();

        for target in targets {
            let Some(guid) = parse_guid(&target.clsid) else {
                continue;
            };

            let title = match target.kind {
                MenuKind::Win11ModernCom => {
                    let arr = if let Some(ref ext) = target.sample_ext {
                        if let Some((_, cached)) = ext_cache.get(ext) {
                            *cached
                        } else {
                            let p = temp_dir.join(format!("sample{ext}"));
                            let _ = std::fs::write(&p, b"probe");
                            let a = create_shell_item_array_for_path(&p);
                            ext_cache.insert(ext.clone(), (p, a));
                            a
                        }
                    } else if matches!(
                        target.scope,
                        MenuScope::Directory | MenuScope::DirectoryBackground
                    ) {
                        dir_array
                    } else {
                        file_array
                    };
                    probe_explorer_command(&guid, arr)
                        .or_else(|| probe_explorer_command(&guid, dir_array))
                }
                MenuKind::ClassicCom => {
                    let (pidl, data) = if matches!(
                        target.scope,
                        MenuScope::Directory
                            | MenuScope::DirectoryBackground
                            | MenuScope::Folder
                            | MenuScope::DesktopBackground
                    ) {
                        (dir_pidl, dir_data)
                    } else {
                        (file_pidl, file_data)
                    };
                    probe_context_menu(&guid, pidl, data)
                        .or_else(|| probe_explorer_command(&guid, file_array))
                }
                _ => None,
            };

            if let Some(t) = title {
                results.insert(target.clsid.clone(), t);
            }
        }

        unsafe {
            for (_, (_, arr)) in ext_cache {
                release_com(arr);
            }
            release_com(file_array);
            release_com(dir_array);
            release_com(file_data);
            release_com(dir_data);
            if !file_pidl.is_null() {
                ILFree(file_pidl.cast());
            }
            if !dir_pidl.is_null() {
                ILFree(dir_pidl.cast());
            }
            CoUninitialize();
        }
        let _ = std::fs::remove_dir_all(&temp_dir);

        results
    }
}
