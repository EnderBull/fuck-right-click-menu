//! Display groups only. All preview and write requests still use individual scanner IDs.
use super::*;
use frcm_core::guard::GuardBook;

pub(super) struct Member<'a> {
    pub entry: &'a MenuEntry,
    pub scope: String,
    pub peers: usize,
    pub selectable: bool,
    pub guarded: bool,
    pub suggestion: Option<gov::Suggestion>,
}

pub(super) struct Group<'a> {
    pub key: String,
    pub title: String,
    pub entries: Vec<Member<'a>>,
    pub switches: usize,
    pub shared: usize,
    pub scopes: String,
    pub watched: bool,
    pub evidence: String,
}

impl Group<'_> {
    pub fn header(&self) -> bool {
        !self.evidence.is_empty() || self.entries.len() > 1
    }
    pub fn visible(&self, open: &BTreeSet<String>) -> bool {
        !self.header() || open.contains(&self.key)
    }
    pub fn selected(&self, selected: &BTreeSet<String>) -> usize {
        self.entries
            .iter()
            .filter(|m| selected.contains(&m.entry.id))
            .count()
    }
}

pub(super) fn context(e: &MenuEntry, zh: bool) -> String {
    let app = mg::identify(e);
    format!(
        "{} · {} · {}",
        name(&app, zh),
        scope(e, zh),
        kind_label(e.kind, e.is_dead_entry, zh)
    )
}

