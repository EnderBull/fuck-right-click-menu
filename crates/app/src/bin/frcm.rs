use frcm_core::{
    mcp::{dispatch, Access},
    resolve_portable_data_dir, ContextMenuScanner, FileSnapshotStore, MenuEntry, MenuScope,
    MutationEngine, ProtectionLevel, SnapshotStore,
};
use frcm_win_backend::{
    collect_probe_targets, notify_shell_assoc_changed, probe_com_titles_in_current_process,
    restart_explorer, WinRegistryStore, WinRegistryView, WinSendToStore, WinSystemEnv,
};
use std::io::{BufRead, Write};
use std::path::PathBuf;

fn stdio_access(flag: Option<&str>) -> Access {
    match flag {
        Some("--standard") => Access::Standard,
        Some("--advanced") => Access::Advanced,
        _ => Access::ReadOnly,
    }
}

fn cli_writes(command: &str, access: Access) -> bool {
    matches!(
        command,
        "disable" | "enable" | "delete" | "clean-dead" | "win11-style" | "rollback"
    ) || (command == "mcp" && access != Access::ReadOnly)
}

#[test]
fn only_read_only_stdio_may_skip_the_protected_update_check() {
    for flag in [None, Some("--readonly"), Some("--unknown")] {
        assert_eq!(stdio_access(flag), Access::ReadOnly);
        assert!(!cli_writes("mcp", stdio_access(flag)));
    }
    for flag in ["--standard", "--advanced"] {
        assert!(cli_writes("mcp", stdio_access(Some(flag))));
    }
    for cmd in [
        "disable",
        "enable",
        "delete",
        "clean-dead",
        "win11-style",
        "rollback",
    ] {
        assert!(cli_writes(cmd, Access::ReadOnly));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--internal-menu-sample") {
        if let Some(kind) = args.get(1) {
            if let Ok(labels) = frcm_win_backend::com_probe::sample(kind) {
                println!("{}", serde_json::to_string(&labels).unwrap_or_default());
            }
        }
        return;
    }
    if args.is_empty() || args[0].starts_with('-') {
        run_scan(&args);
        return;
    }

    // The recovery vault intentionally denies ordinary users. Read-only
    // stdio must be able to query menus without opening that directory.
    let access = stdio_access(args.get(1).map(String::as_str));
    let _lease = if cli_writes(&args[0], access) {
        Some(frcm_win_backend::writer_lease().unwrap_or_else(|_| {
            eprintln!("Writer unavailable. Check the active app and any pending update.");
            std::process::exit(1)
        }))
    } else {
        None
    };
    match args[0].as_str() {
        "scan" => run_scan(&args[1..]),
        "disable" => run_toggle(&args[1..], false),
        "enable" => run_toggle(&args[1..], true),
        "delete" => run_delete(&args[1..]),
        "clean-dead" => run_clean_dead(&args[1..]),
        "win11-style" => run_win11_style(&args[1..]),
        "snapshots" => run_snapshots(),
        "rollback" => run_rollback(&args[1..]),
        "refresh-shell" => run_refresh_shell(&args[1..]),
        "probe-titles" => {
            if frcm_win_backend::is_process_elevated() {
                eprintln!("Run this probe without elevation");
                return;
            }
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("internal-probe")
                .spawn()
                .unwrap();
            let start = std::time::Instant::now();
            while matches!(child.try_wait(), Ok(None)) {
                if start.elapsed() >= std::time::Duration::from_secs(6) {
                    if child.kill().is_ok() {
                        let _ = child.wait();
                    }
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
        }
        "internal-probe" => run_probe_titles(),
        "mcp" => run_mcp_stdio(access),
        "help" | "-h" | "--help" => print_usage(),
        other => {
            eprintln!("未知子命令: {other}");
            print_usage();
            std::process::exit(2);
        }
    }
}

fn open_snapshot_store() -> (FileSnapshotStore, PathBuf, bool) {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."));
    let local_appdata = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let resolved = resolve_portable_data_dir(&exe_dir, local_appdata.as_deref());
    let backups_dir = resolved.data_dir.join("backups");
    let store = frcm_win_backend::login::store(backups_dir.clone());
    (store, backups_dir, resolved.is_portable)
}

fn run_scan(args: &[String]) {
    let mut json_output = false;
    let mut dead_only = false;
    let mut third_party_only = false;
    let mut show_id = false;
    let mut scope_filter: Option<MenuScope> = None;
    let mut limit: usize = 30;

    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--summary" => {}
            "--json" => json_output = true,
            "--dead-only" => dead_only = true,
            "--third-party-only" => third_party_only = true,
            "--show-id" => show_id = true,
            "--scope" => {
                idx += 1;
                if let Some(val) = args.get(idx) {
                    scope_filter = parse_scope(val);
                    if scope_filter.is_none() {
                        eprintln!("未知 scope 参数: {val}");
                        print_usage();
                        std::process::exit(2);
                    }
                }
            }
            "--limit" => {
                idx += 1;
                if let Some(val) = args.get(idx) {
                    limit = val.parse().unwrap_or(30);
                }
            }
            "-h" | "--help" => {
                print_usage();
                return;
            }
            other => {
                eprintln!("未知参数: {other}");
                print_usage();
                std::process::exit(2);
            }
        }
        idx += 1;
    }

    let reg = WinRegistryView::new();
    let env = WinSystemEnv::new();
    let report = ContextMenuScanner::new(&reg, &env).scan_all();

    if json_output {
        match serde_json::to_string_pretty(&report) {
            Ok(text) => println!("{text}"),
            Err(err) => {
                eprintln!("JSON 序列化失败: {err}");
                std::process::exit(1);
            }
        }
        return;
    }

    let s = &report.summary;
    println!("=== Fuck Right-Click Menu (只读扫描报告) ===");
    println!(
        "总计: {} 项 | 已启用: {} | 已禁用: {} | 失效残余: {}",
        s.total, s.enabled, s.disabled, s.dead_entries
    );
    println!(
        "保护分类: 系统核心(锁定) {} | 系统可选 {} | 第三方 {}",
        s.system_critical, s.system_optional, s.third_party
    );
    println!(
        "Shell Extensions\\Blocked 屏蔽数: {} | Win11 经典菜单覆盖: {}",
        s.blocked_clsid_count,
        if s.win11_classic_menu_enabled {
            "已启用(经典)"
        } else {
            "默认(Win11 新版现代)"
        }
    );
    println!("\n按生效位置统计:");
    for (scope_key, count) in &s.by_scope {
        println!("  - {:<14} : {}", scope_key, count);
    }

    let filtered: Vec<_> = report
        .entries
        .iter()
        .filter(|e| scope_filter.is_none_or(|sc| e.scope == sc))
        .filter(|e| !dead_only || e.is_dead_entry)
        .filter(|e| !third_party_only || e.protection == ProtectionLevel::ThirdParty)
        .collect();

    println!(
        "\n匹配条目 {} 项（最多展示 {} 项，可加 --limit / --scope / --show-id）:",
        filtered.len(),
        limit
    );
    for entry in filtered.into_iter().take(limit) {
        let dead_tag = if entry.is_dead_entry { " [失效]" } else { "" };
        let filter_tag = match (&entry.scope, &entry.item_type_filter) {
            (MenuScope::Win11Modern, Some(f)) => format!(" ({f})"),
            _ => String::new(),
        };
        if show_id {
            println!(
                "  [{}] [{}][{}] {} — {}{}{}",
                entry.id,
                entry.protection.as_str(),
                entry.status.as_str(),
                entry.display_name,
                entry.source_app,
                filter_tag,
                dead_tag
            );
        } else {
            println!(
                "  [{:<12}][{:<15}][{:<16}] {} — 来源: {}{}{}",
                entry.scope.as_str(),
                entry.protection.as_str(),
                entry.status.as_str(),
                entry.display_name,
                entry.source_app,
                filter_tag,
                dead_tag
            );
        }
    }
}

