//! Write-ahead state for reversible batches. No registry path is supplied by a client.
//! Expected values are planned, never learned from the registry after a race.
use super::*;
use crate::{
    guard::GuardBook,
    management::{revision, switch},
};
use serde::{Deserialize, Serialize};

type Result<T> = std::result::Result<T, MutationError>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
enum Stage {
    Applying(usize),
    Committed,
    Undoing,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Journal {
    stage: Stage,
    original_rules: String,
    applied_rules: String,
}
impl Journal {
    pub fn pending(&self) -> bool {
        self.stage != Stage::Committed
    }
}

fn fingerprint<R: RegistryStore>(reg: &R, report: &ScanReport, ids: &[String]) -> Result<String> {
    let mut keys = BTreeSet::new();
    for id in ids {
        let mut candidates = report.entries.iter().filter(|e| e.id == *id);
        let e = candidates.next().ok_or_else(unsafe_target)?;
        if candidates.next().is_some() {
            return Err(unsafe_target());
        }
        keys.insert(switch(e));
    }
    if keys.is_empty() {
        return Err(unsafe_target());
    }
    let mut rows = std::collections::BTreeMap::new();
    for e in &report.entries {
        if !keys.contains(&switch(e)) {
            continue;
        }
        // A corroborated alias participates in the fingerprint but is never a write target.
        if e.protection == ProtectionLevel::SystemCritical || e.reference_class.is_none() {
            ensure_not_critical(e)?;
        }
        let backing = crate::guard::backing(reg, e)?;
        let row = (
            e.kind,
            &e.raw_name,
            &e.registry_path,
            backing,
            &e.command,
            &e.clsid,
            &e.reference_class,
            &e.target_path,
            &e.package_full_name,
            &e.item_type_filter,
            &e.source_app,
            e.protection,
            e.is_dead_entry,
            machine_block(reg, e)?,
        );
        if rows.insert(&e.id, row).is_some() {
            return Err(unsafe_target());
        }
    }
    revision(&rows)
}
fn policy(book: &GuardBook, r: &SnapshotRecord) -> Result<String> {
    let mut list: Vec<_> = book
        .rules
        .iter()
        .filter(|x| x.affected(&r.entry_ids, None, &r.operations))
        .map(|x| (&x.id, x.policy, &x.class, x.until))
        .collect();
    list.sort_by_key(|x| x.0);
    revision(&list)
}
fn switch_op(op: &RevertOp) -> bool {
    matches!(op,RevertOp::RestoreValue{path,name,..} if path.eq_ignore_ascii_case(BLOCKED_EXTENSIONS_PATH)||matches!(name.as_str(),"LegacyDisable"|"ProgrammaticAccessOnly"))
}
// Presets can also contain templates and SendTo IDs which don't exist yet.
fn target_digest<R: RegistryStore>(reg: &R, r: &SnapshotRecord) -> Result<String> {
    let report = reg.live_report();
    if matches!(r.origin.as_deref(), Some("batch" | "batch_rules")) {
        return fingerprint(reg, &report, &r.entry_ids);
    }
    let mut ids = BTreeSet::new();
    for op in r.operations.iter().filter(|op| switch_op(op)) {
        let RevertOp::RestoreValue {
            hive, path, name, ..
        } = op
        else {
            return Err(unsafe_target());
        };
        let entry = report
            .entries
            .iter()
            .find(|e| {
                r.entry_ids.contains(&e.id)
                    && if path.eq_ignore_ascii_case(BLOCKED_EXTENSIONS_PATH) {
                        crate::guard::class(e).is_some_and(|c| c.eq_ignore_ascii_case(name))
                    } else {
                        e.kind == MenuKind::ClassicShell
                            && resolve_backing_key(reg, e)
                                .is_ok_and(|(h, p)| h == *hive && p.eq_ignore_ascii_case(path))
                    }
            })
            .ok_or_else(unsafe_target)?;
        ids.insert(entry.id.clone());
    }
    fingerprint(reg, &report, &ids.into_iter().collect::<Vec<_>>())
}
fn same(a: &RevertOp, b: &RevertOp) -> bool {
    a == b
        || matches!((a,b),(RevertOp::RestoreValue{hive:h,path:p,name:n,previous:None,..},RevertOp::RestoreValue{hive:k,path:q,name:m,previous:None,..}) if h==k && p==q && n==m && p.eq_ignore_ascii_case(BLOCKED_EXTENSIONS_PATH))
}
fn conflict() -> MutationError {
    MutationError::RegistryError("目标或规则发生变化，请核对快照 / Target or rule changed".into())
}

impl<R: RegistryStore, S: SnapshotStore> MutationEngine<'_, R, S> {
    pub(super) fn bind_identity(&self, r: &mut SnapshotRecord) -> Result<()> {
        if matches!(r.origin.as_deref(), Some("batch" | "batch_rules"))
            || (!r.entry_ids.is_empty()
                && r.operations.iter().any(switch_op)
                && !self.reg.merged_fallback())
        {
            r.identity = Some(target_digest(self.reg, r)?);
        }
        Ok(())
    }
    pub(super) fn verify_identity(&self, r: &SnapshotRecord) -> Result<()> {
        if let Some(saved) = &r.identity {
            if *saved != target_digest(self.reg, r)? {
                return Err(conflict());
            }
        } else if r.batch.is_some()
            || (!self.reg.merged_fallback() && r.operations.iter().any(switch_op))
        {
            return Err(MutationError::UnsupportedAction {
                reason: "旧快照缺少身份依据，仅供核对 / Snapshot lacks identity evidence".into(),
            });
        }
        Ok(())
    }

