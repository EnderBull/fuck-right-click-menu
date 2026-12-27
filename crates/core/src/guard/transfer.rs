//! Human-approved rebinding. External data never supplies a command, path, or raw marker.
use super::*;
use crate::{
    governance::Index,
    management::{self as mg, revision},
    mutation::batch::Tickets,
    MutationOutcome,
};
use std::{collections::BTreeMap, sync::LazyLock};

#[derive(Serialize, Debug)]
pub struct Candidate {
    pub from: String,
    pub to: String,
    pub old_name: String,
    pub new_name: String,
    pub old_target: Option<String>,
    pub new_target: Option<String>,
    pub old_command: Option<String>,
    pub new_command: Option<String>,
    pub old_class: Option<String>,
    pub new_class: Option<String>,
    pub policy: Policy,
    pub enabled: bool,
    pub peers: Vec<String>,
    pub evidence: Vec<&'static str>,
}
pub fn candidates<R: RegistryStore>(
    reg: &R,
    b: &GuardBook,
    report: &ScanReport,
    only: Option<&str>,
) -> Result<Vec<Candidate>> {
    let index = Index::new(report);
    let mut out = vec![];
    for r in &b.rules {
        if index.ambiguous(&r.id) || r.until.is_some() || only.is_some_and(|x| x != r.id) {
            continue;
        }
        if let Some(live) = index.by_id.get(r.id.as_str()) {
            if r.verified(reg, live)? {
                continue;
            }
        }
        for e in &report.entries {
            if e.kind != r.kind {
                continue;
            }
            let mut evidence = vec![];
            if r.id == e.id {
                evidence.push("id")
            }
            if r.path.eq_ignore_ascii_case(&e.registry_path) {
                evidence.push("path")
            }
            if r.class.is_some() && r.class == e.clsid {
                evidence.push("class")
            }
            if r.target.is_some() && r.target == e.target_path {
                evidence.push("binary")
            }
            if !r.owner.is_empty()
                && !r
                    .owner
                    .eq_ignore_ascii_case(crate::scanner::WINDOWS_SYSTEM_SOURCE)
                && r.owner == owner(e)
            {
                evidence.push("owner")
            }
            if evidence.is_empty() {
                continue;
            }
            if r.raw.eq_ignore_ascii_case(&e.raw_name) {
                evidence.push("verb")
            }
            if crate::governance::caption(&r.name) == crate::governance::caption(&e.display_name) {
                evidence.push("caption")
            }
            if evidence.len() < 2
                || !(evidence.contains(&"id")
                    || evidence.contains(&"class")
                    || evidence.contains(&"verb")
                    || evidence.contains(&"caption"))
            {
                continue;
            }
            if !index.safe(e) || b.rules.iter().any(|x| x.id != r.id && x.covers(e)) {
                continue;
            }
            if out.len() >= 1024 {
                return Err(invalid(
                    "候选过多，请按规则查询 / Filter candidates by rule",
                ));
            }
            out.push(Candidate {
                from: r.id.clone(),
                to: e.id.clone(),
                old_name: r.name.clone(),
                new_name: e.display_name.clone(),
                old_target: r.target.clone(),
                new_target: e.target_path.clone(),
                old_command: r.command.clone(),
                new_command: e.command.clone(),
                old_class: r.class.clone(),
                new_class: e.clsid.clone(),
                policy: r.policy,
                enabled: e.status.is_enabled(),
                peers: index.peers(e).to_vec(),
                evidence,
            });
            if out.len() >= 512 {
                return Ok(out);
            }
        }
    }
    Ok(out)
}
#[derive(Serialize, Default)]
pub struct Counts {
    pub name: String,
    pub reblocked: u32,
    pub alerts: u32,
    pub failures: u32,
    pub last: u64,
}
pub fn stats(report: &ScanReport, b: &GuardBook, days: u64, time: u64) -> Vec<Counts> {
    let idx = Index::new(report);
    let mut totals = BTreeMap::<String, Counts>::new();
    for event in &b.events {
        if event.time > time
            || time - event.time > days.min(30) * 86400
            || !matches!(
                event.state.as_str(),
                "reblocked"
                    | "returned"
                    | "review"
                    | "failed"
                    | "new_app_menu"
                    | "new_related"
                    | "cooldown"
            )
        {
            continue;
        }
        let app = idx.by_id.get(event.id.as_str()).map(|e| mg::identify(e));
        let name = app
            .map(|a| a.name)
            .unwrap_or_else(|| "来源待确认 / Unconfirmed".into());
        let c = totals.entry(name.clone()).or_insert_with(|| Counts {
            name,
            ..Default::default()
        });
        c.last = c.last.max(event.time);
        match event.state.as_str() {
            "reblocked" => c.reblocked += 1,
            "failed" => c.failures += 1,
            _ => c.alerts += 1,
        }
    }
    let mut out: Vec<_> = totals.into_values().collect();
    out.sort_by_key(|x| std::cmp::Reverse((x.reblocked, x.last)));
    out
}