fn find_entry_by_id(id: &str) -> MenuEntry {
    let reg = WinRegistryView::new();
    let env = WinSystemEnv::new();
    let report = ContextMenuScanner::new(&reg, &env).scan_all();
    match report.entries.into_iter().find(|e| e.id == id) {
        Some(e) => e,
        None => {
            eprintln!("未找到条目 ID: {id}（可先运行 `frcm scan --show-id` 查看准确 ID）");
            std::process::exit(1);
        }
    }
}

fn run_toggle(args: &[String], enable: bool) {
    let Some(id) = args.first() else {
        eprintln!(
            "请提供条目 ID，例如: frcm {} <entry_id>",
            if enable { "enable" } else { "disable" }
        );
        std::process::exit(2);
    };
    let entry = find_entry_by_id(id);
    let mut store = WinRegistryStore::new();
    let (mut snaps, backups_dir, _) = open_snapshot_store();
    let mut sendto = WinSendToStore::new();
    let scripts = snaps.backups_dir().parent().unwrap().join("scripts");
    let mut engine = MutationEngine::new(&mut store, &mut snaps)
        .with_sendto(&mut sendto)
        .with_scripts_dir(scripts);

    let res = if enable {
        engine.enable_entry(&entry)
    } else {
        engine.disable_entry(&entry)
    };

    match res {
        Ok(outcome) => {
            notify_shell_assoc_changed();
            println!("操作成功: {}", outcome.action);
            println!(
                "自动快照 ID: {}（备份目录: {}）",
                outcome.snapshot_id,
                backups_dir.display()
            );
            if outcome.requires_explorer_restart {
                println!(
                    "提示: COM/Win11 现代扩展变更可能需要重启资源管理器生效，可执行 `frcm refresh-shell --restart-explorer --yes`。"
                );
            }
        }
        Err(err) => {
            eprintln!("操作已中止: {err}");
            std::process::exit(1);
        }
    }
}

