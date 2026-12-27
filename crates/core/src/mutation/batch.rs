//! Accept only scanner identities. Neither the UI nor MCP supplies write paths.
use super::*;
use serde::{Deserialize, Serialize};
type Result<T> = std::result::Result<T, MutationError>;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Marks {
    legacy: Option<RegistryValue>,
    program: Option<RegistryValue>,
    blocked: Option<RegistryValue>,
}
impl Marks {
    pub(crate) fn read<R: RegistryStore>(reg: &R, e: &MenuEntry) -> Result<Option<Self>> {
        Self::decode(capture_flags(reg, e)?)
    }
    fn decode(ops: Vec<RevertOp>) -> Result<Option<Self>> {
        let mut m = Self::default();
        for op in ops {
            if let RevertOp::RestoreValue { name, previous, .. } = op {
                match name.as_str() {
                    "LegacyDisable" => m.legacy = previous,
                    "ProgrammaticAccessOnly" => m.program = previous,
                    _ => m.blocked = previous,
                }
            }
        }
        if m == Self::default() {
            return Ok(None);
        }
        if serde_json::to_vec(&m).map_err(|_| unsafe_target())?.len() > 8192 {
            return Err(unsafe_target());
        }
        Ok(Some(m))
    }
    pub(crate) fn recover<R: RegistryStore, S: SnapshotStore>(
        reg: &mut R,
        s: &mut S,
        e: &MenuEntry,
    ) -> Result<Option<Self>> {
        let flags = capture_flags(reg, e)?;
        for r in s.list()? {
            if r.rolled_back
                || r.pending()
                || r.identity.is_none()
                || r.entry_ids.as_slice() != std::slice::from_ref(&e.id)
            {
                continue;
            }
            let Some(expected) = r.expected.as_ref() else {
                continue;
            };
            if !expected.iter().all(|op| flags.iter().any(|f| matches!((f,op),
                (RevertOp::RestoreValue{hive:h,path:p,name:n,..},RevertOp::RestoreValue{hive,path,name,..}) if h==hive && p==path && n==name))) {continue}
            if MutationEngine::new(reg, s).verify_identity(&r).is_ok() {
                return Self::decode(expected.clone());
            }
            break;
        }
        Ok(None)
    }
    fn desired(&self, name: &str) -> Option<RegistryValue> {
        match name {
            "LegacyDisable" => self.legacy.clone(),
            "ProgrammaticAccessOnly" => self.program.clone(),
            _ => self.blocked.clone(),
        }
    }
}
fn capture_flags<R: RegistryStore>(reg: &R, e: &MenuEntry) -> Result<Vec<RevertOp>> {
    ensure_not_critical(e)?;
    let (hive, path, names) = match e.kind {
        MenuKind::ClassicShell => {
            let (h, p) = resolve_backing_key(reg, e)?;
            ensure_not_protected_root(&p)?;
            if !reg.checked_exists(h, &p)? {
                return Err(unsafe_target());
            }
            (
                h,
                p,
                vec![
                    "LegacyDisable".to_owned(),
                    "ProgrammaticAccessOnly".to_owned(),
                ],
            )
        }
        MenuKind::ClassicCom | MenuKind::Win11ModernCom => {
            let c = e
                .clsid
                .as_deref()
                .and_then(normalize_clsid)
                .ok_or_else(unsafe_target)?;
            (
                RegistryHive::Hkcu,
                BLOCKED_EXTENSIONS_PATH.to_owned(),
                vec![c],
            )
        }
        _ => return Err(unsafe_target()),
    };
    let key_existed_before = reg.checked_exists(hive, &path)?;
    names
        .into_iter()
        .map(|name| {
            Ok(RevertOp::RestoreValue {
                hive,
                path: path.clone(),
                previous: reg.checked_value(hive, &path, &name)?,
                name,
                key_existed_before,
            })
        })
        .collect()
}
#[derive(Clone, Serialize)]
pub(super) struct Edit {
    pub(super) before: RevertOp,
    pub(super) after: Option<RegistryValue>,
}
fn edits(flags: Vec<RevertOp>, enable: bool, marks: Option<&Marks>) -> Result<Vec<Edit>> {
    let mut out = vec![];
    for before in flags {
        let RevertOp::RestoreValue { name, previous, .. } = &before else {
            return Err(unsafe_target());
        };
        let after = if enable {
            None
        } else if let Some(m) = marks {
            m.desired(name)
        } else if name == "ProgrammaticAccessOnly" {
            None
        } else {
            Some(RegistryValue::Sz(String::new()))
        };
        if &after != previous {
            if previous.is_some() && !enable {
                return Err(unsafe_target());
            }
            out.push(Edit { before, after })
        }
    }
    if out.is_empty() {
        return Err(unsafe_target());
    }
    Ok(out)
}

