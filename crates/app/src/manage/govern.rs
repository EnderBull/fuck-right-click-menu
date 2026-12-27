use super::*;
mod state;
use frcm_core::{
    guard::transfer::{self, Candidate, Intent},
    upgrade,
};
use frcm_win_backend::login;
use state::{labels, Answer};
pub(crate) use state::{Reply, Tools};
pub(crate) fn work(
    s: &mut FileSnapshotStore,
    reg: &mut WinRegistryStore,
    raw: &str,
) -> Result<Reply, String> {
    let v: Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    let generation = v["generation"].as_u64().ok_or("Invalid request")?;
    let err = |e: frcm_core::MutationError| e.to_string();
    let checked = || {
        let status = login::status(s.backups_dir()).map_err(|e| e.to_string())?;
        let mut state = s.upgrade_status().map_err(err)?;
        state.ready = matches!(status, login::LoginState::On | login::LoginState::Off)
            && (status == login::LoginState::On) == state.sign_in
            && state.ready
            && !s.needs_upgrade();
        Ok::<_, String>(state)
    };
    let answer = match v["key"].as_str().unwrap_or_default() {
        "check_data" => Answer::Ready(checked()?),
        "backup" => {
            if !checked()?.ready {
                return Err("请检查登录注册与临时放行 / Check sign-in and temporary passes".into());
            }
            let dir = upgrade::prepare_update(s).map_err(err)?;
            Answer::Saved(dir.to_string_lossy().into_owned())
        }
        "export" => {
            if mg::revision(&s.guard_book().map_err(err)?.rules).map_err(err)? != v["revision"] {
                return Err("规则已变化 / Rules changed".into());
            }
            let ids: Vec<String> =
                serde_json::from_value(v["ids"].clone()).map_err(|e| e.to_string())?;
            Answer::Saved(upgrade::export_file(s, &ids).map_err(err)?)
        }
        "find" => Answer::Candidates(
            transfer::candidates(reg, &s.guard_book().map_err(err)?, &fresh_report(), None)
                .map_err(err)?,
        ),
        "import" | "move" => {
            let intent = if v["key"] == "import" {
                upgrade::import_file(s).map_err(err)?
            } else {
                Intent::Move {
                    from: v["from"].as_str().ok_or("from")?.into(),
                    to: v["to"].as_str().ok_or("to")?.into(),
                }
            };
            if let Some(token) = v["token"].as_str() {
                transfer::apply(reg, s, &intent, token).map_err(err)?;
                Answer::Applied
            } else {
                let view =
                    transfer::preview(reg, &s.guard_book().map_err(err)?, &fresh_report(), &intent)
                        .map_err(err)?;
                Answer::Review(v, Box::new(view))
            }
        }
        _ => return Err("Invalid action".into()),
    };
    Ok(Reply { generation, answer })
}