fn run_delete(args: &[String]) {
    let Some(id) = args.first() else {
        eprintln!("请提供条目 ID，并附带 `--yes` 二次确认，例如: frcm delete <entry_id> --yes");
        std::process::exit(2);
    };
    if !args.iter().any(|a| a == "--yes") {
        eprintln!(
            "物理删除需要显式二次确认：请添加 `--yes` 参数（执行前会自动保存 JSON + .reg 快照）。"
        );
        std::process::exit(2);
    }
    let entry = find_entry_by_id(id);
    let mut store = WinRegistryStore::new();
    let (mut snaps, backups_dir, _) = open_snapshot_store();
    let mut sendto = WinSendToStore::new();
    let scripts = snaps.backups_dir().parent().unwrap().join("scripts");
    let mut engine = MutationEngine::new(&mut store, &mut snaps)
        .with_sendto(&mut sendto)
        .with_scripts_dir(scripts);

    match engine.delete_entry(&entry) {
        Ok(outcome) => {
            notify_shell_assoc_changed();
            println!("已备份并删除: {}", outcome.action);
            println!(
                "快照 ID: {}（还原命令: `frcm rollback {}`，.reg 备份位于 {}）",
                outcome.snapshot_id,
                outcome.snapshot_id,
                backups_dir.display()
            );
        }
        Err(err) => {
            eprintln!("删除已中止: {err}");
            std::process::exit(1);
        }
    }
}

