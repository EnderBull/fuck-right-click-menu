//! Domain rules are never mutation targets. Resolve against the live scan on every pass.
use crate::{
    MenuEntry, MenuKind, MutationEngine, MutationError, ProtectionLevel, RegistryStore, RevertOp,
    ScanReport, SnapshotStore,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub mod transfer;
type Result<T> = std::result::Result<T, MutationError>;
fn invalid(reason: &str) -> MutationError {
    MutationError::UnsupportedAction {
        reason: reason.into(),
    }
}
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Notify,
    Auto,
}

pub(crate) const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub(crate) const RUN_NAME: &str = "FuckRightClickMenu.Guard";
pub const COOLDOWN_SECONDS: u64 = 300;
/// Explicit, visible UAC request. No service, saved credentials or privileged task.
pub fn login_command() -> Result<String> {
    #[cfg(windows)]
    {
        let mut buf = [0u16; 260];
        // SAFETY: capacity is in UTF-16 code units.
        let n = unsafe {
            windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(
                buf.as_mut_ptr(),
                buf.len() as u32,
            )
        } as usize;
        if n == 0 || n >= buf.len() {
            return Err(invalid("System directory unavailable"));
        }
        let system = String::from_utf16(&buf[..n]).map_err(|_| invalid("Invalid system path"))?;
        let exe = std::env::current_exe().map_err(|_| invalid("Missing exe"))?;
        login_for(
            &system,
            exe.to_str().ok_or_else(|| invalid("Invalid exe path"))?,
        )
    }
    #[cfg(not(windows))]
    Err(invalid("Windows required"))
}
#[cfg(any(test, windows))]
fn login_for(system: &str, exe: &str) -> Result<String> {
    for p in [system, exe] {
        if p.as_bytes().get(1..3) != Some(b":\\")
            || !p.as_bytes()[0].is_ascii_alphabetic()
            || p.chars().any(|c| {
                c.is_control()
                    || matches!(
                        c,
                        '"' | '\'' | '%' | '‘' | '’' | '‚' | '‛' | '“' | '”' | '„' | '\u{60}' | '$'
                    )
            })
        {
            return Err(invalid("登录启动路径不安全 / Unsupported login path"));
        }
    }
    let cmd = format!(
        r#""{system}\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -Command "Start-Process '{exe}' '--guard-login' -Verb RunAs""#
    );
    if cmd.encode_utf16().count() > 260 {
        return Err(invalid("启动命令过长 / Login command too long"));
    }
    Ok(cmd)
}
#[test]
fn login_uses_literal_bounded_paths() {
    let system = r"C:\Windows\System32";
    let cmd = login_for(system, r"C:\Folder [1] & Test\应用.exe").unwrap();
    assert!(
        cmd.contains(r"Start-Process 'C:\Folder [1] & Test\应用.exe' '--guard-login' -Verb RunAs")
    );
    for p in [
        r"C:\It's a demo.exe",
        r"C:\test’;.exe",
        r"C:\%TEMP%\app.exe",
        r"\\host\share\app.exe",
        r"C:\$(x).exe",
    ] {
        assert!(login_for(system, p).is_err());
    }
    assert!(login_for(system, &format!(r"C:\{}\x.exe", "a".repeat(200))).is_err());
}