impl<R: RegistryStore, S: SnapshotStore> MutationEngine<'_, R, S> {
    pub(crate) fn reblock(
        &mut self,
        e: &MenuEntry,
        marks: Option<&Marks>,
    ) -> Result<MutationOutcome> {
        if marks.is_none() {
            return Err(unsafe_target());
        }
        let changes = edits(capture_flags(self.reg, e)?, false, marks)?;
        self.write_flags(
            format!("守护重新禁用 / Guard restored · {}", e.display_name),
            vec![e.id.clone()],
            changes,
        )
    }
    fn write_flags(
        &mut self,
        action: String,
        ids: Vec<String>,
        changes: Vec<Edit>,
    ) -> Result<MutationOutcome> {
        let restart=changes.iter().any(|c|matches!(&c.before,RevertOp::RestoreValue{path,..} if path==BLOCKED_EXTENSIONS_PATH));
        let ops: Vec<_> = changes.iter().map(|c| c.before.clone()).collect();
        let affected_count = ids.len();
        let id = self.persist_snapshot(&action, &action, "Before", "After", ids, ops.clone())?;
        if self.capture(&ops)? != ops {
            return Err(unsafe_target());
        }
        self.transaction(&id, |engine| {
            for change in &changes {
                let RevertOp::RestoreValue {
                    hive, path, name, ..
                } = &change.before
                else {
                    return Err(unsafe_target());
                };
                if let Some(v) = &change.after {
                    engine.reg.set_value(*hive, path, name, v)?
                } else {
                    engine.reg.delete_value(*hive, path, name)?
                }
                if engine.reg.checked_value(*hive, path, name)? != change.after {
                    return Err(unsafe_target());
                }
            }
            engine.complete(MutationOutcome {
                action,
                snapshot_id: id.clone(),
                affected_count,
                requires_explorer_restart: restart,
            })
        })
    }
}