fn run_clean_dead(args: &[String]) {
    if !args.iter().any(|a| a == "--yes") {
        eprintln!(
            "批量清理失效残余需要显式确认：请添加 `--yes` 参数（清理前会自动生成可一键还原快照）。"
        );
        std::process::exit(2);
    }
    let reg = WinRegistryView::new();
    let env = WinSystemEnv::new();
    let report = ContextMenuScanner::new(&reg, &env).scan_all();

    let mut store = WinRegistryStore::new();
    let (mut snaps, backups_dir, _) = open_snapshot_store();
    let mut sendto = WinSendToStore::new();
    let scripts = snaps.backups_dir().parent().unwrap().join("scripts");
    let mut engine = MutationEngine::new(&mut store, &mut snaps)
        .with_sendto(&mut sendto)
        .with_scripts_dir(scripts);
    match engine.clean_dead_entries(&report.entries) {
        Ok(outcome) => {
            notify_shell_assoc_changed();
            println!("清理完成: {}", outcome.action);
            println!(
                "快照 ID: {}（备份目录: {}）",
                outcome.snapshot_id,
                backups_dir.display()
            );
        }
        Err(err) => {
            eprintln!("未执行清理: {err}");
            std::process::exit(1);
        }
    }
}

fn run_win11_style(args: &[String]) {
    let enable_classic = match args.first().map(String::as_str) {
        Some("classic") => true,
        Some("modern") => false,
        _ => {
            eprintln!("用法: frcm win11-style <classic|modern>");
            std::process::exit(2);
        }
    };

    let mut store = WinRegistryStore::new();
    let (mut snaps, backups_dir, _) = open_snapshot_store();
    let mut sendto = WinSendToStore::new();
    let scripts = snaps.backups_dir().parent().unwrap().join("scripts");
    let mut engine = MutationEngine::new(&mut store, &mut snaps)
        .with_sendto(&mut sendto)
        .with_scripts_dir(scripts);
    match engine.set_win11_classic_menu(enable_classic) {
        Ok(outcome) => {
            println!("切换成功: {}", outcome.action);
            println!(
                "自动快照 ID: {}（备份目录: {}）",
                outcome.snapshot_id,
                backups_dir.display()
            );
            println!(
                "提示: 需重启资源管理器生效，可执行 `frcm refresh-shell --restart-explorer --yes`。"
            );
        }
        Err(err) => {
            eprintln!("切换失败: {err}");
            std::process::exit(1);
        }
    }
}

fn run_snapshots() {
    let (snaps, backups_dir, is_portable) = open_snapshot_store();
    println!(
        "快照备份目录 ({}): {}",
        if is_portable {
            "绿色便携"
        } else {
            "本地降级"
        },
        backups_dir.display()
    );
    match snaps.list() {
        Ok(list) if list.is_empty() => println!("暂无快照记录。"),
        Ok(list) => {
            let book = snaps.guard_book().ok();
            for rec in list {
                let state = if rec.rolled_back {
                    "已回滚"
                } else if rec.pending() {
                    "待恢复"
                } else if book.as_ref().is_some_and(|b| rec.expired(b)) {
                    "规则恢复记录已过期"
                } else if rec.archive_only() || book.is_none() {
                    "仅供核对"
                } else {
                    "可回滚"
                };
                println!(
                    "  [{}] [{}] {} ({} 项操作, reg={})",
                    rec.id,
                    state,
                    rec.action,
                    rec.operations.len(),
                    rec.reg_backup_file.as_deref().unwrap_or("-")
                );
            }
        }
        Err(err) => {
            eprintln!("读取快照列表失败: {err}");
            std::process::exit(1);
        }
    }
}

