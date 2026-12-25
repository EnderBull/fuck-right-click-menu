use crate::model::{MenuEntry, MenuKind};
use crate::protection::normalize_clsid;

/// Returns the authentic localized Windows right-click menu caption for well-known
/// built-in shell verbs, built-in COM handlers, and common Win11 modern commands
/// when registry metadata only stores internal English keys.
pub fn known_localized_title(entry: &MenuEntry, zh: bool) -> Option<&'static str> {
    if let Some(clsid) = entry.clsid.as_deref().and_then(normalize_clsid) {
        if let Some(title) = match_known_clsid(&clsid, zh) {
            return Some(title);
        }
    }

    let raw_lower = entry.raw_name.trim().to_ascii_lowercase();
    let display_lower = entry.display_name.trim().to_ascii_lowercase();

    match entry.kind {
        MenuKind::ClassicShell => match_known_shell_verb(&raw_lower, zh),
        MenuKind::ClassicCom => {
            match_known_com_name(&raw_lower, zh).or_else(|| match_known_com_name(&display_lower, zh))
        }
        MenuKind::Win11ModernCom => match_known_win11_verb(&raw_lower, zh),
        MenuKind::ShellNew | MenuKind::SendTo => match_known_sendto_name(&display_lower, zh),
    }
}

fn match_known_clsid(clsid: &str, zh: bool) -> Option<&'static str> {
    let pair = match clsid {
        "{09799AFB-AD67-11D1-ABCD-00C04FC30936}" => ("打开方式", "Open with"),
        "{7BA4C740-9E81-11CF-99D3-00AA004AE837}" => ("发送到", "Send to"),
        "{F3D06E7C-1E45-4A26-847E-F9FCDEE59BE0}" => ("复制文件地址", "Copy as path"),
        "{D969A300-E7FF-11D0-A93B-00A0C90F2719}" => ("新建", "New"),
        "{A470F8CF-A1E8-4F65-8335-227475AA5C46}" => ("加密", "Encrypt"),
        "{F81E9010-6EA4-11CE-A7FF-00AA003CA9F6}" => ("授予访问权限", "Give access to"),
        "{596AB062-B4D2-4215-9F74-E9109B0A8153}" => ("还原以前的版本", "Restore previous versions"),
        "{7AD84985-87B4-4A16-BE58-8B72A5B390F7}" => ("播放到设备", "Cast to Device"),
        "{E2BF9676-5F8F-435C-97EB-11607A5BEDF7}" => ("共享", "Share"),
        "{90AA3A4E-1CBA-4233-B8BB-535773D48449}" => ("固定到任务栏", "Pin to taskbar"),
        "{A2A9545D-A0C2-42B4-9708-A0B2BADD77C8}" => ("固定到「开始」屏幕", "Pin to Start"),
        "{09A47860-11B0-4DA5-AFA5-26D86198A780}" => (
            "使用 Microsoft Defender 扫描",
            "Scan with Microsoft Defender",
        ),
        "{474C98EE-CF3D-41F5-80E3-4AAB0AB04301}" => ("脱机文件", "Offline Files"),
        "{E61BF828-5E63-4287-BEF1-60B1A4FDE0E3}" => ("工作文件夹", "Work Folders"),
        "{3D1975AF-48C6-4F8E-A182-BE0E08FA86A9}"
        | "{A70C977A-BF00-412C-90B7-034C51DA2439}" => ("NVIDIA 控制面板", "NVIDIA Control Panel"),
        "{23170F69-40C1-278A-1000-000100020000}" => ("7-Zip", "7-Zip"),
        "{CB3D0F55-BC2C-4C1A-85ED-23ED75B5106B}" => ("OneDrive 同步与共享", "OneDrive"),
        _ => return None,
    };
    Some(if zh { pair.0 } else { pair.1 })
}

fn match_known_shell_verb(verb: &str, zh: bool) -> Option<&'static str> {
    let pair = match verb {
        "open" => ("打开", "Open"),
        "opennewprocess" => ("在新进程中打开", "Open in new process"),
        "opennewwindow" => ("在新窗口中打开", "Open in new window"),
        "opennewtab" => ("在新标签页中打开", "Open in new tab"),
        "explore" => ("打开（资源管理器）", "Explore"),
        "find" => ("查找", "Find"),
        "cmd" => ("在此处打开命令窗口", "Open command window here"),
        "powershell" => ("在此处打开 PowerShell 窗口", "Open PowerShell window here"),
        "pintohome" => ("固定到快速访问", "Pin to Quick access"),
        "pintostartscreen" => ("固定到「开始」屏幕", "Pin to Start"),
        "runas" | "runasuser" => ("以管理员身份运行", "Run as administrator"),
        "print" => ("打印", "Print"),
        "edit" => ("编辑", "Edit"),
        "play" => ("播放", "Play"),
        "setdesktopwallpaper" => ("设置为桌面背景", "Set as desktop background"),
        "rotateleft" => ("向左旋转", "Rotate left"),
        "rotateright" => ("向右旋转", "Rotate right"),
        "slideshow" => ("幻灯片放映", "Slide show"),
        "updateencryptionsettings" => ("文件所有权", "File ownership"),
        "encrypt-bde" | "encrypt-bde-elev" => ("启用 BitLocker", "Turn on BitLocker"),
        "manage-bde" => ("管理 BitLocker", "Manage BitLocker"),
        "format" => ("格式化", "Format"),
        "eject" => ("弹出", "Eject"),
        "mount" => ("装载", "Mount"),
        "autoplay" => ("自动播放", "AutoPlay"),
        "windows.modernshare" | "windows.share" => ("共享", "Share"),
        "copyaspath" => ("复制文件地址", "Copy as path"),
        "properties" => ("属性", "Properties"),
        "delete" => ("删除", "Delete"),
        "rename" => ("重命名", "Rename"),
        _ => return None,
    };
    Some(if zh { pair.0 } else { pair.1 })
}