pub fn login_enabled<R: RegistryStore>(reg: &R) -> Result<bool> {
    match reg.checked_value(crate::RegistryHive::Hkcu, RUN, RUN_NAME)? {
        None => Ok(false),
        Some(crate::RegistryValue::Sz(value)) if value == login_command()? => Ok(true),
        _ => Err(invalid(
            "登录项属于其他程序路径 / Existing login item uses another path",
        )),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub id: String,
    pub name: String,
    pub policy: Policy,
    pub count: u64,
    pub state: String,
    pub last_attempt: Option<u64>,
    /// Zero means until this writer session ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<u64>,
    pub class: Option<String>,
    pub(crate) kind: MenuKind,
    backing: Option<crate::RegistryHive>,
    path: String,
    raw: String,
    owner: String,
    target: Option<String>,
    command: Option<String>,
    pub related: Vec<String>,
    known: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) marks: Option<crate::mutation::batch::Marks>,
}
pub(crate) fn class(e: &MenuEntry) -> Option<String> {
    match e.kind {
        MenuKind::ClassicCom | MenuKind::Win11ModernCom => e.clsid.clone(),
        _ => None,
    }
}
fn owner(e: &MenuEntry) -> String {
    // Package family (name + publisher), independent of version and architecture.
    if let Some(pkg) = &e.package_full_name {
        if let Some((name, rest)) = pkg.split_once('_') {
            if let Some((_, publisher)) = rest.rsplit_once('_') {
                return format!("{name}_{publisher}").to_ascii_lowercase();
            }
        }
        return pkg.to_ascii_lowercase();
    }
    e.source_app.trim().to_ascii_lowercase()
}
pub(crate) fn allowed(e: &MenuEntry) -> bool {
    e.protection != ProtectionLevel::SystemCritical
        && !e.is_dead_entry
        && match e.kind {
            MenuKind::ClassicShell => e.command.is_some() || e.clsid.is_some(),
            MenuKind::ClassicCom | MenuKind::Win11ModernCom => e.clsid.is_some(),
            _ => false,
        }
}
pub(crate) fn backing<R: RegistryStore>(
    reg: &R,
    e: &MenuEntry,
) -> Result<Option<crate::RegistryHive>> {
    if e.kind == MenuKind::ClassicShell {
        return crate::mutation::resolve_backing_key(reg, e).map(|(h, _)| Some(h));
    }
    Ok(None)
}
impl Rule {
    pub(crate) fn same_policy(&self, other: &Self) -> bool {
        self.id == other.id
            && self.policy == other.policy
            && self.until == other.until
            && self.kind == other.kind
            && self.class == other.class
            && self.backing == other.backing
            && self.path == other.path
            && self.raw == other.raw
            && self.owner == other.owner
            && self.target == other.target
            && self.command == other.command
            && self.marks == other.marks
    }
    pub fn affected(&self, ids: &[String], cls: Option<&str>, ops: &[RevertOp]) -> bool {
        ids.contains(&self.id) || (matches!(self.kind, MenuKind::ClassicCom|MenuKind::Win11ModernCom) &&
          self.class.as_deref().is_some_and(|c|cls.is_some_and(|x|x.eq_ignore_ascii_case(c)) || ops.iter().any(|op|
          matches!(op,RevertOp::RestoreValue{path,name,..} if path.eq_ignore_ascii_case(crate::mutation::BLOCKED_EXTENSIONS_PATH)&&name.eq_ignore_ascii_case(c)))))
    }
    pub fn covers(&self, e: &MenuEntry) -> bool {
        self.affected(
            std::slice::from_ref(&e.id),
            class(e).as_deref().or(e.reference_class.as_deref()),
            &[],
        )
    }
    pub(crate) fn verified<R: RegistryStore>(&self, reg: &R, e: &MenuEntry) -> Result<bool> {
        Ok(self.matches(e) && self.backing == backing(reg, e)?)
    }
    fn related_to(&self, e: &MenuEntry) -> bool {
        self.path.eq_ignore_ascii_case(&e.registry_path)
            || (self.kind == e.kind && self.raw.eq_ignore_ascii_case(&e.raw_name))
            || (!self.owner.is_empty()
                && self.owner != crate::scanner::WINDOWS_SYSTEM_SOURCE.to_ascii_lowercase()
                && self.owner == owner(e))
    }
    fn matches(&self, e: &MenuEntry) -> bool {
        if !allowed(e)
            || self.kind != e.kind
            || self.id != e.id
            || self.class != e.clsid
            || !self.raw.eq_ignore_ascii_case(&e.raw_name)
            || self.owner != owner(e)
        {
            return false;
        }
        if self.kind == MenuKind::Win11ModernCom {
            return e.package_full_name.is_some();
        }
        if !self.path.eq_ignore_ascii_case(&e.registry_path) || self.command != e.command {
            return false;
        }
        match (&self.target, &e.target_path) {
            (Some(a), Some(b)) if self.kind == MenuKind::ClassicCom => {
                // Only tolerate a versioned directory between the same product root and DLL.
                fn stable(p: &str) -> String {
                    p.split('\\')
                        .filter(|part| {
                            let v = part.trim_start_matches(['v', 'V']);
                            !(v.contains('.')
                                && v.split('.').all(|s| {
                                    !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())
                                }))
                        })
                        .collect::<Vec<_>>()
                        .join("\\")
                        .to_ascii_lowercase()
                }
                stable(a) == stable(b)
            }
            _ => self.target == e.target_path,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub time: u64,
    pub id: String,
    pub state: String,
    pub snapshot: Option<String>,
}
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuardBook {
    pub rules: Vec<Rule>,
    pub events: Vec<Event>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub watching: std::collections::BTreeMap<String, BTreeSet<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) undo: Vec<crate::mutation::batch::Undo>,
}
impl GuardBook {
    pub(crate) fn log(&mut self, time: u64, id: String, state: &str, snapshot: Option<String>) {
        self.events.insert(
            0,
            Event {
                time,
                id,
                state: state.to_owned(),
                snapshot,
            },
        );
        self.events.truncate(1000);
    }
}
pub fn remove<S: SnapshotStore>(s: &mut S, id: &str) -> Result<bool> {
    s.check_pending(None)?;
    let mut b = s.guard_book()?;
    if b.rules.iter().any(|r| r.id == id && r.until.is_some()) {
        return Err(invalid(
            "请明确选择收回放行或保持启用 / Choose whether to restore or keep enabled",
        ));
    }
    let n = b.rules.len();
    b.rules.retain(|r| r.id != id);
    if n == b.rules.len() {
        return Ok(false);
    }
    b.log(now(), id.into(), "removed", None);
    s.save_guards(&b)?;
    Ok(true)
}
/// Removing a temporary pass has two distinct outcomes. Never infer one from a missing argument.
pub fn remove_pass<R: RegistryStore, S: SnapshotStore>(
    reg: &mut R,
    s: &mut S,
    report: &ScanReport,
    id: &str,
    restore: bool,
) -> Result<bool> {
    s.check_pending(None)?;
    s.ensure_guard_writable()?;
    let mut b = s.guard_book()?;
    let rule = b
        .rules
        .iter()
        .find(|r| r.id == id && r.until.is_some())
        .ok_or_else(|| invalid("Pass missing"))?;
    let entry = report
        .entries
        .iter()
        .find(|e| e.id == id)
        .ok_or_else(|| invalid("Menu missing"))?;
    if !rule.verified(reg, entry)?
        || crate::management::peers(report, entry).iter().any(|p| {
            p.protection == ProtectionLevel::SystemCritical
                || (!p.can_toggle() && p.reference_class.is_none())
        })
    {
        return Err(invalid("请核对共享菜单 / Check shared menu"));
    }
    let mut snap = None;
    if restore && entry.status.is_enabled() {
        snap = Some(
            MutationEngine::new(reg, s)
                .with_origin("guard")
                .reblock(entry, rule.marks.as_ref())?
                .snapshot_id,
        );
    } else if !restore && !entry.status.is_enabled() {
        return Err(invalid("菜单已变化 / Menu changed"));
    }
    let changed = snap.is_some();
    b.rules.retain(|r| r.id != id);
    b.log(now(), id.into(), "removed", snap);
    s.save_guards(&b)?;
    Ok(changed)
}
pub(crate) fn disarm<S: SnapshotStore>(
    s: &mut S,
    ids: &[String],
    cls: Option<&str>,
    ops: &[RevertOp],
) -> Result<()> {
    let mut b = s.guard_book()?;
    let old = b.rules.len();
    b.rules.retain(|r| !r.affected(ids, cls, ops));
    if old != b.rules.len() {
        b.log(
            now(),
            ids.first().cloned().unwrap_or_default(),
            "disarmed",
            None,
        );
        s.save_guards(&b)?;
    }
    Ok(())
}

