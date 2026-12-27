//! Separate observations (native popup, sample process, or Arke history) from registry state.
use frcm_core::snapshot::{atomic_write, new_snapshot_id, reject_links};
use serde_json::Value;
use std::ptr::null_mut;
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use windows_sys::Win32::{Foundation::*, UI::WindowsAndMessaging::*};

pub(super) unsafe fn captions(menu: HMENU) -> Vec<String> {
    let mut out = vec![];
    for index in 0..GetMenuItemCount(menu).clamp(0, 128) {
        let mut buffer = [0u16; 512];
        let n = GetMenuStringW(
            menu,
            index as u32,
            buffer.as_mut_ptr(),
            buffer.len() as i32,
            MF_BYPOSITION,
        );
        if n > 0 {
            let raw = String::from_utf16_lossy(&buffer[..n as usize]);
            let name = frcm_core::scanner::clean_menu_label(&raw);
            if !name.is_empty() {
                out.push(name)
            }
        }
    }
    out
}
fn explorer() -> Result<Vec<String>, String> {
    // SAFETY: only query the current desktop's own classic popup. Never send
    // command messages or retain handles owned by the shell.
    unsafe {
        let mut shell = 0;
        GetWindowThreadProcessId(GetShellWindow(), &mut shell);
        let mut win = null_mut();
        for _ in 0..32 {
            win = FindWindowExW(null_mut(), win, windows_sys::w!("#32768"), std::ptr::null());
            if win.is_null() {
                break;
            }
            let mut owner = 0;
            GetWindowThreadProcessId(win, &mut owner);
            if owner != shell || shell == 0 || IsWindowVisible(win) == 0 {
                continue;
            }
            let mut ptr = 0;
            if SendMessageTimeoutW(win, MN_GETHMENU, 0, 0, SMTO_ABORTIFHUNG, 50, &mut ptr) != 0
                && ptr != 0
            {
                let rows = captions(ptr as HMENU);
                if !rows.is_empty() {
                    return Ok(rows);
                }
            }
        }
    }
    Err("未读取到桌面经典菜单 / No readable classic desktop popup".into())
}
// The supervisor owns the handle, including when a handler crashes or is killed.
fn temporary_sample(kind: &str) -> io::Result<Option<(String, fs::File)>> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;
    if !matches!(kind, "video" | "zip") {
        return Ok(None);
    }
    let nonce = crate::generate_secure_token_hex();
    let path = sample_path(kind, &nonce)?;
    let file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
        .open(path)?;
    Ok(Some((nonce, file)))
}
pub(crate) fn sample_path(kind: &str, nonce: &str) -> io::Result<PathBuf> {
    if nonce.len() != 64 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(io::Error::other("Bad sample identifier"));
    }
    let ext = match kind {
        "video" => "mp4",
        "zip" => "zip",
        _ => return Err(io::Error::other("Bad sample type")),
    };
    Ok(std::env::temp_dir().join(format!("frcm-{nonce}.{ext}")))
}

#[test]
fn temporary_file_lifetime_is_owned_by_parent() {
    for kind in ["video", "zip"] {
        let (nonce, handle) = temporary_sample(kind).unwrap().unwrap();
        let path = sample_path(kind, &nonce).unwrap();
        assert_eq!(handle.metadata().unwrap().len(), 0);
        drop(handle);
        assert!(!path.try_exists().unwrap());
    }
    assert!(sample_path("zip", "../sample").is_err());
}

fn sample(kind: &str) -> io::Result<Vec<String>> {
    if crate::is_process_elevated() {
        return Err(io::Error::other(
            "请使用普通权限 CLI / Use non-elevated CLI",
        ));
    }
    // The CLI handles this private switch before acquiring the writer lease.
    let temporary = temporary_sample(kind)?;
    let mut command = Command::new(std::env::current_exe()?);
    if let Some((nonce, _)) = &temporary {
        command.env("FRCM_SAMPLE_NONCE", nonce);
    }
    let mut child = command
        .args(["--internal-menu-sample", kind])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut pipe = child.stdout.take().unwrap().take(256 * 1024);
    let read = std::thread::spawn(move || {
        let mut buf = Vec::new();
        pipe.read_to_end(&mut buf).map(|_| buf)
    });
    let end = Instant::now() + Duration::from_secs(6);
    loop {
        match child.try_wait() {
            Ok(Some(_)) if read.is_finished() => break,
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::other("Sampling failed"));
            }
            _ if Instant::now() >= end => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::other("Sample timeout"));
            }
            _ => std::thread::sleep(Duration::from_millis(25)),
        }
    }
    let buf = read
        .join()
        .map_err(|_| io::Error::other("Reader error"))??;
    serde_json::from_slice::<Vec<String>>(&buf)
        .ok()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| io::Error::other("Sample unavailable"))
}

