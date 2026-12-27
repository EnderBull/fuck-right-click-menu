use super::*;
use frcm_core::{
    guard::{self, Policy},
    management::{self as mg, History},
    mutation::batch::{self, Preview},
};
use serde_json::{json, Value};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Desk {
    pub history: History,
    pub bytes: u64,
    pub observations: Option<(bool, Vec<String>)>,
    pub preview: Option<Box<Preview>>,
    app: String,
    pub(super) selected: BTreeSet<String>,
    focus: String,
    mode: String,
    pub(super) armed: String,
    days: u64,
}

pub(super) fn scan(
    store: &mut FileSnapshotStore,
    report: &ScanReport,
) -> Result<(History, u64), String> {
    let mut h = store.history().map_err(|e| e.to_string())?;
    if h.observe(mg::capture(report)) {
        store.save_history(&h).map_err(|e| e.to_string())?
    }
    let bytes = std::fs::read_dir(store.backups_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|f| f.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum();
    Ok((h, bytes))
}

pub(super) fn work(
    store: &mut FileSnapshotStore,
    reg: &mut WinRegistryStore,
    arg: &str,
) -> Result<Option<Box<Preview>>, String> {
    let data: Value = serde_json::from_str(arg).map_err(|e| e.to_string())?;
    let key = data["key"].as_str().ok_or("Action missing")?;
    let id = data["id"].as_str().unwrap_or_default();
    let report = fresh_report();
    let err = |e: frcm_core::MutationError| e.to_string();
    let b = store.guard_book().map_err(err)?;
    match key {
        "preview" | "apply" => {
            let a = serde_json::from_value(data["action"].clone()).map_err(|e| e.to_string())?;
            let ids: Vec<String> =
                serde_json::from_value(data["ids"].clone()).map_err(|e| e.to_string())?;
            if key == "preview" {
                return batch::preview(reg, &b, &report, a, &ids)
                    .map(|p| Some(Box::new(p)))
                    .map_err(err);
            }
            let out = MutationEngine::new(reg, store)
                .apply_batch(&report, a, &ids, data["token"].as_str().unwrap_or_default())
                .map_err(err)?;
            if out.affected_count > 0 {
                notify_shell_assoc_changed()
            }
        }
        "allow" | "watch_app" | "accept" | "ignore" => {
            if mg::revision(&report.entries).map_err(err)? != data["revision"] {
                return Err("菜单已变化，请刷新 / Menu changed. Rescan first.".into());
            }
            match key {
                "allow" => {
                    if mg::revision(&b.rules).map_err(err)? != data["rules"] {
                        return Err("规则已变化 / Rule changed".into());
                    }
                    guard::allow(
                        reg,
                        store,
                        &report,
                        id,
                        data["minutes"].as_u64().ok_or("Time missing")?,
                        guard::now(),
                    )
                    .map_err(err)?;
                    notify_shell_assoc_changed();
                }
                "watch_app" => {
                    guard::watch_app(store, &report, id, data["on"] == true).map_err(err)?
                }
                _ => {
                    let mut h = store.history().map_err(err)?;
                    let now = mg::capture(&report);
                    if key == "accept" {
                        h.confirm(&now)
                    } else {
                        h.ignore(&now, id)
                    }
                    store.save_history(&h).map_err(err)?;
                }
            }
        }
        "save_note" | "remember" | "clear_search" => {
            let mut h = store.history().map_err(err)?;
            let value = data["text"].as_str().unwrap_or_default().trim();
            if value.chars().count() > 120 || value.chars().any(char::is_control) {
                return Err("最多 120 字 / Max 120 characters".into());
            }
            match key {
                "remember" if !value.is_empty() => {
                    h.searches.retain(|s| s != value);
                    h.searches.insert(0, value.into());
                    h.searches.truncate(8)
                }
                "save_note" => {
                    store.load(id).map_err(err)?;
                    if value.is_empty() {
                        h.notes.remove(id);
                    } else {
                        h.notes.insert(id.into(), value.into());
                    }
                }
                "clear_search" => h.searches.clear(),
                _ => return Err("先在顶部输入搜索词 / Enter a search first".into()),
            }
            store.save_history(&h).map_err(err)?;
        }
        _ => return Err("Unsupported action".into()),
    }
    Ok(None)
}
fn row(
    id: &str,
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    tag: impl Into<SharedString>,
    extra: &str,
    alert: bool,
) -> DeskRow {
    DeskRow {
        id: id.into(),
        title: title.into(),
        detail: detail.into(),
        tag: tag.into(),
        extra: extra.into(),
        alert,
        active: false,
    }
}
fn btn(k: &str, s: &str, primary: bool) -> DeskButton {
    DeskButton {
        key: k.into(),
        label: s.into(),
        primary,
    }
}
fn label(key: &str, zh: bool) -> &str {
    let (cn, en) = match key {
        "product_hint" => ("产品路径线索", "Product hint"),
        "install_path" => ("安装路径", "Install path"),
        "binary" => ("程序路径", "Binary path"),
        "sendto" => ("快捷方式", "Shortcuts"),
        "package" => ("应用包", "Package"),
        "system" => ("系统", "System"),
        "unknown" => ("归属待确认", "Unknown"),
        "added" => ("新增", "Added"),
        "missing" => ("缺失", "Missing"),
        "renamed" => ("改名", "Renamed"),
        "target" => ("路径或归属", "Path or app"),
        "command" => ("命令", "Command"),
        "class" => ("扩展编号", "Class"),
        "returned" => ("重新启用", "Re-enabled"),
        "disabled" => ("已禁用", "Disabled"),
        "status" => ("状态", "Status"),
        "protected_or_unsupported" => ("受保护或不支持", "Protected or unsupported"),
        "unchanged" => ("无需改动", "Unchanged"),
        "external_block" => ("外部屏蔽", "External block"),
        "temporary" => ("临时放行中", "Temporary pass"),
        "disable_first" => ("需先禁用", "Disable first"),
        "special" => ("单独处理", "Special case"),
        "disable" => ("禁用", "Disable"),
        "enable" => ("启用", "Enable"),
        "disable_auto" => ("禁用并守护", "Disable + guard"),
        "auto" => ("自动禁用", "Auto-block"),
        "notify" => ("仅提醒", "Notify"),
        "remove" => ("解除保护", "Remove rule"),
        "5" => ("5 分钟", "5 min"),
        "30" => ("30 分钟", "30 min"),
        "60" => ("1 小时", "1 hour"),
        "0" => ("本次会话", "This session"),
        _ => return key,
    };
    if zh {
        cn
    } else {
        en
    }
}
impl Controller {
    pub(super) fn desk_reset(&mut self) {
        let d = &mut self.desk;
        d.app.clear();
        d.focus.clear();
        d.mode.clear();
        d.selected.clear();
        d.preview = None;
        d.armed.clear();
        d.days = 7;
    }
    fn by_app(&self) -> Vec<&MenuEntry> {
        let q = self.query.trim().to_lowercase();
        self.report
            .entries
            .iter()
            .filter(|e| {
                let a = mg::identify(e);
                (self.desk.app == "*" || self.desk.app == a.id)
                    && (q.is_empty()
                        || format!(
                            "{} {} {} {} {} {} {}",
                            a.name,
                            a.aliases,
                            a.id,
                            e.display_name,
                            e.source_app,
                            e.registry_path,
                            e.id
                        )
                        .to_lowercase()
                        .contains(&q))
            })
            .collect()
    }
    pub(super) fn sync_desk(&self, ui: &AppWindow) {
        let page = ui.get_active_nav();
        if page < 10 {
            return;
        }
        let d = &self.desk;
        let book = &self.guard.book;
        let zh = self.zh;
        let t = |cn: &'static str, en: &'static str| if zh { cn } else { en };
        let q = self.query.trim().to_lowercase();
        let mut rows = vec![];
        let mut actions = vec![];
        let mut more = vec![];
        let mut heading = t("按软件管理", "By software").to_string();
        let mut summary = t(
            "按本地产品与路径线索归类。点击软件选择菜单，关注软件只提醒新增项。",
            "Grouped by local evidence. Select an app to manage entries. Watching only notifies.",
        )
        .to_string();
        let details = t("详情", "Details");
        if let Some(p) = &d.preview {
            let key = serde_json::to_value(p.action).unwrap_or_default();
            heading = format!(
                "{} · {}",
                t("操作预览", "Preview"),
                label(key.as_str().unwrap_or_default(), zh)
            );
            summary = if zh {
                format!("{} 个开关 · 影响 {} 个入口 · {} 处标记修改。启用会解除关联保护。共用开关影响所有列出的入口。",p.switches,p.affected,p.writes)
            } else {
                format!("{} switches · {} entries · {} flag changes. Enable removes related protection. Shared changes affect all listed peers.",p.switches,p.affected,p.writes)
            };
            actions.push(btn("back", t("返回选择", "Back"), false));
            if p.switches > 0 {
                actions.push(btn("apply", t("确认执行", "Confirm"), true))
            }
            for item in &p.items {
                let tag = item
                    .reason
                    .as_deref()
                    .map(|s| label(s, zh))
                    .unwrap_or(t("将执行", "Apply"));
                let mut text = item.peers.join(" · ");
                if let Some(r) = &item.rule {
                    text = format!("{} {r} · {text}", t("关联规则", "Rule"))
                }
                rows.push(row(
                    &item.id,
                    item.name.as_str(),
                    text,
                    tag,
                    t("复制范围", "Copy scope"),
                    item.reason.is_some(),
                ))
            }
        } else {
            match page {
                10 if d.app.is_empty() => {
                    actions.push(btn("all", t("全部入口", "All entries"), false));
                    actions.push(btn("remember", t("保存搜索", "Save search"), false));
                    actions.push(btn(
                        "searches",
                        t("常用搜索", "Saved searches"),
                        d.mode == "searches",
                    ));
                    if d.mode == "searches" {
                        actions.push(btn("clear_search", t("清空记录", "Clear saved"), false));
                        for s in &d.history.searches {
                            rows.push(row(s, s.as_str(), "", t("使用", "Use"), "", false))
                        }
                    } else {
                        for g in mg::groups(&self.report, book) {
                            let a = g.app;
                            if !q.is_empty()
                                && !format!("{} {} {}", a.id, a.name, a.aliases)
                                    .to_lowercase()
                                    .contains(&q)
                                && !self.report.entries.iter().any(|e| {
                                    g.entries.contains(&e.id)
                                        && e.display_name.to_lowercase().contains(&q)
                                })
                            {
                                continue;
                            }
                            let detail = if zh {
                                format!("{} 个入口 · {} 个开关 · {} 个共用 · 已禁用 {} · 保护 {} 个入口",g.entries.len(),g.switches,g.shared,g.disabled,g.guarded)
                            } else {
                                format!("{} entries · {} switches · {} shared · {} disabled · {} guarded",g.entries.len(),g.switches,g.shared,g.disabled,g.guarded)
                            };
                            let extra = if matches!(a.id.as_str(), "unknown" | "windows" | "sendto")
                            {
                                ""
                            } else if g.watched {
                                t("取消关注", "Unwatch")
                            } else {
                                t("关注", "Watch")
                            };
                            rows.push(row(
                                &a.id,
                                match a.id.as_str() {
                                    "unknown" => t("来源待确认", "Unconfirmed").into(),
                                    "sendto" => t("发送到", "Send to").into(),
                                    _ => a.name,
                                },
                                detail,
                                label(&a.evidence, zh),
                                extra,
                                false,
                            ))
                        }
                        for id in book.watching.keys() {
                            if !self
                                .report
                                .entries
                                .iter()
                                .any(|e| mg::identify(e).id == *id)
                            {
                                rows.push(row(
                                    id,
                                    id.as_str(),
                                    "",
                                    t("未扫描到", "Absent"),
                                    t("取消关注", "Unwatch"),
                                    true,
                                ))
                            }
                        }
                    }
                }
                10 => {
                    let list = self.by_app();
                    heading = if d.app == "*" {
                        t("全部入口", "All entries").into()
                    } else {
                        list.first()
                            .map(|e| mg::identify(e).name)
                            .unwrap_or_else(|| heading.clone())
                    };
                    summary=format!("{} {} · {}",t("已选","Selected"),d.selected.len(),t("点击行选择，顶栏搜索过滤。提交前预览影响范围。","Click rows to select. Search above to filter. Preview before applying."));
                    actions.push(btn("back", t("软件列表", "Apps"), false));
                    actions.push(btn("select", t("全选可用", "Select visible"), false));
                    actions.push(btn("clear", t("清空", "Clear"), false));
                    if !d.selected.is_empty() {
                        for k in ["disable", "enable", "disable_auto"] {
                            actions.push(btn(k, label(k, zh), k == "disable_auto"))
                        }
                        if d.selected.len() == 1 {
                            more.push(btn("source", t("来源详情", "Source"), false));
                            more.push(btn("location", t("打开目录", "Folder"), false));
                        }
                        for k in ["auto", "notify", "remove"] {
                            more.push(btn(k, label(k, zh), false))
                        }
                    }
                    let mut counts = BTreeMap::new();
                    for e in &self.report.entries {
                        *counts.entry(mg::switch(e)).or_insert(0usize) += 1;
                    }
                    for e in list {
                        let n = counts[&mg::switch(e)];
                        let detail = format!(
                            "{} · {} · {} {n} · {}",
                            scope_label(e.scope, zh),
                            status_label(e, zh),
                            t("关联入口", "Peers"),
                            e.id
                        );
                        let on = d.selected.contains(&e.id);
                        let tag = if !e.can_toggle() {
                            t("只读", "Read only")
                        } else if on {
                            t("已选择", "Selected")
                        } else {
                            t("选择", "Select")
                        };
                        let mut r = row(
                            &e.id,
                            effective_display_name(e, &self.probed_titles, zh),
                            detail,
                            tag,
                            details,
                            false,
                        );
                        r.active = on;
                        rows.push(r)
                    }
                }
                11 => {
                    heading = t("最近变更", "Recent changes").into();
                    let last = d.mode == "last";
                    summary=if d.history.baseline.is_none(){t("还没有确认基线。保存当前菜单后即可长期对比。上次扫描保留前一个不同的结果。","Save the current menu to set a baseline. Previous scan retains the last distinct result.")}
                    else{t("对比确认的基线或上个不同的扫描。忽略仅适用于这次状态，新增不会自动禁用。","Compare with the baseline or previous distinct scan. Ignore applies only to this state.")}.into();
                    actions.extend([
                        btn("base", t("确认的基线", "Baseline"), !last),
                        btn("last", t("上次扫描", "Previous scan"), last),
                        btn(
                            "accept",
                            if d.armed == "accept" {
                                t("确认替换基线", "Confirm replace")
                            } else {
                                t("保存当前基线", "Save baseline")
                            },
                            false,
                        ),
                    ]);
                    for ch in d.history.compare(&mg::capture(&self.report), last) {
                        let Some(e) = ch.after.as_ref().or(ch.before.as_ref()) else {
                            continue;
                        };
                        if !format!("{} {} {}", ch.id, e.name, e.app)
                            .to_lowercase()
                            .contains(&q)
                        {
                            continue;
                        }
                        let tag = ch
                            .kinds
                            .iter()
                            .map(|s| label(s, zh))
                            .collect::<Vec<_>>()
                            .join(" · ");
                        let value = |e: &mg::EntryState| {
                            if ch.kinds.contains(&"command") {
                                e.command.clone().unwrap_or_default()
                            } else if ch.kinds.contains(&"class") {
                                e.class.clone().unwrap_or_default()
                            } else if ch.kinds.contains(&"target") {
                                e.target.clone().unwrap_or_else(|| e.path.clone())
                            } else {
                                format!("{} · {}", e.name, e.status)
                            }
                        };
                        let desc = format!(
                            "{} → {}",
                            ch.before.as_ref().map(value).unwrap_or_default(),
                            ch.after.as_ref().map(value).unwrap_or_default()
                        );
                        rows.push(row(
                            &ch.id,
                            e.name.as_str(),
                            desc,
                            tag,
                            if last {
                                ""
                            } else {
                                t("忽略本次", "Ignore")
                            },
                            false,
                        ))
                    }
                }

                12 => {
                    heading = t("防复活守护", "Menu guard").into();
                    let events = d.mode == "events";
                    let days = d.days.max(7);
                    let now = guard::now();
                    let stats = book.stats(now, days);
                    let count = |k: &str| stats["counts"][k].as_u64().unwrap_or_default();
                    let name = |id: &str| {
                        book.rules
                            .iter()
                            .find(|r| r.id == id)
                            .map_or_else(|| id.to_owned(), |r| r.name.clone())
                    };
                    let top = stats["top"][0][0]
                        .as_str()
                        .map(name)
                        .unwrap_or_else(|| "—".into());
                    summary = if zh {
                        format!("{} 条规则 · 关注 {} 款软件 · {days} 天内重新禁用 {} 次，失败 {} 次，最多为 {top} · 最近 1000 条记录",book.rules.len(),book.watching.len(),count("reblocked"),count("failed"))
                    } else {
                        format!("{} rules · {} watched · {days} days · {} blocks · {} failures · Top: {top} · Last 1,000 events",book.rules.len(),book.watching.len(),count("reblocked"),count("failed"))
                    };
                    if ui.get_guard_outdated() {
                        summary=t("登录守护版本不同，规则只读。在启动设置关闭登录启动，再从新版便携程序开启。","Sign-in version differs. Rules are read-only. Turn startup off and on from the new portable app.").into()
                    }
                    actions.extend([
                        btn("rules", t("规则", "Rules"), !events),
                        btn("events", t("事件", "Events"), events),
                        btn(
                            "period",
                            if days == 7 {
                                t("近 7 天", "7 days")
                            } else {
                                t("近 30 天", "30 days")
                            },
                            false,
                        ),
                        btn("check", t("立即检查", "Check now"), false),
                        btn("settings", t("启动设置", "Startup"), false),
                    ]);
                    if events {
                        for e in &book.events {
                            let title =
                                format!("{} · {}", guard_ui::state(&e.state, zh), name(&e.id));
                            if now.saturating_sub(e.time) > days * 86400
                                || !format!("{title} {}", e.id).to_lowercase().contains(&q)
                            {
                                continue;
                            }
                            let when = frcm_core::snapshot::timestamp(
                                e.time,
                                frcm_core::snapshot::local_offset(e.time),
                            );
                            rows.push(row(
                                ui_state::event_target(e),
                                title,
                                &e.id,
                                when,
                                if e.snapshot.is_some() {
                                    t("快照", "Snapshot")
                                } else {
                                    ""
                                },
                                matches!(e.state.as_str(), "failed" | "review"),
                            ))
                        }
                    } else {
                        for r in &book.rules {
                            if !format!("{} {}", r.name, r.id).to_lowercase().contains(&q) {
                                continue;
                            }
                            let duration = match r.until {
                                Some(0) => label("0", zh).to_string(),
                                Some(end) => frcm_core::snapshot::timestamp(
                                    end,
                                    frcm_core::snapshot::local_offset(end),
                                ),
                                None => String::new(),
                            };
                            let detail = format!(
                                "{} · {} × {} · {} {} {}",
                                label(
                                    if r.policy == Policy::Auto {
                                        "auto"
                                    } else {
                                        "notify"
                                    },
                                    zh
                                ),
                                t("重新禁用", "Blocks"),
                                r.count,
                                r.id,
                                duration,
                                r.related.join(", ")
                            );
                            let mut item = row(
                                &r.id,
                                r.name.as_str(),
                                detail,
                                guard_ui::state(&r.state, zh),
                                details,
                                !matches!(r.state.as_str(), "protected" | "allowed"),
                            );
                            item.active = d.focus == r.id;
                            if item.active && r.policy == Policy::Auto && r.until.is_none() {
                                let peers = self
                                    .report
                                    .entries
                                    .iter()
                                    .find(|e| e.id == r.id)
                                    .map(|e| mg::peers(&self.report, e))
                                    .unwrap_or_default();
                                let scopes = peers
                                    .iter()
                                    .map(|e| scope_label(e.scope, zh))
                                    .collect::<Vec<_>>()
                                    .join(" · ");
                                summary = format!(
                                    "{} · {} {} · {} · {}",
                                    r.name,
                                    t("临时放行将影响", "Allow temporarily affects"),
                                    peers.len(),
                                    scopes,
                                    t(
                                        "到期复查，退出后下次启动补查",
                                        "Rechecked on expiry or next launch"
                                    )
                                );
                                for k in ["5", "30", "60", "0"] {
                                    let text = if d.armed == k {
                                        t("再次确认放行", "Confirm pass")
                                    } else {
                                        label(k, zh)
                                    };
                                    more.push(btn(k, text, d.armed == k))
                                }
                            }
                            rows.push(item)
                        }
                    }
                }
                13 => {
                    heading = t("菜单诊断", "Diagnostics").into();
                    summary=t("3 秒内在桌面文件、文件夹或空白处打开经典菜单并保持。标题匹配仅作线索。Arke 为缓存，现代菜单可见性未知。","Open a classic desktop menu within 3 seconds and leave it open. Caption matches are hints. Arke is cached. Modern visibility unknown.").into();
                    actions.extend([
                        btn("explorer", t("桌面实测 · 3 秒", "Desktop · 3 s"), false),
                        btn("arke_folder", t("Arke 文件夹", "Arke folders"), false),
                        btn("arke_all", t("Arke 全部", "Arke cache"), false),
                        btn("reset", t("清除采样", "Clear sample"), false),
                    ]);
                    if let Some((cache, labels)) = &d.observations {
                        for title in labels {
                            if !title.to_lowercase().contains(&q) {
                                continue;
                            }
                            let found: Vec<_> = self
                                .report
                                .entries
                                .iter()
                                .filter(|e| {
                                    e.display_name.eq_ignore_ascii_case(title)
                                        || effective_display_name(e, &self.probed_titles, zh)
                                            .eq_ignore_ascii_case(title)
                                })
                                .collect();
                            let text = if found.len() == 1 {
                                format!(
                                    "{} · {} · {}",
                                    status_label(found[0], zh),
                                    scope_label(found[0].scope, zh),
                                    found[0].id
                                )
                            } else {
                                format!(
                                    "{} {} · {}",
                                    t("同名记录", "Matches"),
                                    found.len(),
                                    t("无法确认具体开关", "Mapping uncertain")
                                )
                            };
                            rows.push(row(
                                if found.len() == 1 { &found[0].id } else { "" },
                                title.as_str(),
                                text,
                                if *cache {
                                    t("缓存", "Cache")
                                } else {
                                    t("实测", "Observed")
                                },
                                "",
                                false,
                            ))
                        }
                    } else {
                        for e in &self.report.entries {
                            if !format!("{} {} {}", e.id, e.display_name, e.source_app)
                                .to_lowercase()
                                .contains(&q)
                            {
                                continue;
                            }
                            let detail = format!(
                                "{} · {} · {}",
                                scope_label(e.scope, zh),
                                mg::switch(e),
                                if e.shared_block_read_only() {
                                    t("共用屏蔽 · 只读", "Shared block · read only")
                                } else {
                                    t("尚未采样", "Not sampled")
                                }
                            );
                            rows.push(row(
                                &e.id,
                                e.display_name.as_str(),
                                detail,
                                status_label(e, zh),
                                details,
                                e.is_dead_entry,
                            ))
                        }
                    }
                }
                _ => {
                    heading = t("本地数据", "Local data").into();
                    summary = format!(
                        "{} · {} {:.2} MiB · {}",
                        self.snapshots_cache.len(),
                        t("备份目录", "Backup folder"),
                        d.bytes as f64 / 1048576.,
                        t(
                            "点击快照添加备注。按需打开目录检查，不自动删除。",
                            "Click to annotate. Inspect files manually. No automatic removal."
                        )
                    );
                    actions.extend([
                        btn("any", t("全部", "All"), d.mode.is_empty()),
                        btn("manual", t("手动", "Manual"), d.mode == "manual"),
                        btn("guard", t("守护相关", "Guard"), d.mode == "guard"),
                        btn("folder", t("打开备份目录", "Open backups"), false),
                    ]);
                    for r in &self.snapshots_cache {
                        let g = r.guarded(book);
                        let note = d.history.notes.get(&r.id).cloned().unwrap_or_default();
                        if (d.mode == "guard" && !g)
                            || (d.mode == "manual" && (g || r.origin.is_none()))
                            || !format!("{} {} {} {note}", r.id, r.action, r.target_name)
                                .to_lowercase()
                                .contains(&q)
                        {
                            continue;
                        }
                        let mut item = row(
                            &r.id,
                            format!(
                                "{} · {}",
                                r.format_timestamp(frcm_core::snapshot::local_offset(
                                    r.created_unix_secs
                                )),
                                if r.target_name.is_empty() {
                                    &r.action
                                } else {
                                    &r.target_name
                                }
                            ),
                            format!("{}  {note}", r.id),
                            if r.pending() {
                                t("待恢复", "Pending")
                            } else if r.expired(book) {
                                t("规则恢复记录已过期", "Rule recovery expired")
                            } else if r.origin.is_none() && !g {
                                t("旧版来源未确认", "Legacy, unclassified")
                            } else if g {
                                t("守护关联", "Guard")
                            } else {
                                t("手动", "Manual")
                            },
                            details,
                            false,
                        );
                        item.active = r.id == d.focus;
                        rows.push(item)
                    }
                }
            }
        }
        ui.set_desk_editing(page == 14 && !d.focus.is_empty());
        ui.set_desk_heading(heading.into());
        ui.set_desk_summary(summary.into());
        ui.set_desk_rows(ModelRc::new(VecModel::from(rows)));
        ui.set_desk_actions(ModelRc::new(VecModel::from(actions)));
        ui.set_desk_more(ModelRc::new(VecModel::from(more)));
    }
    fn desk_work(&mut self, ui: &AppWindow, mut data: Value) {
        if matches!(
            data["key"].as_str(),
            Some("watch_app" | "accept" | "ignore" | "allow")
        ) {
            let (Ok(rev), Ok(rules)) = (
                mg::revision(&self.report.entries),
                mg::revision(&self.guard.book.rules),
            ) else {
                return;
            };
            data["revision"] = json!(rev);
            data["rules"] = json!(rules)
        }
        self.guard_job(ui, "manage", &data.to_string())
    }
    fn open_record(&mut self, ui: &AppWindow, id: &str) {
        if let Some(rec) = self.snapshots_cache.iter().find(|r| r.id == id) {
            self.selected_id = id.into();
            ui.set_selected_id(self.selected_id.as_str().into());
            ui.set_delete_armed(false);
            ui.set_selected_item(self.to_history_item_data(rec));
            ui.set_drawer_open(true)
        }
    }
    fn desk_action(&mut self, ui: &AppWindow, key: &str, v: &str) {
        let page = ui.get_active_nav();
        let armed = std::mem::take(&mut self.desk.armed);
        let focus = self.desk.focus.clone();
        match key {
            "access" if self.mcp_server.is_none() => {
                use frcm_core::mcp::Access;
                let next = match v {
                    "1" => Access::Standard,
                    "2" => Access::Advanced,
                    _ => Access::ReadOnly,
                };
                let mut config = self.config.clone();
                let Some(secret) = mcp_http::credential(
                    self.access,
                    next,
                    &config.mcp_auth_token,
                    generate_secure_token_hex,
                ) else {
                    self.show_toast(
                        ui,
                        "凭据生成失败，权限未变 / Token generation failed".into(),
                        true,
                        false,
                    );
                    return;
                };
                if next > self.access {
                    config.mcp_auth_token = secret;
                    if config.save(&self.data_dir).is_err() {
                        self.show_toast(
                            ui,
                            "保存失败，权限未变 / Permissions unchanged".into(),
                            true,
                            false,
                        );
                        return;
                    }
                    self.config = config;
                    self.sync_meta_counts(ui);
                    self.show_toast(
                        ui,
                        if self.zh {
                            "权限已提升，旧令牌已失效。请重新复制连接配置"
                        } else {
                            "Token replaced. Copy the new client settings."
                        }
                        .into(),
                        false,
                        false,
                    );
                }
                self.access = next;
                ui.set_mcp_access(self.access as i32);
                return;
            }
            "row" | "extra" if self.desk.preview.is_some() => {
                if let Some(item) = self
                    .desk
                    .preview
                    .as_ref()
                    .and_then(|p| p.items.iter().find(|x| x.id == v))
                {
                    let _ = copy_text_to_clipboard(&item.peers.join("\n"));
                }
            }
            "row" if page == 10 && self.desk.mode == "searches" => {
                self.query = v.into();
                ui.set_search_query(v.into());
                self.desk.mode.clear();
            }
            "row" if page == 10 && self.desk.app.is_empty() => self.desk.app = v.into(),
            "row" if page == 10 => {
                if self
                    .report
                    .entries
                    .iter()
                    .any(|e| e.id == v && e.can_toggle())
                    && !self.desk.selected.remove(v)
                {
                    self.desk.selected.insert(v.into());
                }
            }
            "extra" if page == 10 && self.desk.app.is_empty() => self.desk_work(
                ui,
                json!({"key":"watch_app","id":v,"on":!self.guard.book.watching.contains_key(v)}),
            ),
            "row" if page == 12 && self.desk.mode != "events" => {
                self.desk.focus = if focus == v { String::new() } else { v.into() };
            }
            "row" if page == 14 => {
                self.desk.focus = v.into();
                ui.set_desk_note(
                    self.desk
                        .history
                        .notes
                        .get(v)
                        .cloned()
                        .unwrap_or_default()
                        .into(),
                )
            }
            "extra" if page == 14 => {
                self.open_record(ui, v);
                return;
            }
            "extra" if page == 12 && self.desk.mode == "events" => {
                self.open_record(ui, v);
                return;
            }
            "extra" if page == 11 => self.desk_work(ui, json!({"key":"ignore","id":v})),
            "extra" | "row" => {
                if let Some(e) = self.report.entries.iter().find(|e| e.id == v) {
                    self.selected_id = v.into();
                    ui.set_selected_id(self.selected_id.as_str().into());
                    ui.set_delete_armed(false);
                    ui.set_selected_item(self.to_item_data(e));
                    ui.set_drawer_open(true);
                    return;
                }
            }
            "select" => {
                self.desk.selected = self
                    .by_app()
                    .iter()
                    .filter(|e| e.can_toggle())
                    .map(|e| e.id.clone())
                    .collect()
            }
            "source" | "location" => {
                if let Some(id) = self.desk.selected.first().cloned() {
                    self.guard_job(ui, key, &id)
                }
            }
            "clear" => self.desk.selected.clear(),
            "all" => {
                self.desk.app = "*".into();
                self.desk.mode.clear()
            }
            "back" => {
                if self.desk.preview.take().is_none() {
                    self.desk_reset()
                }
            }
            "disable" | "enable" | "disable_auto" | "auto" | "notify" | "remove" => self.desk_work(
                ui,
                json!({"key":"preview","ids":self.desk.selected,"action":key}),
            ),
            "apply" => {
                if let Some(p) = self.desk.preview.take() {
                    self.desk_work(
                        ui,
                        json!({"key":key,"ids":p.selected,"action":p.action,"token":p.token}),
                    );
                    self.desk.selected.clear()
                }
            }
            "save_note" | "clear_search" | "remember" => self.desk_work(
                ui,
                json!({"key":key,"id":focus,"text":if key=="remember"{&self.query}else{v}}),
            ),
            "accept" | "5" | "30" | "60" | "0" if armed != key => self.desk.armed = key.into(),
            "accept" => self.desk_work(ui, json!({"key":"accept"})),
            "5" | "30" | "60" | "0" => self.desk_work(
                ui,
                json!({"key":"allow","minutes":key.parse::<u64>().ok(),"id":focus}),
            ),
            "period" => self.desk.days = if self.desk.days == 30 { 7 } else { 30 },
            "searches" | "events" | "last" | "manual" | "guard" => {
                self.desk.mode = if self.desk.mode == key {
                    String::new()
                } else {
                    key.into()
                };
                self.desk.focus.clear();
            }
            "any" | "rules" | "base" => {
                self.desk.mode.clear();
                self.desk.focus.clear()
            }
            "reset" => self.desk.observations = None,
            "folder" => {
                let _ = open_folder_in_explorer(&self.backups_dir);
            }
            "settings" => {
                ui.set_active_nav(8);
                ui.set_settings_tab(3);
                self.nav = NavCategory::from_index(8);
                self.sync_ui(ui);
                return;
            }
            "check" | "explorer" | "arke_folder" | "arke_all" => {
                self.desk.observations = None;
                self.guard_job(ui, key, "")
            }
            _ => (),
        }
        self.sync_desk(ui);
    }
}
pub(super) fn bind(ctrl: &Rc<RefCell<Controller>>, ui: &AppWindow) {
    let weak = ui.as_weak();
    let c = Rc::clone(ctrl);
    ui.on_desk_action(move |k, v| {
        if let Some(ui) = weak.upgrade() {
            c.borrow_mut().desk_action(&ui, k.as_str(), v.as_str())
        }
    })
}
