//! Domain rules are never mutation targets. Resolve against the live scan on every pass.
use crate::{
    MenuEntry, MenuKind, MutationEngine, MutationError, ProtectionLevel, RegistryStore, RevertOp,
    ScanReport, SnapshotStore,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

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
    pub class: Option<String>,
    kind: MenuKind,
    backing: Option<crate::RegistryHive>,
    path: String,
    raw: String,
    owner: String,
    target: Option<String>,
    command: Option<String>,
    pub related: Vec<String>,
    known: BTreeSet<String>,
}
fn class(e: &MenuEntry) -> Option<String> {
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
fn allowed(e: &MenuEntry) -> bool {
    e.protection != ProtectionLevel::SystemCritical
        && !e.is_dead_entry
        && match e.kind {
            MenuKind::ClassicShell => e.command.is_some() || e.clsid.is_some(),
            MenuKind::ClassicCom | MenuKind::Win11ModernCom => e.clsid.is_some(),
            _ => false,
        }
}
fn backing<R: RegistryStore>(reg: &R, e: &MenuEntry) -> Result<Option<crate::RegistryHive>> {
    if e.kind == MenuKind::ClassicShell {
        return crate::mutation::resolve_backing_key(reg, e).map(|(h, _)| Some(h));
    }
    Ok(None)
}
impl Rule {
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
}
impl GuardBook {
    fn log(&mut self, time: u64, id: String, state: &str, snapshot: Option<String>) {
        self.events.insert(
            0,
            Event {
                time,
                id,
                state: state.to_owned(),
                snapshot,
            },
        );
        self.events.truncate(100);
    }
}
pub fn remove<S: SnapshotStore>(s: &mut S, id: &str) -> Result<bool> {
    let mut b = s.guard_book()?;
    let n = b.rules.len();
    b.rules.retain(|r| r.id != id);
    if n == b.rules.len() {
        return Ok(false);
    }
    b.log(now(), id.into(), "removed", None);
    s.save_guards(&b)?;
    Ok(true)
}
pub(crate) fn disarm<S: SnapshotStore>(
    s: &mut S,
    ids: &[String],
    cls: Option<&str>,
    ops: &[RevertOp],
) -> Result<()> {
    let mut b = s.guard_book()?;
    let old = b.rules.len();
    b.rules.retain(|r|{
        !ids.contains(&r.id) && !r.class.as_deref().is_some_and(|c|cls==Some(c)||ops.iter().any(|op|{
            matches!(op,RevertOp::RestoreValue{path,name,..} if path.eq_ignore_ascii_case(crate::mutation::BLOCKED_EXTENSIONS_PATH)&&name.eq_ignore_ascii_case(c))
        }))
    });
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
    let e = report
        .entries
        .iter()
        .find(|e| e.id == id)
        .ok_or_else(|| invalid("找不到项目 / Entry missing"))?;
    if e.status.is_enabled() || !allowed(e) {
        return Err(invalid(
            "请先禁用有效的非关键菜单 / Disable a supported menu first",
        ));
    }
    let mut b = s.guard_book()?;
    let origin = backing(reg, e)?;
    if let Some(old) = b.rules.iter_mut().find(|r| r.id == id) {
        if !old.matches(e) || old.backing != origin {
            return Err(invalid("身份已变，请移除旧规则 / Remove stale rule first"));
        }
        old.policy = policy;
    } else {
        if b.rules.len() >= 256
            || class(e).is_some_and(|c| b.rules.iter().any(|r| r.class.as_ref() == Some(&c)))
        {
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
    s.save_guards(&b)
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
    let mut book = s.guard_book()?;
    let before = book.clone();
    let mut out = Check::default();
    let mut acted = BTreeSet::new();
    for i in 0..book.rules.len() {
        let rule = book.rules[i].clone();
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
            Some(e) if !rule.matches(e) => "review",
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
            Some(e) if !e.status.is_enabled() => "protected",
            Some(_) if rule.policy == Policy::Notify => "returned",
            Some(_)
                if rule
                    .last_attempt
                    .is_some_and(|t| time.saturating_sub(t) < COOLDOWN_SECONDS) =>
            {
                "cooldown"
            }
            Some(e) => {
                let key = class(e).unwrap_or_else(|| e.id.clone());
                if !acted.insert(key) {
                    continue;
                }
                book.rules[i].last_attempt = Some(time);
                // Persist the brake before even attempting a snapshot. A crashing or
                // unwritable guard store cannot generate a retry storm on restart.
                s.save_guards(&book)?;
                match MutationEngine::new(reg, s).disable_entry(e) {
                    Ok(done) => {
                        book.rules[i].count = rule.count.saturating_add(1);
                        out.disabled += 1;
                        out.snapshots.push(done.snapshot_id.clone());
                        snapshot = Some(done.snapshot_id);
                        "protected"
                    }
                    Err(err) => {
                        out.failures.push(err.to_string());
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
                if snapshot.is_some() {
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