fn run_rollback(args: &[String]) {
    let mut store = WinRegistryStore::new();
    let (mut snaps, _, _) = open_snapshot_store();
    let mut sendto = WinSendToStore::new();
    let scripts = snaps.backups_dir().parent().unwrap().join("scripts");
    if let Some(id) = args.first() {
        if snaps
            .load(id)
            .and_then(|r| snaps.guard_book().map(|b| r.guarded(&b)))
            .unwrap_or(true)
            && !args.iter().any(|s| s == "--confirm-guard")
        {
            eprintln!("回滚可能改变关联保护，请核对后加 --confirm-guard / Review protection changes first");
            std::process::exit(1);
        }
    }
    let mut engine = MutationEngine::new(&mut store, &mut snaps)
        .with_sendto(&mut sendto)
        .with_scripts_dir(scripts);

    let res = match args.first() {
        Some(id) => engine.rollback_snapshot(id),
        None => engine.rollback_latest(),
    };
    match res {
        Ok(rec) => {
            notify_shell_assoc_changed();
            println!("已回滚快照 [{}]: {}", rec.id, rec.action);
            println!("提示: 如涉及 COM/Win11 现代扩展或菜单风格切换，可执行 `frcm refresh-shell --restart-explorer --yes` 立即生效。");
        }
        Err(err) => {
            eprintln!("回滚失败: {err}");
            std::process::exit(1);
        }
    }
}

fn run_refresh_shell(args: &[String]) {
    notify_shell_assoc_changed();
    if args.iter().any(|a| a == "--restart-explorer") {
        if !args.iter().any(|a| a == "--yes") {
            eprintln!("将强制结束当前桌面外壳，请结束文件传输后添加 --yes 确认。");
            std::process::exit(2);
        }
        match restart_explorer() {
            Ok(()) => println!("已广播 Shell 刷新通知并安全重启 explorer.exe。"),
            Err(err) => {
                eprintln!("重启 explorer.exe 失败: {err}");
                std::process::exit(1);
            }
        }
    } else {
        println!("已发送轻量 Shell 刷新通知 (SHCNE_ASSOCCHANGED)。如需彻底生效请加 `--restart-explorer`。");
    }
}

fn run_probe_titles() {
    let reg = WinRegistryView::new();
    let env = WinSystemEnv::new();
    let report = ContextMenuScanner::new(&reg, &env).scan_all();
    let targets = collect_probe_targets(&report.entries);
    let probed = probe_com_titles_in_current_process(&targets);
    println!(
        "探测 {} 个 COM/Win11 CLSID，成功获取 {} 个实际菜单标题:",
        targets.len(),
        probed.len()
    );
    for (clsid, title) in &probed {
        let orig = report
            .entries
            .iter()
            .find(|e| e.clsid.as_deref() == Some(clsid.as_str()))
            .map(|e| e.display_name.as_str())
            .unwrap_or("-");
        println!("  {} | 原名: {} => 实际菜单: {}", clsid, orig, title);
    }
}

// PowerShell 5.1 can emit a UTF-8 BOM before the first JSON-RPC line.
fn mcp_line(line: &str) -> &str {
    // Windows PowerShell 5.1 can emit a BOM for both the pipe and its encoding.
    line.trim_start_matches('\u{feff}').trim()
}