pub(super) fn status(k: &str, zh: bool) -> &str {
    let (cn, en) = match k {
        "protected_or_read_only" | "protected" => ("受保护或只读", "Protected / read only"),
        "ambiguous" => ("多个候选", "Ambiguous"),
        "partial" => ("部分匹配", "Partial"),
        "shared" => ("共用开关", "Shared"),
        "exact" => ("精确匹配", "Exact"),
        "unmatched" => ("未匹配", "No match"),
        "missing" => ("未找到", "Missing"),
        "disable_first" => ("需先禁用", "Disable first"),
        "changed" => ("身份变化", "Changed"),
        "conflict" => ("已有其他规则", "Conflict"),
        "external_block" => ("外部禁用", "External block"),
        "duplicate" => ("重复", "Duplicate"),
        "ready" => ("可应用", "Ready"),
        "third_party" => ("第三方", "Third party"),
        "dead" => ("疑似失效", "Possibly stale"),
        "optional" => ("可选入口", "Optional"),
        _ => return k,
    };
    if zh {
        cn
    } else {
        en
    }
}
fn date(t: u64) -> String {
    frcm_core::snapshot::timestamp(t, frcm_core::snapshot::local_offset(t))
}
pub(super) fn profile(key: &str) -> Option<gov::Profile> {
    match key {
        "light" => Some(gov::Profile::Light),
        "" | "daily" => Some(gov::Profile::Daily),
        "developer" => Some(gov::Profile::Developer),
        "minimal" => Some(gov::Profile::Minimal),
        _ => None,
    }
}
fn candidate_text(c: &Candidate) -> String {
    format!(
        "{} → {}\n{} → {}\n{} → {}\n{} → {}\n{} → {}\n{}\n{}",
        c.old_name,
        c.new_name,
        c.from,
        c.to,
        c.old_target.as_deref().unwrap_or("—"),
        c.new_target.as_deref().unwrap_or("—"),
        c.old_class.as_deref().unwrap_or("—"),
        c.new_class.as_deref().unwrap_or("—"),
        c.old_command.as_deref().unwrap_or("—"),
        c.new_command.as_deref().unwrap_or("—"),
        c.evidence.join(" + "),
        c.peers.join("\n")
    )
}
impl Controller {
    pub(super) fn valid_proposal(&self) -> bool {
        self.desk.tools.proposal.as_ref().is_some_and(|p| {
            p.fresh()
                && self.mcp_server.as_ref().and_then(|s| s.proposal()).as_ref() == Some(p)
                && self.desk.selected.iter().all(|id| p.ids.contains(id))
                && mg::revision(&(&self.report.entries, &self.guard.book.rules))
                    .is_ok_and(|x| x == p.revision)
        })
    }
    pub(super) fn sync_govern(&self, ui: &AppWindow) {
        let d = &self.desk;
        let tools = &d.tools;
        let b = &self.guard.book;
        let mode = if d.mode.is_empty() {
            "daily"
        } else {
            d.mode.as_str()
        };
        let zh = self.zh;
        let t = |cn: &'static str, en: &'static str| if zh { cn } else { en };
        let mut rows = vec![];
        let mut actions = vec![];
        let mut more = vec![];
        let home = t("智能整理", "Clean up");
        let heading;
        let mut summary;
        let details = t("详情", "Details");
        let app = |id: &str| {
            self.report
                .entries
                .iter()
                .find(|e| e.id == id)
                .map(mg::identify)
        };
        let fits = |e: &MenuEntry| {
            self.query.trim().is_empty() || gov::matches_query(&gov::searchable(e), &self.query)
        };
        let policy = |p: Policy| {
            if p == Policy::Auto {
                t("自动禁用", "Auto-disable")
            } else {
                t("仅提醒", "Notify")
            }
        };
        let answer = tools.reply.as_ref().map(|x| &x.answer);
        let choices = [
            ("light", t("轻度", "Light")),
            ("daily", t("日常", "Daily")),
            ("developer", t("开发者", "Developer")),
            ("minimal", t("极简", "Minimal")),
            (
                "ai",
                if ui.get_ai_pending() {
                    t("AI 建议 · 1", "AI · 1")
                } else {
                    t("AI 建议", "AI review")
                },
            ),
            ("tools", t("更多工具", "Tools")),
        ];
        if choices.iter().any(|(k, _)| *k == mode) {
            for (k, name) in choices {
                actions.push(tab(k, name, k == mode));
            }
        } else {
            actions.push(match d.origin {
                12 => btn("return_page", t("返回守护", "Guard"), false),
                13 => btn("return_page", t("返回诊断", "Diagnostics"), false),
                _ => btn("tools", t("返回工具", "Back to tools"), false),
            })
        }
        match mode {
            "tools" => {
                heading = home;
                summary = t(
                    "选择要解决的问题，或切换上方方案查看整理建议。",
                    "Choose a tool or select a profile for cleanup suggestions.",
                )
                .into();
                let mut cards = vec![];
                for (id,name,detail) in [
                    ("labels",t("匹配菜单文字","Match menu text"),t("粘贴多行名称，核对同名项、共享开关与只读项","Paste captions to inspect duplicates, shared switches and read-only entries.")),
                    ("explain",t("为什么还在显示？","Why is it visible?"),t("对比经典菜单实测与 Arke 缓存","Compare configuration, classic menus and cached Arke captions over two samples.")),
                    ("stats",t("按软件统计守护事件","Guard activity by app"),t("查看近 7 天或 30 天内的拦截、提醒和失败","View blocks, alerts and failures over 7 or 30 days.")),
                    ("find",t("查找替代入口","Find replacements"),t("软件升级后人工核对失配规则，逐条迁移","Review changed registrations and move rules one at a time.")),
                    ("rules_io",t("规则导入与导出","Transfer rules"),t("按条目、软件或全部导出，导入时保留现有规则","Export by entry, app or all. Existing rules are preserved.")),
                    ("check_data",t("升级助手","Upgrade assistant"),t("检查守护和备份，创建升级副本","Check sign-in, temporary passes and backups. Create a local copy.")),
                ]{cards.push(DeskCard{id:id.into(),title:name.into(),scope:detail.into(),tool:true,..Default::default()})}
                ui.set_desk_meta(DeskMeta {
                    count: t("6 个工具", "6 tools").into(),
                    optional: true,
                    ..Default::default()
                });
                self.card_rows(&mut rows, &cards, "");
            }
            "light" | "daily" | "developer" | "minimal" | "ai" => {
                heading = home;
                summary = format!(
                    "{} {} · {}",
                    t("已选", "Selected"),
                    d.selected.len(),
                    t(
                        "点击选择后预览。安全、同步等入口请核对用途，注意共用开关。",
                        "Select to preview. Check security, sync and shared switches carefully."
                    )
                );
                if mode == "ai" {
                    more.push(btn("ai", t("刷新", "Refresh"), false));
                    if let Some(p) = &tools.proposal {
                        more.push(btn("dismiss", t("拒绝", "Dismiss"), false));
                        if self.valid_proposal() {
                            for id in &p.ids {
                                if let Some(e) = self.report.entries.iter().find(|e| e.id == *id) {
                                    rows.push(row(
                                        id,
                                        e.display_name.as_str(),
                                        groups::context(e, zh),
                                        status_label(e, zh),
                                        details,
                                        false,
                                    ))
                                }
                            }
                        } else {
                            summary = t(
                                "建议过期或数据变化。请拒绝后重新提交。",
                                "Expired or stale. Dismiss and submit again.",
                            )
                            .into()
                        }
                    } else {
                        summary = t(
                            "没有待审建议。MCP 清单仅在当前会话保留 5 分钟。",
                            "No proposal. MCP proposals expire in 5 minutes.",
                        )
                        .into()
                    }
                } else {
                    let list = groups::collect(&self.report, b, profile(mode), &self.query, zh);
                    let hidden = self.grouped_rows(ui, &list, true, &mut rows);
                    let hint=match mode {
                        "light"=>t("仅看同名和疑似失效的入口。","Same names and possibly stale entries."),
                        "developer"=>t("日常建议中保留已识别的开发工具和终端。","Daily suggestions, keeping identified development tools and terminals."),
                        "minimal"=>t("列出启用中的第三方入口，请留意安全与同步功能。","All active third-party entries. Check security and sync tools."),
                        _=>t("同名项与常用软件的可选入口。","Same names and optional app integrations."),
                    };
                    summary = if d.selected.is_empty() {
                        format!(
                            "{hint} {}",
                            t(
                                "展开核对适用范围，逐项勾选后预览。",
                                "Expand to check scope. Select entries individually, then preview."
                            )
                        )
                    } else {
                        panels::selection_text(d.selected.len(), hidden, zh)
                    };
                    if hidden > 0 {
                        more.push(btn("reveal", t("展开已选", "Show picked"), false))
                    }
                    if list.iter().any(|g| g.header() && g.visible(&d.open))
                        && d.selected.is_empty()
                        && list.len() > 1
                    {
                        more.push(btn(
                            "collapse",
                            t("收起全部同名组", "Collapse groups"),
                            false,
                        ))
                    }
                }
                if !d.selected.is_empty() {
                    more.push(btn("clear", t("取消选择", "Clear selection"), false));
                    more.push(btn("disable", t("预览禁用", "Preview disable"), true));
                    if mode != "ai" {
                        more.push(btn(
                            "disable_auto",
                            t("预览禁用并守护", "Disable + guard…"),
                            false,
                        ))
                    }
                }
            }

            "labels" | "explain" => {
                let idx = gov::Index::new(&self.report);
                if mode == "labels" {
                    heading = t("匹配菜单文字", "Match captions");
                    summary = t(
                        "每行一个菜单名，最多 64 行，每行 256 字。匹配只用于定位。",
                        "One label per line, up to 64 lines of 256 characters each. Lookup only.",
                    )
                    .into();
                    ui.set_desk_labels(true);
                    ui.set_desk_meta(empty(
                        t(
                            "粘贴名称后点击「开始匹配」",
                            "Paste labels and choose Match",
                        ),
                        t("这里只做查找，不会修改菜单。", "This only looks up menus."),
                        "",
                        "",
                    ));
                    actions.push(btn("match", t("开始匹配", "Match"), true));
                    actions.push(btn("erase", t("清空", "Clear"), false));
                    for line in &tools.labels {
                        let m = idx.resolve(line);
                        let tag = status(m.status, zh);
                        if m.ids.is_empty() {
                            rows.push(row("", line.as_str(), "", tag, "", true))
                        }
                        for id in m.ids {
                            let e = idx.by_id[id.as_str()];
                            rows.push(row(
                                &id,
                                format!("{} → {}", line, e.display_name),
                                format!(
                                    "{} · {} · {}",
                                    mg::identify(e).name,
                                    groups::scope(e, zh),
                                    status_label(e, zh)
                                ),
                                tag,
                                details,
                                m.status != "exact",
                            ));
                        }
                    }
                } else {
                    heading = t("配置与实际观测", "Configuration and observations");
                    actions.push(btn("explorer", t("桌面采样 3 秒", "Desktop (3 s)"), true));
                    actions.push(btn("arke_folder", t("Arke 文件夹", "Arke folder"), false));
                    actions.push(btn("arke_all", t("Arke 全部", "Arke all"), false));
                    actions.push(btn("reset_samples", t("清除采样", "Clear samples"), false));
                    let (prev, now) = &tools.samples[tools.source];
                    let name = [t("经典", "Classic"), "Arke Folder", "Arke All"][tools.source];
                    summary=t("在桌面采样倒计时内打开并保持经典菜单。Arke 仅为缓存，未发现不代表永久消失。Win11 新菜单可见性未知。","Keep a desktop classic menu open at capture time. Arke shows cached names. Modern visibility is unknown.").into();
                    if let Some(now) = now {
                        let changes = prev.as_ref().map_or(String::new(), |prev| {
                            more.push(btn(
                                "diff",
                                if d.focus == "diff" {
                                    t("全部配置", "All entries")
                                } else {
                                    t("查看变化", "See changes")
                                },
                                false,
                            ));
                            if d.focus == "diff" {
                                for (new, old, tag) in [
                                    (&now.labels, &prev.labels, "+"),
                                    (&prev.labels, &now.labels, "−"),
                                ] {
                                    for x in new.difference(old) {
                                        rows.push(row("", x.as_str(), name, tag, "", false))
                                    }
                                }
                            }
                            format!("{} → ", date(prev.time))
                        });
                        summary = format!("{name} · {changes}{} · {summary}", date(now.time));
                    }
                    if d.focus != "diff" {
                        let cache = tools.samples[if tools.source == 1 { 1 } else { 2 }]
                            .1
                            .as_ref()
                            .or(tools.samples[1].1.as_ref());
                        for e in self.report.entries.iter().filter(|e| fits(e)) {
                            let v = idx.explain(e, b, tools.samples[0].1.as_ref(), cache);
                            let flag = |k: &str| match v[k].as_bool() {
                                None => "—",
                                Some(true) => t("出现", "Seen"),
                                Some(false) => t("未见", "Absent"),
                            };
                            let detail = format!(
                                "{} · {} {} · Arke {} · {} {} · {}",
                                gov::explanation(v["reason"].as_str().unwrap_or(""), zh),
                                t("经典", "Classic"),
                                flag("classic_match"),
                                flag("cache_match"),
                                idx.peers(e).len(),
                                t("个入口", "entries"),
                                groups::scope(e, zh)
                            );
                            rows.push(row(
                                &e.id,
                                e.display_name.as_str(),
                                detail,
                                if e.status.is_enabled() {
                                    t("启用", "Enabled")
                                } else {
                                    t("禁用", "Disabled")
                                },
                                details,
                                false,
                            ));
                        }
                    }
                }
            }
            "stats" => {
                heading = t("守护统计", "Guard activity");
                summary = format!(
                    "{} {} · {}",
                    d.days,
                    t("天", "days"),
                    t(
                        "仅统计仍保留的本地事件，按当前扫描归类。",
                        "Retained events only. Grouped by the current scan."
                    )
                );
                actions.push(btn(
                    "period",
                    if d.days == 30 {
                        t("近 7 天", "7 days")
                    } else {
                        t("近 30 天", "30 days")
                    },
                    false,
                ));
                for s in transfer::stats(&self.report, b, d.days, guard::now()) {
                    rows.push(row(
                        "",
                        s.name,
                        format!(
                            "{} {} · {} {} · {} {}",
                            t("重新禁用", "Reblocked"),
                            s.reblocked,
                            t("提醒", "Alerts"),
                            s.alerts,
                            t("失败", "Failed"),
                            s.failures
                        ),
                        date(s.last),
                        "",
                        s.failures > 0,
                    ))
                }
            }
            "check_data" => {
                heading = t("升级助手", "Upgrade assistant");
                summary=t("保留 data 和守护开关。新版解压覆盖原目录后，双击主程序并确认更新。旧版首次升级请按说明单独解压。","Keep data and guard settings. Extract over this folder, then open the app and confirm. For older builds, follow the first upgrade steps.").into();
                actions.push(btn("check_data", t("再次核对", "Check again"), false));
                actions.push(btn("settings", t("登录设置", "Sign-in"), false));
                actions.push(btn("folder", t("备份目录", "Backups"), false));
                if let Some(Answer::Ready(st)) = answer {
                    if st.ready {
                        actions.push(btn("backup", t("创建升级副本", "Create copy"), true))
                    }
                    rows.push(row(
                        "",
                        format!(
                            "v{} · {} {} · {} {}",
                            st.version,
                            st.rules,
                            t("条规则", "rules"),
                            st.snapshots,
                            t("份快照", "snapshots")
                        ),
                        format!(
                            "{} · {} {}",
                            if st.sign_in {
                                t("含登录守护", "Includes sign-in guard")
                            } else {
                                t("登录启动已关闭", "Sign-in off")
                            },
                            st.passes,
                            t("项临时放行", "passes")
                        ),
                        if st.ready {
                            t("可备份", "Ready")
                        } else {
                            t("暂缓升级", "Wait")
                        },
                        "",
                        !st.ready,
                    ))
                }
            }
            _ => {
                heading = if mode == "find" {
                    t("规则迁移", "Move a rule")
                } else {
                    t("规则导入与导出", "Transfer rules")
                };
                summary = t(
                    "只处理已禁用且身份可核对的目标。未列出的入口不变。",
                    "Only disabled, verified targets qualify. Other entries stay unchanged.",
                )
                .into();
                if let Some(Answer::Review(_, view)) = answer {
                    actions.push(btn(mode, t("取消", "Cancel"), false));
                    if view.ready > 0 {
                        actions.push(btn("confirm_rules", t("确认应用", "Confirm rules"), true))
                    }
                    if let Some(c) = &view.change {
                        ui.set_desk_compare(candidate_text(c).into());
                        summary=t("下方为旧入口 → 新入口。核对命令、路径、类标识和受影响入口后再确认。","Review old → new identity, commands, class IDs and affected entries before confirming.").into()
                    }
                    for r in &view.lines {
                        rows.push(
                            row(
                                &r.id,
                                r.name.as_str(),
                                format!(
                                    "{} · {} · {}",
                                    policy(r.policy),
                                    r.id,
                                    r.peers.join(" · ")
                                ),
                                status(r.status, zh),
                                t("复制范围", "Copy scope"),
                                r.status != "ready",
                            )
                            .icon("copy"),
                        )
                    }
                } else if mode == "find" {
                    actions.push(btn("find", t("重新查找", "Refresh"), false));
                    summary=t("只显示失配规则的候选项。相似线索不能证明来源。若仍启用，请先在详情核对并禁用，再刷新。","Only changed rules are shown. Similarity is a clue. Review and disable the target before refreshing.").into();
                    if let Some(Answer::Candidates(list)) = answer {
                        for (i, c) in list.iter().enumerate() {
                            rows.push(row(
                                &i.to_string(),
                                format!("{} → {}", c.old_name, c.new_name),
                                format!(
                                    "{} · {} · {}",
                                    policy(c.policy),
                                    c.evidence.join(" + "),
                                    c.to
                                ),
                                if c.enabled {
                                    t("需先禁用", "Disable first")
                                } else {
                                    t("点击预览", "Preview")
                                },
                                details,
                                c.enabled,
                            ))
                        }
                    }
                } else {
                    summary=format!("{} {} · {}",t("已选","Selected"),d.selected.len(),t("点行选择，按软件可追加整组。将导入文件放在备份目录并命名为 guard-import.frcm。","Select rows or add a group. Import from guard-import.frcm in Backups."));
                    actions.push(btn("folder", t("备份目录", "Backups"), false));
                    actions.push(btn("import", t("预览导入", "Preview import"), false));
                    if !b.rules.is_empty() {
                        actions.push(btn(
                            "export",
                            if d.selected.is_empty() {
                                t("导出全部", "Export all")
                            } else {
                                t("导出所选", "Export selected")
                            },
                            true,
                        ));
                        actions.push(btn("clear", t("清空", "Clear"), false))
                    }
                    for r in &b.rules {
                        let a = app(&r.id)
                            .filter(|a| !matches!(a.id.as_str(), "unknown" | "windows" | "sendto"));
                        let extra = if a.is_some() {
                            t("添加同软件", "Add app")
                        } else {
                            ""
                        };
                        rows.push(row(
                            &r.id,
                            r.name.as_str(),
                            format!("{} · {}", a.map(|a| a.name).unwrap_or_default(), r.id),
                            policy(r.policy),
                            extra,
                            false,
                        ))
                    }
                }
            }
        }
        match answer {
            Some(Answer::Saved(path)) => summary = format!("{} · {}", t("已保存", "Saved"), path),
            Some(Answer::Applied) => {
                summary = t(
                    "已更新规则，可在历史中撤销。",
                    "Rules saved. Undo from History.",
                )
                .into()
            }
            _ => (),
        }
        for r in &mut rows {
            r.active = !r.group && r.columns == 0 && d.selected.contains(r.id.as_str())
        }
        ui.set_desk_editing(false);
        ui.set_desk_heading(heading.into());
        ui.set_desk_summary(summary.into());
        self.show_rows(ui, rows);
        ui.set_desk_actions(ModelRc::new(VecModel::from(actions)));
        ui.set_desk_more(ModelRc::new(VecModel::from(more)));
    }