fn match_known_com_name(name: &str, zh: bool) -> Option<&'static str> {
    let pair = match name {
        "open with" => ("打开方式", "Open with"),
        "open with encryptionmenu" | "encryptionmenu" => ("加密", "Encrypt"),
        "sharing" => ("授予访问权限", "Give access to"),
        "start menu pin" => ("固定到「开始」屏幕", "Pin to Start"),
        "taskband pin" => ("固定到任务栏", "Pin to taskbar"),
        "workfolders" => ("工作文件夹", "Work Folders"),
        "offline files" => ("脱机文件", "Offline Files"),
        "previous versions property page" => ("还原以前的版本", "Restore previous versions"),
        "new" => ("新建", "New"),
        "nvcpldesktopcontext" => ("NVIDIA 控制面板", "NVIDIA Control Panel"),
        "filesyncex" => ("OneDrive 菜单", "OneDrive"),
        "hrshell" => ("火绒安全扫描", "Huorong Security Scan"),
        "hrshredshell" => ("火绒文件粉碎", "Huorong File Shredder"),
        "accext" => ("Adobe Creative Cloud", "Adobe Creative Cloud"),
        "adobe.acrobat.contextmenu" => ("Adobe Acrobat 菜单", "Adobe Acrobat"),
        _ => return None,
    };
    Some(if zh { pair.0 } else { pair.1 })
}

fn match_known_win11_verb(verb_id: &str, zh: bool) -> Option<&'static str> {
    let pair = match verb_id {
        "editinpaint" => ("使用画图编辑", "Edit with Paint"),
        "ashelledit" => ("使用照片编辑", "Edit with Photos"),
        "openinnotepad" => ("在记事本中编辑", "Edit in Notepad"),
        "openterminalhere" => ("在终端中打开", "Open in Terminal"),
        "openwithcode" => ("通过 Code 打开", "Open with Code"),
        "powerrenamecommand" => ("使用 PowerRename 批量重命名", "Rename with PowerRename"),
        "imageresizercommand" => ("使用 Image Resizer 调整图片大小", "Resize with Image Resizer"),
        "filelocksmithcommand" => ("使用 File Locksmith 解锁", "Unlock with File Locksmith"),
        "createadobepdf" => ("转换为 Adobe PDF", "Convert to Adobe PDF"),
        "editcommand" => ("使用 Adobe Acrobat 编辑", "Edit with Adobe Acrobat"),
        "askm365copilot" => ("询问 Copilot", "Ask Copilot"),
        "editwith" => ("使用 Clipchamp 编辑", "Edit with Clipchamp"),
        "bandiviewshellmenu" | "bandiviewshellextension" => ("使用 BandiView 查看", "View with BandiView"),
        "playwithvivid" => ("使用 Vivid Player 播放", "Play with Vivid Player"),
        "openprojectincodex" => ("在 Codex 中打开项目", "Open project in Codex"),
        "mainmenuwiththundershell" => ("使用迅雷下载 / 上传", "Thunder Menu"),
        "pixpincontextmenu" => ("使用 PixPin 贴图 / 截图", "PixPin"),
        "hrcontextmenu" => ("使用火绒安全扫描", "Scan with Huorong"),
        _ => return None,
    };
    Some(if zh { pair.0 } else { pair.1 })
}

fn match_known_sendto_name(name: &str, zh: bool) -> Option<&'static str> {
    let pair = match name {
        "compressed (zipped) folder.zfsendtotarget" => ("压缩(zipped)文件夹", "Compressed (zipped) folder"),
        "desktop (create shortcut).desklink" => ("桌面快捷方式", "Desktop (create shortcut)"),
        "mail recipient.mapimail" => ("邮件接收者", "Mail recipient"),
        _ => return None,
    };
    Some(if zh { pair.0 } else { pair.1 })
}