    fn read_flag(&self, op: &RevertOp) -> Result<RevertOp> {
        self.capture(std::slice::from_ref(op))?
            .pop()
            .ok_or_else(unsafe_target)
    }
    fn put(&mut self, op: &RevertOp) -> Result<()> {
        let RevertOp::RestoreValue {
            hive,
            path,
            name,
            previous,
            ..
        } = op
        else {
            return Err(unsafe_target());
        };
        match previous {
            Some(v) => self.reg.set_value(*hive, path, name, v),
            None => self.reg.delete_value(*hive, path, name),
        }
    }
    // Every inverse write is conditional. A third party's new value is a conflict.
    fn compensate_steps(&mut self, steps: &[(RevertOp, RevertOp)]) -> Vec<String> {
        let mut failures = Vec::new();
        for (before, after) in steps.iter().rev() {
            let result = (|| {
                let current = self.read_flag(after)?;
                if same(&current, before) {
                    return Ok(());
                }
                if !same(&current, after) {
                    return Err(conflict());
                }
                self.put(before)?;
                if !same(&self.read_flag(before)?, before) {
                    return Err(conflict());
                }
                Ok(())
            })();
            if let Err(e) = result {
                if let RevertOp::RestoreValue { path, name, .. } = before {
                    failures.push(format!("{path} [{name}] {e}"))
                }
            }
        }
        failures
    }
    fn step(
        &mut self,
        from: &RevertOp,
        to: &RevertOp,
        done: &mut Vec<(RevertOp, RevertOp)>,
    ) -> Result<()> {
        if !same(&self.read_flag(from)?, from) {
            return Err(conflict());
        }
        self.put(to)?;
        done.push((from.clone(), to.clone()));
        if !same(&self.read_flag(to)?, to) {
            return Err(conflict());
        }
        Ok(())
    }
    fn finish_failure(
        &mut self,
        r: &SnapshotRecord,
        done: &[(RevertOp, RevertOp)],
        err: MutationError,
        apply: bool,
    ) -> MutationError {
        // Do not re-enable a replacement command while repairing a failed write.
        let mut failures = if done.is_empty() {
            vec![]
        } else if let Err(e) = self.verify_identity(r) {
            vec![e.to_string()]
        } else {
            self.compensate_steps(done)
        };
        if apply && failures.is_empty() {
            if let Err(e) = self.snapshots.mark_rolled_back(&r.id) {
                failures.push(e.to_string())
            }
        }
        let status = if apply && failures.is_empty() {
            "已补偿 / Reverted"
        } else {
            "请在历史中继续恢复 / Resume from history"
        };
        MutationError::RegistryError(format!("{err} · {status} {} {}", r.id, failures.join(", ")))
    }