    fn send_govern(&mut self, ui: &AppWindow, mut v: Value) {
        self.desk.tools.reply = None;
        v["generation"] = json!(self.desk.tools.generation);
        self.guard_job(ui, "govern", &v.to_string())
    }
    pub(super) fn govern_action(&mut self, ui: &AppWindow, key: &str, id: &str) -> bool {
        let mode = self.desk.mode.as_str();
        let key = if mode == "tools" && key == "tool" {
            id
        } else {
            key
        };
        let answer = self.desk.tools.reply.as_ref().map(|x| &x.answer);
        match key {
            "tools" | "labels" | "explain" | "stats" | "rules_io" | "find" | "check_data"
            | "light" | "daily" | "minimal" | "developer" | "ai" => {
                if (mode == key || (mode.is_empty() && key == "daily")) && profile(key).is_some() {
                    return true;
                }
                self.desk_reset();
                self.desk.mode = key.into();
                if key == "ai" {
                    self.desk.tools.proposal = self.mcp_server.as_ref().and_then(|s| s.proposal())
                }
                if matches!(key, "find" | "check_data") {
                    self.send_govern(ui, json!({"key":key}))
                }
            }
            "erase" => {
                ui.set_desk_paste("".into());
                self.desk.tools.labels.clear()
            }
            "match" => {
                self.desk.tools.labels.clear();
                if let Some(v) = labels(&ui.get_desk_paste()) {
                    self.desk.tools.labels = v
                } else {
                    self.show_toast(
                        ui,
                        "请检查输入行数和长度 / Check line count and length".into(),
                        true,
                        false,
                    )
                }
            }
            "reset_samples" => {
                self.desk.tools.samples = Default::default();
                self.desk.observations = None;
                self.desk.focus.clear()
            }
            "diff" => {
                self.desk.focus = if self.desk.focus == "diff" {
                    String::new()
                } else {
                    "diff".into()
                }
            }
            "dismiss" => {
                if let (Some(s), Some(p)) = (&self.mcp_server, &self.desk.tools.proposal) {
                    if s.proposal().as_ref() == Some(p) {
                        s.dismiss(&p.id)
                    }
                }
                self.desk_reset();
            }
            "backup" | "import" => self.send_govern(ui, json!({"key":key})),
            "export" => {
                if let Ok(rev) = mg::revision(&self.guard.book.rules) {
                    self.send_govern(
                        ui,
                        json!({"key":key,"revision":rev,"ids":self.desk.selected}),
                    )
                }
            }
            "confirm_rules" => {
                if let Some(Answer::Review(v, view)) = answer {
                    let mut v = v.clone();
                    v["token"] = json!(view.token);
                    self.send_govern(ui, v);
                }
            }
            "row" | "extra" if matches!(answer, Some(Answer::Review(..))) => {
                if let Some(Answer::Review(_, view)) = answer {
                    if let Some(line) = view.lines.iter().find(|r| r.id == id) {
                        let _ = copy_text_to_clipboard(&line.peers.join("\n"));
                    }
                }
            }
            "row" | "extra" if mode == "find" => {
                if let Some(Answer::Candidates(list)) = answer {
                    if let Some(c) = id.parse::<usize>().ok().and_then(|i| list.get(i)) {
                        if c.enabled || key == "extra" {
                            let target = c.to.clone();
                            self.open_govern_item(ui, &target)
                        } else {
                            self.send_govern(ui, json!({"key":"move","from":c.from,"to":c.to}))
                        }
                    }
                }
            }
            "extra" if mode == "rules_io" => {
                let app = |id: &str| {
                    self.report
                        .entries
                        .iter()
                        .find(|e| e.id == id)
                        .map(mg::identify)
                };
                if let Some(a) =
                    app(id).filter(|a| !matches!(a.id.as_str(), "unknown" | "windows" | "sendto"))
                {
                    for r in &self.guard.book.rules {
                        if app(&r.id).is_some_and(|x| x.id == a.id) {
                            self.desk.selected.insert(r.id.clone());
                        }
                    }
                }
            }
            "row" if mode == "rules_io" || mode == "ai" => {
                let ok = if mode == "rules_io" {
                    self.guard.book.rules.iter().any(|r| r.id == id)
                } else {
                    self.valid_proposal()
                        && self
                            .desk
                            .tools
                            .proposal
                            .as_ref()
                            .is_some_and(|p| p.ids.iter().any(|s| s == id))
                };
                if ok && !self.desk.selected.remove(id) {
                    self.desk.selected.insert(id.into());
                }
                if !ok {
                    self.open_govern_item(ui, id)
                }
            }
            "extra" | "row" => {
                if !id.is_empty() {
                    self.open_govern_item(ui, id)
                }
            }
            _ => return false,
        }
        true
    }
    fn open_govern_item(&mut self, ui: &AppWindow, id: &str) {
        if let Some(e) = self.report.entries.iter().find(|e| e.id == id) {
            self.selected_id = id.to_owned();
            ui.set_selected_id(id.into());
            ui.set_delete_armed(false);
            ui.set_selected_item(self.to_item_data(e));
            ui.set_drawer_open(true);
        }
    }
}