/// Arm after ordinary disable. No implicit writes on rule creation.
pub fn set<R: RegistryStore, S: SnapshotStore>(
    reg: &R,
    s: &mut S,
    report: &ScanReport,
    id: &str,
    policy: Policy,
) -> Result<()> {
    s.check_pending(None)?;
    let mut b = s.guard_book()?;
    set_in_book(reg, &mut b, report, id, policy)?;
    s.save_guards(&b)
}
pub(crate) fn set_in_book<R: RegistryStore>(
    reg: &R,
    b: &mut GuardBook,
    report: &ScanReport,
    id: &str,
    policy: Policy,
) -> Result<()> {
    let e = report
        .entries
        .iter()
        .find(|e| e.id == id)
        .ok_or_else(|| invalid("找不到项目 / Entry missing"))?;
    if e.status.is_enabled()
        || !allowed(e)
        || crate::management::peers(report, e)
            .iter()
            .any(|p| p.protection == ProtectionLevel::SystemCritical)
    {
        return Err(invalid(
            "请先禁用有效的非关键菜单 / Disable a supported menu first",
        ));
    }
    let origin = backing(reg, e)?;
    let marks = crate::mutation::batch::Marks::read(reg, e)?;
    if let Some(old) = b.rules.iter_mut().find(|r| r.id == id) {
        if !old.matches(e) || old.backing != origin || old.until.is_some() {
            return Err(invalid("身份已变，请移除旧规则 / Remove stale rule first"));
        }
        old.policy = policy;
        old.marks = marks;
    } else {
        if b.rules.len() >= 256 || b.rules.iter().any(|r| r.covers(e)) {
            return Err(invalid(
                "规则已满或该扩展已受保护 / Limit or shared extension already covered",
            ));
        }
        let mut rule = Rule {
            id: id.into(),
            name: e.display_name.clone(),
            policy,
            count: 0,
            state: "protected".into(),
            last_attempt: None,
            until: None,
            backing: origin,
            class: e.clsid.clone(),
            kind: e.kind,
            path: e.registry_path.clone(),
            raw: e.raw_name.clone(),
            owner: owner(e),
            target: e.target_path.clone(),
            command: e.command.clone(),
            related: vec![],
            known: BTreeSet::new(),
            marks,
        };
        rule.known = report
            .entries
            .iter()
            .filter(|x| rule.related_to(x))
            .map(|x| x.id.clone())
            .collect();
        b.rules.push(rule);
    }
    b.log(now(), id.into(), "armed", None);
    Ok(())
}

