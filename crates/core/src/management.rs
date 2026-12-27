//! Read-only projections. Software labels and aliases are never write authorities.
use crate::{guard::GuardBook, MenuEntry, MutationError, ProtectionLevel, ScanReport};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

type Result<T> = std::result::Result<T, MutationError>;
pub fn revision<T: Serialize>(value: &T) -> Result<String> {
    #[cfg(windows)]
    {
        Ok(crate::snapshot::digest(value)?
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect())
    }
    #[cfg(not(windows))]
    {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        serde_json::to_vec(value)
            .map_err(|e| MutationError::SnapshotFailed(e.to_string()))?
            .hash(&mut h);
        Ok(format!("{:016x}", h.finish()))
    }
}
pub fn switch(e: &MenuEntry) -> String {
    crate::guard::class(e)
        .or_else(|| e.reference_class.clone())
        .map(|c| format!("com:{}", c.to_ascii_lowercase()))
        .unwrap_or_else(|| e.id.clone())
}
pub fn peers<'a>(report: &'a ScanReport, e: &MenuEntry) -> Vec<&'a MenuEntry> {
    let key = switch(e);
    report.entries.iter().filter(|p| switch(p) == key).collect()
}
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct App {
    pub id: String,
    pub name: String,
    pub evidence: String,
    pub aliases: String,
}
pub(crate) const PRODUCTS: &[(&str, &str, &str)] = &[
    (
        "baidunetdisk",
        "百度网盘",
        "baidupan baiduwangpan bdwp 百度云",
    ),
    (
        "quark",
        "夸克网盘",
        "quarkcloudrive quarkclouddrive kuake kuakewangpan kkwp",
    ),
    ("thunder", "迅雷", "xunlei xl thunderbolt"),
    ("huorong", "火绒安全", "huorong hr hips"),
    ("vivo", "vivo 办公套件", "vivooffice vivowork"),
    ("powertoys", "PowerToys", "powerrename filelocksmith"),
    ("bandiview", "BandiView", "bandiview"),
    ("pixpin", "PixPin", "pixpin"),
    ("todesk", "ToDesk", "todesk"),
    ("sogou", "搜狗", "sogoupinyin sgpy"),
    ("7-zip", "7-Zip", "7zip"),
    ("qq", "QQ", "tencentqq"),
    ("wechat", "微信", "weixin wx"),
    ("onedrive", "OneDrive", "onedrive"),
    ("aliyundrive", "阿里云盘", "aliyunpan alipan alyp"),
    ("weiyun", "腾讯微云", "weiyunsync tencentweiyun txwy"),
    ("cloud189", "天翼云盘", "ecloud tyyp"),
    (
        "idm",
        "Internet Download Manager",
        "idman internetdownloadmanager",
    ),
    ("motrix", "Motrix", "motrix"),
    ("360safe", "360 安全卫士", "360sd 360tray"),
    ("qqpcmgr", "腾讯电脑管家", "qqpctray txdngj"),
    ("wps", "WPS Office", "wpsoffice wpscloudsvr"),
    ("office", "Microsoft Office", "winword excel powerpnt"),
    ("acrobat", "Adobe Acrobat", "acrord32 acrobatdc"),
    ("dingtalk", "钉钉", "dingding dingtalklauncher"),
    ("wecom", "企业微信", "wxwork qywx"),
    ("feishu", "飞书", "lark feishu"),
    ("pcmanager", "Huawei PC Manager", "huaweipcmanager"),
    ("xiaomiinterconnect", "小米互联", "xiaomishare xmhl"),
    ("winrar", "WinRAR", "rarreg"),
    ("bandizip", "Bandizip", "bandizip"),
    ("360zip", "360 压缩", "360zip"),
    ("snipaste", "Snipaste", "snipaste"),
    ("imageglass", "ImageGlass", "imageglass"),
    ("git", "Git", "git-bash git-gui"),
    ("vscode", "Visual Studio Code", "vscode code-insiders"),
    ("visualstudio", "Visual Studio", "devenv"),
    (
        "jetbrains",
        "JetBrains",
        "idea64 pycharm64 clion64 rider64 webstorm64",
    ),
    ("sunlogin", "向日葵", "sunloginclient orayremote xrik"),
];
pub fn identify(e: &MenuEntry) -> App {
    let make = |id: String, name: &str, evidence: &str, aliases: &str| App {
        id,
        name: name.into(),
        evidence: evidence.into(),
        aliases: aliases.into(),
    };
    if e.kind == crate::MenuKind::SendTo {
        return make("sendto".into(), "SendTo", "sendto", "发送到");
    }
    let package =
        e.package_full_name
            .as_deref()
            .map(|p| match (p.split_once('_'), p.rsplit_once('_')) {
                (Some((name, _)), Some((_, publisher))) => format!("{name}_{publisher}"),
                _ => p.into(),
            });
    let target = e
        .target_path
        .as_deref()
        .unwrap_or_default()
        .replace('/', "\\");
    let parts: Vec<_> = target.split('\\').filter(|s| !s.is_empty()).collect();
    let hint = package.as_deref().unwrap_or_default().to_lowercase();
    let mut candidate = None;
    for &(id, name, aliases) in PRODUCTS {
        let known = |s: &str| {
            s.eq_ignore_ascii_case(id)
                || aliases
                    .split_whitespace()
                    .any(|a| a.len() >= 4 && a.eq_ignore_ascii_case(s))
                || (id == "vscode" && s.eq_ignore_ascii_case("Microsoft VS Code"))
                || (id == "office" && s.eq_ignore_ascii_case("Microsoft Office"))
                || (id == "visualstudio" && s.eq_ignore_ascii_case("Microsoft Visual Studio"))
        };
        if parts.iter().any(|p| {
            known(p)
                || p.rsplit_once('.').is_some_and(|(s, ext)| {
                    matches!(ext.to_ascii_lowercase().as_str(), "exe" | "dll") && known(s)
                })
        }) || hint.split(['.', '_']).any(known)
        {
            if candidate.is_some() {
                // Conflicting hints must not pick a product by table order.
                return make(
                    "unknown".into(),
                    "来源冲突 / Conflicting hints",
                    "unknown",
                    "",
                );
            }
            candidate = Some(make(format!("product:{id}"), name, "product_hint", aliases));
        }
    }
    if let Some(app) = candidate {
        return app;
    }
    if let Some(p) = package {
        return make(
            format!("package:{}", p.to_lowercase()),
            &e.source_app,
            "package",
            "",
        );
    }
    if e.protection != ProtectionLevel::ThirdParty {
        return make("windows".into(), "Windows", "system", "系统");
    }
    if let Some(i) = parts.iter().position(|p| {
        matches!(
            p.to_ascii_lowercase().as_str(),
            "program files" | "program files (x86)" | "programs"
        )
    }) {
        if i + 2 < parts.len() {
            let product = parts[i + 1];
            if !matches!(
                product.to_ascii_lowercase().as_str(),
                "common files" | "microsoft" | "adobe" | "tencent" | "windowsapps"
            ) {
                return make(
                    format!("dir:{}", parts[..=i + 1].join("\\").to_lowercase()),
                    product,
                    "install_path",
                    "",
                );
            }
        }
    }
    if parts.len() > 1
        && !matches!(
            parts.last().unwrap().to_ascii_lowercase().as_str(),
            "rundll32.exe" | "cmd.exe" | "powershell.exe" | "explorer.exe" | "wscript.exe"
        )
    {
        return make(
            format!("file:{}", target.to_lowercase()),
            parts.last().unwrap(),
            "binary",
            "",
        );
    }
    make("unknown".into(), "来源待确认 / Unconfirmed", "unknown", "")
}

