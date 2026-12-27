//! Offline hints for human review. No registry mutations are derived from a label.
use crate::{management as mg, MenuEntry};
use serde::Serialize;

#[derive(Serialize, Clone, Debug)]
pub struct Hint {
    pub category: &'static str,
    pub zh: &'static str,
    pub en: &'static str,
    pub sensitive: bool,
}
pub fn hint(id: &str) -> Hint {
    let (category, zh, en, sensitive) = match id.strip_prefix("product:").unwrap_or("") {
        "baidunetdisk" | "quark" | "aliyundrive" | "weiyun" | "cloud189" | "onedrive" => (
            "cloud",
            "网盘上传或同步，先核对离线文件操作",
            "Cloud integration. Check offline file actions first.",
            true,
        ),
        "thunder" | "idm" | "motrix" => (
            "download",
            "下载或转存，按需保留",
            "Download or transfer. Keep if used.",
            false,
        ),
        "huorong" | "360safe" | "qqpcmgr" => (
            "security",
            "安全工具，请核对扫描、解锁和粉碎是否共享",
            "Security tool. Check shared scan, unlock and shred actions.",
            true,
        ),
        "wps" | "office" | "acrobat" => (
            "office",
            "文档编辑或转换，按需保留",
            "Document editing or conversion.",
            false,
        ),
        "qq" | "wechat" | "dingtalk" | "wecom" | "feishu" => (
            "chat",
            "发送给联系人或协作",
            "Sharing and collaboration.",
            false,
        ),
        "vivo" | "pcmanager" | "xiaomiinterconnect" => {
            ("device", "跨设备分享", "Device sharing.", false)
        }
        "7-zip" | "winrar" | "bandizip" | "360zip" => (
            "archive",
            "压缩或解压，建议保留常用工具",
            "Archive actions. Keep a preferred tool.",
            false,
        ),
        "bandiview" | "pixpin" | "snipaste" | "imageglass" => (
            "image",
            "图片查看或编辑",
            "Image viewing or editing.",
            false,
        ),
        "git" | "vscode" | "visualstudio" | "jetbrains" => (
            "developer",
            "开发工具，按需保留",
            "Developer tool. Keep if used.",
            false,
        ),
        "powertoys" | "todesk" | "sunlogin" | "sogou" => (
            "utility",
            "工具扩展，注意共享入口",
            "Utility. Check shared controls.",
            false,
        ),
        _ => (
            "other",
            "请核对实际命令和来源",
            "Check the command and source.",
            true,
        ),
    };
    Hint {
        category,
        zh,
        en,
        sensitive,
    }
}
pub fn searchable(e: &MenuEntry) -> String {
    let app = mg::identify(e);
    format!(
        "{} {} {} {} {} {} {} {}",
        e.display_name,
        e.raw_name,
        e.source_app,
        e.registry_path,
        e.target_path.as_deref().unwrap_or(""),
        app.name,
        app.aliases,
        hint(&app.id).category
    )
    .to_lowercase()
}
pub fn matches_query(haystack: &str, query: &str) -> bool {
    let haystack = haystack.to_lowercase();
    query.split_whitespace().all(|q| match q.strip_prefix('-') {
        Some(t) if !t.is_empty() => !haystack.contains(&t.to_lowercase()),
        _ => haystack.contains(&q.to_lowercase()),
    })
}
#[cfg(test)]
#[test]
fn catalog_is_unique_and_searchable() {
    let mut known = std::collections::BTreeSet::new();
    for (key, _, _) in mg::PRODUCTS {
        assert!(known.insert(key));
        assert_ne!(hint(&format!("product:{key}")).category, "other");
    }
    assert!(matches_query("网盘 BDWP upload", "bdwp 网盘 -分享"));
    assert!(!matches_query("网盘 BDWP upload", "bdwp -Upload"));
}

use crate::{
    guard::GuardBook, localized_names::known_localized_title, ProtectionLevel, ScanReport,
};
use std::collections::{BTreeMap, BTreeSet};