#[test]
fn powershell_line_preamble_does_not_swallow_a_request() {
    assert_eq!(mcp_line("\u{feff} {\"id\":1}\r\n"), r#"{"id":1}"#);
    assert_eq!(mcp_line("\u{feff}\u{feff}{}\r\n"), "{}");
    assert_eq!(mcp_line(" \n"), "");
}

fn run_mcp_stdio(access: Access) {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut reg = WinRegistryStore::new();
    let env = WinSystemEnv::new();
    let (mut snaps, backups_dir, _) = open_snapshot_store();
    let scripts_dir = backups_dir
        .parent()
        .map(|p| p.join("scripts"))
        .unwrap_or_else(|| PathBuf::from("scripts"));
    let mut sendto = WinSendToStore::new();

    let mut reader = stdin.lock();
    loop {
        use std::io::Read;
        let mut line = String::new();
        let Ok(n) = reader.by_ref().take(1_048_577).read_line(&mut line) else {
            break;
        };
        if n == 0 || n > 1_048_576 {
            break;
        }
        let trimmed = mcp_line(&line);
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        let out = dispatch(
            &req,
            &mut reg,
            &env,
            &mut snaps,
            &mut sendto,
            Some(&scripts_dir),
            access,
        );
        if out.mutated_action.is_some() {
            notify_shell_assoc_changed();
        }
        if let Some(resp) = out.response {
            if let Ok(text) = serde_json::to_string(&resp) {
                let _ = writeln!(stdout, "{text}");
                let _ = stdout.flush();
            }
        }
    }
}

fn parse_scope(raw: &str) -> Option<MenuScope> {
    match raw.to_ascii_lowercase().as_str() {
        "file" | "*" => Some(MenuScope::AllFiles),
        "directory" | "dir" => Some(MenuScope::Directory),
        "directory_bg" | "bg" => Some(MenuScope::DirectoryBackground),
        "folder" => Some(MenuScope::Folder),
        "drive" => Some(MenuScope::Drive),
        "desktop_bg" | "desktop" => Some(MenuScope::DesktopBackground),
        "win11" | "win11_modern" | "modern" => Some(MenuScope::Win11Modern),
        "new" | "shell_new" => Some(MenuScope::ShellNew),
        "sendto" | "send_to" => Some(MenuScope::SendTo),
        _ => None,
    }
}

fn print_usage() {
    println!("Fuck Right-Click Menu CLI (阶段 2 核心验证入口)");
    println!("  frcm scan [--scope <file|dir|bg|folder|drive|desktop|win11|new|sendto>] [--third-party-only] [--dead-only] [--show-id] [--limit N] [--json]");
    println!("  frcm disable <entry_id>            无损禁用并自动创建快照");
    println!("  frcm enable <entry_id>             恢复启用并自动创建快照");
    println!("  frcm delete <entry_id> --yes       自动备份 JSON+.reg 后物理删除");
    println!("  frcm clean-dead --yes              自动备份后批量清理失效残余项");
    println!("  frcm win11-style <classic|modern>  切换 Win11 经典/新版菜单风格");
    println!("  frcm snapshots                     查看历史自动备份快照");
    println!("  frcm rollback [snapshot_id] [--confirm-guard] 一键回滚最近一次或指定快照");
    println!("  frcm refresh-shell [--restart-explorer --yes]");
    println!(
        "  frcm mcp [--standard|--advanced]   默认只读，以标准 stdio MCP Server 模式运行（供 AI Agent 调用）"
    );
}

// Exercise the actual GUI models and handlers from the non-elevated CLI test binary.
// The desktop entry point, registry worker and sign-in hooks are never started.
#[cfg(test)]
#[allow(dead_code)]
#[path = "../main.rs"]
mod desktop;

#[test]
fn loopback_status_rotation_and_shutdown() {
    use std::{
        io::Read,
        net::{TcpListener, TcpStream},
        sync::{Arc, Mutex},
        time::Duration,
    };
    let port = TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let old = "a".repeat(64);
    let new = "b".repeat(64);
    let mut server = desktop::mcp_http::McpHttpServer::start(
        port,
        old.clone(),
        Access::ReadOnly,
        PathBuf::new(),
        PathBuf::new(),
        Arc::new(Mutex::new(())),
        |_| panic!("status must not mutate"),
    )
    .unwrap();
    let status = |token: &str, extra: &str| {
        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        write!(client,"GET /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n{extra}\r\n").unwrap();
        let mut response = String::new();
        client.read_to_string(&mut response).unwrap();
        response.split_whitespace().nth(1).unwrap().to_owned()
    };
    assert_eq!(status(&old, ""), "200");
    assert_eq!(status(&old, "Origin: null\r\n"), "403");
    server.rotate(new.clone());
    assert_eq!(status(&old, ""), "401");
    assert_eq!(status(&new, ""), "200");
    let mut partial = TcpStream::connect(("127.0.0.1", port)).unwrap();
    partial.write_all(b"GET /mcp HTTP/1.1\r\n").unwrap();
    std::thread::sleep(Duration::from_millis(100));
    let start = std::time::Instant::now();
    let handle = server.retire().unwrap();
    assert!(start.elapsed() < Duration::from_secs(1));
    drop(partial);
    handle.join().unwrap();
}