    pub(super) fn run_batch(
        &mut self,
        action: String,
        report: &ScanReport,
        ids: Vec<String>,
        changes: Vec<batch::Edit>,
        book: Option<GuardBook>,
    ) -> Result<MutationOutcome> {
        self.snapshots.check_pending(None)?;
        let identity = fingerprint(self.reg, report, &ids)?;
        let ops: Vec<_> = changes.iter().map(|e| e.before.clone()).collect();
        let mut expected = ops.clone();
        let mut restart = false;
        for (op, edit) in expected.iter_mut().zip(changes) {
            let RevertOp::RestoreValue {
                previous,
                key_existed_before,
                path,
                ..
            } = op
            else {
                return Err(unsafe_target());
            };
            restart |= path.eq_ignore_ascii_case(BLOCKED_EXTENSIONS_PATH);
            *previous = edit.after;
            *key_existed_before = true;
        }
        let count = ids.len();
        let old = self.snapshots.guard_book()?;
        let id = self.persist_snapshot(&action, &action, "Before", "After", ids, ops)?;
        let mut r = self.snapshots.load(&id)?;
        if r.identity.as_ref() != Some(&identity) || self.capture(&r.operations)? != r.operations {
            return Err(conflict());
        }
        r.batch = Some(Journal {
            stage: Stage::Applying(0),
            original_rules: policy(&old, &r)?,
            applied_rules: policy(book.as_ref().unwrap_or(&old), &r)?,
        });
        r.expected = Some(expected.clone());
        self.snapshots.track_pending(&id)?;
        self.snapshots.update(r.clone())?;
        let mut done = vec![];
        let applied = (|| {
            for (i, next) in expected.iter().enumerate() {
                r.batch.as_mut().ok_or_else(unsafe_target)?.stage = Stage::Applying(i + 1);
                self.snapshots.update(r.clone())?;
                self.step(&r.operations[i], next, &mut done)?;
            }
            self.verify_identity(&r)?;
            if self.capture(&expected)? != expected || self.snapshots.guard_book()? != old {
                return Err(conflict());
            }
            if let Some(mut b) = book {
                // A rule-only transfer has no registry operations to compare above.
                // Recheck actual reversible flags before granting the new binding.
                if r.operations.is_empty() {
                    for rule in b
                        .rules
                        .iter()
                        .filter(|x| r.entry_ids.contains(&x.id) && !old.rules.contains(x))
                    {
                        let e = report
                            .entries
                            .iter()
                            .find(|e| e.id == rule.id)
                            .ok_or_else(conflict)?;
                        if rule.marks.is_none() || batch::Marks::read(self.reg, e)? != rule.marks {
                            return Err(conflict());
                        }
                    }
                }
                b.record_undo(id.clone(), &old);
                self.snapshots.save_guards(&b)?;
            }
            Ok(())
        })();
        if let Err(err) = applied {
            return Err(self.finish_failure(&r, &done, err, true));
        }
        r.batch.as_mut().ok_or_else(unsafe_target)?.stage = Stage::Committed;
        self.snapshots.update(r).map_err(|e| {
            MutationError::RegistryError(format!("请在历史中恢复批次 / Recover batch {id}: {e}"))
        })?;
        Ok(MutationOutcome {
            action,
            snapshot_id: id,
            affected_count: count,
            requires_explorer_restart: restart,
        })
    }

    pub(super) fn undo_batch(&mut self, mut r: SnapshotRecord) -> Result<SnapshotRecord> {
        let state = r.batch.clone().ok_or_else(unsafe_target)?;
        let expected = r.expected.clone().ok_or_else(unsafe_target)?;
        let bound = match state.stage {
            Stage::Applying(n) => n,
            _ => r.operations.len(),
        };
        if expected.len() != r.operations.len() || bound > expected.len() {
            return Err(unsafe_target());
        }
        let mut book = self.snapshots.guard_book()?;
        let restore_rules = r.origin.as_deref() == Some("batch_rules") && book.has_undo(&r.id);
        let actual = policy(&book, &r)?;
        if restore_rules {
            if actual != state.applied_rules {
                return Err(conflict());
            }
            self.snapshots.ensure_guard_writable()?;
            book.revert_batch(&r.id)?;
            if policy(&book, &r)? != state.original_rules {
                return Err(conflict());
            }
        } else if actual != state.original_rules
            || (r.origin.as_deref() == Some("batch_rules") && !state.pending())
        {
            return Err(conflict());
        }
        let current = self.capture(&r.operations[..bound])?;
        for (i, op) in current.iter().enumerate() {
            if !same(op, &expected[i]) && !(state.pending() && same(op, &r.operations[i])) {
                return Err(conflict());
            }
        }
        if !state.pending() {
            // Archive only. The original signed record remains the recovery handle.
            self.persist_snapshot(
                "回滚前保护副本 / Recovery copy",
                &r.id,
                "Before undo",
                "Recovery only",
                vec![],
                current.clone(),
            )?;
            r.batch.as_mut().ok_or_else(unsafe_target)?.stage = Stage::Undoing;
            self.snapshots.track_pending(&r.id)?;
            self.snapshots.update(r.clone())?;
        }
        let mut done = vec![];
        let result = (|| {
            for i in (0..bound).rev() {
                if !same(&current[i], &r.operations[i]) {
                    self.step(&expected[i], &r.operations[i], &mut done)?
                }
            }
            self.verify_identity(&r)?;
            if self
                .capture(&r.operations[..bound])?
                .iter()
                .zip(&r.operations)
                .any(|(a, b)| !same(a, b))
            {
                return Err(conflict());
            }
            if restore_rules {
                self.snapshots.save_guards(&book)?
            }
            Ok(())
        })();
        if let Err(err) = result {
            return Err(self.finish_failure(&r, &done, err, false));
        }
        self.snapshots.mark_rolled_back(&r.id)?;
        self.snapshots.load(&r.id)
    }
}