/// Drop menu accelerators and keyboard shortcuts, without guessing a write target.
pub fn caption(raw: &str) -> String {
    let s = raw
        .split('\t')
        .next()
        .unwrap_or("")
        .trim()
        .trim_end_matches(['…', '.', ' ', '▶', '›', '>']);
    let mut s = crate::scanner::clean_menu_label(s)
        .replace('（', "(")
        .replace('）', ")");
    if let Some((base, end)) = s.rsplit_once('(') {
        if end.len() == 2 && end.as_bytes()[0].is_ascii_alphanumeric() && end.ends_with(')') {
            s = base.trim_end().to_owned();
        }
    }
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
pub struct Index<'a> {
    pub by_id: BTreeMap<&'a str, &'a MenuEntry>,
    names: BTreeMap<String, BTreeSet<String>>,
    shared: BTreeMap<String, Vec<String>>,
    duplicates: BTreeSet<String>,
}
#[derive(Serialize, Debug)]
pub struct Match {
    pub label: String,
    pub status: &'static str,
    pub ids: Vec<String>,
}
impl<'a> Index<'a> {
    pub fn new(report: &'a ScanReport) -> Self {
        let mut index = Self {
            by_id: BTreeMap::new(),
            names: BTreeMap::new(),
            shared: BTreeMap::new(),
            duplicates: BTreeSet::new(),
        };
        for e in &report.entries {
            if index.by_id.insert(&e.id, e).is_some() {
                index.duplicates.insert(e.id.clone());
            }
            for s in [
                Some(e.display_name.as_str()),
                known_localized_title(e, true),
                known_localized_title(e, false),
            ]
            .into_iter()
            .flatten()
            {
                let key = caption(s);
                if !key.is_empty() {
                    index.names.entry(key).or_default().insert(e.id.clone());
                }
            }
            index
                .shared
                .entry(mg::switch(e))
                .or_default()
                .push(e.id.clone());
        }
        index
    }
    pub fn peers(&self, e: &MenuEntry) -> &[String] {
        self.shared.get(&mg::switch(e)).map_or(&[], Vec::as_slice)
    }
    pub(crate) fn ambiguous(&self, id: &str) -> bool {
        self.duplicates.contains(id)
    }
    pub fn safe(&self, e: &MenuEntry) -> bool {
        e.can_toggle()
            && e.clsid.as_deref() != Some(crate::scanner::LIBRARY_CLSID)
            && crate::guard::allowed(e)
            && e.protection == ProtectionLevel::ThirdParty
            && !self.peers(e).is_empty()
            && self.peers(e).iter().all(|id| {
                !self.duplicates.contains(id)
                    && self.by_id.get(id.as_str()).is_some_and(|p| {
                        p.protection == ProtectionLevel::ThirdParty
                            && p.status.is_enabled() == e.status.is_enabled()
                            && !p.is_dead_entry
                            && (p.can_toggle() || p.reference_class.is_some())
                    })
            })
    }
    pub fn resolve(&self, label: &str) -> Match {
        let key = caption(label);
        let mut ids = self.names.get(&key).cloned().unwrap_or_default();
        let exact = !ids.is_empty();
        if !exact && key.chars().count() >= 2 {
            for (k, v) in &self.names {
                if k.contains(&key) {
                    ids.extend(v.iter().cloned());
                }
            }
        }
        let status = if ids.is_empty() {
            "unmatched"
        } else if ids.len() > 1 || ids.iter().any(|x| self.duplicates.contains(x)) {
            "ambiguous"
        } else if !exact {
            "partial"
        } else {
            let e = self.by_id[ids.first().unwrap().as_str()];
            if !self.safe(e) {
                "protected_or_read_only"
            } else if self.peers(e).len() > 1 {
                "shared"
            } else {
                "exact"
            }
        };
        Match {
            label: label.into(),
            status,
            ids: ids.into_iter().collect(),
        }
    }
    pub fn duplicates(&self, e: &MenuEntry) -> usize {
        self.names
            .get(&caption(&e.display_name))
            .map_or(0, BTreeSet::len)
    }
    pub fn explain(
        &self,
        e: &MenuEntry,
        book: &GuardBook,
        classic: Option<&Observation>,
        cache: Option<&Observation>,
    ) -> serde_json::Value {
        let hit = |s: &Observation| {
            s.labels
                .iter()
                .any(|x| self.names.get(x).is_some_and(|ids| ids.contains(&e.id)))
        };
        let seen = classic.filter(|s| !s.cache).map(hit);
        let cached = cache.filter(|s| s.cache).map(hit);
        let enabled = e.status.is_enabled();
        let n = self.duplicates(e);
        let rule = book.rules.iter().find(|r| r.covers(e));
        let reason = if n > 1 {
            "duplicate"
        } else if enabled && rule.is_some_and(|r| r.until.is_some()) {
            "pass"
        } else if enabled && rule.is_some() {
            "guard_enabled"
        } else if enabled {
            "enabled"
        } else if seen == Some(true) {
            "visible_check"
        } else if cached == Some(true) {
            "cache"
        } else if seen == Some(false) {
            "absent_sample"
        } else {
            "disabled"
        };
        let app = mg::identify(e);
        serde_json::json!({"id":e.id,"reason":reason,"configured":e.status.as_str(),"app":app,"hint":hint(&app.id),"related":self.peers(e),"same_caption":n,"guard_rule":rule.map(|r|&r.id),"classic_match":seen,"cache_match":cached,"modern_visibility":"unknown","conclusive":false,"classic_at":classic.map(|s|s.time),"cache_at":cache.map(|s|s.time)})
    }
}
#[derive(Clone, Debug)]
pub struct Observation {
    pub time: u64,
    pub cache: bool,
    pub labels: BTreeSet<String>,
}
impl Observation {
    pub fn capture(cache: bool, raw: &[String]) -> Self {
        Self {
            time: crate::guard::now(),
            cache,
            labels: raw
                .iter()
                .map(|x| caption(x))
                .filter(|x| !x.is_empty())
                .collect(),
        }
    }
}
pub fn explanation(reason: &str, zh: bool) -> &'static str {
    let (cn, en) = match reason {
        "duplicate" => ("同名入口，请核对位置", "Same caption. Check scope."),
        "pass" => ("临时放行", "Temporary pass"),
        "guard_enabled" => ("已启用，请复核守护状态", "Enabled. Review guard."),
        "enabled" => ("配置启用", "Enabled"),
        "visible_check" => ("仍有同名项，请核对共享开关", "Still observed. Check peers."),
        "cache" => ("疑似缓存残留，请重开菜单", "Cache hint. Reopen menu."),
        "absent_sample" => ("本次经典采样未发现", "Absent in this sample"),
        _ => ("配置禁用，显示未确认", "Disabled. Visibility unknown."),
    };
    if zh {
        cn
    } else {
        en
    }
}

