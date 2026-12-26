use frcm_core::{MenuEntry, MenuKind};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// Decoded icon payload ready for Slint `Image` creation on the UI thread.
#[derive(Debug, Clone)]
pub enum IconPayload {
    /// Direct path to an existing PNG/ICO raster asset (e.g. MSIX Square44x44Logo).
    ImagePath(PathBuf),
    /// 32-bit straight RGBA pixel buffer extracted from a Win32 `HICON`.
    Rgba {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
}

/// Extracts authentic application / shell icons for all given entries, deduplicating
/// repeated DLL/EXE/icon-location lookups so 150+ entries resolve in ~50–150ms.
pub fn extract_icons_for_entries(
    entries: &[MenuEntry],
    probed_icons: &BTreeMap<String, String>,
) -> BTreeMap<String, IconPayload> {
    #[cfg(windows)]
    {
        win_impl::extract_batch(entries, probed_icons)
    }
    #[cfg(not(windows))]
    {
        let _ = (entries, probed_icons);
        BTreeMap::new()
    }
}

#[cfg(windows)]
mod win_impl {
    use super::*;
    use crate::WinSystemEnv;
    use frcm_core::SystemEnvView;
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDIBits, SelectObject,
        BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, RGBQUAD,
    };
    use windows_sys::Win32::UI::Shell::{
        SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DestroyIcon, DrawIconEx, GetIconInfo, PrivateExtractIconsW, DI_NORMAL, HICON, ICONINFO,
    };

    const ICON_SIZE: i32 = 32;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Parses a Windows icon location such as `"C:\App\app.exe",0`,
    /// `%SystemRoot%\system32\shell32.dll,-16769`, or `C:\App\logo.png`.
    fn parse_icon_spec(raw: &str) -> Option<(String, i32)> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        // Strip leading '@' sometimes present on indirect icon specs
        let trimmed = trimmed.strip_prefix('@').unwrap_or(trimmed).trim();

        let (path_part, idx) = if let Some(after_quote) = trimmed.strip_prefix('"') {
            if let Some(end_q) = after_quote.find('"') {
                let p = &after_quote[..end_q];
                let rest = after_quote[end_q + 1..].trim();
                let idx = rest
                    .strip_prefix(',')
                    .and_then(|s| s.trim().parse::<i32>().ok())
                    .unwrap_or(0);
                (p, idx)
            } else {
                (after_quote, 0)
            }
        } else if let Some(comma) = trimmed.rfind(',') {
            let after = trimmed[comma + 1..].trim();
            if let Ok(parsed_idx) = after.parse::<i32>() {
                (&trimmed[..comma], parsed_idx)
            } else {
                (trimmed, 0)
            }
        } else {
            (trimmed, 0)
        };