#[derive(Default, Debug, Serialize)]
pub struct Check {
    pub disabled: usize,
    pub alerts: usize,
    pub failures: Vec<String>,
    pub snapshots: Vec<String>,
    pub updated: bool,
}

/// Caller holds the same writer lease as a manual toggle. Clock is injected for tests.
pub fn check<R: RegistryStore, S: SnapshotStore>(
    reg: &mut R,
    s: &mut S,
    report: &ScanReport,
    time: u64,
) -> Result<Check> {
    run(reg, s, report, time, Run::Normal)
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Run {
    Normal,
    Startup,
    Closing,
}
pub fn run<R: RegistryStore, S: SnapshotStore>(
    reg: &mut R,
    s: &mut S,
    report: &ScanReport,
    time: u64,
    run: Run,
) -> Result<Check> {
    let mut book = s.guard_book()?;
    s.check_pending(None)?;
    let before = book.clone();
    let mut out = Check::default();
    if !book.watching.is_empty() && run != Run::Closing {
        for group in crate::management::groups(report, &book) {
            if let Some(known) = book.watching.get_mut(&group.app.id) {
                let added: Vec<_> = group
                    .entries
                    .into_iter()
                    .filter(|id| known.insert(id.clone()))
                    .collect();
                out.alerts += added.len();
                for id in added {
                    book.log(time, id, "new_app_menu", None)
                }
            }
        }
    }
    let mut acted = BTreeSet::new();
    for i in 0..book.rules.len() {
        let mut rule = book.rules[i].clone();
        if run == Run::Closing && rule.until != Some(0) {
            continue;
        }
        let expired = rule.until.is_some_and(|end| {
            if end == 0 {
                run != Run::Normal
            } else {
                time >= end
            }
        });
        if expired {
            book.rules[i].until = None;
        }
        let mut related: Vec<_> = report
            .entries
            .iter()
            .filter(|e| e.id != rule.id && !rule.known.contains(&e.id) && rule.related_to(e))
            .map(|e| e.id.clone())
            .take(24)
            .collect();
        related.sort();
        if rule.related != related {
            if !related.is_empty() {
                out.alerts += 1;
                book.log(time, rule.id.clone(), "new_related", None);
            }
            book.rules[i].related = related;
        }
        let mut snapshot = None;
        let state = match report.entries.iter().find(|e| e.id == rule.id) {
            None => "missing",
            Some(e)
                if !rule.matches(e)
                    || report.entries.iter().filter(|x| x.id == e.id).count() != 1 =>
            {
                "review"
            }
            Some(e)
                if match backing(reg, e) {
                    Ok(current) => current != rule.backing,
                    Err(err) => {
                        out.failures.push(err.to_string());
                        true
                    }
                } =>
            {
                "review"
            }
            Some(_) if rule.until.is_some() && !expired => "allowed",
            Some(e) if !e.status.is_enabled() => {
                if rule.marks.is_none() {
                    match crate::mutation::batch::Marks::read(reg, e) {
                        Ok(m) => book.rules[i].marks = m,
                        Err(err) => out.failures.push(err.to_string()),
                    }
                }
                "protected"
            }
            Some(_) if rule.policy == Policy::Notify => "returned",
            Some(_)
                if !expired
                    && rule
                        .last_attempt
                        .is_some_and(|t| time.saturating_sub(t) < COOLDOWN_SECONDS) =>
            {
                "cooldown"
            }
            Some(e) => {
                if rule.marks.is_none() {
                    rule.marks = crate::mutation::batch::Marks::recover(reg, s, e)?;
                    book.rules[i].marks.clone_from(&rule.marks);
                }
                if rule.marks.is_none()
                    || crate::management::peers(report, e)
                        .iter()
                        .any(|p| !p.can_toggle() && p.reference_class.is_none())
                {
                    book.rules[i].state = "review".into();
                    if rule.state != "review" {
                        out.alerts += 1;
                        book.log(time, rule.id, "review", None);
                    }
                    continue;
                }
                let key = class(e).unwrap_or_else(|| e.id.clone());
                if !acted.insert(key) {
                    continue;
                }
                book.rules[i].last_attempt = Some(time);
                // Persist the brake before even attempting a snapshot. A crashing or
                // unwritable guard store cannot generate a retry storm on restart.
                s.save_guards(&book)?;
                match MutationEngine::new(reg, s)
                    .with_origin("guard")
                    .reblock(e, rule.marks.as_ref())
                {
                    Ok(done) => {
                        if !expired {
                            book.rules[i].count = rule.count.saturating_add(1);
                        }
                        out.disabled += 1;
                        out.snapshots.push(done.snapshot_id.clone());
                        snapshot = Some(done.snapshot_id);
                        "protected"
                    }
                    Err(err) => {
                        out.failures.push(err.to_string());
                        if expired && run == Run::Closing {
                            book.rules[i].until = Some(0);
                        }
                        "failed"
                    }
                }
            }
        };
        if state != rule.state || snapshot.is_some() {
            if state != "protected" {
                out.alerts += 1
            }
            book.rules[i].state = state.into();
            book.log(
                time,
                rule.id,
                if expired && snapshot.is_some() {
                    "expired"
                } else if snapshot.is_some() {
                    "reblocked"
                } else {
                    state
                },
                snapshot,
            );
        }
    }
    if book != before {
        s.save_guards(&book)?;
        out.updated = true;
    }
    Ok(out)
}

pub fn watch_app<S: SnapshotStore>(
    s: &mut S,
    report: &ScanReport,
    id: &str,
    on: bool,
) -> Result<()> {
    s.check_pending(None)?;
    let mut b = s.guard_book()?;
    if on {
        if matches!(id, "unknown" | "windows" | "sendto") || b.watching.len() >= 128 {
            return Err(invalid("请选择可识别的软件 / Choose a known app"));
        }
        let group = crate::management::groups(report, &b)
            .into_iter()
            .find(|g| g.app.id == id)
            .ok_or_else(|| invalid("App missing"))?;
        b.watching
            .insert(id.into(), group.entries.into_iter().collect());
    } else {
        b.watching.remove(id);
    }
    b.log(
        now(),
        id.into(),
        if on { "watch_app" } else { "unwatch_app" },
        None,
    );
    s.save_guards(&b)
}

/// Persist the deadline first. A crash after enable must not silently remove protection.
pub fn allow<R: RegistryStore, S: SnapshotStore>(
    reg: &mut R,
    s: &mut S,
    report: &ScanReport,
    id: &str,
    minutes: u64,
    time: u64,
) -> Result<String> {
    if !matches!(minutes, 0 | 5 | 30 | 60) {
        return Err(invalid("Invalid duration"));
    }
    s.check_pending(None)?;
    let old = s.guard_book()?;
    let mut b = old.clone();
    let bad = || invalid("请检查自动保护规则与共享开关 / Verify auto rule and shared switch");
    let rule = b.rules.iter_mut().find(|r| r.id == id).ok_or_else(bad)?;
    let entry = report.entries.iter().find(|e| e.id == id).ok_or_else(bad)?;
    if rule.policy != Policy::Auto
        || rule.until.is_some()
        || !rule.verified(reg, entry)?
        || entry.clsid.as_deref() == Some(crate::scanner::LIBRARY_CLSID)
        || crate::mutation::machine_block(reg, entry)?
        || crate::management::peers(report, entry)
            .iter()
            .any(|e| (!e.can_toggle() && e.reference_class.is_none()) || e.status.is_enabled())
    {
        return Err(bad());
    }
    rule.marks = Some(crate::mutation::batch::Marks::read(reg, entry)?.ok_or_else(bad)?);
    rule.until = Some(if minutes == 0 {
        0
    } else {
        time.saturating_add(minutes * 60)
    });
    rule.state = "allowed".into();
    b.log(time, id.into(), "allowed", None);
    s.save_guards(&b)?;
    match MutationEngine::new(reg, s)
        .with_origin("pass")
        .enable_without_guard(entry)
    {
        Ok(out) => {
            b.events[0].snapshot = Some(out.snapshot_id.clone());
            s.save_guards(&b)?;
            Ok(out.snapshot_id)
        }
        Err(e) => {
            s.save_guards(&old)?;
            Err(e)
        }
    }
}
impl GuardBook {
    pub fn delay(&self, time: u64) -> Option<u64> {
        self.rules
            .iter()
            .filter_map(|r| {
                if let Some(until) = r.until {
                    return (until != 0).then_some(until.saturating_sub(time));
                }
                if r.policy == Policy::Auto && matches!(r.state.as_str(), "cooldown" | "failed") {
                    return r
                        .last_attempt
                        .map(|last| COOLDOWN_SECONDS.saturating_sub(time.saturating_sub(last)));
                }
                None
            })
            .min()
    }
    pub fn stats(&self, time: u64, days: u64) -> serde_json::Value {
        let start = time.saturating_sub(days.saturating_mul(86400));
        let mut counts = std::collections::BTreeMap::new();
        let mut top = std::collections::BTreeMap::new();
        for ev in self
            .events
            .iter()
            .filter(|e| e.time >= start && e.time <= time)
        {
            *counts.entry(ev.state.clone()).or_insert(0u32) += 1;
            if ev.state == "reblocked" {
                *top.entry(ev.id.clone()).or_insert(0u32) += 1;
            }
        }
        let mut top: Vec<_> = top.into_iter().collect();
        top.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        top.truncate(10);
        serde_json::json!({"days":days,"counts":counts,"top":top,"stored":self.events.len(),"limited":self.events.len()>=1000})
    }
}
