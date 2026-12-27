//! On-demand hints only. No LoadLibrary, network trust check, or write authority.
use std::{
    io,
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{Security::Cryptography::*, Storage::FileSystem::*};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
pub fn local_binary(path: &str) -> io::Result<&Path> {
    let p = Path::new(path);
    if path
        .chars()
        .any(|c| c.is_control() || matches!(c, '"' | '*' | '?'))
        || !p
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("dll") || e.eq_ignore_ascii_case("exe"))
    {
        return Err(io::Error::other("Local EXE or DLL only"));
    }
    crate::login::local_binary_path(p)?;
    let meta = p.metadata()?;
    if !meta.is_file() || meta.len() > 512 * 1024 * 1024 {
        return Err(io::Error::other("Unsupported file"));
    }
    Ok(p)
}
fn query<'a>(data: &'a [u8], key: &str, binary: bool) -> Option<&'a [u8]> {
    let mut p = null_mut();
    let mut size = 0;
    // SAFETY: data is a successful version API output. Validate the returned
    // range against the allocation before indexing, even for malformed files.
    if unsafe { VerQueryValueW(data.as_ptr().cast(), wide(key).as_ptr(), &mut p, &mut size) } == 0 {
        return None;
    }
    let start = (p as usize).checked_sub(data.as_ptr() as usize)?;
    let len = if binary {
        size as usize
    } else {
        (size as usize).checked_mul(2)?
    };
    data.get(start..start.checked_add(len)?)
}
fn versions(path: &[u16]) -> Vec<String> {
    // SAFETY: caller supplies a live NUL-terminated local path.
    let n = unsafe { GetFileVersionInfoSizeW(path.as_ptr(), null_mut()) };
    if n == 0 || n > 4 * 1024 * 1024 {
        return vec![];
    }
    let mut data = vec![0u8; n as usize];
    // SAFETY: buffer is n bytes long and remains alive for every query.
    if unsafe { GetFileVersionInfoW(path.as_ptr(), 0, n, data.as_mut_ptr().cast()) } == 0 {
        return vec![];
    }
    let Some([a, b, c, d, ..]) = query(&data, r"\VarFileInfo\Translation", true) else {
        return vec![];
    };
    let block = format!(r"\StringFileInfo\{b:02X}{a:02X}{d:02X}{c:02X}");
    ["ProductName", "CompanyName", "FileVersion"]
        .iter()
        .filter_map(|field| {
            let bytes = query(&data, &format!(r"{block}\{field}"), false)?;
            let text = String::from_utf16_lossy(
                &bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .take(100)
                    .map(|b| u16::from_le_bytes([b[0], b[1]]))
                    .take_while(|v| *v != 0)
                    .collect::<Vec<_>>(),
            );
            (!text.is_empty()).then_some(text)
        })
        .collect()
}
fn signer(path: &[u16]) -> Option<String> {
    let mut store = null_mut();
    let mut msg = null_mut();
    let mut encoding = 0;
    // SAFETY: obtain only embedded signer data. Handles returned on success
    // stay alive until both queries finish, and each handle is released once.
    unsafe {
        if CryptQueryObject(
            CERT_QUERY_OBJECT_FILE,
            path.as_ptr().cast(),
            CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
            CERT_QUERY_FORMAT_FLAG_BINARY,
            0,
            &mut encoding,
            null_mut(),
            null_mut(),
            &mut store,
            &mut msg,
            null_mut(),
        ) == 0
        {
            return None;
        }
        let mut size = 0;
        let name = (|| {
            if store.is_null()
                || msg.is_null()
                || CryptMsgGetParam(msg, CMSG_SIGNER_CERT_INFO_PARAM, 0, null_mut(), &mut size) == 0
                || size > 1024 * 1024
                || (size as usize) < std::mem::size_of::<CERT_INFO>()
            {
                return None;
            }
            let mut cert = vec![0usize; (size as usize).div_ceil(std::mem::size_of::<usize>())];
            if CryptMsgGetParam(
                msg,
                CMSG_SIGNER_CERT_INFO_PARAM,
                0,
                cert.as_mut_ptr().cast(),
                &mut size,
            ) == 0
            {
                return None;
            }
            let ctx = CertFindCertificateInStore(
                store,
                encoding,
                0,
                CERT_FIND_SUBJECT_CERT,
                cert.as_ptr().cast(),
                null(),
            );
            if ctx.is_null() {
                return None;
            }
            let mut out = [0u16; 512];
            let n = CertGetNameStringW(
                ctx,
                CERT_NAME_SIMPLE_DISPLAY_TYPE,
                0,
                null(),
                out.as_mut_ptr(),
                out.len() as u32,
            ) as usize;
            CertFreeCertificateContext(ctx);
            (n > 1 && n <= out.len()).then(|| String::from_utf16_lossy(&out[..n - 1]))
        })();
        if !msg.is_null() {
            CryptMsgClose(msg);
        }
        if !store.is_null() {
            CertCloseStore(store, 0);
        }
        name
    }
}
pub fn inspect(path: &str) -> io::Result<(String, Option<String>)> {
    local_binary(path)?;
    let p = wide(path);
    Ok((versions(&p).join(" · "), signer(&p)))
}
#[test]
fn rejects_remote_or_non_binary_sources() {
    for p in [
        r"\\host\share\p.exe",
        "file.dll",
        r"C:\a\..\b.dll",
        r"C:\app.cmd",
        "C:\\bad\0.exe",
    ] {
        assert!(local_binary(p).is_err())
    }
}