#[derive(Clone, Copy, Debug, Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    Light,
    Daily,
    Developer,
    Minimal,
}
#[derive(Serialize, Debug)]
pub struct Suggestion {
    pub id: String,
    pub name: String,
    pub app: String,
    pub hint: Hint,
    pub reason: &'static str,
    pub peers: Vec<String>,
    pub selectable: bool,
    pub selected: bool,
}
pub fn suggestions(report: &ScanReport, b: &GuardBook, p: Profile) -> Vec<Suggestion> {
    let idx = Index::new(report);
    report
        .entries
        .iter()
        .filter(|e| e.status.is_enabled() && e.protection == ProtectionLevel::ThirdParty)
        .filter_map(|e| {
            let app = mg::identify(e);
            let hint = hint(&app.id);
            if p == Profile::Developer
                && (hint.category == "developer" || e.raw_name.to_lowercase().contains("terminal"))
            {
                return None;
            }
            let reason = if e.is_dead_entry {
                "dead"
            } else if idx.duplicates(e) > 1 {
                "duplicate"
            } else if p == Profile::Minimal {
                "third_party"
            } else if p != Profile::Light
                && matches!(
                    hint.category,
                    "cloud" | "device" | "download" | "chat" | "office" | "image"
                )
            {
                "optional"
            } else {
                return None;
            };
            let selectable = idx.safe(e) && !b.rules.iter().any(|r| r.covers(e));
            Some(Suggestion {
                id: e.id.clone(),
                name: e.display_name.clone(),
                app: app.name,
                hint,
                reason,
                peers: idx.peers(e).to_vec(),
                selectable,
                selected: false,
            })
        })
        .collect()
}