#[derive(Debug, Serialize)]
pub struct Group {
    #[serde(flatten)]
    pub app: App,
    pub entries: Vec<String>,
    pub disabled: usize,
    pub guarded: usize,
    pub switches: usize,
    pub shared: usize,
    pub watched: bool,
}
pub fn groups(report: &ScanReport, book: &GuardBook) -> Vec<Group> {
    let mut counts = BTreeMap::new();
    for e in &report.entries {
        *counts.entry(switch(e)).or_insert(0usize) += 1;
    }
    let mut map = BTreeMap::new();
    for e in &report.entries {
        let app = identify(e);
        let (group, seen) = map.entry(app.id.clone()).or_insert_with(|| {
            (
                Group {
                    app,
                    entries: vec![],
                    disabled: 0,
                    guarded: 0,
                    switches: 0,
                    shared: 0,
                    watched: false,
                },
                BTreeSet::new(),
            )
        });
        group.watched = book.watching.contains_key(&group.app.id);
        group.entries.push(e.id.clone());
        group.disabled += usize::from(!e.status.is_enabled());
        group.guarded += usize::from(book.rules.iter().any(|r| r.covers(e)));
        let key = switch(e);
        if e.can_toggle() && seen.insert(key.clone()) {
            group.switches += 1;
            group.shared += usize::from(counts[&key] > 1);
        }
    }
    let mut out: Vec<_> = map.into_values().map(|(g, _)| g).collect();
    out.sort_by_key(|g| g.app.name.to_lowercase());
    out
}