pub(super) fn scope(e: &MenuEntry, zh: bool) -> String {
    let fallback = scope_label(e.scope, zh);
    let Some(raw) = e
        .item_type_filter
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    else {
        return fallback.into();
    };
    raw.split(", ")
        .map(|s| {
            let base = s.strip_prefix("SystemFileAssociations\\").unwrap_or(s);
            match base {
                "*" => scope_label(frcm_core::MenuScope::AllFiles, zh),
                "AllFilesystemObjects" => {
                    if zh {
                        "文件和文件夹"
                    } else {
                        "Files & folders"
                    }
                }
                "Directory" => {
                    if zh {
                        "文件夹"
                    } else {
                        "Directories"
                    }
                }
                "Folder" => {
                    if zh {
                        "文件夹对象"
                    } else {
                        "Folder objects"
                    }
                }
                "Directory\\Background" | "DesktopBackground" | "Drive" => fallback,
                "image" if zh => "图片",
                "video" if zh => "视频",
                "audio" if zh => "音频",
                "text" if zh => "文本",
                // Keep the scanner's extension list, including its bounded summary.
                _ if !zh && base.ends_with('种') && base.contains(" 等 ") => {
                    return base.trim_end_matches('种').replace(" 等 ", " / ") + " types"
                }
                _ => base,
            }
            .to_string()
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

pub(super) fn name(app: &mg::App, zh: bool) -> &str {
    match app.id.as_str() {
        "unknown" => {
            if zh {
                "来源待确认"
            } else {
                "Unconfirmed"
            }
        }
        "sendto" => {
            if zh {
                "发送到"
            } else {
                "Send to"
            }
        }
        _ => &app.name,
    }
}

fn scope_summary(entries: &[Member<'_>], zh: bool) -> String {
    let scopes = entries
        .iter()
        .map(|m| m.scope.as_str())
        .collect::<BTreeSet<_>>();
    let mut text = scopes
        .iter()
        .take(3)
        .copied()
        .collect::<Vec<_>>()
        .join(if zh { "、" } else { ", " });
    if scopes.len() > 3 {
        text.push_str(&if zh {
            format!(" 等 {} 种范围", scopes.len())
        } else {
            format!(" + {} more", scopes.len() - 3)
        });
    }
    text
}

pub(super) fn collect<'a>(
    report: &'a ScanReport,
    book: &GuardBook,
    profile: Option<gov::Profile>,
    query: &str,
    zh: bool,
) -> Vec<Group<'a>> {
    let mut suggestions = profile.map(|p| {
        gov::suggestions(report, book, p)
            .into_iter()
            .map(|s| (s.id.clone(), s))
            .collect::<BTreeMap<_, _>>()
    });
    let mut counts = BTreeMap::new();
    let mut ids = BTreeSet::new();
    let mut ambiguous = BTreeSet::new();
    for e in &report.entries {
        *counts.entry(mg::switch(e)).or_insert(0usize) += 1;
        if !ids.insert(&e.id) {
            ambiguous.insert(&e.id);
        }
    }
    let mut groups = BTreeMap::new();
    for e in &report.entries {
        let suggestion = if let Some(map) = &mut suggestions {
            let Some(s) = map.remove(&e.id) else { continue };
            Some(s)
        } else {
            None
        };
        let app = mg::identify(e);
        let scope = scope(e, zh);
        if !query.trim().is_empty()
            && !gov::matches_query(
                &format!(
                    "{} {} {} {} {}",
                    gov::searchable(e),
                    app.id,
                    e.id,
                    scope,
                    name(&app, zh)
                ),
                query,
            )
        {
            continue;
        }
        let (key, title, evidence) = if let Some(s) = &suggestion {
            let key = gov::caption(&s.name);
            (
                if key.is_empty() {
                    format!("entry:{}", e.id)
                } else {
                    format!("caption:{key}")
                },
                s.name.clone(),
                String::new(),
            )
        } else {
            (app.id.clone(), name(&app, zh).to_owned(), app.evidence)
        };
        let selectable = !ambiguous.contains(&e.id)
            && suggestion
                .as_ref()
                .map_or_else(|| e.can_toggle(), |s| s.selectable);
        let group = groups.entry(key.clone()).or_insert_with(|| Group {
            watched: book.watching.contains_key(&key),
            key,
            title,
            evidence,
            entries: vec![],
            switches: 0,
            shared: 0,
            scopes: String::new(),
        });
        group.entries.push(Member {
            entry: e,
            scope,
            peers: counts[&mg::switch(e)],
            selectable,
            guarded: book.rules.iter().any(|r| r.covers(e)),
            suggestion,
        });
    }
    let mut groups: Vec<_> = groups.into_values().collect();
    for g in &mut groups {
        let switches = g
            .entries
            .iter()
            .filter(|m| m.selectable)
            .map(|m| mg::switch(m.entry))
            .collect::<BTreeSet<_>>();
        g.switches = switches.len();
        g.shared = switches.iter().filter(|k| counts[*k] > 1).count();
        if profile.is_some() {
            g.scopes = scope_summary(&g.entries, zh);
            g.entries.sort_by(|a, b| a.scope.cmp(&b.scope));
        }
    }
    groups.sort_by_cached_key(|g| {
        (
            if profile.is_some() {
                std::cmp::Reverse(g.entries.len())
            } else {
                std::cmp::Reverse(0)
            },
            g.title.to_lowercase(),
        )
    });
    groups
}

/// Selection changes only affect displayed cards. Collapsed selections remain explicit.
pub(super) fn choose(
    groups: &[Group<'_>],
    open: &BTreeSet<String>,
    selected: &mut BTreeSet<String>,
    anchor: &mut String,
    key: &str,
    id: &str,
) {
    let visible = groups
        .iter()
        .filter(|g| g.visible(open))
        .flat_map(|g| g.entries.iter())
        .filter(|m| m.selectable)
        .map(|m| m.entry.id.as_str())
        .collect::<Vec<_>>();
    match key {
        "select" | "invert" => {
            for id in visible {
                if key == "select" || !selected.remove(id) {
                    selected.insert(id.into());
                }
            }
            anchor.clear();
        }
        "range" | "row" => {
            let Some(end) = visible.iter().position(|&s| s == id) else {
                return;
            };
            if key == "range" {
                let start = visible.iter().position(|&s| s == anchor).unwrap_or(end);
                selected.extend(
                    visible[start.min(end)..=start.max(end)]
                        .iter()
                        .map(|s| s.to_string()),
                );
            } else if !selected.remove(id) {
                selected.insert(id.into());
            }
            *anchor = id.into();
        }
        _ => {}
    }
}