use crate::{
    guard::{self, GuardBook, Policy, Rule},
    management::{peers, revision, switch},
    ScanReport,
};
use std::collections::{BTreeMap as Map, BTreeSet as Set};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Disable,
    Enable,
    DisableAuto,
    Auto,
    Notify,
    Remove,
}
#[derive(Debug, Clone, Serialize)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub peers: Vec<String>,
    pub rule: Option<String>,
    pub reason: Option<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct Preview {
    pub action: Action,
    pub selected: Vec<String>,
    pub items: Vec<Item>,
    pub switches: usize,
    pub affected: usize,
    pub writes: usize,
    pub token: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Undo {
    id: String,
    before: Vec<Rule>,
    after: Vec<Rule>,
}
impl GuardBook {
    pub(super) fn record_undo(&mut self, id: String, old: &Self) {
        let delta = |a: &Self, b: &Self| {
            a.rules
                .iter()
                .filter(|r| !b.rules.contains(r))
                .cloned()
                .collect()
        };
        self.undo.insert(
            0,
            Undo {
                id,
                before: delta(old, self),
                after: delta(self, old),
            },
        );
        self.undo.truncate(12);
    }
    pub fn has_undo(&self, id: &str) -> bool {
        self.undo.iter().any(|u| u.id == id)
    }
    pub(super) fn revert_batch(&mut self, id: &str) -> Result<()> {
        let i = self
            .undo
            .iter()
            .position(|u| u.id == id)
            .ok_or_else(unsafe_target)?;
        let change = self.undo.remove(i);
        if !change
            .after
            .iter()
            .all(|a| self.rules.iter().any(|r| r.same_policy(a)))
        {
            return Err(unsafe_target());
        }
        let mut before = change.before;
        for r in &mut before {
            if let Some(current) = self.rules.iter().find(|a| a.id == r.id) {
                r.count = current.count;
                r.last_attempt = current.last_attempt;
                r.related.clone_from(&current.related);
                r.state.clone_from(&current.state);
            }
        }
        self.rules
            .retain(|r| !change.after.iter().any(|a| a.same_policy(r)));
        for r in before {
            let class = matches!(r.kind, MenuKind::ClassicCom | MenuKind::Win11ModernCom)
                .then_some(r.class.as_deref())
                .flatten();
            if self.rules.len() >= 256
                || self
                    .rules
                    .iter()
                    .any(|other| other.affected(std::slice::from_ref(&r.id), class, &[]))
            {
                return Err(unsafe_target());
            }
            self.rules.push(r)
        }
        self.log(guard::now(), id.into(), "batch_undo", Some(id.into()));
        Ok(())
    }
}
struct Plan {
    preview: Preview,
    changes: Vec<Edit>,
    book: Option<GuardBook>,
    ids: Vec<String>,
}

fn prepare<R: RegistryStore>(
    reg: &R,
    book: &GuardBook,
    report: &ScanReport,
    action: Action,
    ids: &[String],
) -> Result<Plan> {
    if ids.is_empty() || ids.len() > 1024 {
        return Err(unsafe_target());
    }
    let selected: Vec<_> = ids
        .iter()
        .cloned()
        .collect::<Set<_>>()
        .into_iter()
        .collect();
    let mut items = vec![];
    let mut touched = Set::new();
    let mut seen = Set::new();
    let mut raw = Map::new();
    let mut changes = vec![];
    let mut next = book.clone();
    for id in &selected {
        let mut candidates = report.entries.iter().filter(|e| &e.id == id);
        let e = candidates.next().ok_or_else(unsafe_target)?;
        if candidates.next().is_some() {
            return Err(unsafe_target());
        }
        if e.can_toggle() && !seen.insert(switch(e)) {
            continue;
        }
        let all = peers(report, e);
        let rule = book.rules.iter().find(|r| r.covers(e));
        let mut item = Item {
            id: e.id.clone(),
            name: e.display_name.clone(),
            peers: all.iter().map(|x| x.id.clone()).collect(),
            rule: rule.map(|r| r.id.clone()),
            reason: None,
        };
        let enabled = e.status.is_enabled();
        let skip = if all.iter().any(|p| {
            (!p.can_toggle() && p.reference_class.is_none())
                || p.is_dead_entry
                || p.status.is_enabled() != enabled
        }) || !guard::allowed(e)
        {
            Some("protected_or_unsupported")
        } else if action == Action::Enable && enabled
            || action == Action::Disable && !enabled
            || action == Action::Remove && rule.is_none()
        {
            Some("unchanged")
        } else if matches!(action, Action::Auto | Action::Notify) && enabled {
            Some("disable_first")
        } else if rule.is_some_and(|r| r.until.is_some()) {
            Some("temporary")
        } else if e.clsid.as_deref() == Some(crate::scanner::LIBRARY_CLSID) {
            Some("special")
        } else {
            None
        };
        if let Some(reason) = skip {
            item.reason = Some(reason.into());
            items.push(item);
            continue;
        }
        let anchor = if let Some(r) = rule {
            let anchor = all
                .iter()
                .find(|p| p.id == r.id)
                .ok_or_else(unsafe_target)?;
            if !r.verified(reg, anchor)? {
                return Err(unsafe_target());
            }
            *anchor
        } else {
            e
        };
        if action == Action::Enable && machine_block(reg, e)? {
            item.reason = Some("external_block".into());
            items.push(item);
            continue;
        }
        let flags = match capture_flags(reg, e) {
            Ok(flags) => flags,
            Err(MutationError::UnsupportedAction { .. }) => {
                item.reason = Some("protected_or_unsupported".into());
                items.push(item);
                continue;
            }
            Err(e) => return Err(e),
        };
        let marked = flags.iter().any(|f| {
            matches!(
                f,
                RevertOp::RestoreValue {
                    previous: Some(_),
                    ..
                }
            )
        });
        if !enabled && !marked {
            item.reason = Some("external_block".into());
            items.push(item);
            continue;
        }
        if enabled == marked {
            return Err(unsafe_target());
        }
        raw.insert(id, flags.clone());
        if enabled && matches!(action, Action::Disable | Action::DisableAuto)
            || action == Action::Enable
        {
            changes.extend(edits(flags, !enabled, rule.and_then(|r| r.marks.as_ref()))?);
        }
        match action {
            Action::Enable | Action::Remove => {
                if let Some(r) = rule {
                    next.rules.retain(|x| x.id != r.id);
                    next.log(guard::now(), r.id.clone(), "disarmed", None)
                }
            }
            Action::Auto | Action::Notify | Action::DisableAuto => {
                let policy = if action == Action::Notify {
                    Policy::Notify
                } else {
                    Policy::Auto
                };
                let mut projected = report.clone();
                if enabled {
                    projected
                        .entries
                        .iter_mut()
                        .find(|x| x.id == anchor.id)
                        .ok_or_else(unsafe_target)?
                        .status = if e.kind == MenuKind::ClassicShell {
                        crate::ItemStatus::DisabledByLegacyFlag
                    } else {
                        crate::ItemStatus::DisabledByBlockedClsid
                    };
                }
                guard::set_in_book(reg, &mut next, &projected, &anchor.id, policy)?;
                if enabled {
                    let r = next
                        .rules
                        .iter_mut()
                        .find(|r| r.id == anchor.id)
                        .ok_or_else(unsafe_target)?;
                    r.marks = rule.and_then(|r| r.marks.clone()).or_else(|| {
                        Some(if e.kind == MenuKind::ClassicShell {
                            Marks {
                                legacy: Some(RegistryValue::Sz(String::new())),
                                ..Default::default()
                            }
                        } else {
                            Marks {
                                blocked: Some(RegistryValue::Sz(String::new())),
                                ..Default::default()
                            }
                        })
                    });
                }
            }
            _ => (),
        }
        touched.extend(item.peers.iter().cloned());
        items.push(item)
    }
    let switches = items.iter().filter(|i| i.reason.is_none()).count();
    let token = revision(&(
        action,
        &selected,
        &report.entries,
        &book.rules,
        &raw,
        &items,
        &changes,
    ))?;
    Ok(Plan {
        preview: Preview {
            action,
            selected,
            items,
            switches,
            affected: touched.len(),
            writes: changes.len(),
            token,
        },
        changes,
        ids: touched.into_iter().collect(),
        book: (book.rules != next.rules).then_some(next),
    })
}

pub fn preview<R: RegistryStore>(
    reg: &R,
    book: &GuardBook,
    report: &ScanReport,
    action: Action,
    ids: &[String],
) -> Result<Preview> {
    preview_in(reg, book, report, action, ids, &LOCAL)
}

use std::{
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};
const TTL: Duration = Duration::from_secs(300);
static LOCAL: LazyLock<Tickets> = LazyLock::new(Tickets::default);
#[derive(Default)]
pub(crate) struct Tickets(Mutex<Map<String, (Instant, String)>>);
impl Tickets {
    pub(crate) fn issue(&self, digest: String) -> Result<String> {
        let mut bytes = [0u8; 32];
        #[cfg(windows)]
        {
            use windows_sys::Win32::Security::Cryptography::{
                BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            };
            // SAFETY: the output slice is live for exactly its supplied byte count.
            if unsafe {
                BCryptGenRandom(
                    std::ptr::null_mut(),
                    bytes.as_mut_ptr(),
                    bytes.len() as u32,
                    BCRYPT_USE_SYSTEM_PREFERRED_RNG,
                )
            } != 0
            {
                return Err(unsafe_target());
            }
        }
        #[cfg(not(windows))]
        {
            use std::io::Read;
            std::fs::File::open("/dev/urandom")
                .and_then(|mut f| f.read_exact(&mut bytes))
                .map_err(io_error)?;
        }
        let token = revision(&bytes)?;
        let mut tokens = self.0.lock().map_err(|_| unsafe_target())?;
        tokens.retain(|_, (t, _)| t.elapsed() < TTL);
        if tokens.len() >= 256 {
            if let Some(first) = tokens
                .iter()
                .min_by_key(|(_, v)| v.0)
                .map(|(k, _)| k.clone())
            {
                tokens.remove(&first);
            }
        }
        tokens.insert(token.clone(), (Instant::now(), digest));
        Ok(token)
    }
    pub(crate) fn consume(&self, token: &str, digest: &str) -> Result<bool> {
        let mut tokens = self.0.lock().map_err(|_| unsafe_target())?;
        if tokens
            .get(token)
            .is_some_and(|(start, d)| start.elapsed() < TTL && d == digest)
        {
            tokens.remove(token);
            return Ok(true);
        }
        Ok(false)
    }
}
#[test]
fn tokens_are_session_scoped_single_use_and_expire() {
    let s = Tickets::default();
    let a = s.issue("x".into()).unwrap();
    let b = s.issue("x".into()).unwrap();
    assert_ne!(a, b);
    assert!(!Tickets::default().consume(&a, "x").unwrap());
    assert!(s.consume(&a, "x").unwrap());
    assert!(!s.consume(&a, "x").unwrap());
    s.0.lock().unwrap().get_mut(&b).unwrap().0 -= TTL;
    assert!(!s.consume(&b, "x").unwrap());
}
pub(crate) fn preview_in<R: RegistryStore>(
    reg: &R,
    book: &GuardBook,
    report: &ScanReport,
    action: Action,
    ids: &[String],
    tickets: &Tickets,
) -> Result<Preview> {
    let mut p = prepare(reg, book, report, action, ids)?.preview;
    p.token = tickets.issue(p.token)?;
    Ok(p)
}
impl<R: RegistryStore, S: SnapshotStore> MutationEngine<'_, R, S> {
    /// Call with a new scan from inside the shared writer lock.
    pub fn apply_batch(
        self,
        report: &ScanReport,
        action: Action,
        ids: &[String],
        token: &str,
    ) -> Result<MutationOutcome> {
        self.apply_in(report, action, ids, token, &LOCAL)
    }
    pub(crate) fn apply_in(
        mut self,
        report: &ScanReport,
        action: Action,
        ids: &[String],
        token: &str,
        tickets: &Tickets,
    ) -> Result<MutationOutcome> {
        let current = self.snapshots.guard_book()?;
        let plan = prepare(self.reg, &current, report, action, ids)?;
        if !tickets.consume(token, &plan.preview.token)?
            || plan.ids.is_empty()
            || plan.book.is_none() && plan.changes.is_empty()
        {
            return Err(MutationError::UnsupportedAction {
                reason: "预览已变化或没有可执行改动 / Preview changed or empty".into(),
            });
        }
        if plan.book.is_some() {
            self.snapshots.ensure_guard_writable()?;
        }
        self.origin = Some(if plan.book.is_some() {
            "batch_rules"
        } else {
            "batch"
        });
        self.run_batch(
            format!("批量 / Batch · {action:?} × {}", plan.preview.switches),
            report,
            plan.ids,
            plan.changes,
            plan.book,
        )
    }
}