#[derive(Serialize, Clone, Debug)]
pub struct Line {
    pub id: String,
    pub name: String,
    pub policy: Policy,
    pub status: &'static str,
    pub peers: Vec<String>,
}
#[derive(Serialize, Debug)]
pub struct Review {
    pub lines: Vec<Line>,
    pub ready: usize,
    pub token: String,
    pub change: Option<Candidate>,
}
#[derive(Serialize, Clone, Debug)]
pub enum Intent {
    Move { from: String, to: String },
    Import(Archive),
}
struct Plan {
    view: Review,
    next: GuardBook,
    ids: Vec<String>,
}
fn plan<R: RegistryStore>(
    reg: &R,
    b: &GuardBook,
    report: &ScanReport,
    intent: &Intent,
) -> Result<Plan> {
    let idx = Index::new(report);
    let mut next = b.clone();
    let mut ids = BTreeSet::new();
    let mut lines = vec![];
    let mut change = None;
    let missing = || invalid("请重新核对规则与菜单 / Review rule and menu");
    match intent {
        Intent::Import(archive) => {
            validate(archive)?;
            for row in &archive.rules {
                let mut line = Line {
                    id: row.id.clone(),
                    name: row.name.clone(),
                    policy: row.policy,
                    status: "missing",
                    peers: vec![],
                };
                if let Some(e) = idx.by_id.get(row.id.as_str()) {
                    line.name = e.display_name.clone();
                    line.peers = idx.peers(e).to_vec();
                    line.status = if !idx.safe(e) {
                        "protected"
                    } else if e.status.is_enabled() {
                        "disable_first"
                    } else if let Some(existing) = next.rules.iter().find(|r| r.covers(e)) {
                        if existing.id == row.id
                            && existing.policy == row.policy
                            && existing.verified(reg, e)?
                            && signature(existing)? == row.signature
                        {
                            "duplicate"
                        } else {
                            "conflict"
                        }
                    } else {
                        let mut check = GuardBook::default();
                        set_in_book(reg, &mut check, report, &e.id, row.policy)?;
                        let r = check.rules.first().ok_or_else(missing)?;
                        if signature(r)? != row.signature {
                            "changed"
                        } else if r.marks.is_none() {
                            "external_block"
                        } else {
                            set_in_book(reg, &mut next, report, &e.id, row.policy)?;
                            ids.extend(line.peers.iter().cloned());
                            "ready"
                        }
                    };
                }
                lines.push(line);
            }
        }
        Intent::Move { from, to } => {
            let c = candidates(reg, b, report, Some(from))?
                .into_iter()
                .find(|x| x.to == *to)
                .ok_or_else(missing)?;
            let e = idx.by_id[to.as_str()];
            if c.enabled {
                return Err(invalid(
                    "请先核对并禁用目标 / Disable the verified replacement first",
                ));
            }
            let prev = next.rules.remove(
                next.rules
                    .iter()
                    .position(|r| r.id == *from)
                    .ok_or_else(missing)?,
            );
            set_in_book(reg, &mut next, report, to, prev.policy)?;
            let r = next
                .rules
                .iter_mut()
                .find(|r| r.id == *to)
                .ok_or_else(missing)?;
            if r.marks.is_none() {
                return Err(missing());
            }
            r.count = prev.count;
            r.last_attempt = prev.last_attempt;
            ids.extend(c.peers.iter().cloned());
            lines.push(Line {
                id: to.clone(),
                name: e.display_name.clone(),
                policy: c.policy,
                status: "ready",
                peers: c.peers.clone(),
            });
            change = Some(c);
        }
    }
    // Ignore wall clock values of events created during planning.
    let token = revision(&(
        "transfer-v1",
        intent,
        &report.entries,
        &b.rules,
        &next.rules,
        &lines,
    ))?;
    let ready = lines.iter().filter(|x| x.status == "ready").count();
    Ok(Plan {
        view: Review {
            lines,
            ready,
            token,
            change,
        },
        next,
        ids: ids.into_iter().collect(),
    })
}
static LOCAL: LazyLock<Tickets> = LazyLock::new(Default::default);
pub fn preview<R: RegistryStore>(
    reg: &R,
    b: &GuardBook,
    report: &ScanReport,
    intent: &Intent,
) -> Result<Review> {
    preview_in(reg, b, report, intent, &LOCAL)
}
pub(crate) fn preview_in<R: RegistryStore>(
    reg: &R,
    b: &GuardBook,
    report: &ScanReport,
    intent: &Intent,
    tickets: &Tickets,
) -> Result<Review> {
    let mut p = plan(reg, b, report, intent)?.view;
    p.token = if p.ready > 0 {
        tickets.issue(p.token)?
    } else {
        String::new()
    };
    Ok(p)
}
pub fn apply<R: RegistryStore, S: SnapshotStore>(
    reg: &mut R,
    s: &mut S,
    intent: &Intent,
    token: &str,
) -> Result<MutationOutcome> {
    apply_in(reg, s, intent, token, &LOCAL)
}
pub(crate) fn apply_in<R: RegistryStore, S: SnapshotStore>(
    reg: &mut R,
    s: &mut S,
    intent: &Intent,
    token: &str,
    tickets: &Tickets,
) -> Result<MutationOutcome> {
    s.check_pending(None)?;
    s.ensure_guard_writable()?;
    let report = reg.live_report();
    let p = plan(reg, &s.guard_book()?, &report, intent)?;
    if p.ids.is_empty() || !tickets.consume(token, &p.view.token)? {
        return Err(invalid("预览过期或已变化 / Preview expired or changed"));
    }
    MutationEngine::new(reg, s).save_transfer(&report, p.ids, p.next)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Archive {
    version: u8,
    rules: Vec<Portable>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Portable {
    id: String,
    name: String,
    policy: Policy,
    signature: String,
}
fn signature(r: &Rule) -> Result<String> {
    revision(&(
        &r.id, &r.path, &r.kind, &r.class, &r.backing, &r.raw, &r.owner, &r.command, &r.target,
    ))
}
fn validate(a: &Archive) -> Result<()> {
    let mut seen = BTreeSet::new();
    if a.version != 1
        || a.rules.is_empty()
        || a.rules.len() > 256
        || a.rules.iter().any(|r| {
            !seen.insert(&r.id)
                || r.id.is_empty()
                || r.id.len() > 1024
                || r.name.len() > 1024
                || r.signature.len() != if cfg!(windows) { 64 } else { 16 }
                || !r.signature.bytes().all(|x| x.is_ascii_hexdigit())
                || r.id.chars().chain(r.name.chars()).any(char::is_control)
        })
    {
        return Err(invalid("无效或重复规则 / Invalid or duplicate rules"));
    }
    Ok(())
}
pub fn export(b: &GuardBook, selected: &[String]) -> Result<Vec<u8>> {
    let rules = b
        .rules
        .iter()
        .filter(|r| selected.is_empty() || selected.contains(&r.id))
        .map(|r| {
            Ok(Portable {
                id: r.id.clone(),
                name: r.name.clone(),
                policy: r.policy,
                signature: signature(r)?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let a = Archive { version: 1, rules };
    validate(&a)?;
    if !selected.is_empty() && a.rules.len() != selected.len() {
        return Err(invalid("Rule selection changed"));
    }
    let bytes = serde_json::to_vec_pretty(&a).map_err(|_| invalid("Cannot serialize rules"))?;
    if bytes.len() > 1024 * 1024 {
        return Err(invalid("Rule file too large"));
    }
    Ok(bytes)
}
pub fn parse(bytes: &[u8]) -> Result<Intent> {
    if bytes.len() > 1024 * 1024 {
        return Err(invalid("Rule file too large"));
    }
    let a: Archive = serde_json::from_slice(bytes.strip_prefix(&[239, 187, 191]).unwrap_or(bytes))
        .map_err(|_| invalid("文件格式错误 / Invalid rule file"))?;
    validate(&a)?;
    Ok(Intent::Import(a))
}
