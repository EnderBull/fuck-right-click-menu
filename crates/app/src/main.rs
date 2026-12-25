use frcm_core::{ContextMenuScanner, MenuScope, ProtectionLevel};
use frcm_win_backend::{WinRegistryView, WinSystemEnv};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut json_output = false;
    let mut dead_only = false;
    let mut third_party_only = false;
    let mut scope_filter: Option<MenuScope> = None;
    let mut limit: usize = 30;

    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--summary" => {}
            "--json" => json_output = true,
            "--dead-only" => dead_only = true,
            "--third-party-only" => third_party_only = true,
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
    let scanner = ContextMenuScanner::new(&reg, &env);
    let report = scanner.scan_all();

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
    println!("=== Fuck Right-Click Menu (阶段 1 只读体检模式 · 零注册表写入) ===");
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
        "\n匹配条目 {} 项（最多展示 {} 项，可加 --limit 或 --scope 筛选）:",
        filtered.len(),
        limit
    );
    for entry in filtered.into_iter().take(limit) {
        let dead_tag = if entry.is_dead_entry { " [失效]" } else { "" };
        let filter_tag = match (&entry.scope, &entry.item_type_filter) {
            (MenuScope::Win11Modern, Some(f)) => format!(" ({f})"),
            _ => String::new(),
        };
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
    println!(
        "用法: frcm [--summary] [--scope <file|dir|bg|folder|drive|desktop|win11|new|sendto>] [--third-party-only] [--dead-only] [--limit N] [--json]"
    );
}