fn cache_path() -> Result<PathBuf, String> {
    let root = std::env::var_os("LOCALAPPDATA").ok_or("Missing profile")?;
    Ok(PathBuf::from(root).join(r"Arke\menu-rows.json"))
}
fn read(path: &Path) -> Result<(Vec<u8>, Value), String> {
    reject_links(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(2 * 1024 * 1024 + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() > 2 * 1024 * 1024 {
        return Err("Cache too large".into());
    }
    let doc: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if doc["format"] != 1
        || !doc["icons"].is_array()
        || !doc["kinds"].as_array().is_some_and(|a| {
            a.len() <= 24
                && a.iter().all(|c| {
                    c["kind"].is_string()
                        && c["places"].as_array().is_some_and(|p| {
                            p.len() <= 40 && p.iter().all(|x| x.is_null() || x["text"].is_string())
                        })
                })
        })
    {
        return Err("Unsupported Arke cache".into());
    }
    Ok((bytes, doc))
}
pub fn labels(kind: &str) -> Result<Vec<String>, String> {
    match kind {
        "explorer" => explorer(),
        "file" | "image" | "folder" | "zip" | "video" => sample(kind).map_err(|e| e.to_string()),
        "arke_folder" | "arke_all" => {
            let (_, doc) = read(&cache_path()?)?;
            let mut labels = vec![];
            for c in doc["kinds"].as_array().unwrap() {
                if kind == "arke_folder" && c["kind"] != "Directory" {
                    continue;
                }
                for r in c["places"].as_array().unwrap() {
                    if let Some(s) = r["text"].as_str() {
                        if !labels.iter().any(|old| old == s) {
                            labels.push(s.to_owned())
                        }
                    }
                }
            }
            Ok(labels)
        }
        _ => Err("Unknown sample".into()),
    }
}
fn closed() -> Result<(), String> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    // SAFETY: snapshot belongs to this function; use only executable basenames.
    unsafe {
        let h = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if h == INVALID_HANDLE_VALUE {
            return Err("Cannot verify Arke state".into());
        }
        let mut p: PROCESSENTRY32W = std::mem::zeroed();
        p.dwSize = std::mem::size_of_val(&p) as u32;
        let mut ok = Process32FirstW(h, &mut p);
        while ok != 0 {
            let n = p
                .szExeFile
                .iter()
                .position(|x| *x == 0)
                .unwrap_or(p.szExeFile.len());
            if String::from_utf16_lossy(&p.szExeFile[..n]).eq_ignore_ascii_case("arke.exe") {
                CloseHandle(h);
                return Err("请先从托盘退出 Arke / Quit Arke first".into());
            }
            ok = Process32NextW(h, &mut p);
        }
        let end = GetLastError();
        CloseHandle(h);
        if end != ERROR_NO_MORE_FILES {
            return Err("Arke state unknown".into());
        }
    }
    Ok(())
}
fn prune(doc: &mut Value, label: &str) -> bool {
    let mut changed = false;
    for c in doc["kinds"].as_array_mut().unwrap() {
        let rows = c["places"].as_array_mut().unwrap();
        if !rows.iter().any(|r| r["text"] == label) {
            continue;
        }
        changed = true;
        let mut line = true;
        rows.retain(|r| {
            if r["text"] == label {
                return false;
            }
            if r.is_null() && line {
                return false;
            }
            line = r.is_null();
            true
        });
        if rows.last().is_some_and(Value::is_null) {
            rows.pop();
        }
    }
    changed
}
pub fn forget(label: &str) -> Result<String, String> {
    if label.trim().is_empty() || label.chars().count() > 200 {
        return Err("Missing exact label".into());
    }
    closed()?;
    let path = cache_path()?;
    let (original, mut doc) = read(&path)?;
    if !prune(&mut doc, label) {
        return Err("缓存中没有这个名称 / Exact label not found".into());
    }
    let name = format!("menu-rows.before-frcm-{}.json", new_snapshot_id().0);
    let backup = path.with_file_name(&name);
    let next = serde_json::to_vec(&doc).map_err(|e| e.to_string())?;
    atomic_write(&backup, &original, false).map_err(|e| e.to_string())?;
    if read(&backup)?.0 != original || read(&path)?.0 != original {
        return Err("Cache changed".into());
    }
    closed()?;
    atomic_write(&path, &next, true).map_err(|e| e.to_string())?;
    if read(&path)?.0 != next {
        return Err(format!("Check backup {name}"));
    }
    Ok(name)
}

#[test]
fn cache_selection_is_exact_and_preserves_other_rows() {
    let mut doc = serde_json::json!({"icons":[1],"kinds":[{"places":[null,{"text":"Scan"},null,{"text":"Scan extra"},null,{"text":"Scan"}],"unsure":[1]}]});
    assert!(!prune(&mut doc, "S"));
    assert!(prune(&mut doc, "Scan"));
    assert_eq!(
        doc["kinds"][0]["places"],
        serde_json::json!([{"text":"Scan extra"}])
    );
    assert_eq!(doc["kinds"][0]["unsure"][0], 1);
    assert_eq!(doc["icons"][0], 1);
}