#[derive(Clone, Debug, Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct EntryState {
    pub name: String,
    pub app: String,
    pub enabled: bool,
    pub path: String,
    pub command: Option<String>,
    pub target: Option<String>,
    pub class: Option<String>,
    pub package: Option<String>,
    pub status: String,
}
pub type Baseline = BTreeMap<String, EntryState>;
pub fn capture(report: &ScanReport) -> Baseline {
    report
        .entries
        .iter()
        .map(|e| {
            (
                e.id.clone(),
                EntryState {
                    name: e.display_name.clone(),
                    app: identify(e).id,
                    enabled: e.status.is_enabled(),
                    path: e.registry_path.clone(),
                    command: e.command.clone(),
                    target: e.target_path.clone(),
                    class: e.clsid.clone(),
                    package: e.package_full_name.clone(),
                    status: e.status.as_str().into(),
                },
            )
        })
        .collect()
}
#[derive(Debug, Clone, Serialize)]
pub struct Change {
    pub id: String,
    pub kinds: Vec<&'static str>,
    pub before: Option<EntryState>,
    pub after: Option<EntryState>,
}
#[derive(Clone, Debug, Default, Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct History {
    pub baseline: Option<Baseline>,
    pub previous: Option<Baseline>,
    pub latest: Option<Baseline>,
    ignored: BTreeMap<String, Option<EntryState>>,
    pub notes: BTreeMap<String, String>,
    pub searches: Vec<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub pinned: BTreeSet<String>,
}
impl History {
    /// Show conservative archive candidates only. This view never deletes data.
    pub fn archive_candidate(&self, r: &crate::SnapshotRecord, b: &GuardBook, now: u64) -> bool {
        r.rolled_back
            && !r.guarded(b)
            && !self.pinned.contains(&r.id)
            && !self.notes.contains_key(&r.id)
            && r.origin.as_deref() == Some("manual")
            && now.saturating_sub(r.created_unix_secs) >= 30 * 86400
    }
    pub fn compare(&self, now: &Baseline, last: bool) -> Vec<Change> {
        let reference = if last {
            if self.latest.as_ref() == Some(now) {
                &self.previous
            } else {
                &self.latest
            }
        } else {
            &self.baseline
        };
        let Some(old) = reference else { return vec![] };
        let mut out = vec![];
        for id in old.keys().chain(now.keys()).collect::<BTreeSet<_>>() {
            let before = old.get(id);
            let after = now.get(id);
            if before == after
                || (!last && self.ignored.get(id).is_some_and(|v| v.as_ref() == after))
            {
                continue;
            }
            let mut kinds = vec![];
            match (before, after) {
                (None, Some(_)) => kinds.push("added"),
                (Some(_), None) => kinds.push("missing"),
                (Some(a), Some(b)) => {
                    if a.name != b.name {
                        kinds.push("renamed")
                    }
                    if a.path != b.path
                        || a.target != b.target
                        || a.package != b.package
                        || a.app != b.app
                    {
                        kinds.push("target")
                    }
                    if a.command != b.command {
                        kinds.push("command")
                    }
                    if a.class != b.class {
                        kinds.push("class")
                    }
                    if a.status != b.status {
                        kinds.push(match (a.enabled, b.enabled) {
                            (false, true) => "returned",
                            (true, false) => "disabled",
                            _ => "status",
                        })
                    }
                }
                _ => continue,
            }
            out.push(Change {
                id: id.clone(),
                kinds,
                before: before.cloned(),
                after: after.cloned(),
            })
        }
        out
    }
    pub fn observe(&mut self, now: Baseline) -> bool {
        if self.latest.as_ref() == Some(&now) {
            return false;
        }
        self.ignored
            .retain(|id, state| now.get(id) == state.as_ref());
        self.previous = self.latest.replace(now);
        true
    }
    pub fn confirm(&mut self, now: &Baseline) {
        self.baseline = Some(now.clone());
        self.ignored.clear();
    }
    pub fn ignore(&mut self, now: &Baseline, id: &str) {
        if self.compare(now, false).iter().any(|x| x.id == id) {
            self.ignored.insert(id.into(), now.get(id).cloned());
        }
    }
}
