use super::*;
use groups::{Group, Member};

pub(super) fn selection_text(count: usize, hidden: usize, zh: bool) -> String {
    let detail = if hidden == 0 {
        String::new()
    } else if zh {
        format!("，含已收起的 {hidden} 项")
    } else {
        format!(" ({hidden} collapsed)")
    };
    if zh {
        format!("已选 {count} 项{detail} · 操作前会预览影响范围，确认后生效。")
    } else {
        format!("{count} selected{detail}. Preview changes before confirming.")
    }
}

fn count_en(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

impl Desk {
    pub(crate) fn unselect(&mut self) {
        self.focus.clear();
        self.selected.clear();
        self.preview = None;
        self.armed.clear();
        self.advanced = false;
    }
}

impl Controller {
    // Preserve the visible rows when inserting cards under an existing heading.
    pub(super) fn show_rows(&self, ui: &AppWindow, rows: Vec<DeskRow>) {
        let model = &self.desk.rows;
        let previous = model.row_count();
        for (i, r) in rows.iter().take(previous).enumerate() {
            if model.row_data(i).as_ref() != Some(r) {
                model.set_row_data(i, r.clone())
            }
        }
        if previous < rows.len() {
            model.extend(rows.into_iter().skip(previous));
        } else {
            for i in (rows.len()..previous).rev() {
                model.remove(i);
            }
        }
        ui.set_desk_rows(ModelRc::from(model.clone()));
    }
    pub(super) fn group_action(&mut self, page: i32, key: &str, id: &str) -> bool {
        let d = &mut self.desk;
        let profile = match page {
            10 if d.mode.is_empty() => None,
            15 if govern::profile(&d.mode).is_some() => govern::profile(&d.mode),
            _ => return false,
        };
        if !matches!(
            key,
            "fold"
                | "expand"
                | "collapse"
                | "reveal"
                | "row"
                | "range"
                | "select"
                | "invert"
                | "advanced"
        ) {
            return false;
        }
        d.armed.clear();
        if key == "advanced" {
            d.advanced = !d.advanced;
            return true;
        }
        let groups = groups::collect(
            &self.report,
            &self.guard.book,
            profile,
            &self.query,
            self.zh,
        );
        match key {
            "fold" => {
                if groups.iter().any(|g| g.key == id && g.header()) && !d.open.remove(id) {
                    d.open.insert(id.into());
                }
                d.focus.clear();
            }
            "expand" | "reveal" => {
                d.open.extend(
                    groups
                        .iter()
                        .filter(|g| g.header() && (key == "expand" || g.selected(&d.selected) > 0))
                        .map(|g| g.key.clone()),
                );
                d.focus.clear();
            }
            "collapse" => {
                d.open.clear();
                d.focus.clear();
            }
            "select" | "invert" if page != 10 => return true,
            _ => groups::choose(&groups, &d.open, &mut d.selected, &mut d.focus, key, id),
        }
        if d.selected.is_empty() {
            d.advanced = false
        }
        true
    }

    fn card(&self, m: &Member<'_>) -> DeskCard {
        let e = m.entry;
        let zh = self.zh;
        let t = |cn: &'static str, en: &'static str| if zh { cn } else { en };
        let title = effective_display_name(e, &self.probed_titles, zh);
        let (r, g, b) = badge_rgb(e);
        let mut tag = Vec::new();
        if !m.selectable {
            tag.push(t("只读", "View only").to_owned());
        }
        if m.peers > 1 {
            tag.push(if zh {
                format!("共用开关 · 影响 {} 项", m.peers)
            } else {
                format!("Shared · {} entries", m.peers)
            })
        }
        if m.guarded {
            tag.push(t("已守护", "Guarded").to_owned());
        }
        let (scope, note, alert) = if let Some(s) = &m.suggestion {
            let app = mg::identify(e);
            if tag.is_empty() {
                tag.push(
                    if s.reason == "duplicate" {
                        t("同名入口", "Same name")
                    } else {
                        govern::status(s.reason, zh)
                    }
                    .to_owned(),
                )
            }
            (
                format!("{} · {}", m.scope, groups::name(&app, zh)),
                if zh { s.hint.zh } else { s.hint.en }.to_owned(),
                s.hint.sensitive || e.is_dead_entry,
            )
        } else {
            tag.insert(0, status_label(e, zh).into());
            (
                m.scope.clone(),
                kind_label(e.kind, e.is_dead_entry, zh).to_owned(),
                e.is_dead_entry,
            )
        };
        DeskCard {
            id: e.id.as_str().into(),
            title: title.as_str().into(),
            scope: scope.into(),
            note: note.into(),
            tag: tag.join(" · ").into(),
            alert,
            active: self.desk.selected.contains(&e.id),
            selectable: m.selectable,
            tool: false,
            badge: badge_initials_from_text(
                &title,
                e.is_dead_entry,
                e.protection == ProtectionLevel::SystemCritical,
            )
            .into(),
            tint: Color::from_rgb_u8(r, g, b),
            icon: self.entry_icons.get(&e.id).cloned().unwrap_or_default(),
            has_icon: self.entry_icons.contains_key(&e.id),
        }
    }

    pub(super) fn card_rows(&self, rows: &mut Vec<DeskRow>, cards: &[DeskCard], group: &str) {
        let cols = self.grid_cols.clamp(1, 3);
        for chunk in cards.chunks(cols) {
            rows.push(DeskRow {
                id: group.into(),
                columns: cols as i32,
                cards: ModelRc::new(VecModel::from(chunk.to_vec())),
                ..Default::default()
            })
        }
    }
    pub(super) fn grouped_rows(
        &self,
        ui: &AppWindow,
        groups: &[Group<'_>],
        smart: bool,
        rows: &mut Vec<DeskRow>,
    ) -> usize {
        let zh = self.zh;
        let t = |cn: &'static str, en: &'static str| if zh { cn } else { en };
        let mut hidden = 0;
        let mut total = 0;
        let mut cards = vec![];
        let mut headers = 0;
        for g in groups {
            let n = g.entries.len();
            total += n;
            if !g.header() {
                cards.push(self.card(&g.entries[0]));
                continue;
            }
            headers += 1;
            let expanded = g.visible(&self.desk.open);
            let picked = g.selected(&self.desk.selected);
            if !expanded {
                hidden += picked
            }
            let mut info = if zh {
                format!("{n} 个入口 · {} 个独立开关", g.switches)
            } else {
                let entries = count_en(n, "entry", "entries");
                let switches = if smart {
                    count_en(g.switches, "independent switch", "independent switches")
                } else {
                    count_en(g.switches, "switch", "switches")
                };
                format!("{entries} · {switches}")
            };
            let (tag, extra) = if smart {
                (g.scopes.as_str(), "")
            } else {
                let disabled = g
                    .entries
                    .iter()
                    .filter(|m| !m.entry.status.is_enabled())
                    .count();
                let guarded = g.entries.iter().filter(|m| m.guarded).count();
                if disabled > 0 {
                    info += &if zh {
                        format!(" · 已禁用 {disabled}")
                    } else {
                        format!(" · {disabled} disabled")
                    }
                }
                if guarded > 0 {
                    info += &if zh {
                        format!(" · 守护 {guarded}")
                    } else {
                        format!(" · {guarded} guarded")
                    }
                }
                let extra = if matches!(g.key.as_str(), "windows" | "unknown" | "sendto") {
                    ""
                } else if g.watched {
                    t("取消关注", "Unwatch")
                } else {
                    t("关注", "Watch")
                };
                (label(&g.evidence, zh), extra)
            };
            if g.shared > 0 {
                info += &if zh {
                    format!(" · {} 个共用", g.shared)
                } else {
                    format!(" · {} shared", g.shared)
                }
            }
            if smart {
                let view = g.entries.iter().filter(|m| !m.selectable).count();
                if view > 0 {
                    info += &if zh {
                        format!(" · {view} 项只读")
                    } else {
                        format!(" · {view} read-only")
                    }
                }
                info.push_str("   |   ");
                info.push_str(tag);
            }
            let mut r = row(
                &g.key,
                g.title.as_str(),
                info,
                if smart { "" } else { tag },
                extra,
                false,
            );
            r.group = true;
            r.expanded = expanded;
            r.picked = picked as i32;
            rows.push(r);
            if expanded {
                self.card_rows(
                    rows,
                    &g.entries.iter().map(|m| self.card(m)).collect::<Vec<_>>(),
                    &g.key,
                )
            }
        }
        self.card_rows(rows, &cards, "");
        let mut meta = if !self.query.trim().is_empty() {
            empty(
                t("没有找到匹配的菜单", "No matching menus"),
                t(
                    "可搜索软件名、菜单文字或文件扩展名。",
                    "Try an app, caption or file extension.",
                ),
                "clear_query",
                t("清除搜索", "Clear search"),
            )
        } else if smart {
            empty(
                t("这个方案下没有建议", "No suggestions here"),
                t("换个方案查看其他可选项。", "Try another profile."),
                "",
                "",
            )
        } else {
            empty(
                t("尚未找到菜单", "No menus yet"),
                t("请在顶部重新扫描。", "Rescan from the top bar."),
                "",
                "",
            )
        };
        meta.optional = self.desk.selected.is_empty();
        meta.count = match (zh, smart) {
            (true, true) => format!("{headers} 个同名组 · {total} 项建议"),
            (false, true) => format!(
                "{} · {}",
                count_en(headers, "group", "groups"),
                count_en(total, "suggestion", "suggestions")
            ),
            (true, false) => format!("{headers} 组 · {total} 个入口"),
            (false, false) => format!(
                "{} · {}",
                count_en(headers, "group", "groups"),
                count_en(total, "entry", "entries")
            ),
        }
        .into();
        ui.set_desk_meta(meta);
        hidden
    }

    pub(super) fn show_software(&self, ui: &AppWindow) {
        let d = &self.desk;
        let zh = self.zh;
        let t = |cn: &'static str, en: &'static str| if zh { cn } else { en };
        let mut rows = vec![];
        let mut actions = vec![];
        let mut more = vec![];
        let mut summary = t(
            "点击软件展开菜单，勾选卡片后批量处理。按住 Shift 连选，关注仅提醒新增入口。",
            "Expand apps and select cards. Shift selects a range. Watch alerts you to new entries.",
        )
        .to_owned();
        ui.set_desk_heading(t("按软件管理", "By software").into());
        if d.mode == "searches" {
            summary = t(
                "选择保存的搜索词，或在顶部输入新关键词。",
                "Use a saved search or type a new query above.",
            )
            .into();
            actions.push(btn("searches", t("返回软件列表", "Back to apps"), false));
            if !d.history.searches.is_empty() {
                actions.push(btn("clear_search", t("清空记录", "Clear saved"), false));
            }
            ui.set_desk_meta(empty(
                t("还没有常用搜索", "No saved searches"),
                t(
                    "在顶部输入关键词，再点击「保存搜索」。",
                    "Type a query and choose Save search.",
                ),
                "",
                "",
            ));
            for s in &d.history.searches {
                rows.push(row(s, s.as_str(), "", t("使用", "Use"), "", false))
            }
        } else {
            let groups = groups::collect(&self.report, &self.guard.book, None, &self.query, zh);
            let hidden = self.grouped_rows(ui, &groups, false, &mut rows);
            let expanded = groups.iter().any(|g| g.visible(&d.open));
            let count = d.selected.len();
            if !groups.is_empty() {
                if expanded && groups.iter().any(|g| !g.visible(&d.open)) {
                    actions.push(btn("collapse", t("全部收起", "Collapse all"), false))
                }
                actions.push(if groups.iter().all(|g| g.visible(&d.open)) {
                    btn("collapse", t("全部收起", "Collapse all"), false)
                } else {
                    btn("expand", t("全部展开", "Expand all"), false)
                });
            }
            if expanded {
                actions.push(btn("select", t("全选已展开", "Select shown"), false));
                actions.push(btn("invert", t("反选已展开", "Invert shown"), false));
            }
            if count == 0 {
                if !self.query.trim().is_empty() {
                    actions.push(btn("remember", t("保存搜索", "Save search"), false));
                }
                actions.push(btn("searches", t("常用搜索", "Saved searches"), false));
            } else {
                summary = selection_text(count, hidden, zh);
                if hidden > 0 {
                    actions.push(btn("reveal", t("展开已选", "Show picked"), false))
                }
                actions.push(btn("clear", t("取消选择", "Clear selection"), false));
                if d.advanced {
                    more.push(btn("advanced", t("返回常用", "Main actions"), false));
                    for k in ["auto", "notify", "remove"] {
                        more.push(btn(k, label(k, zh), false))
                    }
                    if count == 1 {
                        more.push(btn("source", t("来源详情", "Source"), false));
                        more.push(btn("location", t("打开目录", "Folder"), false))
                    }
                } else {
                    for k in ["disable", "enable", "disable_auto"] {
                        more.push(btn(k, label(k, zh), false))
                    }
                    more.push(btn("advanced", t("更多操作", "More actions"), false))
                }
            }
            if self.query.trim().is_empty() {
                for id in self
                    .guard
                    .book
                    .watching
                    .keys()
                    .filter(|id| !groups.iter().any(|g| &g.key == *id))
                {
                    rows.push(row(
                        id,
                        t("已关注的软件", "Watched app"),
                        id.as_str(),
                        t("未扫描到", "Absent"),
                        t("取消关注", "Unwatch"),
                        true,
                    ))
                }
            }
        }
        self.show_rows(ui, rows);
        ui.set_desk_editing(false);
        ui.set_desk_summary(summary.into());
        ui.set_desk_actions(ModelRc::new(VecModel::from(actions)));
        ui.set_desk_more(ModelRc::new(VecModel::from(more)));
    }
}