        let expanded = WinSystemEnv::new().expand_env_vars(path_part.trim().trim_matches('"'));
        let cleaned = expanded.trim().trim_matches('"').to_string();
        if cleaned.is_empty() {
            None
        } else {
            Some((cleaned, idx))
        }
    }

    fn is_system_binary_dir(dir: &Path) -> bool {
        let lower = dir.to_string_lossy().to_ascii_lowercase();
        lower.contains(r"\windows\system32")
            || lower.contains(r"\windows\syswow64")
            || lower.ends_with(r"\windows")
            || lower.contains(r"\driverstore\filerepository")
    }

    fn is_helper_exe_name(stem_lower: &str) -> bool {
        const SKIP_SUBSTRS: &[&str] = &[
            "unins",
            "uninst",
            "uninstall",
            "setup",
            "install",
            "update",
            "updater",
            "crash",
            "helper",
            "reporter",
            "elevat",
            "service",
            "daemon",
            "broker",
            "shim",
            "regsvr",
            "diagnostics",
        ];
        SKIP_SUBSTRS.iter().any(|s| stem_lower.contains(s))
    }

    /// When a third-party shell extension points to a `.dll` that embeds no icon (e.g.
    /// `...\BandiView\shell\bvshell.x64.dll` or `...\QQNT\extension\qq_explorer_command.dll`),
    /// searches up to 2 ancestor folders for the owning application's primary `.exe`.
    fn find_nearby_app_exe(dll_path: &Path, source_app: &str) -> Option<PathBuf> {
        let parent = dll_path.parent()?;
        if is_system_binary_dir(parent) {
            return None;
        }

        let app_tokens: Vec<String> = source_app
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| t.len() >= 2)
            .map(|t| t.to_ascii_lowercase())
            .collect();

        let mut search_dirs = Vec::new();
        search_dirs.push(parent.to_path_buf());
        if let Some(p1) = parent.parent() {
            if !is_system_binary_dir(p1) && !is_root_program_files(p1) {
                search_dirs.push(p1.to_path_buf());
                // Common layout: `<AppRoot>\Program\<App>.exe` (e.g. Thunder)
                let prog_sub = p1.join("Program");
                if prog_sub.is_dir() {
                    search_dirs.push(prog_sub);
                }
            }
            if let Some(p2) = p1.parent() {
                if !is_system_binary_dir(p2) && !is_root_program_files(p2) {
                    search_dirs.push(p2.to_path_buf());
                }
            }
        }

        let mut best: Option<(i32, PathBuf)> = None;
        for (depth_idx, dir) in search_dirs.iter().enumerate() {
            let Ok(rd) = std::fs::read_dir(dir) else {
                continue;
            };
            for entry in rd.flatten().take(48) {
                let path = entry.path();
                if !path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                {
                    continue;
                }
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if stem.is_empty() || is_helper_exe_name(&stem) {
                    continue;
                }
                let mut score: i32 = 10 - (depth_idx as i32 * 2);
                if app_tokens.iter().any(|tok| stem.contains(tok)) {
                    score += 30;
                }
                if dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|dn| dn.to_ascii_lowercase().contains(&stem))
                {
                    score += 15;
                }
                if best.as_ref().is_none_or(|(b, _)| score > *b) {
                    best = Some((score, path));
                }
            }
        }

        best.map(|(_, p)| p)
    }

    fn is_root_program_files(p: &Path) -> bool {
        let lower = p.to_string_lossy().to_ascii_lowercase();
        let trimmed = lower.trim_end_matches('\\');
        trimmed.ends_with(r":\program files")
            || trimmed.ends_with(r":\program files (x86)")
            || trimmed.ends_with(r"\appdata\local\programs")
            || trimmed.ends_with(r"\appdata\local")
            || trimmed.ends_with(r"\appdata\roaming")
            || trimmed.ends_with(r"\common files")
            || trimmed.ends_with(r"\windowsapps")
            || trimmed.len() <= 3
    }

    fn hicon_to_rgba(hicon: HICON) -> Option<IconPayload> {
        if hicon.is_null() {
            return None;
        }
        let size = ICON_SIZE;
        let pixel_count = (size * size) as usize;

        unsafe {
            let hdc = CreateCompatibleDC(std::ptr::null_mut());
            if hdc.is_null() {
                return None;
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size,
                    biHeight: -size, // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [RGBQUAD {
                    rgbBlue: 0,
                    rgbGreen: 0,
                    rgbRed: 0,
                    rgbReserved: 0,
                }],
            };

            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbm = CreateDIBSection(
                hdc,
                &bmi,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            if hbm.is_null() || bits.is_null() {
                DeleteDC(hdc);
                return None;
            }

            // Zero-init DIB so transparent background starts at (0,0,0,0)
            std::ptr::write_bytes(bits.cast::<u8>(), 0, pixel_count * 4);
            let old = SelectObject(hdc, hbm);
            let drawn = DrawIconEx(
                hdc,
                0,
                0,
                hicon,
                size,
                size,
                0,
                std::ptr::null_mut(),
                DI_NORMAL,
            );

            let mut bgra = vec![0u8; pixel_count * 4];
            if drawn != 0 {
                windows_sys::Win32::Graphics::Gdi::GdiFlush();
                std::ptr::copy_nonoverlapping(
                    bits.cast::<u8>(),
                    bgra.as_mut_ptr(),
                    pixel_count * 4,
                );
            }

            SelectObject(hdc, old);
            DeleteObject(hbm);

            if drawn == 0 {
                DeleteDC(hdc);
                return None;
            }

            // Some legacy 1-bit-mask icons leave alpha=0 while writing RGB color pixels.
            // Detect that case and reconstruct exact alpha from `ICONINFO::hbmMask`.
            let has_alpha = bgra.as_chunks::<4>().0.iter().any(|px| px[3] != 0);
            let has_rgb = bgra
                .as_chunks::<4>()
                .0
                .iter()
                .any(|px| px[0] != 0 || px[1] != 0 || px[2] != 0);

            if !has_alpha && has_rgb {
                let mut info: ICONINFO = std::mem::zeroed();
                if GetIconInfo(hicon, &mut info) != 0 {
                    if !info.hbmMask.is_null() {
                        let mut mask_bgra = vec![0u8; pixel_count * 4];
                        let mut mask_bmi = bmi;
                        let rows = GetDIBits(
                            hdc,
                            info.hbmMask,
                            0,
                            size as u32,
                            mask_bgra.as_mut_ptr().cast(),
                            &mut mask_bmi,
                            DIB_RGB_COLORS,
                        );
                        if rows > 0 {
                            for i in 0..pixel_count {
                                // In AND mask: black (0) = opaque, white (255) = transparent
                                if mask_bgra[i * 4] == 0 {
                                    bgra[i * 4 + 3] = 255;
                                }
                            }
                        }
                    }
                    if !info.hbmColor.is_null() {
                        DeleteObject(info.hbmColor);
                    }
                    if !info.hbmMask.is_null() {
                        DeleteObject(info.hbmMask);
                    }
                }
            }

            DeleteDC(hdc);

            // Convert BGRA -> RGBA and verify the icon isn't completely blank
            let mut non_transparent = 0usize;
            for px in bgra.as_chunks_mut::<4>().0 {
                px.swap(0, 2); // B <-> R
                if px[3] > 8 {
                    non_transparent += 1;
                }
            }
            if non_transparent < 6 {
                return None;
            }

            Some(IconPayload::Rgba {
                width: size as u32,
                height: size as u32,
                rgba: bgra,
            })
        }
    }

    fn extract_from_icon_spec(path: &str, index: i32) -> Option<IconPayload> {
        let p = Path::new(path);
        // Native PNG / WebP / SVG raster asset (e.g. MSIX Square44x44Logo)
        if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
            if ext.eq_ignore_ascii_case("png") && p.is_file() {
                return Some(IconPayload::ImagePath(p.to_path_buf()));
            }
        }
        if !p.is_file() {
            return None;
        }

        let wide = to_wide(path);
        let mut hicon: HICON = std::ptr::null_mut();
        let mut icon_id: u32 = 0;
        let extracted = unsafe {
            PrivateExtractIconsW(
                wide.as_ptr(),
                index,
                ICON_SIZE,
                ICON_SIZE,
                &mut hicon,
                &mut icon_id,
                1,
                0,
            )
        };
        if extracted > 0 && !hicon.is_null() {
            let payload = hicon_to_rgba(hicon);
            unsafe {
                DestroyIcon(hicon);
            }
            return payload;
        }
        None
    }

    fn extract_via_shell_file_info(path_or_ext: &str, virtual_ext: bool) -> Option<IconPayload> {
        let wide = to_wide(path_or_ext);
        let mut shfi: SHFILEINFOW = unsafe { std::mem::zeroed() };
        let mut flags = SHGFI_ICON | SHGFI_LARGEICON;
        if virtual_ext {
            flags |= SHGFI_USEFILEATTRIBUTES;
        }
        let ok = unsafe {
            SHGetFileInfoW(
                wide.as_ptr(),
                if virtual_ext {
                    FILE_ATTRIBUTE_NORMAL
                } else {
                    0
                },
                &mut shfi,
                std::mem::size_of::<SHFILEINFOW>() as u32,
                flags,
            )
        };
        if ok != 0 && !shfi.hIcon.is_null() {
            let payload = hicon_to_rgba(shfi.hIcon);
            unsafe {
                DestroyIcon(shfi.hIcon);
            }
            return payload;
        }
        None
    }

    fn cached_spec(
        cache: &mut HashMap<String, Option<IconPayload>>,
        raw_spec: &str,
    ) -> Option<IconPayload> {
        let (path, idx) = parse_icon_spec(raw_spec)?;
        let key = format!("spec:{}|{idx}", path.to_ascii_lowercase());
        if let Some(hit) = cache.get(&key) {
            return hit.clone();
        }
        let val = extract_from_icon_spec(&path, idx);
        cache.insert(key, val.clone());
        val
    }

    fn cached_shfi(
        cache: &mut HashMap<String, Option<IconPayload>>,
        path_or_ext: &str,
        virtual_ext: bool,
    ) -> Option<IconPayload> {
        let key = format!(
            "shfi:{}:{}",
            if virtual_ext { "v" } else { "f" },
            path_or_ext.to_ascii_lowercase()
        );
        if let Some(hit) = cache.get(&key) {
            return hit.clone();
        }
        let val = extract_via_shell_file_info(path_or_ext, virtual_ext);
        cache.insert(key, val.clone());
        val
    }

    fn extract_for_entry(
        entry: &MenuEntry,
        probed_icons: &BTreeMap<String, String>,
        cache: &mut HashMap<String, Option<IconPayload>>,
    ) -> Option<IconPayload> {
        if entry.is_dead_entry {
            return None;
        }

        // 1. Live probed IExplorerCommand::GetIcon (most authentic icon for Win11 Modern items)
        if let Some(clsid) = entry.clsid.as_deref() {
            if let Some(probed_spec) = probed_icons.get(clsid) {
                if let Some(icon) = cached_spec(cache, probed_spec) {
                    return Some(icon);
                }
            }
        }

        // 2. Explicit registry `Icon` / `DefaultIcon` / `IconPath` or MSIX `Square44x44Logo`
        if let Some(ref loc) = entry.icon_location {
            if let Some(icon) = cached_spec(cache, loc) {
                return Some(icon);
            }
        }

        // 3. SendTo shortcuts & targets (actual Windows Shell icon)
        if entry.kind == MenuKind::SendTo {
            if let Some(ref target) = entry.target_path {
                if let Some(icon) = cached_shfi(cache, target, false) {
                    return Some(icon);
                }
            }
        }

        // 4. ShellNew file extension associated icon (e.g. .txt, .docx, .zip)
        if entry.kind == MenuKind::ShellNew && entry.raw_name.starts_with('.') {
            if let Some(icon) = cached_shfi(cache, &entry.raw_name, true) {
                return Some(icon);
            }
        }

        // 5. Target executable or DLL (and nearby owning .exe when DLL embeds no icon)
        if let Some(ref target) = entry.target_path {
            let target_path = Path::new(target);
            if target_path.is_file() {
                let ext_lower = target_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();

                if ext_lower == "exe" || ext_lower == "ico" {
                    if let Some(icon) = cached_spec(cache, target) {
                        return Some(icon);
                    }
                } else if ext_lower == "dll" {
                    // For third-party DLLs, prefer nearby app .exe if DLL has no icon;
                    // for system DLLs (shell32.dll etc.), only accept explicit icon specs
                    // so we don't put generic folder/blank icon on every system entry.
                    let in_sys = target_path.parent().is_some_and(is_system_binary_dir);
                    if !in_sys {
                        if let Some(icon) = cached_spec(cache, target) {
                            return Some(icon);
                        }
                        if let Some(app_exe) = find_nearby_app_exe(target_path, &entry.source_app) {
                            let exe_str = app_exe.to_string_lossy();
                            if let Some(icon) = cached_spec(cache, &exe_str) {
                                return Some(icon);
                            }
                        }
                    }
                }
            }
        }

        None
    }

    pub fn extract_batch(
        entries: &[MenuEntry],
        probed_icons: &BTreeMap<String, String>,
    ) -> BTreeMap<String, IconPayload> {
        use windows_sys::Win32::System::Com::{
            CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
        };
        if unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) } < 0 {
            return BTreeMap::new();
        }
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                unsafe { CoUninitialize() }
            }
        }
        let _apartment = Apartment;
        let mut cache: HashMap<String, Option<IconPayload>> = HashMap::new();
        let mut out = BTreeMap::new();
        for entry in entries {
            if let Some(icon) = extract_for_entry(entry, probed_icons, &mut cache) {
                out.insert(entry.id.clone(), icon);
            }
        }
        out
    }
}
