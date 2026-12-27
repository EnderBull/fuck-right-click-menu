use frcm_core::{MenuEntry, MenuKind, MenuScope};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;

/// Metadata returned by the isolated child-process COM prober for a single CLSID.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ComProbeResult {
    pub title: Option<String>,
    pub icon: Option<String>,
}

/// Request item passed to the isolated child-process COM title prober.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComTitleProbeTarget {
    pub clsid: String,
    pub kind: MenuKind,
    pub scope: MenuScope,
    pub sample_ext: Option<String>,
}

/// Builds deduplicated probe requests for currently ENABLED Classic COM and Win11 Modern extensions.
/// Skips disabled extensions so the prober never loads third-party DLLs the user has blocked.
pub fn collect_probe_targets(entries: &[MenuEntry]) -> Vec<ComTitleProbeTarget> {
    let mut seen = BTreeSet::new();
    let mut targets = Vec::new();
    for e in entries {
        if !matches!(e.kind, MenuKind::ClassicCom | MenuKind::Win11ModernCom) {
            continue;
        }
        if !e.status.is_enabled() {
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
                .find(|part| {
                    part.starts_with('.')
                        && part.len() <= 16
                        && part[1..].bytes().all(|b| b.is_ascii_alphanumeric())
                })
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

/// Executes live Win32 COM title & icon probing (`IExplorerCommand::GetTitle` / `GetIcon`
/// and `IContextMenu::QueryContextMenu`) inside the current process.
/// IMPORTANT: Call this ONLY from an isolated short-lived child process (`--internal-probe-titles`)
/// so a misbehaving third-party shell extension DLL can never crash the main GUI.
pub fn probe_com_metadata_in_current_process(
    targets: &[ComTitleProbeTarget],
) -> BTreeMap<String, ComProbeResult> {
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

/// Convenience wrapper returning only resolved captions (used by CLI `frcm probe-titles`).
pub fn probe_com_titles_in_current_process(
    targets: &[ComTitleProbeTarget],
) -> BTreeMap<String, String> {
    probe_com_metadata_in_current_process(targets)
        .into_iter()
        .filter_map(|(k, v)| v.title.map(|t| (k, t)))
        .collect()
}

#[cfg(windows)]
pub fn sample(kind: &str) -> Result<Vec<String>, String> {
    if crate::is_process_elevated() {
        return Err("Use non-elevated CLI".into());
    }
    let windows = crate::system_windows_dir().map_err(|e| e.to_string())?;
    let p = match kind {
        "folder" => windows.join("System32"),
        "file" => windows.join("win.ini"),
        "image" => windows.join(r"Web\Wallpaper\Windows\img0.jpg"),
        "video" | "zip" => {
            let nonce = std::env::var("FRCM_SAMPLE_NONCE").map_err(|_| "Missing sample")?;
            let file = crate::menu_check::sample_path(kind, &nonce).map_err(|e| e.to_string())?;
            frcm_core::snapshot::reject_links(&file).map_err(|e| e.to_string())?;
            file
        }
        _ => return Err("Unknown sample".into()),
    };
    if !p.exists() {
        return Err("Missing sample".into());
    }
    win_impl::sample(&p)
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
        MFT_SEPARATOR, MIIM_FTYPE, MIIM_STRING,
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
        get_title: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut PWSTR) -> HRESULT,
        get_icon: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut PWSTR) -> HRESULT,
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
            SHParseDisplayName(
                wide.as_ptr(),
                std::ptr::null_mut(),
                &mut pidl,
                0,
                std::ptr::null_mut(),
            )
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

    unsafe fn take_cotask_pwstr(ptr: PWSTR) -> String {
        let mut len = 0usize;
        while len < 512 && *ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr as PCWSTR, len);
        let s = String::from_utf16_lossy(slice);
        CoTaskMemFree(ptr.cast());
        s
    }

    fn probe_explorer_command(guid: &GUID, item_array: *mut c_void) -> ComProbeResult {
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
            return ComProbeResult::default();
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

        let title = if hr_title == 0 && !title_ptr.is_null() {
            let text = unsafe { take_cotask_pwstr(title_ptr) };
            clean_caption(&text)
        } else {
            None
        };

        // Also query `IExplorerCommand::GetIcon` for the authentic menu icon resource
        let mut icon_ptr: PWSTR = std::ptr::null_mut();
        let mut hr_icon = unsafe {
            let vtbl = *(cmd_ptr as *const *const IExplorerCommandVtbl);
            ((*vtbl).get_icon)(cmd_ptr, item_array, &mut icon_ptr)
        };
        if (hr_icon != 0 || icon_ptr.is_null()) && !item_array.is_null() {
            hr_icon = unsafe {
                let vtbl = *(cmd_ptr as *const *const IExplorerCommandVtbl);
                ((*vtbl).get_icon)(cmd_ptr, std::ptr::null_mut(), &mut icon_ptr)
            };
        }
        let icon = if hr_icon == 0 && !icon_ptr.is_null() {
            let raw_icon = unsafe { take_cotask_pwstr(icon_ptr) };
            let trimmed = raw_icon.trim().to_string();
            (!trimmed.is_empty()).then_some(trimmed)
        } else {
            None
        };

        unsafe { release_com(cmd_ptr) };
        ComProbeResult { title, icon }
    }

    fn probe_context_menu(
        guid: &GUID,
        pidl: *const c_void,
        data_obj: *mut c_void,
    ) -> Option<String> {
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
                    let raw = String::from_utf16_lossy(&buf[..(mii.cch as usize).min(buf.len())]);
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

    #[repr(C)]
    struct ShellItemVtbl {
        base: IUnknownVtbl,
        bind_to_handler: unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            *const GUID,
            *const GUID,
            *mut *mut c_void,
        ) -> HRESULT,
    }
    pub(super) fn sample(path: &Path) -> Result<Vec<String>, String> {
        use windows_sys::Win32::UI::Shell::BHID_SFUIObject;
        let wide = to_wide(&path.to_string_lossy());
        use std::ptr::null_mut;
        let (mut item, mut menu) = (null_mut(), null_mut());
        // SAFETY: in a dedicated STA child. Only use an interface after successful
        // binding. No InvokeCommand. The menu and both references die before COM.
        unsafe {
            if CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32) < 0 {
                return Err("STA".into());
            }
            let popup = CreatePopupMenu();
            let result = if !popup.is_null()
                && SHCreateItemFromParsingName(
                    wide.as_ptr(),
                    null_mut(),
                    &IID_ISHELL_ITEM,
                    &mut item,
                ) >= 0
                && !item.is_null()
                && ((**(item as *const *const ShellItemVtbl)).bind_to_handler)(
                    item,
                    null_mut(),
                    &BHID_SFUIObject,
                    &IID_ICONTEXT_MENU,
                    &mut menu,
                ) >= 0
                && !menu.is_null()
                && ((**(menu as *const *const IContextMenuVtbl)).query_context_menu)(
                    menu, popup, 0, 1, 0x6fff, 0,
                ) >= 0
            {
                std::thread::sleep(std::time::Duration::from_millis(500));
                Ok(crate::menu_check::captions(popup))
            } else {
                Err("Cannot enumerate classic menu".into())
            };
            if !popup.is_null() {
                DestroyMenu(popup);
            }
            if !menu.is_null() {
                release_com(menu)
            }
            if !item.is_null() {
                release_com(item)
            }
            CoUninitialize();
            result
        }
    }
    pub fn probe_all(targets: &[ComTitleProbeTarget]) -> BTreeMap<String, ComProbeResult> {
        let mut results = BTreeMap::new();
        if crate::is_process_elevated() {
            return results;
        }
        let hr_init = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        if hr_init < 0 {
            return results;
        }

        let temp_dir = std::env::temp_dir().join(format!("frcm_probe_{}", std::process::id()));
        if std::fs::create_dir(&temp_dir).is_err() {
            unsafe { CoUninitialize() };
            return results;
        }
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

            let mut meta = match target.kind {
                MenuKind::Win11ModernCom => {
                    let arr = if let Some(ref ext) = target.sample_ext {
                        if let Some((_, cached)) = ext_cache.get(ext) {
                            *cached
                        } else {
                            if !ext.starts_with('.')
                                || ext.len() > 16
                                || !ext[1..].bytes().all(|b| b.is_ascii_alphanumeric())
                            {
                                continue;
                            }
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
                    let mut r = probe_explorer_command(&guid, arr);
                    if r.title.is_none() || r.icon.is_none() {
                        let r2 = probe_explorer_command(&guid, dir_array);
                        if r.title.is_none() {
                            r.title = r2.title;
                        }
                        if r.icon.is_none() {
                            r.icon = r2.icon;
                        }
                    }

                    r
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
                    let title = probe_context_menu(&guid, pidl, data);
                    let ec = probe_explorer_command(&guid, file_array);
                    ComProbeResult {
                        title: title.or(ec.title),
                        icon: ec.icon,
                    }
                }
                _ => ComProbeResult::default(),
            };

            if meta.title.is_some() || meta.icon.is_some() {
                if let Some(ref mut ic) = meta.icon {
                    *ic = ic.trim().to_string();
                }
                results.insert(target.clsid.clone(), meta);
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
