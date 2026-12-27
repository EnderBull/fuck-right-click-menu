use super::*;
pub(crate) mod govern;
mod groups;
mod panels;
#[cfg(test)]
mod tests;
use frcm_core::governance as gov;
use frcm_core::{
    guard::{self, Policy},
    management::{self as mg, History},
    mutation::batch::{self, Preview},
};
use serde_json::{json, Value};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Desk {
    pub tools: govern::Tools,
    pub history: History,
    pub bytes: u64,
    pub observations: Option<(bool, Vec<String>)>,
    pub preview: Option<Box<Preview>>,
    open: BTreeSet<String>,
    advanced: bool,
    origin: i32,
    rows: Rc<VecModel<DeskRow>>,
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
    if let Some(revision) = data["proposal"].as_str() {
        if mg::revision(&(&report.entries, &b.rules)).map_err(err)? != revision
            || data["action"] != "disable"
        {
            return Err("建议已失效，请重新提交 / Proposal changed. Submit again.".into());
        }
    }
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
        "pin" | "save_note" | "remember" | "clear_search" => {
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
                "pin" => {
                    store.load(id).map_err(err)?;
                    if !h.pinned.remove(id) {
                        h.pinned.insert(id.to_string());
                    }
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
        extra_icon: "info".into(),
        alert,
        ..Default::default()
    }
}
impl DeskRow {
    fn icon(mut self, key: &str) -> Self {
        self.extra_icon = key.into();
        self
    }
}
fn btn(k: &str, s: &str, primary: bool) -> DeskButton {
    DeskButton {
        key: k.into(),
        label: s.into(),
        primary,
        tab: false,
    }
}
fn tab(k: &str, s: &str, active: bool) -> DeskButton {
    DeskButton {
        tab: true,
        ..btn(k, s, active)
    }
}
fn empty(title: &str, help: &str, key: &str, cta: &str) -> DeskMeta {
    DeskMeta {
        empty: title.into(),
        help: help.into(),
        command: key.into(),
        cta: cta.into(),
        ..Default::default()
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
        "enabled" => ("已启用", "Enabled"),
        "invalid_target" => ("目标失效", "Missing target"),
        "disabled_legacy" => ("已禁用", "Disabled"),
        "disabled_blocked" => ("已屏蔽", "Blocked"),
        "disabled_programmatic" | "disabled_hidden" => ("已隐藏", "Hidden"),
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
        d.open.clear();
        d.origin = 0;
        d.advanced = false;
        d.tools.reset();
        d.focus.clear();
        d.mode.clear();
        d.selected.clear();
        d.preview = None;
        d.armed.clear();
        d.days = 7;
    }
    pub(super) fn sync_desk(&self, ui: &AppWindow) {
        let page = ui.get_active_nav();
        if page < 10 {
            return;
        }
        ui.set_desk_meta(Default::default());
        ui.set_desk_labels(false);
        ui.set_desk_compare("".into());
        if page == 15 && self.desk.preview.is_none() {
            self.sync_govern(ui);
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
        let heading: String;
        let mut summary: String;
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
                let mut text = item
                    .peers
                    .iter()
                    .map(|id| {
                        self.report
                            .entries
                            .iter()
                            .find(|e| e.id == *id)
                            .map(|e| format!("{} · {}", e.display_name, groups::scope(e, zh)))
                            .unwrap_or_else(|| id.clone())
                    })
                    .collect::<Vec<_>>()
                    .join(" / ");
                if let Some(r) = &item.rule {
                    let rule = book
                        .rules
                        .iter()
                        .find(|x| x.id == *r)
                        .map(|x| &x.name)
                        .unwrap_or(r);
                    text = format!("{} {rule} · {text}", t("关联规则", "Rule"))
                }
                rows.push(
                    row(
                        &item.id,
                        item.name.as_str(),
                        text,
                        tag,
                        t("复制范围", "Copy scope"),
                        item.reason.is_some(),
                    )
                    .icon("copy"),
                )
            }
        } else {
            match page {
                10 => {
                    self.show_software(ui);
                    return;
                }
                11 => {
                    heading = t("最近变更", "Recent changes").into();
                    let last = d.mode == "last";
                    let first = d.history.baseline.is_none();
                    let now = mg::capture(&self.report);
                    let prev = if d.history.latest.as_ref() == Some(&now) {
                        &d.history.previous
                    } else {
                        &d.history.latest
                    };
                    let armed = d.armed == "accept";
                    summary=if armed{
                        t("再次点击确认。仅保存当前菜单状态供以后对比，旧对比点和忽略记录会被替换。","Confirm to save the current state for comparison. This replaces the saved reference and ignored changes.")
                    }else if last{
                        t("对比上一次不同的扫描结果。重新扫描时自动更新。","Compare with the previous distinct scan. Updated automatically on rescan.")
                    }else{
                        t("查看自上次保存以来新增、消失和重新启用的菜单。忽略只对本次变化有效。","See what appeared, disappeared or returned since you saved. Ignore applies to this change only.")
                    }.into();
                    actions.extend([
                        tab("base", t("与保存时对比", "Saved state"), !last),
                        tab("last", t("与上次扫描对比", "Previous scan"), last),
                    ]);
                    if !first || last {
                        actions.push(btn(
                            "accept",
                            if armed {
                                t("确认保存", "Confirm save")
                            } else if first {
                                t("保存当前状态", "Save current state")
                            } else {
                                t("更新对比点", "Update reference")
                            },
                            armed,
                        ))
                    }
                    let changes = d.history.compare(&now, last);
                    ui.set_desk_meta(if !last && first {
                        empty(t("还没有保存对比点","No saved state yet"),t("先保存现在的菜单，以后就能看到变化。不会修改右键菜单。","Save the current list to track changes. Your menus will stay untouched."),"accept",if armed{t("确认保存","Confirm save")}else{t("保存当前菜单","Save current state")})
                    }else if last && prev.is_none(){
                        empty(t("还没有两次不同的扫描结果","Waiting for a different scan"),t("安装或更新软件后，点击右上角的重新扫描。","Rescan after installing or updating an app."),"","")
                    }else if !changes.is_empty() && !q.is_empty(){
                        empty(t("没有匹配的变更","No matching changes"),"","clear_query",t("清除搜索","Clear search"))
                    }else{
                        empty(t("没有待查看的变化","No changes to review"),t("下次扫描后会在这里列出变化。","New changes will appear here after scanning."),"","")
                    });
                    for ch in changes {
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
                                format!("{} · {}", e.name, label(&e.status, zh))
                            }
                        };
                        let desc = match (&ch.before, &ch.after) {
                            (Some(a), Some(b)) => format!("{} → {}", value(a), value(b)),
                            _ => value(e),
                        };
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
                    let entry = |id: &str| self.report.entries.iter().find(|e| e.id == id);
                    let name = |id: &str| {
                        book.rules.iter().find(|r| r.id == id).map_or_else(
                            || {
                                entry(id)
                                    .map(|e| e.display_name.clone())
                                    .unwrap_or_else(|| t("历史入口", "Past entry").into())
                            },
                            |r| r.name.clone(),
                        )
                    };
                    let state = if ui.get_guard_tray() {
                        t("实时守护中", "Live monitoring")
                    } else {
                        t("托盘守护已关闭", "Tray monitoring off")
                    };
                    summary = if zh {
                        format!("{state} · {} 条规则 · 关注 {} 款软件 · 近 {days} 天拦截 {} 次，失败 {} 次",book.rules.len(),book.watching.len(),count("reblocked"),count("failed"))
                    } else {
                        format!("{state} · {} rules · {} watched · {days} days · {} blocks · {} failures",book.rules.len(),book.watching.len(),count("reblocked"),count("failed"))
                    };
                    ui.set_desk_meta(if !q.is_empty() {
                        empty(
                            t("没有匹配记录", "No matches"),
                            "",
                            "clear_query",
                            t("清除搜索", "Clear search"),
                        )
                    } else if events {
                        empty(
                            t("这段时间没有守护记录", "No events in this period"),
                            t(
                                "切换时间范围查看其他记录。",
                                "Change the period to see more.",
                            ),
                            "",
                            "",
                        )
                    } else {
                        empty(
                            t("还没有保护规则", "No rules yet"),
                            t(
                                "在菜单详情中选择自动禁用或仅提醒。",
                                "Choose Auto-disable or Notify in a menu's details.",
                            ),
                            "",
                            "",
                        )
                    });
                    if ui.get_guard_outdated() {
                        summary=t("登录守护版本不同，规则只读。请从解压目录运行新版绿色版完成同步更新。","Sign-in version differs. Rules are read-only. Run the new portable app to update both copies.").into()
                    }
                    actions.extend([
                        tab("rules", t("保护规则", "Rules"), !events),
                        tab("events", t("守护记录", "Events"), events),
                        btn(
                            "period",
                            if days == 7 {
                                t("切至 30 天", "Show 30 days")
                            } else {
                                t("切至 7 天", "Show 7 days")
                            },
                            false,
                        ),
                        btn("stats", t("软件统计", "By app"), false),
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
                                entry(&e.id)
                                    .map(|m| groups::context(m, zh))
                                    .unwrap_or_default(),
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
                            let target = entry(&r.id);
                            let context = target
                                .map(|e| groups::context(e, zh))
                                .unwrap_or_else(|| t("未找到对应入口", "Entry not found").into());
                            if !gov::matches_query(&format!("{} {} {context}", r.name, r.id), &q) {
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
                            let mut detail = format!(
                                "{context} · {} · {} × {}",
                                label(
                                    if r.policy == Policy::Auto {
                                        "auto"
                                    } else {
                                        "notify"
                                    },
                                    zh
                                ),
                                t("累计拦截", "Total blocks"),
                                r.count
                            );
                            if !duration.is_empty() {
                                detail.push_str(&format!(" · {duration}"))
                            }
                            if !r.related.is_empty() {
                                detail.push_str(&format!(
                                    " · {} {}",
                                    t("关联入口", "Related"),
                                    r.related.len()
                                ))
                            }
                            if r.policy == Policy::Auto
                                && r.until.is_none()
                                && target.is_some()
                                && !ui.get_guard_outdated()
                            {
                                detail.push_str(t(
                                    " · 点选临时放行",
                                    " · Select for a temporary pass",
                                ))
                            }
                            let mut item = row(
                                &r.id,
                                r.name.as_str(),
                                detail,
                                guard_ui::state(&r.state, zh),
                                if target.is_some() { details } else { "" },
                                !matches!(r.state.as_str(), "protected" | "allowed"),
                            );
                            item.active = d.focus == r.id;
                            if item.active
                                && r.policy == Policy::Auto
                                && r.until.is_none()
                                && target.is_some()
                                && !ui.get_guard_outdated()
                            {
                                let peers = self
                                    .report
                                    .entries
                                    .iter()
                                    .find(|e| e.id == r.id)
                                    .map(|e| mg::peers(&self.report, e))
                                    .unwrap_or_default();
                                let scopes = peers
                                    .iter()
                                    .map(|e| groups::scope(e, zh))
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
                                if !d.armed.is_empty() {
                                    summary = format!(
                                        "{} {} · {summary}",
                                        t("确认临时放行", "Confirm pass for"),
                                        label(&d.armed, zh)
                                    );
                                }
                                actions.retain(|button| {
                                    matches!(button.key.as_str(), "rules" | "events")
                                });
                                actions.push(btn("close_pass", t("取消放行", "Cancel"), false));
                                for k in ["5", "30", "60", "0"] {
                                    let text = if d.armed == k {
                                        &format!("{} {}", t("确认放行", "Confirm"), label(k, zh))
                                    } else {
                                        label(k, zh)
                                    };
                                    more.push(btn(k, text, d.armed == k))
                                }
                            }
                            rows.push(item);
                        }
                    }
                }
                13 => {
                    heading = t("菜单诊断", "Diagnostics").into();
                    summary=t("桌面实测时，请在 3 秒内按 Shift 右键并保持菜单打开。Arke 提供缓存记录，无法据此确定新版菜单是否显示。","Within 3 seconds of capture, Shift + right-click and leave the classic menu open. Arke is cached. Modern visibility is unknown.").into();
                    actions.extend([
                        btn(
                            "explorer",
                            t("桌面实测 · 3 秒", "Desktop · 3 s"),
                            d.observations.is_none(),
                        ),
                        btn("arke_folder", t("Arke 文件夹", "Arke folders"), false),
                        btn("arke_all", t("Arke 全部", "Arke all"), false),
                        btn("labels", t("粘贴菜单文字", "Paste labels"), false),
                        btn("explain", t("分析显示原因", "Explain"), false),
                    ]);
                    ui.set_desk_meta(if !q.is_empty() {
                        empty(
                            t("没有匹配的菜单", "No matches"),
                            "",
                            "clear_query",
                            t("清除搜索", "Clear search"),
                        )
                    } else if d.observations.is_some() {
                        empty(
                            t("本次没有读到菜单文字", "No captions captured"),
                            t("请保持菜单打开再试一次。", "Try again with the menu open."),
                            "",
                            "",
                        )
                    } else {
                        empty(
                            t("想查哪个菜单？", "Which menu are you looking for?"),
                            t(
                                "在顶部搜索名称、粘贴菜单文字，或选择上方来源采样。",
                                "Search above, paste menu labels or capture a sample.",
                            ),
                            "browse",
                            t("浏览全部菜单", "Browse all menus"),
                        )
                    });
                    if let Some((cache, labels)) = &d.observations {
                        more.push(btn("reset", t("清除采样", "Clear samples"), false));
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
                                    "{} · {}",
                                    status_label(found[0], zh),
                                    groups::context(found[0], zh)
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
                    } else if d.mode == "browse" || !q.is_empty() {
                        if q.is_empty() {
                            more.push(btn("any", t("收起列表", "Hide list"), false))
                        }
                        for e in &self.report.entries {
                            let detail = groups::context(e, zh);
                            if !q.is_empty()
                                && !gov::matches_query(
                                    &format!("{} {} {detail}", gov::searchable(e), e.id),
                                    &q,
                                )
                            {
                                continue;
                            }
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
                    heading = t("数据管理", "Local data").into();
                    summary = if zh {
                        format!("{} 份快照 · 备份目录 {:.2} MiB · 点击快照可写备注或置顶，详情中可查看还原信息。",self.snapshots_cache.len(),d.bytes as f64/1048576.)
                    } else {
                        format!("{} snapshots · {:.2} MiB in Backups · Select a row to annotate or pin. Details show recovery options.",self.snapshots_cache.len(),d.bytes as f64/1048576.)
                    };
                    actions.extend([
                        tab("any", t("全部", "All"), d.mode.is_empty()),
                        tab("manual", t("手动", "Manual"), d.mode == "manual"),
                        tab("guard", t("守护相关", "Guard"), d.mode == "guard"),
                        tab("pinned", t("已置顶", "Pinned"), d.mode == "pinned"),
                        tab("archive", t("归档预览", "Archive"), d.mode == "archive"),
                        btn("folder", t("备份目录", "Backups"), false),
                    ]);
                    ui.set_desk_meta(if !q.is_empty() {
                        empty(
                            t("没有匹配的快照", "No matches"),
                            "",
                            "clear_query",
                            t("清除搜索", "Clear search"),
                        )
                    } else if d.mode.is_empty() {
                        empty(
                            t("还没有备份快照", "No backups yet"),
                            t(
                                "修改菜单前会自动创建快照。",
                                "A snapshot is created before menu changes.",
                            ),
                            "",
                            "",
                        )
                    } else {
                        empty(
                            t("这一类没有快照", "No snapshots in this view"),
                            "",
                            "any",
                            t("查看全部", "View all"),
                        )
                    });
                    if !d.focus.is_empty() {
                        more.push(btn("close_note", t("收起编辑", "Close editor"), false));
                        more.push(btn(
                            "pin",
                            if d.history.pinned.contains(&d.focus) {
                                t("取消置顶", "Unpin")
                            } else {
                                t("置顶", "Pin")
                            },
                            false,
                        ))
                    }
                    if d.mode == "archive" {
                        summary=t("仅显示 30 天前已撤销、无备注、未置顶且未关联守护的手动快照。只预览，不删除。","Undone manual snapshots over 30 days old with no notes, pins or guard links. Preview only.").into()
                    }
                    let mut records = self.snapshots_cache.iter().collect::<Vec<_>>();
                    records.sort_by_key(|r| !d.history.pinned.contains(&r.id));
                    for r in records {
                        let pin = d.history.pinned.contains(&r.id);
                        if (d.mode == "pinned" && !pin)
                            || (d.mode == "archive"
                                && !d.history.archive_candidate(r, book, guard::now()))
                        {
                            continue;
                        }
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
                            format!(
                                "{}{}{}",
                                if pin {
                                    t("已置顶 · ", "Pinned · ")
                                } else {
                                    ""
                                },
                                if r.rolled_back {
                                    t("已撤销 · ", "Undone · ")
                                } else {
                                    ""
                                },
                                if note.is_empty() {
                                    t("添加备注", "Add note")
                                } else {
                                    &note
                                }
                            ),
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
        if d.preview.is_none()
            && ((page == 11 && d.armed != "accept")
                || (page == 13 && d.observations.is_none())
                || (page == 14 && d.mode != "archive"))
        {
            let mut meta = ui.get_desk_meta();
            meta.optional = true;
            if page == 14 {
                meta.count = format!("{} · {:.2} MiB", rows.len(), d.bytes as f64 / 1048576.).into()
            }
            ui.set_desk_meta(meta);
        }
        let editing = page == 14 && rows.iter().any(|r| r.active);
        if page == 14 && !editing {
            more.clear()
        }
        ui.set_desk_editing(editing);
        ui.set_desk_heading(heading.into());
        ui.set_desk_summary(summary.into());
        self.show_rows(ui, rows);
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
        if ui.get_active_nav() == 15 && self.desk.mode == "ai" {
            if !self.valid_proposal() {
                self.show_toast(
                    ui,
                    "清单过期或菜单已变化 / Proposal expired or stale".into(),
                    true,
                    false,
                );
                self.desk_reset();
                self.sync_desk(ui);
                return;
            }
            if let Some(p) = &self.desk.tools.proposal {
                data["proposal"] = json!(&p.revision);
                if data["key"] == "apply" {
                    if let Some(s) = &self.mcp_server {
                        s.dismiss(&p.id)
                    }
                }
            }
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
        if self.desk.preview.is_none() && self.group_action(page, key, v) {
            self.sync_desk(ui);
            return;
        }
        if matches!((page, key), (13, "labels" | "explain") | (12, "stats"))
            && self.desk.preview.is_none()
        {
            self.desk_reset();
            self.desk.mode = key.into();
            self.desk.origin = page;
            ui.set_active_nav(15);
            self.sync_desk(ui);
            return;
        }
        if page == 15 && key == "return_page" && matches!(self.desk.origin, 12 | 13) {
            ui.set_active_nav(self.desk.origin);
            self.desk_reset();
            self.sync_desk(ui);
            return;
        }
        let armed = std::mem::take(&mut self.desk.armed);
        let focus = self.desk.focus.clone();
        if page == 15 && self.desk.preview.is_none() && self.govern_action(ui, key, v) {
            self.sync_desk(ui);
            return;
        }
        match key {
            "access" if self.mcp_server.is_none() => {
                use frcm_core::mcp::Access;
                let next = match v {
                    "1" => Access::Suggest,
                    "2" => Access::Standard,
                    "3" => Access::Advanced,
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
                self.desk_reset();
                self.query = v.into();
                ui.set_search_query(v.into());
                self.desk.mode.clear();
            }
            "clear_query" => {
                self.query.clear();
                ui.set_search_query("".into());
                self.desk.unselect();
            }
            "extra"
                if page == 10
                    && self.guard.book.watching.contains_key(v)
                    && !self.report.entries.iter().any(|e| mg::identify(e).id == v) =>
            {
                self.desk_work(ui, json!({"key":"watch_app","id":v,"on":false}))
            }
            "watch" if page == 10 => self.desk_work(
                ui,
                json!({"key":"watch_app","id":v,"on":!self.guard.book.watching.contains_key(v)}),
            ),
            "row"
                if page == 12
                    && self.desk.mode != "events"
                    && !ui.get_guard_outdated()
                    && self
                        .guard
                        .book
                        .rules
                        .iter()
                        .any(|r| r.id == v && r.policy == Policy::Auto && r.until.is_none()) =>
            {
                self.desk.focus = if focus == v { String::new() } else { v.into() };
            }
            "close_note" | "close_pass" => self.desk.focus.clear(),
            "browse" => self.desk.mode = "browse".into(),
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
            "extra" | "row"
                if page == 12
                    && self.desk.mode == "events"
                    && self.snapshots_cache.iter().any(|r| r.id == v) =>
            {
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
            "source" | "location" => {
                if let Some(id) = self.desk.selected.first().cloned() {
                    self.guard_job(ui, key, &id)
                }
            }
            "clear" => self.desk.unselect(),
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
                    self.desk.unselect()
                }
            }
            "save_note" | "clear_search" | "remember" => self.desk_work(
                ui,
                json!({"key":key,"id":focus,"text":if key=="remember"{&self.query}else{v}}),
            ),
            "accept" | "5" | "30" | "60" | "0" if armed != key => self.desk.armed = key.into(),
            "accept" => self.desk_work(ui, json!({"key":"accept"})),
            "5" | "30" | "60" | "0"
                if page == 12
                    && self.desk.mode != "events"
                    && !ui.get_guard_outdated()
                    && !focus.is_empty() =>
            {
                self.desk_work(
                    ui,
                    json!({"key":"allow","minutes":key.parse::<u64>().ok(),"id":focus}),
                )
            }
            "period" => self.desk.days = if self.desk.days == 30 { 7 } else { 30 },
            "searches" => {
                let was_searches = self.desk.mode == "searches";
                self.desk_reset();
                if !was_searches {
                    self.desk.mode = "searches".into()
                }
            }
            "pinned" | "archive" | "events" | "last" | "manual" | "guard" => {
                self.desk.mode = key.into();
                self.desk.focus.clear();
            }
            "any" | "rules" | "base" => {
                self.desk.mode.clear();
                self.desk.focus.clear()
            }
            "reset" => {
                self.desk.observations = None;
                self.desk.mode.clear();
                self.desk.tools.clear_samples()
            }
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
                if key != "check" {
                    self.desk.observations = None;
                }
                self.guard_job(ui, key, "")
            }
            _ => (),
        }
        self.sync_desk(ui);
    }
}
pub(super) fn bind(ctrl: &Rc<RefCell<Controller>>, ui: &AppWindow) -> slint::Timer {
    let weak = ui.as_weak();
    let c = Rc::clone(ctrl);
    ui.on_desk_action(move |k, v| {
        if let Some(ui) = weak.upgrade() {
            c.borrow_mut().desk_action(&ui, k.as_str(), v.as_str())
        }
    });
    let timer = slint::Timer::default();
    let weak = ui.as_weak();
    let c = Rc::downgrade(ctrl);
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_secs(2),
        move || {
            let (Some(ui), Some(ctrl)) = (weak.upgrade(), c.upgrade()) else {
                return;
            };
            if let Ok(c) = ctrl.try_borrow() {
                let present = c.mcp_server.as_ref().and_then(|s| s.proposal()).is_some();
                if present != ui.get_ai_pending() {
                    ui.set_ai_pending(present);
                    if ui.get_active_nav() == 15 {
                        c.sync_desk(&ui)
                    }
                }
            };
        },
    );
    timer
}
